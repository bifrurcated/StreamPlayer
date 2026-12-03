(() => {
  "use strict";
  const host = window.chrome?.webview;
  if (!host) return;

  const handle = document.getElementById("chat-resize");
  const chat = document.getElementById("chat");
  const player = document.getElementById("player");
  const narrow = matchMedia("(max-width: 699px)");
  const minimum = 246;
  const maximum = 640;
  // CSS and persisted preferences use the total width including the separator.
  let preferred = 320;
  let generation = -1;
  let interaction;
  let pixels = " пикселей";
  document.addEventListener("stream-player-language", ({detail}) => { pixels = detail.pixels; update(); });
  let frame;
  let measureFrame;
  let lastShare;

  const clamp = (value, limit) => Math.max(minimum, Math.min(limit, Math.round(value)));
  const limit = () => clamp(document.documentElement.clientWidth - 400, maximum);
  const actual = () => clamp(preferred, limit());
  const available = () => generation >= 0 && !narrow.matches && !chat.hidden
    && !document.body.matches(".chat-only, .rewards-only");
  const send = (type, width) => host.postMessage({ type, generation, width });

  function reportVideoWidth() {
    if (measureFrame !== undefined) return;
    measureFrame = requestAnimationFrame(() => {
      measureFrame = undefined;
      if (generation < 0 || chat.hidden || document.body.classList.contains("chat-only")) return;
      const width = document.documentElement.clientWidth;
      if (!width) return;
      const share = Math.min(1, player.getBoundingClientRect().width / width);
      if (share <= 0 || share === lastShare) return;
      lastShare = share;
      host.postMessage({ type:"video-width", generation, share });
    });
  }

  function update() {
    chat.style.setProperty("--chat-width", preferred + "px");
    handle.setAttribute("aria-valuemax", String(limit()));
    handle.setAttribute("aria-valuenow", String(actual()));
    handle.setAttribute("aria-valuetext", actual() + pixels);
    reportVideoWidth();
  }

  function change(width) {
    const next = clamp(width, limit());
    if (next === actual()) return;
    interaction.changed = true;
    preferred = next;
    update();
    if (frame === undefined) {
      frame = requestAnimationFrame(() => {
        frame = undefined;
        if (interaction && available()) send("chat-width-preview", preferred);
      });
    }
  }

  function finish(commit) {
    if (!interaction) return;
    const { original, pointer, changed } = interaction;
    interaction = undefined;
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
    document.body.classList.remove("chat-dragging");
    if (pointer !== undefined && handle.hasPointerCapture(pointer)) handle.releasePointerCapture(pointer);
    if (!changed) return;
    if (commit && available()) {
      send("chat-width", preferred);
    } else {
      preferred = original;
      update();
      if (!document.body.matches(".chat-only, .rewards-only")) send("chat-width-preview", preferred);
    }
  }

  handle.addEventListener("pointerdown", event => {
    if (event.button !== 0 || !event.isPrimary || !available() || interaction) return;
    event.preventDefault();
    handle.focus({preventScroll: true});
    interaction = { original: preferred, pointer: event.pointerId, x: event.clientX, width: actual() };
    document.body.classList.add("chat-dragging");
    handle.setPointerCapture(event.pointerId);
  });
  handle.addEventListener("pointermove", event => {
    if (interaction?.pointer === event.pointerId) change(interaction.width + interaction.x - event.clientX);
  });
  handle.addEventListener("pointerup", event => {
    if (interaction?.pointer !== event.pointerId) return;
    change(interaction.width + interaction.x - event.clientX);
    finish(true);
  });
  for (const eventName of ["pointercancel", "lostpointercapture"]) {
    handle.addEventListener(eventName, event => {
      if (interaction?.pointer === event.pointerId) finish(false);
    });
  }

  const keys = ["ArrowLeft", "ArrowRight", "Home", "End"];
  handle.addEventListener("keydown", event => {
    if (event.key === "Escape" && interaction) {
      event.preventDefault();
      finish(false);
      return;
    }
    if (!available() || !keys.includes(event.key) || interaction?.pointer !== undefined) return;
    event.preventDefault();
    interaction ??= { original: preferred };
    const step = event.shiftKey ? 48 : 16;
    switch (event.key) {
      case "ArrowLeft": change(actual() + step); break;
      case "ArrowRight": change(actual() - step); break;
      case "Home": change(minimum); break;
      case "End": change(limit()); break;
    }
  });
  handle.addEventListener("keyup", event => {
    if (keys.includes(event.key) && interaction?.pointer === undefined) finish(true);
  });
  handle.addEventListener("blur", () => finish(interaction?.pointer === undefined));

  // Layout changes may temporarily clamp a wide saved chat. Only an explicit
  // gesture changes that preference; rotating/resizing and hiding chat do not.
  const resize = new ResizeObserver(() => {
    if (!available()) finish(false);
    update();
  });
  resize.observe(document.documentElement);
  resize.observe(player);

  host.addEventListener("message", ({data}) => {
    if (!data || !Number.isSafeInteger(data.generation)) return;
    if (data.type === "open" || data.type === "open-chat") {
      if (data.generation < generation) return;
      finish(false);
      generation = data.generation;
      lastShare = undefined;
      if (Number.isFinite(data.chatWidth)) preferred = clamp(data.chatWidth, maximum);
      update();
    } else if (data.generation === generation) {
      if (data.type === "chat-width" && !interaction && Number.isFinite(data.width)) {
        preferred = clamp(data.width, maximum);
        update();
      } else if (data.type === "chat" && !data.visible) {
        finish(false);
        lastShare = undefined;
      } else if (data.type === "chat") {
        reportVideoWidth();
      }
    }
  });
  update();
})();
