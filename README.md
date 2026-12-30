# Edgewalker

**English** · [中文](#中文)

Share the keyboard and mouse of a Windows PC over Bluetooth with most devices that accept a Bluetooth keyboard and mouse.

![Edgewalker](https://www.alvinliu.com/wp-content/uploads/2026/12/Edgewalker_eng.png)

The PC presents itself as an ordinary Bluetooth keyboard and mouse, so **nothing is installed on the other device**. Push the pointer past the edge of the screen to control it; push it back to return.

- Bluetooth only: no Wi-Fi or other network
- No driver, nothing to install on the other device
- Works with any keyboard and mouse on the PC, wired or 2.4 GHz wireless: a keyboard that cannot connect to a phone by itself can type on it
- Several devices at once, arranged like displays
- Volume, play/pause and track keys work on the device too
- English and Simplified Chinese, following the Windows display language

Only keyboard and mouse are shared: no clipboard, files, screen or audio.

The name: an edgewalker walks between two worlds.

## Install

Download the installer or the portable zip from [Releases](https://github.com/kjstart/edgewalker/releases).

Needs Windows 10 or 11 with a Bluetooth LE adapter that can act as a peripheral, and the Microsoft Edge WebView2 Runtime (part of Windows 11).

**Before you install:** a Bluetooth adapter can hang while it serves other devices. Seen so far with one USB adapter (Realtek RTL8761B), more often with two devices connected; built-in adapters have not been tested enough to say. A hang also stops the PC's own Bluetooth keyboard, mouse and headphones. A USB adapter works again after replugging; with built-in Bluetooth, expect to restart the PC. Edgewalker warns you when Windows reports it.

**Bluetooth headsets:** a headset on the same adapter competes with the paired devices while its microphone is in use, and the pointer, the link and possibly the headset's own audio suffer. Edgewalker therefore pauses sharing for that time (Pairing page, on by default). So far this kept the audio clean in one real call, which is not proof. A headset with its own USB receiver is not affected.

## Pair a Mac

To type a device's startup password from this PC (for example at a Mac's disk-unlock screen), first switch on Pairing › *Fixed Bluetooth address* ([more](#a-device-that-restarts-and-waits-for-its-password)); later it means pairing again.

1. Start Edgewalker. It lives in the notification area; with nothing paired it opens on the Pairing page.
2. On the Mac: System Settings › Bluetooth › *Nearby Devices*, and connect to the entry with this PC's name that has a **Connect** button and the Bluetooth icon — not the one with a monitor icon.
3. Edgewalker shows a number. If the Mac shows the same one, click *Confirm* in Edgewalker and confirm on the Mac, within 25 s. Ignore a pairing notification from Windows.
4. If macOS opens Keyboard Setup Assistant, close it.
5. Name the Mac on the Pairing page, then set its display size on the Pointer page (System Settings › Displays shows it).

After that it connects by itself. When a device dropped while you were not using it, or has been away for more than 2 minutes, push the pointer against its edge or click it on the Home page; it reconnects within a few seconds.

### A device that restarts and waits for its password

Before login, for example at the disk-unlock screen of a Mac, a device looks for a keyboard only at the Bluetooth address it had when it was paired. Windows changes that address regularly. To type the password from this PC:

1. Switch on Pairing › *Fixed Bluetooth address* and allow administrator rights. Bluetooth restarts; all Bluetooth devices drop for a few seconds.
2. If devices are paired already: click *Forget* for each, forget this PC on the device, and pair again. Keep the Windows Bluetooth settings window closed while pairing.
3. At the password screen the device reconnects by itself, or after you push the pointer against its edge or click it on the Home page.

With a fixed address, nearby devices can recognise this PC. Switching it off restores the Windows default and needs a new pairing too. It is a Windows setting: switch it off before you uninstall Edgewalker if you do not want to keep it.

## Other devices

Tested with Macs and an iPhone. Other devices that accept a Bluetooth keyboard and mouse can be paired the same way.

An iPhone works: typing as it is, and the pointer once *AssistiveTouch* is on (Settings › Accessibility › Touch). Set its display size on the Pointer page: the “i” button there lists the models. While the PC is connected, the iPhone does not show its on-screen keyboard.

## Use

| Action | How |
| --- | --- |
| Go to the other device | Push the pointer past the edge where it sits |
| Come back | Push the pointer back past the facing edge |
| Switch without the mouse | `Ctrl+Alt+Space` |
| All input back to this PC, pause sharing | `Ctrl+Alt+Backspace` |
| Open the window | Click the tray icon |
| Pause / resume | Home › *Share keyboard and mouse* |
| Start with Windows | Home › *Start with Windows* |
| Reconnect a device that dropped while idle or was away for more than 2 minutes | Push the pointer against its edge, or click it on Home |
| How long this PC waits for an offline device | Pairing › *Advertising for offline devices*: *Smart* (up to 2 minutes after a drop while in use; otherwise up to 30 s whenever the pointer touches the device's edge, so that a sleeping device stays asleep), *Always* (more work for the Bluetooth adapter) or *Up to 2 min*. It ends 10 s after every paired device is connected |
| Type the password of a restarted device | Pairing › *Fixed Bluetooth address* ([how](#a-device-that-restarts-and-waits-for-its-password)) |
| Arrange the screens | Home: drag a device to where it sits on your desk |
| Keep the pointer off a device that stays connected | Home: drag it away from the other screens; drag it back to use it again |
| Limit where the pointer crosses | Home: drag an end of a yellow line; double-click it to restore |
| Alt/Win as ⌘/⌥ | Keyboard page |
| Change the shortcuts | Keyboard page › *Change* |
| Pointer speed, scrolling direction, display size | Pointer page, per device |

Holding a key or mouse button while switching releases it on the old device; drags cannot cross screens.

## Settings file

`%APPDATA%\Edgewalker\settings.json` holds everything the window sets, except *Start with Windows* and *Fixed Bluetooth address*, which are Windows settings.

## Limits

- One display per device.
- The other device lists the PC as a computer named after it.
- Pointer updates are a little less even than from a mouse paired directly.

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

---

# 中文

[English](#edgewalker) · **中文**

通过蓝牙，让大部分支持蓝牙键鼠的设备共用 Windows 电脑的键盘和鼠标。

这台电脑对外就是一个普通的蓝牙键盘和鼠标，所以**对方设备上不用安装任何东西**。把指针推出屏幕边缘就能控制对方，推回来就回到这台电脑。

- 只用蓝牙：不需要 Wi-Fi 或其他网络
- 免驱动，对方设备上不装任何软件
- 电脑上接的任何键盘和鼠标都能用，有线或 2.4G 无线均可：本身连不了手机的键盘，也能在手机上打字
- 可同时连接多台设备，像排列显示器一样摆放
- 界面支持中文和英文，跟随 Windows 显示语言

只共享键盘和鼠标：不共享剪贴板、文件、屏幕和声音。

名字的来由：Edgewalker，行走在两个世界之间的人。

## 安装

在 [Releases](https://github.com/kjstart/edgewalker/releases) 下载安装包或绿色版压缩包。

需要 Windows 10 或 11、一个能作为外设工作的低功耗蓝牙适配器，以及 Microsoft Edge WebView2 运行时（Windows 11 自带）。

**安装前请注意：** 蓝牙适配器在为其他设备服务时可能卡死。目前在一款 USB 适配器（Realtek RTL8761B）上遇到过，同时连两台设备时更常见；电脑自带的蓝牙测试得还不够，无法下结论。卡死时，这台电脑自己的蓝牙键盘、鼠标和耳机也会失灵。USB 适配器拔下重插即可恢复；自带的蓝牙可能需要重启电脑。Windows 报告卡死时，Edgewalker 会提醒你。

**蓝牙耳机：** 耳机和已配对设备共用一个适配器时，麦克风一打开就会互相抢占，指针、连接，可能还有耳机的声音都会受影响。因此麦克风使用期间 Edgewalker 会暂停共享（配对页，默认打开）。目前只在一次实际通话中验证过声音正常，还不能算定论。用自带 USB 接收器的耳机不受影响。

## 配对 Mac

如果要用这台电脑输入设备的启动密码（例如 Mac 的磁盘解锁界面），请先打开“配对”页 ›“固定蓝牙地址”（[说明](#设备重启后等待输入密码)）；以后再打开就要重新配对。

1. 启动 Edgewalker。它常驻在通知区域；还没有配对设备时会直接打开“配对”页。
2. 在 Mac 上打开 系统设置 › 蓝牙 ›“附近的设备”，连接名称是这台电脑、带**“连接”按钮**和蓝牙图标的那一项，不要选带显示器图标的那一项。
3. Edgewalker 会显示一个数字。如果与 Mac 上的相同，在 25 秒内点击 Edgewalker 里的“确认”，并在 Mac 上确认。Windows 的配对通知不用理会。
4. 如果 macOS 弹出“键盘设置助理”，关掉它。
5. 在“配对”页给这台 Mac 起个名字，再到“指针”页填它的显示器尺寸（Mac 的 系统设置 › 显示器 里能看到）。

之后它会自动连接。设备在闲置时掉线，或离开超过 2 分钟后，把指针推到它那一侧的边界，或在主页点击它，几秒内就会重连。

### 设备重启后等待输入密码

登录之前（例如 Mac 的磁盘解锁界面），设备只会按配对时的蓝牙地址寻找键盘，而 Windows 会定期更换这个地址。要用这台电脑输入密码：

1. 打开“配对”页 ›“固定蓝牙地址”，并允许管理员权限。蓝牙会重启，所有蓝牙设备会断开几秒。
2. 如果已有配对的设备：逐台点击“移除”，在设备上忽略这台电脑，然后重新配对。配对时请关闭 Windows 的蓝牙设置窗口。
3. 在密码界面，设备会自动重连；没有连上时，把指针推到它的边界，或在主页点击它。

使用固定地址后，附近的设备能认出这台电脑。关闭后恢复 Windows 默认，同样需要重新配对。这是一项 Windows 设置：如果不想保留，请在卸载 Edgewalker 之前关闭。

## 其他设备

在 Mac 和 iPhone 上测试过。其他支持蓝牙键鼠的设备，可以用同样的方法配对。

iPhone 可以用：打字直接可用；打开“辅助触控”（设置 › 辅助功能 › 触控）后指针也可用。在“指针”页填它的屏幕尺寸：点那里的“i”按钮，按机型选。这台电脑连着的时候，iPhone 不会弹出屏幕键盘。

## 使用

| 操作 | 方法 |
| --- | --- |
| 切到对方设备 | 把指针推出它所在那一侧的屏幕边缘 |
| 切回来 | 把指针从相对的那条边推回来 |
| 不用鼠标切换 | `Ctrl+Alt+Space` |
| 所有输入回到这台电脑并暂停共享 | `Ctrl+Alt+Backspace` |
| 打开窗口 | 点击托盘图标 |
| 暂停 / 恢复 | 主页 ›“共享键盘和鼠标” |
| 开机时启动 | 主页 ›“开机时启动” |
| 重连闲置时掉线或离开超过 2 分钟的设备 | 把指针推到它的边界，或在主页点击它 |
| 等待离线设备多久 | “配对”页 ›“设备掉线后的广播”：“智能”（使用中掉线时最多 2 分钟；其余情况在指针碰到设备边界时广播最多 30 秒，不会吵醒休眠的设备）、“持续”（蓝牙适配器负担更重）或“最多 2 分钟”。所有已配对的设备都连上 10 秒后停止 |
| 为重启的设备输入密码 | “配对”页 ›“固定蓝牙地址”（[方法](#设备重启后等待输入密码)） |
| 排列屏幕 | 主页：把设备拖到它在桌上的实际位置 |
| 限制指针通过的范围 | 主页：拖动黄线的一端；双击恢复 |
| Alt/Win 用作 ⌘/⌥ | “键盘”页 |
| 修改快捷键 | “键盘”页 ›“更改” |
| 指针速度、滚动方向、显示器尺寸 | “指针”页，每台设备单独设置 |

切换时按住的按键或鼠标键会在原来的设备上松开；拖动不能跨屏幕。

## 设置文件

窗口里的设置保存在 `%APPDATA%\Edgewalker\settings.json`；“开机时启动”和“固定蓝牙地址”除外，它们是 Windows 的设置。

## 限制

- 每台设备只支持一个显示器。
- 对方设备会把这台电脑显示成一台以它命名的电脑。
- 指针刷新比直接配对的鼠标略不均匀。

## 遇到问题

已知问题和解决办法见 [TROUBLESHOOTING.md](TROUBLESHOOTING.md)（英文）。日志在 `%APPDATA%\Edgewalker\edgewalker.log`（“关于”页 ›“日志文件”），其中不记录你输入的内容。

## 构建

需要 Rust（MSVC 工具链）和 Windows SDK：

```powershell
cargo build --release -p edgewalker-win
```

```powershell
cargo test -p edgewalker-core -p edgewalker-win
```

设计说明：[ARCHITECTURE.md](ARCHITECTURE.md)（英文）。

## 许可证

MIT，见 [LICENSE](LICENSE)。© 2026 Alvin Liu · https://www.alvinliu.com
