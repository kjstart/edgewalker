//! The app window: a WebView2 page (`ui/index.html`) in a Windows 11 style
//! frame (Mica backdrop, dark title bar in dark mode). Created on demand on
//! the main thread and destroyed on close, so it costs nothing while hidden.
//!
//! Page -> Rust: JSON messages `{cmd, key?, value?}` handled by
//! `app::on_ui_command`. Rust -> page: `{state}` (whenever app state changes)
//! and `{page}` (to show a page).

use std::cell::RefCell;
use std::sync::mpsc;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler};
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

const PAGE: &str = include_str!("../ui/index.html");
const CLASS: PCWSTR = w!("EdgewalkerWindow");
const PAGE_LANG: &str = "<html lang=\"en\">";

/// The page in `lang`: its script picks the texts by `<html lang>` while it
/// loads, so no other language is ever drawn. A later switch reaches an open
/// page with the state.
fn page(lang: crate::i18n::Lang) -> String {
    PAGE.replacen(PAGE_LANG, &format!("<html lang=\"{}\">", lang.html()), 1)
}

struct Ui {
    hwnd: HWND,
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    static PENDING_PAGE: RefCell<Option<String>> = const { RefCell::new(None) };
    static PENDING_NAME: RefCell<Option<String>> = const { RefCell::new(None) };
    static LAST_RECOVERY: RefCell<Option<std::time::Instant>> = const { RefCell::new(None) };
}

/// Posted to the window when the page's browser or renderer process is gone
/// (for example after the WebView2 Runtime updated itself): the window would
/// stay blank, so it is closed and made again.
const WM_PAGE_LOST: u32 = WM_APP + 40;
/// A second loss this soon after a recovery closes the window instead.
const RECOVERY_GAP: std::time::Duration = std::time::Duration::from_secs(30);

pub fn is_open() -> bool {
    UI.with(|u| u.borrow().is_some())
}

/// Show the window (creating it if needed), optionally on `page`.
pub fn open(page: Option<&str>) -> Result<(), String> {
    if let Some(h) = UI.with(|u| u.borrow().as_ref().map(|u| u.hwnd)) {
        unsafe {
            let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(h);
        }
        if let Some(p) = page {
            post(&serde_json::json!({ "page": p }));
        }
        return Ok(());
    }
    PENDING_PAGE.with(|p| *p.borrow_mut() = page.map(String::from));
    create().map_err(|e| format!("could not open the window (is the Microsoft Edge WebView2 Runtime installed?): {e}"))
}

/// Push the current app state to the page, if the window is open.
pub fn push_state() {
    if is_open() {
        if let Some(s) = crate::app::ui_state() {
            post(&serde_json::json!({ "state": s }));
        }
    }
}

/// Ask the user to name a newly paired device.
pub fn ask_name(id: &str) {
    // Also kept for a page that is still loading (sent again on "ready").
    PENDING_NAME.with(|p| *p.borrow_mut() = Some(id.to_string()));
    post(&serde_json::json!({ "askName": id }));
}

/// The window, if it is open.
pub fn window() -> Option<HWND> {
    UI.with(|u| u.borrow().as_ref().map(|u| u.hwnd))
}

/// The same, for other threads than the main one.
pub fn find_window() -> Option<HWND> {
    unsafe { FindWindowW(CLASS, None) }.ok()
}

/// Show a message with one button on the page. The window must be open.
pub fn post_notice(title: &str, body: &str) {
    post(&serde_json::json!({ "notice": { "title": title, "body": body } }));
}

/// Show an error line on the page (e.g. a rejected shortcut).
pub fn post_error(msg: &str) {
    post(&serde_json::json!({ "error": msg }));
}

fn post(v: &serde_json::Value) {
    UI.with(|u| {
        if let Some(u) = u.borrow().as_ref() {
            let s = HSTRING::from(v.to_string());
            unsafe {
                let _ = u.webview.PostWebMessageAsJson(&s);
            }
        }
    });
}

fn dark_mode() -> bool {
    use windows::Win32::System::Registry::*;
    let mut v: u32 = 1;
    let mut n = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut n),
        )
    };
    r.is_ok() && v == 0
}

fn apply_frame_style(h: HWND) {
    unsafe {
        let dark: windows::core::BOOL = dark_mode().into();
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let backdrop = DWMSBT_MAINWINDOW; // Mica
        let _ = DwmSetWindowAttribute(h, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop as *const _ as *const _, 4);
        let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(h, &m);
    }
}

fn create() -> windows::core::Result<()> {
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(HINSTANCE(hinst.0)), PCWSTR(1 as *const u16)).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::BLACK_BRUSH).0),
            ..Default::default()
        };
        RegisterClassW(&wc); // fails harmlessly when already registered
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME;
        let h = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("Edgewalker"), style, CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, None, None, Some(hinst.into()), None)?;
        // 960 x 800 at 100 %, scaled for the monitor and kept inside the work
        // area; the page then grows the height to fit (see `fit_height`).
        let dpi = GetDpiForWindow(h).max(96) as i32;
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let w = (960 * dpi / 96).min(wa.right - wa.left);
        let hgt = (800 * dpi / 96).min(wa.bottom - wa.top);
        let x = wa.left + ((wa.right - wa.left) - w) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - hgt) / 2;
        let _ = SetWindowPos(h, None, x, y, w, hgt, SWP_NOZORDER);
        apply_frame_style(h);

        let data_dir = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_default().join("Edgewalker").join("WebView2");
        let data_dir = HSTRING::from(data_dir.as_os_str());
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &data_dir, None, &handler).map_err(webview2_com::Error::WindowsError)),
            Box::new(move |err, env| {
                err?;
                let _ = tx.send(env.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                Ok(())
            }),
        )
        .map_err(|e| windows::core::Error::new(E_FAIL, format!("{e:?}")))?;
        let env = rx.recv().map_err(|_| windows::core::Error::from(E_FAIL))??;

        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| env.CreateCoreWebView2Controller(h, &handler).map_err(webview2_com::Error::WindowsError)),
            Box::new(move |err, c| {
                err?;
                let _ = tx.send(c.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                Ok(())
            }),
        )
        .map_err(|e| windows::core::Error::new(E_FAIL, format!("{e:?}")))?;
        let controller = rx.recv().map_err(|_| windows::core::Error::from(E_FAIL))??;

        // Transparent page background so the Mica backdrop shows through.
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 });
        }
        let webview = controller.CoreWebView2()?;
        let settings = webview.Settings()?;
        let _ = settings.SetAreDefaultContextMenusEnabled(false);
        let _ = settings.SetAreDevToolsEnabled(cfg!(debug_assertions));
        let _ = settings.SetIsStatusBarEnabled(false);
        let _ = settings.SetIsZoomControlEnabled(false);
        let mut token = 0i64;
        webview.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(|_wv, args| {
                if let Some(args) = args {
                    let mut p = PWSTR::null();
                    if args.WebMessageAsJson(&mut p).is_ok() {
                        let s = CoTaskMemPWSTR::from(p).to_string();
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                            on_message(v);
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;

        let hwnd_raw = h.0 as isize;
        webview.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_wv, args| {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                if let Some(args) = args {
                    let _ = args.ProcessFailedKind(&mut kind);
                }
                crate::app::log_line(format!("[ui] page process failed (kind {})", kind.0));
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                    let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), WM_PAGE_LOST, WPARAM(0), LPARAM(0));
                }
                Ok(())
            })),
            &mut token,
        )?;

        UI.with(|u| *u.borrow_mut() = Some(Ui { hwnd: h, controller: controller.clone(), webview: webview.clone() }));
        resize(h);
        controller.SetIsVisible(true)?;
        webview.NavigateToString(&HSTRING::from(page(crate::i18n::lang())))?;
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
    }
    Ok(())
}

fn on_message(v: serde_json::Value) {
    let cmd = v.get("cmd").and_then(|c| c.as_str()).unwrap_or("");
    if cmd == "fit" {
        if let Some(px) = v.get("value").and_then(|x| x.as_f64()) {
            fit_height(px);
        }
        return;
    }
    if cmd == "ready" {
        push_state();
        if let Some(p) = PENDING_PAGE.with(|p| p.borrow_mut().take()) {
            post(&serde_json::json!({ "page": p }));
        }
        if let Some(id) = PENDING_NAME.with(|p| p.borrow_mut().take()) {
            post(&serde_json::json!({ "askName": id }));
        }
        return;
    }
    if cmd == "renameHost" {
        PENDING_NAME.with(|p| *p.borrow_mut() = None);
    }
    crate::app::on_ui_command(cmd, v.get("key").and_then(|k| k.as_str()), v.get("value"));
}

/// Grow the window so the client area is at least `css_px` tall (page
/// content height), within the monitor's work area. Never shrinks it.
fn fit_height(css_px: f64) {
    let Some(h) = UI.with(|u| u.borrow().as_ref().map(|u| u.hwnd)) else { return };
    unsafe {
        if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
            return;
        }
        let dpi = GetDpiForWindow(h).max(96) as f64;
        let need = (css_px * dpi / 96.0).ceil() as i32;
        let (mut cr, mut wr) = (RECT::default(), RECT::default());
        let _ = GetClientRect(h, &mut cr);
        let _ = GetWindowRect(h, &mut wr);
        let extra = need - (cr.bottom - cr.top);
        if extra <= 0 {
            return;
        }
        let mon = windows::Win32::Graphics::Gdi::MonitorFromWindow(h, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST);
        let mut mi = windows::Win32::Graphics::Gdi::MONITORINFO { cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32, ..Default::default() };
        let _ = windows::Win32::Graphics::Gdi::GetMonitorInfoW(mon, &mut mi);
        let wa = mi.rcWork;
        let height = (wr.bottom - wr.top + extra).min(wa.bottom - wa.top);
        let top = wr.top.min(wa.bottom - height).max(wa.top);
        let _ = SetWindowPos(h, None, wr.left, top, wr.right - wr.left, height, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

fn resize(h: HWND) {
    UI.with(|u| {
        if let Some(u) = u.borrow().as_ref() {
            let mut r = RECT::default();
            unsafe {
                let _ = GetClientRect(h, &mut r);
                let _ = u.controller.SetBounds(r);
            }
        }
    });
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            resize(h);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let dpi = unsafe { GetDpiForWindow(h) }.max(96) as i32;
            let mmi = lp.0 as *mut MINMAXINFO;
            if !mmi.is_null() {
                unsafe {
                    (*mmi).ptMinTrackSize = POINT { x: 640 * dpi / 96, y: 460 * dpi / 96 };
                }
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            apply_frame_style(h);
            unsafe { DefWindowProcW(h, msg, wp, lp) }
        }
        WM_PAGE_LOST => {
            if !UI.with(|u| u.borrow().as_ref().is_some_and(|u| u.hwnd == h)) {
                return LRESULT(0);
            }
            close_window(h);
            let again = LAST_RECOVERY.with(|l| l.borrow().is_none_or(|t| t.elapsed() >= RECOVERY_GAP));
            LAST_RECOVERY.with(|l| *l.borrow_mut() = Some(std::time::Instant::now()));
            if again {
                match open(None) {
                    Ok(()) => crate::app::log_line("[ui] window made again"),
                    Err(e) => crate::app::log_line(format!("[ui] {e}")),
                }
            } else {
                crate::app::log_line("[ui] page lost again; window closed");
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Free the browser processes; the window is recreated on demand.
            close_window(h);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// Close the WebView and destroy the window; it is made again on demand.
fn close_window(h: HWND) {
    crate::pair::window_closed();
    crate::app::stop_hotkey_recording();
    if let Some(u) = UI.with(|u| u.borrow_mut().take()) {
        unsafe {
            let _ = u.controller.Close();
        }
    }
    unsafe {
        let _ = DestroyWindow(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;

    #[test]
    fn page_carries_the_language() {
        assert_eq!(PAGE.matches(PAGE_LANG).count(), 1);
        assert_eq!(page(Lang::En), PAGE);
        assert!(page(Lang::Zh).contains("<html lang=\"zh-CN\">"));
    }

    #[test]
    fn language_choices_are_known() {
        use edgewalker_core::config::Language;
        let (_, list) = PAGE.split_once("<select id=\"language\"").unwrap();
        let (list, _) = list.split_once("</select>").unwrap();
        let got: Vec<_> = list.split("value=\"").skip(1).map(|o| Language::from_name(o.split('"').next().unwrap())).collect();
        assert_eq!(got, [Some(Language::Auto), Some(Language::En), Some(Language::Zh)]);
    }
}
