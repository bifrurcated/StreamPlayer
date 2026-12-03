use super::*;
use time::Month;

const MONTHS: [(Month, &str); 12] = [
    (Month::January, "Январь"),
    (Month::February, "Февраль"),
    (Month::March, "Март"),
    (Month::April, "Апрель"),
    (Month::May, "Май"),
    (Month::June, "Июнь"),
    (Month::July, "Июль"),
    (Month::August, "Август"),
    (Month::September, "Сентябрь"),
    (Month::October, "Октябрь"),
    (Month::November, "Ноябрь"),
    (Month::December, "Декабрь"),
];
const FIRST_YEAR: i32 = 2016;
const RANGE_FILL: Color32 = Color32::from_rgb(61, 39, 89);

pub(super) struct CalendarResult {
    pub rect: Option<Rect>,
    pub selection: Option<(ClipDates, ClipPeriod)>,
}

#[derive(Clone)]
struct Draft {
    dates: ClipDates,
    anchor: Option<Date>,
    hovered: Option<Date>,
    month: Date,
    error: Option<String>,
}

impl Draft {
    fn new(dates: ClipDates) -> Self {
        Self {
            dates,
            anchor: None,
            hovered: None,
            month: first_of_month(dates.through),
            error: None,
        }
    }

    fn select(&mut self, day: Date) {
        if let Some(anchor) = self.anchor.take() {
            self.dates = ordered_dates(anchor, day);
        } else {
            self.dates = ordered_dates(day, day);
            self.anchor = Some(day);
        }
        self.hovered = None;
        self.error = None;
    }

    fn preview(&self) -> ClipDates {
        self.anchor
            .zip(self.hovered)
            .map_or(self.dates, |(anchor, hovered)| {
                ordered_dates(anchor, hovered)
            })
    }
}

fn ordered_dates(a: Date, b: Date) -> ClipDates {
    ClipDates {
        from: a.min(b),
        through: a.max(b),
    }
}

fn first_of_month(date: Date) -> Date {
    date.replace_day(1).expect("valid first day of month")
}

fn move_month(month: Date, forward: bool) -> Date {
    if forward {
        month + Duration::days(i64::from(month.month().length(month.year())))
    } else {
        first_of_month(month - Duration::days(1))
    }
}

fn month_name(month: Month) -> &'static str {
    crate::i18n::text(MONTHS[usize::from(u8::from(month) - 1)].1)
}

pub(super) fn picker(
    ui: &mut egui::Ui,
    channel: &str,
    applied: Option<ClipDates>,
    today: Date,
) -> CalendarResult {
    let id = egui::Id::new(("clip-period", channel));
    let label = applied.map_or_else(
        || crate::i18n::text("Выбрать период").to_owned(),
        |dates| format!("{} — {}", date_text(dates.from), date_text(dates.through)),
    );
    let trigger = clip_filter_button(ui, &label, Some(Icon::Calendar), applied.is_some());
    let ctx = ui.ctx().clone();
    let draft = if trigger.clicked() {
        Some(Draft::new(applied.unwrap_or_else(|| {
            ordered_dates(today - Duration::days(6), today)
        })))
    } else {
        ctx.data(|data| data.get_temp::<Draft>(id))
    };
    let Some(mut draft) = draft else {
        return CalendarResult {
            rect: None,
            selection: None,
        };
    };
    let mut dismiss = false;
    let mut selection = None;
    let modal = egui::Modal::new(id)
        .frame(
            inset(PANEL, 18)
                .stroke(Stroke::new(1_f32, RIM))
                .corner_radius(14),
        )
        .backdrop_color(Color32::from_black_alpha(158))
        .show(&ctx, |ui| {
            let width = (ctx.screen_rect().width() - 48.).clamp(1., 616.);
            let two_months = width >= 550.;
            ui.set_width(if two_months { width } else { width.min(316.) });
            ui.horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                Icon::Calendar.paint(ui.painter(), icon, ACCENT);
                ui.label(
                    RichText::new(crate::i18n::text("Период клипов"))
                        .size(22.)
                        .strong(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    dismiss = icon_button(
                        ui,
                        Icon::Close,
                        crate::i18n::text("Закрыть календарь"),
                        true,
                        false,
                    )
                    .clicked();
                });
            });
            ui.add_space(12.);
            ui.columns(2, |columns| {
                date_card(
                    &mut columns[0],
                    crate::i18n::text("Начало"),
                    Some(draft.dates.from),
                    draft.anchor.is_none(),
                );
                let end = draft.anchor.is_none().then_some(draft.dates.through);
                date_card(
                    &mut columns[1],
                    crate::i18n::text("Окончание"),
                    end,
                    draft.anchor.is_some(),
                );
            });
            ui.add_space(12.);
            month_navigation(ui, &mut draft.month, today);
            ui.add_space(6.);

            let range = draft.preview();
            let mut picked = None;
            let mut hovered = None;
            let mut draw_month = |ui: &mut egui::Ui, month| {
                let (selection, hover) = calendar_month(ui, month, today, range);
                picked = selection.or(picked);
                hovered = hover.or(hovered);
            };
            if two_months
                && (draft.month.year(), draft.month.month()) != (FIRST_YEAR, Month::January)
            {
                ui.columns(2, |columns| {
                    draw_month(&mut columns[0], move_month(draft.month, false));
                    draw_month(&mut columns[1], draft.month);
                });
            } else {
                draw_month(ui, draft.month);
            }
            if let Some(day) = picked {
                draft.select(day);
                ctx.request_repaint();
            } else if draft.anchor.is_some() && draft.hovered != hovered {
                draft.hovered = hovered;
                ctx.request_repaint();
            }

            ui.add_space(10.);
            ui.separator();
            ui.add_space(8.);
            ui.horizontal_wrapped(|ui| {
                let hint = if draft.anchor.is_some() {
                    crate::i18n::text("Выберите последний день")
                } else {
                    crate::i18n::text("Выберите первый день")
                };
                secondary(ui, hint);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(panel_button(crate::i18n::text("Показать клипы"), true))
                        .clicked()
                    {
                        match ClipPeriod::new(draft.dates.from, draft.dates.through) {
                            Ok(period) => selection = Some((draft.dates, period)),
                            Err(error) => draft.error = Some(error.to_string()),
                        }
                    }
                });
            });
            if let Some(error) = &draft.error {
                ui.colored_label(LIVE_RED, error);
            }
        });
    if dismiss || modal.should_close() || selection.is_some() {
        ctx.data_mut(|data| data.remove::<Draft>(id));
        trigger.request_focus();
        ctx.request_repaint();
    } else {
        ctx.data_mut(|data| data.insert_temp(id, draft));
    }
    CalendarResult {
        rect: Some(modal.response.rect),
        selection,
    }
}

fn date_card(ui: &mut egui::Ui, label: &str, date: Option<Date>, active: bool) {
    inset(RAIL, 9)
        .stroke(Stroke::new(1_f32, if active { ACCENT } else { RIM }))
        .corner_radius(8)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(label).size(12.).color(FAINT));
            if let Some(date) = date {
                ui.label(RichText::new(date_text(date)).size(16.).strong());
            } else {
                ui.label(
                    RichText::new(crate::i18n::text("Выберите дату"))
                        .size(16.)
                        .color(FAINT),
                );
            }
        });
}

fn month_navigation(ui: &mut egui::Ui, month: &mut Date, today: Date) {
    let latest = first_of_month(today);
    let earliest = Date::from_calendar_date(FIRST_YEAR, Month::January, 1).unwrap();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(*month > earliest, panel_button("‹", false))
            .on_hover_text(crate::i18n::text("Предыдущий месяц"))
            .clicked()
        {
            *month = move_month(*month, false);
        }
        let mut year = month.year();
        let mut name = month.month();
        egui::ComboBox::from_id_salt("calendar-month")
            .width(112.)
            .selected_text(month_name(name))
            .show_ui(ui, |ui| {
                for (value, label) in MONTHS {
                    ui.add_enabled_ui(year < today.year() || value <= today.month(), |ui| {
                        ui.selectable_value(&mut name, value, crate::i18n::text(label));
                    });
                }
            });
        egui::ComboBox::from_id_salt("calendar-year")
            .width(65.)
            .selected_text(year.to_string())
            .show_ui(ui, |ui| {
                for value in (FIRST_YEAR..=today.year()).rev() {
                    ui.selectable_value(&mut year, value, value.to_string());
                }
            });
        *month = Date::from_calendar_date(year, name, 1).unwrap().min(latest);
        if ui
            .add_enabled(*month < latest, panel_button("›", false))
            .on_hover_text(crate::i18n::text("Следующий месяц"))
            .clicked()
        {
            *month = move_month(*month, true);
        }
    });
}

fn calendar_month(
    ui: &mut egui::Ui,
    month: Date,
    today: Date,
    range: ClipDates,
) -> (Option<Date>, Option<Date>) {
    let mut picked = None;
    let mut hovered = None;
    inset(WELL, 8).corner_radius(10).show(ui, |ui| {
        let cell = ui.available_width() / 7.;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            ui.label(RichText::new(month_name(month.month())).size(16.).strong());
            ui.label(RichText::new(month.year().to_string()).color(FAINT));
        });
        ui.add_space(4.);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.horizontal(|ui| {
            for label in [
                crate::i18n::text("Пн"),
                crate::i18n::text("Вт"),
                crate::i18n::text("Ср"),
                crate::i18n::text("Чт"),
                crate::i18n::text("Пт"),
                crate::i18n::text("Сб"),
                crate::i18n::text("Вс"),
            ] {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(cell, 24.), Sense::hover());
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(12.),
                    FAINT,
                );
            }
        });
        let offset = i64::from(month.weekday().number_days_from_monday());
        let days = i64::from(month.month().length(month.year()));
        for week in 0..6 {
            ui.horizontal(|ui| {
                for weekday in 0..7 {
                    let index = week * 7 + weekday - offset;
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(cell, 33.), Sense::hover());
                    if !(0..days).contains(&index) {
                        continue;
                    }
                    let date = month + Duration::days(index);
                    let endpoint = date == range.from || date == range.through;
                    let selected = (range.from..=range.through).contains(&date);
                    if selected && range.from != range.through {
                        let start = if date == range.from {
                            rect.center().x
                        } else {
                            rect.left()
                        };
                        let end = if date == range.through {
                            rect.center().x
                        } else {
                            rect.right()
                        };
                        let fill = Rect::from_min_max(
                            egui::pos2(start, rect.top() + 3.),
                            egui::pos2(end, rect.bottom() - 3.),
                        );
                        ui.painter().rect_filled(fill, 0., RANGE_FILL);
                    }
                    let enabled = date <= today;
                    let label = RichText::new(date.day().to_string()).size(14.);
                    let label = if endpoint { label.strong() } else { label };
                    let button = egui::Button::new(label)
                        .fill(if endpoint {
                            PURPLE
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(if date == today && !endpoint {
                            Stroke::new(1_f32, ACCENT)
                        } else {
                            Stroke::NONE
                        })
                        .corner_radius(7);
                    let mut target = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(date)
                            .max_rect(rect.shrink2(egui::vec2(2., 3.)))
                            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
                    );
                    let response = target.add_enabled(enabled, button);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            enabled,
                            date_text(date),
                        )
                    });
                    if enabled && response.hovered() {
                        hovered = Some(date);
                        if !endpoint {
                            ui.painter().rect_stroke(
                                response.rect,
                                7.,
                                Stroke::new(1_f32, ACCENT),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                    if response.clicked() {
                        picked = Some(date);
                    }
                    if response.has_focus() {
                        ui.painter().rect_stroke(
                            response.rect,
                            7.,
                            Stroke::new(1_f32, ACCENT),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
            });
        }
    });
    (picked, hovered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_selects_single_days_and_a_range_across_months_in_either_direction() {
        let february = Date::from_calendar_date(2024, Month::February, 29).unwrap();
        let march = february.next_day().unwrap();
        let mut draft = Draft::new(ordered_dates(march, march));

        draft.select(march);
        assert_eq!(draft.dates, ordered_dates(march, march));
        draft.hovered = Some(february);
        assert_eq!(draft.preview(), ordered_dates(february, march));
        assert_eq!(draft.dates, ordered_dates(march, march));

        draft.select(february);
        assert_eq!(draft.dates, ordered_dates(february, march));
        assert!(draft.anchor.is_none());

        draft.select(february);
        draft.select(february);
        assert_eq!(draft.dates, ordered_dates(february, february));
        assert!(draft.anchor.is_none());
        assert_eq!(move_month(first_of_month(february), true), march);
        assert_eq!(move_month(march, false), first_of_month(february));
    }

    #[test]
    fn dialog_fits_a_compact_window_and_escape_preserves_the_applied_range() {
        let ctx = egui::Context::default();
        let today = Date::from_calendar_date(2026, Month::December, 4).unwrap();
        let applied = ordered_dates(today - Duration::days(10), today - Duration::days(3));
        let id = egui::Id::new(("clip-period", "demo"));
        ctx.data_mut(|data| data.insert_temp(id, Draft::new(applied)));
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(410., 550.));
        let frame = |events| {
            let mut calendar = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        calendar = Some(picker(ui, "demo", Some(applied), today));
                    });
                },
            );
            (calendar.unwrap(), output)
        };

        frame(vec![]);
        let (result, output) = frame(vec![]);
        let dialog = result.rect.unwrap();
        assert!(screen.contains_rect(dialog), "dialog {dialog:?}");
        assert!(dialog.width() < screen.width() - 16. && dialog.height() < screen.height() - 16.);
        let text = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing visible control {label}"))
        };
        assert!(dialog.contains(text("Пн")));
        assert!(dialog.contains(text("Вс")));
        assert!(dialog.contains(text("Показать клипы")));

        let day = text("2");
        assert!(dialog.contains(day));
        let click = |pressed| egui::Event::PointerButton {
            pos: day,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(day)]);
        frame(vec![click(true)]);
        let (result, _) = frame(vec![click(false)]);
        assert!(result.selection.is_none());
        assert_ne!(
            ctx.data(|data| data.get_temp::<Draft>(id)).unwrap().dates,
            applied
        );

        let (result, _) = frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(result.selection.is_none());
        assert!(ctx.data(|data| data.get_temp::<Draft>(id)).is_none());
        assert!(frame(vec![]).0.rect.is_none());
    }
}
