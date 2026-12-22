//! Persistent settings (JSON): layout, hotkeys, modifier mapping, Mac display
//! and pointer parameters, the paired Mac's device id. Never holds input
//! history. Unknown fields (e.g. keys from older versions) are ignored.

use serde::{Deserialize, Serialize};

use crate::keymap::{Chord, ModifierMap};
use crate::protocol::Edge;
use crate::router::RouterConfig;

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
            mac_width: 1512,
            mac_height: 982,
            pointer_mode: crate::hid::PointerMode::AbsoluteOnly,
            hid_report_interval_ms: 16.0,
            hid_host: None,
        }
    }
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
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("edgewalker-test-{}", std::process::id()));
        let p = dir.join("c.json");
        let mut s = Settings::load(&p).unwrap();
        s.hid_host = Some("BluetoothLE#test".into());
        s.save(&p).unwrap();
        let mut s2 = Settings::load(&p).unwrap();
        assert_eq!(s2.hid_host.as_deref(), Some("BluetoothLE#test"));
        assert!(s2.router_config().is_ok());
        s2.panic_hotkey = s2.switch_hotkey.clone();
        assert!(s2.router_config().is_err());
        // unknown fields / partial files fall back to defaults
        let s3: Settings = serde_json::from_str(r#"{"remote_edge":"Left","identity_secret":"00","trusted_peer":null}"#).unwrap();
        assert_eq!(s3.remote_edge, Edge::Left);
        let _ = std::fs::remove_dir_all(dir);
    }
}
