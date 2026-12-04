use super::{check_wait, REDIRECT};
use crate::{
    edge_login::EdgeProfile,
    services::AccountProfile,
    web_player::{check_profile, create_environment, Apartment},
};
use anyhow::{anyhow, Context, Result};
use std::{
    ptr::{null, null_mut},
    sync::{
        atomic::AtomicBool,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    time::Instant,
};
use url::Url;
use webview2_com::{
    wait_with_pump, AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoTaskMemPWSTR,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler,
};
use windows::core::{w, Interface, HSTRING, PWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::{
    Foundation::{HWND as RawWindow, LPARAM, LRESULT, WAIT_FAILED, WPARAM},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, GetClientRect, IsWindow,
            MsgWaitForMultipleObjectsEx, PeekMessageW, PostQuitMessage, ShowWindow,
            TranslateMessage, CW_USEDEFAULT, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
            SW_SHOW, WM_CLOSE, WM_QUIT, WM_SIZE, WS_CAPTION, WS_CLIPCHILDREN, WS_SYSMENU,
            WS_THICKFRAME,
        },
    },
};

const LOGIN_FILTER: &str = include_str!("../../../assets/twitch-login.js");

pub(super) fn authorize(
    url: Url,
    state: String,
    cancelled: &AtomicBool,
    profile: EdgeProfile,
    owner: isize,
) -> Result<String> {
    login_window(
        url,
        Url::parse(REDIRECT)?,
        state,
        cancelled,
        profile,
        owner,
        trusted_twitch_page,
    )
}

fn login_window(
    url: Url,
    redirect: Url,
    state: String,
    cancelled: &AtomicBool,
    profile: EdgeProfile,
    owner: isize,
    allowed: impl Fn(&Url) -> bool + 'static,
) -> Result<String> {
    let started = Instant::now();
    check_wait(cancelled, started)?;
    let _apartment = Apartment::new()?;
    let _lease = profile.webview_lease()?;
    let environment = profile_environment(profile)?;
    let window = LoginWindow::new(&environment, owner)?;
    let view = unsafe { window.controller.CoreWebView2()? };
    let settings = unsafe { view.Settings()? };
    let mut pid = 0;
    unsafe {
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        if let Ok(settings) = settings.cast::<ICoreWebView2Settings4>() {
            settings.SetIsPasswordAutosaveEnabled(false)?;
            settings.SetIsGeneralAutofillEnabled(false)?;
        }
        view.BrowserProcessId(&mut pid)?;
    }
    profile.record_webview(pid)?;

    let (tx, rx) = mpsc::sync_channel(1);
    let allows_navigation = std::rc::Rc::new(move |address: PWSTR| {
        Url::parse(&CoTaskMemPWSTR::from(address).to_string())
            .ok()
            .filter(|url| !handled_callback(url, &redirect, &state, &tx) && allowed(url))
    });
    let allows = allows_navigation.clone();
    let navigation = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let mut uri = PWSTR::null();
            unsafe {
                args.Uri(&mut uri)?;
                if allows(uri).is_none() {
                    args.SetCancel(true)?;
                }
            }
        }
        Ok(())
    }));
    let popup = NewWindowRequestedEventHandler::create(Box::new(move |view, args| {
        if let (Some(view), Some(args)) = (view, args) {
            let mut uri = PWSTR::null();
            unsafe {
                args.SetHandled(true)?;
                args.Uri(&mut uri)?;
                if let Some(url) = allows_navigation(uri) {
                    view.Navigate(&HSTRING::from(url.as_str()))?;
                }
            }
        }
        Ok(())
    }));
    let (script_tx, script_rx) = mpsc::channel();
    let registered =
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |status, _| {
            let _ = script_tx.send(status);
            Ok(())
        }));
    unsafe {
        view.add_NavigationStarting(&navigation, &mut 0)?;
        view.add_NewWindowRequested(&popup, &mut 0)?;
        view.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(LOGIN_FILTER), &registered)?;
    }
    wait_with_pump(script_rx)??;
    check_wait(cancelled, started)?;
    unsafe {
        view.Navigate(&HSTRING::from(url.as_str()))?;
        ShowWindow(window.hwnd, SW_SHOW);
    }

    window.wait_for_callback(rx, cancelled, started)
}

struct LoginWindow {
    hwnd: RawWindow,
    controller: ICoreWebView2Controller,
}

impl LoginWindow {
    fn new(environment: &ICoreWebView2Environment, owner: isize) -> Result<Self> {
        let title = HSTRING::from(crate::i18n::text("Вход в Twitch"));
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC").as_ptr(),
                title.as_ptr(),
                WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                900,
                700,
                owner as RawWindow,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error())
                .context(crate::i18n::text("Отсутствует окно WebView2"));
        }
        let (tx, rx) = mpsc::channel();
        let ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |status, controller| {
                let _ = tx.send(status.map(|_| controller));
                Ok(())
            },
        ));
        let controller = (|| -> Result<_> {
            unsafe { environment.CreateCoreWebView2Controller(HWND(hwnd), &ready)? };
            wait_with_pump(rx)??.context(crate::i18n::text("Отсутствует окно WebView2"))
        })();
        let window = match controller {
            Ok(controller) => Self { hwnd, controller },
            Err(error) => {
                unsafe { DestroyWindow(hwnd) };
                return Err(error);
            }
        };
        let data = Interface::as_raw(&window.controller) as usize;
        if unsafe { SetWindowSubclass(hwnd, Some(login_messages), 0, data) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        unsafe {
            fit_controller(hwnd, &window.controller)?;
            window.controller.SetIsVisible(true)?;
        }
        Ok(window)
    }

    fn wait_for_callback(
        &self,
        rx: Receiver<Result<String>>,
        cancelled: &AtomicBool,
        started: Instant,
    ) -> Result<String> {
        loop {
            check_wait(cancelled, started)?;
            match rx.try_recv() {
                Ok(result) => return result,
                Err(TryRecvError::Disconnected) => return Err(window_closed()),
                Err(TryRecvError::Empty) => (),
            }
            unsafe {
                if IsWindow(self.hwnd) == 0 {
                    return Err(window_closed());
                }
                let mut msg: MSG = std::mem::zeroed();
                if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        return Err(window_closed());
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                } else if MsgWaitForMultipleObjectsEx(
                    0,
                    null(),
                    100,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                ) == WAIT_FAILED
                {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
        }
    }
}

impl Drop for LoginWindow {
    fn drop(&mut self) {
        unsafe {
            RemoveWindowSubclass(self.hwnd, Some(login_messages), 0);
            let _ = self.controller.Close();
            DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn login_messages(
    hwnd: RawWindow,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass: usize,
    data: usize,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            PostQuitMessage(0);
            return 0;
        }
        WM_SIZE => {
            // LoginWindow keeps the controller alive for the lifetime of this subclass.
            if let Some(controller) = ICoreWebView2Controller::from_raw_borrowed(&(data as *mut _))
            {
                let _ = fit_controller(hwnd, controller);
            }
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(login_messages), subclass);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

unsafe fn fit_controller(
    hwnd: RawWindow,
    controller: &ICoreWebView2Controller,
) -> windows::core::Result<()> {
    let mut rect = std::mem::zeroed();
    if GetClientRect(hwnd, &mut rect) == 0 {
        return Err(windows::core::Error::from_thread());
    }
    controller.SetBounds(RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    })
}

fn window_closed() -> anyhow::Error {
    anyhow!("{}", crate::i18n::text("Окно входа закрыто"))
}

fn profile_environment(profile: EdgeProfile) -> Result<ICoreWebView2Environment> {
    let slot = Some(AccountProfile::Edge(profile));
    let (tx, rx) = mpsc::channel();
    let ready =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
            let _ = tx.send(status.map(|_| env));
            Ok(())
        }));
    create_environment(slot, &ready)?;
    let environment =
        wait_with_pump(rx)??.context(crate::i18n::text("Отсутствует среда WebView2"))?;
    check_profile(&environment, slot)?;
    Ok(environment)
}

fn trusted_twitch_page(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some("www.twitch.tv" | "twitch.tv" | "id.twitch.tv" | "passport.twitch.tv")
        )
}

fn handled_callback(
    address: &Url,
    redirect: &Url,
    state: &str,
    tx: &SyncSender<Result<String>>,
) -> bool {
    let mut destination = address.clone();
    destination.set_query(None);
    destination.set_fragment(None);
    if &destination != redirect {
        return false;
    }
    if let Some(result) = callback_code(address, state) {
        let _ = tx.try_send(result);
    }
    true
}

fn callback_code(address: &Url, expected_state: &str) -> Option<Result<String>> {
    let invalid = || anyhow!("{}", crate::i18n::text("Twitch отклонил авторизацию"));
    if address.fragment().is_some() {
        return None;
    }
    let unique = |key| {
        let mut values = address
            .query_pairs()
            .filter_map(|(name, value)| (name == key).then_some(value));
        let value = values.next();
        if values.next().is_some() {
            return Err(invalid());
        }
        Ok(value)
    };
    if unique("state").ok()?.as_deref() != Some(expected_state) {
        return None;
    }
    Some((|| {
        if let Some(error) = unique("error")? {
            return Err(anyhow!(
                "{}",
                crate::i18n::format("Вход отклонён Twitch. {0}", &[error.into_owned()])
            ));
        }
        unique("code")?
            .filter(|code| !code.is_empty())
            .map(|code| code.into_owned())
            .context(crate::i18n::text("Twitch не передал код авторизации"))
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
    };
    use webview2_com::GetCookiesCompletedHandler;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow};

    #[test]
    fn sign_in_supports_twitch_and_blocks_external_providers() {
        for address in [
            "https://www.twitch.tv/login",
            "https://passport.twitch.tv/",
            "https://id.twitch.tv/oauth2/authorize",
        ] {
            assert!(trusted_twitch_page(&Url::parse(address).unwrap()));
        }
        for address in [
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://appleid.apple.com/auth/authorize",
            "https://www.amazon.com/ap/oa",
            "https://www.twitch.tv.example.org/login",
            "https://www.twitch.tv@elsewhere.invalid/login",
            "http://www.twitch.tv/login",
        ] {
            assert!(!trusted_twitch_page(&Url::parse(address).unwrap()));
        }
    }

    #[test]
    fn callback_checks_the_registered_address_and_state() {
        let redirect = Url::parse(REDIRECT).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        let handle =
            |url: &str| handled_callback(&Url::parse(url).unwrap(), &redirect, "current", &tx);
        assert!(!handle(
            "http://localhost:17564/oauth/callback?state=current&code=a"
        ));
        assert!(!handle(
            "https://localhost:17563/oauth/callback?state=current&code=a"
        ));
        for query in [
            "state=old&code=a",
            "state=current&state=old&code=a",
            "state=current&code=a#extra",
        ] {
            assert!(handle(&format!("{REDIRECT}?{query}")));
            assert!(rx.try_recv().is_err());
        }
        assert!(handle(&format!(
            "{REDIRECT}?state=current&error=access_denied"
        )));
        assert!(rx.try_recv().unwrap().is_err());
        assert!(handle(&format!("{REDIRECT}?state=current&code=a%2Bb")));
        assert_eq!(rx.try_recv().unwrap().unwrap(), "a+b");
    }

    #[test]
    #[ignore = "requires WebView2, loopback HTTP and a fresh profile-test-* LOCALAPPDATA under target"]
    fn credential_window_shares_its_profile_with_the_player() {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
            .canonicalize()
            .unwrap();
        let target = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .canonicalize()
            .unwrap();
        assert_eq!(local.parent(), Some(target.as_path()));
        assert!(local
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("profile-test-"));
        assert!(local.read_dir().unwrap().next().is_none());

        let profile = EdgeProfile::create().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let login = Url::parse(&format!("{origin}sign-in")).unwrap();
        let redirect = Url::parse(&format!("{origin}callback")).unwrap();
        let callback = format!("{redirect}?state=current&code=fixture");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /sign-in "));
            while line != "\r\n" {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
            }
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {callback}\r\nSet-Cookie: session-fixture=shared; HttpOnly; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        let timeout = cancelled.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            timeout.store(true, Ordering::Release);
        });
        let request = login.clone();
        let code = login_window(
            login,
            redirect,
            "current".into(),
            &cancelled,
            profile,
            0,
            move |url| url == &request,
        )
        .unwrap();
        assert_eq!(code, "fixture");
        server.join().unwrap();

        let _apartment = Apartment::new().unwrap();
        let window = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC").as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                640,
                480,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!window.is_null());
        let environment = profile_environment(profile).unwrap();
        let (tx, rx) = mpsc::channel();
        let ready =
            CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |status, view| {
                tx.send(status.map(|_| view)).unwrap();
                Ok(())
            }));
        unsafe { environment.CreateCoreWebView2Controller(HWND(window), &ready) }.unwrap();
        let controller = wait_with_pump(rx).unwrap().unwrap().unwrap();
        let webview = unsafe { controller.CoreWebView2() }.unwrap();
        let manager =
            unsafe { webview.cast::<ICoreWebView2_2>().unwrap().CookieManager() }.unwrap();
        let (tx, rx) = mpsc::channel();
        let ready = GetCookiesCompletedHandler::create(Box::new(move |status, cookies| {
            let found = (|| {
                status?;
                let cookies = cookies.unwrap();
                let mut count = 0;
                unsafe { cookies.Count(&mut count)? };
                for index in 0..count {
                    let cookie = unsafe { cookies.GetValueAtIndex(index)? };
                    let mut name = PWSTR::null();
                    unsafe { cookie.Name(&mut name)? };
                    if CoTaskMemPWSTR::from(name).to_string() == "session-fixture" {
                        return Ok(true);
                    }
                }
                Ok::<_, windows::core::Error>(false)
            })();
            tx.send(found).unwrap();
            Ok(())
        }));
        unsafe { manager.GetCookies(&HSTRING::from(origin), &ready) }.unwrap();
        let shared = wait_with_pump(rx).unwrap().unwrap();
        unsafe {
            controller.Close().unwrap();
            DestroyWindow(window);
        }
        assert!(
            shared,
            "the player must see the session from the login window"
        );
    }
}
