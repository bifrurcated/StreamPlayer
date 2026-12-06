use super::*;
use crate::app::browse::FeedKind;

#[derive(Clone, Copy)]
pub(super) enum ActionTone {
    Accent,
    Neutral,
    Danger,
}

pub(super) fn action_pill(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    tone: ActionTone,
) -> egui::Response {
    let (fill, foreground, border) = match tone {
        ActionTone::Accent => (Color32::from_rgb(105, 60, 190), Color32::WHITE, ACCENT),
        ActionTone::Neutral => (RAIL, TEXT, RIM),
        ActionTone::Danger => (
            Color32::from_rgb(51, 29, 39),
            Color32::from_rgb(255, 171, 187),
            Color32::from_rgb(99, 56, 73),
        ),
    };
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), FontId::proportional(14.), foreground);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(galley.size().x + 47., 37.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let radius = 11_u8;
    let fill = if response.hovered() {
        fill.gamma_multiply(1.2)
    } else {
        fill
    };
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1_f32, if response.has_focus() { ACCENT } else { border }),
        egui::StrokeKind::Inside,
    );
    icon.paint(
        ui.painter(),
        Rect::from_center_size(
            egui::pos2(rect.left() + 19., rect.center().y),
            Vec2::splat(17.),
        ),
        foreground,
    );
    let y = rect.center().y - galley.size().y / 2.;
    ui.painter()
        .galley(egui::pos2(rect.left() + 34., y), galley, foreground);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Clone, Copy)]
pub(super) enum ChannelAction {
    Profile,
    Twitch,
    CopyLink,
    Follow,
    Gift,
    Subscribe,
    Category,
    Notifications,
    Bits,
}

const WATCH_BUTTON_HEIGHT: f32 = 34.;
const WATCH_BUTTON_GAP: f32 = 7.;

#[derive(Clone, Copy)]
pub(super) struct WatchButton {
    icon: Icon,
    label: &'static str,
    action: ChannelAction,
    compact: bool,
    accent: bool,
}

impl WatchButton {
    fn galley(self, ui: &egui::Ui) -> Option<std::sync::Arc<egui::Galley>> {
        (!self.compact).then(|| {
            ui.painter()
                .layout_no_wrap(self.label.to_owned(), FontId::proportional(14.), TEXT)
        })
    }

    fn width(self, ui: &egui::Ui) -> f32 {
        self.galley(ui).map_or(40., |label| label.size().x + 43.)
    }

    fn show(mut self, ui: &mut egui::Ui, row_width: f32) -> egui::Response {
        self.compact |= self.width(ui) > row_width;
        let label = self.galley(ui);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(
                label.as_ref().map_or(40., |label| label.size().x + 43.),
                WATCH_BUTTON_HEIGHT,
            ),
            Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), self.label)
        });
        let accent = self.accent;
        let fill = match (accent, response.hovered()) {
            (true, true) => Color32::from_rgb(144, 83, 247),
            (true, false) => Color32::from_rgb(123, 67, 220),
            (false, true) => RIM,
            (false, false) => Color32::from_rgb(39, 39, 46),
        };
        ui.painter().rect_filled(rect, 15, fill);
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                15,
                Stroke::new(1_f32, ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        let foreground = if accent { Color32::WHITE } else { TEXT };
        let center = if label.is_some() {
            egui::pos2(rect.left() + 17., rect.center().y)
        } else {
            rect.center()
        };
        self.icon.paint(
            ui.painter(),
            Rect::from_center_size(center, Vec2::splat(17.)),
            foreground,
        );
        if let Some(label) = label {
            let pos = egui::pos2(rect.left() + 31., rect.center().y - label.size().y / 2.);
            ui.painter()
                .galley_with_override_text_color(pos, label, foreground);
        }
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(self.label)
    }
}

pub(super) fn channel_buttons(followed: bool, profile: bool) -> [WatchButton; 5] {
    let t = crate::i18n::text;
    [
        WatchButton {
            icon: if followed { Icon::Check } else { Icon::Heart },
            label: t(if followed {
                "Отслеживается"
            } else {
                "Отслеживать"
            }),
            action: ChannelAction::Follow,
            compact: !profile,
            accent: profile && !followed,
        },
        WatchButton {
            icon: Icon::Bell,
            label: t("Уведомления"),
            action: ChannelAction::Notifications,
            compact: true,
            accent: false,
        },
        WatchButton {
            icon: Icon::Bits,
            label: "Bits",
            action: ChannelAction::Bits,
            compact: false,
            accent: false,
        },
        WatchButton {
            icon: Icon::Gift,
            label: t("Подарить подписку"),
            action: ChannelAction::Gift,
            compact: false,
            accent: false,
        },
        WatchButton {
            icon: Icon::Star,
            label: t("Подписаться"),
            action: ChannelAction::Subscribe,
            compact: false,
            accent: !profile || followed,
        },
    ]
}

fn identity_width(available: f32, actions: f32, gap: f32) -> Option<f32> {
    let remaining = available - actions - gap;
    (remaining >= 230.).then_some(remaining)
}

pub(super) fn action_row_width(ui: &egui::Ui, buttons: &[WatchButton], menu: bool) -> f32 {
    let gaps = buttons.len() - 1 + usize::from(menu);
    buttons.iter().map(|button| button.width(ui)).sum::<f32>()
        + WATCH_BUTTON_GAP * gaps as f32
        + if menu { 32. } else { 0. }
}

pub(super) fn channel_header_layout(
    ui: &mut egui::Ui,
    actions_width: f32,
    identity: impl FnOnce(&mut egui::Ui),
    actions: impl FnOnce(&mut egui::Ui),
) {
    let width = ui.available_width();
    ui.set_min_width(width);
    let gap = ui.spacing().item_spacing.x;
    if let Some(left_width) = identity_width(width, actions_width, gap) {
        let start = ui.next_widget_position();
        let columns = [
            (start, left_width),
            (start + egui::vec2(left_width + gap, 0.), actions_width),
        ];
        let [mut left, mut right] = columns.map(|(origin, width)| {
            let bottom = ui.max_rect().bottom().max(origin.y);
            let bounds = Rect::from_min_max(origin, egui::pos2(origin.x + width, bottom));
            let mut column = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bounds)
                    .layout(Layout::top_down(Align::Min)),
            );
            // The header can start below the scroll area's initial layout bounds.
            // Use its actual viewport for vertical clipping as the columns grow.
            let mut clip = ui.clip_rect();
            clip.min.x = clip.min.x.max(bounds.left());
            clip.max.x = clip.max.x.min(bounds.right());
            column.set_clip_rect(clip);
            column.set_width(width);
            column
        });
        identity(&mut left);
        actions(&mut right);
        let height = left.min_size().y.max(right.min_size().y);
        ui.allocate_space(egui::vec2(width, height));
    } else {
        identity(ui);
        ui.add_space(6.);
        actions(ui);
    }
}

pub(super) fn channel_action_row(
    ui: &mut egui::Ui,
    buttons: &[WatchButton],
    menu: bool,
) -> Option<ChannelAction> {
    let width = ui.available_width();
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = WATCH_BUTTON_GAP;
        for button in buttons {
            if button.show(ui, width).clicked() {
                action = Some(button.action);
            }
        }
        if menu {
            channel_action_menu(ui, |ui| {
                for (label, choice) in [
                    ("Уведомления", ChannelAction::Notifications),
                    ("Bits", ChannelAction::Bits),
                    ("Копировать ссылку", ChannelAction::CopyLink),
                    ("Открыть страницу в приложении", ChannelAction::Twitch),
                ] {
                    if ui.button(crate::i18n::text(label)).clicked() {
                        action = Some(choice);
                        ui.close_menu();
                    }
                }
            });
        }
    });
    action
}

fn channel_action_menu(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    let menu = egui::menu::menu_custom_button(
        ui,
        egui::Button::new("")
            .min_size(egui::vec2(30., 32.))
            .frame(false),
        contents,
    )
    .response;
    let icon = Rect::from_center_size(menu.rect.center(), Vec2::splat(17.));
    Icon::More.paint(ui.painter(), icon, TEXT);
    let label = crate::i18n::text("Действия канала");
    menu.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    menu.on_hover_text(label);
}

impl Desk {
    pub(super) fn watch_channel_info(&mut self, ui: &mut egui::Ui) {
        if self.channel_login.is_empty() {
            return;
        }
        let t = crate::i18n::text;
        let channel = self
            .state
            .channel
            .as_ref()
            .filter(|ch| ch.login.eq_ignore_ascii_case(&self.channel_login))
            .cloned();
        let buttons = channel_buttons(self.follows_selected_channel(), false);
        let actions_width = action_row_width(ui, &buttons, false);
        let mut identity_action = None;
        let mut button_action = None;
        let mut menu_action = None;
        let vod = self.state.vod.as_ref();
        let login = &self.channel_login;
        let stats = WatchStats {
            live: matches!(self.state.source, Source::Live),
            viewers: self
                .state
                .viewers
                .or_else(|| channel.as_ref().and_then(|ch| ch.viewers)),
            started_at: channel.as_ref().and_then(|ch| ch.started_at.as_deref()),
            link: self.selected_twitch_page(self.position()).ok(),
        };
        let art = &mut self.art;
        let panel = inset(BASE, 12).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8., 7.);
            channel_header_layout(
                ui,
                actions_width,
                |ui| identity_action = watch_identity(ui, art, login, channel.as_ref(), vod),
                |ui| {
                    button_action = channel_action_row(ui, &buttons, false);
                    menu_action = stats.show(ui, login);
                },
            );
        });
        let action = menu_action.or(button_action).or(identity_action);
        if ui.is_rect_visible(panel.response.rect) {
            if let Some(channel) = &channel {
                self.check_channel_follow(channel);
            }
        }
        match action {
            Some(ChannelAction::Profile) => {
                self.channel_tab = ChannelTab::Home;
                self.page = Page::Channel;
            }
            Some(ChannelAction::Category) => {
                if let Some(category) = channel.as_ref().and_then(|ch| ch.category.clone()) {
                    self.open_category(category);
                }
            }
            Some(action) => self.open_channel_action(ui, action),
            None => (),
        }
        if channel.is_some() || crate::OFFICIAL_ONLY {
            ui.add_space(12.);
            self.channel_about(ui, channel.as_ref());
        } else if ui.link(t("Канал на Twitch ↗")).clicked() {
            if let Ok(page) = TwitchPage::channel(&self.channel_login) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(page.as_str()));
            }
        }
    }

    pub(super) fn follows_selected_channel(&self) -> bool {
        self.channel_media.following.unwrap_or_else(|| {
            self.browse
                .list(FeedKind::Following)
                .items
                .iter()
                .any(|card| card.login.eq_ignore_ascii_case(&self.channel_login))
        })
    }

    pub(super) fn open_channel_action(&mut self, ui: &egui::Ui, action: ChannelAction) {
        let page = match action {
            ChannelAction::Follow | ChannelAction::Gift => TwitchPage::about(&self.channel_login),
            ChannelAction::Twitch | ChannelAction::CopyLink => {
                TwitchPage::channel(&self.channel_login)
            }
            ChannelAction::Subscribe => TwitchPage::subscriptions(&self.channel_login),
            ChannelAction::Notifications => Ok(TwitchPage::notifications()),
            ChannelAction::Bits => Ok(TwitchPage::bits()),
            ChannelAction::Profile | ChannelAction::Category => return,
        };
        let result = page.and_then(|page| match action {
            ChannelAction::Follow | ChannelAction::Subscribe | ChannelAction::Gift => {
                self.open_channel_viewer(page)
            }
            ChannelAction::Twitch => self.open_viewer_page(page, true),
            ChannelAction::CopyLink => {
                ui.ctx().copy_text(page.as_str().to_owned());
                Ok(())
            }
            _ => {
                ui.ctx().open_url(egui::OpenUrl::new_tab(page.as_str()));
                Ok(())
            }
        });
        self.report(result);
    }
}

struct WatchStats<'a> {
    live: bool,
    viewers: Option<u64>,
    started_at: Option<&'a str>,
    link: Option<TwitchPage>,
}

impl WatchStats<'_> {
    fn show(&self, ui: &mut egui::Ui, login: &str) -> Option<ChannelAction> {
        let t = crate::i18n::text;
        let mut action = None;
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 32.),
            Layout::right_to_left(Align::Center).with_main_wrap(true),
            |ui| {
                channel_action_menu(ui, |ui| {
                    if ui.button(t("Страница канала")).clicked() {
                        action = Some(ChannelAction::Profile);
                        ui.close_menu();
                    }
                    if let Ok(page) = TwitchPage::channel(login) {
                        ui.hyperlink_to(t("Канал на Twitch ↗"), page.as_str());
                    }
                });
                if let Some(page) = &self.link {
                    if icon_button(ui, Icon::Share, t("Копировать ссылку"), true, false).clicked()
                    {
                        ui.ctx().copy_text(page.as_str().to_owned());
                    }
                }
                if self.live {
                    if let Some(start) = self.started_at.and_then(|value| {
                        time::OffsetDateTime::parse(
                            value,
                            &time::format_description::well_known::Rfc3339,
                        )
                        .ok()
                    }) {
                        let elapsed = (time::OffsetDateTime::now_utc() - start)
                            .whole_seconds()
                            .max(0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{}:{:02}:{:02}",
                                    elapsed / 3600,
                                    elapsed / 60 % 60,
                                    elapsed % 60
                                ))
                                .color(FAINT),
                            )
                            .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    }
                    if let Some(count) = self.viewers {
                        let color = Color32::from_rgb(255, 131, 139);
                        ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.;
                            ui.label(
                                RichText::new(channel_page::number(count))
                                    .strong()
                                    .color(color),
                            )
                            .on_hover_text(crate::i18n::format(
                                "Зрители Twitch: {0}",
                                &[count.to_string()],
                            ));
                            let (icon, _) =
                                ui.allocate_exact_size(Vec2::splat(16.), Sense::hover());
                            Icon::User.paint(ui.painter(), icon, color);
                        });
                    }
                }
            },
        );
        action
    }
}

fn watch_identity(
    ui: &mut egui::Ui,
    art: &mut Artwork,
    login: &str,
    channel: Option<&Channel>,
    vod: Option<&Video>,
) -> Option<ChannelAction> {
    let t = crate::i18n::text;
    let mut action = None;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            let (avatar, response) = ui.allocate_exact_size(Vec2::splat(56.), Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, t("Страница канала"))
            });
            if !art.cover_rounded(
                ui,
                channel.map_or("", |ch| ch.avatar_url.as_str()),
                avatar,
                28,
            ) {
                ui.painter()
                    .circle_filled(avatar.center(), 28., Color32::from_rgb(55, 42, 86));
                ui.painter().text(
                    avatar.center(),
                    egui::Align2::CENTER_CENTER,
                    login.chars().next().unwrap_or('T').to_ascii_uppercase(),
                    FontId::proportional(24.),
                    TEXT,
                );
            }
            if response
                .on_hover_text(t("Страница канала"))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                action = Some(ChannelAction::Profile);
            }
            if vod.is_none() && channel.is_some_and(|ch| ch.stream_id.is_some()) {
                let label = ui.painter().layout_no_wrap(
                    t("В эфире").to_uppercase(),
                    FontId::proportional(10.5),
                    Color32::WHITE,
                );
                let badge = Rect::from_min_size(
                    egui::pos2(avatar.left() + 1., avatar.bottom() - 8.),
                    egui::vec2(label.size().x + 10., 17.),
                );
                ui.painter()
                    .rect_filled(badge, 4, Color32::from_rgb(180, 30, 52));
                ui.painter()
                    .galley(badge.center() - label.size() / 2., label, Color32::WHITE);
                ui.allocate_space(egui::vec2((badge.width() - avatar.width()).max(0.), 6.));
            }
        });
        ui.vertical(|ui| {
            let name = channel.map_or(login, |ch| {
                channel_display_name(ui.ctx(), &ch.name, &ch.login)
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(egui::Button::new(RichText::new(name).size(20.).strong()).frame(false))
                    .on_hover_text(t("Страница канала"))
                    .clicked()
                {
                    action = Some(ChannelAction::Profile);
                }
                if let Some(channel) = channel {
                    broadcaster_badge(ui, channel);
                }
            });
            if let Some(title) = vod
                .map(|v| &v.title)
                .or_else(|| channel.map(|ch| &ch.title))
                .filter(|title| !title.is_empty())
            {
                ui.add(egui::Label::new(RichText::new(title).size(16.).strong()).wrap());
            }
            if let Some(channel) = channel.filter(|_| vod.is_none()) {
                let row_width = ui.available_width();
                ui.horizontal_wrapped(|ui| {
                    if let Some(category) = &channel.category {
                        if stream_category_link(ui, &category.name, row_width).clicked() {
                            action = Some(ChannelAction::Category);
                        }
                    }
                    let language = crate::i18n::LANGUAGES
                        .iter()
                        .find(|lang| lang.code.eq_ignore_ascii_case(&channel.language))
                        .map(|lang| lang.name);
                    if let Some(language) = language {
                        tag(ui, language, row_width);
                    }
                    for value in channel.tags.iter().filter(|tag| !tag.trim().is_empty()) {
                        if !language.is_some_and(|language| language.eq_ignore_ascii_case(value)) {
                            tag(ui, value, row_width);
                        }
                    }
                });
            }
        });
    });
    action
}

fn single_line_label(
    ui: &egui::Ui,
    text: &str,
    font_size: f32,
    width: f32,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        FontId::proportional(font_size),
        color,
    );
    job.wrap.max_width = width.max(1.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

fn stream_category_link(ui: &mut egui::Ui, text: &str, row_width: f32) -> egui::Response {
    let label = single_line_label(ui, text, 14., row_width, ACCENT);
    ui.add(egui::Link::new(label)).on_hover_text(text)
}

fn tag(ui: &mut egui::Ui, text: &str, row_width: f32) -> Rect {
    let label = single_line_label(ui, text, 12., row_width - 8., TEXT);
    let (rect, response) =
        ui.allocate_exact_size(label.size() + egui::vec2(8., 8.), Sense::hover());
    ui.painter().rect_filled(rect, 8, RAIL);
    ui.painter()
        .galley(rect.center() - label.size() / 2., label, TEXT);
    response.on_hover_text(text);
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_header_remains_visible_after_scrolling_past_the_player() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(940., 400.),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let player_height = ui.available_height();
                egui::ScrollArea::vertical()
                    .vertical_scroll_offset(180.)
                    .show(ui, |ui| {
                        ui.allocate_space(egui::vec2(ui.available_width(), player_height));
                        let mut visible = [false; 2];
                        let [identity, actions] = &mut visible;
                        channel_header_layout(
                            ui,
                            260.,
                            |ui| {
                                let label = ui.label("Channel");
                                *identity = ui.is_rect_visible(label.rect);
                            },
                            |ui| {
                                let label = ui.label("Actions");
                                *actions = ui.is_rect_visible(label.rect);
                            },
                        );
                        assert_eq!(visible, [true, true]);
                        ui.allocate_space(egui::vec2(1., 360.));
                    });
            });
        });
    }

    #[test]
    fn watch_actions_fit_beside_the_identity_at_the_reference_width() {
        let ctx = egui::Context::default();
        let mut checked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let buttons = channel_buttons(true, false);
                let width: f32 = buttons.iter().map(|button| button.width(ui)).sum::<f32>()
                    + WATCH_BUTTON_GAP * (buttons.len() - 1) as f32;
                let left = identity_width(930., width, 10.)
                    .expect("the actions belong beside the channel");
                assert!(left >= 230.);
                assert!((left + width + 10. - 930.).abs() < 0.01);
                assert!(identity_width(460., width, 10.).is_none());
                checked = true;
            });
        });
        assert!(checked);
    }

    #[test]
    fn stream_tags_and_subscription_button_stay_inside_the_header() {
        for width in [930., 600., 260.] {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width + 16., 500.),
                )),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!((ui.available_width() - width).abs() < 1.);
                    let buttons = channel_buttons(false, false);
                    let actions_width = action_row_width(ui, &buttons, false);
                    let right = ui.max_rect().right();
                    let mut tags = Vec::new();
                    let mut tag_right = 0.;
                    let mut subscribe = Rect::NOTHING;
                    channel_header_layout(
                        ui,
                        actions_width,
                        |ui| {
                            ui.horizontal_top(|ui| {
                                ui.allocate_space(Vec2::splat(56.));
                                ui.vertical(|ui| {
                                    let row_width = ui.available_width();
                                    tag_right = ui.max_rect().right();
                                    ui.horizontal_wrapped(|ui| {
                                        for name in [
                                            "English", "DJ", "music", "diplo", "BLONDISH",
                                            "Adam Ten", "EDM", "Discip", "techouse", "housetechno",
                                            "ThisIsAnUnusuallyLongUnbrokenTagThatMustStayOnOneLineAndWithinTheHeader",
                                        ] {
                                            tags.push(tag(ui, name, row_width));
                                        }
                                    });
                                });
                            });
                        },
                        |ui| {
                            let row_width = ui.available_width();
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = WATCH_BUTTON_GAP;
                                for button in buttons {
                                    let response = button.show(ui, row_width);
                                    if matches!(button.action, ChannelAction::Subscribe) {
                                        subscribe = response.rect;
                                    }
                                }
                            });
                        },
                    );
                    assert!(subscribe.is_positive());
                    assert!(subscribe.right() <= right + 1., "{subscribe:?} beyond {right}");
                    assert!(tags.iter().all(|rect| rect.right() <= tag_right + 1. && rect.height() <= 25.),
                        "{tags:?} beyond {tag_right}");
                    assert!(tags.iter().any(|rect| rect.top() > tags[0].top() + 12.), "width {width} tags {tags:?}");
                });
            });
        }
    }
}
