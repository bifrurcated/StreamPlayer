use super::*;
use crate::services::discovery::{
    CardPage, CategoryCard, CategoryPage, ChannelCard, DirectoryPage,
};
use crate::web_player::RecommendationView;
use std::collections::HashSet;

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum FeedKind {
    Home,
    WebRecommendations,
    WebHome,
    Related,
    Following,
    Search,
    Hints,
    Category,
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum CategoryFeed {
    Directory,
    Search,
    Hints,
}

#[derive(Default)]
pub(super) struct Cards<T = ChannelCard> {
    pub items: Vec<T>,
    pub cursor: Option<String>,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    request: u64,
}
impl<T: Default> Cards<T> {
    pub(super) fn begin(&mut self, token: u64, more: bool) {
        if !more {
            *self = Self::default();
        }
        self.loading = true;
        self.request = token;
        self.error = None;
    }
    pub(super) fn finish(
        &mut self,
        token: u64,
        result: Reply<DirectoryPage<T>>,
        key: impl Fn(&T) -> String,
    ) {
        if self.request != token {
            return;
        }
        self.loading = false;
        self.loaded = true;
        match result {
            Ok(page) => {
                self.cursor = page.cursor.filter(|c| Some(c) != self.cursor.as_ref());
                let mut seen: std::collections::HashSet<_> = self.items.iter().map(&key).collect();
                self.items
                    .extend(page.items.into_iter().filter(|c| seen.insert(key(c))));
            }
            Err(e) => self.error = Some(e),
        }
    }
}

const SIDEBAR_PAGE_SIZE: usize = 5;
const SIDEBAR_RECOMMENDED_INITIAL: usize = 6;
const SIDEBAR_RECOMMENDED_EXPANDED: usize = 10;
const FOLLOW_REFRESH_INTERVAL: Duration = Duration::from_secs(60);
const RECOMMENDATION_REFRESH_INTERVAL: Duration = Duration::from_secs(300);
const RECOMMENDATION_RETRY_INTERVAL: Duration = Duration::from_secs(45);
const RECOMMENDATION_STATUS_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Browse {
    sidebar_followed: usize,
    sidebar_recommended: usize,
    home: Cards,
    web_recommendations: Cards,
    web_home: Cards,
    web_featured: Option<ChannelCard>,
    pub web_guest: bool,
    recommendation_view: Option<RecommendationView>,
    next_recommendations: Option<Instant>,
    next_recommendation_status: Option<Instant>,
    recommendation_status_request: Option<u64>,
    offline_recommendations: HashSet<String>,
    related: Cards,
    following: Cards,
    pub next_follow_refresh: Option<Instant>,
    follow_read_count: usize,
    search: Cards,
    pub hints: Cards,
    pub category_hints: Cards<CategoryCard>,
    pub categories: Cards<CategoryCard>,
    pub top_categories: Cards<CategoryCard>,
    pub catalog_visible: usize,
    pub home_visible: usize,
    pub catalog_input: String,
    pub category_origin: Page,
    pub show_categories: bool,
    pub category: Option<CategoryCard>,
    category_streams: Cards,
    pub category_visible: usize,
    pub query: String,
    pub typed: String,
    pub popup: bool,
    pub popup_rect: Option<egui::Rect>,
    pub sidebar_hint_rect: Option<egui::Rect>,
    pub sidebar_titles: HashMap<String, (Instant, String)>,
    pub sidebar_avatars: HashMap<String, (Instant, String)>,
    pub selected: Option<usize>,
    pub after_login: Option<Page>,
    deadline: Option<Instant>,
    hint_worker: bool,
    category_hint_worker: bool,
    token: u64,
}

impl Browse {
    pub fn sidebar_default_limit(group: FeedKind) -> usize {
        if group == FeedKind::Following {
            SIDEBAR_PAGE_SIZE
        } else {
            SIDEBAR_RECOMMENDED_INITIAL
        }
    }

    pub fn sidebar_limit(&self, group: FeedKind) -> usize {
        let expanded = if group == FeedKind::Following {
            self.sidebar_followed
        } else {
            self.sidebar_recommended
        };
        expanded.max(Self::sidebar_default_limit(group))
    }

    pub fn expand_sidebar(&mut self, group: FeedKind) {
        let limit = self.sidebar_limit(group);
        let next = if group != FeedKind::Following && limit == SIDEBAR_RECOMMENDED_INITIAL {
            SIDEBAR_RECOMMENDED_EXPANDED
        } else {
            limit.saturating_add(SIDEBAR_PAGE_SIZE)
        };
        self.set_sidebar_limit(group, next);
    }

    pub fn collapse_sidebar(&mut self, group: FeedKind) {
        self.set_sidebar_limit(group, Self::sidebar_default_limit(group));
    }

    fn set_sidebar_limit(&mut self, group: FeedKind, limit: usize) {
        if group == FeedKind::Following {
            self.sidebar_followed = limit;
        } else {
            self.sidebar_recommended = limit;
        }
    }

    pub fn home_follows(&self, limit: usize) -> Vec<&ChannelCard> {
        let followed = &self.following.items;
        followed
            .iter()
            .filter(|c| c.live)
            .chain(followed.iter().filter(|c| !c.live))
            .take(limit)
            .collect()
    }

    pub fn recommendations(&self, limit: usize) -> (FeedKind, Vec<&ChannelCard>) {
        self.preferred_recommendations(FeedKind::WebRecommendations, limit)
    }

    pub fn home_recommendations(&self, limit: usize) -> (FeedKind, Vec<&ChannelCard>) {
        self.preferred_recommendations(FeedKind::WebHome, limit)
    }

    pub fn featured_recommendation(&self) -> Option<&ChannelCard> {
        self.web_featured
            .as_ref()
            .filter(|card| self.recommendation_is_live(card))
    }

    fn recommendation_is_live(&self, card: &ChannelCard) -> bool {
        card.live && !self.offline_recommendations.contains(&card.login)
    }

    fn preferred_recommendations(
        &self,
        kind: FeedKind,
        limit: usize,
    ) -> (FeedKind, Vec<&ChannelCard>) {
        let cards: Vec<_> = self
            .list(kind)
            .items
            .iter()
            .filter(|card| self.recommendation_is_live(card))
            .take(limit)
            .collect();
        if cards.is_empty() {
            self.fallback_recommendations(limit)
        } else {
            (kind, cards)
        }
    }

    fn fallback_recommendations(&self, limit: usize) -> (FeedKind, Vec<&ChannelCard>) {
        let followed: std::collections::HashSet<_> = self
            .following
            .items
            .iter()
            .map(|c| c.login.as_str())
            .collect();
        for kind in [FeedKind::Related, FeedKind::Home] {
            let cards: Vec<_> = self
                .list(kind)
                .items
                .iter()
                .filter(|c| self.recommendation_is_live(c) && !followed.contains(c.login.as_str()))
                .take(limit)
                .collect();
            if !cards.is_empty() {
                return (kind, cards);
            }
        }
        (FeedKind::Home, vec![])
    }

    pub fn list(&self, kind: FeedKind) -> &Cards {
        match kind {
            FeedKind::Home => &self.home,
            FeedKind::WebRecommendations => &self.web_recommendations,
            FeedKind::WebHome => &self.web_home,
            FeedKind::Related => &self.related,
            FeedKind::Following => &self.following,
            FeedKind::Search => &self.search,
            FeedKind::Hints => &self.hints,
            FeedKind::Category => &self.category_streams,
        }
    }
    fn list_mut(&mut self, kind: FeedKind) -> &mut Cards {
        match kind {
            FeedKind::Home => &mut self.home,
            FeedKind::WebRecommendations => &mut self.web_recommendations,
            FeedKind::WebHome => &mut self.web_home,
            FeedKind::Related => &mut self.related,
            FeedKind::Following => &mut self.following,
            FeedKind::Search => &mut self.search,
            FeedKind::Hints => &mut self.hints,
            FeedKind::Category => &mut self.category_streams,
        }
    }
    pub fn invalidate_account(&mut self) {
        self.reset_recommendations();
        self.recommendation_status_request = None;
        self.next_recommendation_status = None;
        self.offline_recommendations.clear();
        self.following = Cards::default();
        self.next_follow_refresh = None;
        self.follow_read_count = 0;
        self.related = Cards::default();
        self.sidebar_followed = 0;
        self.sidebar_recommended = 0;
        self.home_visible = 0;
        self.hints = Cards::default();
        self.search = Cards::default();
        self.categories = Cards::default();
        self.top_categories = Cards::default();
        self.catalog_visible = 24;
        self.category_hints = Cards::default();
        self.category_streams = Cards::default();
        self.category_visible = 24;
        self.selected = None;
    }
    pub fn reset_recommendations(&mut self) {
        self.recommendation_view = None;
        self.web_recommendations = Cards::default();
        self.web_home = Cards::default();
        self.web_featured = None;
        self.web_guest = false;
        self.next_recommendations = None;
    }
    pub fn finish(&mut self, kind: FeedKind, token: u64, result: Reply<CardPage>) {
        if kind == FeedKind::Hints {
            self.hint_worker = false;
            if self.hints.request == token {
                self.selected = None;
            }
        }
        let cards = self.list_mut(kind);
        if cards.request != token {
            return;
        }
        let appended = cards.cursor.is_some();
        let ok = result.is_ok();
        cards.finish(token, result, |c| c.login.to_ascii_lowercase());
        if kind == FeedKind::Following {
            cards.items.sort_by_key(|card| !card.live);
            if ok {
                self.follow_read_count = if appended {
                    self.follow_read_count + 24
                } else {
                    24
                };
            }
            self.next_follow_refresh = Some(Instant::now() + FOLLOW_REFRESH_INTERVAL);
        }
    }

    pub(super) fn finish_follow_refresh(&mut self, token: u64, result: Reply<CardPage>) {
        let list = &mut self.following;
        if list.request != token {
            return;
        }
        list.loading = false;
        if let Ok(page) = result {
            list.items = page.items;
            list.cursor = page.cursor;
            list.error = None;
            list.loaded = true;
        }
        self.next_follow_refresh = Some(Instant::now() + FOLLOW_REFRESH_INTERVAL);
    }

    pub(super) fn finish_recommendation_status(
        &mut self,
        token: u64,
        result: Reply<HashSet<String>>,
    ) {
        if self.recommendation_status_request != Some(token) {
            return;
        }
        self.recommendation_status_request = None;
        self.next_recommendation_status = Some(Instant::now() + RECOMMENDATION_STATUS_INTERVAL);
        if let Ok(offline) = result {
            self.offline_recommendations = offline;
        }
    }
    fn category_list(&mut self, feed: CategoryFeed) -> &mut Cards<CategoryCard> {
        match feed {
            CategoryFeed::Directory => &mut self.top_categories,
            CategoryFeed::Search => &mut self.categories,
            CategoryFeed::Hints => &mut self.category_hints,
        }
    }
    pub fn finish_categories(
        &mut self,
        feed: CategoryFeed,
        token: u64,
        result: Reply<CategoryPage>,
    ) {
        if feed == CategoryFeed::Hints {
            self.category_hint_worker = false;
            if self.category_hints.request == token {
                self.selected = None;
            }
        }
        self.category_list(feed)
            .finish(token, result, |g| g.id.clone());
    }
}

fn search_term(input: &str) -> String {
    let value = input.trim();
    if value.contains('/') || value.starts_with('@') {
        if let Ok(login) = channel_input(value) {
            return login;
        }
    }
    value.chars().take(100).collect()
}

impl Desk {
    pub(super) fn fetch_cards(&mut self, kind: FeedKind, more: bool) {
        if matches!(kind, FeedKind::WebRecommendations | FeedKind::WebHome) {
            self.request_web_recommendations();
            return;
        }
        let query = if kind == FeedKind::Hints {
            &self.browse.typed
        } else {
            &self.browse.query
        }
        .clone();
        let cards = self.browse.list(kind);
        if cards.loading || (more && cards.cursor.is_none()) {
            return;
        }
        let cursor = if more { cards.cursor.clone() } else { None };
        let followed = (kind == FeedKind::Related).then(|| {
            self.browse
                .following
                .items
                .iter()
                .take(24)
                .cloned()
                .collect::<Vec<_>>()
        });
        if kind == FeedKind::Following && !more {
            self.browse.related = Cards::default();
        }
        self.browse.token += 1;
        let token = self.browse.token;
        self.browse.list_mut(kind).begin(token, more);
        let category = self.browse.category.as_ref().map(|g| g.id.clone());
        if kind == FeedKind::Hints {
            self.browse.hint_worker = true;
        }
        self.job(move |s| {
            let page = match kind {
                FeedKind::Home => s.featured(cursor.as_deref()),
                FeedKind::WebRecommendations | FeedKind::WebHome => {
                    unreachable!("Website recommendations use WebView2")
                }
                FeedKind::Related => {
                    s.related_streams(followed.as_deref().unwrap_or_default(), cursor.as_deref())
                }
                FeedKind::Following => s.following(cursor.as_deref()),
                FeedKind::Search | FeedKind::Hints => s.search_channels(&query, cursor.as_deref()),
                FeedKind::Category => {
                    s.category_streams(category.as_deref().unwrap_or_default(), cursor.as_deref())
                }
            };
            Event::Browse(kind, token, reply(page))
        });
    }
    pub(super) fn fetch_categories(&mut self, feed: CategoryFeed, more: bool) {
        let list = self.browse.category_list(feed);
        if list.loading || (more && list.cursor.is_none()) {
            return;
        }
        let cursor = if more { list.cursor.clone() } else { None };
        if feed == CategoryFeed::Directory && !more {
            self.browse.catalog_visible = 24;
        }
        self.browse.token += 1;
        let token = self.browse.token;
        self.browse.category_list(feed).begin(token, more);
        let query = if feed == CategoryFeed::Hints {
            self.browse.category_hint_worker = true;
            self.browse.typed.clone()
        } else {
            self.browse.query.clone()
        };
        self.job(move |s| {
            let page = match feed {
                CategoryFeed::Directory => s.top_categories(cursor.as_deref()),
                CategoryFeed::Hints | CategoryFeed::Search => {
                    s.search_categories(&query, cursor.as_deref())
                }
            };
            Event::Categories(feed, token, reply(page))
        });
    }
    pub(super) fn open_categories_page(&mut self) {
        self.browse.popup = false;
        self.browse.catalog_visible = self.browse.catalog_visible.max(24);
        self.page = Page::Categories;
    }
    pub(super) fn open_catalog_search(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.open_categories_page();
            return;
        }
        self.browse.show_categories = true;
        self.submit_search(query);
    }
    pub(super) fn open_category(&mut self, game: CategoryCard) {
        self.browse.popup = false;
        self.browse.category_origin = match self.page {
            Page::Search | Page::Watch => self.page,
            _ => Page::Categories,
        };
        self.browse.category = Some(game);
        self.browse.category_streams = Cards::default();
        self.browse.category_visible = 24;
        self.page = Page::Category;
        self.fetch_cards(FeedKind::Category, false);
    }
    pub(super) fn update_hints(&mut self) {
        let term = search_term(&self.input);
        self.browse.popup = !term.is_empty();
        if self.browse.typed != term {
            self.browse.typed = term;
            self.browse.selected = None;
            self.browse.hints = Cards::default();
            self.browse.category_hints = Cards::default();
        }
        if self.browse.popup
            && (!self.browse.category_hints.loaded
                || (!self.searching_categories() && !self.browse.hints.loaded))
        {
            self.browse.deadline = Some(Instant::now() + Duration::from_millis(230));
        }
    }
    pub(super) fn searching_categories(&self) -> bool {
        matches!(self.page, Page::Categories | Page::Category)
            || (self.page == Page::Search && self.browse.show_categories)
    }
    pub(super) fn submit_search(&mut self, query: &str) {
        self.browse.popup = false;
        self.browse.selected = None;
        let term = search_term(query);
        if term.is_empty() {
            return;
        }
        if crate::OFFICIAL_ONLY && self.state.login.is_none() && !self.searching_categories() {
            if let Ok(login) = channel_input(query) {
                self.open_channel(&login);
                return;
            }
        }
        self.page = Page::Search;
        self.browse.query = term.clone();
        self.browse.search = Cards::default();
        self.browse.categories = Cards::default();
        if self.browse.typed == term
            && self.browse.category_hints.loaded
            && self.browse.category_hints.error.is_none()
        {
            self.browse.categories.items = self.browse.category_hints.items.clone();
            self.browse.categories.cursor = self.browse.category_hints.cursor.clone();
            self.browse.categories.loaded = true;
        }
        if self.browse.typed == term
            && self.browse.hints.loaded
            && self.browse.hints.error.is_none()
        {
            self.browse.search.items = self.browse.hints.items.clone();
            self.browse.search.cursor = self.browse.hints.cursor.clone();
            self.browse.search.loaded = true;
        } else if !self.browse.show_categories {
            self.fetch_cards(FeedKind::Search, false);
        }
    }
    pub(super) fn open_card(&mut self, card: &ChannelCard) {
        self.browse.popup = false;
        if card.live {
            self.open_channel(&card.login);
        } else {
            self.stop_media();
            if self.channel_login != card.login {
                self.channel_tab = ChannelTab::Home;
            }
            self.channel_login = card.login.clone();
            self.state.source = Source::Live;
            self.state.vod = None;
            self.state.qualities.clear();
            self.status = "Канал сейчас не в эфире".into();
            self.refresh_channel();
            self.page = Page::Channel;
        }
    }
    pub(super) fn connect_following(&mut self) {
        self.sign_in_for(Page::Following);
    }
    fn refresh_following(&mut self) {
        self.browse.token += 1;
        let token = self.browse.token;
        self.browse.following.request = token;
        self.browse.following.loading = true;
        let current = self.browse.following.items.clone();
        let count = self.browse.follow_read_count;
        self.job(move |s| Event::FollowRefresh(token, reply(s.refresh_following(current, count))));
    }

    pub(super) fn request_web_recommendations(&mut self) {
        self.browse.next_recommendations = None;
        self.browse.next_recommendation_status = None;
    }

    fn poll_recommendation_status(&mut self) {
        let browse = &mut self.browse;
        if browse.recommendation_status_request.is_some()
            || browse
                .next_recommendation_status
                .is_some_and(|next| next > Instant::now())
        {
            return;
        }
        let mut logins: Vec<_> = [
            FeedKind::WebRecommendations,
            FeedKind::WebHome,
            FeedKind::Related,
            FeedKind::Home,
        ]
        .into_iter()
        .flat_map(|kind| &browse.list(kind).items)
        .chain(browse.web_featured.iter())
        .filter(|card| card.live && !card.login.is_empty())
        .map(|card| card.login.clone())
        .collect();
        if logins.is_empty() {
            return;
        }
        logins.sort_unstable();
        logins.dedup();
        browse.token += 1;
        let token = browse.token;
        browse.recommendation_status_request = Some(token);
        self.job(move |services| {
            Event::RecommendationStatus(token, reply(services.offline_recommendations(&logins)))
        });
    }

    fn poll_web_recommendations(&mut self) {
        let browse = &mut self.browse;
        if crate::OFFICIAL_ONLY
            || self.page != Page::Home
            || self.fullscreen
            || self.window.is_minimized()
            || self.signing_out
            || self.state.auth_cancel.is_some()
            || (self.state.login.is_some() && self.web_profile.is_none())
        {
            browse.recommendation_view = None;
            return;
        }
        let now = Instant::now();
        if let Some(view) = browse.recommendation_view.as_mut() {
            if let Some((snapshot, finished)) = view.poll(now) {
                let complete = !snapshot.sidebar.is_empty()
                    && !snapshot.shelf.is_empty()
                    && snapshot.featured.is_some();
                let has_cards = !snapshot.sidebar.is_empty()
                    || !snapshot.shelf.is_empty()
                    || snapshot.featured.is_some();
                if snapshot.guest && self.web_profile.is_some() {
                    browse.reset_recommendations();
                    browse.web_guest = true;
                } else {
                    if !snapshot.sidebar.is_empty() {
                        browse.web_recommendations = Cards {
                            items: snapshot.sidebar,
                            loaded: true,
                            ..Default::default()
                        };
                    }
                    if !snapshot.shelf.is_empty() {
                        browse.web_home = Cards {
                            items: snapshot.shelf,
                            loaded: true,
                            ..Default::default()
                        };
                    }
                    if snapshot.featured.is_some() {
                        browse.web_featured = snapshot.featured;
                    }
                    if has_cards {
                        browse.web_guest = false;
                    }
                }
                if finished {
                    browse.recommendation_view = None;
                    browse.next_recommendations = Some(
                        now + if complete {
                            RECOMMENDATION_REFRESH_INTERVAL
                        } else {
                            RECOMMENDATION_RETRY_INTERVAL
                        },
                    );
                }
            }
        } else if browse.next_recommendations.is_none_or(|next| next <= now) {
            match RecommendationView::new(self.auth_window.handle(), self.web_profile) {
                Ok(view) => browse.recommendation_view = Some(view),
                Err(_) => {
                    browse.next_recommendations = Some(now + RECOMMENDATION_RETRY_INTERVAL);
                }
            }
        }
    }

    pub(super) fn poll_browse(&mut self) {
        self.poll_web_recommendations();
        if !self.fullscreen && !self.window.is_minimized() {
            self.poll_recommendation_status();
            let follows = self.services.can_read_follows();
            if follows && !self.browse.following.loaded && !self.browse.following.loading {
                self.fetch_cards(FeedKind::Following, false);
            } else if follows
                && !self.browse.following.loading
                && self
                    .browse
                    .next_follow_refresh
                    .is_some_and(|next| next <= Instant::now())
            {
                self.refresh_following();
            }
            if follows
                && !self.browse.following.items.is_empty()
                && !self.browse.related.loaded
                && !self.browse.related.loading
            {
                self.fetch_cards(FeedKind::Related, false);
            }
            if !self.browse.home.loaded && !self.browse.home.loading {
                self.fetch_cards(FeedKind::Home, false);
            }
        }
        let kind = match self.page {
            Page::Home => Some(FeedKind::Home),
            Page::Following if self.services.can_read_follows() => Some(FeedKind::Following),
            Page::Search if !self.browse.show_categories && !self.browse.query.is_empty() => {
                Some(FeedKind::Search)
            }
            Page::Category if self.browse.category.is_some() => Some(FeedKind::Category),
            _ => None,
        };
        if let Some(kind) = kind {
            let list = self.browse.list(kind);
            if !list.loading && !list.loaded {
                self.fetch_cards(kind, false);
            }
        }
        if self.page == Page::Categories
            && !self.browse.top_categories.loading
            && !self.browse.top_categories.loaded
        {
            self.fetch_categories(CategoryFeed::Directory, false);
        }
        if self.page == Page::Search
            && self.browse.show_categories
            && !self.browse.categories.loading
            && !self.browse.categories.loaded
        {
            self.fetch_categories(CategoryFeed::Search, false);
        }
        if self.browse.popup
            && !self.browse.hint_worker
            && !self.browse.category_hint_worker
            && self.browse.deadline.is_some_and(|t| Instant::now() >= t)
        {
            self.browse.deadline = None;
            if !self.searching_categories() && !self.browse.hints.loaded {
                self.fetch_cards(FeedKind::Hints, false);
            }
            if !self.browse.category_hints.loaded {
                self.fetch_categories(CategoryFeed::Hints, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn following_refresh_replaces_outdated_rows_and_keeps_sidebar_expansion() {
        let mut browse = Browse::default();
        browse.expand_sidebar(FeedKind::Following);
        browse.following.begin(1, false);
        let row = |login: &str| ChannelCard {
            login: login.into(),
            ..Default::default()
        };
        browse.finish(
            FeedKind::Following,
            1,
            Ok(CardPage {
                items: vec![row("before")],
                cursor: Some("first".into()),
            }),
        );
        assert_eq!(browse.follow_read_count, 24);
        browse.following.begin(2, true);
        browse.finish(
            FeedKind::Following,
            2,
            Ok(CardPage {
                items: vec![row("older")],
                cursor: None,
            }),
        );
        assert_eq!(browse.follow_read_count, 48);
        browse.following.request = 3;
        browse.following.loading = true;
        browse.finish_follow_refresh(3, Err("Temporary error".into()));
        assert_eq!(browse.following.items.len(), 2);
        assert!(!browse.following.loading);
        browse.following.request = 4;
        browse.finish_follow_refresh(
            4,
            Ok(CardPage {
                items: vec![row("new"), row("older")],
                cursor: Some("next".into()),
            }),
        );
        assert_eq!(
            browse
                .home_follows(10)
                .iter()
                .map(|card| card.login.as_str())
                .collect::<Vec<_>>(),
            ["new", "older"]
        );
        assert_eq!(browse.sidebar_limit(FeedKind::Following), 10);
        assert_eq!(browse.following.cursor.as_deref(), Some("next"));
        assert_eq!(browse.follow_read_count, 48);

        browse.invalidate_account();
        browse.finish_follow_refresh(
            4,
            Ok(CardPage {
                items: vec![row("stale")],
                cursor: None,
            }),
        );
        assert!(browse.following.items.is_empty());
    }
    #[test]
    fn top_categories_and_search_keep_independent_pages_and_discard_old_account_results() {
        let mut browse = Browse::default();
        for (token, feed) in [(1, CategoryFeed::Directory), (2, CategoryFeed::Search)] {
            browse.category_list(feed).begin(token, false);
            browse.finish_categories(
                feed,
                token,
                Ok(CategoryPage {
                    items: vec![CategoryCard {
                        id: token.to_string(),
                        ..Default::default()
                    }],
                    cursor: Some(format!("page-{token}")),
                }),
            );
        }
        assert_eq!(browse.top_categories.items[0].id, "1");
        assert_eq!(browse.categories.items[0].id, "2");
        assert_eq!(browse.top_categories.cursor.as_deref(), Some("page-1"));
        browse.category_list(CategoryFeed::Directory).begin(3, true);
        browse.invalidate_account();
        browse.finish_categories(CategoryFeed::Directory, 3, Err("old".into()));
        assert!(!browse.top_categories.loaded && browse.top_categories.error.is_none());
    }
    #[test]
    fn category_pages_ignore_superseded_searches_and_merge_by_twitch_id() {
        let mut list: Cards<CategoryCard> = Cards::default();
        let card = |id: &str| CategoryCard {
            id: id.to_owned(),
            name: "Chess".into(),
            image: String::new(),
        };
        list.begin(1, false);
        list.begin(2, false);
        list.finish(1, Err("stale".into()), |c| c.id.clone());
        assert!(list.loading && list.error.is_none());
        list.finish(
            2,
            Ok(CategoryPage {
                items: vec![card("743")],
                cursor: Some("next".into()),
            }),
            |c| c.id.clone(),
        );
        list.begin(3, true);
        list.finish(
            3,
            Ok(CategoryPage {
                items: vec![card("743"), card("511910411")],
                cursor: Some("next".into()),
            }),
            |c| c.id.clone(),
        );
        assert_eq!(
            list.items.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            ["743", "511910411"]
        );
        assert!(list.cursor.is_none());
    }
    #[test]
    fn appended_follow_page_moves_live_channels_before_existing_offline_channels() {
        let mut browse = Browse::default();
        let card = |login: &str, live| ChannelCard {
            login: login.into(),
            live,
            ..Default::default()
        };
        browse.following.begin(1, false);
        browse.finish(
            FeedKind::Following,
            1,
            Ok(CardPage {
                items: vec![card("offline1", false), card("live1", true)],
                cursor: Some("more".into()),
            }),
        );
        browse.following.begin(2, true);
        browse.finish(
            FeedKind::Following,
            2,
            Ok(CardPage {
                items: vec![
                    card("offline2", false),
                    card("live2", true),
                    card("live1", true),
                ],
                cursor: None,
            }),
        );
        assert_eq!(
            browse
                .following
                .items
                .iter()
                .map(|card| card.login.as_str())
                .collect::<Vec<_>>(),
            ["live1", "live2", "offline1", "offline2"]
        );
    }

    #[test]
    fn home_and_sidebar_use_real_follows_and_switch_to_public_after_account_change() {
        let channel = |login: &str, live| ChannelCard {
            login: login.into(),
            live,
            ..Default::default()
        };
        let mut browse = Browse::default();
        browse.following.items = vec![channel("offline", false), channel("followed", true)];
        browse.home.items = vec![channel("global", true), channel("followed", true)];
        browse.related.items = vec![
            channel("followed", true),
            channel("similar", true),
            channel("ended", false),
        ];
        assert_eq!(browse.home_follows(1)[0].login, "followed");
        assert!(!browse.home_follows(5)[1].live);
        let (kind, cards) = browse.recommendations(5);
        assert!(kind == FeedKind::Related);
        assert_eq!(
            cards.iter().map(|c| c.login.as_str()).collect::<Vec<_>>(),
            ["similar"]
        );
        browse.web_recommendations.items = vec![channel("site1", true), channel("site2", true)];
        browse.web_home.items = vec![channel("main1", true), channel("main2", true)];
        let (kind, cards) = browse.recommendations(5);
        assert!(kind == FeedKind::WebRecommendations);
        assert_eq!(
            cards.iter().map(|c| c.login.as_str()).collect::<Vec<_>>(),
            ["site1", "site2"]
        );
        let (kind, cards) = browse.home_recommendations(5);
        assert!(kind == FeedKind::WebHome);
        assert_eq!(
            cards.iter().map(|c| c.login.as_str()).collect::<Vec<_>>(),
            ["main1", "main2"]
        );
        browse.reset_recommendations();
        browse.related.items.retain(|c| c.login == "followed");
        let (kind, cards) = browse.recommendations(5);
        assert!(kind == FeedKind::Home);
        assert_eq!(cards.len(), 1);
        browse.related.request = 13;
        browse.invalidate_account();
        browse.finish(
            FeedKind::Related,
            13,
            Ok(CardPage {
                items: vec![channel("old", true)],
                cursor: None,
            }),
        );
        assert!(browse.related.items.is_empty() && browse.home_follows(5).is_empty());
        assert_eq!(browse.recommendations(5).1[0].login, "global");
    }

    #[test]
    fn confirmed_offline_channels_disappear_from_cached_recommendations() {
        let live = |login: &str| ChannelCard {
            login: login.into(),
            live: true,
            ..Default::default()
        };
        let mut browse = Browse::default();
        browse.web_recommendations.items = vec![live("on"), live("ended"), live("next")];
        browse.web_home.items = vec![live("ended")];
        browse.web_featured = Some(live("ended"));
        browse.related.items = vec![live("ended"), live("backup")];
        browse.recommendation_status_request = Some(1);
        browse.finish_recommendation_status(1, Ok(HashSet::from(["ended".into()])));
        assert_eq!(
            browse
                .recommendations(2)
                .1
                .iter()
                .map(|card| card.login.as_str())
                .collect::<Vec<_>>(),
            ["on", "next"]
        );
        assert_eq!(browse.home_recommendations(1).1[0].login, "backup");
        assert!(browse.featured_recommendation().is_none());

        browse.recommendation_status_request = Some(2);
        browse.finish_recommendation_status(2, Err("timeout".into()));
        assert!(browse.featured_recommendation().is_none());
        browse.recommendation_status_request = Some(3);
        browse.finish_recommendation_status(3, Ok(HashSet::new()));
        assert_eq!(browse.featured_recommendation().unwrap().login, "ended");
    }
    #[test]
    fn hints_reject_old_responses_and_following_is_cleared_on_account_change() {
        let mut b = Browse::default();
        b.hints.request = 4;
        b.finish(FeedKind::Hints, 3, Err("old query".into()));
        assert!(!b.hints.loaded);
        b.following.request = 5;
        b.invalidate_account();
        b.finish(FeedKind::Following, 5, Err("old account".into()));
        assert!(!b.following.loaded);
        assert_eq!(search_term("https://twitch.tv/example"), "example");
        assert_eq!(search_term(" Русский канал "), "Русский канал");
    }
}

#[cfg(test)]
#[test]
fn sidebar_groups_expand_and_collapse_independently() {
    let mut browse = Browse::default();
    assert_eq!(browse.sidebar_limit(FeedKind::Following), 5);
    browse.expand_sidebar(FeedKind::Following);
    assert_eq!(browse.sidebar_limit(FeedKind::Following), 10);
    assert_eq!(browse.sidebar_limit(FeedKind::WebRecommendations), 6);
    browse.expand_sidebar(FeedKind::WebRecommendations);
    assert_eq!(browse.sidebar_limit(FeedKind::Home), 10);
    browse.expand_sidebar(FeedKind::Related);
    assert_eq!(browse.sidebar_limit(FeedKind::Related), 15);

    browse.following.items.resize(10, ChannelCard::default());
    browse.following.cursor = Some("next".into());
    browse.collapse_sidebar(FeedKind::Following);
    assert_eq!(browse.sidebar_limit(FeedKind::Following), 5);
    assert_eq!(browse.sidebar_limit(FeedKind::Related), 15);
    assert_eq!(browse.following.items.len(), 10);
    assert_eq!(browse.following.cursor.as_deref(), Some("next"));

    browse.expand_sidebar(FeedKind::Following);
    browse.collapse_sidebar(FeedKind::Related);
    assert_eq!(browse.sidebar_limit(FeedKind::Following), 10);
    assert_eq!(browse.sidebar_limit(FeedKind::Home), 6);
    browse.invalidate_account();
    assert_eq!(browse.sidebar_limit(FeedKind::Following), 5);
    assert_eq!(browse.sidebar_limit(FeedKind::Home), 6);
}
