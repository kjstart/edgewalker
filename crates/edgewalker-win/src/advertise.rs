//! When to advertise, to spare the adapter: not while every paired device is
//! connected, and for a missing one only for `RECONNECT_TIME` (`Reconnect`).
//! Otherwise the advertisement is quiet, neither connectable nor discoverable.
//! `advertise_when_connected` switches all this off. Pure logic; the calls are
//! in `hogp`.
//!
//! Stopping the advertisement withdraws the service (measured), so its
//! parameters are changed instead. Windows does not document what that does to
//! connected devices: `dropped` watches for harm after each change.

use std::time::{Duration, Instant};

use edgewalker_core::config::OfflineAdvertising;

/// All paired devices must have been connected this long before going quiet.
pub const QUIET_AFTER: Duration = Duration::from_secs(10);
/// How long to advertise for a paired device that is offline, at most: it ends
/// early once all are connected.
pub const RECONNECT_TIME: Duration = Duration::from_secs(120);
/// The same after the pointer touched the edge where an offline device is.
pub const EDGE_TIME: Duration = Duration::from_secs(30);
/// `Smart`: a device that drops is advertised for only if one was used this
/// recently. An idle one may have gone to sleep, and to a sleeping device the
/// advertisement of its keyboard means that a key was pressed: it wakes up.
pub const IN_USE_TIME: Duration = Duration::from_secs(60);
/// The service lost this soon after an idle device dropped: the adapter took
/// both, the device did not go to sleep.
const LOST_WITH_SERVICE: Duration = Duration::from_secs(15);
/// Most time counted between two passes: a PC that sleeps does not advertise.
const LONGEST_PASS: Duration = Duration::from_secs(1);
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
    /// Advertising for the missing ones (`Reconnect::is_open`).
    pub reconnecting: bool,
    /// How long all paired devices have been connected.
    pub all_online_for: Duration,
    /// Going quiet did harm before: not again until the adapter is replugged.
    pub gave_up: bool,
    /// A headset microphone is in use (`headset`): no device is waited for.
    pub headset: bool,
}

/// Why the service should be advertised normally now; None = go quiet.
pub fn needed(s: &Situation) -> Option<&'static str> {
    if s.when_connected {
        Some("the setting keeps it so")
    } else if s.gave_up {
        Some("quiet does not work here")
    } else if s.pairing {
        Some("pairing mode is on")
    } else if s.headset {
        None
    } else if s.paired == 0 {
        Some("no paired device")
    } else if s.online < s.paired {
        s.reconnecting.then_some("a paired device is offline")
    } else if s.all_online_for < QUIET_AFTER {
        Some("all paired devices connected only just now")
    } else {
        None
    }
}

/// The reconnect advertisement began (or its time starts over) / ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Start(&'static str),
    Stop(&'static str),
    /// An idle device went offline; not advertised for (`IN_USE_TIME`).
    IdleDrop,
}

/// A wish to advertise for offline devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// For `RECONNECT_TIME`, and why.
    Again(&'static str),
    /// The pointer touched the edge where this device is.
    Edge(String),
}

/// Limits the time spent advertising for paired devices that are offline.
/// Kept for the whole run: publishing the service again does not reopen it.
#[derive(Debug, Default)]
pub struct Reconnect {
    open: bool,
    used: Duration,
    /// How long it lasts this time.
    limit: Duration,
    /// The last pass; None before the first one of a published service.
    last: Option<Instant>,
    /// Paired and connected devices at the last pass; None before the first.
    seen: Option<(Vec<String>, Vec<String>)>,
    /// The setting at the last pass.
    mode: OfflineAdvertising,
    /// When an idle device dropped last, and that it was the service's fault.
    idle_drop: Option<Instant>,
    service_took_it: bool,
}

impl Reconnect {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// How long it lasts; None: until every paired device is connected.
    pub fn limit(&self) -> Option<Duration> {
        (self.mode != OfflineAdvertising::Always).then_some(self.limit)
    }

    /// Time left while it is open with a limit.
    pub fn left(&self) -> Option<Duration> {
        (self.open && self.mode != OfflineAdvertising::Always).then(|| self.limit.saturating_sub(self.used))
    }

    /// The service was published (again): time without it does not count.
    pub fn published(&mut self) {
        self.used = Duration::ZERO;
        if let (Some(last), Some(drop)) = (self.last.take(), self.idle_drop.take()) {
            self.service_took_it = last.saturating_duration_since(drop) < LOST_WITH_SERVICE;
        }
    }

    /// One pass. `in_use`: a device was used within `IN_USE_TIME`.
    pub fn step(&mut self, now: Instant, paired: &[String], online: &[String], mode: OfflineAdvertising, in_use: bool, ask: Option<&Ask>) -> Option<Change> {
        let republished = self.last.is_none();
        self.used += self.last.replace(now).map_or(Duration::ZERO, |t| now.saturating_duration_since(t).min(LONGEST_PASS));
        let was = std::mem::replace(&mut self.mode, mode);
        let always = mode == OfflineAdvertising::Always;
        let (mut started, mut dropped, mut added) = (true, false, false);
        if let Some((p, o)) = &self.seen {
            started = false;
            dropped = o.iter().any(|d| paired.contains(d) && !online.contains(d));
            added = paired.iter().any(|d| !p.contains(d));
        }
        if started || self.seen.as_ref().is_some_and(|(p, o)| p != paired || o != online) {
            self.seen = Some((paired.to_vec(), online.to_vec()));
        }
        let idle = dropped && mode == OfflineAdvertising::Smart && !in_use && !republished;
        if idle {
            self.idle_drop = Some(now);
        }
        let service_took_it = std::mem::take(&mut self.service_took_it);
        if paired.iter().all(|d| online.contains(d)) {
            return std::mem::take(&mut self.open).then_some(Change::Stop("no paired device is offline"));
        }
        let why = if let Some(Ask::Again(why)) = ask {
            Some(*why)
        } else if started {
            Some("the app started")
        } else if dropped && !idle {
            Some("a paired device went offline")
        } else if service_took_it {
            Some("the Bluetooth service was lost and is back")
        } else if added {
            // The others were switched off to pair it, and come back now.
            Some("a device was paired")
        } else if always != (was == OfflineAdvertising::Always) {
            Some("the setting was changed")
        } else {
            None
        };
        if let Some(why) = why {
            return Some(self.start(why, RECONNECT_TIME));
        }
        // A touch does not prolong it.
        if let Some(Ask::Edge(id)) = ask.filter(|_| mode == OfflineAdvertising::Smart && !self.open) {
            if paired.contains(id) && !online.contains(id) {
                return Some(self.start("the pointer touched the edge of an offline device", EDGE_TIME));
            }
        }
        if self.open && !always && self.used >= self.limit {
            self.open = false;
            return Some(Change::Stop("time limit"));
        }
        (idle && !self.open).then_some(Change::IdleDrop)
    }

    fn start(&mut self, why: &'static str, limit: Duration) -> Change {
        self.open = true;
        self.used = Duration::ZERO;
        self.limit = limit;
        Change::Start(why)
    }
}

/// What was seen since the advertisement went quiet.
#[derive(Debug, Clone, Copy, Default)]
pub struct AfterQuiet {
    pub since: Duration,
    /// Paired devices that were connected when it went quiet.
    pub before: usize,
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
    if a.online < a.before {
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

    const QUIET: Situation = Situation { when_connected: false, pairing: false, paired: 2, online: 2, reconnecting: true, all_online_for: QUIET_AFTER, gave_up: false, headset: false };
    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn quiet_only_when_every_paired_device_has_been_connected_for_a_while() {
        assert_eq!(needed(&QUIET), None);
        assert_eq!(needed(&Situation { paired: 1, online: 1, ..QUIET }), None);
        assert!(needed(&Situation { all_online_for: QUIET_AFTER - MS, ..QUIET }).is_some());
    }

    #[test]
    fn a_headset_microphone_keeps_it_quiet_for_offline_devices_too() {
        let held = Situation { headset: true, ..QUIET };
        assert_eq!(needed(&Situation { online: 1, ..held }), None);
        assert_eq!(needed(&Situation { all_online_for: Duration::ZERO, ..held }), None);
        // Pairing is the user's own wish, and `gave_up` says quiet breaks things.
        assert_eq!(needed(&Situation { pairing: true, ..held }), Some("pairing mode is on"));
        assert!(needed(&Situation { gave_up: true, ..held }).is_some());
    }

    #[test]
    fn a_missing_device_pairing_or_no_device_ends_it_at_once() {
        assert_eq!(needed(&Situation { online: 1, ..QUIET }), Some("a paired device is offline"));
        assert_eq!(needed(&Situation { online: 1, reconnecting: false, ..QUIET }), None);
        assert_eq!(needed(&Situation { online: 1, reconnecting: false, pairing: true, ..QUIET }), Some("pairing mode is on"));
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
        let a = AfterQuiet { before: 1, online: 1, ..Default::default() };
        assert_eq!(dropped(&a), None);
        assert!(dropped(&AfterQuiet { online: 0, since: WATCH - MS, ..a }).is_some());
        assert_eq!(dropped(&AfterQuiet { online: 0, since: WATCH, ..a }), None, "an ordinary disconnect");
        assert_eq!(dropped(&AfterQuiet { before: 0, online: 0, ..a }), None, "offline before, or forgotten by the user");
    }

    #[test]
    fn reports_that_fail_from_the_start_are_blamed_on_the_change() {
        let a = AfterQuiet { before: 1, online: 1, since: WATCH * 100, ..Default::default() };
        assert!(dropped(&AfterQuiet { failing_for: Some(FAILING), ..a }).is_some());
        assert_eq!(dropped(&AfterQuiet { failing_for: Some(FAILING - MS), ..a }), None);
        assert_eq!(dropped(&AfterQuiet { failing_for: Some(FAILING), completed: 1, ..a }), None);
        assert!(dropped(&AfterQuiet { outstanding: Some(STALLED), ..a }).is_some());
        assert_eq!(dropped(&AfterQuiet { outstanding: Some(STALLED), completed: 1, ..a }), None);
        assert_eq!(dropped(&AfterQuiet { outstanding: Some(STALLED), since: MS, ..a }), None, "sent before the change");
    }

    use OfflineAdvertising::*;

    fn ids(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    /// A pass every half second.
    struct Run {
        r: Reconnect,
        now: Instant,
    }

    impl Run {
        fn new() -> Run {
            Run { r: Reconnect::default(), now: Instant::now() }
        }

        fn step(&mut self, paired: &str, online: &str, mode: OfflineAdvertising, ask: Option<Ask>) -> Option<Change> {
            self.pass(paired, online, mode, true, ask)
        }

        fn pass(&mut self, paired: &str, online: &str, mode: OfflineAdvertising, in_use: bool, ask: Option<Ask>) -> Option<Change> {
            self.now += Duration::from_millis(500);
            self.r.step(self.now, &ids(paired), &ids(online), mode, in_use, ask.as_ref())
        }

        /// Nothing happens for `secs`: the first change, and after how long.
        fn wait(&mut self, paired: &str, online: &str, mode: OfflineAdvertising, secs: u64) -> Option<(Change, u64)> {
            (1..=secs * 2).find_map(|i| self.step(paired, online, mode, None).map(|c| (c, i / 2)))
        }
    }

    const LIMIT: u64 = RECONNECT_TIME.as_secs();
    const OVER: Option<Change> = Some(Change::Stop("time limit"));

    #[test]
    fn advertising_for_a_missing_device_ends() {
        let mut t = Run::new();
        assert_eq!(t.step("a b", "", Timed, None), Some(Change::Start("the app started")));
        assert_eq!(t.wait("a b", "", Timed, 1000), Some((OVER.unwrap(), LIMIT)));
        assert!(!t.r.is_open());
        assert_eq!(t.wait("a b", "", Timed, 1000), None, "stays stopped");
        // a click
        assert_eq!(t.step("a b", "", Timed, Some(Ask::Again("click"))), Some(Change::Start("click")));
        assert_eq!(t.wait("a b", "", Timed, 1000), Some((OVER.unwrap(), LIMIT)));
    }

    #[test]
    fn a_device_that_drops_starts_it_again() {
        let mut t = Run::new();
        t.step("a b", "", Timed, None);
        assert_eq!(t.step("a b", "a", Timed, None), None, "b is still missing");
        assert_eq!(t.wait("a b", "a", Timed, 1000).map(|c| c.0), OVER);
        assert_eq!(t.step("a b", "", Timed, None), Some(Change::Start("a paired device went offline")));
        assert_eq!(t.step("a b", "a b", Timed, None), Some(Change::Stop("no paired device is offline")));
        assert_eq!(t.wait("a b", "a b", Timed, 1000), None);
        assert_eq!(t.step("a b", "a b", Timed, Some(Ask::Again("click"))), None, "nothing to wait for");
        assert_eq!(t.step("a b", "b", Timed, None), Some(Change::Start("a paired device went offline")));
    }

    #[test]
    fn forgetting_does_not_start_it_and_pairing_does() {
        let mut t = Run::new();
        t.step("a b", "b", Timed, None);
        assert_eq!(t.wait("a b", "b", Timed, 1000).map(|c| c.0), OVER);
        assert_eq!(t.step("a", "", Timed, None), None, "b forgotten");
        assert_eq!(t.step("a c", "c", Timed, None), Some(Change::Start("a device was paired")));
        assert_eq!(t.step("", "", Timed, None), Some(Change::Stop("no paired device is offline")));
    }

    #[test]
    fn the_setting_lifts_the_limit() {
        let mut t = Run::new();
        t.step("a", "", Always, None);
        assert_eq!(t.wait("a", "", Always, 1000), None);
        assert!(t.r.is_open());
        assert_eq!(t.step("a", "", Timed, None), Some(Change::Start("the setting was changed")));
        assert_eq!(t.wait("a", "", Timed, 1000), Some((OVER.unwrap(), LIMIT)));
        assert_eq!(t.step("a", "", Always, None), Some(Change::Start("the setting was changed")));
    }

    #[test]
    fn publishing_again_keeps_it_stopped_or_starts_its_time_over() {
        let mut t = Run::new();
        t.step("a", "", Timed, None);
        assert_eq!(t.wait("a", "", Timed, LIMIT - 1), None);
        t.r.published();
        assert_eq!(t.wait("a", "", Timed, 1000), Some((OVER.unwrap(), LIMIT)));
        t.r.published();
        assert_eq!(t.wait("a", "", Timed, 1000), None);
        assert!(!t.r.is_open());
    }

    #[test]
    fn sleep_does_not_count() {
        let mut t = Run::new();
        t.step("a", "", Timed, None);
        t.now += Duration::from_secs(8 * 3600);
        assert_eq!(t.wait("a", "", Timed, LIMIT - 2), None);
        assert_eq!(t.wait("a", "", Timed, 10).map(|c| c.0), OVER);
    }

    #[test]
    fn touching_the_edge_starts_a_short_one() {
        const SHORT: u64 = EDGE_TIME.as_secs();
        let touch = |d: &str| Some(Ask::Edge(d.into()));
        let started = Some(Change::Start("the pointer touched the edge of an offline device"));
        let mut t = Run::new();
        t.step("a b", "b", Smart, None);
        assert_eq!(t.step("a b", "b", Smart, touch("a")), None, "runs already");
        assert_eq!(t.wait("a b", "b", Smart, 1000).map(|c| c.0), OVER);
        assert_eq!(t.step("a b", "b", Smart, touch("b")), None, "connected");
        assert_eq!(t.step("a b", "b", Smart, touch("c")), None, "not paired");
        assert_eq!(t.step("a b", "b", Smart, touch("a")), started);
        assert_eq!(t.r.limit(), Some(EDGE_TIME));
        // touching again changes nothing
        assert_eq!(t.wait("a b", "b", Smart, SHORT - 2), None);
        assert_eq!(t.step("a b", "b", Smart, touch("a")), None);
        assert_eq!(t.wait("a b", "b", Smart, 1000), Some((OVER.unwrap(), 1)));
        // afterwards it does
        assert_eq!(t.step("a b", "b", Smart, touch("a")), started);
        // a click or another device going offline gives the full time
        assert_eq!(t.step("a b", "", Smart, None), Some(Change::Start("a paired device went offline")));
        assert_eq!(t.wait("a b", "", Smart, 1000), Some((OVER.unwrap(), LIMIT)));
    }

    const DROP: Option<Change> = Some(Change::Start("a paired device went offline"));

    /// Every device connected, the advertisement closed.
    fn all_online(paired: &str, mode: OfflineAdvertising) -> Run {
        let mut t = Run::new();
        t.step(paired, "", mode, None);
        assert_eq!(t.step(paired, paired, mode, None), Some(Change::Stop("no paired device is offline")));
        t
    }

    #[test]
    fn an_idle_device_that_drops_is_left_alone_in_smart_mode() {
        let mut t = all_online("a b", Smart);
        assert_eq!(t.pass("a b", "b", Smart, false, None), Some(Change::IdleDrop));
        assert_eq!(t.pass("a b", "b", Smart, false, None), None, "said once");
        assert_eq!(t.pass("a b", "b", Smart, true, None), None, "use of another device later starts nothing");
        assert_eq!(t.wait("a b", "b", Smart, 1000), None);
        assert!(!t.r.is_open());
        // the edge and a click still do
        assert!(matches!(t.pass("a b", "b", Smart, false, Some(Ask::Edge("a".into()))), Some(Change::Start(_))));
        assert_eq!(t.r.limit(), Some(EDGE_TIME));
        assert_eq!(t.wait("a b", "b", Smart, 1000), Some((OVER.unwrap(), EDGE_TIME.as_secs())));
        assert_eq!(t.pass("a b", "b", Smart, false, Some(Ask::Again("click"))), Some(Change::Start("click")));
        assert_eq!(t.r.limit(), Some(RECONNECT_TIME));
    }

    #[test]
    fn a_device_that_drops_in_use_or_in_another_mode_is_advertised_for() {
        assert_eq!(all_online("a", Smart).pass("a", "", Smart, true, None), DROP);
        assert_eq!(all_online("a", Timed).pass("a", "", Timed, false, None), DROP);
        assert_eq!(all_online("a", Always).pass("a", "", Always, false, None), DROP);
    }

    #[test]
    fn an_idle_drop_does_not_touch_a_running_advertisement() {
        let mut t = Run::new();
        t.step("a b", "b", Smart, None);
        assert_eq!(t.wait("a b", "b", Smart, LIMIT - 10), None);
        assert_eq!(t.pass("a b", "", Smart, false, None), None);
        assert!(t.r.is_open());
        assert_eq!(t.wait("a b", "", Smart, 1000), Some((OVER.unwrap(), 9)), "not prolonged");
    }

    #[test]
    fn a_drop_together_with_the_service_is_not_an_idle_one() {
        const BACK: Option<Change> = Some(Change::Start("the Bluetooth service was lost and is back"));
        // seen before the service was found lost
        let mut t = all_online("a", Smart);
        assert_eq!(t.pass("a", "", Smart, false, None), Some(Change::IdleDrop));
        assert_eq!(t.wait("a", "", Smart, 5), None);
        t.r.published();
        assert_eq!(t.pass("a", "", Smart, false, None), BACK);
        // seen only after the service is back
        let mut t = all_online("a", Smart);
        t.r.published();
        assert_eq!(t.pass("a", "", Smart, false, None), DROP);
        // a device long asleep is not woken by it
        let mut t = all_online("a", Smart);
        t.pass("a", "", Smart, false, None);
        assert_eq!(t.wait("a", "", Smart, 100), None);
        t.r.published();
        assert_eq!(t.wait("a", "", Smart, 1000), None);
    }

    #[test]
    fn only_the_smart_mode_listens_to_the_edge() {
        let mut t = Run::new();
        t.step("a", "", Timed, None);
        assert_eq!(t.wait("a", "", Timed, 1000).map(|c| c.0), OVER);
        assert_eq!(t.step("a", "", Timed, Some(Ask::Edge("a".into()))), None);
        assert_eq!(t.step("a", "", Smart, None), None, "the choice alone starts nothing");
        assert!(t.step("a", "", Smart, Some(Ask::Edge("a".into()))).is_some());
        assert!(t.step("a", "", Always, None).is_some());
        assert_eq!(t.r.limit(), None);
        assert_eq!(t.wait("a", "", Always, 1000), None);
    }
}
