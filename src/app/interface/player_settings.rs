use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Quality,
    Sound,
    Video,
}

#[derive(Clone, Copy)]
pub(in crate::app) struct PlayerSettings {
    tab: Tab,
    opener: egui::Id,
    focus_tab: bool,
    deblock_preview: Option<u8>,
}

impl PlayerSettings {
    fn tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6., 6.);
            ui.spacing_mut().button_padding.x = 6.;
            let width = ((ui.available_width() - 12.) / 3.).floor().max(74.);
            for (tab, name) in [
                (Tab::Quality, crate::i18n::text("Качество")),
                (Tab::Sound, crate::i18n::text("Звук")),
                (Tab::Video, crate::i18n::text("Видео")),
            ] {
                let selected = self.tab == tab;
                let fill = if selected {
                    Color32::from_rgb(70, 43, 102)
                } else {
                    RAIL
                };
                let button = ui.add_sized(
                    [width, 30.],
                    egui::Button::new(RichText::new(name).size(13.).strong())
                        .fill(fill)
                        .corner_radius(5.)
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
                button.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        true,
                        selected,
                        name,
                    )
                });
                if selected && self.focus_tab {
                    button.request_focus();
                }
                if button.has_focus() {
                    ui.painter().rect_stroke(
                        button.rect,
                        5.,
                        Stroke::new(1.5_f32, ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                if button.clicked() {
                    self.tab = tab;
                }
            }
        });
        self.focus_tab = false;
    }
}

pub(super) fn settings_rect(video: Rect) -> Rect {
    let position = video.right_bottom() - egui::vec2(8., 8.);
    let width = (video.width() * 0.44)
        .clamp(272., 360.)
        .min((video.width() - 16.).max(0.));
    let height = (video.height() - 16.).clamp(0., 400.);
    Rect::from_min_max(position - egui::vec2(width, height), position)
}

impl Desk {
    pub(super) fn open_player_settings(&mut self, opener: egui::Id) {
        self.player_settings = Some(PlayerSettings {
            tab: if self.player.as_ref().is_some_and(|p| p.audio_only()) {
                Tab::Sound
            } else {
                Tab::Quality
            },
            opener,
            focus_tab: true,
            deblock_preview: None,
        });
    }

    pub(super) fn close_player_settings(&mut self) {
        if let Some(settings) = self.player_settings.take() {
            self.ctx
                .memory_mut(|memory| memory.request_focus(settings.opener));
            self.ctx.request_repaint();
        }
    }

    pub(super) fn player_settings_panel(&mut self, ui: &mut egui::Ui, bounds: Rect) {
        let Some(mut panel) = self.player_settings else {
            return;
        };
        ui.painter().rect(
            bounds,
            6.,
            PANEL,
            Stroke::new(1_f32, RIM),
            egui::StrokeKind::Inside,
        );
        let content = bounds.shrink2(egui::vec2(16., 12.));
        let mut ui = chat_child(ui, "player-settings", content, Layout::top_down(Align::Min));
        ui.set_clip_rect(content.intersect(ui.clip_rect()));
        let close = ui
            .allocate_ui_with_layout(
                egui::vec2(content.width(), 32.),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let close = icon_button(
                        ui,
                        Icon::Close,
                        crate::i18n::text("Закрыть настройки плеера (Esc)"),
                        true,
                        false,
                    );
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(crate::i18n::text("Настройки плеера"))
                                    .size(16.)
                                    .strong(),
                            )
                            .truncate(),
                        );
                    });
                    close.clicked()
                },
            )
            .inner;
        if close {
            self.close_player_settings();
            return;
        }

        panel.tabs(&mut ui);
        self.player_settings = Some(panel);
        ui.separator();

        // Reserve space for the scrollbar so it cannot cover the active option.
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        egui::ScrollArea::vertical()
            .max_height(ui.available_height().max(0.))
            .auto_shrink([false; 2])
            .show_with_keys(
                &mut ui,
                ("player-settings-tab", panel.tab as u8),
                ScrollKeys::Overlay,
                |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(2, 6))
                        .show(ui, |ui| match panel.tab {
                            Tab::Quality => self.quality_options(ui),
                            Tab::Sound => self.sound_options(ui),
                            Tab::Video => self.video_options(ui),
                        });
                },
            );
    }

    fn quality_options(&mut self, ui: &mut egui::Ui) {
        let player = self.player.clone().filter(|_| self.state.media_open);
        let mut group = None;
        if player.as_ref().is_some_and(|p| p.audio_only()) {
            ui.label(crate::i18n::text("Включён режим «Только аудио»."));
            if ui.button(crate::i18n::text("Настройки звука")).clicked() {
                if let Some(panel) = &mut self.player_settings {
                    panel.tab = Tab::Sound;
                    panel.focus_tab = true;
                }
                ui.ctx().request_repaint();
            }
        } else if self.state.qualities.iter().any(|q| !q.audio_only) {
            let proxies = crate::playback::ProxyQuality::ALL.map(|quality| {
                player
                    .as_ref()?
                    .proxy_choice(quality)
                    .map(|choice| (quality, choice))
            });
            let proxy_selected = proxies.iter().flatten().any(|(_, choice)| choice.selected);
            let automatic = !proxy_selected
                && (player.as_ref().is_some_and(|p| p.automatic_quality())
                    || self.state.quality == "auto");
            let label = self
                .state
                .qualities
                .iter()
                .find(|q| automatic && q.group != "auto" && q.group == self.state.quality)
                .map_or_else(
                    || crate::i18n::text("Авто").into(),
                    |q| crate::i18n::format("Авто · {0}", &[q.name.to_string()]),
                );
            if ui.radio(automatic, label).clicked() {
                group = Some("auto".to_owned());
            }
            for (quality, choice) in proxies.into_iter().flatten() {
                if ui.radio(choice.selected, quality.label()).clicked() && !choice.selected {
                    group = Some(quality.group().to_owned());
                }
                secondary(ui, choice.hint);
            }
            for quality in self
                .state
                .qualities
                .iter()
                .filter(|q| !q.audio_only && q.group != "auto")
            {
                let selected = !proxy_selected && !automatic && quality.group == self.state.quality;
                if ui.radio(selected, &quality.name).clicked() {
                    group = Some(quality.group.clone());
                }
            }
        } else if self.state.media_open {
            ui.label(RichText::new(crate::i18n::text("Качества пока недоступны.")).color(FAINT));
        } else {
            ui.label(
                RichText::new(crate::i18n::text("Откройте трансляцию или запись.")).color(FAINT),
            );
        }
        if let Some(group) = group {
            let result = self.select_player_quality(&group);
            self.report(result);
        }
        if let Some(player) =
            player.filter(|p| !p.audio_only() && matches!(self.state.source, Source::Live))
        {
            ui.add_space(5.);
            if ui.button(crate::i18n::text("Обновить список")).clicked() {
                player.refresh_qualities();
                self.status = "Обновление списка качеств…".into();
            }
        }
    }

    fn sound_options(&mut self, ui: &mut egui::Ui) {
        let player = self.player.clone().filter(|_| self.state.media_open);
        let mut audio_only = player.as_ref().is_some_and(|p| p.audio_only());
        if ui
            .add_enabled(
                player.is_some(),
                egui::Checkbox::new(&mut audio_only, crate::i18n::text("Только аудио")),
            )
            .changed()
        {
            if let Some(player) = player {
                let result = self
                    .window
                    .dock()
                    .and_then(|_| player.set_audio_only(audio_only));
                self.report(result);
            }
        }
        ui.label(
            RichText::new(crate::i18n::text(
                "Отключает видео для фонового прослушивания.",
            ))
            .size(13.)
            .color(FAINT),
        );
        ui.add_space(8.);
        let mut settings = self.prefs.hls.clone();
        if ui
            .checkbox(
                &mut settings.compressor,
                crate::i18n::text("Компрессор звука"),
            )
            .changed()
        {
            let result = self.apply_player_settings(settings);
            self.report(result);
        }
        ui.label(
            RichText::new(crate::i18n::text("Снижает громкость резких пиков."))
                .size(13.)
                .color(FAINT),
        );
    }

    fn video_options(&mut self, ui: &mut egui::Ui) {
        let mut settings = self.prefs.hls.clone();
        let audio_only = self.player.as_ref().is_some_and(|p| p.audio_only());
        ui.add_enabled_ui(!audio_only, |ui| {
            ui.label(RichText::new(crate::i18n::text("Изображение")).strong());
            // Use inline choices inside the player surface so the child HWND never covers them.
            for preset in crate::player::RenderQuality::ALL {
                ui.radio_value(&mut settings.render, preset, preset.label());
            }

            ui.separator();
            ui.label(RichText::new(crate::i18n::text("Апскейл GPU")).strong());
            use crate::player::UpscaleAlgorithm::{Fsr1, Standard};
            let mut method = if settings.nvidia_vsr {
                (true, Standard)
            } else {
                (false, settings.upscale_algorithm)
            };
            ui.radio_value(
                &mut method,
                (false, Standard),
                crate::i18n::text("Стандартный"),
            );
            ui.radio_value(&mut method, (false, Fsr1), "AMD FSR 1");
            ui.radio_value(
                &mut method,
                (true, Standard),
                "NVIDIA RTX Video Super Resolution",
            );
            (settings.nvidia_vsr, settings.upscale_algorithm) = method;
            ui.horizontal_wrapped(|ui| {
                for preset in crate::player::Upscale::ALL {
                    let label = if settings.nvidia_vsr && preset == crate::player::Upscale::Off {
                        crate::i18n::text("Авто (1080p)")
                    } else {
                        preset.label()
                    };
                    ui.selectable_value(&mut settings.upscale, preset, label);
                }
            });
            if settings.nvidia_vsr {
                if let Some(player) = &self.player {
                    let label = player.rtx_status().label();
                    if !label.is_empty() {
                        secondary(ui, label);
                    }
                }
            }

            ui.separator();
            ui.label(RichText::new(crate::i18n::text("Подавление блоков сжатия")).strong());
            let mut strength = self
                .player_settings
                .and_then(|panel| panel.deblock_preview)
                .unwrap_or(settings.deblock);
            let response = ui
                .add(
                    egui::Slider::new(&mut strength, 0..=100)
                        .step_by(10.)
                        .suffix("%"),
                )
                .on_hover_text(crate::i18n::text(
                    "Смягчает границы блоков сжатия. 0% отключает фильтр.",
                ));
            if let Some(panel) = &mut self.player_settings {
                if response.dragged() {
                    panel.deblock_preview = Some(strength);
                } else if response.changed() || response.drag_stopped() {
                    settings.deblock = strength;
                    panel.deblock_preview = None;
                }
            }

            let codecs: std::collections::BTreeSet<_> = self
                .state
                .qualities
                .iter()
                .map(|q| q.codec.as_str())
                .filter(|codec| !codec.is_empty())
                .collect();
            if !codecs.is_empty() {
                ui.separator();
                ui.label(RichText::new(crate::i18n::text("Кодек")).strong());
                let effective = settings
                    .codec
                    .as_deref()
                    .filter(|codec| codecs.contains(codec));
                if ui
                    .radio(effective.is_none(), crate::i18n::text("Авто"))
                    .clicked()
                {
                    settings.codec = None;
                }
                for codec in codecs {
                    let selected = settings.codec.as_deref() == Some(codec);
                    if ui.radio(selected, codec).clicked() {
                        settings.codec = Some(codec.to_owned());
                    }
                }
            }
        });
        if matches!(self.state.source, Source::Live) {
            ui.separator();
            ui.label(RichText::new(crate::i18n::text("Задержка эфира")).strong());
            ui.radio_value(
                &mut settings.low_latency,
                true,
                crate::i18n::text("Низкая задержка"),
            );
            ui.radio_value(
                &mut settings.low_latency,
                false,
                crate::i18n::text("Стабильное воспроизведение"),
            );
            ui.checkbox(
                &mut settings.catch_up_live,
                crate::i18n::text("Автоматически догонять эфир"),
            );
        }
        if settings != self.prefs.hls {
            let result = self.apply_player_settings(settings);
            self.report(result);
        }
        ui.separator();
        if ui
            .button(crate::i18n::text("Открыть папку клипов"))
            .clicked()
        {
            let folder = local_clips_folder();
            let result = std::fs::create_dir_all(&folder)
                .and_then(|_| {
                    std::process::Command::new("explorer.exe")
                        .arg(folder)
                        .spawn()
                })
                .map(|_| ())
                .context(crate::i18n::text("Не удалось открыть папку клипов"));
            self.report(result);
        }
    }

    fn select_player_quality(&mut self, group: &str) -> Result<()> {
        let player = self
            .player
            .as_ref()
            .context(crate::i18n::text("Плеер не открыт"))?;
        player.set_quality(group)?;
        let track = self.state.qualities.iter().find(|q| q.group == group);
        let saved = crate::preferences::SavedQuality {
            group: group.to_owned(),
            name: track.map_or_else(String::new, |q| q.name.clone()),
            height: track.map_or(0, |q| q.height),
        };
        match self.prefs.engine {
            Engine::Web => self.prefs.web_quality = Some(saved),
            Engine::Hls => {
                self.prefs.hls_quality = (group != "auto").then_some(saved);
                let previous = self.prefs.hls.codec.as_deref();
                let codec = track.map(|q| q.codec.as_str()).filter(|c| !c.is_empty());
                if previous.is_some() && codec.is_some() && previous != codec {
                    let mut settings = self.prefs.hls.clone();
                    settings.codec = codec.map(str::to_owned);
                    return self.apply_player_settings(settings);
                }
            }
        }
        self.prefs.save()
    }

    fn apply_player_settings(&mut self, settings: crate::preferences::HlsSettings) -> Result<()> {
        if let Some(player) = &self.player {
            player.apply_hls_settings(&settings)?;
        }
        self.prefs.hls = settings;
        self.prefs.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_tabs_keep_all_three_buttons_inside_the_panel() {
        for width in [192., 240., 328.] {
            let ctx = egui::Context::default();
            style(&ctx);
            let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600., 450.));
            let panel = Rect::from_min_size(egui::pos2(25., 25.), egui::vec2(width, 200.));
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut ui =
                            chat_child(ui, "test-settings", panel, Layout::top_down(Align::Min));
                        PlayerSettings {
                            tab: Tab::Quality,
                            opener: egui::Id::NULL,
                            focus_tab: false,
                            deblock_preview: None,
                        }
                        .tabs(&mut ui);
                    });
                },
            );
            let buttons: Vec<_> = output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Rect(rect)
                        if rect.fill == RAIL || rect.fill == Color32::from_rgb(70, 43, 102) =>
                    {
                        Some(rect.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(buttons.len(), 3);
            assert!(buttons.iter().all(|rect| panel.contains_rect(*rect)));
            if width == 192. {
                assert!(buttons[2].top() > buttons[0].top());
            }
        }
    }

    #[test]
    fn settings_overlay_fits_inside_the_video_at_compact_and_wide_sizes() {
        for width in [240., 405., 620., 860., 1180.] {
            let video = Rect::from_min_size(egui::pos2(64., 50.), egui::vec2(width, 460.));
            let settings = settings_rect(video);
            assert!(video.contains_rect(settings));
            assert_eq!(settings.right(), video.right() - 8.);
            assert_eq!(settings.bottom(), video.bottom() - 8.);
            assert_eq!(settings.height(), 400.);
            assert!(settings.width() >= 224. && settings.width() <= 360.);
        }
    }
}
