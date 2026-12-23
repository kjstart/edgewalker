//! Edgewalker core: platform-independent routing, the receiver model of
//! the device screen, HID report building, keymaps and settings.

pub mod config;
pub mod hid;
pub mod keymap;
pub mod layout;
pub mod protocol;
pub mod receiver;
pub mod router;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
