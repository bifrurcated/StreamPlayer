use super::*;
use crate::twitch_page::TwitchPage;
use std::cell::RefCell;

#[derive(Default)]
pub(super) struct Drops {
    pub(super) view: Option<Rc<AccountView>>,
    notice: Rc<RefCell<String>>,
    watching: bool,
    channel_return: Option<Page>,
}

pub(super) struct ViewerRequest {
    page: TwitchPage,
    watch_media: bool,
    channel_return: Option<Page>,
}

impl Desk {
    pub(super) fn open_drops(&mut self, watch_channel: bool) {
        if self.web_profile.is_none() {
            return;
        }
        let page = if watch_channel {
            TwitchPage::channel(&self.channel_login)
        } else {
            Ok(TwitchPage::inventory())
        };
        if let Err(error) = page.and_then(|p| self.open_viewer_page(p, watch_channel)) {
            *self.drops.notice.borrow_mut() =
                crate::i18n::format("Не удалось открыть Twitch: {0}", &[error.to_string()]);
        }
    }

    pub(super) fn open_viewer_page(&mut self, page: TwitchPage, watch_media: bool) -> Result<()> {
        self.start_viewer_page(ViewerRequest {
            page,
            watch_media,
            channel_return: None,
        })
    }

    pub(super) fn open_channel_viewer(&mut self, page: TwitchPage) -> Result<()> {
        self.start_viewer_page(ViewerRequest {
            page,
            watch_media: false,
            channel_return: Some(self.page),
        })
    }

    pub(super) fn resume_viewer_page(&mut self) {
        if !self.signing_out
            && self.state.auth_cancel.is_none()
            && self.browse.after_login.is_none()
            && self.web_profile.is_some()
        {
            if let Some(request) = self.pending_viewer_page.take() {
                let result = self.start_viewer_page(request);
                self.report(result);
            }
        }
    }

    fn start_viewer_page(&mut self, request: ViewerRequest) -> Result<()> {
        anyhow::ensure!(
            !self.signing_out && self.state.auth_cancel.is_none(),
            "{}",
            crate::i18n::text("Дождитесь завершения входа в Twitch.")
        );
        let Some(profile) = self.web_profile else {
            self.pending_viewer_page = Some(request);
            self.sign_in_for(self.page);
            return Ok(());
        };
        let ViewerRequest {
            page,
            watch_media,
            channel_return,
        } = request;
        self.drops = Drops {
            watching: watch_media,
            channel_return,
            ..Default::default()
        };
        let status = self.drops.notice.clone();
        let ctx = self.ctx.clone();
        let view =
            AccountView::open_page(self.auth_window.handle(), profile, page, move |result| {
                *status.borrow_mut() = result.err().map_or_else(String::new, |e| {
                    crate::i18n::format("Не удалось открыть Twitch: {0}", &[e.to_string()])
                });
                ctx.request_repaint();
            })?;
        self.drops.view = Some(view);
        self.page = Page::Drops;
        if watch_media && self.state.media_open {
            self.stop_media();
        }
        Ok(())
    }

    pub(super) fn drops_page(&mut self, ui: &mut egui::Ui) -> Option<egui::Rect> {
        let mut leave = false;
        ui.horizontal(|ui| {
            if ui.button(crate::i18n::text("‹  Назад")).clicked() {
                leave = true;
            }
            ui.heading(
                if self.drops.channel_return.is_some() || self.drops.watching {
                    "Twitch"
                } else {
                    "Twitch Drops"
                },
            );
        });
        if leave {
            self.page = if let Some(page) = self.drops.channel_return {
                self.channel_media.next_follow_check = None;
                if let Some(channel) = self.state.channel.clone() {
                    self.check_channel_follow(&channel);
                }
                self.browse.next_follow_refresh = Some(Instant::now());
                page
            } else if !self.drops.watching {
                Page::Settings
            } else if self.channel_login.is_empty() {
                Page::Home
            } else {
                Page::Watch
            };
            return None;
        }
        if self.drops.channel_return.is_some() {
            let notice = self.drops.notice.borrow();
            if !notice.is_empty() {
                ui.label(notice.as_str());
            }
            return self
                .drops
                .view
                .as_ref()
                .map(|_| ui.available_rect_before_wrap());
        }
        if self.web_profile.is_none() {
            if ui.button(crate::i18n::text("Войти в Twitch")).clicked() {
                self.sign_in_for(Page::Drops);
            }
            return None;
        }
        if self.drops.view.is_none()
            && self.drops.notice.borrow().is_empty()
            && self.state.auth_cancel.is_none()
            && !self.signing_out
        {
            self.open_drops(false);
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(crate::i18n::text("Инвентарь Drops")).clicked() {
                self.open_drops(false);
            }
            if !self.channel_login.is_empty()
                && matches!(self.state.source, Source::Live)
                && ui
                    .button(crate::i18n::format(
                        "Смотреть {0} на Twitch",
                        &[self.channel_login.to_string()],
                    ))
                    .clicked()
            {
                self.open_drops(true);
            }
        });
        let notice = self.drops.notice.borrow();
        if !notice.is_empty() {
            ui.label(notice.as_str());
        }
        self.drops
            .view
            .as_ref()
            .map(|_| ui.available_rect_before_wrap())
    }
}
