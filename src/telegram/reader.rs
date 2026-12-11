mod cache;

use self::cache::{PageCache, PAGE_LIMIT};
use super::TelegramChannel;
use anyhow::{bail, ensure, Result};
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    sync::{mpsc, Mutex},
    time::Duration,
};
use url::Url;

#[derive(Clone, Copy, PartialEq)]
enum Provider {
    Telegram,
    Hexlet,
    Microlink,
    AllOrigins,
    Tor,
}

impl Provider {
    const ALL: [Self; 5] = [
        Self::Telegram,
        Self::Hexlet,
        Self::Microlink,
        Self::AllOrigins,
        Self::Tor,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Telegram => "Telegram",
            Self::Hexlet => "AllOrigins · Hexlet",
            Self::Microlink => "Microlink",
            Self::AllOrigins => "AllOrigins",
            Self::Tor => "Telegram · Tor",
        }
    }

    fn page(self, http: &Client, page: &Url) -> Result<Value> {
        let mut url = match self {
            Self::Telegram | Self::Tor => page.clone(),
            Self::Hexlet => Url::parse("https://allorigins.hexlet.app/raw")?,
            Self::Microlink => Url::parse("https://api.microlink.io/")?,
            Self::AllOrigins => Url::parse("https://api.allorigins.win/get")?,
        };
        if !matches!(self, Self::Telegram | Self::Tor) {
            url.query_pairs_mut().append_pair("url", page.as_str());
        }
        if self == Self::Microlink {
            url.query_pairs_mut().extend_pairs([
                ("meta", "false"),
                ("data.posts.selectorAll", ".tgme_widget_message_bubble"),
                ("data.posts.attr", "html"),
                ("data.before.selector", ".js-messages_more[data-before]"),
                ("data.before.attr", "data-before"),
            ]);
        }
        let timeout = match self {
            Self::Telegram => 5,
            Self::Hexlet => 10,
            _ => 20,
        };
        let response = http
            .get(url)
            .timeout(Duration::from_secs(timeout))
            .send()?
            .error_for_status()?;
        let mut bytes = Vec::new();
        response.take(PAGE_LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= PAGE_LIMIT, "response too large");
        let name = self.name();
        if matches!(self, Self::Telegram | Self::Hexlet | Self::Tor) {
            return Ok(json!({"source":name,"document":String::from_utf8(bytes)?}));
        }
        let mut body: Value = serde_json::from_slice(&bytes)?;
        match self {
            Self::Microlink
                if body["status"] == "success"
                    && body["statusCode"].as_u64().unwrap_or(200) < 400 =>
            {
                Ok(
                    json!({"source":name,"posts":body["data"]["posts"].take(),"before":body["data"]["before"].take()}),
                )
            }
            Self::AllOrigins if body["status"]["http_code"] == 200 => {
                Ok(json!({"source":name,"document":body["contents"].take()}))
            }
            _ => bail!("upstream did not return a public feed"),
        }
    }
}

// Never persist an error document, a landing page, or a different channel's feed.
fn has_posts(page: &Value, channel: &str, cursor: u32) -> bool {
    let matches = |html: &str| {
        html.split("<a ").skip(1).any(|a| {
            let Some((tag, _)) = a.split_once('>') else {
                return false;
            };
            if !tag.contains("tgme_widget_message_date") {
                return false;
            }
            let Some((_, href)) = tag.split_once("href=\"https://t.me/") else {
                return false;
            };
            let Some((path, _)) = href.split_once('"') else {
                return false;
            };
            let Some((name, id)) = path.split_once('/') else {
                return false;
            };
            name.eq_ignore_ascii_case(channel)
                && id
                    .parse::<u32>()
                    .is_ok_and(|id| id > 0 && (cursor == 0 || id < cursor))
        })
    };
    page["document"]
        .as_str()
        .is_some_and(|html| html.contains("tgme_widget_message_bubble") && matches(html))
        || page["posts"]
            .as_array()
            .is_some_and(|posts| posts.iter().filter_map(Value::as_str).any(matches))
}

fn fetch(
    channel: &TelegramChannel,
    cursor: u32,
    preferred: Provider,
    proxy: impl Fn() -> Result<String>,
) -> Result<Value> {
    let mut url = channel.page(false);
    if cursor != 0 {
        url.query_pairs_mut()
            .append_pair("before", &cursor.to_string());
    }
    let http = Client::builder()
        .user_agent(concat!("StreamPlayer/", env!("CARGO_PKG_VERSION")))
        .http1_only()
        .connect_timeout(Duration::from_secs(5))
        .build()?;
    let mut last = None;
    let mut landing = false;
    for source in
        std::iter::once(preferred).chain(Provider::ALL.into_iter().filter(|s| *s != preferred))
    {
        if source == Provider::Tor && landing {
            continue;
        }
        let mut response = if source == Provider::Tor {
            proxy().and_then(|addr| {
                let http = Client::builder()
                    .no_proxy()
                    .proxy(reqwest::Proxy::all(addr)?)
                    .http1_only()
                    .build()?;
                source.page(&http, &url)
            })
        } else {
            source.page(&http, &url)
        };
        if source == Provider::Hexlet
            && response
                .as_ref()
                .err()
                .and_then(|err| err.downcast_ref::<reqwest::Error>())
                .is_some_and(|err| {
                    err.is_timeout()
                        || err.is_connect()
                        || err.status().is_some_and(|s| s.is_server_error())
                })
        {
            std::thread::sleep(Duration::from_millis(400));
            response = source.page(&http, &url);
        }
        let result = response.and_then(|page| {
            landing |= cursor == 0
                && page["document"].as_str().is_some_and(|html| {
                    html.contains("tgme_page_action")
                        && !html.contains("tgme_widget_message_bubble")
                });
            ensure!(
                has_posts(&page, channel.username(), cursor),
                "no matching posts"
            );
            Ok(page)
        });
        match result {
            Ok(mut page) => {
                page["fetchedAt"] = time::OffsetDateTime::now_utc().unix_timestamp().into();
                return Ok(page);
            }
            Err(err) => {
                #[cfg(test)]
                eprintln!(
                    "Telegram @{} before={cursor} {}: {err:#}",
                    channel.username(),
                    source.name()
                );
                last = Some(err);
            }
        }
    }
    if landing {
        Ok(json!({"error":"","unavailable":true}))
    } else {
        Err(last.unwrap())
    }
}

fn search_feed(
    channel: &TelegramChannel,
    query: &str,
    cursor: u32,
    proxy: impl Fn() -> Result<String>,
) -> Result<Value> {
    let mut url = channel.page(false);
    url.query_pairs_mut().append_pair("q", query);
    if cursor != 0 {
        url.query_pairs_mut()
            .append_pair("before", &cursor.to_string());
    }
    let load = |proxy: Option<String>| -> Result<Value> {
        let mut http = Client::builder()
            .user_agent(concat!("StreamPlayer/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .http1_only()
            .connect_timeout(Duration::from_secs(5));
        let provider = if let Some(proxy) = proxy {
            http = http.no_proxy().proxy(reqwest::Proxy::all(proxy)?);
            Provider::Tor
        } else {
            Provider::Telegram
        };
        let mut page = provider.page(&http.build()?, &url)?;
        let document = page["document"].as_str().unwrap_or_default();
        let empty =
            document.contains("tgme_channel_history") && document.contains("tme_no_messages_found");
        ensure!(
            document.contains("name=\"q\"")
                && (empty || has_posts(&page, channel.username(), cursor)),
            "Telegram did not return search results"
        );
        page["empty"] = empty.into();
        Ok(page)
    };
    // Search terms go to the public Telegram endpoint through the direct or Tor route.
    load(None).or_else(|direct| proxy().map_or(Err(direct), |address| load(Some(address))))
}

fn load_page(
    cache: &PageCache,
    channel: &str,
    cursor: u32,
    fetch: impl FnOnce() -> Result<Value>,
    mut emit: impl FnMut(Value, bool),
) {
    let read = || {
        cache
            .read()
            .filter(|(page, _)| has_posts(page, channel, cursor))
    };
    let cached = read();
    let has_cache = cached.is_some();
    if let Some((page, fresh)) = cached {
        emit(page, fresh);
        if fresh {
            return;
        }
    }

    // Closing and reopening a tab can leave its first download in flight.
    static LOCKS: [Mutex<()>; 32] = [const { Mutex::new(()) }; 32];
    let mut hash = DefaultHasher::new();
    (channel, cursor).hash(&mut hash);
    let _guard = LOCKS[hash.finish() as usize % LOCKS.len()]
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if let Some((page, true)) = read() {
        emit(page, true);
        return;
    }
    let page = match fetch() {
        Ok(page) if page.get("error").is_none() => {
            let _ = cache.write(&page);
            page
        }
        _ if has_cache => json!({"keep":true}),
        Ok(page) => page,
        Err(error) => {
            let status = error
                .downcast_ref::<reqwest::Error>()
                .and_then(reqwest::Error::status);
            json!({"error":status.map(|s|format!("HTTP {}", s.as_u16())).unwrap_or_default()})
        }
    };
    emit(page, true);
}

enum PageRequest {
    History(u32),
    Search { id: u32, cursor: u32 },
}

pub(crate) struct Reader {
    pub page: crate::embed_page::EmbedPage,
    pub start_cursor: u32,
    pub link: RefCell<Option<Url>>,
    transport: std::sync::Arc<Mutex<Option<super::web_proxy::WebProxy>>>,
    channel: TelegramChannel,
    ctx: eframe::egui::Context,
    preferred: Cell<Provider>,
    pending: RefCell<HashSet<u32>>,
    search_pending: Cell<bool>,
    tx: mpsc::Sender<(PageRequest, Value, bool)>,
    rx: mpsc::Receiver<(PageRequest, Value, bool)>,
}

impl Reader {
    pub fn new(
        channel: &TelegramChannel,
        start_cursor: u32,
        ctx: eframe::egui::Context,
    ) -> Result<Self> {
        let page = crate::embed_page::EmbedPage::loopback(Some(channel.reader_html(start_cursor)))?;
        let (tx, rx) = mpsc::channel();
        Ok(Self {
            page,
            start_cursor,
            link: Default::default(),
            transport: Default::default(),
            channel: channel.clone(),
            ctx,
            preferred: Cell::new(Provider::Telegram),
            pending: Default::default(),
            search_pending: Cell::new(false),
            tx,
            rx,
        })
    }

    pub fn open_link(&self, url: Url) {
        self.link.replace(Some(url));
        self.ctx.request_repaint();
    }

    pub fn request(&self, cursor: u32) {
        if !self.pending.borrow_mut().insert(cursor) {
            return;
        }
        let channel = self.channel.clone();
        let preferred = self.preferred.get();
        let ctx = self.ctx.clone();
        let tx = self.tx.clone();
        let transport = std::sync::Arc::downgrade(&self.transport);
        std::thread::spawn(move || {
            let cache = PageCache::new(
                &crate::app_data::directory().join("cache/telegram-v1"),
                channel.username(),
                cursor,
            );
            load_page(
                &cache,
                channel.username(),
                cursor,
                || {
                    fetch(&channel, cursor, preferred, || {
                        super::web_proxy::WebProxy::for_feed(&transport, &ctx)
                    })
                },
                |page, done| {
                    if tx.send((PageRequest::History(cursor), page, done)).is_ok() {
                        ctx.request_repaint();
                    }
                },
            );
        });
    }

    pub fn request_search(&self, params: &str) {
        let mut query = None;
        let mut id = None;
        let mut cursor = None;
        for (key, value) in url::form_urlencoded::parse(params.as_bytes()) {
            match key.as_ref() {
                "q" => query = Some(value.trim().chars().take(120).collect::<String>()),
                "id" => id = value.parse::<u32>().ok(),
                "before" => cursor = value.parse::<u32>().ok(),
                _ => (),
            }
        }
        let (Some(query), Some(id), Some(cursor)) = (query, id, cursor) else {
            return;
        };
        if query.is_empty() || self.search_pending.replace(true) {
            return;
        }
        let channel = self.channel.clone();
        let ctx = self.ctx.clone();
        let tx = self.tx.clone();
        let transport = std::sync::Arc::downgrade(&self.transport);
        std::thread::spawn(move || {
            let page = search_feed(&channel, &query, cursor, || {
                super::web_proxy::WebProxy::for_feed(&transport, &ctx)
            })
            .unwrap_or_else(|_| json!({"error":""}));
            if tx
                .send((PageRequest::Search { id, cursor }, page, true))
                .is_ok()
            {
                ctx.request_repaint();
            }
        });
    }

    pub fn take_page(&self) -> Option<Value> {
        let (request, mut page, done) = self.rx.try_recv().ok()?;
        let cursor = match request {
            PageRequest::History(cursor) => cursor,
            PageRequest::Search { id, cursor } => {
                self.search_pending.set(false);
                page["search"] = id.into();
                page["cursor"] = cursor.into();
                self.ctx.request_repaint();
                return Some(page);
            }
        };
        if done {
            self.pending.borrow_mut().remove(&cursor);
        }
        if let Some(provider) = Provider::ALL
            .into_iter()
            .find(|p| page["source"] == p.name())
        {
            self.preferred.set(provider);
        }
        page["cursor"] = cursor.into();
        self.ctx.request_repaint();
        Some(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::SystemTime};

    fn sample(id: u32) -> Value {
        let post = format!(
            r#"<a class="tgme_widget_message_date" href="https://t.me/korya_mc/{id}"><time></time></a>"#
        );
        json!({"source":"Telegram", "posts":[post]})
    }

    #[test]
    fn rejects_gateway_pages_and_unrelated_messages() {
        assert!(!has_posts(
            &json!({"document":"<h1>Bad gateway</h1>"}),
            "korya_mc",
            0
        ));
        assert!(!has_posts(&json!({"posts":[]}), "korya_mc", 0));
        assert!(!has_posts(&sample(5869), "alesana69", 0));
        assert!(!has_posts(&sample(5869), "korya_mc", 5869));
        assert!(has_posts(&sample(5868), "korya_mc", 5869));
    }

    #[test]
    fn reopen_reuses_pages_and_failed_refresh_preserves_history() {
        let dir =
            std::env::temp_dir().join(format!("stream-player-telegram-{}", rand::random::<u64>()));
        let cache = PageCache::new(&dir, "korya_mc", 0);
        let run = |download: &dyn Fn() -> Result<Value>| {
            let mut events = Vec::new();
            load_page(&cache, "korya_mc", 0, download, |page, done| {
                events.push((page, done))
            });
            events
        };
        assert_eq!(run(&|| Ok(sample(50))), [(sample(50), true)]);
        assert_eq!(
            run(&|| panic!("fresh cache hit used network")),
            [(sample(50), true)]
        );
        assert!(PageCache::new(&dir, "alesana69", 0).read().is_none());
        assert!(PageCache::new(&dir, "korya_mc", 50).read().is_none());
        fs::File::options()
            .write(true)
            .open(dir.join("feed-korya_mc-0.json"))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(601))
            .unwrap();
        assert_eq!(
            run(&|| bail!("HTTP 500")),
            [(sample(50), false), (json!({"keep":true}), true)]
        );
        assert_eq!(
            run(&|| Ok(sample(51))),
            [(sample(50), false), (sample(51), true)]
        );
        fs::write(dir.join("feed-korya_mc-0.json"), b"broken").unwrap();
        assert_eq!(run(&|| Ok(sample(52))), [(sample(52), true)]);
        fs::remove_dir_all(dir).unwrap();
    }
}
