use super::*;
use egui::scroll_area::ScrollAreaOutput;
use std::hash::Hash;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScrollKeys {
    Page,
    Pane,
    Overlay,
}

#[derive(Clone)]
struct Target {
    id: egui::Id,
    scope: ScrollKeys,
    hovered: bool,
    offset: f32,
    max_offset: f32,
}

fn targets_id() -> egui::Id {
    egui::Id::new("keyboard-scroll-targets")
}

fn offset_id() -> egui::Id {
    egui::Id::new("keyboard-scroll-offset")
}

pub(super) trait ScrollAreaKeys {
    fn show_with_keys<R>(
        self,
        ui: &mut egui::Ui,
        salt: impl Hash,
        scope: ScrollKeys,
        contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> ScrollAreaOutput<R>;
}

impl ScrollAreaKeys for egui::ScrollArea {
    fn show_with_keys<R>(
        self,
        ui: &mut egui::Ui,
        salt: impl Hash,
        scope: ScrollKeys,
        contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> ScrollAreaOutput<R> {
        let id = ui.make_persistent_id(egui::Id::new(&salt));
        let requested = ui.ctx().data_mut(|data| {
            let (target, offset) = data.get_temp::<(egui::Id, f32)>(offset_id())?;
            if target != id {
                return None;
            }
            data.remove::<(egui::Id, f32)>(offset_id());
            Some(offset)
        });
        let area = self.id_salt(salt);
        let area = if let Some(offset) = requested {
            // Recompute sticky scrolling from this position, including replay chat.
            area.vertical_scroll_offset(offset).stick_to_bottom(false)
        } else {
            area
        };
        let output = area.show(ui, contents);
        let max_offset = (output.content_size.y - output.inner_rect.height()).max(0.);
        if ui.is_enabled()
            && (max_offset > 0.5 || scope == ScrollKeys::Overlay)
            && output.inner_rect.intersects(ui.clip_rect())
        {
            let target = Target {
                id,
                scope,
                hovered: ui.rect_contains_pointer(output.inner_rect),
                offset: output.state.offset.y,
                max_offset,
            };
            ui.ctx().data_mut(|data| {
                data.get_temp_mut_or_default::<Vec<Target>>(targets_id())
                    .push(target);
            });
        }
        output
    }
}

pub(super) fn hovered_pane(ctx: &egui::Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<Vec<Target>>(targets_id())
            .is_some_and(|targets| {
                targets
                    .iter()
                    .any(|target| target.scope == ScrollKeys::Pane && target.hovered)
            })
    })
}

pub(super) fn finish_frame(ctx: &egui::Context, blocked: bool) {
    let targets = ctx.data_mut(|data| {
        data.remove::<(egui::Id, f32)>(offset_id());
        let targets = data.get_temp_mut_or_default::<Vec<Target>>(targets_id());
        std::mem::take(targets)
    });
    let (popup, focused) = ctx.memory(|memory| (memory.any_popup_open(), memory.focused()));
    if blocked || popup || focused.is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some()) {
        return;
    }
    let Some(target) = targets
        .iter()
        .rev()
        .find(|target| target.scope == ScrollKeys::Overlay)
        .or_else(|| targets.iter().rev().find(|target| target.hovered))
        .or_else(|| {
            targets
                .iter()
                .find(|target| target.scope == ScrollKeys::Page)
        })
    else {
        return;
    };
    let steps = consume_arrow_steps(ctx, egui::Key::ArrowDown, egui::Key::ArrowUp);
    let offset = (target.offset + 56. * steps as f32).clamp(0., target.max_offset);
    if offset != target.offset {
        ctx.data_mut(|data| data.insert_temp(offset_id(), (target.id, offset)));
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_scroll_the_page_or_hovered_panel_and_respect_text_focus() {
        let ctx = egui::Context::default();
        let mut search = String::new();
        let down = || egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut frame = |events, focus_search| {
            let mut offsets = (0., 0.);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600., 400.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("test-sidebar")
                        .exact_width(140.)
                        .show(ctx, |ui| {
                            offsets.0 = egui::ScrollArea::vertical()
                                .show_with_keys(ui, "test-sidebar-list", ScrollKeys::Pane, |ui| {
                                    ui.add_space(1200.)
                                })
                                .state
                                .offset
                                .y;
                        });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let edit = ui.text_edit_singleline(&mut search);
                        if focus_search {
                            edit.request_focus();
                        }
                        offsets.1 = egui::ScrollArea::vertical()
                            .show_with_keys(ui, "test-page-list", ScrollKeys::Page, |ui| {
                                ui.add_space(1200.)
                            })
                            .state
                            .offset
                            .y;
                    });
                    finish_frame(ctx, false);
                },
            );
            offsets
        };
        frame(vec![down()], false);
        assert_eq!(frame(Vec::new(), false), (0., 56.));
        frame(
            vec![egui::Event::PointerMoved(egui::pos2(50., 80.)), down()],
            false,
        );
        assert_eq!(frame(Vec::new(), false), (56., 56.));
        frame(Vec::new(), true);
        frame(vec![down()], false);
        assert_eq!(frame(Vec::new(), false), (56., 56.));
    }
}
