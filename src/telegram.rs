use url::Url;
mod bridges;
pub(crate) mod proxy;
pub(crate) mod reader;
pub(crate) mod web_proxy;

// Only thumbnails of public Telegram assets may pass through the local image cache.
pub(crate) fn thumbnail_url(address: &str) -> bool {
    let Ok(url) = Url::parse(address) else {
        return false;
    };
    if url.origin().ascii_serialization() != "https://wsrv.nl"
        || url.path() != "/"
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let mut fields = url.query_pairs();
    if !fields
        .next()
        .is_some_and(|(k, v)| k == "w" && matches!(v.as_ref(), "48" | "640"))
        || !fields
            .next()
            .is_some_and(|(k, v)| k == "output" && v == "webp")
    {
        return false;
    }
    let Some((key, value)) = fields.next() else {
        return false;
    };
    if key != "url" || fields.next().is_some() {
        return false;
    }
    let Ok(src) = Url::parse(&value) else {
        return false;
    };
    if src.scheme() != "https"
        || !src.username().is_empty()
        || src.password().is_some()
        || src.port().is_some()
    {
        return false;
    }
    let host = src.host_str().unwrap_or("");
    match host {
        "t.me" => src
            .path()
            .strip_prefix("/i/emoji/")
            .and_then(|p| p.strip_suffix(".webp"))
            .is_some_and(|n| n.parse::<u64>().is_ok()),
        "telegram.org" => src.path().starts_with("/img/emoji/"),
        host => [
            ".telegram.org",
            ".telesco.pe",
            ".cdn-telegram.org",
            ".telegram-cdn.org",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TelegramChannel(String);

impl TelegramChannel {
    pub fn from_link(url: &Url) -> Option<Self> {
        if !matches!(url.scheme(), "https" | "http")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let host = url.host_str()?;
        let host = host.strip_prefix("www.").unwrap_or(host);
        let mut path = url
            .path()
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty());
        let name = match host {
            "t.me" | "telegram.me" | "telegram.dog" => match path.next()? {
                "s" => path.next()?,
                name => name,
            },
            host => host.strip_suffix(".t.me")?,
        };
        // A public message or forum topic link refers to the same community.
        if !path.enumerate().all(|(index, id)| {
            index < 2
                && id.bytes().all(|c| c.is_ascii_digit())
                && id.parse::<u32>().is_ok_and(|n| n > 0)
        }) {
            return None;
        }
        let name = name.to_ascii_lowercase();
        if !(2..=32).contains(&name.len())
            || !name.as_bytes()[0].is_ascii_alphabetic()
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            || matches!(
                name.as_str(),
                "addemoji"
                    | "addlist"
                    | "addstickers"
                    | "addstyle"
                    | "addtheme"
                    | "auction"
                    | "auth"
                    | "boost"
                    | "call"
                    | "confirmphone"
                    | "contact"
                    | "giftcode"
                    | "invoice"
                    | "joinchat"
                    | "login"
                    | "nft"
                    | "proxy"
                    | "setlanguage"
                    | "share"
                    | "socks"
                    | "web"
                    | "www"
                    | "iv"
                    | "loginurl"
                    | "msg"
                    | "msg_url"
                    | "passport"
                    | "bg"
                    | "addchatuser"
                    | "resolve"
                    | "settings"
            )
            || url.query_pairs().any(|(key, _)| {
                matches!(
                    key.as_ref(),
                    "start" | "startgroup" | "startchannel" | "startapp" | "game" | "attach"
                )
            })
        {
            return None;
        }
        Some(Self(name))
    }

    pub fn username(&self) -> &str {
        &self.0
    }

    pub fn reader_html(&self, start_cursor: u32) -> String {
        use crate::i18n::text;
        let settings = serde_json::json!({
            "channel": self.username(),
            "startCursor": start_cursor,
            "lang": crate::i18n::active().code,
            "more": text("Показать ещё"), "retry": text("Повторить"),
            "loading": text("Загружаем…"), "picture": text("Изображение"),
            "search": text("Найти посты"), "clearSearch": text("Очистить поиск"),
            "noResults": text("Посты не найдены."),
            "unavailable": text("Публичная история недоступна. Откройте Telegram Web."),
            "failed": crate::i18n::format("Не удалось загрузить {0}", &["Telegram".to_owned()]),
        })
        .to_string()
        .replace('<', "\\u003c");
        include_str!("../assets/telegram-reader.html").replace("__READER_SETTINGS__", &settings)
    }

    pub fn page(&self, web_client: bool) -> Url {
        let address = if web_client {
            format!("https://web.telegram.org/k/#@{}", self.0)
        } else {
            format!("https://t.me/s/{}", self.0)
        };
        Url::parse(&address).expect("validated Telegram username")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_thumbnails_accept_only_telegram_images() {
        let thumbnail = |source: &str| {
            let mut url = Url::parse("https://wsrv.nl/").unwrap();
            url.query_pairs_mut()
                .extend_pairs([("w", "48"), ("output", "webp"), ("url", source)]);
            url.to_string()
        };
        assert!(thumbnail_url(&thumbnail(
            "https://t.me/i/emoji/5354884805685184512.webp"
        )));
        assert!(thumbnail_url(&thumbnail(
            "https://cdn4.telesco.pe/file/photo.jpg"
        )));
        for url in [
            "https://t.me/example/1",
            "https://t.me/i/emoji/no.webp",
            "https://cdn4.telesco.pe.example.com/image",
            "http://telegram.org/img/emoji/40/123.png",
            "https://127.0.0.1/private",
        ] {
            assert!(!thumbnail_url(&thumbnail(url)));
        }
    }

    #[test]
    fn public_links_resolve_to_one_history() {
        for link in [
            "http://www.telegram.me/Example/",
            "https://t.me/Example/15?single",
            "https://t.me/example/10/12",
            "https://t.me/s/EXAMPLE?before=45",
            "https://example.t.me/",
        ] {
            let channel = TelegramChannel::from_link(&Url::parse(link).unwrap()).unwrap();
            assert_eq!(channel.page(false).as_str(), "https://t.me/s/example");
            assert_eq!(
                channel.page(true).as_str(),
                "https://web.telegram.org/k/#@example"
            );
        }
    }

    #[test]
    fn invites_actions_and_unrelated_hosts_are_not_histories() {
        for link in [
            "https://t.me/",
            "https://t.me/+invite",
            "https://t.me/joinchat/Abcd",
            "https://t.me/c/12345/1",
            "https://t.me/share/url?url=https://t.me/example",
            "https://t.me/boost/12345",
            "https://t.me/proxy?server=example.org",
            "https://t.me/example?start=hello",
            "https://t.me/12345",
            "https://t.me/example/app",
            "https://t.me/example/1/2/3",
            "https://t.me:8443/example",
            "https://t.me.evil.example/example",
            "https://name@t.me/example",
            "https://t.me/%2fexample",
            "https://bad.name.t.me/",
            "ftp://t.me/example",
        ] {
            assert!(
                TelegramChannel::from_link(&Url::parse(link).unwrap()).is_none(),
                "{link}"
            );
        }
    }
}
