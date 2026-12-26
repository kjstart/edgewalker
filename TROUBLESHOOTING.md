# Edgewalker — Troubleshooting

The log is `%APPDATA%\Edgewalker\edgewalker.log` (About page › *Log file*). Adapter failures are in Event Viewer › System, source `BTHUSB`; event 3 means the adapter stopped answering.

## Problems

| What you see | Likely cause | What to do |
| --- | --- | --- |
| The device shows "connected" but takes no input; Bluetooth devices on the PC lag or stop | The Bluetooth adapter hangs | USB adapter: unplug it and plug it in again. Built-in Bluetooth: restart the PC. If it comes back often, connect only one device. Edgewalker shows a notification when Windows reports that the adapter does not answer (System event log, source `BTHUSB`, event 3); a hang can start before that, without any sign. |
| The pointer does not cross to a connected device after "Bluetooth adapter not responding" | The device may be gone although Windows calls it connected, so the input stays on the PC | It opens again by itself when the device reconnects or sends something. To try at once, press the switch shortcut (`Ctrl+Alt+Space`). If the device does not react, see the first row. |
| The device does not come back after the adapter was replugged | The service is published again a few seconds after the adapter returns; the device may not notice | Turn the device's Bluetooth off and on. If that fails, restart Edgewalker. |
| A device does not reconnect after it was away for more than 2 minutes | Edgewalker stops advertising then, to spare the adapter | Push the pointer against the device's edge (advertises for up to 30 s; needs Pairing › *Advertising for offline devices* › *Smart*, the default), or click the device on the Home page (up to 2 minutes). Move away from the edge before you try again. A device reached only through another device has no edge on this PC: click it. To wait without a limit, choose *Always*. |
| You cannot type the password after the device restarted (disk-unlock or login screen), but it connects after login | Before login the device looks only for the address this PC had when they were paired, and Windows has changed it since | Switch on Pairing › *Fixed Bluetooth address*, then forget and pair the device again on both sides. If it is on already, push the pointer against the device's edge or click it on the Home page. |
| Pairing fails and the device lists this PC with a computer icon | The device pairs over classic Bluetooth instead. With a fixed address both use the same one, and this PC is visible over classic Bluetooth while the Windows Bluetooth settings window is open | Close that window, forget the PC on the device and pair again. |
| After the device restarts it shows this PC as connected, with a computer icon and no battery level, and the pointer does not cross or is slow | Windows recognizes the device by a key it stored while pairing and connects to it by itself. Some devices only use links they made themselves, and while Windows' link is up they do not make one | From 0.36.0 the app removes that key after pairing (Pairing › *Keep Windows from connecting back*, on by default): allow administrator rights when Windows asks; Bluetooth then goes off and on once. If it still happens, forget the device on both sides and pair it again in the app, which removes the key again. |
| Windows shows its own pairing notification, perhaps with a *Yes* button that cannot be clicked | Windows reports the same pairing that Edgewalker handles | Ignore it. Confirm in the Edgewalker window and on the device. |
| Edgewalker says the pairing was not confirmed in time | It waits 25 s for *Confirm*, because the device gives up soon after | Connect again on the device while pairing is on. |
| After switching *Fixed Bluetooth address*, no device connects | Paired devices still look for the old address | Forget each device in Edgewalker and the PC on the device, then pair again. |
| "Restart Bluetooth" after switching *Fixed Bluetooth address* | The setting is saved, but Windows could not restart the adapter | Turn Bluetooth off and on in Windows. If that does not help, restart the PC. |
| Reconnecting takes 2–4 s, sometimes longer | Windows advertises more slowly than a real mouse | Wait. |
| The device lists several entries for this PC | Windows also advertises its own entries | Use the one with the Bluetooth icon and a **Connect** button. |
| The device lists the PC as an audio device | The entry with the monitor icon was paired | Forget that entry on the device and pair the other one. The audio link takes radio time. |
| A new device cannot find the PC | Another device is connected | Turn Bluetooth off on the connected devices, pair, turn it on again. |
| Pairing fails, or the device is connected but not as a keyboard and mouse | Old pairing data | Forget the device in Edgewalker and every entry for the PC on the device, turn the device's Bluetooth off and on, pair again. |
| Media keys do nothing on a device paired before version 0.29 | The device may still use the old list of keys (Macs were seen to pick up the new one by themselves) | Turn the device's Bluetooth off and on. If that fails, forget the device in Edgewalker and the PC on the device, then pair again. |
| Clicks or motion are wrong after changing `pointer_mode` | macOS keeps the old report map | Forget the PC on the device and pair again. |
| A Bluetooth keyboard on the PC lags or repeats keys, or the link drops when it switches computers | The adapter hangs (see the first row), or the keyboard is also paired to the same device | Check that the devices still react. Clear the device's channel on the keyboard and forget the keyboard on the device. If the lag stays, take its batteries out and put them back. |
| The pointer on the device freezes for 5–10 s, then continues | The link dropped and was made again | Nothing if it is rare. If it is frequent, treat it as an adapter hang. |
| The pointer on the device stutters or the link drops while a Bluetooth headset's microphone is in use | The headset's voice link and the device share one adapter, which then misses most of what the device sends (see [below](#headset-microphone-in-use)) | Stop using the microphone. The voice link closes a few seconds later and the device reconnects by itself; no replugging. The next time the microphone opens it may work. If positions arrive seconds late, switch on Pairing › *Check that pointer movement arrives*. |
| The pointer does not cross to a device whose link was just dropping | The link dropped twice within 10 s, so the device counts as offline and nothing is sent to it | Wait: it opens again about 3 s after the link holds. |
| The pointer is stuck on the device | The link takes no data | Push it back past the edge, or press `Ctrl+Alt+Backspace`. |
| The window is blank or closes by itself; sharing still works | The WebView2 process ended, for example during its update | The window normally opens again by itself. If not, open it from the tray. |

## Known limits

- One display per device.
- Drags cannot cross screens.
- Media keys are passed on when Windows reports them as such. The device decides what it does with each; macOS may ignore browser and launcher keys.
- About 16 % of display frames on the device get no pointer update, against 1 % with a directly paired mouse. Windows gives no signal to align reports with the radio.
- Keys arrive about 10 ms later than from a keyboard paired to the device, sometimes 30–40 ms.
- Windows cannot disconnect a single device, choose which one reconnects, or set the advertising interval. All paired devices stay connected.
- macOS sets the link parameters (15 ms or 11.25 ms interval). The PC cannot change them (see *Tried, does not help*).
- Observed with a Realtek USB adapter (RTL8761B): with two devices connected it hung several times a day; with one device it ran for hours, but can still hang.

## Headset microphone in use

State of the investigation, 2026-12-25; **not solved**. Setup: one Realtek USB adapter (0BDA:A728) serving a Mac (LE), a headset (Classic, hands-free) and a Classic keyboard. Sources: the recorder below, the app's log and the Mac's Bluetooth log.

**What happens**

- With the microphone open, the pointer stutters in some voice links and is fine in others: about one in three of 27 with pointer traffic. The rest of that voice link is then usually bad.
- During a fault the adapter misses most packets from the Mac (81–99 % by the Mac's counters) although the signal is strong. Delivery took up to 3.7 s per packet, against about 30 ms normally.
- The link then often drops, with reason 0x28 (instant passed) or 0x08 (timeout). In most cases the Mac then reconnected again and again without a lasting link (5–31 disconnects) until the voice link closed, and was stable 2–5 s later. Once it dropped a single time and came back with the microphone still open.
- Windows reported no adapter hang in these faults.

**Timing**

- The voice link (eSCO, wideband) repeats every 7.5 ms: normally about 1.25 ms of radio time, up to about 3.75 ms with retransmissions. The Mac polls every 15 ms, exactly twice that, so both keep nearly the same offset: always clear of each other, or always colliding. At 11.25 ms the offset alternates between two places.
- macOS uses 11.25 ms while a Classic keyboard or mouse without a 15 ms sniff interval is connected to the Mac. An LE mouse connected to the Mac did not cause it. The microphone was fine at 11.25 ms, but that was too short a test, and 15 ms is often fine too.
- A collision is at most part of the cause: two voice links with almost the same estimated offset (5.4 and 5.6 ms) gave one good and one bad result, and long runs of reconnects failed although each should get a new offset. The offset is known only to about 1 ms, because a recording between Windows and the adapter does not show the voice packets on air.

**Not the cause, or no clear effect**

- Sound playing just before the microphone opens: 5 of 13 faulty, 4 of 14 without.
- Moving to the device right after the microphone opens: it was fine after 1.0 s, and links dropped with the pointer still on the PC.
- The Classic keyboard: same link in good and bad runs.
- The parameters of the voice link: the same in good and bad runs.

**What the app does about it**

- `steady` (0.33.0): a link that drops twice within 10 s gets nothing until it holds. Before, every report that failed on a dead link made Windows connect to the device by itself: 9 failures, 9 such connections and 19 disconnect commands in one episode. After: 1–2 connections and 0–4 disconnect commands. Fewer disconnects matter because an unanswered one is what adapter hangs begin with.
- Pairing › *Check that pointer movement arrives* (`confirm_delivery`, on by default since 0.34.0): one report at a time on a slow link, so no old positions pile up. The pointer then jumps, up to about once a second, instead of trailing by seconds. It does not prevent the drops. Whether its extra packets (about 7 per second while moving) have a cost for the adapter is not known; switch it off to compare.

**Open questions**

- What differs between a good and a bad voice link? This needs a radio sniffer that shows the voice packets, or the headset's signal quality during a fault.
- Do adapters with another chip do the same?
- During a fault, would pausing the advertisement between reconnects help the adapter? It would delay the recovery by some seconds.

## Record a hang

`scripts/record-bt-hang.ps1` records the Bluetooth commands and events between Windows and the adapter in the background and saves the last part as text in `target/bt-trace` when Windows reports a hang, or when you press S. It needs administrator rights. Typed keys and pairing keys are not in the text; device addresses and names are.

## Tried, does not help

- Resetting the adapter from software: it can leave Windows' Bluetooth unusable until the PC restarts. Do not add it.
- Another USB port, or stopping Windows from powering down the adapter (`scripts/set-bt-adapter-power-saving.ps1`).
- Asking the device for faster or slower link parameters: Windows reports success, nothing changes. In the recordings the adapter refuses each request (`LE_Connection_Update`, status 0x0C), so the device probably never sees it.
- Sending a report every 2 s to keep idle links alive.
- Disabling the Classic audio and serial devices Windows creates for each device (`scripts/set-classic-profiles.ps1`).
- A newer vendor driver for the RTL8761B: it contains the same firmware. On 2026-12-25 the Microsoft Update Catalog had nothing newer than 1.9.1051.3013 for USB ID 0BDA:A728.
