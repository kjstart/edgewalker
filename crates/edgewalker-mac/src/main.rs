//! Edgewalker receiver for macOS: a small menu bar app that publishes the
//! Edgewalker GATT service (CoreBluetooth peripheral), accepts keyboard and
//! mouse control only from the one paired controller, and injects it with
//! CGEventPost.
//!
//! Everything (CoreBluetooth callbacks, injection, UI) runs on the main
//! thread / main dispatch queue, so there is no cross-thread state.

#[cfg(target_os = "macos")]
mod inject;
#[cfg(target_os = "macos")]
mod app;

#[cfg(target_os = "macos")]
fn main() {
    app::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("edgewalker-mac only runs on macOS");
}
