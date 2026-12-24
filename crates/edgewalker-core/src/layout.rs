//! Screen arrangement: this PC and the paired devices as rectangles in one
//! plane, like macOS's display arrangement. Units: the PC's logical pixels
//! and the devices' points (both are "about the size of a point").
//!
//! The pointer crosses from one screen to another where the two share an
//! edge segment: the facing edges lie on the same line and their spans
//! overlap. Everywhere else the pointer stops at the edge. The crossing
//! between two screens can be shortened to a part of the stretch they share.

use serde::{Deserialize, Serialize};

use crate::protocol::Edge;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl LRect {
    /// Coordinate of the line an edge lies on.
    pub fn edge_line(&self, e: Edge) -> f64 {
        match e {
            Edge::Left => self.x,
            Edge::Right => self.x + self.w,
            Edge::Top => self.y,
            Edge::Bottom => self.y + self.h,
        }
    }

    /// Extent of an edge along its own direction.
    pub fn span(&self, e: Edge) -> (f64, f64) {
        match e {
            Edge::Left | Edge::Right => (self.y, self.y + self.h),
            Edge::Top | Edge::Bottom => (self.x, self.x + self.w),
        }
    }

    /// Position along edge `e` for a fraction 0..=65535.
    pub fn along(&self, e: Edge, frac: u16) -> f64 {
        let (lo, hi) = self.span(e);
        lo + (hi - lo) * frac as f64 / 65535.0
    }

    /// Fraction 0..=65535 of position `t` along edge `e`.
    pub fn frac(&self, e: Edge, t: f64) -> u16 {
        let (lo, hi) = self.span(e);
        if hi <= lo {
            return 0;
        }
        (((t - lo) / (hi - lo)).clamp(0.0, 1.0) * 65535.0).round() as u16
    }

    pub fn overlaps(&self, o: &LRect) -> bool {
        self.x < o.x + o.w - TOUCH && o.x < self.x + self.w - TOUCH && self.y < o.y + o.h - TOUCH && o.y < self.y + self.h - TOUCH
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    /// None = this PC; otherwise the device's id.
    pub id: Option<String>,
    pub rect: LRect,
    /// Connected right now (this PC always is).
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// `screens[0]` is this PC.
    pub screens: Vec<Screen>,
    /// Pairs of devices (device ids, either order) whose shared edge the person
    /// switched off: the pointer does not cross there.
    pub cut: Vec<(String, String)>,
    /// Shortened crossings, already fitted to the shared stretches
    /// (see `set_ranges`).
    ranges: Vec<SeamRange>,
}

/// The part of the stretch shared by two screens through which the pointer
/// crosses, in both directions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SeamRange {
    /// The two screens (either order): a device id or `PC_ID`.
    pub a: String,
    pub b: String,
    /// Fractions 0..=1 of the shared stretch, in the direction of increasing
    /// x or y, so they mean the same seen from either screen.
    pub lo: f64,
    pub hi: f64,
}

impl Default for SeamRange {
    fn default() -> Self {
        SeamRange { a: String::new(), b: String::new(), lo: 0.0, hi: 1.0 }
    }
}

impl SeamRange {
    pub fn is_pair(&self, a: &str, b: &str) -> bool {
        (self.a == a && self.b == b) || (self.a == b && self.b == a)
    }
}

/// This PC in a `SeamRange`. Device ids come from Windows
/// (`BluetoothLE#...`) and never look like this.
pub const PC_ID: &str = "@this-pc";

/// A crossing is never shorter than this fraction of the shared stretch,
/// nor than this many layout units (or the whole stretch if that is less).
pub const MIN_CROSSING: f64 = 0.1;
pub const MIN_CROSSING_UNITS: f64 = 48.0;

/// `lo..hi` made valid for a shared stretch of `len` layout units: inside
/// 0..=1 and not below the minimum length. None = the whole stretch.
fn fit_range(len: f64, lo: f64, hi: f64) -> Option<(f64, f64)> {
    const END: f64 = 0.001; // this close to an end counts as the end
    let min = MIN_CROSSING.max(MIN_CROSSING_UNITS / len).min(1.0);
    let (mut lo, mut hi) = (lo.clamp(0.0, 1.0), hi.clamp(0.0, 1.0));
    if hi - lo < min {
        lo = lo.min(1.0 - min);
        hi = lo + min;
    }
    if lo < END {
        lo = 0.0;
    }
    if hi > 1.0 - END {
        hi = 1.0;
    }
    (lo > 0.0 || hi < 1.0).then_some((lo, hi))
}

/// A stretch of one screen's edge shared with screen `with`, layout units.
struct Shared {
    with: usize,
    edge: Edge,
    lo: f64,
    hi: f64,
}

/// Edges closer than this (layout units) count as touching.
pub const TOUCH: f64 = 1.0;

/// Index of this PC in `Layout::screens`.
pub const PC: usize = 0;

const EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

impl Layout {
    /// The PC at the origin and one device of the same size beyond `edge`.
    pub fn single(pc_w: f64, pc_h: f64, device_w: f64, device_h: f64, edge: Edge) -> Layout {
        let mut l = Layout::pc_only(pc_w, pc_h);
        let rect = l.free_spot(device_w, device_h, edge);
        l.screens.push(Screen { id: Some("device".into()), rect, online: true });
        l
    }

    pub fn pc_only(pc_w: f64, pc_h: f64) -> Layout {
        Layout { screens: vec![Screen { id: None, rect: LRect { x: 0.0, y: 0.0, w: pc_w, h: pc_h }, online: true }], cut: Vec::new(), ranges: Vec::new() }
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.screens.iter().position(|s| s.id.as_deref() == Some(id))
    }

    /// Like `index_of`, also taking `PC_ID` for this PC.
    fn index_of_key(&self, key: &str) -> Option<usize> {
        if key == PC_ID { Some(PC) } else { self.index_of(key) }
    }

    fn key_of(&self, i: usize) -> Option<&str> {
        if i == PC { Some(PC_ID) } else { self.screens.get(i)?.id.as_deref() }
    }

    /// Take over the shortened crossings of `ranges` whose screens touch.
    /// Call it once all screens are in place: the minimum length depends on
    /// how much they share.
    pub fn set_ranges(&mut self, ranges: &[SeamRange]) {
        self.ranges = ranges.iter().filter_map(|r| self.fitted(&r.a, &r.b, r.lo, r.hi).ok().flatten()).collect();
    }

    pub fn ranges(&self) -> &[SeamRange] {
        &self.ranges
    }

    /// The crossing `lo..hi` between screens `a` and `b` as it would apply
    /// here. Ok(None) = the whole shared stretch; Err = not a valid request
    /// (unknown screens, not touching, bad numbers).
    pub fn fitted(&self, a: &str, b: &str, lo: f64, hi: f64) -> Result<Option<SeamRange>, ()> {
        let (Some(i), Some(j)) = (self.index_of_key(a), self.index_of_key(b)) else { return Err(()) };
        let len = self.shared(i, |k| k == j).first().map(|s| s.hi - s.lo).ok_or(())?;
        if !(lo.is_finite() && hi.is_finite() && lo < hi) {
            return Err(());
        }
        Ok(fit_range(len, lo, hi).map(|(lo, hi)| SeamRange { a: a.into(), b: b.into(), lo, hi }))
    }

    /// The part of the stretch `lo..hi` (layout units, shared by screens `i`
    /// and `j`) through which the pointer crosses. Every crossing decision
    /// goes through here.
    fn crossing(&self, i: usize, j: usize, lo: f64, hi: f64) -> (f64, f64) {
        let (Some(a), Some(b)) = (self.key_of(i), self.key_of(j)) else { return (lo, hi) };
        match self.ranges.iter().find(|r| r.is_pair(a, b)) {
            Some(r) => (if r.lo > 0.0 { lo + (hi - lo) * r.lo } else { lo }, if r.hi < 1.0 { lo + (hi - lo) * r.hi } else { hi }),
            None => (lo, hi),
        }
    }

    /// True when the edge between screens `i` and `j` was switched off.
    pub fn is_cut(&self, i: usize, j: usize) -> bool {
        let (Some(a), Some(b)) = (self.screens.get(i).and_then(|s| s.id.as_deref()), self.screens.get(j).and_then(|s| s.id.as_deref())) else {
            return false;
        };
        self.cut.iter().any(|(x, y)| (x == a && y == b) || (x == b && y == a))
    }

    /// True when screens `i` and `j` share an edge segment (cut or not).
    pub fn touching(&self, i: usize, j: usize) -> bool {
        !self.shared(i, |k| k == j).is_empty()
    }

    pub fn online(&self, i: usize) -> bool {
        self.screens.get(i).is_some_and(|s| s.online)
    }

    /// A place for a new screen of size `w` x `h`: beyond the outermost
    /// screen in direction `edge`, aligned with the PC's top (or left).
    pub fn free_spot(&self, w: f64, h: f64, edge: Edge) -> LRect {
        let r = |s: &Screen| s.rect;
        let max_x = self.screens.iter().map(|s| r(s).x + r(s).w).fold(f64::MIN, f64::max);
        let min_x = self.screens.iter().map(|s| r(s).x).fold(f64::MAX, f64::min);
        let max_y = self.screens.iter().map(|s| r(s).y + r(s).h).fold(f64::MIN, f64::max);
        let min_y = self.screens.iter().map(|s| r(s).y).fold(f64::MAX, f64::min);
        let pc = self.screens[PC].rect;
        // Next to the outermost screen on that side, in the PC's row/column.
        let row = |want_x: f64| {
            // the screen in the PC's row that ends (or starts) at the far side
            LRect { x: want_x, y: pc.y, w, h }
        };
        match edge {
            Edge::Right => {
                let x = self.screens.iter().filter(|s| (s.rect.y - pc.y).abs() < TOUCH).map(|s| s.rect.x + s.rect.w).fold(pc.x + pc.w, f64::max);
                let c = row(x);
                if self.screens.iter().any(|s| s.rect.overlaps(&c)) { LRect { x: max_x, y: pc.y, w, h } } else { c }
            }
            Edge::Left => {
                let x = self.screens.iter().filter(|s| (s.rect.y - pc.y).abs() < TOUCH).map(|s| s.rect.x).fold(pc.x, f64::min) - w;
                let c = row(x);
                if self.screens.iter().any(|s| s.rect.overlaps(&c)) { LRect { x: min_x - w, y: pc.y, w, h } } else { c }
            }
            Edge::Top => LRect { x: pc.x, y: min_y - h, w, h },
            Edge::Bottom => LRect { x: pc.x, y: max_y, w, h },
        }
    }

    /// Leaving screen `from` through `edge` at position `t` (layout units
    /// along that edge): the screen entered, its entry edge and the
    /// fraction along that edge. None = nothing there (offline or not).
    pub fn neighbor(&self, from: usize, edge: Edge, t: f64) -> Option<(usize, Edge, u16)> {
        let a = self.screens.get(from)?.rect;
        let line = a.edge_line(edge);
        let entry = edge.opposite();
        let mut best: Option<(usize, f64)> = None;
        for (i, s) in self.screens.iter().enumerate() {
            if i == from || self.is_cut(from, i) {
                continue;
            }
            let b = s.rect;
            if (b.edge_line(entry) - line).abs() > TOUCH {
                continue;
            }
            let (lo, hi) = b.span(entry);
            let (alo, ahi) = a.span(edge);
            let (slo, shi) = (lo.max(alo), hi.min(ahi));
            let (clo, chi) = self.crossing(from, i, slo, shi);
            // A shortened end is exact (only float noise allowed), so this
            // agrees with `exits`; the slack below is for the screens' ends.
            if (clo > slo && t < clo - 1e-6) || (chi < shi && t > chi + 1e-6) {
                continue;
            }
            // distance outside the span (0 = inside); allows a hair of slack
            let miss = if t < lo { lo - t } else if t > hi { t - hi } else { 0.0 };
            if miss <= 0.5 && best.is_none_or(|(_, m)| miss < m) {
                best = Some((i, miss));
            }
        }
        best.map(|(i, _)| (i, entry, self.screens[i].rect.frac(entry, t)))
    }

    /// Where the pointer may leave screen `from`: per edge, the ranges
    /// (fractions 0..=1 of that edge) shared with a screen that `ok` allows.
    pub fn exits(&self, from: usize, ok: impl Fn(usize) -> bool) -> Vec<(Edge, f64, f64)> {
        let Some(a) = self.screens.get(from).map(|s| s.rect) else { return Vec::new() };
        self.shared(from, |i| ok(i) && !self.is_cut(from, i))
            .into_iter()
            .map(|s| {
                let (alo, ahi) = a.span(s.edge);
                let (lo, hi) = self.crossing(from, s.with, s.lo, s.hi);
                (s.edge, (lo - alo) / (ahi - alo), (hi - alo) / (ahi - alo))
            })
            .collect()
    }

    /// The stretches of `from`'s edges shared with the screens `ok` allows,
    /// without looking at cut or shortened crossings.
    fn shared(&self, from: usize, ok: impl Fn(usize) -> bool) -> Vec<Shared> {
        let mut v = Vec::new();
        let Some(a) = self.screens.get(from).map(|s| s.rect) else { return v };
        for e in EDGES {
            let line = a.edge_line(e);
            let (alo, ahi) = a.span(e);
            if ahi <= alo {
                continue;
            }
            for (i, s) in self.screens.iter().enumerate() {
                if i == from || !ok(i) {
                    continue;
                }
                let b = s.rect;
                if (b.edge_line(e.opposite()) - line).abs() > TOUCH {
                    continue;
                }
                let (blo, bhi) = b.span(e.opposite());
                let (lo, hi) = (alo.max(blo), ahi.min(bhi));
                if hi - lo >= TOUCH {
                    v.push(Shared { with: i, edge: e, lo, hi });
                }
            }
        }
        v
    }

    /// Indices of devices the pointer cannot reach from the PC (through any
    /// chain of shared edges, ignoring who is online).
    pub fn unreachable(&self) -> Vec<usize> {
        self.not_linked(|i, j| !self.exits(i, |k| k == j).is_empty())
    }

    /// True for a device placed away from the others: no chain of touching
    /// screens (switched-off crossings count as touching) leads to the PC.
    pub fn detached(&self, i: usize) -> bool {
        self.not_linked(|i, j| self.touching(i, j)).contains(&i)
    }

    fn not_linked(&self, link: impl Fn(usize, usize) -> bool) -> Vec<usize> {
        let mut seen = vec![false; self.screens.len()];
        let mut stack = vec![PC];
        seen[PC] = true;
        while let Some(i) = stack.pop() {
            for j in 0..self.screens.len() {
                if !seen[j] && link(i, j) {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        (0..self.screens.len()).filter(|i| !seen[*i]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, x: f64, y: f64, w: f64, h: f64) -> Screen {
        Screen { id: Some(id.into()), rect: LRect { x, y, w, h }, online: true }
    }

    #[test]
    fn single_device_to_the_right() {
        let l = Layout::single(1920.0, 1080.0, 1512.0, 982.0, Edge::Right);
        assert_eq!(l.screens[1].rect, LRect { x: 1920.0, y: 0.0, w: 1512.0, h: 982.0 });
        // middle of the PC's right edge lands at y=540 on the device
        let (i, e, f) = l.neighbor(PC, Edge::Right, 540.0).unwrap();
        assert_eq!((i, e), (1, Edge::Left));
        assert_eq!(f, LRect { x: 0.0, y: 0.0, w: 1.0, h: 982.0 }.frac(Edge::Left, 540.0));
        // below the device's bottom: nothing there
        assert!(l.neighbor(PC, Edge::Right, 1000.0).is_none());
        // back from the device's left edge
        assert_eq!(l.neighbor(1, Edge::Left, 100.0).map(|n| (n.0, n.1)), Some((PC, Edge::Right)));
        assert!(l.neighbor(1, Edge::Right, 100.0).is_none());
    }

    #[test]
    fn a_cut_edge_between_two_devices_stops_the_pointer() {
        // PC, device A to its right, device B below A (touching A only).
        let mut l = Layout::pc_only(1920.0, 1080.0);
        l.screens.push(device("a", 1920.0, -400.0, 1440.0, 900.0));
        l.screens.push(device("b", 1920.0, 500.0, 1440.0, 900.0));
        assert_eq!(l.neighbor(1, Edge::Bottom, 2500.0).map(|n| n.0), Some(2));
        assert!(l.touching(1, 2));
        l.cut.push(("b".into(), "a".into()));
        assert!(l.is_cut(1, 2) && l.is_cut(2, 1));
        assert!(l.neighbor(1, Edge::Bottom, 2500.0).is_none());
        assert!(l.neighbor(2, Edge::Top, 2500.0).is_none());
        assert!(l.exits(1, |_| true).iter().all(|e| e.0 != Edge::Bottom));
        assert!(l.touching(1, 2));
        // the PC still reaches both
        assert_eq!(l.neighbor(PC, Edge::Right, 0.0).map(|n| n.0), Some(1));
        assert_eq!(l.neighbor(PC, Edge::Right, 1000.0).map(|n| n.0), Some(2));
        assert!(l.unreachable().is_empty());
    }

    fn range(a: &str, b: &str, lo: f64, hi: f64) -> SeamRange {
        SeamRange { a: a.into(), b: b.into(), lo, hi }
    }

    /// From `i` through `e` to `j` the pointer passes only at `lo..=hi`
    /// (layout units), and `neighbor` and `exits` say the same.
    fn crosses_only(l: &Layout, i: usize, e: Edge, j: usize, lo: f64, hi: f64) {
        let ex: Vec<_> = l.exits(i, |k| k == j).into_iter().filter(|x| x.0 == e).collect();
        assert_eq!(ex.len(), 1);
        let (alo, ahi) = l.screens[i].rect.span(e);
        for (t, inside) in [(lo - 1.0, false), (lo - 0.01, false), (lo, true), ((lo + hi) / 2.0, true), (hi, true), (hi + 0.01, false), (hi + 1.0, false)] {
            let n = l.neighbor(i, e, t);
            assert_eq!(n.map(|n| n.0), inside.then_some(j), "neighbor from {i} at {t}");
            if let Some((_, entry, f)) = n {
                assert_eq!(f, l.screens[j].rect.frac(entry, t), "same physical point");
            }
            let f = (t - alo) / (ahi - alo);
            assert_eq!(f >= ex[0].1 - 1e-9 && f <= ex[0].2 + 1e-9, inside, "exits from {i} at {t}");
        }
    }

    #[test]
    fn shortened_crossing_between_pc_and_device() {
        // Every side, with the device offset so only part of each edge is shared.
        for (e, x, y, seg) in [
            (Edge::Right, 1920.0, 300.0, (300.0, 1080.0)),
            (Edge::Left, -1440.0, -200.0, (0.0, 700.0)),
            (Edge::Top, 960.0, -900.0, (960.0, 1920.0)),
            (Edge::Bottom, -240.0, 1080.0, (0.0, 1200.0)),
        ] {
            let mut l = Layout::pc_only(1920.0, 1080.0);
            l.screens.push(device("a", x, y, 1440.0, 900.0));
            l.set_ranges(&[range("a", PC_ID, 0.25, 0.5)]);
            let len = seg.1 - seg.0;
            let (lo, hi) = (seg.0 + len * 0.25, seg.0 + len * 0.5);
            crosses_only(&l, PC, e, 1, lo, hi);
            crosses_only(&l, 1, e.opposite(), PC, lo, hi);
            assert!(l.unreachable().is_empty());
        }
    }

    #[test]
    fn shortened_crossing_between_devices_with_a_cut() {
        // B is right of A, 450 lower: they share y 450..900.
        let mut l = Layout::pc_only(1920.0, 1080.0);
        l.screens.push(device("a", 1920.0, 0.0, 1440.0, 900.0));
        l.screens.push(device("b", 3360.0, 450.0, 1440.0, 900.0));
        l.set_ranges(&[range("b", "a", 1.0 / 3.0, 2.0 / 3.0)]);
        crosses_only(&l, 1, Edge::Right, 2, 600.0, 750.0);
        crosses_only(&l, 2, Edge::Left, 1, 600.0, 750.0);
        // the other crossing keeps its full length
        assert_eq!(l.exits(PC, |_| true), vec![(Edge::Right, 0.0, 900.0 / 1080.0)]);
        // switched off wins; the range is back once it is on again
        l.cut.push(("a".into(), "b".into()));
        assert!(l.neighbor(1, Edge::Right, 700.0).is_none());
        assert!(l.exits(2, |k| k == 1).is_empty());
        assert_eq!(l.unreachable(), vec![2]);
        assert!(!l.detached(2), "touches, only switched off");
        let mut away = l.clone();
        away.screens[2].rect.x += 300.0;
        assert!(away.detached(2) && !away.detached(1) && !away.detached(PC));
        l.cut.clear();
        crosses_only(&l, 1, Edge::Right, 2, 600.0, 750.0);
    }

    #[test]
    fn a_wall_does_not_block_the_screen_next_to_it() {
        // A over B, both right of the PC; the PC-A crossing is its top half.
        let mut l = Layout::pc_only(1920.0, 1080.0);
        l.screens.push(device("a", 1920.0, 0.0, 1440.0, 500.0));
        l.screens.push(device("b", 1920.0, 500.0, 1440.0, 500.0));
        l.set_ranges(&[range(PC_ID, "a", 0.0, 0.5)]);
        for (t, to) in [(0.0, Some(1)), (250.0, Some(1)), (260.0, None), (498.0, None), (500.0, Some(2)), (1000.0, Some(2))] {
            assert_eq!(l.neighbor(PC, Edge::Right, t).map(|n| n.0), to, "at {t}");
        }
    }

    #[test]
    fn a_crossing_has_a_minimum_length() {
        assert_eq!(fit_range(1000.0, 0.5, 0.501), Some((0.5, 0.6)));
        assert_eq!(fit_range(1000.0, 0.99, 1.0), Some((0.9, 1.0)));
        assert_eq!(fit_range(1000.0, 0.8, 0.2), Some((0.8, 0.9)));
        assert_eq!(fit_range(96.0, 0.0, 0.1), Some((0.0, 0.5)), "at least 48 units");
        assert_eq!(fit_range(40.0, 0.4, 0.5), None, "too little shared to shorten");
        assert_eq!(fit_range(1000.0, -3.0, 0.4), Some((0.0, 0.4)));
        assert_eq!(fit_range(1000.0, 0.0005, 0.9999), None, "whole");
    }

    #[test]
    fn half_screen_offsets_and_device_next_to_device() {
        // PC 1920x1080; device A to the left, shifted half a screen down;
        // device B left of A; device C above the PC's right half.
        let mut l = Layout::pc_only(1920.0, 1080.0);
        l.screens.push(device("a", -1440.0, 450.0, 1440.0, 900.0));
        l.screens.push(device("b", -2880.0, 450.0, 1440.0, 900.0));
        l.screens.push(device("c", 960.0, -900.0, 1440.0, 900.0));
        // PC left edge at y=300 is above A: blocked; at y=600 enters A
        assert!(l.neighbor(PC, Edge::Left, 300.0).is_none());
        let (i, e, f) = l.neighbor(PC, Edge::Left, 600.0).unwrap();
        assert_eq!((i, e), (1, Edge::Right));
        assert_eq!(f, l.screens[1].rect.frac(Edge::Right, 600.0));
        // A -> B, B has no way further left
        assert_eq!(l.neighbor(1, Edge::Left, 800.0).map(|n| n.0), Some(2));
        assert!(l.neighbor(2, Edge::Left, 800.0).is_none());
        // PC top edge: left half nothing, right half C
        assert!(l.neighbor(PC, Edge::Top, 500.0).is_none());
        assert_eq!(l.neighbor(PC, Edge::Top, 1500.0).map(|n| (n.0, n.1)), Some((3, Edge::Bottom)));
        // C's bottom edge: shared with the PC only over x 960..1920
        let ex = l.exits(3, |_| true);
        assert_eq!(ex, vec![(Edge::Bottom, 0.0, 960.0 / 1440.0)]);
        // A exits: right edge to the PC over its top 630 of 900 (450..1080), left edge to B fully
        let ex = l.exits(1, |_| true);
        assert!(ex.contains(&(Edge::Left, 0.0, 1.0)));
        assert!(ex.contains(&(Edge::Right, 0.0, 630.0 / 900.0)));
        // offline screens are not exits when asked
        assert!(!l.exits(1, |i| i != 2).iter().any(|e| e.0 == Edge::Left));
        assert!(l.unreachable().is_empty());
        l.screens.push(device("lost", 5000.0, 5000.0, 100.0, 100.0));
        assert_eq!(l.unreachable(), vec![4]);
    }

    #[test]
    fn free_spots_chain_outwards() {
        let mut l = Layout::pc_only(1920.0, 1080.0);
        let a = l.free_spot(1512.0, 982.0, Edge::Right);
        assert_eq!(a.x, 1920.0);
        l.screens.push(Screen { id: Some("a".into()), rect: a, online: true });
        let b = l.free_spot(1512.0, 982.0, Edge::Right);
        assert_eq!(b.x, 1920.0 + 1512.0);
        let c = l.free_spot(1000.0, 800.0, Edge::Left);
        assert_eq!((c.x, c.y), (-1000.0, 0.0));
        let d = l.free_spot(1000.0, 800.0, Edge::Top);
        assert_eq!((d.x, d.y), (0.0, -800.0));
    }
}
