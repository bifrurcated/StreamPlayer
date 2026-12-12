use super::{icons::Icon, *};
use std::cell::RefCell;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum InboxTab {
    #[default]
    Notifications,
    Whispers,
    Shouts,
}

impl InboxTab {
    pub(super) const ALL: [Self; 3] = [Self::Notifications, Self::Whispers, Self::Shouts];

    pub(super) fn title(self) -> &'static str {
        crate::i18n::text(match self {
            Self::Notifications => "Уведомления",
            Self::Whispers => "Личные сообщения",
            Self::Shouts => "Отметки стримера",
        })
    }

    pub(super) fn icon(self) -> Icon {
        match self {
            Self::Notifications => Icon::Bell,
            Self::Whispers => Icon::Message,
            Self::Shouts => Icon::Megaphone,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Notifications => "notifications",
            Self::Whispers => "whispers",
            Self::Shouts => "shouts",
        }
    }

    fn badge(self) -> u8 {
        1 << self as u8
    }
}

struct PanelRequest {
    deadline: Option<Instant>,
    next_read: Instant,
    pending: Option<Rc<RefCell<Option<String>>>>,
    guest: bool,
}

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) view: Option<Rc<AccountView>>,
    pub(super) open: bool,
    pub(super) tab: InboxTab,
    pub(super) anchor: Option<egui::Pos2>,
    navigation: Rc<RefCell<Option<Reply<()>>>>,
    request: Option<PanelRequest>,
    started: Option<Instant>,
    next_badges: Option<Instant>,
    badges: u8,
    badge_reply: Rc<RefCell<Option<u8>>>,
    missing: bool,
    guest: bool,
}

impl Inbox {
    pub(super) fn unread(&self, tab: InboxTab) -> bool {
        self.badges & tab.badge() != 0
    }

    fn select(&mut self, tab: InboxTab) {
        let now = Instant::now();
        self.tab = tab;
        self.request = Some(PanelRequest {
            deadline: None,
            next_read: now,
            pending: None,
            guest: false,
        });
        self.missing = false;
        self.guest = false;
    }

    pub(super) fn reset_view(&mut self) {
        self.view = None;
        self.navigation = Rc::default();
        self.request = None;
        self.started = None;
        self.next_badges = None;
        self.badges = 0;
        self.badge_reply = Rc::default();
        self.missing = false;
        self.guest = false;
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let (Some(view), Some(request)) = (self.view.as_ref(), self.request.as_mut()) else {
            return;
        };
        let result = request
            .pending
            .as_ref()
            .and_then(|pending| pending.borrow_mut().take());
        if let Some(result) = result {
            request.pending = None;
            if result == "opened" {
                self.request = None;
                return;
            }
            request.guest = result == "guest";
        }
        let now = Instant::now();
        let deadline = *request
            .deadline
            .get_or_insert_with(|| now + Duration::from_secs(25));
        if now >= deadline {
            self.guest = request.guest;
            self.missing = !request.guest;
            self.request = None;
        } else if now >= request.next_read && request.pending.is_none() {
            request.next_read = now + Duration::from_millis(400);
            let result = Rc::new(RefCell::new(None));
            let out = result.clone();
            let repaint = ctx.clone();
            if view
                .select_inbox_panel(self.tab.key(), move |state| {
                    out.replace(Some(state));
                    repaint.request_repaint();
                })
                .is_ok()
            {
                request.pending = Some(result);
            }
        }
    }
}

impl Desk {
    pub(super) fn poll_inbox(&mut self) {
        let Some(profile) = self
            .web_profile
            .filter(|_| !self.signing_out && self.state.auth_cancel.is_none())
        else {
            return;
        };
        let now = Instant::now();
        if self.inbox.view.is_none()
            && self
                .inbox
                .started
                .is_none_or(|time| now.duration_since(time) >= Duration::from_secs(45))
        {
            self.inbox.reset_view();
            self.inbox.started = Some(now);
            let result = self.inbox.navigation.clone();
            let ctx = self.ctx.clone();
            match AccountView::open_inbox(self.inbox_window.handle(), profile, move |status| {
                result.replace(Some(reply(status)));
                ctx.request_repaint();
            }) {
                Ok(view) => {
                    self.inbox.view = Some(view);
                    if self.inbox.open {
                        self.inbox.select(self.inbox.tab);
                    }
                }
                Err(error) => {
                    self.inbox
                        .navigation
                        .replace(Some(Err(format!("{error:#}"))));
                }
            }
        }
        let Some(view) = self.inbox.view.as_ref() else {
            return;
        };
        if !matches!(*self.inbox.navigation.borrow(), Some(Ok(()))) {
            if self
                .inbox
                .started
                .is_some_and(|time| now.duration_since(time) >= Duration::from_secs(30))
            {
                self.inbox.view = None;
                if self.inbox.navigation.borrow().is_none() {
                    self.inbox
                        .navigation
                        .replace(Some(Err(
                            crate::i18n::text("Время ожидания входа истекло").into()
                        )));
                }
            }
            return;
        }
        if let Some(badges) = self.inbox.badge_reply.take() {
            self.inbox.badges = badges;
        }
        if self.inbox.next_badges.is_none_or(|next| next <= now) {
            let reply = self.inbox.badge_reply.clone();
            let ctx = self.ctx.clone();
            let _ = view.inbox_badges(move |value| {
                if let Some(value) = value {
                    reply.replace(Some(value));
                    ctx.request_repaint();
                }
            });
            self.inbox.next_badges = Some(
                now + if self.inbox.open {
                    Duration::from_millis(700)
                } else {
                    Duration::from_secs(3)
                },
            );
        }
    }

    pub(super) fn toggle_inbox(&mut self, tab: InboxTab) {
        if self.inbox.open && self.inbox.tab == tab {
            self.close_inbox();
        } else {
            self.inbox.open = true;
            self.inbox.select(tab);
        }
        self.browse.popup = false;
    }

    pub(super) fn close_inbox(&mut self) {
        self.inbox.open = false;
        self.inbox.request = None;
        if let Some(view) = &self.inbox.view {
            let _ = view.inbox_action("window.streamPlayerCloseInbox?.()");
        }
    }

    pub(super) fn show_inbox(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<(egui::Rect, Option<egui::Rect>)> {
        let anchor = self.inbox.anchor.filter(|_| self.inbox.open)?;
        let screen = ctx.screen_rect().shrink(10.);
        let width = screen.width().min(452.);
        let top = anchor.y + 6.;
        let size = egui::vec2(width, (screen.bottom() - top).min(560.));
        let position = egui::pos2(
            (anchor.x - width + 8.).clamp(screen.left(), screen.right() - width),
            top,
        );
        let bounds = egui::Rect::from_min_size(position, size);
        if ctx.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| pos.y >= top && !bounds.contains(pos))
        }) {
            self.close_inbox();
            return None;
        }

        let area = egui::Area::new(egui::Id::new("twitch-inbox"))
            .kind(egui::UiKind::Popup)
            .order(egui::Order::Foreground)
            .fixed_pos(bounds.min)
            .default_size(bounds.size())
            .movable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(32, 32, 37))
                    .stroke(egui::Stroke::new(
                        1_f32,
                        egui::Color32::from_rgb(62, 59, 73),
                    ))
                    .corner_radius(10.)
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 6],
                        blur: 20,
                        spread: 1,
                        color: egui::Color32::from_black_alpha(130),
                    })
                    .inner_margin(10)
                    .show(ui, |ui| {
                        ui.set_width(bounds.width() - 22.);
                        ui.set_height(bounds.height() - 22.);
                        self.inbox_page(ui)
                    })
                    .inner
            });
        self.inbox.open.then_some((area.response.rect, area.inner))
    }

    fn inbox_page(&mut self, ui: &mut egui::Ui) -> Option<egui::Rect> {
        let t = crate::i18n::text;
        let close = ui
            .horizontal(|ui| {
                let (icon, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(30.), egui::Sense::hover());
                ui.painter()
                    .rect_filled(icon, 8., egui::Color32::from_rgb(62, 43, 91));
                self.inbox.tab.icon().paint(
                    ui.painter(),
                    icon.shrink(6.),
                    egui::Color32::from_rgb(206, 175, 255),
                );
                ui.label(
                    egui::RichText::new(self.inbox.tab.title())
                        .size(18.)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    super::icons::icon_button(ui, Icon::Close, t("Закрыть"), true, false).clicked()
                })
                .inner
            })
            .inner;
        if close {
            self.close_inbox();
            return None;
        }
        if self.inbox.tab == InboxTab::Whispers
            && self.inbox.badges & 8 != 0
            && ui.button(t("Назад")).clicked()
        {
            if let Some(view) = &self.inbox.view {
                let _ = view.inbox_action("window.streamPlayerBackToWhispers?.()");
            }
        }
        ui.separator();
        if self.signing_out || self.state.auth_cancel.is_some() {
            ui.spinner();
            return None;
        }
        if self.web_profile.is_none() {
            if ui.button(t("Войти в Twitch")).clicked() {
                self.sign_in_for(self.page);
            }
            return None;
        }
        let navigation = self.inbox.navigation.borrow().clone();
        match navigation {
            None => {
                ui.spinner();
            }
            Some(Err(error)) => {
                ui.label(crate::i18n::format(
                    "Не удалось открыть Twitch: {0}",
                    &[error],
                ));
                if ui.button(t("Повторить")).clicked() {
                    self.inbox.reset_view();
                }
                return None;
            }
            Some(Ok(())) => {
                self.inbox.poll(ui.ctx());
                if self.inbox.guest {
                    if ui.button(t("Войти в Twitch")).clicked() {
                        self.sign_in_for(self.page);
                    }
                    return None;
                }
                if self.inbox.missing {
                    ui.label(t("Панель недоступна в этом сеансе Twitch."));
                    if ui.button(t("Повторить")).clicked() {
                        self.inbox.reset_view();
                    }
                    return None;
                } else if self.inbox.request.is_some() {
                    // Give the WebView a size while it loads. Its empty document
                    // stays below the loading indicator.
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t("Загружаем…"));
                    });
                }
            }
        }
        self.inbox
            .view
            .as_ref()
            .map(|_| ui.available_rect_before_wrap())
    }
}
