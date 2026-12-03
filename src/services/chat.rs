use super::Services;
use anyhow::Result;
use reqwest::Method;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub badges: Vec<String>,
    pub reply_author: Option<String>,
    pub id: String,
    pub user: String,
    pub user_id: String,
    pub color: Option<[u8; 3]>,
    pub text: String,
    pub at_ms: i64,
    pub fragments: Vec<Fragment>,
}

#[derive(Clone, Debug)]
pub struct Fragment {
    pub text: String,
    pub emote_url: Option<String>,
}

impl Services {
    pub fn chat_badges(&self, channel: Option<&str>) -> Result<HashMap<String, (String, String)>> {
        let data = if let Some(id) = channel {
            self.helix(Method::GET, "chat/badges", &[("broadcaster_id", id)], None)?
        } else {
            self.helix(Method::GET, "chat/badges/global", &[], None)?
        };
        let mut result = HashMap::new();
        for set in data["data"].as_array().into_iter().flatten() {
            let Some(name) = set["set_id"].as_str() else {
                continue;
            };
            for version in set["versions"].as_array().into_iter().flatten() {
                if let (Some(id), Some(url)) =
                    (version["id"].as_str(), version["image_url_2x"].as_str())
                {
                    let title = version["title"].as_str().unwrap_or(name);
                    result.insert(format!("{name}/{id}"), (title.to_owned(), url.to_owned()));
                }
            }
        }
        Ok(result)
    }
}

pub(super) fn badge_keys(list: &Value, set_field: &str, version_field: &str) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            Some(format!(
                "{}/{}",
                b[set_field].as_str()?,
                b[version_field].as_str()?
            ))
        })
        .collect()
}

pub(super) fn emote_url(id: &str) -> String {
    format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0")
}

pub(super) fn nick_color(value: &str) -> Option<[u8; 3]> {
    let value = value.strip_prefix('#')?;
    if value.len() != 6 || !value.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = u32::from_str_radix(value, 16).ok()?;
    Some([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8])
}
