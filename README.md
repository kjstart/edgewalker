# Edgewalker

Share the keyboard and mouse of a Windows PC with a Mac over Bluetooth.

The PC presents itself to the Mac as an ordinary Bluetooth keyboard and mouse, so **nothing is installed on the Mac**. Push the pointer past the edge of the screen to control the Mac; push it back to return.

- Bluetooth only: no Wi-Fi or other network
- No driver, nothing to install on the Mac
- Several Macs at once, arranged like displays
- English and Simplified Chinese, following the Windows display language

Only keyboard and mouse are shared: no clipboard, files, screen or audio.

The name: an edgewalker walks between two worlds.

## Install

Download the installer or the portable zip from [Releases](https://github.com/kjstart/edgewalker/releases).

Needs Windows 10 or 11 with a Bluetooth LE adapter that can act as a peripheral (`edgewalker-probe.exe` tells you), and the Microsoft Edge WebView2 Runtime (part of Windows 11).

## Pair a Mac

1. Start Edgewalker. It lives in the notification area; with nothing paired it opens on the Pairing page.
2. On the Mac: System Settings › Bluetooth › *Nearby Devices*, and connect to the entry with this PC's name that has a **Connect** button and the Bluetooth icon — not the one with a monitor icon.
3. If macOS opens Keyboard Setup Assistant, close it.
4. Name the Mac on the Pairing page, then set its display size on the Pointer page (System Settings › Displays shows it).

After that the Mac connects by itself whenever Edgewalker runs.

## Use

| Action | How |
| --- | --- |
| Go to the Mac | Push the pointer past the edge where the Mac sits |
| Come back | Push the pointer back past the facing edge |
| Switch without the mouse | `Ctrl+Alt+Space` |
| All input back to this PC, pause sharing | `Ctrl+Alt+Backspace` |
| Open the window | Click the tray icon |
| Pause / resume | Home › *Share keyboard and mouse* |
| Start with Windows | Home › *Start with Windows* |
| Arrange the computers | Home: drag a Mac to where it sits on your desk |
| Limit where the pointer crosses | Home: drag an end of a yellow line; double-click it to restore |
| Alt/Win as ⌘/⌥ | Keyboard page |
| Change the shortcuts | Keyboard page › *Change* |
| Pointer speed, scrolling direction, display size | Pointer page, per computer |

Holding a key or mouse button while switching releases it on the old computer; drags cannot cross screens.

## Settings file

`%APPDATA%\Edgewalker\settings.json` holds everything the window sets. `language` (`auto` | `en` | `zh`) is only set there.

## Limits

- One display per Mac.
- The Mac lists the PC as a computer named after it.
- The Windows lock screen, UAC prompts and secure input are not captured.
- Pointer updates are a little less even than from a mouse paired directly to the Mac.

## Problems

[TROUBLESHOOTING.md](TROUBLESHOOTING.md) lists known problems and fixes. The log is at `%APPDATA%\Edgewalker\edgewalker.log` (About page › *Log file*); it never contains what you type.

## Build

Rust (MSVC toolchain) and the Windows SDK:

```powershell
cargo build --release -p edgewalker-win
```

```powershell
cargo test -p edgewalker-core -p edgewalker-win
```

Design: [ARCHITECTURE.md](ARCHITECTURE.md).

## License

MIT — see [LICENSE](LICENSE). © 2026 Alvin Liu · https://www.alvinliu.com
