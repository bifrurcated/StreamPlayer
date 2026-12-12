use super::*;
use crate::app::{browse::Browse, interface::navigation::channel_row};

impl Desk {
    pub(super) fn home_page(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_with_keys(ui, "home-feeds", ScrollKeys::Page, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(crate::i18n::text("Главная"))
                            .size(29.)
                            .strong(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let busy = [FeedKind::Home, FeedKind::Following]
                            .iter()
                            .any(|k| self.browse.list(*k).loading);
                        if ui
                            .add_enabled(!busy, egui::Button::new(crate::i18n::text("Обновить")))
                            .clicked()
                        {
                            self.fetch_cards(FeedKind::Home, false);
                            self.request_web_recommendations();
                            if self.services.can_read_follows() {
                                self.fetch_cards(FeedKind::Following, false);
                            }
                        }
                    });
                });
                ui.add_space(12.);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(crate::i18n::text("Отслеживаемые каналы"))
                            .size(20.)
                            .strong(),
                    );
                    if self.services.can_read_follows()
                        && ui.link(crate::i18n::text("Смотреть все")).clicked()
                    {
                        self.page = Page::Following;
                    }
                });
                if !self.services.can_read_follows() {
                    let guest = self.state.login.is_none();
                    secondary(
                        ui,
                        if guest {
                            crate::i18n::text("Войдите, чтобы увидеть свои каналы.")
                        } else {
                            crate::i18n::text("Stream Player нужен доступ к отслеживаемым каналам.")
                        },
                    );
                    if ui
                        .link(if guest {
                            crate::i18n::text("Войти в Twitch")
                        } else {
                            crate::i18n::text("Обновить разрешения")
                        })
                        .clicked()
                    {
                        self.sign_in_for(Page::Home);
                    }
                } else {
                    self.home_feed_status(
                        ui,
                        FeedKind::Following,
                        crate::i18n::text("Отслеживаемых каналов пока нет."),
                    );
                    let slots =
                        ((ui.available_width() + 14.) / 243.).floor().clamp(2., 6.) as usize;
                    let followed = self.browse.home_follows(slots);
                    if let Some(card) = tile_grid(ui, &mut self.art, &followed) {
                        self.open_card(&card);
                    }
                }
                if !crate::OFFICIAL_ONLY
                    && self.state.login.is_some()
                    && (self.web_profile.is_none() || self.browse.web_guest)
                    && ui.link(crate::i18n::text("Войти в Twitch")).clicked()
                {
                    self.sign_in_for(Page::Home);
                }
                if let Some(card) = self
                    .browse
                    .featured_recommendation()
                    .filter(|_| ui.available_width() >= 540.)
                {
                    ui.add_space(16.);
                    if featured(ui, &mut self.art, card) {
                        self.open_card(&card.clone());
                        return;
                    }
                }
                ui.add_space(16.);
                ui.label(
                    RichText::new(crate::i18n::text("Рекомендуемые каналы"))
                        .size(20.)
                        .strong(),
                );
                if self.browse.list(FeedKind::WebHome).items.is_empty()
                    && self.browse.list(FeedKind::Related).error.is_some()
                {
                    self.home_feed_status(ui, FeedKind::Related, "");
                }
                let limit = self.browse.home_visible.max(12);
                let (kind, cards) = self.browse.home_recommendations(limit + 1);
                let has_hidden = cards.len() > limit;
                let cards = &cards[..cards.len().min(limit)];
                if cards.is_empty() {
                    if self.browse.list(FeedKind::Related).loading {
                        ui.spinner();
                    } else {
                        self.home_feed_status(
                            ui,
                            FeedKind::Home,
                            crate::i18n::text("Сейчас нет других рекомендованных эфиров."),
                        );
                    }
                    return;
                }
                if kind == FeedKind::Related {
                    secondary(
                        ui,
                        crate::i18n::text("По категориям ваших отслеживаемых каналов"),
                    );
                } else if kind == FeedKind::Home {
                    secondary(ui, crate::i18n::text("Общая подборка Twitch"));
                }
                ui.add_space(5.);
                let mut open = None;
                let tiles = if self.browse.featured_recommendation().is_none()
                    && kind != FeedKind::WebHome
                    && ui.available_width() >= 540.
                {
                    if featured(ui, &mut self.art, cards[0]) {
                        open = Some(cards[0].clone());
                    }
                    ui.add_space(12.);
                    &cards[1..]
                } else {
                    &cards[..]
                };
                if let Some(card) = tile_grid(ui, &mut self.art, tiles).or(open) {
                    self.open_card(&card);
                } else if has_hidden {
                    if pagination_tail(ui, crate::i18n::text("Загружаем эфиры…")) {
                        self.browse.home_visible = limit + 12;
                        ui.ctx().request_repaint();
                    }
                } else if let Some(more) = page_status(
                    ui,
                    self.browse.list(kind),
                    crate::i18n::text("Загружаем эфиры…"),
                    "",
                ) {
                    self.fetch_cards(kind, more);
                }
            });
    }

    fn home_feed_status(&mut self, ui: &mut egui::Ui, kind: FeedKind, empty: &str) {
        let feed = self.browse.list(kind);
        if let Some(message) = &feed.error {
            secondary(ui, message);
            if ui.button(crate::i18n::text("Повторить")).clicked() {
                self.fetch_cards(kind, false);
            }
        } else if feed.loading || !feed.loaded {
            ui.spinner();
        } else if (feed.items.is_empty() || kind == FeedKind::Home) && !empty.is_empty() {
            secondary(ui, empty);
        }
    }

    pub(in crate::app::interface) fn sidebar_channels(
        &mut self,
        ui: &mut egui::Ui,
        expanded: bool,
    ) {
        ui.add_space(8.);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_with_keys(ui, "sidebar-channels", ScrollKeys::Pane, |ui| {
                let mut opened = None;
                let mut hovered = None;
                let mut missing_avatars = Vec::new();
                let now = Instant::now();
                self.browse
                    .sidebar_avatars
                    .retain(|_, (expires, _)| *expires > now);
                let mut load = Vec::new();
                let mut expand = Vec::new();
                let mut collapse = None;
                let limit = |group| {
                    if expanded {
                        self.browse.sidebar_limit(group)
                    } else {
                        Browse::sidebar_default_limit(group)
                    }
                };
                let followed = self.browse.home_follows(limit(FeedKind::Following) + 1);
                let (kind, recommended) = self.browse.recommendations(limit(FeedKind::Related) + 1);
                for (group, heading, cards) in [
                    (
                        FeedKind::Following,
                        crate::i18n::text("Отслеживаемые каналы"),
                        followed,
                    ),
                    (
                        kind,
                        if kind != FeedKind::Home {
                            crate::i18n::text("Рекомендуемые каналы")
                        } else {
                            crate::i18n::text("Подборка Twitch")
                        },
                        recommended,
                    ),
                ] {
                    let limit = limit(group);
                    let default_limit = Browse::sidebar_default_limit(group);
                    let has_hidden = cards.len() > limit;
                    let available = cards.len().min(limit);
                    let feed = self.browse.list(group);
                    if cards.is_empty()
                        && (!expanded
                            || (group == FeedKind::Following && !self.services.can_read_follows()))
                    {
                        continue;
                    }
                    ui.separator();
                    let heading = expanded.then(|| {
                        ui.add_space(3.);
                        ui.add(
                            egui::Label::new(RichText::new(heading).size(15.).strong().color(TEXT))
                                .wrap(),
                        )
                    });
                    if cards.is_empty() {
                        if let Some(error) = &feed.error {
                            if ui
                                .link(crate::i18n::text("Повторить загрузку"))
                                .on_hover_text(error)
                                .clicked()
                            {
                                load.push((group, feed.cursor.is_some()));
                            }
                        } else if feed.loading || !feed.loaded {
                            ui.spinner();
                        } else {
                            secondary(ui, crate::i18n::text("Каналов пока нет"));
                        }
                    }
                    for card in cards.into_iter().take(limit) {
                        let profile = self
                            .state
                            .channel
                            .as_ref()
                            .filter(|channel| channel.login == card.login)
                            .map_or("", |channel| channel.avatar_url.as_str());
                        let cached = self.browse.sidebar_avatars.get(&card.login);
                        let shelf = self
                            .browse
                            .list(FeedKind::WebHome)
                            .items
                            .iter()
                            .find(|other| other.login == card.login)
                            .map_or("", |other| other.avatar.as_str());
                        let avatar = [
                            profile,
                            card.avatar.as_str(),
                            shelf,
                            cached.map_or("", |(_, url)| url.as_str()),
                        ]
                        .into_iter()
                        .find(|url| !url.is_empty() && !self.art.failed(url));
                        if avatar.is_none()
                            && cached.is_none()
                            && ui.next_widget_position().y <= ui.clip_rect().bottom()
                            && ui.next_widget_position().y + 42. >= ui.clip_rect().top()
                            && !missing_avatars.contains(&card.login)
                        {
                            missing_avatars.push(card.login.clone());
                        }
                        let row = channel_row(
                            ui,
                            &mut self.art,
                            card,
                            avatar.unwrap_or(&card.avatar),
                            false,
                            true,
                        );
                        if row.clicked() {
                            opened = Some(card.clone());
                        } else if row.hovered() && card.live && !self.browse.popup {
                            hovered = Some((row, card.clone()));
                        }
                    }
                    if let Some(heading) = heading.filter(|_| available > 0) {
                        ui.horizontal_wrapped(|ui| {
                            let more = if !has_hidden && feed.loading {
                                ui.spinner();
                                false
                            } else if let Some(error) = feed.error.as_ref().filter(|_| !has_hidden)
                            {
                                ui.link(crate::i18n::text("Повторить загрузку"))
                                    .on_hover_text(error)
                                    .clicked()
                            } else if has_hidden || feed.cursor.is_some() {
                                if limit == default_limit {
                                    ui.link(crate::i18n::text("Показать ещё")).clicked()
                                } else {
                                    pagination_tail(ui, crate::i18n::text("Загружаем…"))
                                }
                            } else {
                                false
                            };
                            if more {
                                if available >= limit || limit == default_limit {
                                    expand.push(group);
                                }
                                if !has_hidden {
                                    load.push((group, feed.cursor.is_some()));
                                }
                            }
                            if limit > default_limit {
                                let hide = ui.link(crate::i18n::text("Скрыть"));
                                let hide = if group == FeedKind::Following {
                                    hide.on_hover_text(crate::i18n::text(
                                        "Показать первые пять каналов",
                                    ))
                                } else {
                                    hide
                                };
                                if hide.clicked() {
                                    collapse = Some(group);
                                    heading.scroll_to_me(Some(Align::Min));
                                }
                            }
                        });
                    }
                }
                if !missing_avatars.is_empty() {
                    // Limit public-profile lookups to the visible rows, and don't
                    // enqueue the same avatar again while the worker is running.
                    for login in &missing_avatars {
                        self.browse.sidebar_avatars.insert(
                            login.clone(),
                            (now + Duration::from_secs(120), String::new()),
                        );
                    }
                    self.job(move |services| {
                        Event::SidebarAvatars(services.sidebar_avatars(missing_avatars))
                    });
                }
                if let Some(card) = opened {
                    self.open_card(&card);
                } else {
                    if let Some((row, card)) = hovered {
                        self.sidebar_stream_hint(&row, &card);
                    }
                    for group in expand.into_iter().filter(|group| Some(*group) != collapse) {
                        self.browse.expand_sidebar(group);
                        ui.ctx().request_repaint();
                    }
                    if let Some(group) = collapse {
                        self.browse.collapse_sidebar(group);
                    }
                    for (group, more) in load
                        .into_iter()
                        .filter(|(group, _)| Some(*group) != collapse)
                    {
                        self.fetch_cards(group, more);
                    }
                }
            });
    }
}
