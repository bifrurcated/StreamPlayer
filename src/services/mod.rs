//! Account-bound Twitch APIs and public 7TV assets. All network methods are blocking
//! and are intended for background workers.
mod about;
mod auth;
// Used only for public web catalog and archived chat, independently of video playback.
const PLAYER_CLIENT: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
mod catalog;
pub(crate) mod discovery;
mod replay;
pub(crate) use replay::ReplayPage;
mod storyboard;
pub(crate) use storyboard::Storyboard;
mod chat;
mod emotes;

pub(crate) use about::{web_url, ChannelPanels, InfoPanel, ProfileLink};
pub(crate) use auth::{AccountProfile, REDIRECT};
pub use catalog::{BroadcasterRole, Channel, ChannelWeek, Clip, ClipPage, Video, VideoPage};
pub use chat::ChatMessage;
pub use emotes::{Emote, EmoteSet};

use anyhow::{Context, Result};
use reqwest::blocking::{Client, Response};
use reqwest::{Method, StatusCode};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct Services {
    http: Client,
    artwork_http: Client,
    seven_channel_route: Arc<Mutex<Option<(Instant, Client)>>>,
    session: Arc<Mutex<Option<auth::Session>>>,
    session_file: PathBuf,
    refresh_lock: Arc<Mutex<()>>,
    restore_error: Arc<Mutex<Option<String>>>,
    helix_root: Arc<str>,
}

impl Services {
    fn use_helix(&self) -> bool {
        crate::OFFICIAL_ONLY || self.saved_login().is_some()
    }

    pub fn new() -> Result<Self> {
        let folder = crate::app_data::directory();
        let session_file = folder.join("account.dpapi");
        let (session, restore_error) = match auth::read_session(&session_file) {
            Ok(session) => (session, None),
            Err(e) => (
                None,
                Some(crate::i18n::format(
                    "Не удалось восстановить сеанс Twitch. Войдите снова. {0}",
                    &[e.to_string()],
                )),
            ),
        };
        Self::with_session(session_file, session, restore_error)
    }

    #[cfg(test)]
    pub(super) fn for_test() -> Self {
        let path = std::env::temp_dir().join(format!(
            "stream-player-test-{}.dpapi",
            rand::random::<u64>()
        ));
        Self::with_session(path, None, None).unwrap()
    }

    fn with_session(
        session_file: PathBuf,
        session: Option<auth::Session>,
        restore_error: Option<String>,
    ) -> Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(15))
            .user_agent("StreamPlayer/1.0")
            .build()?;
        let artwork_http = Client::builder()
            .http1_only()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(20))
            .user_agent("StreamPlayer/1.0")
            .build()?;
        Ok(Self {
            http,
            artwork_http,
            seven_channel_route: Arc::default(),
            session: Arc::new(Mutex::new(session)),
            refresh_lock: Arc::default(),
            session_file,
            restore_error: Arc::new(Mutex::new(restore_error)),
            helix_root: "https://api.twitch.tv/helix".into(),
        })
    }

    fn helix(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value> {
        for attempt in 0..2 {
            let session = self.credentials()?;
            let send = || {
                let mut request = self
                    .http
                    .request(method.clone(), format!("{}/{path}", self.helix_root))
                    .header("Client-Id", &session.client_id)
                    .bearer_auth(&session.access)
                    .query(query);
                if let Some(body) = body {
                    request = request.json(body);
                }
                request
                    .send()
                    .context(crate::i18n::text("Нет связи с Twitch"))
            };
            let response = if method == Method::GET {
                crate::network_retry::read(send)
            } else {
                send()
            }?;
            if response.status() == StatusCode::UNAUTHORIZED && attempt == 0 {
                self.refresh_if_current(&session.access)?;
                continue;
            }
            return response_json(response);
        }
        unreachable!()
    }
}

#[derive(Debug)]
struct ApiFailure(StatusCode, String);

impl std::fmt::Display for ApiFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            crate::i18n::format(
                "Сервис вернул HTTP {0}. {1}",
                &[(self.0).to_string(), (self.1).to_string()]
            )
        )
    }
}

impl std::error::Error for ApiFailure {}

fn response_json(response: Response) -> Result<Value> {
    let status = response.status();
    let value: Value = response
        .json()
        .context(crate::i18n::text("Сервис вернул нечитаемый ответ"))?;
    if !status.is_success() {
        let detail = value["message"]
            .as_str()
            .or_else(|| value["error"].as_str())
            .unwrap_or("");
        return Err(ApiFailure(status, detail.to_owned()).into());
    }
    Ok(value)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(all(test, feature = "official-only"))]
#[test]
fn official_build_requires_a_session_for_catalog_and_blocks_discovery_graphql() {
    let services = Services::for_test();
    assert!(services.use_helix());
    let guest_error = services.featured(None).unwrap_err();
    assert_eq!(
        guest_error.to_string(),
        crate::i18n::text("Войдите в аккаунт Twitch")
    );
    let error = services.discovery_query("", Value::Null).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Internal Twitch API disabled in this build"
    );
}
