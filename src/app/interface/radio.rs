use super::{watch_details::single_line_label, *};

impl Desk {
    pub(super) fn radio_cover(&mut self, ui: &egui::Ui, rect: Rect, replaying: bool) {
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let mut background = egui::Mesh::default();
        let top = Color32::from_rgb(39, 27, 60);
        let bottom = Color32::from_rgb(15, 13, 23);
        background.colored_vertex(rect.left_top(), top);
        background.colored_vertex(rect.right_top(), top);
        background.colored_vertex(rect.right_bottom(), bottom);
        background.colored_vertex(rect.left_bottom(), bottom);
        background.add_triangle(0, 1, 2);
        background.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(background));
        if !ui.is_rect_visible(rect) || rect.width() < 80. || rect.height() < 48. {
            return;
        }

        let channel = self
            .state
            .channel
            .as_ref()
            .filter(|ch| ch.login.eq_ignore_ascii_case(&self.channel_login));
        let name = channel.map_or(self.channel_login.as_str(), |ch| {
            channel_display_name(ui.ctx(), &ch.name, &ch.login)
        });
        let max_width = (rect.width() - 24.).min(640.);
        let channel_name = single_line_label(ui, name, 25., max_width, TEXT);
        let title = self
            .state
            .vod
            .as_ref()
            .map(|vod| vod.title.as_str())
            .or_else(|| channel.map(|ch| ch.title.as_str()))
            .filter(|title| rect.height() >= 160. && !title.trim().is_empty())
            .map(|title| single_line_label(ui, title, 15., max_width, FAINT));
        let live = self.state.playing && matches!(self.state.source, Source::Live) && !replaying;
        let (status, icon, color) = if self.state.paused {
            ("Пауза", Icon::Pause, FAINT)
        } else if live {
            ("В эфире", Icon::Live, ACCENT)
        } else if self.state.playing {
            ("Воспроизведение", Icon::Volume, ACCENT)
        } else {
            ("Только аудио", Icon::Volume, FAINT)
        };
        let status = single_line_label(ui, crate::i18n::text(status), 14., max_width - 22., color);
        let text_height = channel_name.size().y
            + title.as_ref().map_or(0., |title| title.size().y + 5.)
            + status.size().y.max(16.)
            + 8.;
        let diameter = (rect.height() * 0.29)
            .min(124.)
            .min(rect.width() * 0.5)
            .min((rect.height() - text_height - 40.).max(0.));
        let avatar_height = if diameter >= 30. { diameter + 18. } else { 0. };
        let x = rect.center().x;
        let mut y = rect.center().y - (avatar_height + text_height) / 2.;
        if avatar_height > 0. {
            let radius = diameter / 2.;
            let center = egui::pos2(x, y + radius);
            let avatar = Rect::from_center_size(center, Vec2::splat(diameter));
            for (gap, shade) in [(5., 107), (11., 70)] {
                painter.circle_stroke(
                    center,
                    radius + gap,
                    Stroke::new(1_f32, Color32::from_rgb(shade, 57, 112)),
                );
            }
            if !self.art.cover_rounded(
                ui,
                channel.map_or("", |ch| ch.avatar_url.as_str()),
                avatar,
                radius.round() as u8,
            ) {
                painter.circle_filled(center, radius, Color32::from_rgb(79, 47, 123));
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    name.chars().next().unwrap_or('T').to_ascii_uppercase(),
                    FontId::proportional(diameter * 0.43),
                    TEXT,
                );
            }
            y += avatar_height;
        }
        let name_size = channel_name.size();
        painter.galley(egui::pos2(x - name_size.x / 2., y), channel_name, TEXT);
        y += name_size.y;
        if let Some(title) = title {
            y += 5.;
            let size = title.size();
            painter.galley(egui::pos2(x - size.x / 2., y), title, FAINT);
            y += size.y;
        }
        let size = status.size();
        let left = x - (size.x + 22.) / 2.;
        y += 8.;
        let icon_rect =
            Rect::from_center_size(egui::pos2(left + 8., y + size.y / 2.), Vec2::splat(16.));
        icon.paint(&painter, icon_rect, color);
        painter.galley(egui::pos2(left + 22., y), status, color);
    }
}
