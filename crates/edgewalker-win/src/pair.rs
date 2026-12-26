//! The app pairs a new device itself while pairing mode is on. With the fixed
//! address some devices connect but do not start the pairing themselves, and
//! Windows' own pairing window makes the PC visible over classic Bluetooth,
//! which the device may then pair with instead.
//!
//! The trigger is Windows' list of connected Bluetooth LE devices: nothing in
//! the HID service fires before the link is encrypted. The list is asked for
//! without an inquiry, so the adapter does not scan for it.
//!
//! The user confirms in the window: the handler of Windows' request keeps it
//! open (deferral) and waits for `answer`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::Ref;
use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothLEDevice};
use windows::Devices::Enumeration::*;
use windows::Foundation::TypedEventHandler;

use crate::hogp::{addr_tail, hlog, wait_for, PAIRING};
use crate::link::LinkEvent;

/// Longer than the 30 s after which a device gives up by itself.
const PAIR_WAIT: Duration = Duration::from_secs(60);

/// How long the user has to click. The device gives up after about 30 s.
const CLICK_WAIT: Duration = Duration::from_secs(25);

/// What the app should do about a pairing in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// The user has to see the window: a question or a number to type.
    Ask,
    /// Nothing is asked any more.
    Done,
    /// Nobody clicked in time.
    Expired,
}

/// The request the window shows.
#[derive(Debug)]
struct Request {
    no: u64,
    device: String,
    /// Never logged. Empty when there is none to compare.
    number: String,
    /// Takes the click; None when there is nothing to click.
    answer: Option<Sender<bool>>,
}
static REQUEST: Mutex<Option<Request>> = Mutex::new(None);

/// A request as the window needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub no: u64,
    pub number: String,
    /// The user decides here; otherwise the number has to be typed on the device.
    pub click: bool,
}

pub fn shown() -> Option<Shown> {
    REQUEST.lock().ok()?.as_ref().map(|r| Shown { no: r.no, number: r.number.clone(), click: r.answer.is_some() })
}

/// The user clicked in the window, on request `no`.
pub fn answer(no: u64, yes: bool) {
    answer_in(&REQUEST, Some(no), yes);
}

/// The window was closed: a request waiting for a click is refused.
pub fn window_closed() {
    answer_in(&REQUEST, None, false);
}

/// `no`: only this request, so a late click cannot answer the next one.
fn answer_in(slot: &Mutex<Option<Request>>, no: Option<u64>, yes: bool) {
    let Ok(mut g) = slot.lock() else { return };
    if g.as_ref().is_some_and(|r| r.answer.is_some() && no.is_none_or(|n| n == r.no)) {
        if let Some(tx) = g.take().and_then(|r| r.answer) {
            let _ = tx.send(yes);
        }
    }
}

/// False when another device's request is shown.
fn put(slot: &Mutex<Option<Request>>, r: Request) -> bool {
    slot.lock().is_ok_and(|mut g| {
        let free = g.as_ref().is_none_or(|o| o.device == r.device);
        if free {
            *g = Some(r);
        }
        free
    })
}

/// Take back the request of `device`. A handler still waiting for the click
/// sees its sender gone.
fn withdraw(slot: &Mutex<Option<Request>>, device: &str) {
    if let Ok(mut g) = slot.lock() {
        if g.as_ref().is_some_and(|r| r.device == device) {
            *g = None;
        }
    }
}

/// What a kind of request needs from the user here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    Click,
    /// Only the number, which is typed on the device.
    Show,
    Unsupported,
}

fn need(kind: DevicePairingKinds) -> Need {
    match kind {
        DevicePairingKinds::ConfirmOnly | DevicePairingKinds::ConfirmPinMatch => Need::Click,
        DevicePairingKinds::DisplayPin => Need::Show,
        _ => Need::Unsupported,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Confirmed,
    Cancelled,
    Expired,
    /// Pairing mode was switched off.
    Off,
    /// The attempt ended before the click, for example the device left.
    Ended,
}

/// Wait for the click. Only `Confirmed` accepts.
fn verdict(clicks: &Receiver<bool>, limit: Duration, pairing: impl Fn() -> bool) -> Verdict {
    let until = Instant::now() + limit;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match clicks.recv_timeout(left.min(Duration::from_millis(100))) {
            _ if !pairing() => return Verdict::Off,
            Ok(true) => return Verdict::Confirmed,
            Ok(false) => return Verdict::Cancelled,
            Err(RecvTimeoutError::Disconnected) => return Verdict::Ended,
            Err(RecvTimeoutError::Timeout) if left.is_zero() => return Verdict::Expired,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

type Ev = Arc<dyn Fn(LinkEvent) + Send + Sync>;

/// Devices being paired now (ids): one attempt at a time for each.
static BUSY: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn claim(busy: &Mutex<Vec<String>>, id: &str) -> bool {
    busy.lock().is_ok_and(|mut b| {
        let free = !b.iter().any(|x| x == id);
        if free {
            b.push(id.into());
        }
        free
    })
}

/// A pairing is in progress; pairing mode does not time out under it.
pub fn busy() -> bool {
    BUSY.lock().is_ok_and(|b| !b.is_empty())
}

fn release(busy: &Mutex<Vec<String>>, id: &str) {
    if let Ok(mut b) = busy.lock() {
        b.retain(|x| x != id);
    }
}

/// Watches for new connections while pairing mode is on.
#[derive(Default)]
pub struct SelfPair {
    on: bool,
    watcher: Option<DeviceWatcher>,
}

impl SelfPair {
    /// Called on every pass of the link loop.
    pub fn follow(&mut self, pairing: bool, ev: &Ev) {
        if pairing == self.on {
            return;
        }
        self.on = pairing;
        self.stop();
        if pairing {
            match watch(ev) {
                Ok(w) => self.watcher = Some(w),
                Err(e) => hlog(&format!("self-pairing: cannot watch for connections: {e}")),
            }
        }
    }

    fn stop(&mut self) {
        if let Some(w) = self.watcher.take() {
            let _ = w.Stop();
        }
    }
}

impl Drop for SelfPair {
    fn drop(&mut self) {
        self.stop();
    }
}

fn watch(ev: &Ev) -> windows::core::Result<DeviceWatcher> {
    let selector = BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(BluetoothConnectionStatus::Connected)?;
    let w = DeviceInformation::CreateWatcherAqsFilter(&selector)?;
    // Devices listed before the enumeration ends were connected already. They
    // may be anything this PC uses, so only later ones are paired.
    let listed = Arc::new(AtomicBool::new(false));
    let (done, ev) = (listed.clone(), ev.clone());
    w.Added(&TypedEventHandler::new(move |_, d: Ref<DeviceInformation>| {
        if let Some(d) = d.as_ref() {
            connected(d.clone(), listed.load(Ordering::SeqCst), ev.clone());
        }
        Ok(())
    }))?;
    // Windows reports changes only when all three handlers are there.
    w.Updated(&TypedEventHandler::new(|_, _: Ref<DeviceInformationUpdate>| Ok(())))?;
    w.Removed(&TypedEventHandler::new(|_, d: Ref<DeviceInformationUpdate>| {
        if let Some(d) = d.as_ref() {
            hlog(&format!("self-pairing: {} disconnected", addr_tail(&d.Id()?.to_string())));
        }
        Ok(())
    }))?;
    w.EnumerationCompleted(&TypedEventHandler::new(move |_, _| {
        done.store(true, Ordering::SeqCst);
        hlog("self-pairing: ready, waiting for a new connection");
        Ok(())
    }))?;
    w.Start()?;
    Ok(w)
}

fn connected(d: DeviceInformation, new: bool, ev: Ev) {
    let seen = Instant::now();
    let Ok(id) = d.Id().map(|i| i.to_string()) else { return };
    let pairing = d.Pairing();
    let paired = pairing.as_ref().ok().and_then(|p| p.IsPaired().ok());
    let can = pairing.as_ref().ok().and_then(|p| p.CanPair().ok());
    let tail = addr_tail(&id).to_string();
    hlog(&format!("self-pairing: {tail} {}; paired {paired:?}, can pair {can:?}", if new { "connected" } else { "was connected before, left alone" }));
    if !new || paired != Some(false) || !PAIRING.load(Ordering::SeqCst) {
        return;
    }
    if !claim(&BUSY, &id) {
        hlog(&format!("self-pairing: {tail} is being paired already"));
        return;
    }
    std::thread::spawn(move || {
        match pair(&d, &id, seen, &ev) {
            Ok((status, level)) => hlog(&format!("self-pairing: {tail} result {} ({}), protection used {}, {} ms after the connection", status.0, status_name(status), level.0, seen.elapsed().as_millis())),
            Err(e) => hlog(&format!("self-pairing: {tail} FAILED with an error, {} ms after the connection: {e}", seen.elapsed().as_millis())),
        }
        withdraw(&REQUEST, &id);
        ev(LinkEvent::SelfPairing(Notice::Done));
        release(&BUSY, &id);
    });
}

/// One attempt. If it fails nothing is undone or refused, so Windows' own
/// pairing stays possible.
fn pair(d: &DeviceInformation, id: &str, seen: Instant, ev: &Ev) -> windows::core::Result<(DevicePairingResultStatus, DevicePairingProtectionLevel)> {
    let custom = d.Pairing()?.Custom()?;
    let tail = addr_tail(id);
    let (id, ev) = (id.to_string(), ev.clone());
    let token = custom.PairingRequested(&TypedEventHandler::new(move |_, a: Ref<DevicePairingRequestedEventArgs>| {
        match a.as_ref() {
            Some(a) => requested(a, &id, seen, &ev),
            None => Ok(()),
        }
    }))?;
    let kinds = DevicePairingKinds::ConfirmOnly | DevicePairingKinds::DisplayPin | DevicePairingKinds::ProvidePin | DevicePairingKinds::ConfirmPinMatch;
    let level = DevicePairingProtectionLevel::EncryptionAndAuthentication;
    let r = custom.PairWithProtectionLevelAsync(kinds, level).and_then(|op| {
        hlog(&format!("self-pairing: {tail} PairAsync started, protection asked {}, {} ms after the connection", level.0, seen.elapsed().as_millis()));
        let r = wait_for(op.clone(), PAIR_WAIT);
        if r.is_err() {
            let _ = op.Cancel();
        }
        r
    });
    let _ = custom.RemovePairingRequested(token);
    let r = r?;
    Ok((r.Status()?, r.ProtectionLevelUsed()?))
}

/// Windows asks how to go on with the pairing. Not accepting refuses it.
fn requested(a: &DevicePairingRequestedEventArgs, id: &str, seen: Instant, ev: &Ev) -> windows::core::Result<()> {
    let tail = addr_tail(id).to_string();
    let kind = a.PairingKind()?;
    let number = a.Pin().map(|p| p.to_string()).unwrap_or_default();
    hlog(&format!("self-pairing: {tail} asks for {} ({}), number present: {}, {} ms after the connection", kind.0, kind_name(kind), !number.is_empty(), seen.elapsed().as_millis()));
    if !PAIRING.load(Ordering::SeqCst) {
        hlog("self-pairing: pairing mode is off by now; not accepted");
        return Ok(());
    }
    let need = need(kind);
    if need == Need::Unsupported {
        hlog("self-pairing: this kind is not supported; not accepted");
        return Ok(());
    }
    static NO: AtomicU64 = AtomicU64::new(1);
    let (tx, clicks) = channel();
    let r = Request { no: NO.fetch_add(1, Ordering::Relaxed), device: id.into(), number, answer: (need == Need::Click).then_some(tx) };
    if !put(&REQUEST, r) {
        hlog("self-pairing: another device is being confirmed; not accepted");
        return Ok(());
    }
    if need == Need::Show {
        ev(LinkEvent::SelfPairing(Notice::Ask));
        return a.Accept();
    }
    // The handler must return; the deferral keeps the request open meanwhile.
    let deferral = match a.GetDeferral() {
        Ok(d) => d,
        Err(e) => {
            withdraw(&REQUEST, id);
            return Err(e);
        }
    };
    ev(LinkEvent::SelfPairing(Notice::Ask));
    let (a, id, ev) = (a.clone(), id.to_string(), ev.clone());
    std::thread::spawn(move || {
        let v = verdict(&clicks, CLICK_WAIT, || PAIRING.load(Ordering::SeqCst));
        let accepted = (v == Verdict::Confirmed).then(|| a.Accept());
        hlog(&format!("self-pairing: {tail} answer {v:?}, accept {accepted:?}, {} ms after the connection", seen.elapsed().as_millis()));
        // After `Ended` a new request may be there already.
        if v != Verdict::Ended {
            withdraw(&REQUEST, &id);
        }
        let _ = deferral.Complete();
        ev(LinkEvent::SelfPairing(if v == Verdict::Expired { Notice::Expired } else { Notice::Done }));
    });
    Ok(())
}

fn kind_name(k: DevicePairingKinds) -> &'static str {
    match k {
        DevicePairingKinds::ConfirmOnly => "ConfirmOnly",
        DevicePairingKinds::DisplayPin => "DisplayPin",
        DevicePairingKinds::ProvidePin => "ProvidePin",
        DevicePairingKinds::ConfirmPinMatch => "ConfirmPinMatch",
        _ => "other",
    }
}

fn status_name(s: DevicePairingResultStatus) -> &'static str {
    const NAMES: [&str; 20] = [
        "Paired", "NotReadyToPair", "NotPaired", "AlreadyPaired", "ConnectionRejected", "TooManyConnections", "HardwareFailure",
        "AuthenticationTimeout", "AuthenticationNotAllowed", "AuthenticationFailure", "NoSupportedProfiles", "ProtectionLevelCouldNotBeMet",
        "AccessDenied", "InvalidCeremonyData", "PairingCanceled", "OperationAlreadyInProgress", "RequiredHandlerNotRegistered",
        "RejectedByHandler", "RemoteDeviceHasAssociation", "Failed",
    ];
    usize::try_from(s.0).ok().and_then(|i| NAMES.get(i)).copied().unwrap_or("?")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_attempt_at_a_time_for_each_device() {
        let busy = Mutex::new(Vec::new());
        assert!(claim(&busy, "a"));
        assert!(!claim(&busy, "a"));
        assert!(claim(&busy, "b"));
        release(&busy, "a");
        assert!(claim(&busy, "a"));
    }

    #[test]
    fn only_a_number_to_type_needs_no_click() {
        assert_eq!(need(DevicePairingKinds::ConfirmOnly), Need::Click);
        assert_eq!(need(DevicePairingKinds::ConfirmPinMatch), Need::Click);
        assert_eq!(need(DevicePairingKinds::DisplayPin), Need::Show);
        assert_eq!(need(DevicePairingKinds::ProvidePin), Need::Unsupported);
        assert_eq!(need(DevicePairingKinds::None), Need::Unsupported);
    }

    fn request(no: u64, device: &str) -> (Request, Receiver<bool>) {
        let (tx, rx) = channel();
        (Request { no, device: device.into(), number: "1".into(), answer: Some(tx) }, rx)
    }

    #[test]
    fn only_the_click_accepts() {
        let ms = Duration::from_millis;
        let slot = Mutex::new(None);
        for (yes, want) in [(true, Verdict::Confirmed), (false, Verdict::Cancelled)] {
            let (r, rx) = request(1, "a");
            assert!(put(&slot, r));
            answer_in(&slot, Some(1), yes);
            assert_eq!(verdict(&rx, ms(1000), || true), want);
            assert!(slot.lock().unwrap().is_none(), "answered once");
        }
        // nobody clicks
        let (_r, rx) = request(2, "a");
        assert_eq!(verdict(&rx, ms(20), || true), Verdict::Expired);
        // a click that comes with pairing mode off does not count
        let (r, rx) = request(3, "a");
        r.answer.as_ref().unwrap().send(true).unwrap();
        assert_eq!(verdict(&rx, ms(1000), || false), Verdict::Off);
        // the device left
        let (r, rx) = request(4, "a");
        assert!(put(&slot, r));
        withdraw(&slot, "a");
        assert_eq!(verdict(&rx, ms(1000), || true), Verdict::Ended);
        assert!(CLICK_WAIT < Duration::from_secs(30) && CLICK_WAIT < PAIR_WAIT);
    }

    #[test]
    fn a_click_answers_only_the_request_it_was_made_for() {
        let slot = Mutex::new(None);
        let (r, rx) = request(7, "a");
        assert!(put(&slot, r));
        answer_in(&slot, Some(6), true);
        assert!(rx.try_recv().is_err(), "late click on an older request");
        let (other, _rx) = request(8, "b");
        assert!(!put(&slot, other), "one question at a time");
        withdraw(&slot, "b");
        assert!(slot.lock().unwrap().is_some(), "another device's attempt ended");
        answer_in(&slot, None, false);
        assert_eq!(rx.try_recv(), Ok(false), "closing the window refuses");
        // closing the window does not end a pairing that waits for the device
        *slot.lock().unwrap() = Some(Request { no: 9, device: "a".into(), number: "1".into(), answer: None });
        answer_in(&slot, None, false);
        assert!(slot.lock().unwrap().is_some());
    }

    #[test]
    fn status_names_match_the_codes() {
        assert_eq!(status_name(DevicePairingResultStatus::Paired), "Paired");
        assert_eq!(status_name(DevicePairingResultStatus::ProtectionLevelCouldNotBeMet), "ProtectionLevelCouldNotBeMet");
        assert_eq!(status_name(DevicePairingResultStatus::OperationAlreadyInProgress), "OperationAlreadyInProgress");
        assert_eq!(status_name(DevicePairingResultStatus::Failed), "Failed");
        assert_eq!(status_name(DevicePairingResultStatus(99)), "?");
    }

    /// The connected-devices query must not make the adapter scan.
    #[test]
    fn the_watch_does_not_scan() {
        let s = BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(BluetoothConnectionStatus::Connected).unwrap();
        assert!(s.to_string().contains("IssueInquiry:=System.StructuredQueryType.Boolean#False"), "{s}");
    }
}
