use super::watch_details::{
    action_row_width, channel_action_row, channel_buttons, channel_header_layout,
};
use super::*;
use crate::app::channel_media::{clip_matches, ClipDates, ClipPeriod, ClipSort};
use crate::i18n::short_date as date_text;
mod clip_calendar;
mod clip_category;

use time::{format_description::well_known::Rfc3339, Date, Duration, OffsetDateTime, UtcOffset};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum VideoFilter {
    #[default]
    All,
    Archive,
    Highlights,
    Uploads,
}

impl VideoFilter {
    const OPTIONS: [(Self, &'static str); 4] = [
        (Self::All, "Все видео"),
        (Self::Archive, "Записи эфиров"),
        (Self::Highlights, "Хайлайты"),
        (Self::Uploads, "Загрузки"),
    ];

    fn matches(self, video: &Video) -> bool {
        match self {
            Self::All => true,
            Self::Archive => matches!(video.kind.as_str(), "archive" | "past_broadcast"),
            Self::Highlights => video.kind == "highlight",
            Self::Uploads => video.kind == "upload",
        }
    }

    fn label(self) -> &'static str {
        Self::OPTIONS
            .iter()
            .find_map(|&(value, label)| (value == self).then(|| crate::i18n::text(label)))
            .unwrap_or(crate::i18n::text("Все видео"))
    }
}

fn timestamp(raw: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(raw, &Rfc3339).ok()
}

fn local_offset() -> UtcOffset {
    use windows_sys::Win32::System::{
        SystemServices::{TIME_ZONE_ID_DAYLIGHT, TIME_ZONE_ID_STANDARD},
        Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION},
    };
    let mut zone: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    let mode = unsafe { GetTimeZoneInformation(&mut zone) };
    let bias = match mode {
        TIME_ZONE_ID_DAYLIGHT => zone.DaylightBias,
        TIME_ZONE_ID_STANDARD => zone.StandardBias,
        _ => 0,
    };
    UtcOffset::from_whole_seconds(-(zone.Bias + bias) * 60).unwrap_or(UtcOffset::UTC)
}

pub(super) fn number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(crate::i18n::grouping_separator());
        }
        out.push(c);
    }
    out
}

fn media_details(views: Option<u64>, created_at: Option<&str>) -> String {
    let views = views.map(|n| crate::i18n::format("{0} просм.", &[number(n)]));
    let date = created_at.and_then(timestamp).map(|t| date_text(t.date()));
    [views, date]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn media_grid<'a, T>(
    ui: &mut egui::Ui,
    items: &[&'a T],
    mut show: impl FnMut(&mut egui::Ui, &T) -> bool,
) -> Option<&'a T> {
    let columns = ((ui.available_width() + 12.) / 240.).floor().clamp(1., 6.) as usize;
    let mut selected = None;
    for row in items.chunks(columns) {
        ui.columns(columns, |cells| {
            for (cell, item) in cells.iter_mut().zip(row) {
                if show(cell, item) {
                    selected = Some(*item);
                }
            }
        });
    }
    selected
}

#[cfg(test)]
#[test]
fn clip_loading_tail_reaches_the_viewport_only_after_scrolling() {
    let ctx = egui::Context::default();
    let frame = |offset| {
        let mut visible = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(120.)
                    .vertical_scroll_offset(offset)
                    .show(ui, |ui| {
                        ui.add_space(620.);
                        visible = pagination_tail(ui, "Загружаем клипы…");
                    });
            });
        });
        visible
    };
    assert!(!frame(0.));
    assert!(frame(530.));
}

fn media_tile(
    ui: &mut egui::Ui,
    art: &mut Artwork,
    title: &str,
    image: &str,
    length: f64,
    detail: &str,
    subtitle: &str,
) -> bool {
    let width = ui.available_width();
    let height = width * 9. / 16.;
    let (tile, click) = ui.allocate_exact_size(egui::vec2(width, height + 70.), Sense::click());
    let photo = Rect::from_min_size(tile.min, egui::vec2(width, height));
    if ui.is_rect_visible(tile) {
        ui.painter()
            .rect_filled(tile, 8., if click.hovered() { RIM } else { PANEL });
        if !art.cover(ui, image, photo) {
            Icon::Play.paint(
                ui.painter(),
                Rect::from_center_size(photo.center(), Vec2::splat(26.)),
                FAINT,
            );
        }
        let stamp = clock(length);
        let tag = Rect::from_min_size(
            photo.left_top() + egui::vec2(7., 7.),
            egui::vec2(12. + stamp.len() as f32 * 7., 20.),
        );
        ui.painter()
            .rect_filled(tag, 4., Color32::from_black_alpha(215));
        ui.painter().text(
            tag.center(),
            egui::Align2::CENTER_CENTER,
            stamp,
            FontId::proportional(12.),
            TEXT,
        );
        let caption = Rect::from_min_max(
            photo.left_bottom() + egui::vec2(9., 4.),
            tile.max - egui::vec2(9., 0.),
        );
        let mut labels = chat_child(ui, "media-caption", caption, Layout::top_down(Align::Min));
        labels.spacing_mut().item_spacing.y = 2.;
        for (text, color, size) in [
            (title, TEXT, 14.),
            (detail, FAINT, 12.),
            (subtitle, FAINT, 12.),
        ] {
            if !text.is_empty() {
                labels
                    .add(egui::Label::new(RichText::new(text).color(color).size(size)).truncate());
            }
        }
    }
    click
        .on_hover_text(title)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

#[derive(Clone, Copy)]
enum WeekItem<'a> {
    Archive(&'a Video),
    Live,
    Scheduled(&'a str, Option<&'a str>, bool),
}

fn clip_filter_button(
    ui: &mut egui::Ui,
    label: &str,
    icon: Option<Icon>,
    active: bool,
) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(14.), TEXT);
    let icon_space = if icon.is_some() { 23. } else { 0. };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + icon_space + 22., 32.),
        Sense::click(),
    );
    let color = if active { ACCENT } else { TEXT };
    let fill = if active {
        Color32::from_rgb(61, 39, 89)
    } else if response.hovered() || response.has_focus() {
        RIM
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 7., fill);
    if active || response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            7.,
            Stroke::new(
                1_f32,
                if response.has_focus() {
                    ACCENT
                } else {
                    Color32::from_rgb(100, 63, 147)
                },
            ),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(icon) = icon {
        icon.paint(
            ui.painter(),
            Rect::from_center_size(
                egui::pos2(rect.left() + 18., rect.center().y),
                Vec2::splat(16.),
            ),
            color,
        );
    }
    ui.painter().galley_with_override_text_color(
        egui::pos2(
            rect.left() + 11. + icon_space,
            rect.center().y - galley.size().y / 2.,
        ),
        galley,
        color,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label)
    });
    response
}

fn clip_search_row(ui: &mut egui::Ui, query: &mut String, sort: &mut ClipSort) -> bool {
    const SORT_WIDTH: f32 = 174.;
    const HEIGHT: f32 = 36.;
    let width = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let (row, _) = ui.allocate_exact_size(egui::vec2(width, HEIGHT), Sense::hover());
    let (search, sorting) = if width >= 410. {
        let mut search = row;
        search.set_right(row.right() - SORT_WIDTH - gap);
        let sorting = Rect::from_min_max(egui::pos2(search.right() + gap, row.top()), row.max);
        (search, sorting)
    } else {
        let (sorting, _) =
            ui.allocate_exact_size(egui::vec2(SORT_WIDTH.min(width), HEIGHT), Sense::hover());
        (row, sorting)
    };

    let id = ui.make_persistent_id("clip-search");
    let edited = search_field(
        ui,
        search,
        id,
        query,
        crate::i18n::text("Название клипа или автор"),
        None,
    )
    .0
    .changed();
    let mut menu = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("clip-sort-field")
            .max_rect(sorting)
            .layout(Layout::top_down(Align::Min)),
    );
    let spacing = menu.spacing_mut();
    spacing.button_padding = egui::vec2(11., 9.);
    spacing.icon_width = 18.;
    spacing.interact_size.y = HEIGHT;
    let visuals = menu.visuals_mut();
    visuals.widgets.inactive.weak_bg_fill = RAIL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1_f32, RIM);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = 7.into();
        widget.expansion = 0.;
    }
    egui::ComboBox::from_id_salt("clip-sort")
        .width(sorting.width())
        .selected_text(RichText::new(sort.label()).size(14.).strong())
        .truncate()
        .show_ui(&mut menu, |ui| {
            ui.label(
                RichText::new(crate::i18n::text("Сортировка"))
                    .size(12.)
                    .color(FAINT),
            );
            ui.add_space(2.);
            for (value, label) in ClipSort::OPTIONS {
                let item = ui.add_sized(
                    egui::vec2(ui.available_width(), 30.),
                    egui::Button::new(crate::i18n::text(label))
                        .selected(*sort == value)
                        .corner_radius(6.),
                );
                if item.clicked() {
                    *sort = value;
                    ui.close_menu();
                }
            }
        })
        .response
        .on_hover_text(crate::i18n::text("Сортировка клипов"));
    edited
}

#[cfg(test)]
#[test]
fn clip_search_and_sort_fit_in_wide_and_compact_panels() {
    for (width, inline) in [(650., true), (330., false)] {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 340.));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut query = String::new();
                    let mut sort = ClipSort::Views;
                    clip_search_row(ui, &mut query, &mut sort);
                });
            },
        );
        let text_rect = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing toolbar label {label}"))
        };
        let search = text_rect("Название клипа или автор");
        let sort = text_rect("По просмотрам");
        let background = |color: Color32| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Rect(shape) if shape.fill == color => Some(shape.rect),
                    _ => None,
                })
                .expect("toolbar background")
        };
        let search_box = background(WELL);
        let sort_box = background(RAIL);
        assert!(screen.contains_rect(search_box) && screen.contains_rect(sort_box));
        assert!(search_box.contains_rect(search) && sort_box.contains_rect(sort));
        if inline {
            assert!(sort_box.left() > search_box.right());
            assert!((sort_box.center().y - search_box.center().y).abs() < 2.);
        } else {
            assert!(sort_box.top() > search_box.bottom());
        }
    }
}

impl Desk {
    pub(super) fn profile(&mut self, ui: &mut egui::Ui) -> Option<Rect> {
        if self.state.media_open && ui.link(crate::i18n::text("‹  К просмотру")).clicked()
        {
            self.page = Page::Watch;
            return None;
        }
        let Some(channel) = self.state.channel.clone() else {
            if !self.channel_login.is_empty() {
                self.channel_header(ui, None);
                if self.page != Page::Channel {
                    return None;
                }
            }
            if crate::OFFICIAL_ONLY && self.state.login.is_none() && !self.channel_login.is_empty()
            {
                channel_tabs(
                    ui,
                    &mut self.channel_tab,
                    true,
                    self.channel_media.telegram.available(),
                );
                if self.channel_tab == ChannelTab::Telegram {
                    return self.channel_media.telegram.show(
                        ui,
                        self.auth_window.handle(),
                        &self.prefs,
                        &mut self.telegram_relay,
                    );
                }
                egui::ScrollArea::vertical().show_with_keys(
                    ui,
                    "guest-channel-about",
                    ScrollKeys::Page,
                    |ui| self.channel_about(ui, None),
                );
                return None;
            }
            if self.channel_login.is_empty() {
                ui.heading(crate::i18n::text("Канал"));
                secondary(
                    ui,
                    crate::i18n::text("Выберите канал на главной или в поиске."),
                );
            } else if self.state.list_error.is_empty() {
                ui.spinner();
            } else {
                ui.label(&self.state.list_error);
                if ui.button(crate::i18n::text("Повторить")).clicked() {
                    self.refresh_channel();
                }
            }
            return None;
        };
        self.load_channel_followers(&channel.id);
        self.check_channel_follow(&channel);
        self.channel_header(ui, Some(&channel));
        if self.page != Page::Channel {
            return None;
        }
        channel_tabs(
            ui,
            &mut self.channel_tab,
            false,
            self.channel_media.telegram.available(),
        );
        if self.channel_tab == ChannelTab::Telegram {
            return self.channel_media.telegram.show(
                ui,
                self.auth_window.handle(),
                &self.prefs,
                &mut self.telegram_relay,
            );
        }
        if self.channel_tab == ChannelTab::Chat {
            return Some(self.live_chat_panel(ui));
        }
        egui::ScrollArea::vertical().show_with_keys(
            ui,
            ("channel-content", self.channel_tab as u8),
            ScrollKeys::Page,
            |ui| match self.channel_tab {
                ChannelTab::Home => self.channel_home(ui, &channel),
                ChannelTab::About => self.channel_about(ui, Some(&channel)),
                ChannelTab::Clips => self.channel_clips(ui, &channel),
                ChannelTab::Videos => self.channel_videos(ui),
                ChannelTab::Schedule => self.channel_schedule(ui, &channel),
                ChannelTab::Chat | ChannelTab::Telegram => {}
            },
        );
        None
    }

    fn channel_header(&mut self, ui: &mut egui::Ui, channel: Option<&Channel>) {
        let t = crate::i18n::text;
        let followed = self.follows_selected_channel();
        let [follow, notifications, _, gift, subscribe] = channel_buttons(followed, true);
        let buttons = if followed {
            &[follow, notifications, gift, subscribe][..]
        } else {
            &[follow, gift, subscribe][..]
        };
        let width = action_row_width(ui, buttons, true);
        let mut action = None;
        let mut watch = false;
        let login = &self.channel_login;
        let followers = self.channel_media.followers;
        inset(BASE, 14).corner_radius(10).show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            channel_header_layout(
                ui,
                width,
                |ui| {
                    ui.horizontal_top(|ui| {
                        let (avatar, _) = ui.allocate_exact_size(Vec2::splat(64.), Sense::hover());
                        if !self.art.cover_rounded(
                            ui,
                            channel.map_or("", |ch| ch.avatar_url.as_str()),
                            avatar,
                            32,
                        ) {
                            ui.painter().circle_filled(avatar.center(), 32., RAIL);
                            Icon::User.paint(
                                ui.painter(),
                                Rect::from_center_size(avatar.center(), Vec2::splat(25.)),
                                FAINT,
                            );
                        }
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                let name = channel.map_or(login.as_str(), |ch| {
                                    channel_display_name(ui.ctx(), &ch.name, &ch.login)
                                });
                                ui.add(
                                    egui::Label::new(RichText::new(name).strong().size(24.))
                                        .truncate(),
                                );
                                if let Some(channel) = channel {
                                    broadcaster_badge(ui, channel);
                                }
                            });
                            secondary(
                                ui,
                                followers.map_or_else(
                                    || format!("@{login}"),
                                    |count| crate::i18n::format("{0} фолловеров", &[number(count)]),
                                ),
                            );
                            if channel.is_some_and(|ch| ch.stream_id.is_some()) {
                                ui.horizontal_wrapped(|ui| {
                                    ui.colored_label(LIVE_RED, t("● В эфире"));
                                    watch = ui.link(t("Смотреть эфир")).clicked();
                                });
                            }
                        });
                    });
                },
                |ui| action = channel_action_row(ui, buttons, true),
            );
        });
        if let Some(action) = action {
            self.open_channel_action(ui, action);
        }
        if watch {
            if let Some(channel) = channel {
                self.watch_channel_live(channel);
            }
        }
        ui.add_space(6.);
    }

    fn watch_channel_live(&mut self, channel: &Channel) {
        if self.state.media_open && matches!(self.state.source, Source::Live) {
            self.page = Page::Watch;
        } else {
            self.open_channel(&channel.login);
        }
    }

    fn channel_home(&mut self, ui: &mut egui::Ui, channel: &Channel) {
        ui.horizontal(|ui| {
            ui.heading(crate::i18n::text("Недавние эфиры"));
            if ui.link(crate::i18n::text("Все видео")).clicked() {
                self.channel_tab = ChannelTab::Videos;
            }
        });
        self.show_videos(ui, VideoFilter::Archive, 6);
        if self.state.login.is_some() {
            ui.add_space(15.);
            ui.horizontal(|ui| {
                ui.heading(crate::i18n::text("Избранные клипы"));
                if ui.link(crate::i18n::text("Все клипы")).clicked() {
                    self.channel_tab = ChannelTab::Clips;
                }
            });
            self.show_clips(ui, channel, ClipFilter::Featured, false);
        }
    }

    fn channel_clips(&mut self, ui: &mut egui::Ui, channel: &Channel) {
        if self.state.login.is_none() {
            if primary(ui, crate::i18n::text("Войти для просмотра клипов")).clicked()
            {
                self.sign_in_for(Page::Channel);
            }
            if let Ok(page) = TwitchPage::channel(&channel.login) {
                ui.hyperlink_to(
                    crate::i18n::text("Открыть клипы на Twitch ↗"),
                    format!("{}/clips", page.as_str()),
                );
            }
            return;
        }
        let previous = (self.channel_media.clip_filter, self.channel_media.clip_sort);
        let today = OffsetDateTime::now_utc().to_offset(local_offset()).date();
        let edited = inset(PANEL, 10)
            .corner_radius(11)
            .stroke(Stroke::new(1_f32, RIM))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(780.));
                ui.spacing_mut().item_spacing = egui::vec2(8., 7.);
                let edited = clip_search_row(
                    ui,
                    &mut self.channel_media.clip_query,
                    &mut self.channel_media.clip_sort,
                );
                let (category_changed, category_rect) = self.clip_category_picker(ui);
                ui.add_space(2.);
                let calendar = ui
                    .horizontal_wrapped(|ui| {
                        inset(WELL, 3).corner_radius(10).show(ui, |ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(3., 3.);
                            ui.horizontal_wrapped(|ui| {
                                for (filter, label) in [
                                    (ClipFilter::Week, crate::i18n::text("За 7 дней")),
                                    (ClipFilter::Month, crate::i18n::text("За 30 дней")),
                                    (ClipFilter::All, crate::i18n::text("За всё время")),
                                    (ClipFilter::Featured, crate::i18n::text("Избранные")),
                                ] {
                                    let active = self.channel_media.clip_filter == filter;
                                    if clip_filter_button(ui, label, None, active).clicked()
                                        && !active
                                    {
                                        self.channel_media.clip_dates = None;
                                        self.channel_media.clip_filter = filter;
                                        self.channel_media
                                            .clips
                                            .retain(|key, _| !matches!(key, ClipFilter::Period(_)));
                                    }
                                }
                            });
                        });
                        inset(WELL, 3)
                            .corner_radius(10)
                            .show(ui, |ui| {
                                clip_calendar::picker(
                                    ui,
                                    &channel.id,
                                    self.channel_media.clip_dates,
                                    today,
                                )
                            })
                            .inner
                    })
                    .inner;
                self.channel_media.clip_dialog_rect = category_rect.or(calendar.rect);
                if let Some((dates, period)) = calendar.selection {
                    let filter = ClipFilter::Period(period);
                    self.channel_media.clip_dates = Some(dates);
                    self.channel_media.clip_filter = filter;
                    self.channel_media
                        .clips
                        .retain(|key, _| !matches!(key, ClipFilter::Period(_)) || *key == filter);
                }
                edited || category_changed
            })
            .inner;
        ui.add_space(10.);
        if edited || previous != (self.channel_media.clip_filter, self.channel_media.clip_sort) {
            self.channel_media.clip_visible = 24;
        }
        self.show_clips(ui, channel, self.channel_media.clip_filter, true);
    }

    fn show_clips(
        &mut self,
        ui: &mut egui::Ui,
        channel: &Channel,
        filter: ClipFilter,
        browsing: bool,
    ) {
        let (query, sort, limit) = if browsing {
            (
                self.channel_media.clip_query.trim().to_lowercase(),
                self.channel_media.clip_sort,
                self.channel_media.clip_visible,
            )
        } else {
            (String::new(), ClipSort::Views, 8)
        };
        let game_id = self
            .channel_media
            .clip_category
            .selected
            .as_ref()
            .filter(|_| browsing)
            .map(|game| game.id.clone());
        let matches = |clip: &Clip| clip_matches(clip, &query, game_id.as_deref());
        let complete =
            browsing && (!query.is_empty() || game_id.is_some() || sort != ClipSort::Views);
        let history = filter == ClipFilter::All && complete;
        let oldest = history && sort == ClipSort::Oldest;
        if oldest {
            let archive = &self.channel_media.oldest_clips;
            if archive.has_more()
                && !archive.feed.loading
                && archive.feed.error.is_none()
                && !archive.feed.items.iter().any(matches)
            {
                self.load_oldest_clips(channel);
            }
        } else {
            let feed = self.channel_media.clips.entry(filter).or_default();
            let more = if history {
                feed.has_more_history()
            } else {
                !feed.loaded || complete && feed.cursor.is_some()
            };
            if !feed.loading && feed.error.is_none() && more {
                let more = feed.loaded;
                self.load_clips(&channel.id, filter, more, complete);
            }
        }
        let feed = if oldest {
            let archive = &self.channel_media.oldest_clips;
            if let Some(range) = &archive.checking {
                let first = date_text(range.start.date());
                let last = date_text((range.end - Duration::seconds(1)).date());
                let dates = if first == last {
                    first
                } else {
                    format!("{first} — {last}")
                };
                inset(PANEL, 10).corner_radius(8).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(crate::i18n::text("Загружаем клипы…")).strong());
                        secondary(ui, format!("{dates} UTC"));
                    });
                });
                ui.add_space(6.);
            }
            &archive.feed
        } else {
            &self.channel_media.clips[&filter]
        };
        let mut items: Vec<_> = feed.items.iter().filter(|clip| matches(clip)).collect();
        sort.apply(&mut items);
        let selected = media_grid(ui, &items[..items.len().min(limit)], |ui, clip| {
            media_tile(
                ui,
                &mut self.art,
                &clip.title,
                &clip.thumbnail_url,
                clip.duration,
                &media_details(Some(clip.view_count), Some(&clip.created_at)),
                &clip.creator_name,
            )
        })
        .cloned();
        if let Some(clip) = selected {
            let result = self.play_clip(clip);
            self.report(result);
        } else if let Some(error) = &feed.error {
            secondary(ui, error);
            if ui.button(crate::i18n::text("Повторить")).clicked() {
                if oldest {
                    self.load_oldest_clips(channel);
                } else {
                    self.load_clips(&channel.id, filter, feed.cursor.is_some(), complete);
                }
            }
        } else {
            let cached_more = items.len() > limit;
            let can_page = if oldest {
                self.channel_media.oldest_clips.has_more()
            } else {
                !history && feed.cursor.is_some()
            };
            if (!oldest && feed.loading) || browsing && (cached_more || !feed.loading && can_page) {
                let at_end = pagination_tail(ui, crate::i18n::text("Загружаем клипы…"));
                if browsing && at_end {
                    if cached_more {
                        self.channel_media.clip_visible += 24;
                        ui.ctx().request_repaint();
                    } else if !feed.loading {
                        if oldest {
                            self.load_oldest_clips(channel);
                        } else {
                            self.load_clips(&channel.id, filter, true, complete);
                        }
                    }
                }
            } else if items.is_empty() && !feed.loading {
                secondary(
                    ui,
                    if query.is_empty() && game_id.is_none() {
                        crate::i18n::text("За выбранный период клипов нет.")
                    } else {
                        crate::i18n::text("Клипы по этому запросу не найдены.")
                    },
                );
            }
        }
    }

    pub(super) fn clip_page(&mut self, ui: &mut egui::Ui) -> Option<Rect> {
        if ui.link(crate::i18n::text("‹  К каналу")).clicked() {
            self.page = Page::Channel;
            return None;
        }
        let (clip, player) = self.clip_view.as_ref()?;
        ui.heading(&clip.title);
        secondary(
            ui,
            media_details(Some(clip.view_count), Some(&clip.created_at)),
        );
        for event in player.take_events() {
            if let PlayerEvent::Error(message) | PlayerEvent::WebViewFailed(message) = event {
                self.status = message;
            }
        }
        if let Some(id) = clip
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            .then_some(&clip.id)
        {
            ui.hyperlink_to(
                crate::i18n::text("Открыть клип на Twitch ↗"),
                format!("https://clips.twitch.tv/{id}"),
            );
        }
        if !self.status.is_empty() {
            ui.colored_label(Color32::LIGHT_RED, crate::i18n::text(&self.status));
            return None;
        }
        Some(ui.available_rect_before_wrap())
    }

    fn channel_videos(&mut self, ui: &mut egui::Ui) {
        let id = egui::Id::new(("channel-video-filter", &self.channel_login));
        let mut filter = ui
            .data(|d| d.get_temp::<VideoFilter>(id))
            .unwrap_or_default();
        egui::ComboBox::from_id_salt(id)
            .selected_text(filter.label())
            .show_ui(ui, |ui| {
                for (value, label) in VideoFilter::OPTIONS {
                    ui.selectable_value(&mut filter, value, crate::i18n::text(label));
                }
            });
        ui.data_mut(|d| d.insert_temp(id, filter));
        ui.add_space(8.);
        if filter == VideoFilter::All
            && self
                .state
                .videos
                .iter()
                .any(|video| VideoFilter::Archive.matches(video))
        {
            ui.horizontal(|ui| {
                ui.heading(crate::i18n::text("Последние трансляции"));
                if ui.link(crate::i18n::text("К записям эфиров")).clicked() {
                    filter = VideoFilter::Archive;
                    ui.data_mut(|d| d.insert_temp(id, filter));
                }
            });
            if filter == VideoFilter::All {
                self.show_videos(ui, VideoFilter::Archive, 4);
                ui.add_space(12.);
            }
        }
        ui.heading(filter.label());
        self.show_videos(ui, filter, usize::MAX);
    }

    fn show_videos(&mut self, ui: &mut egui::Ui, filter: VideoFilter, limit: usize) {
        if !self.state.listed && !self.state.listing {
            self.load_videos();
        }
        let items: Vec<_> = self
            .state
            .videos
            .iter()
            .filter(|video| filter.matches(video))
            .take(limit)
            .collect();
        let opened = media_grid(ui, &items, |ui, video| {
            let kind = match video.kind.as_str() {
                "highlight" => crate::i18n::text("Хайлайт"),
                "upload" => crate::i18n::text("Загрузка"),
                _ => crate::i18n::text("Запись эфира"),
            };
            media_tile(
                ui,
                &mut self.art,
                &video.title,
                &video.thumbnail_url,
                video.duration_secs as f64,
                &media_details(video.views, video.created_at.as_deref()),
                kind,
            )
        })
        .cloned();
        if let Some(video) = opened {
            self.open_video(video);
        } else if self.state.listing {
            ui.spinner();
        } else if !self.state.list_error.is_empty() {
            ui.label(&self.state.list_error);
            if ui.button(crate::i18n::text("Повторить")).clicked() {
                self.load_videos();
            }
        } else {
            if items.is_empty() && (limit != usize::MAX || self.state.cursor.is_none()) {
                secondary(ui, crate::i18n::text("В этом разделе пока нет видео."));
            }
            if limit == usize::MAX
                && self.state.cursor.is_some()
                && pagination_tail(ui, crate::i18n::text("Загружаем видео…"))
            {
                self.load_videos();
            } else if limit == usize::MAX
                && self.state.guest_has_more
                && self.state.login.is_none()
                && ui
                    .link(crate::i18n::text("Войти, чтобы увидеть остальные видео"))
                    .clicked()
            {
                self.sign_in_for(Page::Channel);
            }
        }
    }

    fn channel_schedule(&mut self, ui: &mut egui::Ui, channel: &Channel) {
        if self.state.login.is_none() {
            if primary(ui, crate::i18n::text("Войти для просмотра расписания")).clicked()
            {
                self.sign_in_for(Page::Channel);
            }
            if let Ok(page) = TwitchPage::channel(&channel.login) {
                ui.hyperlink_to(
                    crate::i18n::text("Открыть расписание на Twitch ↗"),
                    format!("{}/schedule", page.as_str()),
                );
            }
            return;
        }
        let today = OffsetDateTime::now_utc().to_offset(local_offset());
        let current =
            today.date() - Duration::days(i64::from(today.weekday().number_days_from_monday()));
        let offset = today.offset();
        let week = self.channel_media.week.unwrap_or(current);
        let mut next = self.channel_media.week;
        let last_day = week + Duration::days(6);
        let minutes = offset.whole_minutes().unsigned_abs();
        let sign = if offset.is_negative() { '−' } else { '+' };
        inset(PANEL, 14).corner_radius(12).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_top(|ui| {
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                Icon::Calendar.paint(ui.painter(), icon, ACCENT);
                ui.vertical(|ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{} – {}", date_text(week), date_text(last_day)))
                                .size(19.)
                                .strong(),
                        )
                        .wrap(),
                    );
                    secondary(
                        ui,
                        format!("UTC{sign}{:02}:{:02}", minutes / 60, minutes % 60),
                    );
                });
            });
            ui.add_space(4.);
            ui.horizontal_wrapped(|ui| {
                if ui.button(crate::i18n::text("Сегодня")).clicked() {
                    next = Some(current);
                }
                if ui
                    .button("‹")
                    .on_hover_text(crate::i18n::text("Предыдущая неделя"))
                    .clicked()
                {
                    next = Some(week - Duration::days(7));
                }
                if ui
                    .button("›")
                    .on_hover_text(crate::i18n::text("Следующая неделя"))
                    .clicked()
                {
                    next = Some(week + Duration::days(7));
                }
            });
        });
        ui.add_space(8.);
        if next != self.channel_media.week || self.channel_media.week.is_none() {
            self.load_channel_week(&channel.id, next.unwrap_or(week), offset);
        }
        if self.channel_media.schedule_loading {
            ui.spinner();
            return;
        }
        match self.channel_media.schedule.as_ref() {
            Some(Ok(data)) => self.show_week(ui, channel, week, today.date(), offset, data.clone()),
            Some(Err(error)) => {
                ui.add(egui::Label::new(error).wrap());
                if ui.button(crate::i18n::text("Повторить")).clicked() {
                    self.load_channel_week(&channel.id, week, offset);
                }
            }
            None => {}
        }
    }

    fn show_week(
        &mut self,
        ui: &mut egui::Ui,
        channel: &Channel,
        week: Date,
        today: Date,
        offset: UtcOffset,
        data: ChannelWeek,
    ) {
        let mut rows = Vec::new();
        for video in &data.archives {
            if channel.stream_id.is_none() || video.stream_id != channel.stream_id {
                if let Some(at) = video.created_at.as_deref().and_then(timestamp) {
                    rows.push((at.to_offset(offset), WeekItem::Archive(video)));
                }
            }
        }
        if let Some(at) = channel.started_at.as_deref().and_then(timestamp) {
            rows.push((at.to_offset(offset), WeekItem::Live));
        }
        for entry in &data.scheduled {
            if let Some(at) = timestamp(&entry.start_time) {
                rows.push((
                    at.to_offset(offset),
                    WeekItem::Scheduled(
                        &entry.title,
                        entry.category.as_ref().map(|cat| cat.name.as_str()),
                        entry.canceled_until.is_some(),
                    ),
                ));
            }
        }
        rows.sort_by_key(|(at, _)| *at);
        for (index, name) in [
            crate::i18n::text("Пн"),
            crate::i18n::text("Вт"),
            crate::i18n::text("Ср"),
            crate::i18n::text("Чт"),
            crate::i18n::text("Пт"),
            crate::i18n::text("Сб"),
            crate::i18n::text("Вс"),
        ]
        .into_iter()
        .enumerate()
        {
            let date = week + Duration::days(index as i64);
            let is_today = date == today;
            let mut events = rows.iter().filter(|(at, _)| at.date() == date).peekable();
            inset(if is_today { RAIL } else { PANEL }, 12)
                .corner_radius(10)
                .stroke(Stroke::new(
                    1.0_f32,
                    if is_today {
                        ACCENT.gamma_multiply(0.65)
                    } else {
                        RIM
                    },
                ))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{name}  {:02}.{:02}",
                                date.day(),
                                u8::from(date.month())
                            ))
                            .size(16.)
                            .strong(),
                        );
                        if is_today {
                            ui.label(RichText::new(crate::i18n::text("Сегодня")).color(ACCENT));
                        }
                    });
                    if events.peek().is_none() {
                        secondary(ui, crate::i18n::text("Нет событий"));
                    }
                    for (at, item) in events {
                        ui.add_space(4.);
                        inset(WELL, 9).corner_radius(7).show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_top(|ui| {
                                ui.label(
                                    RichText::new(format!("{:02}:{:02}", at.hour(), at.minute()))
                                        .monospace()
                                        .strong()
                                        .color(ACCENT),
                                );
                                ui.vertical(|ui| {
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                    match *item {
                                        WeekItem::Archive(video) => {
                                            if ui
                                                .link(RichText::new(&video.title).size(15.))
                                                .clicked()
                                            {
                                                self.open_video(video.clone());
                                            }
                                            secondary(
                                                ui,
                                                crate::i18n::format(
                                                    "Запись · {0}",
                                                    &[clock(video.duration_secs as f64)],
                                                ),
                                            );
                                        }
                                        WeekItem::Live => {
                                            if !channel.title.is_empty() {
                                                ui.label(RichText::new(&channel.title).size(15.));
                                            }
                                            if ui
                                                .link(
                                                    RichText::new(crate::i18n::text("В эфире"))
                                                        .color(Color32::from_rgb(255, 120, 133)),
                                                )
                                                .clicked()
                                            {
                                                self.watch_channel_live(channel);
                                            }
                                        }
                                        WeekItem::Scheduled(title, category, canceled) => {
                                            ui.label(RichText::new(title).size(15.));
                                            if canceled {
                                                ui.colored_label(
                                                    Color32::from_rgb(255, 120, 133),
                                                    crate::i18n::text("Отменён"),
                                                );
                                            }
                                            if let Some(category) = category {
                                                secondary(ui, category);
                                            }
                                        }
                                    }
                                });
                            });
                        });
                    }
                });
            ui.add_space(3.);
        }
    }
}
