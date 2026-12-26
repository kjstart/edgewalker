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

use std::collections::{BTreeSet, HashMap};

use crate::keymap::{mods, Chord, ModifierMap};
use crate::layout::{Layout, PC};
use crate::protocol::{Edge, KeyAction, Msg};

const EDGES: [Edge; 4] = [Edge::Right, Edge::Left, Edge::Bottom, Edge::Top];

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
    /// Where the devices are, relative to this PC (screen 0).
    pub layout: Layout,
    pub switch_hotkey: Chord,
    pub panic_hotkey: Chord,
    pub modifier_map: ModifierMap,
    /// Key mapping per layout screen (falls back to `modifier_map`).
    pub screen_mods: Vec<ModifierMap>,
    /// Allow switching by pushing the pointer against `remote_edge`.
    pub edge_switching: bool,
    pub rearm_distance_px: i32,
    pub rearm_ms: u64,
}

impl Default for RouterConfig {
    fn default() -> Self {
        RouterConfig {
            layout: Layout::single(1920.0, 1080.0, 1920.0, 1080.0, Edge::Right),
            switch_hotkey: "Ctrl+Alt+Space".parse().unwrap(),
            panic_hotkey: "Ctrl+Alt+Backspace".parse().unwrap(),
            modifier_map: ModifierMap::pc_to_mac(),
            screen_mods: Vec::new(),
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
    /// The pointer left the active device through `edge` (the device's edge) at
    /// `pos` (fraction along it).
    RemoteReturned { edge: Edge, pos: u16 },
    /// A device (layout screen index) connected or disconnected.
    ScreenOnline { screen: u8, online: bool },
    SetEnabled(bool),
    /// Same as the switch hotkey (e.g. from a tray menu).
    Toggle,
    /// Force local input without pausing (session lock, suspend, lost hook).
    ForceLocal,
    /// The PC was locked or unlocked. A locked PC keeps the input: its lock
    /// screen passes on pointer moves but no keys.
    Locked(bool),
    /// The Bluetooth adapter did not answer Windows. Devices may be gone while
    /// Windows still calls them connected, so the input comes back to the PC
    /// and the pointer does not cross to a device until it shows a sign of
    /// life or the switch hotkey is pressed.
    AdapterSilent,
    /// A device (layout screen index) sent something: its link works.
    DeviceAnswered { screen: u8 },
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
    /// The pointer moved from one device to another (layout screen index).
    ScreenChanged { screen: usize },
    /// The pointer reached the PC's edge where this offline device (layout
    /// screen index) is. Once per touch, not for every move along the edge.
    OfflineTouched { screen: usize },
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
    AdapterSilent,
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
    locked: bool,
    accepting: Option<bool>, // None = link down
    keys: HashMap<u8, Delivered>,
    buttons: HashMap<u8, Delivered>,
    last_pos: (i32, i32),
    saved_local_pos: (i32, i32),
    park: (i32, i32),
    armed: bool,
    disarm_until_ms: u64,
    /// PC edge the pointer last came back through (re-arm distance).
    rearm_edge: Edge,
    /// Layout index of the device that has the input (when remote).
    remote_screen: usize,
    /// Device the switch hotkey goes to.
    last_remote: usize,
    /// After a warp, moves already queued by the OS still carry positions
    /// relative to the old cursor spot. Swallow moves until one lands near
    /// the warp target (or a short timeout) so the pointer never jumps.
    settle: Option<((i32, i32), u64)>,
    /// Devices connected when the adapter last went silent, without a sign of
    /// life since.
    doubtful: BTreeSet<usize>,
    /// Offline device whose edge the pointer touches now (reported).
    touched: Option<usize>,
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
            locked: false,
            accepting: None,
            keys: HashMap::new(),
            buttons: HashMap::new(),
            last_pos: c,
            saved_local_pos: c,
            park: c,
            armed: true,
            disarm_until_ms: 0,
            rearm_edge: Edge::Right,
            remote_screen: 1,
            last_remote: 1,
            settle: None,
            doubtful: BTreeSet::new(),
            touched: None,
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
    /// Layout index of the device that has the input, if any.
    pub fn remote_screen(&self) -> Option<usize> {
        (self.target == Target::Remote).then_some(self.remote_screen)
    }
    pub fn layout(&self) -> &Layout {
        &self.cfg.layout
    }
    /// Devices the pointer does not cross to since `AdapterSilent`.
    pub fn doubtful(&self) -> impl Iterator<Item = usize> + '_ {
        self.doubtful.iter().copied()
    }
    /// Take over `old`'s doubtful devices (the layout index can differ).
    pub fn keep_doubtful(&mut self, old: &Router) {
        let ids = old.doubtful.iter().filter_map(|&i| old.cfg.layout.screens.get(i)?.id.as_deref());
        self.doubtful = ids.filter_map(|id| self.cfg.layout.index_of(id)).filter(|&i| self.cfg.layout.online(i)).collect();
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
        self.enabled && !self.locked && self.accepting == Some(true) && self.target == Target::Local
    }

    /// Device for the switch hotkey: the last one used, else the first online.
    /// Not one that was dragged away from the other screens.
    fn hotkey_screen(&self) -> Option<usize> {
        let l = &self.cfg.layout;
        let ok = |i: usize| l.online(i) && !l.detached(i);
        if self.last_remote != PC && ok(self.last_remote) {
            return Some(self.last_remote);
        }
        (1..l.screens.len()).find(|i| ok(*i))
    }

    fn hotkey_remote(&mut self, now_ms: u64, d: &mut Decision) {
        self.enabled = true;
        if !self.can_go_remote() {
            return;
        }
        if let Some(s) = self.hotkey_screen() {
            self.saved_local_pos = self.last_pos;
            self.go_remote(s, Edge::Left, 0, false, now_ms, d);
        }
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
                if self.target == Target::Remote && !remote_buttons {
                    self.on_remote_exit(edge, pos, now_ms, &mut d);
                }
            }
            Input::ScreenOnline { screen, online } => {
                let i = screen as usize;
                if let Some(s) = self.cfg.layout.screens.get_mut(i) {
                    if i != PC {
                        if s.online != online {
                            self.doubtful.remove(&i);
                        }
                        s.online = online;
                    }
                }
                if !online && self.target == Target::Remote && self.remote_screen == i {
                    self.go_local(None, Reason::LinkLost, now_ms, &mut d);
                }
            }
            Input::Toggle => match self.target {
                Target::Remote => self.go_local(None, Reason::Hotkey, now_ms, &mut d),
                Target::Local => self.hotkey_remote(now_ms, &mut d),
            },
            Input::ForceLocal => {
                if self.target == Target::Remote {
                    self.go_local(None, Reason::Disabled, now_ms, &mut d);
                }
            }
            Input::Locked(on) => {
                self.locked = on;
                if on && self.target == Target::Remote {
                    self.go_local(None, Reason::Disabled, now_ms, &mut d);
                }
            }
            Input::AdapterSilent => {
                // Only those connected now: connecting later is a sign of life.
                let l = &self.cfg.layout;
                self.doubtful = (1..l.screens.len()).filter(|i| l.online(*i)).collect();
                if self.target == Target::Remote {
                    self.go_local(None, Reason::AdapterSilent, now_ms, &mut d);
                }
            }
            Input::DeviceAnswered { screen } => {
                self.doubtful.remove(&(screen as usize));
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
                        Target::Local => self.hotkey_remote(now_ms, d),
                    }
                    return;
                }
                match self.target {
                    Target::Local => {
                        self.keys.insert(usage, Delivered::Local);
                    }
                    Target::Remote => {
                        let m = self.cfg.screen_mods.get(self.remote_screen).unwrap_or(&self.cfg.modifier_map).map(usage);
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

    fn dist_from_edge(&self, e: Edge, x: i32, y: i32) -> i32 {
        let s = &self.screen;
        match e {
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
                if !self.armed && (self.dist_from_edge(self.rearm_edge, x, y) >= self.cfg.rearm_distance_px || now_ms >= self.disarm_until_ms) {
                    self.armed = true;
                }
                let local_button = self.buttons.values().any(|v| *v == Delivered::Local);
                if !(self.cfg.edge_switching && self.armed && !local_button && self.enabled && !self.locked) {
                    return;
                }
                let can_cross = self.can_go_remote();
                let mut offline = None;
                let pc = self.cfg.layout.screens[PC].rect;
                for e in EDGES {
                    if self.dist_from_edge(e, x, y) > 0 {
                        continue;
                    }
                    let f = self.frac_along_edge(e, (x, y));
                    let Some((j, entry, pos)) = self.cfg.layout.neighbor(PC, e, pc.along(e, f)) else { continue };
                    if j == PC {
                        continue;
                    }
                    if !self.cfg.layout.online(j) {
                        offline.get_or_insert(j);
                        continue;
                    }
                    if !can_cross || self.doubtful.contains(&j) {
                        continue;
                    }
                    self.touched = None;
                    d.swallow = true;
                    // Resume at the same spot along the edge, slightly inside.
                    self.saved_local_pos = self.point_on_edge(e, f);
                    self.go_remote(j, entry, pos, true, now_ms, d);
                    return;
                }
                if offline != self.touched {
                    self.touched = offline;
                    d.actions.extend(offline.map(|screen| Action::OfflineTouched { screen }));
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

    fn frac_along_edge(&self, e: Edge, (x, y): (i32, i32)) -> u16 {
        let s = &self.screen;
        let (v, lo, hi) = match e {
            Edge::Left | Edge::Right => (y, s.top, s.bottom - 1),
            Edge::Top | Edge::Bottom => (x, s.left, s.right - 1),
        };
        if hi <= lo {
            return 0;
        }
        (((v.clamp(lo, hi) - lo) as i64 * 65535) / (hi - lo) as i64) as u16
    }

    fn point_on_edge(&self, e: Edge, frac: u16) -> (i32, i32) {
        let s = &self.screen;
        let inset = 2;
        let along = |lo: i32, hi: i32| lo + ((hi - lo) as i64 * frac as i64 / 65535) as i32;
        match e {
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

    /// The active device reported the pointer leaving through `edge`: go to
    /// whatever shares that edge (the PC or another device).
    fn on_remote_exit(&mut self, edge: Edge, pos: u16, now_ms: u64, d: &mut Decision) {
        let cur = self.remote_screen;
        let Some(a) = self.cfg.layout.screens.get(cur).map(|s| s.rect) else {
            self.go_local(None, Reason::RemoteReturned, now_ms, d);
            return;
        };
        match self.cfg.layout.neighbor(cur, edge, a.along(edge, pos)) {
            Some((PC, pc_edge, f)) => self.go_local(Some((pc_edge, f)), Reason::RemoteReturned, now_ms, d),
            Some((j, entry, f)) if self.cfg.layout.online(j) && !self.doubtful.contains(&j) => {
                // Device to device: the old device released everything when it reported
                // the exit; keys still physically held are not carried over.
                self.orphan_remote();
                d.actions.push(Action::Send(Msg::Enter { screen: j as u8, edge: entry, pos: f, warp: true }));
                self.remote_screen = j;
                self.last_remote = j;
                d.actions.push(Action::ScreenChanged { screen: j });
            }
            // Nothing (online) there: stay, put the pointer back on this device.
            _ => d.actions.push(Action::Send(Msg::Enter { screen: cur as u8, edge, pos, warp: true })),
        }
    }

    fn go_remote(&mut self, screen: usize, edge: Edge, pos: u16, via_edge: bool, now_ms: u64, d: &mut Decision) {
        self.orphan_local(d);
        self.doubtful.remove(&screen); // the hotkey: the person tries it
        self.remote_screen = screen;
        self.last_remote = screen;
        d.actions.push(Action::Send(Msg::Enter { screen: screen as u8, edge, pos, warp: via_edge }));
        d.actions.push(Action::HideCursorAndPark { x: self.park.0, y: self.park.1 });
        self.settle = Some((self.park, now_ms + SETTLE_MS));
        self.target = Target::Remote;
        d.actions.push(Action::TargetChanged {
            target: Target::Remote,
            reason: if via_edge { Reason::Edge } else { Reason::Hotkey },
        });
    }

    fn go_local(&mut self, returned_at: Option<(Edge, u16)>, reason: Reason, now_ms: u64, d: &mut Decision) {
        if self.accepting.is_some() {
            d.actions.push(Action::Send(Msg::Leave));
        }
        self.orphan_remote();
        let p = match returned_at {
            Some((e, f)) => {
                self.rearm_edge = e;
                self.point_on_edge(e, f)
            }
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
        assert_eq!(sent(&d), vec![Msg::Enter { screen: 1, edge: Edge::Left, pos: 32797, warp: true }]);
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
    fn touching_the_edge_of_an_offline_device_is_reported_once() {
        let at = |r: &mut Router, x: i32, y: i32| {
            let d = r.handle(Input::MouseMove { x, y }, 5000);
            assert!(!d.swallow);
            d.actions
        };
        let touch = vec![Action::OfflineTouched { screen: 1 }];
        // no device connected at all, and another one connected
        for link in [false, true] {
            let mut r = Router::new(RouterConfig::default(), SCREEN);
            if link {
                r.handle(Input::RemoteStatus { accepting: true }, 0);
            }
            r.handle(Input::ScreenOnline { screen: 1, online: false }, 0);
            assert_eq!(at(&mut r, 1919, 500), touch);
            assert_eq!(at(&mut r, 1919, 501), [], "still there");
            assert_eq!(at(&mut r, 1900, 501), []);
            assert_eq!(at(&mut r, 1919, 501), touch, "a second touch");
            // edges without a device
            assert_eq!(at(&mut r, 0, 500), []);
            assert_eq!(at(&mut r, 900, 0), []);
            assert_eq!(at(&mut r, 900, 1079), []);
            // not while dragging, paused or locked
            r.handle(Input::Button { button: 0, down: true }, 0);
            assert_eq!(at(&mut r, 1919, 500), []);
            r.handle(Input::Button { button: 0, down: false }, 0);
            r.handle(Input::SetEnabled(false), 0);
            assert_eq!(at(&mut r, 1919, 500), []);
            r.handle(Input::SetEnabled(true), 0);
            r.handle(Input::Locked(true), 0);
            assert_eq!(at(&mut r, 1919, 500), []);
            r.handle(Input::Locked(false), 0);
            assert_eq!(at(&mut r, 1919, 500), touch);
        }
        // an online device is not reported, also when it cannot be entered
        let mut r = Router::new(RouterConfig::default(), SCREEN);
        assert_eq!(at(&mut r, 1919, 500), []);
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
        assert!(sent(&d).contains(&Msg::Enter { screen: 1, edge: Edge::Left, pos: 0, warp: false }));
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
    fn locked_pc_keeps_the_input() {
        let mut r = router();
        r.handle(Input::Toggle, 0);
        assert_eq!(r.target(), Target::Remote);
        r.handle(Input::Locked(true), 100);
        assert_eq!(r.target(), Target::Local, "locking takes the input back");
        r.handle(Input::Toggle, 1000);
        assert_eq!(r.target(), Target::Local, "hotkey does nothing while locked");
        for x in [1900, 1919, 1919, 1919] {
            r.handle(Input::MouseMove { x, y: 500 }, 2000);
        }
        assert_eq!(r.target(), Target::Local, "edge does nothing while locked");
        r.handle(Input::Locked(false), 3000);
        assert!(r.enabled());
        r.handle(Input::Toggle, 4000);
        assert_eq!(r.target(), Target::Remote, "works again after unlocking");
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

    /// PC 1920x1080; device A to the right (top-aligned, 1440x900); device B right
    /// of A; device C above the PC's right half.
    fn three_devices() -> Router {
        use crate::layout::{LRect, Layout, Screen};
        let mut l = Layout::pc_only(1920.0, 1080.0);
        for (id, x, y) in [("a", 1920.0, 0.0), ("b", 3360.0, 0.0), ("c", 960.0, -900.0)] {
            l.screens.push(Screen { id: Some(id.into()), rect: LRect { x, y, w: 1440.0, h: 900.0 }, online: true });
        }
        let mut r = Router::new(RouterConfig { layout: l, ..RouterConfig::default() }, SCREEN);
        r.handle(Input::RemoteStatus { accepting: true }, 0);
        r
    }

    #[test]
    fn arrangement_picks_the_device_at_that_edge() {
        let mut r = three_devices();
        // right edge below device A's bottom (y > 900): nothing there
        r.handle(Input::MouseMove { x: 1000, y: 1000 }, 1000);
        r.handle(Input::MouseMove { x: 1919, y: 1000 }, 1000);
        assert_eq!(r.target(), Target::Local);
        // right edge at y=450 -> device A, left edge, halfway down
        r.handle(Input::MouseMove { x: 1000, y: 450 }, 1000);
        let d = r.handle(Input::MouseMove { x: 1919, y: 450 }, 1000);
        assert_eq!(r.remote_screen(), Some(1));
        assert!(matches!(sent(&d)[..], [Msg::Enter { screen: 1, edge: Edge::Left, pos, warp: true }] if (pos as i32 - 32768).abs() < 200));
        // A -> B through A's right edge: no trip through the PC
        let d = r.handle(Input::RemoteReturned { edge: Edge::Right, pos: 10000 }, 1100);
        assert_eq!(r.remote_screen(), Some(2));
        assert_eq!(sent(&d), vec![Msg::Enter { screen: 2, edge: Edge::Left, pos: 10000, warp: true }]);
        assert!(d.actions.contains(&Action::ScreenChanged { screen: 2 }));
        // B's right edge leads nowhere: B gets the pointer back at that edge
        let d = r.handle(Input::RemoteReturned { edge: Edge::Right, pos: 500 }, 1200);
        assert_eq!(r.remote_screen(), Some(2));
        assert_eq!(sent(&d), vec![Msg::Enter { screen: 2, edge: Edge::Right, pos: 500, warp: true }]);
        // B -> A -> PC at the same height
        r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 32768 }, 1300);
        let d = r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 32768 }, 1400);
        assert_eq!(r.target(), Target::Local);
        assert!(d.actions.iter().any(|a| matches!(a, Action::ShowCursorAt { x: 1917, y } if (*y - 450).abs() <= 1)));
    }

    /// A device dragged away from the others stays paired and online, but
    /// neither the edge nor the hotkey leads to it.
    #[test]
    fn detached_device_gets_no_input() {
        let mut r = three_devices();
        r.cfg.layout.screens[1].rect.x += 600.0; // clear of the PC and of C
        r.cfg.layout.screens[2].rect.x += 600.0; // B still touches A
        r.handle(Input::MouseMove { x: 1000, y: 450 }, 1000);
        assert!(!r.handle(Input::MouseMove { x: 1919, y: 450 }, 1000).swallow);
        assert_eq!(r.target(), Target::Local);
        r.handle(Input::Toggle, 1100);
        assert_eq!(r.remote_screen(), Some(3), "the hotkey takes the one that is attached");
        r.handle(Input::Toggle, 1200);
        r.cfg.layout.screens[3].rect.y -= 200.0;
        r.handle(Input::Toggle, 1300);
        assert_eq!(r.target(), Target::Local, "nothing attached: stay here");
    }

    /// The router (PC side) and the receiver model (device side) keep to a
    /// shortened crossing, PC to device and device to device.
    #[test]
    fn shortened_crossings_both_ways() {
        use crate::layout::{SeamRange, PC_ID};
        use crate::receiver::{Bounds, Receiver, ReceiverConfig};
        let mut r = three_devices();
        let seam = |a: &str, b: &str, lo, hi| SeamRange { a: a.into(), b: b.into(), lo, hi };
        // PC-A: top third of the shared 900; A-B: its lower half
        r.cfg.layout.set_ranges(&[seam(PC_ID, "a", 0.0, 1.0 / 3.0), seam("a", "b", 0.5, 1.0)]);
        // PC side: a wall at y=450, open at y=200
        r.handle(Input::MouseMove { x: 1000, y: 450 }, 1000);
        assert!(!r.handle(Input::MouseMove { x: 1919, y: 450 }, 1000).swallow);
        assert_eq!(r.target(), Target::Local);
        // sliding up along the edge crosses where the open part starts
        assert!(!r.handle(Input::MouseMove { x: 1919, y: 302 }, 1001).swallow);
        assert!(r.handle(Input::MouseMove { x: 1919, y: 299 }, 1002).swallow);
        assert_eq!(r.remote_screen(), Some(1));
        // Device side: the model on A with the exits of the same layout
        let mut m = Receiver::new(ReceiverConfig::default(), Bounds { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 });
        m.set_accepting(true);
        let exits = r.layout().exits(1, |_| true);
        let mut push = |y: f64, dx: i16| {
            m.set_exits(Some(exits.clone()));
            m.handle(Msg::Enter { screen: 1, edge: Edge::Left, pos: (y / 899.0 * 65535.0) as u16, warp: true }, 0, (0.0, 0.0));
            m.handle(Msg::MouseMove { dx, dy: 0 }, 1, (0.0, 0.0)).reply
        };
        assert!(push(450.0, -50).is_empty());
        assert!(push(200.0, 3000).is_empty());
        let to_b = push(600.0, 3000);
        let to_pc = push(200.0, -50);
        let ret = |v: &[Msg]| match v { [Msg::Returned { edge, pos }] => (*edge, *pos), _ => panic!("{v:?}") };
        let (edge, pos) = ret(&to_b);
        r.handle(Input::RemoteReturned { edge, pos }, 1100);
        assert_eq!(r.remote_screen(), Some(2));
        r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 1000 }, 1150);
        assert_eq!(r.remote_screen(), Some(2), "wall from B's side");
        r.handle(Input::RemoteReturned { edge: Edge::Left, pos: 60000 }, 1200);
        assert_eq!(r.remote_screen(), Some(1));
        let (edge, pos) = ret(&to_pc);
        r.handle(Input::RemoteReturned { edge, pos }, 1300);
        assert_eq!(r.target(), Target::Local);
    }

    #[test]
    fn arrangement_top_half_and_offline_devices() {
        let mut r = three_devices();
        // top edge, left half: nothing; right half: device C
        r.handle(Input::MouseMove { x: 500, y: 300 }, 1000);
        r.handle(Input::MouseMove { x: 500, y: 0 }, 1000);
        assert_eq!(r.target(), Target::Local);
        r.handle(Input::MouseMove { x: 1440, y: 300 }, 1000);
        let d = r.handle(Input::MouseMove { x: 1440, y: 0 }, 1000);
        assert!(matches!(sent(&d)[..], [Msg::Enter { screen: 3, edge: Edge::Bottom, pos, .. }] if (pos as i32 - 65535 / 3).abs() < 200));
        // C back down at its middle (x = 960 + 720) -> PC top edge at x=1680
        let d = r.handle(Input::RemoteReturned { edge: Edge::Bottom, pos: 32768 }, 1100);
        assert!(d.actions.iter().any(|a| matches!(a, Action::ShowCursorAt { x, y: 2 } if (*x - 1680).abs() <= 1)));
        // Device A offline: the right edge does nothing
        r.handle(Input::ScreenOnline { screen: 1, online: false }, 2000);
        r.handle(Input::MouseMove { x: 1000, y: 450 }, 3000);
        r.handle(Input::MouseMove { x: 1919, y: 450 }, 3000);
        assert_eq!(r.target(), Target::Local);
        // the hotkey goes to the last device used (C), and C dropping returns local
        let d = r.handle(Input::Toggle, 3100);
        assert!(matches!(sent(&d)[..], [Msg::Enter { screen: 3, warp: false, .. }]));
        r.handle(Input::ScreenOnline { screen: 3, online: false }, 3200);
        assert_eq!(r.target(), Target::Local);
    }

    /// Push the pointer against the right edge, where device 1 is.
    fn push_right(r: &mut Router, t: u64) -> Target {
        r.handle(Input::MouseMove { x: 1000, y: 450 }, t);
        r.handle(Input::MouseMove { x: 1919, y: 450 }, t);
        r.target()
    }

    #[test]
    fn a_silent_adapter_returns_the_input_and_blocks_the_edge() {
        let mut r = router();
        to_remote_by_edge(&mut r);
        key(&mut r, u::A, KeyAction::Down);
        let d = r.handle(Input::AdapterSilent, 2000);
        assert_eq!(r.target(), Target::Local);
        assert!(d.actions.contains(&Action::TargetChanged { target: Target::Local, reason: Reason::AdapterSilent }));
        assert!(key(&mut r, u::A, KeyAction::Up).swallow, "its key-down went to the device");
        assert_eq!(push_right(&mut r, 3000), Target::Local);
        assert_eq!(r.doubtful().collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn a_sign_of_life_opens_the_edge() {
        let mut r = router();
        r.handle(Input::AdapterSilent, 1000);
        r.handle(Input::DeviceAnswered { screen: 1 }, 2000);
        assert_eq!(push_right(&mut r, 3000), Target::Remote);
    }

    #[test]
    fn a_reconnect_opens_the_edge_but_still_connected_does_not() {
        let mut r = router();
        r.handle(Input::AdapterSilent, 1000);
        // Windows repeats that it is connected: no news
        r.handle(Input::ScreenOnline { screen: 1, online: true }, 1500);
        assert_eq!(push_right(&mut r, 2000), Target::Local);
        r.handle(Input::ScreenOnline { screen: 1, online: false }, 2500);
        r.handle(Input::ScreenOnline { screen: 1, online: true }, 2600);
        assert_eq!(push_right(&mut r, 3000), Target::Remote);
    }

    #[test]
    fn the_switch_hotkey_enters_a_doubtful_device_and_opens_its_edge() {
        let mut r = router();
        r.handle(Input::AdapterSilent, 1000);
        r.handle(Input::Toggle, 2000);
        assert_eq!(r.target(), Target::Remote);
        r.handle(Input::Toggle, 3000);
        assert_eq!(push_right(&mut r, 4000), Target::Remote);
        // the next time-out counts again
        r.handle(Input::AdapterSilent, 5000);
        assert_eq!(push_right(&mut r, 6000), Target::Local);
    }

    #[test]
    fn each_device_must_answer_for_itself() {
        let mut r = three_devices();
        r.handle(Input::ScreenOnline { screen: 2, online: false }, 500);
        r.handle(Input::AdapterSilent, 1000);
        assert_eq!(r.doubtful().collect::<Vec<_>>(), [1, 3], "2 was offline: connecting later is a sign of life");
        r.handle(Input::DeviceAnswered { screen: 3 }, 1500);
        assert_eq!(push_right(&mut r, 2000), Target::Local);
        r.handle(Input::MouseMove { x: 1440, y: 300 }, 3000);
        r.handle(Input::MouseMove { x: 1440, y: 0 }, 3000);
        assert_eq!(r.remote_screen(), Some(3));
    }

    #[test]
    fn a_new_router_keeps_the_doubt_by_device() {
        let mut old = three_devices();
        old.handle(Input::AdapterSilent, 0);
        old.handle(Input::DeviceAnswered { screen: 1 }, 0);
        let mut new = three_devices();
        new.cfg.layout.screens.remove(1); // "a" was forgotten: b, c move up
        new.keep_doubtful(&old);
        assert_eq!(new.doubtful().collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn the_pointer_does_not_cross_from_a_device_to_a_doubtful_one() {
        let mut r = three_devices();
        r.handle(Input::AdapterSilent, 500);
        r.handle(Input::DeviceAnswered { screen: 1 }, 600);
        assert_eq!(push_right(&mut r, 1000), Target::Remote);
        r.handle(Input::RemoteReturned { edge: Edge::Right, pos: 10000 }, 1100);
        assert_eq!(r.remote_screen(), Some(1), "stays");
    }
}
