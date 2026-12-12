use super::{controller, AccountProfile, Apartment, HWND, RECT};
use crate::telegram::TelegramChannel;
use crate::twitch_page::{is_web_link, open_web_link, TwitchPage};
use anyhow::{Context, Result};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use url::Url;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, ClearBrowsingDataCompletedHandler,
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler,
};
use windows::{
    core::{Interface, BOOL, HSTRING, PWSTR},
    Win32::UI::WindowsAndMessaging::GetClientRect,
};

mod recommendations;
pub(crate) use recommendations::RecommendationView;

enum Purpose {
    Clear,
    Viewer(TwitchPage),
    Inbox,
    Telegram(Url),
    TelegramReader(crate::telegram::reader::Reader),
    Recommendations,
}

impl Purpose {
    fn start_url(&self) -> Option<&str> {
        match self {
            Self::Clear => None,
            Self::Viewer(page) => Some(page.as_str()),
            Self::Inbox => Some("https://www.twitch.tv/directory"),
            Self::Telegram(url) => Some(url.as_str()),
            Self::TelegramReader(reader) => Some(reader.page.url()),
            Self::Recommendations => Some(recommendations::TWITCH_HOME),
        }
    }

    fn allows(&self, uri: &str) -> bool {
        if matches!(self, Self::Inbox | Self::Recommendations) {
            return Url::parse(uri).is_ok_and(|url| {
                is_web_link(&url)
                    && url.scheme() == "https"
                    && url.port().is_none()
                    && url.host_str() == Some("www.twitch.tv")
                    && (url.path() == "/"
                        || matches!(self, Self::Inbox) && url.path() == "/directory")
            });
        }
        if let Self::TelegramReader(reader) = self {
            return uri == reader.page.url();
        }
        let Self::Telegram(start) = self else {
            return twitch_page(uri);
        };
        Url::parse(uri).is_ok_and(|url| {
            let path = url.path().trim_end_matches('/');
            url.origin() == start.origin()
                && url.username().is_empty()
                && url.password().is_none()
                && (start.host_str() == Some("web.telegram.org")
                    || path.eq_ignore_ascii_case(start.path())
                    || preview_post_path(start, path))
        })
    }

    fn uses_linked_profile(&self) -> bool {
        matches!(self, Self::Viewer(_) | Self::Inbox | Self::Recommendations)
    }

    fn preview_post(&self, uri: &str) -> bool {
        matches!(self, Self::Telegram(start) if start.host_str() == Some("t.me")
            && Url::parse(uri).is_ok_and(|url| is_web_link(&url) && url.origin() == start.origin()
                && preview_post_path(start, url.path().trim_end_matches('/'))))
    }

    fn retryable_navigation(&self, error: COREWEBVIEW2_WEB_ERROR_STATUS, http_status: i32) -> bool {
        if matches!(self, Self::Recommendations | Self::Inbox)
            || matches!(self, Self::Telegram(start) if start.host_str() == Some("web.telegram.org"))
        {
            if http_status >= 400 {
                return matches!(http_status, 502 | 503 | 504);
            }
            return matches!(
                error,
                COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT
                    | COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
                    | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
                    | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
                    | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
            );
        }
        http_status < 400 && error == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
    }

    fn preview_landing(&self, uri: &str) -> bool {
        let Self::Telegram(start) = self else {
            return false;
        };
        start.host_str() == Some("t.me")
            && Url::parse(uri).is_ok_and(|url| {
                url.origin() == start.origin()
                    && (url.path() == "/"
                        || url.path().trim_end_matches('/').eq_ignore_ascii_case(
                            start.path().strip_prefix("/s").unwrap_or_default(),
                        ))
            })
    }
}

fn preview_post_path(start: &Url, path: &str) -> bool {
    path.rsplit_once('/').is_some_and(|(feed, id)| {
        feed.eq_ignore_ascii_case(start.path()) && id.parse::<u32>().is_ok()
    })
}

/// Authenticated Twitch and Telegram surfaces without player callbacks.
pub(crate) struct AccountView {
    parent: HWND,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    purpose: Purpose,
    last_navigation: Cell<Option<u64>>,
    auto_retried: Cell<bool>,
    inbox_scale: Cell<f32>,
    notify: Box<dyn Fn(Result<()>)>,
    _lease: Option<std::fs::File>,
    _apartment: Apartment,
}

impl AccountView {
    pub fn clear(
        parent: isize,
        slot: AccountProfile,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::start(parent, Some(slot), Purpose::Clear, notify)
    }

    pub fn open_page(
        parent: isize,
        slot: AccountProfile,
        page: TwitchPage,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::start(parent, Some(slot), Purpose::Viewer(page), notify)
    }

    pub fn open_inbox(
        parent: isize,
        slot: AccountProfile,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::start(parent, Some(slot), Purpose::Inbox, notify)
    }

    pub fn select_inbox_panel(
        &self,
        panel: &'static str,
        notify: impl Fn(String) + 'static,
    ) -> Result<()> {
        let script = format!(
            "window.streamPlayerSelectInbox?.({}, {})",
            serde_json::to_string(panel)?,
            self.inbox_scale.get(),
        );
        self.read_inbox(&script, move |value| notify(value.unwrap_or_default()))
    }

    pub fn inbox_badges(&self, notify: impl Fn(Option<u8>) + 'static) -> Result<()> {
        self.read_inbox("window.streamPlayerInboxBadges?.()", notify)
    }

    fn read_inbox<T: serde::de::DeserializeOwned + 'static>(
        &self,
        script: &str,
        notify: impl Fn(Option<T>) + 'static,
    ) -> Result<()> {
        let browser = self.controller.borrow();
        let Some(controller) = browser.as_ref() else {
            notify(None);
            return Ok(());
        };
        let callback =
            webview2_com::ExecuteScriptCompletedHandler::create(Box::new(move |status, value| {
                notify(
                    status
                        .ok()
                        .and_then(|()| serde_json::from_str::<T>(&value).ok()),
                );
                Ok(())
            }));
        unsafe {
            controller
                .CoreWebView2()?
                .ExecuteScript(&HSTRING::from(script), &callback)?;
        }
        Ok(())
    }

    pub fn inbox_action(&self, script: &'static str) -> Result<()> {
        if let Some(ctrl) = self.controller.borrow().as_ref() {
            unsafe {
                ctrl.CoreWebView2()?
                    .ExecuteScript(&HSTRING::from(script), None)?;
            }
        }
        Ok(())
    }

    pub fn open_telegram(
        parent: isize,
        channel: &TelegramChannel,
        web_client: bool,
        proxy: Option<&str>,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::start_with_proxy(
            parent,
            None,
            Purpose::Telegram(channel.page(web_client)),
            proxy,
            notify,
        )
    }

    pub fn open_telegram_reader(
        parent: isize,
        channel: &TelegramChannel,
        start_cursor: u32,
        ctx: eframe::egui::Context,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::start(
            parent,
            None,
            Purpose::TelegramReader(crate::telegram::reader::Reader::new(
                channel,
                start_cursor,
                ctx,
            )?),
            notify,
        )
    }

    pub fn take_reader_link(&self) -> Option<Url> {
        if let Purpose::TelegramReader(reader) = &self.purpose {
            reader.link.take()
        } else {
            None
        }
    }

    pub fn update_reader(&self) -> Result<()> {
        if let Purpose::TelegramReader(reader) = &self.purpose {
            if let Some(page) = reader.take_page() {
                if let Some(ctrl) = self.controller.borrow().as_ref() {
                    unsafe {
                        ctrl.CoreWebView2()?.ExecuteScript(
                            &HSTRING::from(format!("window.renderTelegramPage({page})")),
                            None,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn open_viewer(
        parent: isize,
        slot: Option<AccountProfile>,
        page: TwitchPage,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::start(parent, slot, Purpose::Viewer(page), notify)
    }

    fn start(
        parent: isize,
        slot: Option<AccountProfile>,
        purpose: Purpose,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::start_with_proxy(parent, slot, purpose, None, notify)
    }

    fn start_with_proxy(
        parent: isize,
        slot: Option<AccountProfile>,
        purpose: Purpose,
        proxy: Option<&str>,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        let lease = match slot {
            Some(AccountProfile::Edge(profile)) if purpose.uses_linked_profile() => {
                Some(profile.webview_lease()?)
            }
            _ => None,
        };
        let folder = if matches!(&purpose, Purpose::Telegram(url) if url.host_str() == Some("web.telegram.org"))
        {
            crate::app_data::directory().join("WebTelegram")
        } else if let Some(proxy) = proxy {
            use sha2::{Digest, Sha256};
            // Two WebView2 environments may share a profile only with identical options.
            crate::app_data::directory()
                .join("WebTelegramPreview")
                .join(format!("{:x}", Sha256::digest(proxy.as_bytes())))
        } else if matches!(purpose, Purpose::TelegramReader(_)) {
            crate::app_data::directory().join("WebTelegramReader")
        } else if matches!(purpose, Purpose::Telegram(_)) {
            crate::app_data::directory().join("WebTelegram")
        } else {
            controller::profile_folder(slot)?
        };
        let host = Rc::new(Self {
            parent: HWND(parent as *mut _),
            controller: RefCell::default(),
            purpose,
            last_navigation: Cell::new(None),
            auto_retried: Cell::new(false),
            inbox_scale: Cell::new(100.),
            notify: Box::new(notify),
            _lease: lease,
            _apartment: Apartment::new()?,
        });
        let owner = Rc::downgrade(&host);
        let expected = folder.clone();
        let ready =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
                if let Some(host) = owner.upgrade() {
                    let result = (|| {
                        status?;
                        let env = env.context(crate::i18n::text("Отсутствует среда WebView2"))?;
                        controller::check_profile_folder(&env, &expected)?;
                        host.create_controller(env, slot)
                    })();
                    if result.is_err() {
                        (host.notify)(result);
                    }
                }
                Ok(())
            }));
        controller::create_environment_at(&folder, proxy, &ready)?;
        Ok(host)
    }

    fn create_controller(
        self: &Rc<Self>,
        env: ICoreWebView2Environment,
        slot: Option<AccountProfile>,
    ) -> Result<()> {
        let owner = Rc::downgrade(self);
        let ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |status, controller| {
                if let Some(host) = owner.upgrade() {
                    let result = (|| {
                        status?;
                        host.attach(
                            controller.context(crate::i18n::text("Отсутствует окно WebView2"))?,
                            slot,
                        )
                    })();
                    if result.is_err() {
                        (host.notify)(result);
                    }
                } else if let Some(ctrl) = controller {
                    unsafe {
                        let _ = ctrl.Close();
                    }
                }
                Ok(())
            },
        ));
        super::controller::create_player_controller(&env, self.parent, &ready)?;
        Ok(())
    }

    fn attach(
        self: &Rc<Self>,
        ctrl: ICoreWebView2Controller,
        slot: Option<AccountProfile>,
    ) -> Result<()> {
        let view = unsafe { ctrl.CoreWebView2()? };
        if let Some(AccountProfile::Edge(profile)) =
            slot.filter(|_| self.purpose.uses_linked_profile())
        {
            let mut pid = 0;
            unsafe {
                view.BrowserProcessId(&mut pid)?;
            }
            profile.record_webview(pid)?;
        }
        if !matches!(self.purpose, Purpose::Clear) {
            if let Ok(background) = ctrl.cast::<ICoreWebView2Controller2>() {
                unsafe {
                    background.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                        A: 255,
                        R: 14,
                        G: 14,
                        B: 16,
                    })?;
                }
            }
        }
        self.controller.replace(Some(ctrl));
        self.resize()?;
        configure_view(&view)?;
        if matches!(self.purpose, Purpose::Inbox) {
            if let Ok(view) = view.cast::<ICoreWebView2_8>() {
                unsafe {
                    view.SetIsMuted(true)?;
                }
            }
        }
        #[cfg(test)]
        if matches!(self.purpose, Purpose::Recommendations | Purpose::Inbox) {
            recommendations::tests::attach_fixture(&view, self.purpose.start_url().unwrap())?;
        }
        let mut token = 0;
        let owner = Rc::downgrade(self);
        let navigation = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let (Some(host), Some(args)) = (owner.upgrade(), args) {
                let mut uri = PWSTR::null();
                unsafe {
                    args.Uri(&mut uri)?;
                }
                let uri = CoTaskMemPWSTR::from(uri).to_string();
                if let Purpose::TelegramReader(reader) = &host.purpose {
                    if let Some(params) =
                        uri.strip_prefix("https://telegram-reader.invalid/search?")
                    {
                        unsafe {
                            args.SetCancel(true)?;
                        }
                        reader.request_search(params);
                        return Ok(());
                    }
                    if let Some(cursor) = uri
                        .strip_prefix("https://telegram-reader.invalid/history/")
                        .and_then(|s| s.parse::<u32>().ok())
                    {
                        unsafe {
                            args.SetCancel(true)?;
                        }
                        reader.request(cursor);
                        return Ok(());
                    }
                }
                let (mut clicked, mut redirected) = (BOOL::default(), BOOL::default());
                unsafe {
                    args.IsUserInitiated(&mut clicked)?;
                    args.IsRedirected(&mut redirected)?;
                }
                if !host.purpose.allows(&uri)
                    || (clicked.as_bool()
                        && !redirected.as_bool()
                        && host.purpose.preview_post(&uri))
                {
                    unsafe {
                        args.SetCancel(true)?;
                    }
                    if host.purpose.start_url().is_some() {
                        if host.purpose.preview_landing(&uri)
                            && (!clicked.as_bool() || redirected.as_bool())
                        {
                            host.last_navigation.set(None);
                            (host.notify)(Err(anyhow::anyhow!(
                                "{}",
                                crate::i18n::text(
                                    "Публичная история недоступна. Откройте Telegram Web."
                                )
                            )));
                        } else if redirected.as_bool()
                            && matches!(host.purpose, Purpose::Telegram(_))
                        {
                            host.last_navigation.set(None);
                            (host.notify)(Err(anyhow::anyhow!(
                                "{}",
                                crate::i18n::text("Недопустимый адрес сайта")
                            )));
                        } else {
                            host.open_viewer_link(&uri, clicked.as_bool());
                        }
                    }
                } else {
                    let mut id = 0;
                    unsafe {
                        args.NavigationId(&mut id)?;
                    }
                    host.last_navigation.set(Some(id));
                }
            }
            Ok(())
        }));
        let owner = Rc::downgrade(self);
        let popup = NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
            if let (Some(host), Some(view), Some(args)) = (owner.upgrade(), sender, args) {
                unsafe {
                    args.SetHandled(true)?;
                    let mut address = PWSTR::null();
                    args.Uri(&mut address)?;
                    let uri = CoTaskMemPWSTR::from(address).to_string();
                    let mut clicked = BOOL::default();
                    args.IsUserInitiated(&mut clicked)?;
                    if host.purpose.allows(&uri)
                        && !(clicked.as_bool() && host.purpose.preview_post(&uri))
                    {
                        view.Navigate(&HSTRING::from(uri))?;
                    } else if host.purpose.start_url().is_some() {
                        host.open_viewer_link(&uri, clicked.as_bool());
                    }
                }
            }
            Ok(())
        }));
        let owner = Rc::downgrade(self);
        let finished = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            if let (Some(host), Some(args)) = (owner.upgrade(), args) {
                let mut id = 0;
                unsafe {
                    args.NavigationId(&mut id)?;
                }
                if Some(id) != host.last_navigation.get() {
                    return Ok(());
                }
                let mut success = BOOL::default();
                let mut error = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                unsafe {
                    args.IsSuccess(&mut success)?;
                    args.WebErrorStatus(&mut error)?;
                }
                let mut http_status = 0;
                if matches!(&host.purpose, Purpose::Telegram(_) | Purpose::Inbox) {
                    if let Ok(detail) = args.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
                        unsafe {
                            let _ = detail.HttpStatusCode(&mut http_status);
                        }
                    }
                }
                if (!success.as_bool() || http_status >= 400)
                    && host.purpose.retryable_navigation(error, http_status)
                    && !host.auto_retried.replace(true)
                {
                    if let Err(error) = host.retry() {
                        (host.notify)(Err(error));
                    }
                } else if http_status >= 400 {
                    let site = if matches!(host.purpose, Purpose::Inbox) {
                        "Twitch"
                    } else {
                        "Telegram"
                    };
                    (host.notify)(Err(anyhow::anyhow!("{site} HTTP {http_status}")));
                } else if success.as_bool() {
                    if let Purpose::TelegramReader(reader) = &host.purpose {
                        reader.request(reader.start_cursor);
                    }
                    (host.notify)(Ok(()));
                } else if error != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                    (host.notify)(Err(anyhow::anyhow!(
                        "{}",
                        crate::i18n::format(
                            if matches!(
                                host.purpose,
                                Purpose::Telegram(_) | Purpose::TelegramReader(_)
                            ) {
                                "Страница Telegram недоступна (код {0})"
                            } else {
                                "Страница Twitch недоступна (код {0})"
                            },
                            &[error.0.to_string()]
                        )
                    )));
                }
            }
            Ok(())
        }));
        unsafe {
            view.add_NavigationStarting(&navigation, &mut token)?;
            view.add_NewWindowRequested(&popup, &mut token)?;
            view.add_NavigationCompleted(&finished, &mut token)?;
        }
        if let Some(url) = self.purpose.start_url() {
            if matches!(self.purpose, Purpose::Inbox) {
                let url = HSTRING::from(url);
                let owner = Rc::downgrade(self);
                let registered = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(
                    Box::new(move |status, _| {
                        if let Some(host) = owner.upgrade() {
                            let result = status.and_then(|_| {
                                if let Some(ctrl) = host.controller.borrow().as_ref() {
                                    unsafe { ctrl.CoreWebView2()?.Navigate(&url)? };
                                }
                                Ok(())
                            });
                            if let Err(error) = result {
                                (host.notify)(Err(error.into()));
                            }
                        }
                        Ok(())
                    }),
                );
                unsafe {
                    view.AddScriptToExecuteOnDocumentCreated(
                        &HSTRING::from(include_str!("../../assets/embed/twitch-inbox-surface.js")),
                        &registered,
                    )?;
                }
                return Ok(());
            }
            unsafe {
                view.Navigate(&HSTRING::from(url))?;
            }
            return Ok(());
        }
        let profile = unsafe { view.cast::<ICoreWebView2_13>()?.Profile()? }
            .cast::<ICoreWebView2Profile2>()?;
        let owner = Rc::downgrade(self);
        let cleared = ClearBrowsingDataCompletedHandler::create(Box::new(move |status| {
            if let Some(host) = owner.upgrade() {
                (host.notify)(status.context(crate::i18n::text(
                    "Не удалось очистить сеанс Twitch в WebView2",
                )));
            }
            Ok(())
        }));
        unsafe {
            profile.ClearBrowsingDataAll(&cleared)?;
        }
        Ok(())
    }

    pub fn resize(&self) -> Result<()> {
        if let Some(ctrl) = self.controller.borrow().as_ref() {
            if matches!(self.purpose, Purpose::Recommendations) {
                unsafe {
                    // Keep the document active for Twitch's lazy-loaded shelves.
                    // The WebView is clipped outside its parent and cannot cover the UI.
                    ctrl.SetBounds(RECT {
                        left: -1920,
                        top: 0,
                        right: 0,
                        bottom: 1080,
                    })?;
                    ctrl.SetIsVisible(true)?;
                    if let Ok(view) = ctrl.CoreWebView2()?.cast::<ICoreWebView2_8>() {
                        view.SetIsMuted(true)?;
                    }
                }
                return Ok(());
            }
            let mut rect = RECT::default();
            unsafe {
                GetClientRect(self.parent, &mut rect)?;
                if matches!(self.purpose, Purpose::Inbox) {
                    // Keep Twitch's desktop navigation while clipping the view
                    // to the actual panel in the parent window.
                    let width = rect.right.max(1);
                    rect.right = width.saturating_mul(3).max(1850);
                    let percent = 100. * width as f32 / rect.right as f32;
                    self.inbox_scale.set(percent);
                    ctrl.CoreWebView2()?.ExecuteScript(
                        &HSTRING::from(format!("window.streamPlayerResizeInbox?.({percent})")),
                        None,
                    )?;
                }
                ctrl.SetBounds(rect)?;
                ctrl.NotifyParentWindowPositionChanged()?;
                ctrl.SetIsVisible(self.parent_visible())?;
            }
        }
        Ok(())
    }

    fn parent_visible(&self) -> bool {
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.parent.0) != 0 }
    }

    fn open_viewer_link(&self, uri: &str, clicked: bool) {
        if !clicked || matches!(self.purpose, Purpose::Recommendations) {
            return;
        }
        let Ok(url) = Url::parse(uri) else { return };
        if !is_web_link(&url) {
            return;
        }
        if matches!(self.purpose, Purpose::Inbox)
            && url.host_str() == Some("www.twitch.tv")
            && url.path().starts_with("/settings")
        {
            return;
        }
        if let Purpose::TelegramReader(reader) = &self.purpose {
            reader.open_link(url);
        } else if url.scheme() == "https"
            || matches!(&self.purpose, Purpose::Telegram(start) if start.host_str() == Some("t.me"))
        {
            if let Err(error) = open_web_link(&url) {
                (self.notify)(Err(error));
            }
        }
    }

    fn retry(&self) -> Result<()> {
        let url = self
            .purpose
            .start_url()
            .context(crate::i18n::text("Нет открытой страницы Twitch"))?;
        let controller = self.controller.borrow();
        let controller = controller
            .as_ref()
            .context(crate::i18n::text("Окно Twitch ещё загружается"))?;
        unsafe {
            controller.CoreWebView2()?.Navigate(&HSTRING::from(url))?;
        }
        Ok(())
    }
}

fn configure_view(view: &ICoreWebView2) -> Result<()> {
    let settings = unsafe { view.Settings()? };
    unsafe {
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
            settings4.SetIsPasswordAutosaveEnabled(false)?;
        }
    }
    Ok(())
}

fn twitch_page(uri: &str) -> bool {
    Url::parse(uri).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && matches!(
                url.host_str(),
                Some("www.twitch.tv" | "twitch.tv" | "subs.twitch.tv")
            )
            && !matches!(url.path().trim_end_matches('/'), "/login" | "/signup")
    })
}

impl Drop for AccountView {
    fn drop(&mut self) {
        if let Some(controller) = self.controller.take() {
            unsafe {
                let _ = controller.Close();
            }
        }
    }
}

#[cfg(test)]
mod profile_test;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn telegram_viewer_keeps_preview_and_web_client_navigation_scoped() {
        let channel =
            TelegramChannel::from_link(&Url::parse("https://t.me/example").unwrap()).unwrap();
        let preview = Purpose::Telegram(channel.page(false));
        assert!(preview.allows("https://t.me/s/example?before=30"));
        assert!(preview.allows("https://t.me/s/example/24"));
        assert!(preview.allows("https://t.me/s/Example/24"));
        assert!(preview.preview_post("https://t.me/s/Example/24"));
        assert!(!preview.preview_post("https://t.me/s/example?before=30"));
        assert!(!preview.preview_post("https://t.me/s/another/24"));
        assert!(preview.preview_landing("https://t.me/example"));
        for link in [
            "https://t.me/example",
            "https://t.me/s/example2",
            "https://www.twitch.tv",
            "https://web.telegram.org/k/",
            "https://t.me.evil.example/s/example",
            "tg://resolve?domain=example",
        ] {
            assert!(!preview.allows(link));
        }
        let client = Purpose::Telegram(channel.page(true));
        assert!(client.retryable_navigation(COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT, 0));
        assert!(client.retryable_navigation(COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN, 503));
        assert!(!client.retryable_navigation(COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT, 403));
        assert!(
            !client.retryable_navigation(COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID, 0)
        );
        assert!(!preview.retryable_navigation(COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT, 0));
        assert!(client.allows("https://web.telegram.org/k/#@example"));
        assert!(!client.allows("https://web.telegram.org.example/k/"));
        assert!(!client.allows("https://t.me/s/example"));
        let reader = Purpose::TelegramReader(
            crate::telegram::reader::Reader::new(&channel, 0, Default::default()).unwrap(),
        );
        assert!(reader.allows(reader.start_url().unwrap()));
        assert!(!reader.allows("data:text/html;base64,OTHER"));
        assert!(!reader.allows("https://api.microlink.io/"));
        assert!(!reader.allows("https://web.telegram.org/"));
    }
    #[test]
    fn viewer_only_navigates_to_twitch_pages() {
        assert!(twitch_page("https://www.twitch.tv/drops/inventory"));
        for uri in [
            "https://www.twitch.tv/login",
            "https://id.twitch.tv/oauth2/authorize",
            "https://www.twitch.tv.example.org",
            "https://www.twitch.tv@evil.example",
            "http://www.twitch.tv/login",
            "https://id.twitch.tv:444",
            "file:///C:/",
        ] {
            assert!(!twitch_page(uri));
        }
    }
}
