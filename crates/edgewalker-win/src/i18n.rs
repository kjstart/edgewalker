//! The program's own words (tray, message boxes) in English and Simplified
//! Chinese, and the choice between them. The app window has its own table
//! (`TEXT` in `ui/index.html`). The log and the command line stay English.
//!
//! To change or add a text: `Text` lists them, `EN` and `ZH` hold them; a
//! text missing in one language does not compile. `{name}` parts are filled
//! in where the text is used.

use std::sync::atomic::{AtomicU8, Ordering};

use edgewalker_core::config::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

impl Lang {
    /// `setting` decides; with `Auto` it is the Windows display language
    /// `langid` (any Chinese: `Zh`, everything else: `En`).
    pub fn choose(setting: Language, langid: u16) -> Lang {
        const LANG_CHINESE: u16 = 0x04;
        match setting {
            Language::En => Lang::En,
            Language::Zh => Lang::Zh,
            // the low 10 bits are the primary language, the rest the region
            Language::Auto if langid & 0x3FF == LANG_CHINESE => Lang::Zh,
            Language::Auto => Lang::En,
        }
    }

    /// For `<html lang>`.
    pub fn html(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Zh => "zh-CN",
        }
    }

    pub fn text(self) -> &'static Text {
        match self {
            Lang::En => &EN,
            Lang::Zh => &ZH,
        }
    }
}

/// The language in use. Empty until the first use or the first `set`.
struct Current(AtomicU8);

impl Current {
    const fn new() -> Current {
        Current(AtomicU8::new(0))
    }

    fn get(&self) -> Option<Lang> {
        match self.0.load(Ordering::Relaxed) {
            0 => None,
            1 => Some(Lang::En),
            _ => Some(Lang::Zh),
        }
    }

    fn code(lang: Lang) -> u8 {
        match lang {
            Lang::En => 1,
            Lang::Zh => 2,
        }
    }

    fn set(&self, lang: Lang) {
        self.0.store(Self::code(lang), Ordering::Relaxed);
    }

    /// Fill in `lang` unless a language was set meanwhile; returns the one
    /// in use.
    fn init(&self, lang: Lang) -> Lang {
        let _ = self.0.compare_exchange(0, Self::code(lang), Ordering::Relaxed, Ordering::Relaxed);
        self.get().unwrap_or(lang)
    }
}

static CURRENT: Current = Current::new();

fn resolve(setting: Language) -> Lang {
    Lang::choose(setting, unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() })
}

/// The language in use. The first call reads the settings by itself: the
/// first message may come before anything else loads them.
pub fn lang() -> Lang {
    CURRENT.get().unwrap_or_else(|| CURRENT.init(resolve(crate::config::load().map(|(s, _)| s.language).unwrap_or_default())))
}

/// Use `setting` for every text shown from now on.
pub fn set(setting: Language) {
    CURRENT.set(resolve(setting));
}

/// The texts in the language in use.
pub fn text() -> &'static Text {
    lang().text()
}

pub struct Text {
    // tray tooltip and the status line of its menu
    pub on_pc: &'static str,
    pub on_device: &'static str,
    pub paused: &'static str,
    pub link_waiting: &'static str,
    pub link_not_ready: &'static str,
    pub link_connected: &'static str,
    /// the adapter did not answer; Windows may be wrong about "connected"
    pub link_doubtful: &'static str,
    // tray menu
    pub open: &'static str,
    pub share: &'static str,
    pub switch_now: &'static str,
    pub pairing: &'static str,
    pub pair_first: &'static str,
    pub pair_another: &'static str,
    pub forget: &'static str,
    pub about: &'static str,
    pub quit: &'static str,
    // notifications (Windows shows at most 63 and 255 characters)
    pub paired_title: &'static str,
    pub paired_body: &'static str,
    pub adapter_title: &'static str,
    pub adapter_body: &'static str,
    // message boxes
    pub this_pc: &'static str,
    /// name of a paired device whose real name is not known
    pub device: &'static str,
    pub pair_title: &'static str,
    pub pair_same: &'static str,
    pub pair_ask: &'static str,
    pub pair_type: &'static str,
    pub pair_expired_title: &'static str,
    pub pair_expired: &'static str,
    /// `{name}`: this PC's name
    pub pair_steps: &'static str,
    pub forget_ask: &'static str,
    pub about_title: &'static str,
    /// `{version}`, `{site}`, `{source}`
    pub about_body: &'static str,
    pub already_running: &'static str,
    /// `{error}`: the technical reason, in English
    pub start_failed: &'static str,
    // after the fixed Bluetooth address was switched
    /// with no paired device
    pub address_ready_title: &'static str,
    pub address_ready: &'static str,
    pub address_changed_title: &'static str,
    pub address_changed: &'static str,
    pub address_restart_title: &'static str,
    pub address_restart: &'static str,
    pub address_failed_title: &'static str,
    pub address_declined: &'static str,
    pub address_failed: &'static str,
    // shown on the Keyboard page
    pub hotkeys_same: &'static str,
    pub hotkey_refused: &'static str,
}

static EN: Text = Text {
    on_pc: "Controlling this PC",
    on_device: "Controlling the device",
    paused: " (paused)",
    link_waiting: "waiting for a device to connect…",
    link_not_ready: "connected — not ready",
    link_connected: "connected",
    link_doubtful: "Bluetooth adapter not responding",
    open: "Open Edgewalker",
    share: "Share keyboard and mouse",
    switch_now: "Switch now",
    pairing: "Pairing…",
    pair_first: "Pair a device…",
    pair_another: "Pair another device…",
    forget: "Forget paired devices…",
    about: "About",
    quit: "Quit",
    paired_title: "Device paired",
    paired_body: "Move the pointer past the screen edge to control the device.",
    adapter_title: "Bluetooth adapter not responding",
    adapter_body: "Input stays on this PC for now. To try the device anyway, press the switch shortcut. If it does not react: replug a USB adapter; with built-in Bluetooth, save your work and restart the PC.",
    this_pc: "this PC",
    device: "Device",
    pair_title: "Edgewalker — pair a device",
    pair_same: "Same number on the device?",
    pair_ask: "Pair this device?",
    pair_type: "Type this number on the device:",
    pair_expired_title: "Not confirmed in time",
    pair_expired: "Connect again on the device.",
    pair_steps: "Pair a device with this PC (steps shown for a Mac)\n\n\
        1. On the device open System Settings › Bluetooth.\n\
        2. Under Nearby Devices find \"{name}\" with a Bluetooth icon and a Connect button, and click Connect.\n   \
        • Do NOT use the entry with a monitor icon (that pairs this PC as an audio device).\n   \
        • Entries showing Disconnect are not this one.\n\
        3. Edgewalker shows a number. If the device shows the same one, confirm on both.\n\
        4. If Keyboard Setup Assistant opens, close it.\n\n\
        A notification appears here when the device is paired. Keep this window or not — pairing stays on for two minutes or until a device connects.",
    forget_ask: "Forget all paired devices?\n\nThis PC stops sending them keyboard and mouse input and removes them from Windows Bluetooth devices. Also remove this PC in the Bluetooth settings of each device (on a Mac: System Settings › Bluetooth › (i) › Forget This Device).",
    about_title: "About Edgewalker",
    about_body: "Edgewalker {version}\n\nShare this PC's keyboard and mouse with another device over Bluetooth.\n\n© 2026 Alvin Liu. Released under the MIT License.\n{site}\n\nSource code and updates:\n{source}\n\nOpen the website?",
    already_running: "Edgewalker is already running. Use its icon in the notification area.",
    start_failed: "Edgewalker could not start:\n\n{error}\n\nIs Bluetooth on?",
    address_ready_title: "Done",
    address_ready: "You can pair your devices now.",
    address_changed_title: "Pair your devices again",
    address_changed: "The Bluetooth address has changed. Forget each device here, forget this PC on the device, then pair again.",
    address_restart_title: "Restart Bluetooth",
    address_restart: "The setting is saved, but Bluetooth did not restart. Turn Bluetooth off and on in Windows, or restart the PC. Then forget each device here and this PC on the device, and pair again.",
    address_failed_title: "Nothing changed",
    address_declined: "Administrator rights were not given.",
    address_failed: "Windows did not accept the setting. The log has the reason.",
    hotkeys_same: "The two shortcuts must be different.",
    hotkey_refused: "Not saved: this shortcut can't be used.",
};

static ZH: Text = Text {
    on_pc: "正在控制这台电脑",
    on_device: "正在控制设备",
    paused: "（已暂停）",
    link_waiting: "正在等待设备连接…",
    link_not_ready: "已连接，尚未就绪",
    link_connected: "已连接",
    link_doubtful: "蓝牙适配器没有响应",
    open: "打开 Edgewalker",
    share: "共享键盘和鼠标",
    switch_now: "立即切换",
    pairing: "正在配对…",
    pair_first: "配对设备…",
    pair_another: "配对另一台设备…",
    forget: "移除已配对的设备…",
    about: "关于",
    quit: "退出",
    paired_title: "设备已配对",
    paired_body: "把指针移出屏幕边缘，即可控制设备。",
    adapter_title: "蓝牙适配器没有响应",
    adapter_body: "键鼠暂时留在这台电脑上。想试试设备是否可用，请按切换快捷键。如果设备没有反应：USB 适配器请拔下重插；电脑自带的蓝牙请保存工作后重启电脑。",
    this_pc: "这台电脑",
    device: "设备",
    pair_title: "Edgewalker — 配对设备",
    pair_same: "设备上的数字相同吗？",
    pair_ask: "与这台设备配对？",
    pair_type: "在设备上输入这个数字：",
    pair_expired_title: "超时未确认",
    pair_expired: "请在设备上重新连接。",
    pair_steps: "将设备与这台电脑配对（以 Mac 为例）\n\n\
        1. 在设备上打开系统设置 › 蓝牙。\n\
        2. 在“附近的设备”中找到带蓝牙图标和“连接”按钮的“{name}”，点按“连接”。\n   \
        • 不要选带显示器图标的那一项，它会把这台电脑配对成音频设备。\n   \
        • 显示“断开连接”的项目也不是。\n\
        3. Edgewalker 会显示一个数字。如果与设备上的相同，请在两边确认。\n\
        4. 如果弹出“键盘设置助理”，请关闭它。\n\n\
        配对成功后，这里会显示通知。可以关闭此窗口，配对会等待两分钟，或到有设备连接为止。",
    forget_ask: "要移除所有已配对的设备吗？\n\n这台电脑将不再向它们发送键盘和鼠标输入，并把它们从 Windows 的蓝牙设备中删除。还需要在每台设备的蓝牙设置中移除这台电脑（Mac 上：系统设置 › 蓝牙 › (i) › 忽略此设备）。",
    about_title: "关于 Edgewalker",
    about_body: "Edgewalker {version}\n\n通过蓝牙让另一台设备共用这台电脑的键盘和鼠标。\n\n© 2026 Alvin Liu。以 MIT 许可证发布。\n{site}\n\n源代码和更新：\n{source}\n\n要打开网站吗？",
    already_running: "Edgewalker 已在运行，请使用通知区域中的图标。",
    start_failed: "Edgewalker 无法启动：\n\n{error}\n\n蓝牙打开了吗？",
    address_ready_title: "已完成",
    address_ready: "现在可以配对设备了。",
    address_changed_title: "请重新配对设备",
    address_changed: "蓝牙地址已改变。请在这里移除每台设备，在设备上忽略这台电脑，然后重新配对。",
    address_restart_title: "请重启蓝牙",
    address_restart: "设置已保存，但蓝牙没有重启。请在 Windows 中关闭再打开蓝牙，或重启电脑。然后在这里移除每台设备，在设备上忽略这台电脑，再重新配对。",
    address_failed_title: "没有改动",
    address_declined: "没有获得管理员权限。",
    address_failed: "Windows 没有接受这个设置，原因见日志。",
    hotkeys_same: "两个快捷键不能相同。",
    hotkey_refused: "未保存：这个快捷键无法使用。",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_follows_windows_unless_set() {
        // zh-CN, zh-TW, zh-HK, zh-SG, zh-MO, neutral zh, zh-Hant
        for id in [0x0804, 0x0404, 0x0C04, 0x1004, 0x1404, 0x0004, 0x7C04] {
            assert_eq!(Lang::choose(Language::Auto, id), Lang::Zh, "{id:#06x}");
            assert_eq!(Lang::choose(Language::En, id), Lang::En);
        }
        // en-US, en-GB, ja-JP, ko-KR, de-DE, unknown
        for id in [0x0409, 0x0809, 0x0411, 0x0412, 0x0407, 0] {
            assert_eq!(Lang::choose(Language::Auto, id), Lang::En, "{id:#06x}");
            assert_eq!(Lang::choose(Language::Zh, id), Lang::Zh);
        }
    }

    #[test]
    fn current_language_can_be_switched() {
        let c = Current::new();
        assert_eq!(c.get(), None);
        assert_eq!(c.init(Lang::Zh), Lang::Zh);
        for l in [Lang::En, Lang::Zh, Lang::En] {
            c.set(l);
            assert_eq!(c.get(), Some(l));
        }
        // a late first use does not undo a switch
        assert_eq!(c.init(Lang::Zh), Lang::En);
    }

    #[test]
    fn notifications_fit() {
        for l in [Lang::En, Lang::Zh] {
            let t = l.text();
            for (title, body) in [(t.paired_title, t.paired_body), (t.pair_expired_title, t.pair_expired), (t.adapter_title, t.adapter_body), (t.address_ready_title, t.address_ready), (t.address_changed_title, t.address_changed), (t.address_restart_title, t.address_restart), (t.address_failed_title, t.address_declined), (t.address_failed_title, t.address_failed)] {
                assert!(title.encode_utf16().count() <= 63, "{title}");
                assert!(body.encode_utf16().count() <= 255, "{body}");
            }
        }
    }

    #[test]
    fn placeholders_match() {
        for (key, get) in [
            ("{name}", (|t| t.pair_steps) as fn(&Text) -> &'static str),
            ("{version}", |t| t.about_body),
            ("{site}", |t| t.about_body),
            ("{source}", |t| t.about_body),
            ("{error}", |t| t.start_failed),
        ] {
            for l in [Lang::En, Lang::Zh] {
                assert_eq!(get(l.text()).matches(key).count(), 1, "{key} in {l:?}");
            }
        }
    }
}
