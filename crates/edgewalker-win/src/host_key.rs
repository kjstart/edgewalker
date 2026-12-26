//! The identity key of a paired device: with it Windows recognizes the
//! changing address of the device and connects out to it by itself. Some
//! devices only use links they made themselves; Windows' link then keeps them
//! from connecting, and nothing works (see ARCHITECTURE.md). For a device that
//! connects from a public address Windows does not need the key, so it is
//! removed, once per pairing.
//!
//! The key is readable for SYSTEM only. To remove it the app starts itself once
//! more as administrator, as `address` does; that instance (`run`) deletes the
//! one value and reports with its exit code. Key contents are never read.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Devices::Bluetooth::{BluetoothAddressType, BluetoothLEDevice};
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::hogp::{addr_tail, wait_for, PAIRING};
use crate::link::LinkEvent;

/// Command-line argument of the instance started as administrator, followed
/// by the device's address: 12 hex digits.
pub const ARG: &str = "--drop-host-key";

const KEYS: PCWSTR = w!("SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Keys");
const VALUE: PCWSTR = w!("IRK");

/// A fresh pairing stores its keys first, and `drop_classic_pairing` is done.
const SETTLE: Duration = Duration::from_secs(6);
const WINRT_TIME: Duration = Duration::from_secs(10);

/// The setting `drop_host_key`.
static ENABLED: AtomicBool = AtomicBool::new(true);
/// Devices without the key (the setting `host_keys_dropped`).
static DROPPED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Devices looked at in this run: not again before a new pairing.
static TRIED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// One device at a time: each may ask the user and restart the radio.
static WORK: Mutex<()> = Mutex::new(());

fn log(s: &str) {
    crate::logfile::write("hostkey", s);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Removed,
    /// There is an entry for the device, without the key.
    Absent,
    NoEntry,
    /// Windows error code, or an exit code this app does not use.
    Failed(u32),
}

impl Outcome {
    /// Exit code of the second instance: 0, 1, 2, or 3 in the high half and
    /// the low half of the error code below it.
    fn exit_code(self) -> u32 {
        match self {
            Outcome::Removed => 0,
            Outcome::Absent => 1,
            Outcome::NoEntry => 2,
            Outcome::Failed(e) => 3 << 16 | e & 0xFFFF,
        }
    }

    fn from_exit_code(code: u32) -> Outcome {
        match (code >> 16, code & 0xFFFF) {
            (0, 0) => Outcome::Removed,
            (0, 1) => Outcome::Absent,
            (0, 2) => Outcome::NoEntry,
            (3, e) => Outcome::Failed(e),
            _ => Outcome::Failed(code),
        }
    }

    /// The result for the entries of one device under several adapters.
    fn and(self, other: Outcome) -> Outcome {
        let rank = |o: &Outcome| match o {
            Outcome::Removed => 3,
            Outcome::Failed(_) => 2,
            Outcome::Absent => 1,
            Outcome::NoEntry => 0,
        };
        if rank(&other) > rank(&self) { other } else { self }
    }
}

/// The address after `ARG`; nothing but exactly 12 hex digits.
fn parse(args: &[String]) -> Option<String> {
    match args {
        [a] if a.len() == 12 && a.bytes().all(|b| b.is_ascii_hexdigit()) => Some(a.to_ascii_lowercase()),
        _ => None,
    }
}

/// The device's address in a WinRT id, as the registry names its entry.
fn entry_name(id: &str) -> Option<String> {
    crate::classic::address_from_id(id).map(|a| format!("{a:012x}"))
}

// ---------------------------------------------------------------- the instance started as administrator

/// `edgewalker --drop-host-key <address>`; returns the exit code. It writes no
/// log, as in `address::run`.
pub fn run(args: &[String]) -> i32 {
    let Some(host) = parse(args) else {
        eprintln!("usage: edgewalker {ARG} <device address, 12 hex digits>   (as administrator)");
        return 3;
    };
    for name in [SE_BACKUP_NAME, SE_RESTORE_NAME] {
        if let Err(e) = enable_privilege(name) {
            eprintln!("privilege not available: {e}");
        }
    }
    let o = remove(&host).unwrap_or_else(Outcome::Failed);
    eprintln!("IRK: {o:?}");
    o.exit_code() as i32
}

fn enable_privilege(name: PCWSTR) -> windows::core::Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)?;
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let r = LookupPrivilegeValueW(None, name, &mut p.Privileges[0].Luid)
            .and_then(|_| AdjustTokenPrivileges(token, false, Some(&p), 0, None, None))
            // It also succeeds when the token does not have the privilege.
            .and_then(|_| if GetLastError() == ERROR_NOT_ALL_ASSIGNED { Err(ERROR_NOT_ALL_ASSIGNED.into()) } else { Ok(()) });
        let _ = CloseHandle(token);
        r
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// Open a key with the backup and restore privileges (administrators have no
/// other access here), or else the normal way. Never creates one. Err: Windows
/// error code.
fn open(parent: HKEY, name: PCWSTR, access: REG_SAM_FLAGS) -> Result<Key, u32> {
    let mut last = 0;
    for options in [Some(REG_OPTION_BACKUP_RESTORE.0), None] {
        let mut h = HKEY::default();
        match unsafe { RegOpenKeyExW(parent, name, options, access, &mut h) } {
            ERROR_SUCCESS => return Ok(Key(h)),
            ERROR_FILE_NOT_FOUND => return Err(ERROR_FILE_NOT_FOUND.0),
            e => last = e.0,
        }
    }
    Err(last)
}

/// Delete the value from the device's entry under every adapter.
fn remove(host: &str) -> Result<Outcome, u32> {
    let keys = open(HKEY_LOCAL_MACHINE, KEYS, KEY_ENUMERATE_SUB_KEYS)?;
    let mut all = Outcome::NoEntry;
    for i in 0.. {
        let mut name = [0u16; 256];
        let mut n = name.len() as u32;
        match unsafe { RegEnumKeyExW(keys.0, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) } {
            ERROR_SUCCESS => {}
            ERROR_NO_MORE_ITEMS => break,
            e => return Ok(all.and(Outcome::Failed(e.0))),
        }
        let entry = HSTRING::from(format!("{}\\{host}", String::from_utf16_lossy(&name[..n as usize])));
        all = all.and(match open(keys.0, PCWSTR(entry.as_ptr()), KEY_SET_VALUE) {
            Err(e) if e == ERROR_FILE_NOT_FOUND.0 => Outcome::NoEntry,
            Err(e) => Outcome::Failed(e),
            Ok(k) => match unsafe { RegDeleteValueW(k.0, VALUE) } {
                ERROR_SUCCESS => Outcome::Removed,
                ERROR_FILE_NOT_FOUND => Outcome::Absent,
                e => Outcome::Failed(e.0),
            },
        });
    }
    Ok(all)
}

// ---------------------------------------------------------------- the normal instance

/// The settings, at the start.
pub fn init(on: bool, dropped: &[String]) {
    ENABLED.store(on, Ordering::SeqCst);
    *DROPPED.lock().unwrap() = dropped.to_vec();
}

/// The switch on the Pairing page. Off restores nothing; on takes effect when
/// a device connects the next time, also for one that failed in this run.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
    TRIED.lock().unwrap().clear();
}

/// A device was paired: Windows has stored the key again.
pub fn paired(id: &str, ev: impl Fn(LinkEvent) + Send + 'static) {
    DROPPED.lock().unwrap().retain(|d| d != id);
    TRIED.lock().unwrap().retain(|d| d != id);
    connected(id, ev);
}

/// A paired device connected: remove its key if that was not done yet, on a
/// thread of its own. Once per device and run.
pub fn connected(id: &str, ev: impl Fn(LinkEvent) + Send + 'static) {
    if !ENABLED.load(Ordering::SeqCst) || DROPPED.lock().unwrap().iter().any(|d| d == id) {
        return;
    }
    {
        let mut tried = TRIED.lock().unwrap();
        if tried.iter().any(|d| d == id) {
            return;
        }
        tried.push(id.to_string());
    }
    let id = id.to_string();
    let r = std::thread::Builder::new().name("hostkey".into()).spawn(move || {
        std::thread::sleep(SETTLE);
        let _one = WORK.lock();
        // The radio restart would cut a pairing with another device.
        while PAIRING.load(Ordering::SeqCst) || crate::pair::busy() {
            std::thread::sleep(Duration::from_secs(1));
        }
        if ENABLED.load(Ordering::SeqCst) {
            work(id, ev);
        }
    });
    if let Err(e) = r {
        log(&format!("host identity key: no thread: {e}"));
    }
}

fn work(id: String, ev: impl Fn(LinkEvent)) {
    let tail = addr_tail(&id);
    let kind = BluetoothLEDevice::FromIdAsync(&HSTRING::from(id.as_str())).and_then(|op| wait_for(op, WINRT_TIME)).and_then(|d| d.BluetoothAddressType());
    match kind {
        Ok(BluetoothAddressType::Public) => {}
        // Windows needs the key to recognize it.
        Ok(BluetoothAddressType::Random) => return log(&format!("host identity key kept for {tail}: it connects from a random address")),
        k => return log(&format!("host identity key kept for {tail}: its address type is not known ({k:?})")),
    }
    let Some(entry) = entry_name(&id) else {
        return log(&format!("host identity key kept for {tail}: no address in its id"));
    };
    log(&format!("host identity key for {tail}: asking for administrator rights"));
    let o = match crate::address::run_as_admin(&format!("{ARG} {entry}"), crate::ui::find_window().unwrap_or_default()) {
        Ok(code) => Outcome::from_exit_code(code),
        Err(e) => Outcome::Failed(e),
    };
    log(&format!(
        "host identity key for {tail}: {}",
        match o {
            Outcome::Removed => "removed".into(),
            Outcome::Absent => "already absent".into(),
            Outcome::NoEntry => "no entry".into(),
            Outcome::Failed(e) if e == ERROR_CANCELLED.0 => format!("failed ({e}: administrator rights declined)"),
            Outcome::Failed(e) => format!("failed ({e})"),
        }
    ));
    if matches!(o, Outcome::Removed | Outcome::Absent) {
        DROPPED.lock().unwrap().push(id.clone());
        ev(LinkEvent::HostKeyDropped(id));
    }
    if o == Outcome::Removed {
        restart_radio();
    }
}

/// Switch Bluetooth off and on, so that Windows forgets the key it holds in
/// memory. NOT PROVEN yet that a radio switch is enough for that; if it is not,
/// the adapter has to be restarted as `address` does, in the instance started
/// as administrator. The link thread publishes the HID service again when it
/// was lost (`recovery`).
fn restart_radio() {
    let access = Radio::RequestAccessAsync().and_then(|op| wait_for(op, WINRT_TIME));
    if access != Ok(RadioAccessStatus::Allowed) {
        return log(&format!("Bluetooth radio not restarted: access {access:?}"));
    }
    let radio = Radio::GetRadiosAsync().and_then(|op| wait_for(op, WINRT_TIME)).ok().and_then(|v| v.into_iter().find(|r| r.Kind() == Ok(RadioKind::Bluetooth)));
    let Some(radio) = radio else {
        return log("Bluetooth radio not restarted: none found");
    };
    if radio.State() != Ok(RadioState::On) {
        return log(&format!("Bluetooth radio not restarted: its state is {:?}", radio.State()));
    }
    let off = switch(&radio, RadioState::Off);
    if off {
        std::thread::sleep(Duration::from_secs(2));
    }
    // On in any case: "off" may still take effect after its time was up.
    for _ in 0..3 {
        if switch(&radio, RadioState::On) {
            return;
        }
    }
    log("Bluetooth radio did not come back on; switch Bluetooth on in Windows");
}

/// Ask for a state and wait for it. True when the radio reached it.
fn switch(radio: &Radio, to: RadioState) -> bool {
    let r = radio.SetStateAsync(to).and_then(|op| wait_for(op, WINRT_TIME));
    let t = Instant::now();
    while radio.State() != Ok(to) && t.elapsed() < WINRT_TIME {
        std::thread::sleep(Duration::from_millis(100));
    }
    let state = radio.State();
    let name = |s: RadioState| match s {
        RadioState::On => "on".to_string(),
        RadioState::Off => "off".to_string(),
        s => format!("state {}", s.0),
    };
    log(&format!("Bluetooth radio {}: {r:?}, now {}", name(to), state.clone().map_or_else(|e| e.to_string(), name)));
    state == Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_address_is_accepted() {
        let p = |a: &[&str]| parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["112233aabbcc"]).as_deref(), Some("112233aabbcc"));
        assert_eq!(p(&["112233AABBCC"]).as_deref(), Some("112233aabbcc"));
        for a in [&[][..], &[""], &["112233aabbc"], &["112233aabbccd"], &["11:22:33:aa:bb:cc"], &["112233aabbcg"], &["..\\112233aabb"], &["112233aabbcc", "x"], &["+12233aabbcc"], &["ａａａａ"]] {
            assert_eq!(p(a), None, "{a:?}");
        }
    }

    #[test]
    fn entry_is_the_device_address_in_the_id() {
        let e = entry_name("BluetoothLE#BluetoothLEaa:bb:cc:dd:ee:ff-01:22:33:AA:bb:cc");
        assert_eq!(e.as_deref(), Some("012233aabbcc"));
        assert_eq!(parse(&[e.unwrap()]).as_deref(), Some("012233aabbcc"));
        for bad in ["", "BluetoothLE#test", "BluetoothLE#x-11:22:33:44:55", "BluetoothLE#x-1:22:33:44:55:66"] {
            assert_eq!(entry_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn outcome_survives_the_exit_code() {
        for (o, code) in [(Outcome::Removed, 0), (Outcome::Absent, 1), (Outcome::NoEntry, 2)] {
            assert_eq!(o.exit_code(), code);
            assert_eq!(Outcome::from_exit_code(code), o);
        }
        for e in [0, 5, 1314] {
            assert!(Outcome::Failed(e).exit_code() >= 3);
            assert_eq!(Outcome::from_exit_code(Outcome::Failed(e).exit_code()), Outcome::Failed(e));
        }
        // wrong arguments, a panic, a crash
        for c in [3, 101, 0xC000_0005] {
            assert_eq!(Outcome::from_exit_code(c), Outcome::Failed(c));
        }
    }

    #[test]
    fn one_removed_key_counts_for_all_adapters() {
        use Outcome::*;
        assert_eq!(NoEntry.and(Absent), Absent);
        assert_eq!(Absent.and(NoEntry), Absent);
        assert_eq!(Absent.and(Failed(5)), Failed(5));
        assert_eq!(Failed(5).and(Removed), Removed);
        assert_eq!(Removed.and(Failed(5)), Removed);
    }
}
