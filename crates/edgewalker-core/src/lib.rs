//! Edgewalker core: platform-independent protocol, crypto, routing and
//! injection logic shared by the Windows controller and the macOS receiver.

pub mod config;
pub mod crypto;
pub mod hid;
pub mod keymap;
pub mod outbox;
pub mod protocol;
pub mod receiver;
pub mod router;
pub mod stats;
pub mod uuids;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
