use super::*;
use crate::services::{web_url, InfoPanel, ProfileLink};
use crate::telegram::TelegramChannel;
use pulldown_cmark::{Event as Markdown, Parser, Tag, TagEnd};
use unicode_normalization::UnicodeNormalization;
use url::Url;

const DESCRIPTION_LINK: Color32 = Color32::from_rgb(116, 177, 255);
const PANEL_WIDTH: f32 = 320.;
const PANEL_GAP: f32 = 20.;

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Text(String),
    Link(String, Url),
    Break,
}

fn push_text(parts: &mut Vec<Part>, text: &str) {
    if !text.is_empty() {
        match parts.last_mut() {
            Some(Part::Text(previous)) => previous.push_str(text),
            _ => parts.push(Part::Text(text.to_owned())),
        }
    }
}

fn text_parts(parts: &mut Vec<Part>, text: &str) {
    for (line, text) in text.split('\n').enumerate() {
        if line > 0 {
            parts.push(Part::Break);
        }
        for word in text.split_inclusive(char::is_whitespace) {
            let start = word.trim_start_matches(['(', '[', '«', '"', '\'']);
            let address = start.trim_end_matches(|ch: char| {
                ch.is_whitespace()
                    || matches!(
                        ch,
                        ',' | '.' | '!' | '?' | ';' | ')' | ']' | '»' | '"' | '\''
                    )
            });
            if let Some(url) = web_url(address) {
                push_text(parts, &word[..word.len() - start.len()]);
                parts.push(Part::Link(address.to_owned(), url));
                push_text(parts, &start[address.len()..]);
            } else {
                push_text(parts, word);
            }
        }
    }
}

fn markdown_parts(markdown: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut link = None;
    for event in Parser::new(markdown) {
        match event {
            Markdown::Start(Tag::Link { dest_url, .. }) => {
                link = Some((web_url(&dest_url), String::new()));
            }
            Markdown::End(TagEnd::Link) => {
                if let Some((url, label)) = link.take() {
                    if let Some(url) = url.filter(|_| !label.is_empty()) {
                        parts.push(Part::Link(label, url));
                    } else {
                        push_text(&mut parts, &label);
                    }
                }
            }
            Markdown::Text(value) | Markdown::Code(value) => {
                if let Some((_, label)) = &mut link {
                    label.push_str(&value);
                } else {
                    text_parts(&mut parts, &value);
                }
            }
            Markdown::SoftBreak | Markdown::HardBreak if link.is_some() => {
                if let Some((_, label)) = &mut link {
                    label.push(' ');
                }
            }
            Markdown::Start(Tag::Item) => push_text(&mut parts, "• "),
            Markdown::End(TagEnd::Paragraph) => {
                parts.push(Part::Break);
                parts.push(Part::Break);
            }
            Markdown::InlineHtml(tag) if matches!(tag.as_ref(), "<br>" | "<br/>" | "<br />") => {
                parts.push(Part::Break);
            }
            Markdown::SoftBreak
            | Markdown::HardBreak
            | Markdown::Rule
            | Markdown::End(TagEnd::Heading(_) | TagEnd::Item) => {
                if !matches!(parts.last(), None | Some(Part::Break)) {
                    parts.push(Part::Break);
                }
            }
            _ => {}
        }
    }
    while matches!(parts.last(), Some(Part::Break)) {
        parts.pop();
    }
    parts
}

fn telegram_sources(
    social: &[ProfileLink],
    bio: &str,
    panels: Option<&crate::services::ChannelPanels>,
) -> Vec<TelegramChannel> {
    fn links_in(text: &str) -> impl Iterator<Item = Url> {
        markdown_parts(text)
            .into_iter()
            .filter_map(|part| match part {
                Part::Link(_, url) => Some(url),
                _ => None,
            })
    }
    let mut sources = Vec::new();
    let mut add = |url: &Url| {
        if let Some(channel) = TelegramChannel::from_link(url) {
            if !sources.contains(&channel) {
                sources.push(channel);
            }
        }
    };
    for link in social {
        add(&link.url);
    }
    let description = panels.and_then(|p| p.description.as_deref()).unwrap_or("");
    for url in links_in(bio) {
        add(&url);
    }
    if description != bio {
        for url in links_in(description) {
            add(&url);
        }
    }
    if let Some(panels) = panels {
        for card in &panels.cards {
            if let Some(url) = &card.link {
                add(url);
            }
            for url in links_in(&card.description) {
                add(&url);
            }
        }
    }
    sources
}

#[cfg(test)]
#[test]
fn telegram_sources_include_social_bio_and_panel_links_once_in_order() {
    let social = [ProfileLink {
        label: "News".into(),
        service: "other".into(),
        url: web_url("https://t.me/NewsRoom").unwrap(),
    }];
    let panels = crate::services::ChannelPanels {
        description: Some("t.me/CommunityChat".into()),
        cards: vec![InfoPanel {
            title: String::new(),
            description: "[Чат](t.me/communitychat) и [Новости](https://telegram.me/newsroom/8). Другой канал: t.me/extra_feed".into(),
            link: web_url("https://t.me/from_banner"),
            image: None,
            alt: String::new(),
        }],
        goals: vec![],
        extensions: vec![],
        extension_count: 0,
    };
    let sources = telegram_sources(&social, "Блог (t.me/MyBlog).", Some(&panels));
    assert_eq!(
        sources
            .iter()
            .map(TelegramChannel::username)
            .collect::<Vec<_>>(),
        [
            "newsroom",
            "myblog",
            "communitychat",
            "from_banner",
            "extra_feed"
        ]
    );
    assert!(telegram_sources(&[], "[Telegram](https://example.org)", None).is_empty());
}

impl Desk {
    pub(in crate::app) fn update_telegram_sources(&mut self) {
        let sources = telegram_sources(
            &self.channel_media.social_links,
            self.state
                .channel
                .as_ref()
                .map_or("", |ch| ch.description.as_str()),
            self.channel_media
                .panels
                .as_ref()
                .and_then(|r| r.as_ref().ok()),
        );
        self.channel_media.telegram.set_sources(sources);
    }
}

fn readable(text: &str, has_glyph: impl Fn(char) -> bool) -> String {
    let mut label = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\u{2800}' && !has_glyph(ch) {
            label.push('\u{a0}');
        } else if matches!(ch as u32, 0x2100..=0x214F | 0x1D400..=0x1D7FF) && !has_glyph(ch) {
            label.extend(ch.nfkc());
        } else {
            label.push(ch);
        }
    }
    label
}

fn readable_label(ui: &egui::Ui, text: &str) -> String {
    let font = FontId::proportional(15.);
    ui.fonts(|fonts| readable(text, |ch| fonts.has_glyph(&font, ch)))
}

fn heart_color(ch: char) -> Color32 {
    match ch {
        '💜' => Color32::from_rgb(169, 86, 255),
        '❤' | '♥' => Color32::from_rgb(255, 92, 121),
        '🧡' => Color32::from_rgb(255, 158, 75),
        '💛' => Color32::from_rgb(255, 214, 84),
        '💚' => Color32::from_rgb(92, 212, 133),
        '💙' => Color32::from_rgb(90, 156, 255),
        '🩷' => Color32::from_rgb(255, 124, 187),
        _ => TEXT,
    }
}

fn description_text(text: &str, size: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let font = FontId::proportional(size);
    let mut color = TEXT;
    let mut start = 0;
    for (i, ch) in text.char_indices() {
        let next = heart_color(ch);
        if color != next {
            if start != i {
                job.append(
                    &text[start..i],
                    0.,
                    egui::TextFormat::simple(font.clone(), color),
                );
            }
            color = next;
            start = i;
        }
    }
    job.append(&text[start..], 0., egui::TextFormat::simple(font, color));
    job
}

fn description_link(ui: &mut egui::Ui, label: &str, url: &Url, size: f32) {
    ui.scope(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.visuals_mut().hyperlink_color = DESCRIPTION_LINK;
        ui.hyperlink_to(
            RichText::new(readable_label(ui, label))
                .size(size)
                .color(DESCRIPTION_LINK)
                .underline(),
            url.as_str(),
        );
    });
}

fn render_parts(ui: &mut egui::Ui, parts: &[Part], size: f32) {
    for line in parts.split(|part| matches!(part, Part::Break)) {
        if line.is_empty() {
            ui.add_space(6.);
            continue;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            for part in line {
                match part {
                    Part::Text(text) => {
                        ui.add(
                            egui::Label::new(description_text(&readable_label(ui, text), size))
                                .wrap(),
                        );
                    }
                    Part::Link(label, url) => {
                        description_link(ui, label, url, size);
                    }
                    Part::Break => (),
                }
            }
        });
    }
}

fn panel_card(ui: &mut egui::Ui, art: &mut Artwork, panel: &InfoPanel, text: &[Part]) {
    ui.spacing_mut().interact_size.y = 18.;
    ui.spacing_mut().item_spacing.y = 1.;
    if !panel.title.trim().is_empty() {
        ui.add(
            egui::Label::new(
                RichText::new(readable_label(ui, &panel.title))
                    .size(16.)
                    .strong(),
            )
            .wrap(),
        );
    }
    if let Some(image) = &panel.image {
        let width = ui.available_width();
        let sense = if panel.link.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let size = art
            .size_within_width(image.as_str(), width)
            .unwrap_or_else(|| egui::vec2(width, width));
        let (rect, response) = ui.allocate_exact_size(size, sense);
        if ui.is_rect_visible(rect) {
            ui.painter().rect_filled(rect, 6., WELL);
            if !art.paint_in(ui, image.as_str(), rect) {
                let caption = if !panel.alt.is_empty() {
                    panel.alt.as_str()
                } else {
                    panel
                        .link
                        .as_ref()
                        .and_then(Url::host_str)
                        .unwrap_or(crate::i18n::text("Изображение панели"))
                };
                ui.painter().with_clip_rect(rect.shrink(6.)).text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    caption,
                    FontId::proportional(13.),
                    FAINT,
                );
            }
        }
        if let Some(url) = &panel.link {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Link,
                    true,
                    url.host_str().unwrap_or(url.as_str()),
                )
            });
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(url.as_str())
                .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url.as_str()));
            }
        } else if !panel.alt.is_empty() {
            response.on_hover_text(&panel.alt);
        }
    } else if let Some(url) = &panel.link {
        description_link(ui, url.host_str().unwrap_or(url.as_str()), url, 13.);
    }
    if !text.is_empty() {
        render_parts(ui, text, 13.);
    }
}

fn bio_content(ui: &mut egui::Ui, followers: Option<u64>, bio: &[Part]) {
    if let Some(count) = followers {
        ui.label(
            RichText::new(crate::i18n::format(
                "{0} фолловеров",
                &[super::channel_page::number(count)],
            ))
            .strong(),
        );
    }
    if !bio.is_empty() {
        render_parts(ui, bio, 15.);
    }
}

fn social_icon(link: &ProfileLink) -> Icon {
    let host = link
        .url
        .host_str()
        .unwrap_or_default()
        .trim_start_matches("www.");
    match (link.service.as_str(), host) {
        ("telegram", _) | (_, "t.me" | "telegram.me" | "telegram.dog") => Icon::Telegram,
        ("discord", _) | (_, "discord.gg" | "discord.com") => Icon::Discord,
        ("donationalerts" | "donation_alerts", _)
        | (_, "donationalerts.com" | "donationalerts.ru") => Icon::Donation,
        ("youtube", _) | (_, "youtube.com" | "youtu.be") => Icon::YouTube,
        ("instagram", _) | (_, "instagram.com") => Icon::Instagram,
        ("tiktok", _) | (_, "tiktok.com" | "vm.tiktok.com") => Icon::TikTok,
        ("twitter" | "x", _) | (_, "x.com" | "twitter.com") => Icon::X,
        _ => Icon::Link,
    }
}

fn link_list(ui: &mut egui::Ui, links: &[ProfileLink]) {
    for link in links {
        ui.horizontal(|ui| {
            let (icon, _) = ui.allocate_exact_size(Vec2::splat(18.), Sense::hover());
            social_icon(link).paint(ui.painter(), icon, FAINT);
            let label = RichText::new(readable_label(ui, &link.label)).color(TEXT);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.hyperlink_to(label, link.url.as_str());
        });
    }
}

fn channel_summary(ui: &mut egui::Ui, followers: Option<u64>, bio: &[Part], links: &[ProfileLink]) {
    if followers.is_none() && bio.is_empty() && links.is_empty() {
        return;
    }
    inset(PANEL, 14).corner_radius(8).show(ui, |ui| {
        let width = ui.available_width();
        ui.set_min_width(width);
        if width >= 620. && !links.is_empty() {
            ui.horizontal_top(|ui| {
                let gap = 20.;
                let link_width = (width * 0.27).clamp(188., 300.);
                let bio_width = width - gap - link_width;
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    egui::vec2(bio_width, 0.),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(bio_width);
                        bio_content(ui, followers, bio);
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(link_width, 0.),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(link_width);
                        link_list(ui, links);
                    },
                );
            });
        } else {
            bio_content(ui, followers, bio);
            if !links.is_empty() {
                ui.add_space(3.);
                link_list(ui, links);
            }
        }
    });
}

fn channel_panels(ui: &mut egui::Ui, art: &mut Artwork, panels: &[InfoPanel]) {
    panel_grid(ui, panels.len(), |column, index| {
        let panel = &panels[index];
        panel_card(column, art, panel, &markdown_parts(&panel.description));
    });
}

fn panel_grid(ui: &mut egui::Ui, count: usize, mut draw: impl FnMut(&mut egui::Ui, usize)) {
    if count == 0 {
        return;
    }
    let bounds = ui.available_rect_before_wrap();
    let available = bounds.width().max(0.);
    let columns = (((available + PANEL_GAP) / (PANEL_WIDTH + PANEL_GAP)) as usize).clamp(1, count);
    let column_width = available.min(PANEL_WIDTH);
    let width = columns as f32 * column_width + (columns - 1) as f32 * PANEL_GAP;
    let left = bounds.left() + (bounds.width() - width).max(0.) / 2.;
    let mut bottoms = vec![bounds.top(); columns];
    for panel in 0..count {
        let (index, top) = bottoms
            .iter_mut()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .expect("at least one panel column");
        let x = left + index as f32 * (column_width + PANEL_GAP);
        let mut column = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    egui::pos2(x, *top),
                    egui::pos2(x + column_width, bounds.bottom().max(*top)),
                ))
                .layout(Layout::top_down(Align::Min)),
        );
        column.set_width(column_width);
        draw(&mut column, panel);
        *top = column.min_rect().bottom() + PANEL_GAP;
    }
    let bottom = bottoms.into_iter().fold(bounds.top(), f32::max);
    ui.allocate_space(egui::vec2(available, bottom - bounds.top() - PANEL_GAP));
}

fn extensions(ui: &mut egui::Ui, login: &str, panels: &crate::services::ChannelPanels) {
    let count = panels.extension_count.max(panels.extensions.len());
    if count == 0 {
        return;
    }
    ui.add_space(10.);
    ui.label(
        RichText::new(crate::i18n::text("Расширения канала"))
            .size(17.)
            .strong(),
    );
    ui.horizontal_wrapped(|ui| {
        for index in 0..count {
            inset(PANEL, 10).corner_radius(8).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.), Sense::hover());
                    Icon::Extension.paint(ui.painter(), rect, ACCENT);
                    if let Some(name) = panels.extensions.get(index) {
                        ui.label(RichText::new(name).strong());
                    } else {
                        ui.label(crate::i18n::format(
                            "Расширение {0}",
                            &[(index + 1).to_string()],
                        ));
                    }
                });
            });
        }
    });
    if let Ok(page) = TwitchPage::channel(login) {
        ui.hyperlink_to(
            crate::i18n::text("Открыть интерактивные расширения на Twitch ↗"),
            format!("{}/about", page.as_str()),
        );
    }
}

impl Desk {
    pub(super) fn channel_about(&mut self, ui: &mut egui::Ui, channel: Option<&Channel>) {
        add_system_fallback(ui.ctx(), "seguisym.ttf");
        // A vertical scroll area can retain the wider content width of an earlier frame.
        let width = ui
            .available_rect_before_wrap()
            .intersect(ui.clip_rect())
            .width();
        ui.set_width(width.max(0.));
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let name = channel.map_or(self.channel_login.as_str(), |channel| {
            channel_display_name(ui.ctx(), &channel.name, &channel.login)
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(crate::i18n::format("Информация: {0}", &[name.to_owned()]))
                    .size(19.)
                    .strong(),
            );
            if let Some(channel) = channel {
                broadcaster_badge(ui, channel);
            }
        });
        let profile_description = channel.map_or("", |channel| channel.description.as_str());
        let description = if crate::OFFICIAL_ONLY {
            self.channel_media
                .panels
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .and_then(|panels| panels.description.as_deref())
                .unwrap_or(profile_description)
        } else {
            profile_description
        };
        let mut bio = Vec::new();
        text_parts(&mut bio, description.trim());
        let goals = self
            .channel_media
            .panels
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map_or(&[][..], |panels| panels.goals.as_slice());
        let summary = |ui: &mut egui::Ui| {
            channel_summary(
                ui,
                self.channel_media.followers,
                &bio,
                &self.channel_media.social_links,
            );
        };
        let goal_cards = |ui: &mut egui::Ui| {
            if goals.is_empty() {
                return;
            }
            ui.label(
                RichText::new(crate::i18n::format("Цели {0}", &[name.to_owned()]))
                    .size(16.)
                    .strong(),
            );
            inset(RAIL, 12).corner_radius(10).show(ui, |ui| {
                for goal in goals {
                    ui.add(egui::Label::new(RichText::new(goal).strong()).wrap());
                }
                if let Ok(page) = TwitchPage::channel(&self.channel_login) {
                    ui.hyperlink_to(
                        crate::i18n::text("Канал на Twitch ↗"),
                        format!("{}/about", page.as_str()),
                    );
                }
            });
        };
        let width = ui.available_width();
        if !goals.is_empty() && width >= 790. {
            ui.horizontal_top(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let bio_width = (width - gap) * 0.68;
                ui.allocate_ui_with_layout(
                    egui::vec2(bio_width, 0.),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(bio_width);
                        summary(ui);
                    },
                );
                let goal_width = width - bio_width - gap;
                ui.allocate_ui_with_layout(
                    egui::vec2(goal_width, 0.),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(goal_width);
                        goal_cards(ui);
                    },
                );
            });
        } else {
            summary(ui);
            goal_cards(ui);
        }
        match &self.channel_media.panels {
            Some(Ok(panels)) => {
                if !panels.cards.is_empty() {
                    ui.add_space(12.);
                    channel_panels(ui, &mut self.art, &panels.cards);
                } else if panels.extension_count == 0 && bio.is_empty() {
                    secondary(ui, crate::i18n::text("Описание канала не заполнено"));
                }
                extensions(ui, &self.channel_login, panels);
            }
            Some(Err(error)) => {
                let retry = ui
                    .horizontal_wrapped(|ui| {
                        ui.label(crate::i18n::text("Панели канала не загрузились"))
                            .on_hover_text(error);
                        ui.link(crate::i18n::text("Повторить")).clicked()
                    })
                    .inner;
                if retry {
                    self.load_channel_panels();
                }
            }
            None if self.channel_media.panels_loading => {
                ui.spinner();
            }
            _ => (),
        }
    }
}

#[cfg(test)]
#[test]
fn panel_grid_centers_fixed_width_columns_and_measures_the_tallest_stack() {
    for (width, heights, expected_x, expected_y, card_width, expected_height) in [
        (
            1000.,
            vec![86., 546., 140.],
            vec![0., 340., 680.],
            vec![0.; 3],
            320.,
            546.,
        ),
        (
            1280.,
            vec![86., 546., 140.],
            vec![140., 480., 820.],
            vec![0.; 3],
            320.,
            546.,
        ),
        (
            800.,
            vec![100., 60., 80.],
            vec![70., 410., 410.],
            vec![0., 0., 80.],
            320.,
            160.,
        ),
        (
            300.,
            vec![60., 80.],
            vec![0., 0.],
            vec![0., 80.],
            300.,
            160.,
        ),
    ] {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 800.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let origin = ui.next_widget_position();
                        panel_grid(ui, heights.len(), |column, i| {
                            assert_eq!(column.available_width(), card_width);
                            let (card, _) = column.allocate_exact_size(
                                egui::vec2(card_width, heights[i]),
                                Sense::hover(),
                            );
                            assert_eq!(card.min - origin, egui::vec2(expected_x[i], expected_y[i]));
                        });
                        assert_eq!(
                            ui.next_widget_position().y - ui.spacing().item_spacing.y - origin.y,
                            expected_height
                        );
                    });
            },
        );
    }
}

#[cfg(test)]
#[test]
fn description_preserves_plain_and_markdown_links() {
    assert_eq!(
        markdown_parts("a<br>b\n\nc"),
        vec![
            Part::Text("a".into()),
            Part::Break,
            Part::Text("b".into()),
            Part::Break,
            Part::Break,
            Part::Text("c".into()),
        ]
    );
    let mut parts = Vec::new();
    text_parts(
        &mut parts,
        "Мои ссылки (https://example.org/about).\nЕщё www.example.net",
    );
    assert_eq!(parts[0], Part::Text("Мои ссылки (".into()));
    assert!(matches!(&parts[1], Part::Link(_, url) if url.path() == "/about"));
    assert!(matches!(&parts[3], Part::Break));
    assert!(matches!(&parts[5], Part::Link(_, url) if url.host_str() == Some("www.example.net")));
    let parts =
        markdown_parts("[Мой **канал**](https://example.org) и [обычный текст](file:///secret)");
    assert!(matches!(&parts[0], Part::Link(label, _) if label == "Мой канал"));
    assert_eq!(parts[1], Part::Text(" и обычный текст".into()));
}

#[cfg(test)]
#[test]
fn decorated_labels_remain_clickable_and_hearts_keep_their_color() {
    let parts = markdown_parts("✂⠀[𝚝𝚎𝚕𝚎𝚐𝚛𝚊𝚖](https://t.me/example)");
    let Part::Link(label, url) = &parts[1] else {
        panic!("missing Markdown link")
    };
    assert_eq!(readable(label, |ch| ch.is_ascii()), "telegram");
    assert_eq!(url.host_str(), Some("t.me"));
    assert_eq!(readable("𝚝𝚎𝚕𝚎𝚐𝚛𝚊𝚖", |_| true), "𝚝𝚎𝚕𝚎𝚐𝚛𝚊𝚖");
    let job = description_text("💜💜💜", 15.);
    assert_eq!(job.sections.len(), 1);
    assert_ne!(job.sections[0].format.color, TEXT);
}

#[cfg(test)]
#[test]
fn long_channel_links_and_many_panels_stay_inside_the_viewport() {
    let url = web_url("https://example.org").unwrap();
    let social = ProfileLink {
        service: String::new(),
        label: "Long social link without room on one line ".repeat(10),
        url: url.clone(),
    };
    let mut panels = Vec::new();
    for _ in 0..8 {
        panels.push(vec![
            Part::Text("Description starts here and wraps on multiple lines. ".repeat(12)),
            Part::Link("long-panel-link".repeat(50), url.clone()),
        ]);
    }
    for width in [320., 790., 1240.] {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 950.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let right = ui.max_rect().right();
                        channel_summary(ui, Some(42), &panels[0], std::slice::from_ref(&social));
                        panel_grid(ui, panels.len(), |column, index| {
                            render_parts(column, &panels[index], 13.);
                            assert!(column.min_rect().right() <= column.max_rect().right() + 1.);
                        });
                        assert!(
                            ui.min_rect().right() <= right + 1.,
                            "{} > {right}",
                            ui.min_rect().right()
                        );
                    });
                });
            },
        );
    }
}

#[cfg(test)]
#[test]
fn overview_places_links_to_the_right_only_when_they_fit() {
    let link = ProfileLink {
        service: "telegram".to_owned(),
        label: "Контакты".to_owned(),
        url: web_url("https://t.me/example").unwrap(),
    };
    assert!(matches!(social_icon(&link), Icon::Telegram));
    for width in [390., 900.] {
        let ctx = egui::Context::default();
        style(&ctx);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 350.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    channel_summary(
                        ui,
                        Some(3555),
                        &[
                            Part::Text("💜💜💜".into()),
                            Part::Link("Пример ссылки".into(), link.url.clone()),
                        ],
                        std::slice::from_ref(&link),
                    );
                });
            },
        );
        let text_pos = |search: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == search => Some(text.pos),
                    _ => None,
                })
                .unwrap()
        };
        let hearts = text_pos("💜💜💜");
        let link = text_pos("Контакты");
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.text() == "Пример ссылки"
                && text.galley.job.sections[0].format.color == DESCRIPTION_LINK)));
        if width == 900. {
            assert!(link.x > hearts.x + 400., "{link:?} and {hearts:?}");
        } else {
            assert!(link.x < hearts.x + 70. && link.y > hearts.y);
        }
    }
}
