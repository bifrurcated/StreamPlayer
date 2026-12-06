//! A guest relay returns the master playlist. All subsequent requests go to Twitch.
use super::*;

const ORIGIN: &str = match option_env!("STREAM_PLAYER_PLAYLIST_RELAY") {
    Some(origin) => origin,
    None => "https://eu2.luminous.dev",
};

pub(crate) fn provider() -> String {
    Url::parse(ORIGIN)
        .ok()
        .and_then(|u| u.domain().map(str::to_owned))
        .unwrap_or_default()
}

fn master_url(origin: &str, channel: &str) -> Result<Url> {
    validate_playback_key(channel, true)?;
    let mut url = Url::parse(origin)?;
    anyhow::ensure!(
        url.scheme() == "https"
            && url.domain().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid playlist relay origin"
    );
    url.set_path(&format!("/live/{}", channel.to_ascii_lowercase()));
    url.query_pairs_mut().extend_pairs([
        ("allow_source", "true"),
        ("allow_audio_only", "true"),
        ("fast_bread", "true"),
        ("playlist_include_framerate", "true"),
        ("platform", "web"),
        ("supported_codecs", "av1,h265,h264"),
    ]);
    Ok(url)
}

fn is_cdn(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.domain().is_some_and(|host| {
            [".ttvnw.net", ".live-video.net", ".twitchcdn.net"]
                .iter()
                .any(|suffix| host.ends_with(suffix))
        })
}

pub(super) fn check_cdn(url: &Url) -> Result<()> {
    anyhow::ensure!(
        is_cdn(url),
        "{}",
        crate::i18n::text("Некорректный адрес плейлиста Twitch")
    );
    Ok(())
}

pub(crate) fn lookup(
    channel: &str,
    quality: ProxyQuality,
    codec: Option<&str>,
) -> Result<LiveRoute> {
    anyhow::ensure!(!crate::OFFICIAL_ONLY, "Native HLS disabled in this build");
    let http = transport_builder(None)?
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && is_cdn(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("invalid media redirect")
            }
        }))
        .build()?;
    let client = HlsClient {
        http,
        proxy: None,
        windows_lookup: false,
        relay_quality: Some(quality),
    };
    let variant = track(&client, channel, quality, codec, None)?;
    Ok(LiveRoute {
        client,
        variant,
        fallback: None,
    })
}

pub(super) fn track(
    client: &HlsClient,
    channel: &str,
    quality: ProxyQuality,
    codec: Option<&str>,
    previous: Option<&Variant>,
) -> Result<Variant> {
    let url = master_url(ORIGIN, channel)?;
    let response = http(client.get(url).timeout(Duration::from_secs(6)).send())?;
    let base = response.url().clone();
    let text = text_response(response)?;
    let mut tracks = hls::variants(&text, &base)?;
    tracks.retain(|v| {
        Url::parse(&v.url).is_ok_and(|u| is_cdn(&u))
            && previous.is_none_or(|old| same_rendition(old, v))
    });
    let (variant, _) = playable_proxy_video(quality, tracks, codec, |v| probe_media(client, v))?;
    crate::diagnostics::log(
        json!({"event":"hls-guest-playlist","height":variant.height,"codec":variant.codec}),
    );
    Ok(variant)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_requests_only_include_the_channel_and_player_capabilities() {
        let u = master_url("https://example.org", "Recrent").unwrap();
        assert_eq!(u.path(), "/live/recrent");
        assert_eq!(u.query_pairs().count(), 6);
        assert!(u
            .query_pairs()
            .any(|(k, v)| k == "supported_codecs" && v == "av1,h265,h264"));
        for origin in [
            "http://example.org",
            "https://name:pw@example.org",
            "https://example.org/?auth=x",
        ] {
            assert!(master_url(origin, "recrent").is_err());
        }
        for channel in ["", "foo/bar", "foo?auth=x"] {
            assert!(master_url("https://example.org", channel).is_err());
        }
    }

    #[test]
    fn guest_playlists_and_redirects_only_point_to_twitch_media() {
        assert!(is_cdn(
            &Url::parse("https://euc13.playlist.ttvnw.net/live.m3u8").unwrap()
        ));
        for url in [
            "https://cdn.ttvnw.net.example.com/x",
            "http://cdn.ttvnw.net/x",
            "https://127.0.0.1/x",
            "https://cdn.ttvnw.net:8000/x",
            "https://user@cdn.ttvnw.net/x",
            "https://nottvnw.net/x",
        ] {
            assert!(!is_cdn(&Url::parse(url).unwrap()));
        }
    }
}
