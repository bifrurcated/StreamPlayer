use super::*;
use crate::services::discovery::ChannelCard;
use serde::Deserialize;
use std::time::{Duration, Instant};
use webview2_com::ExecuteScriptCompletedHandler;

pub(super) const TWITCH_HOME: &str = "https://www.twitch.tv/";
const SCRIPT: &str = include_str!("../../../assets/embed/twitch-recommendations.js");

#[derive(Clone, Default)]
pub(crate) struct WebsiteRecommendations {
    pub sidebar: Vec<ChannelCard>,
    pub shelf: Vec<ChannelCard>,
    pub featured: Option<ChannelCard>,
    pub guest: bool,
    expanding: bool,
}

pub(crate) struct RecommendationView {
    view: Rc<AccountView>,
    ready: Rc<Cell<Option<bool>>>,
    result: Rc<Cell<Option<WebsiteRecommendations>>>,
    latest: WebsiteRecommendations,
    signed_in: bool,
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
                eprintln!("Twitch home navigation failed: {error:#}");
            }
            navigation.set(Some(result.is_ok()));
        })?;
        let now = Instant::now();
        Ok(Self {
            view,
            ready,
            result: Rc::default(),
            latest: WebsiteRecommendations::default(),
            signed_in: profile.is_some(),
            pending: Rc::default(),
            deadline: now + Duration::from_secs(25),
            next_read: now,
        })
    }

    pub fn poll(&mut self, now: Instant) -> Option<(WebsiteRecommendations, bool)> {
        let mut updated = false;
        if let Some(snapshot) = self.result.take() {
            if self.latest.guest != snapshot.guest {
                self.latest = WebsiteRecommendations::default();
            }
            self.latest.guest = snapshot.guest;
            self.latest.expanding = snapshot.expanding;
            if !snapshot.sidebar.is_empty() {
                updated |= self.latest.sidebar.is_empty();
                self.latest.sidebar = snapshot.sidebar;
            }
            if !snapshot.shelf.is_empty() {
                updated |= self.latest.shelf.is_empty();
                self.latest.shelf = snapshot.shelf;
            }
            if snapshot.featured.is_some() {
                updated |= self.latest.featured.is_none();
                self.latest.featured = snapshot.featured;
            }
        }
        if now >= self.deadline
            || self.ready.get() == Some(false)
            || ((!self.signed_in || !self.latest.guest)
                && !self.latest.expanding
                && !self.latest.sidebar.is_empty()
                && !self.latest.shelf.is_empty()
                && self.latest.featured.is_some())
        {
            return Some((std::mem::take(&mut self.latest), true));
        }
        // The site can render the shelves before navigation completes, for example
        // while a featured video or another subresource is still pending.
        if now >= self.next_read && !self.pending.get() {
            self.next_read = now + Duration::from_millis(500);
            if let Err(_error) = self.read_sidebar() {
                #[cfg(test)]
                eprintln!("Reading the Twitch sidebar failed: {_error:#}");
                return Some((std::mem::take(&mut self.latest), true));
            }
        }
        (updated && (!self.signed_in || !self.latest.guest)).then(|| (self.latest.clone(), false))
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
                let snapshot = serde_json::from_str::<WebsiteSnapshot>(&json).ok();
                result.set(snapshot.map(WebsiteSnapshot::into_recommendations));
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

    #[cfg(test)]
    pub(super) fn inspect_layout(&self, notify: impl Fn(String) + 'static) -> Result<()> {
        let callback = ExecuteScriptCompletedHandler::create(Box::new(move |status, json| {
            status?;
            notify(json);
            Ok(())
        }));
        let controller = self.view.controller.borrow();
        let view = unsafe { controller.as_ref().unwrap().CoreWebView2()? };
        let script = HSTRING::from(
            r#"({
            width: innerWidth, height: innerHeight, visibility: document.visibilityState,
            main: !!document.querySelector('[data-a-target="front-page-main-content"]'),
            headings: document.querySelectorAll('main h2[id]').length,
            streamCards: document.querySelectorAll('main a[data-a-target="preview-card-channel-link"]').length,
            carousel: !!document.querySelector('[data-a-target="carousel-display-name"]'),
            path: location.pathname
        })"#,
        );
        unsafe { view.ExecuteScript(&script, &callback)? };
        Ok(())
    }
}

#[derive(Deserialize)]
struct WebsiteSnapshot {
    sidebar: Vec<WebsiteCard>,
    shelf: Vec<WebsiteCard>,
    featured: Option<WebsiteCard>,
    guest: bool,
    expanding: bool,
}

impl WebsiteSnapshot {
    fn into_recommendations(self) -> WebsiteRecommendations {
        WebsiteRecommendations {
            sidebar: website_cards(self.sidebar),
            shelf: website_cards(self.shelf),
            featured: self.featured.and_then(WebsiteCard::into_card),
            guest: self.guest,
            expanding: self.expanding,
        }
    }
}

#[derive(Deserialize)]
struct WebsiteCard {
    login: String,
    name: String,
    game: String,
    #[serde(default)]
    title: String,
    avatar: String,
    #[serde(default)]
    preview: String,
    viewers: Option<u64>,
}

fn website_cards(entries: Vec<WebsiteCard>) -> Vec<ChannelCard> {
    let mut seen = std::collections::HashSet::new();
    entries
        .into_iter()
        .take(30)
        .filter_map(WebsiteCard::into_card)
        .filter(|card| seen.insert(card.login.clone()))
        .collect()
}

fn twitch_image(address: &str) -> Option<String> {
    let url = Url::parse(address).ok()?;
    (is_web_link(&url)
        && url.scheme() == "https"
        && url.port().is_none()
        && url.host_str() == Some("static-cdn.jtvnw.net"))
    .then(|| url.to_string())
}

impl WebsiteCard {
    fn into_card(self) -> Option<ChannelCard> {
        TwitchPage::channel(&self.login).ok()?;
        let login = self.login.to_ascii_lowercase();
        Some(ChannelCard {
            name: if self.name.is_empty() {
                login.clone()
            } else {
                self.name
            },
            image: twitch_image(&self.preview).unwrap_or_else(|| {
                format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{login}-440x248.jpg")
            }),
            login,
            title: self.title,
            game: self.game,
            avatar: twitch_image(&self.avatar).unwrap_or_default(),
            live: true,
            viewers: self.viewers,
            ..Default::default()
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::web_player::account::profile_test::{isolated_window, pump_until};
    use webview2_com::WebResourceRequestedEventHandler;
    use windows::{core::w, Win32::System::Com::IStream};
    use windows_sys::Win32::UI::{Shell::SHCreateMemStream, WindowsAndMessaging::DestroyWindow};

    thread_local! {
        static FIXTURE: Cell<Option<&'static [u8]>> = const { Cell::new(None) };
    }

    pub(in crate::web_player::account) fn set_fixture(html: &'static str) {
        FIXTURE.set(Some(html.as_bytes()));
    }

    pub(in crate::web_player::account) fn attach_fixture(
        view: &ICoreWebView2,
        url: &str,
    ) -> Result<()> {
        let Some(html) = FIXTURE.take() else {
            return Ok(());
        };
        unsafe {
            let environment = view.cast::<ICoreWebView2_2>()?.Environment()?;
            let respond = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let stream = SHCreateMemStream(html.as_ptr(), html.len() as u32);
                    assert!(!stream.is_null());
                    let stream = IStream::from_raw(stream);
                    let response = environment.CreateWebResourceResponse(
                        &stream,
                        200,
                        w!("OK"),
                        w!("Content-Type: text/html; charset=utf-8"),
                    )?;
                    args.SetResponse(&response)?;
                }
                Ok(())
            }));
            view.AddWebResourceRequestedFilter(
                &HSTRING::from(url),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
            )?;
            view.add_WebResourceRequested(&respond, &mut 0)?;
        }
        Ok(())
    }

    #[test]
    fn website_cards_keep_twitch_order_and_validate_links_and_images() {
        let entries = serde_json::from_str(
            r#"[
          {"login":"Second","name":"Second","game":"Dota 2","avatar":"https://static-cdn.jtvnw.net/a.png","viewers":42},
          {"login":"../directory","name":"","game":"","avatar":"","viewers":null},
          {"login":"second","name":"","game":"","avatar":"","viewers":null},
          {"login":"first","name":"","game":"","avatar":"https://example.org/a.png","viewers":null}
        ]"#,
        ).unwrap();
        let cards = website_cards(entries);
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
    fn hidden_home_extracts_sidebar_shelf_and_carousel_independently() {
        let html = r#"<nav class="side-nav">
                    <div class="side-nav-section">
                        <a data-a-id="followed-channel-0" href="/followed">Followed</a>
                        <button data-a-target="side-nav-show-more-button"
                            onclick="this.insertAdjacentHTML('beforebegin', '<a data-a-id=recommended-channel-unrelated href=/unrelated>Unrelated</a>')">Show More</button>
                    </div>
                    <div class="side-nav-section">
                    <a data-a-id="recommended-channel-0" href="/zulu">
                        <p data-a-target="side-nav-title">Zulu</p>
                        <div class="side-nav-card__metadata"><p>Dota 2</p></div>
                        <div data-a-target="side-nav-live-status"><span aria-hidden="true">5,318</span></div>
                    </a>
                    <a data-test-selector="recommended-channel" href="/alpha">Alpha</a>
                    <a data-a-id="recommended-channel-2" href="https://example.org/beta">Beta</a>
                    <button data-a-target="side-nav-show-more-button"
                        onclick="setTimeout(() => this.insertAdjacentHTML('beforebegin', '<a data-a-id=recommended-channel-3 href=/delta>Delta</a>'), 50)">Show More</button>
                    </div>
                    </nav>
                    <main>
                      <div data-a-target="front-page-carousel">
                        <a href="/featured"><strong data-a-target="carousel-display-name">Featured</strong></a>
                      </div>
                      <section data-a-target="front-page-main-content">
                        <div><h2 id="promo">Promoted</h2>
                          <article><a href="/promoted" data-a-target="preview-card-channel-link">Promoted</a></article>
                        </div>
                        <div><h2 id="live"><a href="/directory/all">Live channels</a> you may like</h2>
                          <article><a href="/omega" data-a-target="preview-card-channel-link">
                            <strong data-a-target="preview-card-title-link">Live now</strong>
                          </a><span data-a-target="video-preview-card-viewers-count">4,1 тыс. зрителей</span></article>
                          <article><a href="/gamma" data-a-target="preview-card-channel-link">Gamma</a></article>
                          <button onclick="setTimeout(() => this.insertAdjacentHTML('beforebegin', '<article><a data-a-target=preview-card-channel-link href=/theta>Theta</a></article>'), 50)">
                            <div data-a-target="tw-core-button-label-text"><p aria-label="Показать ещё">Показать ещё</p></div>
                          </button>
                        </div>
                        <div><h2 id="more">More</h2>
                          <article><a href="/another" data-a-target="preview-card-channel-link">Another</a></article>
                        </div>
                      </section>
                    </main>"#;
        let hwnd = isolated_window();
        FIXTURE.set(Some(html.as_bytes()));
        let mut feed = RecommendationView::new(hwnd as isize, None).unwrap();
        let mut result = None;
        pump_until(|| {
            result = feed.poll(Instant::now()).filter(|(_, done)| *done);
            result.is_some()
        });
        let (snapshot, _) = result.unwrap();
        assert_eq!(
            snapshot
                .sidebar
                .iter()
                .map(|card| card.login.as_str())
                .collect::<Vec<_>>(),
            ["zulu", "alpha", "delta"]
        );
        assert_eq!(snapshot.sidebar[0].game, "Dota 2");
        assert_eq!(snapshot.sidebar[0].viewers, Some(5318));
        assert_eq!(
            snapshot
                .shelf
                .iter()
                .map(|card| card.login.as_str())
                .collect::<Vec<_>>(),
            ["omega", "gamma", "theta"]
        );
        assert_eq!(snapshot.shelf[0].title, "Live now");
        assert_eq!(snapshot.shelf[0].viewers, Some(4100));
        assert_eq!(snapshot.featured.unwrap().login, "featured");
        drop(feed);
        unsafe { DestroyWindow(hwnd) };
    }
}
