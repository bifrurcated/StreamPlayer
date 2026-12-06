use super::*;

pub(crate) const PROXY_1080: &str = "proxy-1080p";

pub(crate) struct ProxyChoice {
    pub selected: bool,
    pub hint: String,
}

type LookupResult = Result<stream::LiveRoute>;

#[derive(Default)]
pub(super) enum Proxy1080 {
    #[default]
    Idle,
    Connecting(Arc<WebProxy>, usize),
    Retry {
        at: Instant,
        attempt: usize,
    },
    Searching {
        tunnel: Option<Arc<WebProxy>>,
        result: mpsc::Receiver<LookupResult>,
        attempt: usize,
    },
    Playing {
        _tunnel: Option<Arc<WebProxy>>,
    },
    Failed(String),
}

impl Proxy1080 {
    pub fn choice(&self, variants: &[Variant]) -> Option<ProxyChoice> {
        let has_video = variants.iter().any(|v| !v.audio_only);
        let native_hd = variants.iter().any(|v| !v.audio_only && v.height == 1080);
        let selected = matches!(
            self,
            Self::Connecting(..)
                | Self::Retry { .. }
                | Self::Searching { .. }
                | Self::Playing { .. }
        );
        if !has_video || (native_hd && !selected) {
            return None;
        }
        let hint = match self {
            Self::Idle => crate::i18n::text(
                "При выборе плеер попробует подключиться через прокси для просмотра в 1080p.",
            )
            .into(),
            Self::Connecting(tunnel, _) => match tunnel.status() {
                ProxyStatus::Connecting { attempt, progress } => {
                    crate::telegram::web_proxy::progress_label(attempt, progress)
                }
                _ => crate::i18n::text("Обновление списка качеств…").into(),
            },
            Self::Retry { .. } => crate::i18n::format(
                "Переподключение · {0}",
                &[crate::i18n::text("1080p Proxy").to_owned()],
            ),
            Self::Searching { .. } => crate::i18n::text("Обновление списка качеств…").into(),
            Self::Playing { .. } => crate::i18n::text("Ожидание сегментов эфира").into(),
            Self::Failed(error) => error.clone(),
        };
        Some(ProxyChoice { selected, hint })
    }

    pub fn start(
        &mut self,
        address: Option<&str>,
        attempt: usize,
        ctx: &egui::Context,
        client: &HlsClient,
        channel: &str,
        codec: Option<&str>,
    ) -> Result<()> {
        *self = if let Some(address) = address {
            Self::search(
                address.to_owned(),
                None,
                ctx,
                client,
                channel,
                codec,
                attempt,
            )
        } else {
            Self::Connecting(WebProxy::for_twitch(ctx)?, attempt)
        };
        Ok(())
    }

    fn search(
        address: String,
        tunnel: Option<Arc<WebProxy>>,
        ctx: &egui::Context,
        normal: &HlsClient,
        channel: &str,
        codec: Option<&str>,
        attempt: usize,
    ) -> Self {
        let (tx, result) = mpsc::channel();
        let (ctx, normal, channel, codec) = (
            ctx.clone(),
            normal.clone(),
            channel.to_owned(),
            codec.map(str::to_owned),
        );
        let builtin = tunnel.is_some();
        std::thread::spawn(move || {
            let found = stream::http_client(Some(&address)).and_then(|proxy| {
                stream::resolve_proxy_1080(
                    &proxy,
                    builtin.then_some(&normal),
                    &channel,
                    codec.as_deref(),
                )
            });
            if tx.send(found).is_ok() {
                ctx.request_repaint();
            }
        });
        Self::Searching {
            tunnel,
            result,
            attempt,
        }
    }

    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        normal: &HlsClient,
        channel: &str,
        codec: Option<&str>,
        archive: bool,
        proxy_address: Option<&str>,
    ) -> Option<Result<(LiveSession, Feed)>> {
        match self {
            Self::Retry { at, attempt } => {
                let wait = at.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    let attempt = *attempt;
                    if let Err(error) =
                        self.start(proxy_address, attempt, ctx, normal, channel, codec)
                    {
                        return Some(Err(error));
                    }
                    ctx.request_repaint();
                } else {
                    ctx.request_repaint_after(wait);
                }
            }
            Self::Connecting(tunnel, attempt) => match tunnel.status() {
                ProxyStatus::Ready(address) => {
                    *self = Self::search(
                        address,
                        Some(tunnel.clone()),
                        ctx,
                        normal,
                        channel,
                        codec,
                        *attempt,
                    );
                }
                ProxyStatus::Failed => {
                    return Some(Err(anyhow::anyhow!(
                        "{}",
                        crate::i18n::text("Не удалось подключиться к прокси для 1080p.")
                    )))
                }
                ProxyStatus::Connecting { .. } => (),
            },
            Self::Searching {
                tunnel,
                result,
                attempt,
            } => match result.try_recv() {
                Ok(Ok(route)) => {
                    let session = LiveSession::start_route(
                        route,
                        channel.to_owned(),
                        archive,
                        LiveDelivery::Proxy1080,
                    );
                    *self = Self::Playing {
                        _tunnel: tunnel.take(),
                    };
                    return Some(session);
                }
                Ok(Err(error)) => {
                    let Some(delay) = crate::network_retry::after_timeout(&error, *attempt) else {
                        return Some(Err(error));
                    };
                    crate::diagnostics::log(
                        serde_json::json!({"event":"hls-full-hd-connect-retry","attempt":*attempt+1}),
                    );
                    *self = Self::Retry {
                        at: Instant::now() + delay,
                        attempt: *attempt + 1,
                    };
                    ctx.request_repaint_after(delay);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Some(Err(anyhow::anyhow!(
                        "{}",
                        crate::i18n::text("Не удалось подключиться к прокси для 1080p.")
                    )))
                }
                Err(mpsc::TryRecvError::Empty) => (),
            },
            _ => (),
        }
        None
    }
}

#[cfg(test)]
#[test]
fn timed_out_lookup_retries_in_background_and_keeps_the_custom_proxy() {
    let client = stream::http_client(None).unwrap();
    let ctx = egui::Context::default();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (tx, result) = mpsc::channel();
    let mut state = Proxy1080::Searching {
        tunnel: None,
        result,
        attempt: 0,
    };
    let timeout = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut));
    assert!(tx.send(Err(timeout)).is_ok());
    assert!(state
        .poll(&ctx, &client, "test", None, false, Some(&address))
        .is_none());
    let Proxy1080::Retry { at, attempt } = &mut state else {
        panic!("retry must stay selected")
    };
    assert_eq!(*attempt, 1);
    *at = Instant::now();
    assert!(state
        .poll(&ctx, &client, "test", None, false, Some(&address))
        .is_none());
    assert!(matches!(
        state,
        Proxy1080::Searching {
            tunnel: None,
            attempt: 1,
            ..
        }
    ));
    // A 403 from this CONNECT endpoint is reported rather than retried.
    use std::io::{BufRead, BufReader, Write};
    let worker = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut headers = BufReader::new(&socket).lines();
        assert_eq!(
            headers.next().unwrap().unwrap(),
            "CONNECT gql.twitch.tv:443 HTTP/1.1"
        );
        for line in headers {
            if line.unwrap().is_empty() {
                break;
            }
        }
        socket
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = state.poll(&ctx, &client, "test", None, false, Some(&address)) {
            assert!(result.is_err());
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    worker.join().unwrap();
}
