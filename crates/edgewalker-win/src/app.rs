//! `edgewalker run`: the controller. Low-level keyboard/mouse hooks feed
//! the core Router; remote-bound input goes to the BLE link; a tray icon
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

use edgewalker_core::config::{to_hex, ModifierPreset, Settings, TrustedPeer};
use edgewalker_core::crypto::fingerprint;
use edgewalker_core::keymap::{hid_to_win_scancode, win_scancode_to_hid};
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

use crate::ble::{self, LinkEvent, LinkInfo};

/// dwExtraInfo tag on our own injected events: the hooks pass them through
/// untouched, so injected input can never be captured and forwarded.
const MAGIC: usize = 0x5548_4944;
const WM_APP_LINK: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_APP_DEFERRED: u32 = WM_APP + 3;
const WM_APP_PAIR: u32 = WM_APP + 4;
const TIMER_WATCHDOG: usize = 1;
const WTS_SESSION_LOCK: u32 = 7;
const PBT_APMSUSPEND: u32 = 4;

const ID_ENABLE: usize = 100;
const ID_SWITCH: usize = 101;
const ID_EDGE_LEFT: usize = 110;
const ID_EDGE_RIGHT: usize = 111;
const ID_EDGE_TOP: usize = 112;
const ID_EDGE_BOTTOM: usize = 113;
const ID_SWAP: usize = 120;
const ID_SETTINGS: usize = 130;
/// Mac pointer speed presets (standard HID mode): ID_SPEED + index.
const ID_SPEED: usize = 140;
const SPEEDS: [f64; 10] = [0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.7, 1.0];
/// Pointer report period presets (ms), standard HID mode: ID_INTERVAL + index.
const ID_INTERVAL: usize = 160;
const INTERVALS: [f64; 5] = [15.5, 16.0, 16.5, 17.0, 18.0];
const ID_FORGET: usize = 131;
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
    peer_trusted: bool,
    peer: Option<[u8; 32]>,
    pending_pair: Option<([u8; 32], u32)>,
    remote_accepting: bool,
    link_info: Option<LinkInfo>,
    last_status: String,
    last_rtt_ms: Option<f64>,
    t0: Instant,
    cursor_hidden: bool,
    hook_suspect: u32,
    deferred: VecDeque<Action>,
    frames_lost: u64,
    unmapped_keys: u64,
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

fn log(s: impl AsRef<str>) {
    eprintln!("[edgewalker] {}", s.as_ref());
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
    let Some((sc, ext)) = hid_to_win_scancode(usage) else { return };
    let mut flags = KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP;
    if ext {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let i = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: sc, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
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

unsafe fn keyboard_proc_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if kb.dwExtraInfo != MAGIC {
            crate::hogp::note_key_hook();
            let up = kb.flags.0 & LLKHF_UP.0 != 0;
            let swallow = match key_usage(kb) {
                Some(usage) => route(Input::Key { usage, action: if up { KeyAction::Up } else { KeyAction::Down } }, true),
                None => with_app(|a| {
                    let remote = a.router.target() == Target::Remote;
                    if remote {
                        a.unmapped_keys += 1;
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
    with_app(|a| {
        a.router.set_screen(screen_rect());
        a.router.set_park(primary_center());
    });
}

// ---------------------------------------------------------------- tray

fn status_text(a: &WinApp) -> String {
    let link = match (&a.link_info, a.peer_trusted, a.remote_accepting) {
        (None, _, _) => "searching for Mac…".to_string(),
        (Some(_), false, _) => "connected — not paired".into(),
        (Some(_), true, false) => "connected — Mac not accepting".into(),
        (Some(_), true, true) => "connected".into(),
    };
    let target = match a.router.target() {
        Target::Local => "this PC",
        Target::Remote => "Mac",
    };
    let rtt = a.last_rtt_ms.map(|r| format!(", RTT {r:.0} ms")).unwrap_or_default();
    let paused = if a.router.enabled() { "" } else { " (paused)" };
    format!("Controlling {target}{paused} · {link}{rtt}")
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
    let Some(s) = with_app(|a| status_text(a)) else { return };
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
        set_tip(&mut nid, &format!("Edgewalker — {s}"));
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn show_menu() {
    let Some((status, enabled, edge, swap, paired, scale, interval)) = with_app(|a| {
        (status_text(a), a.router.enabled(), a.settings.remote_edge, a.settings.modifier_preset == ModifierPreset::SwapAltWin, a.settings.trusted_peer.is_some(), a.settings.pointer_scale, a.settings.hid_report_interval_ms)
    }) else {
        return;
    };
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, flags: MENU_ITEM_FLAGS| {
            let t = wide(text);
            let _ = AppendMenuW(m, flags, id, PCWSTR(t.as_ptr()));
        };
        let chk = |b: bool| if b { MF_CHECKED } else { MF_UNCHECKED };
        add(0, &status, MF_STRING | MF_GRAYED);
        add(0, "", MF_SEPARATOR);
        add(ID_ENABLE, "Enable remote control", MF_STRING | chk(enabled));
        add(ID_SWITCH, "Switch target now", MF_STRING);
        add(0, "", MF_SEPARATOR);
        add(ID_EDGE_LEFT, "Mac is to the LEFT", MF_STRING | chk(edge == Edge::Left));
        add(ID_EDGE_RIGHT, "Mac is to the RIGHT", MF_STRING | chk(edge == Edge::Right));
        add(ID_EDGE_TOP, "Mac is ABOVE", MF_STRING | chk(edge == Edge::Top));
        add(ID_EDGE_BOTTOM, "Mac is BELOW", MF_STRING | chk(edge == Edge::Bottom));
        add(ID_SWAP, "Alt → Command, Win → Option (PC keyboard layout)", MF_STRING | chk(swap));
        add(0, "", MF_SEPARATOR);
        add(0, "Mac pointer speed", MF_STRING | MF_GRAYED);
        for (i, v) in SPEEDS.iter().enumerate() {
            add(ID_SPEED + i, &format!("    × {v}"), MF_STRING | chk((scale - v).abs() < 1e-6));
        }
        add(0, "", MF_SEPARATOR);
        add(0, "Mac pointer update interval", MF_STRING | MF_GRAYED);
        for (i, v) in INTERVALS.iter().enumerate() {
            add(ID_INTERVAL + i, &format!("    {v} ms"), MF_STRING | chk((interval - v).abs() < 1e-6));
        }
        add(0, "", MF_SEPARATOR);
        add(ID_SETTINGS, "Open settings file (hotkeys)…", MF_STRING);
        add(ID_FORGET, "Forget paired Mac", MF_STRING | if paired { MF_ENABLED } else { MF_GRAYED });
        add(ID_QUIT, "Quit", MF_STRING);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd());
        let _ = TrackPopupMenu(m, TPM_RIGHTBUTTON, pt.x, pt.y, Some(0), hwnd(), None);
        let _ = DestroyMenu(m);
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
    with_app(|a| match a.settings.router_config() {
        Ok(cfg) => {
            let enabled = a.router.enabled();
            let mut r = Router::new(cfg, screen_rect());
            r.set_park(primary_center());
            let t = a.t0.elapsed().as_millis() as u64;
            if a.link_info.is_some() {
                r.handle(Input::RemoteStatus { accepting: a.remote_accepting && a.peer_trusted }, t);
            }
            r.handle(Input::SetEnabled(enabled), t);
            a.router = r;
            save_settings(a);
        }
        Err(e) => log(format!("invalid settings: {e}")),
    });
    update_tray();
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
            log("edit hotkeys in the settings file, then restart Edgewalker");
        }
        ID_FORGET => {
            with_app(|a| {
                a.settings.trusted_peer = None;
                a.peer_trusted = false;
                save_settings(a);
            });
            route(Input::RemoteStatus { accepting: false }, false);
            update_tray();
        }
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
            crate::hogp::set_pointer_scale(v);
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

fn on_link_event(ev: LinkEvent) {
    match ev {
        LinkEvent::Up { peer, sas, trusted: _, os_bonded, info } => {
            // Judge trust against the current settings, not the link thread's
            // start-up snapshot (pairing may have happened since).
            let trusted = os_bonded || with_app(|a| a.settings.trusted_key() == Some(peer)).unwrap_or(false);
            log(format!(
                "link up: Mac {} addr={:012X} att_mtu={} conn_interval={:?} ms (request: {}) trusted={trusted}",
                fingerprint(&peer),
                info.address,
                info.max_pdu,
                info.conn_interval_ms,
                info.conn_params_request
            ));
            with_app(|a| {
                a.link_info = Some(info);
                a.peer = Some(peer);
                a.peer_trusted = trusted;
                a.remote_accepting = false;
                if !trusted {
                    a.pending_pair = Some((peer, sas));
                }
            });
            if !trusted {
                unsafe {
                    let _ = PostMessageW(Some(hwnd()), WM_APP_PAIR, WPARAM(0), LPARAM(0));
                }
            }
        }
        LinkEvent::Msg(Msg::Status { accepting, width, height }) => {
            let trusted = with_app(|a| {
                a.remote_accepting = accepting;
                a.peer_trusted
            })
            .unwrap_or(false);
            log(format!("Mac status: accepting={accepting} screen={width}x{height} pt"));
            route(Input::RemoteStatus { accepting: accepting && trusted }, false);
        }
        LinkEvent::Msg(Msg::Returned { edge, pos }) => {
            route(Input::RemoteReturned { edge, pos }, false);
        }
        LinkEvent::Msg(Msg::Pong { t_us, .. }) => {
            with_app(|a| {
                let now = ble::micros_since(a.t0);
                a.last_rtt_ms = Some(now.wrapping_sub(t_us) as f64 / 1000.0);
            });
        }
        LinkEvent::Msg(_) => {}
        LinkEvent::HidPaired(id) => {
            let r = with_app(|a| {
                a.settings.hid_host = Some(id);
                a.settings.save(&crate::config::path())
            });
            match r {
                Some(Ok(())) => crate::hogp::hlog("Mac remembered (hid_host saved); later start without --pair"),
                Some(Err(e)) => crate::hogp::hlog(&format!("saving hid_host FAILED: {e}")),
                None => crate::hogp::hlog("saving hid_host FAILED: app state unavailable"),
            }
        }
        LinkEvent::FramesLost(n) => {
            with_app(|a| a.frames_lost += n as u64);
        }
        LinkEvent::Down(e) => {
            let was_up = with_app(|a| {
                let up = a.link_info.is_some();
                a.link_info = None;
                a.remote_accepting = false;
                a.pending_pair = None;
                a.last_rtt_ms = None;
                up
            })
            .unwrap_or(false);
            if was_up {
                log(format!("link down: {e}"));
            }
            route(Input::LinkDown, false);
        }
    }
    update_tray();
}

fn prompt_pairing() {
    let Some(Some((peer, sas))) = with_app(|a| a.pending_pair) else { return };
    let text = wide(&format!(
        "A Mac running Edgewalker wants to pair.\n\nMac key: {}\n\nCheck that the Mac shows the same code:\n\n        {sas:06}\n\nAllow this PC's keyboard and mouse to control that Mac?",
        fingerprint(&peer)
    ));
    let r = unsafe { MessageBoxW(Some(hwnd()), PCWSTR(text.as_ptr()), w!("Edgewalker — pair with Mac"), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) };
    let accepted = r == IDYES;
    let route_status = with_app(|a| {
        if a.pending_pair.map(|p| p.0) != Some(peer) {
            return None;
        }
        a.pending_pair = None;
        if accepted {
            a.settings.trusted_peer = Some(TrustedPeer { name: format!("Mac {}", fingerprint(&peer)), public_key: to_hex(&peer) });
            a.peer_trusted = true;
            save_settings(a);
            log("Mac paired");
        }
        Some(a.remote_accepting && a.peer_trusted)
    })
    .flatten();
    if let Some(acc) = route_status {
        route(Input::RemoteStatus { accepting: acc }, false);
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
        WM_APP_PAIR => {
            prompt_pairing();
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                show_menu();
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
            log("session locked: forcing local input");
            route(Input::ForceLocal, false);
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
/// think the Mac is in control but the real cursor wandered off the park
/// point, recover local input and reinstall the hooks.
fn watchdog() {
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

pub fn run(args: &[String]) -> Result<(), String> {
    run_with(args, None)
}

/// `edgewalker hid [--pair]`: standard Bluetooth HID mode, nothing runs on the Mac.
pub fn run_hid(args: &[String]) -> Result<(), String> {
    run_backend(args, None, true)
}

pub type SelfTest = (std::sync::Arc<std::sync::atomic::AtomicU64>, Box<dyn FnOnce() + Send>);

pub fn run_with(args: &[String], selftest: Option<SelfTest>) -> Result<(), String> {
    run_backend(args, selftest, false)
}

fn run_backend(args: &[String], selftest: Option<SelfTest>, hid_mode: bool) -> Result<(), String> {
    let mut address = None;
    let mut paused = false;
    let mut pair = false;
    let mut pointer_mode_override: Option<edgewalker_core::hid::PointerMode> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--address" => {
                let v = it.next().ok_or("--address needs a value")?;
                address = Some(u64::from_str_radix(&v.replace(':', ""), 16).map_err(|_| "bad --address")?);
            }
            "--paused" => paused = true,
            "--pair" if hid_mode => pair = true,
            "--pointer-mode" if hid_mode => {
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
    let identity = settings.identity();
    let cfg = settings.router_config()?;
    settings.save(&path)?;
    log(format!("Edgewalker controller {} — identity {} — settings {}", edgewalker_core::APP_VERSION, fingerprint(&identity.public()), path.display()));
    log(format!(
        "Mac position: {:?} · switch hotkey {} · emergency local hotkey {} · modifiers {:?}",
        settings.remote_edge, settings.switch_hotkey, settings.panic_hotkey, settings.modifier_preset
    ));

    let post = |ev| {
        LINK_EVENTS.lock().unwrap().push_back(ev);
        unsafe {
            let _ = PostMessageW(Some(HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut _)), WM_APP_LINK, WPARAM(0), LPARAM(0));
        }
    };
    // A --pointer-mode override is remembered: the Mac caches the report
    // map, so the next start must publish the same layout.
    if let Some(m) = pointer_mode_override {
        if settings.pointer_mode != m {
            settings.pointer_mode = m;
            settings.save(&path)?;
        }
    }
    let (link, driver) = match selftest {
        Some((counter, driver)) => (ble::spawn_simulated(post, counter), Some(driver)),
        None if hid_mode => {
            if pair {
                log("PAIRING MODE: on the Mac open System Settings › Bluetooth and connect to this PC (it appears under its Windows computer name)");
            } else if settings.hid_host.is_none() {
                return Err("no Mac paired yet: run `edgewalker hid --pair` first".into());
            }
            (
                crate::hogp::spawn(
                    crate::hogp::HogpParams {
                        mac_width: settings.mac_width,
                        mac_height: settings.mac_height,
                        pointer_scale: settings.pointer_scale,
                        pointer_mode: settings.pointer_mode,
                        report_interval_ms: settings.hid_report_interval_ms,
                        invert_wheel: settings.invert_wheel,
                        host: if pair { None } else { settings.hid_host.clone() },
                        pairing: pair,
                        require_encryption: true,
                    },
                    post,
                ),
                None,
            )
        }
        None => (
            ble::spawn(
                ble::LinkParams {
                    identity,
                    trusted: settings.trusted_key(),
                    heartbeat: Duration::from_millis(250),
                    motion_flush: Duration::from_millis(8),
                    address,
                },
                post,
            ),
            None,
        ),
    };

    let mut router = Router::new(cfg, screen_rect());
    router.set_park(primary_center());
    if paused {
        router.handle(Input::SetEnabled(false), 0);
    }
    APP.with(|a| {
        *a.borrow_mut() = Some(WinApp {
            router,
            settings,
            link_out: link.out.clone(),
            peer_trusted: false,
            peer: None,
            pending_pair: None,
            remote_accepting: false,
            link_info: None,
            last_status: String::new(),
            last_rtt_ms: None,
            t0: Instant::now(),
            cursor_hidden: false,
            hook_suspect: 0,
            deferred: VecDeque::new(),
            frames_lost: 0,
            unmapped_keys: 0,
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
    log("running — right-click the tray icon for options; Ctrl+C to quit");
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

    // Shutdown: leave the Mac clean, restore everything locally.
    route(Input::ForceLocal, false);
    std::thread::sleep(Duration::from_millis(100));
    link.stop.store(true, Ordering::Relaxed);
    uninstall_hooks();
    restore_cursor();
    unsafe {
        let nid = tray_data();
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
    let (lost, unmapped, calls, slow, max) = with_app(|a| (a.frames_lost, a.unmapped_keys, a.hook_calls, a.hook_slow, a.hook_max_us)).unwrap_or_default();
    log(format!("exit: frames lost={lost} unmapped keys dropped={unmapped} hook calls={calls} slow(>5ms)={slow} max={:.2} ms", max as f64 / 1000.0));
    Ok(())
}
