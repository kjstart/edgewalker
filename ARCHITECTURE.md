# Edgewalker — Architecture

The PC is a Bluetooth LE HID-over-GATT peripheral. The device pairs with it like any Bluetooth keyboard and mouse; nothing is installed on the device.

## Components

`edgewalker-core`: no platform code, unit-tested.

- `router`: decides whether input stays on the PC or goes to a device; edge switching, hotkeys.
- `receiver`: model of the device screen; tracks the pointer and detects the return edge.
- `protocol`: in-process messages between the two.
- `layout`: screen arrangement. `hid`: report map and reports. `keymap`: key codes. `config`: settings.

`edgewalker-win`: `edgewalker.exe`.

- `app`: keyboard and mouse hooks, cursor, tray. `ui`: WebView2 window (`ui/index.html`, compiled in, no network).
- `hogp`: GATT server and pacing, on its own thread. `recovery`: when to publish the service again. `radio`: was the Bluetooth radio switched off?
- `delivery`: does pointer movement arrive (`confirm_delivery`, on by default, switched on the Pairing page)? The battery level is an indication the device must answer; it travels behind the pointer reports, so an overdue answer shows a clogged link, which completed notifications do not. Pointer reports then wait and only the latest position follows, one report per answer until three answers in a row take less than 150 ms. The indication is published even when this is off. A device that never answers is not asked again.
- `headset`: while a program records from a Bluetooth hands-free microphone (capture endpoint with an active audio session, enumerated by BTHHFENUM or in the device container of a paired Bluetooth device, which covers sound drivers that take the call audio over; looked at every 500 ms, free after 3 s), every device counts as offline and the advertisement is quiet (`pause_for_headset`).
- `steady`: a device whose link drops twice within 10 s counts as offline until the link has held for 2 s (plus the 1 s debounce). Reports sent to a link that is down fail and make Windows connect to the device by itself, which adds duplicate links and disconnects on a struggling adapter.
- `classic`: switches off the classic services Windows sets up for a newly paired device (`disable_classic_services`, on by default).
- `address`: the fixed Bluetooth address (below).
- `link`: events from the HID thread. `i18n`: languages. `config`, `logfile`: files in `%APPDATA%\Edgewalker`.
- `selftest`: runs the hooks against a simulated device. It moves the real cursor.

## Data path

Hook → `Router` → HID thread → `Receiver` (device screen model) → `HidState` (report) → GATT notification → device.

- Pointer positions are absolute, so the model stays exact while only the PC moves the device's pointer. When the model reaches an exit edge, the router moves the pointer to the PC or the next device.
- The default `absolute_only` report map has no relative mouse: macOS ignores buttons in absolute reports when there is one.
- Media keys have no usable scancode: they are recognized by virtual key and sent in their own Consumer report (`keymap::media`). A device that does not subscribe to it gets the volume keys as keyboard usages.
- The link is encrypted and bonded. Only paired devices are served, and only the one with the pointer gets reports.
- While a device has the pointer, the Windows cursor is parked and hidden. A held button blocks crossing. Held keys are released on the old computer when switching.

## Screen layout

- The PC and each device are rectangles in one plane. Two screens connect where their edges touch and overlap.
- A device that touches no chain of screens to the PC is out of reach (`Layout::detached`): it stays paired and connected, but neither an edge nor the switch shortcut leads to it.
- A crossing between two devices can be switched off (`seam_cuts`); any crossing can be shortened (`seam_ranges`). Both are dropped when the screens no longer touch.
- Router and device model both use `Layout::crossing`, so they agree on where the pointer may leave.

## Pacing and watchdog

- Windows reports a notification as complete when it is queued, not when it is sent. Sending faster than the link drains builds an invisible backlog.
- Pointer reports go out on a fixed period, never faster than 15 ms or the connection interval, with at most one in flight. Links with peripheral latency above 0 are capped at 30/s; slow completions stretch the period up to 3×.
- Keys and buttons are sent at once.
- On a new link, pointer reports wait until macOS has set its parameters, at most 5 s.
- `keep_paused` pauses pointer reports when one is outstanding for 3 s, or when slow completions last. One slow report never pauses. A probe goes out every 500 ms while the mouse moves; one fast completion resumes.
- While reports wait, motion still moves the model, so the pointer can always come back.

## Recovery

- Device disconnects, session locks or PC sleeps: input returns to the PC and held keys are released. A locked PC keeps the input until it is unlocked.
- Adapter unplugged or missing at start: the service is published again when an adapter is there, with retries after 1 to 10 s. The app never resets the adapter to repair it: that made things worse. (Only the fixed-address switch restarts it, when the user asks, and removing a host's identity key switches the radio off and on once.)
- Bluetooth switched off and on, by the user in Windows or by the app: the adapter stays and Windows goes on reporting the advertisement as started, but after a short time nothing is advertised any more. So `radio` watches the radio's state: when it goes off, the service is taken down, and 1 s after it is on again it is published again as after a lost adapter.
- Adapter hangs: often the only sign is an entry in the Windows System event log, so `adapter_watch` subscribes to it and the app warns the user.
- After such an entry Windows can call a dead link connected, and notifications to it still complete. The router then takes the input back and holds every connected device (`Input::AdapterSilent`): the pointer does not cross to it until it reconnects, reads or writes something, or the switch hotkey is pressed. This only listens; asking the device made hangs worse.
- The advertisement is made quiet, neither connectable nor discoverable, whenever nobody needs it (`advertise`). It is not stopped: that would withdraw the service from the connected devices.
  - Every paired device connected for 10 s (`QUIET_AFTER`) and pairing off: quiet, in every mode below.
  - A paired device offline: advertised for up to 2 minutes (`RECONNECT_TIME`), then quiet. The 2 minutes start at the start of the app, when a paired device goes offline (in `smart` only if a device was in use, below), when a new device was paired, when the user clicks an offline device on the Home page, when the fixed address was switched or the radio was restarted, when the service comes back after it was lost together with a device, and when the setting below changes to or from `always`. Time the PC sleeps or has no adapter does not count.
  - `offline_advertising` (Pairing page): `smart`, the default, adds the edge and leaves idle devices alone; `timed` does neither; `always` has no limit.
  - In use (`smart`): a device had the pointer and keyboard within the last 60 s (`IN_USE_TIME`). A device that drops while idle may have gone to sleep, and to a sleeping device the advertisement of its keyboard means that a key was pressed: it connects and wakes up, again and again. A real keyboard advertises only when it is touched. An advertisement that runs already goes on.
  - The edge: when the pointer reaches the part of a PC edge where it would cross to an offline device, it is advertised for up to 30 s (`EDGE_TIME`), unless the advertisement runs already; touching again does not prolong it. The router finds this in the same check as a crossing and reports it once per touch (`Action::OfflineTouched`); outside the mouse hook the app passes the device to the HID thread. Not while dragging, paused or locked. Only edges of the PC count: a device behind another one needs the click.
  - Nothing else starts the reconnect advertisement.
  - Pairing mode advertises for its own 120 s.
  - If a connected device is lost within 5 s of going quiet, the advertisement stays normal until the adapter is replugged or the app restarts, also beyond the 2 minutes.
  - After an adapter is replugged the service is published with a normal advertisement and goes quiet again at once if the 2 minutes were over.
  - `advertise_when_connected: true` in the settings file switches all of this off.
- Windows removes a hook: input returns to the PC and the hooks are installed again.
- The window's browser process exits: the window is made again, or only closed if that happens twice within 30 s.
- After a crash, the next start restores the system cursors.

## Pairing

- In pairing mode the PC starts the pairing (`pair`): when an unpaired device connects over Bluetooth LE, the app calls `PairWithProtectionLevelAsync` with encryption and authentication. With the fixed address some devices do not start it themselves, and Windows' own pairing window makes the PC discoverable over classic Bluetooth, which the device may then pair with instead.
- The trigger is a `DeviceWatcher` on Windows' connected LE devices, asked without an inquiry. It runs only in pairing mode. Devices that were connected before are left alone.
- Nothing is accepted without the user: the window shows the number and waits up to 25 s (`CLICK_WAIT`; the device gives up after about 30 s). Cancel, closing the window, the time limit or switching pairing off refuses. The click goes from the window through `pair::answer` to the thread that holds Windows' request open. A number that has to be typed on the device is only shown. The number is never logged.
- When the app's attempt fails, the reason is logged and Windows' own pairing remains possible.

## Fixed Bluetooth address

- Windows advertises from a random address that changes about every 15 minutes and at a restart. A bonded device resolves it once its system runs, but the disk-unlock screen of a Mac connects a keyboard only at the address it had when it was paired.
- Pairing › *Fixed Bluetooth address* sets the DWORD `LEPrivacyMode` to 0 under `HKLM\SYSTEM\CurrentControlSet\Services\BTHPORT\Parameters`; the PC then advertises from the adapter's own address. Off deletes the value, which is absent by default. The registry is the only record of the switch; `settings.json` does not have it.
- The value is not documented by Microsoft. It was found by experiment and verified on Windows 11 build 26300 only; other builds may ignore it.
- Writing it needs administrator rights, so the app starts itself with `runas` and `--fixed-address on|off`. That instance writes the value, restarts every present device with the Bluetooth port driver's interface (`pnputil /restart-device`), and reports with its exit code. Nothing else in the app restarts the adapter.
- With no device paired and the switch off, the Pairing page advises once per run to switch it on first.
- Paired devices know the old address: after a change in either direction they must be paired again.
- The advertisement then shares its address with the PC's classic Bluetooth. While the Windows Bluetooth settings window is open the PC is also visible there, and a device may try to pair over classic and fail. The Pairing page shows a hint.
- With the fixed address a Bluetooth LE pairing also gives both sides a classic Bluetooth key (cross-transport key derivation). The app has no use for it and removes Windows' classic pairing with the device 3 s after a pairing, and once per run when a paired device connects (`drop_classic_pairing`); the Bluetooth LE pairing stays. This alone does not cure "connected but nothing works" (next section).

## Windows connecting out to a device

- Symptom: after a host restarts and reaches its desktop, the app shows it as connected, the host shows this PC as connected without a battery level, and nothing works until the adapter is plugged in again.
- Cause (HCI traces, two hosts): Windows connects out to a paired host by itself when the link drops while an ATT exchange it started is unanswered. The delivery check is such an exchange (an indication). A host that leaves its disk-unlock screen drops the link it made there and makes a new one within a second; Windows' own attempt runs into it, Windows cancels, and from then on the adapter sends no data on the new link.
- Control: check on, pointer moving while the host left the unlock screen: Windows' attempt 17 ms after the drop, then the dead link. Check off, or with the rule below: no attempt, the new link works.
- Rule (`CHECK_AFTER` in `hogp`): no delivery check on a link younger than 60 s, and a check still unanswered when its host drops or re-makes the link is withdrawn.
- Not the cause: Windows' stored identity key (IRK) of the host. 0.36.0-0.36.1 removed it and switched the radio off and on; a host whose key was absent failed the same way, so 1.0.0 removed that step.
- Do not switch the Bluetooth radio off and on to recover a link in this state: it left Windows without Bluetooth until the PC was restarted. Plugging the adapter in again recovers it.
- A host's own "Connect" button for this PC uses classic Bluetooth, which the app does not offer: the host then reports an error and may delete its pairing. Hosts reconnect over Bluetooth LE by themselves; switching Bluetooth off and on at the host makes it try again.

## Languages

English and Simplified Chinese. `language` is `auto` (the Windows display language), `en` or `zh`. Window texts are in the `TEXT` table of `ui/index.html`, tray and message texts in `i18n.rs`. The log and command line are English.
