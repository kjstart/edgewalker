//! Is the microphone of a Bluetooth headset in use? Its voice link shares the
//! adapter with the paired devices, and both suffer (TROUBLESHOOTING.md). While
//! it is, nothing is sent to the devices and they are not asked to reconnect
//! (`pause_for_headset`, a setting). Only Windows' audio state is read; nothing
//! is recorded.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, GUID};
use windows::Win32::Devices::DeviceAndDriverInstallation::{SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, SP_DEVINFO_DATA};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_ContainerId, DEVPROPTYPE, DEVPROP_TYPE_GUID};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::{PropVariantToGUID, PROPVARIANT};
use windows::Win32::Media::Audio::{eCapture, AudioSessionStateActive, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};

/// The setting.
pub static ENABLED: AtomicBool = AtomicBool::new(true);
static IN_USE: AtomicBool = AtomicBool::new(false);

const POLL: Duration = Duration::from_millis(500);
/// Free for this long before it counts as free: programs close and reopen the
/// microphone when they change devices or settings.
const FREE_FOR: Duration = Duration::from_secs(3);

/// The devices are to be left alone now.
pub fn holds() -> bool {
    ENABLED.load(Ordering::Relaxed) && IN_USE.load(Ordering::Relaxed)
}

/// `raw` is what Windows shows now; taken at once when busy, after `FREE_FOR`
/// when free.
#[derive(Debug, Default)]
struct Debounce {
    in_use: bool,
    free_since: Option<Instant>,
}

impl Debounce {
    fn saw(&mut self, raw: bool, now: Instant) -> bool {
        if raw {
            self.in_use = true;
            self.free_since = None;
        } else if self.in_use && now.duration_since(*self.free_since.get_or_insert(now)) >= FREE_FOR {
            self.in_use = false;
        }
        self.in_use
    }
}

/// Look every `POLL` on a thread of its own, for the whole run.
pub fn watch() {
    let _ = std::thread::Builder::new().name("edgewalker-headset".into()).spawn(|| {
        // SAFETY: once, on this thread only; it keeps COM for the whole run.
        let enumerator: windows::core::Result<IMMDeviceEnumerator> = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        };
        let enumerator = match enumerator {
            Ok(e) => e,
            Err(x) => return crate::hogp::hlog(&format!("headset microphone: cannot be watched ({x})")),
        };
        let mut state = Debounce::default();
        loop {
            // A look that fails (the audio service restarts) counts as free.
            let raw = bluetooth_mic_active(&enumerator).unwrap_or(false);
            let in_use = state.saw(raw, Instant::now());
            if IN_USE.swap(in_use, Ordering::Relaxed) != in_use {
                crate::hogp::hlog(if in_use { "headset microphone in use" } else { "headset microphone free" });
            }
            std::thread::sleep(POLL);
        }
    });
}

/// Is any program recording from a Bluetooth microphone on this adapter?
fn bluetooth_mic_active(enumerator: &IMMDeviceEnumerator) -> windows::core::Result<bool> {
    // SAFETY: plain COM calls; every object is released on drop.
    unsafe {
        let devices = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let device = devices.Item(i)?;
            if has_active_session(&device).unwrap_or(false) {
                let (name, container) = (enumerator_of(&device), container_of(&device));
                // The device list is read only when some other microphone records.
                if is_bluetooth_mic(&name, container, &[]) || is_bluetooth_mic(&name, container, &bluetooth_containers()) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Parts of the computer itself, not of one device.
const COMPUTER: GUID = GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff);

/// Is this microphone's sound carried by this PC's Bluetooth adapter? Either
/// the Bluetooth hands-free driver shows it (`BTHHFENUM`), or it is part of a
/// device paired with Windows: some sound drivers take the call audio over and
/// show the microphone as their own. A headset on a USB receiver of its own is
/// neither.
fn is_bluetooth_mic(enumerator: &str, container: Option<GUID>, paired: &[GUID]) -> bool {
    if enumerator.eq_ignore_ascii_case("BTHHFENUM") {
        return true;
    }
    // `BTHENUM` here is a phone playing into this PC.
    !enumerator.eq_ignore_ascii_case("BTHENUM") && container.is_some_and(|c| c != COMPUTER && c != GUID::zeroed() && paired.contains(&c))
}

fn property(device: &IMMDevice, key: &PROPERTYKEY) -> Option<PROPVARIANT> {
    // SAFETY: as above; the value is freed on drop.
    unsafe { device.OpenPropertyStore(STGM_READ).and_then(|s| s.GetValue(key)) }.ok()
}

fn enumerator_of(device: &IMMDevice) -> String {
    // PKEY_Device_EnumeratorName
    const KEY: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 24 };
    property(device, &KEY).map(|v| v.to_string()).unwrap_or_default()
}

/// Which physical device the microphone belongs to.
fn container_of(device: &IMMDevice) -> Option<GUID> {
    // PKEY_Device_ContainerId
    const KEY: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c), pid: 2 };
    // SAFETY: fails for a value of another type.
    property(device, &KEY).and_then(|v| unsafe { PropVariantToGUID(&v) }.ok())
}

/// The containers of the Bluetooth devices Windows has device nodes for.
fn bluetooth_containers() -> Vec<GUID> {
    let mut found = Vec::new();
    for enumerator in [w!("BTHENUM"), w!("BTHLE"), w!("BTHLEDevice")] {
        // SAFETY: the list is destroyed below; `info` and `id` outlive the calls
        // that fill them, and their sizes are given.
        unsafe {
            let Ok(list) = SetupDiGetClassDevsW(None, enumerator, None, DIGCF_ALLCLASSES | DIGCF_PRESENT) else { continue };
            let mut info = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            for i in 0.. {
                if SetupDiEnumDeviceInfo(list, i, &mut info).is_err() {
                    break;
                }
                let (mut kind, mut id) = (DEVPROPTYPE(0), [0u8; 16]);
                if SetupDiGetDevicePropertyW(list, &info, &DEVPKEY_Device_ContainerId, &mut kind, Some(&mut id), None, 0).is_ok() && kind == DEVPROP_TYPE_GUID {
                    // As stored: the first three fields little-endian.
                    found.push(GUID { data1: u32::from_le_bytes([id[0], id[1], id[2], id[3]]), data2: u16::from_le_bytes([id[4], id[5]]), data3: u16::from_le_bytes([id[6], id[7]]), data4: [id[8], id[9], id[10], id[11], id[12], id[13], id[14], id[15]] });
                }
            }
            let _ = SetupDiDestroyDeviceInfoList(list);
        }
    }
    found
}

fn has_active_session(device: &IMMDevice) -> windows::core::Result<bool> {
    // SAFETY: as above.
    unsafe {
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        for i in 0..sessions.GetCount()? {
            if sessions.GetSession(i)?.GetState()? == AudioSessionStateActive {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::DEVICE_STATEMASK_ALL;

    #[test]
    fn busy_at_once_free_only_after_a_while() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut d = Debounce::default();
        assert!(!d.saw(false, at(0)));
        assert!(d.saw(true, at(500)));
        assert!(d.saw(false, at(1000)));
        assert!(d.saw(true, at(2000)), "reopened: the wait starts over");
        assert!(d.saw(false, at(2500)));
        assert!(d.saw(false, at(5499)));
        assert!(!d.saw(false, at(5500)));
    }

    #[test]
    fn a_microphone_of_a_paired_bluetooth_device_counts_whatever_drives_it() {
        let (headset, usb) = (GUID::from_u128(1), GUID::from_u128(2));
        let paired = [headset, COMPUTER, GUID::zeroed()];
        // The Bluetooth stack's own hands-free driver: no container needed.
        assert!(is_bluetooth_mic("BTHHFENUM", None, &[]));
        // Call audio handled by the sound chip's driver (offload).
        assert!(is_bluetooth_mic("INTELAUDIO", Some(headset), &paired));
        // A headset on its own USB receiver is not paired with Windows.
        assert!(!is_bluetooth_mic("USB", Some(usb), &paired));
        // Built-in parts share the computer's container; it says nothing.
        assert!(!is_bluetooth_mic("HDAUDIO", Some(COMPUTER), &paired));
        assert!(!is_bluetooth_mic("HDAUDIO", Some(GUID::zeroed()), &paired));
        assert!(!is_bluetooth_mic("HDAUDIO", None, &paired));
        // A phone playing into this PC is not a microphone.
        assert!(!is_bluetooth_mic("BTHENUM", Some(headset), &paired));
    }

    /// Against this machine: `cargo test headset_now -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn headset_now() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let e: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.unwrap();
        let devices = unsafe { e.EnumAudioEndpoints(eCapture, windows::Win32::Media::Audio::DEVICE_STATE(DEVICE_STATEMASK_ALL)) }.unwrap();
        let paired = bluetooth_containers();
        println!("{} Bluetooth device nodes", paired.len());
        for i in 0..unsafe { devices.GetCount() }.unwrap() {
            let d = unsafe { devices.Item(i) }.unwrap();
            let (name, container) = (enumerator_of(&d), container_of(&d));
            println!("microphone {i}: {name}, of a Bluetooth device {}, counts {}, state {:?}", container.is_some_and(|c| paired.contains(&c)), is_bluetooth_mic(&name, container, &paired), unsafe { d.GetState() }.map(|s| s.0));
        }
        println!("in use: {:?}", bluetooth_mic_active(&e));
    }
}
