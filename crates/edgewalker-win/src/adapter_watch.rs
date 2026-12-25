//! Notices when Windows logs that the Bluetooth adapter did not answer a
//! command. A hung adapter often shows no other sign: devices stay
//! "connected" and notifications still complete.
//!
//! This only observes: the app then keeps the input on the PC until a device
//! shows a sign of life (`Input::AdapterSilent`), and the user has to replug the
//! adapter or restart the PC if none does (see `recovery`).

use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::System::EventLog::*;

pub fn blog(s: &str) {
    crate::logfile::write("bt", s);
}

/// A subscription to new "adapter did not answer" entries in the Windows
/// System log. Dropping it ends the subscription.
pub struct Watch(EVT_HANDLE);

impl Watch {
    /// `on_event` runs on a Windows thread. It is a plain function, so a call
    /// still running while the subscription closes has nothing to dangle.
    pub fn start(on_event: fn()) -> windows::core::Result<Watch> {
        // SAFETY: the strings are static, and the context is the function
        // pointer `callback` expects.
        let h = unsafe {
            EvtSubscribe(
                None,
                None,
                w!("System"),
                w!("*[System[Provider[@Name='BTHUSB'] and (EventID=3)]]"),
                None,
                Some(on_event as *const c_void),
                Some(callback),
                EvtSubscribeToFutureEvents.0,
            )
        }?;
        Ok(Watch(h))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the handle came from EvtSubscribe and is closed only here.
        let _ = unsafe { EvtClose(self.0) };
    }
}

/// `event` belongs to Windows and must not be closed here. The query already
/// selects the entries, so it is not read.
unsafe extern "system" fn callback(action: EVT_SUBSCRIBE_NOTIFY_ACTION, context: *const c_void, event: EVT_HANDLE) -> u32 {
    if action == EvtSubscribeActionDeliver {
        // SAFETY: `start` passed a `fn()` as the context.
        let on_event = unsafe { std::mem::transmute::<*const c_void, fn()>(context) };
        on_event();
    } else {
        // For errors the handle holds the error code.
        blog(&format!("watching the Windows event log: error {}", event.0));
    }
    0
}

/// Entries closer together than this count as one.
const MERGE: Duration = Duration::from_secs(5);
/// At most one notification in this time.
const NOTIFY_EVERY: Duration = Duration::from_secs(600);
/// How long the window shows the warning.
const SHOW_FOR: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    /// Part of the previous one.
    Same,
    /// A new one, but the user was told recently.
    Log,
    LogAndNotify,
}

/// What to do about a time-out at `now`: `last` is the last one that counted,
/// `notified` the last one the user was told about.
fn decide(now: Instant, last: Option<Instant>, notified: Option<Instant>) -> Report {
    let within = |t: Option<Instant>, d| t.is_some_and(|t| now.saturating_duration_since(t) < d);
    if within(last, MERGE) {
        Report::Same
    } else if within(notified, NOTIFY_EVERY) {
        Report::Log
    } else {
        Report::LogAndNotify
    }
}

/// The time-outs since the adapter was last plugged in.
#[derive(Debug, Default)]
pub struct Timeouts {
    last: Option<Instant>,
    notified: Option<Instant>,
}

impl Timeouts {
    pub fn add(&mut self, now: Instant) -> Report {
        let r = decide(now, self.last, self.notified);
        if r != Report::Same {
            self.last = Some(now);
        }
        if r == Report::LogAndNotify {
            self.notified = Some(now);
        }
        r
    }

    /// The adapter was replugged: start over.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Every device showed a sign of life: no warning any more. The time of
    /// the last notification stays, so a flapping adapter does not nag.
    pub fn recovered(&mut self) {
        self.last = None;
    }

    /// Show the warning in the window?
    pub fn recent(&self, now: Instant) -> bool {
        self.last.is_some_and(|t| now.saturating_duration_since(t) < SHOW_FOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_burst_counts_once() {
        let (mut t, t0) = (Timeouts::default(), Instant::now());
        assert_eq!(t.add(t0), Report::LogAndNotify);
        assert_eq!(t.add(t0), Report::Same);
        assert_eq!(t.add(t0 + MERGE - MS), Report::Same);
        assert_eq!(t.add(t0 + MERGE), Report::Log);
    }

    #[test]
    fn one_notification_per_period() {
        let (mut t, t0) = (Timeouts::default(), Instant::now());
        assert_eq!(t.add(t0), Report::LogAndNotify);
        assert_eq!(t.add(t0 + NOTIFY_EVERY / 2), Report::Log);
        assert_eq!(t.add(t0 + NOTIFY_EVERY - MS), Report::Log);
        // measured from the last notification, not from the last time-out
        assert_eq!(t.add(t0 + NOTIFY_EVERY + MERGE), Report::LogAndNotify);
        assert_eq!(t.add(t0 + NOTIFY_EVERY + MERGE * 2), Report::Log);
    }

    #[test]
    fn a_replug_starts_over() {
        let (mut t, t0) = (Timeouts::default(), Instant::now());
        t.add(t0);
        t.clear();
        assert!(!t.recent(t0));
        assert_eq!(t.add(t0 + MS), Report::LogAndNotify);
    }

    #[test]
    fn a_recovery_ends_the_warning_but_not_the_notification_pause() {
        let (mut t, t0) = (Timeouts::default(), Instant::now());
        t.add(t0);
        t.recovered();
        assert!(!t.recent(t0));
        assert_eq!(t.add(t0 + MS), Report::Log);
        assert!(t.recent(t0 + MS));
    }

    #[test]
    fn the_warning_expires_after_the_last_time_out() {
        let (mut t, t0) = (Timeouts::default(), Instant::now());
        assert!(!t.recent(t0));
        t.add(t0);
        assert!(t.recent(t0));
        let t1 = t0 + SHOW_FOR / 2;
        t.add(t1);
        assert!(t.recent(t1 + SHOW_FOR - MS));
        assert!(!t.recent(t1 + SHOW_FOR));
    }

    /// Needs the Windows event log service; no administrator rights.
    #[test]
    fn windows_accepts_the_subscription() {
        drop(Watch::start(|| {}).expect("EvtSubscribe"));
    }
}
