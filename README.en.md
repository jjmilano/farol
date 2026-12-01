# Farol

Farol is a native Windows app that controls the brightness of every display I use and reports the real battery level of my Bluetooth devices. It replaces two utilities I used to keep side by side: **Monitorian** for DDC/CI monitor brightness and **EasyBluetooth** for Bluetooth device battery.

It is written in Rust with egui/eframe, has no WebView, no account and no telemetry, and runs as a normal desktop app with a tray icon.

## Screenshots

![Farol displays tab](docs/screenshot-pantallas.png)

![Farol Bluetooth devices tab](docs/screenshot-bluetooth.png)

<!--
Screenshots to take before publishing:

1. docs/screenshot-displays.png — Displays tab at the default 780x640 window size, dark theme. Show two displays: one external monitor on DDC/CI and the internal laptop panel on WMI, with different brightness values and the backend label visible under each name.
2. docs/screenshot-bluetooth.png — Devices tab. Show one connected BLE device whose battery says "leído ahora por GATT" (read now over GATT), one classic headset whose battery says "según Windows" (according to Windows) or "sin dato" (no data), and the "Mostrar desconectados" (Show disconnected) control.
3. docs/screenshot-tray.png — The hover panel from the tray icon, with two connected devices and one brightness row per display. This is optional but it is the part people ask about.

Use 100% display scaling and a neutral desktop background so the window edges are visible.
-->

## The problem

Windows treats displays and Bluetooth devices as two unrelated settings pages, and neither page is good at the job.

- An external monitor's brightness is not exposed in Windows Settings at all. It has to go through DDC/CI, which is a monitor-side protocol with no first-party UI.
- The internal laptop panel uses a different mechanism. It does not speak DDC/CI; Windows exposes it through WMI. So "change the brightness" is two code paths with different failure modes.
- Bluetooth battery is buried inside each device card in Settings, and only while that page is open. There is no list I can glance at.
- The PnP tree keeps old nodes marked present after a device is turned off. A headset that has been off for hours can still look connected if the app trusts node presence.
- Utilities that do show a percentage often do not say whether it was read now, cached by Windows, or left over from yesterday. A wrong percentage is worse than no percentage.

I wanted one window that answers three questions without opening Settings: which displays exist and which backend each one uses, which Bluetooth devices are actually connected, and how fresh each battery reading is.

## How it works

Farol is a Rust library (`src/lib.rs`) with two binaries: `farol.exe` for the CLI and `farol-ui.exe` for the window. The UI is egui/eframe on the `glow` OpenGL renderer, so there is no browser engine in the process.

Hardware work never runs on the frame thread. `src/bin/ui.rs` starts an engine thread named `farol-engine`; the UI sends `Cmd` values over an `mpsc` channel and receives `Snapshot` values back. The window only paints the last snapshot. That matters because a DDC read costs tens of milliseconds and a GATT read can take seconds. The UI loop also floors the configured polling interval at 30 seconds (`config.poll_ms.max(30_000)`), and a manual "Actualizar" (Refresh) invalidates the Bluetooth caches before rescanning.

### Displays: DDC/CI outside, WMI inside

`src/monitor.rs` enumerates displays with `EnumDisplayDevicesW`, resolves the physical monitor interface, reads the name from EDID in the registry, and assigns a backend per display: `Ddc`, `Wmi` or `None`. The UI shows that backend instead of pretending every monitor is the same.

`src/ddc.rs` loads `dxva2.dll` at runtime with `LoadLibraryW` and `GetProcAddress`, so the build does not need an import library. It uses `GetPhysicalMonitorsFromHMONITOR`, `GetVCPFeatureAndVCPFeatureReply` and `SetVCPFeature` — the same Windows path Monitorian uses. Brightness is written using the range the monitor reports through `GetMonitorBrightness`, not an assumed 0–100. Contrast and volume are shown only if the monitor answers the corresponding DDC call; input labels come from the MCCS capability string.

`src/wmib.rs` handles the internal panel through `root\WMI`, reading `WmiMonitorBrightness` and calling `WmiSetBrightness` on `WmiMonitorBrightnessMethods`. The WMI connection is cached per thread because the COM object is not `Send`.

DDC handles are opened once per process. Re-enumerating while a write is in flight can hang a monitor driver, so re-enumeration happens only on an explicit refresh.

### Bluetooth: four sources, in order of trust

`src/bt.rs` walks the SetupAPI PnP tree, groups nodes by container so a headset with five service nodes appears once, filters out service names such as `A2DP SNK` and `Hands-Free AG`, and reads `DEVPKEY_Device_BatteryLevel` when the driver publishes it.

`src/bt_status.rs` then asks `BluetoothDevice` and `BluetoothLEDevice` for `ConnectionStatus` by address. That is the only reliable connection signal; the PnP node can stay present after the device is gone. Results are cached for 120 seconds, including failures, so a powered-off device is not polled in a tight loop.

`src/bt_diag.rs` reads the Windows association endpoint rows, which sometimes carry a battery value before GATT is tried. `src/bt_gatt.rs` connects to the standard Battery Service (`0x180F`) and reads `0x2A19` in a per-device thread with a deadline. An in-flight set prevents two reads for the same MAC, and failures are cached so the app does not hammer a sleeping device.

Classic headsets are the hard case. Windows shows their battery in Settings but does not publish it through a public API. `src/uia_battery.rs` reads the accessible name of the device card in Settings through UI Automation, opening Settings off-screen, parking it and closing it afterwards. `src/hfp.rs` and `src/bt_vendor.rs` contain probes for the Hands-Free `AT+CIND` channel and for vendor GATT services used by some Jieli-based headsets. Those are exposed through the `hfp` and `vendor` CLI subcommands for diagnosis; they are not in the normal refresh path because they are device-specific and undocumented.

`src/lib.rs::devices_with_battery` applies the precedence: driver property, Windows association endpoint, GATT, then the last value stored in `config.json` with its age attached. The UI prints the source next to the number. If none of the four sources produces a value, the row says "sin dato" (no data) instead of showing zero.

### Tray, alerts and configuration

`src/tray.rs` owns the tray icon in its own thread with a Win32 message loop. It uses `Shell_NotifyIcon` version 4 because that is the version that reports hover (`NIN_POPUPOPEN` / `NIN_POPUPCLOSE`), which drives the quick panel with connected devices and per-display `-` / `+` brightness buttons.

`src/battery_alerts.rs` sends one notification per low-battery episode and re-arms only after the device charges five points above the threshold. Values read from disk or of unknown age never trigger an alert.

`src/config.rs` stores preferences, per-display brightness and last-known battery levels in `%LOCALAPPDATA%\Farol\config.json`. `src/bin/farol.rs` exposes the same operations from the CLI: `list`, `devices`, `status --json`, `brightness`, `contrast`, `volume`, `input`, `save`, `restore`, `diag bt` and `gatt`.

## Alternatives I considered

- **Keep Monitorian and add a separate battery app.** That is the setup Farol replaces. Two tray icons, two configs and no shared notion of which device is connected was the thing I wanted to stop doing. I kept Monitorian's DDC/CI technique, not its product shape.
- **Use vendor monitor SDKs** (Dell Display Manager, LG OnScreen Control and similar). They are per-brand, install services and only cover their own hardware. DDC/CI is the one path that works across the monitors I have.
- **Use WMI for every display.** External monitors do not expose brightness through WMI. The internal panel does not speak DDC/CI. A single backend was not possible without dropping half the screens.
- **Build it as a WebView app.** There is no web content here, only two lists and some sliders. egui keeps the UI native and avoids shipping a browser runtime for it.
- **Use vendor GATT services as the main battery source.** They are undocumented, change between firmware versions and only cover some cheap headsets. They remain a diagnostic probe, not the default.
- **Read Windows Settings through UI Automation on every refresh.** It opens a Settings window and is slow. It is used only when no live source exists, and the result is clearly labelled as coming from Windows.

## Known limitations

- **Autostart is disabled, and that is deliberate.** `farol-ui.exe` was seen with one thread running for more than six minutes at roughly 100% of a core; the machine sat around 95% CPU and felt slow. Relaunching brought it back to 1–3%, so the bug is intermittent, not fixed. I moved the Startup shortcut out and have not re-enabled it. `install.ps1 -Autostart` and the installer task still exist in the source, but I do not recommend using them until the cause is found and measured. The investigation notes, including the `DeviceAssociationService` event 3503 lead, are in `AGENTS.md`.
- **Classic Bluetooth headsets still depend on Windows Settings.** The UIA path opens Settings and reads the accessible name; if Microsoft changes that page, the fallback breaks. The HFP and vendor probes are CLI diagnostics, not a supported live source.
- **A sleeping BLE device has no reading.** GATT has a deadline and failures are cached; the last known value is shown with its age, or the row says "sin dato".
- **No hot-plug detection.** Connecting a monitor requires "Actualizar"; the app does not watch for display topology changes yet.
- **No global brightness hotkeys.**
- **Contrast, volume and input depend on the monitor.** Contrast and volume appear only when the monitor answers their DDC calls; input labels come from the MCCS capability string. If a monitor does not report them, the controls are not shown.
- **The USB list is a heuristic.** It selects devices Windows marks present and removable and can omit some equipment.
- **The installer is source only.** `installer/farol.iss` compiles with Inno Setup 6.3+, but there is no signed artifact yet.
- **Windows x64 only, tested on Windows 11.** The code is tied to Win32, WMI and WinRT Bluetooth APIs.

## Build and run

Requirements: Windows 11 x64 (the machine I tested), Rust 1.88 or newer (`rust-version` in `Cargo.toml`), and the MSVC build tools. The APIs used are available on Windows 10, but I have not run the app there.

```bash
cargo build --release
```

That produces `target\release\farol.exe` and `target\release\farol-ui.exe`. Run the UI directly, or use the CLI:

```bash
farol list
farol devices
farol status --json
farol brightness 1 40
farol save
farol restore
```

To install into `%LOCALAPPDATA%\Farol` with a Start menu shortcut:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
```

Do not add `-Autostart` until the CPU issue above is closed. The Inno Setup source can be compiled separately with `iscc installer\farol.iss` after a release build.

Tests:

```bash
cargo test --lib
```

Some tests read real hardware (WMI panel brightness, DDC enumeration) and skip or return early when the machine does not expose the device. `cargo test --lib` is the useful target; there is no UI automation suite.

## What I would do next

These are planned, not done.

1. **Fix the CPU spike before anything else.** Instrument the `farol-engine` thread, reproduce the spin with the same device count, and check whether the GATT or association-endpoint path is retrying too aggressively. Target under 1–2% of one core at idle, with no sustained spikes. Only then re-enable autostart and measure it again. <!-- TODO: medir -->
2. **Hot-plug detection.** Watch `WM_DEVICECHANGE` and display topology changes so monitors and devices update without pressing "Actualizar".
3. **Global hotkeys** for brightness up/down, with a configurable step.
4. **Compile and sign the installer**, then test it on a clean Windows VM.
5. **Improve the classic-headset path.** If Windows ever exposes the HFP battery value through a documented API, replace the UI Automation fallback. Until then, keep the fallback clearly labelled.
6. **Add a small status line for source health** — how many devices answered live, how many came from cache — so a bad Bluetooth day is visible instead of silent.

## License

MIT.
