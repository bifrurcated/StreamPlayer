use super::Services;
use anyhow::{Context, Result};
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use url::Url;

const PANELS: &str = r#"query ChannelInfoPanels($login:String!) {
  user(login:$login) {
    id
    description
    panels {
      type
      ... on DefaultPanel { title description imageURL linkURL altText }
    }
  }
}"#;

const GOALS: &str = r#"query StreamPlayerActiveGoals($login:String!) {
  user(login:$login) { channel { goals { edges { node { state description } } } } }
}"#;

const SOCIAL_LINKS: &str = r#"query AboutSocialLinks($login:String!) {
  user(login:$login) {
    id
    channel { id socialMedias { id name title url } }
  }
}"#;

#[derive(Debug)]
pub(crate) struct ProfileLink {
    pub service: String,
    pub label: String,
    pub url: Url,
}

#[derive(Debug)]
pub(crate) struct InfoPanel {
    pub title: String,
    pub description: String,
    pub image: Option<Url>,
    pub link: Option<Url>,
    pub alt: String,
}

#[derive(Debug)]
pub(crate) struct ChannelPanels {
    pub description: Option<String>,
    pub goals: Vec<String>,
    pub cards: Vec<InfoPanel>,
    pub extension_count: usize,
    pub extensions: Vec<String>,
}

fn active_goals(value: &serde_json::Value) -> Vec<String> {
    value["data"]["user"]["channel"]["goals"]["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|edge| &edge["node"])
        .filter(|goal| goal["state"].as_str() == Some("ACTIVE"))
        .filter_map(|goal| {
            goal["description"]
                .as_str()
                .filter(|description| !description.trim().is_empty())
        })
        .map(str::to_owned)
        .collect()
}

fn extension_names(response: &serde_json::Value) -> Vec<String> {
    let Some(panels) = response["data"]["panel"].as_object() else {
        return vec![];
    };
    let mut slots: Vec<_> = panels.iter().collect();
    slots.sort_by_key(|(slot, _)| slot.parse::<u32>().unwrap_or(u32::MAX));
    slots
        .into_iter()
        .map(|(_, panel)| panel)
        .filter(|panel| panel["active"].as_bool() == Some(true))
        .filter_map(|panel| {
            panel["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
        })
        .map(str::to_owned)
        .collect()
}

#[derive(Deserialize)]
struct PanelRecord {
    #[serde(rename = "type")]
    kind: String,
    title: Option<String>,
    description: Option<String>,
    #[serde(rename = "imageURL")]
    image: Option<String>,
    #[serde(rename = "linkURL")]
    link: Option<String>,
    #[serde(rename = "altText")]
    alt: Option<String>,
}

pub(crate) fn web_url(text: &str) -> Option<Url> {
    let bare_telegram = text.split_once('/').is_some_and(|(host, _)| {
        ["t.me", "telegram.me", "telegram.dog"]
            .iter()
            .any(|name| host.eq_ignore_ascii_case(name))
    });
    let url = if text.starts_with("www.") || bare_telegram {
        Url::parse(&format!("https://{text}"))
    } else {
        Url::parse(text)
    }
    .ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn info_panel(record: PanelRecord) -> Option<InfoPanel> {
    if record.kind != "DEFAULT" {
        return None;
    }
    let panel = InfoPanel {
        title: record.title.unwrap_or_default(),
        description: record.description.unwrap_or_default(),
        image: record
            .image
            .and_then(|s| web_url(&s))
            .filter(|url| url.scheme() == "https" && url.host_str() == Some("panels.twitch.tv")),
        link: record.link.and_then(|s| web_url(s.trim())),
        alt: record.alt.unwrap_or_default(),
    };
    (!panel.title.trim().is_empty()
        || !panel.description.trim().is_empty()
        || panel.image.is_some()
        || panel.link.is_some())
    .then_some(panel)
}

fn social_links(entries: &serde_json::Value) -> Vec<ProfileLink> {
    entries
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let url = web_url(entry["url"].as_str()?.trim())?;
            let label = entry["title"]
                .as_str()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .or_else(|| url.host_str())?
                .to_owned();
            Some(ProfileLink {
                service: entry["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
                label,
                url,
            })
        })
        .collect()
}

impl Services {
    pub(crate) fn channel_social_links(&self, login: &str) -> Result<Vec<ProfileLink>> {
        let value = self.twitch_graphql(SOCIAL_LINKS, json!({"login": login}))?;
        Ok(social_links(
            &value["data"]["user"]["channel"]["socialMedias"],
        ))
    }

    pub(crate) fn channel_panels(&self, login: &str) -> Result<ChannelPanels> {
        let value = self.twitch_graphql(PANELS, json!({"login": login}))?;
        let user = &value["data"]["user"];
        let entries = user["panels"]
            .as_array()
            .context(crate::i18n::text("Twitch не передал панели канала"))?;
        let cards = entries
            .iter()
            .filter_map(|entry| PanelRecord::deserialize(entry).ok())
            .filter_map(info_panel)
            .collect();
        let extension_count = entries
            .iter()
            .filter(|entry| entry["type"] == "EXTENSION")
            .count();
        let extensions = if extension_count > 0 && self.saved_login().is_some() {
            user["id"]
                .as_str()
                .and_then(|id| {
                    self.helix(Method::GET, "users/extensions", &[("user_id", id)], None)
                        .ok()
                })
                .map_or_else(Vec::new, |value| extension_names(&value))
        } else {
            vec![]
        };
        let goals = self
            .twitch_graphql(GOALS, json!({"login": login}))
            .ok()
            .map(|value| active_goals(&value))
            .unwrap_or_default();
        Ok(ChannelPanels {
            description: user["description"].as_str().map(str::to_owned),
            goals,
            cards,
            extension_count,
            extensions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_social_links_preserve_the_authors_labels_and_order() {
        let links = social_links(&json!([
            {"name":"telegram", "title":"Мой Telegram", "url":"https://t.me/example"},
            {"name":"discord", "title":"", "url":"https://discord.gg/example"},
            {"title":"invalid", "url":"file:///unsafe"}
        ]));
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].service, "telegram");
        assert_eq!(links[0].label, "Мой Telegram");
        assert_eq!(links[1].label, "discord.gg");
        assert!(social_links(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn native_panels_keep_public_content_and_skip_extensions() {
        let record = |value| PanelRecord::deserialize(value).unwrap();
        let panel = info_panel(record(json!({
            "type":"DEFAULT", "title": "Telegram", "description":"[Связь](https://t.me/example)",
            "linkURL":"https://t.me/example", "imageURL":"https://panels.twitch.tv/panel-example"
        })))
        .unwrap();
        assert_eq!(panel.link.unwrap().host_str(), Some("t.me"));
        assert!(panel.image.is_some());
        assert!(info_panel(record(json!({"type":"EXTENSION", "title":"Widget"}))).is_none());
        assert!(info_panel(record(
            json!({"type":"DEFAULT", "imageURL":"https://example.org/tracker"})
        ))
        .is_none());
        assert!(web_url("javascript:alert(1)").is_none());
        assert!(web_url("https://twitch.tv@invalid.test/").is_none());
    }

    #[test]
    fn active_extension_names_use_slot_order_and_ignore_disabled_entries() {
        let names = extension_names(&json!({"data": {"panel": {
            "2": {"active":true, "name":"Leaderboard"},
            "3": {"active":false, "name":"Disabled"},
            "1": {"active":true, "name":"Sound Alerts"}
        }, "overlay":{"1":{"active":true,"name":"Overlay"}}}}));
        assert_eq!(names, ["Sound Alerts", "Leaderboard"]);
    }

    #[test]
    #[ignore = "reads published channel panels and social links directly from Twitch"]
    fn public_channel_about_is_available_without_a_session() {
        let login = std::env::var("TWITCH_TEST_CHANNEL").unwrap_or_else(|_| "just_ns".into());
        let services = Services::for_test();
        let result = services.channel_panels(&login).unwrap();
        let links = services.channel_social_links(&login).unwrap();
        println!("Public social links: {}", links.len());
        println!("Public extension slots: {}", result.extension_count);
        if login == "jennalynnmeowri" {
            assert!(result.extension_count > 0);
        }
        let panels = result.cards;
        println!("Twitch panels for {login}: {}", panels.len());
        assert!(panels.iter().any(|panel| panel.image.is_some()));
        assert!(panels
            .iter()
            .any(|panel| panel.link.is_some() || panel.description.contains("https://")));
    }
}
