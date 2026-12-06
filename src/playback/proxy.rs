use super::*;

pub(crate) struct ProxyChoice {
    pub selected: bool,
    pub hint: String,
}

type LookupResult = Result<stream::LiveRoute>;

#[derive(Default)]
pub(super) enum ProxyState {
    #[default]
    Idle,
    Guest(mpsc::Receiver<LookupResult>),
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

impl ProxyState {
    pub fn pending(&self) -> bool {
        matches!(
            self,
            Self::Guest(_) | Self::Connecting(..) | Self::Retry { .. } | Self::Searching { .. }
        )
    }

    pub fn choice(&self, quality: ProxyQuality, variants: &[Variant]) -> Option<ProxyChoice> {
        let has_video = variants.iter().any(|v| !v.audio_only);
        let native_hd = variants
            .iter()
            .any(|v| !v.audio_only && v.height == quality.height());
        let selected = self.pending() || matches!(self, Self::Playing { .. });
        if !has_video || (native_hd && !selected) {
            return None;
        }
        let hint = match self {
            Self::Idle => crate::i18n::format(
                "При выборе плеер попробует подключиться через прокси для просмотра в {0}.",
                &[quality.resolution()],
            ),
            Self::Connecting(tunnel, _) => match tunnel.status() {
                ProxyStatus::Connecting { attempt, progress } => {
                    crate::telegram::web_proxy::progress_label(attempt, progress)
                }
                _ => crate::i18n::text("Обновление списка качеств…").into(),
            },
            Self::Retry { .. } => crate::i18n::format("Переподключение · {0}", &[quality.label()]),
            Self::Guest(_) => format!(
                "{} · {}",
                stream::quality_relay::provider(),
                crate::i18n::text("Обновление списка качеств…")
            ),
            Self::Searching { .. } => crate::i18n::text("Обновление списка качеств…").into(),
            Self::Playing { .. } => crate::i18n::text("Ожидание сегментов эфира").into(),
            Self::Failed(error) => error.clone(),
        };
        Some(ProxyChoice { selected, hint })
    }

    pub fn start(
        &mut self,
        quality: ProxyQuality,
        address: Option<&str>,
        attempt: usize,
        ctx: &egui::Context,
        client: &HlsClient,
        channel: &str,
        codec: Option<&str>,
    ) -> Result<()> {
        *self = if let Some(address) = address {
            Self::search(
                quality,
                address.to_owned(),
                None,
                ctx,
                client,
                channel,
                codec,
                attempt,
            )
        } else if attempt == 0 {
            let (tx, rx) = mpsc::channel();
            let (ctx, channel, codec) = (ctx.clone(), channel.to_owned(), codec.map(str::to_owned));
            std::thread::spawn(move || {
                let route = stream::quality_relay::lookup(&channel, quality, codec.as_deref());
                if tx.send(route).is_ok() {
                    ctx.request_repaint();
                }
            });
            Self::Guest(rx)
        } else {
            Self::Connecting(WebProxy::for_twitch(ctx)?, attempt)
        };
        Ok(())
    }

    fn search(
        quality: ProxyQuality,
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
                stream::resolve_proxy_video(
                    quality,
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

    fn play(
        &mut self,
        route: stream::LiveRoute,
        channel: &str,
        archive: bool,
    ) -> Result<(LiveSession, Feed)> {
        let session =
            LiveSession::start_route(route, channel.to_owned(), archive, LiveDelivery::ProxyVideo)?;
        let tunnel = match self {
            Self::Searching { tunnel, .. } => tunnel.take(),
            _ => None,
        };
        *self = Self::Playing { _tunnel: tunnel };
        Ok(session)
    }

    pub fn poll(
        &mut self,
        quality: ProxyQuality,
        ctx: &egui::Context,
        normal: &HlsClient,
        channel: &str,
        codec: Option<&str>,
        archive: bool,
        proxy_address: Option<&str>,
    ) -> Option<Result<(LiveSession, Feed)>> {
        match self {
            Self::Guest(result) => match result.try_recv() {
                Ok(Ok(route)) => return Some(self.play(route, channel, archive)),
                Err(mpsc::TryRecvError::Empty) => (),
                _ => match WebProxy::for_twitch(ctx) {
                    Ok(tunnel) => {
                        *self = Self::Connecting(tunnel, 0);
                        ctx.request_repaint();
                    }
                    Err(e) => return Some(Err(e)),
                },
            },
            Self::Retry { at, attempt } => {
                let wait = at.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    let attempt = *attempt;
                    if let Err(error) =
                        self.start(quality, proxy_address, attempt, ctx, normal, channel, codec)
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
                        quality,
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
                        crate::i18n::format(
                            "Не удалось подключиться к прокси для {0}.",
                            &[quality.resolution()]
                        )
                    )))
                }
                ProxyStatus::Connecting { .. } => (),
            },
            Self::Searching {
                result, attempt, ..
            } => match result.try_recv() {
                Ok(Ok(route)) => return Some(self.play(route, channel, archive)),
                Ok(Err(error)) => {
                    let Some(delay) = crate::network_retry::after_timeout(&error, *attempt) else {
                        return Some(Err(error));
                    };
                    crate::diagnostics::log(
                        serde_json::json!({"event":"hls-proxy-connect-retry","height":quality.height(),"attempt":*attempt+1}),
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
                        crate::i18n::format(
                            "Не удалось подключиться к прокси для {0}.",
                            &[quality.resolution()]
                        )
                    )))
                }
                Err(mpsc::TryRecvError::Empty) => (),
            },
            _ => (),
        }
        None
    }
}

#[cfg(all(test, not(feature = "official-only")))]
#[test]
fn timed_out_lookup_retries_in_background_and_keeps_the_custom_proxy() {
    let client = stream::http_client(None).unwrap();
    let ctx = egui::Context::default();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (tx, result) = mpsc::channel();
    let mut state = ProxyState::Searching {
        tunnel: None,
        result,
        attempt: 0,
    };
    let timeout = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut));
    assert!(tx.send(Err(timeout)).is_ok());
    assert!(state
        .poll(
            ProxyQuality::QuadHd,
            &ctx,
            &client,
            "test",
            None,
            false,
            Some(&address)
        )
        .is_none());
    let ProxyState::Retry { at, attempt } = &mut state else {
        panic!("retry must stay selected")
    };
    assert_eq!(*attempt, 1);
    *at = Instant::now();
    assert!(state
        .poll(
            ProxyQuality::QuadHd,
            &ctx,
            &client,
            "test",
            None,
            false,
            Some(&address)
        )
        .is_none());
    assert!(matches!(
        state,
        ProxyState::Searching {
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
        if let Some(result) = state.poll(
            ProxyQuality::QuadHd,
            &ctx,
            &client,
            "test",
            None,
            false,
            Some(&address),
        ) {
            assert!(result.is_err());
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    worker.join().unwrap();
}
