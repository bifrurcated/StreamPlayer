use super::*;
use crate::services::ReplayPage;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Replay {
    messages: VecDeque<ChatMessage>,
    previous_messages: VecDeque<ChatMessage>,
    pub position_ms: i64,
    pub loading: bool,
    pub done: bool,
    pub error: Option<String>,
    generation: u64,
    in_flight: Option<u64>,
    last_request_ms: Option<i64>,
    retry_at: Option<Instant>,
    retry_attempts: usize,
    seek_started: Option<Instant>,
}

const VISIBLE_MESSAGES: usize = 160;
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(15)];

impl Replay {
    pub fn clear(&mut self) {
        self.messages.clear();
        self.previous_messages.clear();
        self.reset(0);
    }

    pub fn reset(&mut self, at: i64) {
        let end = self.visible_end();
        if end > 0 {
            self.previous_messages = self
                .messages
                .drain(end.saturating_sub(VISIBLE_MESSAGES)..end)
                .collect();
        }
        self.generation = self.generation.wrapping_add(1);
        self.messages.clear();
        self.start_at(at);
        self.last_request_ms = None;
        self.retry_at = None;
        self.retry_attempts = 0;
        self.loading = false;
        self.error = None;
        self.done = false;
    }

    pub fn start_at(&mut self, at: i64) {
        self.position_ms = at;
        self.seek_started = Some(Instant::now());
    }

    fn visible_end(&self) -> usize {
        self.messages
            .partition_point(|message| message.at_ms <= self.position_ms)
    }

    pub fn visible_messages(&self) -> impl ExactSizeIterator<Item = &ChatMessage> {
        let end = self.visible_end();
        let (messages, end) = if end > 0 {
            (&self.messages, end)
        } else {
            (&self.previous_messages, self.previous_messages.len())
        };
        messages.range(end.saturating_sub(VISIBLE_MESSAGES)..end)
    }

    fn retire_previous_messages(&mut self) {
        if self
            .messages
            .front()
            .is_some_and(|msg| msg.at_ms <= self.position_ms)
            || (self.done && self.messages.is_empty())
        {
            self.previous_messages.clear();
        }
    }

    pub fn playback_position(&self, observed: Option<f64>) -> f64 {
        observed
            .filter(|&seconds| seconds.is_finite() && seconds >= 0.)
            .filter(|&seconds| !self.waiting_for_seek((seconds * 1000.).round() as i64))
            .unwrap_or(self.position_ms.max(0) as f64 / 1000.)
    }

    fn waiting_for_seek(&self, observed: i64) -> bool {
        self.seek_started
            .is_some_and(|t| t.elapsed() < Duration::from_secs(4))
            && observed.abs_diff(self.position_ms) > 2_000
    }

    fn track(&mut self, observed: i64) {
        if self.waiting_for_seek(observed) {
            return;
        }
        self.seek_started = None;
        if observed < self.position_ms - 2_000 || observed > self.position_ms + 30_000 {
            self.reset(observed);
        }
        // Keep messages that were already shown when the decoder clock jitters.
        self.position_ms = self.position_ms.max(observed);
        self.retire_previous_messages();
    }

    fn request(&mut self) -> Option<(u64, u64)> {
        if self.in_flight.is_some() || self.done || self.error.is_some() {
            return None;
        }
        if let Some(retry_at) = self.retry_at {
            if Instant::now() < retry_at {
                return None;
            }
            self.retry_at = None;
        } else if let Some(last) = self.last_request_ms {
            let next = self
                .messages
                .back()
                .map_or(last + 10_000, |m| m.at_ms - 2_000);
            if self.position_ms < next.max(last + 2_000) {
                return None;
            }
        }
        self.last_request_ms = Some(self.position_ms);
        self.in_flight = Some(self.generation);
        self.loading = true;
        Some((self.generation, self.position_ms.max(0) as u64 / 1000))
    }

    pub fn receive(&mut self, generation: u64, result: Reply<ReplayPage>) {
        if self.in_flight != Some(generation) {
            return;
        }
        self.in_flight = None;
        if self.generation != generation {
            return;
        }
        self.loading = false;
        match result {
            Ok(page) => {
                self.retry_attempts = 0;
                self.done = page.end_of_chat;
                let mut ids: HashSet<_> = self.messages.iter().map(|m| m.id.clone()).collect();
                self.messages.extend(
                    page.messages
                        .into_iter()
                        .filter(|m| ids.insert(m.id.clone())),
                );
                self.messages.make_contiguous().sort_by_key(|m| m.at_ms);
                while self.messages.len() > 600
                    && self
                        .messages
                        .get(VISIBLE_MESSAGES)
                        .is_some_and(|m| m.at_ms < self.position_ms)
                {
                    self.messages.pop_front();
                }
                self.retire_previous_messages();
            }
            Err(error) => {
                if let Some(&delay) = RETRY_DELAYS.get(self.retry_attempts) {
                    self.retry_attempts += 1;
                    self.loading = true;
                    self.retry_at = Some(Instant::now() + delay);
                } else {
                    self.error = Some(error);
                }
            }
        }
    }
}

impl Desk {
    pub(super) fn poll_replay(&mut self) {
        if !self.state.media_open {
            return;
        }
        let Source::Video(id) = &self.state.source else {
            return;
        };
        if let Some(t) = self.player.as_ref().and_then(|p| p.position()) {
            self.state.replay.track((t * 1000.).round() as i64);
        }
        if self.page != Page::Watch || !self.chat_open || self.fullscreen {
            return;
        }
        if let Some((generation, offset)) = self.state.replay.request() {
            let id = id.clone();
            self.job(move |s| {
                Event::Replay(
                    generation,
                    reply(crate::network_retry::read(|| s.replay_page(&id, offset))),
                )
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn freshly_published_recording_accepts_seeks_before_its_duration_is_known() {
        assert_eq!(relative_target(0, 5, 0, true), SeekTarget::Position(5_000));
        assert_eq!(
            relative_target(5_000, 5, 0, true),
            SeekTarget::Position(10_000)
        );
        assert_eq!(relative_target(2_000, -5, 0, true), SeekTarget::Position(0));
    }

    #[test]
    fn repeated_five_second_seeks_use_the_target_while_player_time_still_lags() {
        let mut replay = Replay::default();
        replay.reset(20_000);
        for next in [15_000, 10_000, 5_000, 0, 0] {
            assert_eq!(
                relative_target(replay.position_ms, -5, 60_000, false),
                SeekTarget::Position(next)
            );
            replay.reset(next);
            replay.track(20_000);
        }
        assert_eq!(
            relative_target(59_000, 5, 60_000, false),
            SeekTarget::Position(60_000)
        );
        assert_eq!(relative_target(59_000, 5, 60_000, true), SeekTarget::Live);
        assert_eq!(
            relative_target(54_000, 5, 60_000, true),
            SeekTarget::Position(59_000)
        );
    }
    #[test]
    fn switching_engines_keeps_the_seek_target_until_the_new_player_catches_up() {
        let mut replay = Replay::default();
        replay.reset(83_250);
        let (generation, _) = replay.request().unwrap();
        replay.receive(
            generation,
            Ok(ReplayPage {
                messages: vec![message("visible", 82_000)],
                end_of_chat: false,
            }),
        );
        replay.track(83_250);
        replay.track(86_000);
        let (pending, _) = replay.request().unwrap();
        replay.start_at(86_000);
        assert_eq!(replay.visible_messages().next().unwrap().id, "visible");
        assert_eq!(replay.in_flight, Some(pending));

        replay.track(0);
        assert_eq!(replay.playback_position(None), 86.);
        assert_eq!(replay.visible_messages().next().unwrap().id, "visible");
        replay.receive(
            pending,
            Ok(ReplayPage {
                messages: vec![message("new", 86_500)],
                end_of_chat: false,
            }),
        );
        replay.track(86_500);
        assert_eq!(replay.visible_messages().last().unwrap().id, "new");
    }

    #[test]
    fn playback_position_waits_for_the_player_clock_to_reach_the_seek_target() {
        let mut replay = Replay::default();
        replay.reset(83_250);
        assert_eq!(replay.playback_position(None), 83.25);
        assert_eq!(replay.playback_position(Some(0.)), 83.25);
        replay.track(0);
        assert_eq!(replay.position_ms, 83_250);
        replay.track(83_500);
        assert_eq!(replay.playback_position(Some(84.)), 84.);
        assert_eq!(replay.playback_position(None), 83.5);
    }

    fn message(id: &str, at_ms: i64) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            at_ms,
            user: "viewer".into(),
            user_id: String::new(),
            badges: vec![],
            reply_author: None,
            color: None,
            text: id.into(),
            fragments: vec![],
        }
    }

    #[test]
    fn replay_keeps_visible_chat_until_new_messages_are_visible() {
        let visible = |replay: &Replay| {
            replay
                .visible_messages()
                .map(|msg| msg.id.clone())
                .collect::<Vec<_>>()
        };
        let mut replay = Replay::default();
        replay.reset(12_000);
        let (initial, _) = replay.request().unwrap();
        replay.receive(
            initial,
            Ok(ReplayPage {
                messages: vec![message("visible", 11_000), message("future", 15_000)],
                end_of_chat: false,
            }),
        );
        let (old, _) = {
            replay.track(14_000);
            replay.request().unwrap()
        };
        replay.reset(25_000);
        replay.reset(27_000);
        assert_eq!(visible(&replay), ["visible"]);
        replay.receive(old, Err("outdated".into()));
        let (new, _) = replay.request().unwrap();
        replay.receive(
            new,
            Ok(ReplayPage {
                messages: vec![message("new", 28_000)],
                end_of_chat: false,
            }),
        );
        assert_eq!(visible(&replay), ["visible"]);
        replay.track(28_000);
        assert_eq!(visible(&replay), ["new"]);
        replay.reset(40_000);
        let (empty, _) = replay.request().unwrap();
        replay.receive(
            empty,
            Ok(ReplayPage {
                messages: vec![],
                end_of_chat: true,
            }),
        );
        assert!(visible(&replay).is_empty());
        replay.reset(12_000);
        let (other, _) = replay.request().unwrap();
        replay.receive(
            other,
            Ok(ReplayPage {
                messages: vec![message("recent", 12_000)],
                end_of_chat: false,
            }),
        );
        replay.clear();
        assert!(visible(&replay).is_empty());
    }

    #[test]
    fn chat_clock_ignores_small_backwards_jitter_and_accepts_seeks() {
        let mut state = Replay::default();
        state.reset(20_000);
        state.track(20_200);
        state.track(19_850);
        assert_eq!(state.position_ms, 20_200);
        state.track(20_300);
        assert_eq!(state.position_ms, 20_300);
        state.track(11_000);
        assert_eq!(state.position_ms, 11_000);
        state.reset(10_500);
        state.track(10_450);
        assert_eq!(state.position_ms, 10_500);
    }

    #[test]
    fn chat_request_retries_at_the_playhead_with_a_bounded_delay() {
        let mut state = Replay::default();
        state.reset(12_000);
        let (id, _) = state.request().unwrap();
        state.receive(id, Err("temporary".into()));
        assert!(state.request().is_none());
        assert!(state.error.is_none());
        state.track(12_500);
        state.retry_at = Some(Instant::now());
        let (id, offset) = state.request().unwrap();
        assert_eq!(offset, 12);
        state.receive(id, Err("temporary".into()));
        assert!(state.request().is_none());
        state.retry_at = Some(Instant::now());
        let (id, _) = state.request().unwrap();
        state.receive(id, Err("still unavailable".into()));
        assert_eq!(state.error.as_deref(), Some("still unavailable"));
        assert!(state.request().is_none());
    }

    #[test]
    fn seeking_discards_old_response_and_pause_does_not_refetch() {
        let mut state = Replay::default();
        state.reset(0);
        let (first, _) = state.request().unwrap();
        state.reset(10_000);
        assert!(state.request().is_none());
        state.receive(first, Err("stale".into()));
        let (second, offset) = state.request().unwrap();
        assert_eq!(offset, 10);
        state.receive(
            second,
            Ok(ReplayPage {
                messages: vec![],
                end_of_chat: false,
            }),
        );
        assert!(state.request().is_none());
        state.track(0);
        assert_eq!(state.position_ms, 10_000);
        state.track(10_050);
        state.track(21_000);
        assert_eq!(state.request().unwrap().1, 21);
    }
}
