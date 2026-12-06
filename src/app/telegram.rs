use super::{reply, AccountView, Rc, Reply};
use crate::preferences::Preferences;
use crate::telegram::proxy::{browser_proxy, Relay};
use crate::telegram::web_proxy::{Status, WebProxy};
use crate::telegram::TelegramChannel;
use eframe::egui;
use std::cell::RefCell;
use std::time::{Duration, Instant};

const PREVIEW_WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct TelegramHistory {
    sources: Vec<TelegramChannel>,
    selected: usize,
    web_client: bool,
    web_proxy: Option<WebProxy>,
    links: Vec<url::Url>,
    pub view: Option<Rc<AccountView>>,
    reader: bool,
    preview_started: Option<Instant>,
    // Each open gets its own callback state, even when switching back to the same source.
    result: Rc<RefCell<Option<Reply<()>>>>,
}

impl TelegramHistory {
    pub fn available(&self) -> bool {
        !self.sources.is_empty()
    }

    pub fn set_sources(&mut self, sources: Vec<TelegramChannel>) {
        let previous = self.sources.get(self.selected);
        if let Some(index) = sources.iter().position(|source| Some(source) == previous) {
            self.selected = index;
        } else {
            self.close();
            self.links.clear();
            self.selected = 0;
            self.web_client = false;
            self.reader = false;
        }
        self.sources = sources;
    }

    pub fn close(&mut self) {
        self.web_proxy = None;
        self.preview_started = None;
        if self.view.take().is_some() || self.result.borrow().is_some() {
            self.result = Default::default();
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        parent: isize,
        prefs: &Preferences,
        relay: &mut Option<Relay>,
    ) -> Option<egui::Rect> {
        let mut selected = self.selected;
        if let Some(url) = self.view.as_ref().and_then(|v| v.take_reader_link()) {
            self.close();
            self.links.push(url);
        }
        ui.horizontal_wrapped(|ui| {
            for (index, source) in self.sources.iter().enumerate() {
                let label = format!("@{}", source.username());
                if self.sources.len() == 1 {
                    ui.strong(label);
                } else if ui.selectable_label(index == selected, label).clicked() {
                    selected = index;
                }
            }
            let button = if self.web_client || !self.links.is_empty() {
                "‹  Назад"
            } else {
                "Telegram Web"
            };
            if ui.button(crate::i18n::text(button)).clicked() {
                self.close();
                if self.links.pop().is_none() {
                    self.web_client = !self.web_client;
                }
            }
            if let Some(url) = self.links.last() {
                ui.label(
                    self.view
                        .as_ref()
                        .and_then(|v| v.link_origin())
                        .unwrap_or_else(|| url.origin().ascii_serialization()),
                );
            }
        });
        if selected != self.selected {
            self.close();
            self.selected = selected;
            self.links.clear();
            self.web_client = false;
            self.reader = false;
        }
        if prefs.telegram_proxy.trim().is_empty() {
            self.reader = true;
        }
        if !self.web_client && !self.reader && self.links.is_empty() {
            let switch = match self.result.borrow().as_ref() {
                Some(result) => result.is_err(),
                None => self
                    .preview_started
                    .is_some_and(|start| start.elapsed() >= PREVIEW_WAIT),
            };
            if switch {
                self.close();
                self.reader = true;
                if let Some(relay) = relay {
                    relay.set_worker(None);
                }
            }
        }
        let source = self.sources.get(self.selected)?;
        if self.view.is_none() && self.result.borrow().is_none() {
            let ctx = ui.ctx().clone();
            let result = self.result.clone();
            let notify = move |r| {
                result.replace(Some(reply(r)));
                ctx.request_repaint();
            };
            let opened = if let Some(link) = self.links.last() {
                if let Some(channel) = TelegramChannel::from_link(link) {
                    let cursor = link
                        .path_segments()
                        .and_then(|mut s| s.next_back())
                        .and_then(|s| s.parse::<u32>().ok())
                        .and_then(|n| n.checked_add(1))
                        .unwrap_or(0);
                    AccountView::open_telegram_reader(
                        parent,
                        &channel,
                        cursor,
                        ui.ctx().clone(),
                        notify,
                    )
                } else {
                    AccountView::open_post_link(parent, link.clone(), notify)
                }
            } else if self.reader && !self.web_client {
                AccountView::open_telegram_reader(parent, source, 0, ui.ctx().clone(), notify)
            } else {
                let proxy = if self.web_client {
                    if self.web_proxy.is_none() {
                        let saved = browser_proxy(&prefs.telegram_proxy, relay).ok().flatten();
                        match WebProxy::start(saved, ui.ctx().clone()) {
                            Ok(proxy) => self.web_proxy = Some(proxy),
                            Err(error) => {
                                notify(Err(error));
                                return None;
                            }
                        }
                    }
                    match self.web_proxy.as_ref().unwrap().status() {
                        Status::Connecting { attempt, progress } => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(crate::i18n::text("Подключаемся к прокси Telegram Web…"));
                                if progress > 0 || attempt > 1 {
                                    ui.label(crate::telegram::web_proxy::progress_label(
                                        attempt, progress,
                                    ));
                                }
                            });
                            return None;
                        }
                        Status::Ready(address) => Ok(Some(address)),
                        Status::Failed => Err(anyhow::anyhow!(crate::i18n::text(
                            "Не удалось подключиться к прокси Telegram Web."
                        ))),
                    }
                } else {
                    self.preview_started = Some(Instant::now());
                    ui.ctx().request_repaint_after(PREVIEW_WAIT);
                    browser_proxy(&prefs.telegram_proxy, relay)
                };
                proxy.and_then(|proxy| {
                    AccountView::open_telegram(
                        parent,
                        source,
                        self.web_client,
                        proxy.as_deref(),
                        notify,
                    )
                })
            };
            match opened {
                Ok(view) => self.view = Some(view),
                Err(error) => {
                    self.result.replace(Some(Err(format!("{error:#}"))));
                    ui.ctx().request_repaint();
                }
            }
        }
        if self.view.is_some()
            && self
                .web_proxy
                .as_ref()
                .is_some_and(|p| matches!(p.status(), Status::Failed))
        {
            self.close();
            self.result.replace(Some(Err(crate::i18n::text(
                "Не удалось подключиться к прокси Telegram Web.",
            )
            .to_string())));
        }
        if let Some(view) = &self.view {
            if let Err(error) = view.update_reader() {
                self.result.replace(Some(Err(error.to_string())));
            }
        }
        let result = self.result.borrow();
        match result.as_ref() {
            Some(Ok(())) => Some(ui.available_rect_before_wrap()),
            Some(Err(error)) => {
                if !self.reader && !self.web_client && self.links.is_empty() {
                    ui.spinner();
                    return None;
                }
                ui.label(error);
                drop(result);
                if ui.button(crate::i18n::text("Повторить")).clicked() {
                    self.close();
                    ui.ctx().request_repaint();
                }
                None
            }
            None => {
                ui.spinner();
                None
            }
        }
    }
}
