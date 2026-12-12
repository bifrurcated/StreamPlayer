mod adaptive;
mod archive;
mod cdn_route;
mod parallel_media;
pub(crate) mod quality_relay;
pub use archive::Clip as LocalClip;
mod hls;
mod windows_master;

use anyhow::{bail, Context, Result};
use archive::{Archive, Record};
use hls::{Resource, Segment};
use reqwest::blocking::{Client, Response};
use reqwest::{header, StatusCode};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{self, Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

pub(crate) const PLAYER_CLIENT: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
const ACCESS_QUERY: &str = "ed230aa1e33e07eebb8928504583da78a5173989fadfb1ac94be06a04f3cdbe9";
const MAX_PLAYLIST: u64 = 4 * 1024 * 1024;
const MAX_SEGMENT: usize = 32 * 1024 * 1024;
const READ_POLL: Duration = Duration::from_millis(50);
pub(crate) const PARALLEL_SEGMENTS: usize = 4;
const HD_REQUEST_LIMIT: usize = 8;
const HD_PREFETCH_SEGMENTS: usize = 16;
const BANDWIDTH_SAMPLES: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ProxyQuality {
    FullHd,
    QuadHd,
}

impl ProxyQuality {
    pub(crate) const ALL: [Self; 2] = [Self::QuadHd, Self::FullHd];

    pub(crate) fn other(self) -> Self {
        match self {
            Self::FullHd => Self::QuadHd,
            Self::QuadHd => Self::FullHd,
        }
    }

    pub(crate) fn height(self) -> u32 {
        match self {
            Self::FullHd => 1080,
            Self::QuadHd => 1440,
        }
    }

    pub(crate) fn group(self) -> &'static str {
        match self {
            Self::FullHd => "proxy-1080p",
            Self::QuadHd => "proxy-1440p",
        }
    }

    pub(crate) fn from_group(group: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.group() == group)
    }

    pub(crate) fn resolution(self) -> String {
        format!("{}p", self.height())
    }

    pub(crate) fn label(self) -> String {
        crate::i18n::format("{0} Proxy", &[self.resolution()])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveDelivery {
    LowLatency,
    Adaptive { low_latency: bool },
    BufferedVideo { low_latency: bool },
    Stable,
    Parallel { low_latency: bool },
    ProxyVideo,
}

pub(crate) struct LiveBuffer {
    pub(crate) max_secs: u64,
    pub(crate) pause_secs: u64,
    pub(crate) wait_at_start: bool,
}

impl LiveDelivery {
    fn parallel(self) -> bool {
        matches!(
            self,
            Self::Parallel { .. }
                | Self::ProxyVideo
                | Self::Adaptive { .. }
                | Self::BufferedVideo { .. }
        )
    }

    pub(crate) fn fixed_parallel(self) -> bool {
        matches!(self, Self::Parallel { .. } | Self::BufferedVideo { .. })
    }

    pub(crate) fn buffer(self) -> Option<LiveBuffer> {
        let (max_secs, pause_secs, wait_at_start) = match self {
            Self::LowLatency => return None,
            Self::Stable => (3, 1, true),
            Self::Adaptive { low_latency: true } => (6, 2, false),
            Self::Adaptive { low_latency: false } => (10, 3, false),
            Self::BufferedVideo { low_latency: true } => (6, 2, true),
            Self::BufferedVideo { low_latency: false } => (10, 4, true),
            Self::Parallel { low_latency: true } => (24, 2, true),
            Self::Parallel { low_latency: false } => (30, 6, true),
            Self::ProxyVideo => (24, 2, true),
        };
        Some(LiveBuffer {
            max_secs,
            pause_secs,
            wait_at_start,
        })
    }

    pub(crate) fn catch_up_floor(self) -> Option<f64> {
        match self {
            Self::LowLatency | Self::Stable => None,
            Self::ProxyVideo => Some(9.),
            _ => self.buffer().map(|buffer| buffer.pause_secs as f64 + 2.),
        }
    }
}

#[derive(Clone)]
pub struct Variant {
    pub(crate) audio_only: bool,
    pub name: String,
    pub codec: &'static str,
    pub height: u32,
    pub is_source: bool,
    pub(crate) via_proxy: bool,
    pub(crate) id: String,
    pub url: String,
    pub bandwidth: u64,
}

impl Variant {
    pub fn key(&self) -> &str {
        if self.is_source {
            "chunked"
        } else {
            &self.id
        }
    }

    pub fn label(&self) -> String {
        if self.is_source && self.name != crate::i18n::text("Исходное") {
            crate::i18n::format("Исходное ({0})", &[self.name.to_string()])
        } else {
            self.name.clone()
        }
    }
}

pub(crate) fn same_rendition(a: &Variant, b: &Variant) -> bool {
    a.key() == b.key() && a.id == b.id && a.height == b.height && a.codec == b.codec
}

#[derive(Clone)]
pub(crate) struct HlsClient {
    http: Client,
    proxy: Option<String>,
    windows_lookup: bool,
    relay_quality: Option<ProxyQuality>,
}

impl std::ops::Deref for HlsClient {
    type Target = Client;

    fn deref(&self) -> &Client {
        &self.http
    }
}

fn transport_builder(proxy: Option<&str>) -> Result<reqwest::blocking::ClientBuilder> {
    let mut builder = Client::builder()
        .user_agent("StreamPlayer/1.0")
        .http2_adaptive_window(true)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12));
    if let Some(address) = proxy {
        let address = crate::preferences::live_proxy(address)?
            .context(crate::i18n::text("Пустой адрес прокси HLS"))?;
        builder = builder
            .connect_timeout(Duration::from_secs(18))
            .timeout(Duration::from_secs(35))
            .proxy(
                reqwest::Proxy::all(address)
                    .context(crate::i18n::text("Некорректный HTTP-прокси HLS"))?,
            );
    }
    Ok(builder)
}

pub(crate) fn http_client(proxy: Option<&str>) -> Result<HlsClient> {
    // An explicit proxy (including via the environment) owns the entire route.
    // WinHTTP uses Windows proxy settings, not the HTTP(S)_PROXY convention.
    let windows_lookup = proxy.is_none()
        && ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]
            .iter()
            .all(|key| std::env::var_os(key).is_none_or(|v| v.is_empty()));
    Ok(HlsClient {
        http: transport_builder(proxy)?.build()?,
        relay_quality: None,
        proxy: proxy.map(str::to_owned),
        windows_lookup,
    })
}

fn http(result: reqwest::Result<Response>) -> Result<Response> {
    let response = result.map_err(reqwest::Error::without_url)?;
    match response.status() {
        StatusCode::NOT_FOUND => bail!(
            "{}",
            crate::i18n::text("Эфир офлайн или запись недоступна (HTTP 404)")
        ),
        StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => bail!(
            "{}",
            crate::i18n::format(
                "Twitch ограничил доступ к видео (HTTP {0})",
                &[(response.status().as_u16()).to_string()]
            )
        ),
        _ => Ok(response
            .error_for_status()
            .map_err(reqwest::Error::without_url)?),
    }
}

fn read_limited(response: Response, limit: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    response.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        bail!("{}", crate::i18n::text("Ответ сервера слишком велик"))
    }
    Ok(data)
}

fn text_response(response: Response) -> Result<String> {
    String::from_utf8(read_limited(response, MAX_PLAYLIST)?)
        .context(crate::i18n::text("Недопустимая кодировка плейлиста"))
}

fn validate_playback_key(key: &str, live: bool) -> Result<()> {
    if key.is_empty()
        || key.len() > 64
        || !key.bytes().all(|b| {
            if live {
                b.is_ascii_alphanumeric() || b == b'_'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        bail!(
            "{}",
            crate::i18n::text("Некорректное имя канала или ID видео")
        )
    }
    Ok(())
}

fn playback_url(client: &HlsClient, key: &str, live: bool) -> Result<Url> {
    anyhow::ensure!(!crate::OFFICIAL_ONLY, "Native HLS disabled in this build");
    validate_playback_key(key, live)?;
    // This public playback client identifies Twitch's web playback operation. It
    // is intentionally separate from the application's Helix/OAuth client ID.
    let query = json!({
        "operationName":"PlaybackAccessToken",
        "variables":{"isLive":live,"login":if live {key} else {""}, "isVod":!live,
            "vodID":if live {""} else {key}, "platform":"site","playerType":"embed"},
        "extensions":{"persistedQuery":{"version":1,"sha256Hash":ACCESS_QUERY}}
    });
    let response = http(
        client
            .post("https://gql.twitch.tv/gql")
            .header("Client-ID", PLAYER_CLIENT)
            .header(header::ORIGIN, "https://player.twitch.tv")
            .json(&query)
            .send(),
    )?;
    let result: Value = serde_json::from_slice(&read_limited(response, 256 * 1024)?)?;
    if result.get("errors").is_some() || result.get("error").is_some() {
        bail!(
            "{}",
            crate::i18n::text("Twitch отклонил запрос доступа к видео")
        )
    }
    let field = if live {
        "streamPlaybackAccessToken"
    } else {
        "videoPlaybackAccessToken"
    };
    let token = &result["data"][field];
    let signature = token["signature"]
        .as_str()
        .context(crate::i18n::text("Эфир офлайн или запись недоступна"))?;
    let value = token["value"]
        .as_str()
        .context(crate::i18n::text("Twitch не выдал токен просмотра"))?;
    let endpoint = if live {
        format!(
            "https://usher.ttvnw.net/api/v2/channel/hls/{}.m3u8",
            key.to_ascii_lowercase()
        )
    } else {
        format!("https://usher.ttvnw.net/vod/v2/{key}.m3u8")
    };
    let mut url = Url::parse(&endpoint)?;
    {
        let mut params = url.query_pairs_mut();
        params.extend_pairs([
            ("allow_source", "true"),
            ("allow_audio_only", "true"),
            ("playlist_include_framerate", "true"),
            ("multigroup_video", "true"),
            ("supported_codecs", "h264,h265,av1"),
            ("platform", "web"),
        ]);
        if live {
            params.extend_pairs([("sig", signature), ("token", value), ("fast_bread", "true")]);
        } else {
            params.extend_pairs([("nauthsig", signature), ("nauth", value)]);
        }
    }
    Ok(url)
}

fn resolve(client: &HlsClient, key: &str, live: bool) -> Result<Vec<Variant>> {
    master(client, &playback_url(client, key, live)?, live)
}

fn master(client: &HlsClient, url: &Url, live: bool) -> Result<Vec<Variant>> {
    master_with_preview(client, url, live, |_| {})
}

fn master_with_preview(
    client: &HlsClient,
    url: &Url,
    live: bool,
    preview: impl FnOnce(&[Variant]),
) -> Result<Vec<Variant>> {
    let response = http(client.get(url.clone()).send())?;
    let base = response.url().clone();
    let primary = hls::variants(&text_response(response)?, &base)?;
    if live && client.windows_lookup && needs_higher_quality(&primary) {
        if primary.iter().any(|v| !v.audio_only) {
            preview(&primary);
        }
        return Ok(hls::with_higher_qualities(primary, || {
            let result = windows_master::read(url).and_then(|body| hls::variants(&body, url));
            crate::diagnostics::log(json!({"event":"hls-windows-master",
                "ok": result.is_ok(),
                "maxHeight": result.as_ref().ok().and_then(|v|v.iter().map(|q|q.height).max()),
                "win32Error": result.as_ref().err().and_then(|e|e.downcast_ref::<io::Error>()).and_then(io::Error::raw_os_error)}));
            result
        }));
    }
    Ok(primary)
}

pub(crate) fn live_client(options: &crate::preferences::HlsSettings) -> Result<HlsClient> {
    http_client(if options.proxy_for_source {
        None
    } else {
        options.proxy.as_deref()
    })
}

pub(crate) fn needs_higher_quality(variants: &[Variant]) -> bool {
    !variants
        .iter()
        .any(|v| v.height >= ProxyQuality::QuadHd.height() || (v.is_source && v.height == 0))
}

pub(crate) fn resolve_live_with_preview(
    client: &HlsClient,
    login: &str,
    mut preview: impl FnMut(&[Variant]),
) -> Result<Vec<Variant>> {
    crate::network_retry::read(|| {
        master_with_preview(
            client,
            &playback_url(client, login, true)?,
            true,
            &mut preview,
        )
    })
}

#[cfg(test)]
fn resolve_live(client: &HlsClient, login: &str) -> Result<Vec<Variant>> {
    crate::network_retry::read(|| resolve(client, login, true))
}

fn playable_proxy_video<T>(
    quality: ProxyQuality,
    mut variants: Vec<Variant>,
    preferred_codec: Option<&str>,
    probe: impl Fn(&Variant) -> Result<T>,
) -> Result<(Variant, T)> {
    variants.retain(|v| !v.audio_only && v.height == quality.height());
    variants.sort_by_key(|v| {
        (
            preferred_codec.is_some_and(|codec| v.codec != codec),
            if v.bandwidth == 0 {
                u64::MAX
            } else {
                v.bandwidth
            },
        )
    });
    let mut error = anyhow::anyhow!(
        "{}",
        crate::i18n::format(
            "Через прокси нет доступной дорожки {0}.",
            &[quality.resolution()]
        )
    );
    for mut v in variants {
        match probe(&v) {
            Ok(route) => {
                v.via_proxy = true;
                return Ok((v, route));
            }
            Err(cause) if !crate::network_retry::is_timeout(&error) => error = cause,
            Err(_) => (),
        }
    }
    Err(error)
}

pub(crate) struct LiveRoute {
    pub client: HlsClient,
    pub variant: Variant,
    /// Alternate transport for the same signed rendition, available with bundled Tor.
    pub fallback: Option<HlsClient>,
}

pub(crate) fn resolve_proxy_video(
    quality: ProxyQuality,
    proxy: &HlsClient,
    normal: Option<&HlsClient>,
    login: &str,
    codec: Option<&str>,
) -> Result<LiveRoute> {
    let from_master = |client: &HlsClient, signed: &Url| {
        let found = master(client, signed, true)?;
        crate::diagnostics::log(
            json!({"event":"hls-proxy-qualities","requested":quality.height(),
            "videoHeights":found.iter().filter(|v| !v.audio_only).map(|v| v.height).collect::<Vec<_>>()}),
        );
        let (variant, (client, fallback)) =
            playable_proxy_video(quality, found, codec, |variant| {
                proxy_media_clients(proxy, normal, variant)
            })?;
        Ok(LiveRoute {
            client,
            variant,
            fallback,
        })
    };
    // Preserve a timed-out route when an alternate has no matching track. The
    // next attempt can recover that route even if the other one stays restricted.
    let lookup_error = |first, alternate| {
        if crate::network_retry::is_timeout(&alternate) {
            alternate
        } else {
            first
        }
    };
    let first = playback_url(proxy, login, true).and_then(|signed| {
        from_master(proxy, &signed).or_else(|error| match normal {
            Some(normal) => from_master(normal, &signed).map_err(|e| lookup_error(error, e)),
            None => Err(error),
        })
    });
    match (first, normal) {
        (Err(first), Some(normal)) => {
            // Some exits can serve the master but cannot issue playback tokens.
            playback_url(normal, login, true)
                .and_then(|signed| from_master(proxy, &signed))
                .map_err(|e| lookup_error(first, e))
        }
        (result, _) => result,
    }
}

fn proxy_media_clients(
    proxy: &HlsClient,
    normal: Option<&HlsClient>,
    variant: &Variant,
) -> Result<(HlsClient, Option<HlsClient>)> {
    let Some(normal) = normal else {
        probe_media(proxy, variant)?;
        return Ok((proxy.clone(), None));
    };
    let ordinary = probe_media(normal, variant);
    // A CDN may serve the playlist and first bytes quickly, then throttle the body.
    // A slow sample ranks the transports; it never disqualifies a playable rendition.
    let ordinary_rate = ordinary.as_ref().ok().copied();
    let direct = match ordinary {
        Ok(rate) if rate >= variant.bandwidth => true,
        Ok(rate) => probe_media(proxy, variant).map_or(true, |other| rate >= other),
        Err(direct_error) => {
            probe_media(proxy, variant).map_err(|proxy_error| {
                if crate::network_retry::is_timeout(&direct_error) {
                    direct_error
                } else {
                    proxy_error
                }
            })?;
            false
        }
    };
    crate::diagnostics::log(json!({"event":"hls-proxy-route","ordinaryMedia":direct,
        "ordinarySampleBps":ordinary_rate,"height":variant.height,"bandwidth":variant.bandwidth}));
    let (preferred, backup) = if direct {
        (normal, proxy)
    } else {
        (proxy, normal)
    };
    Ok((preferred.clone(), Some(backup.clone())))
}

fn media_playlist(client: &HlsClient, address: &str) -> Result<hls::Playlist> {
    let url = Url::parse(address)?;
    if client.relay_quality.is_some() {
        quality_relay::check_cdn(&url)?;
    }
    let response = http(client.get(url).send())?;
    let base = response.url().clone();
    let list = hls::playlist(&text_response(response)?, &base)?;
    if client.relay_quality.is_some() {
        for segment in &list.segments {
            quality_relay::check_cdn(&segment.resource.url)?;
            if let Some(init) = &segment.init {
                quality_relay::check_cdn(&init.url)?;
            }
        }
    }
    Ok(list)
}

fn probe_media(client: &HlsClient, variant: &Variant) -> Result<u64> {
    let list = media_playlist(client, &variant.url)?;
    let segment = list
        .segments
        .iter()
        .rev()
        .find(|segment| !segment.prefetch)
        .context(crate::i18n::text("Сервер перестал обновлять плейлист"))?;
    if let Some(init) = &segment.init {
        fetch_resource(client, init)?.read_exact(&mut [0; 1])?;
    }
    let started = Instant::now();
    let mut body = fetch_resource(client, &segment.resource)?;
    let mut block = [0; 16 * 1024];
    let mut received = 0;
    loop {
        let n = body.read(&mut block)?;
        received += n;
        if n == 0 || received >= 256 * 1024 || started.elapsed() >= Duration::from_secs(2) {
            break;
        }
    }
    anyhow::ensure!(received > 0, "{}", crate::i18n::text("Пустой сегмент HLS"));
    Ok((received as f64 * 8. / started.elapsed().as_secs_f64().max(0.001)) as u64)
}
pub fn resolve_vod(id: &str) -> Result<Vec<Variant>> {
    let client = http_client(None)?;
    crate::network_retry::read(|| resolve(&client, id, false))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn cancelled(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Acquire)
}

pub struct Feed {
    rx: Receiver<Vec<u8>>,
    pending: Cursor<Vec<u8>>,
    cancel: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Feed {
    fn new(rx: Receiver<Vec<u8>>, cancel: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> Self {
        Self {
            rx,
            pending: Cursor::new(Vec::new()),
            cancel,
            stop,
        }
    }
    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
}
impl Read for Feed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if cancelled(&self.cancel) || cancelled(&self.stop) {
                return Ok(0);
            }
            let size = self.pending.read(buf)?;
            if size > 0 {
                return Ok(size);
            }
            match self.rx.recv_timeout(READ_POLL) {
                Ok(chunk) => self.pending = Cursor::new(chunk),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
    }
}
impl Drop for Feed {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn stop_aware_send(
    tx: &SyncSender<Vec<u8>>,
    mut data: Vec<u8>,
    cancel: &AtomicBool,
    stop: &AtomicBool,
) -> bool {
    loop {
        if cancelled(cancel) || cancelled(stop) {
            return false;
        }
        match tx.try_send(data) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(chunk)) => {
                data = chunk;
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

#[derive(Clone)]
struct Subscriber {
    tx: SyncSender<Vec<u8>>,
    cancel: Arc<AtomicBool>,
}

struct SegmentDownload {
    started: Instant,
    duration: Duration,
    bytes: usize,
    reported: bool,
}

impl SegmentDownload {
    fn slow_bandwidth(&mut self, now: Instant, parallel: bool) -> Option<u64> {
        let elapsed = now.saturating_duration_since(self.started);
        // Prefetches can be paced by the encoder. Parallel groups contain only
        // complete segments and can be assessed more quickly against playback time.
        let deadline = if parallel {
            self.duration + Duration::from_secs(2)
        } else {
            (self.duration * 2).max(Duration::from_secs(4))
        };
        if self.reported || elapsed < deadline {
            return None;
        }
        self.reported = true;
        Some(self.bandwidth(elapsed))
    }

    fn bandwidth(&self, elapsed: Duration) -> u64 {
        let bits_per_second = self.bytes as u128 * 8_000 / elapsed.as_millis().max(1);
        // Leave room for bitrate peaks and the next playlist request.
        (bits_per_second * 4 / 5).min(u64::MAX as u128) as u64
    }
}

#[derive(Default)]
struct DownloadMonitor {
    active: Option<SegmentDownload>,
    completed_slow: Option<u64>,
    sustained: VecDeque<u64>,
    late_batches: usize,
}

impl DownloadMonitor {
    fn finish(&mut self, now: Instant, completed_media: bool, success: bool) {
        let Some(mut sample) = self.active.take() else {
            return;
        };
        let elapsed = now.saturating_duration_since(sample.started);
        if let Some(slow) = sample.slow_bandwidth(now, completed_media) {
            self.completed_slow = Some(slow);
        }
        if !completed_media {
            self.sustained.clear();
            return;
        }
        if !success || sample.reported || elapsed >= sample.duration {
            self.sustained.clear();
            self.late_batches += 1;
            if self.late_batches >= 2 && !sample.reported {
                self.completed_slow = Some(sample.bandwidth(elapsed));
            }
        } else {
            self.late_batches = 0;
            if self.sustained.len() == BANDWIDTH_SAMPLES {
                self.sustained.pop_front();
            }
            self.sustained.push_back(sample.bandwidth(elapsed));
        }
    }

    fn sustained_bandwidth(&self) -> Option<u64> {
        (self.sustained.len() == BANDWIDTH_SAMPLES)
            .then(|| self.sustained.iter().copied().min())
            .flatten()
    }
}

struct Shared {
    delivery: LiveDelivery,
    subscriber: Mutex<Option<Subscriber>>,
    resync: AtomicBool,
    archive: Option<Archive>,
    stop: Arc<AtomicBool>,
    finished: AtomicBool,
    archive_finished: AtomicBool,
    status: Mutex<String>,
    download: Mutex<DownloadMonitor>,
    split_media: AtomicBool,
    rendition: Mutex<adaptive::RenditionSwitch>,
}
impl Shared {
    fn new(archive: Option<Archive>, delivery: LiveDelivery) -> Self {
        Self {
            delivery,
            subscriber: Mutex::new(None),
            resync: AtomicBool::new(false),
            archive,
            stop: Arc::new(AtomicBool::new(false)),
            finished: AtomicBool::new(false),
            archive_finished: AtomicBool::new(false),
            status: Mutex::new(crate::i18n::text("Подключение…").into()),
            download: Mutex::default(),
            split_media: AtomicBool::new(true),
            rendition: Mutex::default(),
        }
    }
    fn subscribe(&self) -> Feed {
        let (tx, rx) = sync_channel(if self.delivery.parallel() { 512 } else { 128 });
        let cancel = Arc::new(AtomicBool::new(false));
        let mut subscriber = self.subscriber.lock().unwrap();
        self.resync.store(false, Ordering::Release);
        let old = if self.finished.load(Ordering::Acquire) {
            None
        } else {
            subscriber.replace(Subscriber {
                tx,
                cancel: cancel.clone(),
            })
        };
        if let Some(old) = old {
            old.cancel.store(true, Ordering::Release);
        }
        Feed::new(rx, cancel, self.stop.clone())
    }
    fn status(&self, msg: impl Into<String>) {
        *self.status.lock().unwrap() = msg.into();
    }

    fn download_started(&self, duration: i64) {
        self.download.lock().unwrap().active = Some(SegmentDownload {
            started: Instant::now(),
            duration: Duration::from_millis(duration as u64),
            bytes: 0,
            reported: false,
        });
    }

    fn download_progress(&self, bytes: usize) {
        if let Some(active) = &mut self.download.lock().unwrap().active {
            active.bytes += bytes;
        }
    }

    fn download_finished(&self, completed_media: bool, success: bool) {
        self.download
            .lock()
            .unwrap()
            .finish(Instant::now(), completed_media, success);
    }

    // Only invalidate the reader which saw the rejected bytes; a concurrent
    // seek or return-to-live may already have installed a fresh one.
    fn reset_reader(&self, reader: &Arc<AtomicBool>) {
        let mut slot = self.subscriber.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(&s.cancel, reader) && !cancelled(&s.cancel))
        {
            reader.store(true, Ordering::Release);
            slot.take();
            self.resync.store(true, Ordering::Release);
        }
    }
}

pub struct LiveSession {
    shared: Arc<Shared>,
}
impl LiveSession {
    #[cfg(test)]
    fn start(login: String, variant: Variant) -> Result<(Self, Feed)> {
        Self::start_with_options(
            http_client(None)?,
            login,
            variant,
            true,
            LiveDelivery::LowLatency,
        )
    }
    pub fn start_with_options(
        client: HlsClient,
        login: String,
        variant: Variant,
        archive: bool,
        delivery: LiveDelivery,
    ) -> Result<(Self, Feed)> {
        Self::start_route(
            LiveRoute {
                client,
                variant,
                fallback: None,
            },
            login,
            archive,
            delivery,
        )
    }

    pub(crate) fn start_route(
        route: LiveRoute,
        login: String,
        archive: bool,
        delivery: LiveDelivery,
    ) -> Result<(Self, Feed)> {
        let archive = if archive { Archive::new().ok() } else { None };
        let shared = Arc::new(Shared::new(archive, delivery));
        let feed = shared.subscribe();
        let (tx, rx) = sync_channel(3);
        if shared.archive.is_some() {
            let state = shared.clone();
            thread::spawn(move || {
                state.archive.as_ref().unwrap().writer(rx, &state.stop);
                state.archive_finished.store(true, Ordering::Release);
            });
        }
        let runner = shared.clone();
        thread::spawn(move || {
            run(route, login, &runner, tx);
            runner.finished.store(true, Ordering::Release);
            runner.subscriber.lock().unwrap().take();
        });
        Ok((Self { shared }, feed))
    }
    pub fn live(&self) -> Feed {
        self.shared.subscribe()
    }
    pub(crate) fn delivery(&self) -> LiveDelivery {
        self.shared.delivery
    }
    pub fn take_resync(&self) -> bool {
        self.shared.resync.swap(false, Ordering::AcqRel)
    }
    pub fn take_slow_bandwidth(&self) -> Option<u64> {
        let mut monitor = self.shared.download.lock().unwrap();
        monitor.completed_slow.take().or_else(|| {
            monitor
                .active
                .as_mut()?
                .slow_bandwidth(Instant::now(), self.shared.delivery.parallel())
        })
    }
    pub fn sustained_bandwidth(&self) -> Option<u64> {
        self.shared.download.lock().unwrap().sustained_bandwidth()
    }
    pub fn rewind(&self, unix_ms: i64) -> Result<(i64, Feed)> {
        self.shared
            .archive
            .as_ref()
            .context(crate::i18n::text("Локальная история недоступна"))?
            .rewind(unix_ms, self.shared.clone())
    }
    pub fn ranges(&self) -> Vec<(i64, i64)> {
        self.shared
            .archive
            .as_ref()
            .map(Archive::ranges)
            .unwrap_or_default()
    }
    pub fn clip(&self, end: Option<i64>) -> Result<LocalClip> {
        self.shared
            .archive
            .as_ref()
            .context(crate::i18n::text("Локальная история недоступна"))?
            .clip(end)
    }
    pub fn next_cached_start(&self, time: i64) -> Option<i64> {
        self.shared.archive.as_ref()?.next_start(time)
    }
    pub fn status(&self) -> String {
        self.shared.status.lock().unwrap().clone()
    }
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Release);
    }
}
impl Drop for LiveSession {
    fn drop(&mut self) {
        self.stop()
    }
}

fn fetch_resource(client: &Client, resource: &Resource) -> Result<Response> {
    let mut request = client.get(resource.url.clone());
    if let Some((start, len)) = resource.range {
        request = request.header(header::RANGE, format!("bytes={start}-{}", start + len - 1));
    }
    let response = http(request.send())?;
    if resource.range.is_some() && response.status() != StatusCode::PARTIAL_CONTENT {
        bail!(
            "{}",
            crate::i18n::text("Сервер не поддержал запрос диапазона HLS")
        )
    }
    Ok(response)
}

struct Pump {
    last_sequence: Option<u64>,
    last_start: Option<i64>,
    last_duration: i64,
    last_sender: Option<Arc<AtomicBool>>,
    init_resource: Option<Resource>,
    init: Arc<Vec<u8>>,
    record_id: u64,
}
impl Pump {
    fn new() -> Self {
        Self {
            last_sequence: None,
            last_start: None,
            last_duration: 0,
            last_sender: None,
            init_resource: None,
            init: Arc::new(Vec::new()),
            record_id: 0,
        }
    }

    fn segment(
        &mut self,
        client: &Client,
        s: &Segment,
        shared: &Shared,
        archive: &SyncSender<(Record, Vec<u8>)>,
        completed: Option<Vec<u8>>,
    ) -> Result<()> {
        if cancelled(&shared.stop) {
            return Ok(());
        }
        if completed.as_ref().is_some_and(Vec::is_empty) {
            bail!("{}", crate::i18n::text("Пустой сегмент HLS"))
        }
        let map_changed = self.init_resource != s.init;
        if map_changed {
            let data = match &s.init {
                Some(init) => read_limited(fetch_resource(client, init)?, 4 * 1024 * 1024)?,
                None => Vec::new(),
            };
            self.init = Arc::new(data);
            self.init_resource = s.init.clone();
        }
        let streaming = completed.is_none();
        let mut body: Box<dyn Read + '_> = match completed.as_deref() {
            Some(bytes) => Box::new(Cursor::new(bytes)),
            None => Box::new(fetch_resource(client, &s.resource)?),
        };
        let gap = self
            .last_sequence
            .is_some_and(|n| n.checked_add(1) != Some(s.sequence));
        let start = s
            .start
            .or_else(|| {
                self.last_start
                    .filter(|_| !gap)
                    .map(|t| t + self.last_duration)
            })
            .unwrap_or_else(|| now_ms() - if s.prefetch { 0 } else { s.duration });
        // Once bytes are handed to the decoder this sequence must never be replayed.
        self.last_sequence = Some(s.sequence);
        self.last_start = Some(start);
        self.last_duration = s.duration;
        self.record_id += 1;
        let id = self.record_id;
        let mut target = shared
            .subscriber
            .lock()
            .unwrap()
            .clone()
            .filter(|sub| !cancelled(&sub.cancel));
        let same_reader = target
            .as_ref()
            .zip(self.last_sender.as_ref())
            .is_some_and(|(sub, old)| Arc::ptr_eq(&sub.cancel, old));
        if same_reader && (map_changed || gap || s.discontinuity) {
            shared.reset_reader(&target.as_ref().unwrap().cancel);
            target = None;
        }
        let needs_init = map_changed
            || gap
            || s.discontinuity
            || target.as_ref().is_some_and(|sub| {
                self.last_sender
                    .as_ref()
                    .is_none_or(|last| !Arc::ptr_eq(last, &sub.cancel))
            });
        if needs_init && !self.init.is_empty() {
            send_live(&mut target, self.init.as_ref().clone(), shared);
        }
        let mut block = [0; 32 * 1024];
        let mut saved = (streaming && shared.archive.is_some()).then(Vec::new);
        let mut received = 0usize;
        loop {
            if cancelled(&shared.stop) {
                return Ok(());
            }
            let n = match body.read(&mut block) {
                Ok(count) => count,
                Err(error) => {
                    if let Some(sub) = &target {
                        shared.reset_reader(&sub.cancel)
                    }
                    return Err(error).context(crate::i18n::text("Оборвана загрузка сегмента"));
                }
            };
            if n == 0 {
                break;
            }
            if received == 0 {
                shared.status(if shared.archive.is_some() {
                    crate::i18n::text("В эфире")
                } else {
                    crate::i18n::text("В эфире · локальная история недоступна")
                });
            }
            received += n;
            if streaming {
                shared.download_progress(n);
            }
            if target.is_some() {
                send_live(&mut target, block[..n].to_vec(), shared);
            }
            if received > MAX_SEGMENT {
                saved = None
            }
            if let Some(data) = &mut saved {
                data.extend_from_slice(&block[..n]);
            }
        }
        if received == 0 {
            bail!("{}", crate::i18n::text("Пустой сегмент HLS"))
        }
        self.last_sender = target.map(|sub| sub.cancel);
        drop(body);
        // The parallel downloader already owns the entire segment. Reuse that
        // allocation when passing it to the archive writer.
        if let Some(data) = completed.or(saved).filter(|_| shared.archive.is_some()) {
            let record = Record {
                id,
                start,
                duration: s.duration,
                init: self.init.clone(),
                discontinuity: gap || s.discontinuity,
            };
            // A slow or full disk may create a gap in local history, never a live stall.
            let _ = archive.try_send((record, data));
        }
        Ok(())
    }

    fn batch(
        &mut self,
        client: &Client,
        segments: &[Segment],
        variant: &Variant,
        shared: &Shared,
        archive: &SyncSender<(Record, Vec<u8>)>,
    ) -> Result<()> {
        shared.download_started(segments.iter().map(|segment| segment.duration).sum());
        let lanes = (HD_REQUEST_LIMIT / segments.len()).clamp(1, 4);
        let fetch = |segment: &Segment| {
            // Limit requests across the whole batch and leave small, prefetched
            // and HLS byte-range resources on their existing download path.
            let estimate = u128::from(variant.bandwidth) * segment.duration.max(0) as u128 / 8000;
            if lanes > 1
                && variant.height >= 1080
                && !segment.prefetch
                && segment.resource.range.is_none()
                && estimate >= 1024 * 1024
                && shared.split_media.load(Ordering::Acquire)
            {
                let prefix = (estimate / lanes as u128).clamp(128 * 1024, 512 * 1024) as usize;
                parallel_media::download(client, &segment.resource, shared, lanes, prefix)
            } else {
                download_completed(client, &segment.resource, shared)
            }
        };
        let result = if let [segment] = segments {
            if shared.delivery.parallel() {
                // Keep small network reads from exhausting the decoder queue during a burst.
                fetch(segment)
                    .and_then(|data| self.segment(client, segment, shared, archive, Some(data)))
            } else {
                self.segment(client, segment, shared, archive, None)
            }
        } else {
            thread::scope(|scope| {
                let mut pending = segments.iter();
                let mut downloads = VecDeque::new();
                let start_download = |segment| scope.spawn(move || fetch(segment));
                for segment in pending.by_ref().take(HD_REQUEST_LIMIT) {
                    downloads.push_back(start_download(segment));
                }
                for segment in segments {
                    if cancelled(&shared.stop) {
                        break;
                    }
                    let data = downloads.pop_front().unwrap().join().map_err(|_| {
                        anyhow::anyhow!("{}", crate::i18n::text("Оборвана загрузка сегмента"))
                    })??;
                    if let Some(next) = pending.next() {
                        downloads.push_back(start_download(next));
                    }
                    self.segment(client, segment, shared, archive, Some(data))?;
                }
                Ok(())
            })
        };
        shared.download_finished(segments.iter().all(|s| !s.prefetch), result.is_ok());
        result
    }
}

fn download_completed(client: &Client, resource: &Resource, shared: &Shared) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let started = Instant::now();
    if let Err(error) = read_media_bytes(client, resource, shared, &mut bytes) {
        // No bytes have reached the decoder. A short retry on this resource
        // preserves successful downloads in the same parallel batch.
        let transient = error.chain().any(|e| {
            e.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                e.is_timeout()
                    || e.is_body()
                    || e.is_decode()
                    || e.is_connect()
                    || e.status().is_some_and(|s| s.is_server_error())
            }) || e.downcast_ref::<io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::BrokenPipe
                )
            })
        });
        if !transient || cancelled(&shared.stop) || started.elapsed() >= Duration::from_secs(2) {
            return Err(error);
        }
        if let Some(active) = &mut shared.download.lock().unwrap().active {
            active.bytes = active.bytes.saturating_sub(bytes.len());
        }
        bytes.clear();
        wait(&shared.stop, 100);
        if !cancelled(&shared.stop) {
            read_media_bytes(client, resource, shared, &mut bytes)?;
        }
    }
    Ok(bytes)
}

fn read_media_bytes(
    client: &Client,
    resource: &Resource,
    shared: &Shared,
    bytes: &mut Vec<u8>,
) -> Result<()> {
    read_media_response(fetch_resource(client, resource)?, shared, bytes)
}

fn read_media_response(mut body: Response, shared: &Shared, bytes: &mut Vec<u8>) -> Result<()> {
    let length = body.content_length();
    if let Some(length) = length {
        anyhow::ensure!(
            length <= MAX_SEGMENT as u64,
            "{}",
            crate::i18n::text("Ответ сервера слишком велик")
        );
        bytes.reserve(length as usize);
    }
    let mut block = [0; 32 * 1024];
    while !cancelled(&shared.stop) {
        let n = body.read(&mut block)?;
        if n == 0 {
            if bytes.is_empty() || length.is_some_and(|l| l != bytes.len() as u64) {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    crate::i18n::text("Оборвана загрузка сегмента"),
                )
                .into());
            }
            break;
        }
        if bytes.len() + n > MAX_SEGMENT {
            bail!("{}", crate::i18n::text("Ответ сервера слишком велик"));
        }
        bytes.extend_from_slice(&block[..n]);
        shared.download_progress(n);
    }
    Ok(())
}

fn send_live(target: &mut Option<Subscriber>, data: Vec<u8>, shared: &Shared) {
    let Some(s) = target.as_ref() else {
        return;
    };
    let mut chunk = data;
    let start = Instant::now();
    while !cancelled(&s.cancel) && !cancelled(&shared.stop) {
        match s.tx.try_send(chunk) {
            Ok(()) => return,
            Err(TrySendError::Full(data))
                if shared.delivery == LiveDelivery::ProxyVideo
                    || (shared.delivery.fixed_parallel()
                        && start.elapsed() < Duration::from_secs(8))
                    || (matches!(shared.delivery, LiveDelivery::Adaptive { .. })
                        && start.elapsed() < Duration::from_secs(2)) =>
            {
                chunk = data;
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => break,
        }
    }
    shared.reset_reader(&s.cancel);
    *target = None;
}

fn wait(stop: &AtomicBool, ms: u64) {
    let mut remaining = ms;
    while remaining > 0 && !cancelled(stop) {
        let step = remaining.min(50);
        thread::sleep(Duration::from_millis(step));
        remaining -= step;
    }
}

fn next_segment(segments: &[Segment], last: Option<u64>, last_start: Option<i64>) -> usize {
    let edge = || {
        segments
            .iter()
            .position(|s| s.prefetch)
            .unwrap_or(segments.len() - 1)
    };
    let Some(previous) = last else { return edge() };
    let first = &segments[0];
    let newest = &segments[segments.len() - 1];
    // A fresh broadcast may restart numbering. An advancing program clock
    // distinguishes it from an old playlist returned by an intermediary.
    let restarted =
        newest.sequence < previous && newest.start.zip(last_start).is_some_and(|(a, b)| a > b);
    if restarted || first.sequence > previous.saturating_add(1) {
        return edge();
    }
    segments
        .iter()
        .position(|s| s.sequence > previous)
        .unwrap_or(segments.len())
}

fn reserve_start(segments: &[Segment], mut start: usize, target_ms: i64, limit: usize) -> usize {
    let earliest = (start + 1).saturating_sub(limit);
    let mut available_ms = segments[start].duration;
    while start > earliest && available_ms < target_ms {
        start -= 1;
        available_ms += segments[start].duration;
    }
    start
}

fn run(route: LiveRoute, login: String, shared: &Shared, archive: SyncSender<(Record, Vec<u8>)>) {
    let LiveRoute {
        mut client,
        mut variant,
        mut fallback,
    } = route;
    // Parallel requests on a single HTTP/2 connection share congestion and loss.
    // Use independent pooled connections for fixed HD, retaining the original
    // negotiated client as a fallback on the very same proxy configuration.
    if matches!(shared.delivery, LiveDelivery::Parallel { .. })
        && variant.height >= 1080
        && fallback.is_none()
    {
        if let Ok(http1) =
            transport_builder(client.proxy.as_deref()).and_then(|b| Ok(b.http1_only().build()?))
        {
            fallback = Some(client.clone());
            client.http = http1;
        }
    }
    let mut pump = Pump::new();
    if let LiveDelivery::Adaptive { low_latency } = shared.delivery {
        if pump
            .start_adaptive(&client, &login, &mut variant, low_latency, shared, &archive)
            .is_err()
        {
            // Continue with the normal retry and adaptive downgrade logic.
            shared.download.lock().unwrap().completed_slow = Some(0);
        }
    }
    let mut url = variant.url.clone();
    let adaptive = matches!(shared.delivery, LiveDelivery::Adaptive { .. });
    let buffered = matches!(shared.delivery, LiveDelivery::BufferedVideo { .. });
    let parallel = shared.delivery.parallel();
    let can_switch = adaptive || shared.delivery.fixed_parallel();
    let fixed_hd = matches!(
        shared.delivery,
        LiveDelivery::Parallel { .. } | LiveDelivery::ProxyVideo
    ) && variant.height >= 1080;
    let hd_low_latency = shared.delivery == (LiveDelivery::Parallel { low_latency: true });
    // Read-ahead capacity and distance from live at startup are independent.
    let reserve_ms = match shared.delivery {
        LiveDelivery::Parallel { low_latency: true } => 4_000,
        LiveDelivery::Parallel { low_latency: false } => 16_000,
        LiveDelivery::ProxyVideo => 12_000,
        LiveDelivery::BufferedVideo { low_latency: true } => 6_000,
        LiveDelivery::BufferedVideo { low_latency: false } => 10_000,
        _ => 0,
    };
    let batch = if fixed_hd {
        HD_PREFETCH_SEGMENTS
    } else if parallel {
        PARALLEL_SEGMENTS
    } else {
        1
    };
    let mut failures = 0u32;
    let mut cdn_route = cdn_route::CdnRoute::default();
    let mut relay_refresh_after = Instant::now();
    let mut progress = Instant::now();
    while !cancelled(&shared.stop) {
        let poll_started = Instant::now();
        let update = (|| -> Result<(bool, u64)> {
            let mut list = media_playlist(&client, &url)?;
            // In fixed 720p an unfinished segment can hold up the whole batch
            // before the decoder has any ready video. Start on published media.
            let completed_only = !buffered || variant.height >= 720;
            if shared.delivery != LiveDelivery::LowLatency && completed_only && !list.ended {
                list.segments.retain(|s| !s.prefetch);
                if let LiveDelivery::Adaptive { low_latency } = shared.delivery {
                    // Keep a small lead for preparing the next rendition at the same program time.
                    let lag = if low_latency { 1 } else { 2 };
                    list.segments
                        .truncate(list.segments.len().saturating_sub(lag).max(1));
                } else if !buffered && !hd_low_latency && list.segments.len() > 1 {
                    list.segments.pop();
                }
            }
            if list.segments.is_empty() {
                if list.ended {
                    return Ok((true, 0));
                }
                bail!("{}", crate::i18n::text("Ожидание сегментов эфира"))
            }
            let using_hint = if buffered && !list.ended && list.segments.last().unwrap().prefetch {
                // The first hint is already being produced. The following hint
                // can block until Twitch starts encoding the next segment.
                let first_hint = list.segments.iter().position(|s| s.prefetch).unwrap();
                list.segments.truncate(first_hint + 1);
                true
            } else {
                false
            };
            let mut start = next_segment(&list.segments, pump.last_sequence, pump.last_start);
            let missed_window = pump
                .last_sequence
                .is_some_and(|n| list.segments[0].sequence > n.saturating_add(1));
            if !using_hint
                && parallel
                && (pump.last_sequence.is_none() || (missed_window && (fixed_hd || buffered)))
            {
                // Start behind the edge so several completed segments can fill the cache.
                start = if adaptive {
                    start.saturating_sub(1)
                } else if fixed_hd || buffered {
                    reserve_start(&list.segments, start, reserve_ms, batch)
                } else {
                    start.saturating_sub(2 * PARALLEL_SEGMENTS - 1)
                };
            }
            let target = list.segments.last().unwrap().duration as u64;
            if start == list.segments.len()
                && !list.ended
                && progress.elapsed() > Duration::from_millis((target * 4).max(12_000))
            {
                bail!(
                    "{}",
                    crate::i18n::text("Сервер перестал обновлять плейлист")
                )
            }
            let ready = &list.segments[start..];
            if !list.ended
                && variant.height >= 720
                && shared.delivery.fixed_parallel()
                && !variant.via_proxy
                && pump.last_sequence.is_none()
            {
                if let Some(host) = ready
                    .first()
                    .and_then(|segment| cdn_route::direct_host(&client, &segment.resource.url))
                {
                    if cdn_route.check_startup(&client, host, &list.segments) {
                        // Open a fresh live edge after the speed check, not the older sample.
                        return Ok((false, 0));
                    }
                }
            }
            if (fixed_hd || buffered) && pump.last_sequence.is_none() {
                let first_program_ms = ready.first().and_then(|segment| segment.start);
                let completed_ms = ready
                    .iter()
                    .filter(|s| !s.prefetch)
                    .map(|s| s.duration)
                    .sum::<i64>();
                crate::diagnostics::log(
                    json!({"event":"hls-start-reserve","height":variant.height,
                    "completedMs":completed_ms,"firstProgramMs":first_program_ms}),
                );
            }
            let delay = (target / 4).clamp(150, 1000);
            // The proxy can fill its larger cache in batches. With a shorter
            // buffer, consume completed segments as they appear.
            let ready = if !adaptive
                && !buffered
                && parallel
                && variant.height < 1080
                && !list.ended
                && list.segments.len() >= batch
            {
                if ready.len() < batch
                    && progress.elapsed() < Duration::from_millis(target * batch as u64)
                {
                    return Ok((false, delay));
                }
                if ready.len() >= batch {
                    &ready[..ready.len() / batch * batch]
                } else {
                    ready
                }
            } else {
                ready
            };
            let mut remaining = ready;
            while !remaining.is_empty() {
                let cdn_host = if variant.height >= 720
                    && !variant.via_proxy
                    && shared.delivery.fixed_parallel()
                {
                    cdn_route::direct_host(&client, &remaining[0].resource.url)
                } else {
                    None
                };
                // Reassess a slow direct CDN after a small group, even during backfill.
                // Small groups also leave capacity for byte-range reads on large segments.
                let limit = cdn_host
                    .map_or(batch, |_| PARALLEL_SEGMENTS)
                    .min(remaining.len());
                let len = if can_switch {
                    shared
                        .rendition
                        .lock()
                        .unwrap()
                        .batch_len(&remaining[..limit])
                } else {
                    limit
                };
                let (segments, rest) = remaining.split_at(len);
                remaining = rest;
                if cancelled(&shared.stop) {
                    return Ok((true, 0));
                }
                if can_switch
                    && pump.switch_if_ready(
                        &client,
                        &segments[0],
                        &mut variant,
                        shared,
                        &archive,
                    )?
                {
                    url.clone_from(&variant.url);
                    progress = Instant::now();
                    return Ok((false, 0));
                }
                let media_client = if let Some(host) = cdn_host {
                    cdn_route.client(&client, host, &list.segments)
                } else {
                    &client
                };
                let started = Instant::now();
                let result = pump.batch(media_client, segments, &variant, shared, &archive);
                let elapsed = started.elapsed();
                let media_ms = segments.iter().map(|s| s.duration).sum::<i64>();
                if cdn_host.is_some() {
                    cdn_route.observe(&result, elapsed, media_ms);
                }
                result?;
                if variant.height >= 1080 || buffered {
                    crate::diagnostics::log(
                        json!({"event":"hls-video-batch","height":variant.height,"viaProxy":variant.via_proxy,
                        "segments":segments.len(),"mediaMs":media_ms,
                        "elapsedMs":elapsed.as_millis() as u64}),
                    );
                }
                progress = Instant::now();
            }
            let prefetch = !ready.is_empty() && list.segments.last().unwrap().prefetch;
            // Time spent fetching media counts towards the polling interval.
            // After a slow batch the next playlist is often already available.
            let delay = if buffered && prefetch {
                0
            } else if parallel && !ready.is_empty() {
                delay.saturating_sub(poll_started.elapsed().as_millis() as u64)
            } else if prefetch {
                25
            } else {
                delay
            };
            Ok((list.ended, delay))
        })();
        match update {
            Ok((true, _)) => {
                shared.status(crate::i18n::text("Эфир завершён"));
                return;
            }
            Ok((false, delay)) => {
                failures = 0;
                wait(&shared.stop, delay);
            }
            Err(err) => {
                failures = failures.saturating_add(1);
                crate::diagnostics::log(
                    json!({"event":"hls-transfer-failed","attempt":failures,"height":variant.height,"timeout":crate::network_retry::is_timeout(&err)}),
                );
                if can_switch {
                    let mut monitor = shared.download.lock().unwrap();
                    monitor.sustained.clear();
                    if failures >= 2 {
                        monitor.completed_slow.get_or_insert(0);
                    }
                }
                shared.status(crate::i18n::format(
                    "Переподключение · {0}",
                    &[err.to_string()],
                ));
                pump.last_sender = None;
                if let Some(alternate) = &mut fallback {
                    std::mem::swap(&mut client, alternate);
                    shared.split_media.store(true, Ordering::Release);
                    crate::diagnostics::log(
                        json!({"event":if variant.via_proxy {"hls-proxy-media-retry"} else {"hls-transport-retry"},"height":variant.height,"attempt":failures}),
                    );
                    if failures == 1 {
                        continue;
                    }
                }
                if failures >= 3 && !cancelled(&shared.stop) {
                    if let Some(quality) = client.relay_quality {
                        if Instant::now() >= relay_refresh_after {
                            relay_refresh_after = Instant::now() + Duration::from_secs(30);
                            if let Ok(next) = quality_relay::track(
                                &client,
                                &login,
                                quality,
                                Some(variant.codec),
                                Some(&variant),
                            ) {
                                url.clone_from(&next.url);
                                variant = next;
                                shared.split_media.store(true, Ordering::Release);
                            }
                        }
                    } else if let Ok(variants) = resolve(&client, &login, true) {
                        if let Some(next) = variants.iter().find(|v| {
                            if fixed_hd || variant.via_proxy {
                                same_rendition(v, &variant)
                            } else {
                                v.key() == variant.key()
                            }
                        }) {
                            url.clone_from(&next.url);
                            variant.url.clone_from(&next.url);
                            shared.split_media.store(true, Ordering::Release);
                        } else {
                            shared.status(crate::i18n::format(
                                "Выбранное качество {0} временно недоступно",
                                &[variant.label().to_string()],
                            ));
                        }
                    }
                }
                wait(&shared.stop, 250 * (1u64 << failures.min(4)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::channel;

    #[test]
    fn startup_reserve_uses_playable_time_within_the_segment_limit() {
        let base = Url::parse("http://localhost/live/").unwrap();
        let list = hls::playlist(
            "#EXTM3U\n#EXTINF:3,\na\n#EXTINF:2,\nb\n#EXTINF:1,\nc\n#EXTINF:2,\nd\n",
            &base,
        )
        .unwrap();
        assert_eq!(reserve_start(&list.segments, 3, 5_000, 4), 1);
        assert_eq!(reserve_start(&list.segments, 3, 5_000, 2), 2);
        assert_eq!(reserve_start(&list.segments, 1, 30_000, 4), 0);
    }

    #[test]
    fn slow_segment_can_report_bandwidth_before_the_download_finishes() {
        let now = Instant::now();
        let mut timed = SegmentDownload {
            started: now,
            duration: Duration::from_secs(2),
            bytes: 200_000,
            reported: false,
        };
        assert_eq!(
            timed.slow_bandwidth(now + Duration::from_secs(3), false),
            None
        );
        assert_eq!(
            timed.slow_bandwidth(now + Duration::from_secs(4), false),
            Some(320_000)
        );
        assert_eq!(
            timed.slow_bandwidth(now + Duration::from_secs(5), false),
            None
        );
    }

    #[test]
    fn parallel_bandwidth_requires_three_consecutive_batches_that_finish_on_time() {
        let now = Instant::now();
        let mut monitor = DownloadMonitor::default();
        let mut record = |seconds, bytes| {
            monitor.active = Some(SegmentDownload {
                started: now,
                duration: Duration::from_secs(8),
                bytes,
                reported: false,
            });
            monitor.finish(now + Duration::from_secs(seconds), true, true);
            monitor.sustained_bandwidth()
        };
        assert_eq!(record(4, 600_000), None);
        assert_eq!(record(4, 500_000), None);
        assert_eq!(record(4, 580_000), Some(800_000));
        assert_eq!(record(9, 500_000), None);
    }

    #[test]
    fn individual_complete_segments_measure_capacity_and_a_prefetch_breaks_the_streak() {
        let now = Instant::now();
        let mut monitor = DownloadMonitor::default();
        for (complete, expected) in [
            (true, None),
            (true, None),
            (false, None),
            (true, None),
            (true, None),
            (true, Some(3_200_000)),
        ] {
            monitor.active = Some(SegmentDownload {
                started: now,
                duration: Duration::from_secs(2),
                bytes: 250_000,
                reported: false,
            });
            monitor.finish(now + Duration::from_millis(500), complete, true);
            assert_eq!(monitor.sustained_bandwidth(), expected);
        }
    }

    fn request_line(socket: &std::net::TcpStream) -> String {
        let mut lines = BufReader::new(socket).lines();
        let request = lines.next().unwrap().unwrap();
        for line in lines {
            if line.unwrap().is_empty() {
                break;
            }
        }
        request
    }

    #[test]
    fn adaptive_start_keeps_a_slow_working_request_and_reuses_its_first_segment() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let worker = thread::spawn(move || {
            for (path, body) in [
                ("/live", "#EXTM3U\n#EXT-X-MAP:URI=\"init\"\n#EXTINF:2,\na\n#EXTINF:2,\nb\n#EXTINF:2,\nc\n#EXT-X-TWITCH-PREFETCH:later\n"),
                ("/init", "init"),
                ("/a", "first"),
            ] {
                let (mut socket, _) = server.accept().unwrap();
                assert_eq!(request_line(&socket), format!("GET {path} HTTP/1.1"));
                if path == "/a" {
                    thread::sleep(Duration::from_millis(2200));
                }
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let client = HlsClient {
            http: Client::builder().no_proxy().build().unwrap(),
            proxy: None,
            windows_lookup: false,
            relay_quality: None,
        };
        let mut variant = hls::variants(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=640x360\nlive",
            &Url::parse(&base).unwrap(),
        )
        .unwrap()
        .remove(0);
        let shared = Shared::new(None, LiveDelivery::Adaptive { low_latency: true });
        let mut reader = shared.subscribe();
        let (archive, _rx) = sync_channel(1);
        let mut pump = Pump::new();
        // The invalid login makes the backup fail locally. The original CDN
        // still completes after the deadline for starting the second attempt.
        pump.start_adaptive(&client, "-", &mut variant, true, &shared, &archive)
            .unwrap();
        let mut data = [0u8; 9];
        reader.read_exact(&mut data).unwrap();
        assert_eq!(&data, b"initfirst");
        assert_eq!(pump.last_sequence, Some(0));
        worker.join().unwrap();
    }

    #[test]
    fn rejected_proxy_tunnel_does_not_open_a_direct_connection() {
        let origin = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let target = origin.local_addr().unwrap();
        let proxy = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
        let (line_tx, line_rx) = channel();
        thread::spawn(move || {
            let (mut socket, _) = proxy.accept().unwrap();
            let line = request_line(&socket);
            socket
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            line_tx.send(line).unwrap();
        });
        let client = http_client(Some(&proxy_url)).unwrap();
        assert!(client
            .get(format!("https://{target}/stream.m3u8"))
            .timeout(Duration::from_secs(2))
            .send()
            .is_err());
        assert_eq!(
            line_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            format!("CONNECT {target} HTTP/1.1")
        );
        origin.set_nonblocking(true).unwrap();
        assert_eq!(
            origin.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn live_playlist_init_and_media_use_the_configured_proxy() {
        let proxy = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = format!("http://{}", proxy.local_addr().unwrap());
        let (done_tx, done_rx) = channel();
        thread::spawn(move || {
            for (url, body) in [
                ("http://live.invalid/list", "#EXTM3U\n#EXT-X-MAP:URI=\"http://cdn.invalid/init\"\n#EXTINF:2,\nhttp://cdn.invalid/media\n#EXT-X-ENDLIST\n"),
                ("http://cdn.invalid/init", "INIT"),
                ("http://cdn.invalid/media", "FRAME"),
            ] {
                let (mut socket, _) = proxy.accept().unwrap();
                let line = request_line(&socket);
                assert_eq!(line, format!("GET {url} HTTP/1.1"));
                write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
            done_tx.send(()).unwrap();
        });
        let client = http_client(Some(&address)).unwrap();
        let v = Variant {
            audio_only: false,
            name: "720p".into(),
            codec: "H.264",
            height: 720,
            id: "test".into(),
            is_source: false,
            via_proxy: false,
            url: "http://live.invalid/list".into(),
            bandwidth: 1,
        };
        let (_session, mut feed) = LiveSession::start_with_options(
            client,
            "test".into(),
            v,
            false,
            LiveDelivery::LowLatency,
        )
        .unwrap();
        done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut bytes = [0; 9];
        feed.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"INITFRAME");
    }

    #[test]
    fn parallel_hls_downloads_four_segments_and_feeds_them_in_playlist_order() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let (sent, served) = channel();
        thread::spawn(move || {
            let (mut list, _) = listener.accept().unwrap();
            assert_eq!(request_line(&list), "GET /list HTTP/1.1");
            let reply = |socket: &mut std::net::TcpStream, body: &str| {
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            };
            reply(
                &mut list,
                "#EXTM3U\n#EXTINF:2,\n/1\n#EXTINF:2,\n/2\n#EXTINF:2,\n/3\n#EXTINF:2,\n/4\n#EXT-X-ENDLIST\n",
            );
            let mut sockets: Vec<_> = (0..PARALLEL_SEGMENTS)
                .map(|_| {
                    let (socket, _) = listener.accept().unwrap();
                    let line = request_line(&socket);
                    let number = line
                        .split_whitespace()
                        .nth(1)
                        .unwrap()
                        .trim_start_matches('/')
                        .to_owned();
                    (number, socket)
                })
                .collect();
            sockets.sort_by(|a, b| b.0.cmp(&a.0));
            for (number, mut socket) in sockets {
                reply(&mut socket, &number);
            }
            sent.send(()).unwrap();
        });
        let mut variants = hls::variants(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=240000,RESOLUTION=284x160\n/list\n",
            &base,
        )
        .unwrap();
        let (_session, mut feed) = LiveSession::start_with_options(
            http_client(None).unwrap(),
            "test".into(),
            variants.remove(0),
            false,
            LiveDelivery::Parallel { low_latency: true },
        )
        .unwrap();
        served.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut bytes = Vec::new();
        feed.read_to_end(&mut bytes).unwrap();
        assert_eq!(&bytes, b"1234");
    }

    #[test]
    fn fixed_720p_starts_with_complete_media_when_twitch_advertises_unfinished_segments() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let (done, served) = channel();
        let server = thread::spawn(move || {
            let reply = |socket: &mut std::net::TcpStream, body: &str| {
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            };
            let (mut list, _) = listener.accept().unwrap();
            assert_eq!(request_line(&list), "GET /list HTTP/1.1");
            reply(&mut list, "#EXTM3U\n#EXTINF:2,\n/1\n#EXTINF:2,\n/2\n#EXTINF:2,\n/3\n#EXT-X-TWITCH-PREFETCH:/pending\n#EXT-X-TWITCH-PREFETCH:/next\n");
            let mut completed = Vec::new();
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().unwrap();
                let line = request_line(&socket);
                let path = line.split_whitespace().nth(1).unwrap();
                assert!(matches!(path, "/1" | "/2" | "/3"), "{line}");
                completed.push(path.to_owned());
                reply(&mut socket, &path[1..]);
            }
            completed.sort();
            assert_eq!(completed, ["/1", "/2", "/3"]);
            done.send(()).unwrap();
        });
        let variant = hls::variants(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3422999,RESOLUTION=1280x720\n/list\n",
            &base,
        )
        .unwrap()
        .remove(0);
        let (_session, mut feed) = LiveSession::start_with_options(
            http_client(None).unwrap(),
            "test".into(),
            variant,
            false,
            LiveDelivery::BufferedVideo { low_latency: true },
        )
        .unwrap();
        served.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut bytes = [0; 3];
        feed.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"123");
        server.join().unwrap();
    }

    #[test]
    fn fixed_hd_starts_the_next_request_while_earlier_downloads_are_still_running() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = Url::parse("http://media.invalid/").unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let (done, served) = channel();
        thread::spawn(move || {
            let reply = |socket: &mut std::net::TcpStream, body: &str| {
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            };
            let accept = || {
                let (socket, _) = listener.accept().unwrap();
                let line = request_line(&socket);
                let absolute = Url::parse(line.split_whitespace().nth(1).unwrap()).unwrap();
                assert_eq!(absolute.host_str(), Some("media.invalid"));
                (absolute.path().trim_start_matches('/').to_owned(), socket)
            };
            let (path, mut list) = accept();
            assert_eq!(path, "list");
            let mut body = String::from("#EXTM3U\n");
            for number in 1..=HD_REQUEST_LIMIT + 1 {
                body.push_str(&format!("#EXTINF:1,\n/{number}\n"));
            }
            body.push_str("#EXT-X-ENDLIST\n");
            reply(&mut list, &body);
            let mut active = (0..HD_REQUEST_LIMIT).map(|_| accept()).collect::<Vec<_>>();
            let first = active.iter().position(|(p, _)| p == "1").unwrap();
            reply(&mut active[first].1, "1");
            let (n, mut next) = accept();
            assert_eq!(n, (HD_REQUEST_LIMIT + 1).to_string());
            reply(&mut next, &n);
            active.swap_remove(first);
            for (n, mut socket) in active {
                reply(&mut socket, &n);
            }
            done.send(()).unwrap();
        });
        let variant = hls::variants(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=1920x1080\n/list\n",
            &base,
        )
        .unwrap()
        .remove(0);
        let (_session, mut feed) = LiveSession::start_with_options(
            http_client(Some(&proxy)).unwrap(),
            "test".into(),
            variant,
            false,
            LiveDelivery::Parallel { low_latency: false },
        )
        .unwrap();
        served.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut media = String::new();
        feed.read_to_string(&mut media).unwrap();
        assert_eq!(
            media,
            (1..=HD_REQUEST_LIMIT + 1)
                .map(|n| n.to_string())
                .collect::<String>()
        );
    }

    // A 206 response can arrive out of order or describe a changed object.
    // Only complete, verified media should reach the decoder and its bandwidth monitor.
    #[test]
    fn hd_ranges_are_reassembled_or_replaced_with_a_single_full_response() {
        const DATA: &str = "abcdefghijkl";
        for mode in ["ranges", "changed", "ignored", "rejected"] {
            let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let resource = Resource {
                url: Url::parse(&format!("http://{}/media", server.local_addr().unwrap())).unwrap(),
                range: None,
            };
            let client = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap();
            let worker = thread::spawn(move || {
                let serve_full = |s: &mut std::net::TcpStream| {
                    write!(
                        s,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 12\r\n\r\n{DATA}"
                    )
                    .unwrap();
                };
                let accept = || {
                    let (s, _) = server.accept().unwrap();
                    let headers: Vec<String> = BufReader::new(&s)
                        .lines()
                        .map(Result::unwrap)
                        .take_while(|line| !line.is_empty())
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                    (s, headers)
                };
                let serve_range = |s: &mut std::net::TcpStream,
                                   first: usize,
                                   last: usize,
                                   tag: &str| {
                    write!(s, "HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Range: bytes {first}-{last}/12\r\nETag: \"{tag}\"\r\nContent-Length: {}\r\n\r\n{}", last-first+1, &DATA[first..=last]).unwrap();
                };
                let (mut s, h) = accept();
                assert!(h.iter().any(|v| v == "range: bytes=0-3"));
                match mode {
                    "ignored" => {
                        serve_full(&mut s);
                        return;
                    }
                    "rejected" => {
                        write!(s, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                    }
                    _ => {
                        serve_range(&mut s, 0, 3, "initial");
                        let mut tails = Vec::new();
                        for _ in 0..2 {
                            let (sock, headers) = accept();
                            assert!(headers.iter().any(|v| v == "if-range: \"initial\""));
                            let start = if headers.iter().any(|v| v == "range: bytes=8-11") {
                                8
                            } else {
                                assert!(headers.iter().any(|v| v == "range: bytes=4-7"));
                                4
                            };
                            tails.push((start, sock));
                        }
                        tails.sort_by(|a, b| b.0.cmp(&a.0));
                        for (start, mut sock) in tails {
                            serve_range(
                                &mut sock,
                                start,
                                start + 3,
                                if mode == "changed" && start == 4 {
                                    "new"
                                } else {
                                    "initial"
                                },
                            );
                        }
                        if mode == "ranges" {
                            return;
                        }
                    }
                }
                drop(s);
                let (mut s, h) = accept();
                assert!(!h.iter().any(|v| v.starts_with("range:")));
                serve_full(&mut s);
            });
            let shared = Shared::new(None, LiveDelivery::Parallel { low_latency: true });
            shared.download_started(2000);
            let result = parallel_media::download(&client, &resource, &shared, 3, 4).unwrap();
            assert_eq!(result, DATA.as_bytes(), "{mode}");
            assert_eq!(
                shared.split_media.load(Ordering::Acquire),
                matches!(mode, "ranges" | "ignored")
            );
            assert_eq!(
                shared
                    .download
                    .lock()
                    .unwrap()
                    .active
                    .as_ref()
                    .unwrap()
                    .bytes,
                DATA.len()
            );
            worker.join().unwrap();
        }
    }

    #[test]
    fn an_empty_completed_segment_is_retried_before_any_bytes_reach_the_decoder() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let resource = Resource {
            url: Url::parse(&format!("http://{}/segment", server.local_addr().unwrap())).unwrap(),
            range: None,
        };
        let worker = thread::spawn(move || {
            for body in ["", "complete"] {
                let (mut socket, _) = server.accept().unwrap();
                assert_eq!(request_line(&socket), "GET /segment HTTP/1.1");
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let shared = Shared::new(None, LiveDelivery::Parallel { low_latency: true });
        let client = Client::builder().no_proxy().build().unwrap();
        assert_eq!(
            download_completed(&client, &resource, &shared).unwrap(),
            b"complete"
        );
        worker.join().unwrap();
    }

    #[test]
    fn buffered_video_keeps_queued_media_when_the_decoder_temporarily_stops_reading() {
        for mode in [
            LiveDelivery::Parallel { low_latency: true },
            LiveDelivery::ProxyVideo,
            LiveDelivery::BufferedVideo { low_latency: true },
        ] {
            let shared = Shared::new(None, mode);
            let mut feed = shared.subscribe();
            let mut sender = shared.subscriber.lock().unwrap().clone();
            let tx = &sender.as_ref().unwrap().tx;
            while tx.try_send(vec![1]).is_ok() {}
            let (done, result) = channel();
            thread::scope(|scope| {
                scope.spawn(|| {
                    send_live(&mut sender, vec![2], &shared);
                    done.send(sender.is_some()).unwrap();
                });
                // A temporary decoder stall must not cut off a buffered stream.
                assert!(matches!(
                    result.recv_timeout(Duration::from_millis(2200)),
                    Err(RecvTimeoutError::Timeout)
                ));
                let mut byte = [0];
                feed.read_exact(&mut byte).unwrap();
                assert_eq!(byte, [1]);
                assert!(result.recv_timeout(Duration::from_secs(2)).unwrap());
            });
            assert!(!shared.resync.load(Ordering::Acquire));
        }
    }

    #[test]
    fn overflowing_reader_is_closed_before_next_segment() {
        let shared = Shared::new(None, LiveDelivery::LowLatency);
        let mut stuck = shared.subscribe();
        let mut sender = shared.subscriber.lock().unwrap().clone();
        let stale = stuck.cancel_handle();
        for _ in 0..140 {
            send_live(&mut sender, vec![0xff], &shared);
        }
        assert!(sender.is_none());
        assert!(shared.resync.load(Ordering::Acquire));
        assert_eq!(stuck.read(&mut [0; 2]).unwrap(), 0);
        let mut fresh = shared.subscribe();
        shared.reset_reader(&stale);
        assert!(!shared.resync.load(Ordering::Acquire));
        let mut sender = shared.subscriber.lock().unwrap().clone();
        send_live(&mut sender, b"init".to_vec(), &shared);
        let mut buf = [0; 4];
        fresh.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"init");
    }

    #[test]
    fn proxy_choice_requires_an_exact_full_hd_video() {
        let url = Url::parse("https://example.test/master").unwrap();
        let mut found=hls::variants("#EXTM3U\n#EXT-X-STREAM-INF:RESOLUTION=1280x720\nlow\n#EXT-X-STREAM-INF:RESOLUTION=2560x1440\nhigh", &url).unwrap();
        assert!(
            playable_proxy_video(ProxyQuality::FullHd, found.clone(), None, |_| Ok(())).is_err()
        );
        let (quad, ()) =
            playable_proxy_video(ProxyQuality::QuadHd, found.clone(), None, |_| Ok(())).unwrap();
        assert_eq!(quad.height, 1440);
        assert!(quad.via_proxy);
        let mut audio = quad.clone();
        audio.audio_only = true;
        assert!(playable_proxy_video(ProxyQuality::QuadHd, vec![audio], None, |_| Ok(())).is_err());
        let mut hd = found[0].clone();
        hd.height = 1080;
        hd.bandwidth = 6_000_000;
        hd.codec = "H.264";
        found.push(hd.clone());
        hd.codec = "HEVC";
        hd.bandwidth = 4_000_000;
        found.push(hd);
        assert_eq!(
            playable_proxy_video(ProxyQuality::FullHd, found.clone(), None, |_| Ok(()))
                .unwrap()
                .0
                .codec,
            "HEVC"
        );
        assert_eq!(
            playable_proxy_video(ProxyQuality::FullHd, found.clone(), Some("H.264"), |_| Ok(
                ()
            ))
            .unwrap()
            .0
            .height,
            1080
        );
        let (fallback, ()) = playable_proxy_video(ProxyQuality::FullHd, found, None, |v| {
            anyhow::ensure!(v.codec == "H.264", "unreachable CDN");
            Ok(())
        })
        .unwrap();
        assert!(fallback.via_proxy);
        assert_eq!(fallback.codec, "H.264");
    }

    #[test]
    #[ignore = "requires the bundled Tor runtime, network access, and a live Twitch channel"]
    fn public_live_media_through_builtin_proxy() {
        use crate::telegram::web_proxy::{Status, WebProxy};
        let login =
            std::env::var("TWITCH_TEST_CHANNEL").unwrap_or_else(|_| "twitchplayspokemon".into());
        let route = WebProxy::for_twitch(&eframe::egui::Context::default()).unwrap();
        let timeout = Instant::now() + Duration::from_secs(330);
        let proxy = loop {
            match route.status() {
                Status::Ready(address) => break address,
                Status::Failed => panic!("Bundled transport could not connect"),
                Status::Connecting { .. } => assert!(Instant::now() < timeout),
            }
            thread::sleep(Duration::from_millis(250));
        };
        let client = http_client(Some(&proxy)).unwrap();
        let direct = http_client(None).unwrap();
        let best = resolve_proxy_video(ProxyQuality::FullHd, &client, Some(&direct), &login, None)
            .unwrap();
        eprintln!("{login}: {}", best.variant.label());
    }

    #[test]
    #[ignore = "reads the public master playlist without fetching media segments"]
    fn public_master_qualities() {
        let login = std::env::var("TWITCH_TEST_CHANNEL")
            .expect("set TWITCH_TEST_CHANNEL to a live channel");
        let variants = resolve_live(&http_client(None).unwrap(), &login).unwrap();
        eprintln!(
            "{login}: {}",
            variants
                .iter()
                .map(Variant::label)
                .collect::<Vec<_>>()
                .join(", ")
        );
        let ids: std::collections::HashSet<_> = variants.iter().map(Variant::key).collect();
        assert_eq!(ids.len(), variants.len());
        assert!(variants.iter().filter(|v| v.is_source).count() <= 1);
    }

    #[test]
    #[ignore = "requires a public Twitch channel currently broadcasting and network access"]
    fn public_live_media() {
        let login =
            std::env::var("TWITCH_TEST_CHANNEL").unwrap_or_else(|_| "gamesdonequick".into());
        let qualities = resolve_live(&http_client(None).unwrap(), &login).unwrap();
        let (session, mut feed) = LiveSession::start(login, qualities[0].clone()).unwrap();
        let cancel = feed.cancel_handle();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(25));
            cancel.store(true, Ordering::Release);
        });
        let mut data = [0; 1024];
        feed.read_exact(&mut data).expect(&session.status());
        assert!(data.iter().any(|&b| b != 0));
        eprintln!(
            "Received {} live media bytes, {} variants",
            data.len(),
            qualities.len()
        );
    }

    #[test]
    #[ignore = "requires a published Twitch recording and network access"]
    fn public_vod_media() {
        let id = std::env::var("TWITCH_TEST_VOD_ID").unwrap_or_else(|_| "1831587602".into());
        let qualities = resolve_vod(&id).unwrap();
        let client = http_client(None).unwrap();
        let response = http(client.get(&qualities[0].url).send()).unwrap();
        let base = response.url().clone();
        let list = hls::playlist(&text_response(response).unwrap(), &base).unwrap();
        let mut data = [0; 1024];
        fetch_resource(&client, &list.segments[0].resource)
            .unwrap()
            .read_exact(&mut data)
            .unwrap();
        assert!(data.iter().any(|&b| b != 0));
        eprintln!(
            "Received {} VOD media bytes, {} variants",
            data.len(),
            qualities.len()
        );
    }

    #[test]
    fn prefetch_streams_bytes_before_completion_and_commits_one_copy() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/index", server.local_addr().unwrap());
        let (release_tx, release_rx) = channel();
        let worker = thread::spawn(move || {
            let mut first_list = true;
            for expected in ["/index", "/init", "/new", "/index"] {
                let (mut socket, _) = server.accept().unwrap();
                let first = request_line(&socket);
                assert!(first.starts_with(&format!("GET {expected} ")), "{first}");
                if expected == "/new" {
                    socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nABC",
                        )
                        .unwrap();
                    socket.flush().unwrap();
                    release_rx.recv_timeout(Duration::from_secs(4)).unwrap();
                    socket.write_all(b"DEF").unwrap();
                    continue;
                }
                let body = if expected == "/init" {
                    "INIT".to_string()
                } else {
                    // First list advertises a future segment, second list finalizes it.
                    let end = if std::mem::take(&mut first_list) {
                        "#EXT-X-TWITCH-PREFETCH:new\n"
                    } else {
                        "#EXTINF:2,\nnew\n#EXT-X-ENDLIST\n"
                    };
                    format!("#EXTM3U\n#EXT-X-MAP:URI=\"init\"\n#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-PROGRAM-DATE-TIME:2025-01-01T00:00:00Z\n#EXTINF:2,\nold\n{end}")
                };
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let (session, mut feed) = LiveSession::start(
            "test".into(),
            Variant {
                audio_only: false,
                name: "source".into(),
                codec: "H.264",
                height: 1080,
                id: "source".into(),
                is_source: true,
                via_proxy: false,
                url,
                bandwidth: 1,
            },
        )
        .unwrap();
        let timeout = session.shared.stop.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(8));
            timeout.store(true, Ordering::Release);
        });
        let mut first = [0; 7];
        if let Err(err) = feed.read_exact(&mut first) {
            panic!("No progressive sample: {err}, status {}", session.status());
        }
        assert_eq!(&first, b"INITABC");
        release_tx.send(()).unwrap();
        let mut rest = Vec::new();
        feed.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"DEF");
        worker.join().unwrap();
        for _ in 0..40 {
            if !session.ranges().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let (start, end) = session.ranges()[0];
        assert_eq!(end - start, 2000);
        let (actual, mut rewind) = session.rewind(start + 500).unwrap();
        assert_eq!(actual, start);
        let mut replay = Vec::new();
        rewind.read_to_end(&mut replay).unwrap();
        assert_eq!(replay, b"INITABCDEF");
    }
}
