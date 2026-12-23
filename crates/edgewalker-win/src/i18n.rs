//! The program's own words (tray, message boxes) in English and Simplified
//! Chinese, and the choice between them. The app window has its own table
//! (`TEXT` in `ui/index.html`). The log and the command line stay English.
//!
//! To change or add a text: `Text` lists them, `EN` and `ZH` hold them; a
//! text missing in one language does not compile. `{name}` parts are filled
//! in where the text is used.

use std::sync::OnceLock;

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

/// The language of this run, chosen at the first use. Reads the settings by
/// itself: the first message may come before anything else loads them.
pub fn lang() -> Lang {
    static LANG: OnceLock<Lang> = OnceLock::new();
    *LANG.get_or_init(|| {
        let setting = crate::config::load().map(|(s, _)| s.language).unwrap_or_default();
        Lang::choose(setting, unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() })
    })
}

/// The texts in the language of this run.
pub fn text() -> &'static Text {
    lang().text()
}

pub struct Text {
    // tray tooltip and the status line of its menu
    pub on_pc: &'static str,
    pub on_mac: &'static str,
    pub paused: &'static str,
    pub link_waiting: &'static str,
    pub link_not_ready: &'static str,
    pub link_connected: &'static str,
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
    // notification
    pub paired_title: &'static str,
    pub paired_body: &'static str,
    // message boxes
    pub this_pc: &'static str,
    pub pair_title: &'static str,
    /// `{name}`: this PC's name
    pub pair_steps: &'static str,
    pub forget_ask: &'static str,
    pub about_title: &'static str,
    /// `{version}`, `{site}`
    pub about_body: &'static str,
    pub already_running: &'static str,
    /// `{error}`: the technical reason, in English
    pub start_failed: &'static str,
    // shown on the Keyboard page
    pub hotkeys_same: &'static str,
    pub hotkey_refused: &'static str,
}

static EN: Text = Text {
    on_pc: "Controlling this PC",
    on_mac: "Controlling Mac",
    paused: " (paused)",
    link_waiting: "waiting for the Mac to connect…",
    link_not_ready: "connected — not ready",
    link_connected: "connected",
    open: "Open Edgewalker",
    share: "Share keyboard and mouse",
    switch_now: "Switch now",
    pairing: "Pairing…",
    pair_first: "Pair a Mac…",
    pair_another: "Pair another Mac…",
    forget: "Forget paired Macs…",
    about: "About",
    quit: "Quit",
    paired_title: "Mac paired",
    paired_body: "Move the pointer past the screen edge to control the Mac.",
    this_pc: "this PC",
    pair_title: "Edgewalker — pair a Mac",
    pair_steps: "Pair your Mac with this PC\n\n\
        1. On the Mac open System Settings › Bluetooth.\n\
        2. Under Nearby Devices find \"{name}\" with a Bluetooth icon and a Connect button, and click Connect.\n   \
        • Do NOT use the entry with a monitor icon (that pairs this PC as an audio device).\n   \
        • Entries showing Disconnect are not this one.\n\
        3. If the Mac opens Keyboard Setup Assistant, close it.\n\n\
        A notification appears here when the Mac is paired. Keep this window or not — pairing stays on until a Mac connects.",
    forget_ask: "Forget the paired Mac?\n\nThis PC stops sending it keyboard and mouse input and removes it from Windows Bluetooth devices. Also remove this PC on the Mac: System Settings › Bluetooth › (i) › Forget This Device.",
    about_title: "About Edgewalker",
    about_body: "Edgewalker {version}\n\nShare this PC's keyboard and mouse with a Mac over Bluetooth.\n\n© 2026 Alvin Liu. Released under the MIT License.\n{site}\n\nOpen the website?",
    already_running: "Edgewalker is already running. Use its icon in the notification area.",
    start_failed: "Edgewalker could not start:\n\n{error}\n\nIs Bluetooth on?",
    hotkeys_same: "The two shortcuts must be different.",
    hotkey_refused: "Not saved: this shortcut can't be used.",
};

static ZH: Text = Text {
    on_pc: "正在控制这台电脑",
    on_mac: "正在控制 Mac",
    paused: "（已暂停）",
    link_waiting: "正在等待 Mac 连接…",
    link_not_ready: "已连接，尚未就绪",
    link_connected: "已连接",
    open: "打开 Edgewalker",
    share: "共享键盘和鼠标",
    switch_now: "立即切换",
    pairing: "正在配对…",
    pair_first: "配对 Mac…",
    pair_another: "配对另一台 Mac…",
    forget: "移除已配对的 Mac…",
    about: "关于",
    quit: "退出",
    paired_title: "Mac 已配对",
    paired_body: "把指针移出屏幕边缘，即可控制 Mac。",
    this_pc: "这台电脑",
    pair_title: "Edgewalker — 配对 Mac",
    pair_steps: "将 Mac 与这台电脑配对\n\n\
        1. 在 Mac 上打开系统设置 › 蓝牙。\n\
        2. 在“附近的设备”中找到带蓝牙图标和“连接”按钮的“{name}”，点按“连接”。\n   \
        • 不要选带显示器图标的那一项，它会把这台电脑配对成音频设备。\n   \
        • 显示“断开连接”的项目也不是。\n\
        3. 如果 Mac 弹出“键盘设置助理”，请关闭它。\n\n\
        配对成功后，这里会显示通知。可以关闭此窗口，配对会一直等到有 Mac 连接为止。",
    forget_ask: "要移除已配对的 Mac 吗？\n\n这台电脑将不再向它发送键盘和鼠标输入，并把它从 Windows 的蓝牙设备中删除。还需要在 Mac 上移除这台电脑：系统设置 › 蓝牙 › (i) › 忽略此设备。",
    about_title: "关于 Edgewalker",
    about_body: "Edgewalker {version}\n\n通过蓝牙让 Mac 共用这台电脑的键盘和鼠标。\n\n© 2026 Alvin Liu。以 MIT 许可证发布。\n{site}\n\n要打开网站吗？",
    already_running: "Edgewalker 已在运行，请使用通知区域中的图标。",
    start_failed: "Edgewalker 无法启动：\n\n{error}\n\n蓝牙打开了吗？",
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
    fn placeholders_match() {
        for (key, get) in [
            ("{name}", (|t| t.pair_steps) as fn(&Text) -> &'static str),
            ("{version}", |t| t.about_body),
            ("{site}", |t| t.about_body),
            ("{error}", |t| t.start_failed),
        ] {
            for l in [Lang::En, Lang::Zh] {
                assert_eq!(get(l.text()).matches(key).count(), 1, "{key} in {l:?}");
            }
        }
    }
}
