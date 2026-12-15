//! Resume detection. `CLOCK_BOOTTIME` counts time spent suspended and
//! `CLOCK_MONOTONIC` does not, so their difference grows only across a suspend.

use std::time::Duration;

/// Total time the system has spent suspended since boot.
pub fn suspended_time() -> Duration {
    fn read(clock: libc::clockid_t) -> Duration {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid, writable timespec for the duration of the call.
        if unsafe { libc::clock_gettime(clock, &raw mut ts) } != 0 {
            return Duration::ZERO;
        }
        Duration::new(
            u64::try_from(ts.tv_sec).unwrap_or(0),
            u32::try_from(ts.tv_nsec).unwrap_or(0),
        )
    }
    read(libc::CLOCK_BOOTTIME).saturating_sub(read(libc::CLOCK_MONOTONIC))
}

/// Reports a resume when the suspended time grows by at least `threshold`
/// between observations.
#[derive(Debug)]
pub struct ResumeDetector {
    last: Option<Duration>,
    threshold: Duration,
}

impl ResumeDetector {
    pub fn new(threshold: Duration) -> Self {
        Self {
            last: None,
            threshold,
        }
    }

    pub fn observe(&mut self, suspended: Duration) -> bool {
        let resumed = self
            .last
            .is_some_and(|last| suspended.saturating_sub(last) >= self.threshold);
        self.last = Some(suspended);
        resumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_jump_only() {
        let s = Duration::from_secs;
        let mut d = ResumeDetector::new(s(1));
        assert!(!d.observe(s(100)), "first sample is a baseline");
        assert!(!d.observe(s(100)));
        assert!(
            !d.observe(Duration::from_millis(100_500)),
            "below threshold"
        );
        assert!(d.observe(s(400)), "suspended ~5 minutes");
        assert!(!d.observe(s(400)));
        assert!(!d.observe(s(10)), "clock going backwards is not a resume");
    }

    #[test]
    fn real_clocks_are_readable() {
        let a = suspended_time();
        let b = suspended_time();
        assert!(a.saturating_sub(b) < Duration::from_millis(10));
    }
}
