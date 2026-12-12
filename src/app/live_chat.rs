use super::*;

#[derive(Default)]
pub(super) struct LiveChat {
    session: Option<(String, WebPlayer)>,
    window: Option<VideoWindow>,
    pub(super) recovery: ChatRecovery,
    pub(super) emote_revision: Option<u64>,
}

impl LiveChat {
    pub(super) fn view(&self, login: &str) -> Option<&WebPlayer> {
        self.session
            .as_ref()
            .filter(|(channel, _)| channel == login)
            .map(|(_, view)| view)
    }

    pub(super) fn restore(
        &mut self,
        owner: &VideoWindow,
        ctx: &egui::Context,
        profile: Option<AccountProfile>,
        login: &str,
        player_initializing: bool,
    ) -> bool {
        let now = Instant::now();
        if !self.recovery.may_start(now) || (self.session.is_none() && player_initializing) {
            return false;
        }
        if let Err(error) = self.ensure(owner, ctx, profile, login) {
            self.fail(
                ctx,
                crate::i18n::format(
                    "Не удалось открыть чат Twitch: {0}",
                    &[format!("{error:#}")],
                ),
            );
            return false;
        }
        if self.view(login).is_some_and(WebPlayer::bridge_ready) {
            self.recovery.connected(now);
            return true;
        }
        if self.recovery.startup_timed_out(now) {
            self.fail(
                ctx,
                crate::i18n::text("Чат Twitch не успел подключиться").into(),
            );
        }
        false
    }

    fn ensure(
        &mut self,
        owner: &VideoWindow,
        ctx: &egui::Context,
        profile: Option<AccountProfile>,
        login: &str,
    ) -> Result<()> {
        if self.view(login).is_some() {
            return Ok(());
        }
        match self.session.as_mut() {
            Some((channel, view)) => {
                view.open_channel(login)?;
                login.clone_into(channel);
            }
            None => {
                if self.window.is_none() {
                    self.window = Some(owner.sibling()?);
                }
                let window = self.window.as_ref().unwrap();
                let view = WebPlayer::new_chat(window.handle(), ctx.clone(), profile)?;
                view.open_channel(login)?;
                self.session = Some((login.to_owned(), view));
            }
        }
        self.emote_revision = None;
        Ok(())
    }

    fn fail(&mut self, ctx: &egui::Context, message: String) {
        self.session.take();
        self.emote_revision = None;
        let delay = self.recovery.failed(Instant::now(), message);
        ctx.request_repaint_after(delay.unwrap_or_default());
    }

    pub(super) fn take_events(&mut self, ctx: &egui::Context) -> Vec<PlayerEvent> {
        let mut events = self
            .session
            .as_ref()
            .map_or_else(Vec::new, |(_, view)| view.take_events());
        events.retain_mut(|event| {
            if let PlayerEvent::WebViewFailed(error) = event {
                self.fail(ctx, std::mem::take(error));
                false
            } else {
                true
            }
        });
        events
    }

    pub(super) fn place(
        &mut self,
        area: Option<egui::Rect>,
        ready: bool,
        overlays: [Option<egui::Rect>; 2],
        scale: f32,
    ) -> Result<()> {
        if let Some(window) = &mut self.window {
            if window.place_surface(area, scale, ready) {
                if let Some((_, view)) = &self.session {
                    view.resize_to_parent(area.is_some())?;
                }
            }
            window.clip_surface(None, overlays, scale);
        }
        Ok(())
    }
}
