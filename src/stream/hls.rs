use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use url::Url;

use super::Variant;

// A CODECS field can contain commas inside quotes.
fn attributes(mut input: &str) -> HashMap<&str, &str> {
    let mut values = HashMap::new();
    while let Some((key, rest)) = input.split_once('=') {
        let (value, tail) = if let Some(quoted) = rest.strip_prefix('"') {
            let Some((value, tail)) = quoted.split_once('"') else {
                break;
            };
            (value, tail.trim_start_matches(','))
        } else {
            rest.split_once(',').unwrap_or((rest, ""))
        };
        values.insert(key.trim(), value);
        input = tail;
    }
    values
}

struct Rendition {
    variant: Variant,
    resolution: u32,
    fps: u32,
    source_rank: u8,
    codec: &'static str,
}

fn source_marker(value: &str) -> bool {
    value.eq_ignore_ascii_case("chunked")
        || value.eq_ignore_ascii_case("source")
        || value.to_ascii_lowercase().contains("(source)")
}

fn rendition(url: Url, attrs: &HashMap<&str, &str>, media: &HashMap<&str, &str>) -> Rendition {
    let attr = |key| attrs.get(key).copied().unwrap_or_default();
    let group = attr("VIDEO");
    let media_name = media.get(group).copied().unwrap_or(attr("NAME"));
    let stable = attr("STABLE-VARIANT-ID");
    let ivs_name = attr("IVS-NAME");
    let codecs = attr("CODECS");
    let codec = codecs
        .split(',')
        .map(str::trim)
        .find_map(|c| match c.split('.').next()? {
            "avc1" | "avc3" => Some("H.264"),
            "hvc1" | "hev1" => Some("HEVC"),
            "av01" => Some("AV1"),
            "vp09" => Some("VP9"),
            _ => None,
        })
        .unwrap_or("");
    let audio = [group, stable, ivs_name]
        .iter()
        .any(|s| s.eq_ignore_ascii_case("audio_only"))
        || (!codecs.is_empty()
            && codecs
                .split(',')
                .map(str::trim)
                .all(|c| c.starts_with("mp4a") || c == "opus"));
    let source_rank = if audio || attr("IVS-VARIANT-SOURCE").eq_ignore_ascii_case("transcode") {
        0
    } else if [group, stable, ivs_name, media_name]
        .into_iter()
        .any(source_marker)
        || url
            .path_segments()
            .is_some_and(|mut parts| parts.any(|p| p.eq_ignore_ascii_case("chunked")))
    {
        2 // Explicit Twitch original rendition, including legacy group names.
    } else if attr("IVS-VARIANT-SOURCE").eq_ignore_ascii_case("source") {
        1 // Enhanced Broadcasting can flag every broadcaster-supplied encode this way.
    } else {
        0
    };
    let resolution = attr("RESOLUTION");
    let dimensions = resolution
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)));
    let height = dimensions.map_or(0, |(w, h)| w.min(h));
    let rate = attr("FRAME-RATE").parse::<f64>().unwrap_or(0.0);
    let fps = (rate * 1000.0).round() as u32;
    let name = if audio {
        crate::i18n::text("Только звук").to_owned()
    } else if height > 0 {
        let mut label = format!("{height}p");
        if fps > 0 {
            label.push_str(&format!("{rate:.0}"));
        }
        if dimensions.is_some_and(|(w, h)| h > w) {
            label.push_str(crate::i18n::text(" · вертикальное"));
        }
        label
    } else {
        [media_name, ivs_name, group, stable]
            .into_iter()
            .find(|name| !name.is_empty() && !source_marker(name))
            .unwrap_or(if source_rank > 0 {
                crate::i18n::text("Исходное")
            } else {
                crate::i18n::text("Видео")
            })
            .to_owned()
    };
    let id = format!(
        "{}|{resolution}|{fps}|{codecs}|{}",
        if stable.is_empty() { group } else { stable },
        attr("VIDEO-RANGE")
    );
    Rendition {
        variant: Variant {
            audio_only: audio,
            via_proxy: false,
            name,
            codec,
            height,
            id,
            is_source: false,
            url: url.to_string(),
            bandwidth: attr("BANDWIDTH").parse().unwrap_or(0),
        },
        resolution: height,
        fps,
        source_rank,
        codec,
    }
}

pub(super) fn variants(body: &str, base: &Url) -> Result<Vec<Variant>> {
    let media: HashMap<_, _> = body
        .lines()
        .filter_map(|line| {
            let attrs = attributes(line.trim().strip_prefix("#EXT-X-MEDIA:")?);
            (attrs.get("TYPE") == Some(&"VIDEO"))
                .then_some((*attrs.get("GROUP-ID")?, *attrs.get("NAME")?))
        })
        .collect();
    let mut pending = None;
    let mut renditions = Vec::new();
    for line in body.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(attributes(value));
        } else if !line.is_empty() && !line.starts_with('#') {
            if let Some(attrs) = pending.take() {
                renditions.push(rendition(base.join(line)?, &attrs, &media));
            }
        }
    }
    if renditions.is_empty() {
        bail!(
            "{}",
            crate::i18n::text("В плейлисте Twitch нет доступного качества")
        )
    }
    let original = renditions
        .iter_mut()
        .filter(|r| r.source_rank > 0)
        .max_by_key(|r| (r.source_rank, r.resolution, r.fps, r.variant.bandwidth));
    if let Some(original) = original {
        original.variant.is_source = true;
    }
    renditions.sort_by_key(|r| {
        std::cmp::Reverse((
            if r.variant.is_source && r.resolution == 0 {
                u32::MAX
            } else {
                r.resolution
            },
            r.fps,
            r.variant.is_source,
            r.variant.bandwidth,
        ))
    });
    let mut seen = std::collections::HashSet::new();
    renditions.retain(|r| seen.insert(r.variant.key().to_owned()));
    let mut names = HashMap::new();
    for r in &renditions {
        *names.entry(r.variant.name.clone()).or_insert(0) += 1;
    }
    Ok(renditions
        .into_iter()
        .map(|mut r| {
            if names[&r.variant.name] > 1 && !r.codec.is_empty() {
                r.variant.name.push_str(" · ");
                r.variant.name.push_str(r.codec);
            }
            r.variant
        })
        .collect())
}
// A low-resolution CDN response can omit a source rendition which the same
// authorized master advertises on the Windows route. Keep every primary
// rendition and add only actual higher resolutions from that second response.
pub(super) fn with_higher_qualities(
    mut primary: Vec<Variant>,
    alternate: impl FnOnce() -> Result<Vec<Variant>>,
) -> Vec<Variant> {
    let ceiling = primary.iter().map(|v| v.height).max().unwrap_or_default();
    if !super::needs_higher_quality(&primary) {
        return primary;
    }
    let Ok(mut extra) = alternate() else {
        return primary;
    };
    extra.retain(|v| v.height > ceiling);
    if extra.iter().any(|v| v.is_source) {
        for v in primary.iter_mut().filter(|v| v.is_source) {
            v.is_source = false;
            // Preserve a separate key if the CDN also published a transcode
            // with the same stable ID and video parameters as its source.
            v.id.push_str("|lower-source");
        }
    }
    // Both inputs are already in video quality order.
    extra.extend(primary);
    extra
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Resource {
    pub url: Url,
    pub range: Option<(u64, u64)>,
}

#[derive(Clone, Debug)]
pub(super) struct Segment {
    pub sequence: u64,
    pub resource: Resource,
    pub init: Option<Resource>,
    pub discontinuity: bool,
    pub start: Option<i64>,
    pub duration: i64,
    pub prefetch: bool,
}

pub(super) struct Playlist {
    pub segments: Vec<Segment>,
    pub ended: bool,
}

fn byte_range(input: &str, previous_end: Option<u64>) -> Result<(u64, u64)> {
    let (length, offset) = match input.split_once('@') {
        Some((len, start)) => (len, start.parse::<u64>()?),
        None => (
            input,
            previous_end.context(crate::i18n::text("Нет начала диапазона HLS"))?,
        ),
    };
    let len = length.parse::<u64>()?;
    if len == 0 || offset.checked_add(len).is_none() {
        bail!("{}", crate::i18n::text("Некорректный диапазон HLS"))
    }
    Ok((offset, len))
}

pub(super) fn playlist(body: &str, base: &Url) -> Result<Playlist> {
    if !body.trim_start().starts_with("#EXTM3U") {
        bail!("{}", crate::i18n::text("Некорректный плейлист HLS"))
    }
    let mut segments: Vec<Segment> = Vec::new();
    let mut sequence = 0;
    let mut duration = None;
    let mut typical_duration = 2000;
    let mut start = None;
    let mut init = None;
    let mut next_range = None;
    let mut discontinuity = false;
    let mut ended = false;
    for line in body.lines().map(str::trim) {
        let (raw_url, prefetch) = if let Some(s) = line.strip_prefix("#EXT-X-TWITCH-PREFETCH:") {
            (s, true)
        } else if !line.is_empty() && !line.starts_with('#') {
            (line, false)
        } else {
            if let Some(s) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                sequence = s.parse()?;
            } else if let Some(s) = line.strip_prefix("#EXTINF:") {
                let seconds = s.split(',').next().unwrap_or("").parse::<f64>()?;
                if !seconds.is_finite() || !(0.0..=86400.0).contains(&seconds) {
                    bail!(
                        "{}",
                        crate::i18n::text("Некорректная длительность сегмента")
                    )
                }
                duration = Some(((seconds * 1000.0).round() as i64).max(1));
            } else if let Some(s) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
                start = OffsetDateTime::parse(s, &Rfc3339)
                    .ok()
                    .map(|t| (t.unix_timestamp_nanos() / 1_000_000) as i64);
            } else if let Some(s) = line.strip_prefix("#EXT-X-MAP:") {
                let attrs = attributes(s);
                let uri = attrs
                    .get("URI")
                    .context(crate::i18n::text("В EXT-X-MAP отсутствует URI"))?;
                init = Some(Resource {
                    url: base.join(uri)?,
                    range: attrs
                        .get("BYTERANGE")
                        .map(|r| byte_range(r, None))
                        .transpose()?,
                });
            } else if let Some(s) = line.strip_prefix("#EXT-X-BYTERANGE:") {
                next_range = Some(s);
            } else if let Some(s) = line.strip_prefix("#EXT-X-KEY:") {
                if attributes(s).get("METHOD") != Some(&"NONE") {
                    bail!(
                        "{}",
                        crate::i18n::text("Этот эфир использует неподдерживаемое шифрование HLS")
                    )
                }
            } else if line == "#EXT-X-DISCONTINUITY" {
                discontinuity = true;
            } else if line == "#EXT-X-ENDLIST" {
                ended = true;
            }
            continue;
        };
        let url = base.join(raw_url)?;
        let previous_end = segments
            .last()
            .filter(|s| s.resource.url == url)
            .and_then(|s| s.resource.range)
            .map(|(start, len)| start + len);
        let range = next_range
            .take()
            .map(|s| byte_range(s, previous_end))
            .transpose()?;
        let len = duration.take().unwrap_or(typical_duration);
        typical_duration = len;
        segments.push(Segment {
            sequence,
            resource: Resource { url, range },
            init: init.clone(),
            discontinuity,
            start,
            duration: len,
            prefetch,
        });
        start = start.map(|t| t + len);
        sequence = sequence
            .checked_add(1)
            .ok_or_else(|| anyhow!("{}", crate::i18n::text("Переполнение номера сегмента HLS")))?;
        discontinuity = false;
    }
    Ok(Playlist { segments, ended })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn low_primary_master_picks_only_real_higher_renditions_from_the_second_response() {
        let url = Url::parse("https://example.test/master").unwrap();
        let lower = "#EXTM3U\n#EXT-X-STREAM-INF:VIDEO=\"chunked\",RESOLUTION=1280x720\nprimary720\n#EXT-X-STREAM-INF:RESOLUTION=640x360\nprimary360";
        let higher = "#EXTM3U\n#EXT-X-STREAM-INF:VIDEO=\"chunked\",RESOLUTION=1920x1080\nextra1080\n#EXT-X-STREAM-INF:RESOLUTION=1280x720\nextra720";
        let primary = variants(lower, &url).unwrap();
        let result = with_higher_qualities(primary.clone(), || variants(higher, &url));
        assert_eq!(
            result
                .iter()
                .map(|v| v.url.split('/').next_back().unwrap())
                .collect::<Vec<_>>(),
            ["extra1080", "primary720", "primary360"]
        );
        assert_eq!(
            result
                .iter()
                .map(Variant::key)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            3
        );
        assert!(result[0].is_source && !result[1].is_source);
        let quad = with_higher_qualities(result, || {
            variants(
                "#EXTM3U\n#EXT-X-STREAM-INF:VIDEO=\"chunked\",RESOLUTION=2560x1440\nextra1440",
                &url,
            )
        });
        assert_eq!(
            quad.iter().map(|v| v.height).collect::<Vec<_>>(),
            [1440, 1080, 720, 360]
        );
        assert_eq!(quad.iter().filter(|v| v.is_source).count(), 1);
        with_higher_qualities(quad, || panic!("unnecessary secondary request"));
        let fallback = with_higher_qualities(primary.clone(), || anyhow::bail!("offline"));
        assert_eq!(fallback[0].key(), primary[0].key());
        assert_eq!(fallback.len(), primary.len());
        let same = with_higher_qualities(primary.clone(), || Ok(primary.clone()));
        assert_eq!(same.len(), primary.len());
        assert!(same[0].is_source);
    }
    #[test]
    fn labels_twitch_variants_without_media_groups() {
        let body="#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=200,CODECS=\"avc1.4d402a,mp4a.40.2\",RESOLUTION=1280x720,FRAME-RATE=59.94\nv1\n#EXT-X-STREAM-INF:BANDWIDTH=150,RESOLUTION=1280x720,FRAME-RATE=30\nv2\n#EXT-X-STREAM-INF:BANDWIDTH=60,CODECS=\"mp4a.40.2\"\na1";
        let parsed = variants(body, &Url::parse("https://example.test/master").unwrap()).unwrap();
        let labels = parsed.iter().map(|v| v.name.as_str()).collect::<Vec<_>>();
        assert_eq!(labels, ["720p60", "720p30", "Только звук"]);
        assert!(parsed.iter().all(|v| !v.is_source));
    }
    #[test]
    fn enhanced_broadcasting_keeps_the_full_resolution_and_each_selectable_encode() {
        let sample = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1280x720,FRAME-RATE=60,CODECS="avc1.4d402a,mp4a.40.2",STABLE-VARIANT-ID="720p60",IVS-VARIANT-SOURCE="source"
720.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1920x1080,FRAME-RATE=60,CODECS="hvc1.1.6.L120,mp4a.40.2",STABLE-VARIANT-ID="1080p60",IVS-VARIANT-SOURCE="source"
1080-source.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=6100000,RESOLUTION=1920x1080,FRAME-RATE=60,CODECS="avc1.64002a,mp4a.40.2",STABLE-VARIANT-ID="1080p60",IVS-VARIANT-SOURCE="transcode"
1080-avc.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3800000,RESOLUTION=1920x1080,FRAME-RATE=60,CODECS="av01.0.08M.08,mp4a.40.2",STABLE-VARIANT-ID="1080p60",IVS-VARIANT-SOURCE="transcode"
1080-av1.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=160000,CODECS="mp4a.40.2",STABLE-VARIANT-ID="audio_only",IVS-VARIANT-SOURCE="source"
audio.m3u8"#;
        let parsed = variants(sample, &Url::parse("https://example.test/master").unwrap()).unwrap();
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed.iter().filter(|v| v.is_source).count(), 1);
        assert_eq!(parsed[0].label(), "Исходное (1080p60 · HEVC)");
        assert!(parsed[0].url.ends_with("1080-source.m3u8"));
        let ids: std::collections::HashSet<_> = parsed.iter().map(Variant::key).collect();
        assert_eq!(ids.len(), parsed.len());
        assert_eq!(parsed[2].label(), "1080p60 · AV1");
        assert_eq!(parsed[3].label(), "720p60");
        assert_eq!(parsed[4].label(), "Только звук");
        assert!(parsed[4].audio_only);
        assert!(parsed[..4].iter().all(|variant| !variant.audio_only));
    }
    #[test]
    fn source_uses_the_broadcasters_rendition_even_with_a_larger_transcode() {
        let base = Url::parse("https://example.test/master.m3u8").unwrap();
        let mut body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=1920x1080,FRAME-RATE=60,IVS-VARIANT-SOURCE=\"source\"\noriginal.m3u8\n".to_owned();
        body.push_str("#EXT-X-STREAM-INF:BANDWIDTH=200,RESOLUTION=1920x1080,FRAME-RATE=60,IVS-VARIANT-SOURCE=\"transcode\"\nother.m3u8");
        let parsed = variants(&body, &base).unwrap();
        assert_eq!(parsed[0].label(), "Исходное (1080p60)");
        assert_ne!(parsed[0].key(), parsed[1].key());
        assert!(parsed[0].url.ends_with("/original.m3u8"));
        let legacy = "#EXTM3U\n#EXT-X-STREAM-INF:VIDEO=\"chunked\",RESOLUTION=1280x720\nlegacy.m3u8\n#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"chunked\",NAME=\"720p (source)\"";
        let reconnected = variants(legacy, &base).unwrap();
        assert_eq!(parsed[0].key(), reconnected[0].key());
    }
    #[test]
    fn parses_prefetch_map_range_and_clock() {
        let base = Url::parse("https://example.test/a/music.m3u8").unwrap();
        let sample = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:17\n#EXT-X-MAP:URI=\"init\",BYTERANGE=\"44@0\"\n#EXT-X-PROGRAM-DATE-TIME:2025-01-01T00:00:00Z\n#EXTINF:2.0,\nsegment1\n#EXT-X-TWITCH-PREFETCH:segment2";
        let parsed = playlist(sample, &base).unwrap();
        assert_eq!(parsed.segments.len(), 2);
        let second = &parsed.segments[1];
        assert_eq!(second.sequence, 18);
        assert!(second.prefetch);
        assert_eq!(second.init.as_ref().unwrap().range, Some((0, 44)));
        assert_eq!(
            second.start.unwrap() - parsed.segments[0].start.unwrap(),
            2000
        );
        assert_eq!(
            second.resource.url.as_str(),
            "https://example.test/a/segment2"
        );
    }
}
