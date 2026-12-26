//! Classic (BR/EDR) services of paired devices. Windows sets up audio, serial
//! port and similar services for a dual-mode device some time after it pairs
//! over LE; the app uses none of them.

use std::time::{Duration, Instant};

use windows::core::GUID;
use windows::Win32::Devices::Bluetooth::{
    BluetoothEnumerateInstalledServices, BluetoothSetServiceState, BLUETOOTH_ADDRESS, BLUETOOTH_ADDRESS_0, BLUETOOTH_DEVICE_INFO, BLUETOOTH_SERVICE_DISABLE,
};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS, E_INVALIDARG};

/// When to look for services, counted from the pairing.
const ATTEMPTS: [Duration; 4] = [Duration::from_secs(10), Duration::from_secs(30), Duration::from_secs(60), Duration::from_secs(120)];
const MAX_SERVICES: usize = 1024;

fn log(s: &str) {
    crate::logfile::write("classic", s);
}

/// The device's address in a WinRT id: `BluetoothLE#BluetoothLE<adapter>-<device>`.
pub fn address_from_id(id: &str) -> Option<u64> {
    let (_, device) = id.strip_prefix("BluetoothLE#")?.rsplit_once('-')?;
    let mut addr = 0;
    let mut n = 0;
    for part in device.split(':') {
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        addr = addr << 8 | u64::from_str_radix(part, 16).ok()?;
        n += 1;
    }
    (n == 6).then_some(addr)
}

fn device_info(addr: u64) -> BLUETOOTH_DEVICE_INFO {
    BLUETOOTH_DEVICE_INFO {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        Address: BLUETOOTH_ADDRESS { Anonymous: BLUETOOTH_ADDRESS_0 { ullLong: addr } },
        ..Default::default()
    }
}

/// Call `fill` with a larger buffer until the list is complete. Its count is
/// the buffer size going in and the number of valid entries coming out.
fn read_list(mut fill: impl FnMut(&mut [GUID], &mut u32) -> u32) -> Result<Vec<GUID>, u32> {
    let mut size = 32;
    loop {
        let mut v = vec![GUID::zeroed(); size];
        let mut n = size as u32;
        let r = fill(&mut v, &mut n);
        if r == ERROR_MORE_DATA.0 && size < MAX_SERVICES {
            size *= 2;
            continue;
        }
        if r != ERROR_SUCCESS.0 && r != ERROR_MORE_DATA.0 {
            return Err(r);
        }
        v.truncate(n as usize);
        return Ok(v);
    }
}

/// Service discovery, generic access and generic attribute: Windows' own, not
/// offered in its list of a device's services. They stay.
fn kept(g: &GUID) -> bool {
    [0x1000, 0x1800, 0x1801].iter().any(|&short| *g == GUID::from_u128(0x0000_0000_0000_1000_8000_0080_5F9B_34FB | (short as u128) << 96))
}

/// Installed services other than the `kept` ones.
fn installed(info: &BLUETOOTH_DEVICE_INFO) -> Result<Vec<GUID>, u32> {
    let mut v = read_list(|v, n| unsafe { BluetoothEnumerateInstalledServices(None, info, n, Some(v.as_mut_ptr())) })?;
    v.retain(|g| !kept(g));
    Ok(v)
}

struct Outcome {
    found: usize,
    disabled: usize,
    failed: Vec<(GUID, u32)>,
}

/// Switch off every installed classic service of the device. Err: the list
/// could not be read (Windows error code).
fn disable_all(addr: u64) -> Result<Outcome, u32> {
    let info = device_info(addr);
    let services = installed(&info)?;
    let mut o = Outcome { found: services.len(), disabled: 0, failed: Vec::new() };
    for g in services {
        let r = unsafe { BluetoothSetServiceState(None, &info, &g, BLUETOOTH_SERVICE_DISABLE) };
        // E_INVALIDARG: it was already off.
        if r == ERROR_SUCCESS.0 || r == E_INVALIDARG.0 as u32 {
            o.disabled += 1;
        } else {
            o.failed.push((g, r));
        }
    }
    Ok(o)
}

/// Switch off the services of a device that was just paired, on a thread of
/// its own: Windows installs them late, and removing one can take a while.
pub fn disable_after_pairing(id: &str) {
    let Some(addr) = address_from_id(id) else {
        log("classic services of the new device: no address in its id, left alone");
        return;
    };
    let paired = Instant::now();
    let r = std::thread::Builder::new().name("classic".into()).spawn(move || {
        for at in ATTEMPTS {
            std::thread::sleep(at.saturating_sub(paired.elapsed()));
            match disable_all(addr) {
                Ok(o) if o.found == 0 => log("classic services of the new device: none installed"),
                Ok(o) => {
                    log(&format!("classic services of the new device: {} found, {} switched off", o.found, o.disabled));
                    for (g, code) in o.failed {
                        log(&format!("switching off {g:?} FAILED: code {code}"));
                    }
                }
                Err(code) => log(&format!("classic services of the new device: none listed (code {code})")),
            }
        }
    });
    if let Err(e) = r {
        log(&format!("classic services of the new device: no thread: {e}"));
    }
}

/// `--classic-services`: list what is installed for each paired device.
/// Changes nothing.
pub fn list_paired() -> Result<(), String> {
    let (s, _) = crate::config::load()?;
    for (i, id) in s.hosts().iter().enumerate() {
        let n = i + 1;
        match address_from_id(id).map(|a| installed(&device_info(a))) {
            None => log(&format!("device {n}: no address in its id")),
            Some(Err(code)) => log(&format!("device {n}: none listed (code {code})")),
            Some(Ok(v)) => {
                log(&format!("device {n}: {} classic services", v.len()));
                for g in v {
                    log(&format!("  {g:?}"));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_is_the_second_one_in_the_id() {
        assert_eq!(address_from_id("BluetoothLE#BluetoothLEaa:bb:cc:dd:ee:ff-11:22:33:44:55:66"), Some(0x1122_3344_5566));
        for bad in ["", "?", "BluetoothLE#test", "BluetoothLE#BluetoothLEaa:bb:cc:dd:ee:ff", "BluetoothLE#x-11:22:33:44:55", "BluetoothLE#x-11:22:33:44:55:66:77", "BluetoothLE#x-11:22:33:44:55:+6"] {
            assert_eq!(address_from_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn windows_own_services_stay() {
        assert!(kept(&GUID::from_u128(0x00001801_0000_1000_8000_00805F9B34FB)));
        assert!(kept(&GUID::from_u128(0x00001000_0000_1000_8000_00805F9B34FB)));
        assert!(!kept(&GUID::from_u128(0x0000110B_0000_1000_8000_00805F9B34FB)));
    }

    #[test]
    fn list_is_read_again_with_more_room() {
        let mut sizes = Vec::new();
        let got = read_list(|v, n| {
            assert_eq!(*n as usize, v.len());
            sizes.push(v.len());
            *n = v.len().min(40) as u32;
            if v.len() < 40 { ERROR_MORE_DATA.0 } else { ERROR_SUCCESS.0 }
        });
        assert_eq!(got.unwrap().len(), 40);
        assert_eq!(sizes, [32, 64]);
        assert_eq!(read_list(|_, n| { *n = 0; 0 }), Ok(vec![]));
        assert_eq!(read_list(|_, _| 1168), Err(1168));
    }
}
