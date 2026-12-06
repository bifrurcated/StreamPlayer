use super::*;
use std::sync::mpsc::{self, TryRecvError};

struct Prepared {
    variant: Variant,
    segment: Segment,
    init: Vec<u8>,
    bytes: Vec<u8>,
}

impl Prepared {
    fn fetch(client: &HlsClient, variant: Variant, startup_lag: Option<usize>) -> Result<Self> {
        let list = media_playlist(client, &variant.url)?;
        let mut complete: Vec<_> = list.segments.into_iter().filter(|s| !s.prefetch).collect();
        let index = complete
            .len()
            .checked_sub(1)
            .context(crate::i18n::text("Ожидание сегментов эфира"))?
            .saturating_sub(startup_lag.unwrap_or(0));
        let segment = complete.swap_remove(index);
        let init = match &segment.init {
            Some(resource) => read_limited(fetch_resource(client, resource)?, 4 * 1024 * 1024)?,
            None => Vec::new(),
        };
        let started = Instant::now();
        let bytes = read_limited(
            fetch_resource(client, &segment.resource)?,
            MAX_SEGMENT as u64,
        )?;
        anyhow::ensure!(
            !bytes.is_empty(),
            "{}",
            crate::i18n::text("Пустой сегмент HLS")
        );
        anyhow::ensure!(
            startup_lag.is_some()
                || started.elapsed() < Duration::from_millis(segment.duration as u64),
            "slow rendition"
        );
        Ok(Self {
            variant,
            segment,
            init,
            bytes,
        })
    }
}

enum Stage {
    Downloading(Receiver<Result<Prepared>>),
    Buffered(Prepared),
}

#[derive(Default)]
pub(super) struct RenditionSwitch {
    stage: Option<Stage>,
    applied: Option<(String, Option<Feed>)>,
    expires: Option<Instant>,
    fresh_routes: Option<(Variant, Vec<Variant>)>,
}

fn alignment(candidate: &Segment, current: &Segment) -> std::cmp::Ordering {
    match (candidate.start, current.start) {
        (Some(a), Some(b)) if a.abs_diff(b) <= 150 => std::cmp::Ordering::Equal,
        (Some(a), Some(b)) => a.cmp(&b),
        _ => candidate.sequence.cmp(&current.sequence),
    }
}

impl RenditionSwitch {
    // Keep downloading the full batch while a route is being probed. Split only
    // at a prepared segment, so the old and new playlists meet at its boundary.
    pub(super) fn batch_len(&mut self, segments: &[Segment]) -> usize {
        self.poll_preparation();
        if let Some(Stage::Buffered(candidate)) = &self.stage {
            if let Some(i) = segments
                .iter()
                .position(|s| alignment(&candidate.segment, s).is_eq())
            {
                return i.max(1);
            }
        }
        segments.len()
    }

    fn poll_preparation(&mut self) {
        if self
            .expires
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.stage = None;
            self.expires = None;
        }
        if let Some(Stage::Downloading(rx)) = &self.stage {
            match rx.try_recv() {
                Ok(Ok(prepared)) => self.stage = Some(Stage::Buffered(prepared)),
                Err(TryRecvError::Empty) => (),
                _ => self.stage = None,
            }
        }
    }

    fn at_boundary(&mut self, current: &Segment) -> Option<Prepared> {
        self.poll_preparation();
        let Some(Stage::Buffered(candidate)) = &self.stage else {
            return None;
        };
        match alignment(&candidate.segment, current) {
            std::cmp::Ordering::Greater => None,
            std::cmp::Ordering::Less => {
                self.stage = None;
                None
            }
            std::cmp::Ordering::Equal => match self.stage.take() {
                Some(Stage::Buffered(candidate)) => Some(candidate),
                _ => unreachable!(),
            },
        }
    }
}

impl LiveSession {
    pub(crate) fn prepare_upgrade(&self, client: &HlsClient, variant: &Variant) {
        let (client, variant) = (client.clone(), variant.clone());
        self.prepare_switch("hls-auto-probe", move || {
            Prepared::fetch(&client, variant, None)
        });
    }

    pub(crate) fn refresh_fixed_route(&self, client: &HlsClient, channel: &str, current: &Variant) {
        let (client, channel, current) = (client.clone(), channel.to_owned(), current.clone());
        self.prepare_switch("hls-route-probe", move || {
            let fresh = resolve(&client, &channel, true)?
                .into_iter()
                .find(|v| !v.audio_only && same_rendition(v, &current))
                .context(crate::i18n::text("Качество недоступно"))?;
            Prepared::fetch(&client, fresh, None)
        });
    }

    fn prepare_switch(
        &self,
        event: &'static str,
        prepare: impl FnOnce() -> Result<Prepared> + Send + 'static,
    ) {
        let mut switch = self.shared.rendition.lock().unwrap();
        if switch.stage.is_some() || switch.applied.is_some() {
            return;
        }
        switch.expires = Some(Instant::now() + Duration::from_secs(18));
        let (tx, rx) = mpsc::channel();
        switch.stage = Some(Stage::Downloading(rx));
        thread::spawn(move || {
            let result = prepare();
            crate::diagnostics::log(json!({"event":event,"ready":result.is_ok()}));
            let _ = tx.send(result);
        });
    }

    pub(crate) fn take_fresh_routes(&self) -> Option<(Variant, Vec<Variant>)> {
        self.shared.rendition.lock().unwrap().fresh_routes.take()
    }

    pub(crate) fn cancel_upgrade(&self) {
        self.shared.rendition.lock().unwrap().stage = None;
    }

    pub(crate) fn take_upgrade(&self) -> Option<(String, Option<Feed>)> {
        self.shared.rendition.lock().unwrap().applied.take()
    }
}

// Feed compatible MPEG-TS renditions to the same decoder. A codec or init
// change needs a new reader, primed with the new initialization and media.
impl Pump {
    pub(super) fn start_adaptive(
        &mut self,
        client: &HlsClient,
        login: &str,
        variant: &mut Variant,
        low_latency: bool,
        shared: &Shared,
        archive: &SyncSender<(Record, Vec<u8>)>,
    ) -> Result<()> {
        let lag = if low_latency { 2 } else { 3 };
        let (tx, rx) = mpsc::channel();
        let first_tx = tx.clone();
        let (primary, track) = (client.clone(), variant.clone());
        thread::spawn(move || {
            let _ = first_tx.send(Prepared::fetch(&primary, track, Some(lag)).map(|p| (p, None)));
        });
        let (first, routes) = match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(first)) => first,
            _ if cancelled(&shared.stop) => return Ok(()),
            _ => {
                // A fresh master can offer a different CDN. Race its lightest
                // video against the original request, keeping both playable.
                let mut backup = client.clone();
                backup.windows_lookup = false;
                let (login, track) = (login.to_owned(), variant.clone());
                let stop = shared.stop.clone();
                thread::spawn(move || {
                    let result = (|| -> Result<_> {
                        let routes = resolve(&backup, &login, true)?;
                        anyhow::ensure!(!cancelled(&stop), "closed");
                        let lightest = routes
                            .iter()
                            .filter(|v| !v.audio_only)
                            .min_by_key(|v| {
                                (
                                    v.height == 0,
                                    v.height,
                                    v.codec != track.codec,
                                    v.bandwidth == 0,
                                    v.bandwidth,
                                )
                            })
                            .context(crate::i18n::text("Качество недоступно"))?;
                        Ok((
                            Prepared::fetch(&backup, lightest.clone(), Some(lag))?,
                            Some(routes),
                        ))
                    })();
                    let _ = tx.send(result);
                });
                loop {
                    if cancelled(&shared.stop) {
                        return Ok(());
                    }
                    match rx.recv_timeout(READ_POLL) {
                        Ok(Ok(ready)) => break ready,
                        Err(RecvTimeoutError::Disconnected) => {
                            anyhow::bail!("{}", crate::i18n::text("Ожидание сегментов эфира"))
                        }
                        _ => {}
                    }
                }
            }
        };
        crate::diagnostics::log(
            json!({"event":"hls-auto-start","height":first.variant.height,"freshRoute":routes.is_some()}),
        );
        self.init_resource = first.segment.init.clone();
        self.init = Arc::new(first.init);
        self.segment(client, &first.segment, shared, archive, Some(first.bytes))?;
        *variant = first.variant;
        shared.rendition.lock().unwrap().fresh_routes =
            routes.map(|routes| (variant.clone(), routes));
        Ok(())
    }

    pub(super) fn switch_if_ready(
        &mut self,
        client: &Client,
        current: &Segment,
        variant: &mut Variant,
        shared: &Shared,
        archive: &SyncSender<(Record, Vec<u8>)>,
    ) -> Result<bool> {
        let candidate = shared.rendition.lock().unwrap().at_boundary(current);
        let Some(candidate) = candidate else {
            return Ok(false);
        };
        let new_reader = (candidate.variant.codec != variant.codec
            || candidate.variant.codec.is_empty()
            || self.init.as_slice() != candidate.init
            || current.discontinuity
            || candidate.segment.discontinuity)
            .then(|| shared.subscribe());
        self.init_resource = candidate.segment.init.clone();
        self.init = Arc::new(candidate.init);
        // Sequence numbers in different playlists need not agree, even when
        // their program times identify the same segment.
        self.last_sequence = candidate.segment.sequence.checked_sub(1);
        let mut segment = candidate.segment;
        segment.discontinuity = new_reader.is_some();
        shared.rendition.lock().unwrap().applied =
            Some((candidate.variant.key().to_owned(), new_reader));
        self.segment(client, &segment, shared, archive, Some(candidate.bytes))?;
        crate::diagnostics::log(
            json!({"event":if variant.height == candidate.variant.height {"hls-route-switch"} else {"hls-auto-upgrade"},"from":variant.height,"to":candidate.variant.height}),
        );
        *variant = candidate.variant;
        shared.split_media.store(true, Ordering::Release);
        *shared.download.lock().unwrap() = DownloadMonitor::default();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(height: u32, codec: &'static str) -> Variant {
        Variant {
            audio_only: false,
            name: format!("{height}p"),
            codec,
            height,
            is_source: false,
            via_proxy: false,
            id: format!("{height}"),
            url: "http://localhost/video".into(),
            bandwidth: 1_000_000,
        }
    }

    #[test]
    fn upgrade_uses_the_same_program_time_and_primes_a_new_reader_only_when_needed() {
        let client = http_client(None).unwrap();
        for codec in ["H.264", "HEVC"] {
            let shared = Shared::new(None, LiveDelivery::Adaptive { low_latency: true });
            let mut feed = shared.subscribe();
            let (archive, _rx) = sync_channel(2);
            let url = Url::parse("http://localhost/list").unwrap();
            let current = hls::playlist("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:15\n#EXT-X-PROGRAM-DATE-TIME:2025-01-01T12:00:00Z\n#EXTINF:2,\nfirst\n#EXTINF:2,\nsecond\n", &url).unwrap().segments;
            let mut segment = current[1].clone();
            segment.sequence = 250;
            let mut low = variant(360, "H.264");
            let high = variant(480, codec);
            let candidate = Prepared {
                variant: high,
                segment,
                init: Vec::new(),
                bytes: b"high".to_vec(),
            };
            shared.rendition.lock().unwrap().stage = Some(Stage::Buffered(candidate));
            let mut pump = Pump::new();
            assert!(!pump
                .switch_if_ready(&client, &current[0], &mut low, &shared, &archive)
                .unwrap());
            pump.segment(
                &client,
                &current[0],
                &shared,
                &archive,
                Some(b"low".to_vec()),
            )
            .unwrap();
            let mut first = [0; 3];
            feed.read_exact(&mut first).unwrap();
            assert_eq!(&first, b"low");
            assert!(pump
                .switch_if_ready(&client, &current[1], &mut low, &shared, &archive)
                .unwrap());
            assert_eq!(pump.last_sequence, Some(250));
            let (key, replacement) = shared.rendition.lock().unwrap().applied.take().unwrap();
            assert_eq!(key, "480");
            assert_eq!(replacement.is_some(), codec != "H.264");
            let mut video = replacement.unwrap_or(feed);
            let mut frame = [0; 4];
            video.read_exact(&mut frame).unwrap();
            assert_eq!(&frame, b"high");
        }
    }
}
