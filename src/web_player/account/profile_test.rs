use super::*;
use crate::web_player::WebPlayer;
use std::{
    cell::Cell,
    path::PathBuf,
    time::{Duration, Instant},
};
use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

fn pump_until(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "WebView2 timed out"
        );
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn cleared_account(hwnd: isize) -> Rc<AccountView> {
    let done = Rc::new(RefCell::new(None));
    let result = done.clone();
    let account = AccountView::clear(hwnd, AccountProfile::A, move |r| {
        result.replace(Some(r));
    })
    .unwrap();
    pump_until(|| done.borrow().is_some());
    done.take().unwrap().unwrap();
    account
}

fn marker_count(view: ICoreWebView2) -> u32 {
    let count = Rc::new(Cell::new(None));
    let out = count.clone();
    let fetched =
        webview2_com::GetCookiesCompletedHandler::create(Box::new(move |status, cookies| {
            status?;
            let mut n = 0;
            unsafe {
                cookies.unwrap().Count(&mut n)?;
            }
            out.set(Some(n));
            Ok(())
        }));
    unsafe {
        view.cast::<ICoreWebView2_2>()
            .unwrap()
            .CookieManager()
            .unwrap()
            .GetCookies(w!("https://fixture.invalid/"), &fetched)
            .unwrap();
    }
    pump_until(|| count.get().is_some());
    count.get().unwrap()
}

fn isolated_window() -> windows_sys::Win32::Foundation::HWND {
    // Refuse to clear a profile unless the caller supplied a fresh test directory.
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        root.parent().unwrap(),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .canonicalize()
            .unwrap()
    );
    assert!(root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("profile-test-"));
    assert!(root.read_dir().unwrap().next().is_none());
    use windows_sys::Win32::UI::WindowsAndMessaging::CreateWindowExW;
    let hwnd = unsafe {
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
            std::ptr::null_mut(),
        )
    };
    assert!(!hwnd.is_null());
    hwnd
}

#[test]
#[ignore = "requires Twitch, WebView2 and a fresh test LOCALAPPDATA"]
fn hls_guest_chat_loads_in_a_standalone_webview() {
    use crate::playback::Playback;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyWindow, ShowWindow, SW_SHOWNA};

    let hwnd = isolated_window();
    let chat = WebPlayer::new_chat(hwnd as isize, Default::default(), None).unwrap();
    chat.open_channel("monstercat").unwrap();
    pump_until(|| chat.bridge_ready() || chat.host.failed.get());
    assert!(chat.bridge_ready());
    unsafe {
        ShowWindow(hwnd, SW_SHOWNA);
    }
    chat.resize_to_parent(true).unwrap();
    let view = chat.host.view().unwrap();
    let started = Instant::now();
    loop {
        let value = Rc::new(RefCell::new(None));
        let out = value.clone();
        let done =
            webview2_com::ExecuteScriptCompletedHandler::create(Box::new(move |status, json| {
                out.replace(Some(status.map(|_| json)));
                Ok(())
            }));
        // The embedded Twitch document confirms it has rendered. Never read chat messages.
        unsafe {
            view.ExecuteScript(
                w!(r#"(() => {
                const frame = document.querySelector('body.chat-only #chat:not([hidden]) iframe');
                if (!frame || frame.clientWidth < 200 || frame.clientHeight < 100) return false;
                if (!window.chatTestHandler) {
                    window.chatTestHandler = e => {
                        if (e.origin === 'https://www.twitch.tv' && e.data?.type === 'chat-present' && e.data.room)
                            window.chatTestSource = e.source;
                    };
                    window.addEventListener('message', window.chatTestHandler);
                }
                return window.chatTestSource === frame.contentWindow;
            })()"#),
                &done,
            )
            .unwrap();
        }
        pump_until(|| value.borrow().is_some());
        if value.take().unwrap().unwrap() == "true" {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(65),
            "No rendered chat response"
        );
        std::thread::sleep(Duration::from_millis(150));
    }
    drop(view);
    drop(chat);
    unsafe {
        DestroyWindow(hwnd);
    }
}

#[test]
#[ignore = "requires the Windows WebView2 runtime and a fresh LOCALAPPDATA under target"]
fn account_and_player_share_only_the_selected_profile() {
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;
    let hwnd = isolated_window();
    let account = cleared_account(hwnd as isize);
    unsafe {
        let view = account
            .controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap();
        let cookies = view
            .cast::<ICoreWebView2_2>()
            .unwrap()
            .CookieManager()
            .unwrap();
        let marker = cookies
            .CreateCookie(w!("marker"), w!("fixture"), w!("fixture.invalid"), w!("/"))
            .unwrap();
        marker.SetExpires(2147483647.).unwrap();
        cookies.AddOrUpdateCookie(&marker).unwrap();
        assert_eq!(marker_count(view), 1);
    }
    drop(account);
    for (slot, expected) in [(Some(AccountProfile::A), 1), (None, 0)] {
        let player = WebPlayer::new(hwnd as isize, Default::default(), slot).unwrap();
        pump_until(|| player.host.view().is_some() || player.host.failed.get());
        assert_eq!(marker_count(player.host.view().unwrap()), expected);
        let chat = WebPlayer::new_chat(hwnd as isize, Default::default(), slot).unwrap();
        pump_until(|| chat.host.view().is_some() || chat.host.failed.get());
        assert_eq!(marker_count(chat.host.view().unwrap()), expected);
    }
    let drops = AccountView::open_page(
        hwnd as isize,
        AccountProfile::A,
        TwitchPage::inventory(),
        |_| {},
    )
    .unwrap();
    pump_until(|| drops.controller.borrow().is_some());
    let view = unsafe {
        drops
            .controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    assert_eq!(
        marker_count(view),
        1,
        "opening Drops must preserve the existing managed session"
    );
    drop(drops);
    let account = cleared_account(hwnd as isize);
    let view = unsafe {
        account
            .controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    assert_eq!(marker_count(view), 0);
    drop(account);
    unsafe {
        DestroyWindow(hwnd);
    }
}

#[test]
#[ignore = "requires Twitch, WebView2 and an isolated guest profile"]
fn guest_viewer_opens_selected_twitch_channel() {
    let hwnd = isolated_window();
    let done = Rc::new(RefCell::new(None));
    let result = done.clone();
    let page = TwitchPage::channel("just_ns").unwrap();
    let viewer = AccountView::open_viewer(hwnd as isize, None, page.clone(), move |r| {
        result.replace(Some(r));
    })
    .unwrap();
    pump_until(|| done.borrow().is_some());
    done.take()
        .expect("WebView2 failed to load Twitch")
        .unwrap();
    let view = unsafe {
        viewer
            .controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    let mut source = PWSTR::null();
    unsafe {
        view.Source(&mut source).unwrap();
    }
    assert_eq!(CoTaskMemPWSTR::from(source).to_string(), page.as_str());
    drop(viewer);
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    }
}
