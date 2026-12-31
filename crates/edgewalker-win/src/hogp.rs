//! Standard Bluetooth LE HID peripheral (HID over GATT, service 0x1812):
//! the device pairs with this PC as a keyboard + mouse in its Bluetooth settings and
//! needs no software.
//!
//! The device screen is modelled locally with the core `Receiver` state
//! machine, so the controller knows the device pointer position and detects
//! the return edge itself; `HidState` turns the model's output into HID reports.
//!
//! Security: GATT values require an encrypted (OS-bonded) link. Only in
//! `--pair` mode is the PC discoverable; the first host that subscribes then
//! is remembered, and afterwards reports go only to that host.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edgewalker_core::config::OfflineAdvertising;
use edgewalker_core::hid::{self, HidState, PointerMode, Report};
use edgewalker_core::layout::{Layout, PC};
use edgewalker_core::protocol::Msg;
use edgewalker_core::receiver::{Bounds, Receiver, ReceiverConfig};
use windows::core::{Ref, GUID, HSTRING};
use windows::Devices::Bluetooth::GenericAttributeProfile::*;
use windows::Devices::Bluetooth::*;
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows_future::{AsyncStatus, IAsyncOperation};

use crate::advertise::{self, Ask, dropped, needed, AfterQuiet, Reconnect, IN_USE_TIME, Situation, QUIET_AFTER, RECONNECT_TIME, WATCH};
use crate::delivery::Delivery;
use crate::steady::{Change, Steady};
use crate::link::{from_buffer, to_buffer, LinkEvent, LinkHandle, LinkInfo, HostState};
use crate::recovery::{service_lost, Adapter, Backoff, Observed};

/// Log to the app log file (no key contents, only counts and timings).
pub fn hlog(s: &str) {
    crate::logfile::write("hid", s);
}

/// Pairing window: while set, the first host that subscribes is remembered.
pub static PAIRING: AtomicBool = AtomicBool::new(false);
/// Pairing switches itself off after this long without a new device.
const PAIRING_TIME: Duration = Duration::from_secs(120);
static PAIRING_SINCE: Mutex<Option<Instant>> = Mutex::new(None);

/// Seconds until pairing switches itself off.
pub fn pairing_left() -> u64 {
    let since = PAIRING_SINCE.lock().ok().and_then(|g| *g);
    PAIRING_TIME.saturating_sub(since.map_or(Duration::ZERO, |t| t.elapsed())).as_secs()
}
/// Set by the tray to drop the paired device now (the link thread clears it).
pub static FORGET: AtomicBool = AtomicBool::new(false);
/// Requests from the UI about paired devices.
#[derive(Debug, Clone)]
pub enum HostCmd {
    /// Stop sending to this device and forget it.
    Forget(String),
}

/// The screen arrangement the router uses: `Msg::Enter { screen }` names a
/// screen in it, and it says where the pointer may leave each device.
pub static LAYOUT: Mutex<Option<Layout>> = Mutex::new(None);

pub fn set_layout(l: Layout) {
    if let Ok(mut g) = LAYOUT.lock() {
        *g = Some(l);
    }
}

/// Where the pointer may leave screen `i`: edges shared with this PC or
/// with a connected device.
fn exits_for(l: &Layout, i: usize, online: &[String]) -> Vec<(edgewalker_core::protocol::Edge, f64, f64)> {
    l.exits(i, |j| j == PC || l.screens[j].id.as_ref().is_some_and(|id| online.contains(id)))
}
pub static HOST_CMDS: Mutex<Vec<HostCmd>> = Mutex::new(Vec::new());

pub fn host_cmd(c: HostCmd) {
    if let Ok(mut q) = HOST_CMDS.lock() {
        q.push(c);
    }
}

/// Devices that read or wrote something since the link thread last looked.
static ANSWERED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A request came in: name the device, and note that its link works. After an
/// adapter time-out this is what tells a live link from a dead one; completed
/// notifications do not (they are only queued).
fn heard(s: windows::core::Result<GattSession>) -> String {
    let id = who(s);
    if let Ok(mut q) = ANSWERED.lock() {
        if !q.contains(&id) {
            q.push(id.clone());
        }
    }
    id
}

fn who(s: windows::core::Result<GattSession>) -> String {
    s.and_then(|s| s.DeviceId()).and_then(|d| d.Id()).map(|i| i.to_string()).unwrap_or_else(|_| "?".into())
}

fn uuid16(v: u16) -> GUID {
    GUID::from_u128(0x0000_0000_0000_1000_8000_0080_5F9B_34FB | ((v as u128) << 96))
}
const HID_SERVICE: u16 = 0x1812;
const HID_INFORMATION: u16 = 0x2A4A;
const REPORT_MAP: u16 = 0x2A4B;
const HID_CONTROL_POINT: u16 = 0x2A4C;
const REPORT: u16 = 0x2A4D;
const PROTOCOL_MODE: u16 = 0x2A4E;
const REPORT_REFERENCE: u16 = 0x2908;
const BATTERY_SERVICE: u16 = 0x180F;
const BATTERY_LEVEL: u16 = 0x2A19;

pub struct HogpParams {
    pub screen_width: u32,
    pub screen_height: u32,
    pub pointer_scale: f64,
    pub pointer_mode: PointerMode,
    /// Pointer report period; must stay below what the device consumes.
    pub report_interval_ms: f64,
    pub invert_wheel: bool,
    /// Device ids (WinRT) of the paired devices, in pairing order. Several devices
    /// may stay connected at once; reports go to one of them (the active one).
    pub hosts: Vec<String>,
    /// Accept the next new host that subscribes.
    pub pairing: bool,
    pub require_encryption: bool,
    /// false: advertise neither connectable nor discoverable while every paired device is connected.
    pub advertise_when_connected: bool,
}

type Ev = Arc<dyn Fn(LinkEvent) + Send + Sync>;

struct Chars {
    keyboard: GattLocalCharacteristic,
    /// Absent in relative mode.
    mouse_abs: Option<GattLocalCharacteristic>,
    /// Absent in `AbsoluteOnly` mode (single-mouse report map).
    mouse_rel: Option<GattLocalCharacteristic>,
    /// Media keys. A device paired before 0.29 may not subscribe to it.
    consumer: GattLocalCharacteristic,
    /// Battery level the device confirms (see `delivery`). None: no battery service.
    check: Option<GattLocalCharacteristic>,
}

fn e(step: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |x| format!("{step}: {x}")
}

/// How long one Windows call may take while the service is published, and
/// while a device may be waiting for the thread.
const WINRT_WAIT: Duration = Duration::from_secs(10);
const WINRT_WAIT_SERVING: Duration = Duration::from_secs(3);

/// Wait for a WinRT operation, but not forever: with a hung adapter it may
/// never complete.
pub fn wait_for<T: windows::core::RuntimeType + 'static>(op: IAsyncOperation<T>, limit: Duration) -> windows::core::Result<T> {
    let t0 = Instant::now();
    while op.Status()? == AsyncStatus::Started {
        if t0.elapsed() >= limit {
            return Err(windows::core::Error::new(ERROR_TIMEOUT.to_hresult(), "no answer from Windows"));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    op.GetResults()
}

fn wait<T: windows::core::RuntimeType + 'static>(op: IAsyncOperation<T>) -> windows::core::Result<T> {
    wait_for(op, WINRT_WAIT)
}

fn chr_params(props: GattCharacteristicProperties, prot: GattProtectionLevel) -> windows::core::Result<GattLocalCharacteristicParameters> {
    let p = GattLocalCharacteristicParameters::new()?;
    p.SetCharacteristicProperties(props)?;
    p.SetReadProtectionLevel(prot)?;
    p.SetWriteProtectionLevel(prot)?;
    Ok(p)
}

fn create_chr(svc: &GattLocalService, uuid: u16, p: &GattLocalCharacteristicParameters, name: &str) -> Result<GattLocalCharacteristic, String> {
    let r = svc.CreateCharacteristicAsync(uuid16(uuid), p).and_then(wait).map_err(e("CreateCharacteristic"))?;
    let err = r.Error().map_err(e("Error"))?;
    if err != BluetoothError::Success {
        return Err(format!("{name}: {err:?}"));
    }
    r.Characteristic().map_err(e("Characteristic"))
}

fn static_read(svc: &GattLocalService, uuid: u16, value: &[u8], prot: GattProtectionLevel, name: &str) -> Result<GattLocalCharacteristic, String> {
    let p = chr_params(GattCharacteristicProperties::Read, prot).map_err(e("params"))?;
    p.SetStaticValue(&to_buffer(value).map_err(e("buffer"))?).map_err(e("StaticValue"))?;
    create_chr(svc, uuid, &p, name)
}

fn add_report_reference(c: &GattLocalCharacteristic, id: u8, kind: u8, prot: GattProtectionLevel) -> Result<(), String> {
    let p = GattLocalDescriptorParameters::new().map_err(e("descriptor params"))?;
    p.SetReadProtectionLevel(prot).map_err(e("descriptor prot"))?;
    p.SetStaticValue(&to_buffer(&[id, kind]).map_err(e("buffer"))?).map_err(e("descriptor value"))?;
    let r = c.CreateDescriptorAsync(uuid16(REPORT_REFERENCE), &p).and_then(wait).map_err(e("CreateDescriptor"))?;
    match r.Error().map_err(e("Error"))? {
        BluetoothError::Success => Ok(()),
        x => Err(format!("report reference {id}: {x:?}")),
    }
}

/// Input report characteristic; readable value tracks the last report.
fn input_report(svc: &GattLocalService, id: u8, len: usize, prot: GattProtectionLevel, dirty: Arc<AtomicBool>) -> Result<(GattLocalCharacteristic, Arc<Mutex<Vec<u8>>>), String> {
    let p = chr_params(GattCharacteristicProperties::Read | GattCharacteristicProperties::Notify, prot).map_err(e("params"))?;
    let c = create_chr(svc, REPORT, &p, "input report")?;
    let last = Arc::new(Mutex::new(vec![0u8; len]));
    let l2 = last.clone();
    c.ReadRequested(&TypedEventHandler::new(move |_c: Ref<GattLocalCharacteristic>, a: Ref<GattReadRequestedEventArgs>| {
        if let Some(a) = a.as_ref() {
            hlog(&format!("read input report {id} by {}", heard(a.Session())));
            let d = a.GetDeferral()?;
            let req = a.GetRequestAsync()?.join()?;
            let v = l2.lock().unwrap().clone();
            req.RespondWithValue(&to_buffer(&v)?)?;
            d.Complete()?;
        }
        Ok(())
    }))
    .map_err(e("ReadRequested"))?;
    c.SubscribedClientsChanged(&TypedEventHandler::new(move |c: Ref<GattLocalCharacteristic>, _| {
        let n = c.as_ref().and_then(|c| c.SubscribedClients().ok()).map(|v| v.Size().unwrap_or(0)).unwrap_or(0);
        hlog(&format!("input report {id}: {n} subscriber(s)"));
        dirty.store(true, Ordering::SeqCst);
        Ok(())
    }))
    .map_err(e("SubscribedClientsChanged"))?;
    add_report_reference(&c, id, 1, prot)?;
    Ok((c, last))
}

/// A write-only (or read+write) characteristic whose writes are accepted
/// and ignored (control point, protocol mode, LED output report).
fn sink(svc: &GattLocalService, uuid: u16, props: GattCharacteristicProperties, prot: GattProtectionLevel, read_value: Option<Vec<u8>>, name: &str) -> Result<GattLocalCharacteristic, String> {
    let p = chr_params(props, prot).map_err(e("params"))?;
    let c = create_chr(svc, uuid, &p, name)?;
    let wname = name.to_string();
    let rname = name.to_string();
    c.WriteRequested(&TypedEventHandler::new(move |_c: Ref<GattLocalCharacteristic>, a: Ref<GattWriteRequestedEventArgs>| {
        if let Some(a) = a.as_ref() {
            hlog(&format!("write {wname} by {}", heard(a.Session())));
            let d = a.GetDeferral()?;
            let req = a.GetRequestAsync()?.join()?;
            let _ = from_buffer(&req.Value()?);
            if req.Option()? == GattWriteOption::WriteWithResponse {
                req.Respond()?;
            }
            d.Complete()?;
        }
        Ok(())
    }))
    .map_err(e("WriteRequested"))?;
    if let Some(v) = read_value {
        c.ReadRequested(&TypedEventHandler::new(move |_c: Ref<GattLocalCharacteristic>, a: Ref<GattReadRequestedEventArgs>| {
            if let Some(a) = a.as_ref() {
                hlog(&format!("read {rname} by {}", heard(a.Session())));
                let d = a.GetDeferral()?;
                let req = a.GetRequestAsync()?.join()?;
                req.RespondWithValue(&to_buffer(&v)?)?;
                d.Complete()?;
            }
            Ok(())
        }))
        .map_err(e("ReadRequested"))?;
    }
    Ok(c)
}

/// A service provider that stops advertising when dropped.
struct Provider(GattServiceProvider);

impl Drop for Provider {
    fn drop(&mut self) {
        let _ = self.0.StopAdvertising();
    }
}

struct Published {
    hid: Provider,
    /// What `hid` is advertised with: normally, and while quiet.
    params: GattServiceProviderAdvertisingParameters,
    quiet_params: GattServiceProviderAdvertisingParameters,
    _battery: Option<Provider>,
    chars: Chars,
    last: [Arc<Mutex<Vec<u8>>>; 4],
    /// Device id of the adapter it was published on.
    adapter: Option<String>,
}

fn advertised(p: &GattServiceProvider) -> bool {
    matches!(p.AdvertisementStatus(), Ok(GattServiceProviderAdvertisementStatus::Started | GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData))
}

/// Why the service could not be published.
enum PublishError {
    NoAdapter,
    Failed(String),
}

impl From<String> for PublishError {
    fn from(s: String) -> Self {
        PublishError::Failed(s)
    }
}

impl std::fmt::Display for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PublishError::NoAdapter => f.write_str("no Bluetooth adapter"),
            PublishError::Failed(s) => f.write_str(s),
        }
    }
}

/// Windows reports "no adapter" as success without an object, which the
/// bindings turn into an error with a success code.
fn is_none(x: &windows::core::Error) -> bool {
    x.code().is_ok()
}

/// The last advertising state logged: repeated attempts to publish must not
/// log the same state again.
static ADVERTISING_LOGGED: Mutex<Option<(GattServiceProviderAdvertisementStatus, BluetoothError)>> = Mutex::new(None);

fn publish(p: &HogpParams, dirty: Arc<AtomicBool>, log: &dyn Fn(String)) -> Result<Published, PublishError> {
    let adapter = match BluetoothAdapter::GetDefaultAsync().and_then(wait) {
        Ok(a) => a,
        Err(x) if is_none(&x) => return Err(PublishError::NoAdapter),
        Err(x) => return Err(e("adapter")(x).into()),
    };
    if !adapter.IsPeripheralRoleSupported().unwrap_or(false) {
        return Err(PublishError::Failed("this Bluetooth adapter does not support the LE peripheral role".into()));
    }
    let prot = if p.require_encryption { GattProtectionLevel::EncryptionRequired } else { GattProtectionLevel::Plain };
    let r = GattServiceProvider::CreateAsync(uuid16(HID_SERVICE)).and_then(wait).map_err(e("HID service"))?;
    let err = r.Error().map_err(e("Error"))?;
    if err != BluetoothError::Success {
        return Err(format!("creating HID service 0x1812 failed: {err:?}").into());
    }
    let provider = r.ServiceProvider().map_err(e("provider"))?;
    let svc = provider.Service().map_err(e("service"))?;
    static_read(&svc, HID_INFORMATION, &hid::HID_INFORMATION, prot, "HID information")?;
    static_read(&svc, REPORT_MAP, &hid::report_map(p.pointer_mode), prot, "report map")?;
    sink(&svc, HID_CONTROL_POINT, GattCharacteristicProperties::WriteWithoutResponse, prot, None, "control point")?;
    sink(&svc, PROTOCOL_MODE, GattCharacteristicProperties::Read | GattCharacteristicProperties::WriteWithoutResponse, prot, Some(vec![1]), "protocol mode")?;
    let (keyboard, lk) = input_report(&svc, hid::KEYBOARD_REPORT_ID, 8, prot, dirty.clone())?;
    let led = sink(
        &svc,
        REPORT,
        GattCharacteristicProperties::Read | GattCharacteristicProperties::Write | GattCharacteristicProperties::WriteWithoutResponse,
        prot,
        Some(vec![0]),
        "LED output report",
    )?;
    add_report_reference(&led, hid::KEYBOARD_REPORT_ID, 2, prot)?;
    let (mouse_abs, la) = if p.pointer_mode == PointerMode::Relative {
        (None, Arc::new(Mutex::new(vec![0u8; 7])))
    } else {
        let (c, l) = input_report(&svc, hid::MOUSE_ABS_REPORT_ID, 7, prot, dirty.clone())?;
        (Some(c), l)
    };
    let (mouse_rel, lr) = if p.pointer_mode == PointerMode::AbsoluteOnly {
        (None, Arc::new(Mutex::new(vec![0u8; 7])))
    } else {
        let (c, l) = input_report(&svc, hid::MOUSE_REL_REPORT_ID, 7, prot, dirty.clone())?;
        (Some(c), l)
    };
    // Last, so the others keep their place for devices paired before.
    let (consumer, lc) = input_report(&svc, hid::CONSUMER_REPORT_ID, 2, prot, dirty.clone())?;
    log(format!("report map: {:?} layout, {} bytes", p.pointer_mode, hid::report_map(p.pointer_mode).len()));

    // Battery service: some hosts expect it next to HID.
    let battery = (|| -> Result<(Provider, Option<GattLocalCharacteristic>), String> {
        let r = GattServiceProvider::CreateAsync(uuid16(BATTERY_SERVICE)).and_then(wait).map_err(e("battery"))?;
        let provider = Provider(r.ServiceProvider().map_err(e("battery provider"))?);
        let bp = &provider.0;
        let bsvc = bp.Service().map_err(e("battery svc"))?;
        // Published even while `CONFIRM` is off, so that it can be switched at any
        // time. Indicate alone: offered both, a device picks notifications,
        // which it does not confirm.
        let cp = chr_params(GattCharacteristicProperties::Read | GattCharacteristicProperties::Indicate, GattProtectionLevel::Plain).map_err(e("params"))?;
        cp.SetStaticValue(&to_buffer(&[100]).map_err(e("buffer"))?).map_err(e("StaticValue"))?;
        let check = create_chr(&bsvc, BATTERY_LEVEL, &cp, "battery level")?;
        check
            .SubscribedClientsChanged(&TypedEventHandler::new(move |c: Ref<GattLocalCharacteristic>, _| {
                hlog(&format!("battery level: {} subscriber(s)", c.as_ref().and_then(|c| c.SubscribedClients().ok()).map_or(0, |v| v.Size().unwrap_or(0))));
                dirty.store(true, Ordering::SeqCst);
                Ok(())
            }))
            .map_err(e("SubscribedClientsChanged"))?;
        // Publish only: the HID provider's advertisement already makes the PC
        // connectable, and a second connectable advertising set is one more
        // thing for the controller to schedule next to several links. Fall
        // back to the old parameters if Windows rejects these.
        let quiet = GattServiceProviderAdvertisingParameters::new().map_err(e("adv"))?;
        quiet.SetIsConnectable(false).map_err(e("adv"))?;
        quiet.SetIsDiscoverable(false).map_err(e("adv"))?;
        if let Err(x) = bp.StartAdvertisingWithParameters(&quiet) {
            log(format!("battery service: publish without advertising failed ({x}); advertising it connectable"));
            let ap = GattServiceProviderAdvertisingParameters::new().map_err(e("adv"))?;
            ap.SetIsConnectable(true).map_err(e("adv"))?;
            ap.SetIsDiscoverable(false).map_err(e("adv"))?;
            bp.StartAdvertisingWithParameters(&ap).map_err(e("battery adv"))?;
        }
        log(format!("battery service published: {:?}", bp.AdvertisementStatus().ok()));
        Ok((provider, Some(check)))
    })();
    if let Err(x) = &battery {
        log(format!("battery service unavailable ({x}); continuing"));
    }

    let ap = GattServiceProviderAdvertisingParameters::new().map_err(e("adv"))?;
    ap.SetIsConnectable(true).map_err(e("adv"))?;
    // Always discoverable: with IsDiscoverable=false the WinRT advertisement
    // can stay in Created and the bonded device cannot reconnect (measured
    // windows-ble-hid notes the same). Other hosts may see the
    // PC, but only the paired `hid_host` ever receives reports.
    ap.SetIsDiscoverable(true).map_err(e("adv"))?;
    let quiet_params = GattServiceProviderAdvertisingParameters::new().map_err(e("adv"))?;
    quiet_params.SetIsConnectable(false).map_err(e("adv"))?;
    quiet_params.SetIsDiscoverable(false).map_err(e("adv"))?;
    provider
        .AdvertisementStatusChanged(&TypedEventHandler::new(|_p: Ref<GattServiceProvider>, a: Ref<GattServiceProviderAdvertisementStatusChangedEventArgs>| {
            if let Some(a) = a.as_ref() {
                let now = (a.Status()?, a.Error()?);
                if ADVERTISING_LOGGED.lock().is_ok_and(|mut g| g.replace(now) != Some(now)) {
                    hlog(&format!("advertising -> {:?} (error {:?})", now.0, now.1));
                }
            }
            Ok(())
        }))
        .map_err(e("AdvertisementStatusChanged"))?;
    provider.StartAdvertisingWithParameters(&ap).map_err(e("StartAdvertising"))?;
    let provider = Provider(provider);
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if provider.0.AdvertisementStatus().map_err(e("status"))? == GattServiceProviderAdvertisementStatus::Started {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    log(format!(
        "HID service advertising: {:?} (pairing mode={})",
        provider.0.AdvertisementStatus().map_err(e("status"))?,
        p.pairing || p.hosts.is_empty()
    ));
    let (battery, check) = battery.map_or((None, None), |(b, c)| (Some(b), c));
    Ok(Published {
        hid: provider,
        params: ap,
        quiet_params,
        _battery: battery,
        chars: Chars { keyboard, mouse_abs, mouse_rel, consumer, check },
        last: [lk, la, lr, lc],
        adapter: adapter.DeviceId().ok().map(|i| i.to_string()),
    })
}

/// Allowed subscriber for reports, if connected.
///
/// Windows can list one device more than once: the subscription of a link that
/// has gone stays in the list next to the one of the new link. A report sent
/// to the old one completes without error and reaches nobody, so take the
/// subscription whose session is active, and the newest of those.
fn host_client(c: &GattLocalCharacteristic, host: &Option<String>) -> Option<(GattSubscribedClient, String)> {
    let clients = c.SubscribedClients().ok()?;
    let mut best: Option<(GattSubscribedClient, String, bool)> = None;
    for cl in clients {
        let Ok(session) = cl.Session() else { continue };
        let Some(id) = session.DeviceId().and_then(|d| d.Id()).ok().map(|i| i.to_string()) else { continue };
        if host.as_ref().is_some_and(|h| *h != id) {
            continue;
        }
        if host.is_none() && best.as_ref().is_some_and(|(_, b, _)| *b != id) {
            continue;
        }
        let active = session.SessionStatus().ok() == Some(GattSessionStatus::Active);
        if active || !best.as_ref().is_some_and(|(_, _, a)| *a) {
            best = Some((cl, id, active));
        }
    }
    best.map(|(cl, id, _)| (cl, id))
}

/// One line per subscription of a characteristic: device and session state.
fn describe_clients(c: &GattLocalCharacteristic) -> String {
    let Ok(clients) = c.SubscribedClients() else { return "unavailable".into() };
    let v: Vec<String> = clients
        .into_iter()
        .map(|cl| match cl.Session() {
            Ok(s) => {
                let id = s.DeviceId().and_then(|d| d.Id()).map(|i| i.to_string()).unwrap_or_default();
                let tail = id.rsplit('-').next().unwrap_or("?").to_string();
                let st = match s.SessionStatus() {
                    Ok(GattSessionStatus::Active) => "active",
                    Ok(_) => "closed",
                    Err(_) => "unknown",
                };
                format!("{tail} {st} mtu {}", cl.MaxNotificationSize().unwrap_or(0))
            }
            Err(_) => "no session".into(),
        })
        .collect();
    format!("[{}]", v.join(", "))
}


/// Remove Windows' own Bluetooth pairing with a forgotten device (Bluetooth LE
/// and classic, same address), so the device can pair afresh after it forgets
/// this PC too. Runs on its own thread: unpairing can take a second or two.
fn unpair_windows(id: String) {
    std::thread::spawn(move || {
        let le = BluetoothLEDevice::FromIdAsync(&HSTRING::from(id.as_str())).ok().and_then(|op| op.join().ok());
        let Some(le) = le else {
            hlog(&format!("unpair {id}: device not found"));
            return;
        };
        let addr = le.BluetoothAddress().ok();
        let r = le.DeviceInformation().and_then(|d| d.Pairing()).and_then(|p| if p.IsPaired()? { p.UnpairAsync()?.join().and_then(|r| r.Status()).map(|s| format!("{s:?}")) } else { Ok("not paired".into()) });
        hlog(&format!("Windows pairing (LE) removed: {r:?}"));
        if let Some(a) = addr {
            let c = BluetoothDevice::FromBluetoothAddressAsync(a).ok().and_then(|op| op.join().ok());
            if let Some(c) = c {
                let r = c.DeviceInformation().and_then(|d| d.Pairing()).and_then(|p| if p.IsPaired()? { p.UnpairAsync()?.join().and_then(|r| r.Status()).map(|s| format!("{s:?}")) } else { Ok("not paired".into()) });
                hlog(&format!("Windows pairing (classic) removed: {r:?}"));
            }
        }
    });
}

/// Remove Windows' classic Bluetooth pairing with a device paired over
/// Bluetooth LE, and keep the LE one. With the fixed address a LE pairing
/// also yields a classic key on both sides, which this app has no use for.
/// Once per device and run (again after a
/// new pairing); only reads Windows' device list unless a classic pairing
/// exists. `wait` lets a fresh pairing finish storing its keys first.
fn drop_classic_pairing(id: &str, wait: Duration, again: bool) {
    static DONE: Mutex<Vec<String>> = Mutex::new(Vec::new());
    {
        let mut done = DONE.lock().unwrap();
        if done.iter().any(|d| d == id) {
            if !again {
                return;
            }
        } else {
            done.push(id.to_string());
        }
    }
    let id = id.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        let le = BluetoothLEDevice::FromIdAsync(&HSTRING::from(id.as_str())).ok().and_then(|op| op.join().ok());
        let Some(a) = le.and_then(|d| d.BluetoothAddress().ok()) else { return };
        let Some(c) = BluetoothDevice::FromBluetoothAddressAsync(a).ok().and_then(|op| op.join().ok()) else { return };
        let Ok(p) = c.DeviceInformation().and_then(|d| d.Pairing()) else { return };
        if p.IsPaired().unwrap_or(false) {
            let r = p.UnpairAsync().and_then(|op| op.join()).and_then(|r| r.Status()).map(|s| format!("{s:?}"));
            hlog(&format!("classic Bluetooth pairing with {} removed (the Bluetooth LE one stays): {r:?}", addr_tail(&id)));
        }
    });
}

/// Device objects of paired (and candidate) devices, held for the life of the
/// link thread: dropping the last reference to a BluetoothLEDevice can make
/// Windows close that link, so they are fetched once and kept. A status
/// change marks the connection state dirty.
struct LinkWatch {
    devs: std::collections::HashMap<String, BluetoothLEDevice>,
    /// Lookups that failed, and when: retried after `RETRY`, not cached forever.
    failed: std::collections::HashMap<String, Instant>,
    /// Set by any device's ConnectionParametersChanged (read on the HID thread).
    params_changed: Arc<AtomicBool>,
}

impl LinkWatch {
    const RETRY: Duration = Duration::from_secs(5);

    fn dev(&mut self, id: &str, dirty: &Arc<AtomicBool>) -> Option<BluetoothLEDevice> {
        if let Some(d) = self.devs.get(id) {
            return Some(d.clone());
        }
        if self.failed.get(id).is_some_and(|t| t.elapsed() < Self::RETRY) {
            return None;
        }
        let d = BluetoothLEDevice::FromIdAsync(&HSTRING::from(id)).and_then(|op| wait_for(op, WINRT_WAIT_SERVING)).ok();
        match &d {
            Some(d) => {
                let flag = dirty.clone();
                let _ = d.ConnectionStatusChanged(&TypedEventHandler::new(move |_, _| {
                    flag.store(true, Ordering::SeqCst);
                    Ok(())
                }));
                let pflag = self.params_changed.clone();
                let _ = d.ConnectionParametersChanged(&TypedEventHandler::new(move |_, _| {
                    pflag.store(true, Ordering::SeqCst);
                    Ok(())
                }));
                self.failed.remove(id);
                self.devs.insert(id.to_string(), d.clone());
            }
            None => {
                if self.failed.insert(id.to_string(), Instant::now()).is_none() {
                    hlog(&format!("device lookup failed for {}; retrying every {} s", addr_tail(id), Self::RETRY.as_secs()));
                }
            }
        }
        d
    }

    /// True when the device has a live Bluetooth link. Windows keeps a bonded
    /// device listed as subscribed after it disconnects or forgets this PC, so
    /// a subscription alone does not mean it is there. Without a device
    /// object, fall back to whether its GATT session is active.
    fn live(&mut self, id: &str, dirty: &Arc<AtomicBool>, c: &Chars) -> bool {
        match self.dev(id, dirty) {
            Some(d) => d.ConnectionStatus().ok() != Some(BluetoothConnectionStatus::Disconnected),
            None => session_active(&c.keyboard, id),
        }
    }

    fn forget(&mut self, id: &str) {
        self.devs.remove(id);
        self.failed.remove(id);
    }
}

/// The watchdog judges the pointer reports of this long (see `keep_paused`).
const STALL_PAUSE: Duration = Duration::from_secs(3);
/// Slow completions needed in that time, and the least time between the first
/// and the last of them.
const SLOW_MIN_COUNT: usize = 3;
const SLOW_MIN_SPAN: Duration = Duration::from_secs(1);
/// Fast probes in a row that end a pause.
const RESUME_AFTER: usize = 1;

/// The pointer watchdog's decision: should pointer motion be paused from now
/// on? `outstanding`: age of the oldest pointer report not completed yet;
/// `recent`: completed pointer reports, oldest first, as (age, was slow),
/// since the last pause or resume.
///
/// Only sustained slowness pauses: motion can be sparse, and then a single
/// slow report says nothing (one 82 ms completion cost 12 s
/// of pointer motion on a healthy link).
fn keep_paused(paused: bool, outstanding: Option<Duration>, recent: &[(Duration, bool)]) -> bool {
    if outstanding.is_some_and(|t| t >= STALL_PAUSE) {
        return true;
    }
    let recent = &recent[recent.iter().take_while(|o| o.0 > STALL_PAUSE).count()..];
    if paused {
        return recent.iter().rev().take_while(|o| !o.1).count() < RESUME_AFTER;
    }
    let slow: Vec<Duration> = recent.iter().filter(|o| o.1).map(|o| o.0).collect();
    recent.last().is_some_and(|o| o.1)
        && slow.len() >= SLOW_MIN_COUNT
        && slow.len() * 2 >= recent.len()
        && slow[0].saturating_sub(slow[slow.len() - 1]) >= SLOW_MIN_SPAN
}

/// Motion paused this long without recovery: the link counts as stuck.
const STUCK_AFTER: Duration = Duration::from_secs(8);
/// ... if it was seen slow this recently. While the pointer is elsewhere
/// nothing is sent, so a pause alone says nothing about the link now.
const STUCK_EVIDENCE: Duration = Duration::from_secs(2);

fn link_stuck(paused_for: Duration, since_slow: Duration) -> bool {
    paused_for >= STUCK_AFTER && since_slow < STUCK_EVIDENCE
}

/// No delivery check goes out on a link younger than this. A check is an
/// indication, and Windows connects to the device by itself when the link
/// drops while one is unanswered. That attempt runs into the device's own
/// reconnection and leaves the adapter unable to send on the new link
/// (measured: a Mac leaving its disk-unlock screen for the desktop drops the
/// link it made there, seconds to a minute old, and makes a new one).
const CHECK_AFTER: Duration = Duration::from_secs(60);

/// Longest wait for the device to set up a link it has just made.
const SETTLE_MAX: Duration = Duration::from_secs(5);

/// True while a link still has the parameters of a connection that was just
/// made (peripheral latency 0, supervision timeout at most 1 s) and macOS has
/// not yet set its keyboard-and-mouse values (0.55-1.15 s later, measured).
/// macOS can drop and re-make the link without Windows reporting it; pointer
/// reports wait until then, at most `SETTLE_MAX`.
fn link_settling(latency: u16, timeout_10ms: u16, since_change: Duration) -> bool {
    latency == 0 && timeout_10ms <= 100 && since_change < SETTLE_MAX
}

/// What to do with pending pointer motion at a report tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotionGate {
    /// Move the model and send the report.
    Send,
    /// Move the model only: the link takes no reports now.
    ModelOnly,
    /// Keep accumulating; the report in flight completes shortly.
    Hold,
}

/// `paused`: the watchdog paused motion; `probe_due`: time for the next
/// probe while paused; `stalled`: a pointer report has been outstanding
/// longer than a healthy link needs.
fn motion_gate(paused: bool, probe_due: bool, in_flight: usize, max_in_flight: usize, stalled: bool) -> MotionGate {
    if in_flight < max_in_flight && (!paused || probe_due) {
        MotionGate::Send
    } else if paused || stalled {
        MotionGate::ModelOnly
    } else {
        MotionGate::Hold
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the watchdog like the link loop does, every 10 ms for `until` ms,
    /// over completions (ms, slow). Returns the times it paused and resumed.
    fn watch(completions: &[(u64, bool)], until: u64) -> Vec<(u64, bool)> {
        let (mut paused, mut from, mut changes) = (false, 0, Vec::new());
        for now in (0..=until).step_by(10) {
            let recent: Vec<_> = completions.iter().filter(|c| c.0 >= from && c.0 <= now).map(|c| (Duration::from_millis(now - c.0), c.1)).collect();
            let next = keep_paused(paused, None, &recent);
            if next != paused {
                paused = next;
                from = now + 1; // the window is cleared
                changes.push((now, paused));
            }
        }
        changes
    }

    #[test]
    fn one_slow_report_then_sparse_fast_ones_does_not_pause() {
        // 82 ms once, then hardly any motion.
        assert_eq!(watch(&[(0, true), (900, false), (2100, false), (2900, false)], 15_000), vec![]);
        assert_eq!(watch(&[(0, true), (2990, false)], 15_000), vec![]);
    }

    #[test]
    fn one_slow_report_then_silence_does_not_pause() {
        assert_eq!(watch(&[(0, true)], 15_000), vec![]);
    }

    #[test]
    fn a_short_burst_of_slow_reports_does_not_pause() {
        assert_eq!(watch(&[(0, true), (100, true), (200, true), (300, true), (400, false)], 15_000), vec![]);
        // spread out, but few among many fast ones
        let v: Vec<_> = (0..100).map(|i| (i * 100, i % 5 == 0)).collect();
        assert_eq!(watch(&v, 10_000), vec![]);
    }

    #[test]
    fn steady_slow_reports_pause() {
        let v: Vec<_> = (0..=30).map(|i| (i * 100, true)).collect();
        let w = watch(&v, 3_000);
        assert_eq!(w, vec![(1_000, true)], "paused once and not resumed");
    }

    #[test]
    fn alternating_slow_and_fast_reports_pause() {
        let v: Vec<_> = (0..=30).map(|i| (i * 100, i % 2 == 0)).collect();
        assert_eq!(watch(&v, 3_000).first().map(|c| c.1), Some(true));
        // also when a fast one came first
        let v: Vec<_> = (0..=30).map(|i| (i * 100, i % 2 == 1)).collect();
        assert_eq!(watch(&v, 3_000).first().map(|c| c.1), Some(true));
    }

    #[test]
    fn a_report_outstanding_for_the_whole_window_pauses() {
        let ms = Duration::from_millis;
        assert!(!keep_paused(false, Some(STALL_PAUSE - ms(1)), &[]));
        assert!(keep_paused(false, Some(STALL_PAUSE), &[]));
        assert!(keep_paused(true, Some(STALL_PAUSE), &[]));
    }

    #[test]
    fn one_fast_probe_resumes() {
        let ms = Duration::from_millis;
        assert!(keep_paused(true, None, &[]), "no probe back yet");
        assert!(keep_paused(true, None, &[(ms(0), true)]));
        assert!(!keep_paused(true, None, &[(ms(500), true), (ms(0), false)]));
        let mut v: Vec<_> = (0..=10).map(|i| (i * 100, true)).collect();
        v.extend([(1_500, true), (2_000, false), (2_100, true)]);
        assert_eq!(watch(&v, 6_000), vec![(1_000, true), (2_000, false)], "and the old slow ones no longer count");
    }

    #[test]
    fn healthy_link_sends_or_waits_for_the_report_in_flight() {
        assert_eq!(motion_gate(false, false, 0, 1, false), MotionGate::Send);
        assert_eq!(motion_gate(false, false, 1, 1, false), MotionGate::Hold);
    }

    #[test]
    fn a_report_that_never_completes_does_not_hold_the_pointer() {
        // The first report to a reconnected device never completed;
        // the model stood still and the pointer could not reach the return edge.
        assert_eq!(motion_gate(false, false, 1, 1, true), MotionGate::ModelOnly);
        assert_eq!(motion_gate(true, false, 1, 1, true), MotionGate::ModelOnly);
        assert_eq!(motion_gate(true, true, 1, 1, true), MotionGate::ModelOnly);
    }

    #[test]
    fn paused_link_gets_probes_and_the_model_moves_in_between() {
        assert_eq!(motion_gate(true, true, 0, 1, false), MotionGate::Send);
        assert_eq!(motion_gate(true, false, 0, 1, false), MotionGate::ModelOnly);
    }

    #[test]
    fn stuck_needs_a_long_pause_and_recent_evidence() {
        let ms = Duration::from_millis;
        // a link that was just made holds pointer reports until macOS sets it up
        assert!(link_settling(0, 100, ms(0)));
        assert!(link_settling(0, 72, SETTLE_MAX - ms(1)));
        assert!(!link_settling(0, 100, SETTLE_MAX), "never longer than SETTLE_MAX");
        assert!(!link_settling(22, 200, ms(0)));
        assert!(!link_settling(0, 200, ms(0)));
        assert!(!link_stuck(STUCK_AFTER - ms(1), ms(0)));
        assert!(link_stuck(STUCK_AFTER, ms(0)));
        assert!(!link_stuck(STUCK_AFTER * 10, STUCK_EVIDENCE), "pointer went back to the PC, nothing sent since");
    }
}

/// Last part of a device id (the device's Bluetooth address), for logs.
pub fn addr_tail(id: &str) -> &str {
    id.rsplit('-').next().unwrap_or("?")
}

/// True when `id` has an active GATT session among `c`'s subscribers.
fn session_active(c: &GattLocalCharacteristic, id: &str) -> bool {
    c.SubscribedClients().is_ok_and(|v| {
        v.into_iter().any(|cl| {
            cl.Session().is_ok_and(|s| {
                s.DeviceId().and_then(|d| d.Id()).is_ok_and(|i| i.to_string() == id) && s.SessionStatus().ok() == Some(GattSessionStatus::Active)
            })
        })
    })
}

/// Device ids of every host subscribed to `c`.
fn subscribed_ids(c: &GattLocalCharacteristic) -> Vec<String> {
    c.SubscribedClients()
        .map(|v| v.into_iter().filter_map(|cl| cl.Session().and_then(|s| s.DeviceId()).and_then(|d| d.Id()).ok().map(|i| i.to_string())).collect())
        .unwrap_or_default()
}

/// True when `id` subscribed to every input report it will be sent.
fn fully_subscribed(c: &Chars, id: &str) -> bool {
    let h = Some(id.to_string());
    host_client(&c.keyboard, &h).is_some()
        && c.mouse_abs.as_ref().is_none_or(|r| host_client(r, &h).is_some())
        && c.mouse_rel.as_ref().is_none_or(|r| host_client(r, &h).is_some())
}

/// Publish the HID service for a few seconds without hooks or input
/// (diagnostic: checks that Windows accepts the HID GATT database).
pub fn publish_test(secs: u64) -> Result<(), String> {
    let p = HogpParams {
        screen_width: 1512,
        screen_height: 982,
        pointer_scale: 1.0,
        pointer_mode: PointerMode::Absolute,
        report_interval_ms: 17.0,
        invert_wheel: false,
        hosts: Vec::new(),
        pairing: false,
        require_encryption: true,
        advertise_when_connected: true,
    };
    let dirty = Arc::new(AtomicBool::new(false));
    let log = |s: String| hlog(&s);
    let pubd = publish(&p, dirty.clone(), &log).map_err(|x| x.to_string())?;
    hlog(&format!("HID GATT database published (keyboard, absolute mouse, relative mouse, LED, battery); waiting {secs} s"));
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        if dirty.swap(false, Ordering::SeqCst) {
            hlog(&format!("subscribers: keyboard={}", pubd.chars.keyboard.SubscribedClients().map(|v| v.Size().unwrap_or(0)).unwrap_or(0)));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Live pointer scale (f64 bits), changed from the tray.

/// Live pointer report period in ms (f64 bits), changed from the tray.
/// 0 = use the start-up value. Never below MIN_REPORT_INTERVAL_MS.
pub static INTERVAL_BITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Hard floor: a Mac grants a 15 ms connection interval; queuing faster
/// than that filled the adapter.
pub const MIN_REPORT_INTERVAL_MS: f64 = 15.0;

/// Let the device confirm pointer reports (see `delivery`); a setting.
pub static CONFIRM: AtomicBool = AtomicBool::new(true);

/// How long to advertise while a paired device is offline; a setting.
pub static OFFLINE_ADVERTISING: Mutex<OfflineAdvertising> = Mutex::new(OfflineAdvertising::Smart);
/// Somebody asked to advertise for the offline devices again.
static ADVERTISE_ASKED: Mutex<Option<Ask>> = Mutex::new(None);
/// For the window: `RECONNECT_*`.
static RECONNECT: AtomicU8 = AtomicU8::new(RECONNECT_NONE);
/// Seconds left of the limited wait for offline devices; 0 when not waiting.
static RECONNECT_LEFT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const RECONNECT_NONE: u8 = 0;
const RECONNECT_WAITING: u8 = 1;
const RECONNECT_STOPPED: u8 = 2;

/// Advertise for the offline devices for another `RECONNECT_TIME`.
pub fn advertise_again(why: &'static str) {
    if let Ok(mut g) = ADVERTISE_ASKED.lock() {
        *g = Some(Ask::Again(why));
    }
}

pub fn set_offline_advertising(m: OfflineAdvertising) {
    if let Ok(mut g) = OFFLINE_ADVERTISING.lock() {
        *g = m;
    }
}

/// The pointer touched the edge where this offline device is. `Reconnect`
/// decides whether that matters.
pub fn edge_touched(id: String) {
    if let Ok(mut g) = ADVERTISE_ASKED.lock() {
        g.get_or_insert(Ask::Edge(id));
    }
}

/// Offline devices: "waiting" for them for a limited time, "stopped" when that
/// is over, None without a limit or without offline devices.
pub fn reconnect_state() -> Option<&'static str> {
    match RECONNECT.load(Ordering::SeqCst) {
        RECONNECT_WAITING => Some("waiting"),
        RECONNECT_STOPPED => Some("stopped"),
        _ => None,
    }
}

/// Seconds left while "waiting"; 0 otherwise.
pub fn reconnect_left() -> u32 {
    RECONNECT_LEFT.load(Ordering::SeqCst)
}

/// When the keyboard hook last saw a key (for key-latency diagnostics).
static KEY_HOOK_AT: Mutex<Option<Instant>> = Mutex::new(None);

pub fn note_key_hook() {
    if let Ok(mut g) = KEY_HOOK_AT.try_lock() {
        *g = Some(Instant::now());
    }
}

pub fn set_report_interval(ms: f64) {
    INTERVAL_BITS.store(ms.to_bits(), Ordering::Relaxed);
}

/// Per paired computer: display size, pointer scale, reverse scrolling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HostParams {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub invert_wheel: bool,
}
static HOST_PARAMS: Mutex<Option<std::collections::HashMap<String, HostParams>>> = Mutex::new(None);
static HOST_PARAMS_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn set_host_params(m: std::collections::HashMap<String, HostParams>) {
    if let Ok(mut g) = HOST_PARAMS.lock() {
        *g = Some(m);
        HOST_PARAMS_GEN.fetch_add(1, Ordering::SeqCst);
    }
}

fn host_params(id: &str) -> Option<HostParams> {
    HOST_PARAMS.lock().ok()?.as_ref()?.get(id).copied()
}

fn lookup_clients(c: &Chars, host: &str) -> Option<(GattSubscribedClient, Option<GattSubscribedClient>, Option<GattSubscribedClient>)> {
    let h = Some(host.to_string());
    let kb = host_client(&c.keyboard, &h)?.0;
    let rel = match &c.mouse_rel {
        Some(r) => Some(host_client(r, &h)?.0),
        None => None,
    };
    let abs = match &c.mouse_abs {
        Some(r) => Some(host_client(r, &h)?.0),
        None => None,
    };
    Some((kb, rel, abs))
}

pub fn spawn(p: HogpParams, events: impl Fn(LinkEvent) + Send + Sync + 'static) -> LinkHandle {
    let (out_tx, out_rx) = std::sync::mpsc::channel::<Msg>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    std::thread::Builder::new()
        .name("edgewalker-hogp".into())
        .spawn(move || {
            run(p, out_rx, &stop2, Arc::new(events), &|s| hlog(&s));
        })
        .expect("spawn hogp thread");
    LinkHandle { out: out_tx, stop }
}

/// Makes the advertisement of the published service quiet (neither connectable
/// nor discoverable) and normal again (`advertise` decides). Stopping it is no
/// option: that withdraws the service. The calls run on their own thread: with
/// a hung adapter they may not return.
struct Advertiser<'a> {
    pubd: &'a Published,
    /// Going quiet did harm; kept until the adapter is unplugged.
    gave_up: &'a mut bool,
    /// The running call: true = back to normal.
    call: Option<(bool, std::sync::mpsc::Receiver<windows::core::Result<()>>)>,
    all_online_since: Option<Instant>,
    /// Quiet on purpose; until it is known to be normal again.
    quiet: Option<Quiet>,
    /// Asked to go back to normal, not confirmed yet.
    restore: Option<Restore>,
}

struct Quiet {
    since: Instant,
    /// Paired devices, and those of them connected when it went quiet.
    paired: usize,
    before: usize,
    /// Report counters at that moment.
    ok: u64,
    errors: u64,
    failing_since: Option<Instant>,
    looked: Instant,
    /// When the call returned without error, and whether the status was
    /// logged `SETTLED` later.
    done: Option<Instant>,
    status_logged: bool,
    kept_logged: bool,
    report_logged: bool,
    /// The call failed: the normal parameters still apply.
    refused: bool,
}

struct Restore {
    since: Instant,
    why: &'static str,
    called: bool,
    failed: bool,
    done: Option<Instant>,
    status_logged: bool,
}

/// What `serve` knows at a pass.
struct Seen {
    when_connected: bool,
    /// Advertising for offline devices (`Reconnect`).
    reconnecting: bool,
    paired: usize,
    online: usize,
    linked: bool,
    /// `headset::holds`.
    headset: bool,
    notify_ok: u64,
    notify_errors: u64,
    outstanding: Option<Duration>,
}

impl<'a> Advertiser<'a> {
    /// The status can lag behind a change; believe it only this long after.
    const SETTLED: Duration = Duration::from_secs(1);

    fn new(pubd: &'a Published, gave_up: &'a mut bool) -> Self {
        Advertiser { pubd, gave_up, call: None, all_online_since: None, quiet: None, restore: None }
    }

    /// Quiet on purpose and not asked to go back to normal.
    fn is_quiet(&self) -> bool {
        self.quiet.is_some() && self.restore.is_none()
    }

    fn status(&self) -> String {
        self.pubd.hid.0.AdvertisementStatus().map_or_else(|x| format!("unknown ({x})"), |s| format!("{s:?}"))
    }

    fn begin(&mut self, normal: bool) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (p, ap) = (self.pubd.hid.0.clone(), if normal { &self.pubd.params } else { &self.pubd.quiet_params }.clone());
        std::thread::spawn(move || {
            let r = p.UpdateAdvertisingParameters(&ap);
            // Nobody waits any more: the service was given up meanwhile.
            if tx.send(r).is_err() {
                let _ = p.StopAdvertising();
            }
        });
        self.call = Some((normal, rx));
    }

    /// The service was lost before the advertisement was normal again. With
    /// the adapter still there, going quiet is to blame: never again.
    fn lost(&mut self, adapter_gone: bool, log: &dyn Fn(String)) {
        if self.restore.is_some() && !adapter_gone {
            *self.gave_up = true;
            log(format!("advertising did not go back to normal; status {}; it stays normal for the rest of this run", self.status()));
        }
    }

    /// One pass; never waits. `dirty` asks `serve` to look at the
    /// subscriptions again.
    fn tick(&mut self, s: &Seen, dirty: &AtomicBool, log: &dyn Fn(String)) {
        let now = Instant::now();
        if s.when_connected {
            return;
        }
        let pairing = PAIRING.load(Ordering::SeqCst);
        if s.paired > 0 && s.online >= s.paired && !pairing {
            self.all_online_since.get_or_insert(now);
        } else {
            self.all_online_since = None;
        }
        if let Some((normal, r)) = self.call.as_ref().and_then(|(normal, rx)| rx.try_recv().ok().map(|r| (*normal, r))) {
            self.call = None;
            let status = self.status();
            match (r, &mut self.quiet, &mut self.restore) {
                (Ok(()), _, Some(r)) if normal => {
                    r.done = Some(now);
                    log(format!("advertising normal again: {}; status {status}", r.why));
                }
                (Err(x), _, Some(r)) if normal => {
                    r.failed = true;
                    log(format!("advertising could not be made normal again: {x}; status {status}"));
                }
                (Ok(()), Some(q), _) => {
                    q.done = Some(now);
                    log(format!("advertising quiet: {}/{} paired device(s) connected; status {status}", s.online, s.paired));
                }
                (Err(x), Some(q), _) => {
                    q.refused = true;
                    *self.gave_up = true;
                    log(format!("advertising could not be made quiet: {x}; status {status}; not tried again in this run"));
                }
                _ => {}
            }
        }
        // Also while the call runs: the device may go before it returns.
        if self.is_quiet() {
            if s.headset {
                // Devices drop because of the voice link, not because of the
                // quiet advertisement: judge by what comes after.
                if let Some(q) = &mut self.quiet {
                    (q.before, q.ok, q.errors, q.failing_since) = (q.before.min(s.online), s.notify_ok, s.notify_errors, None);
                }
            } else {
                self.watch(s, dirty, log);
            }
        }
        let why = needed(&Situation {
            when_connected: s.when_connected,
            pairing,
            paired: s.paired,
            online: s.online,
            reconnecting: s.reconnecting,
            // Already quiet (the time limit): no reason to get loud first.
            all_online_for: if self.is_quiet() { QUIET_AFTER } else { self.all_online_since.map_or(Duration::ZERO, |t| t.elapsed()) },
            gave_up: *self.gave_up,
            headset: s.headset,
        });
        let Some(refused) = self.quiet.as_ref().map(|q| q.refused) else {
            if why.is_none() && self.call.is_none() && advertised(&self.pubd.hid.0) {
                self.quiet = Some(Quiet {
                    since: now,
                    paired: s.paired,
                    before: s.online,
                    ok: s.notify_ok,
                    errors: s.notify_errors,
                    failing_since: None,
                    looked: now,
                    done: None,
                    status_logged: false,
                    kept_logged: false,
                    report_logged: false,
                    refused: false,
                });
                self.begin(false);
            }
            return;
        };
        if let (Some(why), None) = (why, &self.restore) {
            self.restore = Some(Restore { since: now, why, called: false, failed: false, done: None, status_logged: false });
        }
        if self.call.is_some() {
            return;
        }
        let up = advertised(&self.pubd.hid.0);
        let status = self.status();
        let Some(r) = &mut self.restore else { return };
        if !r.called {
            r.called = true;
            self.begin(true);
        } else if r.failed {
            // Neither change was accepted: it is as it was published.
            if refused && up {
                self.quiet = None;
                self.restore = None;
            }
        } else if r.done.is_some_and(|t| t.elapsed() >= Self::SETTLED) {
            if up || !r.status_logged {
                r.status_logged = true;
                log(format!("{:.1} s after going back to normal: status {status}", r.done.map_or(0.0, |t| t.elapsed().as_secs_f64())));
            }
            // Otherwise `service_lost` ends the wait.
            if up {
                self.quiet = None;
                self.restore = None;
            }
        }
    }

    /// Does the service survive a quiet advertisement?
    fn watch(&mut self, s: &Seen, dirty: &AtomicBool, log: &dyn Fn(String)) {
        let status = self.status();
        let Some(q) = &mut self.quiet else { return };
        let since = q.since.elapsed();
        if s.paired != q.paired {
            // Forgotten by the user, not lost.
            q.paired = s.paired;
            q.before = q.before.min(s.online);
        }
        if s.notify_errors > q.errors {
            q.failing_since.get_or_insert_with(Instant::now);
        }
        let completed = s.notify_ok - q.ok;
        let a = AfterQuiet { since, before: q.before, online: s.online, linked: s.linked, completed, failing_for: q.failing_since.map(|t| t.elapsed()), outstanding: s.outstanding };
        if let Some(why) = dropped(&a) {
            *self.gave_up = true;
            log(format!("making the advertisement non-connectable drops the service on this system ({why} {:.1} s after the change); advertising stays normal for the rest of this run", since.as_secs_f64()));
            return;
        }
        // Windows may not report a subscription that went away.
        if since < WATCH && q.looked.elapsed() >= Duration::from_secs(1) {
            q.looked = Instant::now();
            dirty.store(true, Ordering::SeqCst);
        }
        let Some(done) = q.done else { return };
        if done.elapsed() >= Self::SETTLED && !q.status_logged {
            q.status_logged = true;
            log(format!("{:.1} s after going quiet: status {status}", done.elapsed().as_secs_f64()));
        }
        if completed > 0 && !q.report_logged {
            q.report_logged = true;
            log(format!("advertising quiet: first report completed {:.1} s after the change", since.as_secs_f64()));
        }
        if since >= WATCH && s.online >= q.before && !q.kept_logged {
            q.kept_logged = true;
            log(format!("advertising quiet for {} s: {}/{} paired device(s) still subscribed; status {status}", WATCH.as_secs(), s.online, s.paired));
        }
    }
}

/// Is the published service still there? Asked on every pass of the link
/// loop; never waits. Nothing here changes the adapter or the radio.
struct Health<'a> {
    pubd: &'a Published,
    /// The running question for the adapter, and since when.
    probe: Option<(IAsyncOperation<BluetoothAdapter>, Instant)>,
    probed: Instant,
    looked: Instant,
    /// The last question for the adapter got no usable answer.
    unanswered: bool,
    /// A link changed since the adapter was last asked for.
    hurry: bool,
    doubtful_since: Option<Instant>,
    /// When the service was first seen advertised.
    live_since: Option<Instant>,
    seen: Observed,
    /// The adapter was missing or exchanged at least once: it was replugged.
    adapter_gone: bool,
}

impl<'a> Health<'a> {
    /// Look at the advertising state, and ask again at the earliest.
    const LOOK_EVERY: Duration = Duration::from_secs(1);
    /// Ask for the adapter: no device connected / a device connected.
    const PROBE_IDLE: Duration = Duration::from_secs(2);
    const PROBE_SERVING: Duration = Duration::from_secs(5);

    fn new(pubd: &'a Published) -> Self {
        let now = Instant::now();
        let live_since = advertised(&pubd.hid.0).then_some(now);
        Health { pubd, probe: None, probed: now, looked: now, unanswered: false, hurry: false, doubtful_since: None, live_since, seen: Observed::default(), adapter_gone: false }
    }

    /// `hurry`: a link changed, so look at the adapter soon.
    fn check(&mut self, device_online: bool, hurry: bool, adv: &Advertiser) -> Option<&'static str> {
        self.hurry |= hurry;
        let answer = match &self.probe {
            None => None,
            Some((op, _)) if op.Status().ok() != Some(AsyncStatus::Started) => Some(match op.GetResults() {
                Ok(a) => a.DeviceId().map_or(Adapter::Unknown, |i| Adapter::Present(i.to_string())),
                Err(x) if is_none(&x) => Adapter::Missing,
                Err(_) => Adapter::Unknown,
            }),
            Some((_, since)) => (since.elapsed() >= WINRT_WAIT).then_some(Adapter::Unknown),
        };
        if let Some(a) = answer {
            self.probe = None;
            self.probed = Instant::now();
            self.unanswered = a == Adapter::Unknown;
            self.seen.missing = if a == Adapter::Missing { self.seen.missing + 1 } else { 0 };
            self.seen.other_adapter = matches!((&a, &self.pubd.adapter), (Adapter::Present(now), Some(then)) if now != then);
            self.adapter_gone |= self.seen.missing > 0 || self.seen.other_adapter;
        }
        if self.looked.elapsed() >= Self::LOOK_EVERY {
            self.looked = Instant::now();
            // In case Windows did not report the change.
            if crate::radio::is_off() {
                crate::radio::note_off();
            }
            // Quiet on purpose is no sign of trouble; then only the adapter
            // tells whether the service is there.
            let quiet = adv.is_quiet();
            let live = if quiet {
                self.pubd.hid.0.AdvertisementStatus().ok() != Some(GattServiceProviderAdvertisementStatus::Aborted)
            } else {
                advertised(&self.pubd.hid.0) && !adv.restore.as_ref().is_some_and(|r| r.failed)
            };
            if live {
                self.live_since.get_or_insert(self.looked);
            }
            if live && !self.unanswered {
                self.doubtful_since = None;
            } else {
                self.doubtful_since.get_or_insert(self.looked);
            }
            let every = if self.hurry || self.seen.missing > 0 || self.doubtful_since.is_some() {
                Self::LOOK_EVERY
            } else if device_online && !quiet {
                Self::PROBE_SERVING
            } else {
                Self::PROBE_IDLE
            };
            if self.probe.is_none() && self.probed.elapsed() >= every {
                self.hurry = false;
                match BluetoothAdapter::GetDefaultAsync() {
                    Ok(op) => self.probe = Some((op, self.looked)),
                    Err(_) => {
                        self.unanswered = true;
                        self.probed = self.looked;
                    }
                }
            }
        }
        self.seen.radio_off = crate::radio::went_off();
        self.seen.doubtful_for = self.doubtful_since.map(|t| t.elapsed());
        self.seen.device_online = device_online;
        self.seen.pairing = PAIRING.load(Ordering::SeqCst);
        self.seen.restoring_for = adv.restore.as_ref().map(|r| r.since.elapsed());
        service_lost(&self.seen)
    }

    fn live_for(&self) -> Option<Duration> {
        self.live_since.map(|t| t.elapsed())
    }
}

/// Why `serve` ended.
enum End {
    /// The app is closing.
    Stopped,
    /// The service is gone; `live_for`: since it was first seen advertised,
    /// None = never; `adapter_gone`: it went with its adapter.
    Lost { why: &'static str, live_for: Option<Duration>, adapter_gone: bool },
}

/// Drop a dead service on its own thread: with a hung adapter the calls may
/// not return, and the link thread must go on.
fn release(pubd: Published) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(pubd);
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(Duration::from_secs(5));
}

/// Wait while there is no service; input that still arrives is dropped.
/// False when the app is closing.
fn idle(out_rx: &std::sync::mpsc::Receiver<Msg>, stop: &AtomicBool, time: Duration) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < time {
        if stop.load(Ordering::Relaxed) || matches!(out_rx.recv_timeout(Duration::from_millis(50)), Err(RecvTimeoutError::Disconnected)) {
            return false;
        }
    }
    true
}

/// The link thread: publish the service, serve the devices, and when the service
/// is lost (adapter unplugged) or cannot be published yet, try again until it
/// works (`recovery`). One log line per change, not per attempt.
fn run(mut p: HogpParams, out_rx: std::sync::mpsc::Receiver<Msg>, stop: &AtomicBool, ev: Ev, log: &dyn Fn(String)) {
    if p.pairing {
        PAIRING.store(true, Ordering::SeqCst);
    }
    // 1 ms timer resolution so the pointer cadence is even.
    unsafe {
        let _ = windows::Win32::Media::timeBeginPeriod(1);
    }
    let mut backoff = Backoff::default();
    let mut adv_gave_up = false;
    if !p.advertise_when_connected {
        log(format!("advertising goes quiet while every paired device is connected; for an offline one it lasts up to {} s (setting: {:?})", RECONNECT_TIME.as_secs(), OFFLINE_ADVERTISING.lock().map(|g| *g).unwrap_or_default()));
    }
    let mut reconnect = Reconnect::default();
    // Since when there has been no working service, and what was last said
    // about it.
    let mut down_since: Option<Instant> = None;
    let mut said = String::new();
    // The adapter was gone and has not been seen since.
    let mut adapter_gone = false;
    // The radio was switched off.
    let mut radio_off = false;
    let mut say = |s: String| {
        if s != said {
            log(s.clone());
            said = s;
        }
    };
    loop {
        crate::radio::watch();
        if crate::radio::is_off() {
            radio_off = true;
            down_since.get_or_insert_with(Instant::now);
            say("Bluetooth is switched off; waiting until it is on".into());
            // Look for the radio again now and then: it may be unplugged.
            let t = Instant::now();
            while crate::radio::is_off() && t.elapsed() < Duration::from_secs(2) {
                if !idle(&out_rx, stop, Duration::from_millis(100)) {
                    return;
                }
            }
            continue;
        }
        if std::mem::take(&mut radio_off) {
            // Let Windows finish setting up the adapter.
            if !idle(&out_rx, stop, Duration::from_secs(1)) {
                return;
            }
            log("Bluetooth radio was switched off and on: publishing the HID service again".into());
        }
        let dirty = Arc::new(AtomicBool::new(true));
        let lines = std::cell::RefCell::new(Vec::new());
        let r = publish(&p, dirty.clone(), &|s| lines.borrow_mut().push(s));
        let delay = match r {
            Ok(pubd) => {
                if std::mem::take(&mut adapter_gone) {
                    ev(LinkEvent::AdapterBack);
                }
                if advertised(&pubd.hid.0) {
                    lines.take().into_iter().for_each(log);
                    if let Some(t) = down_since.take() {
                        say(format!("HID service is back after {:.1} s; paired devices can reconnect", t.elapsed().as_secs_f64()));
                    }
                } else {
                    down_since.get_or_insert_with(Instant::now);
                    say(format!("HID service published but not advertised yet: {:?}", pubd.hid.0.AdvertisementStatus().ok()));
                }
                let end = serve(&mut p, &out_rx, stop, &ev, log, &pubd, dirty, &mut adv_gave_up, &mut reconnect);
                match end {
                    End::Stopped => return,
                    End::Lost { why, live_for, adapter_gone: gone } => {
                        adapter_gone = gone;
                        if gone {
                            // A hung adapter fails reports too, and that was
                            // blamed on the quiet advertisement: judge anew
                            // once the adapter has been replugged.
                            adv_gave_up = false;
                        }
                        release(pubd);
                        if live_for.is_some() {
                            down_since = Some(Instant::now());
                            say(format!("HID service lost: {why}; publishing it again when Bluetooth works"));
                        }
                        let delay = backoff.lost(live_for.unwrap_or_default());
                        radio_off = crate::radio::went_off();
                        if radio_off { Duration::ZERO } else { delay }
                    }
                }
            }
            Err(x) => {
                down_since.get_or_insert_with(Instant::now);
                match x {
                    PublishError::NoAdapter => {
                        adapter_gone = true;
                        say("no Bluetooth adapter; waiting for one".into());
                        backoff.no_adapter()
                    }
                    PublishError::Failed(x) => {
                        say(format!("publishing the HID service failed: {x}; trying again"));
                        backoff.failed()
                    }
                }
            }
        };
        if !idle(&out_rx, stop, delay) {
            return;
        }
    }
}

/// Serve the paired devices until the app closes or the service is lost. All
/// connection state lives here, so a new service starts fresh; `p.hosts`
/// (the paired devices) carries over.
fn serve(p: &mut HogpParams, out_rx: &std::sync::mpsc::Receiver<Msg>, stop: &AtomicBool, ev: &Ev, log: &dyn Fn(String), pubd: &Published, dirty: Arc<AtomicBool>, adv_gave_up: &mut bool, reconnect: &mut Reconnect) -> End {
    reconnect.published();
    let mut health = Health::new(pubd);
    let mut adv = Advertiser::new(pubd, adv_gave_up);
    // For `adv`: paired devices connected at the last look, not debounced, and
    // whether one that is not subscribed any more still has its link.
    let (mut raw_online, mut raw_linked) = (Vec::<String>::new(), false);
    let mut notify_ok = 0u64;
    let mut next_tick = Instant::now();
    let bounds = Bounds { x: 0.0, y: 0.0, w: p.screen_width as f64, h: p.screen_height as f64 };
    let mut model = Receiver::new(ReceiverConfig { scale: p.pointer_scale, ..ReceiverConfig::default() }, bounds);
    let mut hid = HidState::new(p.pointer_mode, bounds, p.invert_wheel);
    let t0 = Instant::now();
    // The device that gets the reports now (the router's `Enter` picks it).
    let mut connected: Option<(String, Option<BluetoothLEDevice>)> = None;
    // Connected paired devices: device handle and connection interval (ms).
    let mut devs: std::collections::HashMap<String, (Option<BluetoothLEDevice>, Option<f64>)> = Default::default();
    // At least one paired device connected (what the router sees as "the link").
    let mut link_up = false;
    // Last pointer position on each device (a hotkey switch resumes there).
    let mut pointers: std::collections::HashMap<String, (f64, f64)> = Default::default();
    let mut names: std::collections::HashMap<String, String> = Default::default();
    let mut last_online: Vec<String> = Vec::new();
    let mut last_snapshot: Vec<(bool, bool)> = vec![(true, true)]; // forces the first report
    let mut last_pair_check = Instant::now();
    let mut self_pair = crate::pair::SelfPair::default();
    let params_changed = Arc::new(AtomicBool::new(false));
    let mut watch = LinkWatch { devs: Default::default(), failed: Default::default(), params_changed: params_changed.clone() };
    // Experiment of 0.14.4: ask each device for ThroughputOptimized parameters
    // once it has been online for PARAMS_AFTER and hold the request while it
    // stays online. Result on two Macs (macOS): Windows returns
    // Success, the Macs change nothing (one stays at peripheral latency 22).
    // Off since 0.14.5; kept so the question can be asked of other hosts.
    const HOLD_PREFERRED_PARAMS: bool = false;
    const PARAMS_AFTER: Duration = Duration::from_secs(2);
    // Per online device: when it came online (after the debounce), the held
    // request (None = asked, failed), and its last logged link parameters.
    let mut online_since: std::collections::HashMap<String, Instant> = Default::default();
    let mut held_params: std::collections::HashMap<String, Option<BluetoothLEPreferredConnectionParametersRequest>> = Default::default();
    let mut link_params: std::collections::HashMap<String, (u16, u16, u16)> = Default::default();
    // When each link's parameters last changed, and whether its settling was logged.
    let mut link_params_at: std::collections::HashMap<String, Instant> = Default::default();
    let mut settling_logged = false;
    let mut warned_unpaired = false;
    // Debounce of each device's online state: a change counts once it has held
    // for DEBOUNCE (a reconnecting device flaps for a few seconds).
    const DEBOUNCE: Duration = Duration::from_millis(1000);
    let mut flips: std::collections::HashMap<String, Instant> = Default::default();
    // Links that keep dropping count as offline until they hold (`steady`).
    let mut steady: std::collections::HashMap<String, Steady> = Default::default();
    let mut force_report = false;
    // A headset microphone is in use (`headset`), and whether a device was
    // connected since it came into use: then advertise for it afterwards.
    let (mut held, mut held_had) = (false, false);
    // Re-run the connection-state pass at this instant (debounce, retries).
    let mut recheck_at: Option<Instant> = None;
    let mut last_status_check = Instant::now();
    // Watchdog for the link to the device with the pointer (`keep_paused`): when
    // its pointer reports stay slow, pointer motion is paused; a probe report
    // then goes out every PROBE_EVERY until one completes fast again.
    const PROBE_EVERY: Duration = Duration::from_millis(500);
    // Completed pointer reports of the last STALL_PAUSE: when, slow.
    let mut recent: std::collections::VecDeque<(Instant, bool)> = Default::default();
    let mut motion_paused = false;
    let mut last_probe = Instant::now();
    // When motion was paused, when the link last looked slow, and whether
    // this episode was reported as stuck.
    let mut paused_since = Instant::now();
    let mut last_slow = Instant::now();
    let mut stuck_reported = false;
    let (mut dx, mut dy) = (0i32, 0i32);
    let mut last_pointer = (bounds.w / 2.0, bounds.h / 2.0);
    let mut notify_errors = 0u64;
    let mut notify_errors_logged = 0u64;
    // diagnostics (counts only)
    let mut stat_t = Instant::now();
    let (mut st_moves_in, mut st_reports, mut st_motion) = (0u64, 0u64, 0u64);
    let mut st_inflight_max = 0usize;
    // Pointer moves applied to the model without a report (stalled link).
    let mut st_model_only = 0u64;
    let mut last_latency: Option<u16> = None;
    // After a long idle the link may be slower than its parameters say for a
    // moment: send at half rate until this instant.
    let mut warmup_until = Instant::now();
    let mut last_move_at = Instant::now();
    // The last pass on which a device had the pointer and keyboard; reports go
    // out only then.
    let mut last_in_use: Option<Instant> = None;
    let mut last_param_poll = Instant::now();
    let mut cur_interval_ms: Option<f64> = None;
    let mut warned_others = false;
    // Devices forgotten here that are still connected at the Bluetooth level.
    // Pairing skips them until they disconnect, so "Pair" waits for a new device
    // instead of taking back the one just forgotten.
    let mut forgotten: std::collections::HashSet<String> = Default::default();

    // Notifications are queued without waiting for each one (waiting cost
    // a connection interval per report); at most MAX_INFLIGHT motion
    // reports may be outstanding, newer motion is coalesced meanwhile.
    // One motion report in flight at most: newer motion is coalesced into
    // the next report instead of queueing behind it (queued absolute
    // positions only add lag).
    // Safety bound only: the fixed report period below is what prevents a
    // backlog (completion only means "queued", measured: 116
    // sends/s completed fine while a Mac lagged 3 s behind).
    // Pointer reports wait while one is in flight, so a key report never
    // queues behind more than one pointer report; keys are never held back.
    const MAX_INFLIGHT: usize = 1;
    // Watchdog (see `keep_paused`): a pointer report completing slower than
    // SLOW_FACTOR intervals (at least SLOW_MIN_MS) is slow; one outstanding
    // for STALLED_NOTIFY no longer holds back the model (`motion_gate`).
    // Completion only means "queued", so this cannot see every backlog
    // (multi-second lag with 8 ms completions).
    const SLOW_FACTOR: f64 = 4.0;
    const SLOW_MIN_MS: f64 = 60.0;
    const STALLED_NOTIFY: Duration = Duration::from_millis(250);
    // Longest pointer report rate to a link with peripheral latency > 0:
    // one report per LATENCY_CAP_MS (30/s).
    const LATENCY_CAP_MS: f64 = 1000.0 / 30.0;
    let mut latency_capped = false;
    let (mut st_keys, mut st_key_hook_sum, mut st_key_hook_max, mut st_key_done_sum, mut st_key_done_max, mut st_key_done_n) = (0u64, 0f64, 0f64, 0f64, 0f64, 0u64);
    let mut inflight: std::collections::VecDeque<(IAsyncOperation<GattClientNotificationResult>, Instant, bool)> = Default::default();
    // Adaptive pacing: pace = interval × factor; factor rises when
    // notifications take long to complete (link not draining), decays back.
    let mut pace_factor = 1.0f64;
    let (mut st_lat_sum, mut st_lat_n, mut st_lat_max) = (0f64, 0u64, 0f64);
    // Gaps between consecutive completions while moving (each completion
    // marks a connection event that carried a report).
    let mut last_done: Option<Instant> = None;
    let (mut st_done_n, mut st_done_gaps) = (0u64, 0u64);
    let mut clients: Option<(GattSubscribedClient, Option<GattSubscribedClient>, Option<GattSubscribedClient>)> = None;
    // The active device's subscription for media keys, if it has one.
    let mut media_client: Option<GattSubscribedClient> = None;
    let mut no_media_logged: std::collections::HashSet<String> = Default::default();
    // Confirmed delivery (see `delivery`): the active device's subscription,
    // the check it has not answered yet, and the answers for the log.
    let mut check_client: Option<GattSubscribedClient> = None;
    let mut check_op: Option<IAsyncOperation<GattClientNotificationResult>> = None;
    let mut delivery = Delivery::default();
    let mut confirm = CONFIRM.load(Ordering::Relaxed);
    let (mut st_checks, mut st_check_sum, mut st_check_max, mut st_held) = (0u64, 0f64, 0f64, 0u64);
    // Which HOST_PARAMS generation the active computer's model uses.
    let mut params_gen = u64::MAX;

    let send = |r: &Report, client: &GattSubscribedClient, inflight: &mut std::collections::VecDeque<_>, errs: &mut u64| {
        let (c, bytes, slot): (&GattLocalCharacteristic, Vec<u8>, usize) = match r {
            Report::Keyboard(b) => (&pubd.chars.keyboard, b.to_vec(), 0),
            Report::MouseAbs(b) => match &pubd.chars.mouse_abs {
                Some(c) => (c, b.to_vec(), 1),
                None => return,
            },
            Report::MouseRel(b) => match &pubd.chars.mouse_rel {
                Some(c) => (c, b.to_vec(), 2),
                None => return,
            },
            Report::Consumer(b) => (&pubd.chars.consumer, b.to_vec(), 3),
        };
        *pubd.last[slot].lock().unwrap() = bytes.clone();
        match to_buffer(&bytes).and_then(|buf| c.NotifyValueForSubscribedClientAsync(&buf, client)) {
            Ok(op) => inflight.push_back((op, Instant::now(), matches!(r, Report::Keyboard(_) | Report::Consumer(_)))),
            Err(_) => *errs += 1,
        }
    };

    loop {
        if stop.load(Ordering::Relaxed) {
            return End::Stopped;
        }
        // ---- the service itself: gone with its adapter?
        if let Some(why) = health.check(!last_online.is_empty(), dirty.load(Ordering::SeqCst), &adv) {
            adv.lost(health.adapter_gone || health.seen.radio_off, log);
            // As when every device disconnects: the router takes the input back
            // to this PC. Held keys and buttons are gone with this state.
            if link_up {
                ev(LinkEvent::Down("Bluetooth service lost".into()));
            }
            if !last_online.is_empty() {
                ev(LinkEvent::Hosts(p.hosts.iter().map(|h| HostState { id: h.clone(), bt_name: names.get(h).filter(|n| *n != h).cloned().unwrap_or_default(), online: false, active: false }).collect()));
            }
            return End::Lost { why, live_for: health.live_for(), adapter_gone: health.adapter_gone };
        }
        for id in ANSWERED.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default() {
            ev(LinkEvent::Answered(id));
        }
        // ---- tray commands
        if FORGET.swap(false, Ordering::SeqCst) {
            for h in &p.hosts {
                unpair_windows(h.clone());
            }
            forgotten.extend(p.hosts.drain(..));
            devs.clear();
            flips.clear();
            connected = None;
            clients = None;
            let _ = model.on_link_down();
            let _ = model.set_accepting(false);
            hid.release_all();
            if std::mem::take(&mut link_up) {
                ev(LinkEvent::Down("paired devices forgotten".into()));
            }
            log("all paired devices forgotten".into());
            dirty.store(true, Ordering::SeqCst);
        }
        // While pairing, re-check once a second (hosts that subscribed before
        // pairing was switched on raise no new event).
        if PAIRING.load(Ordering::SeqCst) && last_pair_check.elapsed() >= Duration::from_secs(1) {
            last_pair_check = Instant::now();
            dirty.store(true, Ordering::SeqCst);
        }
        // Pairing needs the normal advertisement: not for longer than this.
        if let Ok(mut since) = PAIRING_SINCE.lock() {
            if !PAIRING.load(Ordering::SeqCst) {
                *since = None;
            } else if since.get_or_insert_with(Instant::now).elapsed() >= PAIRING_TIME && !crate::pair::busy() {
                PAIRING.store(false, Ordering::SeqCst);
                *since = None;
                log(format!("pairing switched off: no device paired in {} s", PAIRING_TIME.as_secs()));
                ev(LinkEvent::PairingTimedOut);
            }
        }
        self_pair.follow(PAIRING.load(Ordering::SeqCst), ev);
        let cmds: Vec<HostCmd> = HOST_CMDS.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        for cmd in cmds {
            match &cmd {
                HostCmd::Forget(id) => {
                    p.hosts.retain(|h| h != id);
                    forgotten.insert(id.clone());
                    watch.forget(id);
                    flips.remove(id);
                    unpair_windows(id.clone());
                    devs.remove(id);
                    log(format!("forgot paired device {}", names.get(id).cloned().unwrap_or_else(|| id.clone())));
                    if connected.as_ref().is_some_and(|(c, _)| c == id) {
                        connected = None;
                        clients = None;
                        hid.release_all();
                        let _ = model.on_link_down();
                    }
                    force_report = true; // report the new list
                    dirty.store(true, Ordering::SeqCst);
                }
            }
        }
        // ---- connection / subscription state
        if recheck_at.is_some_and(|t| Instant::now() >= t) {
            recheck_at = None;
            dirty.store(true, Ordering::SeqCst);
        }
        // A headset microphone in use: let go of the devices until it is free.
        let holds = crate::headset::holds();
        if holds != held {
            held = holds;
            dirty.store(true, Ordering::SeqCst);
            if held {
                held_had = !raw_online.is_empty();
                // Nothing stays pressed on the device that has the input.
                if let (Some(_), Some((kb, rel, abs))) = (&connected, &clients) {
                    for r in hid.release_all() {
                        let client = match r {
                            Report::Keyboard(_) => Some(kb),
                            Report::MouseRel(_) => rel.as_ref(),
                            Report::MouseAbs(_) => abs.as_ref(),
                            Report::Consumer(_) => media_client.as_ref(),
                        };
                        if let Some(c) = client {
                            send(&r, c, &mut inflight, &mut notify_errors);
                        }
                    }
                }
                log("headset microphone in use: the devices are left alone until it is free".into());
            } else if std::mem::take(&mut held_had) && raw_online.len() < p.hosts.len() {
                advertise_again("the headset microphone is free again");
            }
        }
        // The pointer device's link state, at most 10 times a second.
        let mut target_down = false;
        if last_status_check.elapsed() >= Duration::from_millis(100) {
            last_status_check = Instant::now();
            target_down = connected.as_ref().is_some_and(|(_, d)| d.as_ref().is_some_and(|d| d.ConnectionStatus().ok() == Some(BluetoothConnectionStatus::Disconnected)));
        }
        if dirty.swap(false, Ordering::SeqCst) || target_down {
            clients = None;
            let subs = subscribed_ids(&pubd.chars.keyboard);
            forgotten.retain(|id| subs.contains(id));
            // Pairing: the first new host that subscribed to everything is added.
            if PAIRING.load(Ordering::SeqCst) {
                if let Some(id) = subs.iter().find(|id| !p.hosts.contains(id) && !forgotten.contains(*id) && fully_subscribed(&pubd.chars, id) && watch.live(id, &dirty, &pubd.chars)).cloned() {
                    log(format!("remembering paired device {id} ({} paired now)", p.hosts.len() + 1));
                    PAIRING.store(false, Ordering::SeqCst);
                    p.hosts.push(id.clone());
                    drop_classic_pairing(&id, Duration::from_secs(3), true);
                    ev(LinkEvent::HidPaired(id));
                }
            }
            let strangers = subs.iter().filter(|id| !p.hosts.contains(id)).count();
            if strangers > 0 && !warned_others {
                log(format!("{strangers} unpaired Bluetooth host(s) subscribed; they receive nothing"));
                warned_others = true;
            }
            if p.hosts.is_empty() && !subs.is_empty() && !PAIRING.load(Ordering::SeqCst) && !warned_unpaired {
                log("a host subscribed but pairing is off; use Pairing › Pair a device".into());
                warned_unpaired = true;
            }
            // Which paired devices are connected now. A change of a device's state
            // counts once it has held for DEBOUNCE, so a device that flaps while
            // it reconnects is handled once (a real disconnect of the pointer
            // device still returns the pointer within about a second).
            let raw: Vec<String> = p.hosts.iter().filter(|h| fully_subscribed(&pubd.chars, h) && watch.live(h, &dirty, &pubd.chars)).cloned().collect();
            raw_online = raw.clone();
            raw_linked = adv.is_quiet() && p.hosts.iter().any(|h| !raw.contains(h) && watch.live(h, &dirty, &pubd.chars));
            let now = Instant::now();
            let mut online: Vec<String> = Vec::new();
            for h in &p.hosts {
                let was = last_online.contains(h);
                let link = steady.entry(h.clone()).or_default();
                match link.saw(raw.contains(h), now) {
                    Change::None => {}
                    Change::Unsteady => log(format!("link to {} keeps dropping; nothing is sent to it until it holds", addr_tail(h))),
                    Change::Steady(t, n) => log(format!("link to {} holds again after {n} drops in {:.1} s", addr_tail(h), t.as_secs_f64())),
                }
                if let Some(due) = link.steady_at() {
                    recheck_at = Some(recheck_at.map_or(due, |t| t.min(due)));
                }
                let is = raw.contains(h) && !link.unsteady() && !held;
                let settled = if link.unsteady() || held {
                    flips.remove(h);
                    true // offline at once
                } else if is == was {
                    // Gone and back within DEBOUNCE: not reported as a
                    // disconnect, but the new link shows the device is there.
                    if flips.remove(h).is_some() && is {
                        log(format!("{} dropped and came back within {} ms", addr_tail(h), DEBOUNCE.as_millis()));
                        ev(LinkEvent::Answered(h.clone()));
                        // A new link: the device has yet to set it up.
                        if let Some(t) = link_params_at.get_mut(h) {
                            *t = now;
                        }
                        if let Some(t) = online_since.get_mut(h) {
                            *t = Instant::now();
                        }
                    }
                    true
                } else {
                    let since = *flips.entry(h.clone()).or_insert(now);
                    if now.duration_since(since) >= DEBOUNCE {
                        flips.remove(h);
                        true
                    } else {
                        let due = since + DEBOUNCE;
                        recheck_at = Some(recheck_at.map_or(due, |t| t.min(due)));
                        false
                    }
                };
                if (settled && is) || (!settled && was) {
                    online.push(h.clone());
                }
            }
            flips.retain(|h, _| p.hosts.contains(h));
            steady.retain(|h, _| p.hosts.contains(h));
            devs.retain(|id, _| online.contains(id));
            online_since.retain(|id, _| online.contains(id));
            held_params.retain(|id, _| online.contains(id)); // dropping a request withdraws it
            link_params.retain(|id, _| online.contains(id));
            for id in &online {
                if devs.contains_key(id) {
                    continue;
                }
                online_since.insert(id.clone(), Instant::now());
                params_changed.store(true, Ordering::SeqCst); // log its parameters
                // Newly connected: fetch the device once (name, link parameters).
                let dev = watch.dev(id, &dirty);
                let n = dev.as_ref().and_then(|d| d.Name().ok()).map(|n| n.to_string()).unwrap_or_default();
                names.insert(id.clone(), if n.is_empty() { id.clone() } else { n });
                // A device already paired here that comes back while "Pair" waits is
                // not the new device (0.13.2 wrongly ended pairing on it).
                if PAIRING.load(Ordering::SeqCst) {
                    log(format!("paired device {id} reconnected while pairing; still waiting for a new device"));
                }
                // The preferred-parameters request (if HOLD_PREFERRED_PARAMS)
                // waits until the device has been online for PARAMS_AFTER.
                let iv = dev.as_ref().and_then(|d| d.GetConnectionParameters().ok()).and_then(|c| c.ConnectionInterval().ok()).map(|i| i as f64 * 1.25);
                log(format!("device connected: {:?} ({}) interval={:?} ms", names.get(id), addr_tail(id), iv));
                drop_classic_pairing(id, Duration::from_secs(3), false);
                devs.insert(id.clone(), (dev, iv));
            }
            let changed = online != last_online || std::mem::take(&mut force_report);
            if changed {
                let list: Vec<String> = online.iter().map(|i| names.get(i).cloned().unwrap_or_default()).collect();
                log(format!("paired devices connected: {}/{} {:?}; advertising {:?}", online.len(), p.hosts.len(), list, pubd.hid.0.AdvertisementStatus().ok()));
                last_online = online.clone();
            }
            if connected.as_ref().is_some_and(|(id, _)| !online.contains(id)) {
                // The device with the pointer dropped; the router learns it from
                // the host list below and takes the input back.
                connected = None;
                let _ = model.on_link_down();
                hid.release_all();
                log(if held { "the input is back on this PC" } else { "the device with the pointer disconnected" }.into());
                if let Some(op) = check_op.take() {
                    let _ = op.Cancel();
                    log("delivery check: withdrawn, the device is gone".into());
                }
                delivery = Delivery::default();
            }
            if changed {
                // Neighbors came or went: update where the pointer may leave.
                if let (Some((id, _)), Ok(g)) = (&connected, LAYOUT.lock()) {
                    if let Some(l) = g.as_ref() {
                        if let Some(i) = l.index_of(id) {
                            model.set_exits(Some(exits_for(l, i, &online)));
                        }
                    }
                }
            }
            if !online.is_empty() && !link_up {
                link_up = true;
                let first = &online[0];
                let info = LinkInfo { name: names.get(first).cloned().unwrap_or_default(), conn_interval_ms: devs.get(first).and_then(|d| d.1), ..Default::default() };
                while out_rx.try_recv().is_ok() {} // never replay stale input
                let _ = model.set_accepting(true);
                ev(LinkEvent::Up { info });
                ev(LinkEvent::Msg(Msg::Status { accepting: true, width: p.screen_width as u16, height: p.screen_height as u16 }));
            } else if online.is_empty() && link_up {
                link_up = false;
                let _ = model.set_accepting(false);
                ev(LinkEvent::Down(if held { "headset microphone in use" } else { "no paired device connected" }.into()));
            }
            let active = connected.as_ref().map(|(id, _)| id.clone());
            let snapshot: Vec<HostState> = p
                .hosts
                .iter()
                .map(|h| HostState { id: h.clone(), bt_name: names.get(h).filter(|n| *n != h).cloned().unwrap_or_default(), online: online.contains(h), active: active.as_ref() == Some(h) })
                .collect();
            if changed || snapshot.iter().map(|h| (h.online, h.active)).collect::<Vec<_>>() != last_snapshot {
                last_snapshot = snapshot.iter().map(|h| (h.online, h.active)).collect();
                ev(LinkEvent::Hosts(snapshot));
            }
        }

        let mode = if p.advertise_when_connected { OfflineAdvertising::Always } else { OFFLINE_ADVERTISING.lock().map(|g| *g).unwrap_or_default() };
        let asked = ADVERTISE_ASKED.lock().ok().and_then(|mut g| g.take());
        if model.active() {
            last_in_use = Some(Instant::now());
        }
        let in_use = last_in_use.is_some_and(|t| t.elapsed() < IN_USE_TIME);
        match reconnect.step(Instant::now(), &p.hosts, &raw_online, mode, in_use, asked.as_ref()) {
            Some(advertise::Change::Start(why)) => match reconnect.limit() {
                Some(t) => log(format!("reconnect advertisement started for up to {} s: {why}", t.as_secs())),
                None => log(format!("reconnect advertisement started: {why}; no time limit")),
            },
            Some(advertise::Change::Stop(why)) => log(format!("reconnect advertisement stopped: {why}")),
            Some(advertise::Change::IdleDrop) => log("reconnect advertisement not started: the device went offline while idle (it may be asleep); touch its edge or click it".into()),
            None => {}
        }
        held_had |= held && !raw_online.is_empty();
        let state = if held || mode == OfflineAdvertising::Always || raw_online.len() >= p.hosts.len() {
            RECONNECT_NONE
        } else if reconnect.is_open() {
            RECONNECT_WAITING
        } else if PAIRING.load(Ordering::SeqCst) || *adv.gave_up {
            RECONNECT_NONE // still advertised, for another reason
        } else {
            RECONNECT_STOPPED
        };
        RECONNECT.store(state, Ordering::SeqCst);
        RECONNECT_LEFT.store(if state == RECONNECT_WAITING { reconnect.left().map_or(0, |d| d.as_secs() as u32) } else { 0 }, Ordering::SeqCst);
        adv.tick(
            &Seen {
                when_connected: p.advertise_when_connected,
                reconnecting: reconnect.is_open(),
                paired: p.hosts.len(),
                online: raw_online.len(),
                linked: raw_linked,
                headset: held,
                notify_ok,
                notify_errors,
                outstanding: inflight.front().map(|(_, sent_at, _)| sent_at.elapsed()),
            },
            &dirty,
            log,
        );

        // ---- link parameters of every online device (not only the pointer one)
        if HOLD_PREFERRED_PARAMS {
            for (id, since) in &online_since {
                if held_params.contains_key(id) || since.elapsed() < PARAMS_AFTER {
                    continue;
                }
                let Some((Some(d), _)) = devs.get(id) else { continue };
                let r = BluetoothLEPreferredConnectionParameters::ThroughputOptimized().and_then(|x| d.RequestPreferredConnectionParameters(&x));
                match &r {
                    Ok(q) => log(format!("preferred params ThroughputOptimized requested for {} (held while online): status {:?}", addr_tail(id), q.Status().map(|s| s.0))),
                    Err(x) => log(format!("preferred params request for {} failed: {x}", addr_tail(id))),
                }
                held_params.insert(id.clone(), r.ok());
                params_changed.store(true, Ordering::SeqCst);
            }
        }
        if params_changed.swap(false, Ordering::SeqCst) {
            for (id, (dev, _)) in &devs {
                let Some(c) = dev.as_ref().and_then(|d| d.GetConnectionParameters().ok()) else { continue };
                let v = (c.ConnectionInterval().unwrap_or(0), c.ConnectionLatency().unwrap_or(0), c.LinkTimeout().unwrap_or(0));
                if v.0 != 0 && link_params.get(id) != Some(&v) {
                    log(format!("link params {}: interval {:.2} ms, peripheral latency {}, supervision timeout {} ms", addr_tail(id), v.0 as f64 * 1.25, v.1, v.2 as u32 * 10));
                    link_params.insert(id.clone(), v);
                    link_params_at.insert(id.clone(), Instant::now());
                    if connected.as_ref().is_some_and(|(c, _)| c == id) {
                        last_param_poll = Instant::now() - Duration::from_secs(1); // pointer device: re-read now
                    }
                }
            }
        }
        // ---- input from the router
        // Nothing to send and nothing in flight: sleep longer (a message still
        // wakes the loop at once, so keys and motion get no extra latency).
        let wait = if dx == 0 && dy == 0 && inflight.is_empty() {
            Duration::from_millis(10)
        } else {
            next_tick.saturating_duration_since(Instant::now()).clamp(Duration::from_micros(500), Duration::from_millis(5))
        };
        let msg = match out_rx.recv_timeout(wait) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return End::Stopped,
        };
        // retire finished notifications
        while let Some((op, sent_at, is_key)) = inflight.front() {
            match op.Status() {
                Ok(AsyncStatus::Started) => {
                    // A pointer report outstanding this long: the link is not
                    // taking data.
                    if !*is_key && sent_at.elapsed() >= STALLED_NOTIFY {
                        last_slow = Instant::now();
                    }
                    break;
                }
                Ok(AsyncStatus::Completed) => {
                    let lat = sent_at.elapsed().as_secs_f64() * 1000.0;
                    if *is_key {
                        st_key_done_sum += lat;
                        st_key_done_n += 1;
                        st_key_done_max = st_key_done_max.max(lat);
                    }
                    let now_done = Instant::now();
                    if let Some(prev) = last_done {
                        let gap = now_done.duration_since(prev);
                        if gap < Duration::from_millis(200) {
                            st_done_n += 1;
                            if gap > Duration::from_millis(25) {
                                st_done_gaps += 1;
                            }
                        }
                    }
                    last_done = Some(now_done);
                    st_lat_sum += lat;
                    st_lat_n += 1;
                    st_lat_max = st_lat_max.max(lat);
                    let iv = cur_interval_ms.unwrap_or(15.0);
                    if lat > 2.0 * iv {
                        pace_factor = (pace_factor * 1.15).min(3.0);
                    } else if lat < iv {
                        pace_factor = (pace_factor * 0.98).max(1.0);
                    }
                    // Watchdog (pointer reports only; conservative thresholds:
                    // a healthy link completes in about one interval).
                    if !*is_key {
                        let slow = lat > (SLOW_FACTOR * iv).max(SLOW_MIN_MS);
                        if slow {
                            last_slow = now_done;
                        }
                        recent.push_back((now_done, slow));
                    }
                    if op.GetResults().and_then(|r| r.Status()).map(|s| s != GattCommunicationStatus::Success).unwrap_or(true) {
                        notify_errors += 1;
                    } else {
                        notify_ok += 1;
                    }
                }
                _ => notify_errors += 1,
            }
            inflight.pop_front();
        }
        // ---- the device's answer to the last delivery check
        if CONFIRM.load(Ordering::Relaxed) != confirm {
            confirm = !confirm;
            log(format!("delivery check switched {}", if confirm { "on" } else { "off" }));
            // An answer still on its way says nothing about what comes next.
            delivery = Delivery::default();
            check_op = None;
        }
        match check_op.as_ref().map(|op| (op.Status(), op)) {
            Some((Ok(AsyncStatus::Started), _)) => {
                if delivery.give_up(Instant::now()) {
                    check_op = None;
                    log("delivery check: no answer; not asking this device again".into());
                }
            }
            Some((Ok(AsyncStatus::Completed), op)) if op.GetResults().and_then(|r| r.Status()).is_ok_and(|s| s == GattCommunicationStatus::Success) => {
                let ms = delivery.answered(Instant::now()).as_secs_f64() * 1000.0;
                st_checks += 1;
                st_check_sum += ms;
                st_check_max = st_check_max.max(ms);
                check_op = None;
            }
            Some(_) => {
                delivery.failed();
                check_op = None;
            }
            None => {}
        }
        // ---- watchdog: pause pointer motion to a link that stays slow (a
        // probe, the latest position, still goes out every PROBE_EVERY)
        while recent.front().is_some_and(|o| o.0.elapsed() > STALL_PAUSE) {
            recent.pop_front();
        }
        let outstanding = inflight.iter().find(|(op, _, is_key)| !*is_key && matches!(op.Status(), Ok(AsyncStatus::Started))).map(|e| e.1.elapsed());
        let seen: Vec<(Duration, bool)> = recent.iter().map(|o| (o.0.elapsed(), o.1)).collect();
        let pause = keep_paused(motion_paused, outstanding, &seen) && (motion_paused || connected.is_some());
        if pause != motion_paused {
            motion_paused = pause;
            let who = connected.as_ref().map(|(i, _)| addr_tail(i).to_string()).unwrap_or_default();
            if pause {
                paused_since = Instant::now();
                stuck_reported = false;
                let why = match outstanding {
                    Some(t) if t >= STALL_PAUSE => format!("a pointer report not completed for {:.1} s", t.as_secs_f64()),
                    _ => format!("{} of {} notify completions slow in the last {} s", seen.iter().filter(|o| o.1).count(), seen.len(), STALL_PAUSE.as_secs()),
                };
                log(format!("link to {who} is not draining ({why}); pausing pointer reports"));
            } else {
                log(format!("link to {who} drains again; resuming pointer reports"));
            }
            recent.clear();
        }
        if let Some((id, _)) = connected.as_ref().filter(|_| motion_paused && !stuck_reported && link_stuck(paused_since.elapsed(), last_slow.elapsed())) {
            stuck_reported = true;
            log(format!("link to {} has not recovered {} s after pointer reports were paused: stuck", addr_tail(id), paused_since.elapsed().as_secs()));
        }
        // The router sends the pointer to a device: make it the one that gets
        // the reports (the previous device already released everything).
        let mut msg = msg;
        if let Some(Msg::Enter { screen, .. }) = msg {
            let pick = LAYOUT.lock().ok().and_then(|g| {
                let l = g.as_ref()?;
                let id = l.screens.get(screen as usize)?.id.clone()?;
                Some((exits_for(l, screen as usize, &last_online), id))
            });
            match pick {
                Some((exits, id)) if last_online.contains(&id) => {
                    if connected.as_ref().map(|c| &c.0) != Some(&id) {
                        let (dev, iv) = devs.get(&id).cloned().unwrap_or((None, None));
                        log(format!("pointer -> {} ({}); keyboard subscriptions {}", names.get(&id).cloned().unwrap_or_default(), id.rsplit('-').next().unwrap_or("?"), describe_clients(&pubd.chars.keyboard)));
                        if let Some((old, _)) = &connected {
                            pointers.insert(old.clone(), last_pointer);
                        }
                        last_pointer = pointers.get(&id).copied().unwrap_or((bounds.w / 2.0, bounds.h / 2.0));
                        connected = Some((id, dev));
                        clients = None;
                        params_gen = u64::MAX;
                        (dx, dy) = (0, 0);
                        cur_interval_ms = iv;
                        last_latency = None;
                        last_param_poll = Instant::now() - Duration::from_secs(1); // read this link's parameters now
                        pace_factor = 1.0;
                        delivery = Delivery::default();
                        check_op = None;
                        recent.clear();
                        motion_paused = false;
                        latency_capped = false;
                        last_snapshot.clear(); // report the new active device
                        dirty.store(true, Ordering::SeqCst);
                    }
                    if let Some(Msg::Enter { edge, pos, .. }) = &msg {
                        log(format!("pointer enters screen {screen} at {edge:?} {:.2}; exits {:?}", *pos as f64 / 65535.0, exits.iter().map(|(e, lo, hi)| format!("{e:?} {lo:.2}-{hi:.2}")).collect::<Vec<_>>()));
                    }
                    model.set_exits(Some(exits));
                }
                _ => {
                    log(format!("pointer entry to screen {screen} dropped: that device is not connected"));
                    msg = None;
                    last_snapshot.clear(); // remind the router who is online
                    dirty.store(true, Ordering::SeqCst);
                }
            }
        }
        let Some((host_id, _)) = connected.clone() else {
            clients = None;
            continue;
        };
        // The active computer's own size, speed and wheel setting.
        let g = HOST_PARAMS_GEN.load(Ordering::SeqCst);
        if g != params_gen {
            params_gen = g;
            let hp = host_params(&host_id).unwrap_or(HostParams { width: p.screen_width as f64, height: p.screen_height as f64, scale: p.pointer_scale, invert_wheel: p.invert_wheel });
            let b = Bounds { x: 0.0, y: 0.0, w: hp.width.max(1.0), h: hp.height.max(1.0) };
            model.set_bounds(b);
            model.set_scale(hp.scale);
            hid.set_screen(b, hp.invert_wheel);
            last_pointer = (last_pointer.0.clamp(0.0, b.w - 1.0), last_pointer.1.clamp(0.0, b.h - 1.0));
            log(format!("{}: {}x{} scale {:.2} reverse scrolling {}", names.get(&host_id).cloned().unwrap_or_default(), hp.width, hp.height, hp.scale, hp.invert_wheel));
        }
        if clients.is_none() {
            clients = lookup_clients(&pubd.chars, &host_id);
            if clients.is_none() {
                // Re-check the subscriptions soon, not on every pass.
                let due = Instant::now() + Duration::from_millis(100);
                recheck_at = Some(recheck_at.map_or(due, |t| t.min(due)));
                continue;
            }
            media_client = host_client(&pubd.chars.consumer, &Some(host_id.clone())).map(|c| c.0);
            let had = check_client.is_some();
            check_client = pubd.chars.check.as_ref().and_then(|c| host_client(c, &Some(host_id.clone()))).map(|c| c.0);
            if pubd.chars.check.is_some() && had != check_client.is_some() {
                log(format!("delivery check for {}: {}", addr_tail(&host_id), if check_client.is_none() { "not subscribed" } else if confirm { "on" } else { "off" }));
            }
            hid.set_consumer(media_client.is_some());
            if media_client.is_none() && no_media_logged.insert(host_id.clone()) {
                log(format!("{} does not take the media key report: only its volume keys may work until it is paired again", addr_tail(&host_id)));
            }
        }
        let (kb_client, rel_client, abs_client) = clients.clone().unwrap();
        // Follow the live connection interval: queuing faster than the link
        // drains only builds a backlog (NotifyValue completes when queued).
        if last_param_poll.elapsed() >= Duration::from_millis(500) {
            last_param_poll = Instant::now();
            if let Some((_, Some(d))) = &connected {
                let iv = d.GetConnectionParameters().ok().map(|c| (c.ConnectionInterval().unwrap_or(0), c.ConnectionLatency().unwrap_or(0)));
                if let Some((raw, lat)) = iv {
                    let ms = raw as f64 * 1.25;
                    if raw != 0 && (cur_interval_ms != Some(ms) || last_latency != Some(lat)) {
                        log(format!("connection interval -> {ms:.2} ms (peripheral latency {lat})"));
                        cur_interval_ms = Some(ms);
                        last_latency = Some(lat);
                    }
                }
            }
        }
        let live = f64::from_bits(INTERVAL_BITS.load(Ordering::Relaxed));
        let want = if live > 0.0 { live } else { p.report_interval_ms };
        // Back off while completions are slow (pace_factor 1.0–3.0).
        let mut pace_ms = want.max(MIN_REPORT_INTERVAL_MS).max(cur_interval_ms.unwrap_or(15.0)) * pace_factor;
        // A link with peripheral latency > 0 (macOS sets 22 on some Macs)
        // drains slower than its interval says and the backlog builds below
        // this app, where completion times do not show it: send fewer
        // pointer reports to it.
        let capped = last_latency.is_some_and(|l| l > 0);
        if capped != latency_capped {
            latency_capped = capped;
            if capped {
                log(format!(
                    "link to {} has peripheral latency {}; pointer reports capped at {:.0}/s",
                    addr_tail(&host_id), last_latency.unwrap_or(0), 1000.0 / LATENCY_CAP_MS
                ));
            } else {
                log(format!("link to {} has peripheral latency 0; pointer report cap lifted", addr_tail(&host_id)));
            }
        }
        if capped {
            pace_ms = pace_ms.max(LATENCY_CAP_MS);
        }
        // Avoid a backlog: half rate for 1.5 s after a long idle, while the
        // link (and the device) wake up; reports are absolute, so fewer of them
        // only cost smoothness, never position.
        if Instant::now() < warmup_until {
            pace_ms *= 2.0;
        }
        let pace = Duration::from_secs_f64(pace_ms / 1000.0);
        let now_ms = t0.elapsed().as_millis() as u64;
        if matches!(msg, Some(Msg::MouseMove { .. })) {
            st_moves_in += 1;
            // Diagnostics for "lag after a long idle": mark when pointer
            // traffic resumes, with the link parameters at that moment.
            let idle = last_move_at.elapsed();
            if idle >= Duration::from_secs(30) {
                warmup_until = Instant::now() + Duration::from_millis(1500);
                last_param_poll = Instant::now() - Duration::from_secs(1); // re-read link parameters now
                log(format!(
                    "pointer resumes after {:.0} s idle; interval {:?} ms, peripheral latency {:?}",
                    idle.as_secs_f64(), cur_interval_ms, last_latency
                ));
            }
            last_move_at = Instant::now();
        }
        st_inflight_max = st_inflight_max.max(inflight.len());
        let mut todo: Vec<Msg> = Vec::new();
        match msg {
            Some(Msg::MouseMove { dx: a, dy: b }) => {
                dx += a as i32;
                dy += b as i32;
            }
            Some(Msg::Ping { .. }) | None => {}
            Some(other) => {
                if dx != 0 || dy != 0 {
                    todo.push(Msg::MouseMove { dx: dx.clamp(-32767, 32767) as i16, dy: dy.clamp(-32767, 32767) as i16 });
                    dx = 0;
                    dy = 0;
                }
                todo.push(other);
            }
        }
        // Fixed period while moving (no faster than one report per `pace`);
        // after an idle pause the first report goes out at once.
        let now_t = Instant::now();
        // A link that takes no reports must not hold the pointer: motion then
        // moves only the model (no report), so the return edge still works.
        let mut model_only_at: Option<usize> = None;
        let catch_up = confirm && check_client.is_some() && delivery.behind && dx == 0 && dy == 0;
        if (dx != 0 || dy != 0 || catch_up) && now_t >= next_tick {
            let in_flight = inflight.iter().filter(|e| !e.2).count();
            let stalled = inflight.iter().any(|e| !e.2 && e.1.elapsed() >= STALLED_NOTIFY);
            let mut gate = motion_gate(motion_paused, last_probe.elapsed() >= PROBE_EVERY, in_flight, MAX_INFLIGHT, stalled);
            // A link macOS has just made (or silently re-made): no pointer
            // reports until it is set up. The model still moves, so the
            // pointer can go back to the PC.
            let settling = link_params.get(&host_id).zip(link_params_at.get(&host_id)).is_some_and(|(v, t)| link_settling(v.1, v.2, t.elapsed()));
            if settling != settling_logged {
                settling_logged = settling;
                if settling {
                    log(format!("link to {} was just made; holding pointer reports until the device sets it up", addr_tail(&host_id)));
                } else {
                    log(format!("link to {} is set up; pointer reports resume", addr_tail(&host_id)));
                }
            }
            if settling && gate == MotionGate::Send {
                gate = MotionGate::ModelOnly;
            }
            if gate == MotionGate::Send && confirm && check_client.is_some() && delivery.hold(now_t) {
                gate = MotionGate::ModelOnly;
                st_held += 1;
            }
            if catch_up {
                // The mouse has stopped: bring the device to where it stopped.
                if gate == MotionGate::Send {
                    if let Some(r) = hid.apply(edgewalker_core::receiver::Inject::MoveTo { x: last_pointer.0, y: last_pointer.1, drag: None }) {
                        let client = if matches!(r, Report::MouseRel(_)) { &rel_client } else { &abs_client };
                        if let Some(c) = client {
                            send(&r, c, &mut inflight, &mut notify_errors);
                        }
                    }
                    delivery.report_sent();
                    next_tick = now_t + pace;
                }
            } else if gate != MotionGate::Hold {
                if gate == MotionGate::ModelOnly {
                    model_only_at = Some(todo.len());
                } else if motion_paused {
                    last_probe = now_t;
                }
                next_tick = if now_t.duration_since(next_tick) < pace { next_tick + pace } else { now_t + pace };
                todo.push(Msg::MouseMove { dx: dx.clamp(-32767, 32767) as i16, dy: dy.clamp(-32767, 32767) as i16 });
                dx = 0;
                dy = 0;
            }
        }
        for (ti, m) in todo.into_iter().enumerate() {
            let model_only = model_only_at == Some(ti);
            if matches!(m, Msg::Enter { .. }) && p.pointer_mode == PointerMode::Relative {
                hid.sync_relative_origin();
            }
            let o = model.handle(m, now_ms, last_pointer);
            for i in o.inject {
                if let edgewalker_core::receiver::Inject::MoveTo { x, y, .. } = i {
                    last_pointer = (x, y);
                }
                if model_only {
                    st_model_only += 1;
                    delivery.behind = true;
                    continue;
                }
                if let Some(r) = hid.apply(i) {
                    let client = match r {
                        Report::Keyboard(_) => &kb_client,
                        Report::Consumer(_) => match &media_client {
                            Some(c) => c,
                            None => continue,
                        },
                        Report::MouseRel(_) => match &rel_client {
                            Some(c) => c,
                            None => continue,
                        },
                        Report::MouseAbs(_) => match &abs_client {
                            Some(c) => c,
                            None => continue,
                        },
                    };
                    st_reports += 1;
                    if matches!(r, Report::MouseAbs(_)) || matches!(m, Msg::MouseMove { .. }) {
                        st_motion += 1;
                    }
                    if matches!(r, Report::Keyboard(_) | Report::Consumer(_)) {
                        if let Some(t) = KEY_HOOK_AT.lock().ok().and_then(|g| *g) {
                            let ms = t.elapsed().as_secs_f64() * 1000.0;
                            st_keys += 1;
                            st_key_hook_sum += ms;
                            st_key_hook_max = st_key_hook_max.max(ms);
                        }
                    }
                    send(&r, client, &mut inflight, &mut notify_errors);
                    if matches!(r, Report::MouseAbs(_) | Report::MouseRel(_)) {
                        delivery.report_sent();
                    }
                }
            }
            for r in o.reply {
                if let Msg::Returned { edge, pos } = &r {
                    log(format!("pointer leaves {} at {edge:?} {:.2}", names.get(&host_id).cloned().unwrap_or_default(), *pos as f64 / 65535.0));
                }
                ev(LinkEvent::Msg(r));
            }
        }
        // No check on a young link (see `CHECK_AFTER`), and none left over
        // from the link before it.
        let young = online_since.get(&host_id).map_or(true, |t| t.elapsed() < CHECK_AFTER);
        if young && (check_op.is_some() || delivery.behind) {
            if let Some(op) = check_op.take() {
                let _ = op.Cancel();
                log(format!("delivery check: withdrawn, the link to {} is new", addr_tail(&host_id)));
            }
            delivery = Delivery::default();
        }
        if let (true, Some(chr), Some(client)) = (confirm && !young && delivery.due(), &pubd.chars.check, &check_client) {
            if let Ok(op) = to_buffer(&[100]).and_then(|b| chr.NotifyValueForSubscribedClientAsync(&b, client)) {
                check_op = Some(op);
                delivery.asked(Instant::now());
            }
        }
        // No receiver watchdog here: the model runs in-process, so silence
        // just means no input; link loss is detected by unsubscribe/disconnect.
        if stat_t.elapsed() >= Duration::from_secs(2) {
            let secs = stat_t.elapsed().as_secs_f64();
            if st_moves_in > 0 {
                log(format!(
                    "rate: {} latency {:?}, hook moves {:.0}/s, motion reports {:.0}/s, all reports {:.0}/s, pace {:.1} ms (factor {:.2}{}), inflight max {}, notify completion avg {:.1} ms max {:.1} ms, completion gaps >25ms {:.0}%, notify errors {}{}",
                    addr_tail(&host_id), last_latency,
                    st_moves_in as f64 / secs, st_motion as f64 / secs, st_reports as f64 / secs, pace.as_secs_f64() * 1000.0,
                    pace_factor, if motion_paused { ", paused" } else { "" }, st_inflight_max,
                    if st_lat_n > 0 { st_lat_sum / st_lat_n as f64 } else { 0.0 }, st_lat_max,
                    if st_done_n > 0 { st_done_gaps as f64 * 100.0 / st_done_n as f64 } else { 0.0 }, notify_errors,
                    if st_model_only > 0 { format!(", {st_model_only} moves not sent (link takes no reports)") } else { String::new() }
                ));
            }
            if st_checks > 0 || st_held > 0 {
                log(format!("delivery: {st_checks} answers, avg {:.0} ms max {st_check_max:.0} ms, {st_held} moves held", if st_checks > 0 { st_check_sum / st_checks as f64 } else { 0.0 }));
            }
            (st_checks, st_check_sum, st_check_max, st_held) = (0, 0.0, 0.0, 0);
            if st_keys > 0 {
                log(format!(
                    "keys: {} reports, hook->send avg {:.1} ms max {:.1} ms, key notify completion avg {:.1} ms max {:.1} ms",
                    st_keys, st_key_hook_sum / st_keys as f64, st_key_hook_max,
                    if st_key_done_n > 0 { st_key_done_sum / st_key_done_n as f64 } else { 0.0 }, st_key_done_max
                ));
            }
            (st_keys, st_key_hook_sum, st_key_hook_max, st_key_done_sum, st_key_done_max, st_key_done_n) = (0, 0.0, 0.0, 0.0, 0.0, 0);
            stat_t = Instant::now();
            st_moves_in = 0;
            st_reports = 0;
            st_motion = 0;
            st_inflight_max = 0;
            st_model_only = 0;
            st_lat_sum = 0.0;
            st_lat_n = 0;
            st_lat_max = 0.0;
            st_done_n = 0;
            st_done_gaps = 0;
        }
        // Once per count: this ran on every loop pass while the count stood
        // at 1 and filled the log (6000 lines in 74 s).
        if notify_errors > 0 && notify_errors % 100 == 1 && notify_errors != notify_errors_logged {
            notify_errors_logged = notify_errors;
            log(format!("notify failures so far: {notify_errors}"));
        }
    }
}
