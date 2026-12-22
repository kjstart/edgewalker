//! Persistent settings (JSON): layout, hotkeys, modifier mapping, Mac display
//! and pointer parameters, the paired Mac's device id. Never holds input
//! history. Unknown fields (e.g. keys from older versions) are ignored.

use serde::{Deserialize, Serialize};

use crate::keymap::{Chord, ModifierMap};
use crate::layout::{LRect, Layout, Screen};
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
    /// First paired Mac (kept for older versions; see `hid_hosts`).
    pub hid_host: Option<String>,
    /// WinRT device ids of all paired Macs, in pairing order.
    pub hid_hosts: Vec<String>,
    /// Names the user gave the paired Macs (device id -> name).
    pub host_names: std::collections::BTreeMap<String, String>,
    /// Screen arrangement: top-left corner of each Mac (device id -> [x, y])
    /// with this PC's screen at (0, 0), in PC pixels. A Mac's size there is
    /// its display size divided by `pointer_scale`.
    pub host_layout: std::collections::BTreeMap<String, [f64; 2]>,
}

impl Settings {
    /// All paired Macs (merges the older single `hid_host`).
    pub fn hosts(&self) -> Vec<String> {
        let mut v = self.hid_hosts.clone();
        if let Some(h) = &self.hid_host {
            if !v.contains(h) {
                v.insert(0, h.clone());
            }
        }
        v
    }

    pub fn add_host(&mut self, id: String) {
        let mut v = self.hosts();
        if !v.contains(&id) {
            v.push(id);
        }
        self.hid_host = v.first().cloned();
        self.hid_hosts = v;
    }

    /// A Mac's size in the arrangement (PC pixels of pointer travel).
    pub fn mac_size(&self) -> (f64, f64) {
        let k = if self.pointer_scale > 0.0 { self.pointer_scale } else { 1.0 };
        (self.mac_width as f64 / k, self.mac_height as f64 / k)
    }

    /// The arrangement for a PC screen of `pc_w` x `pc_h` pixels. Macs
    /// without a saved place go beyond `remote_edge`, after the others.
    /// All Macs start offline.
    pub fn layout(&self, pc_w: f64, pc_h: f64) -> Layout {
        let mut l = Layout::pc_only(pc_w, pc_h);
        let (w, h) = self.mac_size();
        let hosts = self.hosts();
        for id in &hosts {
            if let Some([x, y]) = self.host_layout.get(id) {
                l.screens.push(Screen { id: Some(id.clone()), rect: LRect { x: *x, y: *y, w, h }, online: false });
            }
        }
        for id in &hosts {
            if !self.host_layout.contains_key(id) {
                let rect = l.free_spot(w, h, self.remote_edge);
                l.screens.push(Screen { id: Some(id.clone()), rect, online: false });
            }
        }
        l
    }

    /// The Macs' size changed from `old` (pointer speed or display size):
    /// move them so they keep touching what they touched. Coordinates
    /// beyond the PC's edges scale with the Mac size; those within the
    /// PC's span stay.
    pub fn rescale_layout(&mut self, old: (f64, f64), pc: (f64, f64)) {
        let new = self.mac_size();
        let f = |v: f64, span: f64, r: f64| if v < 0.0 { v * r } else if v > span { span + (v - span) * r } else { v };
        let (rx, ry) = (new.0 / old.0.max(1.0), new.1 / old.1.max(1.0));
        for p in self.host_layout.values_mut() {
            *p = [f(p[0], pc.0, rx).round(), f(p[1], pc.1, ry).round()];
        }
    }

    /// Save the places of Macs that had none yet (as `layout` put them).
    pub fn fix_layout(&mut self, l: &Layout) {
        for s in &l.screens {
            if let Some(id) = &s.id {
                self.host_layout.entry(id.clone()).or_insert([s.rect.x, s.rect.y]);
            }
        }
    }

    pub fn forget_hosts(&mut self) {
        self.hid_host = None;
        self.hid_hosts.clear();
        self.host_names.clear();
        self.host_layout.clear();
    }

    pub fn forget_host(&mut self, id: &str) {
        let mut v = self.hosts();
        v.retain(|h| h != id);
        self.hid_host = v.first().cloned();
        self.hid_hosts = v;
        self.host_names.remove(id);
        self.host_layout.remove(id);
    }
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
            hid_hosts: Vec::new(),
            host_names: Default::default(),
            host_layout: Default::default(),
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
        self.router_config_for(1920.0, 1080.0)
    }

    /// Router settings for a PC screen of `pc_w` x `pc_h` pixels.
    pub fn router_config_for(&self, pc_w: f64, pc_h: f64) -> Result<RouterConfig, String> {
        let switch_hotkey: Chord = self.switch_hotkey.parse()?;
        let panic_hotkey: Chord = self.panic_hotkey.parse()?;
        if switch_hotkey == panic_hotkey {
            return Err("switch and panic hotkeys must differ".into());
        }
        Ok(RouterConfig {
            layout: self.layout(pc_w, pc_h),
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

    #[test]
    fn several_hosts() {
        let mut s = Settings::default();
        s.hid_host = Some("old".into()); // written by 0.10 and earlier
        assert_eq!(s.hosts(), vec!["old".to_string()]);
        s.add_host("b".into());
        s.add_host("c".into());
        s.add_host("b".into());
        assert_eq!(s.hosts(), vec!["old", "b", "c"]);
        s.host_names.insert("b".into(), "Den".into());
        s.forget_host("old");
        assert_eq!(s.hosts(), vec!["b", "c"]);
        assert_eq!(s.hid_host.as_deref(), Some("b"));
        s.forget_host("b");
        assert!(s.host_names.is_empty());
        s.forget_hosts();
        assert!(s.hosts().is_empty());
    }

    #[test]
    fn layout_places_new_macs_and_keeps_saved_ones() {
        let mut s = Settings::default();
        s.add_host("a".into());
        s.add_host("b".into());
        s.host_layout.insert("b".into(), [-1512.0, 540.0]);
        let l = s.layout(1920.0, 1080.0);
        let r = |id: &str| l.screens[l.index_of(id).unwrap()].rect;
        assert_eq!((r("b").x, r("b").y), (-1512.0, 540.0));
        assert_eq!((r("a").x, r("a").y), (1920.0, 0.0)); // remote_edge Right
        s.fix_layout(&l);
        assert_eq!(s.host_layout.get("a"), Some(&[1920.0, 0.0]));
        // half the pointer speed: Macs twice as big, still touching
        s.host_layout.insert("c".into(), [-3024.0, 540.0]); // left of b
        s.add_host("c".into());
        s.pointer_scale = 0.5;
        s.rescale_layout((1512.0, 982.0), (1920.0, 1080.0));
        assert_eq!(s.host_layout.get("a"), Some(&[1920.0, 0.0]));
        assert_eq!(s.host_layout.get("b"), Some(&[-3024.0, 540.0]));
        assert_eq!(s.host_layout.get("c"), Some(&[-6048.0, 540.0]));
        s.forget_host("a");
        assert!(!s.host_layout.contains_key("a"));
    }
}
