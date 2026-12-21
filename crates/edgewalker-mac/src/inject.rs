//! Input injection with public Quartz Event Services (CGEventPost).
//! Requires the Accessibility permission. Events are tagged with a magic
//! value in kCGEventSourceUserData so they can be told apart from hardware
//! input; this app never captures input on the Mac, so no loop is possible.

use std::ffi::c_void;

use edgewalker_core::keymap::{hid_to_mac_vk, mac_event_flags};
use edgewalker_core::receiver::{Bounds, Inject};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

type Ref = *mut c_void;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceCreate(state: i32) -> Ref;
    fn CGEventSourceSetLocalEventsSuppressionInterval(src: Ref, seconds: f64);
    fn CGEventCreate(src: Ref) -> Ref;
    fn CGEventGetLocation(ev: Ref) -> CGPoint;
    fn CGEventCreateMouseEvent(src: Ref, ty: u32, p: CGPoint, button: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(src: Ref, vk: u16, down: bool) -> Ref;
    fn CGEventCreateScrollWheelEvent2(src: Ref, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> Ref;
    fn CGEventSetFlags(ev: Ref, flags: u64);
    fn CGEventSetIntegerValueField(ev: Ref, field: u32, value: i64);
    fn CGEventPost(tap: u32, ev: Ref);
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(p: *const c_void);
}
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    static kAXTrustedCheckOptionPrompt: *const c_void;
}

const HID_SYSTEM_STATE: i32 = 1;
const HID_EVENT_TAP: u32 = 0;
const MOUSE_MOVED: u32 = 5;
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const RIGHT_DOWN: u32 = 3;
const RIGHT_UP: u32 = 4;
const LEFT_DRAGGED: u32 = 6;
const RIGHT_DRAGGED: u32 = 7;
const OTHER_DOWN: u32 = 25;
const OTHER_UP: u32 = 26;
const OTHER_DRAGGED: u32 = 27;
const FIELD_CLICK_STATE: u32 = 1;
const FIELD_BUTTON_NUMBER: u32 = 3;
const FIELD_KEY_AUTOREPEAT: u32 = 8;
const FIELD_SOURCE_USER_DATA: u32 = 42;
const SCROLL_UNIT_LINE: u32 = 1;
pub const INJECT_TAG: i64 = 0x5548_4944; // "EDGEWALKER"

/// Whether this process may post events; optionally shows the system prompt.
pub fn accessibility_trusted(prompt: bool) -> bool {
    use objc2_foundation::{NSDictionary, NSNumber, NSString};
    unsafe {
        if !prompt {
            return AXIsProcessTrustedWithOptions(std::ptr::null());
        }
        let key: &NSString = &*(kAXTrustedCheckOptionPrompt as *const NSString);
        let val = NSNumber::new_bool(true);
        let dict = NSDictionary::from_slices(&[key], &[&*val]);
        AXIsProcessTrustedWithOptions(&*dict as *const _ as *const c_void)
    }
}

pub fn main_display_bounds() -> Bounds {
    let r = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    Bounds { x: r.origin.x, y: r.origin.y, w: r.size.width, h: r.size.height }
}

pub fn pointer_location() -> (f64, f64) {
    unsafe {
        let ev = CGEventCreate(std::ptr::null_mut());
        if ev.is_null() {
            return (0.0, 0.0);
        }
        let p = CGEventGetLocation(ev);
        CFRelease(ev);
        (p.x, p.y)
    }
}

pub struct Injector {
    src: Ref,
    flags: u64,
    wheel_acc: (i32, i32),
    pub invert_wheel: bool,
    pub posted: u64,
}

impl Injector {
    pub fn new() -> Injector {
        unsafe {
            let src = CGEventSourceCreate(HID_SYSTEM_STATE);
            if !src.is_null() {
                // Don't mute the Mac's own trackpad/keyboard after each injected event.
                CGEventSourceSetLocalEventsSuppressionInterval(src, 0.0);
            }
            Injector { src, flags: mac_event_flags(0), wheel_acc: (0, 0), invert_wheel: false, posted: 0 }
        }
    }

    unsafe fn post(&mut self, ev: Ref) {
        if ev.is_null() {
            return;
        }
        CGEventSetIntegerValueField(ev, FIELD_SOURCE_USER_DATA, INJECT_TAG);
        CGEventSetFlags(ev, self.flags);
        CGEventPost(HID_EVENT_TAP, ev);
        CFRelease(ev);
        self.posted += 1;
    }

    pub fn apply(&mut self, inj: Inject) {
        unsafe {
            match inj {
                Inject::MoveTo { x, y, drag } => {
                    let ty = match drag {
                        None => MOUSE_MOVED,
                        Some(0) => LEFT_DRAGGED,
                        Some(1) => RIGHT_DRAGGED,
                        Some(_) => OTHER_DRAGGED,
                    };
                    let b = drag.unwrap_or(0) as u32;
                    let ev = CGEventCreateMouseEvent(self.src, ty, CGPoint { x, y }, b);
                    if !ev.is_null() && drag.is_some_and(|d| d >= 2) {
                        CGEventSetIntegerValueField(ev, FIELD_BUTTON_NUMBER, b as i64);
                    }
                    self.post(ev);
                }
                Inject::Button { button, down, x, y, clicks } => {
                    let ty = match (button, down) {
                        (0, true) => LEFT_DOWN,
                        (0, false) => LEFT_UP,
                        (1, true) => RIGHT_DOWN,
                        (1, false) => RIGHT_UP,
                        (_, true) => OTHER_DOWN,
                        (_, false) => OTHER_UP,
                    };
                    let ev = CGEventCreateMouseEvent(self.src, ty, CGPoint { x, y }, button as u32);
                    if !ev.is_null() {
                        CGEventSetIntegerValueField(ev, FIELD_CLICK_STATE, clicks as i64);
                        CGEventSetIntegerValueField(ev, FIELD_BUTTON_NUMBER, button as i64);
                    }
                    self.post(ev);
                }
                Inject::Wheel { dx, dy } => {
                    self.wheel_acc.0 += dx as i32;
                    self.wheel_acc.1 += dy as i32;
                    let lx = self.wheel_acc.0 / 120;
                    let ly = self.wheel_acc.1 / 120;
                    self.wheel_acc.0 -= lx * 120;
                    self.wheel_acc.1 -= ly * 120;
                    if lx != 0 || ly != 0 {
                        let s = if self.invert_wheel { -1 } else { 1 };
                        // Windows: +dx = right; macOS wheel2: + = left.
                        let ev = CGEventCreateScrollWheelEvent2(self.src, SCROLL_UNIT_LINE, 2, s * ly, -s * lx, 0);
                        self.post(ev);
                    }
                }
                Inject::Key { usage, down, repeat, mods } => {
                    let Some(vk) = hid_to_mac_vk(usage) else { return };
                    self.flags = mac_event_flags(mods);
                    let ev = CGEventCreateKeyboardEvent(self.src, vk, down);
                    if !ev.is_null() && repeat {
                        CGEventSetIntegerValueField(ev, FIELD_KEY_AUTOREPEAT, 1);
                    }
                    self.post(ev);
                }
            }
        }
    }
}
