# Edgewalker — Troubleshooting

The log is `%APPDATA%\Edgewalker\edgewalker.log` (About page › *Log file*). Adapter failures are in Event Viewer › System, source `BTHUSB`; event 3 means the adapter stopped answering.

## Problems

| What you see | Likely cause | What to do |
| --- | --- | --- |
| The Mac shows "connected" but takes no input; Bluetooth devices on the PC lag or stop | The Bluetooth adapter hangs | Unplug the adapter and plug it in again. If it comes back often, connect only one Mac or use another adapter. |
| The Mac does not come back after the adapter was replugged | The service is published again a few seconds after the adapter returns; the Mac may not notice | Turn the Mac's Bluetooth off and on. If that fails, restart Edgewalker. |
| Reconnecting takes 2–4 s, sometimes longer | Windows advertises more slowly than a real mouse | Wait. |
| The Mac lists several entries for this PC | Windows also advertises its own entries | Use the one with the Bluetooth icon and a **Connect** button. |
| The PC appears on the Mac as an audio device | The entry with the monitor icon was paired | Forget that entry on the Mac and pair the other one. The audio link takes radio time. |
| A new Mac cannot find the PC | Another Mac is connected | Turn Bluetooth off on the connected Macs, pair, turn it on again. |
| Pairing fails, or the Mac is connected but not as a keyboard and mouse | Old pairing data | Forget the Mac in Edgewalker and every entry for the PC on the Mac, turn the Mac's Bluetooth off and on, pair again. |
| Clicks or motion are wrong after changing `pointer_mode` | macOS keeps the old report map | Forget the PC on the Mac and pair again. |
| A Bluetooth keyboard on the PC lags or repeats keys, or the link drops when it switches computers | The keyboard is also paired to the same Mac | Clear the Mac's channel on the keyboard and forget the keyboard on the Mac. If the lag stays, take its batteries out and put them back. |
| The pointer on the Mac freezes for 5–10 s, then continues | The link dropped and was made again | Nothing if it is rare. If it is frequent, treat it as an adapter hang. |
| The pointer is stuck on the Mac | The link takes no data | Push it back past the edge, or press `Ctrl+Alt+Backspace`. |
| The window is blank or closes by itself; sharing still works | The WebView2 process ended, for example during its update | The window normally opens again by itself. If not, open it from the tray. |

## Known limits

- One display per Mac.
- The Windows lock screen, UAC prompts and secure input are not captured. Drags cannot cross screens.
- About 16 % of display frames on the Mac get no pointer update, against 1 % with a directly paired mouse. Windows gives no signal to align reports with the radio.
- Keys arrive about 10 ms later than from a keyboard paired to the Mac, sometimes 30–40 ms.
- Windows cannot disconnect a single Mac, choose which one reconnects, or set the advertising interval. All paired Macs stay connected.
- macOS sets the link parameters (15 ms or 11.25 ms interval) and ignores requests to change them.
- Observed with a Realtek USB adapter (RTL8761B): with two Macs connected it hung several times a day; with one Mac it ran for hours, but can still hang.

## Tried, does not help

- Resetting the adapter from software: it can leave Windows' Bluetooth unusable until the PC restarts. Do not add it.
- Another USB port, or stopping Windows from powering down the adapter (`scripts/set-bt-adapter-power-saving.ps1`).
- Asking the Mac for faster or slower link parameters: Windows reports success, nothing changes.
- Sending a report every 2 s to keep idle links alive.
- Disabling the Classic audio and serial devices Windows creates for each Mac (`scripts/set-classic-profiles.ps1`).
- A newer vendor driver for the RTL8761B: it contains the same firmware.
