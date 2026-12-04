(() => {
  if (
    window !== window.top ||
    !["https://www.twitch.tv", "https://twitch.tv", "https://passport.twitch.tv"].includes(
      location.origin,
    ) ||
    !/^\/(login|signup)\/?$/.test(location.pathname)
  ) {
    return;
  }

  const providers = ["google", "apple", "amazon"]
    .map((name) => `button:has(img[src$="/twilight-static-assets/${name}-logo.png"])`)
    .join(", ");
  const hideProviders = () => {
    for (const button of document.querySelectorAll(providers)) {
      button.style.setProperty("display", "none", "important");
    }
  };

  hideProviders();
  new MutationObserver(hideProviders).observe(document, { childList: true, subtree: true });
})();
