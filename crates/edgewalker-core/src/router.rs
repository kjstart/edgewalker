//! Controller-side input router: decides, for every physical input event,
//! whether it stays local or goes to the remote, and drives edge switching.
//!
//! Pure logic (no OS calls, time passed in) so it can be unit-tested and
//! called synchronously from a low-level hook.
//!
//! Policies:
//! * Exactly one target at a time.
//! * A key or button held while the target changes is released on the old
//!   target and *not* delivered to the new one; its eventual physical release
//!   is swallowed ("orphaned"). Re-press to use it on the new target.
//! * Edge crossing is blocked while a mouse button is held (drags stay on one
//!   machine). The receiver likewise does not report a return while it has
//!   buttons down.
//! * After returning, the edge disarms until the pointer moves a few pixels
//!   away or a short time passes (prevents oscillation).
//! * The panic hotkey always forces local input and pauses remote control,
//!   independent of the link.

use std::collections::HashMap;

use crate::keymap::{mods, Chord, ModifierMap};
use crate::protocol::{Edge, KeyAction, Msg};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    /// exclusive
    pub right: i32,
    /// exclusive
    pub bottom: i32,
}

impl Rect {
    pub fn center(&self) -> (i32, i32) {
        ((self.left + self.right) / 2, (self.top + self.bottom) / 2)
    }
}

#[derive(Debug, Clone)]
pub struct RouterConfig {
    /// Edge of the local screen beyond which the remote screen lies.
    pub remote_edge: Edge,
    pub switch_hotkey: Chord,
    pub panic_hotkey: Chord,
    pub modifier_map: ModifierMap,
    /// Allow switching by pushing the pointer against `remote_edge`.
    pub edge_switching: bool,
    pub rearm_distance_px: i32,
    pub rearm_ms: u64,
}

impl Default for RouterConfig {
    fn default() -> Self {
        RouterConfig {
            remote_edge: Edge::Right,
            switch_hotkey: "Ctrl+Alt+Space".parse().unwrap(),
            panic_hotkey: "Ctrl+Alt+Backspace".parse().unwrap(),
            modifier_map: ModifierMap::pc_to_mac(),
            edge_switching: true,
            rearm_distance_px: 4,
            rearm_ms: 300,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Local,
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// Pointer position the OS is about to apply (screen pixels).
    MouseMove { x: i32, y: i32 },
    Button { button: u8, down: bool },
    Wheel { dx: i16, dy: i16 },
    Key { usage: u8, action: KeyAction },
    /// Link (re)established / receiver status changed.
    RemoteStatus { accepting: bool },
    LinkDown,
    RemoteReturned { edge: Edge, pos: u16 },
    SetEnabled(bool),
    /// Same as the switch hotkey (e.g. from a tray menu).
    Toggle,
    /// Force local input without pausing (session lock, suspend, lost hook).
    ForceLocal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Send(Msg),
    /// Inject local key-ups (HID usages) for keys the OS saw go down.
    ReleaseLocalKeys(Vec<u8>),
    ReleaseLocalButtons(Vec<u8>),
    /// Remote took over: hide the local cursor and park it at (x, y).
    HideCursorAndPark { x: i32, y: i32 },
    /// Local is back: show the cursor at (x, y).
    ShowCursorAt { x: i32, y: i32 },
    TargetChanged { target: Target, reason: Reason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Edge,
    Hotkey,
    RemoteReturned,
    Panic,
    LinkLost,
    RemoteNotAccepting,
    Disabled,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Decision {
    /// Suppress the event locally.
    pub swallow: bool,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Delivered {
    Local,
    /// Sent to the remote as this (mapped) usage / button.
    Remote(u8),
    /// Released on its old target; swallow until physically released.
    Orphan,
    /// Part of a consumed hotkey.
    Hotkey,
}

pub struct Router {
    cfg: RouterConfig,
    screen: Rect,
    target: Target,
    enabled: bool,
    accepting: Option<bool>, // None = link down
    keys: HashMap<u8, Delivered>,
    buttons: HashMap<u8, Delivered>,
    last_pos: (i32, i32),
    saved_local_pos: (i32, i32),
    park: (i32, i32),
    armed: bool,
    disarm_until_ms: u64,
    /// After a warp, moves already queued by the OS still carry positions
    /// relative to the old cursor spot. Swallow moves until one lands near
    /// the warp target (or a short timeout) so the pointer never jumps.
    settle: Option<((i32, i32), u64)>,
}

const SETTLE_RADIUS: i32 = 64;
const SETTLE_MS: u64 = 100;

impl Router {
    pub fn new(cfg: RouterConfig, screen: Rect) -> Router {
        let c = screen.center();
        Router {
            cfg,
            screen,
            target: Target::Local,
            enabled: true,
            accepting: None,
            keys: HashMap::new(),
            buttons: HashMap::new(),
            last_pos: c,
            saved_local_pos: c,
            park: c,
            armed: true,
            disarm_until_ms: 0,
            settle: None,
        }
    }

    pub fn target(&self) -> Target {
        self.target
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn link_accepting(&self) -> Option<bool> {
        self.accepting
    }
    pub fn config(&self) -> &RouterConfig {
        &self.cfg
    }
    pub fn set_screen(&mut self, screen: Rect) {
        self.screen = screen;
    }
    /// Where the hidden cursor is parked while the remote is active (must be
    /// a valid on-screen point away from edges; default: screen center).
    pub fn set_park(&mut self, p: (i32, i32)) {
        self.park = p;
    }

    fn held_mods(&self) -> u8 {
        self.keys.keys().fold(0, |m, &u| m | mods::bit_of(u))
    }

    fn chord_hit(&self, c: &Chord, usage: u8) -> bool {
        usage == c.key && self.held_mods() == c.mods
    }

    fn can_go_remote(&self) -> bool {
        self.enabled && self.accepting == Some(true) && self.target == Target::Local
    }

    pub fn handle(&mut self, input: Input, now_ms: u64) -> Decision {
        let mut d = Decision::default();
        match input {
            Input::Key { usage, action } => self.on_key(usage, action, now_ms, &mut d),
            Input::Button { button, down } => self.on_button(button, down, &mut d),
            Input::Wheel { dx, dy } => {
                if self.target == Target::Remote {
                    d.swallow = true;
                    d.actions.push(Action::Send(Msg::Wheel { dx, dy }));
                }
            }
            Input::MouseMove { x, y } => self.on_move(x, y, now_ms, &mut d),
            Input::RemoteStatus { accepting } => {
                self.accepting = Some(accepting);
                if !accepting && self.target == Target::Remote {
                    self.go_local(None, Reason::RemoteNotAccepting, now_ms, &mut d);
                }
            }
            Input::LinkDown => {
                self.accepting = None;
                if self.target == Target::Remote {
                    self.go_local(None, Reason::LinkLost, now_ms, &mut d);
                }
            }
            Input::RemoteReturned { edge, pos } => {
                let remote_buttons = self.buttons.values().any(|v| matches!(v, Delivered::Remote(_)));
                if self.target == Target::Remote && edge == self.cfg.remote_edge.opposite() && !remote_buttons {
                    self.go_local(Some(pos), Reason::RemoteReturned, now_ms, &mut d);
                }
            }
            Input::Toggle => match self.target {
                Target::Remote => self.go_local(None, Reason::Hotkey, now_ms, &mut d),
                Target::Local => {
                    self.enabled = true;
                    if self.can_go_remote() {
                        self.go_remote(false, now_ms, &mut d);
                    }
                }
            },
            Input::ForceLocal => {
                if self.target == Target::Remote {
                    self.go_local(None, Reason::Disabled, now_ms, &mut d);
                }
            }
            Input::SetEnabled(on) => {
                self.enabled = on;
                if !on && self.target == Target::Remote {
                    self.go_local(None, Reason::Disabled, now_ms, &mut d);
                }
            }
        }
        d
    }

    fn on_key(&mut self, usage: u8, action: KeyAction, now_ms: u64, d: &mut Decision) {
        match action {
            KeyAction::Down if !self.keys.contains_key(&usage) => {
                if self.chord_hit(&self.cfg.panic_hotkey.clone(), usage) {
                    self.keys.insert(usage, Delivered::Hotkey);
                    d.swallow = true;
                    self.panic(now_ms, d);
                    return;
                }
                if self.chord_hit(&self.cfg.switch_hotkey.clone(), usage) {
                    self.keys.insert(usage, Delivered::Hotkey);
                    d.swallow = true;
                    match self.target {
                        Target::Remote => self.go_local(None, Reason::Hotkey, now_ms, d),
                        Target::Local => {
                            self.enabled = true;
                            if self.can_go_remote() {
                                self.go_remote(false, now_ms, d);
                            }
                        }
                    }
                    return;
                }
                match self.target {
                    Target::Local => {
                        self.keys.insert(usage, Delivered::Local);
                    }
                    Target::Remote => {
                        let m = self.cfg.modifier_map.map(usage);
                        self.keys.insert(usage, Delivered::Remote(m));
                        d.swallow = true;
                        d.actions.push(Action::Send(Msg::Key { usage: m, action: KeyAction::Down }));
                    }
                }
            }
            // Down for a key already down = OS auto-repeat.
            KeyAction::Down | KeyAction::Repeat => match self.keys.get(&usage) {
                Some(Delivered::Local) => {}
                Some(Delivered::Remote(m)) => {
                    d.swallow = true;
                    d.actions.push(Action::Send(Msg::Key { usage: *m, action: KeyAction::Repeat }));
                }
                Some(Delivered::Orphan | Delivered::Hotkey) => d.swallow = true,
                None => d.swallow = self.target == Target::Remote,
            },
            KeyAction::Up => match self.keys.remove(&usage) {
                Some(Delivered::Local) => {}
                Some(Delivered::Remote(m)) => {
                    d.swallow = true;
                    d.actions.push(Action::Send(Msg::Key { usage: m, action: KeyAction::Up }));
                }
                Some(Delivered::Orphan | Delivered::Hotkey) => d.swallow = true,
                None => d.swallow = self.target == Target::Remote,
            },
        }
    }

    fn on_button(&mut self, button: u8, down: bool, d: &mut Decision) {
        if down {
            if self.buttons.contains_key(&button) {
                d.swallow = self.target == Target::Remote;
                return;
            }
            match self.target {
                Target::Local => {
                    self.buttons.insert(button, Delivered::Local);
                }
                Target::Remote => {
                    self.buttons.insert(button, Delivered::Remote(button));
                    d.swallow = true;
                    d.actions.push(Action::Send(Msg::Button { button, down: true }));
                }
            }
        } else {
            match self.buttons.remove(&button) {
                Some(Delivered::Local) => {}
                Some(Delivered::Remote(b)) => {
                    d.swallow = true;
                    d.actions.push(Action::Send(Msg::Button { button: b, down: false }));
                }
                Some(_) => d.swallow = true,
                None => d.swallow = self.target == Target::Remote,
            }
        }
    }

    fn dist_from_edge(&self, x: i32, y: i32) -> i32 {
        let s = &self.screen;
        match self.cfg.remote_edge {
            Edge::Right => (s.right - 1) - x,
            Edge::Left => x - s.left,
            Edge::Top => y - s.top,
            Edge::Bottom => (s.bottom - 1) - y,
        }
    }

    fn on_move(&mut self, x: i32, y: i32, now_ms: u64, d: &mut Decision) {
        if let Some((p, until)) = self.settle {
            if ((x - p.0).abs() <= SETTLE_RADIUS && (y - p.1).abs() <= SETTLE_RADIUS) || now_ms >= until {
                self.settle = None;
            } else {
                d.swallow = true;
                return;
            }
        }
        match self.target {
            Target::Local => {
                self.last_pos = (x, y);
                let dist = self.dist_from_edge(x, y);
                if !self.armed && (dist >= self.cfg.rearm_distance_px || now_ms >= self.disarm_until_ms) {
                    self.armed = true;
                }
                let local_button = self.buttons.values().any(|v| *v == Delivered::Local);
                if self.cfg.edge_switching && self.armed && dist <= 0 && !local_button && self.can_go_remote() {
                    d.swallow = true;
                    self.go_remote(true, now_ms, d);
                }
            }
            Target::Remote => {
                d.swallow = true;
                let dx = x - self.park.0;
                let dy = y - self.park.1;
                if dx == 0 && dy == 0 {
                    return; // echo of our own warp
                }
                let c = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                d.actions.push(Action::Send(Msg::MouseMove { dx: c(dx), dy: c(dy) }));
            }
        }
    }

    fn frac_along_edge(&self, (x, y): (i32, i32)) -> u16 {
        let s = &self.screen;
        let (v, lo, hi) = match self.cfg.remote_edge {
            Edge::Left | Edge::Right => (y, s.top, s.bottom - 1),
            Edge::Top | Edge::Bottom => (x, s.left, s.right - 1),
        };
        if hi <= lo {
            return 0;
        }
        (((v.clamp(lo, hi) - lo) as i64 * 65535) / (hi - lo) as i64) as u16
    }

    fn point_on_edge(&self, frac: u16) -> (i32, i32) {
        let s = &self.screen;
        let inset = 2;
        let along = |lo: i32, hi: i32| lo + ((hi - lo) as i64 * frac as i64 / 65535) as i32;
        match self.cfg.remote_edge {
            Edge::Right => (s.right - 1 - inset, along(s.top, s.bottom - 1)),
            Edge::Left => (s.left + inset, along(s.top, s.bottom - 1)),
            Edge::Top => (along(s.left, s.right - 1), s.top + inset),
            Edge::Bottom => (along(s.left, s.right - 1), s.bottom - 1 - inset),
        }
    }

    fn orphan_local(&mut self, d: &mut Decision) {
        let mut ks: Vec<u8> = Vec::new();
        for (u, v) in self.keys.iter_mut() {
            if *v == Delivered::Local {
                ks.push(*u);
                *v = Delivered::Orphan;
            }
        }
        let mut bs: Vec<u8> = Vec::new();
        for (b, v) in self.buttons.iter_mut() {
            if *v == Delivered::Local {
                bs.push(*b);
                *v = Delivered::Orphan;
            }
        }
        ks.sort_unstable();
        bs.sort_unstable();
        if !ks.is_empty() {
            d.actions.push(Action::ReleaseLocalKeys(ks));
        }
        if !bs.is_empty() {
            d.actions.push(Action::ReleaseLocalButtons(bs));
        }
    }

    fn orphan_remote(&mut self) {
        for v in self.keys.values_mut().chain(self.buttons.values_mut()) {
            if matches!(v, Delivered::Remote(_)) {
                *v = Delivered::Orphan;
            }
        }
    }

    fn go_remote(&mut self, via_edge: bool, now_ms: u64, d: &mut Decision) {
        self.orphan_local(d);
        let pos = self.frac_along_edge(self.last_pos);
        self.saved_local_pos = self.last_pos;
        if via_edge {
            // Resume at the same spot along the edge, slightly inside.
            self.saved_local_pos = self.point_on_edge(pos);
        }
        d.actions.push(Action::Send(Msg::Enter { edge: self.cfg.remote_edge.opposite(), pos, warp: via_edge }));
        d.actions.push(Action::HideCursorAndPark { x: self.park.0, y: self.park.1 });
        self.settle = Some((self.park, now_ms + SETTLE_MS));
        self.target = Target::Remote;
        d.actions.push(Action::TargetChanged {
            target: Target::Remote,
            reason: if via_edge { Reason::Edge } else { Reason::Hotkey },
        });
    }

    fn go_local(&mut self, returned_at: Option<u16>, reason: Reason, now_ms: u64, d: &mut Decision) {
        if self.accepting.is_some() {
            d.actions.push(Action::Send(Msg::Leave));
        }
        self.orphan_remote();
        let p = match returned_at {
            Some(f) => self.point_on_edge(f),
            None => self.saved_local_pos,
        };
        self.last_pos = p;
        d.actions.push(Action::ShowCursorAt { x: p.0, y: p.1 });
        self.settle = Some((p, now_ms + SETTLE_MS));
        self.armed = false;
        self.disarm_until_ms = now_ms + self.cfg.rearm_ms;
        self.target = Target::Local;
        d.actions.push(Action::TargetChanged { target: Target::Local, reason });
    }

    fn panic(&mut self, now_ms: u64, d: &mut Decision) {
        if self.target == Target::Remote {
            self.go_local(None, Reason::Panic, now_ms, d);
        } else {
            // Even if we believe we're local, make sure the cursor is visible.
            d.actions.push(Action::ShowCursorAt { x: self.last_pos.0, y: self.last_pos.1 });
            if self.accepting.is_some() {
                d.actions.push(Action::Send(Msg::ReleaseAll));
            }
            d.actions.push(Action::TargetChanged { target: Target::Local, reason: Reason::Panic });
        }
        self.enabled = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::usage as u;

    const SCREEN: Rect = Rect { left: 0, top: 0, right: 1920, bottom: 1080 };

    fn router() -> Router {
        let mut r = Router::new(RouterConfig::default(), SCREEN);
        r.handle(Input::RemoteStatus { accepting: true }, 0);
        r
    }
    fn key(r: &mut Router, usage: u8, action: KeyAction) -> Decision {
        r.handle(Input::Key { usage, action }, 0)
    }
    fn sent(d: &Decision) -> Vec<Msg> {
        d.actions.iter().filter_map(|a| if let Action::Send(m) = a { Some(*m) } else { None }).collect()
    }
    fn to_remote_by_edge(r: &mut Router) -> Decision {
        r.handle(Input::MouseMove { x: 1000, y: 540 }, 1000);
        r.handle(Input::MouseMove { x: 1919, y: 540 }, 1000)
    }

    #[test]
    fn edge_crossing_round_trip() {
        let mut r = router();
        let d = to_remote_by_edge(&mut r);
        assert!(d.swallow);
        assert_eq!(r.target(), Target::Remote);
        assert_eq!(sent(&d), vec![Msg::Enter { edge: Edge::Left, pos: 32797, warp: true }]);
        assert!(d.actions.contains(&Action::HideCursorAndPark { x: 960, y: 540 }));
        // motion becomes deltas from the park point; warp echo ignored
        assert!(sent(&r.handle(Input::MouseMove { x: 960, y: 540 }, 1001)).is_empty());
        let d = r.handle(Input::MouseMove { x: 950, y: 545 }, 1002);
        assert!(d.swallow);
        assert_eq!(sent(&d), vec![Msg::MouseMove { dx: -10, dy: 5 }]);
        // receiver reports return at 25% height
        let d = r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 16384 }, 1100);
        assert_eq!(r.target(), Target::Local);
        assert_eq!(sent(&d), vec![Msg::Leave]);
        assert!(d.actions.contains(&Action::ShowCursorAt { x: 1917, y: 269 }));
    }

    #[test]
    fn stale_moves_after_warp_are_swallowed() {
        let mut r = router();
        to_remote_by_edge(&mut r);
        // queued event from before the park warp: far from park -> dropped
        let d = r.handle(Input::MouseMove { x: 1919, y: 541 }, 1001);
        assert!(d.swallow && sent(&d).is_empty());
        let d = r.handle(Input::MouseMove { x: 962, y: 540 }, 1002);
        assert_eq!(sent(&d), vec![Msg::MouseMove { dx: 2, dy: 0 }]);
        // after the timeout, motion flows even without a near-park event
        let mut r = router();
        to_remote_by_edge(&mut r);
        let d = r.handle(Input::MouseMove { x: 1919, y: 541 }, 1200);
        assert_eq!(sent(&d), vec![Msg::MouseMove { dx: 959, dy: 1 }]);
        // return side: stale park-relative events don't move the local cursor
        r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 0 }, 2000);
        assert!(r.handle(Input::MouseMove { x: 960, y: 540 }, 2001).swallow);
        assert!(!r.handle(Input::MouseMove { x: 1915, y: 3 }, 2002).swallow);
    }

    #[test]
    fn no_immediate_bounce_after_return() {
        let mut r = router();
        to_remote_by_edge(&mut r);
        r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 0 }, 2000);
        // pushing right again right away: disarmed
        let d = r.handle(Input::MouseMove { x: 1919, y: 5 }, 2050);
        assert!(!d.swallow);
        assert_eq!(r.target(), Target::Local);
        // after moving away the edge re-arms
        r.handle(Input::MouseMove { x: 1900, y: 5 }, 2060);
        r.handle(Input::MouseMove { x: 1919, y: 5 }, 2070);
        assert_eq!(r.target(), Target::Remote);
    }

    #[test]
    fn rearm_by_time() {
        let mut r = router();
        to_remote_by_edge(&mut r);
        r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 0 }, 2000);
        r.handle(Input::MouseMove { x: 1919, y: 5 }, 2400);
        assert_eq!(r.target(), Target::Remote);
    }

    #[test]
    fn no_crossing_without_link_or_while_dragging_or_disabled() {
        let mut r = Router::new(RouterConfig::default(), SCREEN);
        r.handle(Input::MouseMove { x: 1919, y: 5 }, 0);
        assert_eq!(r.target(), Target::Local, "link down");
        r.handle(Input::RemoteStatus { accepting: false }, 0);
        r.handle(Input::MouseMove { x: 1919, y: 6 }, 0);
        assert_eq!(r.target(), Target::Local, "receiver not accepting");
        r.handle(Input::RemoteStatus { accepting: true }, 0);
        r.handle(Input::Button { button: 0, down: true }, 0);
        r.handle(Input::MouseMove { x: 1919, y: 7 }, 0);
        assert_eq!(r.target(), Target::Local, "dragging");
        r.handle(Input::Button { button: 0, down: false }, 0);
        r.handle(Input::SetEnabled(false), 0);
        r.handle(Input::MouseMove { x: 1919, y: 8 }, 0);
        assert_eq!(r.target(), Target::Local, "paused");
        r.handle(Input::SetEnabled(true), 0);
        r.handle(Input::MouseMove { x: 1919, y: 9 }, 0);
        assert_eq!(r.target(), Target::Remote);
    }

    #[test]
    fn keys_route_and_modifiers_map() {
        let mut r = router();
        assert!(!key(&mut r, u::A, KeyAction::Down).swallow);
        assert!(!key(&mut r, u::A, KeyAction::Up).swallow);
        to_remote_by_edge(&mut r);
        let d = key(&mut r, u::LEFT_ALT, KeyAction::Down);
        assert!(d.swallow);
        assert_eq!(sent(&d), vec![Msg::Key { usage: u::LEFT_GUI, action: KeyAction::Down }]);
        assert_eq!(sent(&key(&mut r, u::A, KeyAction::Down)), vec![Msg::Key { usage: u::A, action: KeyAction::Down }]);
        // OS auto-repeat arrives as another Down
        assert_eq!(sent(&key(&mut r, u::A, KeyAction::Down)), vec![Msg::Key { usage: u::A, action: KeyAction::Repeat }]);
        assert_eq!(sent(&key(&mut r, u::A, KeyAction::Up)), vec![Msg::Key { usage: u::A, action: KeyAction::Up }]);
        assert_eq!(sent(&key(&mut r, u::LEFT_ALT, KeyAction::Up)), vec![Msg::Key { usage: u::LEFT_GUI, action: KeyAction::Up }]);
    }

    #[test]
    fn held_key_across_switch_is_released_on_old_target_only() {
        let mut r = router();
        key(&mut r, u::LEFT_SHIFT, KeyAction::Down); // delivered locally
        let d = to_remote_by_edge(&mut r);
        assert!(d.actions.contains(&Action::ReleaseLocalKeys(vec![u::LEFT_SHIFT])));
        // its physical release is swallowed, not forwarded
        let d = key(&mut r, u::LEFT_SHIFT, KeyAction::Up);
        assert!(d.swallow && sent(&d).is_empty());
        // key held on remote, then return: remote gets Leave (releases all)
        key(&mut r, u::A, KeyAction::Down);
        let d = r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 0 }, 5000);
        assert!(sent(&d).contains(&Msg::Leave));
        // release after return: swallowed locally, nothing sent
        let d = key(&mut r, u::A, KeyAction::Up);
        assert!(d.swallow && sent(&d).is_empty());
        // fresh presses work locally again
        assert!(!key(&mut r, u::A, KeyAction::Down).swallow);
    }

    #[test]
    fn switch_hotkey_toggles_and_is_consumed() {
        let mut r = router();
        r.handle(Input::MouseMove { x: 300, y: 200 }, 0);
        key(&mut r, u::LEFT_CTRL, KeyAction::Down);
        key(&mut r, u::LEFT_ALT, KeyAction::Down);
        let d = key(&mut r, u::SPACE, KeyAction::Down);
        assert!(d.swallow);
        assert_eq!(r.target(), Target::Remote);
        assert!(sent(&d).contains(&Msg::Enter { edge: Edge::Left, pos: 12147, warp: false }));
        assert!(d.actions.contains(&Action::ReleaseLocalKeys(vec![u::LEFT_CTRL, u::LEFT_ALT])));
        // hotkey key release and auto-repeat are swallowed and not forwarded
        assert!(sent(&key(&mut r, u::SPACE, KeyAction::Down)).is_empty());
        assert!(sent(&key(&mut r, u::SPACE, KeyAction::Up)).is_empty());
        // still holding Ctrl+Alt (orphaned): pressing Space again switches back
        let d = key(&mut r, u::SPACE, KeyAction::Down);
        assert_eq!(r.target(), Target::Local);
        assert!(d.actions.contains(&Action::ShowCursorAt { x: 300, y: 200 }));
    }

    #[test]
    fn toggle_and_force_local() {
        let mut r = router();
        r.handle(Input::Toggle, 0);
        assert_eq!(r.target(), Target::Remote);
        r.handle(Input::ForceLocal, 0);
        assert_eq!(r.target(), Target::Local);
        assert!(r.enabled());
        r.handle(Input::Toggle, 500);
        assert_eq!(r.target(), Target::Remote);
        r.handle(Input::Toggle, 600);
        assert_eq!(r.target(), Target::Local);
    }

    #[test]
    fn chord_requires_exact_modifiers() {
        let mut r = router();
        key(&mut r, u::LEFT_CTRL, KeyAction::Down);
        key(&mut r, u::LEFT_ALT, KeyAction::Down);
        key(&mut r, u::LEFT_SHIFT, KeyAction::Down);
        let d = key(&mut r, u::SPACE, KeyAction::Down);
        assert!(!d.swallow);
        assert_eq!(r.target(), Target::Local);
    }

    #[test]
    fn panic_forces_local_and_pauses() {
        let mut r = router();
        to_remote_by_edge(&mut r);
        key(&mut r, u::LEFT_CTRL, KeyAction::Down);
        key(&mut r, u::LEFT_ALT, KeyAction::Down);
        let d = key(&mut r, u::BACKSPACE, KeyAction::Down);
        assert!(d.swallow);
        assert_eq!(r.target(), Target::Local);
        assert!(sent(&d).contains(&Msg::Leave));
        assert!(!r.enabled());
        // edge does nothing while paused
        r.handle(Input::MouseMove { x: 1000, y: 5 }, 9000);
        r.handle(Input::MouseMove { x: 1919, y: 5 }, 9000);
        assert_eq!(r.target(), Target::Local);
    }

    #[test]
    fn link_loss_returns_local_without_sending() {
        let mut r = router();
        to_remote_by_edge(&mut r);
        r.handle(Input::Button { button: 0, down: true }, 0);
        let d = r.handle(Input::LinkDown, 3000);
        assert_eq!(r.target(), Target::Local);
        assert!(sent(&d).is_empty());
        // stale button release is swallowed
        let d = r.handle(Input::Button { button: 0, down: false }, 3001);
        assert!(d.swallow && sent(&d).is_empty());
    }

    #[test]
    fn return_ignored_while_remote_button_held_or_wrong_edge() {
        let mut r = router();
        to_remote_by_edge(&mut r);
        r.handle(Input::Button { button: 0, down: true }, 0);
        r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 0 }, 0);
        assert_eq!(r.target(), Target::Remote);
        r.handle(Input::Button { button: 0, down: false }, 0);
        r.handle(Input::RemoteReturned { edge: Edge::Top, pos: 0 }, 0);
        assert_eq!(r.target(), Target::Remote);
        r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 0 }, 0);
        assert_eq!(r.target(), Target::Local);
    }

    #[test]
    fn hundred_round_trips_leave_no_state() {
        let mut r = router();
        let mut t = 10_000;
        for i in 0..100 {
            r.handle(Input::MouseMove { x: 1000, y: 500 }, t);
            r.handle(Input::MouseMove { x: 1919, y: 500 }, t);
            assert_eq!(r.target(), Target::Remote, "iter {i}");
            key(&mut r, u::A, KeyAction::Down);
            r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 30000 }, t + 1);
            key(&mut r, u::A, KeyAction::Up);
            assert_eq!(r.target(), Target::Local);
            t += 1000;
        }
        assert!(r.keys.is_empty() && r.buttons.is_empty());
    }
}
