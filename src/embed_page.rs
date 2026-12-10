use crate::artwork::emote_cache::EmoteCache;
use crate::artwork::emote_transport::{self, ProxyPending, Transport};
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
        let thumbnail_client = Arc::new(OnceLock::new());
        let transport = reader_html.is_none().then(Transport::shared);
        for _ in 0..6 {
            let (downloads, cache, thumbnail_client, transport, stop) = (
                downloads.clone(),
                cache.clone(),
                thumbnail_client.clone(),
                transport.clone(),
                stop.clone(),
            );
            std::thread::spawn(move || loop {
                let next = downloads.lock().unwrap().recv();
                let Ok((mut stream, url)) = next else {
                    break;
                };
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let result = cache.raw_image(&url, || {
                    if let Some(transport) = &transport {
                        return transport.fetch(&url);
                    }
                    // A cached image or an empty chat needs no HTTP runtime at startup.
                    let http = thumbnail_client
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
                    emote_transport::download(http, &Url::parse(&url)?, 2 * 1024 * 1024)
                });
                let _ = match result {
                    Ok((mime, bytes)) => respond(
                        &mut stream,
                        "200 OK",
                        mime,
                        &bytes,
                        "private, max-age=86400",
                    ),
                    Err(error) if error.is::<ProxyPending>() => respond(
                        &mut stream,
                        "503 Service Unavailable",
                        "text/plain",
                        b"",
                        "no-store",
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
        _ => ("404 Not Found", "text/plain", &b""[..]),
    };
    respond(&mut stream, status, mime, body, "no-store")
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
    #[ignore = "downloads the reported 7TV animations and a preview through the local bridge"]
    fn loopback_loads_reported_seven_emotes() {
        let page = EmbedPage::loopback(None).unwrap();
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(40))
            .build()
            .unwrap();
        for (name, id, file) in [
            ("AlienPls3", "01F6M5ZD3R0002B6P5MWZDK80C", "1x.webp"),
            ("AREYOUAGIRL", "01F6N58M5R0004P7N4A9PK7KD9", "1x.webp"),
            ("COCKA", "60af06afb74ea8ff79507c4a", "1x.webp"),
            (
                "AlienPls3 preview",
                "01F6M5ZD3R0002B6P5MWZDK80C",
                "1x_static.webp",
            ),
        ] {
            let mut url = Url::parse(page.url()).unwrap().join("emote").unwrap();
            url.query_pairs_mut()
                .append_pair("url", &format!("https://cdn.7tv.app/emote/{id}/{file}"));
            let response = http
                .get(url)
                .send()
                .unwrap()
                .error_for_status()
                .unwrap_or_else(|error| {
                    panic!("{name}: {error}");
                });
            let content_type = response.headers()["content-type"]
                .to_str()
                .unwrap()
                .to_owned();
            assert!(matches!(
                content_type.as_str(),
                "image/webp" | "image/avif" | "image/gif"
            ));
            let bytes = response.bytes().unwrap();
            assert!(bytes.len() > 100);
            println!("{name}: {content_type}, {} bytes", bytes.len());
        }
    }

    #[test]
    #[ignore = "loads the public alesana69 7TV set and images through the local bridge"]
    fn loopback_loads_alesana69_seven_set() {
        use crate::services::{EmoteSet, Services};

        let mut emotes = Vec::new();
        let mut pages = 0;
        let started = std::time::Instant::now();
        Services::new()
            .unwrap()
            .load_emotes(
                EmoteSet::SevenChannel,
                "37083335",
                &AtomicBool::new(false),
                |page| {
                    if pages == 0 {
                        println!(
                            "First channel page in {:.1}s",
                            started.elapsed().as_secs_f64()
                        );
                    }
                    pages += 1;
                    emotes.extend(page);
                },
            )
            .unwrap();
        assert!(emotes.len() > 100);
        println!(
            "alesana69: {} channel emotes on {pages} pages",
            emotes.len()
        );
        let page = EmbedPage::loopback(None).unwrap();
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(35))
            .build()
            .unwrap();
        for emote in emotes.iter().take(4) {
            let mut url = Url::parse(page.url()).unwrap().join("emote").unwrap();
            url.query_pairs_mut().append_pair("url", &emote.url);
            let result = http
                .get(url)
                .send()
                .and_then(|response| response.error_for_status())
                .unwrap_or_else(|error| panic!("{}: {error}", emote.code));
            let mime = result.headers()["content-type"]
                .to_str()
                .unwrap()
                .to_owned();
            let bytes = result.bytes().unwrap();
            let animated_avif = mime == "image/avif" && bytes.get(4..12) == Some(b"ftypavis");
            assert!(
                image::guess_format(&bytes).is_ok() || animated_avif,
                "{}",
                emote.code
            );
            if emote.code == "catJAM" && mime == "image/webp" {
                let image =
                    image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&bytes)).unwrap();
                assert!(image.has_animation());
            }
            println!("{}: {mime}, {} bytes", emote.code, bytes.len());
        }
    }

    #[test]
    #[ignore = "downloads the public orkpod BTTV set through the local bridge"]
    fn loopback_loads_orkpod_bttv_emotes() {
        use crate::services::{EmoteSet, Services};
        use image::{codecs::gif::GifDecoder, codecs::webp::WebPDecoder, AnimationDecoder};
        use std::io::Cursor;

        let mut emotes = Vec::new();
        Services::new()
            .unwrap()
            .load_emotes(
                EmoteSet::BttvChannel,
                "44162266",
                &AtomicBool::new(false),
                |page| {
                    emotes.extend(page);
                },
            )
            .unwrap();
        assert!(emotes.iter().any(|emote| emote.animated));
        assert!(emotes.iter().any(|emote| !emote.animated));
        let page = EmbedPage::loopback(None).unwrap();
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        for emote in &emotes {
            let mut url = Url::parse(page.url()).unwrap().join("emote").unwrap();
            url.query_pairs_mut().append_pair("url", &emote.url);
            let bytes = http
                .get(url)
                .send()
                .and_then(|r| r.error_for_status())
                .and_then(|r| r.bytes())
                .unwrap_or_else(|error| panic!("{}: {error}", emote.code));
            image::load_from_memory(&bytes)
                .unwrap_or_else(|error| panic!("{}: {error}", emote.code));
            if emote.animated {
                let animated = match image::guess_format(&bytes).unwrap() {
                    image::ImageFormat::WebP => WebPDecoder::new(Cursor::new(&bytes))
                        .unwrap()
                        .has_animation(),
                    image::ImageFormat::Gif => {
                        GifDecoder::new(Cursor::new(&bytes))
                            .unwrap()
                            .into_frames()
                            .take(2)
                            .count()
                            == 2
                    }
                    _ => false,
                };
                assert!(animated, "{} lost its animation", emote.code);
            }
        }
        println!(
            "orkpod: {} BTTV images decoded, {} animated, in {:.1}s",
            emotes.len(),
            emotes.iter().filter(|emote| emote.animated).count(),
            started.elapsed().as_secs_f64()
        );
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
