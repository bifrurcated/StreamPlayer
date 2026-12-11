(() => {
  "use strict";
  const host = window.chrome?.webview;
  if (!host) return;

  let messages = Object.create(null);
  const tr = source => Object.hasOwn(messages, source) ? messages[source] : source;
  const labels = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const node = walker.currentNode;
    if (/[А-Яа-яЁё]/.test(node.data)) labels.push([node, null, node.data]);
  }
  for (const el of document.body.querySelectorAll("[aria-label],[title],[placeholder]")) {
    for (const name of ["aria-label","title","placeholder"]) {
      const value = el.getAttribute(name);
      if (value && /[А-Яа-яЁё]/.test(value)) labels.push([el, name, value]);
    }
  }
  function setLanguage(data) {
    messages = data.messages || Object.create(null);
    document.documentElement.lang = data.locale;
    document.getElementById("seven-picker").dir = data.locale === "ar" ? "rtl" : "ltr";
    for (const [node, name, source] of labels) {
      if (name) node.setAttribute(name, tr(source));
      else node.data = tr(source);
    }
    document.getElementById("player").dataset.loadingLabel = tr("Подключаем видео…");
    const chatFrame = chat.querySelector("iframe");
    if (chatFrame) chatFrame.title = tr("Чат Twitch · ") + chatFrame.dataset.channel;
    document.dispatchEvent(new CustomEvent("stream-player-language", {detail: {pixels:tr(" пикселей")}}));
    updatePicker();
  }

  let player;
  let loadingLibrary = false;
  let readyDeadline;
  let restoreTimer;
  let readyTimedOut = false;
  let ready = false;
  let selection;
  let applied;
  let quality;
  let volume = 1;
  let muted = false;
  let wantPaused = false;
  let seekTo;
  let playing = false;
  let lastSnapshot;
  let watchKeys = false;
  let sentAt = 0;
  const chat = document.getElementById("chat");
  const picker = document.getElementById("seven-picker");
  const chatLoading = document.getElementById("chat-loading");
  const toggle = document.getElementById("seven-toggle");
  const search = document.getElementById("seven-search");
  const provider = document.getElementById("emote-provider");
  const grid = document.getElementById("seven-items");
  const more = document.getElementById("seven-more");
  const pickerScroll = document.getElementById("seven-scroll");
  const notice = document.getElementById("seven-status");
  const chatNotice = document.getElementById("chat-notice");
  const communitySwitch = document.getElementById("community-emotes");
  const filters = document.getElementById("seven-filters");
  const frequent = document.getElementById("seven-frequent");
  const retry = document.getElementById("seven-retry");
  const sections = ["channel", "frequent", "global"].map(id => document.getElementById(id + "-emotes"));
  const jobs = new WeakMap();
  let onlyFrequent = false;
  let emoteRequest = 0;
  let pendingUse;
  const localImages = location.protocol === "http:" && location.hostname === "localhost";
  const cachedUrl = url => "./emote?url=" + encodeURIComponent(url);
  const pendingEmotes = new Map();
  let activeEmoteUrls = new Set();
  let communityEnabled = true;
  let noticeTimer;
  let catalog;
  let enhanced = false;
  const pageSize = 60;
  let limit = pageSize;
  let advanceFrame = 0;

  function cachedImage(url) {
    if (pendingEmotes.has(url)) return pendingEmotes.get(url);
    const load = async () => {
      // A busy local queue or proxy must not leave a tile permanently blank.
      for (const delay of [0, 300, 700, 1500, 3000, 5000, 8000, 12000, 20000, 20000, 20000, 20000]) {
        if (delay) await new Promise(resolve => setTimeout(resolve, delay));
        const response = await fetch(cachedUrl(url));
        if (response.ok) return response.blob();
        if (response.status !== 503) break;
      }
      throw Error("image");
    };
    const request = load().finally(() => pendingEmotes.delete(url));
    pendingEmotes.set(url, request);
    return request;
  }

  function sevenPreviewUrl(url) {
    return url.replace(/^(https:\/\/(?:cdn\.7tv\.app|ipv4-1\.eu\.cdn\.7tv\.app)\/emote\/[a-z0-9]+\/)\d+x\.(?:webp|avif|gif|png)$/i,
      (_, base) => base + "1x_static.webp");
  }

  function toChat(type, fields) {
    const frame = chat.querySelector("iframe");
    frame?.contentWindow?.postMessage({type, channel:frame.dataset.channel, ...fields}, "https://www.twitch.tv");
  }
  function sendCatalog() {
    toChat("seven-catalog", {items: communityEnabled ? catalog?.items || [] : [], cached: localImages});
  }

  function setCommunity(enabled, catalogChanged = true) {
    const changed = communityEnabled !== enabled;
    communityEnabled = enabled;
    communitySwitch.setAttribute("aria-checked", String(enabled));
    filters.hidden = !enabled;
    if (changed || catalogChanged) sendCatalog();
    updatePicker();
  }

  communitySwitch.onclick = () => {
    setCommunity(!communityEnabled);
    if (communityEnabled) search.focus({preventScroll:true});
    emit("community-emotes", {enabled: communityEnabled});
  };

  function refreshRetry() {
    retry.hidden = !communityEnabled || !catalog?.failed && !grid.querySelector("[data-failed]");
  }

  const visibleImages = new IntersectionObserver(entries => {
    for (const entry of entries) {
      if (entry.isIntersecting) {
        visibleImages.unobserve(entry.target);
        jobs.get(entry.target)?.();
      }
    }
  }, {root:document.getElementById("seven-scroll"), rootMargin:"80px 0px"});

  function emoteTile(code, url, source, animated) {
    const tile = document.createElement("button");
    tile.className = "emote-tile";
    tile.type = "button";
    tile.dataset.code = code;
    tile.dataset.url = url;
    tile.dataset.loading = "";
    const title = code + " · " + source;
    tile.title = title;
    tile.setAttribute("aria-label", title);
    let image = document.createElement("img");
    image.alt = "";
    let revision = 0;
    async function startImage() {
      if (!tile.isConnected) return;
      const current = ++revision;
      tile.dataset.loading = "";
      delete tile.dataset.failed;
      tile.title = title;
      const active = () => current === revision && tile.isConnected;
      const previewUrl = localImages ? sevenPreviewUrl(url) : url;
      let hasImage = false;
      let hasFullImage = false;
      async function show(address, preview) {
        let objectUrl;
        try {
          const source = localImages ? await cachedImage(address) : address;
          if (!active() || (preview && hasFullImage)) return;
          const next = document.createElement("img");
          next.alt = "";
          next.decoding = "async";
          if (localImages) objectUrl = URL.createObjectURL(source);
          next.src = objectUrl || source;
          await next.decode();
          if (!active() || (preview && hasFullImage)) return;
          image.replaceWith(next);
          image = next;
          hasImage = true;
          hasFullImage = !preview;
          delete tile.dataset.loading;
        } finally {
          if (objectUrl) URL.revokeObjectURL(objectUrl);
        }
      }
      const showPreview = () => show(previewUrl, true).catch(() => {});
      const preview = animated && previewUrl !== url ? showPreview() : null;
      try {
        if (preview) {
          await Promise.race([preview, new Promise(resolve => setTimeout(resolve, 700))]);
        }
        if (active()) await show(url, false);
      } catch {
        if (!hasImage && active() && previewUrl !== url) await (preview || showPreview());
        if (!hasImage && active()) {
          tile.dataset.failed = "";
          tile.title = title + tr(" · изображение недоступно");
        }
      } finally {
        if (active()) {
          delete tile.dataset.loading;
          refreshRetry();
        }
      }
    }
    jobs.set(tile, startImage);
    tile.retryImage = () => {
      visibleImages.observe(tile);
    };
    const caption = document.createElement("span");
    caption.className = "emote-code";
    caption.textContent = code;
    tile.append(image, caption);
    visibleImages.observe(tile);
    return tile;
  }

  function updateSection(section, items) {
    const tiles = section.querySelector(".emote-grid");
    const current = new Map(Array.from(tiles.children, tile => [tile.dataset.key, tile]));
    let cursor = tiles.firstElementChild;
    for (const [code, url, source = "7TV", , animated] of items) {
      const key = JSON.stringify([code, url, source, animated]);
      const tile = current.get(key) || emoteTile(code, url, source, animated);
      tile.dataset.key = key;
      if (tile !== cursor) tiles.insertBefore(tile, cursor);
      cursor = tile.nextElementSibling;
    }
    while (cursor) {
      const next = cursor.nextElementSibling;
      visibleImages.unobserve(cursor);
      cursor.remove();
      cursor = next;
    }
    section.hidden = !items.length;
  }

  function updatePicker() {
    if (picker.hidden) return;
    const filter = search.value.trim().toLowerCase();
    const matches = [];
    const seen = new Set();
    for (const item of communityEnabled ? catalog?.items || [] : []) {
      const [code, , source = "7TV"] = item;
      if ((!provider.value || provider.value === source) && code.toLowerCase().includes(filter) && !seen.has(code)) {
        seen.add(code);
        matches.push(item);
      }
    }
    const count = item => catalog?.frequent?.[item[1]] || 0;
    const favorites = matches.filter(item => count(item) > 0).sort((a, b) => count(b) - count(a));
    const visible = onlyFrequent ? [] : matches.slice(0, limit);
    updateSection(sections[0], visible.filter(item => item[3] === true));
    updateSection(sections[1], favorites.slice(0, onlyFrequent ? limit : 8));
    updateSection(sections[2], visible.filter(item => item[3] !== true));
    more.hidden = (onlyFrequent ? favorites : matches).length <= limit;
    scheduleEmotePage();
    notice.textContent = !communityEnabled ? tr("Смайлики 7TV, BTTV и FFZ отключены.") :
      catalog?.failed ? tr("Часть наборов не загрузилась.") :
      !catalog || catalog.loading ? tr("Загружаем наборы…") :
      onlyFrequent && !favorites.length ? tr("Выберите смайлик в палитре, чтобы добавить его сюда.") :
      !matches.length ? tr("Смайлики не найдены.") : "";
    refreshRetry();
  }

  function closePicker() {
    picker.hidden = true;
    toggle.setAttribute("aria-expanded", "false");
  }

  function setFrequent(enabled) {
    onlyFrequent = enabled;
    frequent.setAttribute("aria-pressed", String(enabled));
    resetEmotePage();
  }

  frequent.onclick = () => setFrequent(!onlyFrequent);
  retry.onclick = () => {
    if (catalog?.failed) emit("retry-community-emotes");
    for (const tile of grid.querySelectorAll("[data-failed]")) tile.retryImage();
    toChat("retry-emote-images", {});
  };

  toggle.onclick = () => {
    if (!picker.hidden) { closePicker(); return; }
    picker.hidden = false;
    toggle.setAttribute("aria-expanded", "true");
    search.value = "";
    setFrequent(false);
    (communityEnabled ? search : communitySwitch).focus({preventScroll:true});
  };
  grid.onclick = event => {
    const {code, url} = event.target.closest("button.emote-tile")?.dataset || {};
    if (!code) return;
    if (!enhanced) {
      notice.textContent = tr("Чат Twitch ещё загружается.");
      return;
    }
    closePicker();
    const request = ++emoteRequest;
    pendingUse = {request, url};
    toChat("insert-seven", {code, request});
  };

  function showNotice(message) {
    clearTimeout(noticeTimer);
    chatNotice.textContent = message;
    chatNotice.hidden = !message;
    if (message) noticeTimer = setTimeout(() => { chatNotice.hidden = true; }, 8000);
  }
  function scheduleEmotePage() {
    if (advanceFrame || picker.hidden || more.hidden) return;
    advanceFrame = requestAnimationFrame(() => {
      advanceFrame = 0;
      if (picker.hidden || more.hidden || !pickerScroll.clientHeight) return;
      if (more.getBoundingClientRect().top <= pickerScroll.getBoundingClientRect().bottom + 36) {
        limit += pageSize;
        updatePicker();
      }
    });
  }

  function resetEmotePage() {
    limit = pageSize;
    pickerScroll.scrollTop = 0;
    updatePicker();
  }

  pickerScroll.addEventListener("scroll", scheduleEmotePage, {passive:true});
  search.oninput = resetEmotePage;
  provider.onchange = resetEmotePage;
  picker.onkeydown = e => {
    if (e.key === "Escape") { closePicker(); toggle.focus(); }
  };
  window.addEventListener("message", ({source, origin, data}) => {
    const videoFrame = document.querySelector("#player iframe");
    if (origin === "https://player.twitch.tv" && videoFrame && source === videoFrame.contentWindow) {
      if (data?.type === "watch-keys-ready") {
        syncWatchKeys();
      } else if (data?.type === "watch-arrow" && (data.direction === 1 || data.direction === -1)) {
        emit("watch-arrow", {direction:data.direction});
      } else if (data?.type === "watch-pause") {
        emit("watch-pause");
      } else if (data?.type === "watch-wheel" && Number.isFinite(data.delta)) {
        emit("watch-wheel", {delta:data.delta});
      }
      return;
    }
    const frame = chat.querySelector("iframe");
    if (!frame || source !== frame.contentWindow || origin !== "https://www.twitch.tv") return;
    if (data?.type === "watch-keys-ready") {
      syncWatchKeys();
      return;
    }
    if (data?.type === "watch-arrow") {
      if (watchKeys && !chat.hidden && (data.direction === 1 || data.direction === -1)) {
        emit("watch-arrow", {direction:data.direction});
      }
      return;
    }
    if (data?.channel !== frame.dataset.channel) return;
    if (data.type === "chat-connect-timeout") scheduleChatRetry(frame);
    if (data.type === "chat-present" && !chat.hidden && !document.hidden) {
      clearTimeout(chatRetryTimer);
      chatRetryTimer = undefined;
      receivedChat = true;
      finishChatLoading(frame);
    }
    if (data.type === "emote-inserted" && pendingUse?.request === data.request) {
      emit("emote-used", {url:pendingUse.url});
      pendingUse = undefined;
    }
    if (data.type === "seven-ready") {
      enhanced = true;
      finishChatLoading(frame);
      toChat("chat-probe", {});
      toChat("use-desk-login", {});
      if (catalog?.channel === data.channel) sendCatalog();
    }
    if (data.type === "emote-fetch" && localImages && communityEnabled && activeEmoteUrls.has(data.url)) {
      void cachedImage(data.url).catch(error => {
        const preview = sevenPreviewUrl(data.url);
        if (preview === data.url) throw error;
        return cachedImage(preview);
      }).then(image => {
        if (image.size > 2 * 1024 * 1024) throw Error("size");
        return new Promise((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve(reader.result);
          reader.onerror = reject;
          reader.readAsDataURL(image);
        });
      }).catch(() => null).then(src => {
        if (frame === chat.querySelector("iframe")) toChat("emote-image", {url:data.url, src});
      });
    }
    if (data.type === "chat-notice" && typeof data.message === "string") {
      const message = tr(data.message.slice(0, 200)).trimEnd();
      showNotice(typeof data.emoteCode === "string" ? message + " " + data.emoteCode.slice(0, 100) : message);
    }
    if (data.type === "viewer-login" && !chat.hidden) emit("viewer-login");
  });

  function finishChatLoading(frame) {
    if (frame !== chat.querySelector("iframe")) return;
    delete chat.dataset.loading;
    chatLoading.hidden = true;
  }

  let chatTimer;
  let chatRetryTimer;
  let receivedChat = false;
  let retries = 0;
  function scheduleChatRetry(frame) {
    if (chatRetryTimer !== undefined || chat.hidden || document.hidden || frame !== chat.querySelector("iframe")) return;
    const delay = 1000 * 2 ** Math.min(retries, 5);
    chatRetryTimer = setTimeout(() => {
      chatRetryTimer = undefined;
      if (chat.hidden || document.hidden || frame !== chat.querySelector("iframe")) return;
      retries = Math.min(retries + 1, 5);
      showChat(true, true);
    }, delay);
  }

  // Count only foreground observations. A stalled or failed navigation may
  // never run the script inside the frame, so it also needs a heartbeat.
  function watchChat(frame) {
    clearInterval(chatTimer);
    clearTimeout(chatRetryTimer);
    chatRetryTimer = undefined;
    receivedChat = false;
    if (!frame || chat.hidden || document.hidden) return;
    let missed = 0;
    let healthy = 0;
    chatTimer = setInterval(() => {
      if (frame !== chat.querySelector("iframe") || chat.hidden || document.hidden) return;
      if (receivedChat) {
        missed = 0;
        if (++healthy >= 6) retries = 0;
      } else {
        healthy = 0;
        if (++missed >= 9) scheduleChatRetry(frame);
      }
      receivedChat = false;
      toChat("chat-probe", {});
    }, 5000);
    toChat("chat-probe", {});
  }
  document.addEventListener("visibilitychange", () => watchChat(chat.querySelector("iframe")));
  document.getElementById("reload-chat").onclick = () => {
    retries = 0;
    if (!chat.hidden && selection?.channel) showChat(true, true);
  };

  function showChat(visible, reload = false) {
    const channel = selection?.channel;
    const current = chat.querySelector("iframe");
    const wasHidden = chat.hidden;
    chat.hidden = !visible || !channel;
    if (chat.hidden) {
      showNotice("");
      closePicker();
    }
    if (!reload && channel && current?.dataset.channel === channel) {
      if (chat.hidden !== wasHidden) watchChat(current);
      return;
    }
    clearInterval(chatTimer);
    clearTimeout(chatRetryTimer);
    chatRetryTimer = undefined;
    if (current?.dataset.channel !== channel) {
      retries = 0;
      closePicker();
    }
    enhanced = false;
    pendingUse = undefined;
    showNotice("");
    if (catalog?.channel !== selection?.channel) {
      catalog = undefined;
      activeEmoteUrls.clear();
      for (const section of sections) updateSection(section, []);
    }
    current?.remove();
    delete chat.dataset.loading;
    chatLoading.hidden = true;
    if (chat.hidden) return;
    const frame = document.createElement("iframe");
    const url = new URL("https://www.twitch.tv/embed/" + channel + "/chat");
    url.searchParams.set("parent", location.hostname);
    url.searchParams.set("darkpopout", "");
    url.searchParams.set("lang", document.documentElement.lang);
    frame.title = tr("Чат Twitch · ") + channel;
    frame.dataset.channel = channel;
    chat.dataset.loading = "";
    chatLoading.hidden = false;
    frame.addEventListener("load", () => finishChatLoading(frame), {once:true});
    frame.addEventListener("error", () => scheduleChatRetry(frame), {once:true});
    frame.src = url.href;
    chat.append(frame);
    watchChat(frame);
  }

  const emit = (type, data = {}) =>
    host.postMessage({ type, generation: selection?.generation ?? 0, ...data });

  const playerArea = document.getElementById("player");
  function syncWatchKeys() {
    const chatOnly = document.body.classList.contains("chat-only");
    const frame = (chatOnly ? chat : playerArea).querySelector("iframe");
    const origin = chatOnly ? "https://www.twitch.tv" : "https://player.twitch.tv";
    if (frame?.src.startsWith(origin + "/")) {
      frame.contentWindow?.postMessage({type:"watch-keys", enabled:watchKeys}, origin);
    }
  }

  function syncFrameKeys(event) {
    if (event.target.matches?.("iframe")) syncWatchKeys();
  }
  playerArea.addEventListener("load", syncFrameKeys, true);
  chat.addEventListener("load", syncFrameKeys, true);
  document.addEventListener("keydown", event => {
    const chatOnly = document.body.classList.contains("chat-only");
    const area = chatOnly ? chat : playerArea;
    if (!watchKeys || !event.isTrusted || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey ||
        (!area.contains(event.target) && event.target !== document.body && event.target !== document.documentElement) ||
        event.target.closest?.("input,textarea,select,[contenteditable],[role=textbox],[role=slider],[role=menu],[role=listbox],[role=combobox]")) return;
    const space = !chatOnly && event.key === " ";
    const arrow = event.key === "ArrowDown" || event.key === "ArrowUp";
    if (!space && !arrow) return;
    if ((chatOnly || space) &&
        event.target.closest?.("button,a,[role=button],[role=link],[role=checkbox],[role=switch],[role=menuitem]")) return;
    event.preventDefault();
    if (space) {
      if (!event.repeat) emit("watch-pause");
    } else {
      emit("watch-arrow", {direction:event.key === "ArrowDown" ? 1 : -1});
    }
  }, true);

  playerArea.addEventListener("wheel", event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || !event.deltaY) return;
    const scale = event.deltaMode === 1 ? 36 : event.deltaMode === 2 ? innerHeight : 1;
    emit("watch-wheel", {delta:event.deltaY * scale});
  }, {passive:true});

  function matchesSelection() {
    if (!ready || !selection || applied !== selection) return false;
    if (selection.channel) {
      return player.getChannel()?.toLowerCase() === selection.channel;
    }
    return String(player.getVideo() ?? "").replace(/^v/i, "") === selection.video;
  }

  function finite(value) {
    return typeof value === "number" && Number.isFinite(value) ? value : null;
  }

  function applyPendingSeek() {
    if (seekTo === undefined || !selection?.video || !matchesSelection()) return;
    const duration = finite(player.getDuration());
    if (duration === null || duration <= 0) return;
    const target = Math.min(seekTo, duration);
    const position = finite(player.getCurrentTime());
    seekTo = undefined;
    if (position === null || Math.abs(position - target) > 0.1) player.seek(target);
    return target;
  }

  function twitchTime(seconds) {
    const total = Math.floor(seconds);
    return Math.floor(total / 3600) + "h" + Math.floor(total / 60) % 60 + "m" + total % 60 + "s";
  }

  function reportState() {
    if (!matchesSelection()) return;
    const requestedPosition = applyPendingSeek();
    const stats = player.getPlaybackStats() || {};
    const qualities = (player.getQualities() || []).map(q => {
      if (typeof q === "string") return { name: q, group: q };
      return { name: q.name || q.group, group: q.group };
    }).filter(q => typeof q.group === "string" && q.group.length);
    const state = {
      generation: selection.generation,
      channel: selection.channel || "", video: selection.video || "",
      playing, paused: player.isPaused(),
      position: selection.video ? (seekTo ?? requestedPosition ?? finite(player.getCurrentTime()) ?? 0) : 0,
      duration: selection.video ? finite(player.getDuration()) ?? 0 : 0,
      quality: player.getQuality() || "", qualities,
      volume: finite(player.getVolume()) ?? volume, muted: player.getMuted(),
      fps: finite(stats.fps), skippedFrames: finite(stats.skippedFrames),
      hlsLatencyBroadcaster: finite(stats.hlsLatencyBroadcaster),
      videoResolution: stats.videoResolution || ""
    };
    const snapshot = JSON.stringify(state);
    if (snapshot !== lastSnapshot || performance.now() - sentAt >= 5000) {
      lastSnapshot = snapshot;
      sentAt = performance.now();
      emit("state", state);
    }
  }

  function applySelection() {
    if (!ready || !selection) return;
    if (applied !== selection) {
      applied = selection;
      if (selection.channel) player.setChannel(selection.channel);
      else player.setVideo(selection.video, selection.start);
    }
    player.setVolume(volume);
    player.setMuted(muted);
    if (wantPaused) player.pause();
    if (quality && matchesSelection()) player.setQuality(quality);
  }

  function createPlayer() {
    if (!selection || player) return;
    // A real live/VOD selection is required to create the single Twitch.Player.
    applied = selection;
    const options = { language: document.documentElement.lang, width: "100%", height: "100%", parent: [location.hostname],
      autoplay: !wantPaused, muted };
    if (selection.channel) options.channel = selection.channel;
    else {
      options.video = selection.video;
      if (selection.start) options.time = twitchTime(selection.start);
    }
    player = new Twitch.Player("player", options);
    setInterval(reportState, 500);
    player.addEventListener(Twitch.Player.READY, () => {
      ready = true;
      delete playerArea.dataset.loading;
      readyTimedOut = false;
      clearTimeout(readyDeadline);
      if (!selection) { player.pause(); return; }
      applySelection();
      emit("ready");
      reportState();
    });
    for (const [event, name] of [
      [Twitch.Player.PLAYING, "playing"], [Twitch.Player.PAUSE, "paused"],
      [Twitch.Player.ENDED, "ended"], [Twitch.Player.OFFLINE, "offline"],
      [Twitch.Player.PLAYBACK_BLOCKED, "blocked"]
    ]) {
      player.addEventListener(event, () => {
        if (!selection && name === "playing") { player.pause(); return; }
        if (!matchesSelection()) return;
        playing = name === "playing";
        if (playing || name === "ended" || name === "blocked" || name === "offline") {
          clearTimeout(restoreTimer);
        }
        // A pause requested while preparing/switching must survive autoplay.
        if (playing && wantPaused) {
          player.pause();
          return;
        }
        if (name === "paused") wantPaused = false;
        emit(name);
        reportState();
      });
    }
  }

  function openPlayer() {
    if (readyTimedOut) {
      // Recover a stalled SDK/iframe in the same WebView. The host sends its
      // latest selection again on bridgeReady after this exceptional reload.
      location.reload();
      return;
    }
    if (!ready && !readyDeadline) {
      playerArea.dataset.loading = "";
      readyDeadline = setTimeout(() => {
        readyTimedOut = true;
        delete playerArea.dataset.loading;
        if (selection) emit("error", { message: tr("Плеер Twitch не ответил. Откройте канал повторно, чтобы переподключиться.") });
      }, 30000);
    }
    if (player) {
      applySelection();
      if (ready) emit("ready");
    } else if (window.Twitch?.Player) {
      createPlayer();
    } else if (!loadingLibrary) {
      loadingLibrary = true;
      const sdk = document.createElement("script");
      sdk.src = "https://player.twitch.tv/js/embed/v1.js";
      sdk.onload = () => {
        loadingLibrary = false;
        if (window.Twitch?.Player) createPlayer();
        else {
          delete playerArea.dataset.loading;
          emit("error", { message: tr("Twitch не предоставил интерфейс плеера.") });
        }
      };
      sdk.onerror = () => {
        loadingLibrary = false;
        delete playerArea.dataset.loading;
        clearTimeout(readyDeadline);
        readyDeadline = undefined;
        sdk.remove();
        emit("error", { message: tr("Не удалось загрузить официальный плеер Twitch. Проверьте подключение и откройте канал повторно.") });
      };
      document.head.append(sdk);
    }
  }

  host.addEventListener("message", ({ data }) => {
    if (!data || !Number.isSafeInteger(data.generation)) return;
    if (data.type === "language") { setLanguage(data); return; }
    try {
      if (data.type === "open-clip") {
        if (selection && data.generation < selection.generation) return;
        if (typeof data.clip !== "string" || !/^[A-Za-z0-9_-]{1,160}$/.test(data.clip)) return;
        if (selection?.clip === data.clip && selection.generation === data.generation) return;
        selection = {clip:data.clip, generation:data.generation};
        showChat(false);
        const url = new URL("https://clips.twitch.tv/embed");
        url.searchParams.set("language", document.documentElement.lang);
        url.searchParams.set("clip", data.clip);
        url.searchParams.set("parent", location.hostname);
        const frame = document.createElement("iframe");
        frame.className = "clip-frame";
        frame.title = tr("Клип Twitch");
        frame.allowFullscreen = true;
        frame.src = url.href;
        document.getElementById("player").replaceChildren(frame);
        return;
      }
      if (data.type === "open" || data.type === "open-chat") {
        if (selection && data.generation < selection.generation) return;
        clearTimeout(restoreTimer);
        const channel = typeof data.channel === "string" && /^[a-z0-9_]{1,25}$/i.test(data.channel)
          ? data.channel.toLowerCase() : undefined;
        const video = typeof data.video === "string" && /^[0-9]{1,20}$/.test(data.video)
          ? data.video : undefined;
        if ((!channel && !video) || (channel && video)) return;
        if (selection && selection.generation !== data.generation) closePicker();
        selection = { channel, video, generation: data.generation,
          start: Math.max(0, finite(data.start) ?? 0) };
        watchKeys = data.watchKeys === true;
        document.body.classList.toggle("chat-only", data.type === "open-chat");
        showChat(data.type === "open-chat");
        syncWatchKeys();
        if (data.type !== "open") return;
        wantPaused = data.paused === true;
        if (finite(data.volume) !== null) volume = Math.min(1, Math.max(0, data.volume));
        if (typeof data.muted === "boolean") muted = data.muted;
        playing = false;
        quality = undefined;
        seekTo = video && selection.start > 0 ? selection.start : undefined;
        lastSnapshot = undefined;
        openPlayer();
        return;
      }
      if (!selection || data.generation !== selection.generation) return;
      if (["play", "pause", "restore", "stop"].includes(data.type)) {
        clearTimeout(restoreTimer);
        emit("command-received", { command: data.type });
      }
      switch (data.type) {
        case "watch-keys":
          watchKeys = data.enabled === true;
          syncWatchKeys();
          break;
        case "seven":
          if (Array.isArray(data.items) && data.channel === selection?.channel) {
            const prev = catalog?.items;
            const changed = !prev || prev.length !== data.items.length ||
              data.items.some((item, index) => item[0] !== prev[index][0] || item[1] !== prev[index][1]);
            catalog = data;
            if (changed) activeEmoteUrls = new Set(data.items.map(item => item[1]));
            setCommunity(data.enabled !== false, changed);
          }
          break;
        case "audio":
          if (finite(data.volume) !== null) volume = Math.min(1, Math.max(0, data.volume));
          if (typeof data.muted === "boolean") muted = data.muted;
          if (ready) { player.setVolume(volume); player.setMuted(muted); }
          break;
        case "play":
          wantPaused = false;
          if (ready) player.play();
          break;
        case "restore": {
          wantPaused = false;
          if (!ready) break;
          const restored = selection;
          player.play();
          // The first play can coincide with an asynchronous Windows/iframe
          // visibility transition. Reconcile once if the SDK is still paused.
          restoreTimer = setTimeout(() => {
            if (selection === restored && !wantPaused && player.isPaused()) {
              player.play();
              emit("command-received", { command: "restore-retry" });
            }
          }, 1250);
          break;
        }
        case "pause":
          wantPaused = true;
          if (ready) player.pause();
          break;
        case "stop":
          wantPaused = true;
          if (ready) player.pause();
          selection = undefined;
          showChat(false);
          break;
        case "seek":
          if (selection.video && finite(data.seconds) !== null) {
            seekTo = Math.max(0, data.seconds);
            reportState();
          }
          break;
        case "quality":
          if (typeof data.quality === "string") {
            quality = data.quality;
            if (matchesSelection()) player.setQuality(quality);
          }
          break;
      }
    } catch {
      emit("error", { message: tr("Twitch не смог выполнить команду плеера.") });
    }
  });
  emit("bridgeReady");
})();
