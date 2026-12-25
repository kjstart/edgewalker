//! Find out whether pointer reports reach the device (`confirm_delivery`, on by
//! default, switched on the Pairing page).
//!
//! Windows completes a notification once it is queued, so a clogged link looks
//! fine to this app while old positions pile up below it, and the device
//! replays them seconds later. An indication on the battery level is
//! different: the device must answer it, and it travels behind the reports
//! queued before it. Its answer therefore says that those have arrived.
//!
//! While an answer is overdue no pointer report goes out; the model still
//! moves, and the latest position follows once the answer is there. A link
//! found slow then gets one report at a time, each one answered before the
//! next, until several answers in a row are in time again.

use std::time::{Duration, Instant};

/// A check follows every this many pointer reports on a link that keeps up.
const EVERY: u32 = 4;
/// An answer that takes longer means the link does not keep up.
const LATE: Duration = Duration::from_millis(150);
/// A slow link counts as good again after this many answers in time in a row.
/// One is not enough: alone on the link, a report can get through quickly.
const GOOD_AGAIN: u32 = 3;
/// A device that has never answered and takes this long does not answer at
/// all; stop asking. One that has answered before is only slow.
const GIVE_UP: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Delivery {
    /// Pointer reports since the last check went out.
    since: u32,
    asked: Option<Instant>,
    late: bool,
    /// Answers in time in a row on a slow link.
    good: u32,
    answered_once: bool,
    pub gave_up: bool,
    /// The model has moved without a report: the device shows an old position.
    pub behind: bool,
}

impl Delivery {
    pub fn report_sent(&mut self) {
        self.since += 1;
        self.behind = false;
    }

    /// Time to send a check.
    pub fn due(&self) -> bool {
        !self.gave_up && self.asked.is_none() && self.since >= if self.late { 1 } else { EVERY }
    }

    pub fn asked(&mut self, now: Instant) {
        self.asked = Some(now);
        self.since = 0;
    }

    /// The device answered: how long it took.
    pub fn answered(&mut self, now: Instant) -> Duration {
        let took = self.asked.take().map_or(Duration::ZERO, |t| now.duration_since(t));
        self.answered_once = true;
        if took >= LATE {
            self.late = true;
            self.good = 0;
        } else if self.late {
            self.good += 1;
            self.late = self.good < GOOD_AGAIN;
        }
        took
    }

    /// The check could not be sent, or ended without an answer.
    pub fn failed(&mut self) {
        self.asked = None;
    }

    /// Hold back pointer reports now.
    pub fn hold(&self, now: Instant) -> bool {
        !self.gave_up && self.asked.is_some_and(|t| self.late || now.duration_since(t) >= LATE)
    }

    /// True once, when the device has not answered for GIVE_UP.
    pub fn give_up(&mut self, now: Instant) -> bool {
        let over = !self.gave_up && !self.answered_once && self.asked.is_some_and(|t| now.duration_since(t) >= GIVE_UP);
        if over {
            self.gave_up = true;
            self.asked = None;
        }
        over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link that takes `slot` ms per packet, moved over for 10 s with a
    /// report every 33 ms: most reports waiting at once in the first and in
    /// the last 5 s, and reports sent.
    fn run(slot: u64) -> (usize, usize, usize) {
        let t0 = Instant::now();
        let mut d = Delivery::default();
        let mut queue: std::collections::VecDeque<bool> = Default::default(); // true = check
        let (mut worst, mut sent) = ([0, 0], 0);
        for ms in 0..10_000u64 {
            let now = t0 + Duration::from_millis(ms);
            if ms % slot == 0 && queue.pop_front() == Some(true) {
                d.answered(now);
            }
            if ms % 33 == 0 && !d.hold(now) {
                queue.push_back(false);
                d.report_sent();
                sent += 1;
                if d.due() {
                    queue.push_back(true);
                    d.asked(now);
                }
            }
            let w = &mut worst[usize::from(ms >= 5000)];
            *w = (*w).max(queue.iter().filter(|c| !**c).count());
        }
        (worst[0], worst[1], sent)
    }

    #[test]
    fn a_good_link_is_not_slowed() {
        assert_eq!(run(15).2, 10_000usize.div_ceil(33));
    }

    #[test]
    fn a_clogged_link_gets_no_backlog() {
        // 2 packets/s, as measured with a headset microphone in use: without
        // the check about 280 reports would wait after 10 s.
        let (start, later, sent) = run(500);
        assert!(start <= 9, "{start} reports waiting");
        assert_eq!(later, 1);
        assert!(sent >= 8, "{sent} reports sent");
    }

    #[test]
    fn recovers_and_gives_up() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut d = Delivery::default();
        d.report_sent();
        d.asked(at(0));
        assert!(!d.hold(at(100)) && d.hold(at(150)));
        d.answered(at(400));
        assert!(!d.hold(at(400)));
        d.report_sent();
        assert!(d.due()); // late: ask after every report
        d.asked(at(410));
        assert!(d.hold(at(410))); // and wait for the answer
        for n in 0..GOOD_AGAIN as u64 {
            d.answered(at(450 + n * 100));
            assert!(!d.hold(at(450 + n * 100)));
            d.report_sent();
            assert_eq!(d.due(), n + 1 < GOOD_AGAIN as u64); // then every EVERY reports
            if d.due() {
                d.asked(at(500 + n * 100));
            }
        }
        // It has answered before: slow, not silent.
        d.asked(at(1000));
        assert!(!d.give_up(at(20_000)) && d.hold(at(20_000)));

        let mut silent = Delivery::default();
        silent.report_sent();
        silent.asked(at(0));
        assert!(!silent.give_up(at(5000)) && silent.give_up(at(10_000)) && !silent.give_up(at(10_100)));
        assert!(!silent.hold(at(20_000)));
    }
}
