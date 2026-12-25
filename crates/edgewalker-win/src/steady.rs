//! A link that drops again and again (seen while a headset microphone is in
//! use on the same adapter). A report sent to a link that is down fails, and
//! Windows then connects to the device by itself: more duplicate links and
//! disconnects for an adapter that is already struggling (measured: 9 failed
//! reports, 9 connection attempts by the PC; none when nothing was sent).
//! Such a device counts as offline until its link has held for a while, so
//! the input stays on this PC and nothing is sent.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// This many drops within `WITHIN`: the link is not steady.
const DROPS: usize = 2;
const WITHIN: Duration = Duration::from_secs(10);
/// Steady again after this long without a drop. The usual debounce follows.
const HELD_FOR: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub struct Steady {
    up: bool,
    /// When the link last came up or went down.
    changed: Option<Instant>,
    drops: VecDeque<Instant>,
    /// Not steady since then, with this many drops so far.
    unsteady: Option<(Instant, usize)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    None,
    Unsteady,
    /// Steady again: after how long and how many drops.
    Steady(Duration, usize),
}

impl Steady {
    /// The link as seen now, not debounced.
    pub fn saw(&mut self, up: bool, now: Instant) -> Change {
        if up != self.up {
            self.up = up;
            self.changed = Some(now);
            if !up {
                self.drops.push_back(now);
                if let Some((_, n)) = &mut self.unsteady {
                    *n += 1;
                }
            }
        }
        while self.drops.front().is_some_and(|t| now.duration_since(*t) > WITHIN) {
            self.drops.pop_front();
        }
        match self.unsteady {
            None if self.drops.len() >= DROPS => {
                self.unsteady = Some((self.drops[0], self.drops.len()));
                Change::Unsteady
            }
            Some((since, n)) if self.steady_at().is_some_and(|t| now >= t) => {
                self.unsteady = None;
                self.drops.clear();
                Change::Steady(now.duration_since(since), n)
            }
            _ => Change::None,
        }
    }

    pub fn unsteady(&self) -> bool {
        self.unsteady.is_some()
    }

    /// When to look again: the link is up and may be steady then.
    pub fn steady_at(&self) -> Option<Instant> {
        self.changed.filter(|_| self.up && self.unsteady.is_some()).map(|t| t + HELD_FOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_drop_is_ordinary() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut s = Steady::default();
        for (ms, up) in [(0, true), (5000, false), (5500, true), (16_000, false), (16_500, true)] {
            assert_eq!(s.saw(up, at(ms)), Change::None);
            assert!(!s.unsteady());
        }
    }

    #[test]
    fn a_link_that_keeps_dropping_is_left_alone_until_it_holds() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut s = Steady::default();
        s.saw(true, at(0));
        // As measured: up for 1 s, down for 400 ms, for as long as the
        // microphone is in use.
        for n in 0..20u64 {
            let c = s.saw(false, at(1000 + n * 1400));
            assert_eq!(c, if n == 1 { Change::Unsteady } else { Change::None });
            assert_eq!(s.saw(true, at(1400 + n * 1400)), Change::None);
            assert_eq!(s.unsteady(), n >= 1);
        }
        let up = 1400 + 19 * 1400;
        assert_eq!(s.steady_at(), Some(at(up + 2000)));
        assert_eq!(s.saw(true, at(up + 1999)), Change::None);
        assert_eq!(s.saw(true, at(up + 2000)), Change::Steady(Duration::from_millis(up + 1000), 20));
        assert!(!s.unsteady() && s.steady_at().is_none());
        assert_eq!(s.saw(false, at(up + 3000)), Change::None);
    }

    #[test]
    fn a_device_that_stays_away_is_not_steady() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut s = Steady::default();
        for (ms, up) in [(0, true), (1000, false), (1500, true), (2000, false)] {
            s.saw(up, at(ms));
        }
        assert!(s.unsteady());
        assert_eq!(s.saw(false, at(60_000)), Change::None);
        assert!(s.unsteady() && s.steady_at().is_none());
    }
}
