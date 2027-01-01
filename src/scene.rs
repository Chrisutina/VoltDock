//! Orthogonal 4-Axis Scene, Visibility, Input/Ghost, and Persistent Native OS Notification Engine.
//! - Uses `DWMWA_EXTENDED_FRAME_BOUNDS` + `IsZoomed` + `GWL_STYLE` (`WS_CAPTION | WS_THICKFRAME`)
//!   so maximized desktop/browser windows on auto-hide taskbar (`rcWork == rcMonitor`) are NEVER
//!   misclassified as fullscreen Cinema or Game!
//! - Explicitly filters Windows 11 shell/IME/clipboard/wallpaper overlays (`TextInputHost.exe`,
//!   `SearchHost.exe`, `StartMenuExperienceHost.exe`, `wallpaper*.exe`, etc.) so typing or opening
//!   system popups NEVER shrinks VoltDock into a Mini capsule!
//! - Splits browsers (Cinema only when borderless fullscreen AND playing their own media) from dedicated
//!   video players (Cinema whenever borderless fullscreen) and desktop/work apps (always Desktop).

use crate::model::{
    HudVisibility, InputMode, MediaSnapshot, MediaStatus, SceneKind, SceneSnapshot, UserPreferences,
};

#[derive(Debug, Clone, Default)]
pub struct ForegroundProbe {
    pub fullscreen_on_hud_monitor: bool,
    pub d3d_exclusive_game: bool,
    /// Global Windows Presentation Settings (`QUNS_PRESENTATION_MODE`), independent of monitor.
    pub presentation_mode: bool,
    /// Windows `QUNS_QUIET_TIME` (quiet hours / post-OOBE quiet state).
    pub quiet_hours: bool,
    pub process_name: String,
    /// Current SMTC app from the same snapshot as MediaStatus, not a cached foreground property.
    pub media_app_id: String,
    /// Optional raw WinRT SMTC AUMID for MSIX / vendor-prefixed browser ownership matching.
    pub media_raw_aumid: String,
    pub window_class: String,
    pub foreground_hwnd: isize,
    pub is_maximized: bool,
    pub has_window_frame: bool,
    pub covers_monitor: bool,
    pub covers_over_taskbar: bool,
    pub is_system_overlay: bool,
    pub is_cloaked: bool,
    pub cursor_over_hud_with_alt: bool,
    /// True when VoltDock's own HWND currently holds foreground focus (P2-08).
    pub self_focused: bool,
}

impl ForegroundProbe {
    /// Keep the actual playback state for the music controls, even when the playing
    /// app is unrelated to the foreground window and must not trigger Cinema.
    pub(crate) fn sync_playback(&mut self, media: &MediaSnapshot) -> MediaStatus {
        if self.fullscreen_on_hud_monitor && media.status == MediaStatus::Playing {
            self.media_app_id.clone_from(&media.app_id);
            self.media_raw_aumid.clone_from(&media.raw_aumid);
        } else {
            self.media_app_id.clear();
            self.media_raw_aumid.clear();
        }
        media.status
    }
}

/// Web browsers: only enter `Cinema` when genuinely borderless fullscreen (`!is_maximized`,
/// no `WS_CAPTION | WS_THICKFRAME`) AND media is actively playing (e.g. YouTube/Bilibili video).
/// Maximized browsers or silent F11 reading stay `Desktop`!
const BROWSER_PROCS: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "arc.exe",
    "zen.exe",
    "floorp.exe",
    "waterfox.exe",
    "360chrome.exe",
    "360chromex.exe",
    "qqbrowser.exe",
    "quark.exe",
    "centbrowser.exe",
    "browser.exe",
];

/// Dedicated media / video players: true borderless fullscreen enters `Cinema` even if paused.
const DEDICATED_VIDEO_PROCS: &[&str] = &[
    "potplayermini64.exe",
    "potplayermini.exe",
    "mpv.exe",
    "mpvnet.exe",
    "vlc.exe",
    "mpc-hc64.exe",
    "mpc-be64.exe",
    "mpc-hc.exe",
    "bilibili.exe",
    "iqiyi.exe",
    "youku.exe",
    "qqlive.exe",
    "netflix.exe",
    "wmplayer.exe",
    "video.ui.exe",
    "kodi.exe",
    "plex.exe",
    "emby.exe",
    "jellyfinmediaplayer.exe",
    "iina.exe",
];

/// Windows shell / IME / clipboard / wallpaper / screenshot transient overlays that frequently own
/// full-monitor borderless HWNDs (e.g. `TextInputHost.exe` = 2560x1600 `CoreWindow`) and
/// must NEVER trigger Game or Cinema modes nor break an active external session!
/// NOTE: `explorer.exe` (File Explorer `CabinetWClass`) and `applicationframehost.exe` (UWP apps)
/// are real user windows, NOT transient overlays — shell tray/flyouts are matched by `SYSTEM_OVERLAY_CLASSES`,
/// and desktop wallpaper roots (`Progman` / `WorkerW`) are matched by `DESKTOP_SHELL_CLASSES`!
const SYSTEM_OVERLAY_PROCS: &[&str] = &[
    "textinputhost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "searchapp.exe",
    "lockapp.exe",
    "screenclippinghost.exe",
    "snippingtool.exe",
    "pickerhost.exe",
    "inputapp.exe",
    "dwm.exe",
    "wallpaperservice32.exe",
    "wallpaper32.exe",
    "wallpaper64.exe",
    "translucenttb.exe",
    "powertoys.exe",
    "powertoys.powerlauncher.exe",
    "powertoys.colorpickerui.exe",
    "snipaste.exe",
    "pixpin.exe",
];

/// Desktop wallpaper host classes: when focused (e.g. `Win+D` or closing a fullscreen game/video),
/// the user is genuinely on the Desktop (never fullscreen Game, and never preserving stale Game/Cinema!).
const DESKTOP_SHELL_CLASSES: &[&str] = &["Progman", "WorkerW"];

const SYSTEM_OVERLAY_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TaskListThumbnailWnd",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "ForegroundStaging",
    "EdgeUiInputTopWndClass",
];

/// Everyday desktop work, IDE, chat, launcher, and utility apps that must stay `Desktop`
/// even if toggled frameless/F11.
const DESKTOP_WORK_PROCS: &[&str] = &[
    "explorer.exe",
    "code.exe",
    "cursor.exe",
    "devenv.exe",
    "idea64.exe",
    "clion64.exe",
    "rider64.exe",
    "pycharm64.exe",
    "zed.exe",
    "antigravity.exe",
    "windowsterminal.exe",
    "wt.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "obsidian.exe",
    "notion.exe",
    "typora.exe",
    "weixin.exe",
    "wechat.exe",
    "qq.exe",
    "telegram.exe",
    "discord.exe",
    "slack.exe",
    "feishu.exe",
    "lark.exe",
    "dingtalk.exe",
    "spotify.exe",
    "cloudmusic.exe",
    "qqmusic.exe",
    "steam.exe",
    "steamwebhelper.exe",
    "epicgameslauncher.exe",
    "clash party.exe",
    "clash-verge.exe",
    "argus.exe",
    "argus-admin.exe",
    "notepad.exe",
    "notepad++.exe",
    "winword.exe",
    "excel.exe",
    "powerpnt.exe",
    "systemsettings.exe",
];

pub fn is_desktop_shell_window(window_class: &str) -> bool {
    DESKTOP_SHELL_CLASSES.contains(&window_class)
}

pub fn is_system_overlay_window(process_name: &str, window_class: &str) -> bool {
    if SYSTEM_OVERLAY_CLASSES.contains(&window_class) {
        return true;
    }
    let proc_lower = process_name.to_ascii_lowercase();
    if SYSTEM_OVERLAY_PROCS.iter().any(|&p| p == proc_lower) {
        return true;
    }
    // Generic UWP CoreWindow overlays not belonging to a dedicated video player or ApplicationFrameHost
    window_class == "Windows.UI.Core.CoreWindow"
        && proc_lower != "applicationframehost.exe"
        && !DEDICATED_VIDEO_PROCS.iter().any(|&p| p == proc_lower)
}

/// Evaluates whether the foreground window is genuinely borderless/exclusive fullscreen
/// (NEVER true for maximized desktop/browser windows, windowed frames, desktop wallpaper, or OS overlays!).
pub fn evaluate_true_fullscreen(probe: &ForegroundProbe) -> bool {
    if probe.is_system_overlay
        || probe.is_cloaked
        || is_desktop_shell_window(&probe.window_class)
        || is_system_overlay_window(&probe.process_name, &probe.window_class)
    {
        return false;
    }
    // Maximized window (`IsZoomed` / `WS_MAXIMIZE`) is a normal desktop window — NEVER fullscreen!
    if probe.is_maximized {
        return false;
    }
    // Standard caption / resizable thick-frame windows are windowed desktop apps unless D3D exclusive.
    if probe.has_window_frame && !probe.d3d_exclusive_game {
        return false;
    }
    probe.covers_monitor && (probe.covers_over_taskbar || probe.d3d_exclusive_game)
}

/// SMTC supplies an app identity, not a particular browser window or tab. Require a
/// positive match: background players and unknown sources must not hide an F11 page.
pub fn browser_owns_media(process: &str, app_id: &str, raw_aumid: &str) -> bool {
    let browser = process.trim().to_ascii_lowercase();
    let browser = browser.strip_suffix(".exe").unwrap_or(&browser);
    let matches_token = |candidate: &str| -> bool {
        let trimmed = candidate.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return false;
        }
        let leaf = trimmed.rsplit(['\\', '/', '!']).next().unwrap_or(&trimmed);
        let source = leaf.strip_suffix(".exe").unwrap_or(leaf);
        source == browser
            || source.strip_prefix(browser).is_some_and(|rest| {
                rest.starts_with('.') || rest.starts_with('-') || rest.starts_with('_')
            })
            || matches!(
                (browser, source),
                ("msedge", "edge" | "microsoftedge" | "microsoft edge")
                    | ("chrome", "google chrome")
                    | ("firefox", "mozilla firefox")
                    | ("brave", "brave browser")
                    | ("opera", "opera stable" | "opera gx")
                    | ("vivaldi", "vivaldi browser")
                    | ("arc", "thebrowsercompany.arc")
            )
            || match browser {
                "brave" => {
                    trimmed.contains("bravesoftware.brave") || trimmed.contains("brave-browser")
                }
                "firefox" => {
                    trimmed.contains("mozilla.firefox") || trimmed.contains("308046b0af4a39cb")
                }
                "msedge" => trimmed.contains("microsoft.microsoftedge"),
                "vivaldi" => trimmed.contains("vivaldi"),
                "arc" => trimmed.contains("thebrowsercompany.arc"),
                "waterfox" => trimmed.contains("waterfox"),
                "floorp" => trimmed.contains("floorp"),
                "zen" => trimmed.contains("zen-browser") || trimmed.contains("zenbrowser"),
                "360chromex" => trimmed.contains("360chromex"),
                "360chrome" => trimmed.contains("360chrome") && !trimmed.contains("360chromex"),
                "chrome" => {
                    (trimmed.contains("google.chrome") || source == "chrome")
                        && !trimmed.contains("360chrome")
                }
                _ => false,
            }
    };
    matches_token(app_id) || matches_token(raw_aumid)
}

/// Classifies the active Scene cleanly:
/// - Global `QUNS_PRESENTATION_MODE` -> `Presentation`
/// - Non-fullscreen / maximized / system overlay / desktop work app -> `Desktop`
/// - Dedicated video player in true borderless fullscreen -> `Cinema`
/// - Browser in borderless fullscreen WITH matching SMTC playback -> `Cinema` (silent F11 -> `Desktop`)
/// - D3D exclusive or unknown borderless fullscreen -> `Game`
pub fn classify_scene(probe: &ForegroundProbe, media_active: bool) -> SceneKind {
    if probe.presentation_mode {
        return SceneKind::Presentation;
    }
    if probe.is_system_overlay || probe.is_cloaked {
        return SceneKind::Desktop;
    }
    if is_desktop_shell_window(&probe.window_class)
        || is_system_overlay_window(&probe.process_name, &probe.window_class)
    {
        return SceneKind::Desktop;
    }
    if !probe.fullscreen_on_hud_monitor {
        return SceneKind::Desktop;
    }
    // Guard against stale callers that set `fullscreen_on_hud_monitor = true` on maximized/framed windows.
    if probe.is_maximized || (probe.has_window_frame && !probe.d3d_exclusive_game) {
        return SceneKind::Desktop;
    }
    let proc_lower = probe.process_name.to_ascii_lowercase();
    if DEDICATED_VIDEO_PROCS.iter().any(|&p| p == proc_lower) {
        return SceneKind::Cinema;
    }
    if BROWSER_PROCS.iter().any(|&p| p == proc_lower) {
        return if media_active
            && browser_owns_media(&proc_lower, &probe.media_app_id, &probe.media_raw_aumid)
        {
            SceneKind::Cinema
        } else {
            SceneKind::Desktop
        };
    }
    if DESKTOP_WORK_PROCS.iter().any(|&p| p == proc_lower)
        || proc_lower == "applicationframehost.exe"
    {
        return SceneKind::Desktop;
    }
    if probe.d3d_exclusive_game {
        return SceneKind::Game;
    }
    SceneKind::Game
}

/// Pure orthogonal state arbiter: resolves `(Scene, Visibility, InputMode)` cleanly with zero
/// `manual || auto` lockup, explicit `user_visibility_override` (P1-12), and strict game-vs-music coexistence.
#[allow(clippy::too_many_arguments)]
pub fn resolve_scene_snapshot(
    probe: &ForegroundProbe,
    prefs: &UserPreferences,
    media_status: MediaStatus,
    manual_ghost: bool,
    session_unghost_override: bool,
    user_visibility_override: bool,
    ghost_available: bool,
    has_urgent_or_critical_alert: bool,
    is_dragging: bool,
) -> SceneSnapshot {
    let media_active = media_status == MediaStatus::Playing;
    let scene = classify_scene(probe, media_active);

    let visibility = match scene {
        SceneKind::Desktop => HudVisibility::Normal,
        SceneKind::Game => {
            if prefs.auto_game_mode && !user_visibility_override {
                HudVisibility::Mini
            } else {
                HudVisibility::Normal
            }
        }
        SceneKind::Cinema | SceneKind::Presentation => {
            if user_visibility_override {
                HudVisibility::Normal
            } else if prefs.auto_cinema_hide && !has_urgent_or_critical_alert {
                HudVisibility::Hidden
            } else if prefs.auto_cinema_hide && has_urgent_or_critical_alert {
                HudVisibility::Mini
            } else {
                HudVisibility::Normal
            }
        }
    };

    let auto_wants_ghost = match scene {
        SceneKind::Game => prefs.auto_game_mode,
        SceneKind::Cinema | SceneKind::Presentation => prefs.auto_cinema_hide,
        SceneKind::Desktop => false,
    };

    let base_ghost =
        ghost_available && (manual_ghost || (auto_wants_ghost && !session_unghost_override));

    // P2-11: Hidden visibility MUST always ignore cursor events (never let Alt hit an 8x8 hidden HWND!).
    let alt_peek = base_ghost
        && visibility != HudVisibility::Hidden
        && scene != SceneKind::Game
        && ((prefs.alt_peek_enabled && (probe.cursor_over_hud_with_alt || is_dragging))
            || is_dragging);

    let input_mode = if visibility == HudVisibility::Hidden {
        InputMode::Ghost
    } else if !base_ghost {
        InputMode::Interactive
    } else if alt_peek {
        InputMode::TemporaryInteractive
    } else {
        InputMode::Ghost
    };

    SceneSnapshot {
        scene,
        visibility,
        input_mode,
        media_state: media_status,
        fullscreen_on_hud_monitor: probe.fullscreen_on_hud_monitor,
        quiet_hours: probe.quiet_hours,
        foreground_process: probe.process_name.clone(),
        manual_ghost,
        ghost_available,
        alt_peek_enabled: prefs.alt_peek_enabled,
    }
}

#[cfg(windows)]
pub fn probe_foreground_state(hud_hwnd: Option<isize>, check_alt_hover: bool) -> ForegroundProbe {
    use windows::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Shell::{
        QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN,
        SHQueryUserNotificationState,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
        IsZoomed,
    };

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *mut core::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    const DWMWA_CLOAKED: u32 = 14;
    const WS_CAPTION: isize = 0x00C0_0000;
    const WS_THICKFRAME: isize = 0x0004_0000;
    const WS_MAXIMIZE: isize = 0x0100_0000;

    let mut out = ForegroundProbe::default();

    unsafe {
        if let Ok(quns) = SHQueryUserNotificationState() {
            out.d3d_exclusive_game = quns == QUNS_RUNNING_D3D_FULL_SCREEN;
            out.presentation_mode = quns == QUNS_PRESENTATION_MODE;
            out.quiet_hours = quns == QUNS_QUIET_TIME;
        }

        let hud = hud_hwnd.map(|h| HWND(h as *mut _));

        if check_alt_hover
            && let Some(h) = hud
            && is_alt_key_down()
        {
            let mut pt = POINT::default();
            let mut wr = RECT::default();
            if GetCursorPos(&mut pt).is_ok()
                && GetWindowRect(h, &mut wr).is_ok()
                && pt.x >= wr.left
                && pt.x <= wr.right
                && pt.y >= wr.top
                && pt.y <= wr.bottom
            {
                out.cursor_over_hud_with_alt = true;
            }
        }

        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            out.d3d_exclusive_game = false;
            return out;
        }
        out.foreground_hwnd = fg.0 as isize;
        // P2-08: Signal self-focus explicitly so caller preserves last external monitor/fullscreen state!
        if hud == Some(fg) {
            out.self_focused = true;
            return out;
        }

        let mut cls_buf = [0u16; 64];
        let clen = GetClassNameW(fg, &mut cls_buf);
        if clen > 0 {
            out.window_class = String::from_utf16_lossy(&cls_buf[..clen as usize]);
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid != 0
            && let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
        {
            let mut path_buf = [0u16; 260];
            let mut len = path_buf.len() as u32;
            if QueryFullProcessImageNameW(
                proc_h,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(path_buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
            {
                let full = String::from_utf16_lossy(&path_buf[..len as usize]);
                out.process_name = full.rsplit('\\').next().unwrap_or(&full).to_string();
            }
            let _ = CloseHandle(proc_h);
        }

        out.is_system_overlay = is_system_overlay_window(&out.process_name, &out.window_class);
        if out.is_system_overlay {
            out.d3d_exclusive_game = false;
            return out;
        }

        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            fg.0 as isize,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        ) == 0
            && cloaked != 0
        {
            out.is_cloaked = true;
            out.d3d_exclusive_game = false;
            return out;
        }

        // Multi-monitor isolation: only evaluate fullscreen / D3D game on the HUD's OWN monitor!
        let fg_mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let hud_mon = hud
            .map(|h| MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))
            .unwrap_or(fg_mon);
        if fg_mon != hud_mon {
            out.fullscreen_on_hud_monitor = false;
            out.d3d_exclusive_game = false;
            return out;
        }

        const GWL_STYLE: i32 = -16;
        let style = crate::providers::win_ffi::get_window_long_ptr(
            fg.0 as crate::providers::win_ffi::HWND,
            GWL_STYLE,
        );
        out.is_maximized = IsZoomed(fg).as_bool() || (style & WS_MAXIMIZE) != 0;
        out.has_window_frame = (style & (WS_CAPTION | WS_THICKFRAME)) != 0;

        // Prefer DWM extended frame bounds (excludes invisible 8px Win11 DWM resize shadow overhangs!).
        let mut win_rect = RECT::default();
        let got_ext = DwmGetWindowAttribute(
            fg.0 as isize,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut win_rect).cast(),
            std::mem::size_of::<RECT>() as u32,
        ) == 0
            && (win_rect.right - win_rect.left) > 0
            && (win_rect.bottom - win_rect.top) > 0;
        if !got_ext && GetWindowRect(fg, &mut win_rect).is_err() {
            out.d3d_exclusive_game = false;
            return out;
        }

        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(fg_mon, &mut mi).as_bool() {
            let m = mi.rcMonitor;
            let w = mi.rcWork;
            const TOL: i32 = 2;
            out.covers_monitor = win_rect.left <= m.left + TOL
                && win_rect.top <= m.top + TOL
                && win_rect.right >= m.right - TOL
                && win_rect.bottom >= m.bottom - TOL;

            let taskbar_visible =
                w.left > m.left || w.top > m.top || w.right < m.right || w.bottom < m.bottom;
            out.covers_over_taskbar = if taskbar_visible {
                // Window must actually cover over the visible taskbar area, not stop at `rcWork`!
                (w.bottom < m.bottom && win_rect.bottom >= m.bottom - TOL)
                    || (w.top > m.top && win_rect.top <= m.top + TOL)
                    || (w.left > m.left && win_rect.left <= m.left + TOL)
                    || (w.right < m.right && win_rect.right >= m.right - TOL)
            } else {
                // Auto-hide taskbar (`rcWork == rcMonitor`): `evaluate_true_fullscreen` enforces
                // `!is_maximized && !has_window_frame` so maximized apps NEVER false-trigger!
                out.covers_monitor
            };
        }

        out.fullscreen_on_hud_monitor = evaluate_true_fullscreen(&out);
        if !out.fullscreen_on_hud_monitor {
            out.d3d_exclusive_game = false;
        }
    }

    out
}

#[cfg(not(windows))]
pub fn probe_foreground_state(_hud_hwnd: Option<isize>, _check_alt_hover: bool) -> ForegroundProbe {
    ForegroundProbe::default()
}

#[cfg(windows)]
fn is_alt_key_down() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(vKey: i32) -> i16;
    }
    const VK_MENU: i32 = 0x12;
    unsafe { (GetAsyncKeyState(VK_MENU) as u16 & 0x8000) != 0 }
}

#[cfg(windows)]
static NOTIFICATION_REGISTERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// P1-03: Persistent Win32 Shell Notification dispatcher bound to VoltDock's real valid HWND.
#[cfg(windows)]
pub fn send_windows_critical_notification(
    host_hwnd: Option<isize>,
    title: &str,
    body: &str,
    silent: bool,
) -> bool {
    use std::sync::atomic::Ordering;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_TIP, NIIF_NOSOUND, NIIF_WARNING, NIM_ADD, NIM_MODIFY,
        NOTIFY_ICON_INFOTIP_FLAGS, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{IDI_WARNING, LoadIconW};

    const NOTIFY_UID: u32 = 0x5644_0001;

    let Some(raw_hwnd) = host_hwnd.filter(|&h| h != 0) else {
        return false;
    };

    fn copy_wide(dst: &mut [u16], src: &str) {
        let mut i = 0;
        for ch in src.encode_utf16() {
            if i + 1 >= dst.len() {
                break;
            }
            dst[i] = ch;
            i += 1;
        }
        if !dst.is_empty() {
            dst[i.min(dst.len() - 1)] = 0;
        }
    }

    unsafe {
        let icon = LoadIconW(None, IDI_WARNING).unwrap_or_default();
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(raw_hwnd as *mut _),
            uID: NOTIFY_UID,
            uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
            hIcon: icon,
            dwInfoFlags: NIIF_WARNING
                | if silent {
                    NIIF_NOSOUND
                } else {
                    NOTIFY_ICON_INFOTIP_FLAGS(0)
                },
            ..Default::default()
        };
        copy_wide(&mut nid.szTip, "VoltDock 低电量告警");
        copy_wide(&mut nid.szInfoTitle, title);
        copy_wide(&mut nid.szInfo, body);

        if NOTIFICATION_REGISTERED.load(Ordering::Acquire) {
            if Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
                return true;
            }
            NOTIFICATION_REGISTERED.store(false, Ordering::Release);
        }

        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            NOTIFICATION_REGISTERED.store(true, Ordering::Release);
            true
        } else {
            false
        }
    }
}

/// Removes the persistent notification helper icon cleanly when VoltDock exits.
#[cfg(windows)]
pub fn cleanup_windows_notification(host_hwnd: Option<isize>) {
    use std::sync::atomic::Ordering;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
    const NOTIFY_UID: u32 = 0x5644_0001;

    if let Some(raw_hwnd) = host_hwnd.filter(|&h| h != 0) {
        unsafe {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: HWND(raw_hwnd as *mut _),
                uID: NOTIFY_UID,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
    NOTIFICATION_REGISTERED.store(false, Ordering::Release);
}

#[cfg(not(windows))]
pub fn send_windows_critical_notification(
    _host_hwnd: Option<isize>,
    _title: &str,
    _body: &str,
    _silent: bool,
) -> bool {
    false
}

#[cfg(not(windows))]
pub fn cleanup_windows_notification(_host_hwnd: Option<isize>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orthogonal_state_handles_game_plus_music_cinema_alt_peek_and_visibility_override() {
        let prefs = UserPreferences::default();

        // 1. Game + Music playing simultaneously -> Mini + Ghost + Playing (NO Alt-peek steal in game!)
        let game_probe = ForegroundProbe {
            fullscreen_on_hud_monitor: true,
            d3d_exclusive_game: true,
            covers_monitor: true,
            covers_over_taskbar: true,
            process_name: "cs2.exe".into(),
            cursor_over_hud_with_alt: true,
            ..Default::default()
        };
        let s = resolve_scene_snapshot(
            &game_probe,
            &prefs,
            MediaStatus::Playing,
            false,
            false,
            false,
            true,
            false,
            false,
        );
        assert_eq!(s.scene, SceneKind::Game);
        assert_eq!(s.visibility, HudVisibility::Mini);
        assert_eq!(s.input_mode, InputMode::Ghost);
        assert_eq!(s.media_state, MediaStatus::Playing);

        // 2. Manual session override in Game allows interacting cleanly (no `manual || auto` lockup!)
        let s_override = resolve_scene_snapshot(
            &game_probe,
            &prefs,
            MediaStatus::Playing,
            false,
            true,
            false,
            true,
            false,
            false,
        );
        assert_eq!(s_override.input_mode, InputMode::Interactive);

        // 3. True borderless fullscreen browser WITH video playing -> Cinema + Hidden!
        let cinema_probe = ForegroundProbe {
            fullscreen_on_hud_monitor: true,
            covers_monitor: true,
            covers_over_taskbar: true,
            process_name: "msedge.exe".into(),
            media_app_id: "Edge".into(),
            cursor_over_hud_with_alt: true,
            ..Default::default()
        };
        let s_cinema = resolve_scene_snapshot(
            &cinema_probe,
            &prefs,
            MediaStatus::Playing,
            false,
            false,
            false,
            true,
            false,
            false,
        );
        assert_eq!(s_cinema.scene, SceneKind::Cinema);
        assert_eq!(s_cinema.visibility, HudVisibility::Hidden);
        assert_eq!(s_cinema.input_mode, InputMode::Ghost);

        // Explicit user tray override lifts Cinema Hidden -> Normal + Interactive cleanly!
        let s_tray_override = resolve_scene_snapshot(
            &cinema_probe,
            &prefs,
            MediaStatus::Playing,
            false,
            true,
            true,
            true,
            false,
            false,
        );
        assert_eq!(s_tray_override.visibility, HudVisibility::Normal);
        assert_eq!(s_tray_override.input_mode, InputMode::Interactive);

        // 4. Desktop manual ghost + Alt hover -> TemporaryInteractive
        let desk_probe = ForegroundProbe {
            cursor_over_hud_with_alt: true,
            ..Default::default()
        };
        let s_peek = resolve_scene_snapshot(
            &desk_probe,
            &prefs,
            MediaStatus::Idle,
            true,
            false,
            false,
            true,
            false,
            false,
        );
        assert_eq!(s_peek.scene, SceneKind::Desktop);
        assert_eq!(s_peek.input_mode, InputMode::TemporaryInteractive);
    }

    #[test]
    fn browser_f11_needs_playback_from_the_foreground_browser() {
        let prefs = UserPreferences::default();
        for (process, owner, status, expected) in [
            (
                "msedge.exe",
                "Spotify",
                MediaStatus::Playing,
                SceneKind::Desktop,
            ),
            (
                "msedge.exe",
                "Chrome",
                MediaStatus::Playing,
                SceneKind::Desktop,
            ),
            ("msedge.exe", "", MediaStatus::Playing, SceneKind::Desktop),
            (
                "msedge.exe",
                "Edge",
                MediaStatus::Playing,
                SceneKind::Cinema,
            ),
            (
                "MSEdge.exe",
                "Edge",
                MediaStatus::Paused,
                SceneKind::Desktop,
            ),
            (
                "chrome.exe",
                "Chrome",
                MediaStatus::Playing,
                SceneKind::Cinema,
            ),
            (
                "firefox.exe",
                "FIREFOX.EXE",
                MediaStatus::Playing,
                SceneKind::Cinema,
            ),
            (
                "brave.exe",
                "Brave.Browser",
                MediaStatus::Playing,
                SceneKind::Cinema,
            ),
            (
                "chrome.exe",
                "360Chrome",
                MediaStatus::Playing,
                SceneKind::Desktop,
            ),
            (
                "mpv.exe",
                "Spotify",
                MediaStatus::Playing,
                SceneKind::Cinema,
            ),
        ] {
            let mut probe = ForegroundProbe {
                process_name: process.into(),
                fullscreen_on_hud_monitor: true,
                ..Default::default()
            };
            let media = MediaSnapshot {
                app_id: owner.into(),
                status,
                ..Default::default()
            };
            let playback = probe.sync_playback(&media);
            let raw = classify_scene(&probe, playback == MediaStatus::Playing);
            let snapshot = resolve_scene_snapshot(
                &probe, &prefs, playback, false, false, false, true, false, false,
            );
            assert_eq!(raw, expected, "{process} / {owner} / {status:?}");
            assert_eq!(snapshot.scene, expected);
            assert_eq!(snapshot.media_state, status);
            assert_eq!(
                snapshot.visibility == HudVisibility::Hidden,
                expected == SceneKind::Cinema
            );
        }
    }

    #[test]
    fn maximized_browser_on_autohide_taskbar_never_hides_voltdock() {
        let prefs = UserPreferences::default();
        // Auto-hide taskbar (`rcWork == rcMonitor`) makes a maximized Chrome cover 2560x1600!
        let mut chrome_max = ForegroundProbe {
            process_name: "chrome.exe".into(),
            media_app_id: "Chrome".into(),
            window_class: "Chrome_WidgetWin_1".into(),
            is_maximized: true,
            has_window_frame: true,
            covers_monitor: true,
            covers_over_taskbar: true,
            ..Default::default()
        };
        chrome_max.fullscreen_on_hud_monitor = evaluate_true_fullscreen(&chrome_max);
        assert!(!chrome_max.fullscreen_on_hud_monitor);

        let snap = resolve_scene_snapshot(
            &chrome_max,
            &prefs,
            MediaStatus::Playing,
            false,
            false,
            false,
            true,
            false,
            false,
        );
        assert_eq!(snap.scene, SceneKind::Desktop);
        assert_eq!(snap.visibility, HudVisibility::Normal);
        assert_eq!(snap.input_mode, InputMode::Interactive);
    }

    #[test]
    fn windows_text_input_host_and_silent_f11_browser_never_trigger_game_or_cinema() {
        let prefs = UserPreferences::default();

        // 1. Windows 11 TextInputHost.exe (2560x1600 CoreWindow, no frame, not maximized!)
        let mut ime_overlay = ForegroundProbe {
            process_name: "TextInputHost.exe".into(),
            window_class: "Windows.UI.Core.CoreWindow".into(),
            is_maximized: false,
            has_window_frame: false,
            covers_monitor: true,
            covers_over_taskbar: true,
            ..Default::default()
        };
        ime_overlay.is_system_overlay =
            is_system_overlay_window(&ime_overlay.process_name, &ime_overlay.window_class);
        ime_overlay.fullscreen_on_hud_monitor = evaluate_true_fullscreen(&ime_overlay);
        assert!(ime_overlay.is_system_overlay);
        assert!(!ime_overlay.fullscreen_on_hud_monitor);
        assert_eq!(classify_scene(&ime_overlay, false), SceneKind::Desktop);

        // 2. Browser F11 silent browsing (borderless fullscreen, NO video playing) -> stays Desktop!
        let mut browser_f11_idle = ForegroundProbe {
            process_name: "chrome.exe".into(),
            media_app_id: "Chrome".into(),
            window_class: "Chrome_WidgetWin_1".into(),
            is_maximized: false,
            has_window_frame: false,
            covers_monitor: true,
            covers_over_taskbar: true,
            ..Default::default()
        };
        browser_f11_idle.fullscreen_on_hud_monitor = evaluate_true_fullscreen(&browser_f11_idle);
        assert!(browser_f11_idle.fullscreen_on_hud_monitor);
        assert_eq!(classify_scene(&browser_f11_idle, false), SceneKind::Desktop);
        // Once video starts playing in that borderless fullscreen browser -> Cinema!
        assert_eq!(classify_scene(&browser_f11_idle, true), SceneKind::Cinema);

        // 3. Dedicated video player (PotPlayer) borderless fullscreen -> Cinema even when paused!
        let mut pot = ForegroundProbe {
            process_name: "PotPlayerMini64.exe".into(),
            is_maximized: false,
            has_window_frame: false,
            covers_monitor: true,
            covers_over_taskbar: true,
            ..Default::default()
        };
        pot.fullscreen_on_hud_monitor = evaluate_true_fullscreen(&pot);
        assert_eq!(classify_scene(&pot, false), SceneKind::Cinema);

        // 4. Maximized Weixin / non-browser app on auto-hide taskbar -> Desktop (NOT Game!)
        let mut weixin_max = ForegroundProbe {
            process_name: "Weixin.exe".into(),
            window_class: "Qt51514QWindowIcon".into(),
            is_maximized: true,
            has_window_frame: true,
            covers_monitor: true,
            covers_over_taskbar: true,
            ..Default::default()
        };
        weixin_max.fullscreen_on_hud_monitor = evaluate_true_fullscreen(&weixin_max);
        assert!(!weixin_max.fullscreen_on_hud_monitor);
        let s_wx = resolve_scene_snapshot(
            &weixin_max,
            &prefs,
            MediaStatus::Idle,
            false,
            false,
            false,
            true,
            false,
            false,
        );
        assert_eq!(s_wx.scene, SceneKind::Desktop);
        assert_eq!(s_wx.visibility, HudVisibility::Normal);
    }

    #[test]
    fn explorer_uwp_and_desktop_wallpaper_exit_stale_fullscreen_cleanly() {
        // File Explorer (CabinetWClass), UWP Settings (ApplicationFrameHost.exe), and Show-Desktop (WorkerW)
        // must NOT be treated as transient system overlays (which would trap the HUD in Game/Cinema!).
        assert!(!is_system_overlay_window("explorer.exe", "CabinetWClass"));
        assert!(!is_system_overlay_window(
            "ApplicationFrameHost.exe",
            "ApplicationFrameWindow"
        ));
        assert!(!is_system_overlay_window("explorer.exe", "WorkerW"));
        assert!(is_desktop_shell_window("WorkerW"));
        assert!(is_desktop_shell_window("Progman"));

        // Taskbar & IME popups remain true transient overlays
        assert!(is_system_overlay_window("explorer.exe", "Shell_TrayWnd"));
        assert!(is_system_overlay_window(
            "TextInputHost.exe",
            "Windows.UI.Core.CoreWindow"
        ));

        // Even though WorkerW covers the entire monitor framelessly, it evaluates as Desktop (NOT fullscreen Game!)
        let desktop_root = ForegroundProbe {
            process_name: "explorer.exe".into(),
            window_class: "WorkerW".into(),
            covers_monitor: true,
            covers_over_taskbar: true,
            ..Default::default()
        };
        assert!(!evaluate_true_fullscreen(&desktop_root));
        assert_eq!(classify_scene(&desktop_root, true), SceneKind::Desktop);
    }

    #[test]
    fn browser_aumid_variants_and_pinned_ghost_deck_behave_accurately() {
        assert!(browser_owns_media(
            "brave.exe",
            "Brave",
            "BraveSoftware.Brave-Browser.abc"
        ));
        assert!(browser_owns_media(
            "firefox.exe",
            "App",
            "Mozilla.Firefox_n80bbvh6b1yt2!App"
        ));
        assert!(browser_owns_media(
            "arc.exe",
            "App",
            "TheBrowserCompany.Arc_ttt1ap7aakyb4!Arc"
        ));
        assert!(!browser_owns_media("chrome.exe", "360Chrome", "360Chrome"));
        assert!(!browser_owns_media(
            "360chrome.exe",
            "360ChromeX",
            "360ChromeX"
        ));

        // Pinned expanded deck in Desktop Ghost mode stays TemporaryInteractive even after releasing Alt!
        let prefs = UserPreferences::default();
        let idle_desktop = ForegroundProbe {
            process_name: "explorer.exe".into(),
            window_class: "CabinetWClass".into(),
            cursor_over_hud_with_alt: false,
            ..Default::default()
        };
        let pinned = resolve_scene_snapshot(
            &idle_desktop,
            &prefs,
            MediaStatus::Idle,
            true,
            false,
            false,
            true,
            false,
            true, // ghost_deck_pinned keeps deck interactive on desktop!
        );
        assert_eq!(pinned.input_mode, InputMode::TemporaryInteractive);
    }

    proptest::proptest! {
        #[test]
        fn prop_desktop_and_uwp_windows_never_classify_as_game_or_cinema(
            idx in 0usize..5,
            covers_mon in proptest::prelude::any::<bool>(),
            covers_task in proptest::prelude::any::<bool>(),
            maximized in proptest::prelude::any::<bool>(),
            framed in proptest::prelude::any::<bool>(),
            media_on in proptest::prelude::any::<bool>(),
        ) {
            let cases = [
                ("explorer.exe", "CabinetWClass"),
                ("explorer.exe", "WorkerW"),
                ("explorer.exe", "Progman"),
                ("ApplicationFrameHost.exe", "ApplicationFrameWindow"),
                ("code.exe", "Chrome_WidgetWin_1"),
            ];
            let (proc_name, cls) = cases[idx];
            let mut p = ForegroundProbe {
                process_name: proc_name.into(),
                window_class: cls.into(),
                covers_monitor: covers_mon,
                covers_over_taskbar: covers_task,
                is_maximized: maximized,
                has_window_frame: framed,
                ..Default::default()
            };
            p.fullscreen_on_hud_monitor = evaluate_true_fullscreen(&p);
            let scene = classify_scene(&p, media_on);
            proptest::prop_assert_eq!(scene, SceneKind::Desktop);
            proptest::prop_assert!(!is_system_overlay_window(proc_name, cls));
        }
    }
}
