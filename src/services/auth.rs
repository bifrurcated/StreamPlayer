use super::{now_secs, Services};
use crate::edge_login::EdgeProfile;
use anyhow::{anyhow, bail, ensure, Context, Result};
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

pub(crate) const REDIRECT: &str = "http://localhost:17563/oauth/callback";
const TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
const SCOPES: [&str; 2] = ["user:read:chat", "user:write:chat"];
const DISCOVERY_SCOPES: [&str; 2] = ["user:read:follows", "user:read:emotes"];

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
}

impl Session {
    fn linked_web_profile(&self) -> Option<AccountProfile> {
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

pub(crate) struct WebAuthorization {
    pub url: Url,
    state: String,
    result: std::sync::mpsc::Sender<Result<String>>,
}

impl WebAuthorization {
    /// Consume the registered loopback redirect inside the account view.
    pub fn handle_redirect(&self, uri: &str) -> bool {
        let Some((base, query)) = uri.split_once('?') else {
            return false;
        };
        if base != REDIRECT || query.contains('#') {
            return false;
        }
        if let Some(result) = callback_result(&format!("/oauth/callback?{query}"), &self.state) {
            let _ = self.result.send(result);
        }
        true
    }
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

    pub fn sign_in(
        &self,
        client_id: &str,
        profile: AccountProfile,
        cancel: &AtomicBool,
        show: impl FnOnce(WebAuthorization) -> Result<()>,
    ) -> Result<String> {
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
            ("scope", &[SCOPES, DISCOVERY_SCOPES].concat().join(" ")),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        let (tx, rx) = std::sync::mpsc::channel();
        show(WebAuthorization {
            url,
            state,
            result: tx,
        })?;
        let start = Instant::now();
        let code = loop {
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
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => break result?,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => bail!("{}", crate::i18n::text("Окно входа закрыто")),
            }
        };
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
        self.complete_login(client_id, grant, profile, cancel)
    }

    fn complete_login(
        &self,
        client_id: &str,
        grant: Grant,
        profile: AccountProfile,
        cancel: &AtomicBool,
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
            crate::i18n::text("Twitch не предоставил разрешения для чата")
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
                "{}", crate::i18n::format("Выбран другой аккаунт Twitch. Выберите аккаунт {0} или сначала выйдите из него в Stream Player.", &[(previous.login).to_string()])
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
            web_profile: Some(profile),
            viewer_location: None,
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
        let valid = identity.as_ref().filter(|i| {
            i.user_id == session.user_id
                && i.client_id == session.client_id
                && SCOPES.iter().all(|s| i.scopes.iter().any(|x| x == s))
        });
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
        let mut lock = self.lock_session();
        let session = lock
            .as_mut()
            .context(crate::i18n::text("Войдите в аккаунт Twitch"))?;
        if session.access != previous {
            return Ok(session.clone());
        }
        let response = self
            .http
            .post(TOKEN_URL)
            .form(&[
                ("client_id", session.client_id.as_str()),
                ("grant_type", "refresh_token"),
                ("refresh_token", session.refresh.as_str()),
            ])
            .send()?;
        if matches!(
            response.status(),
            StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED
        ) {
            remove_session(&self.session_file)?;
            *lock = None;
            bail!(
                "{}",
                crate::i18n::text("Сеанс Twitch завершён. Войдите снова")
            );
        }
        let grant: Grant = response.error_for_status()?.json()?;
        session.access = grant.access_token;
        if let Some(refresh) = grant.refresh_token {
            session.refresh = refresh;
        }
        session.expires_at = now_secs().saturating_add(grant.expires_in);
        write_session(&self.session_file, session)?;
        Ok(session.clone())
    }
}

pub(super) fn nonce() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn callback_result(target: &str, state: &str) -> Option<Result<String>> {
    let (path, query) = target.split_once('?')?;
    if path != Url::parse(REDIRECT).ok()?.path() {
        return None;
    }
    let find = |key| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    if find("state").as_deref() != Some(state) {
        return None;
    }
    Some(if let Some(error) = find("error") {
        Err(anyhow!(
            "{}",
            crate::i18n::format("Вход отклонён Twitch. {0}", &[(error).to_string()])
        ))
    } else {
        find("code")
            .filter(|c| !c.is_empty())
            .context(crate::i18n::text("Twitch не передал код авторизации"))
    })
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
    }
    use super::*;
    #[test]
    fn embedded_redirect_requires_registered_address_and_current_state() {
        let (result, rx) = std::sync::mpsc::channel();
        let auth = WebAuthorization {
            url: Url::parse("https://id.twitch.tv/oauth2/authorize").unwrap(),
            state: "current".into(),
            result,
        };
        for base in [
            "https://localhost:17563/oauth/callback",
            "http://localhost:17563/oauth/callback/extra",
            "http://localhost:17564/oauth/callback",
            "http://localhost:17563@elsewhere.invalid/oauth/callback",
        ] {
            assert!(!auth.handle_redirect(&format!("{base}?state=current&code=example")));
        }
        assert!(auth.handle_redirect(&format!("{REDIRECT}?state=stale&code=old")));
        assert!(rx.try_recv().is_err());
        assert!(auth.handle_redirect(&format!("{REDIRECT}?state=current&code=valid")));
        assert_eq!(rx.try_recv().unwrap().unwrap(), "valid");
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
    fn callback_rejects_mismatches_and_handles_denial() {
        assert!(callback_result("/oauth/callback?state=n&code=bad", "expected").is_none());
        assert!(callback_result("/oauth/callback?code=bad", "expected").is_none());
        assert!(callback_result("/callback?state=expected&code=old", "expected").is_none());
        assert!(callback_result("/favicon.ico", "expected").is_none());
        assert!(callback_result(
            "/oauth/callback?state=expected&error=access_denied",
            "expected"
        )
        .unwrap()
        .is_err());
        assert_eq!(
            callback_result("/oauth/callback?state=expected&code=a%2Bb", "expected")
                .unwrap()
                .unwrap(),
            "a+b"
        );
        assert_eq!(nonce().len(), 43);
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
