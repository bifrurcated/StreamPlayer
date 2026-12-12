mod channel_about;
mod channel_page;
mod chat_layout;
mod directory;
mod keyboard_scroll;
mod language;
mod mini_player;
mod navigation;
mod player_settings;
mod radio;
mod stream_grid;
mod watch_details;
use super::icons::{icon_button, icon_control, Icon};
use super::*;
use egui::{Align, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, Vec2};
use keyboard_scroll::{ScrollAreaKeys, ScrollKeys};
pub(super) use language::LanguagePicker;
pub(super) use player_settings::PlayerSettings;

const BASE: Color32 = Color32::from_rgb(14, 14, 16);
const PANEL: Color32 = Color32::from_rgb(24, 24, 27);
const RAIL: Color32 = Color32::from_rgb(31, 31, 35);
const WELL: Color32 = Color32::from_rgb(8, 8, 10);
const RIM: Color32 = Color32::from_rgb(56, 56, 63);
const FAINT: Color32 = Color32::from_rgb(173, 173, 184);
const TEXT: Color32 = Color32::from_rgb(239, 239, 241);
const ACCENT: Color32 = Color32::from_rgb(191, 148, 255);
const PURPLE: Color32 = Color32::from_rgb(145, 70, 255);
const LIVE_RED: Color32 = Color32::from_rgb(235, 4, 0);

fn local_clips_folder() -> std::path::PathBuf {
    crate::app_data::directory().join("Клипы")
}

fn compact_controls(native: bool, inner_width: f32) -> bool {
    inner_width < if native { 732. } else { 460. }
}

fn separate_seek_row(native: bool, inner_width: f32) -> bool {
    native && inner_width < 440.
}

fn control_bar_height(native: bool, width: f32, seeking: bool) -> f32 {
    let mut height: f32 = if native { 74. } else { 36. };
    if compact_controls(native, width - 24.) {
        height += 36.;
    }
    if seeking && separate_seek_row(native, width - 24.) {
        height += 36.;
    }
    height
}

fn control_tooltip() -> egui::Id {
    egui::Id::new("watch-control-tooltip")
}

fn watch_icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    enabled: bool,
    selected: bool,
) -> egui::Response {
    watch_tooltip(icon_control(ui, icon, label, enabled, selected), label)
}

fn watch_tooltip(response: egui::Response, label: &str) -> egui::Response {
    response.on_hover_ui(|ui| {
        ui.set_max_width(ui.spacing().tooltip_width.min(300.));
        let content = ui.add(egui::Label::new(label).wrap()).rect;
        let padding = ui.spacing().menu_margin;
        let bounds = (content + padding).expand(2.);
        ui.ctx()
            .data_mut(|data| data.insert_temp(control_tooltip(), bounds));
    })
}

#[cfg(test)]
#[test]
fn narrow_watch_reserves_height_for_navigation_and_playback_rows() {
    for width in [336., 400., 450.] {
        assert!(compact_controls(true, width - 24.) && compact_controls(false, width - 24.));
        assert_eq!(control_bar_height(true, width, true), 146.);
        assert_eq!(control_bar_height(true, width, false), 110.);
        assert!(control_bar_height(false, width, true) >= 2. * 32. + 6.);
    }
    assert_eq!(control_bar_height(true, 850., true), 74.);
    assert_eq!(control_bar_height(false, 850., true), 36.);
}

pub(super) fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut fonts = egui::FontDefinitions::default();
    if let Some(bytes) = std::env::var_os("WINDIR")
        .and_then(|p| std::fs::read(std::path::PathBuf::from(p).join("Fonts/segoeui.ttf")).ok())
    {
        fonts
            .font_data
            .insert("Segoe UI".into(), egui::FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "Segoe UI".into());
    }
    fonts.font_data.insert(
        "UI CJK".into(),
        egui::FontData::from_static(include_bytes!("../../assets/fonts/ui-cjk.otf")).into(),
    );
    let family = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    family.push("UI CJK".into());
    if let Some(bytes) = std::env::var_os("WINDIR")
        .and_then(|p| std::fs::read(std::path::PathBuf::from(p).join("Fonts/LeelawUI.ttf")).ok())
    {
        fonts
            .font_data
            .insert("Thai UI".into(), egui::FontData::from_owned(bytes).into());
        family.push("Thai UI".into());
    }
    ctx.set_fonts(fonts);
    let mut s = (*ctx.style()).clone();
    s.visuals = egui::Visuals::dark();
    s.visuals.panel_fill = BASE;
    s.visuals.window_fill = PANEL;
    s.visuals.extreme_bg_color = Color32::from_rgb(42, 42, 46);
    s.visuals.override_text_color = Some(TEXT);
    s.visuals.selection.bg_fill = Color32::from_rgb(99, 49, 173);
    s.visuals.hyperlink_color = ACCENT;
    s.visuals.widgets.inactive.bg_fill = Color32::from_rgb(44, 44, 53);
    s.visuals.widgets.hovered.bg_fill = Color32::from_rgb(63, 59, 74);
    s.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, RIM);
    s.spacing.item_spacing = egui::vec2(8., 7.);
    s.spacing.button_padding = egui::vec2(11., 6.);
    s.text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(15.));
    s.text_styles
        .insert(egui::TextStyle::Button, FontId::proportional(15.));
    ctx.set_style(s);
}

fn add_system_fallback(ctx: &egui::Context, file: &'static str) {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
    let id = egui::Id::new(("system-font", file));
    if ctx.data(|data| data.get_temp::<bool>(id)).is_some() {
        return;
    }
    ctx.data_mut(|data| data.insert_temp(id, true));
    let Some(bytes) = std::env::var_os("WINDIR")
        .and_then(|dir| std::fs::read(std::path::PathBuf::from(dir).join("Fonts").join(file)).ok())
    else {
        return;
    };
    ctx.add_font(FontInsert::new(
        file,
        egui::FontData::from_owned(bytes),
        vec![InsertFontFamily {
            family: egui::FontFamily::Proportional,
            priority: FontPriority::Lowest,
        }],
    ));
}

fn channel_display_name<'a>(ctx: &egui::Context, name: &'a str, login: &'a str) -> &'a str {
    if name.is_empty() {
        return login;
    }
    let font = FontId::proportional(14.);
    let missing: Vec<_> = ctx.fonts(|fonts| {
        name.chars()
            .filter(|&c| !fonts.has_glyph(&font, c))
            .collect()
    });
    for &c in &missing {
        let file = match c as u32 {
            0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7FF => "malgunsl.ttf",
            0x3040..=0x30FF | 0xFF66..=0xFF9F => "msgothic.ttc",
            0x3400..=0x9FFF | 0xF900..=0xFAFF => "msyhl.ttc",
            0x20000..=0x2FFFF => "simsunb.ttf",
            0x1F000..=0x1FAFF => "seguiemj.ttf",
            _ => "seguisym.ttf",
        };
        add_system_fallback(ctx, file);
    }
    if missing.is_empty() {
        name
    } else {
        login
    }
}

#[cfg(all(test, windows))]
#[test]
fn sidebar_names_use_windows_fonts_when_available() {
    let Some(fonts) = std::env::var_os("WINDIR").map(|p| std::path::PathBuf::from(p).join("Fonts"))
    else {
        return;
    };
    let ctx = egui::Context::default();
    style(&ctx);
    for (display, file) in [
        ("울프", "malgunsl.ttf"),
        ("ひらがな", "msgothic.ttc"),
        ("直播", "msyhl.ttc"),
    ] {
        if !fonts.join(file).is_file() {
            continue;
        }
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            channel_display_name(ctx, display, "fixture_channel");
        });
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert_eq!(
                channel_display_name(ctx, display, "fixture_channel"),
                display
            );
        });
    }
}

fn inset(color: Color32, pad: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(color)
        .inner_margin(egui::Margin::same(pad))
}
fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).strong().color(Color32::WHITE))
            .fill(PURPLE)
            .corner_radius(5.),
    )
}
fn secondary(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).color(FAINT));
}

fn panel_button(text: &str, accent: bool) -> egui::Button<'_> {
    let fill = if accent { PURPLE } else { RAIL };
    let label = RichText::new(text).color(if accent { Color32::WHITE } else { TEXT });
    egui::Button::new(label)
        .fill(fill)
        .stroke(Stroke::new(1_f32, if accent { fill } else { RIM }))
        .corner_radius(8.)
        .min_size(egui::vec2(0., 34.))
}

fn volume_control(ui: &mut egui::Ui, volume: &mut f64, maximum: f64, width: f32) -> egui::Response {
    ui.scope(|ui| {
        let spacing = ui.spacing_mut();
        spacing.slider_width = width;
        spacing.slider_rail_height = 4.;
        spacing.interact_size = egui::vec2(38., 22.);
        spacing.item_spacing.x = 6.;

        let visuals = ui.visuals_mut();
        visuals.button_frame = false;
        visuals.selection.bg_fill = PURPLE;
        visuals.widgets.inactive.bg_fill = RIM;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1_f32, ACCENT);
        visuals.widgets.hovered.bg_fill = ACCENT;
        visuals.widgets.active.bg_fill = ACCENT;
        for widget in [
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
        ] {
            widget.corner_radius = 3.into();
            widget.expansion = 0.;
        }
        let mut response = ui.add(
            egui::Slider::new(volume, 0.0..=maximum)
                .step_by(1.)
                .suffix("%")
                .trailing_fill(true)
                .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.32 }),
        );
        if response.hovered() {
            let scroll = ui.input_mut(|input| {
                let scroll = input.raw_scroll_delta.y;
                input.raw_scroll_delta.y = 0.;
                input.smooth_scroll_delta.y = 0.;
                scroll
            });
            if scroll != 0. {
                let next = (*volume + 5. * f64::from(scroll.signum())).clamp(0., maximum);
                if next != *volume {
                    *volume = next;
                    response.mark_changed();
                    ui.ctx().request_repaint();
                }
            }
        }
        response
    })
    .inner
}

#[cfg(test)]
#[test]
fn volume_wheel_changes_only_the_hovered_control_and_respects_its_limit() {
    let ctx = egui::Context::default();
    let mut volume = 98.;
    let mut frame = |pointer: Option<(egui::Pos2, f32)>| {
        let mut input = egui::RawInput::default();
        if let Some((position, delta)) = pointer {
            input.events.push(egui::Event::PointerMoved(position));
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0., delta),
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut rect = Rect::NOTHING;
        let mut changed = false;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = volume_control(ui, &mut volume, 100., 70.);
                rect = response.rect;
                changed = response.changed();
            });
        });
        (rect, changed, volume)
    };

    let (rect, _, _) = frame(None);
    let over_control = rect.left_center() + egui::vec2(10., 0.);
    let (_, changed, value) = frame(Some((over_control, 1.)));
    assert!(changed);
    assert_eq!(value, 100.);
    let (_, changed, value) = frame(Some((over_control, -1.)));
    assert!(changed);
    assert_eq!(value, 95.);
    let (_, changed, value) = frame(Some((rect.center_bottom() + egui::vec2(0., 100.), -1.)));
    assert!(!changed);
    assert_eq!(value, 95.);
}

fn broadcaster_badge(ui: &mut egui::Ui, channel: &Channel) {
    use crate::services::BroadcasterRole;
    let (icon, label) = match channel.role {
        BroadcasterRole::Partner => (Icon::Partner, crate::i18n::text("Партнёр Twitch")),
        BroadcasterRole::Affiliate => (Icon::Affiliate, crate::i18n::text("Компаньон Twitch")),
        BroadcasterRole::Standard => return,
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(17.), Sense::hover());
    icon.paint(ui.painter(), rect, ACCENT);
    response.on_hover_text(label);
}

fn pagination_tail(ui: &mut egui::Ui, message: &str) -> bool {
    let response = ui
        .horizontal(|ui| {
            ui.spinner();
            secondary(ui, message);
        })
        .response;
    ui.is_rect_visible(response.rect)
}

fn search_field(
    ui: &mut egui::Ui,
    bounds: Rect,
    id: egui::Id,
    text: &mut String,
    hint: &str,
    submit: Option<&str>,
) -> (egui::Response, bool) {
    let painter = ui.painter().clone();
    let border = painter.add(egui::Shape::Noop);
    let mut right = bounds.right() - 2.;
    let mut submit_clicked = false;
    if let Some(label) = submit {
        let action =
            Rect::from_center_size(egui::pos2(right - 16., bounds.center().y), Vec2::splat(32.));
        let mut button = chat_child(
            ui,
            "search-submit",
            action,
            Layout::left_to_right(Align::Center),
        );
        submit_clicked = icon_button(&mut button, Icon::Search, label, true, false).clicked();
        right = action.left();
    }
    let mut clear_clicked = false;
    if !text.is_empty() && bounds.width() >= 160. {
        let action =
            Rect::from_center_size(egui::pos2(right - 16., bounds.center().y), Vec2::splat(32.));
        let mut button = chat_child(
            ui,
            "search-clear",
            action,
            Layout::left_to_right(Align::Center),
        );
        clear_clicked = icon_button(
            &mut button,
            Icon::Close,
            crate::i18n::text("Очистить поиск"),
            true,
            false,
        )
        .clicked();
        right = action.left();
    }
    let mut left = bounds.left() + 8.;
    if submit.is_none() {
        Icon::Search.paint(
            &painter,
            Rect::from_center_size(egui::pos2(left + 9., bounds.center().y), Vec2::splat(17.)),
            FAINT,
        );
        left += 25.;
    }
    let field = Rect::from_min_max(
        egui::pos2(left, bounds.top() + 2.),
        egui::pos2(right - 3., bounds.bottom() - 2.),
    );
    let mut entry = chat_child(
        ui,
        "search-text",
        field,
        Layout::left_to_right(Align::Center),
    );
    let mut input = entry.add_sized(
        field.size(),
        egui::TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .frame(false)
            .margin(egui::vec2(2., 5.))
            .char_limit(120),
    );
    if clear_clicked {
        text.clear();
        input.mark_changed();
        input.request_focus();
    }
    let focused = input.has_focus();
    let outline = if focused { ACCENT } else { RIM };
    painter.set(border, egui::Shape::rect_filled(bounds, 7., WELL));
    painter.rect_stroke(
        bounds,
        7.,
        Stroke::new(if focused { 1.5_f32 } else { 1_f32 }, outline),
        egui::StrokeKind::Inside,
    );
    (input, submit_clicked)
}

#[cfg(test)]
#[test]
fn clear_search_restores_input_focus_without_submitting() {
    let ctx = egui::Context::default();
    let bounds = Rect::from_min_size(egui::pos2(12., 12.), egui::vec2(260., 36.));
    let mut query = "Отслеживаемые каналы".to_owned();
    let mut frame = |events| {
        let mut feedback = None;
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (input, submit) = search_field(
                        ui,
                        bounds,
                        egui::Id::new("search-test"),
                        &mut query,
                        "Каналы и категории",
                        Some("Найти"),
                    );
                    feedback = Some((input.changed(), input.has_focus(), submit));
                });
            },
        );
        feedback.unwrap()
    };
    frame(vec![]);
    let clear = egui::pos2(bounds.right() - 50., bounds.center().y);
    frame(vec![egui::Event::PointerMoved(clear)]);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![button(clear, true)]);
    assert_eq!(frame(vec![button(clear, false)]), (true, true, false));
    let search = egui::pos2(bounds.right() - 18., bounds.center().y);
    frame(vec![egui::Event::PointerMoved(search)]);
    frame(vec![button(search, true)]);
    assert!(frame(vec![button(search, false)]).2);
    assert!(query.is_empty());
}

fn channel_tabs(
    ui: &mut egui::Ui,
    active: &mut ChannelTab,
    guest_about_only: bool,
    telegram: bool,
) {
    if *active == ChannelTab::Telegram && !telegram
        || guest_about_only && !matches!(*active, ChannelTab::About | ChannelTab::Telegram)
    {
        *active = ChannelTab::About;
    }
    if guest_about_only && !telegram {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for (tab, label) in [
            (ChannelTab::Home, crate::i18n::text("Главная")),
            (ChannelTab::About, crate::i18n::text("Описание")),
            (ChannelTab::Clips, crate::i18n::text("Клипы")),
            (ChannelTab::Videos, crate::i18n::text("Видео")),
            (ChannelTab::Schedule, crate::i18n::text("Расписание")),
            (ChannelTab::Chat, crate::i18n::text("Чат")),
            (ChannelTab::Telegram, crate::i18n::text("Telegram")),
        ] {
            if tab == ChannelTab::Telegram && !telegram
                || guest_about_only && !matches!(tab, ChannelTab::About | ChannelTab::Telegram)
            {
                continue;
            }
            if ui.selectable_label(*active == tab, label).clicked() {
                *active = tab;
            }
        }
    });
    ui.separator();
}

#[cfg(test)]
#[test]
fn telegram_tab_follows_published_links_in_full_and_guest_profiles() {
    for guest in [false, true] {
        for available in [false, true] {
            let ctx = egui::Context::default();
            let mut active = ChannelTab::Telegram;
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    channel_tabs(ui, &mut active, guest, available);
                });
            });
            let labels: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect();
            assert_eq!(labels.contains(&crate::i18n::text("Telegram")), available);
            assert_eq!(active == ChannelTab::Telegram, available);
            assert_eq!(labels.contains(&crate::i18n::text("Чат")), !guest);
        }
    }
}

fn chat_child(ui: &mut egui::Ui, id: &str, rect: Rect, layout: Layout) -> egui::Ui {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(layout),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child
}

fn nickname_color(msg: &ChatMessage) -> Color32 {
    const COLORS: [[u8; 3]; 5] = [
        [191, 148, 255],
        [95, 204, 220],
        [255, 167, 112],
        [100, 215, 147],
        [241, 143, 181],
    ];
    let [r, g, b] = msg.color.unwrap_or_else(|| {
        COLORS[msg
            .user_id
            .bytes()
            .fold(0usize, |n, b| n.wrapping_mul(31).wrapping_add(b as usize))
            % COLORS.len()]
    });
    let lum = (u32::from(r) * 3 + u32::from(g) * 6 + u32::from(b)) / 10;
    let lift = 120u32.saturating_sub(lum) as u8;
    Color32::from_rgb(
        r.saturating_add(lift),
        g.saturating_add(lift),
        b.saturating_add(lift),
    )
}
fn clock(seconds: f64) -> String {
    let t = seconds.max(0.) as u64;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        format!("{:02}:{:02}", t / 60, t % 60)
    }
}

fn watch_keyboard_available(ctx: &egui::Context) -> bool {
    !ctx.wants_keyboard_input() && !ctx.memory(|m| m.any_popup_open())
}

fn watch_space_pressed(ctx: &egui::Context) -> bool {
    if !watch_keyboard_available(ctx) {
        return false;
    }
    ctx.input_mut(|input| {
        if !input.focused {
            return false;
        }
        let mut pressed = false;
        input.events.retain(|event| {
            if let egui::Event::Key {
                key: egui::Key::Space,
                pressed: true,
                repeat,
                modifiers: egui::Modifiers::NONE,
                ..
            } = event
            {
                pressed |= !repeat;
                false
            } else {
                true
            }
        });
        pressed
    })
}

fn arrow_steps(ctx: &egui::Context, forward: egui::Key, backward: egui::Key) -> i64 {
    if !watch_keyboard_available(ctx) {
        return 0;
    }
    consume_arrow_steps(ctx, forward, backward)
}

fn consume_arrow_steps(ctx: &egui::Context, forward: egui::Key, backward: egui::Key) -> i64 {
    ctx.input_mut(|input| {
        if !input.focused || input.modifiers != egui::Modifiers::NONE {
            return 0;
        }
        let next = input.count_and_consume_key(egui::Modifiers::NONE, forward) as i64;
        let previous = input.count_and_consume_key(egui::Modifiers::NONE, backward) as i64;
        next - previous
    })
}

#[derive(Default)]
pub(super) struct WatchArrowScroll {
    remaining: f32,
}

impl WatchArrowScroll {
    pub(super) fn add_steps(&mut self, steps: i64) {
        if steps == 0 {
            return;
        }
        let delta = 64. * steps as f32;
        if delta * self.remaining < 0. {
            self.remaining = 0.;
        }
        self.remaining = (self.remaining + delta).clamp(-128., 128.);
    }

    fn advance(&mut self, elapsed: f32) -> f32 {
        let fraction = 1. - (-elapsed.clamp(0., 0.05) / 0.075).exp();
        let mut delta = self.remaining * fraction;
        if (self.remaining - delta).abs() < 0.5 {
            delta = self.remaining;
        }
        self.remaining -= delta;
        delta
    }

    fn stop_at_edge(&mut self, offset: f32, max_offset: f32) {
        if (self.remaining > 0. && offset >= max_offset) || (self.remaining < 0. && offset <= 0.) {
            self.remaining = 0.;
        }
    }
}

#[test]
fn watch_arrows_ease_each_step_and_discard_pending_scroll_on_reversal_or_at_an_edge() {
    let mut scroll = WatchArrowScroll::default();
    scroll.add_steps(1);
    let first_frame = scroll.advance(1. / 60.);
    assert!(first_frame > 0. && first_frame < 32.);
    let distance = first_frame + (0..60).map(|_| scroll.advance(1. / 60.)).sum::<f32>();
    assert!((distance - 64.).abs() < 0.01);

    scroll.add_steps(20);
    assert_eq!(scroll.remaining, 128.);
    scroll.add_steps(-1);
    assert_eq!(scroll.remaining, -64.);
    scroll.stop_at_edge(0., 640.);
    assert_eq!(scroll.advance(1. / 60.), 0.);
}

#[test]
fn a_held_space_toggles_once_and_focused_text_keeps_the_key() {
    let ctx = egui::Context::default();
    let frame = |pressed: bool, editor: bool| {
        let mut toggled = false;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Space,
                    physical_key: Some(egui::Key::Space),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let text = ui.text_edit_singleline(&mut String::new());
                    if editor {
                        text.request_focus();
                    } else {
                        text.surrender_focus();
                    }
                    toggled = watch_space_pressed(ctx);
                });
            },
        );
        toggled
    };
    assert!(frame(true, false));
    assert!(!frame(true, false));
    assert!(!frame(false, false));
    assert!(!frame(true, true));
    assert!(!frame(false, true));
    assert!(frame(true, false));
}

#[test]
fn seek_arrows_handle_repeats_and_leave_focused_chat_and_menus_alone() {
    let ctx = egui::Context::default();
    let frame = |events: Vec<egui::Event>, editor: bool, popup: bool| {
        let mut offset = 0;
        let mut unconsumed = false;
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let edit = ui.text_edit_singleline(&mut String::new());
                    if editor {
                        edit.request_focus();
                    } else {
                        edit.surrender_focus();
                    }
                    if popup {
                        ctx.memory_mut(|m| m.open_popup(egui::Id::new("test-menu")));
                    }
                    offset = arrow_steps(ctx, egui::Key::ArrowRight, egui::Key::ArrowLeft) * 5;
                    unconsumed = ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft));
                });
            },
        );
        (offset, unconsumed)
    };
    let arrow = |key, repeat| egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![], false, false);
    assert_eq!(
        frame(
            vec![
                arrow(egui::Key::ArrowRight, false),
                arrow(egui::Key::ArrowRight, true)
            ],
            false,
            false
        )
        .0,
        10
    );
    assert_eq!(
        frame(vec![arrow(egui::Key::ArrowLeft, false)], true, false),
        (0, true)
    );
    assert_eq!(
        frame(vec![arrow(egui::Key::ArrowLeft, true)], false, true),
        (0, true)
    );
}

fn chat_message(
    ui: &mut egui::Ui,
    msg: &ChatMessage,
    badges: &HashMap<String, (String, String)>,
    emotes: &EmoteCatalog,
    art: &mut Artwork,
    community_emotes: bool,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(3., 1.);
        {
            ui.label(
                RichText::new(clock(msg.at_ms as f64 / 1000.))
                    .small()
                    .color(FAINT),
            );
        }
        if let Some(parent) = &msg.reply_author {
            ui.label(RichText::new(format!("↳ @{parent}")).small().color(FAINT));
        }
        for id in &msg.badges {
            if let Some((title, url)) = badges.get(id) {
                if let Some(img) = art.image(ui, url, 18.) {
                    img.on_hover_text(title);
                }
            }
        }
        ui.label(
            RichText::new(format!("{}:", msg.user))
                .strong()
                .color(nickname_color(msg)),
        );
        let mut content = |ui: &mut egui::Ui, text: &str, twitch_url: Option<&str>| {
            if let Some(url) = twitch_url {
                if let Some(image) = art.image(ui, url, 23.) {
                    image.on_hover_text(text);
                } else {
                    ui.label(text);
                }
                return;
            }
            for word in text.split_whitespace() {
                let e = msg
                    .fragments
                    .is_empty()
                    .then(|| emotes.lookup(Provider::Twitch, word))
                    .flatten()
                    .or_else(|| {
                        community_emotes
                            .then(|| {
                                Provider::COMMUNITY
                                    .into_iter()
                                    .find_map(|p| emotes.lookup(p, word))
                            })
                            .flatten()
                    });
                if let Some(e) = e {
                    if let Some(image) = art.image(ui, &e.url, 23.) {
                        image.on_hover_text(word);
                        continue;
                    }
                }
                ui.label(word);
            }
        };
        if msg.fragments.is_empty() {
            content(ui, &msg.text, None);
        } else {
            for frag in &msg.fragments {
                content(ui, &frag.text, frag.emote_url.as_deref());
            }
        }
    });
}

fn idle_cover(ui: &mut egui::Ui, rect: Rect, logo: egui::TextureId, empty: bool, loading: bool) {
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, 0., Color32::from_rgb(11, 27, 32));
    if rect.width() >= 510. {
        let size = (rect.width() * 0.24).min(rect.height() * 0.68);
        let center = egui::pos2(rect.right() - rect.width() * 0.20, rect.center().y);
        egui::Image::new((logo, Vec2::splat(size)))
            .paint_at(ui, Rect::from_center_size(center, Vec2::splat(size)));
    }
    let x = rect.left() + (rect.width() * 0.065).clamp(18., 55.);
    let y = rect.center().y;
    if empty {
        let size = if rect.width() < 510. { 26. } else { 34. };
        p.text(
            egui::pos2(x, y - 22.),
            egui::Align2::LEFT_CENTER,
            crate::i18n::text("Откройте канал Twitch"),
            FontId::proportional(size),
            TEXT,
        );
        let button = Rect::from_min_size(egui::pos2(x, y + 12.), egui::vec2(144., 34.));
        let r = ui.interact(button, ui.id().with("choose-channel"), Sense::click());
        p.rect_filled(
            button,
            5.,
            if r.hovered() {
                Color32::from_rgb(119, 44, 232)
            } else {
                PURPLE
            },
        );
        p.text(
            button.center(),
            egui::Align2::CENTER_CENTER,
            crate::i18n::text("Выбрать канал"),
            FontId::proportional(15.),
            Color32::WHITE,
        );
        if r.clicked() {
            ui.memory_mut(|m| m.request_focus(egui::Id::new("channel-search")));
        }
    } else {
        let title = if loading {
            crate::i18n::text("Подключение к эфиру…")
        } else {
            crate::i18n::text("Видео не воспроизводится")
        };
        p.text(
            egui::pos2(x, y),
            egui::Align2::LEFT_CENTER,
            title,
            FontId::proportional(23.),
            TEXT,
        );
    }
}

impl Desk {
    fn toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("header")
            .exact_height(52.)
            .frame(inset(PANEL, 0))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let mut right = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink2(egui::vec2(12., 0.)))
                        .layout(Layout::right_to_left(Align::Center)),
                );
                let account = self
                    .state
                    .login
                    .as_deref()
                    .unwrap_or(crate::i18n::text("Войти"));
                if primary(&mut right, account).clicked() {
                    self.open_account();
                }
                if icon_button(
                    &mut right,
                    Icon::Settings,
                    crate::i18n::text("Настройки приложения"),
                    true,
                    self.page == Page::Settings,
                )
                .clicked()
                {
                    self.page = if self.page != Page::Settings {
                        Page::Settings
                    } else if self.channel_login.is_empty() {
                        Page::Home
                    } else {
                        Page::Watch
                    };
                    self.browse.popup = false;
                }
                if self.updater.available()
                    && right
                        .button("⬇")
                        .on_hover_text(crate::i18n::text("Скачать обновление"))
                        .clicked()
                {
                    self.page = Page::Settings;
                    self.browse.popup = false;
                }
                if icon_button(
                    &mut right,
                    Icon::Language,
                    crate::i18n::text("Язык интерфейса"),
                    true,
                    self.language_picker.is_some(),
                )
                .clicked()
                {
                    self.open_languages();
                }
                for tab in super::inbox::InboxTab::ALL.into_iter().rev() {
                    let button = icon_button(
                        &mut right,
                        tab.icon(),
                        tab.title(),
                        true,
                        self.inbox.open && self.inbox.tab == tab,
                    );
                    if button.clicked() {
                        self.toggle_inbox(tab);
                    }
                    if self.inbox.unread(tab) {
                        let center = button.rect.right_top() + egui::vec2(-6., 6.);
                        ui.painter().circle_filled(center, 5., PANEL);
                        ui.painter().circle_filled(center, 3.5, ACCENT);
                    }
                    if self.inbox.open && self.inbox.tab == tab {
                        self.inbox.anchor = Some(egui::pos2(button.rect.right(), rect.bottom()));
                    }
                }
                let mut left = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink2(egui::vec2(12., 0.)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let mut home = left
                    .add(egui::Image::new((self.logo.id(), Vec2::splat(30.))).sense(Sense::click()))
                    .on_hover_text(crate::i18n::text("Главная"))
                    .clicked();
                if rect.width() >= 1100. {
                    home |= left
                        .add(
                            egui::Button::new(RichText::new(crate::APP_NAME).size(19.).strong())
                                .frame(false),
                        )
                        .clicked();
                }
                if home {
                    self.page = Page::Home;
                    self.browse.popup = false;
                }
                if left
                    .selectable_label(
                        self.page == Page::Following,
                        crate::i18n::text("Отслеживаемое"),
                    )
                    .clicked()
                {
                    self.page = Page::Following;
                    self.browse.popup = false;
                }
                if left
                    .selectable_label(
                        matches!(self.page, Page::Categories | Page::Category),
                        crate::i18n::text("Просмотр"),
                    )
                    .clicked()
                {
                    self.open_categories_page();
                }
                let start = left.min_rect().right() + 14.;
                let end = right.min_rect().left() - 14.;
                let width = (end - start).clamp(0., 480.);
                let sr = Rect::from_center_size(
                    egui::pos2((start + end) * 0.5, rect.center().y),
                    egui::vec2(width, 36.),
                );
                if width < 96. {
                    return;
                }
                let mut search = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sr)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let search_hint = if self.searching_categories() {
                    crate::i18n::text("Поиск категорий")
                } else {
                    crate::i18n::text("Каналы и категории")
                };
                let (r, submitted) = search_field(
                    &mut search,
                    sr,
                    egui::Id::new("channel-search"),
                    &mut self.input,
                    search_hint,
                    Some(crate::i18n::text("Показать результаты поиска")),
                );
                let enter = r.lost_focus() && search.input(|i| i.key_pressed(egui::Key::Enter));
                self.search_input(ctx, &r, sr, rect.bottom(), enter, submitted);
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() - 1.,
                    Stroke::new(1.0_f32, RIM),
                );
            });
    }
    fn account_page(&mut self, ui: &mut egui::Ui) {
        use watch_details::{action_pill, ActionTone};
        let t = crate::i18n::text;
        if action_pill(ui, Icon::Back, t("Назад"), ActionTone::Neutral).clicked() {
            self.page = if self.channel_login.is_empty() {
                Page::Home
            } else {
                Page::Watch
            };
            return;
        }
        ui.add_space(14.);
        inset(PANEL, 16)
            .corner_radius(13)
            .stroke(Stroke::new(1_f32, RIM))
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(510.));
                ui.horizontal(|ui| {
                    let (icon, _) = ui.allocate_exact_size(Vec2::splat(32.), Sense::hover());
                    ui.painter()
                        .rect_filled(icon, 8., Color32::from_rgb(54, 36, 88));
                    Icon::User.paint(ui.painter(), icon.shrink(6.), ACCENT);
                    ui.label(RichText::new(t("Аккаунт Twitch")).size(22.).strong());
                });
                let signed_in = self.state.login.is_some();
                if let Some(login) = &self.state.login {
                    ui.add_space(6.);
                    ui.label(RichText::new(format!("@{login}")).color(FAINT));
                }
                ui.add_space(12.);
                let label = if signed_in {
                    t("Войти повторно")
                } else {
                    t("Войти в Twitch")
                };
                ui.add_enabled_ui(
                    !self.signing_out && self.state.auth_cancel.is_none(),
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if action_pill(ui, Icon::SignIn, label, ActionTone::Accent).clicked() {
                                self.sign_in_for(Page::Account);
                            }
                            if signed_in
                                && action_pill(
                                    ui,
                                    Icon::SignOut,
                                    t("Выйти из аккаунта"),
                                    ActionTone::Danger,
                                )
                                .clicked()
                            {
                                self.sign_out();
                            }
                        });
                    },
                );
                if !self.auth_status.is_empty() && self.browse.after_login.is_none() {
                    ui.add_space(8.);
                    secondary(ui, self.auth_status.clone());
                }
            });
    }

    fn login_dialog(&mut self, ctx: &egui::Context) {
        let loading = self.state.auth_cancel.is_some();
        let t = crate::i18n::text;
        let mut dismiss = false;
        let modal = egui::Modal::new(egui::Id::new("twitch-login"))
            .frame(
                inset(PANEL, 18)
                    .stroke(Stroke::new(1_f32, RIM))
                    .corner_radius(12),
            )
            .backdrop_color(Color32::from_black_alpha(180))
            .show(ctx, |ui| {
                ui.set_width(460.0_f32.min(ctx.screen_rect().width() - 56.));
                ui.horizontal(|ui| {
                    ui.image((self.logo.id(), Vec2::splat(30.)));
                    ui.label(RichText::new(t("Вход в Twitch")).size(22.).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        dismiss =
                            icon_button(ui, Icon::Close, t("Закрыть окно входа"), true, false)
                                .clicked();
                    });
                });
                ui.add_space(6.);
                if loading {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        secondary(ui, t("Дождитесь завершения входа в Twitch."));
                    });
                } else {
                    if !self.auth_status.is_empty() {
                        ui.colored_label(Color32::LIGHT_RED, &self.auth_status);
                    }
                    if self.services.saved_client_id().is_none() {
                        ui.label(t("Client ID приложения Twitch"));
                        ui.text_edit_singleline(&mut self.client_id);
                        ui.monospace(crate::services::REDIRECT);
                    }
                    if primary(ui, t("Повторить вход")).clicked() {
                        self.begin_sign_in();
                    }
                }
            });
        if dismiss
            || (modal.is_top_modal
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
        {
            self.cancel_sign_in();
        }
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let dvr = self.player.as_ref().and_then(|p| p.dvr());
        let (start, end, at) = if let Some(dvr) = &dvr {
            let (start, end) = (dvr.ranges[0].0, dvr.ranges.last().unwrap().1);
            (start, end, dvr.position.unwrap_or(end))
        } else if let Some(vod) = &self.state.vod {
            (0, self.recording_end_ms(vod), self.state.replay.position_ms)
        } else {
            ui.add_space(9.);
            return;
        };
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.), Sense::hover());
        let track = Rect::from_min_max(
            egui::pos2(rect.left() + 6., rect.bottom() - 14.),
            egui::pos2(rect.right() - 6., rect.bottom()),
        );
        let seekable = end > start && self.state.media_open;
        let response = ui.interact(
            track,
            ui.id().with("seek-track"),
            if seekable {
                Sense::click_and_drag()
            } else {
                Sense::hover()
            },
        );
        let y = track.center().y;
        let x = |time: i64| {
            let fraction = (time - start) as f64 / (end - start).max(1) as f64;
            egui::lerp(track.x_range(), fraction.clamp(0., 1.) as f32)
        };
        let pointer_time = |x: f32| {
            let fraction = ((x - track.left()) / track.width().max(1.)).clamp(0., 1.);
            start + ((end - start) as f64 * f64::from(fraction)).round() as i64
        };
        if seekable && (response.dragged() || response.drag_stopped() || response.clicked()) {
            if let Some(pointer) = response.interact_pointer_pos() {
                self.drag_time = Some(pointer_time(pointer.x) as f64);
            }
        }
        let shown = self
            .drag_time
            .map_or(at, |t| t as i64)
            .clamp(start, end.max(start));
        let label_y = rect.top() + 8.;
        let painter = ui.painter();
        painter.text(
            egui::pos2(track.left(), label_y),
            egui::Align2::LEFT_CENTER,
            clock((shown - start) as f64 / 1000.),
            FontId::proportional(13.),
            TEXT,
        );
        painter.text(
            egui::pos2(track.right(), label_y),
            egui::Align2::RIGHT_CENTER,
            clock((end - start) as f64 / 1000.),
            FontId::proportional(13.),
            FAINT,
        );
        painter.line_segment(
            [egui::pos2(track.left(), y), egui::pos2(track.right(), y)],
            Stroke::new(3_f32, RIM),
        );
        if !seekable {
            return;
        }
        if let Some(dvr) = &dvr {
            for &(from, to) in &dvr.ranges {
                painter.line_segment(
                    [egui::pos2(x(from), y), egui::pos2(x(to), y)],
                    Stroke::new(3_f32, FAINT),
                );
                if from < shown {
                    painter.line_segment(
                        [egui::pos2(x(from), y), egui::pos2(x(shown.min(to)), y)],
                        Stroke::new(3_f32, ACCENT),
                    );
                }
            }
        } else {
            painter.line_segment(
                [egui::pos2(track.left(), y), egui::pos2(x(shown), y)],
                Stroke::new(3_f32, ACCENT),
            );
        }
        painter.circle_filled(egui::pos2(x(shown), y), 5.5, ACCENT);
        if (response.hovered() || response.dragged()) && self.watch_shortcuts_allowed() {
            if let Some(pointer) = ui.ctx().pointer_hover_pos() {
                let target = pointer_time(pointer.x);
                let label = if let Some(dvr) = &dvr {
                    let nearest = dvr.nearest(target).unwrap_or(end);
                    crate::i18n::format("−{0} от эфира", &[clock((end - nearest) as f64 / 1000.)])
                } else {
                    clock(target as f64 / 1000.)
                };
                self.paint_seek_preview(ui, rect, x(target), target, end, &label);
            }
        }
        if response.drag_stopped() || response.clicked() {
            response.surrender_focus();
            if let Some(t) = self.drag_time.take() {
                let r = if let Some((dvr, player)) = dvr.as_ref().zip(self.player.as_ref()) {
                    if t >= end as f64 - 500. {
                        player.resume_live()
                    } else {
                        player.seek_live(dvr.nearest(t as i64).unwrap(), false)
                    }
                } else {
                    self.seek_time(t as i64)
                };
                self.report(r);
            }
        }
    }

    fn paint_seek_preview(
        &mut self,
        ui: &egui::Ui,
        timeline: Rect,
        x: f32,
        at: i64,
        end: i64,
        clock_label: &str,
    ) {
        if !self.state.seek_storyboard_requested {
            if let Some(video) = &self.state.vod {
                self.state.seek_storyboard_requested = true;
                let epoch = self.state.media_epoch;
                let id = video.id.clone();
                let thumbnail = video.thumbnail_url.clone();
                self.job(move |services| {
                    Event::SeekStoryboard(
                        epoch,
                        services.seek_storyboard(&id, &thumbnail).ok().flatten(),
                    )
                });
            }
        }
        let frame = self
            .state
            .seek_storyboard
            .as_ref()
            .and_then(|board| board.frame(at, end));
        let viewport = ui.clip_rect().intersect(ui.ctx().screen_rect());
        if viewport.width() < 20. || viewport.height() < 32. {
            return;
        }
        let layer = egui::LayerId::new(egui::Order::Tooltip, ui.id().with("seek-preview"));
        let painter = ui.ctx().layer_painter(layer).with_clip_rect(viewport);
        let label = painter.layout_no_wrap(clock_label.to_owned(), FontId::proportional(13.), TEXT);
        let width = if frame.is_some() {
            216.
        } else {
            label.size().x + 20.
        }
        .min(viewport.width());
        let image_height = frame.as_ref().map_or(0., |tile| {
            (width - 12.).max(0.) * tile.size[1] as f32 / tile.size[0] as f32
        });
        let height = image_height + if frame.is_some() { 36. } else { 28. };
        if height > viewport.height() {
            return;
        }
        let x = (x - width / 2.).clamp(viewport.left(), viewport.right() - width);
        let above = timeline.top() - height - 6.;
        let y = if above >= viewport.top() {
            above
        } else {
            (timeline.bottom() + 6.).clamp(viewport.top(), viewport.bottom() - height)
        };
        let card = Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height));
        painter.rect(
            card,
            6.,
            PANEL,
            Stroke::new(1_f32, RIM),
            egui::StrokeKind::Inside,
        );
        if let Some(frame) = frame {
            let image = Rect::from_min_size(
                card.min + egui::vec2(6., 6.),
                egui::vec2(width - 12., image_height),
            );
            let uv = Rect::from_min_max(
                egui::pos2(frame.uv_min[0], frame.uv_min[1]),
                egui::pos2(frame.uv_max[0], frame.uv_max[1]),
            );
            painter.rect_filled(image, 0., WELL);
            self.art.paint_region(&painter, frame.url, image, uv);
        }
        painter.galley(
            egui::pos2(
                card.center().x - label.size().x / 2.,
                card.bottom() - 14. - label.size().y / 2.,
            ),
            label,
            TEXT,
        );
        ui.ctx()
            .data_mut(|data| data.insert_temp(control_tooltip(), card));
    }
    fn engine_switch(&mut self, ui: &mut egui::Ui) {
        if crate::OFFICIAL_ONLY {
            return;
        }
        let mut engine = self.prefs.engine;
        watch_tooltip(
            ui.selectable_value(&mut engine, Engine::Web, "Web"),
            crate::i18n::text("Официальный плеер Twitch"),
        );
        watch_tooltip(
            ui.selectable_value(&mut engine, Engine::Hls, "HLS"),
            crate::i18n::text("Прямой поток через libmpv"),
        );
        if engine != self.prefs.engine {
            self.switch_engine(engine);
        }
    }
    fn controls(&mut self, ui: &mut egui::Ui, seek: Option<bool>) {
        let native = self.prefs.engine == Engine::Hls;
        if native {
            self.timeline(ui);
        }
        let split = compact_controls(native, ui.available_width());
        let separate_seek = separate_seek_row(native, ui.available_width());
        ui.horizontal(|ui| {
            self.playback_buttons(ui, native);
            if !split {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.view_buttons(ui, native, seek)
                });
            }
        });
        if split {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.view_buttons(ui, native, seek.filter(|_| !separate_seek))
                })
            });
        }
        if let Some(forward) = seek.filter(|_| separate_seek) {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                self.seek_buttons(ui, forward);
            });
        }
        if self.watch_shortcuts_allowed() {
            if watch_space_pressed(ui.ctx()) {
                let result = self.toggle_pause();
                self.report(result);
            }
            if self.fullscreen || self.prefs.theater {
                let steps = arrow_steps(ui.ctx(), egui::Key::ArrowUp, egui::Key::ArrowDown);
                if steps != 0 {
                    let result = self.adjust_volume(steps);
                    self.report(result);
                }
            }
            let offset = arrow_steps(ui.ctx(), egui::Key::ArrowRight, egui::Key::ArrowLeft) * 5;
            if offset != 0 {
                let result = self.seek_relative(offset);
                self.report(result);
            }
        }
    }
    fn playback_buttons(&mut self, ui: &mut egui::Ui, native: bool) {
        ui.spacing_mut().item_spacing.x = 4.;
        let stopped = !self.state.media_open && !self.channel_login.is_empty();
        let enabled = stopped || self.state.playing || self.state.paused;
        let paused = self.state.paused || stopped;
        self.engine_switch(ui);
        if (native || stopped)
            && watch_icon_button(
                ui,
                if paused { Icon::Play } else { Icon::Pause },
                if stopped {
                    crate::i18n::text("Открыть видео снова")
                } else if paused {
                    crate::i18n::text("Продолжить")
                } else {
                    crate::i18n::text("Пауза")
                },
                enabled,
                false,
            )
            .clicked()
        {
            let r = if stopped {
                self.status = "Открываем плеер Twitch…".into();
                let start = self
                    .state
                    .vod
                    .as_ref()
                    .map_or(0., |video| self.prefs.recordings.position(video));
                self.play_selected(start)
            } else {
                self.toggle_pause()
            };
            self.report(r);
        }
        if watch_icon_button(
            ui,
            Icon::Stop,
            crate::i18n::text("Остановить видео и освободить память плеера"),
            self.state.media_open,
            false,
        )
        .clicked()
        {
            self.stop_media();
            self.status = "Остановлено".into();
        }
        if native {
            if watch_icon_button(
                ui,
                if self.muted {
                    Icon::Muted
                } else {
                    Icon::Volume
                },
                crate::i18n::text("Включить или выключить звук"),
                true,
                false,
            )
            .clicked()
            {
                self.muted = !self.muted;
                if let Some(p) = &self.player {
                    let r = p.set_muted(self.muted);
                    self.report(r);
                }
            }
            let mut volume = self.prefs.volume;
            if watch_tooltip(
                volume_control(ui, &mut volume, crate::player::HLS_MAX_VOLUME, 66.),
                crate::i18n::text("Громкость HLS до 300%"),
            )
            .changed()
            {
                self.remember_volume(volume);
                if let Some(p) = &self.player {
                    let r = p.set_volume(volume);
                    self.report(r);
                }
            }
            ui.add_space(4.);
            match self.state.source {
                Source::Live if self.state.playing && !paused => {
                    if let Some(dvr) = self.player.as_ref().and_then(|p| p.dvr()) {
                        if let Some(position) = dvr.position {
                            let delay = (dvr.ranges.last().unwrap().1 - position).max(0);
                            secondary(ui, format!("−{}", clock(delay as f64 / 1000.)));
                        } else {
                            ui.label(
                                RichText::new(crate::i18n::text("● В ЭФИРЕ"))
                                    .size(12.)
                                    .color(LIVE_RED),
                            );
                        }
                    } else {
                        ui.label(
                            RichText::new(crate::i18n::text("● В ЭФИРЕ"))
                                .size(12.)
                                .color(LIVE_RED),
                        );
                    }
                }
                _ => {}
            }
        }
    }
    fn fullscreen_button(&mut self, ui: &mut egui::Ui) {
        if watch_icon_button(
            ui,
            if self.fullscreen {
                Icon::ExitFullscreen
            } else {
                Icon::Fullscreen
            },
            crate::i18n::text("Полный экран"),
            true,
            false,
        )
        .clicked()
        {
            self.set_fullscreen(!self.fullscreen);
        }
    }
    fn view_buttons(&mut self, ui: &mut egui::Ui, native: bool, seek: Option<bool>) {
        ui.spacing_mut().item_spacing.x = 4.;
        self.fullscreen_button(ui);
        if !self.fullscreen {
            let theater = self.prefs.theater;
            if watch_icon_button(
                ui,
                Icon::Theater,
                if theater {
                    crate::i18n::text("Выйти из режима кинотеатра")
                } else {
                    crate::i18n::text("Режим кинотеатра")
                },
                true,
                theater,
            )
            .clicked()
            {
                self.prefs.theater = !theater;
                self.browse.popup = false;
                let result = self.prefs.save();
                self.report(result);
            }
            if !self.channel_login.is_empty()
                && watch_icon_button(
                    ui,
                    Icon::Chat,
                    if self.chat_open {
                        crate::i18n::text("Скрыть чат")
                    } else {
                        crate::i18n::text("Показать чат")
                    },
                    true,
                    self.chat_open,
                )
                .clicked()
            {
                self.chat_open = !self.chat_open;
            }
        }
        if native {
            let button = watch_icon_button(
                ui,
                Icon::Settings,
                crate::i18n::text("Настройки плеера"),
                true,
                self.player_settings.is_some(),
            );
            if button.clicked() {
                if self.player_settings.is_some() {
                    self.close_player_settings();
                } else {
                    self.open_player_settings(button.id);
                }
                ui.ctx().request_repaint();
            }
            self.quick_player_actions(ui);
        }
        let rewound = self
            .player
            .as_ref()
            .and_then(|p| p.dvr())
            .is_some_and(|dvr| dvr.position.is_some());
        let reopen = rewound
            || matches!(self.state.source, Source::Video(_))
                && self
                    .state
                    .channel
                    .as_ref()
                    .is_some_and(|c| c.stream_id.is_some());
        if watch_icon_button(ui, Icon::Live, crate::i18n::text("К эфиру"), reopen, false).clicked()
        {
            if rewound {
                if let Some(player) = &self.player {
                    let result = player.resume_live();
                    self.report(result);
                }
            } else {
                self.go_live(false);
            }
        }
        if let Some(forward) = seek {
            self.seek_buttons(ui, forward);
        }
    }

    fn seek_availability(&self, native: bool) -> Option<bool> {
        if !self.state.media_open {
            return None;
        }
        let recording = self.state.vod.is_some();
        let dvr = native.then(|| self.player.as_ref()?.dvr()).flatten();
        let rewound = dvr.as_ref().is_some_and(|dvr| dvr.position.is_some());
        (recording || dvr.is_some() || self.state.archive_available).then_some(recording || rewound)
    }

    fn seek_buttons(&mut self, ui: &mut egui::Ui, forward: bool) {
        // In a right-to-left row the first widget is nearest to the settings.
        for (seconds, hint) in [
            (30_i64, crate::i18n::text("Вперёд на 30 секунд")),
            (5, crate::i18n::text("Вперёд на 5 секунд (→)")),
            (-5, crate::i18n::text("Назад на 5 секунд (←)")),
            (-30, crate::i18n::text("Назад на 30 секунд")),
        ] {
            if seconds > 0 && !forward {
                continue;
            }
            let button = watch_icon_button(
                ui,
                Icon::Rewind {
                    seconds: seconds.unsigned_abs() as u8,
                    forward: seconds > 0,
                },
                hint,
                true,
                false,
            );
            if button.clicked() {
                button.surrender_focus();
                let result = self.seek_relative(seconds);
                self.report(result);
            }
        }
    }

    fn quick_player_actions(&mut self, ui: &mut egui::Ui) {
        let player = self.player.clone().filter(|_| self.state.media_open);
        let audio = player.as_ref().is_some_and(|p| p.audio_only());
        let live = matches!(self.state.source, Source::Live);
        let detached = self.window.is_detached();
        if watch_icon_button(
            ui,
            Icon::PictureInPicture,
            crate::i18n::text("Картинка в картинке"),
            player.is_some() && !audio,
            detached,
        )
        .clicked()
        {
            let result = if detached {
                self.window.dock()
            } else {
                self.window.detach(
                    &format!("{} · {}", crate::APP_NAME, self.channel_login),
                    ui.ctx().pixels_per_point(),
                )
            };
            self.report(result);
        }
        if crate::OFFICIAL_ONLY {
            return;
        }
        if watch_icon_button(
            ui,
            Icon::Multistream,
            crate::i18n::text("Мультистрим"),
            live && player.is_some(),
            false,
        )
        .clicked()
        {
            let result = self.open_multistream();
            self.report(result);
        }
        let clip = player.filter(|p| live && !audio && !self.saving_clip && p.dvr().is_some());
        if watch_icon_button(
            ui,
            Icon::Clip,
            crate::i18n::text("Сохранить клип · около 30 секунд"),
            clip.is_some(),
            false,
        )
        .clicked()
        {
            if let Some(player) = clip {
                let result = self.save_local_clip(&*player);
                self.report(result);
            }
        }
    }

    fn save_local_clip(&mut self, player: &dyn Playback) -> Result<()> {
        let clip = player.local_clip()?;
        self.saving_clip = true;
        self.status = "Сохраняем клип…".into();
        let name = format!(
            "{}-{}-{:08x}",
            self.channel_login,
            time::OffsetDateTime::now_utc().unix_timestamp(),
            rand::random::<u32>()
        );
        self.job(move |_| Event::LocalClip(reply(clip.save(&local_clips_folder(), &name))));
        Ok(())
    }
    fn playback_settings(&mut self, ui: &mut egui::Ui) {
        let back = ui
            .horizontal_wrapped(|ui| {
                let back = ui
                    .add(panel_button(crate::i18n::text("‹  Назад"), false))
                    .clicked();
                ui.label(
                    RichText::new(crate::i18n::text("Настройки"))
                        .size(25.)
                        .strong(),
                );
                back
            })
            .inner;
        if back {
            self.page = if self.channel_login.is_empty() {
                Page::Home
            } else {
                Page::Watch
            };
            return;
        }
        ui.add_space(8.);

        if !crate::OFFICIAL_ONLY {
            inset(PANEL, 16).corner_radius(10).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.strong(concat!("Stream Player · v", env!("CARGO_PKG_VERSION")));
                if ui
                    .checkbox(
                        &mut self.prefs.check_updates,
                        crate::i18n::text("Проверять обновления при запуске"),
                    )
                    .changed()
                {
                    let result = self.prefs.save();
                    self.report(result);
                }
                self.updater.show(ui);
            });
            ui.add_space(8.);
        }
        inset(PANEL, 16).corner_radius(10).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(crate::i18n::text("Аккаунт Twitch"))
                    .size(18.)
                    .strong(),
            );
            if let Some(login) = &self.state.login {
                secondary(ui, format!("@{login}"));
            }
            ui.horizontal_wrapped(|ui| {
                let label = if self.state.login.is_some() {
                    crate::i18n::text("Управление аккаунтом")
                } else {
                    crate::i18n::text("Войти в Twitch")
                };
                if ui.add(panel_button(label, true)).clicked() {
                    if self.state.login.is_some() {
                        self.open_account();
                    } else {
                        self.sign_in_for(Page::Settings);
                    }
                }
                if ui
                    .add(panel_button(crate::i18n::text("Инвентарь Drops"), false))
                    .clicked()
                {
                    self.drops = drops::Drops::default();
                    self.page = Page::Drops;
                }
            });
            ui.separator();
            if ui
                .checkbox(
                    &mut self.prefs.community_emotes,
                    crate::i18n::text("Смайлики 7TV, BTTV и FFZ"),
                )
                .changed()
            {
                self.update_chat_emotes();
                let result = self.prefs.save();
                self.report(result);
            }
        });
        ui.add_space(8.);

        inset(PANEL, 16).corner_radius(10).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(crate::i18n::text("Воспроизведение"))
                    .size(18.)
                    .strong(),
            );
            let mut engine = self.prefs.engine;
            ui.horizontal_wrapped(|ui| {
                for (mode, label) in [
                    (Engine::Web, crate::i18n::text("Официальный Web")),
                    (Engine::Hls, "HLS"),
                ] {
                    if crate::OFFICIAL_ONLY && mode == Engine::Hls {
                        continue;
                    }
                    if ui.add(panel_button(label, engine == mode)).clicked() {
                        engine = mode;
                    }
                }
            });
            if engine != self.prefs.engine {
                self.switch_engine(engine);
            }
            ui.separator();
            let mut mode = self.prefs.minimize;
            ui.horizontal_wrapped(|ui| {
                ui.label(crate::i18n::text("При сворачивании"));
                egui::ComboBox::from_id_salt("minimize-policy")
                    .width(ui.available_width().min(240.))
                    .truncate()
                    .selected_text(mode.label())
                    .show_ui(ui, |ui| {
                        for choice in [Minimize::Sound, Minimize::Pause] {
                            ui.selectable_value(&mut mode, choice, choice.label());
                        }
                    });
            });
            if mode != self.prefs.minimize {
                self.prefs.minimize = mode;
                self.window.set_policy(mode);
                let result = self.prefs.save();
                self.report(result);
            }
            if !self.channel_login.is_empty() && self.web_profile.is_some() {
                if let Ok(page) = self.selected_twitch_page() {
                    if ui
                        .link(crate::i18n::text("Открыть страницу в приложении"))
                        .clicked()
                    {
                        let result = self.open_viewer_page(page, true);
                        self.report(result);
                    }
                }
            }
        });

        if self.prefs.engine == Engine::Hls {
            ui.add_space(8.);
            inset(PANEL, 16).corner_radius(10).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(crate::i18n::text("HTTP-прокси HLS"))
                        .size(18.)
                        .strong(),
                );
                ui.checkbox(
                    &mut self.proxy_for_source,
                    crate::i18n::text("Использовать указанный прокси только для 1080p/1440p Proxy"),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.proxy_input)
                            .hint_text("http://127.0.0.1:8080")
                            .margin(egui::vec2(10., 7.))
                            .desired_width(ui.available_width().min(260.)),
                    );
                    if ui
                        .add(panel_button(crate::i18n::text("Применить"), true))
                        .clicked()
                    {
                        self.proxy_feedback = match self.save_live_proxy() {
                            Ok(()) => crate::i18n::text("Маршрут сохранён").into(),
                            Err(error) => format!("{error:#}"),
                        };
                    }
                });
                secondary(
                    ui,
                    if self.proxy_for_source {
                        crate::i18n::text("Без адреса прокси используется встроенный Tor.")
                    } else {
                        crate::i18n::text("Заполните адрес, чтобы направить HLS-эфир через прокси.")
                    },
                );
                if !self.proxy_feedback.is_empty() {
                    ui.label(&self.proxy_feedback);
                }
            });
        }
        ui.add_space(8.);
        self.cache_settings(ui);
    }

    fn cache_settings(&mut self, ui: &mut egui::Ui) {
        inset(PANEL, 16).corner_radius(10).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(crate::i18n::text("Кэш изображений"))
                        .size(18.)
                        .strong(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let clear = panel_button(crate::i18n::text("Очистить кэш"), false);
                    if ui.add_enabled(!self.clearing_cache, clear).clicked() {
                        self.clearing_cache = true;
                        self.cleared_cache = None;
                        self.art.clear();
                        self.job(|_| {
                            let cache = crate::artwork::emote_cache::EmoteCache::for_user();
                            Event::CacheCleared(reply(cache.clear().map_err(Into::into)))
                        });
                    }
                    if self.clearing_cache {
                        ui.spinner();
                    }
                });
            });
            if let Some(result) = &self.cleared_cache {
                match result {
                    Ok(bytes) => {
                        let size = match *bytes {
                            0..1000 => format!("{bytes} B"),
                            1000..1_000_000 => format!("{:.1} kB", *bytes as f64 / 1000.),
                            _ => format!("{:.1} MB", *bytes as f64 / 1_000_000.),
                        };
                        secondary(ui, crate::i18n::format("Освобождено: {0}", &[size]));
                    }
                    Err(error) => secondary(ui, error),
                }
            }
        });
    }

    pub(super) fn watch_shortcuts_allowed(&self) -> bool {
        self.page == Page::Watch
            && self.state.media_open
            && !self.multistream.active
            && self.can_scroll_watch_with_arrows()
    }

    pub(super) fn can_scroll_watch_with_arrows(&self) -> bool {
        !self.browse.popup
            && self.browse.after_login.is_none()
            && self.language_picker.is_none()
            && self.player_settings.is_none()
    }

    pub(super) fn watch_has_description(&self) -> bool {
        self.page == Page::Watch
            && !self.channel_login.is_empty()
            && !self.multistream.active
            && !self.fullscreen
            && !self.prefs.theater
    }

    fn watch(&mut self, ui: &mut egui::Ui) -> (Option<Rect>, Option<Rect>, Option<Rect>) {
        let viewport = ui.available_rect_before_wrap();
        let reset_scroll = std::mem::take(&mut self.watch_scroll_to_top);
        let scroll_delta = std::mem::take(&mut self.watch_wheel);
        if !self.watch_has_description() {
            self.watch_arrow_scroll = WatchArrowScroll::default();
            let (video, settings) = self.watch_player(ui, viewport);
            return (video, settings, None);
        }
        if reset_scroll || !self.can_scroll_watch_with_arrows() {
            self.watch_arrow_scroll = WatchArrowScroll::default();
        } else if !keyboard_scroll::hovered_pane(ui.ctx()) {
            self.watch_arrow_scroll.add_steps(arrow_steps(
                ui.ctx(),
                egui::Key::ArrowDown,
                egui::Key::ArrowUp,
            ));
        }
        let arrow_delta = self
            .watch_arrow_scroll
            .advance(ui.input(|input| input.stable_dt));
        ui.scope(|ui| {
            let key = ("watch-page", self.state.channel_epoch);
            if reset_scroll {
                egui::scroll_area::State::default()
                    .store(ui.ctx(), ui.make_persistent_id(egui::Id::new(key)));
            }
            let scroll = egui::ScrollArea::vertical()
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .id_salt(key)
                .animated(arrow_delta == 0.)
                .auto_shrink([false, false]);
            let content = scroll.show(ui, |ui| {
                let stage = Rect::from_min_size(
                    ui.next_widget_position(),
                    egui::vec2(ui.available_width(), viewport.height()),
                );
                let surfaces = self.watch_player(ui, stage);
                self.watch_channel_info(ui);
                let delta = scroll_delta + arrow_delta;
                if !reset_scroll && delta != 0. {
                    ui.scroll_with_delta(egui::vec2(0., -delta));
                }
                surfaces
            });
            self.watch_arrow_scroll.stop_at_edge(
                content.state.offset.y,
                (content.content_size.y - content.inner_rect.height()).max(0.),
            );
            if self.watch_arrow_scroll.remaining != 0. {
                ui.ctx().request_repaint();
            }
            let (video, settings) = content.inner;
            (video, settings, Some(content.inner_rect))
        })
        .inner
    }

    fn watch_player(&mut self, ui: &mut egui::Ui, bounds: Rect) -> (Option<Rect>, Option<Rect>) {
        let status = self.status.clone();
        let show_status = !status.is_empty() && (!self.state.playing || status != "В эфире");
        let chat_sign_in = !self.channel_login.is_empty()
            && !self.fullscreen
            && !self.prefs.theater
            && self.chat_open
            && matches!(self.state.source, Source::Live)
            && self.web_profile.is_none();
        let message = if show_status || chat_sign_in { 28. } else { 0. };
        let native = self.prefs.engine == Engine::Hls;
        let player = self.player.as_ref().filter(|_| self.state.media_open);
        let seek = self.seek_availability(native);
        let bar = control_bar_height(native, bounds.width(), seek.is_some());
        let video_bottom = (bounds.bottom() - message - bar).max(bounds.top() + 1.);
        let video = Rect::from_min_max(bounds.min, egui::pos2(bounds.right(), video_bottom));
        ui.allocate_rect(bounds, Sense::hover());
        // Show the official controls even before playback starts (autoplay, offline and errors).
        let open = self.player.is_some() && self.state.media_open;
        let detached = self.window.is_detached();
        let audio = native && player.is_some_and(|p| p.audio_only());
        let minimum = if native {
            egui::vec2(240., 136.)
        } else {
            egui::vec2(400., 300.)
        };
        let visible = open
            && !detached
            && !audio
            && video.width() >= minimum.x
            && video.height() >= minimum.y;
        if (audio || native && visible) && self.watch_shortcuts_allowed() {
            let click = ui.interact(video, ui.id().with("video-play-pause"), Sense::click());
            if click.clicked_by(egui::PointerButton::Primary) {
                click.surrender_focus();
                let result = self.toggle_pause();
                self.report(result);
            }
        }
        let connecting = visible
            && native
            && !self.state.playing
            && !self.state.paused
            && status.starts_with("Подключение");
        if connecting {
            idle_cover(ui, video, self.logo.id(), false, true);
        } else if audio {
            self.radio_cover(ui, video, seek == Some(true));
        } else if open && !visible {
            ui.painter().rect_filled(video, 0., WELL);
            if video.height() >= 40. {
                ui.painter().text(
                    video.center(),
                    egui::Align2::CENTER_CENTER,
                    if detached {
                        crate::i18n::text("Видео в окне PiP")
                    } else {
                        crate::i18n::text("Разверните окно для просмотра видео")
                    },
                    FontId::proportional(14.),
                    FAINT,
                );
            }
        } else if visible {
            ui.painter().rect_filled(video, 0., Color32::BLACK);
        } else if video.height() > 100. {
            idle_cover(
                ui,
                video,
                self.logo.id(),
                self.channel_login.is_empty(),
                self.status.starts_with("Подключение"),
            );
        } else {
            ui.painter().rect_filled(video, 0., WELL);
        }
        let controls = Rect::from_min_size(video.left_bottom(), egui::vec2(bounds.width(), bar));
        ui.painter().rect_filled(controls, 0., WELL);
        let mut control_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(controls.shrink2(egui::vec2(12., 2.)))
                .layout(Layout::top_down(Align::Min)),
        );
        control_ui.spacing_mut().item_spacing.y = 2.;
        ui.ctx()
            .data_mut(|data| data.remove::<Rect>(control_tooltip()));
        self.controls(&mut control_ui, seek);

        if show_status || chat_sign_in {
            let rect =
                Rect::from_min_size(controls.left_bottom(), egui::vec2(bounds.width(), message));
            ui.painter().rect_filled(rect, 0., PANEL);
            let mut note = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect.shrink2(egui::vec2(12., 0.)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if chat_sign_in && note.link(crate::i18n::text("Войти в Twitch")).clicked() {
                self.sign_in_for(Page::Watch);
            }
            if show_status {
                note.add(
                    egui::Label::new(RichText::new(crate::i18n::text(&status)).color(FAINT))
                        .truncate(),
                )
                .on_hover_text(crate::i18n::text(&status));
            }
        }
        let settings = if native && self.player_settings.is_some() {
            let rect = player_settings::settings_rect(video);
            if rect.height() >= 70. && rect.width() > 0. {
                self.player_settings_panel(ui, rect);
            }
            (self.player_settings.is_some() && rect.height() >= 70. && rect.width() > 0.)
                .then_some(rect)
        } else {
            None
        };
        (
            visible.then_some(video),
            if connecting { Some(video) } else { settings },
        )
    }
    fn replay_history(&mut self, ui: &mut egui::Ui) {
        if let Some(error) = &self.state.replay.error {
            ui.add(egui::Label::new(RichText::new(error).color(FAINT)).wrap());
        }
        let replay = &self.state.replay;
        let messages = replay.visible_messages();
        if messages.len() == 0 && replay.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                secondary(ui, crate::i18n::text("Загружаем чат записи…"));
            });
        }
        if messages.len() == 0 {
            if replay.error.is_none() && !replay.loading {
                if replay.done {
                    secondary(ui, crate::i18n::text("В этой части записи нет сообщений."));
                } else {
                    secondary(ui, crate::i18n::text("К этому моменту сообщений пока нет."));
                }
            }
            return;
        }
        ui.spacing_mut().scroll.floating = false;
        egui::ScrollArea::vertical()
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .animated(false)
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show_with_keys(
                ui,
                ("replay-chat", self.state.media_epoch),
                ScrollKeys::Pane,
                |ui| {
                    for msg in messages {
                        ui.push_id(&msg.id, |ui| {
                            chat_message(
                                ui,
                                msg,
                                &self.state.badges,
                                &self.state.emotes,
                                &mut self.art,
                                self.prefs.community_emotes,
                            );
                        });
                    }
                },
            );
    }
    pub(super) fn save_chat_width(&mut self, width: Option<f32>) {
        if let Some(width) = width.filter(|w| *w != self.prefs.chat_width) {
            self.prefs.chat_width = width;
            let saved = self.prefs.save();
            self.report(saved);
        }
    }
    fn live_chat_panel(&mut self, ui: &mut egui::Ui) -> Rect {
        let area = ui.available_rect_before_wrap();
        let ready = self
            .active_chat()
            .view(self.live_chat_channel())
            .is_some_and(WebPlayer::bridge_ready);
        if !ready {
            ui.vertical_centered(|ui| {
                ui.add_space(14.);
                let recovery = &self.active_chat().recovery;
                if let Some(error) = recovery.error.as_ref().filter(|_| !recovery.waiting()) {
                    ui.add(egui::Label::new(error).wrap());
                    if icon_button(
                        ui,
                        Icon::Reload,
                        crate::i18n::text("Перезагрузить чат"),
                        true,
                        false,
                    )
                    .clicked()
                    {
                        self.active_chat_mut().recovery = ChatRecovery::default();
                    }
                } else {
                    ui.spinner();
                    secondary(
                        ui,
                        if recovery.error.is_some() {
                            crate::i18n::text("Переподключаем чат…")
                        } else {
                            crate::i18n::text("Подключаем чат…")
                        },
                    );
                }
            });
        }
        area
    }

    fn place_live_chats(
        &mut self,
        area: Option<Rect>,
        overlays: [Option<Rect>; 2],
        scale: f32,
    ) -> Result<()> {
        let ready = area.is_some() && self.restore_live_chat();
        if area.is_none() && !self.keep_live_chat() {
            self.live_chat = LiveChat::default();
        }
        let selected = self.multistream.chat_index();
        let primary = selected.is_none();
        let mut result = self.live_chat.place(
            if primary { area } else { None },
            primary && ready,
            overlays,
            scale,
        );
        for (index, tile) in self.multistream.tiles.iter_mut().enumerate() {
            let active = selected == Some(index);
            let placed = tile.chat.place(
                if active { area } else { None },
                active && ready,
                overlays,
                scale,
            );
            result = result.and(placed);
        }
        result
    }

    fn sync_live_chat(&mut self, visible: bool) -> Result<()> {
        let login = self.live_chat_channel();
        let active = self.active_chat();
        let Some(chat) = active.view(login) else {
            return Ok(());
        };
        chat.set_watch_keys(
            visible && self.watch_has_description() && self.can_scroll_watch_with_arrows(),
        )?;
        let revision = self.state.web_emotes_revision;
        if visible && active.emote_revision != Some(revision) {
            let primary = login == self.channel_login;
            let sets = Provider::COMMUNITY.into_iter().flat_map(|provider| {
                provider
                    .sets()
                    .into_iter()
                    .take(if primary { 2 } else { 1 })
            });
            let loading =
                primary && self.state.channel.is_none() && self.state.list_error.is_empty()
                    || sets.clone().any(|set| {
                        self.state
                            .emotes
                            .sets
                            .get(&set)
                            .is_some_and(|value| value.loading)
                    });
            let failed =
                primary && !self.state.list_error.is_empty() && self.state.channel.is_none()
                    || sets.clone().any(|set| {
                        self.state
                            .emotes
                            .sets
                            .get(&set)
                            .is_some_and(|value| value.error.is_some())
                    });
            chat.set_web_emotes(serde_json::json!({
                "channel": login,
                "items": self.state.emotes.web_items(primary),
                "loading": loading,
                "failed": failed,
                "enabled": self.prefs.community_emotes,
                "frequent": self.prefs.community_emote_use,
            }))?;
            self.active_chat_mut().emote_revision = Some(revision);
        }
        Ok(())
    }

    fn replay_panel(&mut self, ctx: &egui::Context) {
        let (_, width) = chat_layout::show(ctx, self.prefs.chat_width, 0., |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(crate::i18n::text("Чат записи")).strong());
                if icon_button(
                    ui,
                    Icon::Reload,
                    crate::i18n::text("Перезагрузить чат"),
                    true,
                    false,
                )
                .clicked()
                {
                    self.state.replay.reset(self.state.replay.position_ms);
                }
            });
            ui.separator();
            let rect = ui.available_rect_before_wrap().shrink(8.);
            let mut messages = chat_child(ui, "replay", rect, Layout::top_down(Align::Min));
            self.replay_history(&mut messages);
        });
        self.save_chat_width(width);
    }
}

impl eframe::App for Desk {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|input| input.viewport().close_requested()) {
            self.window.hide_host_for_shutdown();
            return;
        }
        let result = self.window.poll_popout();
        self.report(result);
        if self.page != Page::Watch {
            self.close_multistream();
        }
        if self.page != Page::Watch
            || self.prefs.engine != Engine::Hls
            || self.multistream.active
            || self.browse.after_login.is_some()
        {
            self.player_settings = None;
        }
        self.updater.poll();
        self.poll();
        if self.volume_save_at.is_some_and(|at| Instant::now() >= at) {
            self.flush_volume();
        }
        if self.page != Page::Watch || self.multistream.active || self.window.is_minimized() {
            self.watch_arrow_scroll = WatchArrowScroll::default();
        }
        if self.window.is_minimized() {
            // Drain incoming messages, but avoid laying out video and animated chat
            // for an invisible window. WM_SIZE and async events wake the event loop.
            ctx.request_repaint_after(if self.window.is_detached() || self.multistream.active {
                Duration::from_millis(250)
            } else {
                Duration::from_secs(60)
            });
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        if self.player_settings.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.close_player_settings();
        } else if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.inbox.open && self.inbox.anchor.is_some() {
                self.close_inbox();
            } else if self.fullscreen {
                self.set_fullscreen(false);
            } else if self.multistream.active {
                self.multistream.theater = false;
            }
        }
        self.browse.popup_rect = None;
        self.browse.sidebar_hint_rect = None;
        self.inbox.anchor = None;
        let mut live_chat_area = None;
        let grid = self.page == Page::Watch && self.multistream.active;
        let theater = if grid {
            self.multistream.theater
        } else {
            self.prefs.theater
        };
        if !self.fullscreen {
            if self.page != Page::Watch || !theater {
                self.toolbar(ctx);
                if !grid {
                    self.navigation(ctx);
                }
            }
            if self.chat_open
                && !self.multistream.active
                && self.page == Page::Watch
                && !self.channel_login.is_empty()
            {
                if matches!(self.state.source, Source::Video(_)) {
                    self.replay_panel(ctx);
                } else {
                    let (_, width) = chat_layout::show(ctx, self.prefs.chat_width, 0., |ui| {
                        live_chat_area = Some(self.live_chat_panel(ui));
                    });
                    self.save_chat_width(width);
                }
            }
        }
        if grid && self.multistream.chat_open {
            let (_, width) = chat_layout::show(ctx, self.prefs.chat_width, 6., |ui| {
                live_chat_area = Some(self.grid_chat(ui));
            });
            self.save_chat_width(width);
        }
        let mut video = None;
        let mut settings = None;
        let mut video_clip = None;
        let mut grid_surfaces = [None; 4];
        let mut account = None;
        let page_padding = match self.page {
            Page::Watch => 0,
            _ => 20,
        };
        let mut workspace = ctx.available_rect();
        workspace.min.x = ctx.screen_rect().left();
        egui::CentralPanel::default()
            .frame(inset(BASE, page_padding))
            .show(ctx, |ui| match self.page {
                Page::Home | Page::Following | Page::Search | Page::Categories | Page::Category => {
                    self.directory_page(ui)
                }
                Page::Watch if self.multistream.active => {
                    grid_surfaces = self.stream_grid(ui);
                    video = grid_surfaces[0];
                }
                Page::Watch => (video, settings, video_clip) = self.watch(ui),
                Page::Channel => {
                    let area = self.profile(ui);
                    match self.channel_tab {
                        ChannelTab::Telegram => account = area,
                        ChannelTab::Chat => live_chat_area = area,
                        _ => (),
                    }
                }
                Page::Clip => account = self.clip_page(ui),
                Page::Account => self.account_page(ui),
                Page::Drops => account = self.drops_page(ui),
                Page::Settings => {
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                    egui::ScrollArea::vertical()
                        .auto_shrink([false; 2])
                        .show_with_keys(ui, "application-settings", ScrollKeys::Page, |ui| {
                            ui.set_max_width(ui.available_width().min(680.));
                            ui.add_space(4.);
                            self.playback_settings(ui);
                            ui.horizontal(|ui| {
                                ui.label(crate::i18n::text("Язык интерфейса"));
                                if ui
                                    .button(language::display_name(crate::i18n::active()).as_ref())
                                    .clicked()
                                {
                                    self.open_languages();
                                }
                            });
                            ui.collapsing(
                                crate::i18n::text("Конфиденциальность"),
                                |ui| {
                                    for paragraph in include_str!("../../docs/privacy.md")
                                        .lines()
                                        .skip(1)
                                        .filter(|line| !line.is_empty())
                                    {
                                        ui.label(crate::i18n::text(paragraph));
                                    }
                                },
                            );
                            ui.add_space(16.);
                        });
                }
            });
        if self.page != Page::Channel || self.channel_tab != ChannelTab::Telegram {
            self.channel_media.telegram.close();
            if let Some(relay) = &self.telegram_relay {
                relay.set_worker(None);
            }
        }
        if self.page != Page::Drops && self.drops.view.is_some() {
            self.drops = drops::Drops::default();
        }
        if self.page != Page::Clip {
            self.clip_view.take();
        }
        let mini = self.draw_mini_player(ctx, workspace);
        if let Some(mini) = &mini {
            video = mini.video;
            video_clip = None;
            settings = None;
        }
        if self.browse.popup_rect.is_some() && self.inbox.open {
            self.close_inbox();
        }
        let inbox_popup = if self.language_picker.is_none() && self.browse.after_login.is_none() {
            self.show_inbox(ctx)
        } else {
            None
        };
        let login_open = self.browse.after_login.is_some();
        if self.language_picker.is_some() {
            self.language_dialog(ctx);
            video = None;
            live_chat_area = None;
            account = None;
            grid_surfaces = [None; 4];
        }
        if login_open {
            video = None;
            live_chat_area = None;
            account = None;
            self.login_dialog(ctx);
        }
        keyboard_scroll::finish_frame(ctx, login_open);
        let account_visible = account.is_some();
        let inbox_popup = inbox_popup.filter(|_| !login_open);
        let popup = (!login_open)
            .then(|| {
                inbox_popup
                    .map(|(rect, _)| rect)
                    .or(self.browse.popup_rect)
                    .or(self.browse.sidebar_hint_rect)
            })
            .flatten();
        let native_overlays = [popup, mini.as_ref().map(|mini| mini.bounds)];
        let scale = ctx.pixels_per_point();
        if self
            .auth_window
            .place_surface(account, ctx.pixels_per_point(), account_visible)
        {
            if let Some(view) = self.drops.view.as_ref().or(self
                .channel_media
                .telegram
                .view
                .as_ref())
            {
                let sized = view.resize();
                self.report(sized);
            } else if let Some((_, clip)) = &self.clip_view {
                let sized = clip.resize_to_parent(account_visible);
                self.report(sized);
            }
        }
        self.auth_window.clip_surface(None, native_overlays, scale);
        let inbox_area = inbox_popup.and_then(|(_, area)| area).or_else(|| {
            self.inbox
                .view
                .as_ref()
                .map(|_| Rect::from_min_size(egui::pos2(-2400., -1400.), egui::vec2(430., 480.)))
        });
        if self.inbox_window.place(inbox_area, scale) {
            if let Some(view) = self.inbox.view.as_ref() {
                let result = view.resize();
                self.report(result);
            }
        }
        let placed = self.place_live_chats(live_chat_area, native_overlays, scale);
        self.report(placed);
        let synced = self.sync_live_chat(live_chat_area.is_some());
        self.report(synced);
        let single_watch = self.page == Page::Watch && !self.multistream.active;
        self.window
            .set_video_mouse_input(self.prefs.engine != Engine::Hls || !single_watch);
        let watch_keys = video.is_some() && self.watch_shortcuts_allowed();
        if let Some(player) = &self.player {
            let result = player.set_watch_keys(watch_keys);
            self.report(result);
        }
        let clip_dialog = (self.page == Page::Channel && self.channel_tab == ChannelTab::Clips)
            .then_some(self.channel_media.clip_dialog_rect)
            .flatten();
        let clip = (
            video_clip,
            [
                popup,
                if login_open {
                    None
                } else {
                    settings.or(clip_dialog)
                },
                (self.page == Page::Watch && !login_open)
                    .then(|| ctx.data(|data| data.get_temp::<Rect>(control_tooltip())))
                    .flatten(),
            ],
        );
        if self.window.place_clipped(video, scale, clip) {
            if let Some(p) = &self.player {
                let r = p.resize_to_parent(video.is_some());
                self.report(r);
            }
        }
        for (tile, rect) in self
            .multistream
            .tiles
            .iter_mut()
            .zip(grid_surfaces.into_iter().skip(1))
        {
            tile.window
                .place(if login_open { None } else { rect }, scale);
            tile.window.clip_surface(None, [popup, clip.1[2]], scale);
        }
        if let Some(action) = mini.and_then(|mini| mini.action) {
            self.handle_mini_player(action);
            ctx.request_repaint();
        }
    }
}
