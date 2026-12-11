mod video_processing;
pub use video_processing::{RtxStatus, UpscaleAlgorithm, VideoProcessing};

use crate::stream::LiveDelivery;
use anyhow::{anyhow, bail, ensure, Context, Result};
use libloading::Library;
use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::{Arc, Mutex};

pub(crate) const HLS_MAX_VOLUME: f64 = 300.;

fn mpv_volume(percent: f64) -> f64 {
    let percent = percent.clamp(0., HLS_MAX_VOLUME);
    if percent <= 100. {
        percent
    } else {
        // mpv cubes its volume setting. Above unity, show the actual gain percentage.
        100. * (percent / 100.).cbrt()
    }
}

// ABI from libmpv's client.h and stream_cb.h. All pointers into an mpv_event
// expire at the next call to mpv_wait_event on the same handle.
type Handle = *mut c_void;
type Cancel = Arc<dyn Fn() + Send + Sync>;
type OpenCallback = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamInfo) -> c_int;

#[repr(C)]
struct StreamInfo {
    cookie: *mut c_void,
    read: Option<unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64>,
    seek: Option<unsafe extern "C" fn(*mut c_void, i64) -> i64>,
    size: Option<unsafe extern "C" fn(*mut c_void) -> i64>,
    close: Option<unsafe extern "C" fn(*mut c_void)>,
    cancel: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct LogMessage {
    prefix: *const c_char,
    _level: *const c_char,
    text: *const c_char,
    _log_level: c_int,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
    playlist_entry_id: i64,
}

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    destroy: unsafe extern "C" fn(Handle),
    set_option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    stream_add: unsafe extern "C" fn(Handle, *const c_char, *mut c_void, OpenCallback) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, f64) -> *const Event,
    request_log_messages: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    error_text: unsafe extern "C" fn(c_int) -> *const c_char,
    _library: Library,
}

impl Api {
    fn load() -> Result<Self> {
        let path = std::env::current_exe()?.with_file_name("libmpv-2.dll");
        // Load only the bundled library by absolute path. The function pointers
        // are copied out of Symbol and the DLL stays loaded for the core lifetime.
        unsafe {
            let dll = Library::new(&path).with_context(|| {
                crate::i18n::format("Не удалось загрузить {0}", &[path.display().to_string()])
            })?;
            let version =
                dll.get::<unsafe extern "C" fn() -> c_ulong>(b"mpv_client_api_version\0")?();
            ensure!(
                version >> 16 == 2,
                "{}",
                crate::i18n::text("Нужна библиотека libmpv с ABI 2")
            );
            Ok(Self {
                create: *dll.get(b"mpv_create\0")?,
                initialize: *dll.get(b"mpv_initialize\0")?,
                destroy: *dll.get(b"mpv_terminate_destroy\0")?,
                set_option: *dll.get(b"mpv_set_option_string\0")?,
                set_property: *dll.get(b"mpv_set_property_string\0")?,
                get_property: *dll.get(b"mpv_get_property\0")?,
                command: *dll.get(b"mpv_command\0")?,
                stream_add: *dll.get(b"mpv_stream_cb_add_ro\0")?,
                wait_event: *dll.get(b"mpv_wait_event\0")?,
                request_log_messages: *dll.get(b"mpv_request_log_messages\0")?,
                error_text: *dll.get(b"mpv_error_string\0")?,
                _library: dll,
            })
        }
    }

    fn error(&self, code: c_int) -> String {
        unsafe { CStr::from_ptr((self.error_text)(code)) }
            .to_string_lossy()
            .into_owned()
    }

    fn check(&self, code: c_int) -> Result<()> {
        if code < 0 {
            bail!("libmpv: {}", self.error(code));
        }
        Ok(())
    }
}

struct Source {
    reader: Mutex<Box<dyn Read + Send>>,
    cancel: Cancel,
}

struct Pending {
    url: String,
    source: Source,
}

// mpv calls read and cancel concurrently. Cancellation never takes the reader
// mutex. On close, libmpv guarantees no further callbacks use this cookie.
unsafe extern "C" fn read_source(cookie: *mut c_void, buf: *mut c_char, len: u64) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if len == 0 {
            return 0;
        }
        if buf.is_null() || len > isize::MAX as u64 {
            return -1;
        }
        let source = &*cookie.cast::<Source>();
        let output = std::slice::from_raw_parts_mut(buf.cast::<u8>(), len as usize);
        source
            .reader
            .lock()
            .ok()
            .and_then(|mut reader| reader.read(output).ok())
            .map_or(-1, |read| read as i64)
    }))
    .unwrap_or(-1)
}

unsafe extern "C" fn cancel_source(cookie: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| ((&*cookie.cast::<Source>()).cancel)()));
}

unsafe extern "C" fn close_source(cookie: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(Box::from_raw(cookie.cast::<Source>()))
    }));
}

unsafe extern "C" fn open_source(
    context: *mut c_void,
    uri: *mut c_char,
    info: *mut StreamInfo,
) -> c_int {
    const LOADING_FAILED: c_int = -13;
    catch_unwind(AssertUnwindSafe(|| {
        let pending = &*context.cast::<Mutex<Option<Pending>>>();
        let Ok(mut pending) = pending.lock() else {
            return LOADING_FAILED;
        };
        let uri = CStr::from_ptr(uri).to_bytes();
        if !pending
            .as_ref()
            .is_some_and(|item| item.url.as_bytes() == uri)
        {
            return LOADING_FAILED;
        }
        let source = pending.take().unwrap().source;
        info.write(StreamInfo {
            cookie: Box::into_raw(Box::new(source)).cast(),
            read: Some(read_source),
            seek: None,
            size: None,
            close: Some(close_source),
            cancel: Some(cancel_source),
        });
        0
    }))
    .unwrap_or(LOADING_FAILED)
}

pub enum PlayerEvent {
    Loaded,
    Playing,
    Ended,
    Error(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RenderQuality {
    #[default]
    Balanced,
    Detailed,
    Efficient,
}

impl RenderQuality {
    pub const ALL: [Self; 3] = [Self::Balanced, Self::Detailed, Self::Efficient];

    pub fn label(self) -> &'static str {
        match self {
            Self::Balanced => crate::i18n::text("Сбалансированная"),
            Self::Detailed => crate::i18n::text("Чёткое изображение"),
            Self::Efficient => crate::i18n::text("Низкая нагрузка"),
        }
    }

    fn scalers(self) -> [&'static str; 3] {
        match self {
            Self::Balanced => ["lanczos", "bilinear", "hermite"],
            Self::Detailed => ["ewa_lanczossharp", "ewa_lanczos", "mitchell"],
            Self::Efficient => ["bilinear", "bilinear", "bilinear"],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Upscale {
    #[default]
    Off,
    FullHd,
    QuadHd,
    Uhd,
    Uhd8,
}

impl Upscale {
    pub const ALL: [Self; 5] = [Self::Off, Self::FullHd, Self::QuadHd, Self::Uhd, Self::Uhd8];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => crate::i18n::text("Выкл."),
            Self::FullHd => "1080p",
            Self::QuadHd => "1440p (2K)",
            Self::Uhd => "4K",
            Self::Uhd8 => "8K",
        }
    }

    pub fn dimensions(self) -> Option<(u16, u16)> {
        match self {
            Self::Off => None,
            Self::FullHd => Some((1920, 1080)),
            Self::QuadHd => Some((2560, 1440)),
            Self::Uhd => Some((3840, 2160)),
            Self::Uhd8 => Some((7680, 4320)),
        }
    }
}

pub struct Player {
    api: Api,
    core: Handle,
    // Fixed address registered as callback user_data, through core destruction.
    pending: Box<Mutex<Option<Pending>>>,
    cancel: Option<Cancel>,
    next_id: u64,
    requested_entry: Option<i64>,
    started_entry: Option<i64>,
    feed_clock: Option<FeedClock>,
    processing: video_processing::ProcessingState,
}

/// A freshly initialized core with no file, video output or active reader.
/// libmpv's client handle can move between threads. The callback context is
/// boxed and keeps its address when the sole owner moves to the window thread.
pub(crate) struct IdlePlayer(Player);
unsafe impl Send for IdlePlayer {}

impl IdlePlayer {
    pub(crate) fn prepare(hwnd: isize) -> Result<Self> {
        Player::new(hwnd).map(Self)
    }

    pub(crate) fn into_player(self) -> Player {
        self.0
    }
}

// The DVR supplies the wall-clock time of a segment's beginning. MPEG-TS
// can start many hours into the encoder's clock; the UI adds only the
// elapsed presentation time within this feed to the DVR's timestamp.
#[derive(Default)]
struct FeedClock {
    playing: bool,
    origin: std::cell::Cell<Option<f64>>,
}

impl FeedClock {
    fn elapsed(&self, pts: f64, demux_start: impl FnOnce() -> Option<f64>) -> Option<f64> {
        if !self.playing {
            return None;
        }
        let origin = self.origin.get().unwrap_or_else(|| {
            // An unprobed demuxer can report zero while decoded packets
            // carry absolute timestamps. Fall back to the first picture.
            let origin = demux_start()
                .filter(|&s| (s - pts).abs() < 10.0)
                .unwrap_or(pts);
            self.origin.set(Some(origin));
            origin
        });
        Some((pts - origin).max(0.0))
    }
}

impl Player {
    pub fn new(hwnd: isize) -> Result<Self> {
        ensure!(
            hwnd != 0,
            "{}",
            crate::i18n::text("Окно для вывода видео ещё не создано")
        );
        let api = Api::load()?;
        let core = unsafe { (api.create)() };
        ensure!(
            !core.is_null(),
            "{}",
            crate::i18n::text("Не удалось создать плеер libmpv")
        );
        let mut player = Self {
            api,
            core,
            pending: Box::default(),
            cancel: None,
            next_id: 0,
            requested_entry: None,
            started_entry: None,
            feed_clock: None,
            processing: video_processing::ProcessingState::default(),
        };
        for (name, value) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("vo", "gpu"),
            ("gpu-api", "d3d11"),
            ("gpu-context", "d3d11"),
            ("hwdec", "auto"),
            ("volume-max", "150"),
            ("idle", "yes"),
            ("force-window", "no"),
            ("osc", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("wid", &(hwnd as u32).to_string()),
        ] {
            let option = CString::new(name)?;
            let value = CString::new(value)?;
            player
                .api
                .check(unsafe { (player.api.set_option)(core, option.as_ptr(), value.as_ptr()) })
                .with_context(|| crate::i18n::format("Параметр libmpv {0}", &[name.to_string()]))?;
        }
        player.api.check(unsafe { (player.api.initialize)(core) })?;
        let context = &mut *player.pending as *mut Mutex<Option<Pending>>;
        player.api.check(unsafe {
            (player.api.stream_add)(core, c"twitchfeed".as_ptr(), context.cast(), open_source)
        })?;
        #[cfg(feature = "latency-benchmark")]
        if let Some(dir) = std::env::var_os("TWITCH_DESK_BENCH_DIR") {
            player.start_benchmark(std::path::Path::new(&dir))?;
        }
        Ok(player)
    }

    // The regular release does not contain this instrumentation. The mpv
    // scripting thread samples the selected video only, independent of the UI.
    #[cfg(feature = "latency-benchmark")]
    fn start_benchmark(&self, dir: &std::path::Path) -> Result<()> {
        use std::time::{SystemTime, UNIX_EPOCH};
        ensure!(
            dir.is_absolute() && dir.is_dir(),
            "{}",
            crate::i18n::text("Требуется абсолютный путь к каталогу замеров")
        );
        let get_clock = unsafe {
            self.api
                ._library
                .get::<unsafe extern "C" fn(Handle) -> i64>(b"mpv_get_time_us\0")?
        };
        let now_mpv_us = unsafe { get_clock(self.core) };
        let now_epoch_us = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros() as i128;
        let offset = now_epoch_us - i128::from(now_mpv_us);
        std::fs::write(dir.join("native-clock.txt"), offset.to_string())?;
        // Materialize the embedded script next to its log so QA binaries remain
        // usable after a checkout moves. LuaJIT's Windows CRT uses ANSI paths;
        // libmpv's script loader accepts UTF-8 and invokes its Unicode I/O shim.
        let script = dir.join("video_sample.lua");
        std::fs::write(&script, include_bytes!("../packaging/video_sample.lua"))?;
        self.command(&[
            "load-script",
            script
                .to_str()
                .context(crate::i18n::text("Некорректный путь к каталогу замеров"))?,
        ])
    }

    fn command(&self, args: &[&str]) -> Result<()> {
        let args: Vec<_> = args
            .iter()
            .map(|s| CString::new(*s))
            .collect::<Result<_, _>>()?;
        let pointers: Vec<_> = args
            .iter()
            .map(|s| s.as_ptr())
            .chain(Some(ptr::null()))
            .collect();
        self.api
            .check(unsafe { (self.api.command)(self.core, pointers.as_ptr()) })
    }

    fn set(&self, key: &CStr, value: &str) -> Result<()> {
        let value = CString::new(value)?;
        self.api
            .check(unsafe { (self.api.set_property)(self.core, key.as_ptr(), value.as_ptr()) })
    }

    pub fn set_render_quality(&self, quality: RenderQuality) -> Result<()> {
        for (key, scaler) in [c"scale", c"cscale", c"dscale"]
            .into_iter()
            .zip(quality.scalers())
        {
            self.set(key, scaler).with_context(|| {
                crate::i18n::format("Не удалось применить фильтр {0}", &[scaler.to_string()])
            })?;
        }
        self.set(
            c"sharpen",
            if quality == RenderQuality::Detailed {
                "0.35"
            } else {
                "0"
            },
        )
    }

    fn cancel_reader(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
        if let Ok(mut pending) = self.pending.lock() {
            *pending = None;
        }
    }

    fn load(&mut self, url: &str, options: &str) -> Result<()> {
        self.reset_rtx_for_load()?;
        self.set_paused(false)?;
        self.command(&["loadfile", url, "replace", "-1", options])?;
        // Playing and EOF events from the previous file may still be queued.
        // The one-entry playlist changes synchronously with the load command.
        let mut id = 0i64;
        self.api.check(unsafe {
            (self.api.get_property)(
                self.core,
                c"playlist/0/id".as_ptr(),
                4,
                (&mut id as *mut i64).cast(),
            )
        })?;
        self.requested_entry = Some(id);
        Ok(())
    }

    pub fn play_stream(
        &mut self,
        reader: Box<dyn Read + Send>,
        cancel: Cancel,
        delivery: LiveDelivery,
    ) -> Result<()> {
        self.cancel_reader();
        self.feed_clock = Some(FeedClock::default());
        self.next_id = self.next_id.wrapping_add(1);
        let url = format!("twitchfeed://{}", self.next_id);
        *self
            .pending
            .lock()
            .map_err(|_| anyhow!("{}", crate::i18n::text("Ошибка очереди libmpv")))? =
            Some(Pending {
                url: url.clone(),
                source: Source {
                    reader: Mutex::new(reader),
                    cancel: cancel.clone(),
                },
            });
        self.cancel = Some(cancel);
        let options = if let Some(buffer) = delivery.buffer() {
            let start = if buffer.wait_at_start { "yes" } else { "no" };
            format!(
                "cache=yes,cache-secs={max},demuxer-readahead-secs={max},cache-pause-initial={start},cache-pause-wait={wait}",
                max = buffer.max_secs,
                wait = buffer.pause_secs
            )
        } else {
            "profile=low-latency,cache=no,demuxer-readahead-secs=0.1".into()
        };
        let result = self.load(&url, &options);
        if result.is_err() {
            self.cancel_reader();
        }
        result
    }

    pub fn play_url(&mut self, url: &str, start_secs: f64) -> Result<()> {
        ensure!(
            url.starts_with("https://"),
            "{}",
            crate::i18n::text("Ожидался HTTPS-адрес записи")
        );
        ensure!(
            start_secs.is_finite() && start_secs >= 0.0,
            "{}",
            crate::i18n::text("Недопустимая позиция")
        );
        self.cancel_reader();
        self.feed_clock = None;
        self.load(url, &format!("start={start_secs:.3}"))
    }

    pub fn seek(&self, seconds: f64) -> Result<()> {
        ensure!(
            seconds.is_finite() && seconds >= 0.0,
            "{}",
            crate::i18n::text("Недопустимая позиция")
        );
        self.command(&["seek", &format!("{seconds:.3}"), "absolute+exact"])
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.set(c"pause", if paused { "yes" } else { "no" })
    }

    pub(crate) fn set_live_catch_up(&self, enabled: bool) -> Result<()> {
        self.set(c"speed", if enabled { "1.06" } else { "1" })
    }

    pub fn set_volume(&self, volume: f64) -> Result<()> {
        ensure!(
            volume.is_finite(),
            "{}",
            crate::i18n::text("Недопустимая громкость")
        );
        self.set(c"volume", &format!("{:.4}", mpv_volume(volume)))
    }

    pub fn set_muted(&self, muted: bool) -> Result<()> {
        self.set(c"mute", if muted { "yes" } else { "no" })
    }

    pub fn set_audio_only(&self, enabled: bool) -> Result<()> {
        self.set(c"vid", if enabled { "no" } else { "auto" })
    }

    pub fn set_compressor(&self, enabled: bool) -> Result<()> {
        self.set(c"af", if enabled {
            "lavfi=[acompressor=threshold=0.125:ratio=4:attack=3:release=180:detection=peak:link=maximum,alimiter=limit=0.7:level=false:latency=true]"
        } else { "" })
        .context(crate::i18n::text("Не удалось переключить компрессор звука"))
    }

    pub fn stop(&mut self) -> Result<()> {
        self.cancel_reader();
        self.requested_entry = None;
        self.command(&["stop"])
    }

    pub fn position(&self) -> Option<f64> {
        if self.started_entry != self.requested_entry || self.requested_entry.is_none() {
            return None;
        }
        if self.feed_clock.as_ref().is_some_and(|clock| !clock.playing) {
            return None;
        }
        let pts = self.number(c"time-pos")?;
        match &self.feed_clock {
            Some(clock) => clock.elapsed(pts, || self.number(c"demuxer-start-time")),
            None => Some(pts),
        }
    }

    pub(crate) fn duration(&self) -> Option<f64> {
        self.number(c"duration").filter(|duration| *duration > 0.)
    }

    fn number(&self, key: &CStr) -> Option<f64> {
        let mut value = 0.0f64;
        let status = unsafe {
            (self.api.get_property)(self.core, key.as_ptr(), 5, (&mut value as *mut f64).cast())
        };
        (status >= 0 && value.is_finite()).then_some(value)
    }

    pub(crate) fn ready_live_buffer(&self) -> Option<f64> {
        let mut paused_for_cache = 0;
        let status = unsafe {
            (self.api.get_property)(
                self.core,
                c"paused-for-cache".as_ptr(),
                3, // MPV_FORMAT_FLAG
                (&mut paused_for_cache as *mut c_int).cast(),
            )
        };
        if status < 0 || paused_for_cache != 0 {
            return None;
        }
        self.number(c"demuxer-cache-duration")
    }

    #[cfg(test)]
    pub(crate) fn decoded_height_and_drops(&self) -> Option<(u32, u64)> {
        let height = self.number(c"width")?.min(self.number(c"height")?) as u32;
        Some((height, self.number(c"frame-drop-count")? as u64))
    }

    #[cfg(test)]
    pub(crate) fn buffered_seconds(&self) -> f64 {
        self.number(c"demuxer-cache-duration").unwrap_or_default()
    }

    pub fn take_events(&mut self) -> Vec<PlayerEvent> {
        let mut events = Vec::new();
        let mut video_changed = false;
        let mut driver_status = None;
        loop {
            let event = unsafe { &*(self.api.wait_event)(self.core, 0.0) };
            match event.id {
                0 => break,
                2 if !event.data.is_null() => {
                    let log = unsafe { &*event.data.cast::<LogMessage>() };
                    if !log.prefix.is_null() && !log.text.is_null() {
                        let (prefix, text) =
                            unsafe { (CStr::from_ptr(log.prefix), CStr::from_ptr(log.text)) };
                        if let Some(status) =
                            RtxStatus::from_log(&prefix.to_string_lossy(), &text.to_string_lossy())
                        {
                            crate::diagnostics::log(serde_json::json!({
                                "event": "rtx-vsr-driver",
                                "detail": text.to_string_lossy().trim(),
                            }));
                            driver_status = Some(status);
                        }
                    }
                }
                6 if !event.data.is_null() => {
                    self.started_entry = Some(unsafe { *event.data.cast::<i64>() });
                }
                7 if !event.data.is_null() => {
                    let end = unsafe { &*event.data.cast::<EndFile>() };
                    if self.requested_entry == Some(end.playlist_entry_id) {
                        match end.reason {
                            0 => events.push(PlayerEvent::Ended),
                            4 => events.push(PlayerEvent::Error(self.api.error(end.error))),
                            _ => (),
                        }
                    }
                }
                8 if self.started_entry.is_some() && self.started_entry == self.requested_entry => {
                    events.push(PlayerEvent::Loaded);
                }
                17 => video_changed = true, // VIDEO_RECONFIG
                // PLAYBACK_RESTART fires when audio/video actually resumes,
                // including after initial buffering and seek.
                21 if self.started_entry.is_some()
                    && self.started_entry == self.requested_entry =>
                {
                    if let Some(clock) = &mut self.feed_clock {
                        clock.playing = true;
                        // Anchor at playback start even when the UI first
                        // asks for the offset much later.
                        let _ = self.position();
                    }
                    video_changed = true;
                    events.push(PlayerEvent::Playing)
                }
                _ => (),
            }
        }
        if let Err(error) = self.update_processing(video_changed, driver_status) {
            crate::diagnostics::log(
                serde_json::json!({"event":"video-processing-error","error":error.to_string()}),
            );
        }
        events
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.cancel_reader();
        unsafe { (self.api.destroy)(self.core) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hls_boost_uses_actual_gain_above_unity() {
        assert_eq!(super::mpv_volume(80.), 80.);
        assert_eq!(super::mpv_volume(100.), 100.);
        assert!(((super::mpv_volume(300.) / 100.).powi(3) - 3.).abs() < 1e-10);
        assert_eq!(super::mpv_volume(900.), super::mpv_volume(300.));
    }

    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn feed_time_starts_at_the_selected_segment() {
        let mut feed = FeedClock::default();
        assert_eq!(feed.elapsed(0., || Some(0.)), None);
        feed.playing = true;
        assert_eq!(feed.elapsed(16056., || Some(0.)), Some(0.));
        assert_eq!(feed.elapsed(16058.5, || Some(16057.)), Some(2.5));
        let replay = FeedClock {
            playing: true,
            ..Default::default()
        };
        assert_eq!(replay.elapsed(16002.25, || Some(16002.)), Some(0.25));
        assert_eq!(replay.elapsed(16002.75, || None), Some(0.75));
    }

    #[test]
    fn custom_stream_handles_replacement_short_reads_and_cancellation() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let mut pending = Mutex::new(Some(Pending {
            url: "twitchfeed://2".into(),
            source: Source {
                reader: Mutex::new(Box::new(Cursor::new(b"abc"))),
                cancel: Arc::new(move || flag.store(true, Ordering::Release)),
            },
        }));
        let user = (&mut pending as *mut Mutex<Option<Pending>>).cast();
        let mut info = std::mem::MaybeUninit::<StreamInfo>::uninit();
        unsafe {
            assert!(
                open_source(
                    user,
                    c"twitchfeed://1".as_ptr().cast_mut(),
                    info.as_mut_ptr()
                ) < 0
            );
            assert_eq!(
                open_source(
                    user,
                    c"twitchfeed://2".as_ptr().cast_mut(),
                    info.as_mut_ptr()
                ),
                0
            );
            let info = info.assume_init();
            let mut buf = [0u8; 10];
            assert_eq!(
                info.read.unwrap()(info.cookie, buf.as_mut_ptr().cast(), 10),
                3
            );
            assert_eq!(&buf[..3], b"abc");
            assert_eq!(
                info.read.unwrap()(info.cookie, buf.as_mut_ptr().cast(), 10),
                0
            );
            info.cancel.unwrap()(info.cookie);
            assert!(cancelled.load(Ordering::Acquire));
            info.close.unwrap()(info.cookie);
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the packaged libmpv-2.dll beside the test binary and a Windows desktop"]
    fn bundled_mpv_decodes_video_in_child_window() {
        for low_latency in [true, false] {
            decode_in_child_window(low_latency, VideoProcessing::default());
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the packaged libmpv-2.dll beside the test binary and a Direct3D 11 desktop"]
    fn bundled_mpv_renders_gpu_upscale() {
        for upscale in Upscale::ALL.into_iter().skip(1) {
            decode_in_child_window(
                true,
                VideoProcessing {
                    upscale,
                    ..Default::default()
                },
            );
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the packaged libmpv-2.dll beside the test binary and a Direct3D 11 desktop"]
    fn bundled_mpv_renders_fsr1_with_deblock_and_switches_to_standard() {
        decode_in_child_window(
            true,
            VideoProcessing {
                upscale: Upscale::FullHd,
                upscale_algorithm: UpscaleAlgorithm::Fsr1,
                deblock: 40,
                ..Default::default()
            },
        );
    }

    #[cfg(windows)]
    fn video_pass_rendered(player: &Player, label: &str) -> bool {
        #[repr(C)]
        struct NodeList {
            count: c_int,
            values: *const Node,
            _keys: *const *const c_char,
        }
        #[repr(C)]
        union NodeData {
            string: *const c_char,
            list: *const NodeList,
        }
        #[repr(C)]
        struct Node {
            data: NodeData,
            format: c_int,
        }
        unsafe fn contains(node: &Node, label: &str) -> bool {
            match node.format {
                1 => CStr::from_ptr(node.data.string)
                    .to_string_lossy()
                    .contains(label),
                7 | 8 => {
                    let list = &*node.data.list;
                    list.count > 0
                        && std::slice::from_raw_parts(list.values, list.count as usize)
                            .iter()
                            .any(|value| contains(value, label))
                }
                _ => false,
            }
        }

        unsafe {
            let mut result = std::mem::MaybeUninit::<Node>::uninit();
            if (player.api.get_property)(
                player.core,
                c"vo-passes".as_ptr(),
                6,
                result.as_mut_ptr().cast(),
            ) < 0
            {
                return false;
            }
            let mut result = result.assume_init();
            let passed = contains(&result, label);
            let free = player
                .api
                ._library
                .get::<unsafe extern "C" fn(*mut Node)>(b"mpv_free_node_contents\0")
                .unwrap();
            free(&mut result);
            passed
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the packaged libmpv-2.dll beside the test binary and a Direct3D 11 desktop"]
    fn bundled_mpv_renders_deblock_and_checks_rtx_driver() {
        decode_in_child_window(
            true,
            VideoProcessing {
                deblock: 40,
                ..Default::default()
            },
        );
        decode_in_child_window(
            true,
            VideoProcessing {
                upscale: Upscale::FullHd,
                nvidia_vsr: true,
                deblock: 80,
                ..Default::default()
            },
        );
    }

    #[cfg(windows)]
    fn decode_in_child_window(low_latency: bool, effects: VideoProcessing) {
        use std::time::{Duration, Instant};
        use windows_sys::Win32::UI::WindowsAndMessaging::*;

        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                160,
                90,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert!(!hwnd.is_null(), "failed to create the Win32 video viewport");
        let mut player = Player::new(hwnd as isize).unwrap();
        player.set_compressor(true).unwrap();
        player.set_audio_only(true).unwrap();
        player.set_audio_only(false).unwrap();
        let (width, height) = if effects == VideoProcessing::default() {
            (64, 64)
        } else {
            (1280, 720)
        };
        player.set_video_processing(effects).unwrap();
        let mut video =
            format!("YUV4MPEG2 W{width} H{height} F30:1 Ip A1:1 C420jpeg\n").into_bytes();
        let fsr1 = effects.upscale_algorithm == UpscaleAlgorithm::Fsr1;
        let frames = if effects.nvidia_vsr || fsr1 { 150 } else { 45 };
        for _ in 0..frames {
            video.extend_from_slice(b"FRAME\n");
            video.extend(std::iter::repeat_n(128u8, width * height * 3 / 2));
        }
        player.set_volume(300.).unwrap();
        assert!((player.number(c"volume").unwrap() - mpv_volume(300.)).abs() < 0.01);
        player.set_volume(50.0).unwrap();
        player.set_muted(true).unwrap();
        let delivery = if low_latency {
            LiveDelivery::LowLatency
        } else {
            LiveDelivery::Stable
        };
        player
            .play_stream(Box::new(Cursor::new(video)), Arc::new(|| {}), delivery)
            .unwrap();
        // The RTX case changes D3D11 adapters twice during playback. Give the
        // driver time to recreate its device before asserting the end of the clip.
        let timeout = if effects.nvidia_vsr { 20 } else { 10 };
        let end = Instant::now() + Duration::from_secs(timeout);
        let mut played = false;
        let mut finished = false;
        let target_pass = effects
            .upscale
            .dimensions()
            .map(|(w, h)| format!("Stream Player upscale {w}x{h}"));
        let mut upscale_rendered = target_pass.is_none();
        let mut deblock_rendered = effects.deblock == 0;
        let mut switched_from_fsr1 = false;
        let mut standard_rendered = false;
        let mut rtx_result = None;
        let mut initial_rtx = None;
        let mut restore_rtx_at = None;
        while !finished && Instant::now() < end {
            unsafe {
                let mut msg = std::mem::zeroed();
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for event in player.take_events() {
                match event {
                    PlayerEvent::Loaded => {}
                    PlayerEvent::Playing => {
                        if !played {
                            if effects == VideoProcessing::default() {
                                player.set_live_catch_up(true).unwrap();
                                assert_eq!(player.number(c"speed"), Some(1.06));
                                player.set_live_catch_up(false).unwrap();
                                assert_eq!(player.number(c"speed"), Some(1.));
                            }
                            for quality in RenderQuality::ALL {
                                player.set_render_quality(quality).unwrap();
                            }
                        }
                        played = true;
                    }
                    PlayerEvent::Ended => finished = true,
                    PlayerEvent::Error(message) => panic!("video decode failed: {message}"),
                }
            }
            if played {
                if restore_rtx_at.is_some_and(|time| Instant::now() >= time) {
                    player.set_video_processing(effects).unwrap();
                    restore_rtx_at = None;
                }
                if !upscale_rendered {
                    upscale_rendered = match effects.upscale_algorithm {
                        UpscaleAlgorithm::Standard => {
                            player.rtx_status() == RtxStatus::Accepted
                                || video_pass_rendered(&player, target_pass.as_deref().unwrap())
                        }
                        UpscaleAlgorithm::Fsr1 => {
                            video_pass_rendered(&player, "Stream Player FSR 1 EASU")
                                && video_pass_rendered(&player, "Stream Player FSR 1 RCAS")
                        }
                    };
                }
                if !deblock_rendered {
                    deblock_rendered = video_pass_rendered(&player, "Stream Player deblock");
                }
                if fsr1 && upscale_rendered && deblock_rendered {
                    if !switched_from_fsr1 {
                        player
                            .set_video_processing(VideoProcessing {
                                upscale_algorithm: UpscaleAlgorithm::Standard,
                                ..effects
                            })
                            .unwrap();
                        switched_from_fsr1 = true;
                    } else if !standard_rendered {
                        standard_rendered =
                            video_pass_rendered(&player, target_pass.as_deref().unwrap());
                    }
                }
                if effects.nvidia_vsr
                    && matches!(
                        player.rtx_status(),
                        RtxStatus::Accepted | RtxStatus::Fallback
                    )
                {
                    let status = player.rtx_status();
                    if initial_rtx.is_none() {
                        initial_rtx = Some(status);
                        player
                            .set_video_processing(VideoProcessing {
                                nvidia_vsr: false,
                                ..effects
                            })
                            .unwrap();
                        assert_eq!(player.rtx_status(), RtxStatus::Off);
                        restore_rtx_at = Some(Instant::now() + Duration::from_millis(500));
                    } else {
                        rtx_result = Some(status);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            upscale_rendered,
            "GPU upscale pass did not run for {}",
            effects.upscale.label()
        );
        assert!(
            deblock_rendered,
            "GPU deblock pass did not run at {}%",
            effects.deblock
        );
        if fsr1 {
            assert!(
                standard_rendered,
                "standard upscale did not resume after FSR 1"
            );
        }
        if effects.nvidia_vsr {
            println!("NVIDIA RTX VSR driver result: {initial_rtx:?}, after toggle: {rtx_result:?}");
            assert!(
                rtx_result.is_some(),
                "RTX status stayed at {:?}",
                player.rtx_status()
            );
            assert_eq!(rtx_result, initial_rtx);
        }
        assert!(
            played && finished,
            "playback did not reach both first frame and EOF"
        );
        player.set_compressor(false).unwrap();
        drop(player);
        unsafe { DestroyWindow(hwnd) };
    }
}
