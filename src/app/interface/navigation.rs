use super::*;
use crate::services::discovery::{CategoryCard, ChannelCard};

const MAX_HINTS: usize = 5;

#[derive(Clone)]
enum Suggestion {
    Channel(ChannelCard),
    Category(CategoryCard),
}

fn suggestions(browse: &browse::Browse, categories_only: bool) -> Vec<Suggestion> {
    if categories_only {
        return browse
            .category_hints
            .items
            .iter()
            .take(MAX_HINTS)
            .cloned()
            .map(Suggestion::Category)
            .collect();
    }
    let category_slots =
        (MAX_HINTS - browse.hints.items.len().min(3)).min(browse.category_hints.items.len());
    browse
        .hints
        .items
        .iter()
        .take(MAX_HINTS - category_slots)
        .cloned()
        .map(Suggestion::Channel)
        .chain(
            browse
                .category_hints
                .items
                .iter()
                .take(category_slots)
                .cloned()
                .map(Suggestion::Category),
        )
        .collect()
}

#[cfg(test)]
#[test]
fn suggestions_put_channels_first_and_leave_room_for_categories() {
    let mut browse = browse::Browse::default();
    for i in 0..5 {
        browse.hints.items.push(ChannelCard {
            login: format!("channel{i}"),
            ..Default::default()
        });
        browse.category_hints.items.push(CategoryCard {
            id: i.to_string(),
            ..Default::default()
        });
    }
    let mixed = suggestions(&browse, false);
    assert!(matches!(
        mixed.as_slice(),
        [
            Suggestion::Channel(_),
            Suggestion::Channel(_),
            Suggestion::Channel(_),
            Suggestion::Category(_),
            Suggestion::Category(_)
        ]
    ));
    let filtered = suggestions(&browse, true);
    assert_eq!(filtered.len(), MAX_HINTS);
    assert!(filtered
        .iter()
        .all(|item| matches!(item, Suggestion::Category(_))));
    browse.hints.items.clear();
    assert_eq!(suggestions(&browse, false).len(), MAX_HINTS);
}

fn category_row(
    ui: &mut egui::Ui,
    art: &mut Artwork,
    category: &CategoryCard,
    selected: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.), Sense::click());
    if selected || response.hovered() {
        ui.painter().rect_filled(rect, 4., RIM);
    }
    let art_rect = Rect::from_center_size(
        rect.left_center() + egui::vec2(19., 0.),
        egui::vec2(23., 31.),
    );
    if !art.cover(ui, &category.image, art_rect) {
        ui.painter().rect_filled(art_rect, 2., RIM);
    }
    row_labels(
        ui,
        rect,
        &category.name,
        crate::i18n::text("Категория"),
        15.,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn channel_row(
    ui: &mut egui::Ui,
    art: &mut Artwork,
    card: &ChannelCard,
    avatar_url: &str,
    selected: bool,
    show_viewers: bool,
) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 42.), Sense::click());
    let viewers = card.viewers.filter(|_| show_viewers && card.live);
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let response = if show_viewers && !card.live {
        response.on_hover_text(format!(
            "{} · {}",
            card.name,
            viewers.map_or_else(
                || if card.live {
                    crate::i18n::text("В эфире").into()
                } else {
                    crate::i18n::text("Не в эфире").into()
                },
                |n| crate::i18n::format("{0} зрителей", &[super::channel_page::number(n)]),
            )
        ))
    } else {
        response
    };
    if selected || response.hovered() {
        ui.painter().rect_filled(rect, 4., RIM);
    }
    let center = rect.left_center() + egui::vec2(19., 0.);
    // Keep a stable row while the real channel avatar downloads.
    let avatar = Rect::from_center_size(center, Vec2::splat(28.));
    let mut pic = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(avatar)
            .layout(Layout::top_down(Align::Min)),
    );
    if art.image(&mut pic, avatar_url, 28.).is_none() {
        ui.painter()
            .circle_filled(center, 14., Color32::from_rgb(76, 51, 109));
        ui.painter().text(
            center,
            egui::Align2::CENTER_CENTER,
            card.login
                .chars()
                .next()
                .unwrap_or('?')
                .to_ascii_uppercase(),
            FontId::proportional(13.),
            TEXT,
        );
    }
    if width < 64. {
        if card.live {
            ui.painter()
                .circle_filled(avatar.right_bottom() - egui::vec2(2., 2.), 3.5, LIVE_RED);
        }
        return response;
    }
    let sub = if !card.game.is_empty() {
        &card.game
    } else if card.live {
        crate::i18n::text("В эфире")
    } else {
        crate::i18n::text("Не в эфире")
    };
    let name = channel_display_name(ui.ctx(), &card.name, &card.login);
    let mut gutter = 15.;
    if card.live {
        let painter = ui.painter();
        let mut dot = rect.right_center() - egui::vec2(7., 0.);
        if let Some(count) = viewers.filter(|_| width >= 135.) {
            let text = if width >= 200. || count < 1000 {
                super::channel_page::number(count)
            } else {
                crate::i18n::format("{0} тыс.", &[crate::i18n::decimal(count as f64 / 1000.)])
            };
            let label = painter.layout_no_wrap(text, FontId::proportional(13.), TEXT);
            let label_width = label.size().x;
            if label_width + 78. < width {
                let edge = rect.right() - 9.;
                let y = rect.center().y - label.size().y / 2.;
                painter.galley(egui::pos2(edge - label_width, y), label, TEXT);
                dot.x = edge - label_width - 8.;
                gutter = rect.right() - dot.x + 8.;
            }
        }
        painter.circle_filled(dot, 3.5, LIVE_RED);
    }
    row_labels(ui, rect, name, sub, gutter);
    response
}

fn row_labels(ui: &egui::Ui, rect: Rect, name: &str, subtitle: &str, gutter: f32) {
    let x = rect.left() + 41.;
    let text_rect = Rect::from_min_max(
        egui::pos2(x, rect.top()),
        egui::pos2(rect.right() - gutter, rect.bottom()),
    );
    let painter = ui.painter().with_clip_rect(text_rect);
    for (text, y, size, color) in [(name, -9., 15., TEXT), (subtitle, 9., 13., FAINT)] {
        let mut label = egui::text::LayoutJob::simple(
            text.to_owned(),
            FontId::proportional(size),
            color,
            text_rect.width(),
        );
        label.wrap.max_rows = 1;
        label.wrap.break_anywhere = true;
        let line = painter.layout_job(label);
        let pos = egui::pos2(x, rect.center().y + y - line.size().y * 0.5);
        painter.galley(pos, line, color);
    }
}

impl Desk {
    pub(in crate::app::interface) fn sidebar_stream_hint(
        &mut self,
        response: &egui::Response,
        card: &ChannelCard,
    ) {
        let ctx = &response.ctx;
        let delay = 0.3 - ctx.input(|i| i.pointer.time_since_last_movement());
        if delay > 0. {
            ctx.request_repaint_after(Duration::from_secs_f32(delay));
            return;
        }

        let title = std::iter::once(&card.title)
            .chain(
                self.browse
                    .list(browse::FeedKind::WebHome)
                    .items
                    .iter()
                    .filter(|other| other.login == card.login)
                    .map(|other| &other.title),
            )
            .find(|title| !title.trim().is_empty());
        let now = Instant::now();
        let title = if let Some(title) = title {
            title.as_str()
        } else {
            self.browse
                .sidebar_titles
                .retain(|_, (until, _)| *until > now);
            if !self.browse.sidebar_titles.contains_key(&card.login) {
                let login = card.login.clone();
                self.browse.sidebar_titles.insert(
                    login.clone(),
                    (now + Duration::from_secs(60), String::new()),
                );
                self.job(move |service| {
                    let title = service
                        .channel(&login)
                        .map(|channel| channel.title)
                        .unwrap_or_default();
                    Event::SidebarTitle(login, title)
                });
            }
            self.browse.sidebar_titles[&card.login].1.as_str()
        };
        let title = if title.trim().is_empty() {
            card.name.as_str()
        } else {
            title.trim()
        };

        let screen = ctx.screen_rect();
        let position = egui::pos2(
            (response.rect.right() + 5.).min(screen.right() - 276.),
            response.rect.center().y.min(screen.bottom() - 56.),
        );
        let tooltip = egui::Area::new(response.id.with("stream-title"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(position)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(RAIL)
                    .stroke(Stroke::new(1_f32, FAINT))
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.set_max_width(246.);
                        let mut text = egui::text::LayoutJob::simple(
                            title.to_owned(),
                            FontId::proportional(14.),
                            TEXT,
                            246.,
                        );
                        text.wrap.max_rows = 2;
                        ui.label(text);
                    });
            });
        self.browse.sidebar_hint_rect = Some(tooltip.response.rect);
    }

    fn submit_header_search(&mut self) {
        let query = std::mem::take(&mut self.input);
        if self.searching_categories() {
            self.open_catalog_search(&query);
        } else {
            self.browse.show_categories = false;
            self.submit_search(&query);
        }
    }

    fn open_suggestion(&mut self, suggestion: &Suggestion) {
        let query = std::mem::take(&mut self.input);
        self.browse.selected = None;
        match suggestion {
            Suggestion::Channel(card) => self.open_card(card),
            Suggestion::Category(game) => {
                self.open_catalog_search(&query);
                self.open_category(game.clone());
            }
        }
    }
    pub(super) fn search_input(
        &mut self,
        ctx: &egui::Context,
        input: &egui::Response,
        field: Rect,
        toolbar_bottom: f32,
        enter: bool,
        click: bool,
    ) {
        if input.changed() || input.gained_focus() {
            if input.gained_focus() {
                self.browse.selected = None;
            }
            self.update_hints();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.browse.popup = false;
        }
        if !self.browse.popup && !enter && !click {
            return;
        }
        let categories_only = self.searching_categories();
        let cards = suggestions(&self.browse, categories_only);
        let count = cards.len();
        if self.browse.popup && input.has_focus() && count > 0 {
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                self.browse.selected =
                    Some(self.browse.selected.map_or(0, |i| (i + 1).min(count - 1)));
            } else if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                self.browse.selected = self.browse.selected.and_then(|i| i.checked_sub(1));
            }
        }
        if enter || click {
            let card = self
                .browse
                .selected
                .filter(|_| enter && self.browse.popup)
                .and_then(|i| cards.get(i));
            if let Some(card) = card {
                self.open_suggestion(card);
            } else {
                self.submit_header_search();
            }
            return;
        }
        if !self.browse.popup {
            return;
        }
        let mut action = None;
        let mut show_results = false;
        let area = egui::Area::new(egui::Id::new("channel-suggestions"))
            .fixed_pos(egui::pos2(field.left(), toolbar_bottom + 5.))
            .order(egui::Order::Foreground)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1_f32, RIM))
                    .corner_radius(8.)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.set_width(field.width() - 16.);
                        ui.spacing_mut().item_spacing.y = 3.;
                        if cards.is_empty() {
                            let msg = if (categories_only || self.browse.hints.error.is_some())
                                && self.browse.category_hints.error.is_some()
                            {
                                crate::i18n::text("Не удалось загрузить подсказки")
                            } else if (categories_only || self.browse.hints.loaded)
                                && self.browse.category_hints.loaded
                            {
                                crate::i18n::text("Нет совпадений")
                            } else if categories_only {
                                crate::i18n::text("Ищем категории…")
                            } else {
                                crate::i18n::text("Ищем каналы и категории…")
                            };
                            secondary(ui, msg);
                        }
                        for (i, card) in cards.iter().enumerate() {
                            let selected = self.browse.selected == Some(i);
                            let response = match card {
                                Suggestion::Channel(c) => {
                                    channel_row(ui, &mut self.art, c, &c.avatar, selected, false)
                                }
                                Suggestion::Category(c) => {
                                    category_row(ui, &mut self.art, c, selected)
                                }
                            };
                            if response.clicked() {
                                action = Some(i);
                            }
                        }
                        ui.separator();
                        show_results = ui
                            .add_sized(
                                [ui.available_width(), 36.],
                                egui::Button::new(
                                    RichText::new(crate::i18n::text("Все результаты поиска"))
                                        .color(ACCENT),
                                )
                                .frame(false),
                            )
                            .clicked();
                    });
            });
        if let Some(i) = action {
            self.open_suggestion(&cards[i]);
        } else if show_results {
            self.submit_header_search();
        } else if ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !area.response.rect.contains(p) && !field.contains(p))
        }) {
            self.browse.popup = false;
        }
        if self.browse.popup {
            self.browse.popup_rect = Some(area.response.rect);
        }
    }
    pub(super) fn navigation(&mut self, ctx: &egui::Context) {
        let width = self.prefs.navigation_width.unwrap_or_else(|| {
            if self
                .prefs
                .navigation_expanded
                .unwrap_or(ctx.screen_rect().width() >= 980.)
            {
                218.
            } else {
                50.
            }
        });
        // Keep room for video and chat at the minimum window width.
        let max_width = (ctx.screen_rect().width() - 620.).clamp(180., 340.);
        let response = egui::SidePanel::left("navigation")
            .default_width(width.clamp(50., max_width))
            .width_range(50. ..=max_width)
            .resizable(true)
            .frame(inset(RAIL, 5))
            .show(ctx, |ui| {
                let expanded = ui.available_width() >= 95.;
                self.sidebar_channels(ui, expanded);
            });
        let id = egui::Id::new("navigation").with("__resize");
        let rect = response.response.rect;
        let x = rect.right() - 2.;
        let painter = ctx.layer_painter(egui::LayerId::background());
        let resize = ctx.read_response(id);
        let active = resize.as_ref().is_some_and(|r| r.hovered() || r.dragged());
        painter.vline(
            x,
            (rect.center().y - 15.)..=(rect.center().y + 15.),
            Stroke::new(2_f32, if active { ACCENT } else { FAINT }),
        );
        if resize.is_some_and(|r| r.drag_stopped()) {
            self.prefs.navigation_width = Some(rect.width());
            let result = self.prefs.save();
            self.report(result);
        }
    }
}
