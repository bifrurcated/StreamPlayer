// Optional publisher-hosted guest playlist endpoint for the native HLS player.
const playbackQuery = "ed230aa1e33e07eebb8928504583da78a5173989fadfb1ac94be06a04f3cdbe9";
const playerClient = "kimne78kx3ncx6brgo4mv6wki5h1ko";

async function readText(response, limit) {
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let size = 0;
  let text = "";
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) return text + decoder.decode();
      size += value.byteLength;
      if (size > limit) {
        await reader.cancel();
        throw new Error("Upstream response too large");
      }
      text += decoder.decode(value, { stream: true });
    }
  } finally {
    reader.releaseLock();
  }
}

export default {
  async fetch(request) {
    if (request.method !== "GET") return new Response(null, { status: 405, headers: { Allow: "GET" } });
    const match = /^\/live\/([a-z0-9_]{1,64})$/i.exec(new URL(request.url).pathname);
    if (!match) return new Response(null, { status: 404 });

    const login = match[1].toLowerCase();
    const signal = AbortSignal.timeout(5500);
    try {
      const access = await fetch("https://gql.twitch.tv/gql", {
        method: "POST", redirect: "error", signal,
        headers: { "Client-ID": playerClient, "Content-Type": "application/json", Origin: "https://player.twitch.tv" },
        body: JSON.stringify({
          operationName: "PlaybackAccessToken",
          variables: { isLive: true, login, isVod: false, vodID: "", platform: "site", playerType: "embed" },
          extensions: { persistedQuery: { version: 1, sha256Hash: playbackQuery } }
        })
      });
      if (!access.ok) return new Response(null, { status: access.status });
      const doc = JSON.parse(await readText(access, 256 * 1024));
      const token = doc.data?.streamPlaybackAccessToken;
      if (token === null) return new Response(null, { status: 404 });
      if (!token?.value || !token.signature) return new Response(null, { status: 502 });

      const master = new URL(`https://usher.ttvnw.net/api/v2/channel/hls/${login}.m3u8`);
      master.search = new URLSearchParams({
        allow_source: "true", allow_audio_only: "true", fast_bread: "true",
        playlist_include_framerate: "true", multigroup_video: "true",
        platform: "web", supported_codecs: "av1,h265,h264", sig: token.signature, token: token.value
      });
      const response = await fetch(master, { redirect: "error", signal });
      if (!response.ok) return new Response(null, { status: response.status });
      const playlist = await readText(response, 4 * 1024 * 1024);
      if (!playlist.trimStart().startsWith("#EXTM3U") || !playlist.includes("#EXT-X-STREAM-INF:")) {
        return new Response(null, { status: 502 });
      }
      // Relative media URLs refer to Usher even when the client fetched this Worker.
      const absolutePlaylist = playlist.split(/\r?\n/).map(line =>
        line.trim() && !line.trimStart().startsWith("#") ? new URL(line.trim(), master).href : line
      ).join("\n");
      return new Response(absolutePlaylist, {
        headers: { "Content-Type": "application/vnd.apple.mpegurl", "Cache-Control": "private, no-store" }
      });
    } catch {
      return new Response(null, { status: signal.aborted ? 504 : 502 });
    }
  }
};
