//! Settings location on Windows: %APPDATA%\Edgewalker\settings.json

use std::path::PathBuf;
use edgewalker_core::config::Settings;

pub fn path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Edgewalker").join("settings.json")
}

pub fn load() -> Result<(Settings, PathBuf), String> {
    let p = path();
    Ok((Settings::load(&p)?, p))
}
