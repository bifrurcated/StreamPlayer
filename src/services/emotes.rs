use super::{response_json, Services};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use url::Url;

const SEVENTV: &str = "https://7tv.io/v3";
const SEVEN_API_HOST: &str = "api.7tv.app";
const SEVEN_CHANNEL_API: &str = "https://api.7tv.app/v4/gql";
const SEVEN_PAGE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ASSET: u64 = 8 * 1024 * 1024;
const SET_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Clone, Debug)]
pub struct Emote {
    pub code: String,
    pub url: String,
    pub animated: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum EmoteSet {
    TwitchGlobal,
    TwitchUser,
    SevenGlobal,
    SevenChannel,
    BttvGlobal,
    BttvChannel,
    FfzGlobal,
    FfzChannel,
}

impl Services {
    pub fn load_emotes(
        &self,
        source: EmoteSet,
        channel_id: &str,
        cancel: &AtomicBool,
        mut page: impl FnMut(Vec<Emote>),
    ) -> Result<()> {
        match source {
            EmoteSet::SevenGlobal => {
                let response = self
                    .artwork_http
                    .get(format!("{SEVENTV}/emote-sets/global"))
                    .timeout(SET_TIMEOUT)
                    .send()?;
                page(seven_v3_emotes(&response_json(response)?));
            }
            EmoteSet::SevenChannel => {
                if let Err(error) = self.load_channel_emotes(channel_id, cancel, &mut page) {
                    if !cancel.load(Ordering::Acquire) {
                        page(
                            self.seven_channel_rest(channel_id)
                                .with_context(|| error.to_string())?,
                        );
                    }
                }
            }
            EmoteSet::BttvGlobal
            | EmoteSet::BttvChannel
            | EmoteSet::FfzGlobal
            | EmoteSet::FfzChannel => {
                page(self.community_emotes(source, channel_id)?);
            }
            EmoteSet::TwitchGlobal => {
                let data = self.helix(reqwest::Method::GET, "chat/emotes/global", &[], None)?;
                page(twitch_items(&data)?);
            }
            EmoteSet::TwitchUser => {
                let session = self.credentials()?;
                ensure!(
                    session.scopes.iter().any(|s| s == "user:read:emotes"),
                    "{}",
                    crate::i18n::text(
                        "Для личных смайликов обновите разрешения в разделе аккаунта."
                    )
                );
                let mut cursor = String::new();
                let mut seen = HashSet::new();
                while !cancel.load(Ordering::Acquire) {
                    let mut params = vec![
                        ("user_id", session.user_id.as_str()),
                        ("broadcaster_id", channel_id),
                    ];
                    if !cursor.is_empty() {
                        params.push(("after", &cursor));
                    }
                    let data =
                        self.helix(reqwest::Method::GET, "chat/emotes/user", &params, None)?;
                    page(twitch_items(&data)?);
                    let Some(next) = data["pagination"]["cursor"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                    else {
                        break;
                    };
                    ensure!(
                        seen.insert(next.to_owned()),
                        "{}",
                        crate::i18n::text("Twitch повторил страницу смайликов")
                    );
                    cursor = next.to_owned();
                }
            }
        }
        Ok(())
    }

    fn community_emotes(&self, source: EmoteSet, channel: &str) -> Result<Vec<Emote>> {
        use EmoteSet::*;
        ensure!(
            !matches!(source, BttvChannel | FfzChannel)
                || (!channel.is_empty() && channel.bytes().all(|b| b.is_ascii_digit())),
            "{}",
            crate::i18n::text("Некорректный ID канала")
        );
        let url = match source {
            BttvGlobal => "https://api.betterttv.net/3/cached/emotes/global".into(),
            BttvChannel => format!("https://api.betterttv.net/3/cached/users/twitch/{channel}"),
            FfzGlobal => "https://api.frankerfacez.com/v1/set/global".into(),
            FfzChannel => format!("https://api.frankerfacez.com/v1/room/id/{channel}"),
            _ => unreachable!(),
        };
        let response = self.artwork_http.get(url).timeout(SET_TIMEOUT).send()?;
        if matches!(source, BttvChannel | FfzChannel)
            && response.status() == reqwest::StatusCode::NOT_FOUND
        {
            return Ok(Vec::new());
        }
        let data = response_json(response)?;
        Ok(match source {
            BttvGlobal => bttv_items(&data).collect(),
            BttvChannel => bttv_items(&data["sharedEmotes"])
                .chain(bttv_items(&data["channelEmotes"]))
                .collect(),
            FfzGlobal => ffz_items(&data, data["default_sets"].as_array().into_iter().flatten()),
            FfzChannel => ffz_items(&data, std::iter::once(&data["room"]["set"])),
            _ => unreachable!(),
        })
    }

    fn seven_channel_rest(&self, channel: &str) -> Result<Vec<Emote>> {
        ensure!(
            !channel.is_empty() && channel.bytes().all(|byte| byte.is_ascii_digit()),
            "{}",
            crate::i18n::text("Некорректный ID канала")
        );
        let response = self
            .artwork_http
            .get(format!("{SEVENTV}/users/twitch/{channel}"))
            .timeout(Duration::from_secs(12))
            .send()?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        let user = response_json(response)?;
        if user["emote_set"]["emotes"].is_array() {
            return Ok(seven_v3_emotes(&user["emote_set"]));
        }
        let Some(id) = user["emote_set_id"]
            .as_str()
            .or_else(|| user["emote_set"]["id"].as_str())
        else {
            return Ok(Vec::new());
        };
        ensure!(id.bytes().all(|byte| byte.is_ascii_alphanumeric()) && !id.is_empty());
        let response = self
            .artwork_http
            .get(format!("{SEVENTV}/emote-sets/{id}"))
            .timeout(Duration::from_secs(12))
            .send()?;
        Ok(seven_v3_emotes(&response_json(response)?))
    }

    fn load_channel_emotes(
        &self,
        channel_id: &str,
        cancel: &AtomicBool,
        mut emit: impl FnMut(Vec<Emote>),
    ) -> Result<()> {
        ensure!(
            channel_id.bytes().all(|b| b.is_ascii_digit()) && !channel_id.is_empty(),
            "{}",
            crate::i18n::text("Некорректный ID канала")
        );
        // Large channel sets carry many image variants. Request the fields the picker
        // needs and keep HTTP responses small enough to finish on slower connections.
        const QUERY: &str = r#"query Picker($id:String!,$page:Int!) {
          users { userByConnection(platform:TWITCH,platformId:$id) { style { activeEmoteSet {
            emotes(page:$page,perPage:100) { pageCount items { alias emote { id flags { animated } } } }
          } } } }
        }"#;
        let mut page = 1;
        while !cancel.load(Ordering::Acquire) {
            let result = self.seven_channel_page(
                &json!({"query":QUERY, "variables":{"id":channel_id, "page":page}}),
                cancel,
            )?;
            if let Some(message) = result["errors"][0]["message"].as_str() {
                bail!("7TV. {message}");
            }
            let entries =
                &result["data"]["users"]["userByConnection"]["style"]["activeEmoteSet"]["emotes"];
            let Some(items) = entries["items"].as_array() else {
                break;
            };
            let mut emotes = Vec::with_capacity(items.len());
            for item in items {
                let Some(code) = item["alias"].as_str() else {
                    continue;
                };
                let Some(id) = item["emote"]["id"].as_str() else {
                    continue;
                };
                emotes.push(Emote {
                    code: code.to_owned(),
                    url: format!("https://cdn.7tv.app/emote/{id}/1x.webp"),
                    animated: item["emote"]["flags"]["animated"]
                        .as_bool()
                        .unwrap_or(false),
                });
            }
            emit(emotes);
            if items.is_empty() || page >= entries["pageCount"].as_u64().unwrap_or(1) {
                break;
            }
            page += 1;
        }
        Ok(())
    }

    fn seven_channel_page(&self, payload: &Value, cancel: &AtomicBool) -> Result<Value> {
        use reqwest::blocking::Client;
        let request = |client: &Client| {
            client
                .post(SEVEN_CHANNEL_API)
                .json(payload)
                .timeout(SEVEN_PAGE_TIMEOUT)
                .send()?
                .error_for_status()?
                .json::<Value>()
        };
        let retryable = |error: &reqwest::Error| {
            error.is_connect()
                || error.is_timeout()
                || error.is_body()
                || error.is_decode()
                || error
                    .status()
                    .is_some_and(|status| status.is_server_error())
        };
        let cached = self
            .seven_channel_route
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(until, _)| Instant::now() < *until)
            .cloned();
        let primary = cached
            .as_ref()
            .map_or(&self.artwork_http, |(_, client)| client);
        let mut error = match request(primary) {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if !retryable(&error)
            || cancel.load(Ordering::Acquire)
            || ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]
                .iter()
                .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
        {
            return Err(error.into());
        }
        let Ok(addresses) =
            crate::network_retry::public_ipv4_routes(&self.artwork_http, SEVEN_API_HOST)
        else {
            return Err(error.into());
        };
        for address in addresses {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            // Resolve only the official API hostname and leave HTTPS verification in place.
            let client = Client::builder()
                .http1_only()
                .user_agent("StreamPlayer/1.0")
                .connect_timeout(Duration::from_secs(3))
                .resolve(SEVEN_API_HOST, address)
                .build()?;
            match request(&client) {
                Ok(value) => {
                    *self.seven_channel_route.lock().unwrap() =
                        Some((Instant::now() + Duration::from_secs(300), client));
                    return Ok(value);
                }
                Err(next) if retryable(&next) => error = next,
                Err(next) => return Err(next.into()),
            }
        }
        Err(error.into())
    }

    pub fn asset(&self, url: &str) -> Result<Vec<u8>> {
        let url = Url::parse(url)?;
        ensure!(
            url.scheme() == "https",
            "{}",
            crate::i18n::text("Некорректный адрес изображения")
        );
        let response = self.artwork_http.get(url).send()?.error_for_status()?;
        if response.content_length().is_some_and(|n| n > MAX_ASSET) {
            bail!("{}", crate::i18n::text("Слишком большой файл изображения"));
        }
        let mut bytes = Vec::new();
        response.take(MAX_ASSET + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_ASSET,
            "{}",
            crate::i18n::text("Слишком большой файл изображения")
        );
        Ok(bytes)
    }
}

fn bttv_items(data: &Value) -> impl Iterator<Item = Emote> + '_ {
    data.as_array().into_iter().flatten().filter_map(|item| {
        let id = item["id"].as_str()?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Emote {
            code: item["code"].as_str()?.to_owned(),
            url: format!("https://cdn.betterttv.net/emote/{id}/2x.webp"),
            animated: item["animated"].as_bool() == Some(true)
                || item["imageType"].as_str() == Some("gif"),
        })
    })
}

fn ffz_items<'a>(data: &Value, sets: impl IntoIterator<Item = &'a Value>) -> Vec<Emote> {
    let image = |urls: &Value| {
        let address = ["2", "1", "4"]
            .into_iter()
            .find_map(|key| urls[key].as_str())?;
        let address = if address.starts_with("//") {
            format!("https:{address}")
        } else {
            address.to_owned()
        };
        let url = Url::parse(&address).ok()?;
        (url.origin().ascii_serialization() == "https://cdn.frankerfacez.com"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path().starts_with("/emote/"))
        .then_some(address)
    };
    sets.into_iter()
        .filter_map(|id| data["sets"][id.as_u64()?.to_string()]["emoticons"].as_array())
        .flatten()
        .filter_map(|item| {
            let animated = image(&item["animated"]);
            let is_animated = animated.is_some();
            Some(Emote {
                code: item["name"].as_str()?.to_owned(),
                url: animated.or_else(|| image(&item["urls"]))?,
                animated: is_animated,
            })
        })
        .collect()
}

fn twitch_items(set: &Value) -> Result<Vec<Emote>> {
    let data = set["data"]
        .as_array()
        .context(crate::i18n::text("Twitch не передал список смайликов"))?;
    let template = set["template"].as_str();
    Ok(data
        .iter()
        .filter_map(|item| {
            let id = item["id"].as_str()?;
            let code = item["name"].as_str()?.to_owned();
            let supports = |key: &str, value: &str| {
                item[key]
                    .as_array()
                    .is_some_and(|options| options.iter().any(|s| s.as_str() == Some(value)))
            };
            let animated = supports("format", "animated");
            let url = template
                .map(|t| {
                    t.replace("{{id}}", id)
                        .replace("{{format}}", if animated { "animated" } else { "static" })
                        .replace(
                            "{{theme_mode}}",
                            if supports("theme_mode", "dark") {
                                "dark"
                            } else {
                                "light"
                            },
                        )
                        .replace(
                            "{{scale}}",
                            if supports("scale", "2.0") {
                                "2.0"
                            } else {
                                "1.0"
                            },
                        )
                })
                .unwrap_or_else(|| super::chat::emote_url(id));
            Some(Emote {
                code,
                url,
                animated,
            })
        })
        .collect())
}

fn seven_v3_emotes(set: &Value) -> Vec<Emote> {
    let mut emotes = Vec::new();
    let Some(items) = set["emotes"].as_array() else {
        return emotes;
    };
    for item in items {
        let Some(code) = item["name"].as_str() else {
            continue;
        };
        let data = &item["data"];
        let host = &data["host"];
        let Some(base) = host["url"].as_str() else {
            continue;
        };
        let Some(files) = host["files"].as_array() else {
            continue;
        };
        let file = files
            .iter()
            .filter_map(|file| {
                let format = match file["format"].as_str()?.to_ascii_lowercase().as_str() {
                    "webp" => 0,
                    "png" | "gif" => 1,
                    "avif" => 2,
                    _ => return None,
                };
                let still = data["animated"].as_bool() == Some(true)
                    && file["frame_count"].as_u64() == Some(1);
                Some((
                    (
                        still,
                        format,
                        file["width"].as_u64().unwrap_or(u64::MAX).abs_diff(48),
                    ),
                    file,
                ))
            })
            .min_by_key(|(key, _)| *key)
            .map(|(_, file)| file);
        let Some(file) = file else { continue };
        let Some(name) = file["name"].as_str() else {
            continue;
        };
        let base = if base.starts_with("//") {
            format!("https:{base}")
        } else {
            base.to_owned()
        };
        emotes.push(Emote {
            code: code.to_owned(),
            url: format!("{}/{name}", base.trim_end_matches('/')),
            animated: data["animated"].as_bool().unwrap_or(false)
                || file["frame_count"].as_u64().unwrap_or(1) > 1,
        });
    }
    emotes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_bttv_animation_and_only_public_ffz_sets_and_images() {
        let bttv = json!([
            {"id":"aa19bb","code":"catJAM","imageType":"gif"},
            {"id":"../bad","code":"Invalid"}
        ]);
        let bttv: Vec<_> = bttv_items(&bttv).collect();
        assert_eq!(bttv.len(), 1);
        assert_eq!(
            bttv[0].url,
            "https://cdn.betterttv.net/emote/aa19bb/2x.webp"
        );
        assert!(bttv[0].animated);

        let ffz = json!({
            "default_sets":[3],
            "sets":{
                "3":{"emoticons":[
                    {"name":"Wave","urls":{"1":"//cdn.frankerfacez.com/emote/25/1"},"animated":{"2":"//cdn.frankerfacez.com/emote/25/animated/2"}},
                    {"name":"Invalid","urls":{"1":"https://cdn.frankerfacez.com.example/emote/26/1"}}
                ]},
                "4":{"emoticons":[{"name":"Private","urls":{"1":"//cdn.frankerfacez.com/emote/27/1"}}]}
            }
        });
        let ffz = ffz_items(&ffz, ffz["default_sets"].as_array().unwrap());
        assert_eq!(ffz.len(), 1);
        assert!(ffz[0].animated);
        assert_eq!(
            ffz[0].url,
            "https://cdn.frankerfacez.com/emote/25/animated/2"
        );
    }

    #[test]
    #[ignore = "fetches the public 7TV catalog and real 7TV / Twitch images"]
    fn live_emote_asset() {
        let services = Services::for_test();
        let mut global = vec![];
        let mut channel = vec![];
        let cancel = AtomicBool::new(false);
        services
            .load_emotes(EmoteSet::SevenGlobal, "71092938", &cancel, |p| {
                global.extend(p)
            })
            .unwrap();
        services
            .load_emotes(EmoteSet::SevenChannel, "71092938", &cancel, |p| {
                channel.extend(p)
            })
            .unwrap();
        println!("7TV global {}, channel {}", global.len(), channel.len());
        assert!(!global.is_empty());
        assert!(channel.len() > 100);
        let item = &channel[0];
        let image = services.asset(&item.url).unwrap();
        assert!(image.len() >= 12 && &image[0..4] == b"RIFF" && &image[8..12] == b"WEBP");
        let twitch = services
            .asset(&super::super::chat::emote_url("25"))
            .unwrap();
        assert!(twitch.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
    #[test]
    fn seven_global_uses_alias_and_animated_webp() {
        let set = serde_json::json!({"emotes":[{"name":"Alias","data":{"name":"Original","animated":true,"host":{
            "url":"//cdn.7tv.app/emote/global","files":[{"name":"1x.avif","width":32,"format":"AVIF"},
            {"name":"1x.webp","width":48,"format":"WEBP","frame_count":9}]}}}]});
        let items = seven_v3_emotes(&set);
        assert_eq!(items[0].code, "Alias");
        assert_eq!(items[0].url, "https://cdn.7tv.app/emote/global/1x.webp");
        assert!(items[0].animated);
    }

    #[test]
    fn reads_all_user_pages_with_channel_and_preferred_format() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = server.local_addr().unwrap();
        let task = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut socket, _) = server.accept().unwrap();
                let mut input = BufReader::new(&socket);
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert!(line.starts_with("GET /chat/emotes/user?user_id=7&broadcaster_id=42"));
                assert_eq!(line.contains("after=page%2B2"), i == 1);
                loop {
                    line.clear();
                    input.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                }
                let data = json!({
                    "data":[{"name":format!("Wave{i}"), "id": i.to_string(), "theme_mode":["dark","light"],"scale":["1.0","2.0"],"format":["static","animated"]}],
                    "template":"https://test.example/{{id}}/{{format}}/{{theme_mode}}/{{scale}}",
                    "pagination": if i == 0 { json!({"cursor":"page+2"}) } else { json!({}) }
                }).to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{data}", data.len()).unwrap();
            }
        });
        let mut services = Services::for_test();
        services.helix_root = format!("http://{address}").into();
        *services.session.lock().unwrap() = Some(
            serde_json::from_value(json!({
                "client_id":"test","access":"test-token","refresh":"unused","expires_at":u64::MAX,
                "user_id":"7","login":"tester","scopes":["user:read:emotes"]
            }))
            .unwrap(),
        );
        let mut emotes = vec![];
        services
            .load_emotes(EmoteSet::TwitchUser, "42", &AtomicBool::new(false), |p| {
                emotes.extend(p)
            })
            .unwrap();
        assert_eq!(emotes.len(), 2);
        assert_eq!(emotes[1].code, "Wave1");
        assert!(emotes[1].animated);
        assert_eq!(emotes[1].url, "https://test.example/1/animated/dark/2.0");
        task.join().unwrap();
    }
}
