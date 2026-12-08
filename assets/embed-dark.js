(() => {
  "use strict";
  if (window.parent === window) return;
  const {origin, pathname} = location;
  const player = origin === "https://player.twitch.tv";
  const chat = origin === "https://www.twitch.tv" && /^\/embed\/[a-z0-9_]{1,25}\/chat\/?$/i.test(pathname);
  const clip = origin === "https://clips.twitch.tv" && pathname === "/embed";
  if (!player && !chat && !clip) return;
  if (player || chat) {
    const surfaceOrigin = location.ancestorOrigins[0];
    if (surfaceOrigin) {
      let watchKeys = false;
      window.addEventListener("message", ({source, origin, data}) => {
        if (source === parent && origin === surfaceOrigin && data?.type === "watch-keys") {
          watchKeys = data.enabled === true;
        }
      });
      window.addEventListener("keydown", event => {
        if (!watchKeys || !event.isTrusted || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey ||
            event.target.closest?.("input,textarea,select,[contenteditable],[role=textbox],[role=slider],[role=menu],[role=listbox],[role=combobox]")) return;
        const space = player && event.key === " ";
        const arrow = event.key === "ArrowDown" || event.key === "ArrowUp";
        if (!space && !arrow) return;
        if ((!player || space) &&
            event.target.closest?.("button,a,[role=button],[role=link],[role=checkbox],[role=switch],[role=menuitem]")) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        if (space) {
          if (!event.repeat) parent.postMessage({type:"watch-pause"}, surfaceOrigin);
        } else {
          parent.postMessage({type:"watch-arrow", direction:event.key === "ArrowDown" ? 1 : -1}, surfaceOrigin);
        }
      }, true);
      parent.postMessage({type:"watch-keys-ready"}, surfaceOrigin);
      if (player) window.addEventListener("wheel", event => {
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
