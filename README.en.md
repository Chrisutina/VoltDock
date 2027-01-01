<p align="center"><img src="icons/128x128.png" width="80" alt="VoltDock" /></p>

# VoltDock

[简体中文](README.md) · **English**

VoltDock puts the battery levels of your wireless mouse, keyboard and headphones in a small floating panel on Windows 11. Expand it to see charging status, the last reading and estimated battery life, or to control media playback without switching apps.

| Dark | Light |
| :---: | :---: |
| ![Dark compact view showing three batteries](docs/screenshots/pill-dark.png) | ![Light compact view showing three batteries](docs/screenshots/pill-light.png) |
| ![Dark overview with a charging keyboard](docs/screenshots/overview-dark.png) | ![Light overview with a charging keyboard](docs/screenshots/overview-light.png) |

The screenshots show the native Windows interface with sample data and a fixed background. The app interface is in Simplified Chinese. Device names and scan times in these examples are not compatibility or performance claims.

## Get started

[Download VoltDock 3.0.2 for Windows x64](https://github.com/Chrisutina/VoltDock/releases/download/v3.0.2/VoltDock-v3.0.2-windows-x64.zip) · [SHA-256 checksums](https://github.com/Chrisutina/VoltDock/releases/download/v3.0.2/SHA256SUMS.txt) · [All releases](https://github.com/Chrisutina/VoltDock/releases)

1. Use Windows 11 x64 with a GPU and driver that support Direct3D 11 and DirectComposition.
2. Extract the ZIP to a permanent local folder and run `VoltDock.exe`. No administrator privileges or WebView2 installation are required.
3. Click the pill to open the overview (设备总览). Manage devices under 设备管理. Use 偏好设置 to change alerts, appearance, docking and startup behavior.

**Updating:** right-click the tray icon and choose 退出 VoltDock before replacing the executable. Hiding the panel does not stop the process. Launching VoltDock again asks the existing instance to show its panel, then the new process exits. To find a hidden panel, choose 显示 / 隐藏悬浮台 in the tray menu.

[What's new in 3.0.2](docs/CHANGELOG.en.md) · [Third-party notices](THIRD-PARTY-NOTICES.txt)

## Window controls and shortcuts

Drag the pill handle or the panel title bar to reposition VoltDock. It switches to a vertical rail near the sides of the display. Choose one of five docking presets in Preferences or the tray menu to snap it back. VoltDock remembers the display and relative position.

| Action | Shortcut |
| --- | --- |
| Toggle click-through globally | `Ctrl+Shift+B` |
| Temporarily interact in click-through mode, if enabled and outside Game mode | Hold `Alt` and hover |
| Switch between Overview, Devices and Preferences | `1` / `2` / `3` or `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| Select the previous or next device in Overview | `↑` / `↓` |
| Scan now | `F5` / `Ctrl+R` |
| Undo the last device block within six seconds | `Ctrl+Z` |
| Cancel editing or collapse the panel | `Esc` |

Except for the global toggle and Alt hover, shortcuts require the expanded panel to have keyboard focus. If Windows keeps another app in the foreground, click the panel once.

VoltDock can shrink to a mini bar during full-screen games and hide during full-screen playback or presentations. These behaviors can be disabled independently. Windows media sessions do not reliably distinguish tabs in the same browser.

<details>
<summary>Preferences screenshot</summary>

<img src="docs/screenshots/settings-dark.png" width="440" alt="Battery thresholds, appearance, docking and feature switches" />

</details>

## Devices and readings

| Source | Support and limitations |
| --- | --- |
| USB receivers and HID | Logitech HID++ 2.0, selected Rongyuan / VGN 2.4 GHz devices, GameSir SAPJoy and standard HID battery interfaces |
| Bluetooth | Windows PnP properties and the BLE GATT Battery Service. Pairing a device or detecting its receiver does not guarantee a battery reading. |
| Controllers | XInput and selected Sony DualSense / DualShock 4 HID reports. A battery reported in steps is not an exact percentage. |
| Computer | Optional Windows system battery reading |
| AirPods / Beats | **Experimental, off by default.** Listens for nearby advertisements. Ambiguous matches remain unverified. Even an identical model name cannot guarantee ownership. |

- The default warning levels are 20%, 10% and 5%. Changing the first threshold adjusts the other two.
- After 60 seconds without a fresh percentage from a connected device, the compact view shows `--`. Expand the panel to check the previous reading and its age. A device that reports only charging status can still show a charging indicator.
- Battery life estimates prefer system data or consistent live samples. Learned rates and device category estimates are fallbacks, not measured runtime.
- The panel adapts to the desktop background. While charging, the main card displays a waveform and a 48-column pixel meter; secondary rows use an 18 × 2 grid. Animations respect the Windows animation setting.

## Privacy and diagnostics

Preferences and learned rates are stored in `%LOCALAPPDATA%\VoltDock\` by default. They may contain device identifiers, aliases and battery history. VoltDock can import local preferences from its earlier version. Launch at sign-in uses the current user's Windows startup entry. The adaptive theme samples desktop pixels around the window. Media features read Windows media sessions, artwork and audio output information.

Do not attach the entire configuration folder to bug reports. To run diagnostics, exit VoltDock from the tray first; the probe and the app share a scanner lock. From the repository root, run:

```powershell
cargo run --locked --bin voltdock_probe
```

The default output omits device names, vendors, VID/PID, track titles, artists, app IDs and audio output names. Append `-- --show-private` for local troubleshooting only. Check the output before sharing it.

## Build from source

The project uses Rust 2024 and declares Rust 1.92 as its minimum version. The Windows x64 build was tested with Rust 1.100.1, `x86_64-pc-windows-gnullvm` and LLVM-MinGW. Install a matching linker and Windows resource compiler. Run these commands from the repository root so Cargo loads `.cargo/config.toml`:

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --release --locked --bin VoltDock
```

The default output is `target\release\VoltDock.exe`. If `CARGO_TARGET_DIR` is set, look under its `release` folder instead. The repository includes precompiled GPUI 0.3.0 D3D11 shaders and a SHA-256 manifest. A normal build does not require `fxc.exe`.

## License

VoltDock's own code is available under the [MIT License](LICENSE). Third-party components and bundled shaders retain their respective licenses. See [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).
