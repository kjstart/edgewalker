//! Standard Bluetooth HID (HID over GATT) reports for driving a device that runs
//! no Edgewalker software.
//!
//! The pointer is sent as an **absolute** position by default: the controller
//! runs the [`crate::receiver::Receiver`] state machine locally as a model of
//! the device screen, so it always knows where the device pointer is and detects the
//! return edge itself. A relative-mouse report is also declared as a fallback
//! (`PointerMode::Relative`), in which case the model is only an estimate
//! (the device applies its own acceleration).
//!
//! The report descriptor was written from the USB HID 1.11 spec and HID Usage
//! Tables; the keyboard part follows the boot-keyboard layout.

use crate::keymap::media;
use crate::receiver::{Bounds, Inject};

pub const KEYBOARD_REPORT_ID: u8 = 1;
pub const MOUSE_ABS_REPORT_ID: u8 = 2;
pub const MOUSE_REL_REPORT_ID: u8 = 3;
pub const CONSUMER_REPORT_ID: u8 = 4;
pub const ABS_MAX: u16 = 32767;

/// bcdHID 1.11, country 0, flags RemoteWake | NormallyConnectable.
pub const HID_INFORMATION: [u8; 4] = [0x11, 0x01, 0x00, 0x03];

#[rustfmt::skip]
const KEYBOARD_AND_ABS_MOUSE: &[u8] = &[
    // ---- Keyboard, report 1: modifiers, reserved, 6 keys; LED output ----
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x85, KEYBOARD_REPORT_ID,
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02,             // modifier bits
    0x95, 0x01, 0x75, 0x08, 0x81, 0x01,             // reserved byte
    0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05,
    0x91, 0x02,                                     // 5 LED bits
    0x95, 0x01, 0x75, 0x03, 0x91, 0x01,             // LED padding
    0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x26, 0xE7, 0x00,
    0x05, 0x07, 0x19, 0x00, 0x29, 0xE7, 0x81, 0x00, // 6-key array
    0xC0,
    // ---- Mouse, report 2: absolute X/Y ----
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, MOUSE_ABS_REPORT_ID,
    0x09, 0x01, 0xA1, 0x00,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01,
    0x95, 0x05, 0x75, 0x01, 0x81, 0x02,             // 5 buttons
    0x95, 0x01, 0x75, 0x03, 0x81, 0x01,             // padding
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F,
    0x75, 0x10, 0x95, 0x02, 0x81, 0x02,             // X, Y absolute 0..32767
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, // wheel
    0x05, 0x0C, 0x0A, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01,
    0x81, 0x06,                                     // AC Pan (horizontal)
    0xC0, 0xC0,
];

#[rustfmt::skip]
const REL_MOUSE: &[u8] = &[
    // ---- Mouse, report 3: relative X/Y (fallback) ----
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, MOUSE_REL_REPORT_ID,
    0x09, 0x01, 0xA1, 0x00,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01,
    0x95, 0x05, 0x75, 0x01, 0x81, 0x02,
    0x95, 0x01, 0x75, 0x03, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F,
    0x75, 0x10, 0x95, 0x02, 0x81, 0x06,             // dX, dY relative
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
    0x05, 0x0C, 0x0A, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01,
    0x81, 0x06,
    0xC0, 0xC0,
];

#[rustfmt::skip]
const CONSUMER: &[u8] = &[
    // ---- Consumer control, report 4: one 16-bit usage (media keys) ----
    0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, CONSUMER_REPORT_ID,
    0x15, 0x00, 0x26, 0xFF, 0x03, 0x19, 0x00, 0x2A, 0xFF, 0x03,
    0x75, 0x10, 0x95, 0x01, 0x81, 0x00,
    0xC0,
];

/// The HID report descriptor for a pointer mode. `AbsoluteOnly` declares a
/// single (absolute) mouse so buttons, wheel and motion all come from one
/// device; the other modes declare both an absolute and a relative mouse.
pub fn report_map(mode: PointerMode) -> Vec<u8> {
    let mut v = KEYBOARD_AND_ABS_MOUSE.to_vec();
    if mode != PointerMode::AbsoluteOnly {
        v.extend_from_slice(REL_MOUSE);
    }
    v.extend_from_slice(CONSUMER);
    v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerMode {
    /// Absolute motion; buttons/wheel (and drags) on the relative mouse.
    Absolute,
    /// Relative mouse only is used; the controller estimates the position.
    Relative,
    /// Experimental: one absolute mouse carries motion, buttons and wheel
    /// (needs re-pairing when switching to or from it: the report map differs).
    AbsoluteOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// 8 bytes: modifiers, reserved, 6 key usages.
    Keyboard([u8; 8]),
    /// 7 bytes: buttons, X lo/hi, Y lo/hi, wheel, pan.
    MouseAbs([u8; 7]),
    /// 7 bytes: buttons, dX lo/hi, dY lo/hi, wheel, pan.
    MouseRel([u8; 7]),
    /// 2 bytes: Consumer usage of the media key held, 0 = none.
    Consumer([u8; 2]),
}

/// Converts receiver-model injections into HID reports.
pub struct HidState {
    mode: PointerMode,
    bounds: Bounds,
    keys: Vec<u8>,
    /// Media keys held (`keymap::media` codes); the last one is reported.
    media: Vec<u8>,
    /// The device takes the Consumer report. Without it the volume keys go
    /// out as keyboard usages and the other media keys not at all.
    consumer: bool,
    modifiers: u8,
    buttons: u8,
    pos: (f64, f64),
    rel_sent: (f64, f64),
    wheel_acc: (i32, i32),
    invert_wheel: bool,
    /// Keys pressed while 6 others were already down (dropped; counted).
    pub overflow: u64,
}

impl HidState {
    pub fn new(mode: PointerMode, bounds: Bounds, invert_wheel: bool) -> HidState {
        let c = (bounds.x + bounds.w / 2.0, bounds.y + bounds.h / 2.0);
        HidState { mode, bounds, keys: Vec::new(), media: Vec::new(), consumer: true, modifiers: 0, buttons: 0, pos: c, rel_sent: c, wheel_acc: (0, 0), invert_wheel, overflow: 0 }
    }

    /// Another computer gets the reports now: its screen and wheel setting.
    pub fn set_screen(&mut self, bounds: Bounds, invert_wheel: bool) {
        self.bounds = bounds;
        self.invert_wheel = invert_wheel;
    }

    pub fn set_consumer(&mut self, on: bool) {
        self.consumer = on;
    }

    pub fn mode(&self) -> PointerMode {
        self.mode
    }

    fn consumer(&self) -> Report {
        Report::Consumer(self.media.last().and_then(|c| media::consumer_usage(*c)).unwrap_or(0).to_le_bytes())
    }

    fn keyboard(&self) -> Report {
        let mut r = [0u8; 8];
        r[0] = self.modifiers;
        for (i, k) in self.keys.iter().take(6).enumerate() {
            r[2 + i] = *k;
        }
        Report::Keyboard(r)
    }

    fn abs_coord(v: f64, lo: f64, len: f64) -> u16 {
        if len <= 1.0 {
            return 0;
        }
        (((v - lo) / (len - 1.0)).clamp(0.0, 1.0) * ABS_MAX as f64).round() as u16
    }

    /// Absolute mode: buttons and wheel go out on the *relative* mouse with
    /// zero motion. Measured on macOS: the pointer follows the
    /// absolute report but its button bits do not click; the system merges
    /// all pointing devices into one cursor, so a click from the relative
    /// device lands where the absolute report put the pointer.
    fn buttons_wheel(&self, wheel: i8, pan: i8) -> Report {
        Report::MouseRel([self.buttons, 0, 0, 0, 0, wheel as u8, pan as u8])
    }

    fn mouse(&mut self, wheel: i8, pan: i8) -> Report {
        // A drag must come from the device that holds the button (macOS
        // keeps button state per device), so while a button is down the
        // absolute mode moves with relative reports too.
        let mode = if self.mode == PointerMode::Absolute && self.buttons != 0 { PointerMode::Relative } else { self.mode };
        match mode {
            PointerMode::Absolute | PointerMode::AbsoluteOnly => {
                let x = Self::abs_coord(self.pos.0, self.bounds.x, self.bounds.w).to_le_bytes();
                let y = Self::abs_coord(self.pos.1, self.bounds.y, self.bounds.h).to_le_bytes();
                if mode == PointerMode::AbsoluteOnly {
                    Report::MouseAbs([self.buttons, x[0], x[1], y[0], y[1], wheel as u8, pan as u8])
                } else {
                    Report::MouseAbs([0, x[0], x[1], y[0], y[1], 0, 0])
                }
            }
            PointerMode::Relative => {
                let dx = (self.pos.0 - self.rel_sent.0).round();
                let dy = (self.pos.1 - self.rel_sent.1).round();
                self.rel_sent.0 += dx;
                self.rel_sent.1 += dy;
                let x = (dx.clamp(-32767.0, 32767.0) as i16).to_le_bytes();
                let y = (dy.clamp(-32767.0, 32767.0) as i16).to_le_bytes();
                Report::MouseRel([self.buttons, x[0], x[1], y[0], y[1], wheel as u8, pan as u8])
            }
        }
    }

    /// The model's pointer position was set without a matching report
    /// (relative mode only cares about deltas from here on).
    pub fn sync_relative_origin(&mut self) {
        self.rel_sent = self.pos;
    }

    /// Restore this host's estimate before computing the entry delta.
    pub fn restore_relative_origin(&mut self, destination: (f64, f64)) {
        self.pos = destination;
        self.sync_relative_origin();
    }

    pub fn apply(&mut self, inj: Inject) -> Option<Report> {
        match inj {
            Inject::MoveTo { x, y, .. } => {
                self.pos = (x, y);
                Some(self.mouse(0, 0))
            }
            Inject::Button { button, down, x, y, .. } => {
                self.pos = (x, y);
                let bit = 1u8 << button;
                if down {
                    if self.buttons == 0 {
                        self.rel_sent = self.pos;
                    }
                    self.buttons |= bit;
                } else {
                    self.buttons &= !bit;
                }
                if self.mode == PointerMode::Absolute {
                    return Some(self.buttons_wheel(0, 0));
                }
                Some(self.mouse(0, 0))
            }
            Inject::Wheel { dx, dy } => {
                self.wheel_acc.0 += dx as i32;
                self.wheel_acc.1 += dy as i32;
                let nx = (self.wheel_acc.0 / 120).clamp(-127, 127);
                let ny = (self.wheel_acc.1 / 120).clamp(-127, 127);
                self.wheel_acc.0 -= nx * 120;
                self.wheel_acc.1 -= ny * 120;
                if nx == 0 && ny == 0 {
                    return None;
                }
                let s = if self.invert_wheel { -1 } else { 1 };
                if self.mode == PointerMode::Absolute {
                    return Some(self.buttons_wheel((s * ny) as i8, (s * nx) as i8));
                }
                Some(self.mouse((s * ny) as i8, (s * nx) as i8))
            }
            Inject::Key { usage, down, repeat, mods } => {
                if repeat {
                    return None; // a HID host auto-repeats held keys itself
                }
                let mut usage = usage;
                if media::consumer_usage(usage).is_some() {
                    if down && self.consumer {
                        self.media.push(usage);
                        return Some(self.consumer());
                    }
                    // Released the way it was pressed, even if `consumer`
                    // changed meanwhile.
                    if self.media.contains(&usage) {
                        self.media.retain(|c| *c != usage);
                        return Some(self.consumer());
                    }
                    usage = media::keyboard_usage(usage)?;
                }
                if (0xE0..=0xE7).contains(&usage) {
                    self.modifiers = mods;
                } else if down {
                    if !self.keys.contains(&usage) {
                        if self.keys.len() >= 6 {
                            self.overflow += 1;
                            return None;
                        }
                        self.keys.push(usage);
                    }
                } else {
                    let before = self.keys.len();
                    self.keys.retain(|k| *k != usage);
                    if before == self.keys.len() {
                        return None;
                    }
                }
                self.modifiers = mods;
                Some(self.keyboard())
            }
        }
    }

    /// Reports that put the host in a clean state (nothing pressed).
    pub fn release_all(&mut self) -> Vec<Report> {
        self.keys.clear();
        self.media.clear();
        self.modifiers = 0;
        self.buttons = 0;
        let m = if self.mode == PointerMode::AbsoluteOnly { self.mouse(0, 0) } else { self.buttons_wheel(0, 0) };
        vec![self.keyboard(), m, self.consumer()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: Bounds = Bounds { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 };

    /// Minimal HID descriptor walker: checks item sizes, balanced collections
    /// and computes each input report's bit length per report ID.
    fn input_bits(desc: &[u8]) -> std::collections::BTreeMap<u8, u32> {
        let mut i = 0;
        let (mut size, mut count, mut id) = (0u32, 0u32, 0u8);
        let mut depth = 0i32;
        let mut bits = std::collections::BTreeMap::new();
        while i < desc.len() {
            let pfx = desc[i];
            let n = match pfx & 3 {
                3 => 4,
                x => x as usize,
            };
            assert!(i + 1 + n <= desc.len(), "truncated item at {i}");
            let mut v = 0u32;
            for k in 0..n {
                v |= (desc[i + 1 + k] as u32) << (8 * k);
            }
            match pfx & 0xFC {
                0x74 => size = v,
                0x94 => count = v,
                0x84 => id = v as u8,
                0x80 => *bits.entry(id).or_insert(0) += size * count,
                0xA0 => depth += 1,
                0xC0 => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0);
            i += 1 + n;
        }
        assert_eq!(depth, 0, "unbalanced collections");
        bits
    }

    #[test]
    fn descriptor_lengths_match_reports() {
        let b = input_bits(&report_map(PointerMode::Absolute));
        assert_eq!(b[&KEYBOARD_REPORT_ID], 8 * 8);
        assert_eq!(b[&MOUSE_ABS_REPORT_ID], 7 * 8);
        assert_eq!(b[&MOUSE_REL_REPORT_ID], 7 * 8);
        assert_eq!(b[&CONSUMER_REPORT_ID], 2 * 8);
        let b = input_bits(&report_map(PointerMode::AbsoluteOnly));
        assert_eq!(b.len(), 3, "keyboard, one mouse, media keys");
        assert_eq!(b[&CONSUMER_REPORT_ID], 2 * 8);
        assert_eq!(b[&MOUSE_ABS_REPORT_ID], 7 * 8);
    }

    #[test]
    fn absolute_pointer_maps_bounds() {
        let mut h = HidState::new(PointerMode::Absolute, B, false);
        assert_eq!(h.apply(Inject::MoveTo { x: 0.0, y: 0.0, drag: None }), Some(Report::MouseAbs([0, 0, 0, 0, 0, 0, 0])));
        assert_eq!(h.apply(Inject::MoveTo { x: 1511.0, y: 981.0, drag: None }), Some(Report::MouseAbs([0, 0xFF, 0x7F, 0xFF, 0x7F, 0, 0])));
        let r = h.apply(Inject::Button { button: 0, down: true, x: 1511.0, y: 981.0, clicks: 1 });
        assert_eq!(r, Some(Report::MouseRel([1, 0, 0, 0, 0, 0, 0])), "clicks go via the relative mouse");
        // a drag moves with relative reports holding the button
        let d = (-10i16).to_le_bytes();
        assert_eq!(h.apply(Inject::MoveTo { x: 1501.0, y: 981.0, drag: Some(0) }), Some(Report::MouseRel([1, d[0], d[1], 0, 0, 0, 0])));
        assert_eq!(h.apply(Inject::Button { button: 0, down: false, x: 1501.0, y: 981.0, clicks: 1 }), Some(Report::MouseRel([0; 7])));
        // after the drop, absolute again
        assert!(matches!(h.apply(Inject::MoveTo { x: 1500.0, y: 981.0, drag: None }), Some(Report::MouseAbs(_))));
    }

    #[test]
    fn relative_reentry_uses_destination_not_previous_device() {
        let mut h = HidState::new(PointerMode::Relative, B, false);
        for (old, saved, entry, delta) in [
            ((1., 200.), (1400., 700.), (1509., 699.), (109i16, -1i16)),
            ((1511., 981.), (2., 140.), (1., 140.), (-1, 0)),
            ((1500., 20.), (756., 1.), (756., 1.), (0, 0)),
        ] {
            h.apply(Inject::MoveTo { x: old.0, y: old.1, drag: None });
            h.restore_relative_origin(saved);
            let dx = delta.0.to_le_bytes();
            let dy = delta.1.to_le_bytes();
            assert_eq!(h.apply(Inject::MoveTo { x: entry.0, y: entry.1, drag: None }),
                Some(Report::MouseRel([0, dx[0], dx[1], dy[0], dy[1], 0, 0])));
        }
    }

    #[test]
    fn relative_pointer_sends_rounded_deltas_without_drift() {
        let mut h = HidState::new(PointerMode::Relative, B, false);
        h.apply(Inject::MoveTo { x: 100.0, y: 100.0, drag: None });
        h.sync_relative_origin();
        let mut sum = 0i32;
        let mut x = 100.0;
        for _ in 0..10 {
            x += 0.4;
            if let Some(Report::MouseRel(r)) = h.apply(Inject::MoveTo { x, y: 100.0, drag: None }) {
                sum += i16::from_le_bytes([r[1], r[2]]) as i32;
            }
        }
        assert_eq!(sum, 4);
    }

    #[test]
    fn keyboard_state_modifiers_rollover_and_repeat() {
        let mut h = HidState::new(PointerMode::Absolute, B, false);
        assert_eq!(h.apply(Inject::Key { usage: 0xE3, down: true, repeat: false, mods: 1 << 3 }), Some(Report::Keyboard([8, 0, 0, 0, 0, 0, 0, 0])));
        assert_eq!(h.apply(Inject::Key { usage: 0x06, down: true, repeat: false, mods: 1 << 3 }), Some(Report::Keyboard([8, 0, 6, 0, 0, 0, 0, 0])));
        assert_eq!(h.apply(Inject::Key { usage: 0x06, down: true, repeat: true, mods: 1 << 3 }), None);
        for u in 0x10..0x16 {
            h.apply(Inject::Key { usage: u, down: true, repeat: false, mods: 1 << 3 });
        }
        assert_eq!(h.overflow, 1);
        assert_eq!(h.apply(Inject::Key { usage: 0x06, down: false, repeat: false, mods: 1 << 3 }), Some(Report::Keyboard([8, 0, 0x10, 0x11, 0x12, 0x13, 0x14, 0])));
        assert_eq!(h.apply(Inject::Key { usage: 0x30, down: false, repeat: false, mods: 1 << 3 }), None);
        let r = h.release_all();
        assert_eq!(r[0], Report::Keyboard([0; 8]));
    }

    #[test]
    fn media_keys_use_the_consumer_report() {
        let code = |vk| media::from_vk(vk).unwrap();
        let (up, play) = (code(0xAF), code(0xB3)); // volume up, play/pause
        let key = |usage, down| Inject::Key { usage, down, repeat: false, mods: 0 };
        let mut h = HidState::new(PointerMode::AbsoluteOnly, B, false);
        assert_eq!(h.apply(key(play, true)), Some(Report::Consumer([0xCD, 0])));
        assert_eq!(h.apply(key(up, true)), Some(Report::Consumer([0xE9, 0])));
        assert_eq!(h.apply(key(up, false)), Some(Report::Consumer([0xCD, 0])), "the other one is still held");
        assert_eq!(h.apply(key(play, false)), Some(Report::Consumer([0, 0])));
        // a device that does not take the report: volume as keyboard keys
        h.set_consumer(false);
        assert_eq!(h.apply(key(play, true)), None);
        assert_eq!(h.apply(key(play, false)), None);
        assert_eq!(h.apply(key(up, true)), Some(Report::Keyboard([0, 0, 0x80, 0, 0, 0, 0, 0])));
        h.set_consumer(true);
        assert_eq!(h.apply(key(up, false)), Some(Report::Keyboard([0; 8])));
        h.apply(key(up, true));
        assert_eq!(h.release_all().last(), Some(&Report::Consumer([0, 0])));
    }

    /// Router -> in-process receiver model -> HID reports, as the
    /// standard-HID backend wires them.
    #[test]
    fn router_model_hid_pipeline_round_trip() {
        use crate::protocol::{Edge, Msg};
        use crate::receiver::{Receiver, ReceiverConfig};
        use crate::router::{Input, Rect, Router, RouterConfig, Target};
        let mut router = Router::new(RouterConfig::default(), Rect { left: 0, top: 0, right: 1920, bottom: 1080 });
        router.handle(Input::RemoteStatus { accepting: true }, 0);
        let mut model = Receiver::new(ReceiverConfig::default(), B);
        model.set_accepting(true);
        let mut hid = HidState::new(PointerMode::Absolute, B, false);
        let mut reports: Vec<Report> = Vec::new();
        let mut returned = None;
        fn pump_into(d: crate::router::Decision, model: &mut Receiver, hid: &mut HidState, reports: &mut Vec<Report>, returned: &mut Option<(Edge, u16)>) {
            for a in d.actions {
                if let crate::router::Action::Send(m) = a {
                    let o = model.handle(m, 0, (0.0, 0.0));
                    reports.extend(o.inject.into_iter().filter_map(|i| hid.apply(i)));
                    for r in o.reply {
                        if let Msg::Returned { edge, pos } = r {
                            *returned = Some((edge, pos));
                        }
                    }
                }
            }
        }
        macro_rules! pump {
            ($d:expr, $m:expr, $h:expr) => {
                pump_into($d, $m, $h, &mut reports, &mut returned)
            };
        }
        router.handle(Input::MouseMove { x: 1000, y: 540 }, 1000);
        let d = router.handle(Input::MouseMove { x: 1919, y: 540 }, 1000);
        pump!(d, &mut model, &mut hid);
        assert_eq!(router.target(), Target::Remote);
        // entered at the device's left edge, middle height
        assert!(matches!(reports.last(), Some(Report::MouseAbs([0, x0, x1, ..])) if u16::from_le_bytes([*x0, *x1]) < 100));
        let d = router.handle(Input::MouseMove { x: 960 + 500, y: 540 }, 1200);
        pump!(d, &mut model, &mut hid);
        let d = router.handle(Input::Key { usage: 0x04, action: crate::protocol::KeyAction::Down }, 1201);
        pump!(d, &mut model, &mut hid);
        assert_eq!(reports.last(), Some(&Report::Keyboard([0, 0, 4, 0, 0, 0, 0, 0])));
        let d = router.handle(Input::Key { usage: 0x04, action: crate::protocol::KeyAction::Up }, 1202);
        pump!(d, &mut model, &mut hid);
        let d = router.handle(Input::MouseMove { x: 960 - 2000, y: 540 }, 1300);
        pump!(d, &mut model, &mut hid);
        let (edge, pos) = returned.expect("model reports return edge");
        assert_eq!(edge, Edge::Left);
        router.handle(Input::RemoteReturned { edge, pos }, 1301);
        assert_eq!(router.target(), Target::Local);
    }

    #[test]
    fn absolute_only_keeps_buttons_motion_and_wheel_on_one_report() {
        let mut h = HidState::new(PointerMode::AbsoluteOnly, B, false);
        assert_eq!(h.apply(Inject::Button { button: 0, down: true, x: 0.0, y: 0.0, clicks: 1 }), Some(Report::MouseAbs([1, 0, 0, 0, 0, 0, 0])));
        assert_eq!(h.apply(Inject::MoveTo { x: 1511.0, y: 981.0, drag: Some(0) }), Some(Report::MouseAbs([1, 0xFF, 0x7F, 0xFF, 0x7F, 0, 0])));
        assert_eq!(h.apply(Inject::Button { button: 0, down: false, x: 1511.0, y: 981.0, clicks: 1 }), Some(Report::MouseAbs([0, 0xFF, 0x7F, 0xFF, 0x7F, 0, 0])));
        match h.apply(Inject::Wheel { dx: 0, dy: 120 }) {
            Some(Report::MouseAbs(r)) => assert_eq!(r[5] as i8, 1),
            other => panic!("{other:?}"),
        }
        assert!(h.release_all().iter().all(|r| !matches!(r, Report::MouseRel(_))));
    }

    #[test]
    fn wheel_accumulates_and_inverts() {
        let mut h = HidState::new(PointerMode::Absolute, B, true);
        assert_eq!(h.apply(Inject::Wheel { dx: 0, dy: 60 }), None);
        match h.apply(Inject::Wheel { dx: 0, dy: 60 }) {
            Some(Report::MouseRel(r)) => assert_eq!(r[5] as i8, -1),
            other => panic!("{other:?}"),
        }
    }
}
