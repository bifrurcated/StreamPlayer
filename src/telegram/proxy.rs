//! WebView2 speaks CONNECT; Flowseal's Worker carries the resulting TCP stream in
//! binary WebSocket messages. The browser performs TLS with Telegram inside it.
use anyhow::{ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use std::{io, net::SocketAddr, thread, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinSet,
    time::timeout,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use url::Url;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, PartialEq)]
pub(crate) enum Route {
    Browser(String),
    Worker(Url),
}

pub(crate) fn parse_route(input: &str) -> Result<Option<Route>> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    let invalid = crate::i18n::text("Укажите адрес HTTP(S), SOCKS5 или WSS без логина и пароля.");
    let mut url = Url::parse(input).ok().context(invalid)?;
    let valid_host = match url.host() {
        Some(url::Host::Domain(name)) => name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')),
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => true,
        None => false,
    };
    ensure!(
        valid_host
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.port() != Some(0),
        "{invalid}"
    );
    let cloudflare_worker = url
        .host_str()
        .is_some_and(|host| host.ends_with(".workers.dev"));
    if url.scheme() == "wss"
        || url.scheme() == "https" && (url.path() == "/apiws" || cloudflare_worker)
    {
        ensure!(matches!(url.path(), "/" | "/apiws"), "{invalid}");
        url.set_scheme("wss")
            .expect("HTTPS and WSS are special URL schemes");
        url.set_path("/apiws");
        return Ok(Some(Route::Worker(url)));
    }
    ensure!(
        matches!(url.scheme(), "http" | "https" | "socks5") && matches!(url.path(), "" | "/"),
        "{invalid}"
    );
    Ok(Some(Route::Browser(
        url[..url::Position::BeforePath].to_owned(),
    )))
}

pub(crate) struct Relay {
    address: SocketAddr,
    worker: watch::Sender<Option<Url>>,
}

pub(crate) fn browser_proxy(input: &str, relay: &mut Option<Relay>) -> Result<Option<String>> {
    match parse_route(input)? {
        Some(Route::Worker(worker)) => {
            let gateway = match relay {
                Some(existing) => {
                    existing.set_worker(Some(worker));
                    existing
                }
                None => relay.insert(Relay::start(worker)?),
            };
            Ok(Some(format!("http://{}", gateway.address())))
        }
        route => {
            if let Some(existing) = relay {
                existing.set_worker(None);
            }
            Ok(match route {
                Some(Route::Browser(proxy)) => Some(proxy),
                _ => None,
            })
        }
    }
}

impl Relay {
    pub fn start(worker: Url) -> Result<Self> {
        // Chromium reuses an environment by profile and proxy arguments. Prefer a
        // stable port, while allowing independent simultaneous player instances.
        let ports = (29187..29203)
            .map(|port| SocketAddr::from(([127, 0, 0, 1], port)))
            .chain([SocketAddr::from(([127, 0, 0, 1], 0))])
            .collect::<Vec<_>>();
        let listener = std::net::TcpListener::bind(ports.as_slice())?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let (worker, rx) = watch::channel(Some(worker));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _entered = runtime.enter();
            TcpListener::from_std(listener)?
        };
        thread::Builder::new()
            .name("telegram-proxy".into())
            .spawn(move || runtime.block_on(serve(listener, rx)))?;
        Ok(Self { address, worker })
    }

    pub fn set_worker(&self, worker: Option<Url>) {
        self.worker.send_if_modified(|current| {
            if *current == worker {
                return false;
            }
            *current = worker;
            true
        });
    }

    fn address(&self) -> SocketAddr {
        self.address
    }
}

async fn serve(listener: TcpListener, mut worker: watch::Receiver<Option<Url>>) {
    let mut sessions = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            changed = worker.changed() => {
                if changed.is_err() { break; }
                sessions.abort_all();
            },
            Some(_) = sessions.join_next(), if !sessions.is_empty() => (),
            accepted = listener.accept(), if sessions.len() < 64 => {
                let Ok((stream, _)) = accepted else { break };
                if let Some(url) = worker.borrow().clone() {
                    sessions.spawn(tunnel(stream, url));
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Destinations {
    Telegram,
    Twitch,
}

fn allowed_target(request_line: &str, destinations: Destinations) -> Option<&str> {
    let mut parts = request_line.split_ascii_whitespace();
    if parts.next()? != "CONNECT" {
        return None;
    }
    let host = parts.next()?.strip_suffix(":443")?;
    if !matches!(parts.next()?, "HTTP/1.0" | "HTTP/1.1") || parts.next().is_some() {
        return None;
    }
    let valid = host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    let domains: &[&str] = match destinations {
        Destinations::Twitch => &["twitch.tv", "ttvnw.net", "live-video.net", "twitchcdn.net"],
        Destinations::Telegram => &[
            "t.me",
            "telegram.me",
            "telegram.org",
            "telegram.dog",
            "telesco.pe",
            "cdn-telegram.org",
            "telegram-cdn.org",
        ],
    };
    let allowed = domains.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    }) || destinations == Destinations::Twitch
        && crate::artwork::emote_cache::EMOTE_HOSTS.contains(&host);
    (valid && allowed).then_some(host)
}

pub(super) async fn read_target(
    client: &mut BufReader<TcpStream>,
    destinations: Destinations,
) -> io::Result<Option<String>> {
    const MAX_HEADER: u64 = 16 * 1024;
    let mut limited = client.take(MAX_HEADER);
    let mut line = String::new();
    limited.read_line(&mut line).await?;
    let Some(host) = allowed_target(&line, destinations).map(str::to_owned) else {
        return Ok(None);
    };
    loop {
        line.clear();
        if limited.read_line(&mut line).await? == 0 {
            return Ok(None);
        }
        if line == "\r\n" {
            return Ok(Some(host));
        }
    }
}

async fn tunnel(stream: TcpStream, mut worker: Url) -> Result<()> {
    let mut client = BufReader::new(stream);
    let Ok(Ok(Some(host))) = timeout(
        HANDSHAKE_TIMEOUT,
        read_target(&mut client, Destinations::Telegram),
    )
    .await
    else {
        client
            .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    };
    // Flowseal's /apiws Worker takes the TCP destination from the dst query parameter.
    worker.query_pairs_mut().append_pair("dst", &host);
    let Ok(Ok((websocket, _))) = timeout(HANDSHAKE_TIMEOUT, connect_async(worker.as_str())).await
    else {
        client
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    let (mut ws_out, mut ws_in) = websocket.split();
    let (mut from_browser, mut to_browser) = tokio::io::split(client);
    let upload = async {
        let mut buffer = [0u8; 16 * 1024];
        loop {
            let count = from_browser.read(&mut buffer).await?;
            if count == 0 {
                break;
            }
            ws_out
                .send(Message::Binary(buffer[..count].to_vec()))
                .await?;
        }
        ws_out.close().await?;
        Ok::<_, anyhow::Error>(())
    };
    let download = async {
        while let Some(frame) = ws_in.next().await {
            match frame? {
                Message::Binary(data) => to_browser.write_all(&data).await?,
                Message::Ping(_) | Message::Pong(_) => (),
                _ => break,
            }
        }
        to_browser.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { r = upload => r, r = download => r }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    #[test]
    fn accepts_browser_proxies_and_worker_addresses() {
        assert_eq!(parse_route(" ").unwrap(), None);
        for value in [
            "http://127.0.0.1:8080",
            "https://proxy.example",
            "socks5://[::1]:1080",
        ] {
            assert_eq!(
                parse_route(value).unwrap(),
                Some(Route::Browser(value.into()))
            );
        }
        for value in ["https://worker.example/apiws", "wss://worker.example"] {
            assert_eq!(
                parse_route(value).unwrap(),
                Some(Route::Worker(
                    Url::parse("wss://worker.example/apiws").unwrap()
                ))
            );
        }
        for value in [
            "tg://proxy?server=localhost",
            "ws://worker.example",
            "http://user:secret@host",
            "socks5://a;direct",
            "http://a,b",
            "wss://worker.example/apiws?token=secret",
            "http://host/path",
            "127.0.0.1:1443",
        ] {
            assert!(parse_route(value).is_err(), "{value}");
        }
    }

    #[test]
    fn twitch_route_accepts_media_but_keeps_telegram_separate() {
        for host in [
            "gql.twitch.tv",
            "usher.ttvnw.net",
            "video-weaver.ams01.hls.ttvnw.net",
            "video-edge.live-video.net",
            "cdn.7tv.app",
            "ipv4-1.eu.cdn.7tv.app",
            "cdn.betterttv.net",
            "cdn.frankerfacez.com",
        ] {
            let request = format!("CONNECT {host}:443 HTTP/1.1");
            assert_eq!(allowed_target(&request, Destinations::Twitch), Some(host));
            assert!(allowed_target(&request, Destinations::Telegram).is_none());
        }
        for request in [
            "CONNECT t.me:443 HTTP/1.1",
            "CONNECT twitch.tv.other:443 HTTP/1.1",
            "CONNECT twitch.tv:80 HTTP/1.1",
            "CONNECT fake.cdn.7tv.app:443 HTTP/1.1",
            "CONNECT api.7tv.app:443 HTTP/1.1",
        ] {
            assert!(allowed_target(request, Destinations::Twitch).is_none());
        }
    }

    #[test]
    fn connects_only_to_telegram_https_hosts() {
        for host in ["t.me", "cdn1.telesco.pe", "kws4.web.telegram.org"] {
            assert_eq!(
                allowed_target(
                    &format!("CONNECT {host}:443 HTTP/1.1"),
                    Destinations::Telegram
                ),
                Some(host)
            );
        }
        for invalid in [
            "GET t.me:443 HTTP/1.1",
            "CONNECT example.com:443 HTTP/1.1",
            "CONNECT www.telegram.org.other:443 HTTP/1.1",
            "CONNECT 127.0.0.1:443 HTTP/1.1",
            "CONNECT t.me:80 HTTP/1.1",
            "CONNECT @t.me:443 HTTP/1.1",
        ] {
            assert!(allowed_target(invalid, Destinations::Telegram).is_none());
        }
    }

    #[tokio::test]
    async fn worker_tunnel_preserves_pipelined_bytes_and_returns_binary_frames() {
        timeout(Duration::from_secs(5), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url =
                Url::parse(&format!("ws://{}/apiws", listener.local_addr().unwrap())).unwrap();
            let relay = Relay::start(url).unwrap();
            let worker = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_hdr_async(
                    stream,
                    |req: &Request, response: Response| {
                        assert_eq!(req.uri().to_string(), "/apiws?dst=t.me");
                        Ok(response)
                    },
                )
                .await
                .unwrap();
                assert_eq!(
                    ws.next().await.unwrap().unwrap().into_data(),
                    [0x16, 0, 0xff]
                );
                ws.send(Message::Binary(vec![0, 0x81, 0xfe])).await.unwrap();
                ws.close(None).await.unwrap();
            });
            let mut client = BufReader::new(TcpStream::connect(relay.address()).await.unwrap());
            client
                .write_all(b"CONNECT t.me:443 HTTP/1.1\r\nHost: t.me:443\r\n\r\n\x16\0\xff")
                .await
                .unwrap();
            let mut reply = Vec::new();
            client.read_to_end(&mut reply).await.unwrap();
            assert_eq!(
                reply,
                b"HTTP/1.1 200 Connection Established\r\n\r\n\0\x81\xfe"
            );
            worker.await.unwrap();
        })
        .await
        .unwrap();
    }
}
