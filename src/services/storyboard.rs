use super::{Services, PLAYER_CLIENT};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::json;
use std::{io::Read, time::Duration};
use url::Url;

const PREVIEW_QUERY: &str = "07e99e4d56c5a7c67117a154777b0baf85a5ffefa393b213f4bc712ccaf85dd6";
const MAX_INDEX_BYTES: u64 = 256 * 1024;

#[derive(Deserialize)]
struct SheetIndex {
    width: u32,
    height: u32,
    rows: u32,
    cols: u32,
    count: u32,
    images: Vec<String>,
}

pub(crate) struct Storyboard {
    frame_size: [u32; 2],
    rows: u32,
    cols: u32,
    count: u32,
    sheets: Vec<Url>,
}

pub(crate) struct PreviewFrame<'a> {
    pub url: &'a str,
    pub size: [u32; 2],
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
}

impl Storyboard {
    pub fn frame(&self, position_ms: i64, duration_ms: i64) -> Option<PreviewFrame<'_>> {
        if duration_ms <= 0 {
            return None;
        }
        let position = position_ms.clamp(0, duration_ms) as u128;
        let index = (position * u128::from(self.count) / duration_ms as u128) as u32;
        let index = index.min(self.count - 1);
        let capacity = self.rows * self.cols;
        let sheet = self.sheets.get((index / capacity) as usize)?;
        let tile = index % capacity;
        let x = tile % self.cols;
        let y = tile / self.cols;
        let u = |column| column as f32 / self.cols as f32;
        let v = |row| row as f32 / self.rows as f32;
        Some(PreviewFrame {
            url: sheet.as_str(),
            size: self.frame_size,
            uv_min: [u(x), v(y)],
            uv_max: [u(x + 1), v(y + 1)],
        })
    }
}

fn is_preview_cdn(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.domain().is_some_and(|host| {
            [
                ".jtvnw.net",
                ".ttvnw.net",
                ".twitchcdn.net",
                ".cloudfront.net",
            ]
            .iter()
            .any(|suffix| host.ends_with(suffix))
        })
}

fn parse_index(base: &Url, content: &[u8]) -> Result<Option<Storyboard>> {
    let directory = base.join(".")?;
    let indexes: Vec<SheetIndex> = serde_json::from_slice(content)?;
    Ok(indexes
        .into_iter()
        .filter_map(|info| {
            if !(1..=640).contains(&info.width)
                || !(1..=360).contains(&info.height)
                || !(1..=64).contains(&info.rows)
                || !(1..=64).contains(&info.cols)
                || !(1..=4096).contains(&info.count)
                || info.images.len() > 128
                || u64::from(info.width)
                    * u64::from(info.height)
                    * u64::from(info.rows)
                    * u64::from(info.cols)
                    > 8_000_000
            {
                return None;
            }
            if info.images.len() < info.count.div_ceil(info.rows * info.cols) as usize {
                return None;
            }
            let sheets = info
                .images
                .iter()
                .map(|path| {
                    let url = directory.join(path).ok()?;
                    (is_preview_cdn(&url)
                        && url.origin() == directory.origin()
                        && url.path().starts_with(directory.path()))
                    .then_some(url)
                })
                .collect::<Option<Vec<_>>>()?;
            Some(Storyboard {
                frame_size: [info.width, info.height],
                rows: info.rows,
                cols: info.cols,
                count: info.count,
                sheets,
            })
        })
        .min_by_key(|board| board.frame_size[0].abs_diff(220)))
}

fn index_from_thumbnail(id: &str, thumbnail: &str) -> Option<Url> {
    let mut url = Url::parse(thumbnail).ok()?;
    if !is_preview_cdn(&url) {
        return None;
    }
    let (directory, _) = url.path().rsplit_once("/thumb/")?;
    let directory = directory.trim_end_matches('/');
    if url.host_str() == Some("static-cdn.jtvnw.net") {
        let (distribution, vod) = directory.strip_prefix("/cf_vods/")?.split_once('/')?;
        if distribution.is_empty() || !distribution.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        return Url::parse(&format!(
            "https://{distribution}.cloudfront.net/{vod}/storyboards/{id}-info.json"
        ))
        .ok();
    }
    let path = format!("{directory}/storyboards/{id}-info.json");
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

fn fetch_index(client: &reqwest::blocking::Client, url: Url) -> Result<Option<Storyboard>> {
    anyhow::ensure!(is_preview_cdn(&url), "invalid seek preview CDN");
    let response = client.get(url).send()?.error_for_status()?;
    let url = response.url().clone();
    let mut body = Vec::new();
    response
        .take(MAX_INDEX_BYTES + 1)
        .read_to_end(&mut body)
        .context("reading seek preview index")?;
    anyhow::ensure!(
        body.len() as u64 <= MAX_INDEX_BYTES,
        "seek preview index is too large"
    );
    parse_index(&url, &body)
}

impl Services {
    pub(crate) fn seek_storyboard(&self, id: &str, thumbnail: &str) -> Result<Option<Storyboard>> {
        if crate::OFFICIAL_ONLY
            || id.is_empty()
            || id.len() > 20
            || !id.bytes().all(|b| b.is_ascii_digit())
        {
            return Ok(None);
        }
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() < 3 && is_preview_cdn(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.error("invalid seek preview redirect")
                }
            }))
            .build()?;
        if let Some(url) = index_from_thumbnail(id, thumbnail) {
            if let Ok(Some(board)) = fetch_index(&client, url) {
                return Ok(Some(board));
            }
        }
        let playback: serde_json::Value = self
            .http
            .post("https://gql.twitch.tv/gql")
            .header("Client-ID", PLAYER_CLIENT)
            .timeout(Duration::from_secs(8))
            .json(&json!({
                "operationName": "VideoPlayer_VODSeekbarPreviewVideo",
                "variables": { "videoID": id, "includePrivate": false },
                "extensions": { "persistedQuery": { "version": 1, "sha256Hash": PREVIEW_QUERY } }
            }))
            .send()?
            .error_for_status()?
            .json()?;
        let Some(url) = playback["data"]["video"]["seekPreviewsURL"].as_str() else {
            return Ok(None);
        };
        fetch_index(&client, Url::parse(url)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_index_from_a_public_twitch_thumbnail() {
        let from_helix =
            "https://static-cdn.jtvnw.net/cf_vods/dgeft87wbj63p/vod//thumb/thumb0-320x180.jpg";
        assert_eq!(
            index_from_thumbnail("123", from_helix).unwrap().as_str(),
            "https://dgeft87wbj63p.cloudfront.net/vod/storyboards/123-info.json",
        );
        let direct = "https://abr.cloudfront.net/media/vod/thumb/thumb0-320x180.jpg?size=320";
        assert_eq!(
            index_from_thumbnail("123", direct).unwrap().as_str(),
            "https://abr.cloudfront.net/media/vod/storyboards/123-info.json",
        );
        assert!(index_from_thumbnail(
            "123",
            "https://static-cdn.jtvnw.net.example.org/vod/thumb/thumb0.jpg"
        )
        .is_none());
    }

    #[test]
    fn chooses_the_correct_preview_tiles_across_sheet_boundaries_and_at_the_end() {
        let base =
            Url::parse("https://static-cdn.jtvnw.net/vod/storyboards/123-info.json").unwrap();
        let board = parse_index(&base, br#"[{"width":220,"height":124,"cols":2,"rows":2,"count":6,"images":["first.jpg","last.jpg"]}]"#).unwrap().unwrap();
        let frame = board.frame(3_999, 6_000).unwrap();
        assert!(frame.url.ends_with("/first.jpg"));
        assert_eq!(frame.size, [220, 124]);
        assert_eq!(frame.uv_min, [0.5, 0.5]);
        assert_eq!(frame.uv_max, [1., 1.]);
        let frame = board.frame(4_000, 6_000).unwrap();
        assert!(frame.url.ends_with("/last.jpg"));
        assert_eq!(frame.uv_min, [0., 0.]);
        assert_eq!(board.frame(6_000, 6_000).unwrap().uv_min, [0.5, 0.]);
        assert!(board.frame(6_000, 0).is_none());
    }

    #[test]
    fn rejects_sheets_outside_the_index_directory_and_incomplete_indexes() {
        let base =
            Url::parse("https://static-cdn.jtvnw.net/vod/storyboards/123-info.json").unwrap();
        for bad in [
            "https://cdn.example.org/frame.jpg",
            "../frame.jpg",
            "//localhost/frame.jpg",
        ] {
            let json =
                json!([{"width":220,"height":124,"cols":2,"rows":2,"count":4,"images":[bad]}]);
            assert!(parse_index(&base, &serde_json::to_vec(&json).unwrap())
                .unwrap()
                .is_none());
        }
        assert!(parse_index(
            &base,
            br#"[{"width":220,"height":124,"cols":2,"rows":2,"count":5,"images":["first.jpg"]}]"#
        )
        .unwrap()
        .is_none());
    }
}
