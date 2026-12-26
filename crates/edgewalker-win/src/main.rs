#![cfg_attr(windows, windows_subsystem = "windows")]
//! Edgewalker for Windows (a tray app; diagnostics subcommands print to
//! the terminal they are started from): presents this PC to a device as a standard
//! Bluetooth LE keyboard + mouse (HID over GATT) and shares its input.

#[cfg(windows)]
mod adapter_watch;
#[cfg(windows)]
mod address;
mod advertise;
mod delivery;
mod steady;
#[cfg(windows)]
mod app;
#[cfg(windows)]
mod classic;
#[cfg(windows)]
mod config;
#[cfg(windows)]
mod hogp;
#[cfg(windows)]
mod host_key;
#[cfg(windows)]
mod i18n;
#[cfg(windows)]
mod link;
#[cfg(windows)]
mod logfile;
#[cfg(windows)]
mod pair;
#[cfg(windows)]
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
    if cmd == address::ARG {
        // Started as administrator by the running app; needs no other setup.
        std::process::exit(address::run(&args[1..]));
    }
    if cmd == host_key::ARG {
        std::process::exit(host_key::run(&args[1..]));
    }
    let gui = matches!(cmd, "hid");
    if gui {
        // One instance per user session. The handle is never closed: the mutex
        // lives as long as the process.
        let _m = unsafe { windows::Win32::System::Threading::CreateMutexW(None, true, w!("Local\\Edgewalker.Running")) };
        let running = unsafe { windows::Win32::Foundation::GetLastError() } == windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
        if running {
            unsafe {
                MessageBoxW(None, &HSTRING::from(i18n::text().already_running), w!("Edgewalker"), MB_OK | MB_ICONINFORMATION);
            }
            return;
        }
    }
    let r = match cmd {
        "hid" => app::run_hid(args.get(1..).unwrap_or(&[])),
        "hid-publish-test" => hogp::publish_test(8),
        "--classic-services" => classic::list_paired(),
        "selftest" => selftest::run(&args[1..]),
        _ => {
            eprintln!(
                "Edgewalker {}\n\nStart without arguments for the tray app.\n\ndiagnostics:\n  edgewalker hid [--pair] [--pointer-mode absolute_only|absolute|relative]\n  edgewalker hid-publish-test    publish the HID service for 8 s, no input\n  edgewalker selftest [--loops N] moves the real cursor; hands off the PC\n  edgewalker --fixed-address on|off  as administrator; restarts the Bluetooth adapter\n  edgewalker --drop-host-key <address>  as administrator; 12 hex digits\n  edgewalker-probe                       Bluetooth adapter capability probe\n\nlog: {}",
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
                MessageBoxW(None, &HSTRING::from(i18n::text().start_failed.replace("{error}", &e)), w!("Edgewalker"), MB_OK | MB_ICONERROR);
            }
        }
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("edgewalker-win only runs on Windows");
}
