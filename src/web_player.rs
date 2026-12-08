//! The player and its callbacks live on the Win32 window's STA thread.
mod account;
mod controller;
pub(crate) use account::AccountView;
pub(crate) use controller::{check_profile, create_environment};

use crate::services::AccountProfile;
use crate::{diagnostics, embed_page::EmbedPage};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2Controller};
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{HWND, RECT},
        System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
    },
};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Quality {
    pub name: String,
    pub group: String,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub audio_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaybackState {
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub playing: bool,
    pub quality: String,
    pub qualities: Vec<Quality>,
    pub latency: Option<f64>,
    pub skipped_frames: Option<u64>,
    pub fps: Option<f64>,
    pub resolution: Option<String>,
    pub volume: f64,
    pub muted: bool,
}

#[derive(Clone, Debug)]
pub enum PlayerEvent {
    ChatWidth { width: f32, finished: bool },
    WatchWheel(f32),
    WatchArrow(i8),
    WatchPause,
    OpenViewerChat,
    CommunityEmotes(bool),
    EmoteUsed(String),
    RetryCommunityEmotes,
    Playing,
    Paused,
    Ended,
    Offline,
    Blocked,
    Notice(String),
    Error(String),
    WebViewFailed(String),
    State(PlaybackState),
}

enum Source {
    Channel(String),
    Video(String, f64),
    Clip(String),
}

struct Selection {
    source: Source,
    generation: u64,
    ready: bool,
    wants_play: bool,
    pending_minimize_pause: bool,
    sound_transition: Option<Instant>,
    quality: Option<String>,
    seek: Option<f64>,
    last: Option<PlaybackState>,
}

impl Selection {
    fn new(source: Source, generation: u64, held: bool) -> Self {
        Self {
            source,
            generation,
            ready: false,
            wants_play: true,
            pending_minimize_pause: held,
            sound_transition: None,
            quality: None,
            seek: None,
            last: None,
        }
    }

    fn take_available_quality(&mut self) -> Option<String> {
        self.quality.as_ref()?;
        let tracks = &self.last.as_ref()?.qualities;
        if !tracks.iter().any(|q| q.group != "auto" && !q.audio_only) {
            return None;
        }
        let group = self.quality.take()?;
        Some(
            if group == "auto" || tracks.iter().any(|q| q.group == group) {
                group
            } else {
                "auto".to_owned()
            },
        )
    }

    fn user_intent(&mut self, play: bool) {
        self.wants_play = play;
        self.pending_minimize_pause = false;
        self.sound_transition = None;
    }

    fn minimize_with_audio(&mut self, now: Instant) {
        self.sound_transition = self
            .last
            .as_ref()
            .filter(|p| self.wants_play && p.playing && !p.paused)
            .map(|_| now);
    }

    fn recover_background_audio(&mut self, now: Instant) -> bool {
        // Some runtimes pause the embed as the top-level HWND changes state.
        // Retry once, only for a stream already playing at the transition.
        self.sound_transition.take().is_some_and(|start| {
            self.wants_play && now.duration_since(start) <= Duration::from_secs(2)
        })
    }

    // An SDK PAUSE for the minimized window can arrive after WM_SIZE restored
    // it. Preserve the user's play intent and reissue play once in that case.
    fn observed_pause(&mut self, held: bool) -> bool {
        let requested = std::mem::take(&mut self.pending_minimize_pause);
        if !held && !requested {
            self.wants_play = false;
        }
        !held && requested && self.wants_play
    }
}

struct Browser {
    controller: ICoreWebView2Controller,
    view: ICoreWebView2,
    pid: u32,
    low_memory: Cell<bool>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Surface {
    Player,
    Chat,
}

struct Host {
    parent: HWND,
    profile: Option<AccountProfile>,
    ctx: egui::Context,
    page: EmbedPage,
    browser: RefCell<Option<Browser>>,
    events: RefCell<VecDeque<PlayerEvent>>,
    selected: RefCell<Option<Selection>>,
    generation: Cell<u64>,
    bridge_ready: Cell<bool>,
    bridge_language: Cell<Option<&'static str>>,
    chat_visible: Cell<bool>,
    watch_keys: Cell<bool>,
    surface: Surface,
    chat_width: Cell<f32>,
    video_width_share: Cell<Option<f32>>,
    web_emotes: RefCell<Option<Value>>,
    failed: Cell<bool>,
    visible: Cell<bool>,
    minimized: Cell<bool>,
    minimize_pauses: Cell<bool>,
    muted: Cell<bool>,
    volume: Cell<f64>,
    bounds: Cell<Option<RECT>>,
}

pub(crate) struct Apartment;
impl Apartment {
    pub(crate) fn new() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }
            .context(crate::i18n::text("WebView2 требует STA-поток окна Windows"))?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub struct WebPlayer {
    host: Rc<Host>,
    // Keep COM initialized until the last controller is released on this thread.
    _apartment: Apartment,
    _edge_lease: Option<std::fs::File>,
}

impl WebPlayer {
    pub fn new(parent: isize, ctx: egui::Context, profile: Option<AccountProfile>) -> Result<Self> {
        Self::create(parent, ctx, profile, Surface::Player)
    }

    pub fn new_chat(
        parent: isize,
        ctx: egui::Context,
        profile: Option<AccountProfile>,
    ) -> Result<Self> {
        Self::create(parent, ctx, profile, Surface::Chat)
    }

    fn create(
        parent: isize,
        ctx: egui::Context,
        profile: Option<AccountProfile>,
        surface: Surface,
    ) -> Result<Self> {
        let apartment = Apartment::new()?;
        let edge_lease = match profile {
            Some(AccountProfile::Edge(edge)) => Some(edge.webview_lease()?),
            _ => None,
        };
        let host = Rc::new(Host {
            parent: HWND(parent as *mut _),
            profile,
            ctx,
            page: EmbedPage::new()?,
            browser: RefCell::default(),
            events: RefCell::default(),
            selected: RefCell::default(),
            generation: Cell::new(0),
            bridge_ready: Cell::new(false),
            bridge_language: Cell::new(None),
            chat_visible: Cell::new(surface != Surface::Player),
            watch_keys: Cell::new(false),
            surface,
            chat_width: Cell::new(crate::preferences::DEFAULT_CHAT_WIDTH),
            video_width_share: Cell::new(None),
            web_emotes: RefCell::default(),
            failed: Cell::new(false),
            visible: Cell::new(true),
            minimized: Cell::new(false),
            minimize_pauses: Cell::new(false),
            muted: Cell::new(false),
            volume: Cell::new(80.),
            bounds: Cell::new(None),
        });
        host.start_browser()?;
        Ok(Self {
            host,
            _apartment: apartment,
            _edge_lease: edge_lease,
        })
    }

    pub fn bridge_ready(&self) -> bool {
        self.host.bridge_ready.get() && !self.host.failed.get()
    }

    pub fn open_clip(&self, id: &str) -> Result<()> {
        anyhow::ensure!(
            (1..=160).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
            "{}",
            crate::i18n::text("Некорректный идентификатор клипа")
        );
        self.open(Source::Clip(id.to_owned()))
    }

    fn open(&self, source: Source) -> Result<()> {
        let h = &self.host;
        let generation = h.generation.get().wrapping_add(1);
        h.generation.set(generation);
        h.video_width_share.set(None);
        h.events.borrow_mut().clear();
        h.selected
            .replace(Some(Selection::new(source, generation, h.hold())));
        if h.failed.replace(false) {
            h.close_browser();
            if let Err(e) = h.start_browser() {
                h.failed.set(true);
                return Err(e);
            }
        }
        h.send_selection()
    }
}

impl crate::playback::Playback for WebPlayer {
    fn video_width_share(&self) -> Option<f32> {
        self.host.video_width_share.get()
    }

    fn set_chat_width(&self, width: f32) -> Result<()> {
        if self.host.surface == Surface::Player && self.host.chat_width.get() != width {
            self.host
                .command("chat-width", json!({"width":width}), false)?;
            self.host.chat_width.set(width);
        }
        Ok(())
    }
    fn open_channel(&self, channel: &str) -> Result<()> {
        ensure!(
            !channel.is_empty()
                && channel.len() <= 25
                && channel
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "{}",
            crate::i18n::text("Некорректный канал Twitch")
        );
        self.open(Source::Channel(channel.to_ascii_lowercase()))
    }

    fn open_video(&self, video: &str, start: f64) -> Result<()> {
        ensure!(
            !video.is_empty()
                && video.len() <= 20
                && video.bytes().all(|b| b.is_ascii_digit())
                && start.is_finite()
                && start >= 0.,
            "{}",
            crate::i18n::text("Некорректная запись Twitch")
        );
        self.open(Source::Video(video.to_owned(), start))
    }

    fn set_paused(&self, paused: bool) -> Result<()> {
        if let Some(s) = self.host.selected.borrow_mut().as_mut() {
            s.user_intent(!paused);
        }
        self.host.sync_pause()
    }
    fn set_volume(&self, volume: f64) -> Result<()> {
        ensure!(
            volume.is_finite(),
            "{}",
            crate::i18n::text("Неверная громкость")
        );
        self.host.volume.set(volume.clamp(0., 100.));
        self.host.sync_audio()
    }
    fn set_muted(&self, muted: bool) -> Result<()> {
        self.host.muted.set(muted);
        self.host.sync_audio()
    }
    fn seek(&self, seconds: f64) -> Result<()> {
        ensure!(
            seconds.is_finite() && seconds >= 0.,
            "{}",
            crate::i18n::text("Неверная позиция")
        );
        if let Some(s) = self.host.selected.borrow_mut().as_mut() {
            ensure!(
                matches!(s.source, Source::Video(..)),
                "{}",
                crate::i18n::text("Перемотка доступна в записи")
            );
            s.seek = Some(seconds);
        }
        self.host.apply_pending()
    }
    fn set_quality(&self, quality: &str) -> Result<()> {
        if let Some(s) = self.host.selected.borrow_mut().as_mut() {
            s.quality = Some(quality.to_owned());
        }
        self.host.apply_pending()
    }
    fn resize_to_parent(&self, visible: bool) -> Result<()> {
        self.host.visible.set(visible);
        self.host.layout()
    }
    fn set_watch_keys(&self, enabled: bool) -> Result<()> {
        if enabled != self.host.watch_keys.get() {
            self.host
                .command("watch-keys", json!({"enabled":enabled}), false)?;
            self.host.watch_keys.set(enabled);
        }
        Ok(())
    }
    fn set_web_chat(&self, visible: bool) -> Result<()> {
        if visible != self.host.chat_visible.get() {
            self.host
                .command("chat", json!({"visible":visible}), false)?;
            self.host.chat_visible.set(visible);
            if !visible {
                self.host.video_width_share.set(None);
            }
        }
        Ok(())
    }
    fn set_web_emotes(&self, catalog: Value) -> Result<()> {
        self.host.command("seven", catalog.clone(), false)?;
        self.host.web_emotes.replace(Some(catalog));
        Ok(())
    }
    fn set_minimized(&self, minimized: bool, pause_policy: bool) -> Result<()> {
        let h = &self.host;
        let was = h.hold();
        let visible_change = minimized != h.minimized.replace(minimized);
        h.minimize_pauses.set(pause_policy);
        let hold = h.hold();
        if !visible_change && hold == was {
            return Ok(());
        }
        if let Some(s) = h.selected.borrow_mut().as_mut() {
            if minimized && !hold {
                s.minimize_with_audio(Instant::now());
            } else {
                s.sound_transition = None;
            }
        }
        h.layout()?;
        if hold != was {
            if hold {
                if let Some(s) = h.selected.borrow_mut().as_mut() {
                    s.pending_minimize_pause = s.wants_play;
                }
                h.sync_pause()?;
            } else if h.selected.borrow().as_ref().is_some_and(|s| s.wants_play) {
                h.command("restore", json!({}), true)?;
            }
        }
        Ok(())
    }
    fn take_events(&self) -> Vec<PlayerEvent> {
        let _ = self.host.sync_language();
        self.host.events.borrow_mut().drain(..).collect()
    }
    fn position(&self) -> Option<f64> {
        self.host
            .selected
            .borrow()
            .as_ref()?
            .last
            .as_ref()
            .map(|s| s.position)
    }
    fn browser_pid(&self) -> Option<u32> {
        self.host.browser.borrow().as_ref().map(|b| b.pid)
    }
}

impl Drop for WebPlayer {
    fn drop(&mut self) {
        self.host.close_browser();
    }
}

impl Host {
    fn emit(&self, event: PlayerEvent) {
        // While minimized, the native loop may service WebView callbacks
        // without drawing egui. Preserve transitions and coalesce state.
        let mut q = self.events.borrow_mut();
        let supersedes_last = match (q.back(), &event) {
            (Some(PlayerEvent::State(_)), PlayerEvent::State(_)) => true,
            _ => false,
        };
        if supersedes_last {
            q.pop_back();
        }
        if q.len() >= 128 {
            q.pop_front();
        }
        q.push_back(event);
        drop(q);
        self.ctx.request_repaint();
    }
    fn hold(&self) -> bool {
        self.minimized.get() && self.minimize_pauses.get()
    }
    fn post(&self, message: Value) -> Result<()> {
        if !self.bridge_ready.get() {
            return Ok(());
        }
        if let Some(view) = self.view() {
            unsafe { view.PostWebMessageAsJson(&HSTRING::from(message.to_string())) }?;
        }
        Ok(())
    }
    fn sync_language(&self) -> Result<()> {
        let language = crate::i18n::active();
        if self.bridge_ready.get() && self.bridge_language.get() != Some(language.code) {
            self.post(json!({
                "type":"language", "generation":self.generation.get(), "locale":language.code,
                "messages":language.catalog()
            }))?;
            self.bridge_language.set(Some(language.code));
        }
        Ok(())
    }
    fn view(&self) -> Option<ICoreWebView2> {
        self.browser.borrow().as_ref().map(|b| b.view.clone())
    }
    fn send_selection(&self) -> Result<()> {
        let open = self.selected.borrow().as_ref().map(|s| {
            let mut cmd = json!({"type":"open", "generation":s.generation, "volume":self.volume.get()/100.0, "muted":self.muted.get(), "paused":self.hold() || !s.wants_play, "chat":self.chat_visible.get()});
            cmd["type"] = json!(match self.surface { Surface::Player => "open", Surface::Chat => "open-chat" });
            cmd["chatWidth"] = json!(self.chat_width.get());
            cmd["watchKeys"] = json!(self.watch_keys.get());
            match &s.source {
                Source::Channel(login) => cmd["channel"]=json!(login),
                Source::Video(id, seconds) => { cmd["video"]=json!(id); cmd["start"]=json!(seconds); }
                Source::Clip(id) => { cmd["type"]=json!("open-clip"); cmd["clip"]=json!(id); }
            }
            cmd
        });
        if let Some(open) = open {
            self.post(open)?;
            if let Some(catalog) = self.web_emotes.borrow().as_ref() {
                self.command("seven", catalog.clone(), false)?;
            }
        }
        Ok(())
    }
    fn command(&self, kind: &str, mut payload: Value, need_ready: bool) -> Result<()> {
        let Some(generation) = self
            .selected
            .borrow()
            .as_ref()
            .filter(|s| !need_ready || s.ready)
            .map(|s| s.generation)
        else {
            return Ok(());
        };
        payload["type"] = json!(kind);
        payload["generation"] = json!(generation);
        if matches!(kind, "play" | "pause" | "restore") {
            diagnostics::log(
                json!({"event":"web-command-sent","command":kind,"generation":generation}),
            );
        }
        self.post(payload)
    }
    fn sync_pause(&self) -> Result<()> {
        let play = self
            .selected
            .borrow()
            .as_ref()
            .is_some_and(|s| s.wants_play)
            && !self.hold();
        // The wrapper can record the intent before the Twitch SDK is ready.
        self.command(if play { "play" } else { "pause" }, json!({}), false)
    }
    fn sync_audio(&self) -> Result<()> {
        self.command(
            "audio",
            json!({"volume":self.volume.get()/100., "muted":self.muted.get()}),
            true,
        )
    }
    fn apply_pending(&self) -> Result<()> {
        let pending = self
            .selected
            .borrow_mut()
            .as_mut()
            .filter(|s| s.ready)
            .map(|s| (s.take_available_quality(), s.seek.take()));
        if let Some((quality, seek)) = pending {
            if let Some(q) = quality {
                self.command("quality", json!({"quality":q}), true)?;
            }
            if let Some(t) = seek {
                self.command("seek", json!({"seconds":t}), true)?;
            }
        }
        Ok(())
    }
    fn page_message(self: &Rc<Self>, value: Value) -> Result<()> {
        let kind = value["type"].as_str().unwrap_or("");
        if kind == "bridgeReady" {
            self.bridge_ready.set(true);
            self.bridge_language.set(None);
            self.sync_language()?;
            self.video_width_share.set(None);
            self.ctx.request_repaint();
            diagnostics::log(
                json!({"event":"web-bridgeReady","pid":self.browser.borrow().as_ref().map(|b|b.pid)}),
            );
            return self.send_selection();
        }
        let Some(generation) = value["generation"].as_u64() else {
            return Ok(());
        };
        let mut selected = self.selected.borrow_mut();
        let Some(s) = selected.as_mut().filter(|s| s.generation == generation) else {
            return Ok(());
        };
        let (channel, video) = match &s.source {
            Source::Channel(c) => (Some(c.as_str()), None),
            Source::Video(v, _) => (None, Some(v.as_str())),
            Source::Clip(_) => (None, None),
        };
        if matches!(kind, "watch-wheel" | "watch-arrow" | "watch-pause") {
            if self.surface == Surface::Player
                && self.page.bundled()
                && (channel.is_some() || video.is_some())
            {
                match kind {
                    "watch-pause" if self.watch_keys.get() => self.emit(PlayerEvent::WatchPause),
                    "watch-arrow" if self.watch_keys.get() => {
                        if let Some(direction @ (-1 | 1)) = value["direction"].as_i64() {
                            self.emit(PlayerEvent::WatchArrow(direction as i8));
                        }
                    }
                    "watch-wheel" => {
                        if let Some(delta) = value["delta"]
                            .as_f64()
                            .filter(|d| d.is_finite() && *d != 0.)
                        {
                            self.emit(PlayerEvent::WatchWheel(delta.clamp(-600., 600.) as f32));
                        }
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
        if kind == "video-width" {
            if self.surface == Surface::Player && channel.is_some() && self.chat_visible.get() {
                if let Some(share) = value["share"]
                    .as_f64()
                    .filter(|share| *share > 0. && *share <= 1.)
                {
                    if self.video_width_share.replace(Some(share as f32)) != Some(share as f32) {
                        self.ctx.request_repaint();
                    }
                }
            }
            return Ok(());
        }
        if matches!(kind, "chat-width" | "chat-width-preview") {
            if self.surface == Surface::Player && channel.is_some() && self.chat_visible.get() {
                if let Some(width) = value["width"].as_u64().filter(|n| (246..=640).contains(n)) {
                    self.chat_width.set(width as f32);
                    self.emit(PlayerEvent::ChatWidth {
                        width: width as f32,
                        finished: kind == "chat-width",
                    });
                }
            }
            return Ok(());
        }
        if kind == "community-emotes" {
            if self.page.bundled() && channel.is_some() && self.chat_visible.get() {
                if let Some(enabled) = value["enabled"].as_bool() {
                    self.emit(PlayerEvent::CommunityEmotes(enabled));
                }
            }
            return Ok(());
        }
        if matches!(kind, "emote-used" | "retry-community-emotes") {
            if self.page.bundled() && channel.is_some() && self.chat_visible.get() {
                if kind == "retry-community-emotes" {
                    self.emit(PlayerEvent::RetryCommunityEmotes);
                } else if let Some(url) = value["url"].as_str() {
                    if self.web_emotes.borrow().as_ref().is_some_and(|catalog| {
                        catalog["channel"].as_str() == channel
                            && catalog["items"].as_array().is_some_and(|items| {
                                items.iter().any(|item| item[1].as_str() == Some(url))
                            })
                    }) {
                        self.emit(PlayerEvent::EmoteUsed(url.to_owned()));
                    }
                }
            }
            return Ok(());
        }
        if kind == "viewer-login" {
            if self.page.bundled() && channel.is_some() && self.chat_visible.get() {
                self.emit(PlayerEvent::OpenViewerChat);
            }
            return Ok(());
        }
        diagnostics::log(json!({
            "event":format!("web-{kind}"), "generation":generation, "channel":channel,"video":video,
            "reportedChannel":value["channel"],"reportedVideo":value["video"],
            "pid":self.browser.borrow().as_ref().map(|b|b.pid),"playing":value["playing"],"paused":value["paused"],
            "volume":value["volume"],"muted":value["muted"],"position":value["position"],"fps":value["fps"],
            "resolution":value["videoResolution"],"quality":value["quality"], "skippedFrames":value["skippedFrames"],
            "hlsLatencyBroadcaster":value["hlsLatencyBroadcaster"], "command":value["command"],
        }));
        let mut resume_after_late_pause = false;
        let state_event = match kind {
            "ready" => {
                s.ready = true;
                None
            }
            "playing" => {
                if !self.hold() {
                    s.user_intent(true);
                } else {
                    s.pending_minimize_pause = s.wants_play;
                }
                Some(PlayerEvent::Playing)
            }
            "paused" => {
                resume_after_late_pause = (self.minimized.get()
                    && !self.hold()
                    && s.recover_background_audio(Instant::now()))
                    || s.observed_pause(self.hold());
                Some(PlayerEvent::Paused)
            }
            "blocked" => {
                s.user_intent(false);
                Some(PlayerEvent::Blocked)
            }
            "ended" => {
                s.user_intent(false);
                Some(PlayerEvent::Ended)
            }
            "offline" => {
                s.user_intent(false);
                Some(PlayerEvent::Offline)
            }
            "error" => Some(PlayerEvent::Error(
                value["message"]
                    .as_str()
                    .unwrap_or(crate::i18n::text("Ошибка плеера Twitch"))
                    .to_owned(),
            )),
            "state" => {
                let state = PlaybackState {
                    position: value["position"].as_f64().unwrap_or(0.),
                    duration: value["duration"].as_f64().unwrap_or(0.),
                    paused: value["paused"].as_bool().unwrap_or(true),
                    playing: value["playing"].as_bool().unwrap_or(false),
                    quality: value["quality"].as_str().unwrap_or_default().to_owned(),
                    qualities: serde_json::from_value(value["qualities"].clone())
                        .unwrap_or_default(),
                    volume: value["volume"]
                        .as_f64()
                        .map(|v| v * 100.)
                        .unwrap_or(self.volume.get()),
                    muted: value["muted"].as_bool().unwrap_or(self.muted.get()),
                    latency: value["hlsLatencyBroadcaster"].as_f64(),
                    skipped_frames: value["skippedFrames"].as_u64(),
                    fps: value["fps"].as_f64(),
                    resolution: value["videoResolution"].as_str().map(str::to_owned),
                };
                self.volume.set(state.volume);
                self.muted.set(state.muted);
                s.last = Some(state.clone());
                Some(PlayerEvent::State(state))
            }
            _ => None,
        };
        drop(selected);
        if let Some(event) = state_event {
            self.emit(event);
        }
        if resume_after_late_pause {
            self.sync_pause()?;
        }
        if kind == "ready" {
            self.sync_audio()?;
            if self.hold()
                || self
                    .selected
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| !s.wants_play)
            {
                self.sync_pause()?;
            }
        }
        if matches!(kind, "ready" | "state") {
            self.apply_pending()?;
        }
        if self.hold() && kind == "playing" {
            self.sync_pause()?;
        }
        Ok(())
    }
    fn fail(&self, reason: String) {
        if self.failed.replace(true) {
            return;
        }
        self.bridge_ready.set(false);
        diagnostics::log(json!({"event":"web-init-error", "message":reason}));
        self.emit(PlayerEvent::WebViewFailed(reason));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_restore_replays_late_automatic_pause_once() {
        let mut selection = Selection::new(Source::Channel("twitch".into()), 1, true);
        assert!(selection.observed_pause(false));
        assert!(selection.wants_play);
        assert!(!selection.observed_pause(false));
        assert!(!selection.wants_play);
    }

    #[test]
    fn pause_acknowledgement_while_minimized_preserves_play_intent() {
        let mut selection = Selection::new(Source::Channel("twitch".into()), 1, true);
        assert!(!selection.observed_pause(true));
        assert!(selection.wants_play);
        assert!(!selection.pending_minimize_pause);
    }

    #[test]
    fn explicit_pause_while_restoring_takes_precedence() {
        let mut selection = Selection::new(Source::Channel("twitch".into()), 1, true);
        selection.user_intent(false);
        assert!(!selection.observed_pause(false));
        assert!(!selection.wants_play);
    }

    #[test]
    fn web_quality_waits_for_tracks_and_falls_back_once_per_selection() {
        let mut selection = Selection::new(Source::Channel("twitch".into()), 1, false);
        selection.quality = Some("720p60".into());
        assert!(selection.take_available_quality().is_none());
        selection.last = Some(PlaybackState {
            qualities: vec![Quality {
                group: "auto".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        assert!(selection.take_available_quality().is_none());
        selection.last.as_mut().unwrap().qualities.push(Quality {
            group: "720p60".into(),
            ..Default::default()
        });
        assert_eq!(
            selection.take_available_quality().as_deref(),
            Some("720p60")
        );
        assert!(selection.take_available_quality().is_none());
        selection.quality = Some("missing".into());
        assert_eq!(selection.take_available_quality().as_deref(), Some("auto"));
        assert!(selection.take_available_quality().is_none());
    }

    #[test]
    fn background_audio_recovers_once_only_if_already_playing() {
        let now = Instant::now();
        let mut selection = Selection::new(Source::Channel("twitch".into()), 1, false);
        selection.last = Some(PlaybackState {
            playing: true,
            ..Default::default()
        });
        selection.minimize_with_audio(now);
        assert!(selection.recover_background_audio(now));
        assert!(!selection.recover_background_audio(now));
        selection.minimize_with_audio(now);
        assert!(!selection.recover_background_audio(now + Duration::from_secs(3)));
        selection.user_intent(false);
        selection.minimize_with_audio(now);
        assert!(!selection.recover_background_audio(now));
    }
}
