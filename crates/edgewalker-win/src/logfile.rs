//! One log file, %APPDATA%\Edgewalker\edgewalker.log, capped at 1 MiB:
//! when it would grow past the cap, only its newest quarter is kept. Lines
//! also go to stderr (visible when run from a terminal). Logs never contain
//! key contents, only counts and timings.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_BYTES: u64 = 1024 * 1024;
const KEEP_BYTES: u64 = MAX_BYTES / 4;

static LOCK: Mutex<()> = Mutex::new(());

pub fn path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Edgewalker").join("edgewalker.log")
}

fn stamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

pub fn write(tag: &str, msg: &str) {
    let line = format!("{} [{tag}] {msg}\n", stamp());
    eprint!("{line}");
    let _g = LOCK.lock();
    let p = path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
    if len + line.len() as u64 > MAX_BYTES {
        trim(&p, len);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Keep the newest KEEP_BYTES, starting at a line boundary.
fn trim(p: &PathBuf, len: u64) {
    let mut tail = Vec::new();
    if let Ok(mut f) = std::fs::File::open(p) {
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(KEEP_BYTES)));
        let _ = f.read_to_end(&mut tail);
    }
    let start = tail.iter().position(|&b| b == b'\n').map(|i| i + 1).unwrap_or(tail.len());
    let mut out = format!("{} [log] older entries removed (log kept under 1 MiB)\n", stamp()).into_bytes();
    out.extend_from_slice(&tail[start..]);
    let _ = std::fs::write(p, out);
}

#[cfg(test)]
mod tests {
    #[test]
    fn trim_keeps_tail_on_line_boundary() {
        let dir = std::env::temp_dir().join(format!("edgewalker-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.log");
        let line = "x".repeat(99) + "\n";
        std::fs::write(&p, line.repeat(20_000)).unwrap(); // 2 MB
        super::trim(&p, 2_000_000);
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.len() as u64 <= super::KEEP_BYTES + 200);
        assert!(s.lines().skip(1).all(|l| l.len() == 99));
        let _ = std::fs::remove_dir_all(dir);
    }
}
