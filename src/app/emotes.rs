use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Provider {
    Twitch,
    Seven,
    Bttv,
    Ffz,
}

impl Provider {
    pub(super) const COMMUNITY: [Self; 3] = [Self::Seven, Self::Bttv, Self::Ffz];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Twitch => "Twitch",
            Self::Seven => "7TV",
            Self::Bttv => "BTTV",
            Self::Ffz => "FFZ",
        }
    }

    pub(super) fn sets(self) -> [EmoteSet; 2] {
        match self {
            Self::Twitch => [EmoteSet::TwitchGlobal, EmoteSet::TwitchUser],
            Self::Seven => [EmoteSet::SevenGlobal, EmoteSet::SevenChannel],
            Self::Bttv => [EmoteSet::BttvGlobal, EmoteSet::BttvChannel],
            Self::Ffz => [EmoteSet::FfzGlobal, EmoteSet::FfzChannel],
        }
    }
}

#[derive(Default)]
pub(super) struct SetContents {
    items: BTreeMap<String, Emote>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
}

#[derive(Default)]
pub(super) struct EmoteCatalog {
    pub(super) sets: BTreeMap<EmoteSet, SetContents>,
}

impl EmoteCatalog {
    pub(super) fn retain_global_sets(&mut self) {
        self.sets.retain(|set, contents| {
            Provider::COMMUNITY
                .iter()
                .any(|provider| provider.sets()[0] == *set)
                && !contents.loading
                && contents.error.is_none()
                && !contents.items.is_empty()
        });
    }

    pub(super) fn extend(&mut self, set: EmoteSet, items: Vec<Emote>) {
        self.sets
            .entry(set)
            .or_default()
            .items
            .extend(items.into_iter().map(|e| (e.code.clone(), e)));
    }

    pub(super) fn lookup(&self, provider: Provider, code: &str) -> Option<&Emote> {
        provider
            .sets()
            .into_iter()
            .rev()
            .find_map(|set| self.sets.get(&set)?.items.get(code))
    }

    pub(super) fn web_items(&self, include_channel: bool) -> Vec<(&str, &str, &str, bool, bool)> {
        [true, false]
            .into_iter()
            .filter(|&channel| include_channel || !channel)
            .flat_map(|channel| {
                Provider::COMMUNITY.into_iter().flat_map(move |provider| {
                    let set = provider.sets()[usize::from(channel)];
                    self.sets.get(&set).into_iter().flat_map(move |contents| {
                        contents.items.values().map(move |emote| {
                            (
                                emote.code.as_str(),
                                emote.url.as_str(),
                                provider.label(),
                                channel,
                                emote.animated,
                            )
                        })
                    })
                })
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn matching(&self, provider: Provider, filter: &str) -> Vec<&Emote> {
        let pattern = filter.to_lowercase();
        let mut matches = BTreeMap::new();
        for set in provider
            .sets()
            .into_iter()
            .filter_map(|key| self.sets.get(&key))
        {
            for (code, e) in &set.items {
                if pattern.is_empty() || code.to_lowercase().contains(&pattern) {
                    matches.insert(code, e);
                }
            }
        }
        matches.into_values().collect()
    }
}

impl Desk {
    pub(super) fn load_emotes(&mut self, set: EmoteSet, channel_id: &str) {
        let catalog = self.state.emotes.sets.entry(set).or_default();
        if catalog.loading {
            return;
        }
        catalog.error = None;
        catalog.loading = true;
        let epoch = self.state.channel_epoch;
        let key = channel_id.to_owned();
        let cancel = self.state.emote_cancel.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.job(move |s| {
            let result = s.load_emotes(set, &key, &cancel, |items| {
                if !cancel.load(Ordering::Acquire) {
                    let _ = tx.send(Event::EmotePage(epoch, set, items));
                    ctx.request_repaint();
                }
            });
            Event::EmoteDone(epoch, set, reply(result))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_alias_wins_regardless_of_arrival_and_sources_can_share_a_name() {
        let mut catalog = EmoteCatalog::default();
        for (set, url) in [
            (EmoteSet::SevenChannel, "channel"),
            (EmoteSet::TwitchGlobal, "twitch"),
            (EmoteSet::SevenGlobal, "global"),
        ] {
            catalog.extend(
                set,
                vec![Emote {
                    code: "Wave".into(),
                    url: url.into(),
                    animated: false,
                }],
            );
        }
        assert_eq!(
            catalog.lookup(Provider::Seven, "Wave").unwrap().url,
            "channel"
        );
        assert!(catalog.lookup(Provider::Seven, "wave").is_none());
        assert_eq!(catalog.matching(Provider::Seven, "wa").len(), 1);
        assert_eq!(catalog.matching(Provider::Twitch, "WA")[0].url, "twitch");
    }
}
