use super::{entries, CardPage, ChannelCard, Services};
use anyhow::{Context, Result};
use reqwest::Method;
use serde_json::{json, Map};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

fn preferred_categories<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut counts = BTreeMap::new();
    for id in ids.filter(|id| !id.is_empty()) {
        *counts.entry(id).or_insert(0) += 1;
    }
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    ranked.into_iter().take(3).map(|(id, _)| id).collect()
}

impl Services {
    pub(crate) fn offline_recommendations(&self, logins: &[String]) -> Result<HashSet<String>> {
        let mut offline = HashSet::new();
        if self.use_helix() {
            for chunk in logins.chunks(100) {
                let mut params = vec![("first", "100")];
                params.extend(chunk.iter().map(|login| ("user_login", login.as_str())));
                let response = self.helix(Method::GET, "streams", &params, None)?;
                let live = entries(&response["data"])?
                    .iter()
                    .map(|stream| stream["user_login"].as_str())
                    .collect::<Option<HashSet<_>>>()
                    .context(crate::i18n::text("Twitch вернул неполный список каналов"))?;
                offline.extend(
                    chunk
                        .iter()
                        .filter(|login| !live.contains(login.as_str()))
                        .cloned(),
                );
            }
        } else {
            for chunk in logins.chunks(30) {
                let mut query = "query RecommendationStatus(".to_owned();
                let mut fields = String::new();
                let mut variables = Map::new();
                for (index, login) in chunk.iter().enumerate() {
                    if index > 0 {
                        query.push(',');
                    }
                    write!(query, "$login{index}:String!")?;
                    write!(
                        fields,
                        " c{index}:user(login:$login{index}){{stream{{viewersCount}}}}"
                    )?;
                    variables.insert(format!("login{index}"), json!(login));
                }
                write!(query, ") {{{fields} }}")?;
                let response = self.discovery_query(&query, variables.into())?;
                for (index, login) in chunk.iter().enumerate() {
                    let incomplete = || crate::i18n::text("Twitch вернул неполный список каналов");
                    let channel = response["data"]
                        .get(format!("c{index}"))
                        .with_context(incomplete)?;
                    let stream = if channel.is_null() {
                        channel
                    } else {
                        channel.get("stream").with_context(incomplete)?
                    };
                    if stream.is_null() {
                        offline.insert(login.clone());
                    }
                }
            }
        }
        Ok(offline)
    }

    pub(crate) fn related_streams(
        &self,
        followed: &[ChannelCard],
        cursor: Option<&str>,
    ) -> Result<CardPage> {
        if let Some(cursor) = cursor {
            // Keep the initial category list even as followed channels change.
            let (games, after): (Vec<String>, String) = serde_json::from_str(cursor)?;
            return self.recommended_page(
                &games.iter().map(String::as_str).collect::<Vec<_>>(),
                Some(&after),
            );
        }
        let mut games = preferred_categories(followed.iter().map(|c| c.game_id.as_str()));
        let channels;
        if games.is_empty() {
            // Offline follow records contain no category. One batch lookup supplies
            // their most recent categories, without issuing a request per streamer.
            let ids: Vec<_> = followed
                .iter()
                .filter(|c| !c.id.is_empty())
                .take(24)
                .map(|c| ("broadcaster_id", c.id.as_str()))
                .collect();
            if ids.is_empty() {
                return Ok(CardPage::default());
            }
            channels = self.helix(Method::GET, "channels", &ids, None)?;
            games = preferred_categories(
                entries(&channels["data"])?
                    .iter()
                    .filter_map(|c| c["game_id"].as_str()),
            );
        }
        if games.is_empty() {
            return Ok(CardPage::default());
        }
        self.recommended_page(&games, None)
    }

    fn recommended_page(&self, games: &[&str], after: Option<&str>) -> Result<CardPage> {
        let mut page = self.helix_category_streams(games, after)?;
        page.cursor = page
            .cursor
            .map(|cursor| serde_json::to_string(&(games, cursor)))
            .transpose()?;
        self.fill_missing_avatars(&mut page.items);
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn follows_choose_an_actual_category_and_ignore_missing_ids() {
        assert_eq!(
            preferred_categories(["", "2", "1", "1", "", "3", "4", "3"].into_iter()),
            ["1", "3", "2"]
        );
        assert!(preferred_categories(["", ""].into_iter()).is_empty());
    }

    #[test]
    fn offline_follows_batch_categories_and_recommended_avatars() {
        use serde_json::json;
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut service = Services::for_test();
        service.helix_root = format!("http://{}", listener.local_addr().unwrap()).into();
        *service.session.lock().unwrap() = Some(
            serde_json::from_value(json!({
                "client_id":"local", "access":"fixture", "refresh":"fixture", "expires_at":u64::MAX,
                "user_id":"42", "login":"tester"
            }))
            .unwrap(),
        );
        let fixture = std::thread::spawn(move || {
            for (expected, body) in [
                (
                    "/channels?broadcaster_id=9&broadcaster_id=10",
                    json!({"data":[{"game_id":"17"},{"game_id":"25"}]}),
                ),
                (
                    "/streams?game_id=17&game_id=25&first=24",
                    json!({"data":[{"user_id":"42","user_login":"new_channel","game_id":"25","game_name":"Chess"}], "pagination":{"cursor":"next"}}),
                ),
                (
                    "/users?id=42",
                    json!({"data":[{"login":"new_channel","profile_image_url":"profile-new"}]}),
                ),
                (
                    "/streams?game_id=17&game_id=25&first=24&after=next",
                    json!({"data":[]}),
                ),
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut input = BufReader::new(&socket);
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert_eq!(line.split_whitespace().nth(1), Some(expected));
                while !line.trim().is_empty() {
                    line.clear();
                    input.read_line(&mut line).unwrap();
                }
                let body = body.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let follows = ["9", "10"].map(|id| ChannelCard {
            id: id.into(),
            ..Default::default()
        });
        let result = service.related_streams(&follows, None).unwrap();
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].login, "new_channel");
        assert_eq!(result.items[0].avatar, "profile-new");
        assert!(service
            .related_streams(&[], result.cursor.as_deref())
            .unwrap()
            .items
            .is_empty());
        fixture.join().unwrap();
    }
}
