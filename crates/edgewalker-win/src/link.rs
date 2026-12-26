//! Events from the HID link thread to the UI thread, buffer helpers, and the
//! in-process simulated device used by `selftest`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Instant;

use edgewalker_core::protocol::Msg;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};

#[derive(Debug, Clone)]
pub enum LinkEvent {
    /// The device subscribed to our input reports.
    Up { info: LinkInfo },
    /// Replies from the in-process model of the device screen (status, return edge).
    Msg(Msg),
    Down(String),
    /// A new device was bonded; remember its id.
    HidPaired(String),
    /// Paired devices: which are connected, which one gets the input.
    Hosts(Vec<HostState>),
    /// Windows logged that the adapter did not answer a command.
    AdapterTimeout,
    /// This device (id) read or wrote something, or made a new link: it is there.
    Answered(String),
    /// The adapter is there again after it was gone.
    AdapterBack,
    /// Pairing switched itself off: no device was paired in time.
    PairingTimedOut,
    /// A pairing the app started asks the user, or ended (see `pair`).
    SelfPairing(crate::pair::Notice),
    /// Changing the Bluetooth address ended (see `address`).
    AddressChange(crate::address::Notice),
    /// Windows' identity key of this device (id) is gone (see `host_key`).
    HostKeyDropped(String),
}

#[derive(Debug, Clone, Default)]
pub struct HostState {
    pub id: String,
    /// Name the device reports over Bluetooth (may be empty).
    pub bt_name: String,
    pub online: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LinkInfo {
    pub name: String,
    pub conn_interval_ms: Option<f64>,
}

pub struct LinkHandle {
    pub out: Sender<Msg>,
    pub stop: Arc<AtomicBool>,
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

/// In-process stand-in for the device (self-test only, no Bluetooth): runs the
/// core Receiver and feeds its replies back as link events. Injections are
/// only counted.
pub fn spawn_simulated(events: impl Fn(LinkEvent) + Send + Sync + 'static, injected: Arc<std::sync::atomic::AtomicU64>) -> LinkHandle {
    use edgewalker_core::receiver::{Bounds, Receiver, ReceiverConfig};
    let (out_tx, out_rx) = std::sync::mpsc::channel::<Msg>();
    let stop = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        let mut r = Receiver::new(ReceiverConfig::default(), Bounds { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 });
        let t0 = Instant::now();
        events(LinkEvent::Up { info: LinkInfo { name: "simulated".into(), ..Default::default() } });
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
