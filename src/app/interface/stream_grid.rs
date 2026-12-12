use super::*;

enum TileAction {
    Audio(Option<usize>),
    Pause(usize, bool),
    Remove(usize),
}

const GRID_GAP: f32 = 12.;

fn grid_columns(bounds: Rect, count: usize) -> usize {
    let minimum = if count > 2 { 380. } else { 500. };
    if count == 1 || bounds.width() < minimum {
        1
    } else {
        2
    }
}

fn split_fraction(span: f32, proportion: f32, minimum: f32) -> f32 {
    let limit = (minimum / (span - GRID_GAP).max(1.)).clamp(0.2, 0.5);
    proportion.clamp(limit, 1. - limit)
}

fn grid_rects(bounds: Rect, count: usize, featured: bool, split: f32) -> Vec<Rect> {
    let gap = GRID_GAP;
    if count > 1 && featured && bounds.width() >= 640. {
        let main_width = (bounds.width() - gap) * split_fraction(bounds.width(), split, 150.);
        let main = Rect::from_min_size(bounds.min, egui::vec2(main_width, bounds.height()));
        let height = (bounds.height() - gap * (count - 2) as f32) / (count - 1) as f32;
        let width = bounds.right() - main.right() - gap;
        return std::iter::once(main)
            .chain((0..count - 1).map(|row| {
                Rect::from_min_size(
                    egui::pos2(
                        main.right() + gap,
                        bounds.top() + row as f32 * (height + gap),
                    ),
                    egui::vec2(width, height),
                )
            }))
            .collect();
    }
    let cols = grid_columns(bounds, count);
    let rows = count.div_ceil(cols);
    let width = bounds.width() - gap * (cols - 1) as f32;
    let height = bounds.height() - gap * (rows - 1) as f32;
    let first_width = if cols == 2 {
        width * split_fraction(bounds.width(), split, 150.)
    } else {
        width
    };
    let first_height = if count == 2 && cols == 1 {
        height * split_fraction(bounds.height(), split, 96.)
    } else {
        height / rows as f32
    };
    (0..count)
        .map(|index| {
            let (x, w) = if index % cols == 0 {
                (0., first_width)
            } else {
                (first_width + gap, width - first_width)
            };
            let row = index / cols;
            let (y, h) = if count == 2 && cols == 1 && row == 1 {
                (first_height + gap, height - first_height)
            } else {
                (row as f32 * (first_height + gap), first_height)
            };
            Rect::from_min_size(bounds.min + egui::vec2(x, y), egui::vec2(w, h))
        })
        .collect()
}

impl Desk {
    pub(super) fn stream_grid(&mut self, ui: &mut egui::Ui) -> [Option<Rect>; 4] {
        let mut surfaces = [None; 4];
        let compact = self.fullscreen || self.multistream.theater;
        if !compact && self.grid_header(ui) {
            self.close_multistream();
            ui.ctx().request_repaint();
            return surfaces;
        }

        let area = ui.available_rect_before_wrap();
        let footer = Rect::from_min_max(egui::pos2(area.left(), area.bottom() - 44.), area.max);
        let bounds =
            Rect::from_min_max(area.min, footer.right_top()).shrink(if compact { 4. } else { 8. });
        let count = self.multistream.tiles.len() + 1;
        let featured = self.multistream.featured && bounds.width() >= 640.;
        let horizontal = grid_columns(bounds, count) == 2 || count > 1 && featured;
        let slot = if featured { 2 } else { usize::from(horizontal) };
        let default = if featured { 0.66 } else { 0.5 };
        let split = &mut self.multistream.split[slot];
        let mut rects = grid_rects(bounds, count, featured, split.unwrap_or(default));
        ui.allocate_rect(area, Sense::hover());
        if count == 2 || horizontal {
            if resize_divider(ui, bounds, rects[0], horizontal, split) {
                rects = grid_rects(bounds, count, featured, split.unwrap_or(default));
            }
        }
        self.grid_controls(ui, footer);
        let mut action = None;
        for (index, (surface, rect)) in surfaces.iter_mut().zip(rects).enumerate() {
            if rect.width() < 125. || rect.height() < 64. {
                continue;
            }
            let (label, video) = if compact {
                let split = egui::pos2(rect.left(), rect.bottom() - 34.);
                (
                    Rect::from_min_max(split, rect.max),
                    Rect::from_min_max(rect.min, egui::pos2(rect.right(), split.y)),
                )
            } else {
                let label = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 34.));
                (label, Rect::from_min_max(label.left_bottom(), rect.max))
            };
            ui.painter().rect_filled(rect, 4., PANEL);
            ui.painter().rect_filled(video, 0., Color32::BLACK);
            let (channel, paused, status) = if index == 0 {
                (&self.channel_login, self.state.paused, &self.status)
            } else {
                let tile = &self.multistream.tiles[index - 1];
                (&tile.channel, tile.paused, &tile.status)
            };
            let audible = self.multistream.audible == Some(index);
            if audible {
                ui.painter().rect_stroke(
                    label,
                    4.,
                    Stroke::new(1.5_f32, ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
            let mut head = chat_child(
                ui,
                &format!("stream-tile-{index}"),
                label.shrink2(egui::vec2(5., 0.)),
                Layout::right_to_left(Align::Center),
            );
            if index > 0
                && icon_button(
                    &mut head,
                    Icon::Close,
                    crate::i18n::text("Убрать эфир"),
                    true,
                    false,
                )
                .clicked()
            {
                action = Some(TileAction::Remove(index));
            }
            if icon_button(
                &mut head,
                if paused { Icon::Play } else { Icon::Pause },
                if paused {
                    crate::i18n::text("Продолжить")
                } else {
                    crate::i18n::text("Пауза")
                },
                true,
                false,
            )
            .clicked()
            {
                action = Some(TileAction::Pause(index, !paused));
            }
            if icon_button(
                &mut head,
                if audible { Icon::Volume } else { Icon::Muted },
                if audible {
                    crate::i18n::text("Выключить звук")
                } else {
                    crate::i18n::text("Слушать этот эфир")
                },
                true,
                audible,
            )
            .clicked()
            {
                action = Some(TileAction::Audio((!audible).then_some(index)));
            }
            head.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if index == 0 && ui.available_width() > 135. {
                    ui.label(
                        RichText::new(crate::i18n::text("Основной"))
                            .small()
                            .color(ACCENT),
                    );
                }
                ui.add(egui::Label::new(RichText::new(channel).strong()).truncate())
                    .on_hover_text(if status.is_empty() {
                        channel
                    } else {
                        crate::i18n::text(status)
                    });
            });
            if status.is_empty() || paused || index == 0 && self.state.playing {
                *surface = Some(video);
            } else {
                ui.painter().text(
                    video.center(),
                    egui::Align2::CENTER_CENTER,
                    if status.starts_with("Подключение") {
                        crate::i18n::text("Подключение…")
                    } else {
                        crate::i18n::text("Подробнее в заголовке эфира")
                    },
                    FontId::proportional(13.),
                    FAINT,
                );
            }
        }
        if let Some(action) = action {
            let result = match action {
                TileAction::Audio(index) => self.select_grid_audio(index),
                TileAction::Pause(index, paused) => {
                    self.grid_player(index).and_then(|p| p.set_paused(paused))
                }
                TileAction::Remove(index) => {
                    surfaces[1..].fill(None);
                    self.remove_stream(index)
                }
            };
            self.multistream.error = result.err().map(|e| e.to_string()).unwrap_or_default();
            ui.ctx().request_repaint();
        }
        surfaces
    }

    fn grid_header(&mut self, ui: &mut egui::Ui) -> bool {
        let t = crate::i18n::text;
        inset(PANEL, 6)
            .show(ui, |ui| {
                let close = ui
                    .horizontal(|ui| {
                        let close =
                            icon_button(ui, Icon::Back, t("К эфиру"), true, false).clicked();
                        if ui.available_width() >= 540. {
                            ui.label(RichText::new(t("Мультитрансляция")).strong());
                            secondary(ui, format!("{}/4", self.multistream.tiles.len() + 1));
                            ui.separator();
                        }
                        let full = self.multistream.tiles.len() >= 3;
                        let input = ui.add_enabled(
                            !full,
                            egui::TextEdit::singleline(&mut self.multistream.input)
                                .desired_width((ui.available_width() - 150.).clamp(110., 220.))
                                .hint_text(t("Канал или ссылка Twitch")),
                        );
                        let enter =
                            input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui
                            .add_enabled(!full, panel_button(t("＋  Добавить эфир"), true))
                            .clicked()
                            || enter && !full
                        {
                            self.multistream.error = self
                                .add_stream()
                                .err()
                                .map(|error| error.to_string())
                                .unwrap_or_default();
                        }
                        if icon_button(
                            ui,
                            Icon::User,
                            t("Общий чат"),
                            true,
                            self.multistream.shared_open,
                        )
                        .clicked()
                        {
                            self.multistream.shared_open = !self.multistream.shared_open;
                        }
                        close
                    })
                    .inner;
                if self.multistream.shared_open {
                    self.shared_streams_row(ui);
                }
                if !self.multistream.error.is_empty() {
                    ui.colored_label(LIVE_RED, &self.multistream.error);
                }
                close
            })
            .inner
    }

    fn grid_controls(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = crate::i18n::text;
        ui.painter().rect_filled(rect, 0., PANEL);
        let mut controls = chat_child(
            ui,
            "grid-controls",
            rect.shrink2(egui::vec2(8., 0.)),
            Layout::right_to_left(Align::Center),
        );
        self.fullscreen_button(&mut controls);
        if !self.fullscreen
            && watch_icon_button(
                &mut controls,
                Icon::Theater,
                if self.multistream.theater {
                    t("Выйти из режима кинотеатра")
                } else {
                    t("Режим кинотеатра")
                },
                true,
                self.multistream.theater,
            )
            .clicked()
        {
            self.multistream.theater = !self.multistream.theater;
            self.browse.popup = false;
        }
        if watch_icon_button(
            &mut controls,
            Icon::Chat,
            if self.multistream.chat_open {
                t("Скрыть чат")
            } else {
                t("Показать чат")
            },
            true,
            self.multistream.chat_open,
        )
        .clicked()
        {
            self.multistream.chat_open = !self.multistream.chat_open;
        }
        controls.with_layout(Layout::left_to_right(Align::Center), |ui| {
            self.multistream_volume(ui);
            if !self.multistream.tiles.is_empty() {
                let featured = self.multistream.featured;
                if watch_icon_button(ui, Icon::Multistream, t("Сетка"), true, !featured).clicked()
                {
                    self.multistream.featured = false;
                }
                if watch_icon_button(
                    ui,
                    Icon::FeaturedGrid,
                    t("Основной крупнее"),
                    true,
                    featured,
                )
                .clicked()
                {
                    self.multistream.featured = true;
                }
            }
        });
    }

    pub(super) fn grid_chat(&mut self, ui: &mut egui::Ui) -> Rect {
        let mut selected = self.multistream.chat_channel.clone();
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(selected.is_none(), &self.channel_login)
                .clicked()
            {
                selected = None;
            }
            for tile in &self.multistream.tiles {
                if ui
                    .selectable_label(selected.as_ref() == Some(&tile.channel), &tile.channel)
                    .clicked()
                {
                    selected = Some(tile.channel.clone());
                }
            }
        });
        self.multistream.chat_channel = selected;
        ui.separator();
        self.live_chat_panel(ui)
    }

    fn multistream_volume(&mut self, ui: &mut egui::Ui) {
        let mut volume = self.prefs.volume;
        let maximum = self.prefs.engine.max_volume();
        let changed = ui
            .horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(20.), Sense::hover());
                Icon::Volume.paint(ui.painter(), icon, FAINT);
                volume_control(ui, &mut volume, maximum, 76.)
                    .on_hover_text(crate::i18n::text("Громкость выбранного эфира"))
                    .changed()
            })
            .inner;
        if changed {
            let result = self
                .player
                .as_ref()
                .context(crate::i18n::text("Плеер не открыт"))
                .and_then(|p| p.set_volume(volume));
            if let Err(error) = result {
                self.multistream.error = error.to_string();
                return;
            }
            self.remember_volume(volume);
            if let Some(index) = self.multistream.audible.filter(|&index| index > 0) {
                if let Err(error) = self.grid_player(index).and_then(|p| p.set_volume(volume)) {
                    self.multistream.error = error.to_string();
                }
            }
        }
    }

    fn shared_streams_row(&mut self, ui: &mut egui::Ui) {
        let pending = self.multistream.shared_pending.is_some();
        let mut refresh = false;
        let mut add = None;
        ui.horizontal_wrapped(|ui| {
            if self.state.login.is_none() {
                secondary(
                    ui,
                    crate::i18n::text("Войдите в Twitch для поиска участников общего чата."),
                );
                if ui.link(crate::i18n::text("Войти")).clicked() {
                    self.sign_in_for(Page::Watch);
                }
                return;
            }
            if pending {
                ui.spinner();
                secondary(ui, crate::i18n::text("Ищем участников общего чата…"));
            } else {
                refresh = ui
                    .add(panel_button(crate::i18n::text("Общий чат"), false))
                    .on_hover_text(crate::i18n::text("Проверить участников общего чата Twitch"))
                    .clicked();
                if let Some(error) = &self.multistream.shared_error {
                    ui.label(RichText::new(crate::i18n::text("Ошибка запроса")).color(FAINT))
                        .on_hover_text(error);
                } else if self.multistream.shared_checked && self.multistream.shared.is_empty() {
                    secondary(ui, crate::i18n::text("Участники в эфире не найдены"));
                }
            }
            for channel in &self.multistream.shared {
                let opened = self
                    .multistream
                    .tiles
                    .iter()
                    .any(|tile| tile.channel == channel.login);
                let capacity = self.multistream.tiles.len() < 3;
                let name = channel_display_name(ui.ctx(), &channel.name, &channel.login);
                let label = if opened {
                    format!("✓ {name}")
                } else {
                    format!("+ {name}")
                };
                if ui
                    .add_enabled(!opened && capacity, egui::Button::new(label))
                    .clicked()
                {
                    add = Some(channel.login.clone());
                }
            }
        });
        if refresh {
            self.find_shared_streams(false);
        }
        if let Some(login) = add {
            let result = self.add_stream_channel(&login);
            self.multistream.error = result.err().map(|e| e.to_string()).unwrap_or_default();
        }
    }
}

fn resize_divider(
    ui: &mut egui::Ui,
    bounds: Rect,
    first: Rect,
    horizontal: bool,
    split: &mut Option<f32>,
) -> bool {
    let (rail, span, length, floor, cursor) = if horizontal {
        (
            Rect::from_min_max(
                first.right_top(),
                egui::pos2(first.right() + GRID_GAP, bounds.bottom()),
            ),
            bounds.width(),
            first.width(),
            150.,
            egui::CursorIcon::ResizeHorizontal,
        )
    } else {
        (
            Rect::from_min_max(
                first.left_bottom(),
                egui::pos2(bounds.right(), first.bottom() + GRID_GAP),
            ),
            bounds.height(),
            first.height(),
            96.,
            egui::CursorIcon::ResizeVertical,
        )
    };
    let id = ui.id().with(("stream-grid-divider", horizontal));
    let response = ui
        .interact(rail, id, Sense::click_and_drag())
        .on_hover_and_drag_cursor(cursor);
    let usable = (span - GRID_GAP).max(1.);
    response.widget_info(|| {
        egui::WidgetInfo::slider(
            true,
            f64::from((length / usable * 100.).round()),
            crate::i18n::text("Мультитрансляция"),
        )
    });
    let highlight = response.hovered() || response.dragged() || response.has_focus();
    let handle = if horizontal {
        egui::vec2(3., 38.)
    } else {
        egui::vec2(38., 3.)
    };
    ui.painter().rect_filled(
        Rect::from_center_size(rail.center(), handle),
        2.,
        if highlight { ACCENT } else { RIM },
    );
    if response.double_clicked() {
        *split = None;
        ui.ctx().request_repaint();
        return true;
    }

    let delta = response.drag_delta();
    let mut change = if horizontal { delta.x } else { delta.y };
    if response.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    horizontal_arrows: horizontal,
                    vertical_arrows: !horizontal,
                    ..Default::default()
                },
            );
        });
        let (back, forward) = if horizontal {
            (egui::Key::ArrowLeft, egui::Key::ArrowRight)
        } else {
            (egui::Key::ArrowUp, egui::Key::ArrowDown)
        };
        change += ui.input_mut(|input| {
            let back = input.consume_key(egui::Modifiers::NONE, back);
            let forward = input.consume_key(egui::Modifiers::NONE, forward);
            (i32::from(forward) - i32::from(back)) as f32 * GRID_GAP
        });
    }
    if change != 0. {
        *split = Some(split_fraction(span, (length + change) / usable, floor));
        ui.ctx().request_repaint();
        return true;
    }
    false
}

#[cfg(test)]
#[test]
fn grid_split_resizes_tiles_and_reserves_space_on_both_sides() {
    for (size, columns) in [
        (egui::vec2(850., 520.), true),
        (egui::vec2(430., 520.), false),
    ] {
        let bounds = Rect::from_min_size(egui::Pos2::ZERO, size);
        let resized = grid_rects(bounds, 2, false, 0.68);
        let [first, second] = resized.as_slice() else {
            panic!("expected two tiles")
        };
        if columns {
            assert!(first.width() > second.width());
            assert!((second.left() - first.right() - GRID_GAP).abs() < 0.01);
        } else {
            assert!(first.height() > second.height());
            assert!((second.top() - first.bottom() - GRID_GAP).abs() < 0.01);
        }
        let extreme = grid_rects(bounds, 2, false, 1.);
        assert!(extreme[1].width() >= 150.);
        assert!(extreme[1].height() >= 96.);
        assert!(bounds.expand(0.1).contains_rect(extreme[1]));
    }
}

#[cfg(test)]
#[test]
fn grid_layouts_keep_tiles_inside_the_available_area() {
    for size in [egui::vec2(1072., 570.), egui::vec2(396., 420.)] {
        let bounds = Rect::from_min_size(egui::pos2(32., 110.), size);
        for count in 1..=4 {
            for featured in [false, true] {
                let tiles = grid_rects(bounds, count, featured, if featured { 0.66 } else { 0.5 });
                assert_eq!(tiles.len(), count);
                assert!(tiles
                    .iter()
                    .all(|tile| bounds.expand(0.1).contains_rect(*tile)));
                for (index, rect) in tiles.iter().enumerate() {
                    assert!(tiles[index + 1..]
                        .iter()
                        .all(|other| !rect.intersects(*other)));
                }
                if count > 1 && featured && size.x >= 640. {
                    assert!(tiles[0].width() > tiles[1].width());
                }
                if count == 4 {
                    assert!(tiles.iter().all(|tile| tile.height() > 100.));
                }
            }
        }
    }
}
