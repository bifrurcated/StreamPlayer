use super::*;
use std::{
    fs,
    path::{Path, PathBuf},
};
use webview2_com::{
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler,
};
use windows::{
    core::{Interface, BOOL, PCWSTR, PWSTR},
    Win32::UI::WindowsAndMessaging::GetClientRect,
};

const DARK_BACKGROUND: COREWEBVIEW2_COLOR = COREWEBVIEW2_COLOR {
    A: 255,
    R: 14,
    G: 14,
    B: 16,
};

pub(super) fn create_player_controller(
    env: &ICoreWebView2Environment,
    parent: HWND,
    callback: &ICoreWebView2CreateCoreWebView2ControllerCompletedHandler,
) -> windows::core::Result<()> {
    if let Ok(options_env) = env.cast::<ICoreWebView2Environment10>() {
        let options = unsafe { options_env.CreateCoreWebView2ControllerOptions()? };
        if let Ok(background) = options.cast::<ICoreWebView2ControllerOptions3>() {
            // Set the color before the WebView paints its first frame.
            unsafe {
                background.SetDefaultBackgroundColor(DARK_BACKGROUND)?;
                return options_env
                    .CreateCoreWebView2ControllerWithOptions(parent, &options, callback);
            }
        }
    }
    unsafe { env.CreateCoreWebView2Controller(parent, callback) }
}

fn twitch_login_link(uri: &str) -> bool {
    url::Url::parse(uri).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && matches!(
                url.host_str(),
                Some("www.twitch.tv" | "twitch.tv" | "passport.twitch.tv")
            )
            && matches!(url.path().trim_end_matches('/'), "/login" | "/signup")
    })
}

#[cfg(test)]
mod login_tests {
    use super::twitch_login_link;

    #[test]
    fn only_twitch_sign_in_links_trigger_the_account_action() {
        assert!(twitch_login_link(
            "https://www.twitch.tv/login?redirect=%2Fgrimmi"
        ));
        assert!(twitch_login_link("https://twitch.tv/signup/"));
        for other in [
            "https://www.twitch.tv/grimmi",
            "https://example.org/login",
            "https://www.twitch.tv@example.org/login",
            "http://www.twitch.tv/login",
        ] {
            assert!(!twitch_login_link(other));
        }
    }
}

pub(super) fn profile_folder(slot: Option<AccountProfile>) -> Result<PathBuf> {
    let directory = match slot {
        Some(AccountProfile::Edge(edge)) => return edge.path(),
        None => "WebGuest",
        Some(AccountProfile::A) => "WebAccountA",
        Some(AccountProfile::B) => "WebAccountB",
    };
    Ok(crate::app_data::local()
        .context(crate::i18n::text("Не найден профиль Windows"))?
        .join(directory))
}

pub(crate) fn check_profile(
    env: &ICoreWebView2Environment,
    slot: Option<AccountProfile>,
) -> Result<()> {
    check_profile_folder(env, &profile_folder(slot)?)
}

pub(super) fn check_profile_folder(env: &ICoreWebView2Environment, expected: &Path) -> Result<()> {
    let mut actual = PWSTR::null();
    unsafe {
        env.cast::<ICoreWebView2Environment7>()?
            .UserDataFolder(&mut actual)?;
    }
    let actual = CoTaskMemPWSTR::from(actual).to_string();
    ensure!(fs::canonicalize(actual)? == fs::canonicalize(expected)?,
        "{}", crate::i18n::text("WebView2 использует переопределённую папку данных. Для входа нужен отдельный профиль Stream Player"));
    Ok(())
}

pub(crate) fn create_environment(
    slot: Option<AccountProfile>,
    callback: &ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler,
) -> Result<()> {
    create_environment_at(&profile_folder(slot)?, None, callback)
}

pub(super) fn create_environment_at(
    profile: &Path,
    proxy: Option<&str>,
    callback: &ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler,
) -> Result<()> {
    fs::create_dir_all(profile)
        .context(crate::i18n::text("Не удалось создать профиль WebView2"))?;
    let options: Option<ICoreWebView2EnvironmentOptions> = proxy.map(|proxy| {
        let options = webview2_com::CoreWebView2EnvironmentOptions::default();
        unsafe {
            options
                .set_additional_browser_arguments(format!("--proxy-server={proxy} --disable-quic"));
        }
        options.into()
    });
    unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &HSTRING::from(profile.as_os_str()), options.as_ref(), callback) }
            .context(crate::i18n::text("Не удалось запустить Microsoft Edge WebView2. Проверьте установку WebView2 Evergreen Runtime"))
}

impl Host {
    pub(super) fn start_browser(self: &Rc<Self>) -> Result<()> {
        let owner = Rc::downgrade(self);
        let callback = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |result, environment| {
                if let Some(host) = owner.upgrade() {
                    let result = (|| -> Result<()> {
                        result.context(crate::i18n::text(
                            "Не удалось открыть Microsoft Edge WebView2 Runtime",
                        ))?;
                        host.start_controller(
                            environment
                                .context(crate::i18n::text("WebView2 не вернул окружение"))?,
                        )
                    })();
                    if let Err(e) = result {
                        host.fail(format!("{e:#}"));
                    }
                }
                Ok(())
            },
        ));
        create_environment(self.profile, &callback)
    }

    fn start_controller(self: &Rc<Self>, env: ICoreWebView2Environment) -> Result<()> {
        check_profile(&env, self.profile)?;
        let owner = Rc::downgrade(self);
        let cb = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                if let Some(host) = owner.upgrade() {
                    let result = (|| -> Result<()> {
                        result.context(crate::i18n::text("Не удалось создать окно WebView2"))?;
                        host.attach(
                            controller
                                .context(crate::i18n::text("WebView2 не вернул контроллер"))?,
                        )
                    })();
                    if let Err(e) = result {
                        host.fail(format!("{e:#}"));
                    }
                } else if let Some(ctrl) = controller {
                    unsafe {
                        let _ = ctrl.Close();
                    }
                }
                Ok(())
            },
        ));
        create_player_controller(&env, self.parent, &cb)?;
        Ok(())
    }

    fn attach(self: &Rc<Self>, controller: ICoreWebView2Controller) -> Result<()> {
        if let Ok(background) = controller.cast::<ICoreWebView2Controller2>() {
            unsafe { background.SetDefaultBackgroundColor(DARK_BACKGROUND)? };
        }
        let view = unsafe { controller.CoreWebView2()? };
        let mut pid = 0;
        unsafe {
            view.BrowserProcessId(&mut pid)?;
            if let Some(AccountProfile::Edge(profile)) = self.profile {
                profile.record_webview(pid)?;
            }
            let settings = view.Settings()?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetIsStatusBarEnabled(false)?;
        }
        self.register_handlers(&view)?;
        self.browser.replace(Some(Browser {
            controller,
            view: view.clone(),
            pid,
            low_memory: Cell::new(false),
        }));
        self.layout()?;
        diagnostics::log(json!({"event":"web-controller","pid":pid}));
        let weak = Rc::downgrade(self);
        let registered = webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(
            Box::new(move |result, _| {
                if let Some(host) = weak.upgrade() {
                    if result.is_err() {
                        host.emit(PlayerEvent::Error(
                            crate::i18n::text("Не удалось включить 7TV в веб-чате").into(),
                        ));
                    }
                    if let Some(view) = host.view() {
                        if let Err(e) = unsafe { view.Navigate(&HSTRING::from(host.page.url())) } {
                            host.fail(crate::i18n::format(
                                "Не удалось открыть плеер: {0}",
                                &[e.to_string()],
                            ));
                        }
                    }
                }
                Ok(())
            }),
        );
        unsafe {
            view.AddScriptToExecuteOnDocumentCreated(
                &HSTRING::from(concat!(
                    include_str!("../../assets/embed-dark.js"),
                    "\n",
                    include_str!("../../assets/seven-chat.js")
                )),
                &registered,
            )?;
        }
        Ok(())
    }

    fn register_handlers(self: &Rc<Self>, view: &ICoreWebView2) -> Result<()> {
        let mut token = 0_i64;
        let weak = Rc::downgrade(self);
        let message = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let (Some(host), Some(args)) = (weak.upgrade(), args) else {
                return Ok(());
            };
            let mut source = PWSTR::null();
            unsafe { args.Source(&mut source)? };
            if !host.trusted_page(&CoTaskMemPWSTR::from(source).to_string()) {
                return Ok(());
            }
            let mut content = PWSTR::null();
            unsafe { args.WebMessageAsJson(&mut content)? };
            let content = CoTaskMemPWSTR::from(content).to_string();
            if let Ok(msg) = serde_json::from_str::<Value>(&content) {
                if let Err(e) = host.page_message(msg) {
                    host.emit(PlayerEvent::Error(format!("{e:#}")));
                }
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let navigation = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let (Some(host), Some(args)) = (weak.upgrade(), args) else {
                return Ok(());
            };
            let mut uri = PWSTR::null();
            unsafe {
                args.Uri(&mut uri)?;
            }
            let uri = CoTaskMemPWSTR::from(uri).to_string();
            if host.trusted_page(&uri) {
                host.bridge_ready.set(false);
                if let Some(s) = host.selected.borrow_mut().as_mut() {
                    s.ready = false;
                }
            } else {
                // The native bridge only belongs to the wrapper. User-initiated
                // links such as "Watch on Twitch" may leave via the default browser.
                unsafe {
                    args.SetCancel(true)?;
                }
                let mut clicked = BOOL::default();
                unsafe {
                    args.IsUserInitiated(&mut clicked)?;
                }
                if clicked.as_bool() && twitch_login_link(&uri) {
                    host.emit(PlayerEvent::OpenViewerChat);
                } else if clicked.as_bool()
                    && url::Url::parse(&uri).is_ok_and(|u| u.scheme() == "https")
                {
                    host.ctx.open_url(egui::OpenUrl::new_tab(uri));
                    host.ctx.request_repaint();
                }
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let popup = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
            if let (Some(host), Some(args)) = (weak.upgrade(), args) {
                let mut uri = PWSTR::null();
                unsafe { args.Uri(&mut uri)? };
                if twitch_login_link(&CoTaskMemPWSTR::from(uri).to_string()) {
                    let mut clicked = BOOL::default();
                    unsafe {
                        args.SetHandled(true)?;
                        args.IsUserInitiated(&mut clicked)?;
                    }
                    if clicked.as_bool() {
                        host.emit(PlayerEvent::OpenViewerChat);
                    }
                }
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let finished = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            let (Some(host), Some(args)) = (weak.upgrade(), args) else {
                return Ok(());
            };
            let mut success = BOOL::default();
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
            unsafe {
                args.IsSuccess(&mut success)?;
                args.WebErrorStatus(&mut status)?;
            }
            if !success.as_bool() && status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                host.fail(crate::i18n::format(
                    "WebView2 не загрузил страницу плеера (код {0})",
                    &[status.0.to_string()],
                ));
            }
            Ok(())
        }));
        let weak = Rc::downgrade(self);
        let crash = ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let (Some(host), Some(args)) = (weak.upgrade(), args) else {
                return Ok(());
            };
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            unsafe {
                args.ProcessFailedKind(&mut kind)?;
            }
            if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                || host.surface == Surface::Chat
                    && matches!(
                        kind,
                        COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED
                            | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE
                    )
            {
                host.fail(if host.surface == Surface::Chat {
                    crate::i18n::text("WebView2 потерял подключение к чату").to_owned()
                } else {
                    crate::i18n::text(
                        "Процесс WebView2 завершился. Откройте канал или запись повторно.",
                    )
                    .to_owned()
                });
            }
            Ok(())
        }));
        unsafe {
            view.add_WebMessageReceived(&message, &mut token)?;
            view.add_NavigationStarting(&navigation, &mut token)?;
            view.add_NewWindowRequested(&popup, &mut token)?;
            view.add_NavigationCompleted(&finished, &mut token)?;
            view.add_ProcessFailed(&crash, &mut token)?;
        }
        Ok(())
    }

    fn trusted_page(&self, url: &str) -> bool {
        self.page.url() == url.split_once('#').map_or(url, |(doc, _)| doc)
    }

    pub(super) fn layout(&self) -> Result<()> {
        let inactive = self.minimized.get() || !self.visible.get();
        let (ctrl, changed_view) = {
            let browser = self.browser.borrow();
            let Some(browser) = browser.as_ref() else {
                return Ok(());
            };
            let changed = browser.low_memory.replace(inactive) != inactive;
            (
                browser.controller.clone(),
                changed.then(|| browser.view.clone()),
            )
        };
        if let Some(view) = changed_view {
            // A memory hint leaves the Twitch SDK and audio running. Older
            // runtimes can still play normally without this optional interface.
            let level = if inactive {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            };
            let applied = view
                .cast::<ICoreWebView2_19>()
                .and_then(|v| unsafe { v.SetMemoryUsageTargetLevel(level) })
                .is_ok();
            diagnostics::log(json!({"event":"web-memory-target","low":inactive,"applied":applied}));
        }
        if !self.minimized.get() || self.bounds.get().is_none() {
            let mut rect = RECT::default();
            unsafe { GetClientRect(self.parent, &mut rect) }?;
            if self.bounds.get() != Some(rect) {
                unsafe {
                    ctrl.SetBounds(rect)?;
                }
                self.bounds.set(Some(rect));
            }
        }
        // Windows handles minimizing the parent. The SDK alone handles
        // media pause/resume so it can finish both commands asynchronously.
        unsafe { ctrl.SetIsVisible(self.visible.get()) }?;
        Ok(())
    }
    pub(super) fn close_browser(&self) {
        self.bridge_ready.set(false);
        self.bounds.set(None);
        if let Some(browser) = self.browser.take() {
            unsafe {
                let _ = browser.controller.Close();
            }
        }
    }
}
