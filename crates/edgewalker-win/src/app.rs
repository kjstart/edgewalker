//! `edgewalker hid`: low-level keyboard/mouse hooks feed the core Router;
//! remote-bound input goes to the HID-over-GATT thread (`hogp`); a tray icon
//! shows state and offers pause / switch / settings.
//!
//! Everything that touches the Router runs on the main (hook) thread. The
//! link thread posts its events to the hidden window.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use edgewalker_core::config::{Language, ModifierPreset, OfflineAdvertising, Settings};
use edgewalker_core::keymap::{hid_to_win_scancode, media, win_scancode_to_hid};
use edgewalker_core::protocol::{Edge, KeyAction, Msg};
use edgewalker_core::router::{Action, Decision, Input, Rect, Router, Target};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::adapter_watch::{blog, Report, Timeouts, Watch};
use crate::i18n::{self, Text};
use crate::link::{LinkEvent, LinkInfo};

/// dwExtraInfo tag on our own injected events: the hooks pass them through
/// untouched, so injected input can never be captured and forwarded.
const MAGIC: usize = 0x5548_4944;
const WM_APP_LINK: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_APP_DEFERRED: u32 = WM_APP + 3;
const WM_APP_GUIDE: u32 = WM_APP + 5;
const TIMER_WATCHDOG: usize = 1;
const WTS_SESSION_LOCK: u32 = 7;
const WTS_SESSION_UNLOCK: u32 = 8;
const PBT_APMSUSPEND: u32 = 4;

const ID_ENABLE: usize = 100;
const ID_SWITCH: usize = 101;
const ID_EDGE_LEFT: usize = 110;
const ID_EDGE_RIGHT: usize = 111;
const ID_EDGE_TOP: usize = 112;
const ID_EDGE_BOTTOM: usize = 113;
const ID_SWAP: usize = 120;
const ID_SETTINGS: usize = 130;
/// Device pointer speed presets (standard HID mode): ID_SPEED + index.
const ID_SPEED: usize = 140;
const SPEEDS: [f64; 10] = [0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.7, 1.0];
/// Pointer report period presets (ms), standard HID mode: ID_INTERVAL + index.
const ID_INTERVAL: usize = 160;
const INTERVALS: [f64; 5] = [15.5, 16.0, 16.5, 17.0, 18.0];
const ID_FORGET: usize = 131;
const ID_PAIR: usize = 132;
const ID_LOG: usize = 133;
const ID_OPEN: usize = 134;
const ID_ABOUT: usize = 198;
const ID_QUIT: usize = 199;

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
/// Current target for the self-test driver: 0 local, 1 remote.
pub static TARGET_NOW: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
pub static ENABLED_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static LINK_EVENTS: Mutex<VecDeque<LinkEvent>> = Mutex::new(VecDeque::new());

struct WinApp {
    router: Router,
    settings: Settings,
    link_out: Sender<Msg>,
    remote_accepting: bool,
    link_info: Option<LinkInfo>,
    /// Paired devices as the HID thread last reported them.
    hosts: Vec<crate::link::HostState>,
    adapter_timeouts: Timeouts,
    last_status: String,
    t0: Instant,
    cursor_hidden: bool,
    hook_suspect: u32,
    deferred: VecDeque<Action>,
    unmapped_keys: u64,
    unmapped_seen: Vec<u32>,
    hook_calls: u64,
    hook_slow: u64,
    hook_max_us: u64,
}

thread_local! {
    static APP: RefCell<Option<WinApp>> = const { RefCell::new(None) };
    static HOOKS: RefCell<(Option<HHOOK>, Option<HHOOK>)> = const { RefCell::new((None, None)) };
}

fn with_app<R>(f: impl FnOnce(&mut WinApp) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn hwnd() -> HWND {
    HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut _)
}

fn now_ms() -> u64 {
    with_app(|a| a.t0.elapsed().as_millis() as u64).unwrap_or(0)
}

/// For other modules of this crate.
pub fn log_line(s: impl AsRef<str>) {
    log(s)
}

fn log(s: impl AsRef<str>) {
    crate::logfile::write("app", s.as_ref());
}

// ---------------------------------------------------------------- cursor

const CURSOR_IDS: [u32; 14] = [32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650, 32651];

fn hide_cursor() {
    unsafe {
        let and = [0xFFu8; 128];
        let xor = [0u8; 128];
        let Ok(blank) = CreateCursor(None, 0, 0, 32, 32, and.as_ptr() as _, xor.as_ptr() as _) else { return };
        for id in CURSOR_IDS {
            if let Ok(c) = CopyIcon(HICON(blank.0)) {
                let _ = SetSystemCursor(HCURSOR(c.0), SYSTEM_CURSOR_ID(id));
            }
        }
        let _ = DestroyCursor(blank);
    }
}

pub fn restore_cursor() {
    unsafe {
        let _ = SystemParametersInfoW(SPI_SETCURSORS, 0, None, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
}

// ---------------------------------------------------------------- injection

fn inject_key_up(usage: u8) {
    let (vk, sc, mut flags) = if let Some(vk) = media::to_vk(usage) {
        (vk, 0, KEYEVENTF_KEYUP)
    } else if let Some((sc, ext)) = hid_to_win_scancode(usage) {
        (0, sc, KEYEVENTF_KEYUP | KEYEVENTF_SCANCODE | if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) })
    } else {
        return;
    };
    if vk != 0 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let i = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: sc, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
    };
    unsafe { SendInput(&[i], std::mem::size_of::<INPUT>() as i32) };
}

fn inject_button_up(button: u8) {
    let (flags, data) = match button {
        0 => (MOUSEEVENTF_LEFTUP, 0),
        1 => (MOUSEEVENTF_RIGHTUP, 0),
        2 => (MOUSEEVENTF_MIDDLEUP, 0),
        3 => (MOUSEEVENTF_XUP, 1),
        _ => (MOUSEEVENTF_XUP, 2),
    };
    let i = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
    };
    unsafe { SendInput(&[i], std::mem::size_of::<INPUT>() as i32) };
}

// ---------------------------------------------------------------- actions

/// Execute router actions. Called with the APP borrow released.
fn perform(d: Decision, in_hook: bool) {
    for a in d.actions {
        match a {
            Action::Send(m) => {
                with_app(|app| {
                    let _ = app.link_out.send(m);
                });
            }
            Action::ReleaseLocalKeys(_)
            | Action::ReleaseLocalButtons(_)
            | Action::TargetChanged { .. }
            | Action::ScreenChanged { .. }
            | Action::OfflineTouched { .. }
                if in_hook =>
            {
                // Keep the hook fast: no SendInput, shell or logging calls
                // inside it (Windows silently removes slow LL hooks).
                with_app(|app| app.deferred.push_back(a));
                unsafe {
                    let _ = PostMessageW(Some(hwnd()), WM_APP_DEFERRED, WPARAM(0), LPARAM(0));
                }
            }
            Action::ReleaseLocalKeys(ks) => ks.into_iter().for_each(inject_key_up),
            Action::ReleaseLocalButtons(bs) => bs.into_iter().for_each(inject_button_up),
            // The warp must happen synchronously (later events are relative
            // to it); the cursor image change is slow and can wait.
            Action::HideCursorAndPark { x, y } => unsafe {
                let _ = SetCursorPos(x, y);
                if in_hook {
                    defer_cursor(true);
                } else {
                    set_cursor_hidden(true);
                }
            },
            Action::ShowCursorAt { x, y } => unsafe {
                let _ = SetCursorPos(x, y);
                if in_hook {
                    defer_cursor(false);
                } else {
                    set_cursor_hidden(false);
                }
            },
            Action::TargetChanged { target, reason } => {
                TARGET_NOW.store((target == Target::Remote) as u8, Ordering::SeqCst);
                if let Some(e) = with_app(|a| a.router.enabled()) {
                    ENABLED_NOW.store(e, Ordering::SeqCst);
                }
                log(format!("target -> {target:?} ({reason:?})"));
                update_tray();
            }
            Action::ScreenChanged { screen } => {
                log(format!("pointer moved on to screen {screen}"));
                update_tray();
            }
            Action::OfflineTouched { screen } => {
                if let Some(id) = with_app(|a| a.router.layout().screens.get(screen)?.id.clone()).flatten() {
                    crate::hogp::edge_touched(id);
                }
            }
        }
    }
}

thread_local! {
    static CURSOR_WANT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn defer_cursor(hidden: bool) {
    CURSOR_WANT.with(|c| c.set(Some(hidden)));
    unsafe {
        let _ = PostMessageW(Some(hwnd()), WM_APP_DEFERRED, WPARAM(0), LPARAM(0));
    }
}

static CURSOR_WORKER: Mutex<Option<Sender<bool>>> = Mutex::new(None);

/// Changing the system cursor images takes up to ~20 ms; do it on a worker
/// thread so the hook thread (and therefore all system input) never waits.
fn set_cursor_hidden(hidden: bool) {
    with_app(|a| a.cursor_hidden = hidden);
    let mut g = CURSOR_WORKER.lock().unwrap();
    let tx = g.get_or_insert_with(|| {
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        std::thread::spawn(move || {
            let mut cur = false;
            while let Ok(mut want) = rx.recv() {
                while let Ok(w) = rx.try_recv() {
                    want = w; // only the latest state matters
                }
                if want != cur {
                    if want { hide_cursor() } else { restore_cursor() }
                    cur = want;
                }
            }
        });
        tx
    });
    let _ = tx.send(hidden);
}

fn route(input: Input, in_hook: bool) -> bool {
    let t = now_ms();
    let Some(d) = with_app(|a| a.router.handle(input, t)) else { return false };
    let swallow = d.swallow;
    perform(d, in_hook);
    swallow
}

// ---------------------------------------------------------------- hooks

fn key_usage(kb: &KBDLLHOOKSTRUCT) -> Option<u8> {
    match VIRTUAL_KEY(kb.vkCode as u16) {
        VK_PAUSE => return Some(0x48),
        VK_NUMLOCK => return Some(0x53),
        _ => {}
    }
    // Before the scancode: it is often 0 for these, or one that would be
    // taken for a letter below.
    if let Some(m) = media::from_vk(kb.vkCode as u16) {
        return Some(m);
    }
    let ext = kb.flags.0 & LLKHF_EXTENDED.0 != 0;
    win_scancode_to_hid(kb.scanCode as u16, ext).or_else(|| if ext { win_scancode_to_hid(kb.scanCode as u16, false) } else { None })
}

fn hook_timing(t: Instant) {
    let us = t.elapsed().as_micros() as u64;
    with_app(|a| {
        a.hook_calls += 1;
        if us > 5_000 {
            a.hook_slow += 1;
        }
        a.hook_max_us = a.hook_max_us.max(us);
    });
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let _t = Instant::now();
    let r = keyboard_proc_inner(code, wparam, lparam);
    hook_timing(_t);
    r
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let _t = Instant::now();
    let r = mouse_proc_inner(code, wparam, lparam);
    hook_timing(_t);
    r
}

/// Set while the app window records a new shortcut: keys then go to the
/// window untouched (only while this PC has the input), so the current
/// shortcut can be typed without triggering it.
static RECORDING_HOTKEY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn stop_hotkey_recording() {
    RECORDING_HOTKEY.store(false, Ordering::SeqCst);
}

unsafe fn keyboard_proc_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let recording = RECORDING_HOTKEY.load(Ordering::Relaxed) && with_app(|a| a.router.target() == Target::Local).unwrap_or(false);
        if kb.dwExtraInfo != MAGIC && !recording {
            crate::hogp::note_key_hook();
            let up = kb.flags.0 & LLKHF_UP.0 != 0;
            let swallow = match key_usage(kb) {
                Some(usage) => route(Input::Key { usage, action: if up { KeyAction::Up } else { KeyAction::Down } }, true),
                None => with_app(|a| {
                    let remote = a.router.target() == Target::Remote;
                    if remote {
                        a.unmapped_keys += 1;
                        // Once per key: tells which special key is missing.
                        if !up && !a.unmapped_seen.contains(&kb.vkCode) {
                            a.unmapped_seen.push(kb.vkCode);
                            log(format!("key without a counterpart on the device: virtual key {:#04x}, scancode {:#04x}, flags {:#04x}", kb.vkCode, kb.scanCode, kb.flags.0));
                        }
                    }
                    remote
                })
                .unwrap_or(false),
            };
            if swallow {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe fn mouse_proc_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        if ms.dwExtraInfo != MAGIC {
            let hi = (ms.mouseData >> 16) as u16;
            let input = match wparam.0 as u32 {
                WM_MOUSEMOVE => Some(Input::MouseMove { x: ms.pt.x, y: ms.pt.y }),
                WM_LBUTTONDOWN => Some(Input::Button { button: 0, down: true }),
                WM_LBUTTONUP => Some(Input::Button { button: 0, down: false }),
                WM_RBUTTONDOWN => Some(Input::Button { button: 1, down: true }),
                WM_RBUTTONUP => Some(Input::Button { button: 1, down: false }),
                WM_MBUTTONDOWN => Some(Input::Button { button: 2, down: true }),
                WM_MBUTTONUP => Some(Input::Button { button: 2, down: false }),
                WM_XBUTTONDOWN => Some(Input::Button { button: if hi == 1 { 3 } else { 4 }, down: true }),
                WM_XBUTTONUP => Some(Input::Button { button: if hi == 1 { 3 } else { 4 }, down: false }),
                WM_MOUSEWHEEL => Some(Input::Wheel { dx: 0, dy: hi as i16 }),
                WM_MOUSEHWHEEL => Some(Input::Wheel { dx: hi as i16, dy: 0 }),
                _ => None,
            };
            if let Some(i) = input {
                if route(i, true) {
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn install_hooks() -> Result<(), String> {
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(hinst.into()), 0).map_err(|e| format!("keyboard hook: {e}"))?;
        let m = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(hinst.into()), 0).map_err(|e| format!("mouse hook: {e}"))?;
        HOOKS.with(|h| *h.borrow_mut() = (Some(k), Some(m)));
    }
    Ok(())
}

fn uninstall_hooks() {
    HOOKS.with(|h| {
        let (k, m) = std::mem::take(&mut *h.borrow_mut());
        unsafe {
            if let Some(k) = k {
                let _ = UnhookWindowsHookEx(k);
            }
            if let Some(m) = m {
                let _ = UnhookWindowsHookEx(m);
            }
        }
    });
}

// ---------------------------------------------------------------- screen

fn screen_rect() -> Rect {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        Rect { left: x, top: y, right: x + w, bottom: y + h }
    }
}

fn primary_center() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 2) }
}

fn refresh_screen() {
    let sr = screen_rect();
    let (w, h) = pc_size_scaled();
    let same = with_app(|a| {
        let pc = a.router.layout().screens[0].rect;
        pc.w == w && pc.h == h
    });
    if same == Some(false) {
        rebuild_router(); // the PC's size in the arrangement changed
    }
    with_app(|a| {
        a.router.set_screen(sr);
        a.router.set_park(primary_center());
    });
}

// ---------------------------------------------------------------- tray

fn status_text(a: &WinApp, t: &Text) -> String {
    let link = match (&a.link_info, a.remote_accepting) {
        (None, _) => t.link_waiting,
        (Some(_), false) => t.link_not_ready,
        (Some(_), true) if a.router.doubtful().next().is_some() => t.link_doubtful,
        (Some(_), true) => t.link_connected,
    };
    let target = match a.router.target() {
        Target::Local => t.on_pc,
        Target::Remote => t.on_device,
    };
    let paused = if a.router.enabled() { "" } else { t.paused };
    format!("{target}{paused} · {link}")
}

fn set_tip(nid: &mut NOTIFYICONDATAW, s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(nid.szTip.len() - 1).chain(std::iter::once(0)).collect();
    nid.szTip[..w.len()].copy_from_slice(&w);
}

fn tray_data() -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd(),
        uID: 1,
        ..Default::default()
    }
}

fn add_tray() {
    unsafe {
        let mut nid = tray_data();
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        // App icon (resource 1) at the tray's small-icon size; system default if missing.
        let cx = GetSystemMetrics(SM_CXSMICON);
        let cy = GetSystemMetrics(SM_CYSMICON);
        nid.hIcon = GetModuleHandleW(None)
            .ok()
            .and_then(|h| LoadImageW(Some(HINSTANCE(h.0)), PCWSTR(1 as *const u16), IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR).ok())
            .map(|h| HICON(h.0))
            .unwrap_or_else(|| LoadIconW(None, IDI_APPLICATION).unwrap_or_default());
        set_tip(&mut nid, "Edgewalker");
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn update_tray() {
    // The log is always in English.
    let Some((s, shown)) = with_app(|a| (status_text(a, i18n::Lang::En.text()), status_text(a, i18n::text()))) else { return };
    let changed = with_app(|a| {
        let c = a.last_status != s;
        a.last_status = s.clone();
        c
    })
    .unwrap_or(false);
    if changed {
        log(&s);
    }
    unsafe {
        let mut nid = tray_data();
        nid.uFlags = NIF_TIP;
        set_tip(&mut nid, &format!("Edgewalker — {shown}"));
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
    crate::ui::push_state();
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn show_menu() {
    let t = i18n::text();
    let Some((status, enabled, paired)) = with_app(|a| (status_text(a, t), a.router.enabled(), !a.settings.hosts().is_empty())) else {
        return;
    };
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, flags: MENU_ITEM_FLAGS| {
            let text = wide(text);
            let _ = AppendMenuW(m, flags, id, PCWSTR(text.as_ptr()));
        };
        let chk = |b: bool| if b { MF_CHECKED } else { MF_UNCHECKED };
        add(0, &format!("Edgewalker {}", edgewalker_core::APP_VERSION), MF_STRING | MF_GRAYED);
        add(0, &status, MF_STRING | MF_GRAYED);
        add(0, "", MF_SEPARATOR);
        add(ID_OPEN, t.open, MF_STRING);
        add(ID_ENABLE, t.share, MF_STRING | chk(enabled));
        add(ID_SWITCH, t.switch_now, MF_STRING);
        add(0, "", MF_SEPARATOR);
        let pairing = crate::hogp::PAIRING.load(Ordering::SeqCst);
        add(ID_PAIR, if pairing { t.pairing } else if paired { t.pair_another } else { t.pair_first }, MF_STRING);
        add(ID_FORGET, t.forget, MF_STRING | if paired { MF_ENABLED } else { MF_GRAYED });
        add(ID_ABOUT, t.about, MF_STRING);
        add(0, "", MF_SEPARATOR);
        add(ID_QUIT, t.quit, MF_STRING);
        let _ = SetMenuDefaultItem(m, ID_OPEN as u32, 0);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd());
        let _ = TrackPopupMenu(m, TPM_RIGHTBUTTON, pt.x, pt.y, Some(0), hwnd(), None);
        let _ = DestroyMenu(m);
    }
}

fn forget_devices() {
    crate::hogp::PAIRING.store(false, Ordering::SeqCst);
    crate::hogp::FORGET.store(true, Ordering::SeqCst);
    with_app(|a| {
        a.settings.forget_hosts();
        save_settings(a);
    });
    log("paired devices forgotten");
    update_tray();
}

fn start_pairing_cmd() {
    start_pairing();
}

/// Open the pairing window and explain what to do on the device.
fn start_pairing() {
    crate::hogp::PAIRING.store(true, Ordering::SeqCst);
    log("pairing: waiting for a device to connect");
    update_tray();
    if open_ui_ok(Some("pairing")) {
        return;
    }
    let t = i18n::text();
    let name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| t.this_pc.into());
    message_box(&t.pair_steps.replace("{name}", &name), t.pair_title, MB_OK | MB_ICONINFORMATION);
}

fn message_box(body: &str, title: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let (body, title) = (wide(body), wide(title));
    unsafe { MessageBoxW(Some(hwnd()), PCWSTR(body.as_ptr()), PCWSTR(title.as_ptr()), style | MB_SETFOREGROUND) }
}

/// Tray balloon notification.
fn notify(title: &str, body: &str) {
    unsafe {
        let mut nid = tray_data();
        nid.uFlags = NIF_INFO;
        let t = wide(title);
        let b = wide(body);
        for (d, s) in nid.szInfoTitle.iter_mut().zip(t.iter().take(63)) {
            *d = *s;
        }
        for (d, s) in nid.szInfo.iter_mut().zip(b.iter().take(255)) {
            *d = *s;
        }
        nid.dwInfoFlags = NIIF_INFO;
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn open_ui(page: Option<&str>) {
    let _ = open_ui_ok(page);
}

/// Open the app window; false (and logged) if WebView2 is unavailable, so
/// callers can fall back to plain dialogs.
fn open_ui_ok(page: Option<&str>) -> bool {
    match crate::ui::open(page) {
        Ok(()) => {
            crate::ui::push_state();
            true
        }
        Err(e) => {
            log(e);
            false
        }
    }
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("Edgewalker");

fn run_command() -> Option<String> {
    std::env::current_exe().ok().map(|p| format!("\"{}\"", p.display()))
}

/// True when Windows starts this very exe at sign-in.
fn autostart_enabled() -> bool {
    use windows::Win32::System::Registry::*;
    let mut buf = [0u16; 1024];
    let mut n = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut n)) };
    if r.is_err() {
        return false;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let v = String::from_utf16_lossy(&buf[..len]);
    run_command().is_some_and(|c| c.eq_ignore_ascii_case(&v))
}

fn set_autostart(on: bool) {
    use windows::Win32::System::Registry::*;
    let r = unsafe {
        if on {
            let Some(cmd) = run_command() else { return };
            let wcmd = wide(&cmd);
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, REG_SZ.0, Some(wcmd.as_ptr() as *const _), (wcmd.len() * 2) as u32)
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE)
        }
    };
    log(&format!("start with Windows: {} ({:?})", if on { "on" } else { "off" }, r));
}

/// Snapshot for the app window.
pub fn ui_state() -> Option<serde_json::Value> {
    with_app(|a| {
        let s = &a.settings;
        serde_json::json!({
            "version": edgewalker_core::APP_VERSION,
            "language": s.language, // the setting
            "lang": i18n::lang().html(), // the language in use
            "computerName": std::env::var("COMPUTERNAME").unwrap_or_else(|_| i18n::text().this_pc.into()),
            "target": if a.router.target() == Target::Remote { "remote" } else { "local" },
            "enabled": a.router.enabled(),
            "connected": a.link_info.is_some(),
            "adapterSilent": a.adapter_timeouts.recent(Instant::now()) || a.router.doubtful().next().is_some(),
            "macName": a.link_info.as_ref().map(|l| l.name.clone()).filter(|n| !n.is_empty()),
            "paired": !s.hosts().is_empty(),
            "pc": {
                "w": a.router.layout().screens[0].rect.w,
                "h": a.router.layout().screens[0].rect.h,
            },
            "macs": s.hosts().iter().map(|id| {
                let h = a.hosts.iter().find(|h| h.id == *id);
                let l = a.router.layout();
                let i = l.index_of(id);
                let r = i.map(|i| l.screens[i].rect);
                serde_json::json!({
                    "detached": i.is_some_and(|i| l.detached(i)),
                    "x": r.map(|r| r.x), "y": r.map(|r| r.y), "w": r.map(|r| r.w), "h": r.map(|r| r.h),
                    "kind": if s.host(id).kind == edgewalker_core::config::HostKind::Windows { "windows" } else { "mac" },
                    "width": s.host(id).width,
                    "height": s.host(id).height,
                    "pointerScale": s.host(id).pointer_scale,
                    "invertWheel": s.host(id).invert_wheel,
                    "swapAltWin": s.host(id).modifier_preset == ModifierPreset::SwapAltWin,
                    "id": id,
                    "name": s.host_names.get(id).cloned().or_else(|| h.map(|h| h.bt_name.clone()).filter(|n| !n.is_empty())).unwrap_or_else(|| i18n::text().device.into()),
                    "btName": h.map(|h| h.bt_name.clone()).unwrap_or_default(),
                    "online": h.is_some_and(|h| h.online),
                    "active": h.is_some_and(|h| h.active),
                })
            }).collect::<Vec<_>>(),
            "seamCuts": s.seam_cuts,
            // Shortened crossings `{a, b, lo, hi}` as they apply now; `pcId`
            // stands for this PC in them.
            "seamRanges": a.router.layout().ranges(),
            "pcId": edgewalker_core::layout::PC_ID,
            "seamMin": { "part": edgewalker_core::layout::MIN_CROSSING, "units": edgewalker_core::layout::MIN_CROSSING_UNITS },
            "pairedCount": s.hosts().len(),
            "pairing": crate::hogp::PAIRING.load(Ordering::SeqCst),
            "pairingLeft": crate::hogp::pairing_left(),
            "pairAsk": crate::pair::shown().map(|r| serde_json::json!({ "no": r.no, "number": r.number, "click": r.click })),
            "edge": format!("{:?}", s.remote_edge),
            "swapAltWin": s.modifier_preset == ModifierPreset::SwapAltWin,
            "pointerScale": s.pointer_scale,
            "intervalMs": s.hid_report_interval_ms,
            "macWidth": s.mac_width,
            "macHeight": s.mac_height,
            "invertWheel": s.invert_wheel,
            "switchHotkey": s.switch_hotkey,
            "panicHotkey": s.panic_hotkey,
            "logPath": crate::logfile::path().display().to_string(),
            "autostart": autostart_enabled(),
            "disableClassic": s.disable_classic_services,
            "confirmDelivery": s.confirm_delivery,
            "dropHostKey": s.drop_host_key,
            "offlineAdvertising": s.offline_advertising,
            // "waiting", "stopped" (time limit) or null
            "reconnect": crate::hogp::reconnect_state(),
            "fixedAddress": crate::address::is_fixed(),
            "fixedAddressBusy": crate::address::busy(),
            "adviseFixedAddress": crate::address::advise(s.hosts().len()),
        })
    })
}

/// Commands from the app window.
pub fn on_ui_command(cmd: &str, key: Option<&str>, value: Option<&serde_json::Value>) {
    let num = value.and_then(|v| v.as_f64());
    let flag = value.and_then(|v| v.as_bool());
    match (cmd, key) {
        ("set", Some("edge")) => {
            let e = match value.and_then(|v| v.as_str()) {
                Some("Left") => Edge::Left,
                Some("Top") => Edge::Top,
                Some("Bottom") => Edge::Bottom,
                Some("Right") => Edge::Right,
                _ => return,
            };
            with_app(|a| a.settings.remote_edge = e);
            rebuild_router();
        }
        ("set", Some("enabled")) => {
            if let Some(on) = flag {
                route(Input::SetEnabled(on), false);
            }
        }
        ("set", Some("swapAltWin")) => {
            let Some(on) = flag else { return };
            with_app(|a| a.settings.modifier_preset = if on { ModifierPreset::SwapAltWin } else { ModifierPreset::Identity });
            rebuild_router();
        }
        ("set", Some("switchHotkey")) | ("set", Some("panicHotkey")) => {
            let Some(combo) = value.and_then(|v| v.as_str()) else { return };
            let err = with_app(|a| {
                let mut s = a.settings.clone();
                if key == Some("switchHotkey") {
                    s.switch_hotkey = combo.to_string();
                } else {
                    s.panic_hotkey = combo.to_string();
                }
                match s.router_config() {
                    Ok(_) => {
                        a.settings = s;
                        None
                    }
                    Err(e) => Some(e),
                }
            })
            .flatten();
            match err {
                Some(e) => {
                    log(format!("hotkey not saved: {e}"));
                    let t = i18n::text();
                    crate::ui::post_error(if e.contains("must differ") { t.hotkeys_same } else { t.hotkey_refused });
                }
                None => {
                    log(&format!("hotkey {} set to {combo}", key.unwrap_or("")));
                    rebuild_router();
                }
            }
        }
        ("set", Some("language")) => {
            let Some(l) = value.and_then(|v| v.as_str()).and_then(Language::from_name) else { return };
            // The tray tooltip and the page follow in `update_tray` below;
            // the tray menu and dialogs take their texts when they open.
            with_app(|a| {
                a.settings.language = l;
                save_settings(a);
                i18n::set(l);
            });
        }
        ("set", Some("autostart")) => {
            if let Some(on) = flag {
                set_autostart(on);
            }
        }
        ("set", Some("disableClassic")) => {
            let Some(on) = flag else { return };
            with_app(|a| {
                a.settings.disable_classic_services = on;
                save_settings(a);
            });
        }
        ("set", Some("confirmDelivery")) => {
            let Some(on) = flag else { return };
            crate::hogp::CONFIRM.store(on, Ordering::Relaxed);
            with_app(|a| {
                a.settings.confirm_delivery = on;
                save_settings(a);
            });
        }
        ("set", Some("dropHostKey")) => {
            let Some(on) = flag else { return };
            crate::host_key::set_enabled(on);
            log(format!("removing the identity keys of paired devices: {on}"));
            with_app(|a| {
                a.settings.drop_host_key = on;
                save_settings(a);
            });
        }
        ("set", Some("offlineAdvertising")) => {
            let Some(m) = value.and_then(|v| v.as_str()).and_then(OfflineAdvertising::from_name) else { return };
            crate::hogp::set_offline_advertising(m);
            with_app(|a| {
                a.settings.offline_advertising = m;
                save_settings(a);
            });
        }
        ("set", Some("fixedAddress")) => {
            // The page has asked the user already.
            let Some(on) = flag else { return };
            crate::address::apply(on, crate::ui::window(), |n| post_link_event(LinkEvent::AddressChange(n)));
        }
        ("fixedAddressAdvised", _) => crate::address::ADVISED.store(true, Ordering::SeqCst),
        ("reconnect", _) => crate::hogp::advertise_again("clicked on the Home page"),
        ("recordHotkeys", _) => {
            RECORDING_HOTKEY.store(flag.unwrap_or(false), Ordering::SeqCst);
        }
        ("set", Some("invertWheel")) => {
            let Some(on) = flag else { return };
            with_app(|a| {
                a.settings.invert_wheel = on;
                save_settings(a);
            });
        }
        ("set", Some("pointerScale")) => {
            let Some(v) = num.filter(|v| (0.05..=5.0).contains(v)) else { return };
            with_app(|a| a.settings.pointer_scale = v);
        }
        ("set", Some("intervalMs")) => {
            let Some(v) = num.filter(|v| (crate::hogp::MIN_REPORT_INTERVAL_MS..=50.0).contains(v)) else { return };
            crate::hogp::set_report_interval(v);
            with_app(|a| {
                a.settings.hid_report_interval_ms = v;
                save_settings(a);
            });
        }
        ("set", Some("macWidth")) | ("set", Some("macHeight")) => {
            let Some(v) = num.filter(|v| (200.0..=8000.0).contains(v)) else { return };
            with_app(|a| if key == Some("macWidth") { a.settings.mac_width = v as u32 } else { a.settings.mac_height = v as u32 });
        }
        ("switch", _) => {
            route(Input::Toggle, false);
        }
        ("pair", _) => start_pairing_cmd(),
        ("pairAnswer", Some(no)) => {
            if let (Ok(no), Some(yes)) = (no.parse(), flag) {
                crate::pair::answer(no, yes);
            }
        }
        ("host", Some(k)) => on_host_setting(k, value),
        ("place", Some(id)) => {
            // Drag-and-drop on the arrangement: top-left corner in PC pixels.
            let xy = value.and_then(|v| Some([v.get("x")?.as_f64()?, v.get("y")?.as_f64()?]));
            let Some([x, y]) = xy.filter(|[x, y]| x.is_finite() && y.is_finite() && x.abs() < 1e5 && y.abs() < 1e5) else { return };
            with_app(|a| {
                if a.settings.hosts().iter().any(|h| h == id) {
                    a.settings.host_layout.insert(id.to_string(), [x.round(), y.round()]);
                }
            });
            rebuild_router();
        }
        ("seam", _) => {
            // Switch the edge between two touching devices off or on:
            // `{cmd: "seam", value: {a, b, on}}` (device ids, never this PC).
            let v = value.and_then(|v| Some((v.get("a")?.as_str()?.to_string(), v.get("b")?.as_str()?.to_string(), v.get("on")?.as_bool()?)));
            let Some((x, y, on)) = v else { return };
            let ok = with_app(|a| {
                let hosts = a.settings.hosts();
                let l = a.router.layout();
                let touching = match (l.index_of(&x), l.index_of(&y)) {
                    (Some(i), Some(j)) => l.touching(i, j),
                    _ => false,
                };
                if x == y || !hosts.contains(&x) || !hosts.contains(&y) || (!on && !touching) {
                    return false;
                }
                a.settings.set_seam(&x, &y, on);
                log(&format!("edge between two devices switched {}", if on { "on" } else { "off" }));
                true
            });
            if ok == Some(true) {
                rebuild_router();
            }
        }
        ("seamRange", _) => {
            // Cross between two touching screens only through a part of the
            // stretch they share: `{cmd: "seamRange", value: {a, b, lo, hi}}`
            // (device ids or `pcId`; fractions, 0..1 = all of it).
            let v = value.and_then(|v| Some((v.get("a")?.as_str()?, v.get("b")?.as_str()?, v.get("lo")?.as_f64()?, v.get("hi")?.as_f64()?)));
            let Some((x, y, lo, hi)) = v else { return };
            let ok = with_app(|a| a.settings.set_seam_range(a.router.layout(), x, y, lo, hi));
            if ok == Some(true) {
                log(format!("crossing between two screens set to {:.0}-{:.0}% of the shared edge", lo * 100.0, hi * 100.0));
                rebuild_router();
            }
        }
        ("forgetHost", Some(id)) => {
            crate::hogp::host_cmd(crate::hogp::HostCmd::Forget(id.to_string()));
            with_app(|a| {
                a.settings.forget_host(id);
                a.hosts.retain(|h| h.id != id);
                save_settings(a);
            });
        }
        ("renameHost", Some(id)) => {
            let name = value.and_then(|v| v.as_str()).map(|n| n.trim().chars().take(40).collect::<String>()).unwrap_or_default();
            with_app(|a| {
                if name.is_empty() {
                    a.settings.host_names.remove(id);
                } else {
                    a.settings.host_names.insert(id.to_string(), name);
                }
                save_settings(a);
            });
        }
        ("forget", _) => {
            forget_devices();
        }
        ("stopPairing", _) => {
            crate::hogp::PAIRING.store(false, Ordering::SeqCst);
            log("pairing stopped");
        }
        ("openSettings", _) => {
            on_command(ID_SETTINGS);
        }
        ("openLog", _) => {
            on_command(ID_LOG);
        }
        ("openSite", _) | ("openSource", _) => {
            let url = wide(if cmd == "openSource" { SOURCE } else { WEBSITE });
            unsafe {
                ShellExecuteW(None, w!("open"), PCWSTR(url.as_ptr()), None, None, SW_SHOWNORMAL);
            }
        }
        _ => {}
    }
    update_tray();
}

const WEBSITE: &str = "https://www.alvinliu.com";
/// Source code and new versions.
const SOURCE: &str = "https://github.com/kjstart/edgewalker";

fn show_about() {
    let t = i18n::text();
    let body = t.about_body.replace("{version}", edgewalker_core::APP_VERSION).replace("{site}", WEBSITE).replace("{source}", SOURCE);
    let r = message_box(&body, t.about_title, MB_YESNO | MB_ICONINFORMATION);
    if r == IDYES {
        let url = wide(WEBSITE);
        unsafe {
            ShellExecuteW(None, w!("open"), PCWSTR(url.as_ptr()), None, None, SW_SHOWNORMAL);
        }
    }
}

fn save_settings(a: &WinApp) {
    if let Err(e) = a.settings.save(&crate::config::path()) {
        log(format!("saving settings failed: {e}"));
    }
}

/// Apply changed settings to the router (only while local, to keep state sane).
fn rebuild_router() {
    let d = with_app(|a| {
        if a.router.target() == Target::Remote {
            let t = a.t0.elapsed().as_millis() as u64;
            let d = a.router.handle(Input::ForceLocal, t);
            Some(d)
        } else {
            None
        }
    })
    .flatten();
    if let Some(d) = d {
        perform(d, false);
    }
    with_app(|a| match make_router(&mut a.settings, &a.hosts) {
        Ok(mut r) => {
            let enabled = a.router.enabled();
            let t = a.t0.elapsed().as_millis() as u64;
            if a.link_info.is_some() {
                r.handle(Input::RemoteStatus { accepting: a.remote_accepting }, t);
            }
            r.handle(Input::SetEnabled(enabled), t);
            r.keep_doubtful(&a.router);
            a.router = r;
            save_settings(a);
        }
        Err(e) => log(format!("invalid settings: {e}")),
    });
    update_tray();
}

/// Give the HID thread every paired computer's own size, speed and wheel.
fn host_params_of(s: &Settings) -> std::collections::HashMap<String, crate::hogp::HostParams> {
    s.hosts()
        .into_iter()
        .map(|id| {
            let h = s.host(&id);
            (id, crate::hogp::HostParams { width: h.width as f64, height: h.height as f64, scale: h.pointer_scale, invert_wheel: h.invert_wheel })
        })
        .collect()
}

/// This PC's screen in scaled pixels (the unit of the arrangement).
fn pc_size_scaled() -> (f64, f64) {
    let sr = screen_rect();
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }.max(96) as f64;
    (((sr.right - sr.left) as f64 * 96.0 / dpi).round(), ((sr.bottom - sr.top) as f64 * 96.0 / dpi).round())
}

/// Settings of one paired computer, from the app window:
/// `{cmd: "host", key: <setting>, value: {id, v}}`.
fn on_host_setting(key: &str, value: Option<&serde_json::Value>) {
    let Some(id) = value.and_then(|v| v.get("id")).and_then(|v| v.as_str()).map(str::to_string) else { return };
    let v = value.and_then(|v| v.get("v"));
    let mut relayout = false;
    let ok = with_app(|a| {
        if !a.settings.hosts().contains(&id) {
            return false;
        }
        let old = { let h = a.settings.host(&id); (h.width as f64, h.height as f64) };
        let h = a.settings.host_mut(&id);
        match (key, v) {
            ("kind", Some(k)) => {
                h.set_kind(if k.as_str() == Some("windows") { edgewalker_core::config::HostKind::Windows } else { edgewalker_core::config::HostKind::Mac });
                relayout = true;
            }
            ("pointerScale", Some(x)) => match x.as_f64().filter(|x| (0.05..=5.0).contains(x)) {
                Some(x) => h.pointer_scale = x,
                None => return false,
            },
            ("invertWheel", Some(x)) => h.invert_wheel = x.as_bool().unwrap_or(false),
            ("swapAltWin", Some(x)) => {
                h.modifier_preset = if x.as_bool().unwrap_or(false) { ModifierPreset::SwapAltWin } else { ModifierPreset::Identity };
                relayout = true;
            }
            ("width", Some(x)) | ("height", Some(x)) => {
                let Some(n) = x.as_f64().filter(|n| (200.0..=8000.0).contains(n)) else { return false };
                if key == "width" { h.width = n as u32 } else { h.height = n as u32 }
                a.settings.resize_host(&id, old);
                relayout = true;
            }
            _ => return false,
        }
        crate::hogp::set_host_params(host_params_of(&a.settings));
        save_settings(a);
        true
    });
    if ok == Some(true) && relayout {
        rebuild_router();
    } else {
        update_tray();
    }
}

/// A router for the current settings and screen: devices without a place get
/// one (saved in `settings`), connected devices are marked online, and the HID
/// thread gets the same arrangement.
fn make_router(settings: &mut Settings, hosts: &[crate::link::HostState]) -> Result<Router, String> {
    let sr = screen_rect();
    let pc = pc_size_scaled();
    settings.migrate_layout(((sr.right - sr.left) as f64, (sr.bottom - sr.top) as f64), pc);
    // Every layout change comes through here: switched-off and
    // shortened crossings of screens that no longer touch are dropped
    // (callers save the settings).
    settings.prune_seams(pc.0, pc.1);
    let mut cfg = settings.router_config_for(pc.0, pc.1)?;
    crate::hogp::set_host_params(host_params_of(settings));
    settings.fix_layout(&cfg.layout);
    for sc in cfg.layout.screens.iter_mut().skip(1) {
        sc.online = hosts.iter().any(|h| h.online && Some(&h.id) == sc.id.as_ref());
    }
    let unreachable = cfg.layout.unreachable();
    if !unreachable.is_empty() {
        log(format!("arrangement: {} device(s) touch no other screen and cannot be reached by the pointer", unreachable.len()));
    }
    crate::hogp::set_layout(cfg.layout.clone());
    let mut r = Router::new(cfg, sr);
    r.set_park(primary_center());
    Ok(r)
}

fn on_command(id: usize) {
    match id {
        ID_ENABLE => {
            let on = with_app(|a| !a.router.enabled()).unwrap_or(true);
            route(Input::SetEnabled(on), false);
        }
        ID_SWITCH => {
            route(Input::Toggle, false);
        }
        ID_EDGE_LEFT | ID_EDGE_RIGHT | ID_EDGE_TOP | ID_EDGE_BOTTOM => {
            with_app(|a| {
                a.settings.remote_edge = match id {
                    ID_EDGE_LEFT => Edge::Left,
                    ID_EDGE_RIGHT => Edge::Right,
                    ID_EDGE_TOP => Edge::Top,
                    _ => Edge::Bottom,
                }
            });
            rebuild_router();
        }
        ID_SWAP => {
            with_app(|a| {
                a.settings.modifier_preset = match a.settings.modifier_preset {
                    ModifierPreset::SwapAltWin => ModifierPreset::Identity,
                    ModifierPreset::Identity => ModifierPreset::SwapAltWin,
                }
            });
            rebuild_router();
        }
        ID_SETTINGS => {
            let p = wide(&crate::config::path().to_string_lossy());
            unsafe {
                ShellExecuteW(None, w!("open"), w!("notepad.exe"), PCWSTR(p.as_ptr()), None, SW_SHOWNORMAL);
            }
            log("settings file opened: pointer_scale and hid_report_interval_ms apply when saved; other fields after a restart");
        }
        ID_OPEN => open_ui(None),
        ID_FORGET if open_ui_ok(Some("pairing")) => {}
        ID_PAIR if open_ui_ok(Some("pairing")) => {
            if !crate::hogp::PAIRING.load(Ordering::SeqCst) {
                start_pairing();
            }
        }
        ID_ABOUT if open_ui_ok(Some("about")) => {}
        ID_FORGET => {
            let r = message_box(i18n::text().forget_ask, "Edgewalker", MB_YESNO | MB_ICONQUESTION);
            if r == IDYES {
                forget_devices();
            }
        }
        ID_PAIR => start_pairing(),
        ID_LOG => {
            let p = wide(&crate::logfile::path().to_string_lossy());
            unsafe {
                ShellExecuteW(None, w!("open"), w!("notepad.exe"), PCWSTR(p.as_ptr()), None, SW_SHOWNORMAL);
            }
        }
        ID_ABOUT => show_about(),
        ID_QUIT => unsafe { PostQuitMessage(0) },
        x if (ID_INTERVAL..ID_INTERVAL + INTERVALS.len()).contains(&x) => {
            let v = INTERVALS[x - ID_INTERVAL];
            crate::hogp::set_report_interval(v);
            with_app(|a| {
                a.settings.hid_report_interval_ms = v;
                save_settings(a);
            });
            crate::hogp::hlog(&format!("pointer update interval -> {v} ms"));
            update_tray();
        }
        x if (ID_SPEED..ID_SPEED + SPEEDS.len()).contains(&x) => {
            let v = SPEEDS[x - ID_SPEED];
            with_app(|a| {
                a.settings.pointer_scale = v;
                save_settings(a);
            });
            update_tray();
        }
        _ => {}
    }
    update_tray();
}

// ---------------------------------------------------------------- link events

/// Queue an event for the main thread; callable from any thread.
fn post_link_event(ev: LinkEvent) {
    LINK_EVENTS.lock().unwrap().push_back(ev);
    unsafe {
        let _ = PostMessageW(Some(hwnd()), WM_APP_LINK, WPARAM(0), LPARAM(0));
    }
}

/// Run `f`; if it cleared the last doubt about the devices, end the warning.
fn sign_of_life(f: impl FnOnce()) {
    let doubts = || with_app(|a| a.router.doubtful().count()).unwrap_or(0);
    let before = doubts();
    f();
    let after = doubts();
    if after < before {
        blog(&format!("a device answered, reconnected or went offline; {after} still in doubt"));
        if after == 0 && with_app(|a| a.hosts.iter().any(|h| h.online)).unwrap_or(false) {
            with_app(|a| a.adapter_timeouts.recovered());
        }
    }
}

fn on_link_event(ev: LinkEvent) {
    match ev {
        LinkEvent::Up { info } => {
            log(format!("device connected: {:?} conn_interval={:?} ms", info.name, info.conn_interval_ms));
            with_app(|a| {
                a.link_info = Some(info);
                a.remote_accepting = false;
            });
        }
        LinkEvent::Msg(Msg::Status { accepting, width, height }) => {
            with_app(|a| a.remote_accepting = accepting);
            log(format!("device model: accepting={accepting} screen={width}x{height} pt"));
            route(Input::RemoteStatus { accepting }, false);
        }
        LinkEvent::Msg(Msg::Returned { edge, pos }) => {
            route(Input::RemoteReturned { edge, pos }, false);
        }
        LinkEvent::Msg(_) => {}
        LinkEvent::HidPaired(id) => {
            let id_for_name = id.clone();
            if with_app(|a| a.settings.disable_classic_services).unwrap_or(false) {
                crate::classic::disable_after_pairing(&id);
            }
            let r = with_app(|a| {
                // The pairing stored its key again.
                a.settings.host_keys_dropped.retain(|h| *h != id);
                a.settings.add_host(id);
                a.settings.save(&crate::config::path())
            });
            rebuild_router();
            match r {
                Some(Ok(())) => {
                    log("device paired and remembered");
                    // Ask for a name right away (the window shows a dialog).
                    if open_ui_ok(Some("pairing")) {
                        crate::ui::ask_name(&id_for_name);
                    } else {
                        notify(i18n::text().paired_title, i18n::text().paired_body);
                    }
                }
                Some(Err(e)) => log(format!("saving the paired device FAILED: {e}")),
                None => log("saving the paired device FAILED: app state unavailable"),
            }
        }
        LinkEvent::Hosts(h) => {
            let flags: Vec<(u8, bool)> = with_app(|a| {
                let l = a.router.layout();
                let v = l.screens.iter().enumerate().skip(1).map(|(i, sc)| (i as u8, h.iter().any(|x| x.online && Some(&x.id) == sc.id.as_ref()))).collect();
                a.hosts = h;
                v
            })
            .unwrap_or_default();
            sign_of_life(|| {
                for (screen, online) in flags {
                    route(Input::ScreenOnline { screen, online }, false);
                }
            });
        }
        LinkEvent::Answered(id) => {
            if let Some(i) = with_app(|a| a.router.layout().index_of(&id)).flatten() {
                sign_of_life(|| {
                    route(Input::DeviceAnswered { screen: i as u8 }, false);
                });
            }
        }
        LinkEvent::Down(e) => {
            let was_up = with_app(|a| {
                let up = a.link_info.is_some();
                a.link_info = None;
                a.remote_accepting = false;
                up
            })
            .unwrap_or(false);
            if was_up {
                log(format!("link down: {e}"));
            }
            route(Input::LinkDown, false);
        }
        LinkEvent::AdapterTimeout => {
            let r = with_app(|a| a.adapter_timeouts.add(Instant::now())).unwrap_or(Report::Log);
            if r != Report::Same {
                blog("Windows reports the Bluetooth adapter did not answer a command");
                route(Input::AdapterSilent, false);
                let n = with_app(|a| a.router.doubtful().count()).unwrap_or(0);
                if n > 0 {
                    blog(&format!("input stays on this PC until a device answers or reconnects, or the switch hotkey is pressed ({n} device(s))"));
                }
            }
            if r == Report::LogAndNotify {
                notify(i18n::text().adapter_title, i18n::text().adapter_body);
            }
        }
        LinkEvent::AdapterBack => {
            with_app(|a| a.adapter_timeouts.clear());
        }
        // The window shows it; the state goes out below.
        LinkEvent::PairingTimedOut => {}
        LinkEvent::SelfPairing(n) => {
            use crate::pair::Notice;
            let t = i18n::text();
            match n {
                // Gone again by now: nothing to show.
                Notice::Ask => {
                    if let Some(r) = crate::pair::shown() {
                        // Without a window (no WebView2) a plain question does.
                        if !open_ui_ok(Some("pairing")) {
                            if r.click {
                                let ask = if r.number.is_empty() { t.pair_ask.to_string() } else { format!("{}\n\n{}", t.pair_same, r.number) };
                                crate::pair::answer(r.no, message_box(&ask, t.pair_title, MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) == IDYES);
                            } else {
                                message_box(&format!("{}\n\n{}", t.pair_type, r.number), t.pair_title, MB_OK | MB_ICONINFORMATION);
                            }
                        }
                    }
                }
                Notice::Done => {}
                Notice::Expired if crate::ui::is_open() => crate::ui::post_notice(t.pair_expired_title, t.pair_expired),
                Notice::Expired => notify(t.pair_expired_title, t.pair_expired),
            }
        }
        LinkEvent::HostKeyDropped(id) => {
            with_app(|a| {
                if a.settings.hosts().contains(&id) && !a.settings.host_keys_dropped.contains(&id) {
                    a.settings.host_keys_dropped.push(id);
                    save_settings(a);
                }
            });
        }
        LinkEvent::AddressChange(n) => {
            use crate::address::Notice;
            if n == Notice::Changed {
                crate::hogp::advertise_again("Bluetooth was restarted");
            }
            let t = i18n::text();
            let (title, body) = match n {
                Notice::Changed if with_app(|a| a.settings.hosts().is_empty()).unwrap_or(false) => (t.address_ready_title, t.address_ready),
                Notice::Changed => (t.address_changed_title, t.address_changed),
                Notice::NeedsRestart => (t.address_restart_title, t.address_restart),
                Notice::Declined => (t.address_failed_title, t.address_declined),
                Notice::Failed => (t.address_failed_title, t.address_failed),
            };
            if crate::ui::is_open() {
                crate::ui::post_notice(title, body);
            } else {
                notify(title, body);
            }
        }
    }
    update_tray();
}

// ---------------------------------------------------------------- window

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_LINK => {
            loop {
                let ev = LINK_EVENTS.lock().unwrap().pop_front();
                match ev {
                    Some(e) => on_link_event(e),
                    None => break,
                }
            }
            LRESULT(0)
        }
        WM_APP_GUIDE => {
            start_pairing();
            LRESULT(0)
        }
        WM_APP_DEFERRED => {
            if let Some(h) = CURSOR_WANT.with(|c| c.take()) {
                // Only the latest wanted state matters; re-check against the router.
                let remote = with_app(|a| a.router.target() == Target::Remote).unwrap_or(false);
                set_cursor_hidden(h && remote);
            }
            let acts: Vec<Action> = with_app(|a| a.deferred.drain(..).collect()).unwrap_or_default();
            perform(Decision { swallow: false, actions: acts }, false);
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP {
                show_menu();
            } else if ev == WM_LBUTTONUP {
                open_ui(None);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            on_command(wparam.0 & 0xFFFF);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_WATCHDOG => {
            watchdog();
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            refresh_screen();
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE if wparam.0 as u32 == WTS_SESSION_LOCK => {
            log("session locked: input stays on this PC until it is unlocked");
            route(Input::Locked(true), false);
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE if wparam.0 as u32 == WTS_SESSION_UNLOCK => {
            log("session unlocked");
            route(Input::Locked(false), false);
            LRESULT(0)
        }
        WM_POWERBROADCAST if wparam.0 as u32 == PBT_APMSUSPEND => {
            log("suspending: forcing local input");
            route(Input::ForceLocal, false);
            LRESULT(1)
        }
        _ => DefWindowProcW(h, msg, wparam, lparam),
    }
}

/// Detect a silently removed hook (Windows drops hooks that time out): if we
/// think the device is in control but the real cursor wandered off the park
/// point, recover local input and reinstall the hooks.
/// Apply pointer_scale / hid_report_interval_ms edited in the settings file
/// while running (checked from the watchdog timer, by modification time).
fn reload_live_settings() {
    static LAST: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);
    let path = crate::config::path();
    let Ok(mtime) = std::fs::metadata(&path).and_then(|m| m.modified()) else { return };
    {
        let mut last = LAST.lock().unwrap();
        let first = last.is_none();
        if *last == Some(mtime) {
            return;
        }
        *last = Some(mtime);
        if first {
            return;
        }
    }
    let Ok(new) = Settings::load(&path) else {
        log("settings file has an error; live values not changed");
        return;
    };
    with_app(|a| {
        let s = new.pointer_scale;
        if (s - a.settings.pointer_scale).abs() > 1e-9 {
            if (0.05..=5.0).contains(&s) {
                a.settings.pointer_scale = s;
                log(format!("pointer_scale -> {s}"));
            } else {
                log(format!("pointer_scale {s} ignored (allowed 0.05 – 5)"));
            }
        }
        let iv = new.hid_report_interval_ms;
        if (iv - a.settings.hid_report_interval_ms).abs() > 1e-9 {
            if (crate::hogp::MIN_REPORT_INTERVAL_MS..=50.0).contains(&iv) {
                a.settings.hid_report_interval_ms = iv;
                crate::hogp::set_report_interval(iv);
                log(format!("hid_report_interval_ms -> {iv}"));
            } else {
                log(format!("hid_report_interval_ms {iv} ignored (allowed {} – 50)", crate::hogp::MIN_REPORT_INTERVAL_MS));
            }
        }
    });
}

fn watchdog() {
    reload_live_settings();
    let suspect = with_app(|a| {
        if a.router.target() != Target::Remote {
            a.hook_suspect = 0;
            return false;
        }
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let (px, py) = primary_center();
        if (pt.x - px).abs() > 200 || (pt.y - py).abs() > 200 {
            a.hook_suspect += 1;
        } else {
            a.hook_suspect = 0;
        }
        a.hook_suspect >= 3
    })
    .unwrap_or(false);
    if suspect {
        log("hook appears to have been removed by Windows: recovering local input");
        route(Input::ForceLocal, false);
        uninstall_hooks();
        if let Err(e) = install_hooks() {
            log(e);
        }
        with_app(|a| a.hook_suspect = 0);
    }
    update_tray();
}

unsafe extern "system" fn ctrl_handler(_t: u32) -> windows::core::BOOL {
    restore_cursor();
    std::process::exit(0);
}

/// `edgewalker hid [--pair]`: standard Bluetooth HID mode, nothing runs on the device.
pub fn run_hid(args: &[String]) -> Result<(), String> {
    run_backend(args, None)
}

pub type SelfTest = (std::sync::Arc<std::sync::atomic::AtomicU64>, Box<dyn FnOnce() + Send>);

pub fn run_with(args: &[String], selftest: Option<SelfTest>) -> Result<(), String> {
    run_backend(args, selftest)
}

fn run_backend(args: &[String], selftest: Option<SelfTest>) -> Result<(), String> {
    let mut paused = false;
    let mut pair = false;
    let mut show_guide = false;
    let mut pointer_mode_override: Option<edgewalker_core::hid::PointerMode> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--paused" => paused = true,
            "--pair" => pair = true,
            "--pointer-mode" => {
                let v = it.next().ok_or("--pointer-mode needs absolute | relative | absolute_only")?;
                use edgewalker_core::hid::PointerMode as P;
                pointer_mode_override = Some(match v.as_str() {
                    "absolute" => P::Absolute,
                    "relative" => P::Relative,
                    "absolute_only" => P::AbsoluteOnly,
                    _ => return Err(format!("unknown pointer mode {v}")),
                });
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    unsafe {
        // The app window (WebView2) needs a single-threaded COM apartment.
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = windows::Win32::System::Console::SetConsoleCtrlHandler(Some(ctrl_handler), true);
    }
    // Recover from a previous crash that may have left the cursor hidden.
    restore_cursor();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        restore_cursor();
        prev(p);
    }));

    let (mut settings, path) = crate::config::load()?;
    let cfg = settings.router_config()?;
    settings.save(&path)?;
    log(format!("Edgewalker {} — settings {}", edgewalker_core::APP_VERSION, path.display()));
    log(format!(
        "device position: {:?} · switch hotkey {} · emergency local hotkey {} · modifiers {:?}",
        settings.remote_edge, settings.switch_hotkey, settings.panic_hotkey, settings.modifier_preset
    ));

    // A --pointer-mode override is remembered: a Mac caches the report
    // map, so the next start must publish the same layout.
    if let Some(m) = pointer_mode_override {
        if settings.pointer_mode != m {
            settings.pointer_mode = m;
            settings.save(&path)?;
        }
    }
    let (link, driver) = match selftest {
        Some((counter, driver)) => (crate::link::spawn_simulated(post_link_event, counter), Some(driver)),
        None => {
            // First run (no device yet) or --pair: open the pairing window and
            // show the guide once the tray exists.
            if settings.hosts().is_empty() {
                pair = true;
            }
            show_guide = pair;
            crate::hogp::CONFIRM.store(settings.confirm_delivery, Ordering::Relaxed);
            crate::host_key::init(settings.drop_host_key, &settings.host_keys_dropped);
            crate::hogp::set_offline_advertising(settings.offline_advertising);
            crate::address::log_state();
            (
                crate::hogp::spawn(
                    crate::hogp::HogpParams {
                        screen_width: settings.mac_width,
                        screen_height: settings.mac_height,
                        pointer_scale: settings.pointer_scale,
                        pointer_mode: settings.pointer_mode,
                        report_interval_ms: settings.hid_report_interval_ms,
                        invert_wheel: settings.invert_wheel,
                        hosts: settings.hosts(),
                        pairing: pair,
                        require_encryption: true,
                        advertise_when_connected: settings.advertise_when_connected,
                    },
                    post_link_event,
                ),
                None,
            )
        }
    };

    let _ = cfg;
    let mut router = make_router(&mut settings, &[])?;
    let _ = settings.save(&path);
    if paused {
        router.handle(Input::SetEnabled(false), 0);
    }
    APP.with(|a| {
        *a.borrow_mut() = Some(WinApp {
            router,
            settings,
            link_out: link.out.clone(),
            remote_accepting: false,
            link_info: None,
            hosts: Vec::new(),
            adapter_timeouts: Timeouts::default(),
            last_status: String::new(),
            t0: Instant::now(),
            cursor_hidden: false,
            hook_suspect: 0,
            deferred: VecDeque::new(),
            unmapped_keys: 0,
            unmapped_seen: Vec::new(),
            hook_calls: 0,
            hook_slow: 0,
            hook_max_us: 0,
        })
    });

    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = w!("EdgewalkerController");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("Edgewalker"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(hinst.into()), None)
            .map_err(|e| format!("CreateWindow: {e}"))?;
        HWND_MAIN.store(h.0 as isize, Ordering::Relaxed);
        let _ = WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION);
        SetTimer(Some(h), TIMER_WATCHDOG, 500, None);
        add_tray();
        // Process link events that arrived before the window existed.
        let _ = PostMessageW(Some(h), WM_APP_LINK, WPARAM(0), LPARAM(0));
    }
    install_hooks()?;
    update_tray();
    log("running — right-click the tray icon for options");
    if show_guide {
        unsafe {
            let _ = PostMessageW(Some(hwnd()), WM_APP_GUIDE, WPARAM(0), LPARAM(0));
        }
    }
    // Not in the self-test, which uses no Bluetooth.
    let watch = if driver.is_none() {
        Watch::start(|| post_link_event(LinkEvent::AdapterTimeout))
            .map_err(|e| blog(&format!("cannot watch the Windows event log for adapter time-outs: {e}")))
            .ok()
    } else {
        None
    };
    if let Some(d) = driver {
        std::thread::spawn(d);
    }

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Shutdown: leave the device clean, restore everything locally.
    drop(watch);
    route(Input::ForceLocal, false);
    std::thread::sleep(Duration::from_millis(100));
    link.stop.store(true, Ordering::Relaxed);
    uninstall_hooks();
    restore_cursor();
    unsafe {
        let nid = tray_data();
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
    let (unmapped, calls, slow, max) = with_app(|a| (a.unmapped_keys, a.hook_calls, a.hook_slow, a.hook_max_us)).unwrap_or_default();
    log(format!("exit: unmapped keys dropped={unmapped} hook calls={calls} slow(>5ms)={slow} max={:.2} ms", max as f64 / 1000.0));
    Ok(())
}
