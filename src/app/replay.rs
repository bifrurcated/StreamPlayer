use super::*;
use crate::services::ReplayPage;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Replay {
    pub messages: VecDeque<ChatMessage>,
    pub position_ms: i64,
    pub loading: bool,
    pub done: bool,
    pub error: Option<String>,
    generation: u64,
    in_flight: Option<u64>,
    last_request_ms: Option<i64>,
    seek_started: Option<Instant>,
}

impl Replay {
    pub fn reset(&mut self, at: i64) {
        self.generation = self.generation.wrapping_add(1);
        self.messages.clear();
        self.position_ms = at;
        self.last_request_ms = None;
        self.seek_started = Some(Instant::now());
        self.loading = false;
        self.error = None;
        self.done = false;
    }

    fn track(&mut self, observed: i64) {
        if self
            .seek_started
            .is_some_and(|t| t.elapsed() < Duration::from_secs(4))
            && (observed - self.position_ms).abs() > 2_000
        {
            return;
        }
        self.seek_started = None;
        if observed < self.position_ms - 2_000 || observed > self.position_ms + 30_000 {
            self.reset(observed);
        }
        self.position_ms = observed;
    }

    fn request(&mut self) -> Option<(u64, u64)> {
        if self.in_flight.is_some() || self.done || self.error.is_some() {
            return None;
        }
        if let Some(last) = self.last_request_ms {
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
                        .get(160)
                        .is_some_and(|m| m.at_ms < self.position_ms)
                {
                    self.messages.pop_front();
                }
            }
            Err(error) => self.error = Some(error),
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
