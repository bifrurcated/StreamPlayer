use super::emote_cache::{truncated_webp, EmoteCache};
use crate::telegram::web_proxy::{Status as ProxyStatus, WebProxy};
use anyhow::{ensure, Context, Result};
use reqwest::{blocking::Client, StatusCode};
use std::{
    collections::HashMap,
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock, Weak,
    },
    time::{Duration, Instant},
};
use url::Url;

const SEVEN_PRIMARY: &str = "cdn.7tv.app";
const SEVEN_IPV4: &str = "ipv4-1.eu.cdn.7tv.app";
const MAX_IMAGE: u64 = 2 * 1024 * 1024;
const PROXY_PREFERENCE: Duration = Duration::from_secs(60);

#[derive(Debug)]
struct IncompleteImage;

impl std::fmt::Display for IncompleteImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("emote response body was interrupted")
    }
}

impl std::error::Error for IncompleteImage {}

#[derive(Debug)]
pub(crate) struct ProxyPending;

impl std::fmt::Display for ProxyPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("emote proxy pending")
    }
}

impl std::error::Error for ProxyPending {}

#[derive(Default)]
struct Relay {
    route: Option<Arc<WebProxy>>,
    client: Option<(String, Client)>,
    retry_at: Option<Instant>,
}

impl Relay {
    fn client(&mut self) -> Result<Client> {
        if self.retry_at.is_some_and(|at| Instant::now() < at) {
            anyhow::bail!("emote proxy unavailable");
        }
        if self.route.is_none() {
            self.route = Some(WebProxy::for_twitch(&eframe::egui::Context::default())?);
        }
        match self.route.as_ref().unwrap().status() {
            ProxyStatus::Connecting { .. } => Err(ProxyPending.into()),
            ProxyStatus::Failed => {
                self.route = None;
                self.client = None;
                self.retry_at = Some(Instant::now() + PROXY_PREFERENCE);
                anyhow::bail!("emote proxy unavailable");
            }
            ProxyStatus::Ready(address) => {
                if let Some((previous, client)) = &self.client {
                    if previous == &address {
                        return Ok(client.clone());
                    }
                }
                let client = builder(Duration::from_secs(8), Duration::from_secs(10))
                    .proxy(reqwest::Proxy::all(&address)?)
                    .build()?;
                self.client = Some((address, client.clone()));
                Ok(client)
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Transport {
    direct: OnceLock<Result<Client, reqwest::Error>>,
    prefer_ipv4: AtomicBool,
    preferred_hosts: Mutex<HashMap<String, Instant>>,
    relay: Mutex<Relay>,
}

impl Transport {
    pub(crate) fn shared() -> Arc<Self> {
        static SHARED: Mutex<Weak<Transport>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap();
        if let Some(transport) = shared.upgrade() {
            return transport;
        }
        let transport = Arc::new(Self::default());
        *shared = Arc::downgrade(&transport);
        transport
    }

    pub(crate) fn fetch(&self, address: &str) -> Result<Vec<u8>> {
        ensure!(
            EmoteCache::is_emote_url(address),
            "unexpected emote address"
        );
        let url = Url::parse(address)?;
        let host = url.host_str().unwrap();
        let prefer_proxy = !url.path().ends_with("/1x_static.webp")
            && self
                .preferred_hosts
                .lock()
                .unwrap()
                .get(host)
                .is_some_and(|at| Instant::now() < *at);
        if prefer_proxy {
            match self.proxied(&url) {
                Ok(bytes) => return Ok(bytes),
                Err(error) if error.is::<ProxyPending>() => return Err(error),
                Err(_) => {
                    self.preferred_hosts.lock().unwrap().remove(host);
                    return self.direct(&url);
                }
            }
        }
        match self.direct(&url) {
            Ok(bytes) => Ok(bytes),
            Err(error) if network_failure(&error) => {
                // Poll the tunnel during its startup without repeating a timed-out CDN request.
                self.preferred_hosts
                    .lock()
                    .unwrap()
                    .insert(host.to_owned(), Instant::now() + Duration::from_secs(10));
                let bytes = self.proxied(&url)?;
                self.preferred_hosts
                    .lock()
                    .unwrap()
                    .insert(host.to_owned(), Instant::now() + PROXY_PREFERENCE);
                Ok(bytes)
            }
            Err(error) => Err(error),
        }
    }

    fn direct(&self, url: &Url) -> Result<Vec<u8>> {
        let client = self
            .direct
            .get_or_init(|| builder(Duration::from_secs(2), Duration::from_secs(4)).build())
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        if url.host_str() != Some(SEVEN_PRIMARY) {
            return download(client, url, MAX_IMAGE);
        }
        let mut ipv4 = url.clone();
        ipv4.set_host(Some(SEVEN_IPV4))?;
        let prefer_ipv4 = self.prefer_ipv4.load(Ordering::Relaxed);
        let (first, second) = if prefer_ipv4 {
            (&ipv4, url)
        } else {
            (url, &ipv4)
        };
        match try_formats(first, |url| download(client, url, MAX_IMAGE)) {
            Err(error) if network_failure(&error) => {
                let bytes = try_formats(second, |url| download(client, url, MAX_IMAGE))?;
                self.prefer_ipv4.store(!prefer_ipv4, Ordering::Relaxed);
                Ok(bytes)
            }
            result => result,
        }
    }

    fn proxied(&self, url: &Url) -> Result<Vec<u8>> {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        // Leave most image workers available for the direct route.
        let _slot = SLOTS.try_acquire().map_err(|_| ProxyPending)?;
        let client = self.relay.lock().unwrap().client()?;
        try_formats(url, |url| download(&client, url, MAX_IMAGE))
    }
}

fn builder(connect: Duration, timeout: Duration) -> reqwest::blocking::ClientBuilder {
    Client::builder()
        .http1_only()
        .user_agent("StreamPlayer/1.0")
        .connect_timeout(connect)
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 4 && EmoteCache::is_emote_url(attempt.url().as_str()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
}

fn try_formats(url: &Url, mut request: impl FnMut(&Url) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let mut error = match request(url) {
        Ok(bytes) => return Ok(bytes),
        Err(error) => error,
    };
    if !matches!(url.host_str(), Some(SEVEN_PRIMARY | SEVEN_IPV4)) {
        return Err(error);
    }
    let Some((base, filename)) = url.path().rsplit_once('/') else {
        return Err(error);
    };
    let formats: &[&str] = if filename.contains("_static.") {
        &["1x_static.webp", "1x_static.avif"]
    } else if error.is::<IncompleteImage>() {
        // All three files contain the animation, but their encoded sizes differ.
        &["1x.avif", "1x.gif"]
    } else {
        &["1x.webp", "2x.webp", "1x.avif", "1x.gif"]
    };
    for &name in formats {
        if name == filename {
            continue;
        }
        if status(&error) != Some(StatusCode::NOT_FOUND) && !error.is::<IncompleteImage>() {
            break;
        }
        let mut alternate = url.clone();
        alternate.set_path(&format!("{base}/{name}"));
        match request(&alternate) {
            Ok(bytes) => return Ok(bytes),
            // Keep a transfer error if the other encodings do not exist.
            Err(next) if status(&next) == Some(StatusCode::NOT_FOUND) => {}
            Err(next) => error = next,
        }
    }
    Err(error)
}

pub(crate) fn download(client: &Client, url: &Url, max_bytes: u64) -> Result<Vec<u8>> {
    let response = client.get(url.clone()).send()?.error_for_status()?;
    ensure!(response.status().is_success(), "unexpected image response");
    let mut bytes = Vec::new();
    response
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .context(IncompleteImage)?;
    ensure!(
        bytes.len() as u64 <= max_bytes,
        "{}",
        crate::i18n::text("Слишком большой смайлик")
    );
    if truncated_webp(&bytes) {
        return Err(IncompleteImage.into());
    }
    Ok(bytes)
}

fn status(error: &anyhow::Error) -> Option<StatusCode> {
    error.downcast_ref::<reqwest::Error>()?.status()
}

fn network_failure(error: &anyhow::Error) -> bool {
    error.is::<IncompleteImage>()
        || crate::network_retry::is_timeout(error)
        || error.chain().any(|cause| {
            cause.downcast_ref::<reqwest::Error>().is_some_and(|error| {
                error.is_connect()
                    || error.is_body()
                    || error.status().is_some_and(|status| {
                        status == StatusCode::FORBIDDEN
                            || status == StatusCode::REQUEST_TIMEOUT
                            || status.is_server_error()
                    })
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    #[test]
    fn missing_seven_image_uses_another_format_but_network_errors_use_another_route() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for status in ["404 Not Found", "403 Forbidden", "200 OK"] {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut input = BufReader::new(&socket);
                let mut line = String::new();
                while input.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                )
                .unwrap();
            }
        });
        let client = builder(Duration::from_secs(1), Duration::from_secs(1))
            .no_proxy()
            .build()
            .unwrap();
        let send = || download(&client, &Url::parse(&base).unwrap(), 1024);
        let missing = send().unwrap_err();
        let blocked = send().unwrap_err();
        assert!(!network_failure(&missing));
        assert!(network_failure(&blocked));
        let url = Url::parse("https://cdn.7tv.app/emote/example/1x.webp").unwrap();
        let mut missing = Some(missing);
        let result = try_formats(&url, |candidate| {
            if candidate == &url {
                return Err(missing.take().unwrap());
            }
            assert_eq!(candidate.path(), "/emote/example/2x.webp");
            send()
        });
        assert_eq!(result.unwrap(), b"ok");
        server.join().unwrap();
    }

    #[test]
    fn interrupted_animation_tries_smaller_encodings_before_changing_routes() {
        let url = Url::parse("https://cdn.7tv.app/emote/example/1x.webp").unwrap();
        let mut requested = Vec::new();
        let result = try_formats(&url, |candidate| {
            requested.push(candidate.path().to_owned());
            if candidate.path().ends_with(".gif") {
                Ok(vec![1, 2])
            } else {
                Err(IncompleteImage.into())
            }
        });
        assert_eq!(result.unwrap(), [1, 2]);
        assert_eq!(
            requested,
            [
                "/emote/example/1x.webp",
                "/emote/example/1x.avif",
                "/emote/example/1x.gif"
            ]
        );
    }
}
