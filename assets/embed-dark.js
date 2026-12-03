(() => {
  "use strict";
  if (window.parent === window) return;
  const {origin, pathname} = location;
  const twitchFrame = origin === "https://player.twitch.tv"
    || (origin === "https://clips.twitch.tv" && pathname === "/embed")
    || (origin === "https://www.twitch.tv" && /^\/embed\/[a-z0-9_]{1,25}\/chat\/?$/i.test(pathname));
  if (!twitchFrame) return;
  if (origin === "https://player.twitch.tv") {
    const surfaceOrigin = location.ancestorOrigins[0];
    if (surfaceOrigin) {
      let arrowKeys = false;
      window.addEventListener("message", ({source, origin, data}) => {
        if (source === parent && origin === surfaceOrigin && data?.type === "watch-arrow-keys") {
          arrowKeys = data.enabled === true;
        }
      });
      window.addEventListener("keydown", event => {
        if (!arrowKeys || !event.isTrusted || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey ||
            (event.key !== "ArrowDown" && event.key !== "ArrowUp") ||
            event.target.closest?.("input,textarea,select,[contenteditable],[role=slider],[role=menu],[role=listbox],[role=combobox]")) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        parent.postMessage({type:"watch-arrow", direction:event.key === "ArrowDown" ? 1 : -1}, surfaceOrigin);
      }, true);
      window.addEventListener("wheel", event => {
        if (!event.isTrusted || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || !event.deltaY) return;
        const scale = event.deltaMode === 1 ? 36 : event.deltaMode === 2 ? innerHeight : 1;
        parent.postMessage({type:"watch-wheel", delta:event.deltaY * scale}, surfaceOrigin);
      }, {capture:true, passive:true});
    }
  }

  function setBackground() {
    const root = document.documentElement;
    if (!root) return false;
    root.style.colorScheme = "dark";
    root.style.backgroundColor = "#0e0e10";
    return true;
  }

  if (!setBackground()) {
    const waitForRoot = new MutationObserver(() => {
      if (setBackground()) waitForRoot.disconnect();
    });
    waitForRoot.observe(document, {childList:true});
  }
})();
