// Cloudflare Worker for Stream Player's public Telegram feed.
// Adapted from Flowseal/tg-ws-proxy (MIT). See packaging/THIRD-PARTY.txt.
import { connect } from "cloudflare:sockets";

const domains = ["t.me", "telegram.me", "telegram.org", "telegram.dog", "telesco.pe", "cdn-telegram.org", "telegram-cdn.org"];

export default {
  async fetch(request) {
    const url = new URL(request.url);
    if (url.pathname !== "/apiws") return new Response(null, { status: 404 });
    if (request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
      return new Response("WebSocket required", { status: 426 });
    }
    const host = url.searchParams.get("dst") || "";
    if (host.length > 253 || !host.split(".").every(label => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(label)) ||
        !domains.some(domain => host === domain || host.endsWith("." + domain))) {
      return new Response(null, { status: 403 });
    }

    const socket = connect({ hostname: host, port: 443 });
    try {
      await socket.opened;
    } catch {
      return new Response(null, { status: 502 });
    }
    const [client, server] = Object.values(new WebSocketPair());
    server.binaryType = "arraybuffer";
    server.accept();
    const writer = socket.writable.getWriter();
    let closed = false;
    let queued = 0;
    function close() {
      if (closed) return;
      closed = true;
      try { server.close(1000); } catch {}
      socket.close().catch(() => {});
    }
    server.addEventListener("message", ({ data }) => {
      if (closed) return;
      if (!(data instanceof ArrayBuffer) || queued + data.byteLength > 1024 * 1024) {
        close();
        return;
      }
      queued += data.byteLength;
      // The stream writer preserves the order of overlapping WebSocket events.
      writer.write(new Uint8Array(data)).catch(close).finally(() => { queued -= data.byteLength; });
    });
    server.addEventListener("close", close);
    server.addEventListener("error", close);
    socket.readable.pipeTo(new WritableStream({ write: chunk => server.send(chunk) })).then(close, close);
    return new Response(null, { status: 101, webSocket: client });
  },
};
