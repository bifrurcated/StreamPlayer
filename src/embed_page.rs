use crate::artwork::emote_cache::EmoteCache;
use anyhow::{ensure, Context, Result};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::{mpsc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;
use url::Url;

const HTML: &[u8] = include_bytes!("../assets/embed/index.html");
const SCRIPT: &[u8] = include_bytes!("../assets/embed/bridge.js");
const CHAT_LAYOUT: &[u8] = include_bytes!("../assets/embed/chat-layout.js");

/// Owns the top-level document. Only the official Twitch iframe handles video traffic.
pub struct EmbedPage {
    url: String,
    local: Option<(SocketAddr, Arc<AtomicBool>, JoinHandle<()>)>,
}

impl EmbedPage {
    pub fn new() -> Result<Self> {
        let configured = std::env::var("STREAMDESK_EMBED_URL")
            .ok()
            .or_else(|| option_env!("STREAMDESK_EMBED_URL").map(str::to_owned));
        if let Some(value) = configured.filter(|s| !s.trim().is_empty()) {
            let url = Url::parse(value.trim())
                .context(crate::i18n::text("Некорректный адрес страницы плеера"))?;
            ensure!(
                url.scheme() == "https"
                    && url.host().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none(),
                "{}", crate::i18n::text("Для размещённой страницы плеера нужен адрес HTTPS без учётных данных и фрагмента")
            );
            return Ok(Self {
                url: url.to_string(),
                local: None,
            });
        }
        Self::loopback(None)
    }

    pub(crate) fn loopback(reader_html: Option<String>) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context(crate::i18n::text(
            "Не удалось открыть локальную страницу WebView2",
        ))?;
        let addr = listener.local_addr()?;
        let host = format!("localhost:{}", addr.port());
        let base = format!("/{:032x}/", rand::random::<u128>());
        let url = format!("http://{host}{base}");
        let stop = Arc::new(AtomicBool::new(false));
        let quitting = stop.clone();
        let (images, downloads) = mpsc::sync_channel::<(TcpStream, String)>(32);
        let downloads = Arc::new(Mutex::new(downloads));
        let cache = EmoteCache::for_user();
        let emote_client = Arc::new(OnceLock::new());
        let prefer_ipv4 = Arc::new(AtomicBool::new(false));
        for _ in 0..6 {
            let (downloads, cache, emote_client, stop) = (
                downloads.clone(),
                cache.clone(),
                emote_client.clone(),
                stop.clone(),
            );
            let prefer_ipv4 = prefer_ipv4.clone();
            std::thread::spawn(move || loop {
                let next = downloads.lock().unwrap().recv();
                let Ok((mut stream, url)) = next else {
                    break;
                };
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let result = cache.raw_image(&url, || {
                    // A cached image or an empty chat needs no HTTP runtime at startup.
                    let http = emote_client
                        .get_or_init(|| {
                            reqwest::blocking::Client::builder()
                                .http1_only()
                                .user_agent("StreamPlayer/1.0")
                                .connect_timeout(Duration::from_secs(3))
                                .timeout(Duration::from_secs(5))
                                .redirect(reqwest::redirect::Policy::none())
                                .build()
                        })
                        .as_ref()
                        .map_err(|error| anyhow::anyhow!("{error}"))?;
                    let ipv4 = url
                        .strip_prefix("https://cdn.7tv.app/")
                        .map(|path| format!("https://ipv4-1.eu.cdn.7tv.app/{path}"));
                    if let Some(ipv4) = ipv4.as_deref() {
                        let prefer = prefer_ipv4.load(Ordering::Relaxed);
                        let (first, second) = if prefer {
                            (ipv4, url.as_str())
                        } else {
                            (url.as_str(), ipv4)
                        };
                        return download_emote(http, first).or_else(|error| {
                            if error
                                .downcast_ref::<reqwest::Error>()
                                .and_then(reqwest::Error::status)
                                == Some(reqwest::StatusCode::NOT_FOUND)
                            {
                                if let Some(base) = first.strip_suffix("/1x.webp") {
                                    return download_emote(http, &format!("{base}/2x.webp"))
                                        .or_else(|_| {
                                            download_emote(http, &format!("{base}/1x.avif"))
                                        });
                                }
                            }
                            let bytes = download_emote(http, second)?;
                            prefer_ipv4.store(!prefer, Ordering::Relaxed);
                            Ok(bytes)
                        });
                    }
                    download_emote(http, &url)
                });
                let _ = match result {
                    Ok((mime, bytes)) => respond(
                        &mut stream,
                        "200 OK",
                        mime,
                        &bytes,
                        "private, max-age=86400",
                    ),
                    Err(_) => respond(
                        &mut stream,
                        "502 Bad Gateway",
                        "text/plain",
                        b"",
                        "no-store",
                    ),
                };
            });
        }
        let worker = std::thread::Builder::new()
            .name("embed-page".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if quitting.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(stream) = stream else {
                        break;
                    };
                    let _ = serve(stream, &host, &base, reader_html.as_deref(), &images);
                }
            })?;
        Ok(Self {
            url,
            local: Some((addr, stop, worker)),
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn bundled(&self) -> bool {
        self.local.is_some()
    }
}

impl Drop for EmbedPage {
    fn drop(&mut self) {
        if let Some((addr, stop, worker)) = self.local.take() {
            stop.store(true, Ordering::Release);
            // Wake accept without polling the socket while the player is idle.
            if TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
                let _ = worker.join();
            }
        }
    }
}

fn serve(
    mut stream: TcpStream,
    host: &str,
    base: &str,
    reader_html: Option<&str>,
    images: &mpsc::SyncSender<(TcpStream, String)>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    let mut input = BufReader::new((&stream).take(8192));
    let mut first = String::new();
    input.read_line(&mut first)?;
    let mut fields = first.split_ascii_whitespace();
    let get = fields.next() == Some("GET");
    let path = fields.next().unwrap_or("");
    let mut host_ok = false;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("host") {
                host_ok = value.trim().eq_ignore_ascii_case(host);
            }
        }
    }
    drop(input);
    let resource = if reader_html.is_some() {
        "thumbnail?"
    } else {
        "emote?"
    };
    if let Some(query) = path
        .strip_prefix(base)
        .and_then(|path| path.strip_prefix(resource))
    {
        if get && host_ok {
            let url = url::form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == "url").then(|| value.into_owned()));
            if let Some(url) = url.filter(|url| {
                if reader_html.is_some() {
                    crate::telegram::thumbnail_url(url)
                } else {
                    EmoteCache::is_emote_url(url)
                }
            }) {
                return match images.try_send((stream, url)) {
                    Ok(()) => Ok(()),
                    Err(
                        mpsc::TrySendError::Full((mut stream, _))
                        | mpsc::TrySendError::Disconnected((mut stream, _)),
                    ) => respond(
                        &mut stream,
                        "503 Service Unavailable",
                        "text/plain",
                        b"",
                        "no-store",
                    ),
                };
            }
        }
    }
    let (status, mime, body) = match (get && host_ok, path.strip_prefix(base)) {
        (true, Some("" | "index.html")) => (
            "200 OK",
            "text/html; charset=utf-8",
            reader_html.map(str::as_bytes).unwrap_or(HTML),
        ),
        (true, Some("bridge.js")) if reader_html.is_none() => {
            ("200 OK", "text/javascript; charset=utf-8", SCRIPT)
        }
        (true, Some("chat-layout.js")) if reader_html.is_none() => {
            ("200 OK", "text/javascript; charset=utf-8", CHAT_LAYOUT)
        }
        _ => ("404 Not Found", "text/plain", &b""[..]),
    };
    respond(&mut stream, status, mime, body, "no-store")
}

fn download_emote(http: &reqwest::blocking::Client, url: &str) -> Result<Vec<u8>> {
    let response = http.get(url).send()?.error_for_status()?;
    let mut bytes = Vec::new();
    response.take(2 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 2 * 1024 * 1024,
        "{}",
        crate::i18n::text("Слишком большой смайлик")
    );
    Ok(bytes)
}

fn respond(
    stream: &mut TcpStream,
    status: &str,
    mime: &str,
    body: &[u8],
    cache: &str,
) -> std::io::Result<()> {
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: {cache}\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: strict-origin-when-cross-origin\r\nConnection: close\r\n\r\n", body.len())?;
    stream.write_all(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "downloads a public 7TV image via the local bridge"]
    fn loopback_loads_public_emote() {
        let page = EmbedPage::loopback(None).unwrap();
        let mut url = Url::parse(page.url()).unwrap().join("emote").unwrap();
        url.query_pairs_mut().append_pair(
            "url",
            "https://cdn.7tv.app/emote/01FNEXWQJG000FZADBM40VPG4E/1x.webp",
        );
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        for _ in 0..2 {
            let response = http
                .get(url.clone())
                .send()
                .unwrap()
                .error_for_status()
                .unwrap();
            assert_eq!(response.headers()["content-type"], "image/webp");
            assert_eq!(
                image::guess_format(&response.bytes().unwrap()).unwrap(),
                image::ImageFormat::WebP
            );
        }
    }

    #[test]
    fn loopback_serves_only_the_container_for_its_own_origin() {
        let page = EmbedPage::loopback(None).unwrap();
        let url = Url::parse(page.url()).unwrap();
        let address = (Ipv4Addr::LOCALHOST, url.port().unwrap());
        let request = |host: &str, path: &str| {
            let mut client = TcpStream::connect(address).unwrap();
            write!(client, "GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
            let mut response = String::new();
            client.read_to_string(&mut response).unwrap();
            response
        };
        let host = format!("localhost:{}", address.1);
        assert!(request(&host, url.path()).contains("./bridge.js"));
        assert!(request(&host, &format!("{}bridge.js", url.path())).contains("player.setChannel("));
        assert!(
            request(&host, &format!("{}chat-layout.js", url.path())).contains("setPointerCapture")
        );
        assert!(request("example.com", url.path()).starts_with("HTTP/1.1 404"));
        assert!(request(&host, "/").starts_with("HTTP/1.1 404"));
        assert!(request(
            &host,
            &format!(
                "{}emote?url=https%3A%2F%2Fexample.com%2Femote%2Ffoo",
                url.path()
            )
        )
        .starts_with("HTTP/1.1 404"));
    }
}
