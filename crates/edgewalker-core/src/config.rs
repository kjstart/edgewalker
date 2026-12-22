//! Persistent settings shared by both apps (JSON). Holds layout, hotkeys,
//! modifier mapping, this machine's identity key and the pinned peer key.
//! Never holds input history.

use serde::{Deserialize, Serialize};

use crate::crypto::Identity;
use crate::keymap::{Chord, ModifierMap};
use crate::protocol::Edge;
use crate::router::RouterConfig;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedPeer {
    pub name: String,
    /// X25519 public key, hex.
    pub public_key: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModifierPreset {
    /// PC keyboard on Mac: Alt -> Command, Win -> Option (physical position).
    SwapAltWin,
    /// Alt -> Option, Win -> Command (label/semantic mapping).
    Identity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Controller: edge of this screen where the other computer is.
    pub remote_edge: Edge,
    pub switch_hotkey: String,
    pub panic_hotkey: String,
    pub modifier_preset: ModifierPreset,
    pub edge_switching: bool,
    /// Receiver: pointer scale (receiver points per controller pixel).
    pub pointer_scale: f64,
    /// Receiver: invert wheel direction.
    pub invert_wheel: bool,
    /// Receiver: require BLE link-layer encryption (OS pairing) on the
    /// control characteristics in addition to the app-layer encryption.
    pub require_ble_encryption: bool,
    /// This machine's identity secret (hex). Generated on first run.
    pub identity_secret: Option<String>,
    pub trusted_peer: Option<TrustedPeer>,
    /// Standard-HID mode (no Mac software): the Mac main display size in
    /// points (System Settings › Displays, "looks like" resolution).
    pub mac_width: u32,
    pub mac_height: u32,
    /// Standard-HID mode: absolute (exact return edge) or relative pointer.
    pub pointer_mode: crate::hid::PointerMode,
    /// Standard-HID mode: pointer report period in ms. Keep it at or above
    /// what the Mac consumes (~60/s): faster sends queue up and lag.
    pub hid_report_interval_ms: f64,
    /// Standard-HID mode: WinRT device id of the paired Mac.
    pub hid_host: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            remote_edge: Edge::Right,
            switch_hotkey: "Ctrl+Alt+Space".into(),
            panic_hotkey: "Ctrl+Alt+Backspace".into(),
            modifier_preset: ModifierPreset::SwapAltWin,
            edge_switching: true,
            pointer_scale: 1.0,
            invert_wheel: false,
            require_ble_encryption: false,
            identity_secret: None,
            trusted_peer: None,
            mac_width: 1512,
            mac_height: 982,
            pointer_mode: crate::hid::PointerMode::AbsoluteOnly,
            hid_report_interval_ms: 16.0,
            hid_host: None,
        }
    }
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn from_hex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

impl Settings {
    pub fn load(path: &std::path::Path) -> Result<Settings, String> {
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).unwrap()).map_err(|e| e.to_string())?;
        // Retry: on Windows an antivirus scan of the fresh temp file can make
        // the replace fail for a moment.
        let mut last = String::new();
        for _ in 0..10 {
            match std::fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e) => last = e.to_string(),
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Err(format!("{}: {last}", path.display()))
    }

    /// Returns the identity, generating (and storing in self) one if absent.
    pub fn identity(&mut self) -> Identity {
        if let Some(b) = self.identity_secret.as_deref().and_then(from_hex32) {
            return Identity::from_bytes(b);
        }
        let id = Identity::generate();
        self.identity_secret = Some(to_hex(&id.to_bytes()));
        id
    }

    pub fn trusted_key(&self) -> Option<[u8; 32]> {
        self.trusted_peer.as_ref().and_then(|p| from_hex32(&p.public_key))
    }

    pub fn router_config(&self) -> Result<RouterConfig, String> {
        let switch_hotkey: Chord = self.switch_hotkey.parse()?;
        let panic_hotkey: Chord = self.panic_hotkey.parse()?;
        if switch_hotkey == panic_hotkey {
            return Err("switch and panic hotkeys must differ".into());
        }
        Ok(RouterConfig {
            remote_edge: self.remote_edge,
            switch_hotkey,
            panic_hotkey,
            modifier_map: match self.modifier_preset {
                ModifierPreset::SwapAltWin => ModifierMap::pc_to_mac(),
                ModifierPreset::Identity => ModifierMap::identity(),
            },
            edge_switching: self.edge_switching,
            ..RouterConfig::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_identity() {
        let dir = std::env::temp_dir().join(format!("edgewalker-test-{}", std::process::id()));
        let p = dir.join("c.json");
        let mut s = Settings::load(&p).unwrap();
        let id = s.identity();
        s.trusted_peer = Some(TrustedPeer { name: "mac".into(), public_key: to_hex(&[7u8; 32]) });
        s.save(&p).unwrap();
        let mut s2 = Settings::load(&p).unwrap();
        assert_eq!(s2.identity().public(), id.public());
        assert_eq!(s2.trusted_key(), Some([7u8; 32]));
        assert!(s2.router_config().is_ok());
        s2.panic_hotkey = s2.switch_hotkey.clone();
        assert!(s2.router_config().is_err());
        // unknown fields / partial files fall back to defaults
        let s3: Settings = serde_json::from_str(r#"{"remote_edge":"Left"}"#).unwrap();
        assert_eq!(s3.remote_edge, Edge::Left);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hex() {
        assert_eq!(from_hex32(&to_hex(&[0xab; 32])), Some([0xab; 32]));
        assert_eq!(from_hex32("zz"), None);
    }
}
