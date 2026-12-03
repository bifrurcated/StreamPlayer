use super::{controller::create_environment, AccountProfile, Apartment, HWND, RECT};
use crate::services::WebAuthorization;
use crate::twitch_page::TwitchPage;
use anyhow::{Context, Result};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use url::Url;
use webview2_com::{
    ClearBrowsingDataCompletedHandler, CoTaskMemPWSTR,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
};
use windows::{
    core::{Interface, BOOL, HSTRING, PWSTR},
    Win32::UI::WindowsAndMessaging::GetClientRect,
};

enum Purpose {
    Clear,
    Login(WebAuthorization),
    Viewer(TwitchPage),
}

/// Account pages have no script injection, native bridge or player callbacks.
pub(crate) struct AccountView {
    parent: HWND,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    purpose: Purpose,
    last_navigation: Cell<Option<u64>>,
    auto_retried: Cell<bool>,
    retry_needed: Cell<bool>,
    login_pending: Cell<bool>,
    login_ready: Cell<bool>,
    notify: Box<dyn Fn(Result<()>)>,
    _lease: Option<std::fs::File>,
    _apartment: Apartment,
}

impl AccountView {
    pub fn open(
        parent: isize,
        slot: AccountProfile,
        authorization: Option<WebAuthorization>,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::start(
            parent,
            Some(slot),
            authorization.map_or(Purpose::Clear, Purpose::Login),
            notify,
        )
    }

    pub fn open_page(
        parent: isize,
        slot: AccountProfile,
        page: TwitchPage,
        notify: impl Fn(Result<()>) + 'static,
    ) -> Result<Rc<Self>> {
        Self::open_viewer(parent, Some(slot), page, notify)
    }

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
        let lease = match (&purpose, slot) {
            (Purpose::Viewer(_) | Purpose::Login(_), Some(AccountProfile::Edge(profile))) => {
                Some(profile.webview_lease()?)
            }
            _ => None,
        };
        let host = Rc::new(Self {
            parent: HWND(parent as *mut _),
            controller: RefCell::default(),
            purpose,
            last_navigation: Cell::new(None),
            auto_retried: Cell::new(false),
            retry_needed: Cell::new(false),
            login_pending: Cell::new(false),
            login_ready: Cell::new(false),
            notify: Box::new(notify),
            _lease: lease,
            _apartment: Apartment::new()?,
        });
        let owner = Rc::downgrade(&host);
        let ready =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
                if let Some(host) = owner.upgrade() {
                    let result = (|| {
                        status?;
                        let env = env.context(crate::i18n::text("Отсутствует среда WebView2"))?;
                        super::controller::check_profile(&env, slot)?;
                        host.create_controller(env, slot)
                    })();
                    if result.is_err() {
                        (host.notify)(result);
                    }
                }
                Ok(())
            }));
        create_environment(slot, &ready)?;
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
        if let (Purpose::Viewer(_) | Purpose::Login(_), Some(AccountProfile::Edge(profile))) =
            (&self.purpose, slot)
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
        let settings = unsafe { view.Settings()? };
        unsafe {
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetAreHostObjectsAllowed(false)?;
            if matches!(self.purpose, Purpose::Login(_)) {
                settings.SetAreDevToolsEnabled(false)?;
                settings.SetAreDefaultContextMenusEnabled(false)?;
                settings.SetIsStatusBarEnabled(false)?;
                settings.SetIsBuiltInErrorPageEnabled(false)?;
                if let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>() {
                    settings3.SetAreBrowserAcceleratorKeysEnabled(false)?;
                }
            }
            if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
                settings4.SetIsPasswordAutosaveEnabled(false)?;
            }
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
                if host.handle_redirect(&uri) || !twitch_page(&uri) {
                    unsafe {
                        args.SetCancel(true)?;
                    }
                    if matches!(host.purpose, Purpose::Viewer(_)) {
                        let mut clicked = BOOL::default();
                        unsafe {
                            args.IsUserInitiated(&mut clicked)?;
                        }
                        host.open_viewer_link(&uri, clicked.as_bool());
                    }
                } else {
                    let mut id = 0;
                    unsafe {
                        args.NavigationId(&mut id)?;
                    }
                    host.last_navigation.set(Some(id));
                    host.retry_needed.set(false);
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
                    if !host.handle_redirect(&uri) && twitch_page(&uri) {
                        view.Navigate(&HSTRING::from(uri))?;
                    } else if matches!(host.purpose, Purpose::Viewer(_)) {
                        let mut clicked = BOOL::default();
                        args.IsUserInitiated(&mut clicked)?;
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
                if !success.as_bool() && error == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED {
                    if host.auto_retried.replace(true) {
                        host.retry_needed.set(true);
                    } else if let Err(e) = host.retry() {
                        (host.notify)(Err(e));
                    }
                } else if !success.as_bool()
                    && error != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
                {
                    (host.notify)(Err(anyhow::anyhow!(
                        "{}",
                        crate::i18n::format(
                            "Страница Twitch недоступна (код {0})",
                            &[(error.0).to_string()]
                        )
                    )));
                } else if success.as_bool() {
                    if matches!(host.purpose, Purpose::Viewer(_)) {
                        (host.notify)(Ok(()));
                    } else {
                        host.login_ready.set(true);
                    }
                }
            }
            Ok(())
        }));
        unsafe {
            view.add_NavigationStarting(&navigation, &mut token)?;
            view.add_NewWindowRequested(&popup, &mut token)?;
            view.add_NavigationCompleted(&finished, &mut token)?;
        }
        if let Purpose::Viewer(page) = &self.purpose {
            unsafe {
                view.Navigate(&HSTRING::from(page.as_str()))?;
            }
            return Ok(());
        }
        let profile = unsafe { view.cast::<ICoreWebView2_13>()?.Profile()? }
            .cast::<ICoreWebView2Profile2>()?;
        let owner = Rc::downgrade(self);
        let cleared = ClearBrowsingDataCompletedHandler::create(Box::new(move |status| {
            if let Some(host) = owner.upgrade() {
                let result = (|| -> Result<()> {
                    status.context(crate::i18n::text(
                        "Не удалось очистить сеанс Twitch в WebView2",
                    ))?;
                    if matches!(host.purpose, Purpose::Login(_)) {
                        host.login_pending.set(true);
                        host.start_visible_login()?;
                    }
                    Ok(())
                })();
                if result.is_err() || matches!(host.purpose, Purpose::Clear) {
                    (host.notify)(result);
                }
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
            let mut rect = RECT::default();
            unsafe {
                GetClientRect(self.parent, &mut rect)?;
                ctrl.SetBounds(rect)?;
                ctrl.NotifyParentWindowPositionChanged()?;
                ctrl.SetIsVisible(self.parent_visible())?;
            }
        }
        self.start_visible_login()
    }

    fn parent_visible(&self) -> bool {
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.parent.0) != 0 }
    }

    fn start_visible_login(&self) -> Result<()> {
        if self.login_pending.get() && self.parent_visible() {
            self.login_pending.set(false);
            self.retry()?;
        }
        Ok(())
    }

    fn handle_redirect(&self, uri: &str) -> bool {
        matches!(&self.purpose, Purpose::Login(auth) if auth.handle_redirect(uri))
    }

    fn open_viewer_link(&self, uri: &str, clicked: bool) {
        if clicked {
            if let Ok(url) = Url::parse(uri) {
                if url.scheme() == "https" {
                    if let Err(error) = crate::twitch_page::open_https_link(&url) {
                        (self.notify)(Err(error));
                    }
                }
            }
        }
    }

    pub fn login_ready(&self) -> bool {
        self.login_ready.get()
    }

    pub fn login_surface_created(&self) -> bool {
        self.controller.borrow().is_some()
    }

    pub fn retry_needed(&self) -> bool {
        self.retry_needed.get()
    }

    pub fn retry(&self) -> Result<()> {
        let url = match &self.purpose {
            Purpose::Login(auth) => auth.url.as_str(),
            Purpose::Viewer(page) => page.as_str(),
            Purpose::Clear => {
                anyhow::bail!("{}", crate::i18n::text("Нет открытой страницы Twitch"))
            }
        };
        let controller = self.controller.borrow();
        let controller = controller
            .as_ref()
            .context(crate::i18n::text("Окно Twitch ещё загружается"))?;
        unsafe {
            controller.CoreWebView2()?.Navigate(&HSTRING::from(url))?;
        }
        self.login_ready.set(false);
        self.retry_needed.set(false);
        Ok(())
    }
}

fn twitch_page(uri: &str) -> bool {
    Url::parse(uri).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && matches!(
                url.host_str(),
                Some("www.twitch.tv" | "twitch.tv" | "id.twitch.tv" | "passport.twitch.tv")
            )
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
    fn authorization_only_navigates_to_twitch() {
        assert!(twitch_page("https://www.twitch.tv/login"));
        assert!(twitch_page("https://id.twitch.tv/oauth2/authorize"));
        for uri in [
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
