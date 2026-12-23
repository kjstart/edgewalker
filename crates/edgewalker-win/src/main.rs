#![cfg_attr(windows, windows_subsystem = "windows")]
//! Edgewalker for Windows (a tray app; diagnostics subcommands print to
//! the terminal they are started from): presents this PC to a Mac as a standard
//! Bluetooth LE keyboard + mouse (HID over GATT) and shares its input.

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod config;
#[cfg(windows)]
mod hogp;
#[cfg(windows)]
mod link;
#[cfg(windows)]
mod logfile;
#[cfg(windows)]
mod migrate;
#[cfg(windows)]
mod recovery;
#[cfg(windows)]
mod selftest;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK};
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Started from a terminal with arguments: print there.
    if !args.is_empty() {
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(windows::Win32::System::Console::ATTACH_PARENT_PROCESS);
        }
    }
    let cmd = args.first().map(String::as_str).unwrap_or("hid");
    let gui = matches!(cmd, "hid");
    if gui {
        // One instance per user session. The second name is the one used up
        // to 0.22; holding it too keeps an old and a new build from running
        // together, whichever starts first.
        let mut running = false;
        for name in [w!("Local\\Edgewalker.Running"), w!("Local\\Edgewalker.Running")] {
            // The handle is never closed: the mutex lives as long as the process.
            let _m = unsafe { windows::Win32::System::Threading::CreateMutexW(None, true, name) };
            running |= unsafe { windows::Win32::Foundation::GetLastError() } == windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
        }
        if running {
            unsafe {
                MessageBoxW(None, w!("Edgewalker is already running. Use its icon in the notification area."), w!("Edgewalker"), MB_OK | MB_ICONINFORMATION);
            }
            return;
        }
    }
    // After the instance check (a running old build still writes its files)
    // and before anything loads the settings or writes the log.
    if matches!(cmd, "hid" | "hid-publish-test" | "selftest") {
        migrate::files();
    }
    if gui {
        app::migrate_autostart();
    }
    let r = match cmd {
        "hid" => app::run_hid(args.get(1..).unwrap_or(&[])),
        "hid-publish-test" => hogp::publish_test(8),
        "selftest" => selftest::run(&args[1..]),
        _ => {
            eprintln!(
                "Edgewalker {}\n\nStart without arguments for the tray app.\n\ndiagnostics:\n  edgewalker hid [--pair] [--pointer-mode absolute_only|absolute|relative]\n  edgewalker hid-publish-test    publish the HID service for 8 s, no input\n  edgewalker selftest [--loops N] moves the real cursor; hands off the PC\n  edgewalker-probe                       Bluetooth adapter capability probe\n\nlog: {}",
                edgewalker_core::APP_VERSION,
                logfile::path().display()
            );
            Ok(())
        }
    };
    if let Err(e) = r {
        logfile::write("app", &format!("error: {e}"));
        if gui {
            unsafe {
                MessageBoxW(None, &HSTRING::from(format!("Edgewalker could not start:\n\n{e}\n\nIs Bluetooth on?")), w!("Edgewalker"), MB_OK | MB_ICONERROR);
            }
        }
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("edgewalker-win only runs on Windows");
}
