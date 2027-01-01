//! Pure-Rust VoltDock background telemetry, scene, backdrop, and media engine.
//! Runtime invariants:
//! - P0-01 / P2-04: App-level quit routing, clear_hwnd, idempotent shutdown joining media thread & gates
//! - P1-01: Real Win32 WM_ENTERSIZEMOVE / WM_EXITSIZEMOVE events (zero 30s mouse polling!)
//! - P1-02: Desired vs Applied input mode applied strictly on UI thread after HWND exists
//! - P1-06: Critical OS notification re-reads HWND on every attempt without wasting retries before window ready
//! - P1-07: Mutated alert/pref snapshots clear one-shot triggers so other devices never replay bursts/alerts
//! - P1-08: Versioned `AlertToken { device_id, severity, triggered_at_ms }` prevents stale clicks killing Critical
//! - P1-13: Authoritative backend `blocked_keys` + `legacy_blocks` exposed cleanly to UI
//! - P1-19: Separate `hid_scan_gate` and `bt_scan_gate` + single-flight `refresh_now()`
//! - P1-20: Config version guard prevents disabled AirPods from re-entering via in-flight scan
//! - P2-01: Visual-diff gating on Media / MediaPeak prevents idle 880ms UI invalidation storms

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::backdrop;
use crate::media;
use crate::model::ScanStatus;
use crate::model::{
    ActiveAudioEndpoint, AlertSeverity, BackdropSnapshot, DockEdge, HudVisibility, InputMode,
    LowBatteryAlert, MediaSnapshot, MediaStatus, SceneKind, SceneSnapshot, TelemetrySnapshot,
    UnrecognizedDevice, UserPreferences, now_ms,
};
use crate::prefs::app_data_dir;
use crate::providers::{
    BleCoverage, ScanOutput, add_reading_keys, airpods_ble, pnp_watch, scan_all_devices_ex,
    scan_bluetooth_channel,
};
use crate::registry::{DeviceRegistry, LearnedProfile, LearnedStore};
use crate::scene::{self, ForegroundProbe};
use crate::window_ctrl;

/// P1-08: Immutable alert version token preventing stale UI clicks from cancelling newly escalated alerts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AlertToken {
    pub device_id: String,
    pub severity: AlertSeverity,
    pub triggered_at_ms: u64,
}

impl From<&LowBatteryAlert> for AlertToken {
    fn from(a: &LowBatteryAlert) -> Self {
        Self {
            device_id: a.device_id.clone(),
            severity: a.severity,
            triggered_at_ms: a.triggered_at_ms,
        }
    }
}

pub enum EngineEvent {
    Telemetry(TelemetrySnapshot),
    Scan(ScanStatus),
    Scene(SceneSnapshot),
    ApplyInputMode(InputMode),
    Media(MediaSnapshot),
    MediaPeak(f32),
    Backdrop(BackdropSnapshot),
    SetEdge(DockEdge),
    DragStarted(Option<window_ctrl::PhysicalRect>),
    DragFinished {
        rect: Option<window_ctrl::PhysicalRect>,
        cursor: Option<(i32, i32)>,
    },
    DisplayChanged,
    DesktopContextChanged,
    ToggleExpand,
    ToggleShow,
    RevealRequested,
    QuitRequested,
    RunOnMainThread(Box<dyn FnOnce() + Send>),
}

enum RefreshState {
    Idle,
    Running,
    Queued,
}

impl RefreshState {
    fn request(&mut self) -> bool {
        let start = matches!(self, Self::Idle);
        *self = if start { Self::Running } else { Self::Queued };
        start
    }

    /// The periodic scanner must not dismiss an in-progress manual refresh.
    /// Keep the indicator through a queued follow-up, including on failure.
    fn finish(&mut self, manual: bool, result: Result<(), String>) -> Option<ScanStatus> {
        match (&*self, manual) {
            (Self::Running | Self::Queued, false) => return None,
            (Self::Queued, true) => {
                *self = Self::Running;
                return None;
            }
            _ => *self = Self::Idle,
        }
        Some(match result {
            Ok(()) => ScanStatus::Ready,
            Err(error) => ScanStatus::Failed(error),
        })
    }
}

pub struct EngineState {
    registry: Mutex<DeviceRegistry>,
    prefs: Mutex<UserPreferences>,
    last_snapshot: Mutex<Option<TelemetrySnapshot>>,
    last_scene: Mutex<SceneSnapshot>,
    last_media: Mutex<MediaSnapshot>,
    last_backdrop: Mutex<BackdropSnapshot>,
    backdrop_smoother: Mutex<backdrop::BackdropSmoother>,
    airpods_cutoff: AtomicU64,
    last_bt_unrecognized: Mutex<Vec<UnrecognizedDevice>>,
    last_external_probe: Mutex<ForegroundProbe>,
    /// P1-19: Separate gates so slow BLE GATT never stalls 1.5s HID / 400ms ACPI polling!
    hid_scan_gate: tokio::sync::Mutex<()>,
    bt_scan_gate: tokio::sync::Mutex<()>,
    scene_eval_lock: Mutex<()>,
    learned_save_lock: Mutex<()>,
    media_thread: Mutex<Option<JoinHandle<()>>>,

    seq: AtomicU64,
    prefs_version: AtomicU64,
    hwnd: AtomicIsize,
    manual_ghost: AtomicBool,
    manual_hidden: AtomicBool,
    expanded_overview: AtomicBool,
    ghost_deck_pinned: AtomicBool,
    session_unghost_override: AtomicBool,
    user_visibility_override: AtomicBool,
    was_auto_scene: AtomicBool,
    auto_scene_streak: AtomicU8,
    last_auto_streak_ms: AtomicU64,
    base_ghost_active: AtomicBool,
    desired_ignore_cursor: AtomicBool,
    applied_ignore_cursor: AtomicBool,
    tray_available: AtomicBool,
    shortcut_available: AtomicBool,
    is_dragging: AtomicBool,
    urgent_alert_until_ms: AtomicU64,
    has_sampled_backdrop: AtomicBool,
    backdrop_sampling_in_flight: AtomicBool,
    last_backdrop_change_ms: AtomicU64,
    context_switch_until_ms: AtomicU64,
    last_foreground_hwnd: AtomicIsize,
    backdrop_wake: Arc<tokio::sync::Notify>,
    refresh: Mutex<RefreshState>,
    learned_target: Option<PathBuf>,
    shutting_down: AtomicBool,
    shutdown_completed: AtomicBool,
    tx: UnboundedSender<EngineEvent>,
}

pub struct EngineHandle {
    pub state: Arc<EngineState>,
    runtime: tokio::runtime::Runtime,
}

pub fn learned_rates_path() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("learned_rates.json"))
}

/// Only a missing file, a v1 flat rate map or a complete v2 store is writable.
/// Never quarantine/overwrite an unreadable, damaged or newer format.
fn read_learned_profiles(path: &Path) -> std::io::Result<Option<HashMap<String, LearnedProfile>>> {
    use std::io::{Error, ErrorKind};
    let raw = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let value: serde_json::Value = serde_json::from_slice(&raw)?;
    if let Some(version) = value.get("version") {
        if version.as_u64() != Some(2) {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "unsupported learned data version",
            ));
        }
        let store: LearnedStore = serde_json::from_value(value)?;
        return Ok(Some(store.profiles));
    }
    let legacy: HashMap<String, f32> = serde_json::from_value(value)?;
    Ok(Some(
        legacy
            .into_iter()
            .map(|(id, rate)| {
                (
                    id,
                    LearnedProfile {
                        discharge_rate: Some(rate),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    ))
}

fn write_learned_store_atomic(path: &Path, store: &LearnedStore) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temp, store)?;
    temp.as_file().sync_all()?;
    // A newer process or a restore can replace the file during this session.
    if read_learned_profiles(path)?.is_some() {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    Ok(())
}

pub fn flush_learned_rates_sync(state: &EngineState) {
    let Some(path) = state.learned_target.as_deref() else {
        return;
    };
    let _write_guard = state
        .learned_save_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let pending = {
        let reg = state.registry.lock().unwrap_or_else(|e| e.into_inner());
        reg.pending_learned_profiles()
    };
    let Some((version, store)) = pending else {
        return;
    };
    if write_learned_store_atomic(path, &store).is_ok() {
        state
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mark_learned_rates_persisted(version);
    }
}

/// Per-user OS file lock held for the entire event loop so only one process polls HID hardware.
pub fn lock_scanner(dir: &Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("scanner.lock"))?;
    file.try_lock()?;
    Ok(file)
}

fn media_visually_equal(a: &MediaSnapshot, b: &MediaSnapshot) -> bool {
    a.status == b.status
        && a.title == b.title
        && a.artist == b.artist
        && a.album == b.album
        && a.app_id == b.app_id
        && a.thumbnail_data_url == b.thumbnail_data_url
        && a.can_play_pause == b.can_play_pause
        && a.can_next == b.can_next
        && a.can_prev == b.can_prev
        && a.active_output_name == b.active_output_name
        && a.active_output_container_id == b.active_output_container_id
}

/// Clears one-shot transient flags from a snapshot copy so re-publishing after snooze/pref
/// changes NEVER replays other devices' plug-in bursts, full flashes, or fresh alert chimes (P1-07).
pub fn strip_transient_flags(snap: &mut TelemetrySnapshot) {
    for d in &mut snap.devices {
        d.just_plugged_in = false;
        d.just_reached_full = false;
    }
    for a in &mut snap.alerts {
        a.is_fresh_trigger = false;
    }
}

impl EngineState {
    fn new(initial_prefs: UserPreferences, tx: UnboundedSender<EngineEvent>) -> Self {
        let mut registry = DeviceRegistry::starting();
        let learned_target = learned_rates_path().and_then(|path| {
            if let Some(profiles) = read_learned_profiles(&path).ok()? {
                registry.load_learned_profiles(profiles);
            }
            Some(path)
        });
        registry.set_low_threshold(initial_prefs.low_threshold);
        registry.set_blocked_keys(initial_prefs.blocked_keys.clone());
        airpods_ble::set_enabled(initial_prefs.experimental_airpods_ble);
        Self {
            learned_target,
            registry: Mutex::new(registry),
            prefs: Mutex::new(initial_prefs),
            last_snapshot: Mutex::new(None),
            last_scene: Mutex::new(SceneSnapshot::default()),
            last_media: Mutex::new(MediaSnapshot::default()),
            last_backdrop: Mutex::new(BackdropSnapshot::default()),
            backdrop_smoother: Mutex::new(backdrop::BackdropSmoother::default()),
            airpods_cutoff: AtomicU64::new(0),
            last_bt_unrecognized: Mutex::new(Vec::new()),
            last_external_probe: Mutex::new(ForegroundProbe::default()),
            hid_scan_gate: tokio::sync::Mutex::new(()),
            bt_scan_gate: tokio::sync::Mutex::new(()),
            scene_eval_lock: Mutex::new(()),
            learned_save_lock: Mutex::new(()),
            media_thread: Mutex::new(None),
            seq: AtomicU64::new(0),
            prefs_version: AtomicU64::new(1),
            hwnd: AtomicIsize::new(0),
            manual_ghost: AtomicBool::new(false),
            manual_hidden: AtomicBool::new(false),
            expanded_overview: AtomicBool::new(false),
            ghost_deck_pinned: AtomicBool::new(false),
            session_unghost_override: AtomicBool::new(false),
            user_visibility_override: AtomicBool::new(false),
            was_auto_scene: AtomicBool::new(false),
            auto_scene_streak: AtomicU8::new(0),
            last_auto_streak_ms: AtomicU64::new(0),
            base_ghost_active: AtomicBool::new(false),
            desired_ignore_cursor: AtomicBool::new(false),
            applied_ignore_cursor: AtomicBool::new(false),
            tray_available: AtomicBool::new(false),
            shortcut_available: AtomicBool::new(false),
            is_dragging: AtomicBool::new(false),
            urgent_alert_until_ms: AtomicU64::new(0),
            has_sampled_backdrop: AtomicBool::new(false),
            backdrop_sampling_in_flight: AtomicBool::new(false),
            last_backdrop_change_ms: AtomicU64::new(0),
            context_switch_until_ms: AtomicU64::new(0),
            last_foreground_hwnd: AtomicIsize::new(0),
            backdrop_wake: Arc::new(tokio::sync::Notify::new()),
            refresh: Mutex::new(RefreshState::Idle),
            shutting_down: AtomicBool::new(false),
            shutdown_completed: AtomicBool::new(false),
            tx,
        }
    }

    pub fn sender(&self) -> UnboundedSender<EngineEvent> {
        self.tx.clone()
    }

    pub fn set_hwnd(&self, hwnd: isize) {
        self.hwnd.store(hwnd, Ordering::Release);
        // Force UI thread to apply current desired input mode once HWND becomes valid (P1-02).
        if hwnd != 0 {
            let desired_mode = self.last_scene().input_mode;
            self.emit(EngineEvent::ApplyInputMode(desired_mode));
        }
    }

    pub fn clear_hwnd(&self) {
        self.hwnd.store(0, Ordering::Release);
        self.applied_ignore_cursor.store(false, Ordering::Release);
    }

    pub fn hwnd(&self) -> Option<isize> {
        let h = self.hwnd.load(Ordering::Acquire);
        if h != 0 { Some(h) } else { None }
    }

    pub fn set_dragging(&self, dragging: bool) {
        self.is_dragging.store(dragging, Ordering::Release);
    }

    pub fn set_manual_hidden(&self, hidden: bool) {
        self.manual_hidden.store(hidden, Ordering::Release);
    }

    pub fn set_expanded_overview(&self, expanded_overview: bool) {
        self.expanded_overview
            .store(expanded_overview, Ordering::Release);
    }

    pub fn set_ghost_deck_pinned(&self, pinned: bool) {
        self.ghost_deck_pinned.store(pinned, Ordering::Release);
    }

    pub fn is_manual_hidden(&self) -> bool {
        self.manual_hidden.load(Ordering::Acquire)
    }

    pub fn set_tray_available(&self, ok: bool) {
        self.tray_available.store(ok, Ordering::Relaxed);
    }

    pub fn set_shortcut_available(&self, ok: bool) {
        self.shortcut_available.store(ok, Ordering::Relaxed);
    }

    pub fn ghost_available(&self) -> bool {
        self.tray_available.load(Ordering::Relaxed)
            || self.shortcut_available.load(Ordering::Relaxed)
    }

    pub fn emit(&self, ev: EngineEvent) {
        let _ = self.tx.send(ev);
    }

    pub fn is_dragging(&self) -> bool {
        self.is_dragging.load(Ordering::Acquire)
    }

    pub fn last_scene(&self) -> SceneSnapshot {
        self.last_scene
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn last_media(&self) -> MediaSnapshot {
        self.last_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn last_backdrop(&self) -> BackdropSnapshot {
        self.last_backdrop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A disable/enable cycle can occur before the UI drains the FIFO.
    /// Never re-introduce an advertisement queued before the last disable.
    pub fn filter_obsolete_airpods(&self, snap: &mut TelemetrySnapshot) {
        if snap.seq <= self.airpods_cutoff.load(Ordering::Acquire) {
            strip_airpods(snap);
        }
    }

    /// P1-02: Called strictly on the UI thread to apply click-through and update `applied_ignore_cursor`
    /// ONLY when Win32 confirms style readback!
    pub fn apply_input_mode_on_ui_thread(&self, desired: InputMode) {
        let should_ignore = desired == InputMode::Ghost;
        self.desired_ignore_cursor
            .store(should_ignore, Ordering::Release);
        let Some(hwnd) = self.hwnd() else {
            return;
        };
        if self.applied_ignore_cursor.load(Ordering::Acquire) == should_ignore {
            return;
        }
        if window_ctrl::set_ignore_cursor_events(hwnd, should_ignore).is_ok() {
            self.applied_ignore_cursor
                .store(should_ignore, Ordering::Release);
        }
    }

    pub fn lift_auto_scene_override(&self) {
        self.manual_hidden.store(false, Ordering::Release);
        if self.was_auto_scene.load(Ordering::Relaxed)
            || self.last_scene().visibility == HudVisibility::Hidden
        {
            self.user_visibility_override.store(true, Ordering::Relaxed);
            self.session_unghost_override.store(true, Ordering::Relaxed);
            let _ = evaluate_and_sync_scene(self);
        }
    }
}

pub fn evaluate_and_sync_scene(state: &EngineState) -> Result<SceneSnapshot, String> {
    // P1-05: Serialize scene evaluation -> state update -> FIFO event emission so concurrent
    // callers (Loop 2, HID/BT scan, Ctrl+Shift+B hotkey, tray) can NEVER invert Ghost/InputMode!
    let _scene_guard = state
        .scene_eval_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prefs = state
        .prefs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let hwnd = state.hwnd();

    let wants_alt_peek = (state.base_ghost_active.load(Ordering::Relaxed)
        || state.manual_ghost.load(Ordering::Relaxed))
        && prefs.alt_peek_enabled;

    let mut probe = scene::probe_foreground_state(hwnd, wants_alt_peek);

    // Backup foreground-HWND change trigger alongside Win32 SetWinEventHook for instant backdrop tracking
    if !probe.self_focused && probe.foreground_hwnd != 0 {
        let prev_fg = state
            .last_foreground_hwnd
            .swap(probe.foreground_hwnd, Ordering::AcqRel);
        if prev_fg != 0 && prev_fg != probe.foreground_hwnd {
            state
                .context_switch_until_ms
                .store(now_ms().saturating_add(700), Ordering::Release);
            state.backdrop_wake.notify_one();
        }
    }

    if probe.self_focused || probe.is_system_overlay {
        let prev_ext = state
            .last_external_probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // Transient self-focus or OS IME/Search overlay must never hijack an active Desktop state
        // into Game/Cinema, nor unexpectedly break an already-active real Game/Cinema session.
        probe.fullscreen_on_hud_monitor = prev_ext.fullscreen_on_hud_monitor;
        probe.process_name = prev_ext.process_name;
        probe.window_class = prev_ext.window_class;
        probe.is_maximized = prev_ext.is_maximized;
        probe.has_window_frame = prev_ext.has_window_frame;
        probe.covers_monitor = prev_ext.covers_monitor;
        probe.covers_over_taskbar = prev_ext.covers_over_taskbar;
        probe.is_system_overlay = false;
        if !probe.fullscreen_on_hud_monitor {
            probe.d3d_exclusive_game = false;
        }
    } else {
        *state
            .last_external_probe
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = probe.clone();
    }

    // Read playback and owner together after resolving the external window. Neither a
    // transient overlay nor a stale foreground probe should restore an old media owner.
    let media_status = {
        let media = state.last_media.lock().unwrap_or_else(|e| e.into_inner());
        probe.sync_playback(&media)
    };

    // 2-poll (~600ms) time-gated entry debounce for Game / Cinema prevents concurrent scan/media
    // callers or transient 50ms splash frames from bypassing debounce and collapsing the Deck!
    let raw_scene = scene::classify_scene(&probe, media_status == MediaStatus::Playing);
    let raw_auto = matches!(
        raw_scene,
        SceneKind::Game | SceneKind::Cinema | SceneKind::Presentation
    );
    let now = now_ms();
    let confirmed_auto = if raw_auto {
        if state.was_auto_scene.load(Ordering::Relaxed) {
            true
        } else {
            let cur = state.auto_scene_streak.load(Ordering::Relaxed);
            let prev_ts = state.last_auto_streak_ms.load(Ordering::Relaxed);
            let next = if cur == 0 || now.saturating_sub(prev_ts) >= 220 {
                let incremented = cur.saturating_add(1);
                state
                    .auto_scene_streak
                    .store(incremented, Ordering::Relaxed);
                state.last_auto_streak_ms.store(now, Ordering::Relaxed);
                incremented
            } else {
                cur
            };
            next >= 2
        }
    } else {
        state.auto_scene_streak.store(0, Ordering::Relaxed);
        state.last_auto_streak_ms.store(0, Ordering::Relaxed);
        false
    };
    if raw_auto && !confirmed_auto {
        probe.fullscreen_on_hud_monitor = false;
        probe.d3d_exclusive_game = false;
        probe.presentation_mode = false;
    }

    let in_auto_scene = confirmed_auto;
    if in_auto_scene {
        state.ghost_deck_pinned.store(false, Ordering::Release);
    }
    let prev_auto = state.was_auto_scene.swap(in_auto_scene, Ordering::Relaxed);
    if prev_auto && !in_auto_scene {
        state
            .session_unghost_override
            .store(false, Ordering::Relaxed);
        state
            .user_visibility_override
            .store(false, Ordering::Relaxed);
    }

    let snap = scene::resolve_scene_snapshot(
        &probe,
        &prefs,
        media_status,
        state.manual_ghost.load(Ordering::Relaxed),
        state.session_unghost_override.load(Ordering::Relaxed),
        state.user_visibility_override.load(Ordering::Relaxed),
        state.ghost_available(),
        now < state.urgent_alert_until_ms.load(Ordering::Relaxed),
        state.is_dragging.load(Ordering::Relaxed)
            || state.ghost_deck_pinned.load(Ordering::Acquire),
    );

    state
        .base_ghost_active
        .store(snap.input_mode != InputMode::Interactive, Ordering::Relaxed);

    // P1-02: Never mutate Win32 HWND style from background Tokio threads; dispatch to UI thread!
    let should_ignore = snap.input_mode == InputMode::Ghost;
    let prev_desired = state
        .desired_ignore_cursor
        .swap(should_ignore, Ordering::AcqRel);
    if prev_desired != should_ignore
        || state.applied_ignore_cursor.load(Ordering::Acquire) != should_ignore
    {
        state.emit(EngineEvent::ApplyInputMode(snap.input_mode));
    }

    let changed = {
        let mut guard = state.last_scene.lock().unwrap_or_else(|e| e.into_inner());
        let diff = guard.scene != snap.scene
            || guard.visibility != snap.visibility
            || guard.input_mode != snap.input_mode
            || guard.media_state != snap.media_state
            || guard.manual_ghost != snap.manual_ghost
            || guard.fullscreen_on_hud_monitor != snap.fullscreen_on_hud_monitor
            || guard.quiet_hours != snap.quiet_hours
            || guard.foreground_process != snap.foreground_process
            || guard.ghost_available != snap.ghost_available
            || guard.alt_peek_enabled != snap.alt_peek_enabled;
        *guard = snap.clone();
        diff
    };
    if changed {
        state.emit(EngineEvent::Scene(snap.clone()));
    }
    Ok(snap)
}

fn critical_message(alerts: &[LowBatteryAlert], prefs: &UserPreferences) -> String {
    let name = |alert: &LowBatteryAlert| {
        prefs
            .notification_aliases
            .get(&alert.device_id)
            .unwrap_or(&alert.device_name)
            .clone()
    };
    if let [alert] = alerts {
        format!("{} 仅剩 {}%，请立即充电", name(alert), alert.percent)
    } else {
        let names: Vec<_> = alerts
            .iter()
            .map(|a| format!("{}({}%)", name(a), a.percent))
            .collect();
        format!("多台无线外设电量告急：{}", names.join("、"))
    }
}

/// P1-06: Delivers Windows OS Critical notifications, waiting cleanly for HWND readiness
/// without burning retry attempts before the GPUI window is created.
fn spawn_critical_os_notifications(state: &Arc<EngineState>, pending: Vec<LowBatteryAlert>) {
    if pending.is_empty() {
        return;
    }
    let engine = Arc::clone(state);
    tokio::spawn(async move {
        // Retry until delivery, token invalidation or shutdown. A slow
        // window creation must not consume the only Critical trigger.
        let mut retry_ms = 250;
        loop {
            if engine.shutting_down.load(Ordering::Acquire) {
                return;
            }
            let Some(host_hwnd) = engine.hwnd() else {
                if engine
                    .registry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .current_notifications(&pending, now_ms())
                    .is_empty()
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            };
            let st = Arc::clone(&engine);
            let candidates = pending.clone();
            let delivered = tokio::task::spawn_blocking(move || {
                let cur_scene = st
                    .last_scene
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let prefs_now = st.prefs.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let silent = cur_scene.quiet_hours
                    || cur_scene.scene == SceneKind::Cinema
                    || !prefs_now.alert_sound_enabled;
                if st.shutting_down.load(Ordering::Acquire) {
                    return true;
                }
                let alerts = st
                    .registry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .current_notifications(&candidates, now_ms());
                if alerts.is_empty() {
                    return true;
                }
                let msg = critical_message(&alerts, &prefs_now);

                scene::send_windows_critical_notification(
                    Some(host_hwnd),
                    "VoltDock 极低电量警报",
                    &msg,
                    silent,
                )
            })
            .await
            .unwrap_or(false);
            if delivered {
                break;
            }
            tokio::time::sleep(Duration::from_millis(retry_ms)).await;
            retry_ms = (retry_ms * 2).min(5_000);
        }
    });
}

/// Commit order is the UI FIFO order. The registry lock is held through
/// snapshot replacement and nonblocking enqueue for *every* publisher.
/// Never bootstrap the UI from the coalesced last_snapshot instead.
fn commit_scan(
    state: &EngineState,
    mut scan: ScanOutput,
    active_audio_ep: ActiveAudioEndpoint,
    expected_version: u64,
    coverage: Option<&BleCoverage>,
) -> Option<(Vec<LowBatteryAlert>, bool)> {
    let mut reg = state.registry.lock().unwrap_or_else(|e| e.into_inner());
    if state.shutting_down.load(Ordering::Acquire)
        || state.prefs_version.load(Ordering::Acquire) != expected_version
    {
        return None;
    }
    if !state
        .prefs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .experimental_airpods_ble
    {
        scan.readings.retain(|r| !r.id.starts_with("airpods-ble:"));
    }
    let ts = now_ms();
    reg.legacy_blocks.extend(scan.legacy_blocks);
    let res = reg.ingest_with_coverage(
        scan.readings,
        &scan.present_dongle_prefixes,
        Some(&active_audio_ep),
        ts,
        coverage,
    );
    let keys = reg.covered_bluetooth_keys();
    scan.unrecognized
        .retain(|u| !keys.contains(&crate::prefs::canonical_physical_key(&u.id)));
    scan.unrecognized
        .sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.name.cmp(&b.name)));
    if coverage.is_some() {
        // Cache only the final diagnostics, after both channels and preserved
        // unpolled devices have been accounted for.
        *state
            .last_bt_unrecognized
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = scan
            .unrecognized
            .iter()
            .filter(|u| u.id.starts_with("bt-unrec:"))
            .cloned()
            .collect();
    }
    reg.legacy_blocks.retain(|id, _| {
        res.devices.iter().any(|d| d.id == *id)
            || scan.unrecognized.iter().any(|u| u.id == *id)
            || scan
                .present_dongle_prefixes
                .iter()
                .any(|prefix| id.starts_with(prefix))
    });
    let mut snapshot = TelemetrySnapshot {
        legacy_blocks: reg.legacy_blocks.clone(),
        seq: 0,
        devices: res.devices,
        unrecognized: scan.unrecognized,
        alerts: res.alerts,
        scan_duration_ms: scan.scan_duration_ms,
        updated_at_ms: ts,
        active_audio_output: active_audio_ep.name,
    };
    publish_locked(state, &mut snapshot);
    strip_transient_flags(&mut snapshot);
    *state
        .last_snapshot
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
    Some((
        res.os_notify_alerts,
        state.learned_target.is_some() && reg.pending_learned_profiles().is_some(),
    ))
}

fn publish_locked(state: &EngineState, snap: &mut TelemetrySnapshot) {
    snap.seq = state.seq.fetch_add(1, Ordering::Relaxed) + 1;
    // Urgent alerts must not hold Cinema open if both scan channels stop.
    let until = snap
        .alerts
        .iter()
        .filter(|a| a.severity >= AlertSeverity::Urgent)
        .filter_map(|a| snap.devices.iter().find(|d| d.id == a.device_id))
        .map(|d| {
            d.observed_at_ms
                .saturating_add(crate::model::ONLINE_STALE_MS)
        })
        .max()
        .unwrap_or_default();
    state.urgent_alert_until_ms.store(until, Ordering::Relaxed);
    state.emit(EngineEvent::Telemetry(snap.clone()));
}

fn publish_ingest_result(
    state: &Arc<EngineState>,
    scan: ScanOutput,
    active_audio_ep: ActiveAudioEndpoint,
    expected_version: u64,
    coverage: Option<&BleCoverage>,
) -> bool {
    let Some((pending, has_pending_rates)) =
        commit_scan(state, scan, active_audio_ep, expected_version, coverage)
    else {
        return false;
    };
    if has_pending_rates {
        let st_save = Arc::clone(state);
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || flush_learned_rates_sync(&st_save)).await;
        });
    }

    spawn_critical_os_notifications(state, pending);
    let _ = evaluate_and_sync_scene(state);
    true
}

/// P1-19: Fast HID + ACPI scan running under `hid_scan_gate` — NEVER blocked by slow BLE GATT!
async fn run_fast_hid_scan(
    state: &Arc<EngineState>,
    force_hid_refresh: bool,
) -> Result<(), String> {
    let _guard = state.hid_scan_gate.lock().await;
    if state.shutting_down.load(Ordering::Acquire) {
        return Err("shutting down".into());
    }
    let version = state.prefs_version.load(Ordering::Acquire);
    let prefs = state
        .prefs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let cached_ep = {
        let m = state.last_media.lock().unwrap_or_else(|e| e.into_inner());
        ActiveAudioEndpoint {
            name: m.active_output_name.clone(),
            container_id: m.active_output_container_id.clone(),
        }
    };
    let cached_bt_u = state
        .last_bt_unrecognized
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let covered_bt = state
        .registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .covered_bluetooth_keys();

    let scan_out = tokio::task::spawn_blocking(move || {
        let audio_ep = if cached_ep.name.is_some() || cached_ep.container_id.is_some() {
            cached_ep
        } else {
            media::query_active_audio_endpoint()
        };
        let res = scan_all_devices_ex(
            prefs.include_system_battery,
            false, // AirPods belong to decoupled BT channel
            false, // Never run BLE GATT inside fast HID gate!
            force_hid_refresh,
            &cached_bt_u,
            &covered_bt,
            None,
        );
        (res, audio_ep)
    })
    .await
    .map_err(|e| e.to_string())?;

    let (scan, active_audio_ep) = scan_out;
    publish_ingest_result(state, scan, active_audio_ep, version, None);
    Ok(())
}

/// A preferences change can invalidate an in-flight result. Retry it once rather
/// than treating a discarded snapshot as a successful empty scan.
async fn run_full_scan(state: &Arc<EngineState>, force: bool) -> Result<(), String> {
    for _ in 0..2 {
        if run_bluetooth_scan(state, force).await? {
            return Ok(());
        }
    }
    Err("扫描时设置已更改，请重新扫描".into())
}

async fn refresh_background(state: &Arc<EngineState>, force: bool) {
    let result = run_full_scan(state, force).await;
    let mut refresh = state.refresh.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(status) = refresh.finish(false, result) {
        state.emit(EngineEvent::Scan(status));
    }
}

/// P1-19 & P1-20: Independent Bluetooth PnP + BLE GATT + AirPods channel under `bt_scan_gate`.
async fn run_bluetooth_scan(
    state: &Arc<EngineState>,
    force_gatt_refresh: bool,
) -> Result<bool, String> {
    let _guard = state.bt_scan_gate.lock().await;
    if state.shutting_down.load(Ordering::Acquire) {
        return Err("shutting down".into());
    }
    let started = std::time::Instant::now();
    let start_prefs_ver = state.prefs_version.load(Ordering::Acquire);
    let airpods_enabled = state
        .prefs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .experimental_airpods_ble;
    let tx_for_ui = state.tx.clone();

    let bt_out = tokio::task::spawn_blocking(move || {
        let ui_dispatch = move |task: Box<dyn FnOnce() + Send>| {
            let _ = tx_for_ui.send(EngineEvent::RunOnMainThread(task));
        };
        scan_bluetooth_channel(airpods_enabled, force_gatt_refresh, Some(&ui_dispatch))
    })
    .await
    .map_err(|e| e.to_string())?;

    if state.shutting_down.load(Ordering::Acquire) {
        return Err("shutting down".into());
    }

    if state.prefs_version.load(Ordering::Acquire) != start_prefs_ver {
        return Ok(false);
    }
    // Do not hold the fast gate during the WinRT scan. The combined pass
    // is the sole producer of diagnostics; never append raw PnP rows again.
    let _hid_guard = state.hid_scan_gate.lock().await;
    let include_sys = state
        .prefs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .include_system_battery;
    let mut covered_bt = HashSet::new();
    for r in &bt_out.readings {
        add_reading_keys(&mut covered_bt, r);
    }
    let mut scan = tokio::task::spawn_blocking(move || {
        scan_all_devices_ex(
            include_sys,
            false,
            false,
            false,
            &bt_out.unrecognized,
            &covered_bt,
            None,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    scan.readings.extend(bt_out.readings);
    // Bluetooth and HID run sequentially, including the wait for the HID gate.
    scan.scan_duration_ms = started.elapsed().as_millis() as u64;
    let ep = {
        let m = state.last_media.lock().unwrap_or_else(|e| e.into_inner());
        ActiveAudioEndpoint {
            name: m.active_output_name.clone(),
            container_id: m.active_output_container_id.clone(),
        }
    };
    let has_readings = !scan.readings.is_empty();
    let committed = publish_ingest_result(state, scan, ep, start_prefs_ver, Some(&bt_out.coverage));
    if committed {
        check_scan_coverage(
            bt_out.enumeration_complete,
            bt_out.coverage.complete,
            has_readings,
        )?;
    }
    Ok(committed)
}

fn check_scan_coverage(
    enumerated: bool,
    identified: bool,
    has_readings: bool,
) -> Result<(), String> {
    match (enumerated, identified, has_readings) {
        (false, _, true) => Err("蓝牙枚举未完成，已保留可用读数".into()),
        (_, false, false) | (false, _, false) => Err("蓝牙设备枚举未完成，请稍后重试".into()),
        _ => Ok(()),
    }
}

fn backdrop_interval(dragging: bool, in_context_switch: bool, idle_ms: u64) -> Duration {
    Duration::from_millis(if in_context_switch {
        45
    } else if dragging {
        55
    } else if idle_ms < 1200 {
        140
    } else if idle_ms < 3500 {
        220
    } else {
        450
    })
}

fn spawn_backdrop_sample(state: &Arc<EngineState>, force: bool) {
    if state
        .backdrop_sampling_in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    if state.is_manual_hidden() {
        state
            .backdrop_sampling_in_flight
            .store(false, Ordering::Release);
        return;
    }

    let Some(hwnd) = state.hwnd() else {
        state
            .backdrop_sampling_in_flight
            .store(false, Ordering::Release);
        return;
    };
    if !window_ctrl::is_window_visible(hwnd) {
        state
            .backdrop_sampling_in_flight
            .store(false, Ordering::Release);
        return;
    }
    let vis = state
        .last_scene
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .visibility;
    if vis == HudVisibility::Hidden {
        state
            .backdrop_sampling_in_flight
            .store(false, Ordering::Release);
        return;
    }

    let prev_tone = if state.has_sampled_backdrop.load(Ordering::Acquire) {
        Some(
            state
                .last_backdrop
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recommended_tone
                .clone(),
        )
    } else {
        None
    };

    let st = Arc::clone(state);
    tokio::spawn(async move {
        let sampled = tokio::task::spawn_blocking(move || {
            backdrop::sample_desktop_perimeter(Some(hwnd), prev_tone.as_deref())
        })
        .await
        .ok()
        .flatten();

        if let Some(raw_next) = sampled {
            let first = !st.has_sampled_backdrop.swap(true, Ordering::AcqRel);
            let now = now_ms();
            let ctx = backdrop::BackdropMotionContext {
                context_switch: force || now < st.context_switch_until_ms.load(Ordering::Acquire),
                dragging: st.is_dragging.load(Ordering::Acquire),
            };
            let next = st
                .backdrop_smoother
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .smooth(raw_next, ctx, now);
            let should_emit = {
                let mut guard = st.last_backdrop.lock().unwrap_or_else(|e| e.into_inner());
                let changed =
                    first || force || backdrop::backdrop_changed_meaningfully(&guard, &next);
                if changed {
                    *guard = next.clone();
                }
                changed
            };
            if should_emit {
                st.last_backdrop_change_ms.store(now, Ordering::Relaxed);
                st.emit(EngineEvent::Backdrop(next));
            }
        }
        st.backdrop_sampling_in_flight
            .store(false, Ordering::Release);
    });
}

fn strip_airpods(snap: &mut TelemetrySnapshot) {
    snap.devices.retain(|d| !d.id.starts_with("airpods-ble:"));
    snap.alerts
        .retain(|a| !a.device_id.starts_with("airpods-ble:"));
    snap.legacy_blocks
        .retain(|id, _| !id.starts_with("airpods-ble:"));
    snap.unrecognized
        .retain(|u| !crate::prefs::canonical_physical_key(&u.id).starts_with("airpods-ble:"));
}

/// Same lock order as commit_scan: registry -> snapshot -> FIFO.
/// The cached copy never contains transient flags.
fn apply_alert_action(state: &EngineState, token: &AlertToken, until: Option<u64>) -> bool {
    let mut reg = state.registry.lock().unwrap_or_else(|e| e.into_inner());
    let mut guard = state
        .last_snapshot
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(snap) = guard.as_mut() else {
        return false;
    };
    if !snap.alerts.iter().any(|a| AlertToken::from(a) == *token) {
        return false;
    }
    let ok = match until {
        Some(until) => reg.snooze_device_checked(
            &token.device_id,
            token.severity,
            token.triggered_at_ms,
            until,
        ),
        None => reg.dismiss_device_alert_checked(
            &token.device_id,
            token.severity,
            token.triggered_at_ms,
        ),
    };
    if ok {
        snap.alerts.retain(|a| AlertToken::from(a) != *token);
        publish_locked(state, snap);
    }
    ok
}

fn commit_preferences(state: &EngineState, prefs: UserPreferences) {
    let mut reg = state.registry.lock().unwrap_or_else(|e| e.into_inner());
    let airpods_enabled = prefs.experimental_airpods_ble;
    reg.set_low_threshold(prefs.low_threshold);
    reg.set_blocked_keys(prefs.blocked_keys.clone());
    let disabling = {
        let mut current = state.prefs.lock().unwrap_or_else(|e| e.into_inner());
        let disabling = current.experimental_airpods_ble && !airpods_enabled;
        *current = prefs;
        state.prefs_version.fetch_add(1, Ordering::AcqRel);
        disabling
    };
    if !airpods_enabled {
        state
            .airpods_cutoff
            .store(state.seq.load(Ordering::Relaxed), Ordering::Release);
        reg.remove_airpods();
        if disabling {
            state
                .last_bt_unrecognized
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
    }
    let mut guard = state
        .last_snapshot
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(snap) = guard.as_mut() {
        let before = (
            snap.devices.len(),
            snap.alerts.len(),
            snap.unrecognized.len(),
        );
        snap.alerts
            .retain(|a| !reg.is_device_blocked(&a.device_id, &a.device_id, None));
        if !airpods_enabled {
            strip_airpods(snap);
        }
        if disabling
            || before
                != (
                    snap.devices.len(),
                    snap.alerts.len(),
                    snap.unrecognized.len(),
                )
        {
            publish_locked(state, snap);
        }
    }
}

/// Joining in a reaper also bounds the wait for TLS and COM destructors.
/// On timeout, detach; the media worker owns its resources until it exits.
fn join_with_timeout(handle: JoinHandle<()>, timeout: Duration) -> bool {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("media-reaper".into())
        .spawn(move || {
            let _ = tx.send(handle.join().is_ok());
        })
        .is_err()
    {
        return false;
    }
    rx.recv_timeout(timeout).unwrap_or(false)
}

impl EngineHandle {
    pub fn start(initial_prefs: UserPreferences) -> (Self, UnboundedReceiver<EngineEvent>) {
        let (tx, rx) = unbounded_channel();
        let state = Arc::new(EngineState::new(initial_prefs, tx));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .thread_name("voltdock-worker")
            .enable_all()
            .build()
            .expect("failed to build Tokio runtime");

        pnp_watch::start_pnp_watcher();
        let pnp_notify = pnp_watch::pnp_notify();
        let power_notify = Arc::new(tokio::sync::Notify::new());
        let bt_pnp_notify = Arc::new(tokio::sync::Notify::new());

        // Loop 0: 400ms ACPI power/charging watcher
        {
            let power_notify_tx = Arc::clone(&power_notify);
            let eng_pwr = Arc::clone(&state);
            runtime.spawn(async move {
                let mut prev = pnp_watch::read_acpi_power_signature();
                loop {
                    if eng_pwr.shutting_down.load(Ordering::Acquire) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    let cur = pnp_watch::read_acpi_power_signature();
                    if cur != prev {
                        prev = cur;
                        power_notify_tx.notify_one();
                    }
                }
            });
        }

        // Loop 1A: Fast HID + ACPI channel (1.5s + PnP + ACPI wakeups — never stalled by BLE!)
        {
            let eng_hw = Arc::clone(&state);
            let bt_wake = Arc::clone(&bt_pnp_notify);
            runtime.spawn(async move {
                let mut last_handled_pnp_gen = pnp_watch::pnp_generation();
                let _ = run_fast_hid_scan(&eng_hw, true).await;
                let mut next_tick = tokio::time::Instant::now() + Duration::from_millis(1500);
                let mut last_power_scan = None::<tokio::time::Instant>;
                let mut pending_followup = false;
                loop {
                    if eng_hw.shutting_down.load(Ordering::Acquire) {
                        break;
                    }
                    tokio::select! {
                        _ = pnp_notify.notified() => {
                            if pnp_watch::pnp_generation() == last_handled_pnp_gen {
                                continue;
                            }
                            let burst_start = std::time::Instant::now();
                            loop {
                                let gen_before = pnp_watch::pnp_generation();
                                let elapsed = burst_start.elapsed();
                                if elapsed >= Duration::from_millis(550) {
                                    break;
                                }
                                let wait = Duration::from_millis(180)
                                    .min(Duration::from_millis(550).saturating_sub(elapsed));
                                tokio::time::sleep(wait).await;
                                if pnp_watch::pnp_generation() == gen_before {
                                    break;
                                }
                            }
                            last_handled_pnp_gen = pnp_watch::pnp_generation();
                            let _ = run_fast_hid_scan(&eng_hw, true).await;
                            bt_wake.notify_one();
                            pending_followup = true;
                            next_tick = tokio::time::Instant::now() + Duration::from_millis(1300);
                        }
                        _ = power_notify.notified() => {
                            if last_power_scan.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
                                continue;
                            }
                            last_power_scan = Some(tokio::time::Instant::now());
                            let _ = run_fast_hid_scan(&eng_hw, false).await;
                        }
                        _ = tokio::time::sleep_until(next_tick) => {
                            let is_followup = pending_followup;
                            pending_followup = false;
                            let _ = run_fast_hid_scan(&eng_hw, is_followup).await;
                            next_tick = tokio::time::Instant::now() + Duration::from_millis(1500);
                        }
                    }
                }
            });
        }

        // Loop 1B: Decoupled Bluetooth PnP + WinRT BLE GATT + AirPods channel (6s + PnP)
        {
            let eng_bt = Arc::clone(&state);
            runtime.spawn(async move {
                refresh_background(&eng_bt, true).await;
                let mut next_bt = tokio::time::Instant::now() + Duration::from_secs(6);
                loop {
                    if eng_bt.shutting_down.load(Ordering::Acquire) {
                        break;
                    }
                    tokio::select! {
                        _ = bt_pnp_notify.notified() => {
                            refresh_background(&eng_bt, true).await;
                            next_bt = tokio::time::Instant::now() + Duration::from_secs(6);
                        }
                        _ = tokio::time::sleep_until(next_bt) => {
                            refresh_background(&eng_bt, false).await;
                            next_bt = tokio::time::Instant::now() + Duration::from_secs(6);
                        }
                    }
                }
            });
        }

        // Loop 2: Scene + Alt-Peek monitor (100ms ONLY while Desktop Ghost Alt-Peek is actionable; calm 300-450ms otherwise)
        {
            let eng_scene = Arc::clone(&state);
            runtime.spawn(async move {
                loop {
                    if eng_scene.shutting_down.load(Ordering::Acquire) {
                        break;
                    }
                    let snap = evaluate_and_sync_scene(&eng_scene).ok();
                    let manual_hidden = eng_scene.is_manual_hidden();
                    let fast_peek = !manual_hidden
                        && eng_scene.base_ghost_active.load(Ordering::Relaxed)
                        && snap.as_ref().is_some_and(|s| {
                            s.alt_peek_enabled
                                && s.visibility == HudVisibility::Normal
                                && s.scene == SceneKind::Desktop
                        });
                    let delay_ms = if fast_peek {
                        100
                    } else if manual_hidden
                        || snap
                            .as_ref()
                            .is_some_and(|s| s.visibility == HudVisibility::Hidden)
                    {
                        450
                    } else {
                        300
                    };
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
            });
        }

        // Loop 2b: Event-woken desktop-switch burst (45ms) + calm steady/dynamic cadence (140–200ms).
        {
            let eng_bg = Arc::clone(&state);
            let wake = Arc::clone(&state.backdrop_wake);
            runtime.spawn(async move {
                let mut first = true;
                loop {
                    if eng_bg.shutting_down.load(Ordering::Acquire) {
                        break;
                    }
                    spawn_backdrop_sample(&eng_bg, first);
                    if eng_bg.has_sampled_backdrop.load(Ordering::Acquire) {
                        first = false;
                    }
                    let now = now_ms();
                    let in_ctx = now < eng_bg.context_switch_until_ms.load(Ordering::Acquire);
                    let last_chg = eng_bg.last_backdrop_change_ms.load(Ordering::Relaxed);
                    let delay = backdrop_interval(
                        first || eng_bg.is_dragging.load(Ordering::Acquire),
                        in_ctx,
                        now.saturating_sub(last_chg),
                    );
                    tokio::select! {
                        _ = wake.notified() => {}
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            });
        }

        // Loop 3: Dedicated OS thread owning COM apartment + cached WASAPI AudioMonitor (P2-01, P2-04)
        {
            let eng_media = Arc::clone(&state);
            let handle = std::thread::Builder::new()
                .name("voltdock-media".into())
                .spawn(move || {
                    let mut monitor = media::AudioMonitor::new();
                    let mut tick = 0u64;
                    let mut last_emitted_peak = -1.0_f32;
                    loop {
                        if eng_media.shutting_down.load(Ordering::Acquire) {
                            break;
                        }
                        let manual_hidden = eng_media.is_manual_hidden();
                        let (vis, media_enabled) = {
                            let sc = eng_media
                                .last_scene
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .visibility;
                            let en = eng_media
                                .prefs
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .media_pill_enabled;
                            (sc, en)
                        };
                        let win_visible = !manual_hidden
                            && eng_media.hwnd().is_some_and(window_ctrl::is_window_visible);
                        let expanded_ov = eng_media.expanded_overview.load(Ordering::Acquire);
                        let allow_peak = (media_enabled || expanded_ov)
                            && win_visible
                            && vis == HudVisibility::Normal;

                        if tick.is_multiple_of(8) {
                            let snap = monitor.query_media(allow_peak);
                            let changed = {
                                let mut guard = eng_media
                                    .last_media
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                let diff = !media_visually_equal(&guard, &snap);
                                *guard = snap.clone();
                                diff
                            };
                            if changed {
                                last_emitted_peak = snap.audio_peak;
                                eng_media.emit(EngineEvent::Media(snap));
                            } else if allow_peak
                                && (snap.audio_peak - last_emitted_peak).abs() >= 0.025
                            {
                                last_emitted_peak = snap.audio_peak;
                                eng_media.emit(EngineEvent::MediaPeak(last_emitted_peak));
                            }
                        } else if allow_peak {
                            let is_playing = eng_media
                                .last_media
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .status
                                == MediaStatus::Playing;
                            if is_playing {
                                let peak = monitor.sample_peak_only();
                                if (peak - last_emitted_peak).abs() >= 0.025 {
                                    last_emitted_peak = peak;
                                    eng_media.emit(EngineEvent::MediaPeak(peak));
                                }
                            }
                        }

                        tick = tick.wrapping_add(1);
                        std::thread::sleep(Duration::from_millis(110));
                    }
                })
                .ok();
            *state.media_thread.lock().unwrap_or_else(|e| e.into_inner()) = handle;
        }

        (Self { state, runtime }, rx)
    }

    /// P1-19: Single-flight manual refresh — coalesces rapid clicks into at most 1 follow-up run
    /// instead of hammering HID/GATT queues and clearing backoff repeatedly!
    pub fn refresh_now(&self) {
        {
            let mut refresh = self.state.refresh.lock().unwrap_or_else(|e| e.into_inner());
            if !refresh.request() {
                return;
            }
            self.state.emit(EngineEvent::Scan(ScanStatus::Scanning));
        }
        let st = Arc::clone(&self.state);
        self.runtime.spawn(async move {
            loop {
                let fast = run_fast_hid_scan(&st, true).await;
                let full = run_full_scan(&st, true).await;
                // Deciding whether to yield ownership and marking Idle
                // are one atomic transition relative to the click handler.
                let mut refresh = st.refresh.lock().unwrap_or_else(|e| e.into_inner());
                if st.shutting_down.load(Ordering::Acquire) {
                    break;
                }
                if let Some(status) = refresh.finish(true, fast.and(full)) {
                    st.emit(EngineEvent::Scan(status));
                    break;
                }
            }
        });
    }

    pub fn control_media(&self, action: &'static str) {
        let st = Arc::clone(&self.state);
        self.runtime.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || media::control_media(action)).await;
            tokio::time::sleep(Duration::from_millis(120)).await;
            let allow_peak = {
                let vis = st
                    .last_scene
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .visibility;
                let win_vis =
                    !st.is_manual_hidden() && st.hwnd().is_some_and(window_ctrl::is_window_visible);
                vis == HudVisibility::Normal && win_vis
            };
            if let Ok(snap) =
                tokio::task::spawn_blocking(move || media::query_media(allow_peak)).await
            {
                *st.last_media.lock().unwrap_or_else(|e| e.into_inner()) = snap.clone();
                st.emit(EngineEvent::Media(snap));
                let _ = evaluate_and_sync_scene(&st);
            }
        });
    }

    pub fn toggle_ghost_mode(&self, desired: Option<bool>) -> Result<SceneSnapshot, String> {
        if !self.state.ghost_available() {
            return Err("系统托盘与全局快捷键均不可用，已禁用穿透模式以防无法恢复".into());
        }
        let currently_ghost = self.state.base_ghost_active.load(Ordering::Relaxed);
        let target = desired.unwrap_or(!currently_ghost);

        if target {
            self.state.manual_ghost.store(true, Ordering::Relaxed);
            self.state.ghost_deck_pinned.store(false, Ordering::Release);
            self.state
                .session_unghost_override
                .store(false, Ordering::Relaxed);
        } else {
            self.state.manual_ghost.store(false, Ordering::Relaxed);
            self.state.ghost_deck_pinned.store(false, Ordering::Release);
            if self.state.was_auto_scene.load(Ordering::Relaxed) {
                self.state
                    .session_unghost_override
                    .store(true, Ordering::Relaxed);
            }
        }
        evaluate_and_sync_scene(&self.state)
    }

    /// P1-08: Version-checked snooze; returns `false` if alert escalated/changed before user click.
    pub fn snooze_alert(&self, token: &AlertToken, minutes: u32) -> bool {
        let clamped_mins = minutes.clamp(5, 180) as u64;
        let until = now_ms().saturating_add(clamped_mins * 60_000);
        let ok = apply_alert_action(&self.state, token, Some(until));
        if ok {
            let _ = evaluate_and_sync_scene(&self.state);
        }
        ok
    }

    pub fn dismiss_alert(&self, token: &AlertToken) -> bool {
        let ok = apply_alert_action(&self.state, token, None);
        if ok {
            let _ = evaluate_and_sync_scene(&self.state);
        }
        ok
    }

    pub fn set_preferences(&self, prefs: UserPreferences) -> Result<SceneSnapshot, String> {
        let enabled = prefs.experimental_airpods_ble;
        commit_preferences(&self.state, prefs);
        airpods_ble::set_enabled(enabled);
        evaluate_and_sync_scene(&self.state)
    }

    pub fn trigger_backdrop_sample(&self, force: bool) {
        if force {
            self.state
                .context_switch_until_ms
                .store(now_ms().saturating_add(500), Ordering::Release);
            self.state.backdrop_wake.notify_one();
        }
        let st = Arc::clone(&self.state);
        self.runtime.spawn(async move {
            spawn_backdrop_sample(&st, force);
        });
    }

    /// Invoked immediately by Win32 `SetWinEventHook` on foreground/minimize/virtual-desktop switches.
    pub fn notify_desktop_context_changed(&self) {
        self.state
            .context_switch_until_ms
            .store(now_ms().saturating_add(700), Ordering::Release);
        self.state.backdrop_wake.notify_one();
    }

    /// P2-04: Strictly idempotent shutdown sequence joining background media thread cleanly.
    pub fn shutdown_cleanly(&self) {
        if self.state.shutdown_completed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.state.shutting_down.store(true, Ordering::Release);
        self.state.backdrop_wake.notify_one();
        crate::audio_chime::stop_chimes();
        pnp_watch::stop_pnp_watcher();
        airpods_ble::set_enabled(false);

        // Join the dedicated COM/WASAPI media thread so `AudioMonitor::drop` runs deterministically
        if let Some(handle) = self
            .state
            .media_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = join_with_timeout(handle, Duration::from_millis(600));
        }

        self.state
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot_active_anchors_for_shutdown(now_ms());
        flush_learned_rates_sync(&self.state);
        let hwnd = self.state.hwnd();
        if let Some(h) = hwnd {
            window_ctrl::remove_window_subclass(h);
        }
        scene::cleanup_windows_notification(hwnd);
        self.state.clear_hwnd();
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::model::{
        BatteryPrecision, ChargingState, ConnectionState, DataFreshness, DeviceBattery, DeviceKind,
        TransportKind,
    };

    #[test]
    fn learned_store_migrates_legacy_and_never_overwrites_unreadable_or_unknown_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("learned_rates.json");
        assert!(read_learned_profiles(&path).unwrap().is_none());
        std::fs::write(&path, r#"{"a":1.25}"#).unwrap();
        let profiles = read_learned_profiles(&path).unwrap().unwrap();
        assert_eq!(profiles["a"].discharge_rate, Some(1.25));
        let store = LearnedStore {
            version: 2,
            profiles,
        };
        write_learned_store_atomic(&path, &store).unwrap();
        assert_eq!(
            read_learned_profiles(&path).unwrap().unwrap()["a"].discharge_rate,
            Some(1.25)
        );
        for bad in ["{", r#"{"version":2}"#, r#"{"version":3,"profiles":{}}"#] {
            std::fs::write(&path, bad).unwrap();
            assert!(write_learned_store_atomic(&path, &store).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
        }
        assert!(read_learned_profiles(dir.path()).is_err());
    }

    #[test]
    fn audit_edge_future_learning_data_is_not_downgraded() {
        // Exercise the real load/flush path in a child process with private app data.
        const MARKER: &str = "VOLTDOCK_AUDIT_TEMP_DIR";
        if std::env::var_os(MARKER).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("VoltDock");
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("learned_rates.json");
            let original = r#"{"version":999,"future_profiles":{"mouse":{"v":42}}}"#;
            std::fs::write(&path, original).unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "engine::tests::audit_edge_future_learning_data_is_not_downgraded",
                    "--nocapture",
                ])
                .env("LOCALAPPDATA", temp.path())
                .env("APPDATA", temp.path())
                .env(MARKER, temp.path())
                .output()
                .unwrap();
            assert!(child.status.success(), "{:?}", child);
            assert!(String::from_utf8_lossy(&child.stdout).contains("completed isolated flush"));
            assert_eq!(std::fs::read_to_string(path).unwrap(), original);
            return;
        }
        let expected = PathBuf::from(std::env::var_os(MARKER).unwrap())
            .join("VoltDock")
            .join("learned_rates.json");
        assert_eq!(learned_rates_path().unwrap(), expected);
        assert_eq!(
            std::fs::read_to_string(expected).unwrap(),
            r#"{"version":999,"future_profiles":{"mouse":{"v":42}}}"#
        );
        let (tx, _rx) = unbounded_channel();
        let s = EngineState::new(
            crate::prefs::HudPreferences::default().to_backend_prefs(),
            tx,
        );
        let mut reg = s.registry.lock().unwrap();
        let mouse = crate::model::RawBatteryReading {
            id: "synthetic".into(),
            merge_key: None,
            container_id: None,
            name: "mouse".into(),
            vendor: "test".into(),
            kind: DeviceKind::Mouse,
            transport: TransportKind::HidPlusPlus,
            protocol_label: "HID".into(),
            source_priority: 50,
            percent: 50,
            precision: BatteryPrecision::Exact,
            charging: ChargingState::Discharging,
            connection: ConnectionState::Online,
            voltage_mv: None,
            native_eta_minutes: None,
            sub_batteries: None,
            source_note: None,
            retain_on_sleep: true,
            telemetry_unavailable: false,
            preserved_observed_at_ms: None,
        };
        for t in [1_000, 61_000, 121_000, 181_000] {
            reg.ingest(vec![mouse.clone()], &HashSet::new(), None, t);
        }
        reg.snapshot_active_anchors_for_shutdown(181_000);
        drop(reg);
        flush_learned_rates_sync(&s);
        println!("completed isolated flush");
    }

    #[test]
    fn os_alerts_use_current_aliases_and_distinguish_identical_models() {
        let mut ui = crate::prefs::HudPreferences::default();
        ui.overrides.entry("a".into()).or_default().alias = Some("  主力鼠标  ".into());
        ui.overrides.entry("b".into()).or_default().alias = Some("  ".into());
        let prefs = ui.to_backend_prefs();
        let alerts = ["a", "b"].map(|id| LowBatteryAlert {
            device_id: id.into(),
            device_name: "PRO 2".into(),
            kind: DeviceKind::Mouse,
            percent: 4,
            severity: AlertSeverity::Critical,
            triggered_at_ms: 1,
            snoozed_until_ms: None,
            is_fresh_trigger: true,
        });
        assert_eq!(
            critical_message(&alerts[..1], &prefs),
            "主力鼠标 仅剩 4%，请立即充电"
        );
        assert_eq!(
            critical_message(&alerts, &prefs),
            "多台无线外设电量告急：主力鼠标(4%)、PRO 2(4%)"
        );
    }

    #[test]
    fn hid_success_does_not_mask_bluetooth_enumeration_failure() {
        assert!(
            check_scan_coverage(false, false, true)
                .unwrap_err()
                .contains("保留")
        );
        assert!(check_scan_coverage(false, false, false).is_err());
        assert!(check_scan_coverage(true, false, true).is_ok());
        assert!(check_scan_coverage(true, true, false).is_ok());
    }

    #[test]
    fn queued_refresh_finishes_once_and_only_after_both_channels() {
        let mut state = RefreshState::Idle;
        assert_eq!(state.finish(false, Ok(())), Some(ScanStatus::Ready));
        assert!(state.request());
        assert!(state.finish(false, Ok(())).is_none());
        assert!(!state.request());
        assert!(!state.request());
        assert!(state.finish(true, Err("superseded".into())).is_none());
        assert!(state.finish(false, Ok(())).is_none());
        assert_eq!(
            state.finish(true, Err("BT".into())),
            Some(ScanStatus::Failed("BT".into()))
        );
        assert_eq!(state.finish(false, Ok(())), Some(ScanStatus::Ready));
    }

    #[test]
    fn scanner_lock_excludes_second_owner_and_recovers() {
        let dir =
            std::env::temp_dir().join(format!("voltdock-lock-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir(&dir).unwrap();
        let first = lock_scanner(&dir).unwrap();
        assert_eq!(
            lock_scanner(&dir).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(first);
        drop(lock_scanner(&dir).unwrap());
        std::fs::remove_file(dir.join("scanner.lock")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn p1_07_strip_transient_flags_prevents_other_device_replay() {
        let mut snap = TelemetrySnapshot {
            legacy_blocks: HashMap::new(),
            seq: 10,
            devices: vec![DeviceBattery {
                id: "c".into(),
                name: "Mouse C".into(),
                vendor: "Logi".into(),
                kind: DeviceKind::Mouse,
                transport: TransportKind::HidPlusPlus,
                protocol_label: "HID++".into(),
                percent: 50,
                precision: BatteryPrecision::Exact,
                charging: ChargingState::Charging,
                connection: ConnectionState::Online,
                freshness: DataFreshness::Live,
                voltage_mv: None,
                online: true,
                observed_at_ms: 1000,
                last_seen_ms: 1000,
                drain_rate_per_hour: None,
                eta_minutes: None,
                forecast_eta_minutes: None,
                forecast_source: crate::model::ForecastSource::None,
                forecast_rate_per_hour: None,
                regime_active_ms: 0,
                telemetry_unavailable: false,
                history: Vec::new(),
                sub_batteries: None,
                is_active_audio_output: false,
                just_plugged_in: true,
                just_reached_full: true,
                source_note: None,
            }],
            unrecognized: Vec::new(),
            alerts: vec![LowBatteryAlert {
                device_id: "b".into(),
                device_name: "KB B".into(),
                kind: DeviceKind::Keyboard,
                percent: 8,
                severity: AlertSeverity::Urgent,
                triggered_at_ms: 999,
                snoozed_until_ms: None,
                is_fresh_trigger: true,
            }],
            scan_duration_ms: 12,
            updated_at_ms: 1000,
            active_audio_output: None,
        };
        strip_transient_flags(&mut snap);
        assert!(!snap.devices[0].just_plugged_in);
        assert!(!snap.devices[0].just_reached_full);
        assert!(!snap.alerts[0].is_fresh_trigger);
    }
}
