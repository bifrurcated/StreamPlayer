(() => {
    if (location.origin !== 'https://www.twitch.tv' || location.pathname !== '/') return null;

    const text = (root, selector) => root?.querySelector(selector)?.textContent.trim() ?? '';
    const image = (root, selector) => root?.querySelector(selector)?.src ?? '';
    const channel = link => link?.origin === location.origin && /^\/[a-z0-9_]{1,25}$/i.test(link.pathname)
        ? link.pathname.slice(1)
        : null;
    const guest = Boolean(document.querySelector('[data-a-target="login-button"]'));
    const expanded = (window.__streamPlayerExpandedRecommendations ??= new Set());
    const showMore = (button, group) => {
        if (!button || button.disabled || expanded.has(group)) return false;
        expanded.add(group);
        button.click();
        return true;
    };
    const viewers = value => {
        const match = value.trim().match(/^([\d\s.,]+)\s*(тыс\.|млн|[km]\b)?/i);
        if (!match) return null;
        const digits = match[1].replace(/\s/g, '');
        const suffix = match[2]?.toLowerCase();
        if (!suffix && !/^\d+$|^\d{1,3}(?:[.,]\d{3})+$/.test(digits)) return null;
        const count = suffix
            ? Number(digits.replace(',', '.')) * (suffix === 'm' || suffix === 'млн' ? 1e6 : 1e3)
            : Number(digits.replace(/[.,]/g, ''));
        const rounded = Math.round(count);
        return Number.isSafeInteger(rounded) ? rounded : null;
    };

    const sidebar = document.querySelector('.side-nav, [data-a-target="side-nav-bar"]');
    let sideLinks = Array.from(sidebar?.querySelectorAll(
        'a[data-test-selector="recommended-channel"], a[data-a-id^="recommended-channel-"]',
    ) ?? []);
    const recommendedSection = sideLinks[0]?.closest('.side-nav-section');
    const sidebarExpanded = showMore(
        recommendedSection?.querySelector('button[data-a-target="side-nav-show-more-button"]'),
        'sidebar',
    );
    if (!sideLinks.length && sidebar?.querySelector('[data-a-target="side-nav-header-collapsed"]')) {
        const groups = [...sidebar.querySelectorAll('.side-nav-section[role="group"]')];
        // On the home page the collapsed live recommendations follow the subscriptions.
        if ((guest && groups.length === 1) || groups.length === 2) {
            sideLinks = [...groups.at(-1).querySelectorAll('a.side-nav-card[href]')];
        }
    }

    const main = document.querySelector('[data-a-target="front-page-main-content"]');
    const streamSelector = 'a[data-a-target="preview-card-channel-link"]';
    const headings = [...(main?.querySelectorAll('h2[id]') ?? [])];
    const liveHeading = headings.find(heading => heading.querySelector('a[href="/directory/all"]'));
    if (liveHeading) {
        headings.splice(headings.indexOf(liveHeading), 1);
        headings.unshift(liveHeading);
    }
    let shelf = [];
    let shelfExpanded = false;
    for (const heading of headings) {
        let section = heading.parentElement;
        while (section && section !== main && section.querySelectorAll('h2[id]').length === 1) {
            const links = [...section.querySelectorAll(streamSelector)];
            if (links.length) {
                if (heading === liveHeading) {
                    const labels = section.querySelectorAll('[data-a-target="tw-core-button-label-text"] p[aria-label]');
                    const more = [...labels].find(label =>
                        !label.closest('article') &&
                        /^(show more|показать ещ[её]|показать больше)$/i.test(label.getAttribute('aria-label').trim()),
                    )?.closest('button');
                    shelfExpanded = showMore(more, 'shelf');
                }
                shelf = links.slice(0, 30).flatMap(link => {
                    const login = channel(link);
                    if (!login) return [];
                    const article = link.closest('article');
                    return [{
                        login,
                        title: text(link, '[data-a-target="preview-card-title-link"]'),
                        name: text(link, 'p[title]'),
                        game: text(article, '[data-a-target="preview-card-game-link"]'),
                        avatar: image(article, '[data-test-selector="preview-card-avatar"] img'),
                        preview: image(article, '[data-a-target="preview-card-image-link"] img'),
                        viewers: viewers(text(article, '[data-a-target="video-preview-card-viewers-count"]')),
                    }];
                });
                break;
            }
            section = section.parentElement;
        }
        if (shelf.length) break;
    }
    const carousel = document.querySelector('[data-a-target="front-page-carousel"]');
    const featureName = carousel?.querySelector('[data-a-target="carousel-display-name"]');
    const featureLogin = channel(featureName?.closest('a[href]'));
    const featured = featureLogin ? {
        login: featureLogin,
        name: featureName.textContent.trim(),
        game: text(carousel, 'a[href^="/directory/category/"]'),
        title: text(carousel, '[data-test-selector="carousel-title"]'),
        avatar: image(carousel, '.tw-avatar img'),
        viewers: viewers(text(carousel, '[data-a-target="video-preview-card-viewers-count"]')),
    } : null;

    return {
        sidebar: sideLinks.slice(0, 30).flatMap(link => {
            const login = channel(link);
            if (!login) return [];
            const avatar = link.querySelector('.side-nav-card__avatar img');
            const status = link.querySelector('[data-a-target="side-nav-live-status"]');
            return [{
                login,
                name: text(link, '[data-a-target="side-nav-title"]') || avatar?.alt || '',
                game: text(link, '.side-nav-card__metadata p'),
                avatar: avatar?.src ?? '',
                viewers: viewers(text(status, 'span[aria-hidden="true"]')),
            }];
        }),
        shelf,
        featured,
        guest,
        expanding: sidebarExpanded || shelfExpanded,
    };
})()
