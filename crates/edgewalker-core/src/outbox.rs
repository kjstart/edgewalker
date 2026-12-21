//! Batches outgoing messages into frames. Mouse motion is coalesced (summed)
//! between flushes; every other message keeps its exact order and is never
//! dropped. Pending motion is always flushed *before* a following non-motion
//! message so clicks land where the pointer was.

use crate::protocol::Msg;

pub struct Outbox {
    dx: i32,
    dy: i32,
    queue: Vec<Msg>,
    max_plaintext: usize,
}

impl Outbox {
    pub fn new(max_plaintext: usize) -> Outbox {
        assert!(max_plaintext >= 16);
        Outbox { dx: 0, dy: 0, queue: Vec::new(), max_plaintext }
    }

    pub fn set_max_plaintext(&mut self, n: usize) {
        assert!(n >= 16);
        self.max_plaintext = n;
    }

    pub fn push(&mut self, m: Msg) {
        match m {
            Msg::MouseMove { dx, dy } => {
                self.dx += dx as i32;
                self.dy += dy as i32;
            }
            other => {
                self.flush_motion();
                self.queue.push(other);
            }
        }
    }

    fn flush_motion(&mut self) {
        while self.dx != 0 || self.dy != 0 {
            let c = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32);
            let (x, y) = (c(self.dx), c(self.dy));
            self.queue.push(Msg::MouseMove { dx: x as i16, dy: y as i16 });
            self.dx -= x;
            self.dy -= y;
        }
    }

    /// Non-motion messages are waiting (send now rather than at the next tick).
    pub fn has_urgent(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty() && self.dx == 0 && self.dy == 0
    }

    /// Drain everything into frame plaintexts, each <= max_plaintext bytes.
    pub fn take_frames(&mut self) -> Vec<Vec<u8>> {
        self.flush_motion();
        let mut frames = Vec::new();
        let mut cur = Vec::new();
        for m in self.queue.drain(..) {
            if !cur.is_empty() && cur.len() + m.encoded_len() > self.max_plaintext {
                frames.push(std::mem::take(&mut cur));
            }
            m.encode(&mut cur);
        }
        if !cur.is_empty() {
            frames.push(cur);
        }
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{decode_all, KeyAction};

    #[test]
    fn coalesces_motion_keeps_order() {
        let mut o = Outbox::new(64);
        o.push(Msg::MouseMove { dx: 3, dy: 1 });
        o.push(Msg::MouseMove { dx: 4, dy: -2 });
        assert!(!o.has_urgent());
        o.push(Msg::Button { button: 0, down: true });
        o.push(Msg::MouseMove { dx: 1, dy: 1 });
        o.push(Msg::Key { usage: 4, action: KeyAction::Down });
        o.push(Msg::Key { usage: 4, action: KeyAction::Up });
        assert!(o.has_urgent());
        let f = o.take_frames();
        assert_eq!(f.len(), 1);
        assert_eq!(
            decode_all(&f[0]).unwrap(),
            vec![
                Msg::MouseMove { dx: 7, dy: -1 },
                Msg::Button { button: 0, down: true },
                Msg::MouseMove { dx: 1, dy: 1 },
                Msg::Key { usage: 4, action: KeyAction::Down },
                Msg::Key { usage: 4, action: KeyAction::Up },
            ]
        );
        assert!(o.is_empty());
    }

    #[test]
    fn splits_large_motion_and_frames() {
        let mut o = Outbox::new(16);
        for _ in 0..3 {
            o.push(Msg::MouseMove { dx: 30000, dy: 0 });
        }
        for i in 0..10 {
            o.push(Msg::Key { usage: 4 + i, action: KeyAction::Down });
        }
        let frames = o.take_frames();
        let mut all = vec![];
        for f in &frames {
            assert!(f.len() <= 16);
            all.extend(decode_all(f).unwrap());
        }
        let total: i32 = all.iter().filter_map(|m| if let Msg::MouseMove { dx, .. } = m { Some(*dx as i32) } else { None }).sum();
        assert_eq!(total, 90000);
        assert_eq!(all.iter().filter(|m| matches!(m, Msg::Key { .. })).count(), 10);
    }
}
