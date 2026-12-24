//! Keycode tables. Keys travel as USB HID keyboard usages (page 0x07):
//! layout-independent physical key positions, like a real keyboard; the
//! device's own keyboard layout turns them into characters.
//!
//! Tables were written from the public USB HID Usage Tables and the Windows
//! scancode set 1 documentation; no code was copied from other projects.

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

/// Media and browser keys (volume, play, back...). They are not on the HID
/// keyboard page but on the Consumer page, with 16-bit usages. Inside the app
/// they travel like other keys, as codes from the unassigned end of the
/// keyboard page (0xE8 up); `hid` turns those into Consumer usages.
pub mod media {
    /// Code of the first one; the others follow in the order of `KEYS`.
    pub const FIRST: u8 = 0xE8;
    /// Windows virtual key of the first one (VK_BROWSER_BACK).
    const FIRST_VK: u16 = 0xA6;
    /// Consumer usages in the order of the Windows virtual keys 0xA6..=0xB7.
    const KEYS: [u16; 18] = [
        0x224, // browser back
        0x225, // forward
        0x227, // refresh
        0x226, // stop
        0x221, // search
        0x22A, // favorites
        0x223, // home
        0x0E2, // mute
        0x0EA, // volume down
        0x0E9, // volume up
        0x0B5, // next track
        0x0B6, // previous track
        0x0B7, // stop
        0x0CD, // play/pause
        0x18A, // mail
        0x183, // media player
        0x194, // my computer
        0x192, // calculator
    ];

    /// Windows sends these keys with a virtual key but often no scancode.
    pub fn from_vk(vk: u16) -> Option<u8> {
        let i = vk.checked_sub(FIRST_VK)?;
        ((i as usize) < KEYS.len()).then(|| FIRST + i as u8)
    }
    pub fn to_vk(code: u8) -> Option<u16> {
        consumer_usage(code).map(|_| FIRST_VK + (code - FIRST) as u16)
    }
    pub fn consumer_usage(code: u8) -> Option<u16> {
        KEYS.get(code.checked_sub(FIRST)? as usize).copied()
    }
    /// The same key on the keyboard page, for a device that does not take the
    /// Consumer report. Only the volume keys have one.
    pub fn keyboard_usage(code: u8) -> Option<u8> {
        match consumer_usage(code)? {
            0x0E2 => Some(0x7F),
            0x0E9 => Some(0x80),
            0x0EA => Some(0x81),
            _ => None,
        }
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
    /// matches a Mac keyboard; some keyboards print "alt/cmd" on that key).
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
    fn media_keys() {
        let usage = |vk| media::from_vk(vk).and_then(media::consumer_usage);
        assert_eq!(usage(0xA6), Some(0x224)); // VK_BROWSER_BACK
        assert_eq!(usage(0xAD), Some(0xE2)); // VK_VOLUME_MUTE
        assert_eq!(usage(0xAE), Some(0xEA)); // VK_VOLUME_DOWN
        assert_eq!(usage(0xAF), Some(0xE9)); // VK_VOLUME_UP
        assert_eq!(usage(0xB0), Some(0xB5)); // VK_MEDIA_NEXT_TRACK
        assert_eq!(usage(0xB1), Some(0xB6)); // VK_MEDIA_PREV_TRACK
        assert_eq!(usage(0xB3), Some(0xCD)); // VK_MEDIA_PLAY_PAUSE
        assert_eq!(usage(0xB7), Some(0x192)); // VK_LAUNCH_APP2
        assert_eq!((usage(0xA5), usage(0xB8)), (None, None));
        for vk in 0xA6..=0xB7 {
            let c = media::from_vk(vk).unwrap();
            assert_eq!(media::to_vk(c), Some(vk));
            assert!(!usage::is_modifier(c) && hid_to_win_scancode(c).is_none(), "no clash with a real key");
        }
        assert_eq!(media::to_vk(usage::RIGHT_GUI), None);
    }

    #[test]
    fn spot_checks() {
        assert_eq!(win_scancode_to_hid(0x1E, false), Some(0x04)); // A
        assert_eq!(win_scancode_to_hid(0x10, false), Some(0x14)); // Q
        assert_eq!(win_scancode_to_hid(0x4B, true), Some(0x50)); // Left arrow
        assert_eq!(win_scancode_to_hid(0x5B, true), Some(0xE3)); // LWin
        assert_eq!(win_scancode_to_hid(0x0B, false), Some(0x27)); // 0
        assert_eq!(win_scancode_to_hid(0x44, false), Some(0x43)); // F10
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
