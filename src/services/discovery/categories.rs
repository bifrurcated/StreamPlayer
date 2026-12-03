use super::*;

const SEARCH: &str = r#"query CategorySearch($query:String!, $after:String) {
  searchFor(userQuery:$query, platform:"web", options:{targets:[{index:GAME,cursor:$after}]}) {
    games {cursor items {id name displayName boxArtURL(width:144,height:192)}}
  }
}"#;
const TOP: &str = r#"query TopCategories($limit:Int!) {
  games(first:$limit, options:{sort:VIEWER_COUNT}) {
    edges {node {id name displayName boxArtURL(width:144,height:192)}}
  }
}"#;
const LIVE_CATEGORIES: &str = r#"query GuestLiveCategories {
  streams(first:30) {
    edges {node {game {id displayName boxArtURL(width:144,height:192)}}}
  }
}"#;
pub(crate) const GUEST_CATEGORY_LIMIT: usize = 96;
const STREAMS: &str = r#"query CategoryStreams($id:ID!, $limit:Int!) {
  game(id:$id) {streams(first:$limit) {
    edges {node {
      title viewersCount previewImageURL(width:440,height:248) game {id displayName}
      broadcaster {id login displayName profileImageURL(width:70)}
    }}
  }}
}"#;

#[derive(Clone, Debug, Default)]
pub(crate) struct CategoryCard {
    pub id: String,
    pub name: String,
    pub image: String,
}
pub(crate) type CategoryPage = DirectoryPage<CategoryCard>;

fn category_card(game: &Value) -> Option<CategoryCard> {
    Some(CategoryCard {
        id: game["id"].as_str()?.to_owned(),
        name: game["displayName"]
            .as_str()
            .or(game["name"].as_str())?
            .to_owned(),
        image: game["boxArtURL"]
            .as_str()
            .or(game["box_art_url"].as_str())
            .unwrap_or_default()
            .replace("{width}", "144")
            .replace("{height}", "192"),
    })
}

fn guest_directory(connection: &Value, live_streams: bool) -> Result<CategoryPage> {
    let edges = connection["edges"]
        .as_array()
        .context(crate::i18n::text("Twitch не передал каталог категорий"))?;
    let mut seen = std::collections::HashSet::new();
    let items = edges
        .iter()
        .filter_map(|edge| {
            let node = &edge["node"];
            category_card(if live_streams { &node["game"] } else { node })
        })
        .filter(|game| seen.insert(game.id.clone()))
        .collect();
    Ok(CategoryPage {
        items,
        cursor: None,
    })
}

impl Services {
    pub(crate) fn top_categories(&self, cursor: Option<&str>) -> Result<CategoryPage> {
        if self.use_helix() {
            let mut params = vec![("first", "24")];
            if let Some(after) = cursor {
                params.push(("after", after));
            }
            let response = self.helix(Method::GET, "games/top", &params, None)?;
            let items = response["data"]
                .as_array()
                .context(crate::i18n::text("Twitch не передал каталог категорий"))?
                .iter()
                .filter_map(category_card)
                .collect();
            return Ok(CategoryPage {
                items,
                cursor: next_cursor(&response["pagination"]),
            });
        }
        ensure!(
            cursor.is_none(),
            "{}",
            crate::i18n::text("Следующие страницы полного каталога доступны после входа в Twitch")
        );
        let response = self.discovery_query(TOP, json!({"limit":GUEST_CATEGORY_LIMIT}))?;
        if response["data"]["games"]["edges"].is_array() {
            return guest_directory(&response["data"]["games"], false);
        }
        // Some public responses omit the games connection. The live directory
        // still provides the categories currently played by these broadcasters.
        let response = self.discovery_query(LIVE_CATEGORIES, json!({}))?;
        guest_directory(&response["data"]["streams"], true)
    }

    pub(crate) fn search_categories(
        &self,
        query: &str,
        cursor: Option<&str>,
    ) -> Result<CategoryPage> {
        let query = query.trim();
        ensure!(
            !query.is_empty(),
            "{}",
            crate::i18n::text("Введите название категории")
        );
        let guest = !self.use_helix();
        let (data, cursor) = if guest {
            let response = self.discovery_query(SEARCH, json!({"query":query,"after":cursor}))?;
            let page = &response["data"]["searchFor"]["games"];
            (page["items"].clone(), next_cursor(page))
        } else {
            let mut params = vec![("query", query), ("first", "24")];
            if let Some(after) = cursor {
                params.push(("after", after));
            }
            let mut response = self.helix(Method::GET, "search/categories", &params, None)?;
            (
                response["data"].take(),
                next_cursor(&response["pagination"]),
            )
        };
        let items = data
            .as_array()
            .context(crate::i18n::text("Twitch не передал список категорий"))?
            .iter()
            .filter_map(category_card)
            .collect();
        Ok(CategoryPage { items, cursor })
    }

    pub(crate) fn category_streams(&self, id: &str, cursor: Option<&str>) -> Result<CardPage> {
        ensure!(
            !id.is_empty(),
            "{}",
            crate::i18n::text("Категория не выбрана")
        );
        if !self.use_helix() {
            ensure!(
                cursor.is_none(),
                "{}",
                crate::i18n::text(
                    "Следующие страницы полного каталога доступны после входа в Twitch"
                )
            );
            let response =
                self.discovery_query(STREAMS, json!({"id":id,"limit":GUEST_CATEGORY_LIMIT}))?;
            let stream = &response["data"]["game"]["streams"];
            let edges = entries(&stream["edges"])?;
            let items = edges
                .iter()
                .filter_map(|edge| {
                    let s = &edge["node"];
                    web_card(&s["broadcaster"], s)
                })
                .collect();
            return Ok(CardPage {
                items,
                cursor: None,
            });
        }
        self.helix_category_streams(&[id], cursor)
    }

    pub(super) fn helix_category_streams(
        &self,
        ids: &[&str],
        cursor: Option<&str>,
    ) -> Result<CardPage> {
        let mut params: Vec<_> = ids.iter().map(|id| ("game_id", *id)).collect();
        params.push(("first", "24"));
        if let Some(after) = cursor {
            params.push(("after", after));
        }
        let response = self.helix(Method::GET, "streams", &params, None)?;
        let items = entries(&response["data"])?
            .iter()
            .filter_map(|s| {
                let login = s["user_login"].as_str()?;
                Some(ChannelCard {
                    id: string(s, "user_id"),
                    game_id: string(s, "game_id"),
                    login: login.to_owned(),
                    name: s["user_name"].as_str().unwrap_or(login).to_owned(),
                    title: string(s, "title"),
                    game: string(s, "game_name"),
                    image: string(s, "thumbnail_url")
                        .replace("{width}", "440")
                        .replace("{height}", "248"),
                    live: true,
                    viewers: s["viewer_count"].as_u64(),
                    ..Default::default()
                })
            })
            .collect();
        Ok(CardPage {
            items,
            cursor: next_cursor(&response["pagination"]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guest_directory_normalizes_games_and_keeps_a_single_snapshot() {
        let game = json!({"id":"743","displayName":"Chess","boxArtURL":"cover.jpg"});
        let data =
            json!({"edges":[{"node":game, "cursor":"live:24"}],"pageInfo":{"hasNextPage":true}});
        let page = guest_directory(&data, false).unwrap();
        assert_eq!(page.items[0].image, "cover.jpg");
        assert!(page.cursor.is_none());
        let data = json!({"edges":[{"node":{"game":game},"cursor":"a"},
            {"node":{"game":game},"cursor":"b"},{"node":{"game":null},"cursor":"c"}],
            "pageInfo":{"hasNextPage":true}});
        let page = guest_directory(&data, true).unwrap();
        assert_eq!(page.items.len(), 1);
        assert!(page.cursor.is_none());
        assert!(
            guest_directory(&json!({"edges":[],"pageInfo":{"hasNextPage":false}}), false)
                .unwrap()
                .cursor
                .is_none()
        );
        assert!(guest_directory(&json!({}), false).is_err());
        assert!(Services::for_test().top_categories(Some("stale")).is_err());
    }

    #[test]
    fn signed_in_category_search_opens_id_and_forwards_each_cursor() {
        use std::io::{BufRead, BufReader, Write};
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = socket.local_addr().unwrap();
        let handler = std::thread::spawn(move || {
            let category =
                json!({"id":"743","name":"Chess","box_art_url":"cover-{width}x{height}"});
            let stream = json!({"user_id":"11","user_login":"board","user_name":"Board","game_id":"743","game_name":"Chess","viewer_count":42});
            for (expected, body) in [
                (
                    "/games/top?first=24",
                    json!({"data":[category],"pagination":{"cursor":"top2"}}),
                ),
                (
                    "/games/top?first=24&after=top2",
                    json!({"data":[],"pagination":{}}),
                ),
                (
                    "/search/categories?query=chess&first=24",
                    json!({"data":[category],"pagination":{"cursor":"c2"}}),
                ),
                (
                    "/search/categories?query=chess&first=24&after=c2",
                    json!({"data":[],"pagination":{}}),
                ),
                (
                    "/streams?game_id=743&first=24",
                    json!({"data":[stream],"pagination":{"cursor":"s2"}}),
                ),
                (
                    "/streams?game_id=743&first=24&after=s2",
                    json!({"data":[],"pagination":{}}),
                ),
            ] {
                let (mut connection, _) = socket.accept().unwrap();
                let mut reader = BufReader::new(&connection);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("GET {expected} HTTP/")), "{line}");
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                let payload = body.to_string();
                write!(connection,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{payload}",payload.len()).unwrap();
            }
        });
        let mut services = Services::for_test();
        services.helix_root = format!("http://{address}").into();
        *services.session.lock().unwrap() = Some(
            serde_json::from_value(json!({
                "client_id":"test","access":"test","refresh":"test","expires_at":u64::MAX,
                "user_id":"42","login":"test","scopes":[]
            }))
            .unwrap(),
        );
        let games = services.top_categories(None).unwrap();
        assert_eq!(games.items[0].name, "Chess");
        assert_eq!(games.items[0].image, "cover-144x192");
        assert!(services
            .top_categories(games.cursor.as_deref())
            .unwrap()
            .cursor
            .is_none());
        let found = services.search_categories(" chess ", None).unwrap();
        assert_eq!(found.items[0].image, "cover-144x192");
        assert!(services
            .search_categories("chess", found.cursor.as_deref())
            .unwrap()
            .items
            .is_empty());
        let live = services.category_streams(&found.items[0].id, None).unwrap();
        assert!(live.items[0].live && live.items[0].viewers == Some(42));
        assert!(services
            .category_streams("743", live.cursor.as_deref())
            .unwrap()
            .cursor
            .is_none());
        handler.join().unwrap();
    }
    #[test]
    #[ignore = "reads a live snapshot from the public Twitch category directory"]
    fn guest_browses_live_directory_snapshot() {
        let services = Services::for_test();
        let first = services.top_categories(None).unwrap();
        assert!(first.cursor.is_none());
        assert!(first.items.len() <= GUEST_CATEGORY_LIMIT);
        assert!(first
            .items
            .iter()
            .any(|g| !g.name.is_empty() && !g.image.is_empty()));
        eprintln!(
            "guest directory: {} categories; first = {}",
            first.items.len(),
            first.items[0].name
        );
    }
    #[test]
    #[ignore = "reads two public Twitch game search pages and a live category"]
    fn guest_finds_category_and_loads_live_stream_pages() {
        let services = Services::for_test();
        let games = services.search_categories("Chess", None).unwrap();
        let chess = games
            .items
            .iter()
            .find(|game| game.name.eq_ignore_ascii_case("chess"))
            .unwrap();
        assert!(!chess.image.is_empty());
        let more = services
            .search_categories("Chess", Some(games.cursor.as_deref().unwrap()))
            .unwrap();
        assert!(more
            .items
            .iter()
            .any(|g| !games.items.iter().any(|a| a.id == g.id)));
        let page = services.category_streams(&chess.id, None).unwrap();
        assert!(
            !page.items.is_empty()
                && page
                    .items
                    .iter()
                    .all(|s| s.live && s.game.eq_ignore_ascii_case("chess"))
        );
        assert!(page.cursor.is_none());
        let blocks: Vec<_> = page.items.chunks(24).collect();
        assert!(blocks.len() >= 2 && page.items.len() <= GUEST_CATEGORY_LIMIT);
        assert_ne!(blocks[0][0].login, blocks[1][0].login);
    }
}
