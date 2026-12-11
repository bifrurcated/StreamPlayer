use super::*;
use std::time::{Duration, Instant};

impl Desk {
    pub(super) fn clip_category_picker(&mut self, ui: &mut egui::Ui) -> (bool, Option<Rect>) {
        let picker = &mut self.channel_media.clip_category;
        let (changed, fetch, rect) = category_choices(ui, picker, &mut self.art);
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
        (changed, rect)
    }
}

fn category_choices(
    ui: &mut egui::Ui,
    picker: &mut crate::app::channel_media::ClipCategoryPicker,
    art: &mut Artwork,
) -> (bool, bool, Option<Rect>) {
    let t = crate::i18n::text;
    let trigger = ui
        .horizontal_wrapped(|ui| {
            ui.label(t("Категория"));
            let name = picker.selected.as_ref().map_or(t("Все"), |game| &game.name);
            ui.add(
                egui::Button::new(format!("{name}  ▾"))
                    .truncate()
                    .corner_radius(8)
                    .min_size(egui::vec2(80., 32.))
                    .selected(picker.selected.is_some() || picker.open),
            )
        })
        .inner;
    if trigger.clicked() {
        picker.open = true;
    }
    if !picker.open {
        return (false, false, None);
    }

    let ctx = ui.ctx().clone();
    let mut changed = false;
    let mut fetch = false;
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new("clip-category-dialog"))
        .frame(
            inset(PANEL, 16)
                .corner_radius(14)
                .stroke(Stroke::new(1_f32, RIM)),
        )
        .backdrop_color(Color32::from_black_alpha(155))
        .show(&ctx, |ui| {
            let screen = ctx.screen_rect().size();
            ui.set_width((screen.x - 52.).clamp(1., 472.));
            ui.spacing_mut().item_spacing.y = 6.;
            ui.horizontal(|ui| {
                ui.label(RichText::new(t("Категории")).size(22.).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = icon_button(ui, Icon::Close, t("Закрыть"), true, false).clicked();
                });
            });
            let search = inset(WELL, 8)
                .corner_radius(8)
                .stroke(Stroke::new(1_f32, RIM))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (icon, _) = ui.allocate_exact_size(Vec2::splat(18.), Sense::hover());
                        Icon::Search.paint(ui.painter(), icon, FAINT);
                        ui.add(
                            egui::TextEdit::singleline(&mut picker.query)
                                .hint_text(t("Введите название категории"))
                                .char_limit(100)
                                .frame(false)
                                .desired_width(ui.available_width()),
                        )
                    })
                    .inner
                })
                .inner;
            if trigger.clicked() {
                search.request_focus();
            }
            if search.changed() {
                picker.options = Default::default();
                picker.search_after = Some(Instant::now() + Duration::from_millis(300));
            }
            if category_row(ui, art, t("Все"), "", picker.selected.is_none()).clicked() {
                changed = picker.selected.take().is_some();
                close = true;
            }
            ui.separator();
            let mut list = egui::ScrollArea::vertical()
                .max_height((screen.y - 184.).clamp(42., 350.))
                .auto_shrink([false, false]);
            if search.changed() {
                list = list.vertical_scroll_offset(0.);
            }
            list.show_with_keys(ui, "clip-category-list", ScrollKeys::Overlay, |ui| {
                for game in &picker.options.items {
                    let active = picker.selected.as_ref().is_some_and(|g| g.id == game.id);
                    if category_row(ui, art, &game.name, &game.image, active).clicked() {
                        picker.selected = Some(game.clone());
                        changed = !active;
                        close = true;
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
    if close || modal.should_close() {
        picker.open = false;
        trigger.request_focus();
        ctx.request_repaint();
    }
    (changed, fetch, Some(modal.response.rect))
}

fn category_row(
    ui: &mut egui::Ui,
    art: &mut Artwork,
    name: &str,
    image: &str,
    active: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, name)
    });
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if active {
            Color32::from_rgb(61, 39, 89)
        } else if response.hovered() || response.has_focus() {
            RIM
        } else {
            WELL
        };
        painter.rect_filled(rect, 7., fill);
        if response.has_focus() {
            painter.rect_stroke(
                rect,
                7.,
                Stroke::new(1_f32, ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        let cover = Rect::from_center_size(
            rect.left_center() + egui::vec2(21., 0.),
            egui::vec2(22., 30.),
        );
        if image.is_empty() || !art.cover_rounded(ui, image, cover, 3) {
            Icon::Clip.paint(
                painter,
                Rect::from_center_size(cover.center(), Vec2::splat(18.)),
                FAINT,
            );
        }
        let label = rect.shrink2(egui::vec2(40., 0.));
        painter
            .with_clip_rect(label.intersect(ui.clip_rect()))
            .text(
                label.left_center(),
                egui::Align2::LEFT_CENTER,
                name,
                FontId::proportional(15.),
                TEXT,
            );
        if active {
            Icon::Check.paint(
                painter,
                Rect::from_center_size(rect.right_center() - egui::vec2(18., 0.), Vec2::splat(18.)),
                ACCENT,
            );
        }
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(name)
}

#[cfg(test)]
#[test]
fn category_dialog_shows_multiple_rows_even_when_the_trigger_has_no_room_below_it() {
    use crate::app::channel_media::ClipCategoryPicker;
    use crate::services::discovery::CategoryCard;
    let mut picker = ClipCategoryPicker {
        open: true,
        ..Default::default()
    };
    picker.options.loaded = true;
    picker.options.items = (0..45)
        .map(|i| CategoryCard {
            id: i.to_string(),
            name: format!("Category-{i}"),
            ..Default::default()
        })
        .collect();
    let ctx = egui::Context::default();
    let mut art = Artwork::new(Services::for_test(), ctx.clone());
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(400., 372.),
        )),
        ..Default::default()
    };
    let mut draw = |ctx: &egui::Context| {
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(314.);
                let (_, _, modal) = category_choices(ui, &mut picker, &mut art);
                if let Some(rect) = modal {
                    assert!(rect.width() >= 320.);
                }
            });
        });
    };
    let _ = ctx.run(input.clone(), &mut draw);
    let output = ctx.run(input.clone(), &mut draw);
    let visible = output
        .shapes
        .iter()
        .filter(|s| match &s.shape {
            egui::Shape::Text(label) => {
                label.galley.text().starts_with("Category-")
                    && s.clip_rect.contains_rect(label.visual_bounding_rect())
            }
            _ => false,
        })
        .count();
    assert!(
        (4..45).contains(&visible),
        "Visible category rows: {visible}"
    );
    let row = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(label) if label.galley.text() == "Category-2" => {
                Some(label.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap();
    for pressed in [true, false] {
        let mut click = input.clone();
        click.events = vec![
            egui::Event::PointerMoved(row),
            egui::Event::PointerButton {
                pos: row,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let _ = ctx.run(click, &mut draw);
    }
    assert_eq!(picker.selected.as_ref().map(|g| g.id.as_str()), Some("2"));
    assert!(!picker.open);
}
