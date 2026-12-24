# Edgewalker — Troubleshooting

The log is `%APPDATA%\Edgewalker\edgewalker.log` (About page › *Log file*). Adapter failures are in Event Viewer › System, source `BTHUSB`; event 3 means the adapter stopped answering.

## Problems

| What you see | Likely cause | What to do |
| --- | --- | --- |
| The device shows "connected" but takes no input; Bluetooth devices on the PC lag or stop | The Bluetooth adapter hangs | Unplug the adapter and plug it in again. If it comes back often, connect only one device or use another adapter. Edgewalker shows a notification when Windows reports that the adapter does not answer; the Windows System event log (source `BTHUSB`, event 3) records each occurrence. |
| The device does not come back after the adapter was replugged | The service is published again a few seconds after the adapter returns; the device may not notice | Turn the device's Bluetooth off and on. If that fails, restart Edgewalker. |
| Reconnecting takes 2–4 s, sometimes longer | Windows advertises more slowly than a real mouse | Wait. |
| The device lists several entries for this PC | Windows also advertises its own entries | Use the one with the Bluetooth icon and a **Connect** button. |
| The device lists the PC as an audio device | The entry with the monitor icon was paired | Forget that entry on the device and pair the other one. The audio link takes radio time. |
| A new device cannot find the PC | Another device is connected | Turn Bluetooth off on the connected devices, pair, turn it on again. |
| Pairing fails, or the device is connected but not as a keyboard and mouse | Old pairing data | Forget the device in Edgewalker and every entry for the PC on the device, turn the device's Bluetooth off and on, pair again. |
| Media keys do nothing on a device paired before version 0.29 | The device may still use the old list of keys (Macs were seen to pick up the new one by themselves) | Turn the device's Bluetooth off and on. If that fails, forget the device in Edgewalker and the PC on the device, then pair again. |
| Clicks or motion are wrong after changing `pointer_mode` | macOS keeps the old report map | Forget the PC on the device and pair again. |
| A Bluetooth keyboard on the PC lags or repeats keys, or the link drops when it switches computers | The keyboard is also paired to the same device | Clear the device's channel on the keyboard and forget the keyboard on the device. If the lag stays, take its batteries out and put them back. |
| The pointer on the device freezes for 5–10 s, then continues | The link dropped and was made again | Nothing if it is rare. If it is frequent, treat it as an adapter hang. |
| The pointer is stuck on the device | The link takes no data | Push it back past the edge, or press `Ctrl+Alt+Backspace`. |
| The window is blank or closes by itself; sharing still works | The WebView2 process ended, for example during its update | The window normally opens again by itself. If not, open it from the tray. |

## Known limits

- One display per device.
- Drags cannot cross screens.
- Media keys are passed on when Windows reports them as such. The device decides what it does with each; macOS may ignore browser and launcher keys.
- About 16 % of display frames on the device get no pointer update, against 1 % with a directly paired mouse. Windows gives no signal to align reports with the radio.
- Keys arrive about 10 ms later than from a keyboard paired to the device, sometimes 30–40 ms.
- Windows cannot disconnect a single device, choose which one reconnects, or set the advertising interval. All paired devices stay connected.
- macOS sets the link parameters (15 ms or 11.25 ms interval) and ignores requests to change them.
- Observed with a Realtek USB adapter (RTL8761B): with two devices connected it hung several times a day; with one device it ran for hours, but can still hang.

## Tried, does not help

- Resetting the adapter from software: it can leave Windows' Bluetooth unusable until the PC restarts. Do not add it.
- Another USB port, or stopping Windows from powering down the adapter (`scripts/set-bt-adapter-power-saving.ps1`).
- Asking the device for faster or slower link parameters: Windows reports success, nothing changes.
- Sending a report every 2 s to keep idle links alive.
- Disabling the Classic audio and serial devices Windows creates for each device (`scripts/set-classic-profiles.ps1`).
- A newer vendor driver for the RTL8761B: it contains the same firmware.
