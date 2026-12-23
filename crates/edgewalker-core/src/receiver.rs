//! Receiver-side logic: turns controller messages into injection commands,
//! tracks the real pointer position on the receiver's own screen, and reports
//! when the pointer leaves through the return edge.
//!
//! Safety rules: nothing is injected unless the user enabled receiving
//! ("accepting") and the controller entered; every held key/button is
//! tracked so it can be released on Leave, link loss, a frame gap or a
//! heartbeat timeout.

use std::collections::BTreeSet;

use crate::keymap::usage;
use crate::protocol::{Edge, KeyAction, Msg, MAX_BUTTON};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    /// Receiver points per controller pixel of motion.
    pub scale: f64,
    pub double_click_ms: u64,
    pub double_click_dist: f64,
    /// Release everything if no frame arrives for this long while
    /// something is held (controller sends heartbeats far more often).
    pub watchdog_ms: u64,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        ReceiverConfig { scale: 1.0, double_click_ms: 500, double_click_dist: 4.0, watchdog_ms: 1000 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Inject {
    /// Move pointer to absolute (x, y). `drag` = lowest held button, if any.
    MoveTo { x: f64, y: f64, drag: Option<u8> },
    Button { button: u8, down: bool, x: f64, y: f64, clicks: u8 },
    /// Windows wheel units (120 per notch).
    Wheel { dx: i16, dy: i16 },
    /// `mods` = bitmask of held modifier usages after this event
    /// (bit i = usage 0xE0 + i).
    Key { usage: u8, down: bool, repeat: bool, mods: u8 },
}

#[derive(Debug, Default, PartialEq)]
pub struct Output {
    pub inject: Vec<Inject>,
    pub reply: Vec<Msg>,
}

pub struct Receiver {
    cfg: ReceiverConfig,
    bounds: Bounds,
    accepting: bool,
    active: bool,
    edge: Edge,
    pos: (f64, f64),
    keys: BTreeSet<u8>,
    buttons: u8, // bitmask
    last_click: Option<(u8, u64, f64, f64, u8)>,
    click_count: [u8; (MAX_BUTTON + 1) as usize],
    last_rx_ms: u64,
    /// Where the pointer may leave: (edge, from, to) as fractions of that
    /// edge. None = only through the edge it entered by (single screen).
    exits: Option<Vec<(Edge, f64, f64)>>,
}

impl Receiver {
    /// Set where the pointer may leave this screen (see `layout::exits`).
    pub fn set_exits(&mut self, exits: Option<Vec<(Edge, f64, f64)>>) {
        self.exits = exits;
    }

    /// Change the pointer scale (device points per controller pixel) live.
    pub fn set_scale(&mut self, scale: f64) {
        self.cfg.scale = scale;
    }

    pub fn new(cfg: ReceiverConfig, bounds: Bounds) -> Receiver {
        Receiver {
            cfg,
            bounds,
            accepting: false,
            active: false,
            edge: Edge::Left,
            pos: (bounds.x + bounds.w / 2.0, bounds.y + bounds.h / 2.0),
            keys: BTreeSet::new(),
            buttons: 0,
            last_click: None,
            click_count: [1; (MAX_BUTTON + 1) as usize],
            last_rx_ms: 0,
            exits: None,
        }
    }

    pub fn accepting(&self) -> bool {
        self.accepting
    }
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn holding(&self) -> bool {
        !self.keys.is_empty() || self.buttons != 0
    }
    pub fn set_bounds(&mut self, b: Bounds) {
        self.bounds = b;
    }

    pub fn status_msg(&self) -> Msg {
        Msg::Status { accepting: self.accepting, width: self.bounds.w as u16, height: self.bounds.h as u16 }
    }

    pub fn set_accepting(&mut self, on: bool) -> Output {
        let mut o = Output::default();
        if !on {
            self.release_all(&mut o);
            self.active = false;
        }
        self.accepting = on;
        o.reply.push(self.status_msg());
        o
    }

    fn mods_mask(&self) -> u8 {
        self.keys.iter().filter(|u| usage::is_modifier(**u)).fold(0, |m, u| m | 1 << (u - 0xE0))
    }

    fn release_all(&mut self, o: &mut Output) {
        // Non-modifiers first, then modifiers, so no stray chord fires.
        let held: Vec<u8> = self.keys.iter().copied().collect();
        for u in held.iter().filter(|u| !usage::is_modifier(**u)).chain(held.iter().filter(|u| usage::is_modifier(**u))) {
            self.keys.remove(u);
            o.inject.push(Inject::Key { usage: *u, down: false, repeat: false, mods: self.mods_mask() });
        }
        for b in 0..=MAX_BUTTON {
            if self.buttons & (1 << b) != 0 {
                self.buttons &= !(1 << b);
                o.inject.push(Inject::Button { button: b, down: false, x: self.pos.0, y: self.pos.1, clicks: self.click_count[b as usize] });
            }
        }
    }

    /// Link lost or a frame was lost: release everything held.
    pub fn on_link_down(&mut self) -> Output {
        let mut o = Output::default();
        self.release_all(&mut o);
        self.active = false;
        o
    }

    pub fn on_frames_lost(&mut self) -> Output {
        let mut o = Output::default();
        self.release_all(&mut o);
        o
    }

    pub fn tick(&mut self, now_ms: u64) -> Output {
        let mut o = Output::default();
        if self.holding() && now_ms.saturating_sub(self.last_rx_ms) > self.cfg.watchdog_ms {
            self.release_all(&mut o);
        }
        o
    }

    fn lowest_button(&self) -> Option<u8> {
        (0..=MAX_BUTTON).find(|b| self.buttons & (1 << b) != 0)
    }

    fn frac(&self, edge: Edge) -> u16 {
        let b = &self.bounds;
        let (v, lo, len) = match edge {
            Edge::Left | Edge::Right => (self.pos.1, b.y, b.h - 1.0),
            Edge::Top | Edge::Bottom => (self.pos.0, b.x, b.w - 1.0),
        };
        if len <= 0.0 {
            return 0;
        }
        (((v - lo) / len).clamp(0.0, 1.0) * 65535.0).round() as u16
    }

    /// `pointer` = receiver's current real pointer position (used for
    /// hotkey entries, which keep the pointer where it is).
    pub fn handle(&mut self, m: Msg, now_ms: u64, pointer: (f64, f64)) -> Output {
        self.last_rx_ms = now_ms;
        let mut o = Output::default();
        if !m.is_controller_msg() {
            return o; // receiver-originated types are never accepted inbound
        }
        match m {
            Msg::Ping { id, t_us, .. } => o.reply.push(Msg::Pong { id, t_us }),
            Msg::Leave => {
                self.release_all(&mut o);
                self.active = false;
            }
            Msg::ReleaseAll => self.release_all(&mut o),
            _ if !self.accepting => {}
            Msg::Enter { edge, pos, warp, .. } => {
                self.release_all(&mut o);
                self.active = true;
                self.edge = edge;
                let b = self.bounds;
                let f = pos as f64 / 65535.0;
                self.pos = if warp {
                    match edge {
                        Edge::Left => (b.x + 1.0, b.y + f * (b.h - 1.0)),
                        Edge::Right => (b.x + b.w - 2.0, b.y + f * (b.h - 1.0)),
                        Edge::Top => (b.x + f * (b.w - 1.0), b.y + 1.0),
                        Edge::Bottom => (b.x + f * (b.w - 1.0), b.y + b.h - 2.0),
                    }
                } else {
                    (pointer.0.clamp(b.x, b.x + b.w - 1.0), pointer.1.clamp(b.y, b.y + b.h - 1.0))
                };
                o.inject.push(Inject::MoveTo { x: self.pos.0, y: self.pos.1, drag: None });
            }
            _ if !self.active => {}
            Msg::MouseMove { dx, dy } => {
                let b = self.bounds;
                let nx = self.pos.0 + dx as f64 * self.cfg.scale;
                let ny = self.pos.1 + dy as f64 * self.cfg.scale;
                // Edge crossed (the one overshot most, at a corner).
                let over = [
                    (Edge::Left, b.x - nx),
                    (Edge::Right, nx - (b.x + b.w - 1.0)),
                    (Edge::Top, b.y - ny),
                    (Edge::Bottom, ny - (b.y + b.h - 1.0)),
                ];
                let crossed = over.iter().filter(|(_, d)| *d > 0.0).max_by(|a, b| a.1.total_cmp(&b.1)).map(|(e, _)| *e);
                self.pos = (nx.clamp(b.x, b.x + b.w - 1.0), ny.clamp(b.y, b.y + b.h - 1.0));
                let out = crossed.filter(|e| match &self.exits {
                    None => *e == self.edge,
                    Some(x) => {
                        let f = self.frac(*e) as f64 / 65535.0;
                        x.iter().any(|(xe, lo, hi)| xe == e && f >= *lo && f <= *hi)
                    }
                });
                if let (Some(edge), 0) = (out, self.buttons) {
                    o.reply.push(Msg::Returned { edge, pos: self.frac(edge) });
                    self.release_all(&mut o);
                    self.active = false;
                    return o;
                }
                o.inject.push(Inject::MoveTo { x: self.pos.0, y: self.pos.1, drag: self.lowest_button() });
            }
            Msg::Button { button, down } => {
                let bit = 1u8 << button;
                if down {
                    if self.buttons & bit != 0 {
                        return o;
                    }
                    let clicks = match self.last_click {
                        Some((lb, t, x, y, n))
                            if lb == button
                                && now_ms.saturating_sub(t) <= self.cfg.double_click_ms
                                && (x - self.pos.0).hypot(y - self.pos.1) <= self.cfg.double_click_dist =>
                        {
                            (n % 3) + 1
                        }
                        _ => 1,
                    };
                    self.last_click = Some((button, now_ms, self.pos.0, self.pos.1, clicks));
                    self.click_count[button as usize] = clicks;
                    self.buttons |= bit;
                } else {
                    if self.buttons & bit == 0 {
                        return o;
                    }
                    self.buttons &= !bit;
                }
                o.inject.push(Inject::Button {
                    button,
                    down,
                    x: self.pos.0,
                    y: self.pos.1,
                    clicks: self.click_count[button as usize],
                });
            }
            Msg::Wheel { dx, dy } => o.inject.push(Inject::Wheel { dx, dy }),
            Msg::Key { usage, action } => {
                let (down, repeat) = match action {
                    KeyAction::Down => {
                        if !self.keys.insert(usage) {
                            (true, true)
                        } else {
                            (true, false)
                        }
                    }
                    KeyAction::Repeat => {
                        if !self.keys.contains(&usage) {
                            return o; // repeat of a key we never saw go down
                        }
                        (true, true)
                    }
                    KeyAction::Up => {
                        if !self.keys.remove(&usage) {
                            return o;
                        }
                        (false, false)
                    }
                };
                o.inject.push(Inject::Key { usage, down, repeat, mods: self.mods_mask() });
            }
            Msg::Pong { .. } | Msg::Returned { .. } | Msg::Status { .. } => unreachable!(),
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: Bounds = Bounds { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 };

    fn rx() -> Receiver {
        let mut r = Receiver::new(ReceiverConfig::default(), B);
        r.set_accepting(true);
        r
    }
    fn enter(r: &mut Receiver) -> Output {
        r.handle(Msg::Enter { screen: 1, edge: Edge::Left, pos: 65535, warp: true }, 0, (700.0, 400.0))
    }

    #[test]
    fn nothing_injected_unless_accepting_and_entered() {
        let mut r = Receiver::new(ReceiverConfig::default(), B);
        assert!(r.handle(Msg::Enter { screen: 1, edge: Edge::Left, pos: 0, warp: true }, 0, (0.0, 0.0)).inject.is_empty());
        assert!(r.handle(Msg::Key { usage: 4, action: KeyAction::Down }, 0, (0.0, 0.0)).inject.is_empty());
        r.set_accepting(true);
        assert!(r.handle(Msg::Key { usage: 4, action: KeyAction::Down }, 0, (0.0, 0.0)).inject.is_empty(), "not entered");
        assert!(r.handle(Msg::MouseMove { dx: 1, dy: 1 }, 0, (0.0, 0.0)).inject.is_empty());
        // ping is answered regardless
        assert_eq!(r.handle(Msg::Ping { id: 3, t_us: 4, pad: 0 }, 0, (0.0, 0.0)).reply, vec![Msg::Pong { id: 3, t_us: 4 }]);
        // receiver-only message types are ignored inbound
        assert_eq!(r.handle(Msg::Returned { edge: Edge::Left, pos: 0 }, 0, (0.0, 0.0)), Output::default());
    }

    #[test]
    fn enter_move_and_return_through_left_edge() {
        let mut r = rx();
        let o = enter(&mut r);
        assert_eq!(o.inject, vec![Inject::MoveTo { x: 1.0, y: 981.0, drag: None }]);
        let o = r.handle(Msg::MouseMove { dx: 100, dy: -90 }, 1, (0.0, 0.0));
        assert_eq!(o.inject, vec![Inject::MoveTo { x: 101.0, y: 891.0, drag: None }]);
        // clamp at top, no return through top
        let o = r.handle(Msg::MouseMove { dx: 0, dy: -2000 }, 2, (0.0, 0.0));
        assert_eq!(o.inject, vec![Inject::MoveTo { x: 101.0, y: 0.0, drag: None }]);
        let o = r.handle(Msg::MouseMove { dx: -200, dy: 981 }, 3, (0.0, 0.0));
        assert_eq!(o.reply, vec![Msg::Returned { edge: Edge::Left, pos: 65535 }]);
        assert!(!r.active());
        assert!(r.handle(Msg::MouseMove { dx: 5, dy: 5 }, 4, (0.0, 0.0)).inject.is_empty());
    }

    #[test]
    fn hotkey_entry_keeps_pointer() {
        let mut r = rx();
        let o = r.handle(Msg::Enter { screen: 1, edge: Edge::Left, pos: 0, warp: false }, 0, (700.0, 400.0));
        assert_eq!(o.inject, vec![Inject::MoveTo { x: 700.0, y: 400.0, drag: None }]);
    }

    #[test]
    fn drag_blocks_return_and_uses_drag_moves() {
        let mut r = rx();
        enter(&mut r);
        r.handle(Msg::Button { button: 0, down: true }, 10, (0.0, 0.0));
        let o = r.handle(Msg::MouseMove { dx: -50, dy: 0 }, 11, (0.0, 0.0));
        assert!(o.reply.is_empty());
        assert_eq!(o.inject, vec![Inject::MoveTo { x: 0.0, y: 981.0, drag: Some(0) }]);
        r.handle(Msg::Button { button: 0, down: false }, 12, (0.0, 0.0));
        let o = r.handle(Msg::MouseMove { dx: -1, dy: 0 }, 13, (0.0, 0.0));
        assert_eq!(o.reply.len(), 1);
    }

    #[test]
    fn double_and_triple_click() {
        let mut r = rx();
        enter(&mut r);
        let mut clicks = vec![];
        for t in [0u64, 100, 200, 900] {
            let o = r.handle(Msg::Button { button: 0, down: true }, t, (0.0, 0.0));
            if let Inject::Button { clicks: c, .. } = o.inject[0] {
                clicks.push(c);
            }
            let o = r.handle(Msg::Button { button: 0, down: false }, t + 10, (0.0, 0.0));
            assert!(matches!(o.inject[0], Inject::Button { down: false, .. }));
        }
        assert_eq!(clicks, vec![1, 2, 3, 1]);
    }

    #[test]
    fn keys_mods_and_stale_events() {
        let mut r = rx();
        enter(&mut r);
        let o = r.handle(Msg::Key { usage: 0xE3, action: KeyAction::Down }, 0, (0.0, 0.0));
        assert_eq!(o.inject, vec![Inject::Key { usage: 0xE3, down: true, repeat: false, mods: 1 << 3 }]);
        let o = r.handle(Msg::Key { usage: 0x06, action: KeyAction::Down }, 0, (0.0, 0.0));
        assert_eq!(o.inject, vec![Inject::Key { usage: 0x06, down: true, repeat: false, mods: 1 << 3 }]);
        let o = r.handle(Msg::Key { usage: 0x06, action: KeyAction::Repeat }, 0, (0.0, 0.0));
        assert_eq!(o.inject, vec![Inject::Key { usage: 0x06, down: true, repeat: true, mods: 1 << 3 }]);
        // ups and repeats for unknown keys are dropped
        assert!(r.handle(Msg::Key { usage: 0x07, action: KeyAction::Up }, 0, (0.0, 0.0)).inject.is_empty());
        assert!(r.handle(Msg::Key { usage: 0x07, action: KeyAction::Repeat }, 0, (0.0, 0.0)).inject.is_empty());
        // Leave releases non-modifiers first, then modifiers
        let o = r.handle(Msg::Leave, 0, (0.0, 0.0));
        assert_eq!(
            o.inject,
            vec![
                Inject::Key { usage: 0x06, down: false, repeat: false, mods: 1 << 3 },
                Inject::Key { usage: 0xE3, down: false, repeat: false, mods: 0 },
            ]
        );
        assert!(!r.holding());
    }

    #[test]
    fn watchdog_gap_linkdown_and_pause_release() {
        let mut r = rx();
        enter(&mut r);
        r.handle(Msg::Key { usage: 0x04, action: KeyAction::Down }, 100, (0.0, 0.0));
        assert!(r.tick(900).inject.is_empty());
        assert_eq!(r.tick(1200).inject.len(), 1);
        r.handle(Msg::Button { button: 1, down: true }, 1300, (0.0, 0.0));
        assert_eq!(r.on_frames_lost().inject.len(), 1);
        r.handle(Msg::Key { usage: 0x04, action: KeyAction::Down }, 1400, (0.0, 0.0));
        assert_eq!(r.on_link_down().inject.len(), 1);
        assert!(!r.active());
        enter(&mut r);
        r.handle(Msg::Key { usage: 0x04, action: KeyAction::Down }, 1500, (0.0, 0.0));
        let o = r.set_accepting(false);
        assert_eq!(o.inject.len(), 1);
        assert_eq!(o.reply, vec![Msg::Status { accepting: false, width: 1512, height: 982 }]);
        assert!(r.handle(Msg::Key { usage: 0x05, action: KeyAction::Down }, 1600, (0.0, 0.0)).inject.is_empty());
    }

    #[test]
    fn leaves_only_where_a_neighbor_shares_the_edge() {
        let mut r = Receiver::new(ReceiverConfig::default(), Bounds { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 });
        r.set_accepting(true);
        // neighbors: whole left edge, right edge top half
        r.set_exits(Some(vec![(Edge::Left, 0.0, 1.0), (Edge::Right, 0.0, 0.5)]));
        r.handle(Msg::Enter { screen: 1, edge: Edge::Left, pos: 65535 / 4, warp: true }, 0, (0.0, 0.0));
        // to the right edge at y=200 (top half): leaves through Right
        let o = r.handle(Msg::MouseMove { dx: 2000, dy: 0 }, 1, (0.0, 0.0));
        assert!(matches!(o.reply[..], [Msg::Returned { edge: Edge::Right, .. }]));
        // re-enter at the right edge, bottom half: pushing right does nothing
        r.handle(Msg::Enter { screen: 1, edge: Edge::Right, pos: 60000, warp: true }, 2, (0.0, 0.0));
        assert!(r.handle(Msg::MouseMove { dx: 50, dy: 0 }, 3, (0.0, 0.0)).reply.is_empty());
        // top edge has no neighbor
        assert!(r.handle(Msg::MouseMove { dx: 0, dy: -5000 }, 4, (0.0, 0.0)).reply.is_empty());
        // left edge leaves
        let o = r.handle(Msg::MouseMove { dx: -5000, dy: 0 }, 5, (0.0, 0.0));
        assert!(matches!(o.reply[..], [Msg::Returned { edge: Edge::Left, pos: 0 }]));
    }
}
