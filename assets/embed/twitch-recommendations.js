(() => {
    if (location.origin !== 'https://www.twitch.tv' || location.pathname !== '/directory') {
        return [];
    }
    const selector = [
        'a[data-test-selector="recommended-channel"]',
        'a[data-a-id^="recommended-channel-"]',
    ].join(', ');
    const sidebar = document.querySelector('[data-a-target="side-nav-bar"], .side-nav');
    if (!sidebar) return [];

    return [...sidebar.querySelectorAll(selector)].slice(0, 30).flatMap(link => {
        if (link.origin !== location.origin || !/^\/[a-z0-9_]{1,25}$/i.test(link.pathname)) {
            return [];
        }
        const status = link.querySelector('[data-a-target="side-nav-live-status"]');
        const count = status?.querySelector('span[aria-hidden="true"]')?.textContent
            .trim().replace(/\s/g, '');
        return [{
            login: link.pathname.slice(1),
            name: link.querySelector('[data-a-target="side-nav-title"]')?.textContent.trim() ?? '',
            game: link.querySelector('.side-nav-card__metadata p')?.textContent.trim() ?? '',
            avatar: link.querySelector('.side-nav-card__avatar img')?.src ?? '',
            viewers: count && /^\d+$/.test(count) ? Number(count) : null,
        }];
    });
})()
