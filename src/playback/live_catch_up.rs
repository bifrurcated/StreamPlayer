use crate::player::Player;
use std::time::{Duration, Instant};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const STABLE_BUFFER_TIME: Duration = Duration::from_secs(5);
const BUFFER_MARGIN_SECONDS: f64 = 1.5;

#[derive(Default)]
pub(super) struct LiveCatchUp {
    accelerated: bool,
    buffered_since: Option<Instant>,
    next_sample: Option<Instant>,
}

impl LiveCatchUp {
    pub(super) fn update(&mut self, player: &Player, floor: Option<f64>) {
        let now = Instant::now();
        let accelerate = if let Some(floor) = floor {
            if self.next_sample.is_some_and(|next| now < next) {
                return;
            }
            self.next_sample = Some(now + SAMPLE_INTERVAL);
            self.should_accelerate(now, player.ready_live_buffer(), floor)
        } else {
            self.buffered_since = None;
            self.next_sample = None;
            false
        };
        if accelerate != self.accelerated {
            if let Err(error) = player.set_live_catch_up(accelerate) {
                self.buffered_since = None;
                crate::diagnostics::log(serde_json::json!({
                    "event": "hls-catch-up-error",
                    "error": error.to_string(),
                }));
            } else {
                self.accelerated = accelerate;
            }
        }
    }

    fn should_accelerate(&mut self, now: Instant, buffered: Option<f64>, floor: f64) -> bool {
        if self.accelerated && buffered.is_some_and(|seconds| seconds > floor) {
            return true;
        }
        if buffered.is_some_and(|seconds| seconds >= floor + BUFFER_MARGIN_SECONDS) {
            now.duration_since(*self.buffered_since.get_or_insert(now)) >= STABLE_BUFFER_TIME
        } else {
            self.buffered_since = None;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catch_up_requires_sustained_buffer_and_stops_before_it_runs_out() {
        let mut catch_up = LiveCatchUp::default();
        let start = Instant::now();
        let floor = 9.;
        assert!(!catch_up.should_accelerate(start, Some(12.), floor));
        assert!(!catch_up.should_accelerate(start + Duration::from_secs(4), Some(10.), floor));

        let recovered = start + Duration::from_secs(5);
        assert!(!catch_up.should_accelerate(recovered, Some(12.), floor));
        let accelerated = recovered + STABLE_BUFFER_TIME;
        assert!(catch_up.should_accelerate(accelerated, Some(12.), floor));
        catch_up.accelerated = true;
        assert!(catch_up.should_accelerate(accelerated, Some(9.5), floor));
        assert!(!catch_up.should_accelerate(accelerated, Some(9.), floor));
        assert!(!catch_up.should_accelerate(accelerated, None, floor));

        catch_up.accelerated = false;
        assert!(!catch_up.should_accelerate(accelerated, Some(12.), floor));
    }
}
