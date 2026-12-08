use super::{discovery::CategoryCard, ApiFailure, Services};
use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const PUBLIC_CHANNEL: &str = r#"query ChannelByLogin($login:String!) {
  user(login:$login) {
    id login displayName description profileImageURL(width:300) broadcastSettings {title game {id displayName}}
    stream {id title viewersCount createdAt game {id displayName} freeformTags {name}}
  }
}"#;
const PUBLIC_ARCHIVE: &str = r#"query CurrentArchive($id:ID!) {
  user(id:$id) {stream {id archiveVideo {id title lengthSeconds broadcastType previewThumbnailURL(width:320,height:180)}}}
}"#;
const PUBLIC_VIDEOS: &str = r#"query ChannelVideos($id:ID!,$after:Cursor) {
  user(id:$id) {videos(first:24,sort:TIME,after:$after) {
    pageInfo {hasNextPage} edges {cursor node {id title lengthSeconds broadcastType createdAt viewCount previewThumbnailURL(width:320,height:180)}}
  }}
}"#;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BroadcasterRole {
    #[default]
    Standard,
    Affiliate,
    Partner,
}

#[derive(Clone, Debug)]
pub struct Channel {
    pub id: String,
    pub login: String,
    pub name: String,
    pub description: String,
    pub role: BroadcasterRole,
    pub avatar_url: String,
    pub title: String,
    pub category: Option<CategoryCard>,
    pub language: String,
    pub tags: Vec<String>,
    pub viewers: Option<u64>,
    pub stream_id: Option<String>,
    pub started_at: Option<String>,
    pub created_at: Option<time::OffsetDateTime>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub thumbnail_url: String,
    pub duration_secs: u64,
    pub kind: String,
    pub stream_id: Option<String>,
    pub created_at: Option<String>,
    pub views: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct VideoPage {
    pub videos: Vec<Video>,
    pub cursor: Option<String>,
    pub guest_has_more: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ScheduleEntry {
    #[serde(default)]
    pub start_time: String,
    pub title: String,
    pub category: Option<ScheduleCategory>,
    pub canceled_until: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ScheduleCategory {
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Clip {
    pub id: String,
    #[serde(default)]
    pub game_id: String,
    pub title: String,
    pub creator_name: String,
    pub thumbnail_url: String,
    pub view_count: u64,
    pub duration: f64,
    pub created_at: String,
}

#[derive(Clone, Debug, Default)]
pub struct ClipPage {
    pub clips: Vec<Clip>,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ChannelWeek {
    pub scheduled: Vec<ScheduleEntry>,
    pub archives: Vec<Video>,
}

#[derive(Deserialize)]
struct User {
    id: String,
    login: String,
    display_name: String,
    description: String,
    #[serde(default)]
    broadcaster_type: String,
    profile_image_url: String,
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    id: String,
    title: String,
    #[serde(default)]
    game_id: String,
    #[serde(default)]
    game_name: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    tags: Vec<String>,
    viewer_count: Option<u64>,
    started_at: Option<String>,
}

#[derive(Deserialize)]
struct VideoInfo {
    id: String,
    title: String,
    duration: String,
    thumbnail_url: String,
    stream_id: Option<String>,
    created_at: Option<String>,
    view_count: Option<u64>,
    #[serde(rename = "type")]
    kind: String,
}

impl Services {
    pub fn channel_week(&self, channel: &str, from: time::OffsetDateTime) -> Result<ChannelWeek> {
        use std::collections::HashSet;
        use time::{format_description::well_known::Rfc3339, Duration, OffsetDateTime};
        let end = from + Duration::days(7);
        let now = OffsetDateTime::now_utc();
        let scheduled = if end > now {
            self.schedule(channel, from)?
        } else {
            vec![]
        };
        let mut archives = Vec::new();
        if from < now {
            let mut cursor = None;
            let mut seen = HashSet::new();
            loop {
                let mut query = vec![
                    ("user_id", channel),
                    ("type", "archive"),
                    ("sort", "time"),
                    ("first", "100"),
                ];
                if let Some(after) = cursor.as_deref() {
                    query.push(("after", after));
                }
                let page = parse_page(self.helix(Method::GET, "videos", &query, None)?)?;
                let mut reached_start = false;
                for video in page.videos {
                    let Some(created) = video
                        .created_at
                        .as_deref()
                        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
                    else {
                        continue;
                    };
                    reached_start |= created < from;
                    if created >= from && created < end {
                        archives.push(video);
                    }
                }
                let Some(next) = page.cursor.filter(|_| !reached_start) else {
                    break;
                };
                if !seen.insert(next.clone()) {
                    break;
                }
                cursor = Some(next);
            }
        }
        Ok(ChannelWeek {
            scheduled,
            archives,
        })
    }

    pub fn schedule(
        &self,
        channel: &str,
        from: time::OffsetDateTime,
    ) -> Result<Vec<ScheduleEntry>> {
        let from = from.format(&time::format_description::well_known::Rfc3339)?;
        let response = self.helix(
            Method::GET,
            "schedule",
            &[
                ("broadcaster_id", channel),
                ("start_time", &from),
                ("first", "25"),
            ],
            None,
        );
        match response {
            Ok(value) if value["data"]["segments"].is_null() => Ok(vec![]),
            Ok(value) => serde_json::from_value(value["data"]["segments"].clone())
                .context(crate::i18n::text("Twitch не передал расписание")),
            Err(error)
                if error
                    .downcast_ref::<ApiFailure>()
                    .is_some_and(|e| e.0 == reqwest::StatusCode::NOT_FOUND) =>
            {
                Ok(vec![])
            }
            Err(error) => Err(error),
        }
    }

    pub fn channel_followers(&self, channel: &str, login: &str) -> Result<Option<u64>> {
        if self.saved_login().is_some() {
            if let Some(total) = self
                .helix(
                    Method::GET,
                    "channels/followers",
                    &[("broadcaster_id", channel)],
                    None,
                )
                .ok()
                .and_then(|value| value["total"].as_u64())
            {
                return Ok(Some(total));
            }
        }
        if crate::OFFICIAL_ONLY {
            return Ok(None);
        }
        const FOLLOWERS: &str =
            "query AboutFollowers($login:String!) {user(login:$login) {id followers {totalCount}}}";
        let data = self.discovery_query(FOLLOWERS, json!({"login": login}))?;
        Ok(data["data"]["user"]["followers"]["totalCount"].as_u64())
    }

    pub fn channel_clips(
        &self,
        channel: &str,
        range: Option<std::ops::Range<time::OffsetDateTime>>,
        featured: bool,
        after: Option<&str>,
        complete: bool,
    ) -> Result<ClipPage> {
        use time::format_description::well_known::Rfc3339;
        let limit = if complete {
            "100"
        } else if featured {
            "8"
        } else {
            "24"
        };
        let mut query = vec![("broadcaster_id", channel), ("first", limit)];
        let start;
        let end;
        if let Some(range) = range {
            start = range.start.format(&Rfc3339)?;
            end = range.end.format(&Rfc3339)?;
            query.extend([("started_at", start.as_str()), ("ended_at", end.as_str())]);
        }
        if featured {
            query.push(("is_featured", "true"));
        }
        let mut result = ClipPage::default();
        let mut seen = std::collections::HashSet::new();
        let mut cursor = after.map(str::to_owned);
        loop {
            let mut page_query = query.clone();
            if let Some(after) = cursor.as_deref() {
                anyhow::ensure!(
                    seen.insert(after.to_owned()),
                    "{}",
                    crate::i18n::text("Twitch повторил страницу клипов")
                );
                page_query.push(("after", after));
            }
            let value = self.helix(Method::GET, "clips", &page_query, None)?;
            let clips: Vec<Clip> = serde_json::from_value(value["data"].clone())
                .context(crate::i18n::text("Twitch не передал список клипов"))?;
            result.clips.extend(clips);
            result.cursor = value["pagination"]["cursor"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if !complete || result.cursor.is_none() {
                return Ok(result);
            }
            cursor.clone_from(&result.cursor);
        }
    }

    pub fn clips_in_period(
        &self,
        channel: &str,
        range: std::ops::Range<time::OffsetDateTime>,
    ) -> Result<Vec<Clip>> {
        let mut pending = vec![range];
        let mut collected = Vec::new();
        while let Some(range) = pending.pop() {
            let page = self.channel_clips(channel, Some(range.clone()), false, None, true)?;
            // Helix caps one query near 1,000 items and truncates bounds to minutes.
            let minutes = (range.end - range.start).whole_minutes();
            if page.clips.len() >= 900 && minutes > 1 {
                let middle = range.start + time::Duration::minutes(minutes / 2);
                pending.push(range.start..middle);
                pending.push(middle..range.end);
            } else {
                collected.extend(page.clips);
            }
        }
        Ok(collected)
    }

    pub fn channel(&self, login: &str) -> Result<Channel> {
        if !self.use_helix() {
            let response = self.discovery_query(PUBLIC_CHANNEL, json!({"login":login}))?;
            let mut channel = public_channel(&response["data"]["user"])?;
            channel.role = self.public_broadcaster_role(login);
            return Ok(channel);
        }
        let users = self.helix(Method::GET, "users", &[("login", login)], None)?;
        let mut users: Vec<User> = serde_json::from_value(users["data"].clone())?;
        let user = users.pop().context(crate::i18n::text("Канал не найден"))?;
        let streams = self.helix(Method::GET, "streams", &[("user_id", &user.id)], None)?;
        let mut streams: Vec<Stream> = serde_json::from_value(streams["data"].clone())?;
        let stream = streams.pop();
        Ok(Channel {
            id: user.id,
            login: user.login,
            name: user.display_name,
            description: user.description,
            role: match user.broadcaster_type.as_str() {
                "partner" => BroadcasterRole::Partner,
                "affiliate" => BroadcasterRole::Affiliate,
                _ => BroadcasterRole::Standard,
            },
            avatar_url: user.profile_image_url,
            title: stream.as_ref().map(|s| s.title.clone()).unwrap_or_default(),
            category: stream
                .as_ref()
                .and_then(|s| category(&s.game_id, &s.game_name)),
            language: stream
                .as_ref()
                .map(|s| s.language.clone())
                .unwrap_or_default(),
            tags: stream.as_ref().map(|s| s.tags.clone()).unwrap_or_default(),
            viewers: stream.as_ref().and_then(|s| s.viewer_count),
            started_at: stream.as_ref().and_then(|s| s.started_at.clone()),
            created_at: user.created_at.as_deref().and_then(|value| {
                time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
                    .ok()
            }),
            stream_id: stream.map(|s| s.id),
        })
    }

    pub(crate) fn follows_channel(&self, broadcaster: &str) -> Result<bool> {
        let session = self.credentials()?;
        let value = self.helix(
            Method::GET,
            "channels/followed",
            &[
                ("user_id", &session.user_id),
                ("broadcaster_id", broadcaster),
            ],
            None,
        )?;
        let follows = value["data"]
            .as_array()
            .context(crate::i18n::text("Канал не найден"))?;
        Ok(follows
            .iter()
            .any(|entry| entry["broadcaster_id"].as_str() == Some(broadcaster)))
    }

    fn public_broadcaster_role(&self, login: &str) -> BroadcasterRole {
        const PARTNER: &str = "query DesktopPartnerCheck($login:String!){ user(login:$login){ id roles { isPartner } } }";
        const AFFILIATE: &str = "query DesktopAffiliateCheck($login:String!){ user(login:$login){ id roles { isAffiliate } } }";
        for (query, field, role) in [
            (PARTNER, "isPartner", BroadcasterRole::Partner),
            (AFFILIATE, "isAffiliate", BroadcasterRole::Affiliate),
        ] {
            if self
                .discovery_query(query, json!({"login": login}))
                .is_ok_and(|value| value["data"]["user"]["roles"][field].as_bool() == Some(true))
            {
                return role;
            }
        }
        BroadcasterRole::Standard
    }

    pub fn viewer_count(&self, login: &str) -> Result<Option<u64>> {
        if self.use_helix() {
            let streams = self.helix(Method::GET, "streams", &[("user_login", login)], None)?;
            let data = streams["data"]
                .as_array()
                .context(crate::i18n::text("Twitch не передал список эфиров"))?;
            return data
                .first()
                .map(|s| {
                    s["viewer_count"]
                        .as_u64()
                        .context(crate::i18n::text("Нет данных о зрителях"))
                })
                .transpose();
        }
        const QUERY: &str =
            "query ViewerCount($login:String!) { user(login:$login) { stream { viewersCount } } }";
        let response = self.discovery_query(QUERY, json!({"login":login}))?;
        let stream = &response["data"]["user"]["stream"];
        if stream.is_null() {
            return Ok(None);
        }
        Ok(Some(
            stream["viewersCount"]
                .as_u64()
                .context(crate::i18n::text("Нет данных о зрителях"))?,
        ))
    }

    pub fn videos(&self, user_id: &str, after: Option<&str>) -> Result<VideoPage> {
        if !self.use_helix() {
            let response =
                self.discovery_query(PUBLIC_VIDEOS, json!({"id":user_id,"after":after}))?;
            return public_videos(&response["data"]["user"]["videos"]);
        }
        let mut query = vec![("user_id", user_id), ("first", "24"), ("sort", "time")];
        if let Some(after) = after {
            query.push(("after", after));
        }
        parse_page(self.helix(Method::GET, "videos", &query, None)?)
    }

    pub fn current_archive(&self, channel: &Channel) -> Result<Option<Video>> {
        let Some(id) = channel.stream_id.as_deref() else {
            return Ok(None);
        };
        if !self.use_helix() {
            let response = self.discovery_query(PUBLIC_ARCHIVE, json!({"id":channel.id}))?;
            return public_archive(&response["data"]["user"]["stream"], id);
        }
        let page = parse_page(self.helix(
            Method::GET,
            "videos",
            &[
                ("user_id", &channel.id),
                ("type", "archive"),
                ("sort", "time"),
                ("first", "20"),
            ],
            None,
        )?)?;
        Ok(page
            .videos
            .into_iter()
            .find(|v| v.stream_id.as_deref() == Some(id)))
    }
}

fn category(id: &str, name: &str) -> Option<CategoryCard> {
    (!id.trim().is_empty() && !name.trim().is_empty()).then(|| CategoryCard {
        id: id.to_owned(),
        name: name.to_owned(),
        image: String::new(),
    })
}

fn public_channel(user: &Value) -> Result<Channel> {
    let id = user["id"]
        .as_str()
        .context(crate::i18n::text("Канал не найден"))?;
    let login = user["login"]
        .as_str()
        .context(crate::i18n::text("Twitch не передал имя канала"))?;
    let stream = &user["stream"];
    let stream_id = stream["id"].as_str().map(str::to_owned);
    let game = stream
        .get("game")
        .filter(|game| game.is_object())
        .unwrap_or(&user["broadcastSettings"]["game"]);
    Ok(Channel {
        id: id.to_owned(),
        login: login.to_owned(),
        name: user["displayName"].as_str().unwrap_or(login).to_owned(),
        description: user["description"].as_str().unwrap_or_default().to_owned(),
        role: BroadcasterRole::Standard,
        avatar_url: user["profileImageURL"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        title: stream["title"]
            .as_str()
            .or_else(|| user["broadcastSettings"]["title"].as_str())
            .unwrap_or_default()
            .to_owned(),
        stream_id,
        category: category(
            game["id"].as_str().unwrap_or_default(),
            game["displayName"].as_str().unwrap_or_default(),
        ),
        language: String::new(),
        tags: stream["freeformTags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tag| tag["name"].as_str().map(str::to_owned))
            .collect(),
        viewers: stream["viewersCount"].as_u64(),
        started_at: stream["createdAt"].as_str().map(str::to_owned),
        created_at: None,
    })
}

fn public_archive(stream: &Value, expected_id: &str) -> Result<Option<Video>> {
    if stream["id"].as_str() != Some(expected_id) || stream["archiveVideo"].is_null() {
        return Ok(None);
    }
    let mut archive = public_video(&stream["archiveVideo"])?;
    archive.stream_id = Some(expected_id.to_owned());
    Ok(Some(archive))
}

fn public_video(node: &Value) -> Result<Video> {
    Ok(Video {
        id: node["id"]
            .as_str()
            .context(crate::i18n::text("Twitch не передал ID видео"))?
            .to_owned(),
        title: node["title"].as_str().unwrap_or_default().to_owned(),
        thumbnail_url: node["previewThumbnailURL"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        duration_secs: node["lengthSeconds"].as_u64().unwrap_or_default(),
        kind: node["broadcastType"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase(),
        stream_id: None,
        created_at: node["createdAt"].as_str().map(str::to_owned),
        views: node["viewCount"].as_u64(),
    })
}

fn public_videos(connection: &Value) -> Result<VideoPage> {
    let edges = connection["edges"]
        .as_array()
        .context(crate::i18n::text("Каталог этого канала недоступен"))?;
    let videos = edges
        .iter()
        .filter(|e| !e["node"].is_null())
        .map(|e| public_video(&e["node"]))
        .collect::<Result<Vec<_>>>()?;
    let guest_has_more = connection["pageInfo"]["hasNextPage"]
        .as_bool()
        .unwrap_or(false);
    let cursor = guest_has_more
        .then(|| {
            edges
                .last()?
                .get("cursor")?
                .as_str()
                .filter(|cursor| !cursor.is_empty())
                .map(str::to_owned)
        })
        .flatten();
    Ok(VideoPage {
        videos,
        guest_has_more: guest_has_more && cursor.is_none(),
        cursor,
    })
}

fn parse_page(value: Value) -> Result<VideoPage> {
    let cursor = value["pagination"]["cursor"].as_str().map(str::to_owned);
    let items: Vec<VideoInfo> = serde_json::from_value(value["data"].clone())?;
    let mut videos = Vec::with_capacity(items.len());
    for item in items {
        videos.push(Video {
            id: item.id,
            title: item.title,
            stream_id: item.stream_id,
            created_at: item.created_at,
            views: item.view_count,
            kind: item.kind,
            duration_secs: duration_secs(&item.duration)?,
            thumbnail_url: item
                .thumbnail_url
                .replace("%{width}", "320")
                .replace("%{height}", "180"),
        });
    }
    Ok(VideoPage {
        videos,
        cursor,
        guest_has_more: false,
    })
}

fn duration_secs(duration: &str) -> Result<u64> {
    let mut total = 0u64;
    let mut digits = String::new();
    for c in duration.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c {
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => bail!("{}", crate::i18n::text("Некорректная длительность видео")),
        };
        let n: u64 = digits.parse()?;
        total = total
            .checked_add(
                n.checked_mul(unit)
                    .context(crate::i18n::text("Слишком длинное видео"))?,
            )
            .context(crate::i18n::text("Слишком длинное видео"))?;
        digits.clear();
    }
    if !digits.is_empty() || duration.is_empty() {
        bail!("{}", crate::i18n::text("Некорректная длительность видео"));
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guest_profile_associates_archive_with_its_own_live_stream() {
        let video = json!({"id":"vod","title":"T","lengthSeconds":432,"broadcastType":"ARCHIVE"});
        let channel = public_channel(&json!({"id":"7","login":"chan","stream":{
            "id":"live","title":"T","viewersCount":0,"createdAt":"2023-05-05T00:00:00Z","archiveVideo":video
        }}))
        .unwrap();
        assert_eq!(channel.title, "T");
        assert_eq!(channel.viewers, Some(0));
        assert_eq!(
            public_channel(&json!({"id":"7","login":"chan","stream":null}))
                .unwrap()
                .viewers,
            None
        );
        let stream = json!({"id":"live","archiveVideo":video});
        let archive = public_archive(&stream, channel.stream_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(archive.id, "vod");
        assert_eq!(archive.stream_id.as_deref(), Some("live"));
        assert!(public_archive(&stream, "other live").unwrap().is_none());
        assert!(public_channel(&Value::Null).is_err());
        let empty = public_videos(&json!({"edges":[],"pageInfo":{"hasNextPage":false}})).unwrap();
        assert!(empty.videos.is_empty() && empty.cursor.is_none());
        let page = public_videos(
            &json!({"edges":[{"node":video,"cursor":"continue"}],"pageInfo":{"hasNextPage":true}}),
        )
        .unwrap();
        assert!(!page.guest_has_more);
        assert_eq!(page.cursor.as_deref(), Some("continue"));
        assert_eq!(page.videos[0].kind, "archive");
    }

    #[test]
    #[ignore = "reads the audience count of a currently live public Twitch channel"]
    fn guest_reads_current_viewer_count() {
        let services = Services::for_test();
        let featured = services.featured(None).unwrap();
        for channel in featured
            .items
            .iter()
            .filter(|c| c.viewers.is_some())
            .take(4)
        {
            if let Some(count) = services.viewer_count(&channel.login).unwrap() {
                println!("Twitch viewer count for {}: {count}", channel.login);
                return;
            }
        }
        panic!("No live channel returned a viewer count");
    }

    #[test]
    #[ignore = "reads a public Twitch channel and its first page of videos without a session"]
    fn guest_can_open_channel_and_browse_videos() {
        let services = Services::for_test();
        let login =
            std::env::var("TWITCH_TEST_CHANNEL").unwrap_or_else(|_| "gamesdonequick".into());
        let channel = services.channel(&login).unwrap();
        assert_eq!(channel.login, login);
        let first = services.videos(&channel.id, None).unwrap();
        assert!(first.videos.iter().any(|v| !v.id.is_empty()
            && !v.thumbnail_url.is_empty()
            && v.created_at.is_some()
            && v.views.is_some()));
        assert!(first.cursor.is_none());
    }
    #[test]
    fn clip_history_finds_recent_clip_missing_from_the_popularity_page() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use time::{Duration, OffsetDateTime};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut service = Services::for_test();
        service.helix_root = format!("http://{}", listener.local_addr().unwrap()).into();
        *service.session.lock().unwrap() = Some(
            serde_json::from_value(json!({
                "client_id":"fixture","access":"fixture","refresh":"fixture","expires_at":u64::MAX,
                "user_id":"42","login":"viewer"
            }))
            .unwrap(),
        );
        let server = std::thread::spawn(move || {
            for (id, date, ranged) in [
                ("popular", "2020-06-30T12:00:00Z", false),
                ("recent", "2026-12-01T15:00:00Z", true),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("GET /clips?broadcaster_id=42"));
                let outside_headers = line.split_whitespace().nth(1).unwrap();
                assert_eq!(outside_headers.contains("started_at="), ranged);
                assert_eq!(outside_headers.contains("ended_at="), ranged);
                while !line.trim().is_empty() {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                }
                let mut response = json!({
                    "data": [{"id":id, "title":id, "creator_name":"viewer", "thumbnail_url":"",
                        "duration":12.0,"view_count":1,"created_at":date}],
                    "pagination": {}
                });
                if ranged {
                    response["data"][0]["game_id"] = json!("509658");
                }
                let response = response.to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response}", response.len()).unwrap();
            }
        });
        let top = service
            .channel_clips("42", None, false, None, false)
            .unwrap();
        assert_eq!(top.clips[0].id, "popular");
        assert!(top.clips[0].game_id.is_empty());
        let end = OffsetDateTime::parse(
            "2026-12-03T00:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let recent = service
            .clips_in_period("42", (end - Duration::days(30))..end)
            .unwrap();
        assert_eq!(recent[0].id, "recent");
        assert_eq!(recent[0].game_id, "509658");
        server.join().unwrap();
    }

    #[test]
    fn parses_paged_vod_and_empty_catalog() {
        let p = parse_page(
            serde_json::json!({"data":[{"id":"v","title":"T","duration":"1h2m3s",
            "thumbnail_url":"https://a/%{width}x%{height}","stream_id":"live","type":"archive"}],
            "pagination":{"cursor":"next"}}),
        )
        .unwrap();
        assert_eq!(p.videos[0].duration_secs, 3723);
        assert!(p.videos[0].thumbnail_url.ends_with("320x180"));
        assert_eq!(p.cursor.as_deref(), Some("next"));
        assert!(parse_page(serde_json::json!({"data":[],"pagination":{}}))
            .unwrap()
            .videos
            .is_empty());
        assert!(duration_secs("3m20").is_err());
    }
}
