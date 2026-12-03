use super::chat::{emote_url, nick_color, ChatMessage, Fragment};
use super::Services;
use super::PLAYER_CLIENT;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::io::Read;

// Twitch's web player requests a window around the current playback position.
const COMMENTS_QUERY: &str = "b70a3591ff0f4e0313d126c6a1502d79a1c02baebb288227c582044aa76adf6a";
const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug)]
pub struct ReplayPage {
    /// VOD-relative milliseconds in ChatMessage::at_ms (live messages use UTC).
    pub messages: Vec<ChatMessage>,
    pub end_of_chat: bool,
}

impl Services {
    pub fn replay_page(&self, video_id: &str, offset_seconds: u64) -> Result<ReplayPage> {
        ensure!(
            !video_id.is_empty()
                && video_id.len() <= 64
                && video_id.bytes().all(|b| b.is_ascii_digit()),
            "{}",
            crate::i18n::text("Некорректный ID записи Twitch")
        );
        ensure!(
            offset_seconds <= i32::MAX as u64,
            "{}",
            crate::i18n::text("Неверная позиция записи")
        );
        let request = json!({
            "operationName": "VideoCommentsByOffsetOrCursor",
            "variables": {"videoID": video_id, "contentOffsetSeconds": offset_seconds},
            "extensions": {"persistedQuery": {"version": 1, "sha256Hash": COMMENTS_QUERY}}
        });
        let response = self
            .http
            .post("https://gql.twitch.tv/gql")
            .header("Client-ID", PLAYER_CLIENT)
            .json(&request)
            .send()
            .context(crate::i18n::text("Нет связи с чатом записи Twitch"))?;
        let status = response.status();
        ensure!(
            status.is_success(),
            "{}",
            crate::i18n::format(
                "Twitch не загрузил чат записи (HTTP {0})",
                &[(status).to_string()]
            )
        );
        let mut bytes = Vec::new();
        response
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_RESPONSE_BYTES,
            "{}",
            crate::i18n::text("Ответ чата Twitch слишком велик")
        );
        parse_page(
            &serde_json::from_slice(&bytes)
                .context(crate::i18n::text("Twitch вернул нечитаемый ответ чата"))?,
        )
    }
}

fn parse_page(value: &Value) -> Result<ReplayPage> {
    if value["errors"]
        .as_array()
        .is_some_and(|errors| !errors.is_empty())
    {
        bail!(
            "{}",
            crate::i18n::text("Twitch отклонил запрос истории чата этой записи")
        );
    }
    let comments = &value["data"]["video"]["comments"];
    let edges = comments["edges"]
        .as_array()
        .context(crate::i18n::text("Чат этой записи недоступен на Twitch"))?;
    let has_more = comments["pageInfo"]["hasNextPage"]
        .as_bool()
        .context(crate::i18n::text("Twitch вернул неполную страницу чата"))?;
    let mut messages: Vec<_> = edges
        .iter()
        .filter_map(|edge| read_message(&edge["node"]))
        .collect();
    messages.sort_by_key(|message| message.at_ms);
    Ok(ReplayPage {
        messages,
        end_of_chat: !has_more,
    })
}

fn read_message(node: &Value) -> Option<ChatMessage> {
    let id = node["id"].as_str()?.to_owned();
    let seconds = node["contentOffsetSeconds"].as_f64()?;
    if id.is_empty() || !(0.0..=f64::from(i32::MAX)).contains(&seconds) {
        return None;
    }
    let commenter = &node["commenter"];
    let user = commenter["displayName"]
        .as_str()
        .filter(|name| !name.is_empty())
        .or_else(|| commenter["login"].as_str())?;
    let content = &node["message"];
    let mut text = String::new();
    let mut fragments = Vec::new();
    for fragment in content["fragments"].as_array()? {
        if let Some(part) = fragment["text"].as_str() {
            text.push_str(part);
            let url = fragment["emote"]["emoteID"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(emote_url);
            fragments.push(Fragment {
                text: part.to_owned(),
                emote_url: url,
            });
        }
    }
    if text.is_empty() {
        return None;
    }
    Some(ChatMessage {
        badges: super::chat::badge_keys(&content["userBadges"], "setID", "version"),
        reply_author: None,
        id,
        user: user.to_owned(),
        user_id: commenter["id"].as_str().unwrap_or_default().to_owned(),
        color: content["userColor"].as_str().and_then(nick_color),
        text,
        at_ms: (seconds * 1000.).round() as i64,
        fragments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_window_preserves_video_time_and_emote_fragments() {
        let node = json!({"id": "message", "contentOffsetSeconds": 125.25, "createdAt": "2024-04-02T00:00:00Z",
        "commenter": {"id":"42","login":"streamfan","displayName":"StreamFan"},
        "message": {"userColor":"#A01a0B","fragments":[
            {"text":"Привет! ","emote":null},
            {"text":"Kappa","emote":{"id":"opaque","emoteID":"25"}}
        ]}});
        let response = json!({"data":{"video":{"comments":{
            "edges":[{"node":node},{"node":{"commenter":null}}],
            "pageInfo":{"hasNextPage":true}
        }}}});
        let page = parse_page(&response).unwrap();
        assert!(!page.end_of_chat);
        assert_eq!(page.messages.len(), 1);
        let msg = &page.messages[0];
        assert_eq!(msg.at_ms, 125250);
        assert_eq!(msg.color, Some([160, 26, 11]));
        assert_eq!(msg.user, "StreamFan");
        assert_eq!(msg.text, "Привет! Kappa");
        assert_eq!(msg.fragments[1].emote_url, Some(emote_url("25")));
    }

    #[test]
    fn distinguishes_end_of_history_from_unavailable_chat() {
        let response =
            json!({"data":{"video":{"comments":{"edges":[],"pageInfo":{"hasNextPage":false}}}}});
        let empty = parse_page(&response).unwrap();
        assert!(empty.end_of_chat && empty.messages.is_empty());
        assert!(parse_page(&json!({"data":{"video":{"comments":null}}})).is_err());
        assert!(parse_page(&json!({"errors":[{"message":"unavailable"}]})).is_err());
    }

    #[test]
    #[ignore = "reads two playback windows of a public Twitch recording"]
    fn public_vod_chat_by_playback_time() {
        let services = Services::for_test();
        let id = std::env::var("TWITCH_TEST_VOD_ID").unwrap_or_else(|_| "1831587602".into());
        let first = services.replay_page(&id, 90).unwrap();
        let later = services.replay_page(&id, 1800).unwrap();
        assert!(!first.messages.is_empty());
        assert!(later.messages.first().unwrap().at_ms > first.messages.last().unwrap().at_ms);
    }
}
