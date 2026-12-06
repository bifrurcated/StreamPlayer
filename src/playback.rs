use crate::{
    player::{Player, PlayerEvent as MpvEvent, RtxStatus},
    preferences::HlsSettings,
    stream::{self, Feed, HlsClient, LiveDelivery, LiveSession, LocalClip, Variant},
    web_player::{PlaybackState, PlayerEvent, Quality},
};
use anyhow::{Context, Result};
use eframe::egui;
use std::{
    cell::RefCell,
    sync::{atomic::Ordering, mpsc, Arc},
    time::{Duration, Instant},
};

pub trait Playback {
    fn open_channel(&self, channel: &str) -> Result<()>;
    fn open_video(&self, id: &str, start: f64) -> Result<()>;
    fn set_paused(&self, paused: bool) -> Result<()>;
    fn set_muted(&self, muted: bool) -> Result<()>;
    fn set_volume(&self, volume: f64) -> Result<()>;
    fn set_quality(&self, group: &str) -> Result<()>;
    fn automatic_quality(&self) -> bool {
        false
    }
    fn refresh_qualities(&self) {}
    fn apply_hls_settings(&self, _options: &HlsSettings) -> Result<()> {
        Ok(())
    }
    fn seek(&self, seconds: f64) -> Result<()>;
    fn set_minimized(&self, minimized: bool, pause_policy: bool) -> Result<()>;
    fn position(&self) -> Option<f64>;
    fn take_events(&self) -> Vec<PlayerEvent>;
    fn rtx_status(&self) -> RtxStatus {
        RtxStatus::Off
    }
    fn set_watch_arrow_keys(&self, _enabled: bool) -> Result<()> {
        Ok(())
    }
    fn set_web_chat(&self, _visible: bool) -> Result<()> {
        Ok(())
    }
    fn set_chat_width(&self, _width: f32) -> Result<()> {
        Ok(())
    }
    fn video_width_share(&self) -> Option<f32> {
        None
    }
    fn set_web_emotes(&self, _catalog: serde_json::Value) -> Result<()> {
        Ok(())
    }
    fn resize_to_parent(&self, _visible: bool) -> Result<()> {
        Ok(())
    }
    fn browser_pid(&self) -> Option<u32> {
        None
    }
    fn audio_only(&self) -> bool {
        false
    }
    fn set_audio_only(&self, _enabled: bool) -> Result<()> {
        anyhow::bail!(
            "{}",
            crate::i18n::text("Режим «Только аудио» доступен в HLS")
        )
    }
    fn dvr(&self) -> Option<Dvr> {
        None
    }
    fn seek_live(&self, _time: i64, _forward: bool) -> Result<()> {
        anyhow::bail!(
            "{}",
            crate::i18n::text("Локальная перемотка доступна в HLS")
        )
    }
    fn resume_live(&self) -> Result<()> {
        anyhow::bail!("{}", crate::i18n::text("Плеер не подключён к эфиру"))
    }
    fn local_clip(&self) -> Result<LocalClip> {
        anyhow::bail!("{}", crate::i18n::text("Локальные клипы доступны в HLS"))
    }
}

pub struct Dvr {
    pub ranges: Vec<(i64, i64)>,
    pub position: Option<i64>,
}

impl Dvr {
    pub fn nearest(&self, time: i64) -> Option<i64> {
        self.ranges
            .iter()
            .map(|&(start, end)| time.clamp(start, end - 1))
            .min_by_key(|&candidate| candidate.abs_diff(time))
    }
}

struct NativeState {
    player: Player,
    live_client: HlsClient,
    options: HlsSettings,
    live: Option<LiveSession>,
    archive_live: bool,
    replay_start: Option<i64>,
    audio_only: bool,
    video_quality: Option<String>,
    channel: Option<String>,
    variants: Vec<Variant>,
    resolving: Option<mpsc::Receiver<Result<Vec<Variant>>>>,
    automatic_quality: bool,
    auto_bandwidth: Option<AutoBandwidth>,
    notify_refresh: bool,
    next_refresh: Instant,
    start: f64,
    user_paused: bool,
    minimize_pause: bool,
    state: PlaybackState,
    changed: bool,
}

#[derive(Clone, Copy)]
struct AutoBandwidth {
    limit: u64,
    next_upgrade: Instant,
}

impl NativeState {
    fn dvr_position(&self) -> Option<i64> {
        self.replay_start
            .map(|start| start + (self.player.position().unwrap_or(0.) * 1000.) as i64)
    }

    fn resume_live(&mut self) -> Result<()> {
        let feed = self
            .live
            .as_ref()
            .context(crate::i18n::text("Плеер не подключён к эфиру"))?
            .live();
        self.feed(feed)?;
        self.replay_start = None;
        self.sync_pause()
    }
    fn live_delivery(&self) -> LiveDelivery {
        if self.auto_bandwidth.is_some() && !self.audio_only {
            LiveDelivery::Parallel
        } else if self.options.low_latency {
            LiveDelivery::LowLatency
        } else {
            LiveDelivery::Stable
        }
    }

    fn feed(&mut self, feed: Feed) -> Result<()> {
        let flag = feed.cancel_handle();
        self.player.play_stream(
            Box::new(feed),
            Arc::new(move || flag.store(true, Ordering::Release)),
            self.live_delivery(),
        )?;
        self.state.playing = false;
        Ok(())
    }
    fn load(&mut self, index: usize, start: f64) -> Result<()> {
        let v = self.variants[index].clone();
        let group = v.key().to_owned();
        if let Some(channel) = &self.channel {
            let (session, feed) = LiveSession::start_with_options(
                self.live_client.for_variant(&v)?.clone(),
                channel.clone(),
                v,
                self.archive_live,
                self.live_delivery(),
            )?;
            self.feed(feed)?;
            self.live = Some(session);
        } else {
            self.player.play_url(&v.url, start)?;
            self.live.take();
        }
        self.state.quality = group;
        self.replay_start = None;
        self.state.playing = false;
        self.sync_pause()
    }
    fn sync_pause(&mut self) -> Result<()> {
        let paused = self.user_paused || self.minimize_pause;
        self.player.set_paused(paused)?;
        self.state.paused = paused;
        if paused {
            self.state.playing = false;
        }
        self.changed = true;
        Ok(())
    }

    fn preferred_index(&self, found: &[Variant], previous: Option<&Variant>) -> usize {
        if self.audio_only {
            if let Some(index) = found.iter().position(|v| v.audio_only) {
                return index;
            }
        }
        if let Some(adaptive) = self.auto_bandwidth.filter(|_| self.automatic_quality) {
            return quality_within_bandwidth(found, self.options.codec.as_deref(), adaptive.limit);
        }
        rendition_after_refresh(
            found,
            previous,
            self.automatic_quality,
            self.options.codec.as_deref(),
        )
    }
    fn apply_manifest(&mut self, found: Vec<Variant>) -> Result<()> {
        anyhow::ensure!(
            !found.is_empty(),
            "{}",
            crate::i18n::text("У Twitch нет доступных вариантов качества")
        );
        let old = self.variants.iter().find(|v| v.key() == self.state.quality);
        let previous_video = self
            .video_quality
            .as_ref()
            .and_then(|key| self.variants.iter().find(|v| v.key() == key));
        let index = self.preferred_index(&found, previous_video.or(old));
        let next = &found[index];
        let keep_playing = self.replay_start.is_some()
            || old.is_some_and(|v| same_rendition(v, next) && v.via_proxy == next.via_proxy);
        if keep_playing && self.replay_start.is_some() {
            // Apply automatic upgrades after the viewer returns to the live edge.
            return Ok(());
        }
        // A refreshed manifest has new signed URLs even when the stream is unchanged.
        let previous = std::mem::replace(&mut self.variants, found);
        if !keep_playing {
            if let Err(error) = self.load(index, self.start) {
                self.variants = previous;
                return Err(error);
            }
        }
        self.state.qualities = self
            .variants
            .iter()
            .map(|v| Quality {
                name: v.label(),
                group: v.key().to_owned(),
                codec: v.codec.to_owned(),
                audio_only: v.audio_only,
            })
            .collect();
        self.changed = true;
        Ok(())
    }

    fn adapt_live_quality(&mut self) -> Result<()> {
        if !self.automatic_quality
            || self.audio_only
            || self.replay_start.is_some()
            || self.state.paused
        {
            return Ok(());
        }
        let Some(current) = self.variants.iter().find(|v| v.key() == self.state.quality) else {
            return Ok(());
        };
        let Some(live) = self.live.as_ref() else {
            return Ok(());
        };
        let now = Instant::now();
        let slower = live.take_slow_bandwidth();
        let limit = if let Some(measured) = slower {
            // The first sample came from a single request. More than one
            // completed segment can download in parallel after this switch.
            let bandwidth = if self.auto_bandwidth.is_none() {
                if measured == 0 {
                    1_000_000
                } else {
                    measured.saturating_mul(stream::PARALLEL_SEGMENTS as u64)
                }
            } else {
                measured
            };
            [
                self.auto_bandwidth.map(|adaptive| adaptive.limit),
                current.bandwidth.checked_sub(1),
            ]
            .into_iter()
            .flatten()
            .fold(bandwidth, u64::min)
        } else if self
            .auto_bandwidth
            .is_some_and(|adaptive| now >= adaptive.next_upgrade)
        {
            let Some(bandwidth) = live.sustained_bandwidth() else {
                return Ok(());
            };
            bandwidth
        } else {
            return Ok(());
        };
        let next = quality_within_bandwidth(&self.variants, self.options.codec.as_deref(), limit);
        if slower.is_none() && self.variants[next].height <= current.height {
            return Ok(());
        }
        // Retain the current limit across manifest refreshes and give the
        // buffer time to settle before testing a higher quality again.
        let old_limit = self.auto_bandwidth.replace(AutoBandwidth {
            limit,
            next_upgrade: now + Duration::from_secs(40),
        });
        if old_limit.is_none() || !same_rendition(current, &self.variants[next]) {
            crate::diagnostics::log(serde_json::json!({
                "event":"hls-auto-bandwidth", "limit":limit,
                "from":current.key(), "to":self.variants[next].key(),
            }));
            if let Err(error) = self.load(next, 0.) {
                self.auto_bandwidth = old_limit;
                return Err(error);
            }
        }
        Ok(())
    }

    fn poll(&mut self, out: &mut Vec<PlayerEvent>) -> Result<()> {
        if let Some(rx) = &self.resolving {
            let result = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!(
                    "{}",
                    crate::i18n::text("Получение HLS-потока прервалось")
                ))),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.resolving = None;
                self.next_refresh = Instant::now() + Duration::from_secs(60);
                let notify = std::mem::take(&mut self.notify_refresh);
                match result.and_then(|found| self.apply_manifest(found)) {
                    Err(error) if self.live.is_none() => return Err(error),
                    Err(error) if notify => out.push(PlayerEvent::Notice(crate::i18n::format(
                        "Не удалось обновить список качеств: {0}",
                        &[error.to_string()],
                    ))),
                    Ok(()) if notify => out.push(PlayerEvent::Notice(
                        crate::i18n::text("Список качеств обновлён").into(),
                    )),
                    _ => (),
                }
            }
        }
        self.adapt_live_quality()?;
        if let Some(feed) = self
            .live
            .as_ref()
            .filter(|s| s.take_resync() && self.replay_start.is_none())
            .map(|s| s.live())
        {
            self.feed(feed)?;
            self.sync_pause()?;
        }
        for ev in self.player.take_events() {
            match ev {
                MpvEvent::Playing if !self.state.paused => {
                    self.state.playing = true;
                    out.push(PlayerEvent::Playing);
                }
                MpvEvent::Playing => (),
                MpvEvent::Ended | MpvEvent::Error(_) if self.replay_start.is_some() => {
                    self.resume_live()?;
                    out.push(PlayerEvent::Notice(
                        crate::i18n::text("Локальная история закончилась. Возвращаемся к эфиру…")
                            .into(),
                    ));
                }
                MpvEvent::Ended => {
                    self.state.playing = false;
                    out.push(PlayerEvent::Ended);
                }
                MpvEvent::Error(e) => {
                    self.state.playing = false;
                    out.push(PlayerEvent::Error(e));
                }
            }
        }
        Ok(())
    }
}

pub struct HlsPlayer {
    native: RefCell<NativeState>,
    ctx: egui::Context,
}
impl HlsPlayer {
    pub fn new(hwnd: isize, ctx: egui::Context, options: &HlsSettings) -> Result<Self> {
        Self::with_archive(hwnd, ctx, options, true)
    }

    pub fn with_archive(
        hwnd: isize,
        ctx: egui::Context,
        options: &HlsSettings,
        archive_live: bool,
    ) -> Result<Self> {
        anyhow::ensure!(!crate::OFFICIAL_ONLY, "Native HLS disabled in this build");
        let mut player = Player::new(hwnd)?;
        player.set_render_quality(options.render)?;
        player.set_video_processing(options.video_processing())?;
        if options.compressor {
            player.set_compressor(true)?;
        }
        Ok(Self {
            native: RefCell::new(NativeState {
                player,
                options: options.clone(),
                live_client: stream::live_client(options)?,
                live: None,
                archive_live,
                replay_start: None,
                audio_only: false,
                video_quality: None,
                channel: None,
                variants: vec![],
                resolving: None,
                automatic_quality: true,
                auto_bandwidth: None,
                notify_refresh: false,
                next_refresh: Instant::now(),
                start: 0.,
                user_paused: false,
                minimize_pause: false,
                changed: false,
                state: PlaybackState::default(),
            }),
            ctx,
        })
    }
    fn open(&self, key: &str, live: bool, start: f64) -> Result<()> {
        let mut s = self.native.borrow_mut();
        s.live.take();
        s.replay_start = None;
        s.video_quality = None;
        s.player.stop()?;
        s.channel = live.then(|| key.to_owned());
        s.start = start;
        s.variants.clear();
        s.state.qualities.clear();
        s.state.quality.clear();
        s.state.playing = false;
        s.user_paused = false;
        s.sync_pause()?;
        s.automatic_quality = true;
        s.auto_bandwidth = None;
        s.notify_refresh = false;
        s.resolving = Some(self.resolve(key, live.then_some(&s.live_client)));
        Ok(())
    }

    fn resolve(
        &self,
        key: &str,
        live_client: Option<&HlsClient>,
    ) -> mpsc::Receiver<Result<Vec<Variant>>> {
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        let key = key.to_owned();
        let live_client = live_client.cloned();
        std::thread::spawn(move || {
            let found = if let Some(client) = live_client {
                stream::resolve_live(&client, &key)
            } else {
                stream::resolve_vod(&key)
            };
            if tx.send(found).is_ok() {
                ctx.request_repaint();
            }
        });
        rx
    }
}
impl Playback for HlsPlayer {
    fn rtx_status(&self) -> RtxStatus {
        self.native.borrow().player.rtx_status()
    }

    fn apply_hls_settings(&self, options: &HlsSettings) -> Result<()> {
        let mut s = self.native.borrow_mut();
        let old = s.options.clone();
        let mut next_live_client = None;
        if options.proxy != old.proxy || options.proxy_for_source != old.proxy_for_source {
            next_live_client = Some(stream::live_client(options)?);
        }
        let auto_bandwidth = s.auto_bandwidth.filter(|_| next_live_client.is_none());
        let current = s.variants.iter().position(|v| v.key() == s.state.quality);
        let next = if s.audio_only {
            current
        } else if options.codec != old.codec {
            if let Some(adaptive) = auto_bandwidth.filter(|_| s.automatic_quality) {
                Some(quality_within_bandwidth(
                    &s.variants,
                    options.codec.as_deref(),
                    adaptive.limit,
                ))
            } else {
                let height = current
                    .filter(|_| !s.automatic_quality)
                    .map(|i| s.variants[i].height);
                choose_codec(&s.variants, options.codec.as_deref(), height).or(current)
            }
        } else {
            current
        };
        if options.render != old.render {
            if let Err(error) = s.player.set_render_quality(options.render) {
                let _ = s.player.set_render_quality(old.render);
                return Err(error);
            }
        }
        if options.compressor != old.compressor {
            if let Err(error) = s.player.set_compressor(options.compressor) {
                let _ = s.player.set_render_quality(old.render);
                return Err(error);
            }
        }
        let effects = options.video_processing();
        let previous_effects = old.video_processing();
        if effects != previous_effects {
            if let Err(error) = s.player.set_video_processing(effects) {
                let _ = s.player.set_video_processing(previous_effects);
                let _ = s.player.set_render_quality(old.render);
                let _ = s.player.set_compressor(old.compressor);
                return Err(error);
            }
        }
        s.options = options.clone();
        if let Some(index) = next.filter(|i| {
            current != Some(*i) || (s.channel.is_some() && old.low_latency != options.low_latency)
        }) {
            let start = s.player.position().unwrap_or(s.start);
            if let Err(error) = s.load(index, start) {
                s.options = old;
                let _ = s.player.set_render_quality(s.options.render);
                let _ = s.player.set_compressor(s.options.compressor);
                if effects != previous_effects {
                    let _ = s.player.set_video_processing(previous_effects);
                }
                return Err(error);
            }
        }
        if let Some(client) = next_live_client {
            s.live_client = client;
        }
        s.auto_bandwidth = auto_bandwidth;
        Ok(())
    }
    fn open_channel(&self, channel: &str) -> Result<()> {
        self.open(channel, true, 0.)
    }
    fn open_video(&self, id: &str, start: f64) -> Result<()> {
        self.open(id, false, start)
    }
    fn set_paused(&self, paused: bool) -> Result<()> {
        let mut s = self.native.borrow_mut();
        s.user_paused = paused;
        s.sync_pause()
    }
    fn set_minimized(&self, minimized: bool, pause_policy: bool) -> Result<()> {
        let mut s = self.native.borrow_mut();
        s.minimize_pause = minimized && pause_policy;
        s.sync_pause()
    }
    fn set_volume(&self, volume: f64) -> Result<()> {
        let mut s = self.native.borrow_mut();
        s.player.set_volume(volume)?;
        s.state.volume = volume.clamp(0., crate::player::HLS_MAX_VOLUME);
        s.changed = true;
        Ok(())
    }
    fn set_muted(&self, muted: bool) -> Result<()> {
        let mut s = self.native.borrow_mut();
        s.player.set_muted(muted)?;
        s.state.muted = muted;
        s.changed = true;
        Ok(())
    }
    fn set_quality(&self, group: &str) -> Result<()> {
        let mut s = self.native.borrow_mut();
        anyhow::ensure!(
            !s.audio_only,
            "{}",
            crate::i18n::text("Сначала выключите режим «Только аудио»")
        );
        let auto = group == "auto";
        let i = if auto {
            choose_codec(&s.variants, s.options.codec.as_deref(), None)
                .or_else(|| s.variants.iter().position(|v| !v.audio_only))
                .or_else(|| (!s.variants.is_empty()).then_some(0))
        } else {
            s.variants.iter().position(|v| v.key() == group)
        }
        .context(crate::i18n::text("Качество недоступно"))?;
        if !auto && s.variants[i].audio_only {
            drop(s);
            return self.set_audio_only(true);
        }
        let old_limit = s.auto_bandwidth.take();
        if old_limit.is_some() || s.variants[i].key() != s.state.quality {
            let start = s.player.position().unwrap_or(s.start);
            if let Err(error) = s.load(i, start) {
                s.auto_bandwidth = old_limit;
                return Err(error);
            }
        }
        s.automatic_quality = auto;
        Ok(())
    }
    fn audio_only(&self) -> bool {
        self.native.borrow().audio_only
    }

    fn set_audio_only(&self, enabled: bool) -> Result<()> {
        let mut s = self.native.borrow_mut();
        if enabled == s.audio_only {
            return Ok(());
        }
        let current = s.variants.iter().position(|v| v.key() == s.state.quality);
        let previous_video = if enabled {
            current
                .filter(|&i| !s.variants[i].audio_only)
                .map(|i| s.variants[i].key().to_owned())
        } else {
            s.video_quality.clone()
        };
        s.player.set_audio_only(enabled)?;
        s.audio_only = enabled;
        let wanted = previous_video
            .as_ref()
            .and_then(|key| s.variants.iter().find(|v| v.key() == key));
        if s.channel.is_some() && !s.variants.is_empty() {
            let next = s.preferred_index(&s.variants, wanted);
            if Some(next) != current {
                if let Err(error) = s.load(next, 0.) {
                    s.audio_only = !enabled;
                    let _ = s.player.set_audio_only(!enabled);
                    return Err(error);
                }
            }
        }
        s.video_quality = if enabled { previous_video } else { None };
        Ok(())
    }
    fn dvr(&self) -> Option<Dvr> {
        let s = self.native.borrow();
        let ranges = s.live.as_ref()?.ranges();
        (!ranges.is_empty()).then(|| Dvr {
            ranges,
            position: s.dvr_position(),
        })
    }
    fn seek_live(&self, mut time: i64, forward: bool) -> Result<()> {
        let mut s = self.native.borrow_mut();
        let live = s
            .live
            .as_ref()
            .context(crate::i18n::text("Плеер не подключён к эфиру"))?;
        if let Some(position) = s.dvr_position().filter(|_| forward) {
            let Some(next) = live.next_cached_start(position) else {
                return s.resume_live();
            };
            time = time.max(next);
        }
        let (start, feed) = live.rewind(time)?;
        s.feed(feed)?;
        s.replay_start = Some(start);
        s.sync_pause()
    }
    fn resume_live(&self) -> Result<()> {
        self.native.borrow_mut().resume_live()
    }
    fn local_clip(&self) -> Result<LocalClip> {
        let s = self.native.borrow();
        anyhow::ensure!(
            !s.audio_only
                && !s
                    .variants
                    .iter()
                    .any(|v| v.key() == s.state.quality && v.audio_only),
            "{}",
            crate::i18n::text("Включите видео, чтобы сохранить клип")
        );
        s.live
            .as_ref()
            .context(crate::i18n::text("Плеер не подключён к эфиру"))?
            .clip(s.dvr_position())
    }
    fn automatic_quality(&self) -> bool {
        self.native.borrow().automatic_quality
    }
    fn refresh_qualities(&self) {
        let mut s = self.native.borrow_mut();
        if let Some(key) = &s.channel {
            if s.resolving.is_none() {
                s.resolving = Some(self.resolve(key, Some(&s.live_client)));
            }
            s.notify_refresh = true;
        }
    }
    fn position(&self) -> Option<f64> {
        self.native.borrow().player.position()
    }
    fn seek(&self, seconds: f64) -> Result<()> {
        let mut s = self.native.borrow_mut();
        anyhow::ensure!(
            s.channel.is_none(),
            "{}",
            crate::i18n::text("Перемотка доступна в записи")
        );
        anyhow::ensure!(
            seconds.is_finite() && seconds >= 0.,
            "{}",
            crate::i18n::text("Недопустимая позиция")
        );
        if s.resolving.is_some() {
            s.start = seconds;
            return Ok(());
        }
        s.player.seek(seconds)
    }
    fn take_events(&self) -> Vec<PlayerEvent> {
        let mut s = self.native.borrow_mut();
        let mut out = vec![];
        if s.live.is_some() && s.resolving.is_none() && Instant::now() >= s.next_refresh {
            if let Some(key) = &s.channel {
                s.resolving = Some(self.resolve(key, Some(&s.live_client)));
            }
        }
        if let Err(e) = s.poll(&mut out) {
            s.state.playing = false;
            out.push(PlayerEvent::Error(format!("{e:#}")));
        }
        if s.changed || !out.is_empty() {
            s.changed = false;
            crate::diagnostics::log(
                serde_json::json!({"event":"hls-state","playing":s.state.playing,"paused":s.state.paused,"quality":s.state.quality}),
            );
            out.push(PlayerEvent::State(s.state.clone()));
        }
        out
    }
}

fn choose_codec(
    variants: &[Variant],
    codec: Option<&str>,
    target_height: Option<u32>,
) -> Option<usize> {
    // Renditions arrive in quality order, so ties keep the highest ranked choice.
    variants
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.audio_only && codec.is_none_or(|c| v.codec == c))
        .min_by_key(|(_, v)| target_height.map_or(0, |h| v.height.abs_diff(h)))
        .map(|(i, _)| i)
}

fn quality_within_bandwidth(variants: &[Variant], codec: Option<&str>, limit: u64) -> usize {
    let video = variants.iter().enumerate().filter(|(_, v)| !v.audio_only);
    let mut fits = video
        .clone()
        .filter(|(_, v)| v.bandwidth != 0 && v.bandwidth <= limit);
    fits.clone()
        .find(|(_, v)| codec.is_none_or(|codec| v.codec == codec))
        .or_else(|| fits.next())
        .or_else(|| {
            video.rev().min_by_key(|(_, v)| {
                if v.bandwidth == 0 {
                    u64::MAX
                } else {
                    v.bandwidth
                }
            })
        })
        .map_or(0, |(index, _)| index)
}

fn same_rendition(a: &Variant, b: &Variant) -> bool {
    a.key() == b.key() && a.id == b.id && a.height == b.height && a.codec == b.codec
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dvr_nearest_never_selects_an_unavailable_segment() {
        let dvr = Dvr {
            ranges: vec![(1_000, 2_000), (5_000, 6_000)],
            position: None,
        };
        assert_eq!(dvr.nearest(0), Some(1_000));
        assert_eq!(dvr.nearest(3_000), Some(1_999));
        assert_eq!(dvr.nearest(4_000), Some(5_000));
        assert_eq!(dvr.nearest(8_000), Some(5_999));
    }

    fn rendition(height: u32, codec: &'static str) -> Variant {
        Variant {
            audio_only: false,
            name: format!("{height}p60"),
            id: format!("{height}-{codec}"),
            codec,
            height,
            url: "https://example.com/first".into(),
            bandwidth: 0,
            is_source: false,
            via_proxy: false,
        }
    }

    #[test]
    fn refreshing_a_live_master_upgrades_auto_and_preserves_explicit_quality() {
        let previous = rendition(720, "H.264");
        let mut renewed = previous.clone();
        renewed.url = "https://example.com/renewed".into();
        let variants = [rendition(1080, "HEVC"), rendition(1080, "H.264"), renewed];
        assert_eq!(
            rendition_after_refresh(&variants, Some(&previous), true, None),
            0
        );
        assert_eq!(
            rendition_after_refresh(&variants, Some(&previous), true, Some("H.264")),
            1
        );
        assert_eq!(
            rendition_after_refresh(&variants, Some(&previous), false, None),
            2
        );
        assert!(same_rendition(&previous, &variants[2]));
        assert_eq!(
            rendition_after_refresh(&variants[..2], Some(&previous), false, None),
            1
        );
        assert_eq!(
            rendition_after_refresh(&variants, None, true, Some("AV1")),
            0
        );
    }

    #[test]
    fn auto_picks_the_best_video_that_fits_and_uses_the_smallest_video_as_a_floor() {
        let mut variants = [
            rendition(1080, "H.264"),
            rendition(720, "HEVC"),
            rendition(360, "H.264"),
            rendition(160, "H.264"),
            rendition(0, ""),
        ];
        for (variant, bitrate) in variants
            .iter_mut()
            .zip([8_000_000, 2_000_000, 800_000, 240_000, 96_000])
        {
            variant.bandwidth = bitrate;
        }
        variants[4].audio_only = true;
        assert_eq!(quality_within_bandwidth(&variants, None, 3_000_000), 1);
        assert_eq!(
            quality_within_bandwidth(&variants, Some("H.264"), 3_000_000),
            2
        );
        assert_eq!(
            quality_within_bandwidth(&variants, Some("HEVC"), 400_000),
            3
        );
        assert_eq!(quality_within_bandwidth(&variants, None, 120_000), 3);
    }

    #[test]
    fn two_different_originals_can_have_the_same_chunked_key() {
        let mut lower = rendition(720, "H.264");
        let mut upper = rendition(1080, "HEVC");
        lower.is_source = true;
        upper.is_source = true;
        assert_eq!(lower.key(), upper.key());
        assert!(!same_rendition(&lower, &upper));
    }
}

fn rendition_after_refresh(
    found: &[Variant],
    previous: Option<&Variant>,
    auto: bool,
    codec: Option<&str>,
) -> usize {
    if let Some(previous) = previous.filter(|_| !auto) {
        if let Some(index) = found.iter().position(|v| same_rendition(v, previous)) {
            return index;
        }
        let target = Some(previous.height);
        return choose_codec(found, Some(previous.codec), target)
            .or_else(|| choose_codec(found, None, target))
            .unwrap_or(0);
    }
    choose_codec(found, codec, None)
        .or_else(|| choose_codec(found, None, None))
        .unwrap_or(0)
}
