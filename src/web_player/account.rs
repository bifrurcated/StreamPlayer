use super::{controller::create_environment, AccountProfile, Apartment, HWND, RECT};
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
    Viewer(TwitchPage),
}

/// Account pages have no script injection, native bridge or player callbacks.
pub(crate) struct AccountView {
    parent: HWND,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    purpose: Purpose,
    last_navigation: Cell<Option<u64>>,
    auto_retried: Cell<bool>,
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
        let lease = match (&purpose, slot) {
            (Purpose::Viewer(_), Some(AccountProfile::Edge(profile))) => {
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
        if let (Purpose::Viewer(_), Some(AccountProfile::Edge(profile))) = (&self.purpose, slot) {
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
        let mut token = 0;
        let owner = Rc::downgrade(self);
        let navigation = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let (Some(host), Some(args)) = (owner.upgrade(), args) {
                let mut uri = PWSTR::null();
                unsafe {
                    args.Uri(&mut uri)?;
                }
                let uri = CoTaskMemPWSTR::from(uri).to_string();
                if !twitch_page(&uri) {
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
                    if twitch_page(&uri) {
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
                if success.as_bool() {
                    (host.notify)(Ok(()));
                } else if error == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
                    && !host.auto_retried.replace(true)
                {
                    if let Err(error) = host.retry() {
                        (host.notify)(Err(error));
                    }
                } else if error != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                    (host.notify)(Err(anyhow::anyhow!(
                        "{}",
                        crate::i18n::format(
                            "Страница Twitch недоступна (код {0})",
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
            let mut rect = RECT::default();
            unsafe {
                GetClientRect(self.parent, &mut rect)?;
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

    fn retry(&self) -> Result<()> {
        let url = match &self.purpose {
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
            && matches!(url.host_str(), Some("www.twitch.tv" | "twitch.tv" | "subs.twitch.tv"))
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
