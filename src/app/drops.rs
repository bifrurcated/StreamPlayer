use super::*;
use crate::twitch_page::TwitchPage;
use std::cell::RefCell;

#[derive(Default)]
pub(super) struct Drops {
    pub(super) view: Option<Rc<AccountView>>,
    notice: Rc<RefCell<String>>,
    watching: bool,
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
        anyhow::ensure!(
            !self.signing_out && self.state.auth_cancel.is_none(),
            "{}",
            crate::i18n::text("Дождитесь завершения входа в Twitch.")
        );
        let Some(profile) = self.web_profile else {
            self.sign_in_for(Page::Drops);
            return Ok(());
        };
        self.drops = Drops {
            watching: watch_media,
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
            ui.heading(if self.drops.watching && self.drops.view.is_some() {
                "Twitch"
            } else {
                "Twitch Drops"
            });
        });
        if leave {
            self.page = if !self.drops.watching {
                Page::Settings
            } else if self.channel_login.is_empty() {
                Page::Home
            } else {
                Page::Watch
            };
            return None;
        }
        if self.web_profile.is_none() {
            ui.label(crate::i18n::text("Для инвентаря Drops нужен профиль встроенного Twitch. Он общий для плеера, чата и наград."));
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
