use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Minimize {
    #[default]
    Sound,
    Pause,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Web,
    Hls,
}

impl Engine {
    pub fn max_volume(self) -> f64 {
        match self {
            Self::Web => 100.,
            Self::Hls => crate::player::HLS_MAX_VOLUME,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedQuality {
    pub group: String,
    pub height: u32,
    pub name: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedRecording {
    pub channel: String,
    pub video: crate::services::Video,
    pub position_ms: i64,
    pub paused: bool,
}

impl SavedRecording {
    pub fn position(&self, duration_secs: u64) -> f64 {
        let seconds = self.position_ms.max(0) as f64 / 1000.;
        if duration_secs > 0 && seconds >= duration_secs as f64 {
            0.
        } else {
            seconds
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct RecordingHistory {
    recent: Vec<SavedRecording>,
    resume_on_start: bool,
}

impl RecordingHistory {
    pub fn active(&self) -> Option<&SavedRecording> {
        self.recent.first().filter(|_| self.resume_on_start)
    }

    pub fn position(&self, video: &crate::services::Video) -> f64 {
        self.recent
            .iter()
            .find(|entry| entry.video.id == video.id)
            .map_or(0., |entry| entry.position(video.duration_secs))
    }

    pub fn remember(&mut self, entry: SavedRecording, resume_on_start: bool) -> bool {
        if self.recent.first() == Some(&entry) && self.resume_on_start == resume_on_start {
            return false;
        }
        self.recent.retain(|saved| saved.video.id != entry.video.id);
        self.recent.insert(0, entry);
        self.recent.truncate(50);
        self.resume_on_start = resume_on_start;
        true
    }

    pub fn stop(&mut self) -> bool {
        std::mem::take(&mut self.resume_on_start)
    }

    pub fn forget(&mut self, video_id: &str) -> bool {
        if self
            .active()
            .is_some_and(|entry| entry.video.id == video_id)
        {
            self.resume_on_start = false;
        }
        let len = self.recent.len();
        self.recent.retain(|entry| entry.video.id != video_id);
        len != self.recent.len()
    }
}

pub(crate) const DEFAULT_CHAT_WIDTH: f32 = 320.;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HlsSettings {
    pub render: crate::player::RenderQuality,
    pub upscale: crate::player::Upscale,
    pub upscale_algorithm: crate::player::UpscaleAlgorithm,
    pub nvidia_vsr: bool,
    pub deblock: u8,
    pub low_latency: bool,
    pub catch_up_live: bool,
    pub codec: Option<String>,
    pub proxy: Option<String>,
    pub proxy_for_source: bool,
    pub compressor: bool,
}

impl Default for HlsSettings {
    fn default() -> Self {
        Self {
            render: Default::default(),
            upscale: crate::player::Upscale::Off,
            upscale_algorithm: Default::default(),
            nvidia_vsr: false,
            deblock: 0,
            low_latency: true,
            catch_up_live: false,
            codec: None,
            proxy: option_env!("TWITCH_HLS_PROXY").and_then(|url| live_proxy(url).ok().flatten()),
            proxy_for_source: true,
            compressor: false,
        }
    }
}

impl HlsSettings {
    pub fn video_processing(&self) -> crate::player::VideoProcessing {
        crate::player::VideoProcessing {
            upscale: self.upscale,
            upscale_algorithm: self.upscale_algorithm,
            nvidia_vsr: self.nvidia_vsr,
            deblock: self.deblock,
        }
    }
}

pub fn live_proxy(input: &str) -> Result<Option<String>> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    let url = url::Url::parse(input).context(crate::i18n::text(
        "Введите адрес вида http://127.0.0.1:8080",
    ))?;
    anyhow::ensure!(
        url.scheme() == "http"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.port_or_known_default() != Some(0),
        "{}",
        crate::i18n::text("Нужен HTTP-адрес прокси без имени пользователя, пароля и пути")
    );
    Ok(Some(url.origin().ascii_serialization()))
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub check_updates: bool,
    pub telegram_proxy: String,
    pub language: Option<String>,
    pub engine: Engine,
    pub volume: f64,
    pub minimize: Minimize,
    pub chat_width: f32,
    pub navigation_expanded: Option<bool>,
    pub navigation_width: Option<f32>,
    pub community_emotes: bool,
    pub community_emote_use: BTreeMap<String, u32>,
    pub theater: bool,
    pub hls: HlsSettings,
    pub hls_quality: Option<SavedQuality>,
    pub web_quality: Option<SavedQuality>,
    pub(crate) recordings: RecordingHistory,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            telegram_proxy: String::new(),
            check_updates: true,
            engine: Engine::default(),
            volume: 80.,
            language: None,
            minimize: Minimize::default(),
            chat_width: DEFAULT_CHAT_WIDTH,
            navigation_expanded: None,
            navigation_width: None,
            community_emotes: true,
            community_emote_use: BTreeMap::new(),
            theater: false,
            hls: HlsSettings::default(),
            hls_quality: None,
            web_quality: None,
            recordings: RecordingHistory::default(),
        }
    }
}

impl Preferences {
    fn path() -> PathBuf {
        crate::app_data::directory().join(if crate::OFFICIAL_ONLY {
            "playback-official.json"
        } else {
            "playback.json"
        })
    }
    pub fn load() -> Self {
        Self::load_at(&Self::path())
    }
    fn load_at(path: &Path) -> Self {
        let mut prefs: Self = fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if crate::OFFICIAL_ONLY {
            prefs.engine = Engine::Web;
        }
        prefs.volume = prefs.volume.clamp(0., prefs.engine.max_volume());
        prefs
    }
    pub fn save(&self) -> Result<()> {
        self.save_at(&Self::path())
    }
    fn save_at(&self, path: &Path) -> Result<()> {
        fs::create_dir_all(
            path.parent()
                .context(crate::i18n::text("Нет папки настроек"))?,
        )?;
        let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
        fs::write(&tmp, serde_json::to_vec(self)?)?;
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(tmp);
            return Err(err).context(crate::i18n::text(
                "Не удалось сохранить настройки приложения",
            ));
        }
        Ok(())
    }
}
impl Minimize {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sound => crate::i18n::text("Оставить звук"),
            Self::Pause => crate::i18n::text("Поставить на паузу"),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_proxy_accepts_a_route_without_storing_secrets() {
        assert_eq!(live_proxy("  ").unwrap(), None);
        assert_eq!(
            live_proxy(" http://[::1]:8080/ ").unwrap().as_deref(),
            Some("http://[::1]:8080")
        );
        for invalid in [
            "http://user:pass@example.com",
            "http://example.com/path",
            "file:///etc/proxy",
            "http://example.com?token=example",
        ] {
            assert!(live_proxy(invalid).is_err());
        }
    }
    #[test]
    fn browser_preference_migrates_without_resetting_playback() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"engine":"hls","login_surface":"Browser","login_browser":"Chrome","chat_width":425}"#,
        ).unwrap();
        assert_eq!(prefs.engine, Engine::Hls);
        assert_eq!(prefs.chat_width, 425.);
        for former_surface in ["Browser", "ManagedChrome", "ManagedEdge", "Embedded"] {
            let previous: Preferences = serde_json::from_value(serde_json::json!({
                "login_surface": former_surface, "engine": "hls", "minimize": "pause"
            }))
            .unwrap();
            assert_eq!(previous.engine, Engine::Hls);
            assert!(previous.minimize == Minimize::Pause);
        }
    }
    #[test]
    fn selected_quality_survives_restart_and_auto_clears_only_one_engine() {
        let path =
            std::env::temp_dir().join(format!("desk-quality-{}.json", rand::random::<u64>()));
        fs::write(&path, r#"{"volume":42}"#).unwrap();
        let mut prefs = Preferences::load_at(&path);
        assert!(prefs.hls_quality.is_none() && prefs.web_quality.is_none());
        prefs.hls_quality = Some(SavedQuality {
            group: "proxy-1440p".into(),
            height: 0,
            name: String::new(),
        });
        prefs.web_quality = Some(SavedQuality {
            group: "720p60".into(),
            height: 0,
            name: "720p60".into(),
        });
        prefs.save_at(&path).unwrap();
        let mut loaded = Preferences::load_at(&path);
        assert_eq!(loaded.hls_quality, prefs.hls_quality);
        assert_eq!(loaded.web_quality, prefs.web_quality);
        loaded.hls_quality = None;
        loaded.save_at(&path).unwrap();
        let loaded = Preferences::load_at(&path);
        assert!(loaded.hls_quality.is_none());
        assert_eq!(loaded.web_quality, prefs.web_quality);
        assert_eq!(loaded.volume, 42.);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn recording_positions_survive_restart_and_stopped_recordings_remain_available() {
        let path =
            std::env::temp_dir().join(format!("desk-recordings-{}.json", rand::random::<u64>()));
        fs::write(&path, r#"{"volume":42}"#).unwrap();
        let mut prefs = Preferences::load_at(&path);
        assert!(prefs.recordings.active().is_none());
        let recording = |id: &str, position_ms| SavedRecording {
            channel: "streamer".into(),
            video: crate::services::Video {
                id: id.into(),
                title: "Recording".into(),
                thumbnail_url: String::new(),
                duration_secs: 3600,
                kind: "archive".into(),
                stream_id: None,
                created_at: None,
                views: None,
            },
            position_ms,
            paused: true,
        };
        let first = recording("123", 45_875);
        let second = recording("456", 905_125);
        assert!(prefs.recordings.remember(first.clone(), false));
        assert!(prefs.recordings.remember(second.clone(), true));
        assert!(!prefs.recordings.remember(second.clone(), true));
        prefs.save_at(&path).unwrap();

        let mut loaded = Preferences::load_at(&path);
        let active = loaded.recordings.active().unwrap();
        assert_eq!(active.video.id, "456");
        assert_eq!(active.channel, "streamer");
        assert!(active.paused);
        assert_eq!(active.position(3600), 905.125);
        assert_eq!(loaded.recordings.position(&first.video), 45.875);
        assert_eq!(active.position(900), 0.);
        assert!(loaded.recordings.stop());
        loaded.save_at(&path).unwrap();

        let mut loaded = Preferences::load_at(&path);
        assert!(loaded.recordings.active().is_none());
        assert_eq!(loaded.recordings.position(&second.video), 905.125);
        assert!(loaded.recordings.forget("456"));
        assert_eq!(loaded.recordings.position(&second.video), 0.);
        assert_eq!(loaded.recordings.position(&first.video), 45.875);
        assert_eq!(loaded.volume, 42.);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn previous_volume_is_loaded_for_the_next_session() {
        let path = std::env::temp_dir().join(format!("desk-volume-{}.json", rand::random::<u64>()));
        fs::write(&path, r#"{"engine":"web","theater":true}"#).unwrap();
        let mut prefs = Preferences::load_at(&path);
        assert_eq!(prefs.volume, 80.);
        assert!(prefs.theater);
        for (engine, value) in [(Engine::Web, 0.), (Engine::Web, 35.), (Engine::Hls, 180.)] {
            prefs.engine = engine;
            prefs.volume = value;
            prefs.save_at(&path).unwrap();
            let restored = Preferences::load_at(&path);
            assert_eq!(restored.volume, value.min(restored.engine.max_volume()));
        }
        prefs.engine = Engine::Web;
        prefs.save_at(&path).unwrap();
        assert_eq!(Preferences::load_at(&path).volume, 100.);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn minimize_policy_survives_relaunch() {
        let p = std::env::temp_dir().join(format!("desk-pref-{}.json", rand::random::<u64>()));
        Preferences::default().save_at(&p).unwrap();
        Preferences {
            check_updates: false,
            hls_quality: None,
            web_quality: None,
            recordings: RecordingHistory::default(),
            language: Some("es-MX".into()),
            telegram_proxy: "socks5://127.0.0.1:1080".into(),
            navigation_expanded: Some(true),
            navigation_width: Some(235.),
            community_emotes: false,
            community_emote_use: BTreeMap::from([("emote".into(), 3)]),
            minimize: Minimize::Pause,
            engine: Engine::Hls,
            volume: 187.,
            chat_width: 425.,
            theater: true,
            hls: HlsSettings {
                render: crate::player::RenderQuality::Detailed,
                upscale: crate::player::Upscale::FullHd,
                upscale_algorithm: crate::player::UpscaleAlgorithm::Fsr1,
                nvidia_vsr: false,
                deblock: 40,
                low_latency: false,
                catch_up_live: true,
                codec: Some("AV1".into()),
                proxy_for_source: true,
                proxy: Some("http://127.0.0.1:8080".into()),
                compressor: true,
            },
        }
        .save_at(&p)
        .unwrap();
        let read: Preferences = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        assert!(!read.check_updates);
        assert_eq!(read.language.as_deref(), Some("es-MX"));
        assert_eq!(read.telegram_proxy, "socks5://127.0.0.1:1080");
        assert!(serde_json::from_str::<Preferences>("{}")
            .unwrap()
            .language
            .is_none());
        assert_eq!(read.engine, Engine::Hls);
        assert_eq!(read.volume, 187.);
        assert_eq!(read.chat_width, 425.);
        assert_eq!(read.navigation_expanded, Some(true));
        assert_eq!(read.navigation_width, Some(235.));
        assert!(!read.community_emotes);
        assert_eq!(read.community_emote_use.get("emote"), Some(&3));
        assert!(read.theater);
        assert_eq!(read.hls.codec.as_deref(), Some("AV1"));
        assert_eq!(read.hls.proxy.as_deref(), Some("http://127.0.0.1:8080"));
        assert!(!read.hls.low_latency);
        assert!(read.hls.catch_up_live);
        assert!(read.hls.proxy_for_source);
        assert_eq!(read.hls.upscale, crate::player::Upscale::FullHd);
        assert_eq!(
            read.hls.upscale_algorithm,
            crate::player::UpscaleAlgorithm::Fsr1
        );
        let previous: HlsSettings =
            serde_json::from_str(r#"{"upscale":"FullHd","nvidia_vsr":true}"#).unwrap();
        assert_eq!(
            previous.upscale_algorithm,
            crate::player::UpscaleAlgorithm::Standard
        );
        assert!(previous.nvidia_vsr);
        assert!(!previous.catch_up_live);
        assert_eq!(read.hls.deblock, 40);
        assert!(read.hls.compressor);
        assert_eq!(
            serde_json::from_str::<Preferences>(r#"{"engine":"hls"}"#)
                .unwrap()
                .chat_width,
            DEFAULT_CHAT_WIDTH
        );
        assert_eq!(
            serde_json::from_str::<Preferences>(r#"{"minimize":"sound"}"#)
                .unwrap()
                .engine,
            Engine::Web
        );
        assert!(read.minimize == Minimize::Pause);
        fs::remove_file(p).unwrap();
    }
}
