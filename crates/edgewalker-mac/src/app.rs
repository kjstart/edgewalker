use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAlert, NSApplication, NSApplicationActivationPolicy, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem};
use objc2_core_bluetooth::*;
use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSObject, NSObjectProtocol, NSString};

use edgewalker_core::config::{to_hex, Settings, TrustedPeer};
use edgewalker_core::crypto::{self, fingerprint, Identity, Session};
use edgewalker_core::protocol::{decode_all, PROTOCOL_VERSION};
use edgewalker_core::receiver::{Output, Receiver, ReceiverConfig};
use edgewalker_core::uuids;

use crate::inject::{self, Injector};

const PROP_WRITE_WITHOUT_RESPONSE: usize = 0x04;
const PROP_NOTIFY: usize = 0x10;
const PERM_READABLE: usize = 0x01;
const PERM_WRITEABLE: usize = 0x02;
const PERM_READ_ENCRYPTED: usize = 0x04;
const PERM_WRITE_ENCRYPTED: usize = 0x08;
const POWERED_ON: isize = 5;
/// No frame at all for this long while active = controller gone.
const SILENCE: Duration = Duration::from_secs(3);

fn log(s: impl AsRef<str>) {
    eprintln!("[edgewalker] {}", s.as_ref());
}

fn settings_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Library/Application Support/Edgewalker/settings.json")
}

fn cbuuid(u: u128) -> Retained<CBUUID> {
    unsafe { CBUUID::UUIDWithString(&NSString::from_str(&uuids::to_string(u))) }
}

struct Link {
    session: Session,
    central: String,
    trusted: bool,
    last_rx: Instant,
}

struct App {
    settings: Settings,
    identity: Identity,
    receiver: Receiver,
    injector: Injector,
    accept: bool,
    link: Option<Link>,
    pending_pair: Option<([u8; 32], u32)>,
    rejected: Vec<[u8; 32]>,
    notify_queue: VecDeque<Vec<u8>>,
    manager: Option<Retained<CBPeripheralManager>>,
    rx_char: Option<Retained<CBMutableCharacteristic>>,
    status_item: Option<Retained<NSStatusItem>>,
    status_line: Option<Retained<NSMenuItem>>,
    accept_item: Option<Retained<NSMenuItem>>,
    ax_item: Option<Retained<NSMenuItem>>,
    t0: Instant,
    // diagnostics (counts only, never content)
    frames_ok: u64,
    frames_bad: u64,
    frames_lost: u64,
    last_bounds_refresh: Instant,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static DELEGATE: RefCell<Option<Retained<Delegate>>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

impl App {
    fn now_ms(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    fn save(&self) {
        if let Err(e) = self.settings.save(&settings_path()) {
            log(format!("saving settings failed: {e}"));
        }
    }

    fn send_raw(&mut self, bytes: Vec<u8>) {
        self.notify_queue.push_back(bytes);
        self.flush_notify();
    }

    fn flush_notify(&mut self) {
        let (Some(m), Some(c)) = (self.manager.clone(), self.rx_char.clone()) else { return };
        while let Some(b) = self.notify_queue.front() {
            let data = NSData::with_bytes(b);
            let ok = unsafe { m.updateValue_forCharacteristic_onSubscribedCentrals(&data, &c, None) };
            if !ok {
                return; // resumed in peripheralManagerIsReadyToUpdateSubscribers
            }
            self.notify_queue.pop_front();
        }
    }

    fn apply(&mut self, o: Output) {
        for i in o.inject {
            self.injector.apply(i);
        }
        if o.reply.is_empty() {
            return;
        }
        let Some(link) = self.link.as_mut() else { return };
        let mut pt = Vec::new();
        for m in &o.reply {
            m.encode(&mut pt);
        }
        let frame = link.session.seal(&pt);
        self.send_raw(frame);
    }

    fn effective_accept(&self) -> bool {
        self.accept && self.link.as_ref().is_some_and(|l| l.trusted)
    }

    fn sync_accepting(&mut self) {
        let on = self.effective_accept();
        let o = self.receiver.set_accepting(on);
        self.apply(o);
        self.refresh_ui();
    }

    fn drop_link(&mut self, why: &str) {
        if self.link.take().is_some() {
            log(format!("link closed: {why}"));
        }
        self.notify_queue.clear();
        let o = self.receiver.on_link_down();
        self.apply(o);
        self.pending_pair = None;
        self.refresh_ui();
    }

    fn on_write(&mut self, central: String, data: Vec<u8>) {
        match data.first() {
            Some(&crypto::HELLO_TAG) => self.on_hello(central, &data),
            Some(&crypto::FRAME_TAG) => self.on_frame(&central, &data),
            _ => self.frames_bad += 1,
        }
    }

    fn on_hello(&mut self, central: String, data: &[u8]) {
        if self.link.is_some() {
            self.drop_link("new handshake");
        }
        let (session, resp) = match crypto::respond(&self.identity, PROTOCOL_VERSION, data) {
            Ok(x) => x,
            Err(e) => {
                log(format!("handshake rejected: {e:?}"));
                return;
            }
        };
        let peer = session.peer_static;
        let trusted = self.settings.trusted_key() == Some(peer);
        let sas = session.sas;
        log(format!("controller {} connected, trusted={trusted}", fingerprint(&peer)));
        self.link = Some(Link { session, central, trusted, last_rx: Instant::now() });
        self.send_raw(resp);
        if !trusted && !self.rejected.contains(&peer) {
            self.pending_pair = Some((peer, sas));
            DispatchQueue::main().exec_async(prompt_pairing);
        }
        self.sync_accepting();
    }

    fn on_frame(&mut self, central: &str, data: &[u8]) {
        let now = self.now_ms();
        let Some(link) = self.link.as_mut() else { return };
        if link.central != central {
            self.frames_bad += 1;
            return;
        }
        let opened = match link.session.open(data) {
            Ok(o) => o,
            Err(_) => {
                self.frames_bad += 1;
                return;
            }
        };
        link.last_rx = Instant::now();
        let msgs = match decode_all(&opened.plaintext) {
            Ok(m) => m,
            Err(_) => {
                self.frames_bad += 1;
                return;
            }
        };
        self.frames_ok += 1;
        if opened.lost > 0 {
            self.frames_lost += opened.lost as u64;
            let o = self.receiver.on_frames_lost();
            self.apply(o);
        }
        let was_active = self.receiver.active();
        for m in msgs {
            let o = self.receiver.handle(m, now, inject::pointer_location());
            self.apply(o);
        }
        if was_active != self.receiver.active() {
            self.refresh_ui();
        }
    }

    fn tick(&mut self) {
        let now = self.now_ms();
        let o = self.receiver.tick(now);
        self.apply(o);
        if self.link.as_ref().is_some_and(|l| l.last_rx.elapsed() > SILENCE) {
            self.drop_link("controller silent");
        }
        if self.last_bounds_refresh.elapsed() > Duration::from_secs(2) {
            self.receiver.set_bounds(inject::main_display_bounds());
            self.last_bounds_refresh = Instant::now();
        }
    }

    fn status_text(&self) -> String {
        match (&self.link, &self.pending_pair) {
            (None, _) => "Waiting for the Windows controller…".into(),
            (Some(_), Some((_, sas))) => format!("Pairing request — code {sas:06}"),
            (Some(l), None) if !l.trusted => "Connected controller is not paired".into(),
            (Some(_), None) if !self.accept => "Connected — input paused".into(),
            (Some(_), None) if self.receiver.active() => "Connected — controlling this Mac".into(),
            (Some(_), None) => "Connected — idle".into(),
        }
    }

    fn refresh_ui(&self) {
        let title = match (&self.link, self.receiver.active()) {
            (Some(_), true) => "⌨︎●",
            (Some(_), false) => "⌨︎",
            (None, _) => "⌨︎○",
        };
        if let Some(it) = &self.status_item {
            if let Some(b) = it.button(MainThreadMarker::new().unwrap()) {
                b.setTitle(&NSString::from_str(title));
            }
        }
        if let Some(i) = &self.status_line {
            i.setTitle(&NSString::from_str(&self.status_text()));
        }
        if let Some(i) = &self.accept_item {
            i.setState(if self.accept { 1 } else { 0 });
        }
        if let Some(i) = &self.ax_item {
            let t = if inject::accessibility_trusted(false) {
                "Accessibility: granted".to_string()
            } else {
                "Accessibility: NOT granted — click to request".to_string()
            };
            i.setTitle(&NSString::from_str(&t));
        }
        log(format!(
            "status: {} | frames ok={} bad={} lost={} injected={}",
            self.status_text(),
            self.frames_ok,
            self.frames_bad,
            self.frames_lost,
            self.injector.posted
        ));
    }

    fn confirm_pairing(&mut self, yes: bool) {
        let Some((peer, _)) = self.pending_pair.take() else { return };
        if yes {
            self.settings.trusted_peer = Some(TrustedPeer { name: format!("Windows {}", fingerprint(&peer)), public_key: to_hex(&peer) });
            self.save();
            if let Some(l) = self.link.as_mut() {
                if l.session.peer_static == peer {
                    l.trusted = true;
                }
            }
            log("controller paired");
        } else {
            self.rejected.push(peer);
            log("pairing rejected");
        }
        self.sync_accepting();
    }
}

fn prompt_pairing() {
    // Copy what we need, then show the modal without holding the APP borrow
    // (CoreBluetooth callbacks keep running during the modal loop).
    let Some(Some((peer, sas))) = with_app(|a| a.pending_pair) else { return };
    let mtm = MainThreadMarker::new().unwrap();
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("Allow a Windows PC to control this Mac?"));
    alert.setInformativeText(&NSString::from_str(&format!(
        "Controller {} wants to pair.\n\nOnly allow it if the Windows app shows the same code:\n\n{sas:06}\n\nPaired controllers can send keyboard and mouse input while \"Accept input\" is on.",
        fingerprint(&peer)
    )));
    alert.addButtonWithTitle(&NSString::from_str("Codes match — Pair"));
    alert.addButtonWithTitle(&NSString::from_str("Reject"));
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    let r = alert.runModal();
    let yes = r == 1000; // NSAlertFirstButtonReturn
    with_app(|a| {
        if a.pending_pair.map(|p| p.0) == Some(peer) {
            a.confirm_pairing(yes);
        }
    });
}

fn add_service(m: &CBPeripheralManager, encrypt: bool) {
    unsafe {
        let tx = CBMutableCharacteristic::initWithType_properties_value_permissions(
            CBMutableCharacteristic::alloc(),
            &cbuuid(uuids::TX),
            CBCharacteristicProperties(PROP_WRITE_WITHOUT_RESPONSE),
            None,
            CBAttributePermissions(if encrypt { PERM_WRITE_ENCRYPTED } else { PERM_WRITEABLE }),
        );
        let rx = CBMutableCharacteristic::initWithType_properties_value_permissions(
            CBMutableCharacteristic::alloc(),
            &cbuuid(uuids::RX),
            CBCharacteristicProperties(PROP_NOTIFY),
            None,
            CBAttributePermissions(if encrypt { PERM_READ_ENCRYPTED } else { PERM_READABLE }),
        );
        let svc = CBMutableService::initWithType_primary(CBMutableService::alloc(), &cbuuid(uuids::SERVICE), true);
        let chars: Retained<NSArray<CBCharacteristic>> =
            NSArray::from_retained_slice(&[Retained::into_super(tx.clone()), Retained::into_super(rx.clone())]);
        svc.setCharacteristics(Some(&chars));
        m.removeAllServices();
        m.addService(&svc);
        with_app(|a| a.rx_char = Some(rx));
    }
}

fn start_advertising(m: &CBPeripheralManager) {
    unsafe {
        let uuids_arr: Retained<NSArray<CBUUID>> = NSArray::from_retained_slice(&[cbuuid(uuids::SERVICE)]);
        let name = NSString::from_str("Edgewalker");
        let keys: [&NSString; 2] = [CBAdvertisementDataServiceUUIDsKey, CBAdvertisementDataLocalNameKey];
        let vals: [Retained<AnyObject>; 2] = [Retained::cast_unchecked(uuids_arr), Retained::cast_unchecked(name)];
        let dict = NSDictionary::from_retained_objects(&keys, &vals);
        m.startAdvertising(Some(&dict));
    }
}

fn central_id(c: &CBCentral) -> String {
    unsafe { c.identifier().UUIDString().to_string() }
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "EdgewalkerReceiverDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl CBPeripheralManagerDelegate for Delegate {
        #[unsafe(method(peripheralManagerDidUpdateState:))]
        fn did_update_state(&self, m: &CBPeripheralManager) {
            let state = unsafe { m.state() }.0;
            log(format!("Bluetooth state {state} (5 = powered on)"));
            if state == POWERED_ON {
                let enc = with_app(|a| a.settings.require_ble_encryption).unwrap_or(false);
                add_service(m, enc);
            } else {
                with_app(|a| a.drop_link("Bluetooth not powered on"));
            }
        }

        #[unsafe(method(peripheralManager:didAddService:error:))]
        fn did_add_service(&self, m: &CBPeripheralManager, _s: &CBService, error: Option<&NSError>) {
            if let Some(e) = error {
                log(format!("addService failed: {}", e.localizedDescription()));
                return;
            }
            start_advertising(m);
        }

        #[unsafe(method(peripheralManagerDidStartAdvertising:error:))]
        fn did_start_advertising(&self, _m: &CBPeripheralManager, error: Option<&NSError>) {
            match error {
                Some(e) => log(format!("advertising failed: {}", e.localizedDescription())),
                None => log("advertising Edgewalker service"),
            }
        }

        #[unsafe(method(peripheralManager:central:didSubscribeToCharacteristic:))]
        fn did_subscribe(&self, m: &CBPeripheralManager, c: &CBCentral, _ch: &CBCharacteristic) {
            unsafe { m.setDesiredConnectionLatency_forCentral(CBPeripheralManagerConnectionLatency::Low, c) };
            log(format!("central subscribed, max notify length {}", unsafe { c.maximumUpdateValueLength() }));
        }

        #[unsafe(method(peripheralManager:central:didUnsubscribeFromCharacteristic:))]
        fn did_unsubscribe(&self, _m: &CBPeripheralManager, c: &CBCentral, _ch: &CBCharacteristic) {
            let id = central_id(c);
            with_app(|a| {
                if a.link.as_ref().is_some_and(|l| l.central == id) {
                    a.drop_link("central unsubscribed / disconnected");
                }
            });
        }

        #[unsafe(method(peripheralManager:didReceiveWriteRequests:))]
        fn did_receive_writes(&self, _m: &CBPeripheralManager, requests: &NSArray<CBATTRequest>) {
            let tx = cbuuid(uuids::TX);
            for r in requests.iter() {
                unsafe {
                    if !r.characteristic().UUID().isEqual(Some(&tx)) {
                        continue;
                    }
                    let Some(v) = r.value() else { continue };
                    let data = v.to_vec();
                    let id = central_id(&r.central());
                    with_app(|a| a.on_write(id, data));
                }
            }
        }

        #[unsafe(method(peripheralManagerIsReadyToUpdateSubscribers:))]
        fn ready_to_update(&self, _m: &CBPeripheralManager) {
            with_app(|a| a.flush_notify());
        }
    }

    impl Delegate {
        #[unsafe(method(toggleAccept:))]
        fn toggle_accept(&self, _sender: Option<&AnyObject>) {
            with_app(|a| {
                a.accept = !a.accept;
                log(if a.accept { "accepting input" } else { "input paused" });
                a.sync_accepting();
            });
        }

        #[unsafe(method(forgetPeer:))]
        fn forget_peer(&self, _sender: Option<&AnyObject>) {
            with_app(|a| {
                a.settings.trusted_peer = None;
                a.save();
                if let Some(l) = a.link.as_mut() {
                    l.trusted = false;
                }
                a.sync_accepting();
                log("paired controller forgotten");
            });
        }

        #[unsafe(method(requestAccessibility:))]
        fn request_accessibility(&self, _sender: Option<&AnyObject>) {
            inject::accessibility_trusted(true);
            with_app(|a| a.refresh_ui());
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            with_app(|a| {
                let o = a.receiver.on_link_down();
                a.apply(o);
            });
            std::process::exit(0);
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn menu_item(mtm: MainThreadMarker, title: &str, action: Option<Sel>, target: &Delegate) -> Retained<NSMenuItem> {
    let it = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), action, &NSString::from_str(""))
    };
    if action.is_some() {
        unsafe { it.setTarget(Some(target)) };
    }
    it
}

pub fn main() {
    let mtm = MainThreadMarker::new().expect("must run on the main thread");
    let path = settings_path();
    let mut settings = match Settings::load(&path) {
        Ok(s) => s,
        Err(e) => {
            log(format!("settings unreadable ({e}); using defaults"));
            Settings::default()
        }
    };
    let identity = settings.identity();
    let _ = settings.save(&path);
    let paused = std::env::args().any(|a| a == "--paused");
    let mut injector = Injector::new();
    injector.invert_wheel = settings.invert_wheel;
    let receiver = Receiver::new(
        ReceiverConfig { scale: settings.pointer_scale, ..ReceiverConfig::default() },
        inject::main_display_bounds(),
    );
    log(format!("Edgewalker receiver {} — identity {}", edgewalker_core::APP_VERSION, fingerprint(&identity.public())));
    if !inject::accessibility_trusted(true) {
        log("Accessibility permission missing: input cannot be injected until granted (System Settings › Privacy & Security › Accessibility)");
    }
    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            settings,
            identity,
            receiver,
            injector,
            accept: !paused,
            link: None,
            pending_pair: None,
            rejected: Vec::new(),
            notify_queue: VecDeque::new(),
            manager: None,
            rx_char: None,
            status_item: None,
            status_line: None,
            accept_item: None,
            ax_item: None,
            t0: Instant::now(),
            frames_ok: 0,
            frames_bad: 0,
            frames_lost: 0,
            last_bounds_refresh: Instant::now(),
        })
    });

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = Delegate::new(mtm);

    // Menu bar UI
    {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let head = menu_item(mtm, &format!("Edgewalker Receiver {}", edgewalker_core::APP_VERSION), None, &delegate);
        head.setEnabled(false);
        menu.addItem(&head);
        let status = menu_item(mtm, "Starting…", None, &delegate);
        status.setEnabled(false);
        menu.addItem(&status);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let accept = menu_item(mtm, "Accept input from paired PC", Some(sel!(toggleAccept:)), &delegate);
        menu.addItem(&accept);
        menu.addItem(&menu_item(mtm, "Forget paired PC", Some(sel!(forgetPeer:)), &delegate));
        let ax = menu_item(mtm, "Accessibility", Some(sel!(requestAccessibility:)), &delegate);
        menu.addItem(&ax);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&menu_item(mtm, "Quit Edgewalker", Some(sel!(quit:)), &delegate));
        item.setMenu(Some(&menu));
        with_app(|a| {
            a.status_item = Some(item);
            a.status_line = Some(status);
            a.accept_item = Some(accept);
            a.ax_item = Some(ax);
            a.refresh_ui();
        });
    }

    // Bluetooth peripheral on the main queue.
    let manager = unsafe {
        CBPeripheralManager::initWithDelegate_queue(CBPeripheralManager::alloc(), Some(ProtocolObject::from_ref(&*delegate)), None)
    };
    with_app(|a| a.manager = Some(manager));
    DELEGATE.with(|d| *d.borrow_mut() = Some(delegate));

    // Watchdog / housekeeping tick, executed on the main queue.
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(100));
        DispatchQueue::main().exec_async(|| {
            with_app(|a| a.tick());
        });
    });

    app.run();
}
