//! Persistent settings (JSON): layout, hotkeys, modifier mapping, device display
//! and pointer parameters, the paired device's id. Never holds input
//! history. Unknown fields (e.g. keys from older versions) are ignored.

use serde::{Deserialize, Serialize};

use crate::keymap::{Chord, ModifierMap};
use crate::layout::{LRect, Layout, Screen, SeamRange};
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

/// Language of the app's own texts.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    En,
    Zh,
    /// The display language of the operating system (also for any value not
    /// known here, so a typo does not stop the program from starting).
    #[default]
    #[serde(other)]
    Auto,
}

/// How long to advertise for paired devices that are offline.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", from = "OfflineAdvertisingInFile")]
pub enum OfflineAdvertising {
    /// For a while, and again for a moment when the pointer touches the edge
    /// where an offline device is.
    #[default]
    Smart,
    /// Until all are connected.
    Always,
    /// For a while; then only when asked.
    Timed,
}

impl OfflineAdvertising {
    pub fn from_name(name: &str) -> Option<OfflineAdvertising> {
        match name {
            "smart" => Some(OfflineAdvertising::Smart),
            "always" => Some(OfflineAdvertising::Always),
            "timed" => Some(OfflineAdvertising::Timed),
            _ => None,
        }
    }
}

/// It was a switch (`advertise_while_offline`) in early builds of 0.35.0.
#[derive(Deserialize)]
#[serde(untagged)]
enum OfflineAdvertisingInFile {
    Switch(bool),
    Name(String),
}

impl From<OfflineAdvertisingInFile> for OfflineAdvertising {
    fn from(v: OfflineAdvertisingInFile) -> Self {
        match v {
            OfflineAdvertisingInFile::Switch(true) => OfflineAdvertising::Always,
            OfflineAdvertisingInFile::Switch(false) => OfflineAdvertising::Smart,
            // A typo does not stop the program from starting.
            OfflineAdvertisingInFile::Name(n) => OfflineAdvertising::from_name(&n).unwrap_or_default(),
        }
    }
}

impl Language {
    /// The value with this name in the settings file; unlike loading a file,
    /// an unknown name is refused.
    pub fn from_name(name: &str) -> Option<Language> {
        match name {
            "auto" => Some(Language::Auto),
            "en" => Some(Language::En),
            "zh" => Some(Language::Zh),
            _ => None,
        }
    }
}

/// What the other computer is (sets sensible key defaults and labels).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostKind {
    Mac,
    Windows,
}

/// Settings of one paired computer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HostSettings {
    pub kind: HostKind,
    /// Display size: points on a Mac ("looks like"), scaled pixels on
    /// Windows (resolution / scale).
    pub width: u32,
    pub height: u32,
    /// Its display units per pixel of this PC's pointer motion.
    pub pointer_scale: f64,
    pub invert_wheel: bool,
    pub modifier_preset: ModifierPreset,
}

impl Default for HostSettings {
    fn default() -> Self {
        HostSettings { kind: HostKind::Mac, width: 1512, height: 982, pointer_scale: 1.0, invert_wheel: false, modifier_preset: ModifierPreset::SwapAltWin }
    }
}

impl HostSettings {
    pub fn set_kind(&mut self, k: HostKind) {
        self.kind = k;
        self.modifier_preset = match k {
            HostKind::Mac => ModifierPreset::SwapAltWin,
            HostKind::Windows => ModifierPreset::Identity,
        };
    }
    pub fn modifier_map(&self) -> ModifierMap {
        match self.modifier_preset {
            ModifierPreset::SwapAltWin => ModifierMap::pc_to_mac(),
            ModifierPreset::Identity => ModifierMap::identity(),
        }
    }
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
    /// The device's main display size in
    /// points (on a Mac: System Settings › Displays, "looks like").
    pub mac_width: u32,
    pub mac_height: u32,
    /// Standard-HID mode: absolute (exact return edge) or relative pointer.
    pub pointer_mode: crate::hid::PointerMode,
    /// Standard-HID mode: pointer report period in ms. Keep it at or above
    /// what a Mac consumes (~60/s): faster sends queue up and lag.
    pub hid_report_interval_ms: f64,
    /// First paired device (kept for older versions; see `hid_hosts`).
    pub hid_host: Option<String>,
    /// WinRT device ids of all paired devices, in pairing order.
    pub hid_hosts: Vec<String>,
    /// Names the user gave the paired devices (device id -> name).
    pub host_names: std::collections::BTreeMap<String, String>,
    /// Screen arrangement: top-left corner of each device (device id -> [x, y])
    /// with this PC's screen at (0, 0), in PC pixels. A device's size there is
    /// its display size divided by `pointer_scale`.
    pub host_layout: std::collections::BTreeMap<String, [f64; 2]>,
    /// Units of `host_layout`: 0 = 0.12.0 (PC physical pixels, device sized
    /// by pointer travel), 1 = display units (PC scaled pixels, device points).
    pub layout_units: u32,
    /// Per paired computer (device id); missing ones take the defaults
    /// from `mac_width`, `mac_height`, `pointer_scale`, `invert_wheel`,
    /// `modifier_preset` (the values before 0.13).
    pub host_settings: std::collections::BTreeMap<String, HostSettings>,
    /// Edges between two devices that the person switched off (device ids).
    /// An entry goes away once the two no longer touch, so placing them
    /// side by side again joins them again.
    pub seam_cuts: Vec<[String; 2]>,
    /// Crossings the person shortened: the pointer passes between those two
    /// screens only through `lo..hi` of the stretch they share. No entry =
    /// the whole stretch. Goes away like `seam_cuts`.
    pub seam_ranges: Vec<SeamRange>,
    /// Set by hand in the file; read at the start.
    pub language: Language,
    /// Set by hand in the file; read at the start. false (the default):
    /// advertise neither connectable nor discoverable while every paired
    /// device is connected.
    pub advertise_when_connected: bool,
    /// How long to advertise for paired devices that are offline.
    #[serde(alias = "advertise_while_offline")]
    pub offline_advertising: OfflineAdvertising,
    /// Switch off the classic Bluetooth services Windows sets up for a newly
    /// paired device.
    pub disable_classic_services: bool,
    /// Ask the device to confirm pointer reports, and send only the latest
    /// position while it does not keep up.
    pub confirm_delivery: bool,
    /// Remove Windows' copy of the identity key of a paired device that
    /// connects from a public address, so that Windows does not connect to it.
    pub drop_host_key: bool,
    /// Devices whose key was removed since they were paired.
    pub host_keys_dropped: Vec<String>,
}

impl Settings {
    /// All paired devices (merges the older single `hid_host`).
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

    /// Settings of one paired computer (defaults if never changed).
    pub fn host(&self, id: &str) -> HostSettings {
        self.host_settings.get(id).cloned().unwrap_or_else(|| HostSettings {
            kind: HostKind::Mac,
            width: self.mac_width,
            height: self.mac_height,
            pointer_scale: self.pointer_scale,
            invert_wheel: self.invert_wheel,
            modifier_preset: self.modifier_preset,
        })
    }

    pub fn host_mut(&mut self, id: &str) -> &mut HostSettings {
        let d = self.host(id);
        self.host_settings.entry(id.to_string()).or_insert(d)
    }

    /// The arrangement for this PC's screen of `pc_w` x `pc_h` scaled
    /// pixels. Every screen has its display size. Devices without a saved
    /// place go beyond `remote_edge`, after the others. All start offline.
    pub fn layout(&self, pc_w: f64, pc_h: f64) -> Layout {
        let mut l = Layout::pc_only(pc_w, pc_h);
        let hosts = self.hosts();
        let size = |id: &str| {
            let h = self.host(id);
            (h.width as f64, h.height as f64)
        };
        for id in &hosts {
            if let Some([x, y]) = self.host_layout.get(id) {
                let (w, h) = size(id);
                l.screens.push(Screen { id: Some(id.clone()), rect: LRect { x: *x, y: *y, w, h }, online: false });
            }
        }
        for id in &hosts {
            if !self.host_layout.contains_key(id) {
                let (w, h) = size(id);
                let rect = l.free_spot(w, h, self.remote_edge);
                l.screens.push(Screen { id: Some(id.clone()), rect, online: false });
            }
        }
        l.cut = self.seam_cuts.iter().map(|[a, b]| (a.clone(), b.clone())).collect();
        l.set_ranges(&self.seam_ranges);
        l
    }

    /// Switch the edge between devices `a` and `b` off (`on` = false) or on.
    pub fn set_seam(&mut self, a: &str, b: &str, on: bool) {
        self.seam_cuts.retain(|[x, y]| !((x == a && y == b) || (x == b && y == a)));
        if !on && a != b {
            self.seam_cuts.push([a.to_string(), b.to_string()]);
        }
    }

    /// Let the pointer cross between screens `a` and `b` (device ids or
    /// `layout::PC_ID`) only through `lo..hi` of the stretch they share in
    /// `l`, the current arrangement; 0..1 = all of it. False = refused:
    /// unknown screens, not touching, or no proper range.
    pub fn set_seam_range(&mut self, l: &Layout, a: &str, b: &str, lo: f64, hi: f64) -> bool {
        let Ok(r) = l.fitted(a, b, lo, hi) else { return false };
        self.seam_ranges.retain(|r| !r.is_pair(a, b));
        self.seam_ranges.extend(r);
        true
    }

    /// Drop switched-off edges and shortened crossings whose screens no
    /// longer touch (moved apart, resized or forgotten).
    pub fn prune_seams(&mut self, pc_w: f64, pc_h: f64) {
        if self.seam_cuts.is_empty() && self.seam_ranges.is_empty() {
            return;
        }
        let l = self.layout(pc_w, pc_h);
        self.seam_cuts.retain(|[a, b]| match (l.index_of(a), l.index_of(b)) {
            (Some(i), Some(j)) => l.touching(i, j),
            _ => false,
        });
        self.seam_ranges.retain(|r| l.fitted(&r.a, &r.b, 0.0, 1.0).is_ok());
    }

    /// Convert 0.12.0 places (PC physical pixels, devices sized display /
    /// pointer_scale) to display units, keeping what touched touching.
    pub fn migrate_layout(&mut self, pc_phys: (f64, f64), pc: (f64, f64)) {
        if self.layout_units == 0 {
            let k = if self.pointer_scale > 0.0 { self.pointer_scale } else { 1.0 };
            let f = |v: f64, phys: f64, new: f64| if v < 0.0 { v * k } else if v > phys { new + (v - phys) * k } else { v * new / phys.max(1.0) };
            for p in self.host_layout.values_mut() {
                *p = [f(p[0], pc_phys.0, pc.0).round(), f(p[1], pc_phys.1, pc.1).round()];
            }
            self.layout_units = 1;
        }
    }

    /// Computer `id` changed size from `old` to its current size: keep it
    /// touching the side facing this PC, and move whatever sits further
    /// out on that side along with it.
    pub fn resize_host(&mut self, id: &str, old: (f64, f64)) {
        let h = self.host(id);
        let (dw, dh) = (h.width as f64 - old.0, h.height as f64 - old.1);
        let Some([x, y]) = self.host_layout.get(id).copied() else { return };
        let left = x + old.0 <= 0.5; // left of the PC: keep its right edge
        let above = y + old.1 <= 0.5; // above the PC: keep its bottom edge
        for (other, p) in self.host_layout.iter_mut() {
            let me = other == id;
            if left && (me || p[0] < x) {
                p[0] -= dw;
            }
            if above && (me || p[1] < y) {
                p[1] -= dh;
            }
        }
    }

    /// Save the places of devices that had none yet (as `layout` put them).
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
        self.host_keys_dropped.clear();
        self.host_names.clear();
        self.host_layout.clear();
        self.host_settings.clear();
        self.seam_cuts.clear();
        self.seam_ranges.clear();
    }

    pub fn forget_host(&mut self, id: &str) {
        let mut v = self.hosts();
        v.retain(|h| h != id);
        self.hid_host = v.first().cloned();
        self.hid_hosts = v;
        self.host_keys_dropped.retain(|h| h != id);
        self.host_names.remove(id);
        self.host_layout.remove(id);
        self.host_settings.remove(id);
        self.seam_cuts.retain(|[a, b]| a != id && b != id);
        self.seam_ranges.retain(|r| r.a != id && r.b != id);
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
            layout_units: 0,
            host_settings: Default::default(),
            seam_cuts: Vec::new(),
            seam_ranges: Vec::new(),
            language: Language::Auto,
            advertise_when_connected: false,
            offline_advertising: OfflineAdvertising::Smart,
            disable_classic_services: true,
            confirm_delivery: true,
            drop_host_key: true,
            host_keys_dropped: Vec::new(),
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
            screen_mods: {
                let l = self.layout(pc_w, pc_h);
                l.screens.iter().map(|sc| sc.id.as_ref().map(|id| self.host(id).modifier_map()).unwrap_or_else(ModifierMap::identity)).collect()
            },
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
        assert!(!s3.advertise_when_connected);
        assert_eq!(s3.offline_advertising, OfflineAdvertising::Smart);
        assert!(s3.disable_classic_services);
        assert!(s3.confirm_delivery);
        assert!(!serde_json::from_str::<Settings>(r#"{"confirm_delivery":false}"#).unwrap().confirm_delivery);
        assert!(!serde_json::from_str::<Settings>(r#"{"disable_classic_services":false}"#).unwrap().disable_classic_services);
        assert!(serde_json::from_str::<Settings>(r#"{"advertise_when_connected":true}"#).unwrap().advertise_when_connected);
        // fields of removed features (0.16-0.18) do not stop a file from loading
        let s4: Settings = serde_json::from_str(r#"{"remote_edge":"Left","seam_cuts":[["a","b"]],"auto_reset_bluetooth":true,"idle_link_power_saving":true,"link_keepalive":true}"#).unwrap();
        assert_eq!((s4.remote_edge, s4.seam_cuts.len()), (Edge::Left, 1));
        // the same for one of a test build of 0.36.0, and the settings after it
        let s5: Settings = serde_json::from_str(r#"{"pair_in_app":false,"remote_edge":"Left"}"#).unwrap();
        assert_eq!(s5.remote_edge, Edge::Left);
        assert!(s5.drop_host_key && s5.host_keys_dropped.is_empty());
        let mut s6: Settings = serde_json::from_str(r#"{"drop_host_key":false,"hid_hosts":["a","b"],"host_keys_dropped":["a","b"]}"#).unwrap();
        assert!(!s6.drop_host_key);
        s6.forget_host("a");
        assert_eq!(s6.host_keys_dropped, ["b"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn offline_advertising_names_and_the_old_switch() {
        use OfflineAdvertising::*;
        let load = |s: &str| serde_json::from_str::<Settings>(s).unwrap().offline_advertising;
        assert_eq!(load(r#"{"advertise_while_offline":true}"#), Always);
        assert_eq!(load(r#"{"advertise_while_offline":false}"#), Smart);
        assert_eq!(load(r#"{"offline_advertising":"sometimes"}"#), Smart);
        for (m, name) in [(Smart, "smart"), (Always, "always"), (Timed, "timed")] {
            assert_eq!(OfflineAdvertising::from_name(name), Some(m));
            let s = serde_json::to_string(&Settings { offline_advertising: m, ..Default::default() }).unwrap();
            assert!(s.contains(&format!("\"offline_advertising\":\"{name}\"")) && !s.contains("advertise_while_offline"));
            assert_eq!(load(&s), m);
        }
        assert_eq!(OfflineAdvertising::from_name("sometimes"), None);
    }

    #[test]
    fn language_names() {
        for l in [Language::Auto, Language::En, Language::Zh] {
            let saved = serde_json::to_value(l).unwrap();
            assert_eq!(Language::from_name(saved.as_str().unwrap()), Some(l));
        }
        for name in ["", "xx", "EN", "zh-CN"] {
            assert_eq!(Language::from_name(name), None, "{name:?}");
        }
    }

    #[test]
    fn language_setting() {
        let load = |s: &str| serde_json::from_str::<Settings>(s).unwrap().language;
        assert_eq!(load(r#"{"remote_edge":"Left"}"#), Language::Auto); // before 0.24
        assert_eq!(load(r#"{"language":"auto"}"#), Language::Auto);
        assert_eq!(load(r#"{"language":"en"}"#), Language::En);
        assert_eq!(load(r#"{"language":"zh"}"#), Language::Zh);
        assert_eq!(load(r#"{"language":"xx"}"#), Language::Auto);
        for (l, text) in [(Language::Auto, "auto"), (Language::En, "en"), (Language::Zh, "zh")] {
            assert_eq!(serde_json::to_value(l).unwrap(), text);
        }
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
    fn layout_places_new_devices_and_keeps_saved_ones() {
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
        // b (left of the PC) gets wider: keeps its right edge; c further left moves along
        s.host_layout.insert("c".into(), [-3024.0, 540.0]);
        s.add_host("c".into());
        s.host_mut("b").width = 2000;
        s.resize_host("b", (1512.0, 982.0));
        assert_eq!(s.host_layout.get("b"), Some(&[-2000.0, 540.0]));
        assert_eq!(s.host_layout.get("c"), Some(&[-3512.0, 540.0]));
        assert_eq!(s.host_layout.get("a"), Some(&[1920.0, 0.0]));
        let l2 = s.layout(1920.0, 1080.0);
        assert_eq!(l2.screens[l2.index_of("b").unwrap()].rect.w, 2000.0); // b drawn at its own size
        s.forget_host("a");
        assert!(!s.host_layout.contains_key("a"));
    }

    #[test]
    fn switched_off_seams_come_back_when_moved_together_again() {
        let mut s = Settings::default();
        s.add_host("a".into());
        s.add_host("b".into());
        s.host_layout.insert("a".into(), [1920.0, -400.0]);
        s.host_layout.insert("b".into(), [1920.0, 582.0]); // a is 982 high
        s.set_seam("b", "a", false);
        s.prune_seams(1920.0, 1080.0);
        assert_eq!(s.seam_cuts.len(), 1, "still touching: stays off");
        let l = s.layout(1920.0, 1080.0);
        assert!(l.is_cut(l.index_of("a").unwrap(), l.index_of("b").unwrap()));
        // moved apart: the switch is dropped
        s.host_layout.insert("b".into(), [1920.0, 1200.0]);
        s.prune_seams(1920.0, 1080.0);
        assert!(s.seam_cuts.is_empty());
        // back together: joined again
        s.host_layout.insert("b".into(), [1920.0, 582.0]);
        let l = s.layout(1920.0, 1080.0);
        assert!(!l.is_cut(l.index_of("a").unwrap(), l.index_of("b").unwrap()));
        // switching on, and forgetting, remove the entry
        s.set_seam("a", "b", false);
        s.set_seam("a", "b", true);
        assert!(s.seam_cuts.is_empty());
        s.set_seam("a", "b", false);
        s.forget_host("a");
        assert!(s.seam_cuts.is_empty());
    }

    #[test]
    fn shortened_crossings_are_checked_saved_and_dropped() {
        use crate::layout::PC_ID;
        let pc = (1920.0, 1080.0);
        let mut s = Settings::default();
        s.add_host("a".into());
        s.add_host("b".into());
        s.host_layout.insert("a".into(), [1920.0, 0.0]);
        s.host_layout.insert("b".into(), [1920.0, 982.0]); // below a; touches the PC over 98
        let l = s.layout(pc.0, pc.1);
        // refused: unknown, same screen, bad numbers
        for (a, b, lo, hi) in [("a", "x", 0.0, 0.5), ("a", "a", 0.0, 0.5), (PC_ID, PC_ID, 0.0, 0.5), ("a", PC_ID, 0.6, 0.4), ("a", PC_ID, f64::NAN, 0.4), ("a", PC_ID, 0.0, f64::INFINITY)] {
            assert!(!s.set_seam_range(&l, a, b, lo, hi), "{a} {b} {lo} {hi}");
        }
        assert!(s.seam_ranges.is_empty());
        assert!(s.set_seam_range(&l, "a", PC_ID, 0.0, 0.3));
        assert!(s.set_seam_range(&l, "a", "b", 0.5, 0.5001));
        assert!((s.seam_ranges[1].hi - 0.6).abs() < 1e-9, "minimum length");
        // one entry per pair, either order; the whole stretch is not stored
        assert!(s.set_seam_range(&l, PC_ID, "a", 0.0, 0.4));
        assert_eq!(s.seam_ranges.len(), 2);
        assert!(s.set_seam_range(&l, "b", "a", 0.0, 1.0));
        assert_eq!(s.seam_ranges, vec![SeamRange { a: PC_ID.into(), b: "a".into(), lo: 0.0, hi: 0.4 }]);
        // a cut and a range on the same pair do not disturb each other
        s.set_seam_range(&l, "a", "b", 0.2, 0.7);
        s.set_seam("a", "b", false);
        s.prune_seams(pc.0, pc.1);
        s.set_seam("a", "b", true);
        assert_eq!(s.seam_ranges.len(), 2);
        // saved, loaded, applied
        let s2: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(s2.seam_ranges, s.seam_ranges);
        assert_eq!(s2.layout(pc.0, pc.1).ranges(), &s.seam_ranges[..]);
        // b moved away: only its entry goes, and it does not come back
        s.host_layout.insert("b".into(), [1920.0, 1500.0]);
        s.prune_seams(pc.0, pc.1);
        assert_eq!(s.seam_ranges.len(), 1);
        assert!(!s.set_seam_range(&s.layout(pc.0, pc.1), "a", "b", 0.0, 0.5), "not touching");
        s.host_layout.insert("b".into(), [1920.0, 982.0]);
        assert_eq!(s.layout(pc.0, pc.1).ranges().len(), 1);
        s.forget_host("a");
        assert!(s.seam_ranges.is_empty());
        // settings written before 0.17
        let old: Settings = serde_json::from_str(r#"{"hid_hosts":["a","b"],"seam_cuts":[["a","b"]]}"#).unwrap();
        assert!(old.seam_ranges.is_empty() && old.seam_cuts.len() == 1);
    }

    #[test]
    fn per_host_settings_and_migration() {
        let mut s = Settings::default();
        s.pointer_scale = 0.35;
        s.mac_width = 1920;
        s.mac_height = 1080;
        s.add_host("a".into());
        s.add_host("w".into());
        // 0.12.0 places: a right of a 2560-px-wide PC, w left of it (sizes / 0.35)
        s.host_layout.insert("a".into(), [2560.0, 0.0]);
        s.host_layout.insert("w".into(), [-1920.0 / 0.35, 0.0]);
        s.migrate_layout((2560.0, 1440.0), (1707.0, 960.0));
        assert_eq!(s.host_layout.get("a"), Some(&[1707.0, 0.0]));
        assert_eq!(s.host_layout.get("w"), Some(&[-1920.0, 0.0]));
        s.migrate_layout((2560.0, 1440.0), (1707.0, 960.0)); // only once
        assert_eq!(s.host_layout.get("w"), Some(&[-1920.0, 0.0]));
        // defaults come from the old global values; each computer has its own
        assert_eq!(s.host("a").pointer_scale, 0.35);
        s.host_mut("w").set_kind(HostKind::Windows);
        s.host_mut("w").pointer_scale = 1.0;
        assert_eq!(s.host("a").pointer_scale, 0.35);
        assert_eq!(s.host("w").modifier_preset, ModifierPreset::Identity);
        assert_eq!(s.host("a").modifier_preset, ModifierPreset::SwapAltWin);
        let cfg = s.router_config().unwrap();
        assert_eq!(cfg.screen_mods.len(), 3);
        assert_eq!(cfg.screen_mods[2], ModifierMap::identity());
    }
}
