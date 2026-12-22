//! Screen arrangement: this PC and the paired Macs as rectangles in one
//! plane, like macOS's display arrangement. Units: the PC's logical pixels
//! and the Macs' points (both are "about the size of a point").
//!
//! The pointer crosses from one screen to another where the two share an
//! edge segment: the facing edges lie on the same line and their spans
//! overlap. Everywhere else the pointer stops at the edge.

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
    /// None = this PC; otherwise the Mac's device id.
    pub id: Option<String>,
    pub rect: LRect,
    /// Connected right now (this PC always is).
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// `screens[0]` is this PC.
    pub screens: Vec<Screen>,
    /// Pairs of Macs (device ids, either order) whose shared edge the person
    /// switched off: the pointer does not cross there.
    pub cut: Vec<(String, String)>,
}

/// Edges closer than this (layout units) count as touching.
pub const TOUCH: f64 = 1.0;

/// Index of this PC in `Layout::screens`.
pub const PC: usize = 0;

const EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

impl Layout {
    /// The PC at the origin and one Mac of the same size beyond `edge`.
    pub fn single(pc_w: f64, pc_h: f64, mac_w: f64, mac_h: f64, edge: Edge) -> Layout {
        let mut l = Layout::pc_only(pc_w, pc_h);
        let rect = l.free_spot(mac_w, mac_h, edge);
        l.screens.push(Screen { id: Some("mac".into()), rect, online: true });
        l
    }

    pub fn pc_only(pc_w: f64, pc_h: f64) -> Layout {
        Layout { screens: vec![Screen { id: None, rect: LRect { x: 0.0, y: 0.0, w: pc_w, h: pc_h }, online: true }], cut: Vec::new() }
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.screens.iter().position(|s| s.id.as_deref() == Some(id))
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
        self.shared(from, |i| ok(i) && !self.is_cut(from, i))
    }

    /// Like `exits`, without looking at cut edges.
    fn shared(&self, from: usize, ok: impl Fn(usize) -> bool) -> Vec<(Edge, f64, f64)> {
        let mut v = Vec::new();
        let Some(a) = self.screens.get(from).map(|s| s.rect) else { return v };
        for e in EDGES {
            let line = a.edge_line(e);
            let (alo, ahi) = a.span(e);
            let len = ahi - alo;
            if len <= 0.0 {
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
                    v.push((e, (lo - alo) / len, (hi - alo) / len));
                }
            }
        }
        v
    }

    /// Indices of Macs the pointer cannot reach from the PC (through any
    /// chain of shared edges, ignoring who is online).
    pub fn unreachable(&self) -> Vec<usize> {
        let mut seen = vec![false; self.screens.len()];
        let mut stack = vec![PC];
        seen[PC] = true;
        while let Some(i) = stack.pop() {
            for j in 0..self.screens.len() {
                if !seen[j] && !self.exits(i, |k| k == j).is_empty() {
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

    fn mac(id: &str, x: f64, y: f64, w: f64, h: f64) -> Screen {
        Screen { id: Some(id.into()), rect: LRect { x, y, w, h }, online: true }
    }

    #[test]
    fn single_mac_to_the_right() {
        let l = Layout::single(1920.0, 1080.0, 1512.0, 982.0, Edge::Right);
        assert_eq!(l.screens[1].rect, LRect { x: 1920.0, y: 0.0, w: 1512.0, h: 982.0 });
        // middle of the PC's right edge lands at y=540 on the Mac
        let (i, e, f) = l.neighbor(PC, Edge::Right, 540.0).unwrap();
        assert_eq!((i, e), (1, Edge::Left));
        assert_eq!(f, LRect { x: 0.0, y: 0.0, w: 1.0, h: 982.0 }.frac(Edge::Left, 540.0));
        // below the Mac's bottom: nothing there
        assert!(l.neighbor(PC, Edge::Right, 1000.0).is_none());
        // back from the Mac's left edge
        assert_eq!(l.neighbor(1, Edge::Left, 100.0).map(|n| (n.0, n.1)), Some((PC, Edge::Right)));
        assert!(l.neighbor(1, Edge::Right, 100.0).is_none());
    }

    #[test]
    fn a_cut_edge_between_two_macs_stops_the_pointer() {
        // PC, Mac A to its right, Mac B below A (touching A only).
        let mut l = Layout::pc_only(1920.0, 1080.0);
        l.screens.push(mac("a", 1920.0, -400.0, 1440.0, 900.0));
        l.screens.push(mac("b", 1920.0, 500.0, 1440.0, 900.0));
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

    #[test]
    fn half_screen_offsets_and_mac_next_to_mac() {
        // PC 1920x1080; Mac A to the left, shifted half a screen down;
        // Mac B left of A; Mac C above the PC's right half.
        let mut l = Layout::pc_only(1920.0, 1080.0);
        l.screens.push(mac("a", -1440.0, 450.0, 1440.0, 900.0));
        l.screens.push(mac("b", -2880.0, 450.0, 1440.0, 900.0));
        l.screens.push(mac("c", 960.0, -900.0, 1440.0, 900.0));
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
        l.screens.push(mac("lost", 5000.0, 5000.0, 100.0, 100.0));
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
