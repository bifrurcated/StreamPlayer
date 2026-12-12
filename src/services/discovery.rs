use super::Services;
use super::PLAYER_CLIENT;
use anyhow::{ensure, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

mod categories;
pub(crate) use categories::{CategoryCard, CategoryPage, GUEST_CATEGORY_LIMIT};

mod recommendations;

const FEATURED: &str = r#"query FeaturedChannels {
  featuredStreams(first:6) { stream {
    title viewersCount previewImageURL(width:960,height:540) game {displayName}
    broadcaster {login displayName profileImageURL(width:70)}
  }}
}"#;

const LIVE: &str = r#"query RecommendedLiveChannels {
  streams(first:24) { pageInfo { hasNextPage } edges { cursor node {
    title viewersCount previewImageURL(width:440,height:248) game {displayName}
    broadcaster {login displayName profileImageURL(width:70)}
  }}}
}"#;
const LIVE_MORE: &str = r#"query MoreRecommendedLiveChannels($after:Cursor!) {
  streams(first:24,after:$after) { pageInfo { hasNextPage } edges { cursor node {
    title viewersCount previewImageURL(width:440,height:248) game {displayName}
    broadcaster {login displayName profileImageURL(width:70)}
  }}}
}"#;
const SEARCH: &str = r#"query ChannelSearch($query:String!, $after:String) {
  searchFor(userQuery:$query, platform:"web", options:{targets:[{index:CHANNEL,cursor:$after}]}) {
    channels {cursor items {
      login displayName profileImageURL(width:70) broadcastSettings {title game {displayName}}
      stream {title viewersCount previewImageURL(width:440,height:248) game {displayName}}
    }}
  }
}"#;

#[derive(Clone, Debug, Default)]
pub(crate) struct ChannelCard {
    pub id: String,
    pub game_id: String,
    pub login: String,
    pub name: String,
    pub title: String,
    pub game: String,
    pub image: String,
    pub avatar: String,
    pub live: bool,
    pub viewers: Option<u64>,
}

#[derive(Default, Debug)]
pub(crate) struct DirectoryPage<T> {
    pub items: Vec<T>,
    pub cursor: Option<String>,
}
pub(crate) type CardPage = DirectoryPage<ChannelCard>;

fn prioritise_live(following: Vec<ChannelCard>, mut live: Vec<ChannelCard>) -> Vec<ChannelCard> {
    let mut seen = HashSet::new();
    live.retain(|card| seen.insert(card.login.to_ascii_lowercase()));
    live.extend(
        following
            .into_iter()
            .filter(|card| seen.insert(card.login.to_ascii_lowercase())),
    );
    live
}

fn string(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn web_card(user: &Value, stream: &Value) -> Option<ChannelCard> {
    let login = user["login"].as_str()?;
    let info = if stream.is_object() {
        stream
    } else {
        &user["broadcastSettings"]
    };
    Some(ChannelCard {
        id: string(user, "id"),
        game_id: string(&info["game"], "id"),
        login: login.to_owned(),
        name: user["displayName"].as_str().unwrap_or(login).to_owned(),
        title: string(info, "title"),
        game: string(&info["game"], "displayName"),
        image: string(stream, "previewImageURL"),
        avatar: string(user, "profileImageURL"),
        live: stream.is_object(),
        viewers: stream["viewersCount"].as_u64(),
    })
}

fn followed_stream(stream: &Value) -> Option<ChannelCard> {
    let login = stream["user_login"].as_str()?;
    let mut card = ChannelCard {
        id: string(stream, "user_id"),
        login: login.to_owned(),
        name: stream["user_name"].as_str().unwrap_or(login).to_owned(),
        ..Default::default()
    };
    update_stream(&mut card, stream);
    Some(card)
}

fn update_stream(card: &mut ChannelCard, stream: &Value) {
    card.live = true;
    card.title = string(stream, "title");
    card.game = string(stream, "game_name");
    card.game_id = string(stream, "game_id");
    card.image = string(stream, "thumbnail_url")
        .replace("{width}", "440")
        .replace("{height}", "248");
    card.viewers = stream["viewer_count"].as_u64();
}

fn entries(value: &Value) -> Result<&Vec<Value>> {
    value
        .as_array()
        .context(crate::i18n::text("Twitch вернул неполный список каналов"))
}

fn next_cursor(value: &Value) -> Option<String> {
    value["cursor"]
        .as_str()
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_owned)
}

impl Services {
    pub(super) fn discovery_query(&self, query: &str, variables: Value) -> Result<Value> {
        ensure!(
            !crate::OFFICIAL_ONLY,
            "Internal Twitch API disabled in this build"
        );
        self.twitch_graphql(query, variables)
    }

    pub(super) fn twitch_graphql(&self, query: &str, variables: Value) -> Result<Value> {
        let result: Value = crate::network_retry::read(|| {
            self.http
                .post("https://gql.twitch.tv/gql")
                .header("Client-ID", PLAYER_CLIENT)
                .json(&json!({"query":query, "variables":variables}))
                .send()
                .context(crate::i18n::text("Нет связи с каталогом Twitch"))?
                .error_for_status()?
                .json()
                .context(crate::i18n::text("Twitch вернул нечитаемый ответ каталога"))
        })?;
        ensure!(
            result["errors"].as_array().is_none_or(Vec::is_empty),
            "{}",
            crate::i18n::text("Twitch отклонил запрос каталога")
        );
        Ok(result)
    }

    pub(crate) fn featured(&self, cursor: Option<&str>) -> Result<CardPage> {
        if crate::OFFICIAL_ONLY {
            return self.recommended_live(cursor);
        }
        if let Some(cursor) = cursor {
            return self.recommended_live(Some(cursor));
        }
        let response = self.discovery_query(FEATURED, json!({}))?;
        let mut items: Vec<_> = entries(&response["data"]["featuredStreams"])?
            .iter()
            .filter_map(|entry| {
                let stream = &entry["stream"];
                web_card(&stream["broadcaster"], stream)
            })
            .collect();
        let mut cursor = None;
        if items.len() < 12 {
            if let Ok(live) = self.recommended_live(None) {
                let mut seen: HashSet<_> = items.iter().map(|card| card.login.clone()).collect();
                items.extend(
                    live.items
                        .into_iter()
                        .filter(|card| seen.insert(card.login.clone())),
                );
                cursor = live.cursor;
            }
        }
        Ok(CardPage { items, cursor })
    }

    fn recommended_live(&self, after: Option<&str>) -> Result<CardPage> {
        if self.use_helix() {
            let mut page = self.helix_category_streams(&[], after)?;
            self.fill_missing_avatars(&mut page.items);
            return Ok(page);
        }
        let query = if after.is_some() { LIVE_MORE } else { LIVE };
        let value = self.discovery_query(query, json!({"after": after}))?;
        let connection = &value["data"]["streams"];
        let edges = entries(&connection["edges"])?;
        let items = edges
            .iter()
            .filter_map(|edge| web_card(&edge["node"]["broadcaster"], &edge["node"]))
            .collect();
        let cursor = if connection["pageInfo"]["hasNextPage"].as_bool() == Some(true) {
            edges.last().and_then(next_cursor)
        } else {
            None
        };
        Ok(CardPage { items, cursor })
    }

    pub(crate) fn search_channels(&self, query: &str, cursor: Option<&str>) -> Result<CardPage> {
        let query = query.trim();
        ensure!(
            !query.is_empty(),
            "{}",
            crate::i18n::text("Введите имя канала")
        );
        if !self.use_helix() {
            let response = self.discovery_query(SEARCH, json!({"query":query,"after":cursor}))?;
            let channels = &response["data"]["searchFor"]["channels"];
            let items = entries(&channels["items"])?
                .iter()
                .filter_map(|user| web_card(user, &user["stream"]))
                .collect();
            return Ok(CardPage {
                items,
                cursor: next_cursor(channels),
            });
        }
        let mut params = vec![("query", query), ("first", "24")];
        if let Some(cursor) = cursor {
            params.push(("after", cursor));
        }
        let response = self.helix(Method::GET, "search/channels", &params, None)?;
        let mut items = Vec::new();
        let mut live_ids = Vec::new();
        for entry in entries(&response["data"])? {
            let live = entry["is_live"].as_bool().unwrap_or(false);
            if live {
                live_ids.push((
                    "user_id",
                    entry["id"]
                        .as_str()
                        .context(crate::i18n::text("Twitch не передал ID канала"))?,
                ));
            }
            items.push(ChannelCard {
                login: string(entry, "broadcaster_login"),
                name: string(entry, "display_name"),
                title: string(entry, "title"),
                game: string(entry, "game_name"),
                avatar: string(entry, "thumbnail_url"),
                live,
                ..Default::default()
            });
        }
        self.add_live_streams(&mut items, live_ids)?;
        Ok(CardPage {
            items,
            cursor: next_cursor(&response["pagination"]),
        })
    }

    fn fill_missing_avatars(&self, cards: &mut [ChannelCard]) {
        for batch in cards.chunks_mut(100) {
            let params: Vec<_> = batch
                .iter()
                .filter(|card| card.avatar.is_empty())
                .filter_map(|card| {
                    if !card.id.is_empty() {
                        Some(("id", card.id.as_str()))
                    } else if !card.login.is_empty() {
                        Some(("login", card.login.as_str()))
                    } else {
                        None
                    }
                })
                .collect();
            if params.is_empty() {
                continue;
            }
            let Ok(response) = self.helix(Method::GET, "users", &params, None) else {
                continue;
            };
            let Ok(users) = entries(&response["data"]) else {
                continue;
            };
            let avatars: HashMap<_, _> = users
                .iter()
                .filter_map(|user| {
                    Some((user["login"].as_str()?, user["profile_image_url"].as_str()?))
                })
                .collect();
            for card in batch.iter_mut().filter(|card| card.avatar.is_empty()) {
                if let Some(url) = avatars.get(card.login.as_str()) {
                    card.avatar = (*url).to_owned();
                }
            }
        }
    }

    pub(crate) fn sidebar_avatars(&self, logins: Vec<String>) -> Vec<(String, String)> {
        let mut cards: Vec<_> = logins
            .into_iter()
            .map(|login| ChannelCard {
                login,
                ..ChannelCard::default()
            })
            .collect();
        if self.use_helix() {
            self.fill_missing_avatars(&mut cards);
        } else {
            for card in &mut cards {
                if let Ok(channel) = self.channel(&card.login) {
                    card.avatar = channel.avatar_url;
                }
            }
        }
        cards
            .into_iter()
            .map(|card| (card.login, card.avatar))
            .collect()
    }

    pub(crate) fn shared_live_streams(&self, channel_id: &str) -> Result<Vec<ChannelCard>> {
        let response = self.helix(
            Method::GET,
            "shared_chat/session",
            &[("broadcaster_id", channel_id)],
            None,
        )?;
        let Some(session) = entries(&response["data"])?.first() else {
            return Ok(Vec::new());
        };
        let mut seen = HashSet::new();
        let ids: Vec<_> = session["host_broadcaster_id"]
            .as_str()
            .into_iter()
            .chain(
                entries(&session["participants"])?
                    .iter()
                    .filter_map(|participant| participant["broadcaster_id"].as_str()),
            )
            .filter(|id| *id != channel_id && !id.is_empty() && seen.insert(*id))
            .take(100)
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut params: Vec<_> = ids.iter().map(|&id| ("user_id", id)).collect();
        params.push(("first", "100"));
        let streams = self.helix(Method::GET, "streams", &params, None)?;
        let mut cards: Vec<_> = entries(&streams["data"])?
            .iter()
            .filter_map(followed_stream)
            .filter(|card| ids.contains(&card.id.as_str()))
            .collect();
        cards.sort_by_key(|card| ids.iter().position(|id| *id == card.id));
        self.fill_missing_avatars(&mut cards);
        Ok(cards)
    }

    pub(crate) fn following(&self, cursor: Option<&str>) -> Result<CardPage> {
        let session = self.follow_credentials()?;
        let mut page = self.followed_page(&session.user_id, cursor, 24)?;
        let active = cursor
            .is_none()
            .then(|| self.followed_live(&session.user_id).ok())
            .flatten();
        if let Some(live) = active {
            page.items = prioritise_live(page.items, live);
        } else {
            let ids: Vec<_> = page.items.iter().map(|card| card.id.clone()).collect();
            self.add_live_streams(
                &mut page.items,
                ids.iter().map(|id| ("user_id", id.as_str())).collect(),
            )?;
        }
        self.fill_missing_avatars(&mut page.items);
        Ok(page)
    }

    pub(crate) fn refresh_following(
        &self,
        current: Vec<ChannelCard>,
        count: usize,
    ) -> Result<CardPage> {
        let session = self.follow_credentials()?;
        let want = count.max(24);
        let mut items = Vec::new();
        let mut cursor = None;
        let mut seen = HashSet::new();
        let mut cursors = HashSet::new();
        loop {
            let page = self.followed_page(
                &session.user_id,
                cursor.as_deref(),
                (want - items.len()).min(100),
            )?;
            items.extend(
                page.items
                    .into_iter()
                    .filter(|card| seen.insert(card.id.clone())),
            );
            cursor = page.cursor;
            if items.len() >= want || cursor.is_none() {
                break;
            }
            if !cursor
                .as_ref()
                .is_some_and(|next| cursors.insert(next.clone()))
            {
                cursor = None;
                break;
            }
        }
        let live = self.followed_live(&session.user_id)?;
        let mut items = prioritise_live(items, live);
        let avatars: HashMap<_, _> = current
            .into_iter()
            .filter(|card| !card.avatar.is_empty())
            .map(|card| (card.id, card.avatar))
            .collect();
        for card in &mut items {
            if let Some(avatar) = avatars.get(&card.id).filter(|_| card.avatar.is_empty()) {
                card.avatar.clone_from(avatar);
            }
        }
        self.fill_missing_avatars(&mut items);
        Ok(CardPage { items, cursor })
    }

    fn follow_credentials(&self) -> Result<super::auth::Session> {
        let session = self.credentials()?;
        ensure!(
            session
                .scopes
                .iter()
                .any(|scope| scope == "user:read:follows"),
            "{}",
            crate::i18n::text(
                "Войдите в Twitch ещё раз, чтобы разрешить чтение отслеживаемых каналов"
            )
        );
        Ok(session)
    }

    fn followed_page(&self, user_id: &str, cursor: Option<&str>, first: usize) -> Result<CardPage> {
        let limit = first.to_string();
        let mut params = vec![("user_id", user_id), ("first", limit.as_str())];
        if let Some(cursor) = cursor {
            params.push(("after", cursor));
        }
        let response = self.helix(Method::GET, "channels/followed", &params, None)?;
        let items = entries(&response["data"])?
            .iter()
            .map(|entry| {
                Ok(ChannelCard {
                    id: entry["broadcaster_id"]
                        .as_str()
                        .context(crate::i18n::text("Twitch не передал ID канала"))?
                        .to_owned(),
                    login: string(entry, "broadcaster_login"),
                    name: string(entry, "broadcaster_name"),
                    ..Default::default()
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(CardPage {
            items,
            cursor: next_cursor(&response["pagination"]),
        })
    }

    fn followed_live(&self, user_id: &str) -> Result<Vec<ChannelCard>> {
        let mut cursor = None;
        let mut seen_cursors = HashSet::new();
        let mut items = Vec::new();
        loop {
            let mut params = vec![("user_id", user_id), ("first", "100")];
            if let Some(after) = cursor.as_deref() {
                params.push(("after", after));
            }
            let response = self.helix(Method::GET, "streams/followed", &params, None)?;
            items.extend(
                entries(&response["data"])?
                    .iter()
                    .filter_map(followed_stream),
            );
            let Some(next) = next_cursor(&response["pagination"]) else {
                return Ok(items);
            };
            ensure!(
                seen_cursors.insert(next.clone()),
                "{}",
                crate::i18n::text("Twitch повторил страницу активных каналов")
            );
            cursor = Some(next);
        }
    }

    fn add_live_streams(
        &self,
        items: &mut [ChannelCard],
        mut ids: Vec<(&str, &str)>,
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        // Helix defaults to 20 returned streams even with more broadcaster IDs.
        ids.push(("first", "100"));
        let response = self.helix(Method::GET, "streams", &ids, None)?;
        let streams: HashMap<_, _> = entries(&response["data"])?
            .iter()
            .filter_map(|stream| Some((stream["user_login"].as_str()?, stream)))
            .collect();
        for item in items {
            item.live = false;
            if let Some(stream) = streams.get(item.login.as_str()) {
                update_stream(item, stream);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn shared_chat_returns_only_live_participants_and_puts_the_host_first() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for (path, data) in [
                (
                    "/shared_chat/session?broadcaster_id=42",
                    json!([{
                        "host_broadcaster_id":"7", "participants":[
                            {"broadcaster_id":"42"},{"broadcaster_id":"7"},
                            {"broadcaster_id":"10"},{"broadcaster_id":"11"}
                        ]
                    }]),
                ),
                (
                    "/streams?user_id=7&user_id=10&user_id=11&first=100",
                    json!([
                        {"user_id":"11", "user_login":"second"},
                        {"user_id":"7", "user_login":"host"},
                        {"user_id":"90", "user_login":"unrelated"}
                    ]),
                ),
                (
                    "/users?id=7&id=11",
                    json!([{"login":"host", "profile_image_url":"avatar"}]),
                ),
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.split_whitespace().nth(1), Some(path));
                while !line.trim().is_empty() {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                }
                let result = json!({"data":data}).to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{result}", result.len()).unwrap();
            }
        });
        let mut services = Services::for_test();
        services.helix_root = format!("http://{endpoint}").into();
        *services.session.lock().unwrap() = Some(
            serde_json::from_value(json!({
                "client_id":"local","access":"test","refresh":"test","expires_at":u64::MAX,
                "user_id":"42","login":"viewer","scopes":[]
            }))
            .unwrap(),
        );
        let participants = services.shared_live_streams("42").unwrap();
        assert_eq!(
            participants
                .iter()
                .map(|p| p.login.as_str())
                .collect::<Vec<_>>(),
            ["host", "second"]
        );
        assert_eq!(participants[0].avatar, "avatar");
        server.join().unwrap();
    }

    #[test]
    fn following_uses_viewer_scope_and_keeps_offline_channels() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let first_follows: Vec<_> = (1..=24)
                .map(|n| {
                    json!({
                        "broadcaster_id":n.to_string(), "broadcaster_login":format!("channel{n}"),
                        "broadcaster_name":format!("Channel{n}")
                    })
                })
                .collect();
            let first_streams: Vec<_> = (1..=23)
                .map(|n| {
                    json!({
                        "user_id":n.to_string(),"user_login":format!("channel{n}"),"viewer_count":n
                    })
                })
                .collect();
            let pages = [
                (
                    "/channels/followed?",
                    json!({"data":first_follows,"pagination":{"cursor":"next"}}),
                ),
                (
                    "/streams/followed?",
                    json!({"data":first_streams,"pagination":{"cursor":"active2"}}),
                ),
                (
                    "/streams/followed?",
                    json!({"data":[{"user_id":"25","user_login":"a","user_name":"A"}],"pagination":{}}),
                ),
                (
                    "/users?",
                    json!({"data":[{"login":"a","profile_image_url":"profile-a"}]}),
                ),
                (
                    "/channels/followed?",
                    json!({"data":[
                    {"broadcaster_id":"25","broadcaster_login":"a","broadcaster_name":"A"},
                    {"broadcaster_id":"26","broadcaster_login":"b","broadcaster_name":"B"}
                ],"pagination":{}}),
                ),
                (
                    "/streams?",
                    json!({"data":[{"user_login":"a","title":"Live","game_name":"Chess","thumbnail_url":"thumb-{width}x{height}","viewer_count":12}]}),
                ),
                (
                    "/users?",
                    json!({"data":[{"login":"b","profile_image_url":"profile-b"}]}),
                ),
            ];
            for (i, (path, reply)) in pages.into_iter().enumerate() {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("GET {path}")));
                if path == "/channels/followed?" {
                    assert!(line.contains("user_id=42") && line.contains("first=24"));
                    assert_eq!(line.contains("after=next"), i == 4);
                } else if path == "/streams/followed?" {
                    assert!(line.contains("user_id=42") && line.contains("first=100"));
                    assert_eq!(line.contains("after=active2"), i == 2);
                } else if path == "/streams?" {
                    assert!(line.contains("first=100"));
                    assert_eq!(line.matches("user_id=").count(), 2);
                } else if path == "/users?" && i == 3 {
                    let target = line.split_whitespace().nth(1).unwrap();
                    let (_, query) = target.split_once('?').unwrap();
                    let ids: HashSet<_> = query
                        .split('&')
                        .filter_map(|pair| pair.strip_prefix("id="))
                        .collect();
                    assert!(ids.contains("25"));
                    assert_eq!(ids.len(), 25);
                }
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                let body = reply.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut services = Services::for_test();
        services.helix_root = format!("http://{address}").into();
        *services.session.lock().unwrap() = Some(
            serde_json::from_value(json!({
                "client_id":"local","access":"test","refresh":"test","expires_at":u64::MAX,
                "user_id":"42","login":"viewer","scopes":[]
            }))
            .unwrap(),
        );
        assert!(services.following(None).is_err());
        services
            .session
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .scopes
            .push("user:read:follows".into());
        let first = services.following(None).unwrap();
        assert_eq!(first.cursor.as_deref(), Some("next"));
        assert_eq!(first.items.len(), 25);
        assert!(first.items[..24].iter().all(|card| card.live));
        assert_eq!(first.items[23].login, "a");
        assert_eq!(first.items[23].avatar, "profile-a");
        assert_eq!(first.items[24].login, "channel24");
        assert!(!first.items[24].live);
        let page = services.following(first.cursor.as_deref()).unwrap();
        assert!(page.cursor.is_none());
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].viewers, Some(12));
        assert_eq!(page.items[0].image, "thumb-440x248");
        assert!(page.items[0].live && !page.items[1].live);
        assert_eq!(page.items[1].avatar, "profile-b");
        server.join().unwrap();
    }

    #[test]
    #[ignore = "reads public Twitch recommendations and two search pages"]
    fn public_discovery() {
        let services = Services::for_test();
        let home = services.featured(None).unwrap();
        assert!(home.items.iter().any(|c| c.live && !c.image.is_empty()));
        let first = services.search_channels("games", None).unwrap();
        let next = services
            .search_channels("games", Some(first.cursor.as_deref().unwrap()))
            .unwrap();
        assert_ne!(first.items[0].login, next.items[0].login);
    }
}
