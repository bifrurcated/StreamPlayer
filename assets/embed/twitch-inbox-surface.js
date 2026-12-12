(() => {
    if (location.origin !== "https://www.twitch.tv" || window !== window.top) return;

    const marker = "data-stream-player-inbox-surface";
    const panel = `[${marker}]`;
    const whispers = 'html[data-stream-player-inbox="whispers"]';
    const whisperHeader = '[data-a-target="whispers-threads-box__header"], .whispers-threads-box__header';
    const threadSelector = '[data-test-selector="thread__wrapper"]';
    const thread = `${whispers} ${threadSelector}`;
    const surface = `:is(${panel}, ${thread})`;
    const list = `:is(
        .center-window__long-scrollable-area,
        .center-window__short-scrollable-area,
        .whispers-threads-box__scrollable-area :is(.scrollable-area, .ps),
        .whispers-threads-box__scrollable-area:not(:has(.scrollable-area, .ps)),
        [class^="scrollableFeed--"],
        [class*=" scrollableFeed--"]
    )`;
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(`
        html, body { overflow: hidden !important; }
        html {
            --stream-player-inbox-background: #202025;
            background: var(--stream-player-inbox-background) !important;
            color-scheme: dark;
        }
        body { visibility: hidden !important; }
        body :not(${surface}, ${surface} *) { visibility: hidden !important; }
        ${surface} {
            visibility: visible !important;
            position: fixed !important;
            inset: 0 auto 0 0 !important;
            width: var(--stream-player-inbox-width, 100vw) !important;
            height: 100% !important;
            min-width: 0 !important;
            max-width: none !important;
            max-height: none !important;
            box-sizing: border-box !important;
            margin: 0 !important;
            transform: none !important;
            background: var(--stream-player-inbox-background) !important;
            border: 0 !important;
            border-radius: 8px !important;
            box-shadow: none !important;
            overflow-x: hidden !important;
            overflow-y: auto !important;
            overscroll-behavior: contain;
            scrollbar-width: thin;
            scrollbar-color: #726681 transparent;
        }
        ${panel}:has(${list}), ${panel} :has(${list}) {
            display: flex !important;
            flex-direction: column !important;
        }
        /* Twitch's positioning layer can wrap a fixed-size popover. Expand
           that popover and its layout wrappers up to the scrolling list. */
        ${panel} :has(${list}), ${panel} ${list} {
            box-sizing: border-box !important;
            width: 100% !important;
            min-width: 0 !important;
            max-width: none !important;
            height: auto !important;
            min-height: 0 !important;
            max-height: none !important;
            flex: 1 1 0 !important;
            align-self: stretch !important;
            box-shadow: none !important;
        }
        ${panel}:has(${list}) { overflow: hidden !important; }
        ${panel} ${list} {
            overflow-x: hidden !important;
            overflow-y: auto !important;
            overscroll-behavior: contain;
            scrollbar-width: thin;
            scrollbar-color: #726681 transparent;
            scrollbar-gutter: stable;
        }
        ${whispers} ${surface} {
            --color-background-base: var(--stream-player-inbox-background) !important;
            --color-background-alt: var(--stream-player-inbox-background) !important;
            --color-background-float: var(--stream-player-inbox-background) !important;
        }
        ${whispers} ${panel} :is(${whisperHeader}, ${list}),
        ${whispers} ${panel} :has(${list}) {
            background-color: var(--stream-player-inbox-background) !important;
        }
        ${panel} ${list} .ps__rail-y,
        ${panel} .tw-popover-header__icon-slot--right,
        ${panel} [data-a-target="whisper-close-button"],
        ${panel} [data-a-target="whisper-settings-button"],
        ${surface} a[href^="/settings/"],
        ${surface} [data-stream-player-inbox-control] { display: none !important; }
        ${thread} { z-index: 1 !important; }
        ${thread}[data-a-target$="-collapsed"] {
            top: auto !important;
            height: auto !important;
        }
        body :has(${surface}) {
            transform: none !important;
            filter: none !important;
            contain: none !important;
            will-change: auto !important;
        }
    `);
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];

    const rendered = element => element && element.getClientRects().length
        && !element.closest("[hidden],[inert]");
    const threads = () => [...document.querySelectorAll(threadSelector)].filter(rendered);
    const popover = (header, id) => {
        const heading = [...document.querySelectorAll(header)].find(rendered);
        return heading?.closest('[role="dialog"], [data-popper-placement]')
            ?? heading?.parentElement
            ?? [...document.querySelectorAll(id)].find(rendered);
    };
    const whispersPanel = () => popover(whisperHeader, '#threads-box, [data-popover-id="threads-box"]');
    const size = percent => {
        if (typeof percent === "number" && percent > 0 && percent <= 100) {
            document.documentElement.style.setProperty("--stream-player-inbox-width", `${percent}vw`);
        }
    };
    const headerActions = () => {
        const nav = document.querySelector(".top-nav__menu, [data-a-target='top-nav-container'], nav.top-nav");
        if (!nav) return null;
        const byLabel = pattern => [...nav.querySelectorAll("button[aria-label]")]
            .find(button => pattern.test(button.getAttribute("aria-label").trim()));
        const shoutsBadge = nav.querySelector(".badge--NzBhR");
        const shouts = nav.querySelector('button:has(svg path[d^="m13 17 9 5V2l-9 5H4"])')
            ?? byLabel(/^(shouts|streamer shouts|отметки(?: стримера)?)$/iu)
            ?? shoutsBadge?.parentElement?.querySelector("button");
        return {nav, shoutsBadge, buttons: {
            notifications: nav.querySelector('button:has(svg path[d^="M5 3h14l3 6v12H2V9"])')
                ?? byLabel(/^(open notifications|открыть уведомления)$/iu),
            whispers: document.querySelector('[data-a-target="whisper-box-button"]')
                ?? byLabel(/^(open threads|close threads|whispers|личные сообщения)$/iu),
            shouts,
        }};
    };
    const visiblePanels = buttons => ({
        notifications: [...document.querySelectorAll('[data-test-selector="center-window__balloon"]')].find(rendered)
            ?? popover("#OnsiteNotificationPopover-header", "#OnsiteNotificationPopover"),
        whispers: whispersPanel(),
        shouts: popover("#CreatorMessagesPopover-header", "#CreatorMessagesPopover")
            ?? (buttons.shouts && [...document.querySelectorAll('[role="dialog"][aria-label]')]
                .find(dialog => rendered(dialog) && dialog.getAttribute("aria-label") === buttons.shouts.getAttribute("aria-label"))),
    });
    const findThreadControls = thread => {
        const buttons = [...thread.querySelectorAll("button")];
        const close = buttons.find(button => button.matches('[data-a-target*="close"], [data-test-selector*="close"]')
            || /^(close|закрыть|schließen|fermer|cerrar|fechar|chiudi|sluiten|zamknij|閉じる|닫기|关闭|關閉)(?:\s|$)/iu.test(button.getAttribute("aria-label") ?? ""));
        if (close) close.setAttribute("data-stream-player-inbox-control", "");
        for (const button of buttons) {
            if (button.matches('[data-a-target*="settings"], [data-test-selector*="settings"]')
                || /^(settings|настройки|einstellungen|paramètres|configuración|configurações|impostazioni|instellingen|ustawienia|設定|설정|设置|設定)$/iu.test(button.getAttribute("aria-label") ?? "")) {
                button.setAttribute("data-stream-player-inbox-control", "");
            }
        }
        return close;
    };
    let selected;
    let hadConversation = false;
    let frame = 0;
    let nextClick = 0;

    // Twitch dismisses its thread list when a conversation opens. Bring the
    // list back once the last conversation closes.
    const conversations = new MutationObserver(() => {
        if (frame) return;
        frame = requestAnimationFrame(() => {
            frame = 0;
            const active = threads();
            active.forEach(findThreadControls);
            const open = active.length > 0;
            if (hadConversation && !open) {
                nextClick = 0;
                select("whispers");
            } else if (!open && selected === "whispers") {
                mark(whispersPanel());
            }
            hadConversation = open;
        });
    });

    function mark(element) {
        if (!rendered(element)) return false;
        element.setAttribute(marker, "");
        return true;
    }

    function select(tab, percent) {
        size(percent);
        const header = headerActions();
        if (!header) return "waiting";
        const { nav, buttons } = header;
        const panels = visiblePanels(buttons);
        if (tab !== selected) {
            const marked = document.querySelector(panel);
            marked?.removeAttribute(marker);
            document.documentElement.dataset.streamPlayerInbox = tab;
            selected = tab;
            nextClick = 0;
            conversations.disconnect();
            cancelAnimationFrame(frame);
            frame = 0;
            if (tab === "whispers") {
                hadConversation = threads().length > 0;
                conversations.observe(document.body, {childList: true, subtree: true, attributes: true, attributeFilter: ["hidden"]});
            }
        }

        const button = buttons[tab];
        if (tab === "whispers" && threads().length) {
            threads().forEach(findThreadControls);
            return "opened";
        }
        if (mark(panels[tab])) return "opened";
        if (!button || button.disabled) {
            return nav.querySelector('[data-a-target="login-button"], [data-test-selector="login-button"]') ? "guest" : "waiting";
        }
        for (const other of Object.keys(buttons)) {
            if (other !== tab && rendered(panels[other]) && buttons[other]) {
                buttons[other].click();
            }
        }
        if (performance.now() >= nextClick
            && button.getAttribute("aria-expanded") !== "true"
            && !(tab === "whispers" && document.querySelector('.whispers-threads-box__container[data-a-target="threads-box-open"]'))) {
            nextClick = performance.now() + 1200;
            button.click();
        }
        return "waiting";
    }

    window.streamPlayerSelectInbox = select;
    window.streamPlayerResizeInbox = size;
    window.streamPlayerInboxBadges = () => {
        const { nav, shoutsBadge } = headerActions() ?? {};
        if (!nav) return null;
        return Number(rendered(nav.querySelector('[data-test-selector="onsite-notifications__badge"], .onsite-notifications__badge')))
            | (Number(rendered(nav.querySelector(".whispers__pill"))) << 1)
            | (Number(rendered(shoutsBadge)) << 2)
            | (Number(selected === "whispers" && threads().length > 0) << 3);
    };
    window.streamPlayerBackToWhispers = () => {
        threads().forEach(thread => findThreadControls(thread)?.click());
    };
    window.streamPlayerCloseInbox = () => {
        const { buttons } = headerActions() ?? {};
        const current = selected;
        selected = undefined;
        conversations.disconnect();
        cancelAnimationFrame(frame);
        frame = 0;
        nextClick = 0;
        document.documentElement.removeAttribute("data-stream-player-inbox");
        if (buttons && current && rendered(visiblePanels(buttons)[current])) {
            buttons[current]?.click();
        }
        document.querySelector(panel)?.removeAttribute(marker);
    };
})();
