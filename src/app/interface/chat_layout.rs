use super::*;

const GRAB_WIDTH: f32 = 12.;

#[derive(Clone, Copy)]
struct Drag {
    pointer_x: f32,
    width: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput};

    fn frame(
        ctx: &egui::Context,
        available: f32,
        preferred: f32,
        padding: f32,
        events: Vec<Event>,
    ) -> (Rect, Option<f32>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(available, 540.))),
            events,
            ..Default::default()
        };
        let mut result = None;
        let _ = ctx.run(input, |ctx| {
            result = Some(show(ctx, preferred, padding, |ui| {
                ui.available_rect_before_wrap()
            }));
        });
        result.unwrap()
    }

    #[test]
    fn compact_watch_preserves_video_width_with_the_sidebar_open_or_collapsed() {
        for available in [860., 810., 635.] {
            for chat in [246., 306., 640.] {
                assert!(available - fit(chat, available) >= 400.);
            }
        }
    }

    #[test]
    fn focused_splitter_resizes_with_arrow_keys_and_limits() {
        let ctx = egui::Context::default();
        frame(&ctx, 1280., 320., 0., vec![]);
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("watch-chat-splitter")));
        frame(&ctx, 1280., 320., 0., vec![]);
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        for (key_pressed, width) in [
            (egui::Key::ArrowLeft, 332.),
            (egui::Key::ArrowRight, 308.),
            (egui::Key::Home, 246.),
            (egui::Key::End, 640.),
        ] {
            let (_, saved) = frame(&ctx, 1280., 320., 0., vec![key(key_pressed)]);
            assert_eq!(saved, Some(width));
        }
    }

    #[test]
    fn splitter_remains_outside_browser_and_preserves_drag_across_chat_modes() {
        let ctx = egui::Context::default();
        let initial = frame(&ctx, 1280., 320., 0., vec![]).0;
        assert_eq!(initial.left(), 1280. - 320. + GRAB_WIDTH);
        let start = egui::pos2(initial.left() - GRAB_WIDTH / 2., 270.);
        let end = start - egui::vec2(186., 0.);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&ctx, 1280., 320., 0., vec![Event::PointerMoved(start)]);
        frame(&ctx, 1280., 320., 0., vec![button(start, true)]);
        let (_, intermediate) = frame(&ctx, 1280., 320., 0., vec![Event::PointerMoved(end)]);
        assert_eq!(intermediate, None);
        let (browser, saved) = frame(&ctx, 1280., 320., 0., vec![button(end, false)]);
        assert_eq!(saved, Some(506.));
        assert_eq!(browser.left(), initial.left() - 186.);
        let native = frame(&ctx, 1280., saved.unwrap(), 13., vec![]).0;
        assert_eq!(native.left(), browser.left() + 13.);
        let (narrow, change) = frame(&ctx, 500., 506., 0., vec![]);
        assert_eq!(change, None);
        assert!(narrow.left() >= 250.);
        assert_eq!(frame(&ctx, 1280., 506., 0., vec![]).0, browser);
    }
}

fn fit(width: f32, available: f32) -> f32 {
    // The official video surface needs at least 400 points at the minimum window size.
    let minimum = 246_f32.min(available * 0.35);
    let maximum = 640_f32.min((available - 404.).max(minimum));
    width.clamp(minimum, maximum)
}

/// Reserve the splitter on the parent window, outside the video and chat HWNDs.
pub(super) fn show<R>(
    ctx: &egui::Context,
    preferred: f32,
    padding: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, Option<f32>) {
    let id = egui::Id::new("watch-chat-splitter");
    let available = ctx.available_rect().width().max(0.);
    let (pointer, down, released) = ctx.input(|input| {
        (
            input.pointer.interact_pos(),
            input.pointer.primary_down(),
            input.pointer.button_released(egui::PointerButton::Primary),
        )
    });
    let drag = ctx.data(|d| d.get_temp::<Drag>(id));
    let mut width = fit(preferred, available);
    let mut commit = None;
    if let Some(drag) = drag {
        if down || released {
            if let Some(pos) = pointer {
                width = fit(drag.width + drag.pointer_x - pos.x, available);
                if released && (width - drag.width).abs() >= 1. {
                    commit = Some(width.round().clamp(246., 640.));
                }
            }
        }
        if !down {
            ctx.data_mut(|d| d.remove::<Drag>(id));
        }
    }
    let panel = egui::SidePanel::right("watch-chat")
        .exact_width(width)
        .resizable(false)
        .show_separator_line(false)
        .frame(inset(PANEL, 0))
        .show(ctx, |ui| {
            let panel = ui.available_rect_before_wrap();
            ui.expand_to_include_rect(panel);
            let split = (panel.left() + GRAB_WIDTH).min(panel.right());
            let rail = Rect::from_min_max(panel.min, egui::pos2(split, panel.bottom()));
            let grip = ui
                .interact(rail, id, Sense::drag())
                .on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
            if grip.drag_started_by(egui::PointerButton::Primary) {
                if let Some(start) = ctx.input(|i| i.pointer.press_origin()) {
                    ctx.data_mut(|d| {
                        d.insert_temp(
                            id,
                            Drag {
                                pointer_x: start.x,
                                width,
                            },
                        )
                    });
                    ctx.request_repaint();
                }
            }
            grip.widget_info(|| {
                egui::WidgetInfo::slider(true, width.into(), crate::i18n::text("Ширина чата"))
            });
            if grip.has_focus() {
                ui.memory_mut(|memory| {
                    memory.set_focus_lock_filter(
                        id,
                        egui::EventFilter {
                            horizontal_arrows: true,
                            ..Default::default()
                        },
                    );
                });
                let next = ui.input_mut(|input| {
                    let mut pressed = |key| input.consume_key(egui::Modifiers::NONE, key);
                    match () {
                        _ if pressed(egui::Key::ArrowLeft) => width + GRAB_WIDTH,
                        _ if pressed(egui::Key::ArrowRight) => width - GRAB_WIDTH,
                        _ if pressed(egui::Key::Home) => 246.,
                        _ if pressed(egui::Key::End) => 640.,
                        _ => width,
                    }
                });
                if next != width {
                    let next = fit(next, available).round().clamp(246., 640.);
                    commit = Some(next);
                    ctx.request_repaint();
                }
            }
            let active = grip.hovered() || grip.dragged() || grip.has_focus();
            ui.painter().rect_filled(rail, 0., RAIL);
            let handle =
                Rect::from_center_size(rail.center(), egui::vec2(2., rail.height().min(34.)));
            ui.painter()
                .rect_filled(handle, 1., if active { ACCENT } else { RIM });
            let interior = Rect::from_min_max(egui::pos2(split, panel.top()), panel.max);
            let pad = padding
                .min(interior.width() * 0.5)
                .min(interior.height() * 0.5);
            let mut child = chat_child(
                ui,
                "content",
                interior.shrink(pad),
                Layout::top_down(Align::Min),
            );
            content(&mut child)
        });
    (panel.inner, commit)
}
