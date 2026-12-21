//! `edgewalker selftest`: exercises the real hooks, cursor parking/hiding,
//! edge switching, key interception, hotkeys and the emergency hotkey on this
//! Windows machine, against an in-process simulated receiver (no Bluetooth).
//! It moves the real cursor for a few seconds and types nothing locally.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use windows::Win32::Foundation::{POINT, WPARAM, LPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{ENABLED_NOW, TARGET_NOW};

fn mv(dx: i32, dy: i32) {
    let i = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 } } };
    unsafe { SendInput(&[i], std::mem::size_of::<INPUT>() as i32) };
}

fn key(sc: u16, ext: bool, up: bool) {
    let mut f = KEYEVENTF_SCANCODE;
    if up {
        f |= KEYEVENTF_KEYUP;
    }
    if ext {
        f |= KEYEVENTF_EXTENDEDKEY;
    }
    let i = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: sc, dwFlags: f, time: 0, dwExtraInfo: 0 } } };
    unsafe { SendInput(&[i], std::mem::size_of::<INPUT>() as i32) };
}

fn chord(last: u16) {
    key(0x1D, false, false); // LCtrl
    key(0x38, false, false); // LAlt
    key(last, false, false);
    key(last, false, true);
    key(0x38, false, true);
    key(0x1D, false, true);
}

fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn remote() -> bool {
    TARGET_NOW.load(Ordering::SeqCst) == 1
}

pub fn run(args: &[String]) -> Result<(), String> {
    let loops: u32 = match args {
        [a, n] if a == "--loops" => n.parse().map_err(|_| "bad --loops")?,
        [] => 0,
        _ => return Err("usage: selftest [--loops N]".into()),
    };
    let injected = Arc::new(AtomicU64::new(0));
    let inj = injected.clone();
    let results = Arc::new(std::sync::Mutex::new(Vec::<(String, bool)>::new()));
    let res = results.clone();
    let driver = Box::new(move || {
        let check = |name: &str, ok: bool| {
            eprintln!("[selftest] {} {name}", if ok { "PASS" } else { "FAIL" });
            res.lock().unwrap().push((name.to_string(), ok));
        };
        sleep(800);
        let (w, h, cx, cy) = unsafe {
            (GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYSCREEN), GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 2)
        };
        let original = cursor();
        // 1. edge crossing to the right
        unsafe {
            let _ = SetCursorPos(w - 80, h / 3);
        }
        sleep(50);
        for _ in 0..40 {
            mv(10, 0);
            sleep(10);
            if remote() {
                break;
            }
        }
        sleep(80);
        check("edge crossing switches to remote", remote());
        let c = cursor();
        check("cursor parked at primary centre while remote", (c.0 - cx).abs() <= 2 && (c.1 - cy).abs() <= 2);
        // 2. motion is forwarded, local cursor stays parked
        let before = inj.load(Ordering::SeqCst);
        for _ in 0..10 {
            mv(3, 2);
            sleep(10);
        }
        sleep(80);
        let c = cursor();
        check("motion forwarded while remote", inj.load(Ordering::SeqCst) > before);
        check("local cursor did not move while remote", (c.0 - cx).abs() <= 2 && (c.1 - cy).abs() <= 2);
        // 3. keys are intercepted and forwarded (receiver counts them)
        let before = inj.load(Ordering::SeqCst);
        key(0x1E, false, false); // 'A'
        key(0x1E, false, true);
        sleep(80);
        check("key down/up forwarded to remote", inj.load(Ordering::SeqCst) >= before + 2);
        // 4. return through the receiver's left edge
        for _ in 0..80 {
            mv(-40, 0);
            sleep(8);
            if !remote() {
                break;
            }
        }
        sleep(100);
        check("pushing past remote edge returns to local", !remote());
        let c = cursor();
        check("cursor placed back at the shared edge", c.0 >= w - 10 && c.0 < w);
        // 5. no immediate bounce
        mv(5, 0);
        sleep(50);
        check("no immediate re-crossing after return", !remote());
        // 5b. repeated round trips (stress)
        if loops > 0 {
            let mut ok = 0u32;
            let mut cross_ms = Vec::new();
            for _ in 0..loops {
                unsafe {
                    let _ = SetCursorPos(w - 40, h / 2);
                }
                sleep(330); // edge re-arm time after a return
                let t = std::time::Instant::now();
                for _ in 0..20 {
                    mv(10, 0);
                    sleep(4);
                    if remote() {
                        break;
                    }
                }
                for _ in 0..50 {
                    if remote() {
                        break;
                    }
                    sleep(2);
                }
                let entered = remote();
                cross_ms.push(t.elapsed().as_secs_f64() * 1000.0);
                key(0x2A, false, false); // hold LShift across the return
                for _ in 0..80 {
                    mv(-40, 0);
                    sleep(4);
                    if !remote() {
                        break;
                    }
                }
                key(0x2A, false, true);
                if entered && !remote() {
                    ok += 1;
                } else {
                    eprintln!("[selftest] round trip failed: entered={entered} still_remote={} cursor={:?}", remote(), cursor());
                    if remote() {
                        chord(0x39);
                        sleep(100);
                    }
                }
            }
            cross_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
            eprintln!("[selftest] {ok}/{loops} round trips; time from first push to switch p50 {:.1} ms p95 {:.1} ms (includes 4 ms input pacing)", cross_ms[cross_ms.len() / 2], cross_ms[(cross_ms.len() * 95 / 100).min(cross_ms.len() - 1)]);
            check(&format!("{loops} consecutive round trips"), ok == loops);
            let shift_down = unsafe { GetAsyncKeyState(0x10) } as u16 & 0x8000 != 0;
            check("no stuck modifier after round trips", !shift_down);
        }
        // 6. hotkey toggles
        chord(0x39); // Ctrl+Alt+Space
        sleep(120);
        check("switch hotkey -> remote", remote());
        chord(0x39);
        sleep(120);
        check("switch hotkey -> local", !remote());
        // 7. emergency hotkey from remote
        chord(0x39);
        sleep(120);
        chord(0x0E); // Ctrl+Alt+Backspace
        sleep(120);
        check("emergency hotkey forces local", !remote());
        check("emergency hotkey pauses remote control", !ENABLED_NOW.load(Ordering::SeqCst));
        // 8. while paused the edge does nothing
        unsafe {
            let _ = SetCursorPos(w - 30, h / 2);
        }
        for _ in 0..10 {
            mv(10, 0);
            sleep(10);
        }
        sleep(80);
        check("paused: edge does not switch", !remote());
        unsafe {
            let _ = SetCursorPos(original.0, original.1);
            let hwnd = FindWindowW(windows::core::w!("EdgewalkerController"), None).unwrap_or_default();
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            PostQuitMessage(0);
        }
    });
    // PostQuitMessage from another thread has no effect on the main loop; use the window.
    crate::app::run_with(&[], Some((injected, driver)))?;
    let r = results.lock().unwrap();
    let failed: Vec<_> = r.iter().filter(|x| !x.1).map(|x| x.0.clone()).collect();
    println!("selftest: {} checks, {} failed", r.len(), failed.len());
    if failed.is_empty() && !r.is_empty() {
        Ok(())
    } else {
        Err(format!("failed: {failed:?}"))
    }
}
