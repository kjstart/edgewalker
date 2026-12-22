//! Edgewalker for Windows: presents this PC to a Mac as a standard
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
mod selftest;

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    let r = match cmd {
        "hid" => app::run_hid(&args[1..]),
        "hid-publish-test" => hogp::publish_test(8),
        "selftest" => selftest::run(&args[1..]),
        _ => {
            eprintln!(
                "Edgewalker {}\n\nusage:\n  edgewalker hid [--pair] [--pointer-mode absolute_only|absolute|relative]\n                                   act as a Bluetooth keyboard + mouse for the Mac\n  edgewalker hid-publish-test    publish the HID service for 8 s, no input\n  edgewalker selftest [--loops N] moves the real cursor; hands off the PC\n  edgewalker-probe                       Bluetooth adapter capability probe",
                edgewalker_core::APP_VERSION
            );
            Ok(())
        }
    };
    if let Err(e) = r {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("edgewalker-win only runs on Windows");
}
