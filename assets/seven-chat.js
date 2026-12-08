// Runs in the official live-chat frame of this WebView2.
(() => {
  "use strict";
  if (location.origin !== "https://www.twitch.tv" || window.parent === window) return;
  const channel = /^\/embed\/([a-z0-9_]{1,25})\/chat\/?$/i.exec(location.pathname)?.[1];
  const parentOrigin = location.ancestorOrigins[0];
  if (!channel || !parentOrigin) return;
  const tell = (type, extra = {}) => parent.postMessage({ type, channel, ...extra }, parentOrigin);
  let emotes = new Map();
  const unavailable = new Set();
  const pendingImages = new Set();
  const images = new Map();
  let imageBytes = 0;
  let useCache = false;

  function displaySource(url, request = false) {
    if (!url || unavailable.has(url)) return;
    if (!useCache) return url;
    if (images.has(url)) return images.get(url);
    if (request && !pendingImages.has(url)) {
      pendingImages.add(url);
      tell("emote-fetch", {url});
    }
  }
  const lines = ".chat-line__message,[data-a-target='chat-line-message']";
  const fragments = ".text-fragment,[data-a-target='chat-message-text'],[data-a-target='chat-line-message-body'],[data-test-selector='chat-line-message-body']";
  const excluded = "a,button,[contenteditable],.mention-fragment,[data-a-target='chat-message-mention'],[data-seven-code]";
  let sharedLogin = false;

  document.addEventListener("click", event => {
    if (sharedLogin && event.isTrusted && event.target.closest?.("[data-a-target='login-button']")) {
      event.preventDefault();
      event.stopImmediatePropagation();
      tell("viewer-login");
    }
  }, true);

  const editorSelector = [
    "[data-a-target='chat-input']:is([contenteditable='true'],textarea)",
    "[data-a-target='chat-input'] :is([contenteditable='true'],textarea)",
    ".chat-wysiwyg-input__editor [data-slate-editor='true'][contenteditable='true']",
  ].join(",");
  let savedSelection;
  function editorRange(editor) {
    const selection = window.getSelection();
    if (!selection?.rangeCount) return;
    const range = selection.getRangeAt(0);
    if (editor.contains(range.startContainer) && editor.contains(range.endContainer)) return range;
  }
  function rememberSelection(editor) {
    if (!editor?.matches?.(editorSelector) || editor instanceof HTMLTextAreaElement) return;
    const range = editorRange(editor);
    if (range) savedSelection = {editor, range:range.cloneRange()};
  }
  document.addEventListener("selectionchange", () => rememberSelection(document.activeElement));
  document.addEventListener("focusout", event => rememberSelection(event.target), true);

  function insertion(code, before, after) {
    const prefix = /\S$/u.test(before) ? " " : "";
    const suffix = /^\s/u.test(after) ? "" : " ";
    return prefix + code + suffix;
  }
  function insertEmote(code) {
    const editor = [...document.querySelectorAll(editorSelector)].find(el =>
      el.getClientRects().length && getComputedStyle(el).visibility === "visible" && !el.disabled && !el.readOnly &&
      !el.closest("[hidden],[inert],[aria-hidden='true'],[aria-disabled='true']"));
    if (!editor) {
      tell("chat-notice", {message:"Поле ввода Twitch недоступно. Проверьте вход и правила чата канала."});
      return;
    }
    if (editor instanceof HTMLTextAreaElement) {
      const start = editor.selectionStart;
      const end = editor.selectionEnd;
      const text = insertion(code, editor.value.slice(0,start), editor.value.slice(end));
      editor.focus();
      editor.setRangeText(text, start, end, "end");
      editor.dispatchEvent(new InputEvent("input", {bubbles:true, inputType:"insertText", data:text}));
      return true;
    }
    let range = savedSelection?.editor === editor ? savedSelection.range.cloneRange() : null;
    if (!range || !editor.contains(range.commonAncestorContainer)) range = editorRange(editor)?.cloneRange();
    if (!range) {
      const leaves = editor.querySelectorAll("[data-slate-string], [data-slate-zero-width]");
      range = document.createRange();
      range.selectNodeContents(leaves[leaves.length - 1]?.firstChild || editor);
      range.collapse(false);
    }
    editor.focus();
    if (!editor.isContentEditable || document.activeElement !== editor) {
      tell("chat-notice", {message:"Поле ввода Twitch недоступно. Проверьте вход и правила чата канала."});
      return;
    }
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    const before = document.createRange();
    before.selectNodeContents(editor);
    before.setEnd(range.startContainer, range.startOffset);
    const after = document.createRange();
    after.selectNodeContents(editor);
    after.setStart(range.endContainer, range.endOffset);
    // Slate uses U+FEFF as a placeholder in otherwise empty leaves.
    const text = insertion(code, before.toString().replaceAll("\uFEFF",""), after.toString().replaceAll("\uFEFF",""));
    if (editor.hasAttribute("data-slate-editor")) {
      // Slate reads the beforeinput target range directly when updating its
      // model. Focusing the iframe alone may restore an earlier model selection.
      const target = new StaticRange({
        startContainer:range.startContainer, startOffset:range.startOffset,
        endContainer:range.endContainer, endOffset:range.endOffset,
      });
      if (!editor.dispatchEvent(new InputEvent("beforeinput", {
        bubbles:true, cancelable:true, inputType:"insertReplacementText",
        data:text, targetRanges:[target],
      }))) return true;
    }
    const data = new DataTransfer();
    data.setData("text/plain", text);
    // Slate handles paste through its own editor model, so later typing and
    // React rerenders keep the emote. No system clipboard access is needed.
    const accepted = !editor.dispatchEvent(new ClipboardEvent("paste", {
      clipboardData:data, bubbles:true, cancelable:true,
    }));
    if (!accepted && (editor.hasAttribute("data-slate-editor") || !document.execCommand("insertText", false, text))) {
      tell("chat-notice", {message:"Twitch не принял смайлик. Его можно ввести в поле по имени: ", emoteCode:code});
      return false;
    }
    return true;
  }

  function render(part) {
    if (!part.closest(lines) || part.closest(excluded)) return;
    // Keep the author, badges, links and Twitch's own emote elements intact.
    const walk = document.createTreeWalker(part, NodeFilter.SHOW_TEXT);
    const changes = [];
    for (let node; (node = walk.nextNode());) {
      if (node.parentElement.closest(excluded)) continue;
      const tokens = node.data.split(/(\s+)/u);
      let needsRender = false;
      for (const word of tokens) {
        if (displaySource(emotes.get(word), true)) needsRender = true;
      }
      if (needsRender) {
        changes.push([node, tokens]);
      }
    }
    for (const [node, tokens] of changes) {
      const replacement = document.createDocumentFragment();
      for (const token of tokens) {
        const url = emotes.get(token);
        const src = displaySource(url, true);
        if (!src) { replacement.append(token); continue; }
        const image = document.createElement("img");
        image.dataset.sevenCode = token;
        image.alt = image.title = token;
        image.style.cssText = "height:2.5rem;max-width:10rem;object-fit:contain;vertical-align:middle";
        image.addEventListener("error", () => {
          unavailable.add(emotes.get(image.dataset.sevenCode));
          image.replaceWith(document.createTextNode(image.alt));
        });
        image.src = src;
        replacement.append(image);
      }
      node.replaceWith(replacement);
    }
  }
  function scan(node) {
    const element = node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement;
    if (!element?.isConnected || element.closest(excluded)) return;
    const part = element.closest(fragments);
    if (part) render(part);
    else element.querySelectorAll(fragments).forEach(render);
  }
  window.addEventListener("message", ({source, origin, data}) => {
    if (origin !== parentOrigin || source !== parent || data?.channel !== channel) return;
    if (data.type === "chat-probe") {
      // Read-only and quiet rooms have a chat surface even with no messages.
      // A sign-in prompt or a channel restriction is also a usable response.
      const surface = document.querySelector("[data-a-target='chat-input'],[data-a-target='chat-scroller'],.chat-scrollable-area__message-container,[role='log']");
      const room = Boolean(surface?.getClientRects().length);
      const timeout = /\b(?:operation timed out|connection timed out|ERR_(?:CONNECTION_)?TIMED_OUT)\b/i;
      // An error page also has text. Only inspect the whole document when no
      // chat surface or message list exists, so viewers cannot trigger a reload.
      const pageText = !room ? document.body?.innerText.trim() : "";
      const notice = [...document.querySelectorAll("[role='alert'],[data-a-target='chat-room-status']")]
        .some(node => node.getClientRects().length && !node.closest(lines + ",[role='log'],[contenteditable]") &&
          !node.querySelector(lines) && timeout.test(node.innerText));
      if (notice || (pageText && !document.querySelector(lines) && timeout.test(pageText))) tell("chat-connect-timeout");
      else if (room || pageText) tell("chat-present", {room});
      return;
    }
    if (data.type === "use-desk-login") {
      sharedLogin = true;
      return;
    }
    if (data.type === "insert-seven") {
      if (emotes.has(data.code)) {
        try {
          if (insertEmote(data.code)) tell("emote-inserted", {request:data.request});
        }
        catch { tell("chat-notice", {message:"Редактор Twitch обновился. Выберите смайлик ещё раз."}); }
      } else {
        tell("chat-notice", {message:"Этот смайлик больше не доступен в палитре канала."});
      }
      return;
    }
    if (data.type === "retry-emote-images") {
      unavailable.clear();
      document.querySelectorAll(fragments).forEach(render);
      return;
    }
    if (data.type === "emote-image" && pendingImages.delete(data.url)) {
      if (typeof data.src === "string" && /^data:image\/(?:png|gif|webp|jpeg|avif);base64,/.test(data.src)) {
        while (images.size && (images.size >= 128 || imageBytes + data.src.length > 32 * 1024 * 1024)) {
          const [url, src] = images.entries().next().value;
          images.delete(url);
          imageBytes -= src.length;
        }
        images.set(data.url, data.src);
        imageBytes += data.src.length;
        const codes = [];
        for (const [code, url] of emotes) if (url === data.url) codes.push(code);
        if (codes.length) document.querySelectorAll(fragments).forEach(part => {
          if (codes.some(code => part.textContent.includes(code))) render(part);
        });
      } else {
        unavailable.add(data.url);
      }
      return;
    }
    if (data.type === "seven-catalog" && Array.isArray(data.items)) {
      useCache = data.cached === true;
      emotes = new Map(data.items.filter(entry => Array.isArray(entry) &&
        typeof entry[0] === "string" && typeof entry[1] === "string" &&
        /^https:\/\/(?:cdn\.7tv\.app|cdn\.betterttv\.net|cdn\.frankerfacez\.com)\/emote\//.test(entry[1])).reverse());
      for (const image of document.querySelectorAll("img[data-seven-code]")) {
        const src = displaySource(emotes.get(image.dataset.sevenCode), true);
        if (!src) image.replaceWith(document.createTextNode(image.alt));
        else if (src !== image.src) image.src = src;
      }
      document.querySelectorAll(fragments).forEach(render);
    }
  });
  function start() {
    new MutationObserver(records => {
      if (!emotes.size) return;
      const pending = new Set();
      for (const r of records) {
        if (r.type === "characterData") pending.add(r.target);
        else r.addedNodes.forEach(n => pending.add(n));
      }
      pending.forEach(scan);
    }).observe(document.body, {childList: true, subtree: true, characterData: true});
    tell("seven-ready");
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start, {once:true});
  else start();
})();
