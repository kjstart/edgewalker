//! Up to 0.22 the program was called Edgewalker. The first start under the
//! new name takes over the settings, the log and the autostart entry. The old
//! folder is only read, never changed.

use std::path::{Path, PathBuf};

const OLD_NAME: &str = "Edgewalker";
const OLD_LOG: &str = "edgewalker.log";

/// What `copy_files` did.
#[derive(Debug, PartialEq)]
pub enum Copied {
    /// Nothing to take over, or the new settings already exist.
    Nothing,
    Settings,
    SettingsAndLog,
}

/// Copy the settings (and the log, if any) from `old` to `new`, only when
/// `new` has no settings yet and `old` does.
pub fn copy_files(old: &Path, new: &Path) -> std::io::Result<Copied> {
    let (from, to) = (old.join("settings.json"), new.join("settings.json"));
    if to.try_exists()? || !from.try_exists()? {
        return Ok(Copied::Nothing);
    }
    std::fs::create_dir_all(new)?;
    // Under a temporary name first: an interrupted copy must not leave half
    // a settings file that the next start would take for the real one.
    let tmp = new.join("settings.migrating");
    if let Err(e) = std::fs::copy(&from, &tmp).and_then(|_| std::fs::rename(&tmp, &to)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // The log is a convenience: without it the settings still count.
    let (old_log, new_log) = (old.join(OLD_LOG), new.join("edgewalker.log"));
    if old_log.exists() && !new_log.exists() && std::fs::copy(&old_log, &new_log).is_ok() {
        return Ok(Copied::SettingsAndLog);
    }
    Ok(Copied::Settings)
}

/// Run before the settings are loaded and before the first log line.
pub fn files() {
    let Some(base) = std::env::var_os("APPDATA").map(PathBuf::from) else { return };
    match copy_files(&base.join(OLD_NAME), &base.join("Edgewalker")) {
        Ok(Copied::Nothing) => {}
        Ok(c) => {
            let what = if c == Copied::SettingsAndLog { "settings and log" } else { "settings" };
            crate::logfile::write("app", &format!("{what} copied from the {OLD_NAME} folder (the program's name up to 0.22)"));
        }
        Err(e) => crate::logfile::write("app", &format!("could not copy the settings from the {OLD_NAME} folder: {e}; starting without them")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Fresh old/new folder paths; neither exists yet.
    fn dirs(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("edgewalker-migrate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        (root.join("old"), root.join("new"), root)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn copies_when_only_old_exists_and_leaves_old_intact() {
        let (old, new, root) = dirs("copy");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), "{\"a\":1}").unwrap();
        fs::write(old.join(OLD_LOG), "line\n").unwrap();
        assert_eq!(copy_files(&old, &new).unwrap(), Copied::SettingsAndLog);
        assert_eq!(names(&new), ["edgewalker.log", "settings.json"]);
        assert_eq!(fs::read_to_string(new.join("settings.json")).unwrap(), "{\"a\":1}");
        assert_eq!(fs::read_to_string(new.join("edgewalker.log")).unwrap(), "line\n");
        assert_eq!(names(&old), ["settings.json", OLD_LOG]);
        assert_eq!(fs::read_to_string(old.join("settings.json")).unwrap(), "{\"a\":1}");
        assert_eq!(fs::read_to_string(old.join(OLD_LOG)).unwrap(), "line\n");
        // the second start finds the new settings and does nothing
        assert_eq!(copy_files(&old, &new).unwrap(), Copied::Nothing);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn copies_settings_without_a_log() {
        let (old, new, root) = dirs("nolog");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), "{}").unwrap();
        assert_eq!(copy_files(&old, &new).unwrap(), Copied::Settings);
        assert_eq!(names(&new), ["settings.json"]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn does_nothing_when_new_exists() {
        let (old, new, root) = dirs("newer");
        for (d, s) in [(&old, "old"), (&new, "new")] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("settings.json"), s).unwrap();
        }
        fs::write(old.join(OLD_LOG), "line\n").unwrap();
        assert_eq!(copy_files(&old, &new).unwrap(), Copied::Nothing);
        assert_eq!(names(&new), ["settings.json"]);
        assert_eq!(fs::read_to_string(new.join("settings.json")).unwrap(), "new");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn does_nothing_when_neither_exists() {
        let (old, new, root) = dirs("neither");
        assert_eq!(copy_files(&old, &new).unwrap(), Copied::Nothing);
        assert!(!old.exists() && !new.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn failed_copy_is_an_error_not_a_panic() {
        let (old, new, root) = dirs("fail");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), "{}").unwrap();
        fs::write(&new, "a file where the folder should go").unwrap();
        assert!(copy_files(&old, &new).is_err());
        assert!(old.join("settings.json").exists());
        let _ = fs::remove_dir_all(root);
    }
}
