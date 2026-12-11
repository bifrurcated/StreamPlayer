use super::*;
use crate::i18n::{self, Language, LANGUAGES};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

pub(in crate::app) struct LanguagePicker {
    query: String,
    focus_search: bool,
    highlighted: Option<usize>,
}

fn normalized(text: &str) -> String {
    text.nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

fn matches_query(language: &Language, query: &str) -> bool {
    [language.name, language.english, language.code]
        .iter()
        .any(|s| normalized(s).contains(query))
}

fn enter_choice<'a>(
    matches: &[&'a Language],
    query: &str,
    highlighted: Option<usize>,
) -> Option<&'a Language> {
    highlighted
        .and_then(|index| matches.get(index).copied())
        .or_else(|| {
            matches
                .iter()
                .copied()
                .find(|lang| lang.code.eq_ignore_ascii_case(query))
        })
        .or_else(|| match matches {
            [only] => Some(*only),
            _ => None,
        })
}

pub(super) fn display_name(language: &Language) -> std::borrow::Cow<'static, str> {
    if language.code == "ar" {
        i18n::visual_arabic(language.name).into()
    } else {
        language.name.into()
    }
}

impl Desk {
    pub(super) fn open_languages(&mut self) {
        self.browse.popup = false;
        self.language_picker = Some(LanguagePicker {
            query: String::new(),
            focus_search: true,
            highlighted: None,
        });
    }

    pub(super) fn language_dialog(&mut self, ctx: &egui::Context) {
        let Some(picker) = self.language_picker.as_mut() else {
            return;
        };
        let mut choice = None;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("display-language"))
            .frame(
                inset(PANEL, 18)
                    .stroke(Stroke::new(1_f32, RIM))
                    .corner_radius(12),
            )
            .show(ctx, |ui| {
                ui.set_width(370.0_f32.min(ctx.screen_rect().width() - 48.));
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(22.), Sense::hover());
                    Icon::Language.paint(ui.painter(), r, ACCENT);
                    ui.label(
                        RichText::new(i18n::text("Язык интерфейса"))
                            .size(20.)
                            .strong(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = icon_button(ui, Icon::Close, i18n::text("Закрыть"), true, false)
                            .clicked();
                    });
                });
                ui.add_space(10.);
                let search_id = egui::Id::new("language-search");
                let step = if ui.memory(|m| m.has_focus(search_id)) {
                    ui.input_mut(|i| {
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                            1
                        } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                            -1
                        } else {
                            0
                        }
                    })
                } else {
                    0
                };
                let search = ui.add(
                    egui::TextEdit::singleline(&mut picker.query)
                        .id(search_id)
                        .desired_width(f32::INFINITY)
                        .hint_text(i18n::text("Найти язык"))
                        .margin(egui::vec2(10., 8.)),
                );
                if picker.focus_search && ui.is_visible() {
                    search.request_focus();
                    picker.focus_search = false;
                }
                let query = normalized(picker.query.trim());
                let mut matches: Vec<_> = LANGUAGES
                    .iter()
                    .filter(|lang| matches_query(lang, &query))
                    .collect();
                matches.sort_by_key(|lang| (lang.code != i18n::active().code, lang.english));
                if search.changed() {
                    picker.highlighted = None;
                }
                if step != 0 && !matches.is_empty() {
                    let last = matches.len() - 1;
                    picker.highlighted = Some(match picker.highlighted {
                        Some(index) => index.saturating_add_signed(step).min(last),
                        None if step > 0 => 0,
                        None => last,
                    });
                }
                if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    choice = enter_choice(&matches, &query, picker.highlighted)
                        .map(|lang| Some(lang.code));
                }
                ui.add_space(6.);
                if query.is_empty()
                    && ui
                        .selectable_label(
                            self.prefs.language.is_none(),
                            i18n::text("Как в Windows"),
                        )
                        .clicked()
                {
                    choice = Some(None);
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .max_height((ctx.screen_rect().height() * 0.5).min(370.))
                    .show_with_keys(ui, "language-list", ScrollKeys::Overlay, |ui| {
                        if matches.is_empty() {
                            secondary(ui, i18n::text("Языки не найдены"));
                        }
                        for (index, lang) in matches.into_iter().enumerate() {
                            let selected = lang.code == i18n::active().code;
                            let title = display_name(lang);
                            let mut job = egui::text::LayoutJob::default();
                            job.append(
                                &title,
                                0.,
                                egui::TextFormat::simple(FontId::proportional(16.), TEXT),
                            );
                            if title.as_ref() != lang.english {
                                job.append(
                                    lang.english,
                                    12.,
                                    egui::TextFormat::simple(FontId::proportional(12.), FAINT),
                                );
                            }
                            let row = egui::Button::new(job)
                                .shortcut_text(if selected { "" } else { lang.code })
                                .min_size(egui::vec2(ui.available_width(), 32.))
                                .selected(selected)
                                .frame(selected)
                                .corner_radius(5.);
                            let response = ui.add(row);
                            if picker.highlighted == Some(index) {
                                ui.painter().rect_stroke(
                                    response.rect,
                                    5.,
                                    Stroke::new(1_f32, ACCENT),
                                    egui::StrokeKind::Inside,
                                );
                                if step != 0 {
                                    response.scroll_to_me(None);
                                }
                            }
                            if selected {
                                let center = response.rect.right_center() - egui::vec2(17., 0.);
                                Icon::Check.paint(
                                    ui.painter(),
                                    Rect::from_center_size(center, Vec2::splat(16.)),
                                    TEXT,
                                );
                            }
                            if response.clicked() {
                                choice = Some(Some(lang.code));
                            }
                        }
                    });
            });
        if let Some(code) = choice {
            let previous = self.prefs.language.clone();
            self.prefs.language = code.map(str::to_owned);
            match self.prefs.save() {
                Ok(()) => i18n::select(code),
                Err(error) => {
                    self.prefs.language = previous;
                    self.report(Err(error));
                }
            }
            close = true;
            ctx.request_repaint();
        }
        if close || modal.should_close() {
            self.language_picker = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_native_names_english_names_and_regional_codes() {
        let lang = LANGUAGES.iter().find(|l| l.code == "pt-BR").unwrap();
        for query in ["portugues", "brazil", "PT-br"] {
            assert!(matches_query(lang, &normalized(query)));
        }
    }

    #[test]
    fn keyboard_choice_uses_highlight_then_exact_code_then_single_result() {
        let spanish: Vec<_> = LANGUAGES
            .iter()
            .filter(|lang| lang.code.starts_with("es"))
            .collect();
        assert_eq!(enter_choice(&spanish, "es", None).unwrap().code, "es");
        assert_eq!(enter_choice(&spanish, "es", Some(1)).unwrap().code, "es-MX");
        assert!(enter_choice(&spanish, "spanish", None).is_none());
        assert_eq!(
            enter_choice(&spanish[1..], "latin", None).unwrap().code,
            "es-MX"
        );
    }
}
