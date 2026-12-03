use super::*;

const EDGE: f32 = 16.;
const HEADER: f32 = 36.;
const CONTROLS: f32 = 38.;
const BORDER: f32 = 2.;

pub(super) enum Action {
    Return,
    TogglePause,
    Close,
}

pub(super) struct MiniPlayer {
    pub bounds: Rect,
    pub video: Option<Rect>,
    pub action: Option<Action>,
}

impl MiniPlayer {
    fn layout(workspace: Rect, engine: Engine, audio_only: bool) -> Self {
        let space = workspace.shrink(EDGE);
        let max_width = (space.width() - BORDER * 2.).max(0.);
        let max_height = (space.height() - HEADER - CONTROLS).max(0.);
        let width = max_width.min(match engine {
            Engine::Web => 416.,
            Engine::Hls => 352.,
        });
        let height = max_height.min(match engine {
            Engine::Web => 304.,
            Engine::Hls => width * 9. / 16.,
        });
        // Twitch requires the interactive embed to be at least 400 × 300 CSS pixels.
        let show_video = !audio_only
            && match engine {
                Engine::Web => width >= 402. && height >= 302.,
                Engine::Hls => width >= 176. && height >= 99.,
            };
        let height = if show_video { height } else { 0. };
        let bounds = Rect::from_min_size(
            space.right_bottom() - egui::vec2(width + BORDER * 2., HEADER + height + CONTROLS),
            egui::vec2(width + BORDER * 2., HEADER + height + CONTROLS),
        );
        Self {
            bounds,
            video: show_video.then(|| {
                Rect::from_min_size(
                    bounds.min + egui::vec2(BORDER, HEADER),
                    egui::vec2(width, height),
                )
            }),
            action: None,
        }
    }

    fn show(&mut self, ctx: &egui::Context, workspace: Rect, channel: &str, paused: bool) {
        let id = egui::Id::new("stream-mini-player");
        let offset_id = id.with("offset");
        let grip_id = id.with("grip-offset");
        let offset = ctx
            .data(|data| data.get_temp::<Vec2>(offset_id))
            .unwrap_or_default();
        let bottom_right = self.bounds.min;
        let top_left = workspace.shrink(EDGE).min.min(bottom_right);
        let origin = (bottom_right + offset).clamp(top_left, bottom_right);
        egui::Area::new(id)
            .order(egui::Order::Middle)
            .fixed_pos(origin)
            .default_size(self.bounds.size())
            .constrain_to(workspace.shrink(EDGE))
            .movable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                let (card, _) = ui.allocate_exact_size(self.bounds.size(), Sense::hover());
                self.video = self
                    .video
                    .map(|video| video.translate(card.min - self.bounds.min));
                self.bounds = card;
                ui.painter().rect_filled(card, 6., PANEL);
                ui.painter().rect_stroke(
                    card,
                    6.,
                    Stroke::new(1_f32, RIM),
                    egui::StrokeKind::Inside,
                );
                if let Some(video) = self.video {
                    ui.painter().rect_filled(video, 0., Color32::BLACK);
                }

                let header = Rect::from_min_size(card.min, egui::vec2(card.width(), HEADER));
                let mut top = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(header.shrink2(egui::vec2(6., 0.)))
                        .layout(Layout::right_to_left(Align::Center)),
                );
                if icon_button(
                    &mut top,
                    Icon::Close,
                    crate::i18n::text("Закрыть мини-плеер"),
                    true,
                    false,
                )
                .clicked()
                {
                    self.action = Some(Action::Close);
                }
                let title = crate::i18n::format("Просмотр {0}", &[channel.to_string()]);
                top.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                });
                let grip =
                    Rect::from_min_max(header.min, header.right_bottom() - egui::vec2(40., 0.));
                let drag = ui
                    .interact(grip, id.with("drag"), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::Grab)
                    .on_hover_text(crate::i18n::text("Перетащите мини-плеер за заголовок"));
                if drag.drag_started() {
                    if let Some(press) = ctx.input(|input| input.pointer.press_origin()) {
                        ctx.data_mut(|data| data.insert_temp(grip_id, card.min - press));
                    }
                }
                if drag.dragged() || drag.drag_stopped() {
                    let grip_offset = ctx.data(|data| data.get_temp::<Vec2>(grip_id));
                    let pointer = ctx.input(|input| input.pointer.latest_pos());
                    if let Some((pointer, grip_offset)) = pointer.zip(grip_offset) {
                        let next = (pointer + grip_offset).clamp(top_left, bottom_right);
                        if drag.drag_stopped() {
                            ctx.data_mut(|data| {
                                data.remove::<Vec2>(grip_id);
                                data.insert_temp(offset_id, next - bottom_right);
                            });
                            ctx.request_repaint();
                        } else {
                            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                            // Keep the child HWND stationary until drop so Windows does not
                            // move its video between frames of the independently drawn UI.
                            let preview = Rect::from_min_size(next, card.size());
                            let painter = ctx.layer_painter(egui::LayerId::new(
                                egui::Order::Foreground,
                                id.with("drag-preview"),
                            ));
                            painter.rect_stroke(
                                preview,
                                6.,
                                Stroke::new(2_f32, ACCENT),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                }

                let mut controls = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_center_size(
                            egui::pos2(card.center().x, card.bottom() - CONTROLS / 2.),
                            egui::vec2(72., CONTROLS),
                        ))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                if icon_button(
                    &mut controls,
                    Icon::ReturnToPlayer,
                    crate::i18n::text("Вернуться к трансляции"),
                    true,
                    false,
                )
                .clicked()
                {
                    self.action = Some(Action::Return);
                }
                let (icon, label) = if paused {
                    (Icon::Play, crate::i18n::text("Продолжить"))
                } else {
                    (Icon::Pause, crate::i18n::text("Пауза"))
                };
                if icon_button(&mut controls, icon, label, true, false).clicked() {
                    self.action = Some(Action::TogglePause);
                }
            });
    }
}

impl Desk {
    pub(super) fn draw_mini_player(
        &self,
        ctx: &egui::Context,
        workspace: Rect,
    ) -> Option<MiniPlayer> {
        let player = self.player.as_ref()?;
        if self.page == Page::Watch
            || !self.state.media_open
            || self.window.is_detached()
            || self.browse.after_login.is_some()
            || self.fullscreen
        {
            return None;
        }
        let channel = self
            .state
            .channel
            .as_ref()
            .filter(|ch| ch.login.eq_ignore_ascii_case(&self.channel_login))
            .map_or(self.channel_login.as_str(), |ch| {
                channel_display_name(ctx, &ch.name, &ch.login)
            });
        let mut mini = MiniPlayer::layout(workspace, self.prefs.engine, player.audio_only());
        mini.show(ctx, workspace, channel, self.state.paused);
        Some(mini)
    }

    pub(super) fn handle_mini_player(&mut self, action: Action) {
        match action {
            Action::Return => {
                self.browse.popup = false;
                self.watch_scroll_to_top = true;
                self.page = Page::Watch;
            }
            Action::TogglePause => {
                let result = self.toggle_pause();
                self.report(result);
            }
            Action::Close => {
                self.stop_media();
                self.status = "Остановлено".into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_mini_player_keeps_the_twitch_embed_above_its_minimum_size() {
        let content = Rect::from_min_max(egui::pos2(260., 52.), egui::pos2(860., 570.));
        let mini = MiniPlayer::layout(content, Engine::Web, false);
        assert!(content.contains_rect(mini.bounds));
        let video = mini.video.unwrap();
        assert!(video.width() >= 400. && video.height() >= 300.);
        assert_eq!(video.top(), mini.bounds.top() + HEADER);
        assert_eq!(video.bottom(), mini.bounds.bottom() - CONTROLS);
    }

    #[test]
    fn narrow_windows_and_audio_only_offer_controls_without_a_web_video_surface() {
        let narrow = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320., 450.));
        assert!(MiniPlayer::layout(narrow, Engine::Web, false)
            .video
            .is_none());
        assert!(MiniPlayer::layout(narrow, Engine::Hls, false)
            .video
            .is_some());
        assert!(MiniPlayer::layout(narrow, Engine::Hls, true)
            .video
            .is_none());
    }

    #[test]
    fn mini_player_can_be_controlled_and_moved_above_the_browsing_page() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(860., 570.));
        let bounds = MiniPlayer::layout(screen, Engine::Web, false).bounds;
        let frame = |events| {
            let mut mini = MiniPlayer::layout(screen, Engine::Web, false);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.allocate_rect(screen, Sense::click());
                    });
                    mini.show(ctx, screen, "Alesana69", false);
                },
            );
            mini
        };
        frame(vec![]);
        frame(vec![]);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |pos| {
            frame(vec![egui::Event::PointerMoved(pos)]);
            frame(vec![button(pos, true)]);
            frame(vec![button(pos, false)]).action
        };
        let y = bounds.bottom() - CONTROLS / 2.;
        assert!(matches!(
            click(egui::pos2(bounds.center().x - 20., y)),
            Some(Action::Return)
        ));
        assert!(matches!(
            click(egui::pos2(bounds.center().x + 20., y)),
            Some(Action::TogglePause)
        ));
        assert!(matches!(
            click(egui::pos2(bounds.right() - 22., bounds.top() + HEADER / 2.)),
            Some(Action::Close)
        ));
        let title = bounds.left_top() + egui::vec2(50., HEADER / 2.);
        let outside = egui::pos2(10., 10.);
        frame(vec![egui::Event::PointerMoved(title)]);
        frame(vec![button(title, true)]);
        let video = frame(vec![]).video;
        for pos in [title - egui::vec2(35., 30.), outside] {
            let dragging = frame(vec![egui::Event::PointerMoved(pos)]);
            assert_eq!(dragging.bounds, bounds);
            assert_eq!(dragging.video, video);
        }
        frame(vec![button(outside, false)]);
        let moved = frame(vec![]);
        assert_eq!(moved.bounds.min, screen.shrink(EDGE).min);
        assert_eq!(frame(vec![]).bounds, moved.bounds);
        assert_eq!(moved.video.unwrap().top(), moved.bounds.top() + HEADER);
        assert!(matches!(
            click(moved.bounds.center_bottom() - egui::vec2(20., CONTROLS / 2.)),
            Some(Action::Return)
        ));
    }
}
