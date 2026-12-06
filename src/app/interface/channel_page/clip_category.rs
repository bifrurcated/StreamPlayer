use super::*;
use std::time::{Duration, Instant};

impl Desk {
    pub(super) fn clip_category_picker(&mut self, ui: &mut egui::Ui) -> bool {
        let picker = &mut self.channel_media.clip_category;
        let mut changed = false;
        let mut fetch = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(crate::i18n::text("Категория"));
            egui::ComboBox::from_id_salt("clip-category")
                .width(ui.available_width().clamp(90., 260.))
                .truncate()
                .selected_text(
                    picker
                        .selected
                        .as_ref()
                        .map_or(crate::i18n::text("Все"), |game| &game.name),
                )
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    let field = egui::TextEdit::singleline(&mut picker.query)
                        .hint_text(crate::i18n::text("Введите название категории"))
                        .char_limit(100)
                        .desired_width(ui.available_width());
                    if ui.add(field).changed() {
                        picker.options = Default::default();
                        picker.search_after = Some(Instant::now() + Duration::from_millis(300));
                    }
                    if ui
                        .selectable_label(picker.selected.is_none(), crate::i18n::text("Все"))
                        .clicked()
                    {
                        changed = picker.selected.take().is_some();
                        ui.memory_mut(|memory| memory.close_popup());
                    }
                    for game in &picker.options.items {
                        let active = picker.selected.as_ref().is_some_and(|g| g.id == game.id);
                        if ui.selectable_label(active, &game.name).clicked() {
                            picker.selected = Some(game.clone());
                            changed = !active;
                            ui.memory_mut(|memory| memory.close_popup());
                        }
                    }
                    if let Some(error) = &picker.options.error {
                        secondary(ui, error);
                        fetch = ui.button(crate::i18n::text("Повторить")).clicked();
                    } else if picker.options.loading {
                        ui.spinner();
                    } else if !picker.options.loaded {
                        let remaining = picker
                            .search_after
                            .unwrap_or_else(Instant::now)
                            .saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            fetch = true;
                        } else {
                            ui.ctx().request_repaint_after(remaining);
                        }
                    } else if picker.options.cursor.is_some() {
                        fetch = ui.button(crate::i18n::text("Показать ещё")).clicked();
                    } else if picker.options.items.is_empty() {
                        secondary(ui, crate::i18n::text("Категории не найдены."));
                    }
                });
        });
        if fetch {
            picker.request += 1;
            let request = picker.request;
            let cursor = picker.options.cursor.clone();
            picker.options.begin(request, cursor.is_some());
            let query = picker.query.trim().to_owned();
            let channel = self.state.channel_epoch;
            self.job(move |s| {
                let result = if query.is_empty() {
                    s.top_categories(cursor.as_deref())
                } else {
                    s.search_categories(&query, cursor.as_deref())
                };
                Event::ClipCategories(channel, request, reply(result))
            });
        }
        changed
    }
}
