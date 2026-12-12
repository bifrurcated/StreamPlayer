mod browse;
mod channel_media;
mod chat_recovery;
mod drops;
mod emotes;
mod icons;
mod inbox;
mod interface;
mod live_chat;
mod multistream;
mod replay;
mod telegram;
use crate::{
    artwork::Artwork,
    edge_login::EdgeProfile,
    native::VideoWindow,
    playback::{HlsPlayer, Playback},
    preferences::{Engine, Minimize, Preferences},
    services::{
        AccountProfile, Channel, ChannelPanels, ChannelWeek, ChatMessage, Clip, ClipPage, Emote,
        EmoteSet, ProfileLink, Services, Video, VideoPage,
    },
    twitch_page::TwitchPage,
    web_player::{AccountView, PlayerEvent, Quality, WebPlayer},
};
use anyhow::{Context, Result};
use channel_media::{ChannelMedia, ClipFilter};
use chat_recovery::ChatRecovery;
use eframe::egui;
use emotes::{EmoteCatalog, Provider};
use live_chat::LiveChat;
use std::rc::Rc;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
#[cfg(test)]
pub(crate) use telegram::TelegramHistory;

type Reply<T> = std::result::Result<T, String>;
fn reply<T>(r: Result<T>) -> Reply<T> {
    r.map_err(|e| format!("{e:#}"))
}
#[derive(Clone, Copy, PartialEq, Default)]
enum Page {
    #[default]
    Home,
    Following,
    Search,
    Categories,
    Category,
    Watch,
    Channel,
    Clip,
    Account,
    Settings,
    Drops,
}
#[derive(Clone, PartialEq)]
enum Source {
    Live,
    Video(String),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ChannelTab {
    #[default]
    Home,
    About,
    Clips,
    Schedule,
    Videos,
    Chat,
    Telegram,
}

fn duration_ms(video: &Video) -> i64 {
    video
        .duration_secs
        .saturating_mul(1000)
        .min(i64::MAX as u64) as i64
}

#[derive(Debug, PartialEq)]
enum SeekTarget {
    Position(i64),
    Live,
}

fn relative_target(position_ms: i64, seconds: i64, end_ms: i64, live_archive: bool) -> SeekTarget {
    let next = position_ms.saturating_add(seconds.saturating_mul(1000));
    if end_ms > 0 && seconds > 0 && next >= end_ms && live_archive {
        SeekTarget::Live
    } else {
        SeekTarget::Position(clamp_recording_position(next, end_ms))
    }
}

fn clamp_recording_position(position_ms: i64, end_ms: i64) -> i64 {
    if end_ms > 0 {
        position_ms.clamp(0, end_ms)
    } else {
        position_ms.max(0)
    }
}

enum Event {
    SharedStreams(u64, Reply<Vec<crate::services::discovery::ChannelCard>>),
    SidebarTitle(String, String),
    SidebarAvatars(Vec<(String, String)>),
    Categories(
        browse::CategoryFeed,
        u64,
        Reply<crate::services::discovery::CategoryPage>,
    ),
    Replay(u64, Reply<crate::services::ReplayPage>),
    SeekStoryboard(u64, Option<crate::services::Storyboard>),
    FollowRefresh(u64, Reply<crate::services::discovery::CardPage>),
    RecommendationStatus(u64, Reply<std::collections::HashSet<String>>),
    Browse(
        browse::FeedKind,
        u64,
        Reply<crate::services::discovery::CardPage>,
    ),
    Channel(u64, Reply<Channel>),
    ChannelPanels(u64, Reply<ChannelPanels>),
    ChannelSocialLinks(u64, Vec<ProfileLink>),
    ViewerCount(u64, Reply<Option<u64>>),
    Videos(u64, Reply<VideoPage>),
    Followers(u64, Option<u64>),
    ChannelFollow(u64, Option<bool>),
    Clips(u64, ClipFilter, Reply<ClipPage>),
    ClipCategories(u64, u64, Reply<crate::services::discovery::CategoryPage>),
    ClipHistory(u64, Reply<(time::OffsetDateTime, Vec<Clip>)>),
    OldestClips(u64, Reply<Vec<Clip>>),
    Schedule(u64, time::Date, Reply<ChannelWeek>),
    Rewind(u64, Reply<Option<Video>>),
    EmotePage(u64, EmoteSet, Vec<Emote>),
    EmoteDone(u64, EmoteSet, Reply<()>),
    LocalClip(Reply<std::path::PathBuf>),
    CacheCleared(Reply<u64>),
    Badges(u64, HashMap<String, (String, String)>),
    Account(u64, bool, Reply<Option<String>>),
    AccountViewDone(u64, Reply<()>),
}

fn channel_input(raw: &str) -> Result<String> {
    let raw = raw.trim();
    let login = if raw.contains('/') || raw.starts_with("twitch.tv") {
        let url = url::Url::parse(
            if raw.starts_with("https://") {
                raw.to_owned()
            } else {
                format!("https://{raw}")
            }
            .as_str(),
        )?;
        anyhow::ensure!(
            matches!(
                url.host_str(),
                Some("www.twitch.tv" | "twitch.tv" | "m.twitch.tv")
            ),
            "{}",
            crate::i18n::text("Укажите ссылку на канал Twitch")
        );
        let parts: Vec<_> = url
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|p| !p.is_empty())
            .collect();
        anyhow::ensure!(
            parts.len() == 1 || (parts.len() == 2 && parts[1] == "videos"),
            "{}",
            crate::i18n::text("Нужна ссылка на страницу канала")
        );
        parts[0].to_owned()
    } else {
        raw.trim_start_matches('@').to_owned()
    };
    anyhow::ensure!(
        !login.is_empty()
            && login.len() <= 25
            && login
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "{}",
        crate::i18n::text("Введите имя канала Twitch")
    );
    Ok(login.to_ascii_lowercase())
}

struct DeskState {
    replay: replay::Replay,
    seek_storyboard_requested: bool,
    seek_storyboard: Option<crate::services::Storyboard>,
    channel_epoch: u64,
    media_epoch: u64,
    account_epoch: u64,
    channel: Option<Channel>,
    viewers: Option<u64>,
    next_viewer_refresh: Instant,
    viewer_refresh_pending: bool,
    videos: Vec<Video>,
    guest_has_more: bool,
    cursor: Option<String>,
    listing: bool,
    listed: bool,
    list_error: String,
    login: Option<String>,
    auth_cancel: Option<Arc<AtomicBool>>,
    checked: Instant,
    emote_cancel: Arc<AtomicBool>,
    web_emotes_revision: u64,
    badges: HashMap<String, (String, String)>,
    emotes: EmoteCatalog,
    source: Source,
    qualities: Vec<Quality>,
    quality: String,
    media_open: bool,
    finding_archive: bool,
    archive_available: bool,
    next_archive_check: Instant,
    rewind_seconds: u64,
    vod: Option<Video>,
    recording_duration_ms: i64,
    recording_ended: bool,
    paused: bool,
    playing: bool,
}

pub struct Desk {
    browse: browse::Browse,
    state: DeskState,
    services: Services,
    ctx: egui::Context,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    player: Option<Rc<dyn Playback>>,
    multistream: multistream::Multistream,
    saving_clip: bool,
    updater: crate::updater::Updater,
    clearing_cache: bool,
    cleared_cache: Option<Reply<u64>>,
    window: VideoWindow,
    live_chat: LiveChat,
    drops: drops::Drops,
    inbox: inbox::Inbox,
    inbox_window: VideoWindow,
    art: Artwork,
    logo: egui::TextureHandle,
    language_picker: Option<interface::LanguagePicker>,
    page: Page,
    channel_tab: ChannelTab,
    channel_media: ChannelMedia,
    telegram_relay: Option<crate::telegram::proxy::Relay>,
    clip_view: Option<(Clip, Rc<WebPlayer>)>,
    input: String,
    channel_login: String,
    // Static status keys are translated when drawn so a language change updates them immediately.
    status: String,
    client_id: String,
    auth_status: String,
    clearing_account_view: Option<Rc<AccountView>>,
    auth_window: VideoWindow,
    web_profile: Option<AccountProfile>,
    pending_viewer_page: Option<drops::ViewerRequest>,
    obsolete_web_profile: Option<AccountProfile>,
    proxy_input: String,
    proxy_for_source: bool,
    proxy_feedback: String,
    signing_out: bool,
    chat_open: bool,
    volume_save_at: Option<Instant>,
    next_recording_save: Instant,
    recording_progress_dirty: bool,
    muted: bool,
    fullscreen: bool,
    player_settings: Option<interface::PlayerSettings>,
    watch_wheel: f32,
    watch_arrow_scroll: interface::WatchArrowScroll,
    watch_scroll_to_top: bool,
    drag_time: Option<f64>,
    prefs: Preferences,
}

impl Desk {
    pub fn new(cc: &eframe::CreationContext<'_>, icon: &egui::IconData) -> Result<Self> {
        crate::app_data::migrate()?;
        let prefs = Preferences::load();
        crate::i18n::select(prefs.language.as_deref());
        std::thread::spawn(|| {
            let _ = EdgeProfile::collect_retired();
        });
        let services = Services::new()?;
        let window = VideoWindow::new(cc)?;
        let auth_window = VideoWindow::new(cc)?;
        let inbox_window = VideoWindow::new(cc)?;
        interface::style(&cc.egui_ctx);
        let login = services.saved_login();
        let mut client_id = std::env::var("TWITCH_CLIENT_ID")
            .ok()
            .or_else(|| option_env!("TWITCH_CLIENT_ID").map(str::to_owned))
            .or_else(|| services.saved_client_id())
            .unwrap_or_default();
        if client_id.is_empty() {
            if let Some(dir) = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|p| p.to_owned()))
            {
                client_id = std::fs::read_to_string(dir.join("twitch-client-id.txt"))
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
            }
        }
        if client_id.is_empty() {
            client_id = "gvelwlmsl2d1fkw4cjz9kbfkegcqg7".into();
        }
        let (tx, rx) = mpsc::channel();
        let state = DeskState {
            replay: replay::Replay::default(),
            seek_storyboard_requested: false,
            seek_storyboard: None,
            channel_epoch: 0,
            media_epoch: 0,
            account_epoch: 0,
            channel: None,
            viewers: None,
            next_viewer_refresh: Instant::now(),
            viewer_refresh_pending: false,
            videos: vec![],
            guest_has_more: false,
            cursor: None,
            listing: false,
            listed: false,
            list_error: String::new(),
            login,
            auth_cancel: None,
            checked: Instant::now(),
            emote_cancel: Arc::new(false.into()),
            web_emotes_revision: 0,
            badges: HashMap::new(),
            emotes: EmoteCatalog::default(),
            source: Source::Live,
            qualities: vec![],
            quality: String::new(),
            media_open: false,
            finding_archive: false,
            archive_available: false,
            next_archive_check: Instant::now(),
            rewind_seconds: 0,
            vod: None,
            recording_duration_ms: 0,
            recording_ended: false,
            paused: false,
            playing: false,
        };
        let mut app = Self {
            browse: browse::Browse::default(),
            art: Artwork::new(services.clone(), cc.egui_ctx.clone()),
            logo: cc.egui_ctx.load_texture(
                "stream-player-logo",
                egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                ),
                egui::TextureOptions::LINEAR,
            ),
            language_picker: None,
            web_profile: services.web_profile(),
            pending_viewer_page: None,
            obsolete_web_profile: services.obsolete_web_profile(),
            proxy_input: prefs.hls.proxy.clone().unwrap_or_default(),
            proxy_for_source: prefs.hls.proxy_for_source,
            proxy_feedback: String::new(),
            clearing_account_view: None,
            auth_window,
            signing_out: false,
            services,
            state,
            ctx: cc.egui_ctx.clone(),
            tx,
            rx,
            player: None,
            multistream: multistream::Multistream::default(),
            saving_clip: false,
            updater: crate::updater::Updater::new(prefs.check_updates, &cc.egui_ctx),
            clearing_cache: false,
            cleared_cache: None,
            window,
            live_chat: LiveChat::default(),
            drops: drops::Drops::default(),
            inbox: inbox::Inbox::default(),
            inbox_window,
            page: Page::Home,
            channel_tab: ChannelTab::Home,
            channel_media: ChannelMedia::default(),
            telegram_relay: None,
            clip_view: None,
            input: String::new(),
            channel_login: String::new(),
            status: String::new(),
            client_id,
            auth_status: String::new(),
            chat_open: true,
            volume_save_at: None,
            next_recording_save: Instant::now(),
            recording_progress_dirty: false,
            muted: false,
            fullscreen: false,
            player_settings: None,
            watch_wheel: 0.,
            watch_arrow_scroll: Default::default(),
            watch_scroll_to_top: false,
            drag_time: None,
            prefs,
        };
        if app.state.login.is_some() {
            app.validate()
        }
        if let Some(channel) = std::env::args().nth(1) {
            app.open_channel(&channel);
        } else if let Some(saved) = app
            .prefs
            .recordings
            .active()
            .filter(|entry| {
                channel_input(&entry.channel).is_ok()
                    && TwitchPage::video(&entry.video.id, 0.).is_ok()
            })
            .cloned()
        {
            app.channel_login = saved.channel.clone();
            let start = saved.position(saved.video.duration_secs);
            app.open_video_at(saved.video, start, saved.paused);
            app.refresh_channel();
        } else {
            app.fetch_cards(browse::FeedKind::Home, false);
        }
        Ok(app)
    }
    fn job(&self, task: impl FnOnce(Services) -> Event + Send + 'static) {
        let (s, tx, ctx) = (self.services.clone(), self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let event = task(s);
            let _ = tx.send(event);
            ctx.request_repaint();
        });
    }
    fn play_selected(&mut self, start: f64) -> Result<()> {
        let reused = self.player.is_some();
        if self.player.is_none() {
            let hwnd = self.window.handle();
            let player: Rc<dyn Playback> = match self.prefs.engine {
                Engine::Web => Rc::new(WebPlayer::new(hwnd, self.ctx.clone(), self.web_profile)?),
                Engine::Hls => Rc::new(HlsPlayer::new(hwnd, self.ctx.clone(), &self.prefs.hls)?),
            };
            self.window.attach(&player, self.prefs.minimize);
            self.player = Some(player);
        }
        let player = self.player.as_ref().unwrap();
        player.set_volume(self.prefs.volume)?;
        player.set_muted(self.muted)?;
        match &self.state.source {
            Source::Live => player.open_channel(&self.channel_login)?,
            Source::Video(id) => player.open_video(id, start)?,
        }
        let saved = match self.prefs.engine {
            Engine::Web => &self.prefs.web_quality,
            Engine::Hls => &self.prefs.hls_quality,
        };
        if let Some(quality) = saved {
            player.restore_quality(quality)?;
        }
        if matches!(self.state.source, Source::Video(_)) {
            self.state.replay.start_at((start * 1000.).round() as i64);
        }
        self.state.media_open = true;
        crate::diagnostics::log(
            serde_json::json!({"event":"select","engine":self.prefs.engine,"channel":self.channel_login,
            "kind":if self.state.vod.is_some() {"video"} else {"live"},"reused":reused, "pid":player.browser_pid()}),
        );
        Ok(())
    }
    fn reset_media_state(&mut self) {
        self.save_recording_progress(false);
        self.watch_wheel = 0.;
        self.watch_arrow_scroll = Default::default();
        self.state.replay.clear();
        self.state.recording_duration_ms = 0;
        self.state.seek_storyboard_requested = false;
        self.state.seek_storyboard = None;
        self.state.media_epoch += 1;
        self.state.finding_archive = false;
        self.state.archive_available = false;
        self.state.next_archive_check = Instant::now();
        self.reset_player_state();
    }
    fn reset_player_state(&mut self) {
        self.state.rewind_seconds = 0;
        self.state.playing = false;
        self.state.paused = false;
        self.state.recording_ended = false;
        self.state.media_open = false;
        self.state.qualities.clear();
        self.state.quality.clear();
        self.drag_time = None;
    }
    fn switch_engine(&mut self, engine: Engine) {
        let active = self.state.media_open;
        let start = self.position();
        let paused = self.state.paused;
        self.close_player();
        self.reset_player_state();
        self.player_settings = None;
        self.prefs.engine = engine;
        self.prefs.volume = self.prefs.volume.min(engine.max_volume());
        let saved = self.prefs.save();
        if active {
            self.status = "Переключаем плеер…".into();
            let result = self.play_selected(start);
            self.report(result);
            self.restore_seek_pause(paused);
        }
        self.report(saved);
    }
    fn save_live_proxy(&mut self) -> Result<()> {
        let proxy = crate::preferences::live_proxy(&self.proxy_input)?;
        self.proxy_input = proxy.clone().unwrap_or_default();
        if proxy == self.prefs.hls.proxy && self.proxy_for_source == self.prefs.hls.proxy_for_source
        {
            return Ok(());
        }
        let previous = self.prefs.hls.clone();
        self.prefs.hls.proxy = proxy;
        self.prefs.hls.proxy_for_source = self.proxy_for_source;
        if let Err(error) = self.prefs.save() {
            self.prefs.hls = previous;
            return Err(error);
        }
        if self.prefs.engine == Engine::Hls
            && self.state.media_open
            && matches!(self.state.source, Source::Live)
        {
            let paused = self.state.paused;
            self.close_player();
            self.reset_player_state();
            self.play_selected(0.)?;
            self.restore_seek_pause(paused);
        } else if let Some(player) = &self.player {
            player.apply_hls_settings(&self.prefs.hls)?;
        }
        Ok(())
    }
    fn stop_media(&mut self) {
        self.reset_media_state();
        self.close_player();
    }
    fn close_player(&mut self) {
        self.close_multistream();
        let result = self.window.dock();
        self.report(result);
        if let Some(player) = self.player.take() {
            let pid = player.browser_pid();
            drop(player);
            crate::diagnostics::log(serde_json::json!({"event":"media-closed","pid":pid}));
        }
    }
    fn keep_live_chat(&self) -> bool {
        let live = matches!(self.state.source, Source::Live);
        self.page == Page::Channel && self.channel_tab == ChannelTab::Chat
            || live && (self.page == Page::Watch || self.state.media_open)
    }

    fn live_chat_channel(&self) -> &str {
        self.multistream
            .chat_channel
            .as_deref()
            .unwrap_or(&self.channel_login)
    }

    fn active_chat(&self) -> &LiveChat {
        match self.multistream.chat_index() {
            Some(index) => &self.multistream.tiles[index].chat,
            None => &self.live_chat,
        }
    }

    fn active_chat_mut(&mut self) -> &mut LiveChat {
        match self.multistream.chat_index() {
            Some(index) => &mut self.multistream.tiles[index].chat,
            None => &mut self.live_chat,
        }
    }

    fn restore_live_chat(&mut self) -> bool {
        match self.multistream.chat_index() {
            Some(index) => {
                let tile = &mut self.multistream.tiles[index];
                tile.chat.restore(
                    &self.window,
                    &self.ctx,
                    self.web_profile,
                    &tile.channel,
                    false,
                )
            }
            None => self.live_chat.restore(
                &self.window,
                &self.ctx,
                self.web_profile,
                &self.channel_login,
                self.player
                    .as_ref()
                    .is_some_and(|player| player.initializing()),
            ),
        }
    }

    fn update_chat_emotes(&mut self) {
        self.state.web_emotes_revision = self.state.web_emotes_revision.wrapping_add(1);
    }

    fn open_channel(&mut self, channel: &str) {
        let login = match channel_input(channel) {
            Ok(v) => v,
            Err(e) => {
                self.status = e.to_string();
                return;
            }
        };
        self.close_multistream();
        let result = self.window.dock();
        self.report(result);
        self.reset_media_state();
        if self.channel_login != login {
            self.channel_tab = ChannelTab::Home;
        }
        self.channel_login = login;
        self.page = Page::Watch;
        self.state.vod = None;
        self.state.source = Source::Live;
        self.recording_progress_dirty |= self.prefs.recordings.stop();
        self.flush_recording_progress();
        self.status = "Подключение к эфиру…".into();
        self.refresh_channel();
        let playback = self.play_selected(0.);
        self.report(playback);
    }
    fn refresh_channel(&mut self) {
        self.live_chat.recovery = ChatRecovery::default();
        self.state.viewers = None;
        self.state.viewer_refresh_pending = false;
        self.state.next_viewer_refresh = Instant::now() + Duration::from_secs(30);
        self.state.emote_cancel.store(true, Ordering::Release);
        self.state.emote_cancel = Arc::new(false.into());
        self.state.emotes.retain_global_sets();
        self.state.badges.clear();
        self.update_chat_emotes();
        self.state.channel_epoch += 1;
        self.channel_media = ChannelMedia::default();
        self.state.channel = None;
        self.state.videos.clear();
        self.state.guest_has_more = false;
        self.state.cursor = None;
        self.state.listed = false;
        self.state.listing = false;
        self.state.list_error.clear();
        if !self.channel_login.is_empty() {
            for provider in Provider::COMMUNITY {
                let global = provider.sets()[0];
                if !self.state.emotes.sets.contains_key(&global) {
                    self.load_emotes(global, "");
                }
            }
            self.load_channel_panels();
            let id = self.state.channel_epoch;
            let login = self.channel_login.clone();
            self.job(move |s| {
                Event::ChannelSocialLinks(id, s.channel_social_links(&login).unwrap_or_default())
            });
            if crate::OFFICIAL_ONLY && self.state.login.is_none() {
                // The embed can play a channel by name without a Helix session.
                return;
            }
            let login = self.channel_login.clone();
            self.job(move |s| Event::Channel(id, reply(s.channel(&login))));
        }
    }
    fn load_videos(&mut self) {
        if self.state.listing {
            return;
        }
        if let Some(ch) = &self.state.channel {
            let key = ch.id.clone();
            let cursor = self.state.cursor.clone();
            let id = self.state.channel_epoch;
            self.state.listing = true;
            self.state.list_error.clear();
            self.job(move |s| Event::Videos(id, reply(s.videos(&key, cursor.as_deref()))));
        }
    }
    fn check_live_archive(&mut self) {
        if self.state.finding_archive
            || !self.state.media_open
            || !matches!(self.state.source, Source::Live)
            || !self
                .state
                .channel
                .as_ref()
                .is_some_and(|ch| ch.stream_id.is_some())
            || self.page != Page::Watch
        {
            return;
        }
        if let Some(ch) = self.state.channel.clone() {
            self.state.finding_archive = true;
            let epoch = self.state.media_epoch;
            self.job(move |s| Event::Rewind(epoch, reply(s.current_archive(&ch))));
        }
    }
    fn open_video(&mut self, v: Video) {
        let start = self.prefs.recordings.position(&v);
        self.open_video_at(v, start, false);
    }
    fn open_video_at(&mut self, v: Video, start: f64, pause: bool) {
        self.reset_media_state();
        self.browse.popup = false;
        self.ctx.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
        self.page = Page::Watch;
        self.state.source = Source::Video(v.id.clone());
        self.state.vod = Some(v);
        self.status = "Открываем запись в плеере Twitch…".into();
        let result = self.play_selected(start);
        self.report(result);
        self.restore_seek_pause(pause);
    }
    fn go_live(&mut self, pause: bool) {
        let channel = self.channel_login.clone();
        self.open_channel(&channel);
        self.restore_seek_pause(pause);
    }
    fn restore_seek_pause(&mut self, pause: bool) {
        if pause && self.state.media_open {
            if let Some(player) = &self.player {
                let result = player.set_paused(true);
                self.state.paused = result.is_ok();
                self.report(result);
            }
        }
    }
    fn seek_relative(&mut self, seconds: i64) -> Result<()> {
        if !self.state.media_open || seconds == 0 {
            return Ok(());
        }
        if let Some(vod) = &self.state.vod {
            let end = self.recording_end_ms(vod);
            let current_stream = self
                .state
                .channel
                .as_ref()
                .and_then(|c| c.stream_id.as_deref());
            let live_archive =
                current_stream.is_some() && current_stream == vod.stream_id.as_deref();
            match relative_target(self.state.replay.position_ms, seconds, end, live_archive) {
                SeekTarget::Live => self.go_live(self.state.paused),
                SeekTarget::Position(target) => self.seek_time(target)?,
            }
        } else if let Some((player, dvr)) = self.player.as_ref().and_then(|p| Some((p, p.dvr()?))) {
            let edge = dvr.ranges.last().unwrap().1;
            let position = dvr.position.unwrap_or(edge);
            let target = position.saturating_add(seconds.saturating_mul(1000));
            if target >= edge && seconds > 0 && dvr.position.is_some() {
                player.resume_live()?;
            } else if seconds < 0 || dvr.position.is_some() {
                let time = dvr.nearest(target).unwrap();
                player.seek_live(time, seconds > 0)?;
            }
        } else if self.state.archive_available {
            self.state.rewind_seconds = self
                .state
                .rewind_seconds
                .saturating_add_signed(seconds.saturating_neg());
            if self.state.rewind_seconds > 0 {
                self.check_live_archive();
            }
        }
        Ok(())
    }
    fn position(&self) -> f64 {
        let observed = self.player.as_ref().and_then(|p| p.position());
        match self.state.source {
            Source::Video(_) => self.state.replay.playback_position(observed),
            Source::Live => observed.unwrap_or(0.),
        }
    }
    fn seek_time(&mut self, target: i64) -> Result<()> {
        if let Some(vod) = &self.state.vod {
            let target = clamp_recording_position(target, self.recording_end_ms(vod));
            self.player
                .as_ref()
                .context(crate::i18n::text("Плеер не открыт"))?
                .seek(target as f64 / 1000.)?;
            self.state.recording_ended = false;
            self.state.replay.reset(target);
        }
        Ok(())
    }
    fn recording_end_ms(&self, video: &Video) -> i64 {
        duration_ms(video).max(self.state.recording_duration_ms)
    }
    fn toggle_pause(&mut self) -> Result<()> {
        let paused = !self.state.paused;
        self.player
            .as_ref()
            .context(crate::i18n::text("Плеер не открыт"))?
            .set_paused(paused)?;
        self.state.paused = paused;
        Ok(())
    }
    fn set_fullscreen(&mut self, fullscreen: bool) {
        if self.fullscreen != fullscreen {
            self.fullscreen = fullscreen;
            self.browse.popup = false;
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(fullscreen));
        }
    }
    fn adjust_volume(&mut self, steps: i64) -> Result<()> {
        let volume =
            (self.prefs.volume + steps as f64 * 5.).clamp(0., self.prefs.engine.max_volume());
        if volume != self.prefs.volume {
            self.player
                .as_ref()
                .context(crate::i18n::text("Плеер не открыт"))?
                .set_volume(volume)?;
            self.remember_volume(volume);
        }
        Ok(())
    }
    fn validate(&mut self) {
        self.state.checked = Instant::now();
        let id = self.state.account_epoch;
        self.job(move |s| Event::Account(id, false, reply(s.validate())));
    }
    fn open_account(&mut self) {
        self.page = Page::Account;
    }
    fn open_twitch_chat(&mut self, channel: &str) {
        let result = TwitchPage::chat(channel).and_then(|page| self.open_channel_viewer(page));
        self.report(result);
    }

    fn sign_in_for(&mut self, destination: Page) {
        if self.browse.after_login.is_none()
            && self.state.auth_cancel.is_none()
            && !self.signing_out
        {
            self.browse.after_login = Some(destination);
            self.begin_sign_in();
        }
    }

    fn selected_twitch_page(&self) -> Result<TwitchPage> {
        match &self.state.source {
            Source::Live => TwitchPage::channel(&self.channel_login),
            Source::Video(id) => TwitchPage::video(id, self.position()),
        }
    }
    fn begin_sign_in(&mut self) {
        if self.state.auth_cancel.is_some() || self.signing_out {
            return;
        }
        if self.client_id.trim().is_empty() {
            self.auth_status = crate::i18n::text("Укажите Client ID приложения Twitch.").into();
            return;
        }
        let client = self.client_id.trim().to_owned();
        let owner = self.auth_window.owner_handle();
        let flag = Arc::new(AtomicBool::new(false));
        self.state.auth_cancel = Some(flag.clone());
        self.state.account_epoch += 1;
        let id = self.state.account_epoch;
        self.auth_status.clear();
        self.job(move |s| {
            Event::Account(id, true, reply(s.sign_in(&client, &flag, owner).map(Some)))
        });
    }

    fn cancel_sign_in(&mut self) {
        if let Some(flag) = &self.state.auth_cancel {
            flag.store(true, Ordering::Release);
        }
        self.auth_status.clear();
        self.browse.after_login = None;
        self.pending_viewer_page = None;
    }

    fn sign_out(&mut self) {
        if self.state.auth_cancel.is_some() || self.signing_out {
            return;
        }
        self.browse.after_login = None;
        self.signing_out = true;
        self.auth_status = crate::i18n::text("Выходим из Twitch…").into();
        self.state.account_epoch += 1;
        let id = self.state.account_epoch;
        self.job(move |s| Event::Account(id, true, reply(s.sign_out().map(|_| None))));
    }

    fn clear_web_profile(&mut self, id: u64, profile: AccountProfile) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let services = self.services.clone();
        let notify = move |result: Result<()>| {
            if result.is_ok() {
                let services = services.clone();
                std::thread::spawn(move || {
                    let _ = services.forget_obsolete_web_profile(profile);
                });
            }
            let _ = tx.send(Event::AccountViewDone(id, reply(result)));
            ctx.request_repaint();
        };
        match AccountView::clear(self.auth_window.handle(), profile, notify.clone()) {
            Ok(view) => self.clearing_account_view = Some(view),
            Err(e) => notify(Err(e)),
        }
    }

    fn sync_web_profile(&mut self, reload: bool) {
        let profile = self.services.web_profile();
        if !reload && profile == self.web_profile {
            return;
        }
        self.web_profile = profile;
        self.browse.reset_recommendations();
        let clip = self.clip_view.take().map(|(clip, _)| clip);
        self.drops = drops::Drops::default();
        self.inbox.reset_view();
        self.live_chat = LiveChat::default();
        for tile in &mut self.multistream.tiles {
            tile.chat = LiveChat::default();
        }
        self.update_chat_emotes();
        if self.prefs.engine == Engine::Web {
            if self.state.media_open {
                self.switch_engine(Engine::Web);
            } else {
                self.player.take();
            }
        }
        if let Some(clip) = clip.filter(|_| self.page == Page::Clip) {
            let result = self.play_clip(clip);
            self.report(result);
        }
    }

    fn receive(&mut self, ev: Event) -> Result<()> {
        let channel = self.state.channel_epoch;
        match ev {
            Event::SidebarTitle(login, title) => {
                self.browse
                    .sidebar_titles
                    .insert(login, (Instant::now() + Duration::from_secs(60), title));
            }
            Event::SidebarAvatars(avatars) => {
                let now = Instant::now();
                for (login, avatar) in avatars {
                    let lifetime = if avatar.is_empty() { 90 } else { 600 };
                    self.browse
                        .sidebar_avatars
                        .insert(login, (now + Duration::from_secs(lifetime), avatar));
                }
            }
            Event::CacheCleared(result) => {
                self.clearing_cache = false;
                self.cleared_cache = Some(result);
            }
            Event::LocalClip(result) => {
                self.saving_clip = false;
                let path = result.map_err(anyhow::Error::msg)?;
                self.status = crate::i18n::format(
                    "Клип сохранён · {0}",
                    &[path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string()],
                );
            }
            Event::Browse(kind, token, result) => self.browse.finish(kind, token, result),
            Event::FollowRefresh(token, result) => self.browse.finish_follow_refresh(token, result),
            Event::RecommendationStatus(token, result) => {
                self.browse.finish_recommendation_status(token, result)
            }
            Event::SharedStreams(token, result) => self.finish_shared_streams(token, result),
            Event::Categories(feed, token, result) => {
                self.browse.finish_categories(feed, token, result)
            }
            Event::Replay(generation, result) => self.state.replay.receive(generation, result),
            Event::SeekStoryboard(epoch, board) if self.state.media_epoch == epoch => {
                self.state.seek_storyboard = board;
            }
            Event::Channel(id, r) if id == channel => match r {
                Ok(ch) => {
                    self.state.viewers = ch.viewers;
                    self.load_channel_followers(&ch.id);
                    for provider in Provider::COMMUNITY {
                        self.load_emotes(provider.sets()[1], &ch.id);
                    }
                    if self.state.login.is_some() {
                        let broadcaster = ch.id.clone();
                        self.job(move |s| {
                            let mut badges = s.chat_badges(None).unwrap_or_default();
                            badges.extend(s.chat_badges(Some(&broadcaster)).unwrap_or_default());
                            Event::Badges(id, badges)
                        });
                    }
                    self.state.channel = Some(ch);
                    self.update_telegram_sources();
                    if self.page == Page::Channel {
                        self.load_videos();
                    }
                }
                Err(e) => {
                    self.state.list_error = e;
                }
            },
            Event::Rewind(id, result) if id == self.state.media_epoch => {
                self.state.finding_archive = false;
                self.state.next_archive_check = Instant::now() + Duration::from_secs(90);
                self.state.archive_available = result
                    .as_ref()
                    .ok()
                    .and_then(Option::as_ref)
                    .is_some_and(|v| v.duration_secs > 0);
                let offset = std::mem::take(&mut self.state.rewind_seconds);
                if offset == 0 {
                    return Ok(());
                }
                match result {
                    Ok(Some(v)) if v.duration_secs > 0 => {
                        let start = v.duration_secs.saturating_sub(offset);
                        self.open_video_at(v, start as f64, self.state.paused);
                    }
                    Ok(_) => {
                        self.status =
                            "Twitch пока не опубликовал запись этого эфира для перемотки.".into()
                    }
                    Err(e) => self.status = e,
                }
            }
            Event::Videos(id, r) if id == channel => {
                self.state.listing = false;
                self.state.listed = true;
                match r {
                    Ok(page) => {
                        let mut seen: std::collections::HashSet<_> = self
                            .state
                            .videos
                            .iter()
                            .map(|video| video.id.clone())
                            .collect();
                        self.state.videos.extend(
                            page.videos
                                .into_iter()
                                .filter(|video| seen.insert(video.id.clone())),
                        );
                        self.state.guest_has_more = page.guest_has_more;
                        self.state.cursor = page
                            .cursor
                            .filter(|next| Some(next) != self.state.cursor.as_ref());
                    }
                    Err(e) => self.state.list_error = e,
                }
            }
            Event::ViewerCount(id, result) if id == channel => {
                self.state.viewer_refresh_pending = false;
                self.state.viewers = result.unwrap_or(None);
                self.state.next_viewer_refresh = Instant::now() + Duration::from_secs(30);
            }
            Event::Followers(id, total) if id == channel => self.channel_media.followers = total,
            Event::ChannelFollow(id, following) if id == channel => {
                if following.is_some() {
                    self.channel_media.following = following;
                }
            }
            Event::ChannelPanels(id, result) if id == channel => {
                self.channel_media.panels_loading = false;
                self.channel_media.panels = Some(result);
                self.update_telegram_sources();
            }
            Event::ChannelSocialLinks(id, links) if id == channel => {
                self.channel_media.social_links = links;
                self.update_telegram_sources();
            }
            Event::Clips(id, filter, result) if id == channel => {
                if let Some(feed) = self.channel_media.clips.get_mut(&filter) {
                    feed.finish(result);
                }
            }
            Event::ClipCategories(id, request, result) if id == channel => {
                self.channel_media
                    .clip_category
                    .options
                    .finish(request, result, |game| game.id.clone());
            }
            Event::ClipHistory(id, result) if id == channel => {
                self.channel_media
                    .clips
                    .entry(ClipFilter::All)
                    .or_default()
                    .finish_history(result);
            }
            Event::OldestClips(id, result) if id == channel => {
                self.channel_media.oldest_clips.finish(result);
            }
            Event::Schedule(id, week, result)
                if id == channel && self.channel_media.week == Some(week) =>
            {
                self.channel_media.schedule_loading = false;
                self.channel_media.schedule = Some(result);
            }
            Event::Badges(id, badges) if id == channel => self.state.badges = badges,
            Event::EmotePage(id, set, items) if id == channel => {
                self.update_chat_emotes();
                self.state.emotes.extend(set, items)
            }
            Event::EmoteDone(id, set, result) if id == channel => {
                self.update_chat_emotes();
                let catalog = self.state.emotes.sets.entry(set).or_default();
                catalog.loading = false;
                catalog.error = result.err();
            }
            Event::AccountViewDone(id, result) if id == self.state.account_epoch => {
                self.clearing_account_view.take();
                if let Err(e) = result {
                    self.auth_status = e;
                }
                self.signing_out = false;
            }
            Event::Account(id, interactive, r) if id == self.state.account_epoch => {
                let old_profile = self.web_profile.or(self.obsolete_web_profile.take());
                let old_login = self.state.login.clone();
                let refresh_web = interactive && matches!(&r, Ok(Some(_)));
                let cancelled = interactive
                    && self
                        .state
                        .auth_cancel
                        .take()
                        .is_some_and(|flag| flag.load(Ordering::Acquire));
                match r {
                    Ok(login) => {
                        let changed = login != self.state.login;
                        if changed {
                            self.drops = drops::Drops::default();
                        }
                        self.state.login = login;
                        self.auth_status.clear();
                        if interactive {
                            if let Some(destination) = self.browse.after_login.take() {
                                self.page = destination;
                            }
                            if self.state.login.is_some() {
                                self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                            }
                        }
                        if changed || interactive {
                            self.browse.invalidate_account();
                            self.refresh_channel();
                        }
                    }
                    Err(e) => {
                        if !cancelled {
                            self.auth_status = e;
                        }
                        if self.state.login != self.services.saved_login() {
                            self.browse.invalidate_account();
                            self.state.login = self.services.saved_login();
                            self.refresh_channel();
                        }
                    }
                }
                self.sync_web_profile(refresh_web || old_login != self.state.login);
                if let Some(AccountProfile::Edge(old)) =
                    old_profile.filter(|_| old_profile != self.web_profile)
                {
                    self.signing_out = false;
                    std::thread::spawn(move || {
                        let _ = old.retire();
                    });
                } else if let Some(old) = old_profile.filter(|_| old_profile != self.web_profile) {
                    self.signing_out = true;
                    self.clear_web_profile(id, old);
                } else {
                    self.signing_out = false;
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn poll(&mut self) {
        self.art.poll();
        self.multistream.poll();
        if self.multistream.active && !self.multistream.shared_checked {
            self.find_shared_streams(true);
        }
        for _ in 0..256 {
            let Ok(ev) = self.rx.try_recv() else { break };
            if let Err(e) = self.receive(ev) {
                self.status = format!("{e:#}");
            }
        }
        self.poll_inbox();
        self.resume_viewer_page();
        let selected_chat = self.multistream.chat_index();
        let mut chat_events = self.live_chat.take_events(&self.ctx);
        for (index, tile) in self.multistream.tiles.iter_mut().enumerate() {
            let events = tile.chat.take_events(&self.ctx);
            if selected_chat == Some(index) {
                chat_events = events;
            }
        }
        for event in chat_events {
            match event {
                PlayerEvent::OpenViewerChat => {
                    let channel = self.live_chat_channel().to_owned();
                    self.open_twitch_chat(&channel);
                }
                PlayerEvent::CommunityEmotes(enabled) => self.set_community_emotes(enabled),
                PlayerEvent::EmoteUsed(url) => self.record_emote_use(url),
                PlayerEvent::RetryCommunityEmotes => self.retry_community_emotes(),
                PlayerEvent::WatchArrow(direction)
                    if self.watch_has_description() && self.can_scroll_watch_with_arrows() =>
                {
                    self.watch_arrow_scroll.add_steps(i64::from(direction));
                }
                _ => {}
            }
        }
        if let Some(p) = &self.player {
            for ev in p.take_events() {
                if !self.state.media_open {
                    continue;
                }
                match ev {
                    PlayerEvent::OpenViewerChat => {
                        self.open_twitch_chat(&self.channel_login.clone());
                    }
                    PlayerEvent::CommunityEmotes(_)
                    | PlayerEvent::EmoteUsed(_)
                    | PlayerEvent::RetryCommunityEmotes => {}
                    PlayerEvent::WatchWheel(delta)
                        if self.page == Page::Watch && !self.multistream.active =>
                    {
                        self.watch_wheel = (self.watch_wheel + delta).clamp(-900., 900.);
                    }
                    PlayerEvent::WatchWheel(_) => {}
                    PlayerEvent::WatchArrow(direction) if self.watch_shortcuts_allowed() => {
                        if self.fullscreen || self.prefs.theater {
                            let result = self.adjust_volume(-i64::from(direction));
                            self.report(result);
                        } else {
                            self.watch_arrow_scroll.add_steps(i64::from(direction));
                        }
                    }
                    PlayerEvent::WatchPause if self.watch_shortcuts_allowed() => {
                        let result = self.toggle_pause();
                        self.report(result);
                    }
                    PlayerEvent::WatchArrow(_) | PlayerEvent::WatchPause => {}
                    PlayerEvent::Notice(message) => self.status = message,
                    PlayerEvent::Playing => {
                        self.state.recording_ended = false;
                        self.state.playing = true;
                        self.state.paused = false;
                        self.status.clear();
                    }
                    PlayerEvent::Paused => {
                        self.state.playing = false;
                        self.state.paused = true;
                    }
                    PlayerEvent::Ended => {
                        self.state.playing = false;
                        self.state.recording_ended = true;
                        if let Some(video) = &self.state.vod {
                            self.recording_progress_dirty |=
                                self.prefs.recordings.forget(&video.id);
                            self.flush_recording_progress();
                        }
                        self.status = "Воспроизведение завершено".into();
                    }
                    PlayerEvent::Offline => {
                        self.state.playing = false;
                        self.status = "Канал сейчас не в эфире".into();
                    }
                    PlayerEvent::Blocked => {
                        self.state.playing = false;
                        self.status = "Нажмите ▶ в плеере Twitch, чтобы начать просмотр.".into();
                    }
                    PlayerEvent::Error(e) | PlayerEvent::WebViewFailed(e) => {
                        self.state.playing = false;
                        self.status = e;
                    }
                    PlayerEvent::State(snapshot) => {
                        if self.prefs.engine == Engine::Hls
                            && self.state.vod.is_some()
                            && snapshot.duration.is_finite()
                        {
                            let duration = (snapshot.duration * 1000.).round() as i64;
                            self.state.recording_duration_ms =
                                self.state.recording_duration_ms.max(duration);
                        }
                        self.state.paused = snapshot.paused;
                        self.state.playing = snapshot.playing;
                        self.state.quality = snapshot.quality;
                        self.state.qualities = snapshot.qualities;
                        self.muted = snapshot.muted;
                        self.remember_volume(snapshot.volume);
                    }
                }
            }
        }
        if self.state.login.is_some()
            && self.state.auth_cancel.is_none()
            && !self.signing_out
            && self.state.checked.elapsed() >= Duration::from_secs(3600)
        {
            self.validate()
        }
        if Instant::now() >= self.state.next_archive_check && !self.window.is_minimized() {
            self.check_live_archive();
        }
        self.poll_replay();
        if Instant::now() >= self.next_recording_save {
            self.save_recording_progress(true);
            self.next_recording_save = Instant::now() + Duration::from_secs(15);
        }
        self.poll_browse();
        if self.prefs.engine == Engine::Hls
            && self.page == Page::Watch
            && matches!(self.state.source, Source::Live)
            && !self.channel_login.is_empty()
            && !self.window.is_minimized()
            && !self.state.viewer_refresh_pending
            && Instant::now() >= self.state.next_viewer_refresh
        {
            self.state.viewer_refresh_pending = true;
            let id = self.state.channel_epoch;
            let login = self.channel_login.clone();
            self.job(move |s| Event::ViewerCount(id, reply(s.viewer_count(&login))));
        }
    }
    fn record_emote_use(&mut self, url: String) {
        let usage = &mut self.prefs.community_emote_use;
        if usage.len() >= 256 && !usage.contains_key(&url) {
            if let Some(key) = usage
                .iter()
                .min_by_key(|(_, count)| *count)
                .map(|(key, _)| key.clone())
            {
                usage.remove(&key);
            }
        }
        let count = usage.entry(url).or_default();
        *count = count.saturating_add(1);
        self.update_chat_emotes();
        let result = self.prefs.save();
        self.report(result);
    }

    fn retry_community_emotes(&mut self) {
        let channel = self
            .state
            .channel
            .as_ref()
            .map(|channel| channel.id.clone());
        for provider in Provider::COMMUNITY {
            let [global, local] = provider.sets();
            if self
                .state
                .emotes
                .sets
                .get(&global)
                .is_some_and(|set| set.error.is_some())
            {
                self.load_emotes(global, "");
            }
            if let Some(channel) = &channel {
                if self
                    .state
                    .emotes
                    .sets
                    .get(&local)
                    .is_some_and(|set| set.error.is_some())
                {
                    self.load_emotes(local, channel);
                }
            }
        }
        if channel.is_none() && !self.channel_login.is_empty() && !self.state.list_error.is_empty()
        {
            self.refresh_channel();
        }
    }

    fn set_community_emotes(&mut self, enabled: bool) {
        self.prefs.community_emotes = enabled;
        self.update_chat_emotes();
        let result = self.prefs.save();
        self.report(result);
    }

    fn remember_volume(&mut self, volume: f64) {
        if !volume.is_finite() {
            return;
        }
        let volume = volume.clamp(0., self.prefs.engine.max_volume());
        if (self.prefs.volume - volume).abs() > 0.0001 {
            self.prefs.volume = volume;
            let delay = Duration::from_millis(500);
            self.volume_save_at = Some(Instant::now() + delay);
            self.ctx.request_repaint_after(delay);
        }
    }

    fn save_recording_progress(&mut self, resume_on_start: bool) {
        if let Some(video) = self.state.vod.as_ref().filter(|_| {
            self.state.media_open && !self.state.recording_ended && !self.channel_login.is_empty()
        }) {
            self.recording_progress_dirty |= self.prefs.recordings.remember(
                crate::preferences::SavedRecording {
                    channel: self.channel_login.clone(),
                    video: video.clone(),
                    position_ms: (self.position() * 1000.).round() as i64,
                    paused: self.state.paused,
                },
                resume_on_start,
            );
        } else if !resume_on_start && self.state.vod.is_some() {
            self.recording_progress_dirty |= self.prefs.recordings.stop();
        }
        self.flush_recording_progress();
    }

    fn flush_recording_progress(&mut self) {
        if self.recording_progress_dirty {
            let result = self.prefs.save();
            self.recording_progress_dirty = result.is_err();
            self.report(result);
        }
    }

    fn flush_volume(&mut self) {
        if self.volume_save_at.take().is_some() {
            let result = self.prefs.save();
            if result.is_err() {
                self.volume_save_at = Some(Instant::now() + Duration::from_secs(5));
            }
            self.report(result);
        }
    }

    fn report(&mut self, result: Result<()>) {
        if let Err(e) = result {
            self.status = format!("{e:#}");
        }
    }
}
impl Drop for Desk {
    fn drop(&mut self) {
        self.save_recording_progress(true);
        self.flush_volume();
        self.state.emote_cancel.store(true, Ordering::Release);
        self.cancel_sign_in();
        self.close_multistream();
        self.player.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_input_accepts_handles_and_twitch_channel_links() {
        for raw in [
            "Some_User",
            "@some_user",
            "https://www.twitch.tv/Some_User/",
            "twitch.tv/some_user/videos?filter=archives",
        ] {
            assert_eq!(channel_input(raw).unwrap(), "some_user");
        }
        for raw in [
            "",
            "https://example.com/stream",
            "https://twitch.tv/videos/123",
            "user name",
            "https://twitch.tv/",
        ] {
            assert!(channel_input(raw).is_err());
        }
    }
}
