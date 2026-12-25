//! Unless `advertise_when_connected` is set: make the advertisement
//! quiet, neither connectable nor discoverable, while every paired device is
//! connected. Pure logic; the calls are in `hogp`.
//!
//! Stopping the advertisement withdraws the service (measured), so its
//! parameters are changed instead. Windows does not document what that does to
//! connected devices: `dropped` watches for harm after each change.

use std::time::Duration;

/// All paired devices must have been connected this long before going quiet.
pub const QUIET_AFTER: Duration = Duration::from_secs(10);
/// A device lost this soon after the change was lost because of it.
pub const WATCH: Duration = Duration::from_secs(5);
/// Reports must have been failing this long: a device that disconnects can
/// fail one just before it is seen as gone.
const FAILING: Duration = Duration::from_secs(1);
/// A first report outstanding this long will not complete.
const STALLED: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy)]
pub struct Situation {
    /// The setting.
    pub when_connected: bool,
    pub pairing: bool,
    pub paired: usize,
    /// Paired devices connected and subscribed right now.
    pub online: usize,
    /// How long all paired devices have been connected.
    pub all_online_for: Duration,
    /// Going quiet did harm before: not again until the adapter is replugged.
    pub gave_up: bool,
}

/// Why the service should be advertised normally now; None = go quiet.
pub fn needed(s: &Situation) -> Option<&'static str> {
    if s.when_connected {
        Some("the setting keeps it so")
    } else if s.gave_up {
        Some("quiet does not work here")
    } else if s.pairing {
        Some("pairing mode is on")
    } else if s.paired == 0 {
        Some("no paired device")
    } else if s.online < s.paired {
        Some("a paired device went offline")
    } else if s.all_online_for < QUIET_AFTER {
        Some("all paired devices connected only just now")
    } else {
        None
    }
}

/// What was seen since the advertisement went quiet.
#[derive(Debug, Clone, Copy, Default)]
pub struct AfterQuiet {
    pub since: Duration,
    pub paired: usize,
    pub online: usize,
    /// A device that is no longer subscribed still has its Bluetooth link.
    pub linked: bool,
    /// Reports completed without error.
    pub completed: u64,
    /// How long ago the first report failed.
    pub failing_for: Option<Duration>,
    /// Age of the oldest report not completed yet.
    pub outstanding: Option<Duration>,
}

/// How the quiet advertisement broke the service, if it did.
pub fn dropped(a: &AfterQuiet) -> Option<&'static str> {
    if a.online < a.paired {
        return (a.since < WATCH).then_some(if a.linked { "subscription gone, Bluetooth link still up" } else { "device disconnected" });
    }
    if a.completed == 0 && a.failing_for.is_some_and(|t| t >= FAILING) {
        return Some("reports fail");
    }
    // The report may have been sent before the change; that says nothing.
    if a.completed == 0 && a.outstanding.is_some_and(|t| t >= STALLED && t <= a.since) {
        return Some("reports do not complete");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Situation = Situation { when_connected: false, pairing: false, paired: 2, online: 2, all_online_for: QUIET_AFTER, gave_up: false };
    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn quiet_only_when_every_paired_device_has_been_connected_for_a_while() {
        assert_eq!(needed(&QUIET), None);
        assert_eq!(needed(&Situation { paired: 1, online: 1, ..QUIET }), None);
        assert!(needed(&Situation { all_online_for: QUIET_AFTER - MS, ..QUIET }).is_some());
    }

    #[test]
    fn a_missing_device_pairing_or_no_device_ends_it_at_once() {
        assert_eq!(needed(&Situation { online: 1, ..QUIET }), Some("a paired device went offline"));
        assert_eq!(needed(&Situation { pairing: true, ..QUIET }), Some("pairing mode is on"));
        assert_eq!(needed(&Situation { paired: 0, online: 0, ..QUIET }), Some("no paired device"));
    }

    #[test]
    fn the_default_setting_and_giving_up_keep_it_normal() {
        assert!(needed(&Situation { when_connected: true, ..QUIET }).is_some());
        assert!(needed(&Situation { gave_up: true, ..QUIET }).is_some());
    }

    #[test]
    fn a_device_lost_right_after_the_change_is_blamed_on_it() {
        let a = AfterQuiet { paired: 1, online: 1, ..Default::default() };
        assert_eq!(dropped(&a), None);
        assert!(dropped(&AfterQuiet { online: 0, since: WATCH - MS, ..a }).is_some());
        assert_eq!(dropped(&AfterQuiet { online: 0, since: WATCH, ..a }), None, "an ordinary disconnect");
        assert_eq!(dropped(&AfterQuiet { paired: 0, online: 0, ..a }), None, "forgotten by the user");
    }

    #[test]
    fn reports_that_fail_from_the_start_are_blamed_on_the_change() {
        let a = AfterQuiet { paired: 1, online: 1, since: WATCH * 100, ..Default::default() };
        assert!(dropped(&AfterQuiet { failing_for: Some(FAILING), ..a }).is_some());
        assert_eq!(dropped(&AfterQuiet { failing_for: Some(FAILING - MS), ..a }), None);
        assert_eq!(dropped(&AfterQuiet { failing_for: Some(FAILING), completed: 1, ..a }), None);
        assert!(dropped(&AfterQuiet { outstanding: Some(STALLED), ..a }).is_some());
        assert_eq!(dropped(&AfterQuiet { outstanding: Some(STALLED), completed: 1, ..a }), None);
        assert_eq!(dropped(&AfterQuiet { outstanding: Some(STALLED), since: MS, ..a }), None, "sent before the change");
    }
}
