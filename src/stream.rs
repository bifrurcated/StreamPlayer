mod archive;
pub use archive::Clip as LocalClip;
mod hls;
mod windows_master;

use anyhow::{bail, Context, Result};
use archive::{Archive, Record};
use hls::{Resource, Segment};
use reqwest::blocking::{Client, Response};
use reqwest::{header, StatusCode};
use serde_json::{json, Value};
use std::io::{self, Cursor, Read};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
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

#[derive(Clone)]
pub(crate) struct HlsClient {
    http: Client,
    windows_lookup: bool,
    source_proxy: Option<Arc<HlsClient>>,
}

impl std::ops::Deref for HlsClient {
    type Target = Client;

    fn deref(&self) -> &Client {
        &self.http
    }
}

pub(crate) fn http_client(proxy: Option<&str>) -> Result<HlsClient> {
    let mut builder = Client::builder()
        .user_agent("StreamPlayer/1.0")
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12));
    if let Some(address) = proxy {
        let address = crate::preferences::live_proxy(address)?
            .context(crate::i18n::text("Пустой адрес прокси HLS"))?;
        builder = builder.proxy(
            reqwest::Proxy::all(address)
                .context(crate::i18n::text("Некорректный HTTP-прокси HLS"))?,
        );
    }
    // An explicit proxy (including via the environment) owns the entire route.
    // WinHTTP uses Windows proxy settings, not the HTTP(S)_PROXY convention.
    let windows_lookup = proxy.is_none()
        && ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]
            .iter()
            .all(|key| std::env::var_os(key).is_none_or(|v| v.is_empty()));
    Ok(HlsClient {
        http: builder.build()?,
        windows_lookup,
        source_proxy: None,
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

fn resolve(client: &HlsClient, key: &str, live: bool) -> Result<Vec<Variant>> {
    anyhow::ensure!(!crate::OFFICIAL_ONLY, "Native HLS disabled in this build");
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
    let response = http(client.get(url.clone()).send())?;
    let base = response.url().clone();
    let primary = hls::variants(&text_response(response)?, &base)?;
    if live && client.windows_lookup {
        return Ok(hls::with_higher_qualities(primary, || {
            let result = windows_master::read(&url).and_then(|body| hls::variants(&body, &url));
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
    if !options.proxy_for_source {
        return http_client(options.proxy.as_deref());
    }
    let mut direct = http_client(None)?;
    direct.source_proxy = options
        .proxy
        .as_deref()
        .map(|proxy| http_client(Some(proxy)))
        .transpose()?
        .map(Arc::new);
    Ok(direct)
}

impl HlsClient {
    pub fn for_variant(&self, variant: &Variant) -> Result<&Self> {
        if variant.via_proxy {
            self.source_proxy.as_deref().context(crate::i18n::text(
                "Укажите прокси для исходного качества HLS",
            ))
        } else {
            Ok(self)
        }
    }
}

pub fn resolve_live(client: &HlsClient, login: &str) -> Result<Vec<Variant>> {
    let direct = resolve(client, login, true)?;
    let Some(proxy) = &client.source_proxy else {
        return Ok(direct);
    };
    Ok(hls::with_higher_qualities(direct, || {
        let mut variants = resolve(proxy, login, true)?;
        for variant in &mut variants {
            variant.via_proxy = true;
        }
        Ok(variants)
    }))
}
pub fn resolve_vod(id: &str) -> Result<Vec<Variant>> {
    resolve(&http_client(None)?, id, false)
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
struct Shared {
    subscriber: Mutex<Option<Subscriber>>,
    resync: AtomicBool,
    archive: Option<Archive>,
    stop: Arc<AtomicBool>,
    finished: AtomicBool,
    archive_finished: AtomicBool,
    edge: AtomicI64,
    status: Mutex<String>,
}
impl Shared {
    fn new(archive: Option<Archive>) -> Self {
        Self {
            subscriber: Mutex::new(None),
            resync: AtomicBool::new(false),
            archive,
            stop: Arc::new(AtomicBool::new(false)),
            finished: AtomicBool::new(false),
            archive_finished: AtomicBool::new(false),
            edge: AtomicI64::new(0),
            status: Mutex::new("Подключение…".into()),
        }
    }
    fn subscribe(&self) -> Feed {
        let (tx, rx) = sync_channel(128);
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
    pub fn start(login: String, variant: Variant) -> Result<(Self, Feed)> {
        Self::start_with_archive(login, variant, true)
    }
    pub fn start_with_archive(
        login: String,
        variant: Variant,
        archive: bool,
    ) -> Result<(Self, Feed)> {
        Self::start_with_options(http_client(None)?, login, variant, archive, true)
    }
    pub fn start_with_options(
        client: HlsClient,
        login: String,
        variant: Variant,
        archive: bool,
        low_latency: bool,
    ) -> Result<(Self, Feed)> {
        let shared = Arc::new(Shared::new(if archive {
            Archive::new().ok()
        } else {
            None
        }));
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
            run(client, login, variant, &runner, tx, low_latency);
            runner.finished.store(true, Ordering::Release);
            runner.subscriber.lock().unwrap().take();
        });
        Ok((Self { shared }, feed))
    }
    pub fn live(&self) -> Feed {
        self.shared.subscribe()
    }
    pub fn take_resync(&self) -> bool {
        self.shared.resync.swap(false, Ordering::AcqRel)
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
    pub fn edge_ms(&self) -> Option<i64> {
        match self.shared.edge.load(Ordering::Acquire) {
            0 => None,
            t => Some(t),
        }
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
    ) -> Result<()> {
        let map_changed = self.init_resource != s.init;
        if map_changed {
            let data = match &s.init {
                Some(init) => read_limited(fetch_resource(client, init)?, 4 * 1024 * 1024)?,
                None => Vec::new(),
            };
            self.init = Arc::new(data);
            self.init_resource = s.init.clone();
        }
        let mut body = fetch_resource(client, &s.resource)?;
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
        let mut saved = Some(Vec::new()).filter(|_| shared.archive.is_some());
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
                shared.edge.store(start, Ordering::Release);
                shared.status(if shared.archive.is_some() {
                    "В эфире"
                } else {
                    crate::i18n::text("В эфире · локальная история недоступна")
                });
            }
            received += n;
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
        shared.edge.store(start + s.duration, Ordering::Release);
        if let Some(data) = saved {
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
}

fn send_live(target: &mut Option<Subscriber>, data: Vec<u8>, shared: &Shared) {
    if let Some(s) = target.as_ref() {
        if cancelled(&s.cancel) || s.tx.try_send(data).is_err() {
            shared.reset_reader(&s.cancel);
            *target = None;
        }
    }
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

fn run(
    client: HlsClient,
    login: String,
    variant: Variant,
    shared: &Shared,
    archive: SyncSender<(Record, Vec<u8>)>,
    low_latency: bool,
) {
    let mut url = variant.url.clone();
    let mut pump = Pump::new();
    let mut failures = 0u32;
    let mut progress = Instant::now();
    while !cancelled(&shared.stop) {
        let update = (|| -> Result<(bool, u64)> {
            let response = http(client.get(&url).send())?;
            let base = response.url().clone();
            let mut list = hls::playlist(&text_response(response)?, &base)?;
            if !low_latency && !list.ended {
                list.segments.retain(|s| !s.prefetch);
                if list.segments.len() > 1 {
                    list.segments.pop();
                }
            }
            if list.segments.is_empty() {
                if list.ended {
                    return Ok((true, 0));
                }
                bail!("{}", crate::i18n::text("Ожидание сегментов эфира"))
            }
            // Open the first advertised prefetch immediately. Normal HLS starts
            // at the latest complete segment. Next refresh continues by sequence.
            let start = next_segment(&list.segments, pump.last_sequence, pump.last_start);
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
            for segment in &list.segments[start..] {
                if cancelled(&shared.stop) {
                    return Ok((true, 0));
                }
                pump.segment(&client, segment, shared, &archive)?;
                progress = Instant::now();
            }
            let delay = if start < list.segments.len() && list.segments.last().unwrap().prefetch {
                25
            } else {
                (target / 4).clamp(150, 1000)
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
                shared.status(crate::i18n::format(
                    "Переподключение · {0}",
                    &[err.to_string()],
                ));
                pump.last_sender = None;
                if failures >= 3 && !cancelled(&shared.stop) {
                    if let Ok(variants) = resolve(&client, &login, true) {
                        if let Some(next) = variants.iter().find(|v| v.key() == variant.key()) {
                            url.clone_from(&next.url);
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
        let (_session, mut feed) =
            LiveSession::start_with_options(client, "test".into(), v, false, true).unwrap();
        done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut bytes = [0; 9];
        feed.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"INITFRAME");
    }

    #[test]
    fn overflowing_reader_is_closed_before_next_segment() {
        let shared = Shared::new(None);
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
#[test]
fn source_proxy_routes_only_the_added_high_resolution() {
    let client = live_client(&crate::preferences::HlsSettings {
        proxy: Some("http://127.0.0.1:8080".into()),
        proxy_for_source: true,
        ..Default::default()
    })
    .unwrap();
    let url = Url::parse("https://example.test/master.m3u8").unwrap();
    let direct = hls::variants(
        "#EXTM3U\n#EXT-X-STREAM-INF:VIDEO=chunked,RESOLUTION=1280x720\n720.m3u8",
        &url,
    )
    .unwrap();
    let variants = hls::with_higher_qualities(direct, || {
        let mut extra = hls::variants(
            "#EXTM3U\n#EXT-X-STREAM-INF:VIDEO=chunked,RESOLUTION=1920x1080\n1080.m3u8",
            &url,
        )?;
        extra[0].via_proxy = true;
        Ok(extra)
    });
    assert_eq!(
        variants.iter().map(|v| v.height).collect::<Vec<_>>(),
        [1080, 720]
    );
    assert!(std::ptr::eq(
        client.for_variant(&variants[0]).unwrap(),
        client.source_proxy.as_deref().unwrap()
    ));
    assert!(std::ptr::eq(
        client.for_variant(&variants[1]).unwrap(),
        &client
    ));
}
