use super::*;

enum TileAction {
    Audio(Option<usize>),
    Pause(usize, bool),
    Remove(usize),
}

fn grid_rects(bounds: Rect, count: usize, featured: bool) -> Vec<Rect> {
    let gap = 8.;
    if count > 1 && featured && bounds.width() >= 640. {
        let main_width = (bounds.width() - gap) * 0.66;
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
    let cols = if count == 1 || bounds.width() < 500. {
        1
    } else {
        2
    };
    let rows = count.div_ceil(cols);
    let width = (bounds.width() - gap * (cols - 1) as f32) / cols as f32;
    let height = (bounds.height() - gap * (rows - 1) as f32) / rows as f32;
    (0..count)
        .map(|index| {
            let pos = bounds.min
                + egui::vec2(
                    (index % cols) as f32 * (width + gap),
                    (index / cols) as f32 * (height + gap),
                );
            Rect::from_min_size(pos, egui::vec2(width, height))
        })
        .collect()
}

impl Desk {
    pub(super) fn stream_grid(&mut self, ui: &mut egui::Ui) -> [Option<Rect>; 4] {
        let mut surfaces = [None; 4];
        let close = inset(PANEL, 12)
            .corner_radius(10)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let close = ui
                    .horizontal_wrapped(|ui| {
                        let close = ui
                            .add(panel_button(crate::i18n::text("‹  К эфиру"), false))
                            .clicked();
                        ui.label(
                            RichText::new(crate::i18n::text("Мультитрансляция"))
                                .size(21.)
                                .strong(),
                        );
                        close
                    })
                    .inner;
                if close {
                    return true;
                }

                ui.separator();
                let full = self.multistream.tiles.len() >= 3;
                ui.horizontal_wrapped(|ui| {
                    let input = ui.add_enabled(
                        !full,
                        egui::TextEdit::singleline(&mut self.multistream.input)
                            .desired_width(ui.available_width().min(250.))
                            .margin(egui::vec2(10., 7.))
                            .hint_text(crate::i18n::text("Канал или ссылка Twitch")),
                    );
                    let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(
                            !full,
                            panel_button(crate::i18n::text("＋  Добавить эфир"), true),
                        )
                        .clicked()
                        || enter
                    {
                        self.multistream.error = self
                            .add_stream()
                            .err()
                            .map(|error| error.to_string())
                            .unwrap_or_default();
                    }
                    secondary(
                        ui,
                        crate::i18n::format(
                            "{0} из 4 эфиров",
                            &[(self.multistream.tiles.len() + 1).to_string()],
                        ),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    if !self.multistream.tiles.is_empty() {
                        let featured = self.multistream.featured;
                        if ui
                            .add(panel_button(crate::i18n::text("Сетка"), !featured))
                            .clicked()
                        {
                            self.multistream.featured = false;
                        }
                        if ui
                            .add(panel_button(
                                crate::i18n::text("Основной крупнее"),
                                featured,
                            ))
                            .clicked()
                        {
                            self.multistream.featured = true;
                        }
                    }
                    self.multistream_volume(ui);
                });
                self.shared_streams_row(ui);
                if !self.multistream.error.is_empty() {
                    ui.colored_label(LIVE_RED, &self.multistream.error);
                }
                false
            })
            .inner;
        if close {
            self.close_multistream();
            ui.ctx().request_repaint();
            return surfaces;
        }
        ui.add_space(4.);

        let bounds = ui.available_rect_before_wrap().shrink(8.);
        let count = self.multistream.tiles.len() + 1;
        let rects = grid_rects(bounds, count, self.multistream.featured);
        ui.allocate_rect(bounds, Sense::hover());
        let mut action = None;
        for (index, (surface, rect)) in surfaces.iter_mut().zip(rects).enumerate() {
            if rect.width() < 125. || rect.height() < 64. {
                continue;
            }
            let label = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 34.));
            let video = Rect::from_min_max(label.left_bottom(), rect.max);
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

    fn multistream_volume(&mut self, ui: &mut egui::Ui) {
        let mut volume = self.volume;
        let maximum = if self.prefs.engine == Engine::Hls {
            crate::player::HLS_MAX_VOLUME
        } else {
            100.
        };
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
            self.volume = volume;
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

#[cfg(test)]
#[test]
fn grid_layouts_keep_tiles_inside_the_available_area() {
    let bounds = Rect::from_min_size(egui::pos2(32., 110.), egui::vec2(1072., 570.));
    for count in 1..=4 {
        for featured in [false, true] {
            let tiles = grid_rects(bounds, count, featured);
            assert_eq!(tiles.len(), count);
            assert!(tiles
                .iter()
                .all(|tile| bounds.expand(0.1).contains_rect(*tile)));
            for (index, rect) in tiles.iter().enumerate() {
                assert!(tiles[index + 1..]
                    .iter()
                    .all(|other| !rect.intersects(*other)));
            }
            if count > 1 && featured {
                assert!(tiles[0].width() > tiles[1].width());
            }
        }
    }
}
