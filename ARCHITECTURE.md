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
- `hogp`: GATT server and pacing, on its own thread. `recovery`: when to publish the service again.
- `delivery`: does pointer movement arrive (`confirm_delivery`, on by default, switched on the Pairing page)? The battery level is an indication the device must answer; it travels behind the pointer reports, so an overdue answer shows a clogged link, which completed notifications do not. Pointer reports then wait and only the latest position follows, one report per answer until three answers in a row take less than 150 ms. The indication is published even when this is off. A device that never answers is not asked again.
- `steady`: a device whose link drops twice within 10 s counts as offline until the link has held for 2 s (plus the 1 s debounce). Reports sent to a link that is down fail and make Windows connect to the device by itself, which adds duplicate links and disconnects on a struggling adapter.
- `classic`: switches off the classic services Windows sets up for a newly paired device (`disable_classic_services`, on by default).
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
- Adapter unplugged or missing at start: the service is published again when an adapter is there, with retries after 1 to 10 s. The app never resets the adapter: that made things worse.
- Adapter hangs: often the only sign is an entry in the Windows System event log, so `adapter_watch` subscribes to it and the app warns the user.
- After such an entry Windows can call a dead link connected, and notifications to it still complete. The router then takes the input back and holds every connected device (`Input::AdapterSilent`): the pointer does not cross to it until it reconnects, reads or writes something, or the switch hotkey is pressed. This only listens; asking the device made hangs worse.
- While every paired device is connected and pairing is off, the advertisement is neither connectable nor discoverable (`advertise`); `advertise_when_connected: true` in the settings file keeps it on.
- Windows removes a hook: input returns to the PC and the hooks are installed again.
- The window's browser process exits: the window is made again, or only closed if that happens twice within 30 s.
- After a crash, the next start restores the system cursors.

## Languages

English and Simplified Chinese. `language` is `auto` (the Windows display language), `en` or `zh`. Window texts are in the `TEXT` table of `ui/index.html`, tray and message texts in `i18n.rs`. The log and command line are English.
