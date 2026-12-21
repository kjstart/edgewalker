//! Keycode tables. The wire format uses USB HID keyboard usages (page 0x07):
//! layout-independent physical key positions, like a real keyboard. The
//! receiver's own keyboard layout turns them into characters.
//!
//! Tables were written from the public USB HID Usage Tables, the Windows
//! scancode set 1 documentation and the macOS `kVK_*` constants
//! (HIToolbox/Events.h); no code was copied from other projects.

pub mod usage {
    pub const A: u8 = 0x04;
    pub const ENTER: u8 = 0x28;
    pub const ESCAPE: u8 = 0x29;
    pub const BACKSPACE: u8 = 0x2A;
    pub const TAB: u8 = 0x2B;
    pub const SPACE: u8 = 0x2C;
    pub const CAPS_LOCK: u8 = 0x39;
    pub const F1: u8 = 0x3A;
    pub const PAUSE: u8 = 0x48;
    pub const NUM_LOCK: u8 = 0x53;
    pub const LEFT_CTRL: u8 = 0xE0;
    pub const LEFT_SHIFT: u8 = 0xE1;
    pub const LEFT_ALT: u8 = 0xE2;
    pub const LEFT_GUI: u8 = 0xE3;
    pub const RIGHT_CTRL: u8 = 0xE4;
    pub const RIGHT_SHIFT: u8 = 0xE5;
    pub const RIGHT_ALT: u8 = 0xE6;
    pub const RIGHT_GUI: u8 = 0xE7;

    pub fn is_modifier(u: u8) -> bool {
        (0xE0..=0xE7).contains(&u)
    }
}

/// Windows scancode set 1 (as in KBDLLHOOKSTRUCT.scanCode + LLKHF_EXTENDED)
/// to HID usage. Pause and NumLock share scancode 0x45 and must be
/// disambiguated by the caller from the virtual key.
pub fn win_scancode_to_hid(scan: u16, extended: bool) -> Option<u8> {
    let u = if !extended {
        match scan {
            0x01 => 0x29,
            0x02..=0x0B => 0x1E + (scan as u8 - 0x02),
            0x0C => 0x2D,
            0x0D => 0x2E,
            0x0E => 0x2A,
            0x0F => 0x2B,
            0x10 => 0x14, // Q
            0x11 => 0x1A, // W
            0x12 => 0x08, // E
            0x13 => 0x15, // R
            0x14 => 0x17, // T
            0x15 => 0x1C, // Y
            0x16 => 0x18, // U
            0x17 => 0x0C, // I
            0x18 => 0x12, // O
            0x19 => 0x13, // P
            0x1A => 0x2F,
            0x1B => 0x30,
            0x1C => 0x28,
            0x1D => 0xE0,
            0x1E => 0x04, // A
            0x1F => 0x16, // S
            0x20 => 0x07, // D
            0x21 => 0x09, // F
            0x22 => 0x0A, // G
            0x23 => 0x0B, // H
            0x24 => 0x0D, // J
            0x25 => 0x0E, // K
            0x26 => 0x0F, // L
            0x27 => 0x33,
            0x28 => 0x34,
            0x29 => 0x35,
            0x2A => 0xE1,
            0x2B => 0x31,
            0x2C => 0x1D, // Z
            0x2D => 0x1B, // X
            0x2E => 0x06, // C
            0x2F => 0x19, // V
            0x30 => 0x05, // B
            0x31 => 0x11, // N
            0x32 => 0x10, // M
            0x33 => 0x36,
            0x34 => 0x37,
            0x35 => 0x38,
            0x36 => 0xE5,
            0x37 => 0x55,
            0x38 => 0xE2,
            0x39 => 0x2C,
            0x3A => 0x39,
            0x3B..=0x44 => 0x3A + (scan as u8 - 0x3B), // F1..F10
            0x45 => 0x48, // Pause (caller overrides for NumLock)
            0x46 => 0x47,
            0x47 => 0x5F,
            0x48 => 0x60,
            0x49 => 0x61,
            0x4A => 0x56,
            0x4B => 0x5C,
            0x4C => 0x5D,
            0x4D => 0x5E,
            0x4E => 0x57,
            0x4F => 0x59,
            0x50 => 0x5A,
            0x51 => 0x5B,
            0x52 => 0x62,
            0x53 => 0x63,
            0x56 => 0x64, // ISO extra key
            0x57 => 0x44, // F11
            0x58 => 0x45, // F12
            0x59 => 0x67, // keypad =
            0x64..=0x6B => 0x68 + (scan as u8 - 0x64), // F13..F20
            0x70 => 0x88, // JIS kana
            0x73 => 0x87, // JIS ro
            0x79 => 0x8A, // JIS henkan
            0x7B => 0x8B, // JIS muhenkan
            0x7D => 0x89, // JIS yen
            _ => return None,
        }
    } else {
        match scan {
            0x1C => 0x58,
            0x1D => 0xE4,
            0x20 => 0x7F, // mute
            0x2E => 0x81, // volume down
            0x30 => 0x80, // volume up
            0x35 => 0x54,
            0x37 => 0x46,
            0x38 => 0xE6,
            0x45 => 0x53,
            0x47 => 0x4A,
            0x48 => 0x52,
            0x49 => 0x4B,
            0x4B => 0x50,
            0x4D => 0x4F,
            0x4F => 0x4D,
            0x50 => 0x51,
            0x51 => 0x4E,
            0x52 => 0x49,
            0x53 => 0x4C,
            0x5B => 0xE3,
            0x5C => 0xE7,
            0x5D => 0x65,
            _ => return None,
        }
    };
    Some(u)
}

/// Reverse of [`win_scancode_to_hid`]: (scancode, extended) for a usage.
pub fn hid_to_win_scancode(u: u8) -> Option<(u16, bool)> {
    for ext in [false, true] {
        for sc in 1..0x80u16 {
            if win_scancode_to_hid(sc, ext) == Some(u) {
                return Some((sc, ext));
            }
        }
    }
    None
}

/// HID usage to macOS virtual keycode (`kVK_*`, ANSI positions).
pub fn hid_to_mac_vk(u: u8) -> Option<u16> {
    const LETTERS: [u16; 26] = [
        0x00, 0x0B, 0x08, 0x02, 0x0E, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2E, // A..M
        0x2D, 0x1F, 0x23, 0x0C, 0x0F, 0x01, 0x11, 0x20, 0x09, 0x0D, 0x07, 0x10, 0x06, // N..Z
    ];
    const DIGITS: [u16; 10] = [0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19, 0x1D];
    const F1_F12: [u16; 12] = [0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F];
    const KP1_KP0: [u16; 10] = [0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5B, 0x5C, 0x52];
    Some(match u {
        0x04..=0x1D => LETTERS[(u - 0x04) as usize],
        0x1E..=0x27 => DIGITS[(u - 0x1E) as usize],
        0x28 => 0x24,
        0x29 => 0x35,
        0x2A => 0x33,
        0x2B => 0x30,
        0x2C => 0x31,
        0x2D => 0x1B,
        0x2E => 0x18,
        0x2F => 0x21,
        0x30 => 0x1E,
        0x31 | 0x32 => 0x2A,
        0x33 => 0x29,
        0x34 => 0x27,
        0x35 => 0x32,
        0x36 => 0x2B,
        0x37 => 0x2F,
        0x38 => 0x2C,
        0x39 => 0x39,
        0x3A..=0x45 => F1_F12[(u - 0x3A) as usize],
        0x46 => 0x69, // PrintScreen -> F13
        0x47 => 0x6B, // ScrollLock -> F14
        0x48 => 0x71, // Pause -> F15
        0x49 => 0x72, // Insert -> Help
        0x4A => 0x73,
        0x4B => 0x74,
        0x4C => 0x75, // forward delete
        0x4D => 0x77,
        0x4E => 0x79,
        0x4F => 0x7C,
        0x50 => 0x7B,
        0x51 => 0x7D,
        0x52 => 0x7E,
        0x53 => 0x47, // NumLock -> keypad clear
        0x54 => 0x4B,
        0x55 => 0x43,
        0x56 => 0x4E,
        0x57 => 0x45,
        0x58 => 0x4C,
        0x59..=0x62 => KP1_KP0[(u - 0x59) as usize],
        0x63 => 0x41,
        0x64 => 0x0A, // ISO section
        0x65 => 0x6E, // application/context menu
        0x67 => 0x51,
        0x68 => 0x69,
        0x69 => 0x6B,
        0x6A => 0x71,
        0x6B => 0x6A,
        0x6C => 0x40,
        0x6D => 0x4F,
        0x6E => 0x50,
        0x6F => 0x5A,
        0x7F => 0x4A,
        0x80 => 0x48,
        0x81 => 0x49,
        0x87 => 0x5E, // JIS underscore/ro
        0x88 | 0x8A => 0x68, // kana
        0x89 => 0x5D, // yen
        0x8B => 0x66, // eisu
        0xE0 => 0x3B,
        0xE1 => 0x38,
        0xE2 => 0x3A,
        0xE3 => 0x37,
        0xE4 => 0x3E,
        0xE5 => 0x3C,
        0xE6 => 0x3D,
        0xE7 => 0x36,
        _ => return None,
    })
}

/// CGEventFlags for a set of held modifier usages (bit i = usage 0xE0+i),
/// including the device-dependent left/right bits macOS apps may check.
pub fn mac_event_flags(mods_mask: u8) -> u64 {
    const TABLE: [u64; 8] = [
        0x40000 | 0x0001,  // LCtrl
        0x20000 | 0x0002,  // LShift
        0x80000 | 0x0020,  // LAlt -> Option
        0x100000 | 0x0008, // LGUI -> Command
        0x40000 | 0x2000,  // RCtrl
        0x20000 | 0x0004,  // RShift
        0x80000 | 0x0040,  // RAlt
        0x100000 | 0x0010, // RGUI
    ];
    let mut f = 0x100; // kCGEventFlagMaskNonCoalesced
    for (i, v) in TABLE.iter().enumerate() {
        if mods_mask & (1 << i) != 0 {
            f |= v;
        }
    }
    f
}

/// Generic modifier bits (side-independent), used for hotkey chords.
pub mod mods {
    pub const CTRL: u8 = 1;
    pub const SHIFT: u8 = 2;
    pub const ALT: u8 = 4;
    pub const GUI: u8 = 8;

    pub fn bit_of(usage: u8) -> u8 {
        match usage {
            0xE0 | 0xE4 => CTRL,
            0xE1 | 0xE5 => SHIFT,
            0xE2 | 0xE6 => ALT,
            0xE3 | 0xE7 => GUI,
            _ => 0,
        }
    }
}

/// A hotkey: generic modifiers + one non-modifier key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub mods: u8,
    pub key: u8,
}

fn key_by_name(n: &str) -> Option<u8> {
    let n = n.to_ascii_lowercase();
    if n.len() == 1 {
        let c = n.as_bytes()[0];
        return match c {
            b'a'..=b'z' => Some(0x04 + (c - b'a')),
            b'1'..=b'9' => Some(0x1E + (c - b'1')),
            b'0' => Some(0x27),
            _ => None,
        };
    }
    if let Some(f) = n.strip_prefix('f') {
        if let Ok(i) = f.parse::<u8>() {
            return match i {
                1..=12 => Some(0x3A + i - 1),
                13..=24 => Some(0x68 + i - 13),
                _ => None,
            };
        }
    }
    Some(match n.as_str() {
        "space" => 0x2C,
        "esc" | "escape" => 0x29,
        "enter" | "return" => 0x28,
        "tab" => 0x2B,
        "backspace" => 0x2A,
        "delete" | "del" => 0x4C,
        "insert" | "ins" => 0x49,
        "home" => 0x4A,
        "end" => 0x4D,
        "pageup" => 0x4B,
        "pagedown" => 0x4E,
        "left" => 0x50,
        "right" => 0x4F,
        "up" => 0x52,
        "down" => 0x51,
        "scrolllock" => 0x47,
        "pause" => 0x48,
        "capslock" => 0x39,
        _ => return None,
    })
}

impl std::str::FromStr for Chord {
    type Err = String;
    /// Parses e.g. `"Ctrl+Alt+Space"`. Modifier names: Ctrl, Shift, Alt,
    /// Win/Cmd/Super/Gui.
    fn from_str(s: &str) -> Result<Chord, String> {
        let mut m = 0u8;
        let mut key = None;
        for part in s.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => m |= mods::CTRL,
                "shift" => m |= mods::SHIFT,
                "alt" | "option" => m |= mods::ALT,
                "win" | "cmd" | "super" | "gui" | "meta" => m |= mods::GUI,
                _ => {
                    if key.is_some() {
                        return Err(format!("hotkey {s:?}: more than one non-modifier key"));
                    }
                    key = Some(key_by_name(part).ok_or_else(|| format!("hotkey {s:?}: unknown key {part:?}"))?);
                }
            }
        }
        let key = key.ok_or_else(|| format!("hotkey {s:?}: needs a non-modifier key"))?;
        if m == 0 {
            return Err(format!("hotkey {s:?}: needs at least one modifier"));
        }
        Ok(Chord { mods: m, key })
    }
}

/// Remaps modifier usages on the way to the receiver (e.g. Windows Alt ->
/// Mac Command). Non-modifiers pass through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModifierMap {
    pub table: [u8; 8], // index = usage - 0xE0
}

impl ModifierMap {
    pub fn identity() -> Self {
        ModifierMap { table: [0xE0, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7] }
    }
    /// Default for a PC-layout keyboard driving a Mac: swap Alt and Win/GUI
    /// so the key next to the space bar acts as Command (physical position
    /// matches a Mac keyboard; the keyboard prints "alt/cmd" on that key).
    pub fn pc_to_mac() -> Self {
        ModifierMap { table: [0xE0, 0xE1, 0xE3, 0xE2, 0xE4, 0xE5, 0xE7, 0xE6] }
    }
    pub fn map(&self, u: u8) -> u8 {
        if usage::is_modifier(u) {
            self.table[(u - 0xE0) as usize]
        } else {
            u
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_win_scancode_maps_to_a_mac_key() {
        for ext in [false, true] {
            for sc in 0..0x80u16 {
                if let Some(u) = win_scancode_to_hid(sc, ext) {
                    assert!(hid_to_mac_vk(u).is_some(), "scan {sc:#x} ext={ext} -> usage {u:#x} unmapped");
                }
            }
        }
    }

    #[test]
    fn reverse_win_map() {
        assert_eq!(hid_to_win_scancode(0x04), Some((0x1E, false)));
        assert_eq!(hid_to_win_scancode(0xE6), Some((0x38, true)));
        for ext in [false, true] {
            for sc in 1..0x80u16 {
                if let Some(u) = win_scancode_to_hid(sc, ext) {
                    assert_eq!(win_scancode_to_hid(hid_to_win_scancode(u).unwrap().0, hid_to_win_scancode(u).unwrap().1), Some(u));
                }
            }
        }
    }

    #[test]
    fn spot_checks() {
        assert_eq!(win_scancode_to_hid(0x1E, false), Some(0x04)); // A
        assert_eq!(hid_to_mac_vk(0x04), Some(0x00));
        assert_eq!(win_scancode_to_hid(0x10, false), Some(0x14)); // Q
        assert_eq!(hid_to_mac_vk(0x14), Some(0x0C));
        assert_eq!(win_scancode_to_hid(0x4B, true), Some(0x50)); // Left arrow
        assert_eq!(hid_to_mac_vk(0x50), Some(0x7B));
        assert_eq!(win_scancode_to_hid(0x5B, true), Some(0xE3)); // LWin
        assert_eq!(hid_to_mac_vk(0xE3), Some(0x37)); // Command
        assert_eq!(win_scancode_to_hid(0x0B, false), Some(0x27)); // 0
        assert_eq!(hid_to_mac_vk(0x27), Some(0x1D));
        assert_eq!(win_scancode_to_hid(0x44, false), Some(0x43)); // F10
        assert_eq!(hid_to_mac_vk(0x45), Some(0x6F)); // F12
    }

    #[test]
    fn chords() {
        let c: Chord = "Ctrl+Alt+Space".parse().unwrap();
        assert_eq!(c, Chord { mods: mods::CTRL | mods::ALT, key: 0x2C });
        let c: Chord = "ctrl + shift + F12".parse().unwrap();
        assert_eq!(c.key, 0x45);
        assert!("Space".parse::<Chord>().is_err());
        assert!("Ctrl+Alt".parse::<Chord>().is_err());
        assert!("Ctrl+Foo".parse::<Chord>().is_err());
        assert!("Ctrl+A+B".parse::<Chord>().is_err());
    }

    #[test]
    fn mac_flags() {
        assert_eq!(mac_event_flags(0), 0x100);
        assert_eq!(mac_event_flags(1 << 3), 0x100 | 0x100000 | 0x8);
        assert_eq!(mac_event_flags(0b0000_0011), 0x100 | 0x40000 | 0x1 | 0x20000 | 0x2);
    }

    #[test]
    fn modifier_map() {
        let m = ModifierMap::pc_to_mac();
        assert_eq!(m.map(usage::LEFT_ALT), usage::LEFT_GUI);
        assert_eq!(m.map(usage::LEFT_GUI), usage::LEFT_ALT);
        assert_eq!(m.map(usage::RIGHT_ALT), usage::RIGHT_GUI);
        assert_eq!(m.map(usage::LEFT_CTRL), usage::LEFT_CTRL);
        assert_eq!(m.map(usage::A), usage::A);
        assert_eq!(ModifierMap::identity().map(usage::LEFT_ALT), usage::LEFT_ALT);
    }
}
