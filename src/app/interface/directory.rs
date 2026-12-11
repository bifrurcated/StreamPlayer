mod home;
use super::*;
use crate::app::browse::FeedKind;
use crate::services::discovery::ChannelCard;

fn viewers(n: u64) -> String {
    if n >= 1_000_000 {
        return crate::i18n::format(
            "{0} млн зрителей",
            &[crate::i18n::decimal(n as f64 / 1_000_000.)],
        );
    }
    if n >= 1000 {
        return crate::i18n::format(
            "{0} тыс. зрителей",
            &[crate::i18n::decimal(n as f64 / 1000.)],
        );
    }
    if crate::i18n::active().code != "ru" {
        return crate::i18n::format("Зрители: {0}", &[n.to_string()]);
    }
    let suffix = match (n % 100, n % 10) {
        (11..=14, _) => crate::i18n::text("зрителей"),
        (_, 1) => crate::i18n::text("зритель"),
        (_, 2..=4) => crate::i18n::text("зрителя"),
        _ => crate::i18n::text("зрителей"),
    };
    format!("{n} {suffix}")
}

fn lines(
    ui: &egui::Ui,
    pos: egui::Pos2,
    width: f32,
    text: &str,
    size: f32,
    color: Color32,
    rows: usize,
) -> f32 {
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        FontId::proportional(size),
        color,
        width.max(1.),
    );
    job.wrap.max_rows = rows;
    let galley = ui.painter().layout_job(job);
    let height = galley.size().y;
    ui.painter().galley(pos, galley, color);
    height
}

fn tag(ui: &egui::Ui, pos: egui::Pos2, text: &str, fill: Color32) {
    let text =
        ui.painter()
            .layout_no_wrap(text.to_owned(), FontId::proportional(12.), Color32::WHITE);
    let rect = Rect::from_min_size(pos, text.size() + egui::vec2(12., 4.));
    ui.painter().rect_filled(rect, 3., fill);
    ui.painter()
        .galley(rect.min + egui::vec2(6., 2.), text, Color32::WHITE);
}

fn preview(ui: &egui::Ui, art: &mut Artwork, rect: Rect, card: &ChannelCard) {
    let p = ui.painter();
    p.rect_filled(rect, 3., RAIL);
    if card.live {
        if !art.cover(ui, &card.image, rect) {
            Icon::Live.paint(
                p,
                Rect::from_center_size(rect.center(), Vec2::splat(30.)),
                FAINT,
            );
        }
        tag(
            ui,
            rect.min + egui::vec2(8., 8.),
            crate::i18n::text("В ЭФИРЕ"),
            LIVE_RED,
        );
        if let Some(n) = card.viewers {
            tag(
                ui,
                rect.left_bottom() + egui::vec2(8., -27.),
                &viewers(n),
                Color32::from_black_alpha(210),
            );
        }
    } else {
        let side = (rect.height() * 0.62).min(82.);
        let avatar = Rect::from_center_size(rect.center(), Vec2::splat(side));
        if !art.cover(ui, &card.avatar, avatar) {
            Icon::Channel.paint(p, avatar.shrink(side * 0.2), FAINT);
        }
        tag(
            ui,
            rect.min + egui::vec2(8., 8.),
            crate::i18n::text("ОФЛАЙН"),
            PANEL,
        );
    }
}

fn featured(ui: &mut egui::Ui, art: &mut Artwork, card: &ChannelCard) -> bool {
    let width = ui.available_width();
    let photo_width = (width * 0.63).min(740.);
    let height = (photo_width * 9. / 16.).clamp(178., 345.);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    ui.painter().rect_filled(rect, 6., PANEL);
    let photo = Rect::from_min_size(rect.min, egui::vec2(photo_width, height));
    preview(ui, art, photo, card);
    let x = photo.right() + 18.;
    let w = rect.right() - x - 18.;
    let mut y = rect.top() + 17.;
    let channel = channel_display_name(ui.ctx(), &card.name, &card.login);
    y += lines(ui, egui::pos2(x, y), w, channel, 17., ACCENT, 1) + 6.;
    if !card.game.is_empty() {
        y += lines(ui, egui::pos2(x, y), w, &card.game, 14., FAINT, 1) + 8.;
    }
    let action = Rect::from_min_size(egui::pos2(x, rect.bottom() - 44.), egui::vec2(135., 31.));
    let font_size = if height > 220. { 23. } else { 19. };
    let rows = ((action.top() - y - 8.) / (font_size * 1.35))
        .floor()
        .clamp(1., 4.) as usize;
    lines(ui, egui::pos2(x, y), w, &card.title, font_size, TEXT, rows);
    ui.painter().rect_filled(
        action,
        4.,
        if response.hovered() {
            Color32::from_rgb(155, 88, 255)
        } else {
            PURPLE
        },
    );
    Icon::Play.paint(
        ui.painter(),
        Rect::from_center_size(action.left_center() + egui::vec2(17., 0.), Vec2::splat(15.)),
        Color32::WHITE,
    );
    ui.painter().text(
        action.left_center() + egui::vec2(31., 0.),
        egui::Align2::LEFT_CENTER,
        crate::i18n::text("Смотреть эфир"),
        FontId::proportional(14.),
        Color32::WHITE,
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn tile_grid(ui: &mut egui::Ui, art: &mut Artwork, cards: &[&ChannelCard]) -> Option<ChannelCard> {
    let gap = 14.;
    let cols = (((ui.available_width() + gap) / (229. + gap)).floor() as usize).clamp(1, 6);
    let width = ((ui.available_width() - (cols - 1) as f32 * gap) / cols as f32).max(1.);
    let mut opened = None;
    for row in cards.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for &card in row {
                if channel_tile(ui, art, card, width) {
                    opened = Some(card.clone());
                }
            }
        });
    }
    opened
}

fn channel_tile(ui: &mut egui::Ui, art: &mut Artwork, card: &ChannelCard, width: f32) -> bool {
    let h = width * 9. / 16.;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, h + 71.), Sense::click());
    if ui.is_rect_visible(rect) {
        let photo = Rect::from_min_size(rect.min, egui::vec2(width, h));
        preview(ui, art, photo, card);
        let mut pos = photo.left_bottom() + egui::vec2(0., 7.);
        if card.live {
            let avatar = Rect::from_min_size(pos, Vec2::splat(31.));
            if !art.cover(ui, &card.avatar, avatar) {
                ui.painter().circle_filled(avatar.center(), 15., RAIL);
                Icon::User.paint(ui.painter(), avatar.shrink(5.), FAINT);
            }
            pos.x += 39.;
        }
        let w = rect.right() - pos.x;
        let channel = channel_display_name(ui.ctx(), &card.name, &card.login);
        let title = if card.live && !card.title.is_empty() {
            &card.title
        } else {
            channel
        };
        pos.y += lines(
            ui,
            pos,
            w,
            title,
            15.,
            if response.hovered() { ACCENT } else { TEXT },
            1,
        ) + 1.;
        if title != channel {
            pos.y += lines(ui, pos, w, channel, 14., FAINT, 1);
        }
        if !card.game.is_empty() {
            lines(ui, pos, w, &card.game, 13., FAINT, 1);
        }
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if card.live && !card.title.is_empty() {
            &card.title
        } else {
            &card.name
        })
        .clicked()
}

impl Desk {
    fn categories_page(&mut self, ui: &mut egui::Ui) {
        let mut request = None;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(crate::i18n::text("Категории"))
                    .size(29.)
                    .strong(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !self.browse.top_categories.loading,
                        egui::Button::new(crate::i18n::text("Обновить")),
                    )
                    .clicked()
                {
                    request = Some(false);
                }
            });
        });
        ui.add_space(8.);
        let search = ui
            .horizontal(|ui| {
                let (bounds, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width().min(380.), 36.),
                    Sense::hover(),
                );
                let (input, click) = search_field(
                    ui,
                    bounds,
                    egui::Id::new("catalog-search"),
                    &mut self.browse.catalog_input,
                    crate::i18n::text("Найти категорию"),
                    Some(crate::i18n::text("Найти категорию")),
                );
                let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                (enter || click) && !self.browse.catalog_input.trim().is_empty()
            })
            .inner;
        if search {
            let query = std::mem::take(&mut self.browse.catalog_input);
            self.open_catalog_search(&query);
            return;
        }
        ui.add_space(14.);
        let guest = self.state.login.is_none();
        let mut connect = false;
        let opened = egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_with_keys(ui, "category-directory", ScrollKeys::Page, |ui| {
                let feed = &self.browse.top_categories;
                let total = feed.items.len();
                let visible = if guest {
                    self.browse.catalog_visible.min(total)
                } else {
                    total
                };
                let category = categories_grid(ui, &mut self.art, &feed.items[..visible]);
                if visible < total {
                    if pagination_tail(ui, crate::i18n::text("Загружаем категории…"))
                    {
                        self.browse.catalog_visible = (visible + 24).min(total);
                        ui.ctx().request_repaint();
                    }
                } else {
                    request = page_status(
                        ui,
                        feed,
                        crate::i18n::text("Загружаем категории…"),
                        crate::i18n::text("В каталоге пока нет категорий."),
                    )
                    .or(request);
                    if guest
                        && total >= crate::services::discovery::GUEST_CATEGORY_LIMIT
                        && feed.cursor.is_none()
                        && !feed.loading
                        && feed.error.is_none()
                    {
                        connect = ui
                            .link(crate::i18n::text("Войти для просмотра полного каталога"))
                            .clicked();
                    }
                }
                category
            })
            .inner;
        if let Some(category) = opened {
            self.open_category(category);
        } else if connect {
            self.sign_in_for(Page::Categories);
        } else if let Some(more) = request {
            self.fetch_categories(browse::CategoryFeed::Directory, more);
        }
    }

    pub(super) fn directory_page(&mut self, ui: &mut egui::Ui) {
        if self.page == Page::Home {
            self.home_page(ui);
            return;
        }
        if self.page == Page::Categories {
            self.categories_page(ui);
            return;
        }
        let (kind, heading) = match self.page {
            Page::Following => (
                FeedKind::Following,
                crate::i18n::text("Отслеживаемые каналы").to_owned(),
            ),
            Page::Search => (
                FeedKind::Search,
                crate::i18n::text("Результаты поиска").to_owned(),
            ),
            Page::Category => (
                FeedKind::Category,
                self.browse
                    .category
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_default(),
            ),
            _ => return,
        };
        let following = matches!(self.page, Page::Following);
        let access = !following || self.services.can_read_follows();
        let mut requested = None;
        let mut opened = None;
        let mut category = None;
        let mut connect = false;
        let salt = (
            "directory",
            &heading,
            (kind == FeedKind::Search).then(|| self.browse.query.clone()),
            kind == FeedKind::Search && self.browse.show_categories,
            self.browse
                .category
                .as_ref()
                .filter(|_| kind == FeedKind::Category)
                .map(|g| g.id.clone()),
        );
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_with_keys(ui, salt, ScrollKeys::Page, |ui| {
                if kind == FeedKind::Category {
                    let origin = self.browse.category_origin;
                    let back = crate::i18n::text(match origin {
                        Page::Watch => "‹  К просмотру",
                        Page::Categories => "‹  К категориям",
                        _ => "‹  К результатам поиска",
                    });
                    if ui.link(back).clicked() {
                        self.page = origin;
                        return;
                    }
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&heading).size(29.).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if access
                            && ui
                                .add_enabled(
                                    !(if kind == FeedKind::Search && self.browse.show_categories {
                                        self.browse.categories.loading
                                    } else {
                                        self.browse.list(kind).loading
                                    }),
                                    egui::Button::new(crate::i18n::text("Обновить")),
                                )
                                .clicked()
                        {
                            requested = Some(false);
                        }
                    });
                });
                if self.page == Page::Search && !self.browse.query.is_empty() {
                    secondary(
                        ui,
                        crate::i18n::format("По запросу «{0}»", &[self.browse.query.to_string()]),
                    );
                    ui.horizontal(|ui| {
                        ui.spacing_mut().button_padding = egui::vec2(11., 6.);
                        for (categories, label) in [
                            (false, crate::i18n::text("Каналы")),
                            (true, crate::i18n::text("Категории")),
                        ] {
                            let active = self.browse.show_categories == categories;
                            let text = RichText::new(label).size(16.).strong().color(if active {
                                ACCENT
                            } else {
                                TEXT
                            });
                            let tab = ui.selectable_label(active, text);
                            if active {
                                ui.painter().hline(
                                    tab.rect.x_range(),
                                    tab.rect.bottom(),
                                    Stroke::new(2_f32, PURPLE),
                                );
                            }
                            if tab.clicked() {
                                self.browse.show_categories = categories;
                                self.browse.selected = None;
                                self.browse.popup = false;
                            }
                        }
                    });
                    if self.browse.show_categories {
                        ui.add_space(12.);
                        let feed = &self.browse.categories;
                        category = categories_grid(ui, &mut self.art, &feed.items);
                        requested = page_status(
                            ui,
                            feed,
                            crate::i18n::text("Загружаем категории…"),
                            crate::i18n::text("Категории не найдены."),
                        )
                        .or(requested);
                        return;
                    }
                }
                if kind == FeedKind::Category {
                    secondary(ui, crate::i18n::text("Прямые трансляции"));
                }
                ui.add_space(12.);
                if !access {
                    let guest = self.state.login.is_none();
                    ui.label(if guest {
                        crate::i18n::text("Войдите в Twitch, чтобы увидеть отслеживаемые каналы.")
                    } else {
                        crate::i18n::text(
                            "Разрешите Stream Player читать список отслеживаемых каналов.",
                        )
                    });
                    connect = primary(
                        ui,
                        if guest {
                            crate::i18n::text("Войти в Twitch")
                        } else {
                            crate::i18n::text("Обновить разрешения")
                        },
                    )
                    .clicked();
                    return;
                }
                let feed = self.browse.list(kind);
                let guest_category = kind == FeedKind::Category && self.state.login.is_none();
                let total = feed.items.len();
                let visible = if guest_category {
                    self.browse.category_visible.min(total)
                } else {
                    total
                };
                opened = tile_grid(
                    ui,
                    &mut self.art,
                    &feed.items[..visible].iter().collect::<Vec<_>>(),
                );
                let empty = match self.page {
                    Page::Search => {
                        crate::i18n::text("Каналы не найдены. Попробуйте другое название.")
                    }
                    Page::Following => crate::i18n::text("Вы пока не отслеживаете каналы."),
                    _ => crate::i18n::text("Сейчас нет доступных трансляций."),
                };
                if visible < total {
                    if pagination_tail(ui, crate::i18n::text("Загружаем каналы…"))
                    {
                        self.browse.category_visible = (visible + 24).min(total);
                        ui.ctx().request_repaint();
                    }
                } else {
                    requested =
                        page_status(ui, feed, crate::i18n::text("Загружаем каналы…"), empty)
                            .or(requested);
                    if guest_category && total >= crate::services::discovery::GUEST_CATEGORY_LIMIT {
                        connect = ui
                            .link(crate::i18n::text("Войти для просмотра полного каталога"))
                            .clicked();
                    }
                }
                ui.add_space(12.);
            });
        if let Some(card) = opened {
            self.open_card(&card);
        } else if let Some(game) = category {
            self.open_category(game);
        } else if connect {
            if kind == FeedKind::Category {
                self.sign_in_for(Page::Category);
            } else {
                self.connect_following();
            }
        } else if let Some(more) = requested {
            if kind == FeedKind::Search && self.browse.show_categories {
                self.fetch_categories(browse::CategoryFeed::Search, more);
            } else {
                self.fetch_cards(kind, more);
            }
        }
    }
}

fn page_status<T>(
    ui: &mut egui::Ui,
    feed: &browse::Cards<T>,
    loading: &str,
    empty: &str,
) -> Option<bool> {
    if let Some(error) = &feed.error {
        ui.add(egui::Label::new(RichText::new(error).color(FAINT)).wrap());
        if ui.button(crate::i18n::text("Повторить")).clicked() {
            return Some(feed.cursor.is_some());
        }
    } else if feed.loading {
        ui.horizontal(|ui| {
            ui.spinner();
            secondary(ui, loading);
        });
    } else if feed.cursor.is_some() {
        return pagination_tail(ui, loading).then_some(true);
    } else if feed.loaded && feed.items.is_empty() {
        secondary(ui, empty);
    }
    None
}

fn categories_grid(
    ui: &mut egui::Ui,
    art: &mut Artwork,
    categories: &[crate::services::discovery::CategoryCard],
) -> Option<crate::services::discovery::CategoryCard> {
    let gap = 12.;
    let columns = ((ui.available_width() + gap) / (146. + gap))
        .floor()
        .clamp(1., 8.) as usize;
    let width =
        ((ui.available_width() - (columns - 1) as f32 * gap) / columns as f32).clamp(1., 208.);
    let mut clicked = None;
    for row in categories.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for game in row {
                let (rect, response) = ui
                    .allocate_exact_size(egui::vec2(width, width * 4. / 3. + 39.), Sense::click());
                if ui.is_rect_visible(rect) {
                    let cover = Rect::from_min_size(rect.min, egui::vec2(width, width * 4. / 3.));
                    if !art.cover(ui, &game.image, cover) {
                        ui.painter().rect_filled(cover, 3., RAIL);
                    }
                    lines(
                        ui,
                        cover.left_bottom() + egui::vec2(0., 4.),
                        width,
                        &game.name,
                        15.,
                        if response.hovered() { ACCENT } else { TEXT },
                        2,
                    );
                }
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &game.name)
                });
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(&game.name)
                    .clicked()
                {
                    clicked = Some(game.clone());
                }
            }
        });
    }
    clicked
}
