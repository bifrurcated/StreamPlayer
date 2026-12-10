use anyhow::{ensure, Result};
use std::ptr::{null, null_mut};
use url::Url;
use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

/// Viewer destinations built from validated Twitch identifiers.
#[derive(Clone)]
pub(crate) struct TwitchPage(Url);

impl TwitchPage {
    pub fn inventory() -> Self {
        Self(Url::parse("https://www.twitch.tv/drops/inventory").unwrap())
    }

    pub fn notifications() -> Self {
        Self(Url::parse("https://www.twitch.tv/settings/notifications").unwrap())
    }

    pub fn bits() -> Self {
        Self(Url::parse("https://www.twitch.tv/bits").unwrap())
    }

    pub fn channel(login: &str) -> Result<Self> {
        ensure!(
            !login.is_empty()
                && login.len() <= 25
                && login
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "{}",
            crate::i18n::text("Некорректное имя канала Twitch")
        );
        Ok(Self(Url::parse(&format!(
            "https://www.twitch.tv/{}",
            login.to_ascii_lowercase()
        ))?))
    }

    pub fn about(login: &str) -> Result<Self> {
        let mut channel = Self::channel(login)?;
        channel
            .0
            .path_segments_mut()
            .expect("Twitch channel URL")
            .push("about");
        Ok(channel)
    }

    pub fn chat(login: &str) -> Result<Self> {
        let channel = Self::channel(login)?;
        Ok(Self(Url::parse(&format!(
            "https://www.twitch.tv/popout{}/chat",
            channel.0.path()
        ))?))
    }

    pub fn subscriptions(login: &str) -> Result<Self> {
        let channel = Self::channel(login)?;
        Ok(Self(Url::parse(&format!(
            "https://www.twitch.tv/subs{}",
            channel.0.path()
        ))?))
    }

    pub fn video(id: &str, seconds: f64) -> Result<Self> {
        ensure!(
            !id.is_empty() && id.len() <= 20 && id.bytes().all(|c| c.is_ascii_digit()),
            "{}",
            crate::i18n::text("Некорректный ID записи Twitch")
        );
        ensure!(
            seconds.is_finite() && seconds >= 0.,
            "{}",
            crate::i18n::text("Некорректная позиция записи")
        );
        let mut url = Url::parse(&format!("https://www.twitch.tv/videos/{id}"))?;
        let seconds = seconds as u64;
        if seconds > 0 {
            url.query_pairs_mut().append_pair(
                "t",
                &format!("{}h{}m{}s", seconds / 3600, seconds / 60 % 60, seconds % 60),
            );
        }
        Ok(Self(url))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

pub(crate) fn is_web_link(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

pub(crate) fn open_web_link(url: &Url) -> Result<()> {
    ensure!(
        is_web_link(url),
        "{}",
        crate::i18n::text("Недопустимый адрес сайта")
    );
    let wide: Vec<u16> = url.as_str().encode_utf16().chain([0]).collect();
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::core::w!("open"),
            wide.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    ensure!(
        result > 32,
        "{}",
        crate::i18n::format(
            "Не удалось открыть браузер по умолчанию ({0})",
            &[(result).to_string()]
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn browser_links_allow_only_http_and_https_without_credentials() {
        use super::{is_web_link, Url};
        for address in ["http://example.org/post", "https://t.me/example/24"] {
            assert!(is_web_link(&Url::parse(address).unwrap()));
        }
        for address in [
            "file:///C:/",
            "javascript:void(0)",
            "tg://resolve?domain=example",
            "https://user:password@example.org/",
        ] {
            assert!(!is_web_link(&Url::parse(address).unwrap()));
        }
    }

    #[test]
    fn twitch_viewer_destinations_keep_the_official_origin_and_playback_time() {
        use super::TwitchPage;
        assert_eq!(
            TwitchPage::inventory().as_str(),
            "https://www.twitch.tv/drops/inventory"
        );
        assert_eq!(
            TwitchPage::channel("Grimmi").unwrap().as_str(),
            "https://www.twitch.tv/grimmi"
        );
        assert_eq!(
            TwitchPage::chat("Grimmi").unwrap().as_str(),
            "https://www.twitch.tv/popout/grimmi/chat"
        );
        assert_eq!(
            TwitchPage::video("123", 3665.9).unwrap().as_str(),
            "https://www.twitch.tv/videos/123?t=1h1m5s"
        );
        for invalid in ["", "../login", "x/y", "x?token=1", "evil.org"] {
            assert!(TwitchPage::channel(invalid).is_err());
            assert!(TwitchPage::about(invalid).is_err());
            assert!(TwitchPage::subscriptions(invalid).is_err());
        }
        assert!(TwitchPage::video("123", f64::NAN).is_err());
        assert_eq!(
            TwitchPage::about("Grimmi").unwrap().as_str(),
            "https://www.twitch.tv/grimmi/about"
        );
        assert_eq!(
            TwitchPage::subscriptions("Krabick").unwrap().as_str(),
            "https://www.twitch.tv/subs/krabick"
        );
    }
}
