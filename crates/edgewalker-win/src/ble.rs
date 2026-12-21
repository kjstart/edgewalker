//! BLE GATT client (central) link to the macOS receiver.
//!
//! One long-lived connection: scan for the Edgewalker service, connect,
//! handshake, then exchange encrypted frames until the link drops. Switching
//! targets never touches the connection.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edgewalker_core::crypto::{self, Initiator, Session};
use edgewalker_core::outbox::Outbox;
use edgewalker_core::protocol::{decode_all, Msg, MAX_PLAINTEXT, PROTOCOL_VERSION};
use edgewalker_core::uuids;
use windows::core::GUID;
use windows::Devices::Bluetooth::Advertisement::*;
use windows::Devices::Bluetooth::GenericAttributeProfile::*;
use windows::Devices::Bluetooth::*;
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};

pub fn guid(u: u128) -> GUID {
    GUID::from_u128(u)
}

#[derive(Debug, Clone)]
pub enum LinkEvent {
    /// Connected and handshake done; `trusted` = peer key matched the pin.
    /// `os_bonded`: trust is provided by OS Bluetooth bonding (standard HID
    /// mode) rather than the app-layer pinned key.
    Up { peer: [u8; 32], sas: u32, trusted: bool, os_bonded: bool, info: LinkInfo },
    Msg(Msg),
    FramesLost(u32),
    Down(String),
    /// Standard-HID mode: a new Mac was bonded; remember its device id.
    HidPaired(String),
}

#[derive(Debug, Clone, Default)]
pub struct LinkInfo {
    pub address: u64,
    pub name: String,
    pub max_pdu: u16,
    pub conn_interval_ms: Option<f64>,
    pub conn_params_request: String,
}

pub fn to_buffer(b: &[u8]) -> windows::core::Result<IBuffer> {
    let w = DataWriter::new()?;
    w.WriteBytes(b)?;
    w.DetachBuffer()
}

pub fn from_buffer(b: &IBuffer) -> windows::core::Result<Vec<u8>> {
    let r = DataReader::FromBuffer(b)?;
    let mut v = vec![0u8; b.Length()? as usize];
    r.ReadBytes(&mut v)?;
    Ok(v)
}

/// Scan until an advertisement with our service UUID shows up.
pub fn scan(timeout: Duration) -> windows::core::Result<Option<(u64, BluetoothAddressType, String)>> {
    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Active)?;
    watcher.AdvertisementFilter()?.Advertisement()?.ServiceUuids()?.Append(guid(uuids::SERVICE))?;
    let found: Arc<Mutex<Option<(u64, BluetoothAddressType, String)>>> = Arc::default();
    let f2 = found.clone();
    watcher.Received(&TypedEventHandler::new(
        move |_w: windows::core::Ref<BluetoothLEAdvertisementWatcher>,
              a: windows::core::Ref<BluetoothLEAdvertisementReceivedEventArgs>| {
            if let Some(a) = a.as_ref() {
                let name = a.Advertisement().and_then(|x| x.LocalName()).map(|h| h.to_string()).unwrap_or_default();
                let mut g = f2.lock().unwrap();
                if g.is_none() {
                    *g = Some((a.BluetoothAddress()?, a.BluetoothAddressType()?, name));
                }
            }
            Ok(())
        },
    ))?;
    watcher.Start()?;
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if found.lock().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    watcher.Stop()?;
    let r = found.lock().unwrap().take();
    Ok(r)
}

pub struct Connected {
    pub device: BluetoothLEDevice,
    pub session: GattSession,
    pub tx: GattCharacteristic,
    pub rx: GattCharacteristic,
    pub info: LinkInfo,
}

fn conn_interval_ms(dev: &BluetoothLEDevice) -> Option<f64> {
    dev.GetConnectionParameters().ok().and_then(|p| p.ConnectionInterval().ok()).map(|i| i as f64 * 1.25)
}

pub fn connect(addr: u64, kind: BluetoothAddressType, name: String) -> Result<Connected, String> {
    let e = |w: &'static str| move |x: windows::core::Error| format!("{w}: {x}");
    let device = BluetoothLEDevice::FromBluetoothAddressWithBluetoothAddressTypeAsync(addr, kind)
        .map_err(e("FromBluetoothAddress"))?
        .join()
        .map_err(e("FromBluetoothAddress"))?;
    let session = GattSession::FromDeviceIdAsync(&device.BluetoothDeviceId().map_err(e("DeviceId"))?)
        .map_err(e("GattSession"))?
        .join()
        .map_err(e("GattSession"))?;
    session.SetMaintainConnection(true).map_err(e("MaintainConnection"))?;
    // macOS changes its GATT table between app runs; never trust the cache.
    let svcs = device
        .GetGattServicesForUuidWithCacheModeAsync(guid(uuids::SERVICE), BluetoothCacheMode::Uncached)
        .map_err(e("GetGattServices"))?
        .join()
        .map_err(e("GetGattServices"))?;
    if svcs.Status().map_err(e("status"))? != GattCommunicationStatus::Success {
        return Err(format!("service discovery status {:?}", svcs.Status()));
    }
    let svc = svcs.Services().map_err(e("Services"))?.First().map_err(e("First"))?;
    let svc = if svc.HasCurrent().unwrap_or(false) { svc.Current().map_err(e("Current"))? } else { return Err("Edgewalker service not found on device".into()) };
    let ch = |u: u128| -> Result<GattCharacteristic, String> {
        let r = svc
            .GetCharacteristicsForUuidWithCacheModeAsync(guid(u), BluetoothCacheMode::Uncached)
            .map_err(e("GetCharacteristics"))?
            .join()
            .map_err(e("GetCharacteristics"))?;
        if r.Status().map_err(e("status"))? != GattCommunicationStatus::Success {
            return Err(format!("characteristic discovery status {:?} (encryption/pairing required?)", r.Status()));
        }
        r.Characteristics().map_err(e("chars"))?.GetAt(0).map_err(|x| format!("characteristic {} missing: {x}", uuids::to_string(u)))
    };
    let tx = ch(uuids::TX)?;
    let rx = ch(uuids::RX)?;
    // Ask for the shortest connection interval the OS allows (Windows 11+).
    let conn_params_request = match BluetoothLEPreferredConnectionParameters::ThroughputOptimized()
        .and_then(|p| device.RequestPreferredConnectionParameters(&p))
    {
        Ok(req) => format!("{:?}", req.Status().map(|s| s.0)),
        Err(x) => format!("unsupported ({x})"),
    };
    let max_pdu = session.MaxPduSize().unwrap_or(23);
    let info = LinkInfo { address: addr, name, max_pdu, conn_interval_ms: conn_interval_ms(&device), conn_params_request };
    Ok(Connected { device, session, tx, rx, info })
}

pub fn write(tx: &GattCharacteristic, b: &[u8]) -> Result<(), String> {
    let r = tx
        .WriteValueWithResultAndOptionAsync(&to_buffer(b).map_err(|e| e.to_string())?, GattWriteOption::WriteWithoutResponse)
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|e| e.to_string())?;
    match r.Status().map_err(|e| e.to_string())? {
        GattCommunicationStatus::Success => Ok(()),
        s => Err(format!("write status {s:?} protocol_error={:?}", r.ProtocolError().ok())),
    }
}

/// Handle to the running link: send messages, stop.
pub struct LinkHandle {
    pub out: Sender<Msg>,
    pub stop: Arc<AtomicBool>,
}

pub struct LinkParams {
    pub identity: crypto::Identity,
    pub trusted: Option<[u8; 32]>,
    pub heartbeat: Duration,
    pub motion_flush: Duration,
    /// Optional fixed address to connect to (skips the scan).
    pub address: Option<u64>,
}

/// No frame from the receiver for this long (it answers every heartbeat)
/// = link considered dead even if the OS has not noticed yet.
pub const PEER_SILENCE: Duration = Duration::from_secs(3);

pub fn micros_since(t0: Instant) -> u32 {
    t0.elapsed().as_micros() as u32
}

/// Run the link loop (scan → connect → handshake → pump) on its own thread,
/// reconnecting forever until `stop` is set. Events go to `events`.
pub fn spawn(params: LinkParams, events: impl Fn(LinkEvent) + Send + Sync + 'static) -> LinkHandle {
    let (out_tx, out_rx) = std::sync::mpsc::channel::<Msg>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    std::thread::Builder::new()
        .name("edgewalker-link".into())
        .spawn(move || {
            let events = Arc::new(events);
            let mut backoff = Duration::from_millis(500);
            while !stop2.load(Ordering::Relaxed) {
                match run_once(&params, &out_rx, &stop2, events.clone()) {
                    Ok(()) => {}
                    Err(e) => {
                        events(LinkEvent::Down(e));
                        std::thread::sleep(backoff);
                        backoff = (backoff * 2).min(Duration::from_secs(5));
                        continue;
                    }
                }
                backoff = Duration::from_millis(500);
            }
        })
        .expect("spawn link thread");
    LinkHandle { out: out_tx, stop }
}

fn run_once(
    p: &LinkParams,
    out_rx: &Receiver<Msg>,
    stop: &AtomicBool,
    events: Arc<dyn Fn(LinkEvent) + Send + Sync>,
) -> Result<(), String> {
    let (addr, kind, name) = match p.address {
        Some(a) => (a, BluetoothAddressType::Unspecified, String::new()),
        None => match scan(Duration::from_secs(10)).map_err(|e| format!("scan: {e}"))? {
            Some(x) => x,
            None => return Err("no Edgewalker receiver advertising nearby (is the Mac app running and enabled?)".into()),
        },
    };
    let c = connect(addr, kind, name)?;
    let alive = Arc::new(AtomicBool::new(true));
    {
        let alive = alive.clone();
        c.device
            .ConnectionStatusChanged(&TypedEventHandler::new(
                move |d: windows::core::Ref<BluetoothLEDevice>, _| {
                    if let Some(d) = d.as_ref() {
                        if d.ConnectionStatus()? == BluetoothConnectionStatus::Disconnected {
                            alive.store(false, Ordering::Relaxed);
                        }
                    }
                    Ok(())
                },
            ))
            .map_err(|e| e.to_string())?;
    }

    // Inbound: handshake response first, then encrypted frames.
    let (hs_tx, hs_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let session: Arc<Mutex<Option<Session>>> = Arc::default();
    let last_rx: Arc<Mutex<Instant>> = Arc::new(Mutex::new(Instant::now()));
    {
        let session = session.clone();
        let last_rx = last_rx.clone();
        let events = events.clone();
        let alive = alive.clone();
        c.rx.ValueChanged(&TypedEventHandler::new(
            move |_c: windows::core::Ref<GattCharacteristic>, a: windows::core::Ref<GattValueChangedEventArgs>| {
                let Some(a) = a.as_ref() else { return Ok(()) };
                let data = from_buffer(&a.CharacteristicValue()?)?;
                *last_rx.lock().unwrap() = Instant::now();
                let mut g = session.lock().unwrap();
                match g.as_mut() {
                    None => {
                        let _ = hs_tx.send(data);
                    }
                    Some(s) => match s.open(&data) {
                        Ok(o) => {
                            drop(g);
                            if o.lost > 0 {
                                events(LinkEvent::FramesLost(o.lost));
                            }
                            match decode_all(&o.plaintext) {
                                Ok(ms) => ms.into_iter().filter(|m| !m.is_controller_msg()).for_each(|m| events(LinkEvent::Msg(m))),
                                Err(_) => alive.store(false, Ordering::Relaxed),
                            }
                        }
                        Err(_) => {
                            // Forged/garbled frame from the peripheral: drop the link.
                            alive.store(false, Ordering::Relaxed);
                        }
                    },
                }
                Ok(())
            },
        ))
        .map_err(|e| e.to_string())?;
    }
    let st = c
        .rx
        .WriteClientCharacteristicConfigurationDescriptorAsync(GattClientCharacteristicConfigurationDescriptorValue::Notify)
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|e| e.to_string())?;
    if st != GattCommunicationStatus::Success {
        return Err(format!("enable notifications: {st:?}"));
    }
    let max_payload = c.session.MaxPduSize().unwrap_or(23).saturating_sub(3) as usize;
    if max_payload < crypto::HANDSHAKE_LEN {
        return Err(format!("ATT MTU too small ({} bytes payload, need {})", max_payload, crypto::HANDSHAKE_LEN));
    }
    let (ini, hello) = Initiator::start(&p.identity, PROTOCOL_VERSION);
    write(&c.tx, &hello)?;
    let resp = hs_rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "handshake timeout".to_string())?;
    let s = ini.finish(&resp).map_err(|e| format!("handshake: {e:?}"))?;
    let peer = s.peer_static;
    let sas = s.sas;
    let trusted = p.trusted == Some(peer);
    *session.lock().unwrap() = Some(s);
    let mut info = c.info.clone();
    info.max_pdu = c.session.MaxPduSize().unwrap_or(info.max_pdu);
    info.conn_interval_ms = conn_interval_ms(&c.device);
    events(LinkEvent::Up { peer, sas, trusted, os_bonded: false, info });

    // Drain stale outbound messages from a previous connection: never replay.
    while out_rx.try_recv().is_ok() {}

    let mut outbox = Outbox::new((max_payload - crypto::FRAME_OVERHEAD).min(MAX_PLAINTEXT));
    let t0 = Instant::now();
    let mut next_hb = Instant::now();
    let mut hb_id = 0u32;
    let mut last_motion_flush = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if !alive.load(Ordering::Relaxed) {
            return Err("disconnected".into());
        }
        if last_rx.lock().unwrap().elapsed() > PEER_SILENCE {
            return Err("receiver stopped answering heartbeats".into());
        }
        let wait = p.motion_flush.min(next_hb.saturating_duration_since(Instant::now()));
        match out_rx.recv_timeout(wait) {
            Ok(m) => {
                outbox.push(m);
                while let Ok(m) = out_rx.try_recv() {
                    outbox.push(m);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if Instant::now() >= next_hb {
            hb_id = hb_id.wrapping_add(1);
            outbox.push(Msg::Ping { id: hb_id, t_us: micros_since(t0), pad: 0 });
            next_hb = Instant::now() + p.heartbeat;
        }
        if outbox.has_urgent() || (!outbox.is_empty() && last_motion_flush.elapsed() >= p.motion_flush) {
            for f in outbox.take_frames() {
                let frame = session.lock().unwrap().as_mut().unwrap().seal(&f);
                write(&c.tx, &frame)?;
            }
            last_motion_flush = Instant::now();
        }
    }
}

/// In-process stand-in for the Mac (self-test only, no Bluetooth): runs the
/// real core Receiver and feeds its replies back as link events. Injections
/// are only counted.
pub fn spawn_simulated(
    events: impl Fn(LinkEvent) + Send + Sync + 'static,
    injected: Arc<std::sync::atomic::AtomicU64>,
) -> LinkHandle {
    use edgewalker_core::receiver::{Bounds, Receiver, ReceiverConfig};
    let (out_tx, out_rx) = std::sync::mpsc::channel::<Msg>();
    let stop = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        let mut r = Receiver::new(ReceiverConfig::default(), Bounds { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 });
        let t0 = Instant::now();
        events(LinkEvent::Up { peer: [9; 32], sas: 0, trusted: true, os_bonded: true, info: LinkInfo { name: "simulated".into(), ..Default::default() } });
        for m in r.set_accepting(true).reply {
            events(LinkEvent::Msg(m));
        }
        let mut ptr = (756.0, 491.0);
        while let Ok(m) = out_rx.recv() {
            let o = r.handle(m, t0.elapsed().as_millis() as u64, ptr);
            for i in &o.inject {
                if let edgewalker_core::receiver::Inject::MoveTo { x, y, .. } = i {
                    ptr = (*x, *y);
                }
            }
            injected.fetch_add(o.inject.len() as u64, Ordering::Relaxed);
            for m in o.reply {
                events(LinkEvent::Msg(m));
            }
        }
    });
    LinkHandle { out: out_tx, stop }
}
