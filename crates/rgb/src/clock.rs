//! Estimating a device's wall clock from request/reply timing, so frames can be stamped to play at an exact
//! moment on the device (NightDriver's `DeviceClock`, backend-independent).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 2020-09; an unset ESP32 clock reads seconds since boot, far below this.
const MIN_PLAUSIBLE_CLOCK: f64 = 1.6e9;

#[derive(Clone, Copy, Debug, Default)]
pub struct ClockSync {
    offset_us: i64,
    best_rtt_us: i64,
    has: bool,
    device_set: bool,
}

fn micros(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

impl ClockSync {
    pub fn new() -> Self {
        Self::default()
    }

    /// One exchange: when the request left, when the reply arrived, and the device's clock (Unix seconds) in it.
    pub fn observe(&mut self, sent: SystemTime, received: SystemTime, device_clock_secs: f64) {
        if !(device_clock_secs.is_finite() && device_clock_secs > 0.0) {
            return;
        }
        let (s, r) = (micros(sent), micros(received));
        let rtt = r - s;
        if rtt < 0 {
            return;
        }
        self.device_set = device_clock_secs >= MIN_PLAUSIBLE_CLOCK;
        // Keep the least-delayed sample (NTP's minimum-delay filter), relaxing the bound so drift is re-measured.
        if !self.has || rtt <= self.best_rtt_us {
            self.offset_us = (device_clock_secs * 1e6 + 0.5) as i64 - (r - rtt / 2);
            self.best_rtt_us = rtt;
            self.has = true;
        } else {
            self.best_rtt_us += self.best_rtt_us / 128 + 1;
        }
    }

    pub fn has_sample(&self) -> bool {
        self.has
    }

    /// The device reports a real wall-clock time, so timestamps will be honoured.
    pub fn device_clock_set(&self) -> bool {
        self.has && self.device_set
    }

    pub fn offset(&self) -> Duration {
        Duration::from_micros(self.offset_us.unsigned_abs())
    }

    pub fn offset_micros(&self) -> i64 {
        self.offset_us
    }

    pub fn round_trip(&self) -> Duration {
        Duration::from_micros(self.best_rtt_us.max(0) as u64)
    }

    /// `local` expressed on the device's clock.
    pub fn to_device(&self, local: SystemTime) -> SystemTime {
        let us = (micros(local) + self.offset_us).max(0) as u64;
        UNIX_EPOCH + Duration::from_micros(us)
    }

    /// The device-clock stamp for "show `lead` after `now`", or `None` when stamps would be ignored (clock never set).
    pub fn show_at(&self, now: SystemTime, lead: Duration) -> Option<SystemTime> {
        self.device_clock_set().then(|| self.to_device(now + lead))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(us: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_micros(us)
    }

    #[test]
    fn measures_offset_from_midpoint() {
        let mut c = ClockSync::new();
        // device is 37.5 s ahead; request took 20 ms round trip
        c.observe(at(1_800_000_000_000_000), at(1_800_000_000_020_000), 1_800_000_037.51);
        assert!(c.device_clock_set());
        assert_eq!(c.offset_micros(), 37_500_000);
        assert_eq!(c.round_trip(), Duration::from_millis(20));
        assert_eq!(c.to_device(at(1_800_000_100_000_000)), at(1_800_000_137_500_000));
    }

    #[test]
    fn unset_device_clock_means_no_stamps() {
        let mut c = ClockSync::new();
        c.observe(at(1_800_000_000_000_000), at(1_800_000_000_010_000), 42.0);
        assert!(c.has_sample() && !c.device_clock_set());
        assert!(c.show_at(SystemTime::now(), Duration::from_millis(100)).is_none());
    }

    #[test]
    fn keeps_the_fastest_sample() {
        let mut c = ClockSync::new();
        c.observe(at(1_800_000_000_000_000), at(1_800_000_000_100_000), 1_800_000_000.05);
        c.observe(at(1_800_000_001_000_000), at(1_800_000_001_010_000), 1_800_000_001.005);
        assert_eq!(c.round_trip(), Duration::from_millis(10));
    }
}
