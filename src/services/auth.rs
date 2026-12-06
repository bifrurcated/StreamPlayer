use super::{now_secs, Services};
use crate::edge_login::EdgeProfile;
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::MutexGuard;
use std::time::{Duration, Instant};
use url::Url;

mod webview_login;

pub(crate) const REDIRECT: &str = "http://localhost:17563/oauth/callback";
const TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
const SCOPES: [&str; 2] = ["user:read:follows", "user:read:emotes"];

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum AccountProfile {
    A,
    B,
    Edge(EdgeProfile),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum ViewerLocation {
    External(Option<String>),
    Managed(AccountProfile),
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Session {
    pub client_id: String,
    pub access: String,
    refresh: String,
    expires_at: u64,
    pub user_id: String,
    pub login: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub web_profile: Option<AccountProfile>,
    #[serde(default)]
    viewer_location: Option<ViewerLocation>,
    #[serde(default)]
    pub browser_login: bool,
}

impl Session {
    fn linked_web_profile(&self) -> Option<AccountProfile> {
        if self.browser_login {
            // Older builds stored an API-only login in a WebView2 profile.
            return None;
        }
        self.web_profile.or_else(|| match &self.viewer_location {
            Some(ViewerLocation::Managed(profile)) => Some(*profile),
            _ => None,
        })
    }
}

#[derive(Deserialize)]
struct Grant {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

#[derive(Deserialize)]
struct Identity {
    client_id: String,
    user_id: String,
    login: String,
    scopes: Vec<String>,
}

impl Services {
    fn lock_session(&self) -> MutexGuard<'_, Option<Session>> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn saved_login(&self) -> Option<String> {
        self.lock_session().as_ref().map(|x| x.login.clone())
    }
    pub fn can_read_follows(&self) -> bool {
        self.lock_session()
            .as_ref()
            .is_some_and(|s| s.scopes.iter().any(|v| v == "user:read:follows"))
    }

    pub fn saved_client_id(&self) -> Option<String> {
        self.lock_session().as_ref().map(|x| x.client_id.clone())
    }

    pub fn web_profile(&self) -> Option<AccountProfile> {
        self.lock_session()
            .as_ref()
            .and_then(Session::linked_web_profile)
    }

    pub fn obsolete_web_profile(&self) -> Option<AccountProfile> {
        let lock = self.lock_session();
        lock.as_ref()
            .filter(|session| session.browser_login)
            .and_then(|session| session.web_profile)
    }

    pub fn forget_obsolete_web_profile(&self, profile: AccountProfile) -> Result<()> {
        let mut lock = self.lock_session();
        if let Some(session) = lock
            .as_mut()
            .filter(|s| s.browser_login && s.web_profile == Some(profile))
        {
            let mut updated = session.clone();
            updated.web_profile = None;
            write_session(&self.session_file, &updated)?;
            *session = updated;
        }
        Ok(())
    }

    pub fn sign_in(&self, client_id: &str, cancel: &AtomicBool, owner: isize) -> Result<String> {
        let client_id = client_id.trim();
        ensure!(
            !client_id.is_empty()
                && client_id.len() <= 128
                && client_id.bytes().all(|b| b.is_ascii_alphanumeric()),
            "{}",
            crate::i18n::text("Введите Client ID публичного приложения Twitch")
        );
        let state = nonce();
        let verifier = nonce();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = Url::parse("https://id.twitch.tv/oauth2/authorize")?;
        url.query_pairs_mut().extend_pairs([
            ("client_id", client_id),
            ("redirect_uri", REDIRECT),
            ("response_type", "code"),
            ("scope", &SCOPES.join(" ")),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        let profile = EdgeProfile::create()?;
        let result = (|| {
            let code = webview_login::authorize(url, state, cancel, profile, owner)?;
            ensure!(
                !cancel.load(Ordering::Acquire),
                "{}",
                crate::i18n::text("Вход отменён")
            );
            let grant: Grant = self
                .http
                .post(TOKEN_URL)
                .form(&[
                    ("client_id", client_id),
                    ("grant_type", "authorization_code"),
                    ("code", &code),
                    ("code_verifier", &verifier),
                    ("redirect_uri", REDIRECT),
                ])
                .send()?
                .error_for_status()?
                .json()?;
            self.complete_login(client_id, grant, cancel, profile)
        })();
        if result.is_err() {
            let _ = profile.retire();
        }
        result
    }

    fn complete_login(
        &self,
        client_id: &str,
        grant: Grant,
        cancel: &AtomicBool,
        profile: EdgeProfile,
    ) -> Result<String> {
        let identity = self
            .identity(&grant.access_token)?
            .context(crate::i18n::text("Twitch отклонил авторизацию"))?;
        ensure!(
            !identity.user_id.is_empty()
                && !identity.login.is_empty()
                && identity.client_id == client_id
                && SCOPES
                    .iter()
                    .all(|p| identity.scopes.iter().any(|s| s == p)),
            "{}",
            crate::i18n::text("Twitch отклонил авторизацию")
        );
        let mut lock = self.lock_session();
        ensure!(
            !cancel.load(Ordering::Acquire),
            "{}",
            crate::i18n::text("Вход отменён")
        );
        if let Some(previous) = lock.as_ref() {
            ensure!(
                previous.user_id == identity.user_id,
                "{}", crate::i18n::format("Выбран другой аккаунт Twitch. Выберите аккаунт {0} или сначала выйдите из него в Stream Player.", &[previous.login.clone()])
            );
        }
        let session = Session {
            client_id: client_id.to_owned(),
            access: grant.access_token,
            refresh: grant
                .refresh_token
                .context(crate::i18n::text("Twitch не передал refresh token"))?,
            expires_at: now_secs().saturating_add(grant.expires_in),
            user_id: identity.user_id,
            login: identity.login,
            scopes: identity.scopes,
            web_profile: Some(AccountProfile::Edge(profile)),
            viewer_location: None,
            browser_login: false,
        };
        write_session(&self.session_file, &session)?;
        let login = session.login.clone();
        *lock = Some(session);
        self.restore_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        Ok(login)
    }

    pub fn sign_out(&self) -> Result<()> {
        let old = {
            let mut lock = self.lock_session();
            remove_session(&self.session_file)?;
            lock.take()
        };
        if let Some(old) = old {
            self.http
                .post("https://id.twitch.tv/oauth2/revoke")
                .form(&[("client_id", old.client_id), ("token", old.access)])
                .send()?
                .error_for_status()?;
        }
        Ok(())
    }

    fn identity(&self, access: &str) -> Result<Option<Identity>> {
        let response = self
            .http
            .get("https://id.twitch.tv/oauth2/validate")
            .bearer_auth(access)
            .send()?;
        if response.status() == StatusCode::UNAUTHORIZED {
            return Ok(None);
        }
        Ok(Some(response.error_for_status()?.json()?))
    }

    pub fn validate(&self) -> Result<Option<String>> {
        if let Some(error) = self
            .restore_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            bail!("{error}");
        }
        let previous = self.lock_session().clone();
        let Some(mut session) = previous else {
            return Ok(None);
        };
        let near_expiry = session.expires_at <= now_secs() + 60;
        if near_expiry {
            session = self.refresh_if_current(&session.access)?;
        }
        let mut identity = self.identity(&session.access)?;
        if identity.is_none() && !near_expiry {
            session = self.refresh_if_current(&session.access)?;
            identity = self.identity(&session.access)?;
        }
        let valid = identity
            .as_ref()
            .filter(|i| i.user_id == session.user_id && i.client_id == session.client_id);
        let mut lock = self.lock_session();
        if let Some(current) = lock.as_mut().filter(|s| s.access == session.access) {
            if let Some(i) = valid {
                if current.scopes != i.scopes {
                    current.scopes = i.scopes.clone();
                    write_session(&self.session_file, current)?;
                }
            } else {
                remove_session(&self.session_file)?;
                *lock = None;
            }
        }
        Ok(lock.as_ref().map(|s| s.login.clone()))
    }

    pub(super) fn credentials(&self) -> Result<Session> {
        let session = self
            .lock_session()
            .clone()
            .context(crate::i18n::text("Войдите в аккаунт Twitch"))?;
        if session.expires_at <= now_secs() + 60 {
            return self.refresh_if_current(&session.access);
        }
        Ok(session)
    }

    // Twitch can rotate a refresh token. Only one worker may exchange it at a time.
    pub(super) fn refresh_if_current(&self, previous: &str) -> Result<Session> {
        self.refresh_at(previous, TOKEN_URL)
    }

    fn refresh_at(&self, previous: &str, endpoint: &str) -> Result<Session> {
        // Serialize token exchanges without blocking the window's account reads.
        let _exchange = self.refresh_lock.lock().unwrap_or_else(|p| p.into_inner());
        let snapshot = self
            .lock_session()
            .clone()
            .context(crate::i18n::text("Войдите в аккаунт Twitch"))?;
        if snapshot.access != previous {
            return Ok(snapshot);
        }
        let response = self
            .http
            .post(endpoint)
            .form(&[
                ("client_id", snapshot.client_id.as_str()),
                ("grant_type", "refresh_token"),
                ("refresh_token", snapshot.refresh.as_str()),
            ])
            .send()?;
        let grant: Option<Grant> = if matches!(
            response.status(),
            StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED
        ) {
            None
        } else {
            Some(response.error_for_status()?.json()?)
        };

        let mut lock = self.lock_session();
        let session = lock
            .as_mut()
            .filter(|s| s.user_id == snapshot.user_id)
            .context(crate::i18n::text("Войдите в аккаунт Twitch"))?;
        if session.access != previous {
            return Ok(session.clone());
        }
        let Some(grant) = grant else {
            remove_session(&self.session_file)?;
            *lock = None;
            bail!(
                "{}",
                crate::i18n::text("Сеанс Twitch завершён. Войдите снова")
            );
        };
        session.access = grant.access_token;
        if let Some(refresh) = grant.refresh_token {
            session.refresh = refresh;
        }
        session.expires_at = now_secs().saturating_add(grant.expires_in);
        write_session(&self.session_file, session)?;
        Ok(session.clone())
    }
}

fn check_wait(cancel: &AtomicBool, start: Instant) -> Result<()> {
    ensure!(
        !cancel.load(Ordering::Acquire),
        "{}",
        crate::i18n::text("Вход отменён")
    );
    ensure!(
        start.elapsed() < Duration::from_secs(300),
        "{}",
        crate::i18n::text("Время ожидания входа истекло")
    );
    Ok(())
}

pub(super) fn nonce() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn read_session(path: &Path) -> Result<Option<Session>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&protect(&bytes, false)?)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn write_session(path: &Path, session: &Session) -> Result<()> {
    let encrypted = protect(&serde_json::to_vec(session)?, true)?;
    fs::create_dir_all(
        path.parent()
            .context(crate::i18n::text("Нет каталога настроек"))?,
    )?;
    let pending = path.with_extension(format!("{}.tmp", nonce()));
    fs::write(&pending, encrypted)?;
    if let Err(e) = fs::rename(&pending, path) {
        let _ = fs::remove_file(pending);
        return Err(e.into());
    }
    Ok(())
}

fn remove_session(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => Ok(other?),
    }
}

#[cfg(windows)]
fn protect(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr() as *mut _,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

#[cfg(not(windows))]
fn protect(_: &[u8], _: bool) -> Result<Vec<u8>> {
    bail!(
        "{}",
        crate::i18n::text("Хранилище аккаунта требует Windows")
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn existing_sessions_keep_their_saved_player_profile() {
        let mut session: Session = serde_json::from_value(serde_json::json!({
            "access":"fixture", "refresh":"r", "client_id":"app", "expires_at":1,
            "user_id":"42", "login":"tester", "viewer_location":{"External":"Chrome"}
        }))
        .unwrap();
        assert_eq!(session.linked_web_profile(), None);
        session.viewer_location = Some(ViewerLocation::Managed(AccountProfile::A));
        assert_eq!(session.linked_web_profile(), Some(AccountProfile::A));
        session.web_profile = Some(AccountProfile::B);
        assert_eq!(session.linked_web_profile(), Some(AccountProfile::B));
        session.browser_login = true;
        assert_eq!(session.linked_web_profile(), None);
    }
    use super::*;
    #[test]
    fn stalled_refresh_leaves_the_ui_responsive_and_preserves_a_replaced_session() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            sync::mpsc,
            thread,
        };

        let service = Services::for_test();
        let session: Session = serde_json::from_value(serde_json::json!({
            "access":"old", "refresh":"r", "client_id":"app", "expires_at":1,
            "user_id":"42", "login":"tester", "scopes":["user:read:follows"]
        }))
        .unwrap();
        *service.lock_session() = Some(session);
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let (received, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            assert!(BufReader::new(&socket)
                .lines()
                .next()
                .unwrap()
                .unwrap()
                .starts_with("POST /token "));
            received.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(4)).unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });
        let worker = service.clone();
        let refresh = thread::spawn(move || worker.refresh_at("old", &url));
        waiting.recv_timeout(Duration::from_secs(4)).unwrap();
        assert!(
            service.session.try_lock().is_ok(),
            "window would block while Twitch responds"
        );
        assert!(service.can_read_follows());
        service.lock_session().as_mut().unwrap().access = "replacement".into();
        release.send(()).unwrap();
        assert_eq!(refresh.join().unwrap().unwrap().access, "replacement");
        server.join().unwrap();
    }
    #[test]
    fn legacy_login_uses_guest_video_until_activation() {
        let old = serde_json::json!({"access":"a","refresh":"r","client_id":"c","expires_at":1,"login":"name","user_id":"1"});
        assert_eq!(
            serde_json::from_value::<Session>(old).unwrap().web_profile,
            None
        );
    }
    #[test]
    fn account_store_is_encrypted_and_can_rotate() {
        let path = std::env::temp_dir().join(format!("mpv-account-{}.dpapi", nonce()));
        let mut s = Session {
            client_id: "client".into(),
            access: "secret-login-value".into(),
            refresh: "r".into(),
            expires_at: 1,
            user_id: "1".into(),
            login: "test".into(),
            scopes: vec![],
            web_profile: Some(AccountProfile::A),
            viewer_location: None,
            browser_login: false,
        };
        write_session(&path, &s).unwrap();
        assert_eq!(
            read_session(&path).unwrap().unwrap().web_profile,
            Some(AccountProfile::A)
        );
        assert!(!fs::read(&path)
            .unwrap()
            .windows(s.access.len())
            .any(|v| v == s.access.as_bytes()));
        s.access = "rotated".into();
        write_session(&path, &s).unwrap();
        assert_eq!(read_session(&path).unwrap().unwrap().access, "rotated");
        remove_session(&path).unwrap();
    }
}
