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

pub(super) fn pump_until(ready: impl FnMut() -> bool) {
    pump_for(Duration::from_secs(30), ready);
}

fn pump_for(limit: Duration, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < limit, "WebView2 timed out");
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

pub(super) fn isolated_window() -> windows_sys::Win32::Foundation::HWND {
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
fn hidden_home_reads_live_twitch_recommendations() {
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;

    let hwnd = isolated_window();
    let mut feed = RecommendationView::new(hwnd as isize, None).unwrap();
    let mut result = None;
    pump_until(|| {
        result = feed.poll(Instant::now()).filter(|(_, done)| *done);
        result.is_some()
    });
    let (snapshot, _) = result.unwrap();
    if snapshot.shelf.is_empty() || snapshot.featured.is_none() {
        let details = Rc::new(RefCell::new(None));
        let out = details.clone();
        feed.inspect_layout(move |json| {
            out.replace(Some(json));
        })
        .unwrap();
        pump_until(|| details.borrow().is_some());
        eprintln!("Twitch page layout: {}", details.take().unwrap());
    }
    assert!(!snapshot.sidebar.is_empty(), "Twitch sidebar did not load");
    assert!(!snapshot.shelf.is_empty(), "Twitch home shelf did not load");
    assert!(snapshot.featured.is_some(), "Twitch carousel did not load");
    eprintln!(
        "Twitch sidebar: {:?}; home: {:?}; featured: {:?}",
        snapshot
            .sidebar
            .iter()
            .map(|card| &card.login)
            .collect::<Vec<_>>(),
        snapshot
            .shelf
            .iter()
            .map(|card| &card.login)
            .collect::<Vec<_>>(),
        snapshot.featured.map(|card| card.login)
    );
    drop(feed);
    unsafe { DestroyWindow(hwnd) };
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

#[test]
#[ignore = "requires Telegram, WebView2 and a fresh test LOCALAPPDATA"]
fn telegram_viewer_displays_public_posts_and_earlier_history() {
    let hwnd = isolated_window();
    let done = Rc::new(RefCell::new(None));
    let result = done.clone();
    let channel =
        TelegramChannel::from_link(&Url::parse("https://t.me/telegram").unwrap()).unwrap();
    let mut relay = None;
    let proxy = crate::telegram::proxy::browser_proxy(
        &std::env::var("STREAM_PLAYER_TEST_TELEGRAM_PROXY").unwrap_or_default(),
        &mut relay,
    )
    .unwrap();
    let viewer =
        AccountView::open_telegram(hwnd as isize, &channel, false, proxy.as_deref(), move |r| {
            result.replace(Some(r));
        })
        .unwrap();
    pump_until(|| done.borrow().is_some());
    done.take().unwrap().unwrap();
    let view = unsafe {
        viewer
            .controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    let first_post = || {
        let first = Rc::new(RefCell::new(None));
        let out = first.clone();
        let callback =
            webview2_com::ExecuteScriptCompletedHandler::create(Box::new(move |status, json| {
                out.replace(Some(status.map(|_| json)));
                Ok(())
            }));
        unsafe {
            view.ExecuteScript(w!(r#"Number(document.querySelector('[data-post^="telegram/"]')?.dataset.post.split('/')[1])"#),
                &callback).unwrap();
        }
        pump_until(|| first.borrow().is_some());
        let json = first.take().unwrap().unwrap();
        json.parse::<u32>()
            .expect("expected a public Telegram post")
    };
    let first = first_post();
    let mut older = channel.page(false);
    older
        .query_pairs_mut()
        .append_pair("before", &first.to_string());
    unsafe { view.Navigate(&HSTRING::from(older.as_str())).unwrap() };
    pump_until(|| done.borrow().is_some());
    done.take().unwrap().unwrap();
    assert!(first_post() < first);
    drop(viewer);
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    }
}

#[test]
#[ignore = "requires public network, WebView2 and a fresh test LOCALAPPDATA"]
fn telegram_tab_automatically_opens_and_pages_without_settings() {
    let hwnd = telegram_window();
    check_public_feed(hwnd, "alesana69");
    check_public_feed(hwnd, "korya_mc");
    let cache = crate::app_data::directory().join("cache/telegram-v1/feed-korya_mc-0.json");
    let saved = cache.metadata().unwrap().modified().unwrap();
    check_public_feed(hwnd, "korya_mc");
    assert_eq!(cache.metadata().unwrap().modified().unwrap(), saved);
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    }
}

fn telegram_window() -> windows_sys::Win32::Foundation::HWND {
    let hwnd = isolated_window();
    // Chromium defers rendering and lazy images in a hidden document.
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            -12000,
            -12000,
            640,
            480,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        );
    }
    hwnd
}

fn evaluate(view: &ICoreWebView2, js: &str) -> String {
    let value = Rc::new(RefCell::new(None));
    let out = value.clone();
    let callback =
        webview2_com::ExecuteScriptCompletedHandler::create(Box::new(move |status, json| {
            out.replace(Some(status.map(|_| json)));
            Ok(())
        }));
    unsafe {
        view.ExecuteScript(&HSTRING::from(js), &callback).unwrap();
    }
    pump_until(|| value.borrow().is_some());
    value.take().unwrap().unwrap()
}

#[test]
#[ignore = "requires WebView2 and a fresh test LOCALAPPDATA"]
fn twitch_inbox_switches_the_official_website_panels() {
    let hwnd = telegram_window();
    recommendations::tests::set_fixture(
        r#"
        <!doctype html><style>
          :root { --color-background-base: #18181b; --color-background-float: #303038; }
          .fixture-popover {
            width: 400px; height: 292px; box-shadow: 0 8px 24px black;
            background: var(--color-background-float);
          }
        </style><nav class="top-nav__menu">
        <button aria-label="Benachrichtigungen" onclick="flip('notifications')">
          <svg width="20" height="20"><path d="M5 3h14l3 6v12H2V9Z"/></svg>
        </button>
        <button data-a-target="whisper-box-button" onclick="flip('threads-box')">Whispers</button>
        <button aria-label="Streamer-Grüße" onclick="flip('shouts')">
          <svg width="20" height="20"><path d="m13 17 9 5V2l-9 5H4Z"/></svg>
        </button>
        <span data-test-selector="onsite-notifications__badge">1</span>
        <span class="whispers__pill">2</span>
        <span class="badge--NzBhR">3</span>
        </nav>
        <div id="notifications" data-test-selector="center-window__balloon" hidden>
          <div class="fixture-popover">
          <div style="flex:none">My Twitch
            <div class="tw-popover-header__icon-slot--right"><button>Settings</button><button>Close</button></div>
          </div>
          <section class="center-window__long-scrollable-area"><p style="height:1200px">Notifications</p></section>
          </div>
        </div>
        <div id="threads-box" hidden></div>
        <div id="portal">
        <div id="whisper-dialog" role="dialog" hidden>
          <div class="fixture-popover">
          <header data-a-target="whispers-threads-box__header" style="flex:none">
            <button data-a-target="whisper-settings-button">Settings</button>
            <button data-a-target="whisper-close-button">Close</button>
            <button id="open-thread" onclick="flip('threads-box'); flip('thread')">Open conversation</button>
          </header>
          <input id="threads-box-filter" style="background:#17171a" aria-label="Search users">
          <div class="whispers-threads-box__scrollable-area"><div class="scrollable-area" style="height:240px;overflow:hidden">
            <p class="whispers-list-item" style="height:1280px;background:var(--color-background-base)">Personal messages</p>
          </div></div>
          </div>
        </div>
        </div>
        <aside id="thread" data-test-selector="thread__wrapper" data-a-target="whisper-thread-fixture" hidden>
          <input aria-label="Message">
          <button aria-label="Close conversation" onclick="flip('thread')">Close conversation</button>
          <button aria-label="Settings">Settings</button>
        </aside>
        <div id="shouts" role="dialog" aria-label="Streamer-Grüße" hidden>
          <div class="fixture-popover">
            <div id="CreatorMessagesPopover-header">Shouts
              <div class="tw-popover-header__icon-slot--right"><button>Settings</button><button>Close</button></div>
            </div>
            <div class="scrollable-area scrollableFeed--fixture" style="max-height:340px">
              <p style="height:1200px">Streamer Shouts</p>
            </div>
          </div>
        </div>
        <main>Directory content</main>
        <script>
          function flip(id) {
            const panel = document.getElementById(id === 'threads-box' ? 'whisper-dialog' : id);
            panel.hidden = !panel.hidden;
            if (!panel.hidden) document.body.dataset.everOpened = 'yes';
          }
        </script>
    "#,
    );
    let ready = Rc::new(RefCell::new(None));
    let out = ready.clone();
    let account = AccountView::start(hwnd as isize, None, Purpose::Inbox, move |r| {
        out.replace(Some(r));
    })
    .unwrap();
    pump_until(|| ready.borrow().is_some());
    ready.take().unwrap().unwrap();
    let view = unsafe {
        account
            .controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    let script = |js| evaluate(&view, js);
    assert_eq!(script("window.streamPlayerInboxBadges()"), "7");
    assert_eq!(
        script("document.querySelector('.whispers__pill').hidden = true; window.streamPlayerInboxBadges()"),
        "5"
    );
    assert_eq!(
        script("document.querySelector('.whispers__pill').hidden = false; window.streamPlayerInboxBadges()"),
        "7"
    );
    assert_eq!(script("Boolean(document.body.dataset.everOpened)"), "false");
    assert_eq!(
        script("['nav', 'main'].every(s => getComputedStyle(document.querySelector(s)).visibility === 'hidden')"),
        "true"
    );
    let fills_window = r#"(() => {
        const panel = document.querySelector('[data-stream-player-inbox-surface]');
        const card = panel.firstElementChild;
        const outer = panel.getBoundingClientRect();
        const inner = card.getBoundingClientRect();
        const expectedWidth = innerWidth * parseFloat(document.documentElement.style.getPropertyValue('--stream-player-inbox-width')) / 100;
        return expectedWidth > 0 && expectedWidth < innerWidth / 2
            && Math.abs(outer.width - expectedWidth) < 1
            && Math.abs(outer.height - innerHeight) < 1
            && Math.abs(inner.right - outer.right) < 1
            && Math.abs(inner.bottom - outer.bottom) < 1;
    })()"#;
    for (panel, id) in [
        ("notifications", "notifications"),
        ("whispers", "whisper-dialog"),
        ("shouts", "shouts"),
    ] {
        let run = || {
            let value = Rc::new(RefCell::new(None));
            let out = value.clone();
            account
                .select_inbox_panel(panel, move |state| {
                    out.replace(Some(state));
                })
                .unwrap();
            pump_until(|| value.borrow().is_some());
            value.take().unwrap()
        };
        assert!((0..4).any(|_| run() == "opened"), "{panel} did not open");
        assert_eq!(
            script("[...document.querySelectorAll('[data-stream-player-inbox-surface]')].filter(e => !e.hidden && getComputedStyle(e).visibility === 'visible').map(e => e.id)"),
            serde_json::json!([id]).to_string()
        );
        assert_eq!(
            script(fills_window),
            "true",
            "{panel} must fill the WebView"
        );
        let card_color = script("getComputedStyle(document.querySelector('[data-stream-player-inbox-surface] .fixture-popover')).backgroundColor");
        assert_eq!(
            card_color,
            if panel == "whispers" {
                "\"rgb(32, 32, 37)\""
            } else {
                "\"rgb(48, 48, 56)\""
            }
        );
        assert_eq!(
            script("[...document.querySelectorAll('[data-stream-player-inbox-surface] :is(.tw-popover-header__icon-slot--right, [data-a-target=whisper-settings-button], [data-a-target=whisper-close-button])')].every(el => getComputedStyle(el).display === 'none')"),
            "true"
        );
        let scroll = r#"(() => {
            const panel = document.querySelector('[data-stream-player-inbox-surface]');
            const list = panel.querySelector('.center-window__long-scrollable-area, .scrollable-area');
            const header = panel.firstElementChild.firstElementChild;
            const headerTop = header.getBoundingClientRect().top;
            list.scrollTop = 120;
            return list.scrollTop === 120 && panel.scrollTop === 0
                && header.getBoundingClientRect().top === headerTop
                && getComputedStyle(list).overflowY === 'auto'
                && Math.abs(list.getBoundingClientRect().bottom - innerHeight) < 1;
        })()"#;
        assert_eq!(
            script(scroll),
            "true",
            "{panel} list must scroll independently"
        );
        if panel == "whispers" {
            assert_eq!(
                script("['.whispers-list-item', '#threads-box-filter'].map(selector => getComputedStyle(document.querySelector(selector)).backgroundColor)"),
                r#"["rgb(32, 32, 37)","rgb(23, 23, 26)"]"#
            );
            let open = "document.querySelector('#open-thread').click(); getComputedStyle(document.querySelector('#thread input')).visibility";
            assert_eq!(script(open), "\"visible\"");
            script("requestAnimationFrame(() => requestAnimationFrame(() => document.body.dataset.threadReady = 'yes'))");
            pump_until(|| script("document.body.dataset.threadReady === 'yes'") == "true");
            assert_eq!(script("window.streamPlayerInboxBadges()"), "15");
            assert_eq!(
                script("[...document.querySelectorAll('#thread button')].every(button => getComputedStyle(button).display === 'none')"),
                "true"
            );
            account
                .inbox_action("window.streamPlayerBackToWhispers()")
                .unwrap();
            pump_until(|| script("!document.querySelector('#whisper-dialog').hidden") == "true");
            assert_eq!(script(open), "\"visible\"");
        }
    }
    let original_viewport = script("[innerWidth, innerHeight]");
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        assert_ne!(
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                432,
                375,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
            ),
            0
        );
    }
    account.resize().unwrap();
    pump_until(|| {
        script("[innerWidth, innerHeight]") != original_viewport && script(fills_window) == "true"
    });
    assert_eq!(
        script("getComputedStyle(document.querySelector('#thread input')).visibility"),
        "\"hidden\""
    );
    account
        .inbox_action("window.streamPlayerCloseInbox()")
        .unwrap();
    assert_eq!(script("document.querySelector('#shouts').hidden"), "true");
    assert_eq!(script("window.streamPlayerInboxBadges()"), "7");
    drop(view);
    drop(account);
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
}

#[test]
#[ignore = "requires public Telegram, WebView2 and a fresh test LOCALAPPDATA"]
fn telegram_search_pages_results_and_returns_to_history() {
    let hwnd = telegram_window();
    let channel =
        TelegramChannel::from_link(&Url::parse("https://t.me/korya_mc").unwrap()).unwrap();
    let done = Rc::new(RefCell::new(None));
    let out = done.clone();
    let reader = AccountView::open_telegram_reader(
        hwnd as isize,
        &channel,
        0,
        Default::default(),
        move |r| {
            out.replace(Some(r));
        },
    )
    .unwrap();
    pump_until(|| done.borrow().is_some());
    done.take().unwrap().unwrap();
    let view = unsafe {
        reader
            .controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    let script = |js| evaluate(&view, js);
    let wait_for = |js| {
        pump_until(|| {
            reader.update_reader().unwrap();
            script(js) == "true"
        });
    };
    wait_for("Boolean(document.querySelector('#posts article'))");
    let original = script("document.querySelector('#posts article').dataset.post");
    script(
        r#"document.querySelector('#post-query').value = 'новый';
        document.querySelector('#post-search').requestSubmit(); true"#,
    );
    wait_for("Boolean(document.querySelector('#search-posts article') && !document.querySelector('#search-more').hidden)");
    let count = script("document.querySelectorAll('#search-posts article').length")
        .parse::<usize>()
        .unwrap();
    script("document.querySelector('#search-more').click(); true");
    let added = format!("document.querySelectorAll('#search-posts article').length > {count}");
    pump_until(|| {
        reader.update_reader().unwrap();
        evaluate(&view, &added) == "true"
    });
    script(
        r#"document.querySelector('#post-query').value = 'streamplayer_no_match_439628abc';
        document.querySelector('#post-search').requestSubmit(); true"#,
    );
    wait_for("document.querySelector('#search-status').textContent === cfg.noResults");
    script("document.querySelector('#search-clear').click(); true");
    assert_eq!(
        script("document.querySelector('#search-results').hidden"),
        "true"
    );
    assert_eq!(
        script("document.querySelector('#posts article').dataset.post"),
        original
    );
    drop(view);
    drop(reader);
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    }
}

#[test]
#[ignore = "requires public Tor access, WebView2 and a fresh test LOCALAPPDATA"]
fn telegram_web_sign_in_through_bundled_proxy() {
    use crate::telegram::web_proxy::{Status, WebProxy};
    let hwnd = telegram_window();
    let proxy = WebProxy::start(None, Default::default()).unwrap();
    let mut address = String::new();
    pump_for(Duration::from_secs(290), || match proxy.status() {
        Status::Connecting { .. } => false,
        Status::Failed => panic!("Telegram proxy failed"),
        Status::Ready(s) => {
            address = s;
            true
        }
    });
    assert!(address.starts_with("http://127.0.0.1:"));
    let done = Rc::new(RefCell::new(None));
    let out = done.clone();
    let channel =
        TelegramChannel::from_link(&Url::parse("https://t.me/korya_mc").unwrap()).unwrap();
    let host =
        AccountView::open_telegram(hwnd as isize, &channel, true, Some(&address), move |r| {
            out.replace(Some(r));
        })
        .unwrap();
    pump_for(Duration::from_secs(60), || done.borrow().is_some());
    done.take().unwrap().unwrap();
    let view = unsafe {
        host.controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    let start = Instant::now();
    pump_for(Duration::from_secs(100), || {
        let dom:serde_json::Value=serde_json::from_str(&evaluate(&view,"({ready: location.origin === 'https://web.telegram.org' && window.isSecureContext && Array.from(document.querySelectorAll('canvas, input[type=tel], .btn-primary, button')).some(e => e.getBoundingClientRect().width > 0), title:document.title, text: document.body.innerText.slice(0,160)})")).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(95),
            "Login did not render: {dom}"
        );
        std::thread::sleep(Duration::from_millis(150));
        dom["ready"] == true
    });
    drop(view);
    drop(host);
    drop(proxy);
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    }
}

#[test]
#[ignore = "requires WebView2, the public Telegram emoji thumbnail and a fresh test LOCALAPPDATA"]
fn public_reader_loads_emoji_and_links() {
    let hwnd = telegram_window();
    let channel =
        TelegramChannel::from_link(&Url::parse("https://t.me/korya_mc").unwrap()).unwrap();
    let done = Rc::new(RefCell::new(None));
    let out = done.clone();
    let host = AccountView::open_telegram_reader(
        hwnd as isize,
        &channel,
        0,
        Default::default(),
        move |r| {
            out.replace(Some(r));
        },
    )
    .unwrap();
    pump_until(|| done.borrow().is_some());
    done.take().unwrap().unwrap();
    let web = unsafe {
        host.controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    assert_eq!(
        evaluate(
            &web,
            r#"(() => {
        const src = fragment('<b>текст</b><br><a href="https://example.org/post">ссылка</a><a href="javascript:void(0)">x</a><tg-spoiler>скрыто</tg-spoiler><tg-emoji emoji-id="5354884805685184512">⭐</tg-emoji>');
        const preview = document.createElement('article');
        for (const node of src.childNodes) preview.append(richText(node));
        preview.querySelector('img').loading = 'eager';
        preview.id='emoji-test'; document.body.prepend(preview);
        preview.querySelector('.spoiler').click();
        return preview.querySelector('b').textContent === 'текст' && !!preview.querySelector('br')
            && preview.querySelectorAll('a').length === 1 && preview.querySelector('a').href === 'https://example.org/post'
            && preview.querySelector('.spoiler').getAttribute('aria-expanded') === 'true';
    })()"#
        ),
        "true"
    );
    let start = Instant::now();
    pump_for(Duration::from_secs(40), || {
        let dom:serde_json::Value=serde_json::from_str(&evaluate(&web,"(()=>{const e=document.querySelector('#emoji-test img');return {ready:e.naturalWidth>0 && e.parentElement.classList.contains('loaded'), complete:e.complete, src:e.src}})()")).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(35),
            "Emoji did not render: {dom}"
        );
        std::thread::sleep(Duration::from_millis(100));
        dom["ready"] == true
    });
    host.open_viewer_link("https://example.org/post", false);
    assert!(host.take_reader_link().is_none());
    let point: [f64;2] = serde_json::from_str(&evaluate(&web,
        "(() => { const a=document.querySelector('#emoji-test a'); a.scrollIntoView(); const r=a.getBoundingClientRect(); return [r.x+r.width/2,r.y+r.height/2] })()"
    )).unwrap();
    for event in ["mousePressed", "mouseReleased"] {
        let done = Rc::new(Cell::new(false));
        let signal = done.clone();
        let callback = webview2_com::CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
            move |status, _| {
                status?;
                signal.set(true);
                Ok(())
            },
        ));
        let params = serde_json::json!({"type":event,"x":point[0],"y":point[1],"button":"left","clickCount":1});
        unsafe {
            web.CallDevToolsProtocolMethod(
                w!("Input.dispatchMouseEvent"),
                &HSTRING::from(params.to_string()),
                &callback,
            )
            .unwrap();
        }
        pump_until(|| done.get());
    }
    pump_until(
        || matches!(&host.purpose, Purpose::TelegramReader(reader) if reader.link.borrow().is_some()),
    );
    assert_eq!(
        host.take_reader_link().unwrap().as_str(),
        "https://example.org/post"
    );
    drop(web);
    drop(host);
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    }
}

fn check_public_feed(hwnd: windows_sys::Win32::Foundation::HWND, name: &str) {
    let ctx = eframe::egui::Context::default();
    let prefs = crate::preferences::Preferences::default();
    let channel =
        TelegramChannel::from_link(&Url::parse(&format!("https://t.me/{name}")).unwrap()).unwrap();
    let mut tab = crate::app::TelegramHistory::default();
    let mut relay = None;
    tab.set_sources(vec![channel.clone()]);
    let started = Instant::now();
    pump_until(|| {
        let mut visible = false;
        let _ = ctx.run(Default::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                visible = tab.show(ui, hwnd as isize, &prefs, &mut relay).is_some();
            });
        });
        if !visible && started.elapsed() > Duration::from_secs(25) {
            let stage = tab.view.as_ref().map(|view| {
                (
                    matches!(view.purpose, Purpose::TelegramReader(_)),
                    view.controller.borrow().is_some(),
                    view.last_navigation.get(),
                )
            });
            panic!("Telegram view did not finish navigation: {stage:?}");
        }
        visible
    });
    let host = tab.view.as_ref().unwrap();
    let view = unsafe {
        host.controller
            .borrow()
            .as_ref()
            .unwrap()
            .CoreWebView2()
            .unwrap()
    };
    let script = |js: &str| evaluate(&view, js);
    let first_id = || {
        script(&format!(r#"Number(document.querySelector('[data-post^="{name}/"]')?.dataset.post.split('/')[1])"#))
        .parse::<u32>().unwrap_or(0)
    };
    let wait_for_posts = |upper: u32| {
        let start = Instant::now();
        pump_for(Duration::from_secs(355), || {
            host.update_reader().unwrap();
            let id = first_id();
            if (1..upper).contains(&id) {
                return true;
            }
            if start.elapsed() >= Duration::from_secs(350) {
                panic!(
                    "Telegram feed did not display posts: {}",
                    script("document.getElementById('status')?.textContent")
                );
            }
            std::thread::sleep(Duration::from_millis(80));
            false
        });
    };
    wait_for_posts(u32::MAX);
    assert_eq!(script("Boolean(document.querySelector('.day') && document.querySelector('article .author') && document.querySelector('article footer time'))"),"true");
    eprintln!("Initial @{name} tab: {}", script("({source:document.querySelector('#source').textContent,posts:document.querySelectorAll('article').length,albums:document.querySelectorAll('.gallery > :nth-child(2)').length,reactions:document.querySelectorAll('.reactions span').length})"));
    let first = first_id();
    if matches!(host.purpose, Purpose::TelegramReader(_)) {
        assert_eq!(
            script("document.querySelector('#older').click(); true"),
            "true"
        );
    } else {
        let mut url = channel.page(false);
        url.query_pairs_mut()
            .append_pair("before", &first.to_string());
        unsafe {
            view.Navigate(&HSTRING::from(url.as_str())).unwrap();
        }
    }
    wait_for_posts(first);
    eprintln!(
        "Loaded @{name} in the tab: {first}, then {} (reader={})",
        first_id(),
        matches!(host.purpose, Purpose::TelegramReader(_))
    );
    drop(view);
    drop(tab);
}
