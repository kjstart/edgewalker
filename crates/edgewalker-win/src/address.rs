//! Fixed Bluetooth address: a device that waits for its password after a
//! restart looks for a paired keyboard only at the address it had when it was
//! paired. Windows advertises from an address that changes; a value of its
//! Bluetooth driver, not documented by Microsoft, makes it use the adapter's
//! own (see ARCHITECTURE.md).
//!
//! Reading the value needs no rights. To change it the app starts itself once
//! more as administrator (`apply`); that instance (`run`) writes the value,
//! restarts the adapter and reports with its exit code.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Devices::Bluetooth::GUID_BTHPORT_DEVICE_INTERFACE;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::{DEVPKEY_Device_InstanceId, DEVPROPTYPE};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, CREATE_NO_WINDOW};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// Command-line argument of the instance started as administrator, followed
/// by `on` or `off`.
pub const ARG: &str = "--fixed-address";

const KEY: PCWSTR = w!("SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters");
const VALUE: PCWSTR = w!("LEPrivacyMode");
const FIXED: u32 = 0;

/// Longest wait for one adapter to restart, and for the whole change.
const RESTART_TIME: Duration = Duration::from_secs(60);
const APPLY_TIME: Duration = Duration::from_secs(180);

static BUSY: AtomicBool = AtomicBool::new(false);
/// The advice to switch it on before the first pairing was shown in this run.
pub static ADVISED: AtomicBool = AtomicBool::new(false);

fn log(s: &str) {
    crate::logfile::write("address", s);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No value: Windows' own choice, an address that changes.
    Default,
    /// The adapter's own address.
    Fixed,
    /// A value this app does not write.
    Other(u32),
}

fn decode(value: Option<u32>) -> State {
    match value {
        None => State::Default,
        Some(FIXED) => State::Fixed,
        Some(v) => State::Other(v),
    }
}

/// Err: Windows error code.
fn read() -> Result<State, u32> {
    let mut v = 0u32;
    let mut n = 4u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, KEY, VALUE, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut n)) };
    match r {
        ERROR_SUCCESS => Ok(decode(Some(v))),
        ERROR_FILE_NOT_FOUND => Ok(decode(None)),
        e => Err(e.0),
    }
}

pub fn is_fixed() -> bool {
    read() == Ok(State::Fixed)
}

pub fn log_state() {
    match read() {
        Ok(State::Default) => log("Bluetooth address: Windows default (changes)"),
        Ok(State::Fixed) => log("Bluetooth address: fixed"),
        Ok(State::Other(v)) => log(&format!("Bluetooth address: LEPrivacyMode is {v}, not set by this app")),
        Err(e) => log(&format!("Bluetooth address: LEPrivacyMode could not be read (code {e})")),
    }
}

/// How a change ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The user did not allow administrator rights.
    Declined,
    /// The value was not written (Windows error code).
    WriteFailed(u32),
    /// The value was written, the adapter did not restart (code of `pnputil`
    /// or Windows).
    RestartFailed(u32),
    /// The value was written, there is no adapter to restart.
    NoAdapter,
    /// The second instance did not start or did not report.
    Unknown(u32),
}

impl Outcome {
    /// Exit code of the second instance: what happened in the high half, the
    /// low half of the error code below it.
    fn exit_code(self) -> u32 {
        match self {
            Outcome::Done => 0,
            Outcome::WriteFailed(e) => 2 << 16 | e & 0xFFFF,
            Outcome::RestartFailed(e) => 3 << 16 | e & 0xFFFF,
            Outcome::NoAdapter => 4 << 16,
            Outcome::Declined | Outcome::Unknown(_) => 1,
        }
    }

    fn from_exit_code(code: u32) -> Outcome {
        match (code >> 16, code & 0xFFFF) {
            (0, 0) => Outcome::Done,
            (2, e) => Outcome::WriteFailed(e),
            (3, e) => Outcome::RestartFailed(e),
            (4, 0) => Outcome::NoAdapter,
            _ => Outcome::Unknown(code),
        }
    }
}

/// What to tell the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// In use now: pair the devices again.
    Changed,
    /// Written, but the adapter still has to be restarted.
    NeedsRestart,
    Declined,
    Failed,
}

/// `written`: the registry now says what was asked for.
fn notice(o: Outcome, written: bool) -> Notice {
    match o {
        Outcome::Declined => Notice::Declined,
        _ if !written => Notice::Failed,
        Outcome::Done => Notice::Changed,
        _ => Notice::NeedsRestart,
    }
}

/// Advise to switch it on now? Only while there is no paired device: later,
/// all of them would have to be paired again.
pub fn advise(paired: usize) -> bool {
    advisable(ADVISED.load(Ordering::SeqCst), busy(), paired, read())
}

fn advisable(advised: bool, busy: bool, paired: usize, state: Result<State, u32>) -> bool {
    !advised && !busy && paired == 0 && state.is_ok_and(|s| s != State::Fixed)
}

/// `on` / `off` after `ARG`.
fn parse(args: &[String]) -> Option<bool> {
    match args {
        [a] if a == "on" => Some(true),
        [a] if a == "off" => Some(false),
        _ => None,
    }
}

// ---------------------------------------------------------------- the instance started as administrator

/// `edgewalker --fixed-address on|off`; returns the exit code. It writes no
/// log: it may run as another user, and two processes must not trim one file.
pub fn run(args: &[String]) -> i32 {
    let Some(on) = parse(args) else {
        eprintln!("usage: edgewalker {ARG} on|off   (as administrator)");
        return 1;
    };
    let o = change(on);
    eprintln!("fixed Bluetooth address {}: {o:?}", if on { "on" } else { "off" });
    o.exit_code() as i32
}

fn change(on: bool) -> Outcome {
    if let Err(e) = write(on) {
        return Outcome::WriteFailed(e);
    }
    match adapters() {
        Err(e) => Outcome::RestartFailed(e),
        Ok(v) if v.is_empty() => Outcome::NoAdapter,
        // All of them, also after one failed.
        Ok(v) => v.iter().filter_map(|id| restart(id).err()).last().map_or(Outcome::Done, Outcome::RestartFailed),
    }
}

/// Off removes the value: that is how Windows comes.
fn write(on: bool) -> Result<(), u32> {
    let r = unsafe {
        if on {
            RegSetKeyValueW(HKEY_LOCAL_MACHINE, KEY, VALUE, REG_DWORD.0, Some(&FIXED as *const u32 as *const _), 4)
        } else {
            RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, KEY, VALUE)
        }
    };
    if r == ERROR_SUCCESS || (!on && r == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(r.0)
    }
}

/// Strings in a list where each ends with a zero and an empty one ends it.
fn split_list(v: &[u16]) -> Vec<String> {
    v.split(|&c| c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

/// Device instance ids of the Bluetooth adapters that are present: the devices
/// that offer the interface of Windows' Bluetooth port driver.
fn adapters() -> Result<Vec<String>, u32> {
    let interfaces = loop {
        let mut n = 0u32;
        let r = unsafe { CM_Get_Device_Interface_List_SizeW(&mut n, &GUID_BTHPORT_DEVICE_INTERFACE, None, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) };
        if r != CR_SUCCESS {
            return Err(r.0);
        }
        let mut v = vec![0u16; n as usize];
        match unsafe { CM_Get_Device_Interface_ListW(&GUID_BTHPORT_DEVICE_INTERFACE, None, &mut v, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } {
            CR_SUCCESS => break split_list(&v),
            // One was plugged in since the size was asked for.
            CR_BUFFER_SMALL => continue,
            r => return Err(r.0),
        }
    };
    let mut ids: Vec<String> = Vec::new();
    for i in interfaces {
        let mut buf = [0u16; MAX_DEVICE_ID_LEN as usize + 1];
        let mut n = std::mem::size_of_val(&buf) as u32;
        let mut kind = DEVPROPTYPE::default();
        let r = unsafe { CM_Get_Device_Interface_PropertyW(&HSTRING::from(i), &DEVPKEY_Device_InstanceId, &mut kind, Some(buf.as_mut_ptr() as *mut u8), &mut n, 0) };
        if r != CR_SUCCESS {
            return Err(r.0);
        }
        if let Some(id) = split_list(&buf).into_iter().next().filter(|id| !ids.contains(id)) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Restart one device with Windows' own `pnputil`. Err: its exit code (3010:
/// Windows must be restarted first) or a Windows error code.
fn restart(id: &str) -> Result<(), u32> {
    use std::os::windows::process::CommandExt;
    let os = |e: std::io::Error| e.raw_os_error().map_or(ERROR_GEN_FAILURE.0, |c| c as u32);
    let mut dir = [0u16; MAX_PATH as usize];
    let n = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
    if n == 0 || n > dir.len() {
        return Err(ERROR_PATH_NOT_FOUND.0);
    }
    let exe = std::path::Path::new(&String::from_utf16_lossy(&dir[..n])).join("pnputil.exe");
    let mut p = std::process::Command::new(exe).args(["/restart-device", id]).creation_flags(CREATE_NO_WINDOW.0).spawn().map_err(os)?;
    let t = Instant::now();
    loop {
        match p.try_wait().map_err(os)? {
            Some(s) if s.success() => return Ok(()),
            Some(s) => return Err(s.code().map_or(ERROR_GEN_FAILURE.0, |c| c as u32)),
            None if t.elapsed() >= RESTART_TIME => {
                let _ = p.kill();
                return Err(ERROR_TIMEOUT.0);
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

// ---------------------------------------------------------------- the normal instance

/// A change is under way.
pub fn busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

/// Change the address on a thread of its own: Windows asks the user for
/// administrator rights first. `done` is called there at the end. `owner`:
/// the window that asks.
pub fn apply(on: bool, owner: Option<HWND>, done: impl FnOnce(Notice) + Send + 'static) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let what = if on { "on" } else { "off" };
    log(&format!("fixed address {what}: asking for administrator rights"));
    let owner = owner.map_or(0, |h| h.0 as isize);
    let r = std::thread::Builder::new().name("address".into()).spawn(move || {
        let o = elevated(what, HWND(owner as *mut _));
        // Anything but "fixed" counts as off.
        let n = notice(o, read().is_ok_and(|s| (s == State::Fixed) == on));
        log(&format!("fixed address {what}: {o:?}"));
        log_state();
        BUSY.store(false, Ordering::SeqCst);
        done(n);
    });
    if let Err(e) = r {
        log(&format!("fixed address {what}: no thread: {e}"));
        BUSY.store(false, Ordering::SeqCst);
    }
}

fn elevated(what: &str, owner: HWND) -> Outcome {
    match run_as_admin(&format!("{ARG} {what}"), owner) {
        Ok(code) => Outcome::from_exit_code(code),
        Err(e) if e == ERROR_CANCELLED.0 => Outcome::Declined,
        Err(e) => Outcome::Unknown(e),
    }
}

/// Start this program as administrator and wait for its exit code. Err: Windows
/// error code, `ERROR_CANCELLED` when the user declined.
pub fn run_as_admin(args: &str, owner: HWND) -> Result<u32, u32> {
    let exe = std::env::current_exe().map_err(|_| ERROR_FILE_NOT_FOUND.0)?;
    let (exe, args) = (HSTRING::from(exe.as_os_str()), HSTRING::from(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: owner,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let r = ShellExecuteExW(&mut info);
        if com {
            CoUninitialize();
        }
        if let Err(e) = r {
            return Err(if e.code() == ERROR_CANCELLED.to_hresult() { ERROR_CANCELLED.0 } else { e.code().0 as u32 });
        }
        let mut code = 0u32;
        let ended = WaitForSingleObject(info.hProcess, APPLY_TIME.as_millis() as u32) == WAIT_OBJECT_0 && GetExitCodeProcess(info.hProcess, &mut code).is_ok();
        let _ = CloseHandle(info.hProcess);
        if ended {
            Ok(code)
        } else {
            Err(ERROR_TIMEOUT.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_decides_the_state() {
        assert_eq!(decode(None), State::Default);
        assert_eq!(decode(Some(0)), State::Fixed);
        for v in [1, 2, 4, u32::MAX] {
            assert_eq!(decode(Some(v)), State::Other(v));
        }
    }

    #[test]
    fn advice_comes_once_and_only_before_the_first_pairing() {
        for s in [State::Default, State::Other(2)] {
            assert!(advisable(false, false, 0, Ok(s)));
        }
        assert!(!advisable(false, false, 0, Ok(State::Fixed)));
        assert!(!advisable(false, false, 0, Err(5)), "not known");
        assert!(!advisable(false, false, 1, Ok(State::Default)));
        assert!(!advisable(true, false, 0, Ok(State::Default)));
        assert!(!advisable(false, true, 0, Ok(State::Default)));
    }

    #[test]
    fn only_on_and_off_are_accepted() {
        let p = |a: &[&str]| parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["on"]), Some(true));
        assert_eq!(p(&["off"]), Some(false));
        for a in [&[][..], &["ON"], &["0"], &[""], &["on", "off"]] {
            assert_eq!(p(a), None, "{a:?}");
        }
    }

    #[test]
    fn outcome_survives_the_exit_code() {
        for o in [Outcome::Done, Outcome::WriteFailed(5), Outcome::RestartFailed(3010), Outcome::RestartFailed(0), Outcome::NoAdapter] {
            assert_eq!(Outcome::from_exit_code(o.exit_code()), o);
        }
        // wrong arguments, a panic, a crash, ended from outside
        for c in [1, 101, 0xC000_0005, 0xFFFF_FFFF] {
            assert_eq!(Outcome::from_exit_code(c), Outcome::Unknown(c));
        }
    }

    #[test]
    fn notice_follows_the_registry() {
        assert_eq!(notice(Outcome::Done, true), Notice::Changed);
        assert_eq!(notice(Outcome::Done, false), Notice::Failed);
        assert_eq!(notice(Outcome::Declined, false), Notice::Declined);
        assert_eq!(notice(Outcome::WriteFailed(5), false), Notice::Failed);
        for o in [Outcome::RestartFailed(3010), Outcome::NoAdapter, Outcome::Unknown(1)] {
            assert_eq!(notice(o, true), Notice::NeedsRestart);
            assert_eq!(notice(o, false), Notice::Failed);
        }
    }

    #[test]
    fn lists_end_at_the_empty_string() {
        let v: Vec<u16> = "a\0bc\0\0x\0".encode_utf16().collect();
        assert_eq!(split_list(&v), ["a", "bc"]);
        assert!(split_list(&[0]).is_empty());
        assert!(split_list(&[]).is_empty());
    }
}
