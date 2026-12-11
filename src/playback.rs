mod live_catch_up;
mod proxy;
use crate::telegram::web_proxy::{Status as ProxyStatus, WebProxy};
use crate::{
    player::{IdlePlayer, Player, PlayerEvent as MpvEvent, RtxStatus},
    preferences::{HlsSettings, SavedQuality},
    stream::{
        self, same_rendition, Feed, HlsClient, LiveDelivery, LiveSession, LocalClip, Variant,
    },
    web_player::{PlaybackState, PlayerEvent, Quality},
};
use anyhow::{Context, Result};
use eframe::egui;
use live_catch_up::LiveCatchUp;
pub(crate) use proxy::ProxyChoice;
use proxy::ProxyState;
use std::{
    cell::RefCell,
    sync::{atomic::Ordering, mpsc, Arc},
    time::{Duration, Instant},
};
pub(crate) use stream::ProxyQuality;

pub trait Playback {
    fn open_channel(&self, channel: &str) -> Result<()>;
    fn open_video(&self, id: &str, start: f64) -> Result<()>;
    fn set_paused(&self, paused: bool) -> Result<()>;
    fn set_muted(&self, muted: bool) -> Result<()>;
    fn set_volume(&self, volume: f64) -> Result<()>;
    fn set_quality(&self, group: &str) -> Result<()>;
    fn restore_quality(&self, quality: &SavedQuality) -> Result<()> {
        self.set_quality(&quality.group)
    }
    fn initializing(&self) -> bool {
        false
    }
    fn automatic_quality(&self) -> bool {
        false
    }
    fn refresh_qualities(&self) {}
    fn proxy_choice(&self, _quality: ProxyQuality) -> Option<ProxyChoice> {
        None
    }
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
    fn set_watch_keys(&self, _enabled: bool) -> Result<()> {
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

enum Manifest {
    Preview(Vec<Variant>),
    Complete(Result<Vec<Variant>>),
}

struct NativeState {
    player: Option<Player>,
    initializing: Option<mpsc::Receiver<Result<IdlePlayer>>>,
    live_client: HlsClient,
    proxies: [ProxyState; 2],
    options: HlsSettings,
    live: Option<LiveSession>,
    live_catch_up: LiveCatchUp,
    archive_live: bool,
    replay_start: Option<i64>,
    audio_only: bool,
    video_quality: Option<String>,
    pending_quality: Option<SavedQuality>,
    channel: Option<String>,
    variants: Vec<Variant>,
    resolving: Option<mpsc::Receiver<Manifest>>,
    automatic_quality: bool,
    upgrade_after: Instant,
    notify_refresh: bool,
    next_refresh: Instant,
    start: f64,
    vod_loaded: bool,
    pending_vod_seek: Option<f64>,
    playback_started: bool,
    user_paused: bool,
    minimize_pause: bool,
    state: PlaybackState,
    changed: bool,
}

const UPGRADE_INTERVAL: Duration = Duration::from_secs(10);
const AFTER_SLOW_DOWNLOAD: Duration = Duration::from_secs(30);

impl NativeState {
    fn ready_player(&mut self) -> Result<&mut Player> {
        self.player
            .as_mut()
            .context(crate::i18n::text("Плеер не открыт"))
    }

    fn finish_initialization(&mut self) -> Result<bool> {
        let Some(rx) = &self.initializing else {
            return Ok(self.player.is_some());
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(false),
            Err(error) => Err(error.into()),
        };
        self.initializing = None;
        let mut player = result?.into_player();
        player.set_render_quality(self.options.render)?;
        player.set_video_processing(self.options.video_processing())?;
        if self.options.compressor {
            player.set_compressor(true)?;
        }
        player.set_volume(self.state.volume)?;
        player.set_muted(self.state.muted)?;
        if self.audio_only {
            player.set_audio_only(true)?;
        }
        player.set_paused(self.user_paused || self.minimize_pause)?;
        self.player = Some(player);
        Ok(true)
    }

    fn dvr_position(&self) -> Option<i64> {
        self.replay_start.map(|start| {
            start
                + (self
                    .player
                    .as_ref()
                    .and_then(Player::position)
                    .unwrap_or(0.)
                    * 1000.) as i64
        })
    }

    fn resume_live(&mut self) -> Result<()> {
        let live = self
            .live
            .as_ref()
            .context(crate::i18n::text("Плеер не подключён к эфиру"))?;
        self.feed(live.live(), live.delivery())?;
        self.replay_start = None;
        self.sync_pause()
    }
    fn feed(&mut self, feed: Feed, delivery: LiveDelivery) -> Result<()> {
        self.reset_live_catch_up();
        let flag = feed.cancel_handle();
        self.ready_player()?.play_stream(
            Box::new(feed),
            Arc::new(move || flag.store(true, Ordering::Release)),
            delivery,
        )?;
        self.playback_started = false;
        self.state.playing = false;
        Ok(())
    }
    fn load(&mut self, index: usize, start: f64) -> Result<()> {
        let v = self.variants[index].clone();
        let group = v.key().to_owned();
        if self.channel.is_some() {
            self.load_live(self.live_client.clone(), v, group)
        } else {
            self.ready_player()?.play_url(&v.url, start)?;
            self.live.take();
            self.state.quality = group;
            self.replay_start = None;
            self.vod_loaded = false;
            self.state.duration = 0.;
            self.playback_started = false;
            self.state.playing = false;
            self.sync_pause()
        }
    }
    fn load_live(&mut self, client: HlsClient, variant: Variant, group: String) -> Result<()> {
        let channel = self
            .channel
            .clone()
            .context(crate::i18n::text("Плеер не подключён к эфиру"))?;
        let delivery = self.selected_live_delivery(&variant);
        let (session, feed) =
            LiveSession::start_with_options(client, channel, variant, self.archive_live, delivery)?;
        self.install_live(session, feed, group)
    }
    fn selected_live_delivery(&self, variant: &Variant) -> LiveDelivery {
        if self.audio_only {
            LiveDelivery::LowLatency
        } else {
            live_delivery(variant, self.options.low_latency, self.automatic_quality)
        }
    }
    fn install_live(&mut self, session: LiveSession, feed: Feed, group: String) -> Result<()> {
        self.feed(feed, session.delivery())?;
        self.live = Some(session);
        self.state.quality = group;
        self.replay_start = None;
        self.state.playing = false;
        self.sync_pause()
    }
    fn sync_pause(&mut self) -> Result<()> {
        let paused = self.user_paused || self.minimize_pause;
        if let Some(player) = &self.player {
            player.set_paused(paused)?;
        }
        self.state.paused = paused;
        self.state.playing = self.playback_started && !paused;
        if paused {
            self.reset_live_catch_up();
            if let Some(live) = &self.live {
                live.cancel_upgrade();
            }
        }
        self.changed = true;
        Ok(())
    }

    fn reset_live_catch_up(&mut self) {
        if let Some(player) = &self.player {
            self.live_catch_up.update(player, None);
        }
    }

    fn update_live_catch_up(&mut self) {
        let floor = self
            .live
            .as_ref()
            .filter(|_| {
                self.options.catch_up_live
                    && self.state.playing
                    && !self.audio_only
                    && self.replay_start.is_none()
            })
            .and_then(|live| live.delivery().catch_up_floor());
        if let Some(player) = &self.player {
            self.live_catch_up.update(player, floor);
        }
    }

    fn preferred_index(&self, found: &[Variant], previous: Option<&Variant>) -> usize {
        if self.audio_only {
            if let Some(index) = found.iter().position(|v| v.audio_only) {
                return index;
            }
            if self.channel.is_some() {
                return live_auto_quality(found, self.options.codec.as_deref(), None);
            }
        }
        if self.channel.is_some() && self.automatic_quality {
            return live_auto_quality(found, self.options.codec.as_deref(), previous);
        }
        rendition_after_refresh(
            found,
            previous,
            self.automatic_quality,
            self.options.codec.as_deref(),
        )
    }
    fn request_proxy(&mut self, quality: ProxyQuality, ctx: &egui::Context) -> Result<()> {
        let choice = self.proxies[quality as usize]
            .choice(quality, &self.variants)
            .context(crate::i18n::text("Качество недоступно"))?;
        if !choice.selected {
            if let Some(live) = &self.live {
                live.cancel_upgrade();
            }
            let channel = self
                .channel
                .as_deref()
                .context(crate::i18n::text("Плеер не подключён к эфиру"))?;
            self.proxies[quality as usize].start(
                quality,
                self.options.proxy.as_deref(),
                0,
                ctx,
                &self.live_client,
                channel,
                self.options.codec.as_deref(),
            )?;
        }
        // Keep the active stream and its tunnel alive while the new track is probed.
        let other = &mut self.proxies[quality.other() as usize];
        if !matches!(other, ProxyState::Playing { .. }) {
            *other = ProxyState::Idle;
        }
        Ok(())
    }

    fn apply_manifest(
        &mut self,
        found: Vec<Variant>,
        complete: bool,
        ctx: &egui::Context,
    ) -> Result<()> {
        anyhow::ensure!(
            !found.is_empty(),
            "{}",
            crate::i18n::text("У Twitch нет доступных вариантов качества")
        );
        if self.replay_start.is_some() {
            return Ok(());
        }
        let saved = self.pending_quality.as_ref().filter(|_| !self.audio_only);
        let restored =
            saved.and_then(|q| saved_rendition(q, &found, self.options.codec.as_deref()));
        let proxy = saved
            .and_then(|q| ProxyQuality::from_group(&q.group))
            .filter(|_| {
                complete
                    && restored.is_none()
                    && self.channel.is_some()
                    && found.iter().any(|v| !v.audio_only)
            });
        let was_auto = self.automatic_quality;
        if saved.is_some() {
            self.automatic_quality = restored.is_none();
        }
        let old = self.variants.iter().find(|v| v.key() == self.state.quality);
        let previous_video = self
            .video_quality
            .as_ref()
            .and_then(|key| self.variants.iter().find(|v| v.key() == key));
        let index =
            restored.unwrap_or_else(|| self.preferred_index(&found, previous_video.or(old)));
        let next = &found[index];
        let keep_playing = ProxyQuality::from_group(&self.state.quality).is_some()
            || (was_auto == self.automatic_quality && old.is_some_and(|v| same_rendition(v, next)));
        // A refreshed manifest has new signed URLs even when the stream is unchanged.
        let previous = std::mem::replace(&mut self.variants, found);
        if !keep_playing {
            if let Err(error) = self.load(index, self.start) {
                self.variants = previous;
                self.automatic_quality = was_auto;
                return Err(error);
            }
        }
        self.update_qualities();
        if complete && (restored.is_some() || proxy.is_some()) {
            self.pending_quality = None;
        }
        if let Some(quality) = proxy {
            self.request_proxy(quality, ctx)?;
        }
        Ok(())
    }

    fn update_qualities(&mut self) {
        self.state.qualities = self
            .variants
            .iter()
            .map(|v| Quality {
                name: v.label(),
                group: v.key().to_owned(),
                codec: v.codec.to_owned(),
                height: v.height,
                audio_only: v.audio_only,
            })
            .collect();
        self.changed = true;
    }

    fn adapt_live_quality(&mut self) -> Result<()> {
        let Some(live) = &self.live else {
            return Ok(());
        };
        let applied = live.take_upgrade();
        let delivery = live.delivery();
        if let Some((selected, fresh)) = live.take_fresh_routes() {
            for track in &mut self.variants {
                if let Some(updated) = fresh.iter().find(|v| same_rendition(v, track)) {
                    track.url.clone_from(&updated.url);
                }
            }
            self.state.quality = selected.key().to_owned();
            if let Some(existing) = self.variants.iter_mut().find(|v| v.key() == selected.key()) {
                *existing = selected;
            } else {
                self.variants.push(selected);
            }
            self.update_qualities();
        }
        if let Some((quality, reader)) = applied {
            if let Some(feed) = reader.filter(|_| self.replay_start.is_none()) {
                self.feed(feed, delivery)?;
                self.sync_pause()?;
            }
            self.state.quality = quality;
            self.changed = true;
            self.upgrade_after = Instant::now() + UPGRADE_INTERVAL;
        }
        if self.audio_only
            || self.replay_start.is_some()
            || self.state.paused
            || self.proxies.iter().any(ProxyState::pending)
            || ProxyQuality::from_group(&self.state.quality).is_some()
        {
            return Ok(());
        }
        let Some(current) = self.variants.iter().find(|v| v.key() == self.state.quality) else {
            return Ok(());
        };
        let live = self.live.as_ref().unwrap();
        let now = Instant::now();
        if !self.automatic_quality {
            if live.delivery().fixed_parallel()
                && now >= self.upgrade_after
                && live.take_slow_bandwidth().is_some()
            {
                if let Some(channel) = self.channel.as_deref() {
                    live.refresh_fixed_route(&self.live_client, channel, current);
                    self.upgrade_after = now + AFTER_SLOW_DOWNLOAD;
                }
            }
            return Ok(());
        }
        let codec = self.options.codec.as_deref();
        if let Some(limit) = live.take_slow_bandwidth() {
            live.cancel_upgrade();
            self.upgrade_after = now + AFTER_SLOW_DOWNLOAD;
            if let Some(next) = lower_quality(&self.variants, current, codec, limit) {
                crate::diagnostics::log(
                    serde_json::json!({"event":"hls-auto-downgrade","from":current.height,"to":self.variants[next].height,"limit":limit}),
                );
                self.load(next, 0.)?;
            }
        } else if self.state.playing && now >= self.upgrade_after {
            if let Some(next) = live
                .sustained_bandwidth()
                .and_then(|limit| next_quality(&self.variants, current, codec, limit))
            {
                live.prepare_upgrade(&self.live_client, &self.variants[next]);
                self.upgrade_after = now + UPGRADE_INTERVAL;
            }
        }
        Ok(())
    }

    fn proxy_failed(&mut self, quality: ProxyQuality, message: String, out: &mut Vec<PlayerEvent>) {
        if self.state.quality == quality.group() {
            self.live.take();
            self.playback_started = false;
            self.state.playing = false;
        }
        self.proxies[quality as usize] = ProxyState::Failed(message.clone());
        out.push(PlayerEvent::Notice(message));
    }

    fn poll(&mut self, ctx: &egui::Context, out: &mut Vec<PlayerEvent>) -> Result<()> {
        if !self.finish_initialization()? {
            return Ok(());
        }
        if let Some(rx) = &self.resolving {
            let result = match rx.try_recv() {
                Ok(Manifest::Preview(found)) => {
                    if self.live.is_none() {
                        self.apply_manifest(found, false, ctx)?;
                    }
                    None
                }
                Ok(Manifest::Complete(result)) => Some(result),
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
                match result.and_then(|found| self.apply_manifest(found, true, ctx)) {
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
        for quality in ProxyQuality::ALL {
            let Some(channel) = self.channel.as_deref() else {
                break;
            };
            if let Some(result) = self.proxies[quality as usize].poll(
                quality,
                ctx,
                &self.live_client,
                channel,
                self.options.codec.as_deref(),
                self.archive_live,
                self.options.proxy.as_deref(),
            ) {
                match result.and_then(|(session, feed)| {
                    self.install_live(session, feed, quality.group().to_owned())
                }) {
                    Ok(()) => {
                        self.automatic_quality = false;
                        self.proxies[quality.other() as usize] = ProxyState::Idle;
                    }
                    Err(error) => self.proxy_failed(quality, format!("{error:#}"), out),
                }
            }
        }
        self.adapt_live_quality()?;
        if let Some(live) = self
            .live
            .as_ref()
            .filter(|s| s.take_resync() && self.replay_start.is_none())
        {
            self.feed(live.live(), live.delivery())?;
            self.sync_pause()?;
        }
        for ev in self.ready_player()?.take_events() {
            match ev {
                MpvEvent::Loaded if self.channel.is_none() => {
                    let pending = self.pending_vod_seek.take();
                    let player = self.ready_player()?;
                    let duration = player.duration();
                    let seek_error = pending.and_then(|target| {
                        player
                            .seek(duration.map_or(target, |end| target.min(end)))
                            .err()
                    });
                    self.vod_loaded = true;
                    self.state.duration = duration.unwrap_or_default();
                    self.changed = true;
                    if let Some(error) = seek_error {
                        out.push(PlayerEvent::Notice(format!("{error:#}")));
                    }
                }
                MpvEvent::Loaded => {}
                MpvEvent::Playing => {
                    self.playback_started = true;
                    if !self.state.paused {
                        self.state.playing = true;
                        out.push(PlayerEvent::Playing);
                    }
                }
                MpvEvent::Ended | MpvEvent::Error(_) if self.replay_start.is_some() => {
                    self.resume_live()?;
                    out.push(PlayerEvent::Notice(
                        crate::i18n::text("Локальная история закончилась. Возвращаемся к эфиру…")
                            .into(),
                    ));
                }
                MpvEvent::Ended => {
                    self.playback_started = false;
                    self.state.playing = false;
                    out.push(PlayerEvent::Ended);
                }
                MpvEvent::Error(e) => {
                    if let Some(quality) = ProxyQuality::from_group(&self.state.quality) {
                        self.proxy_failed(quality, e, out);
                    } else {
                        self.playback_started = false;
                        self.state.playing = false;
                        out.push(PlayerEvent::Error(e));
                    }
                }
            }
        }
        self.update_live_catch_up();
        Ok(())
    }
}

pub struct HlsPlayer {
    hwnd: isize,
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
        Ok(Self {
            hwnd,
            native: RefCell::new(NativeState {
                player: None,
                initializing: None,
                options: options.clone(),
                live_client: stream::live_client(options)?,
                proxies: Default::default(),
                live: None,
                live_catch_up: LiveCatchUp::default(),
                archive_live,
                replay_start: None,
                audio_only: false,
                video_quality: None,
                pending_quality: None,
                channel: None,
                variants: vec![],
                resolving: None,
                automatic_quality: true,
                upgrade_after: Instant::now() + UPGRADE_INTERVAL,
                notify_refresh: false,
                next_refresh: Instant::now(),
                start: 0.,
                vod_loaded: false,
                pending_vod_seek: None,
                playback_started: false,
                user_paused: false,
                minimize_pause: false,
                changed: false,
                state: PlaybackState {
                    volume: 100.,
                    ..Default::default()
                },
            }),
            ctx,
        })
    }
    fn open(&self, key: &str, live: bool, start: f64) -> Result<()> {
        let mut s = self.native.borrow_mut();
        s.reset_live_catch_up();
        s.live.take();
        s.replay_start = None;
        s.video_quality = None;
        s.pending_quality = None;
        if let Some(player) = &mut s.player {
            player.stop()?;
        } else if s.initializing.is_none() {
            let (tx, rx) = mpsc::channel();
            let hwnd = self.hwnd;
            let ctx = self.ctx.clone();
            std::thread::Builder::new()
                .name("mpv-startup".into())
                .spawn(move || {
                    if tx.send(IdlePlayer::prepare(hwnd)).is_ok() {
                        ctx.request_repaint();
                    }
                })?;
            s.initializing = Some(rx);
        }
        s.proxies = Default::default();
        s.channel = live.then(|| key.to_owned());
        s.start = start;
        s.vod_loaded = false;
        s.pending_vod_seek = None;
        s.state.duration = 0.;
        s.variants.clear();
        s.state.qualities.clear();
        s.state.quality.clear();
        s.playback_started = false;
        s.state.playing = false;
        s.user_paused = false;
        s.sync_pause()?;
        s.automatic_quality = true;
        s.upgrade_after = Instant::now() + UPGRADE_INTERVAL;
        s.notify_refresh = false;
        s.resolving = Some(self.resolve(key, live.then_some(&s.live_client)));
        Ok(())
    }

    fn resolve(&self, key: &str, live_client: Option<&HlsClient>) -> mpsc::Receiver<Manifest> {
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        let key = key.to_owned();
        let live_client = live_client.cloned();
        std::thread::spawn(move || {
            let found = if let Some(client) = live_client {
                stream::resolve_live_with_preview(&client, &key, |found| {
                    if tx.send(Manifest::Preview(found.to_vec())).is_ok() {
                        ctx.request_repaint();
                    }
                })
            } else {
                stream::resolve_vod(&key)
            };
            if tx.send(Manifest::Complete(found)).is_ok() {
                ctx.request_repaint();
            }
        });
        rx
    }
}
impl Playback for HlsPlayer {
    fn initializing(&self) -> bool {
        self.native.borrow().initializing.is_some()
    }
    fn rtx_status(&self) -> RtxStatus {
        self.native
            .borrow()
            .player
            .as_ref()
            .map_or(RtxStatus::Off, Player::rtx_status)
    }

    fn apply_hls_settings(&self, options: &HlsSettings) -> Result<()> {
        let mut s = self.native.borrow_mut();
        let old = s.options.clone();
        let mut next_live_client = None;
        if options.proxy != old.proxy || options.proxy_for_source != old.proxy_for_source {
            next_live_client = Some(stream::live_client(options)?);
        }
        if s.player.is_none() {
            s.options = options.clone();
            if let Some(client) = next_live_client {
                s.live_client = client;
                if let Some(channel) = &s.channel {
                    s.resolving = Some(self.resolve(channel, Some(&s.live_client)));
                }
            }
            return Ok(());
        }

        let current = s.variants.iter().position(|v| v.key() == s.state.quality);
        let next = if s.audio_only {
            current
        } else if options.codec != old.codec
            && ProxyQuality::from_group(&s.state.quality).is_none()
            && !current.is_some_and(|i| options.codec.as_deref() == Some(s.variants[i].codec))
        {
            let height = current
                .filter(|_| !s.automatic_quality || s.channel.is_some())
                .map(|i| s.variants[i].height);
            choose_codec(&s.variants, options.codec.as_deref(), height).or(current)
        } else {
            current
        };
        let player = s.ready_player()?;
        if options.render != old.render {
            if let Err(error) = player.set_render_quality(options.render) {
                let _ = player.set_render_quality(old.render);
                return Err(error);
            }
        }
        if options.compressor != old.compressor {
            if let Err(error) = player.set_compressor(options.compressor) {
                let _ = player.set_render_quality(old.render);
                return Err(error);
            }
        }
        let effects = options.video_processing();
        let previous_effects = old.video_processing();
        if effects != previous_effects {
            if let Err(error) = player.set_video_processing(effects) {
                let _ = player.set_video_processing(previous_effects);
                let _ = player.set_render_quality(old.render);
                let _ = player.set_compressor(old.compressor);
                return Err(error);
            }
        }
        s.options = options.clone();
        if let Some(index) = next.filter(|i| {
            current != Some(*i)
                || (s.channel.is_some() && !s.audio_only && old.low_latency != options.low_latency)
        }) {
            let start = s
                .player
                .as_ref()
                .and_then(Player::position)
                .unwrap_or(s.start);
            if let Err(error) = s.load(index, start) {
                s.options = old.clone();
                let player = s.ready_player()?;
                let _ = player.set_render_quality(old.render);
                let _ = player.set_compressor(old.compressor);
                if effects != previous_effects {
                    let _ = player.set_video_processing(previous_effects);
                }
                return Err(error);
            }
        }
        if let Some(client) = next_live_client {
            s.proxies = Default::default();
            s.live_client = client;
            if let Some(channel) = &s.channel {
                s.resolving = Some(self.resolve(channel, Some(&s.live_client)));
                // The same rendition on a new route needs a new session.
                s.state.quality.clear();
            }
        }
        if !options.catch_up_live {
            s.reset_live_catch_up();
        }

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
        anyhow::ensure!(
            volume.is_finite(),
            "{}",
            crate::i18n::text("Недопустимая громкость")
        );
        if let Some(player) = &s.player {
            player.set_volume(volume)?;
        }
        s.state.volume = volume.clamp(0., crate::player::HLS_MAX_VOLUME);
        s.changed = true;
        Ok(())
    }
    fn set_muted(&self, muted: bool) -> Result<()> {
        let mut s = self.native.borrow_mut();
        if let Some(player) = &s.player {
            player.set_muted(muted)?;
        }
        s.state.muted = muted;
        s.changed = true;
        Ok(())
    }
    fn restore_quality(&self, quality: &SavedQuality) -> Result<()> {
        self.native.borrow_mut().pending_quality = Some(quality.clone());
        Ok(())
    }
    fn set_quality(&self, group: &str) -> Result<()> {
        let mut s = self.native.borrow_mut();
        anyhow::ensure!(
            !s.audio_only,
            "{}",
            crate::i18n::text("Сначала выключите режим «Только аудио»")
        );
        if let Some(quality) = ProxyQuality::from_group(group) {
            s.request_proxy(quality, &self.ctx)?;
            s.pending_quality = None;
            self.ctx.request_repaint();
            return Ok(());
        }
        let auto = group == "auto";
        let i = if auto && s.channel.is_some() && !s.variants.is_empty() {
            let previous = s.variants.iter().find(|v| v.key() == s.state.quality);
            Some(live_auto_quality(
                &s.variants,
                s.options.codec.as_deref(),
                previous,
            ))
        } else if auto {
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
        let was_auto = s.automatic_quality;
        s.automatic_quality = auto;
        if (s.channel.is_some() && auto != was_auto) || s.variants[i].key() != s.state.quality {
            let start = s
                .player
                .as_ref()
                .and_then(Player::position)
                .unwrap_or(s.start);
            if let Err(error) = s.load(i, start) {
                s.automatic_quality = was_auto;
                return Err(error);
            }
        }
        s.proxies = Default::default();
        s.pending_quality = None;
        s.upgrade_after = Instant::now() + UPGRADE_INTERVAL;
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
        if let Some(live) = &s.live {
            live.cancel_upgrade();
        }
        let previous_video = if enabled {
            current
                .filter(|&i| !s.variants[i].audio_only)
                .map(|i| s.variants[i].key().to_owned())
        } else {
            s.video_quality.clone()
        };
        if let Some(player) = &s.player {
            player.set_audio_only(enabled)?;
        }
        s.audio_only = enabled;
        if !enabled && s.pending_quality.is_some() && !s.variants.is_empty() {
            let found = s.variants.clone();
            let complete = s.resolving.is_none();
            s.video_quality = None;
            return s.apply_manifest(found, complete, &self.ctx);
        }
        let wanted = previous_video
            .as_ref()
            .and_then(|key| s.variants.iter().find(|v| v.key() == key));
        if s.channel.is_some() && !s.variants.is_empty() {
            let next = s.preferred_index(&s.variants, wanted);
            let delivery = s.selected_live_delivery(&s.variants[next]);
            if Some(next) != current
                || s.live
                    .as_ref()
                    .is_some_and(|live| live.delivery() != delivery)
            {
                if let Err(error) = s.load(next, 0.) {
                    s.audio_only = !enabled;
                    let _ = s.ready_player()?.set_audio_only(!enabled);
                    return Err(error);
                }
            }
        }
        s.proxies = Default::default();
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
        let delivery = live.delivery();
        let (start, feed) = live.rewind(time)?;
        live.cancel_upgrade();
        s.feed(feed, delivery)?;
        for state in &mut s.proxies {
            if !matches!(state, ProxyState::Playing { .. }) {
                *state = ProxyState::Idle;
            }
        }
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
    fn proxy_choice(&self, quality: ProxyQuality) -> Option<ProxyChoice> {
        let s = self.native.borrow();
        if s.channel.is_none() || s.audio_only {
            return None;
        }
        let state = &s.proxies[quality as usize];
        let mut choice = state.choice(quality, &s.variants)?;
        if matches!(state, ProxyState::Idle) && s.options.proxy.is_none() {
            choice.hint = format!("{} · {}", stream::quality_relay::provider(), choice.hint);
        }
        if matches!(state, ProxyState::Playing { .. }) {
            choice.selected = !s.proxies.iter().any(ProxyState::pending);
            if let Some(live) = &s.live {
                choice.hint = live.status();
            }
        }
        Some(choice)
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
        let state = self.native.borrow();
        // A newly loaded VOD can expose zero before mpv applies its start offset.
        if state.channel.is_none() && !state.playback_started {
            return None;
        }
        state.player.as_ref().and_then(Player::position)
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
        if !s.vod_loaded && !s.variants.is_empty() {
            s.pending_vod_seek = Some(seconds);
            return Ok(());
        }
        s.ready_player()?.seek(seconds)
    }
    fn take_events(&self) -> Vec<PlayerEvent> {
        let mut s = self.native.borrow_mut();
        let mut out = vec![];
        if s.live.is_some() && s.resolving.is_none() && Instant::now() >= s.next_refresh {
            if let Some(key) = &s.channel {
                s.resolving = Some(self.resolve(key, Some(&s.live_client)));
            }
        }
        if let Err(e) = s.poll(&self.ctx, &mut out) {
            s.playback_started = false;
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

fn live_delivery(variant: &Variant, low_latency: bool, automatic: bool) -> LiveDelivery {
    if automatic && !variant.audio_only {
        LiveDelivery::Adaptive { low_latency }
    } else if !variant.audio_only && variant.height >= 1080 {
        LiveDelivery::Parallel { low_latency }
    } else if !variant.audio_only {
        LiveDelivery::BufferedVideo { low_latency }
    } else if low_latency {
        LiveDelivery::LowLatency
    } else {
        LiveDelivery::Stable
    }
}

fn saved_rendition(
    saved: &SavedQuality,
    variants: &[Variant],
    codec: Option<&str>,
) -> Option<usize> {
    // Source is a role, even when a different channel uses a different resolution.
    if saved.group == "chunked" {
        return variants.iter().position(|v| !v.audio_only && v.is_source);
    }
    let height = ProxyQuality::from_group(&saved.group).map_or(saved.height, |q| q.height());
    variants
        .iter()
        .enumerate()
        .filter(|(_, v)| {
            !v.audio_only && (v.key() == saved.group || (height > 0 && v.height == height))
        })
        .min_by_key(|(_, v)| {
            (
                codec.is_some_and(|c| c != v.codec),
                v.key() != saved.group,
                v.name != saved.name,
            )
        })
        .map(|(i, _)| i)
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

fn live_auto_quality(
    variants: &[Variant],
    codec: Option<&str>,
    previous: Option<&Variant>,
) -> usize {
    if let Some(index) = previous
        .filter(|v| !v.audio_only)
        .and_then(|old| variants.iter().position(|v| same_rendition(v, old)))
    {
        return index;
    }
    // Prefer the highest video up to 360p at startup. If the channel only
    // offers larger renditions, start at the smallest available one.
    let ceiling = previous.filter(|v| v.height > 0).map_or(360, |v| v.height);
    let video = variants.iter().enumerate().filter(|(_, v)| !v.audio_only);
    video
        .clone()
        .filter(|(_, v)| v.height != 0)
        .min_by_key(|(_, v)| {
            (
                v.height > ceiling,
                v.height.abs_diff(ceiling),
                codec.is_some_and(|c| c != v.codec),
                v.bandwidth,
            )
        })
        .or_else(|| {
            video.min_by_key(|(_, v)| {
                if v.bandwidth == 0 {
                    u64::MAX
                } else {
                    v.bandwidth
                }
            })
        })
        .map_or(0, |(index, _)| index)
}

// Resolution is optional in HLS. Some masters provide only bitrates, and
// Twitch can advertise the original without specifying its dimensions.
fn quality_rank(variant: &Variant, known_heights: bool) -> Option<u64> {
    if variant.audio_only {
        return None;
    }
    if !known_heights {
        return (variant.bandwidth > 0).then_some(variant.bandwidth);
    }
    match variant.height {
        0 if variant.is_source => Some(u64::MAX),
        0 => None,
        height => Some(u64::from(height)),
    }
}

fn ranked_video(variants: &[Variant]) -> impl Fn(&Variant) -> Option<u64> {
    let known_heights = variants.iter().any(|v| !v.audio_only && v.height > 0);
    move |variant| quality_rank(variant, known_heights)
}

fn next_quality(
    variants: &[Variant],
    current: &Variant,
    codec: Option<&str>,
    limit: u64,
) -> Option<usize> {
    let rank = ranked_video(variants);
    let current_rank = rank(current)?;
    let next = variants
        .iter()
        .filter_map(&rank)
        .filter(|&r| r > current_rank)
        .min()?;
    variants
        .iter()
        .enumerate()
        .filter(|(_, v)| rank(v) == Some(next) && v.bandwidth > 0 && v.bandwidth <= limit)
        .min_by_key(|(_, v)| {
            (
                codec.is_some_and(|c| c != v.codec),
                v.codec != current.codec,
                v.bandwidth,
            )
        })
        .map(|(index, _)| index)
}

fn lower_quality(
    variants: &[Variant],
    current: &Variant,
    codec: Option<&str>,
    limit: u64,
) -> Option<usize> {
    let rank = ranked_video(variants);
    let current_rank = rank(current)?;
    let lower = variants.iter().enumerate().filter_map(|(index, v)| {
        let r = rank(v)?;
        (r < current_rank).then_some((index, v, r))
    });
    lower
        .clone()
        .filter(|(_, v, _)| v.bandwidth > 0 && v.bandwidth <= limit)
        .min_by_key(|(_, v, r)| {
            (
                std::cmp::Reverse(*r),
                codec.is_some_and(|c| c != v.codec),
                v.bandwidth,
            )
        })
        .or_else(|| lower.min_by_key(|(_, v, r)| (*r, v.bandwidth)))
        .map(|(index, _, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "official-only")]
    #[test]
    fn official_build_disables_native_playback_and_guest_lookup() {
        assert!(HlsPlayer::new(1, egui::Context::default(), &HlsSettings::default()).is_err());
        let result = stream::quality_relay::lookup("recrent", ProxyQuality::FullHd, None);
        assert_eq!(
            result
                .err()
                .expect("guest lookup must be disabled")
                .to_string(),
            "Native HLS disabled in this build"
        );
    }

    #[cfg(not(feature = "official-only"))]
    #[test]
    fn controls_and_poll_remain_available_during_native_startup() {
        let player = HlsPlayer::new(1, egui::Context::default(), &HlsSettings::default()).unwrap();
        let (finish, rx) = mpsc::channel();
        player.native.borrow_mut().initializing = Some(rx);
        player.set_volume(27.).unwrap();
        player.set_muted(true).unwrap();
        player.set_paused(true).unwrap();
        player.set_audio_only(true).unwrap();
        assert!(player.initializing());
        assert!(player.position().is_none());
        assert!(player.take_events().iter().any(|event| matches!(event,
            PlayerEvent::State(state) if state.volume == 27. && state.muted && state.paused)));
        assert!(player.audio_only());
        finish
            .send(Err(anyhow::anyhow!("startup fixture")))
            .ok()
            .unwrap();
        assert!(player
            .take_events()
            .iter()
            .any(|event| matches!(event, PlayerEvent::Error(e) if e == "startup fixture")));
        assert!(!player.initializing());
        assert!(player.take_events().is_empty());
    }

    #[cfg(not(feature = "official-only"))]
    #[test]
    fn radio_prefers_audio_and_uses_low_latency_even_without_a_separate_audio_track() {
        let options = HlsSettings {
            low_latency: false,
            ..Default::default()
        };
        let player = HlsPlayer::new(1, egui::Context::default(), &options).unwrap();
        player.set_audio_only(true).unwrap();
        let mut state = player.native.borrow_mut();
        state.channel = Some("fixture".into());
        let mut tracks = vec![rendition(1080, "H.264"), rendition(360, "H.264")];
        let selected = state.preferred_index(&tracks, tracks.first());
        assert_eq!(tracks[selected].height, 360);
        assert!(state.selected_live_delivery(&tracks[selected]) == LiveDelivery::LowLatency);

        let mut audio = tracks[0].clone();
        audio.audio_only = true;
        tracks.push(audio);
        let selected = state.preferred_index(&tracks, None);
        assert!(tracks[selected].audio_only);
        assert!(state.selected_live_delivery(&tracks[selected]) == LiveDelivery::LowLatency);
    }

    #[cfg(not(feature = "official-only"))]
    #[test]
    fn recording_seek_keeps_the_latest_target_while_the_native_file_opens() {
        let player = HlsPlayer::new(1, egui::Context::default(), &HlsSettings::default()).unwrap();
        let (_manifest, waiting) = mpsc::channel();
        player.native.borrow_mut().resolving = Some(waiting);
        player.seek(5.).unwrap();
        assert_eq!(player.native.borrow().start, 5.);

        let mut state = player.native.borrow_mut();
        state.resolving = None;
        state.variants.push(rendition(720, "avc1"));
        drop(state);
        player.seek(10.).unwrap();
        player.seek(15.).unwrap();
        assert_eq!(player.native.borrow().pending_vod_seek, Some(15.));
    }

    #[cfg(not(feature = "official-only"))]
    #[test]
    fn initialized_playback_resumes_after_repeated_pause_without_another_restart_event() {
        let player = HlsPlayer::new(1, egui::Context::default(), &HlsSettings::default()).unwrap();
        assert!(!player.native.borrow().state.playing);
        player.native.borrow_mut().playback_started = true;
        for _ in 0..2 {
            player.set_paused(true).unwrap();
            assert!(!player.native.borrow().state.playing);
            player.set_paused(false).unwrap();
            assert!(player.native.borrow().state.playing);
        }
        player.set_minimized(true, true).unwrap();
        player.set_paused(true).unwrap();
        player.set_minimized(false, true).unwrap();
        assert!(player.native.borrow().state.paused);
        assert!(!player.native.borrow().state.playing);
    }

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

    #[test]
    fn restores_saved_tracks_across_channels_and_prefers_direct_hd_over_proxy() {
        let mut tracks = [
            rendition(1080, "HEVC"),
            rendition(720, "H.264"),
            rendition(720, "H.264"),
        ];
        tracks[0].is_source = true;
        tracks[1].name = "720p30".into();
        tracks[1].id = "other-720-30".into();
        let mut saved = SavedQuality {
            group: "previous-720".into(),
            height: 720,
            name: "720p60".into(),
        };
        assert_eq!(saved_rendition(&saved, &tracks, None), Some(2));
        saved.group = tracks[1].id.clone();
        assert_eq!(saved_rendition(&saved, &tracks, None), Some(1));
        tracks[2].codec = "AV1";
        assert_eq!(saved_rendition(&saved, &tracks, Some("AV1")), Some(2));
        saved.group = "chunked".into();
        assert_eq!(saved_rendition(&saved, &tracks, None), Some(0));
        saved.group = ProxyQuality::FullHd.group().into();
        assert_eq!(saved_rendition(&saved, &tracks, None), Some(0));
        assert_eq!(saved_rendition(&saved, &tracks[1..], None), None);
    }

    #[cfg(not(feature = "official-only"))]
    #[test]
    fn choosing_auto_cancels_a_saved_quality_before_the_full_manifest_arrives() {
        let ctx = egui::Context::default();
        let player = HlsPlayer::new(1, ctx.clone(), &HlsSettings::default()).unwrap();
        let fallback = rendition(360, "H.264");
        let hd = rendition(1080, "H.264");
        {
            let mut state = player.native.borrow_mut();
            state.channel = Some("test".into());
            state.state.quality = fallback.key().to_owned();
            state.variants = vec![fallback.clone()];
        }
        player
            .restore_quality(&SavedQuality {
                group: hd.key().to_owned(),
                height: hd.height,
                name: hd.name.clone(),
            })
            .unwrap();
        player
            .native
            .borrow_mut()
            .apply_manifest(vec![fallback.clone()], false, &ctx)
            .unwrap();
        assert!(player.native.borrow().pending_quality.is_some());
        player.set_quality("auto").unwrap();
        let mut state = player.native.borrow_mut();
        state
            .apply_manifest(vec![hd, fallback.clone()], true, &ctx)
            .unwrap();
        assert!(state.pending_quality.is_none() && state.automatic_quality);
        assert_eq!(state.state.quality, fallback.key());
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
    fn full_hd_proxy_is_an_explicit_live_video_choice() {
        let low = rendition(720, "H.264");
        let hd = rendition(1080, "H.264");
        let idle = ProxyState::Idle;
        assert!(
            !idle
                .choice(ProxyQuality::FullHd, std::slice::from_ref(&low))
                .unwrap()
                .selected
        );
        assert!(idle
            .choice(ProxyQuality::FullHd, &[low.clone(), hd.clone()])
            .is_none());
        assert!(idle.choice(ProxyQuality::FullHd, &[]).is_none());
        assert!(idle
            .choice(ProxyQuality::QuadHd, std::slice::from_ref(&hd))
            .is_some());
        let quad = rendition(1440, "HEVC");
        assert!(idle
            .choice(ProxyQuality::QuadHd, &[low.clone(), quad])
            .is_none());
        let mut audio = rendition(0, "");
        audio.audio_only = true;
        assert!(idle.choice(ProxyQuality::FullHd, &[audio]).is_none());
    }

    #[test]
    fn fixed_video_uses_a_buffer_and_keeps_the_selected_latency_mode() {
        for low_latency in [true, false] {
            for height in [160, 360, 480, 720] {
                let video = rendition(height, "H.264");
                assert!(
                    live_delivery(&video, low_latency, false)
                        == LiveDelivery::BufferedVideo { low_latency }
                );
                assert!(
                    live_delivery(&video, low_latency, true)
                        == LiveDelivery::Adaptive { low_latency }
                );
            }
            for height in [1080, 1440] {
                assert!(
                    live_delivery(&rendition(height, "H.264"), low_latency, false)
                        == LiveDelivery::Parallel { low_latency }
                );
            }
        }
        let mut audio = rendition(0, "");
        audio.audio_only = true;
        assert!(live_delivery(&audio, true, false) == LiveDelivery::LowLatency);
        assert!(live_delivery(&audio, false, false) == LiveDelivery::Stable);
    }

    #[cfg(not(feature = "official-only"))]
    #[test]
    fn choosing_between_proxy_qualities_preserves_playing_video_and_cancels_stale_results() {
        let player = HlsPlayer::new(1, egui::Context::default(), &HlsSettings::default()).unwrap();
        let current = ProxyQuality::FullHd;
        let next = ProxyQuality::QuadHd;
        let (late, result) = mpsc::channel();
        {
            let mut s = player.native.borrow_mut();
            s.channel = Some("test".into());
            s.state.playing = true;
            s.state.quality = current.group().to_owned();
            s.variants.push(rendition(720, "H.264"));
            s.proxies[current as usize] = ProxyState::Playing { _tunnel: None };
            s.proxies[next as usize] = ProxyState::Searching {
                tunnel: None,
                result,
                attempt: 0,
            };
        }
        assert!(player.proxy_choice(next).unwrap().selected);
        assert!(!player.proxy_choice(current).unwrap().selected);
        player.set_quality(current.group()).unwrap();
        assert!(late.send(Err(anyhow::anyhow!("stale"))).is_err());
        assert!(player.proxy_choice(current).unwrap().selected);
        player
            .native
            .borrow_mut()
            .proxy_failed(next, "unavailable".into(), &mut Vec::new());
        assert!(player.native.borrow().state.playing);
        assert_eq!(player.native.borrow().state.quality, current.group());
        assert_eq!(player.proxy_choice(next).unwrap().hint, "unavailable");
    }

    #[test]
    fn proxy_hands_buffering_to_player_and_retries_the_same_rendition() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let first = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let backup = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client_for = |server: &TcpListener| {
            stream::http_client(Some(&format!("http://{}", server.local_addr().unwrap()))).unwrap()
        };
        let client = client_for(&first);
        let mut variant = rendition(1440, "H.264");
        variant.url = "http://live.invalid/1440/list".into();
        variant.via_proxy = true;
        let (tx, result) = mpsc::channel();
        tx.send(Ok(stream::LiveRoute {
            client: client.clone(),
            variant,
            fallback: Some(client_for(&backup)),
        }))
        .ok()
        .unwrap();
        let mut choice = ProxyState::Searching {
            attempt: 0,
            tunnel: None,
            result,
        };
        // The CDN has not sent any media yet. The decoder can already start buffering.
        let (_session, mut feed) = choice
            .poll(
                ProxyQuality::QuadHd,
                &egui::Context::default(),
                &client,
                "test",
                None,
                false,
                None,
            )
            .expect("no minimum throughput required")
            .unwrap();
        assert!(matches!(choice, ProxyState::Playing { .. }));
        let (done, served) = mpsc::channel();
        std::thread::spawn(move || {
            let list = "http://live.invalid/1440/list";
            let media = "http://live.invalid/1440/seg";
            for (server, url, status, body) in [
                (&first, list, "403 Forbidden", ""),
                (
                    &backup,
                    list,
                    "200 OK",
                    "#EXTM3U\n#EXTINF:2,\nseg\n#EXT-X-ENDLIST\n",
                ),
                (&backup, media, "200 OK", "FRAME"),
            ] {
                let (mut socket, _) = server.accept().unwrap();
                let mut headers = BufReader::new(&socket).lines().map(Result::unwrap);
                assert_eq!(headers.next().unwrap(), format!("GET {url} HTTP/1.1"));
                headers.take_while(|h| !h.is_empty()).for_each(drop);
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            done.send(()).unwrap();
        });
        served.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut bytes = Vec::new();
        feed.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"FRAME");
    }

    #[test]
    #[ignore = "requires packaged libmpv, desktop and a live channel with proxy-only Full HD"]
    fn watch_proxy_1080_then_return_to_direct() {
        watch_high_quality(ProxyQuality::FullHd, true, true);
    }

    #[test]
    #[ignore = "requires packaged libmpv, desktop and a live channel with 720p and proxy-only Full HD"]
    fn buffered_proxy_playback_until_viewer_selects_720p() {
        watch_high_quality(ProxyQuality::FullHd, true, false);
    }

    #[test]
    #[ignore = "requires packaged libmpv, desktop and a channel with proxy-only 1440p"]
    fn watch_proxy_1440_then_return_to_direct() {
        watch_high_quality(ProxyQuality::QuadHd, true, false);
    }

    #[test]
    #[ignore = "requires packaged libmpv, desktop and a live channel with the requested direct video quality"]
    fn measure_direct_1080_playback() {
        watch_high_quality(ProxyQuality::FullHd, false, false);
    }

    fn watch_high_quality(quality: ProxyQuality, through_proxy: bool, require_realtime: bool) {
        use std::ptr::null_mut;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                windows_sys::core::w!("STATIC"),
                null_mut(),
                WS_POPUP,
                0,
                0,
                320,
                180,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        assert!(!hwnd.is_null());
        let login = std::env::var("TWITCH_TEST_CHANNEL").unwrap_or_else(|_| "eslcs".into());
        let requested_height = if through_proxy {
            quality.height()
        } else {
            std::env::var("TWITCH_TEST_HEIGHT")
                .ok()
                .and_then(|height| height.parse().ok())
                .unwrap_or(quality.height())
        };
        let mut settings = HlsSettings::default();
        if !through_proxy && std::env::var("TWITCH_TEST_LOW_LATENCY").as_deref() == Ok("0") {
            settings.low_latency = false;
        }
        let player =
            HlsPlayer::with_archive(hwnd as isize, egui::Context::default(), &settings, false)
                .unwrap();
        player.set_muted(true).unwrap();
        player.open_channel(&login).unwrap();
        let sample_seconds = std::env::var("TWITCH_TEST_SAMPLE_SECONDS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(30)
            .clamp(5, 180);
        let deadline = Instant::now()
            + Duration::from_secs(sample_seconds + if through_proxy { 300 } else { 70 });
        let mut expected = quality.group().to_owned();
        let mut previous = None;
        let mut sample = None;
        let mut last_position = 0.;
        let mut last_advance = Instant::now();
        let mut longest_stall = Duration::ZERO;
        let mut peak_cache = 0.0_f64;
        loop {
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for playable {requested_height}p",
            );
            unsafe {
                let mut msg = std::mem::zeroed();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for event in player.take_events() {
                if let PlayerEvent::Error(reason) = event {
                    panic!("{login}: {reason}");
                }
            }
            if previous.is_none() && !player.native.borrow().variants.is_empty() {
                let key = player.native.borrow().state.quality.clone();
                if through_proxy {
                    let choice = player
                        .proxy_choice(quality)
                        .expect("Channel already has the requested quality directly");
                    assert!(!choice.selected);
                    let (tx, rx) = mpsc::channel();
                    player.native.borrow_mut().proxies[quality as usize] = ProxyState::Searching {
                        attempt: 0,
                        tunnel: None,
                        result: rx,
                    };
                    tx.send(Err(anyhow::anyhow!("test route unavailable")))
                        .ok()
                        .unwrap();
                    player.take_events();
                    assert!(!player.proxy_choice(quality).unwrap().selected);
                    assert_eq!(player.native.borrow().state.quality, key);
                    let (late, rx) = mpsc::channel();
                    player.native.borrow_mut().proxies[quality as usize] = ProxyState::Searching {
                        attempt: 0,
                        tunnel: None,
                        result: rx,
                    };
                    player.set_quality(&key).unwrap();
                    assert!(late
                        .send(Err(anyhow::anyhow!("cancelled request")))
                        .is_err());
                    player.set_quality(quality.group()).unwrap();
                    assert_eq!(player.native.borrow().state.quality, key);
                } else {
                    let s = player.native.borrow();
                    let v = s
                        .variants
                        .iter()
                        .find(|v| !v.audio_only && v.height == requested_height)
                        .expect("missing direct rendition");
                    expected = v.key().to_owned();
                    eprintln!(
                        "{login}: direct {} {} {} bit/s",
                        v.name, v.codec, v.bandwidth
                    );
                    drop(s);
                    player.set_quality(&expected).unwrap();
                }
                previous = Some(key);
            }
            let s = player.native.borrow();
            if let ProxyState::Failed(error) = &s.proxies[quality as usize] {
                panic!("Proxy: {error}");
            }
            if s.state.quality == expected && s.state.playing {
                if let Some(pos) = s
                    .player
                    .as_ref()
                    .and_then(Player::position)
                    .filter(|p| *p > 0.)
                {
                    let now = Instant::now();
                    let native = s.player.as_ref().unwrap();
                    let (height, dropped) =
                        native.decoded_height_and_drops().expect("decoded video");
                    assert_eq!(height, requested_height);
                    peak_cache = peak_cache.max(native.buffered_seconds());
                    if sample.is_none() {
                        crate::diagnostics::log(
                            serde_json::json!({"event":"hls-first-frame","height":height,"position":pos}),
                        );
                    }
                    let (start, first, initial_drops) = *sample.get_or_insert((now, pos, dropped));
                    if pos > last_position {
                        if last_position > 0. {
                            longest_stall = longest_stall.max(now - last_advance);
                        }
                        last_advance = now;
                        last_position = pos;
                    }
                    if now - start >= Duration::from_secs(sample_seconds) {
                        longest_stall = longest_stall.max(now - last_advance);
                        eprintln!("{login} {height}p: {:.1}s presentation in {:.1}s, longest interval without advance {:.2}s, {} dropped frames, {:.1}s peak cache", pos-first, (now-start).as_secs_f64(), longest_stall.as_secs_f64(), dropped.saturating_sub(initial_drops), peak_cache);
                        assert!(pos > first + 1., "Video never advanced after buffering");
                        if require_realtime {
                            assert!(
                                pos - first >= sample_seconds as f64 - 2.
                                    && longest_stall < Duration::from_secs(2)
                            );
                        }
                        break;
                    }
                }
            }
            drop(s);
            std::thread::sleep(Duration::from_millis(50));
        }
        let selected = if require_realtime || !through_proxy {
            previous.unwrap()
        } else {
            player
                .native
                .borrow()
                .variants
                .iter()
                .find(|v| v.height == 720)
                .expect("test channel has a direct 720p rendition")
                .key()
                .to_owned()
        };
        player.set_quality(&selected).unwrap();
        assert!(matches!(
            player.native.borrow().proxies[quality as usize],
            ProxyState::Idle
        ));
        assert_eq!(player.native.borrow().state.quality, selected);
        assert!(!player.automatic_quality());
        drop(player);
        unsafe {
            DestroyWindow(hwnd);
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
        let start = live_auto_quality(&variants, Some("HEVC"), None);
        assert_eq!(start, 2);
        assert_eq!(live_auto_quality(&variants[..2], None, None), 1);
        assert_eq!(live_auto_quality(&variants, None, Some(&variants[2])), 2);
        assert_eq!(
            next_quality(&variants, &variants[start], None, 100_000_000),
            Some(1)
        );
        assert_eq!(
            next_quality(&variants, &variants[start], None, 1_999_999),
            None
        );
        assert_eq!(
            next_quality(&variants, &variants[1], None, 8_000_000),
            Some(0)
        );
        assert_eq!(
            lower_quality(&variants, &variants[0], Some("HEVC"), 1_000_000),
            Some(2)
        );
        assert_eq!(lower_quality(&variants, &variants[2], None, 0), Some(3));
        assert_eq!(lower_quality(&variants, &variants[3], None, 0), None);
        variants[0].height = 0;
        variants[0].is_source = true;
        assert_eq!(
            next_quality(&variants, &variants[1], None, 8_000_000),
            Some(0)
        );
        for v in &mut variants {
            v.height = 0;
        }
        let floor = live_auto_quality(&variants, None, None);
        assert_eq!(floor, 3);
        assert_eq!(
            next_quality(&variants, &variants[floor], None, 8_000_000),
            Some(2)
        );
        assert_eq!(
            lower_quality(&variants, &variants[0], None, 1_000_000),
            Some(2)
        );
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
