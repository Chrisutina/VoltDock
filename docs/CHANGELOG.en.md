# VoltDock 3.0.2 · Windows 11 x64

[简体中文](CHANGELOG.md) · [Back to the README](../README.en.md)

Exit the old version from the tray before replacing the executable. Preferences and battery learning data remain in `%LOCALAPPDATA%\VoltDock\`.

## 3.0.2 · Keyboard focus

Opening the panel from the tray or launching VoltDock again asks Windows for foreground focus and routes keyboard input to the panel or an active alias editor. Once the window has focus, you can use the number keys, arrow keys, F5 and Esc without an extra click. If Windows declines the foreground request, click the panel once. Silent startup and background refreshes do not request foreground focus.

## Device detection and readings

- Preserve device identity and alert state when Windows PnP and BLE GATT readings share an unambiguous identifier pair. Microsoft Bluetooth mice and keyboards are no longer filtered out as host adapters.
- Do not report a precise minimum when only some batteries in a device respond. Retry a failed query sooner than a confirmed absence of a battery service.
- Expire old percentages after 60 seconds even if scans stop. A GameSir charging-only report can reset the alert cycle without making a cached percentage look current.
- Keep nearby AirPods / Beats advertisements distinct during short gaps. Name-based matching requires complete enumeration, matching models and unambiguous local audio endpoints and nearby advertisements.
- Measure the elapsed time of a full scan. Keep available readings and offer a retry if Bluetooth enumeration is incomplete.

## Window and controls

- Drag the panel freely, switch between horizontal and vertical layouts, remember positions across displays or choose one of five docking presets. Only the handle moves the vertical rail.
- Prevent a queued resize from cancelling a request to show the panel after automatic hiding.
- Improve transitions between games, full-screen video and temporary interaction. Switch tabs with number keys, navigate devices with the arrow keys and undo a device block within six seconds.
- Restore selected text when an IME composition is cancelled. Distinguish startup errors from a running instance and handle extended UNC paths correctly.
- Update the panel layout, charging waveform, pixel meters and glass appearance. Honor the Windows animation setting.

## Data protection

- Avoid overwriting unreadable, malformed or newer battery learning data.
- Hide device and media identifiers in default diagnostic output. Use `--show-private` only for local troubleshooting.
- Include third-party license texts and attribution in the distribution.
