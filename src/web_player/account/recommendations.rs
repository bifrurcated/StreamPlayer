use super::*;
use crate::services::discovery::ChannelCard;
use serde::Deserialize;
use std::time::{Duration, Instant};
use webview2_com::ExecuteScriptCompletedHandler;

pub(super) const DIRECTORY: &str = "https://www.twitch.tv/directory";
const SCRIPT: &str = include_str!("../../../assets/embed/twitch-recommendations.js");

pub(crate) struct RecommendationView {
    view: Rc<AccountView>,
    ready: Rc<Cell<Option<bool>>>,
    result: Rc<Cell<Option<Vec<ChannelCard>>>>,
    pending: Rc<Cell<bool>>,
    deadline: Instant,
    next_read: Instant,
}

impl RecommendationView {
    pub fn new(parent: isize, profile: Option<AccountProfile>) -> Result<Self> {
        let ready = Rc::new(Cell::new(None));
        let navigation = ready.clone();
        let view = AccountView::start(parent, profile, Purpose::Recommendations, move |result| {
            if result.is_err() {
                crate::diagnostics::log(
                    serde_json::json!({"event": "twitch_recommendations_navigation_failed"}),
                );
            }
            #[cfg(test)]
            if let Err(error) = &result {
                eprintln!("Twitch directory navigation failed: {error:#}");
            }
            navigation.set(Some(result.is_ok()));
        })?;
        let now = Instant::now();
        Ok(Self {
            view,
            ready,
            result: Rc::default(),
            pending: Rc::default(),
            deadline: now + Duration::from_secs(25),
            next_read: now,
        })
    }

    pub fn poll(&mut self, now: Instant) -> Option<Vec<ChannelCard>> {
        if let Some(cards) = self.result.take() {
            return Some(cards);
        }
        if now >= self.deadline || self.ready.get() == Some(false) {
            return Some(Vec::new());
        }
        if self.ready.get() == Some(true) && now >= self.next_read && !self.pending.get() {
            self.next_read = now + Duration::from_millis(500);
            if let Err(_error) = self.read_sidebar() {
                #[cfg(test)]
                eprintln!("Reading the Twitch sidebar failed: {_error:#}");
                return Some(Vec::new());
            }
        }
        None
    }

    fn read_sidebar(&self) -> Result<()> {
        let controller = self.view.controller.borrow();
        let Some(controller) = controller.as_ref() else {
            return Ok(());
        };
        let pending = self.pending.clone();
        let result = self.result.clone();
        let callback = ExecuteScriptCompletedHandler::create(Box::new(move |status, json| {
            pending.set(false);
            if status.is_ok() {
                let cards = website_cards(&json);
                if !cards.is_empty() {
                    result.set(Some(cards));
                }
            }
            Ok(())
        }));
        self.pending.set(true);
        unsafe {
            controller
                .CoreWebView2()?
                .ExecuteScript(&HSTRING::from(SCRIPT), &callback)?
        };
        Ok(())
    }
}

#[derive(Deserialize)]
struct WebsiteCard {
    login: String,
    name: String,
    game: String,
    avatar: String,
    viewers: Option<u64>,
}

fn website_cards(json: &str) -> Vec<ChannelCard> {
    let mut seen = std::collections::HashSet::new();
    serde_json::from_str::<Vec<WebsiteCard>>(json)
        .unwrap_or_default()
        .into_iter()
        .take(30)
        .filter_map(|entry| {
            TwitchPage::channel(&entry.login).ok()?;
            let login = entry.login.to_ascii_lowercase();
            if !seen.insert(login.clone()) {
                return None;
            }
            let avatar = Url::parse(&entry.avatar)
                .ok()
                .filter(|url| {
                    is_web_link(url)
                        && url.scheme() == "https"
                        && url.port().is_none()
                        && url.host_str() == Some("static-cdn.jtvnw.net")
                })
                .map_or_else(String::new, |url| url.to_string());
            Some(ChannelCard {
                name: if entry.name.is_empty() {
                    login.clone()
                } else {
                    entry.name
                },
                image: format!(
                    "https://static-cdn.jtvnw.net/previews-ttv/live_user_{login}-440x248.jpg"
                ),
                login,
                game: entry.game,
                avatar,
                live: true,
                viewers: entry.viewers,
                ..Default::default()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_player::account::profile_test::{isolated_window, pump_until};

    #[test]
    fn website_cards_keep_twitch_order_and_validate_links_and_images() {
        let cards = website_cards(
            r#"[
          {"login":"Second","name":"Second","game":"Dota 2","avatar":"https://static-cdn.jtvnw.net/a.png","viewers":42},
          {"login":"../directory","name":"","game":"","avatar":"","viewers":null},
          {"login":"second","name":"","game":"","avatar":"","viewers":null},
          {"login":"first","name":"","game":"","avatar":"https://example.org/a.png","viewers":null}
        ]"#,
        );
        assert_eq!(
            cards
                .iter()
                .map(|card| card.login.as_str())
                .collect::<Vec<_>>(),
            ["second", "first"]
        );
        assert_eq!(cards[0].avatar, "https://static-cdn.jtvnw.net/a.png");
        assert_eq!(cards[0].viewers, Some(42));
        assert!(cards[1].avatar.is_empty());
        assert_eq!(cards[1].name, "first");
    }

    #[test]
    #[ignore = "requires WebView2 and an isolated guest profile"]
    fn hidden_directory_extracts_channels_in_sidebar_order() {
        use webview2_com::WebResourceRequestedEventHandler;
        use windows::{core::w, Win32::System::Com::IStream};
        use windows_sys::Win32::UI::{
            Shell::SHCreateMemStream, WindowsAndMessaging::DestroyWindow,
        };

        let hwnd = isolated_window();
        let mut feed = RecommendationView::new(hwnd as isize, None).unwrap();
        pump_until(|| feed.ready.get().is_some());
        feed.ready.set(None);
        let controller = feed.view.controller.borrow().as_ref().unwrap().clone();
        unsafe {
            let view = controller.CoreWebView2().unwrap();
            let environment = view
                .cast::<ICoreWebView2_2>()
                .unwrap()
                .Environment()
                .unwrap();
            let respond = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let html = br#"<nav class="side-nav">
                    <a data-a-id="followed-channel-0" href="/followed">Followed</a>
                    <a data-a-id="recommended-channel-0" href="/zulu">
                        <p data-a-target="side-nav-title">Zulu</p>
                        <div class="side-nav-card__metadata"><p>Dota 2</p></div>
                    </a>
                    <a data-test-selector="recommended-channel" href="/alpha">Alpha</a>
                    <a data-a-id="recommended-channel-2" href="https://example.org/beta">Beta</a>
                    </nav>"#;
                let stream = SHCreateMemStream(html.as_ptr(), html.len() as u32);
                assert!(!stream.is_null());
                let stream = IStream::from_raw(stream);
                let response = environment.CreateWebResourceResponse(
                    &stream,
                    200,
                    w!("OK"),
                    w!("Content-Type: text/html; charset=utf-8"),
                )?;
                args.unwrap().SetResponse(&response)
            }));
            view.AddWebResourceRequestedFilter(
                &HSTRING::from(DIRECTORY),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            )
            .unwrap();
            view.add_WebResourceRequested(&respond, &mut 0).unwrap();
            view.Navigate(&HSTRING::from(DIRECTORY)).unwrap();
        }
        let mut result = None;
        pump_until(|| {
            result = feed.poll(Instant::now());
            result.is_some()
        });
        let cards = result.unwrap();
        assert_eq!(
            cards
                .iter()
                .map(|card| card.login.as_str())
                .collect::<Vec<_>>(),
            ["zulu", "alpha"]
        );
        assert_eq!(cards[0].game, "Dota 2");
        drop(feed);
        unsafe { DestroyWindow(hwnd) };
    }
}
