//! `RateLimiter` of `rateLimiter.ts` of SAM: one event in each interval, and
//! a burst of some events after a pause. It is the generic cell rate
//! algorithm (GCRA), which is equal to a token bucket, but keeps only one
//! time. The relay service uses the same rule.

use std::time::Duration;

use tokio::time::Instant;

#[derive(Clone, Debug)]
pub(crate) struct RateLimiter {
    interval: Duration,
    burst_tolerance: Duration,
    /// The time of the next event when the events come at the full rate.
    /// None: no event yet.
    theoretical_next_event_at: Option<Instant>,
}

impl RateLimiter {
    /// `burst_size` is the number of events that can come at the same time
    /// after a pause. A value of 0 acts like 1.
    pub(crate) fn new(interval: Duration, burst_size: u32) -> Self {
        let mut rate_limiter = Self {
            interval,
            burst_tolerance: Duration::ZERO,
            theoretical_next_event_at: None,
        };
        rate_limiter.set_burst_size(burst_size);
        rate_limiter
    }

    /// The events before the change count
    pub(crate) fn set_burst_size(&mut self, burst_size: u32) {
        self.burst_tolerance = self.interval.saturating_mul(burst_size.saturating_sub(1));
    }

    /// None when the rate permits an event now, else the earliest time of the
    /// next event
    pub(crate) fn next_allowed_after(&self, now: Instant) -> Option<Instant> {
        let theoretical_next_event_at = self.theoretical_next_event_at?;
        if theoretical_next_event_at <= now + self.burst_tolerance {
            None
        } else {
            Some(theoretical_next_event_at - self.burst_tolerance)
        }
    }

    /// Counts an event
    pub(crate) fn record(&mut self, now: Instant) {
        let start = self
            .theoretical_next_event_at
            .map_or(now, |theoretical_next_event_at| {
                theoretical_next_event_at.max(now)
            });
        self.theoretical_next_event_at = Some(start + self.interval);
    }

    /// No event before the end of the delay, and then no burst
    pub(crate) fn pause(&mut self, now: Instant, delay: Duration) {
        let paused_until = now + delay + self.burst_tolerance;
        self.theoretical_next_event_at = Some(
            self.theoretical_next_event_at
                .map_or(paused_until, |theoretical_next_event_at| {
                    theoretical_next_event_at.max(paused_until)
                }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permits_a_burst_and_then_one_event_in_each_interval() {
        let interval = Duration::from_secs(1);
        let mut rate_limiter = RateLimiter::new(interval, 4);
        let start = Instant::now();

        for _ in 0..4 {
            assert_eq!(rate_limiter.next_allowed_after(start), None);
            rate_limiter.record(start);
        }
        assert_eq!(
            rate_limiter.next_allowed_after(start),
            Some(start + interval)
        );

        rate_limiter.record(start + interval);
        assert_eq!(
            rate_limiter.next_allowed_after(start + interval),
            Some(start + interval * 2)
        );

        rate_limiter.pause(start + interval * 2, interval * 10);
        assert_eq!(
            rate_limiter.next_allowed_after(start + interval * 2),
            Some(start + interval * 12)
        );
    }
}
