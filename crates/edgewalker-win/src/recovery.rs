//! When to take the HID service down and publish it again (pure logic, no
//! Bluetooth calls; the calls are in `hogp`). An unplugged adapter takes the
//! service with it, and it does not come back when the adapter does.
//!
//! This only observes. Nothing here or in `hogp` resets the radio or the
//! adapter: that left Windows' Bluetooth unusable (see TROUBLESHOOTING.md).

use std::time::Duration;

/// What Windows answers when asked for the Bluetooth adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Adapter {
    /// Its device id.
    Present(String),
    /// Windows says there is none.
    Missing,
    /// No answer, or an error (a hung adapter can do that).
    Unknown,
}

/// The state of the published service.
#[derive(Debug, Clone, Copy, Default)]
pub struct Observed {
    /// "No adapter" answers in a row, up to now.
    pub missing: u32,
    /// Another adapter than the one the service was published on.
    pub other_adapter: bool,
    /// How long the service has not been advertised, or Windows has not
    /// answered about the adapter.
    pub doubtful_for: Option<Duration>,
    /// A paired device is connected.
    pub device_online: bool,
    /// Waiting for a new device: it may be connecting right now.
    pub pairing: bool,
    /// How long ago the advertisement, quiet on purpose, was asked to go back
    /// to normal, if it is not known to be yet.
    pub restoring_for: Option<Duration>,
}

/// "No adapter" answers needed while a device is connected; one is enough
/// otherwise, so that a quick replug is not missed.
const MISSING_WITH_DEVICE: u32 = 2;
const DOUBT_HOLD: Duration = Duration::from_secs(5);
const DOUBT_HOLD_PAIRING: Duration = Duration::from_secs(30);

/// Why the service must be published again, if it must.
///
/// Advertising that stopped is no reason while a device is connected: the link
/// may work, and publishing again would cut it.
pub fn service_lost(o: &Observed) -> Option<&'static str> {
    if o.missing >= if o.device_online { MISSING_WITH_DEVICE } else { 1 } {
        return Some("the Bluetooth adapter is gone");
    }
    if o.other_adapter {
        return Some("Windows uses another Bluetooth adapter now");
    }
    let hold = if o.pairing { DOUBT_HOLD_PAIRING } else { DOUBT_HOLD };
    // Also while a device is connected: another one cannot come back.
    if o.restoring_for.is_some_and(|t| t >= hold) {
        return Some("advertising did not go back to normal");
    }
    if !o.device_online && o.doubtful_for.is_some_and(|t| t >= hold) {
        return Some("it is not advertised any more");
    }
    None
}

/// How often to look for an adapter while there is none.
const NO_ADAPTER_DELAY: Duration = Duration::from_secs(2);
const MAX_DELAY: Duration = Duration::from_secs(10);
/// A service advertised this long was a success: the next loss starts over.
const STABLE: Duration = Duration::from_secs(30);

/// Time between attempts to publish: 1, 2, 4, 8, then 10 s.
#[derive(Debug, Default)]
pub struct Backoff {
    failures: u32,
}

impl Backoff {
    /// Publishing failed, or the service was lost early.
    pub fn failed(&mut self) -> Duration {
        let d = Duration::from_secs(1 << self.failures.min(4)).min(MAX_DELAY);
        self.failures = self.failures.saturating_add(1);
        d
    }

    /// There is no adapter. One that appears later gets fresh attempts.
    pub fn no_adapter(&mut self) -> Duration {
        self.failures = 0;
        NO_ADAPTER_DELAY
    }

    /// The service was lost after being advertised for `advertised`.
    pub fn lost(&mut self, advertised: Duration) -> Duration {
        if advertised >= STABLE {
            self.failures = 0;
        }
        self.failed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Option<Duration> = Some(Duration::from_secs(3600));

    #[test]
    fn a_healthy_service_stays() {
        assert_eq!(service_lost(&Observed::default()), None);
        assert_eq!(service_lost(&Observed { device_online: true, ..Default::default() }), None);
    }

    #[test]
    fn a_missing_adapter_loses_the_service() {
        assert!(service_lost(&Observed { missing: 1, ..Default::default() }).is_some());
        assert!(service_lost(&Observed { missing: 1, pairing: true, ..Default::default() }).is_some());
    }

    #[test]
    fn one_missing_answer_does_not_cut_a_connected_device() {
        assert_eq!(service_lost(&Observed { missing: 1, device_online: true, ..Default::default() }), None);
        assert!(service_lost(&Observed { missing: 2, device_online: true, ..Default::default() }).is_some());
    }

    #[test]
    fn another_adapter_loses_the_service() {
        assert!(service_lost(&Observed { other_adapter: true, device_online: true, ..Default::default() }).is_some());
    }

    #[test]
    fn stopped_advertising_counts_only_when_it_lasts_and_no_device_is_connected() {
        let ms = Duration::from_millis;
        assert_eq!(service_lost(&Observed { doubtful_for: Some(DOUBT_HOLD - ms(1)), ..Default::default() }), None);
        assert!(service_lost(&Observed { doubtful_for: Some(DOUBT_HOLD), ..Default::default() }).is_some());
        assert_eq!(service_lost(&Observed { doubtful_for: LONG, device_online: true, ..Default::default() }), None);
    }

    #[test]
    fn pairing_gets_more_time() {
        assert_eq!(service_lost(&Observed { doubtful_for: Some(DOUBT_HOLD), pairing: true, ..Default::default() }), None);
        assert!(service_lost(&Observed { doubtful_for: Some(DOUBT_HOLD_PAIRING), pairing: true, ..Default::default() }).is_some());
    }

    #[test]
    fn advertising_that_does_not_go_back_to_normal_loses_the_service() {
        let o = Observed { restoring_for: Some(DOUBT_HOLD), device_online: true, ..Default::default() };
        assert!(service_lost(&o).is_some());
        assert_eq!(service_lost(&Observed { restoring_for: Some(DOUBT_HOLD - Duration::from_millis(1)), ..o }), None);
        assert_eq!(service_lost(&Observed { pairing: true, ..o }), None);
    }

    fn secs(b: &mut Backoff, n: usize) -> Vec<u64> {
        (0..n).map(|_| b.failed().as_secs()).collect()
    }

    #[test]
    fn attempts_back_off_to_ten_seconds() {
        let mut b = Backoff::default();
        assert_eq!(secs(&mut b, 7), [1, 2, 4, 8, 10, 10, 10]);
        b.failures = u32::MAX;
        assert_eq!(b.failed(), MAX_DELAY);
    }

    #[test]
    fn an_adapter_that_appears_gets_fresh_attempts() {
        let mut b = Backoff::default();
        secs(&mut b, 5);
        assert_eq!(b.no_adapter(), NO_ADAPTER_DELAY);
        assert_eq!(secs(&mut b, 2), [1, 2]);
    }

    #[test]
    fn a_service_lost_early_keeps_backing_off() {
        let mut b = Backoff::default();
        assert_eq!(b.lost(Duration::ZERO).as_secs(), 1);
        assert_eq!(b.lost(Duration::from_secs(5)).as_secs(), 2);
        assert_eq!(b.lost(STABLE).as_secs(), 1, "worked for a while: start over");
    }
}
