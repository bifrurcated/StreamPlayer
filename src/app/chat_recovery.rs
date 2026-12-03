use std::time::{Duration, Instant};

const DELAYS: [Duration; 4] = [
    Duration::from_millis(400),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
const STARTUP_TIMEOUT: Duration = Duration::from_secs(45);
const STABLE_CONNECTION: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct ChatRecovery {
    pub error: Option<String>,
    retry_at: Option<Instant>,
    attempts: usize,
    starting_since: Option<Instant>,
    ready_since: Option<Instant>,
}

impl ChatRecovery {
    pub fn waiting(&self) -> bool {
        self.retry_at.is_some()
    }

    pub fn may_start(&self, now: Instant) -> bool {
        self.retry_at.is_some_and(|at| now >= at) || self.error.is_none()
    }

    pub fn startup_timed_out(&mut self, now: Instant) -> bool {
        self.error = None;
        self.retry_at = None;
        now.duration_since(*self.starting_since.get_or_insert(now)) >= STARTUP_TIMEOUT
    }

    pub fn connected(&mut self, now: Instant) {
        self.error = None;
        self.retry_at = None;
        self.starting_since = None;
        if self.attempts > 0
            && now.duration_since(*self.ready_since.get_or_insert(now)) >= STABLE_CONNECTION
        {
            *self = Self::default();
        }
    }

    pub fn failed(&mut self, now: Instant, error: String) -> Option<Duration> {
        self.error = Some(error);
        self.starting_since = None;
        self.ready_since = None;
        let delay = DELAYS.get(self.attempts).copied();
        self.attempts += usize::from(delay.is_some());
        self.retry_at = delay.map(|delay| now + delay);
        delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_controller_retries_with_a_limit_and_can_recover_in_a_later_session() {
        let mut retry = ChatRecovery::default();
        let mut now = Instant::now();
        for delay in DELAYS {
            assert!(retry.may_start(now));
            assert_eq!(retry.failed(now, "0x800700AA".into()), Some(delay));
            assert!(!retry.may_start(now));
            now += delay;
        }
        assert!(retry.may_start(now));
        assert_eq!(retry.failed(now, "0x800700AA".into()), None);
        assert!(!retry.waiting());
        assert!(!retry.may_start(now + Duration::from_secs(60)));

        retry = ChatRecovery::default();
        assert!(!retry.startup_timed_out(now));
        assert!(retry.may_start(now));
        assert!(retry.startup_timed_out(now + STARTUP_TIMEOUT));
        let first = retry.failed(now, "0x800700AA".into()).unwrap();
        now += first;
        retry.connected(now);
        assert_eq!(retry.failed(now, "Renderer exited".into()), Some(DELAYS[1]));
        now += DELAYS[1];
        retry.connected(now);
        now += STABLE_CONNECTION;
        retry.connected(now);
        assert_eq!(retry.failed(now, "Renderer exited".into()), Some(DELAYS[0]));
    }
}
