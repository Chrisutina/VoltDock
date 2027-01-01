//! Pure, headless, HWND-independent HUD state reducer (`HudState`) with full regression coverage.
//! Resolves P1-04, P1-05, P1-07, P1-09, P1-11, P1-13, P1-14, P1-17, P1-18, P2-01, P2-10.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio_chime::ChimeKind;
use crate::model::ScanStatus;
use crate::model::{
    AlertSeverity, BackdropSnapshot, BatteryPrecision, ChargingState, ConnectionState,
    CustomPosition, DataFreshness, DeviceBattery, DeviceKind, DockEdge, HudVisibility, InputMode,
    LowBatteryAlert, MediaSnapshot, MonitorAnchor, ONLINE_STALE_MS, SceneKind, SceneSnapshot,
    TelemetrySnapshot, TransportKind, UnrecognizedDevice, now_ms,
};
use crate::prefs::{
    BlockedDeviceRecord, HudPreferences, ResolvedGlassTone, ThemeMode, TrackedScannedDevice,
    canonical_physical_key,
};
use crate::telemetry_ui::{
    CompactItemWidthSpec, CompactSelection, WindowDimOpts, can_warn_low_battery,
    compute_window_dimensions, get_alert_thresholds, has_current_power, has_stale_reading,
    is_live_charging, is_vertical_edge, reconcile_active_alerts, resolve_device,
    select_compact_devices, should_show_deck_media_bar,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeckTab {
    #[default]
    Overview = 0,
    Devices = 1,
    Settings = 2,
}

impl DeckTab {
    pub fn index(self) -> usize {
        self as usize
    }
}

impl ScanStatus {
    pub fn empty_pill_label(&self) -> &'static str {
        match self {
            Self::Scanning => "扫描外设…",
            Self::Ready => "暂无外设",
            Self::Failed(_) => "扫描失败",
        }
    }

    pub fn empty_deck_label(&self) -> &'static str {
        match self {
            Self::Scanning => "正在读取外设电量…",
            Self::Ready => "暂未检测到支持电量上报的外设",
            Self::Failed(_) => "未能完成扫描，请重试",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HudEffect {
    SyncVisibility(bool),
    SyncGeometry,
    PlayChime(ChimeKind),
    ScheduleTimer(Duration),
    PersistPreferences,
    NotifyUi,
}

fn quantized_rate_tenths(d: &DeviceBattery) -> Option<i32> {
    let r = d.drain_rate_per_hour.or(d.forecast_rate_per_hour)?;
    if !r.is_finite() || r.abs() < 0.1 {
        None
    } else {
        Some((r * 10.0).round() as i32)
    }
}

/// A fresh SAPJoy charge flag can outlive its cached percentage.
fn power_deadline_ms(d: &DeviceBattery) -> Option<u64> {
    if !d.online || d.connection != ConnectionState::Online {
        return None;
    }
    if d.freshness != DataFreshness::Stale {
        Some(d.observed_at_ms.saturating_add(ONLINE_STALE_MS))
    } else if is_live_charging(d) {
        Some(d.last_seen_ms.saturating_add(ONLINE_STALE_MS))
    } else {
        None
    }
}

fn expire_power(devices: &mut [DeviceBattery], alerts: &mut Vec<LowBatteryAlert>, at_ms: u64) {
    for d in devices {
        if power_deadline_ms(d).is_none_or(|at| at > at_ms) {
            continue;
        }
        d.freshness = DataFreshness::Stale;
        d.drain_rate_per_hour = None;
        d.eta_minutes = None;
        d.forecast_eta_minutes = None;
        d.forecast_source = crate::model::ForecastSource::None;
        d.forecast_rate_per_hour = None;
        d.just_plugged_in = false;
        d.just_reached_full = false;
        if is_live_charging(d) && at_ms.saturating_sub(d.last_seen_ms) >= ONLINE_STALE_MS {
            // Unlike the cached percentage, the separate charge-only flag has now also expired.
            d.charging = ChargingState::Unknown;
        }
        alerts.retain(|alert| alert.device_id != d.id);
    }
}

fn devices_visually_equal(
    prev: &[DeviceBattery],
    prev_ts: u64,
    next: &[DeviceBattery],
    next_ts: u64,
) -> bool {
    if prev.len() != next.len() {
        return false;
    }
    prev.iter().zip(next).all(|(a, b)| {
        let age_of = |d: &DeviceBattery, ts: u64| {
            (d.connection == ConnectionState::Sleeping || has_stale_reading(d))
                .then(|| ts.saturating_sub(d.observed_at_ms) / 60_000)
        };
        a.id == b.id
            && a.name == b.name
            && a.kind == b.kind
            && a.percent == b.percent
            && a.charging == b.charging
            && a.connection == b.connection
            && a.online == b.online
            && a.telemetry_unavailable == b.telemetry_unavailable
            && a.is_active_audio_output == b.is_active_audio_output
            && a.eta_minutes == b.eta_minutes
            && a.forecast_eta_minutes == b.forecast_eta_minutes
            && a.forecast_source == b.forecast_source
            && a.voltage_mv == b.voltage_mv
            && a.vendor == b.vendor
            && a.protocol_label == b.protocol_label
            && a.transport == b.transport
            && a.precision == b.precision
            && a.freshness == b.freshness
            && a.sub_batteries == b.sub_batteries
            && a.source_note == b.source_note
            && quantized_rate_tenths(a) == quantized_rate_tenths(b)
            && (a.regime_active_ms >= 120_000) == (b.regime_active_ms >= 120_000)
            && a.history == b.history
            && age_of(a, prev_ts) == age_of(b, next_ts)
    })
}

#[derive(Debug, Clone)]
pub struct BlockedUndoState {
    pub key: String,
    pub name: String,
    pub prev_tracked: Option<TrackedScannedDevice>,
    pub until: Instant,
}

/// Projection rebuilt on data/selection/preference changes, never on animation frames.
#[derive(Default)]
pub struct HudPresentation {
    pub visible: Vec<DeviceBattery>,
    hero_index: Option<usize>,
    pub compact: CompactSelection,
    pub alerts: Vec<LowBatteryAlert>,
    pub scanned: Vec<UnrecognizedDevice>,
    pub tracked: Vec<TrackedScannedDevice>,
    pub blocked: Vec<BlockedDeviceRecord>,
}

impl HudPresentation {
    pub fn hero(&self) -> Option<&DeviceBattery> {
        self.hero_index.and_then(|i| self.visible.get(i))
    }
}

pub struct HudState {
    pub presentation: HudPresentation,
    age_anchor: Instant,
    pub prefs: HudPreferences,
    pub prefs_read_only: Option<crate::prefs::ReadOnlyReason>,
    pub prefs_error: Option<String>,
    pub prefs_dirty: bool,

    pub devices: Arc<[DeviceBattery]>,
    pub unrecognized: Arc<[UnrecognizedDevice]>,
    pub backend_alerts: Vec<LowBatteryAlert>,
    pub legacy_blocks: HashMap<String, String>,
    pub scene: SceneSnapshot,
    pub media: MediaSnapshot,
    pub backdrop: BackdropSnapshot,
    pub has_sampled_backdrop: bool,
    pub last_resolved_tone: Option<ResolvedGlassTone>,
    pub last_seq: u64,
    pub scan_duration_ms: u64,
    pub updated_at_ms: u64,
    pub scan_status: ScanStatus,

    pub expanded: bool,
    pub manual_hidden: bool,
    pub deck_tab: DeckTab,
    pub ghost_hint_visible: bool,
    /// `None` unless the user explicitly clicked a device (P1-18: preserves Urgent > Charging > First auto-promotion!).
    pub focused_device_id: Option<String>,
    pub editing_device_id: Option<String>,
    pub kind_draft: DeviceKind,

    pub alert_island_id: Option<String>,
    pub alert_island_until: Option<Instant>,
    pub ghost_hint_until: Option<Instant>,
    pub last_blocked_undo: Option<BlockedUndoState>,

    pub plugin_bursts: HashMap<String, Instant>,
    pub full_flashes: HashMap<String, Instant>,

    /// P1-07: Strict one-shot event deduplication keys so re-published snapshots NEVER replay effects!
    consumed_alerts: HashSet<(String, AlertSeverity, u64)>,
    consumed_plugin: HashMap<String, u64>,
    consumed_full: HashMap<String, u64>,
}

impl HudState {
    pub fn new(
        prefs: HudPreferences,
        prefs_read_only: Option<crate::prefs::ReadOnlyReason>,
        prefs_error: Option<String>,
        initial_scene: SceneSnapshot,
        initial_media: MediaSnapshot,
        initial_backdrop: BackdropSnapshot,
    ) -> Self {
        Self {
            presentation: HudPresentation::default(),
            age_anchor: Instant::now(),
            prefs,
            prefs_read_only,
            prefs_error,
            prefs_dirty: false,
            devices: Arc::from(Vec::new()),
            unrecognized: Arc::from(Vec::new()),
            backend_alerts: Vec::new(),
            legacy_blocks: HashMap::new(),
            scene: initial_scene,
            media: initial_media,
            backdrop: initial_backdrop,
            has_sampled_backdrop: false,
            last_resolved_tone: None,
            last_seq: 0,
            scan_duration_ms: 0,
            updated_at_ms: now_ms(),
            scan_status: ScanStatus::Scanning,
            expanded: false,
            manual_hidden: false,
            deck_tab: DeckTab::Overview,
            ghost_hint_visible: false,
            focused_device_id: None,
            editing_device_id: None,
            kind_draft: DeviceKind::Other,
            alert_island_id: None,
            alert_island_until: None,
            ghost_hint_until: None,
            last_blocked_undo: None,
            plugin_bursts: HashMap::new(),
            full_flashes: HashMap::new(),
            consumed_alerts: HashSet::new(),
            consumed_plugin: HashMap::new(),
            consumed_full: HashMap::new(),
        }
    }

    /// P1-04: Single source of truth for OS window visibility.
    pub fn effective_visible(&self) -> bool {
        !self.manual_hidden && self.scene.visibility != HudVisibility::Hidden
    }

    pub fn is_ghosted(&self) -> bool {
        self.scene.input_mode == InputMode::Ghost
    }

    pub fn is_temp_interactive(&self) -> bool {
        self.scene.input_mode == InputMode::TemporaryInteractive
    }

    pub fn show_pill_media_wing(&self) -> bool {
        self.prefs.media_pill_enabled
            && !(self.ghost_hint_visible && self.is_ghosted())
            && self.scene.scene != SceneKind::Game
            && self.scene.visibility == HudVisibility::Normal
            && should_show_deck_media_bar(&self.media)
    }

    pub fn show_deck_media_bar(&self) -> bool {
        should_show_deck_media_bar(&self.media)
    }

    /// P1-13 + P1-14: Visible devices filtered with `legacy_blocks`, plus tracked scanned devices
    /// reporting honest `connected`/`Disconnected` presence rather than fake `online: true`!
    pub fn visible_devices(&self) -> Vec<DeviceBattery> {
        let mut out: Vec<DeviceBattery> = self
            .devices
            .iter()
            .filter(|d| {
                !self
                    .prefs
                    .is_blocked_with_legacy(&d.id, &self.legacy_blocks)
            })
            .cloned()
            .collect();

        // Build deterministic tracked scanned device list sorted by key (P1-15)
        let mut tracked_keys: Vec<&String> = self.prefs.added_scanned_devices.keys().collect();
        tracked_keys.sort();

        for key in tracked_keys {
            let tracked = &self.prefs.added_scanned_devices[key];
            if self
                .prefs
                .is_blocked_with_legacy(&tracked.id, &self.legacy_blocks)
            {
                continue;
            }
            // If native telemetry now covers this physical device (by canonical key or legacy alias), don't duplicate!
            if out.iter().any(|d| {
                canonical_physical_key(&d.id) == *key
                    || self
                        .legacy_blocks
                        .get(&d.id)
                        .is_some_and(|lk| canonical_physical_key(lk) == *key)
            }) {
                continue;
            }
            let transport = infer_transport_from_label(&tracked.transport_label);
            let live_match = self
                .unrecognized
                .iter()
                .find(|u| canonical_physical_key(&u.id) == *key);
            let is_present = live_match.is_some_and(|u| u.connected);
            let last_seen = if is_present {
                self.updated_at_ms
            } else {
                tracked.last_seen_ms.max(tracked.added_at_ms)
            };

            out.push(DeviceBattery {
                id: tracked.id.clone(),
                name: tracked.name.clone(),
                vendor: tracked.vendor.clone(),
                kind: tracked.kind,
                transport,
                protocol_label: tracked.transport_label.clone(),
                percent: 0,
                precision: BatteryPrecision::Estimated,
                charging: ChargingState::Unknown,
                connection: if is_present {
                    ConnectionState::Online
                } else {
                    ConnectionState::Disconnected
                },
                freshness: if is_present {
                    DataFreshness::Live
                } else {
                    DataFreshness::Stale
                },
                voltage_mv: None,
                online: is_present,
                observed_at_ms: last_seen,
                last_seen_ms: last_seen,
                drain_rate_per_hour: None,
                eta_minutes: None,
                forecast_eta_minutes: None,
                forecast_source: crate::model::ForecastSource::None,
                forecast_rate_per_hour: None,
                regime_active_ms: 0,
                telemetry_unavailable: true,
                history: Vec::new(),
                sub_batteries: None,
                is_active_audio_output: false,
                just_plugged_in: false,
                just_reached_full: false,
                source_note: Some(if is_present {
                    tracked.reason.clone()
                } else {
                    "当前未连接（已手动追踪）".into()
                }),
            });
        }

        out
    }

    /// P1-18: Restores v2.8 Hero priority:
    /// Explicit user pick > urgent/critical > charging > current > historical reading.
    pub fn hero_device<'a>(&self, visible: &'a [DeviceBattery]) -> Option<&'a DeviceBattery> {
        if let Some(ref fid) = self.focused_device_id
            && let Some(found) = visible.iter().find(|d| d.id == *fid)
        {
            return Some(found);
        }
        let th = get_alert_thresholds(self.prefs.low_threshold);
        if let Some(urgent) = visible
            .iter()
            .filter(|d| can_warn_low_battery(d) && d.percent <= th.urgent)
            .min_by_key(|d| d.percent)
        {
            return Some(urgent);
        }
        if let Some(charging) = visible.iter().find(|d| is_live_charging(d)) {
            return Some(charging);
        }
        visible
            .iter()
            .find(|d| has_current_power(d) && !d.telemetry_unavailable)
            .or_else(|| visible.first())
    }

    pub fn compact_selection(&self) -> CompactSelection {
        let vis = self.visible_devices();
        select_compact_devices(&vis, &self.prefs.overrides, self.prefs.low_threshold, 3)
    }

    pub fn active_alerts(&self, visible: &[DeviceBattery]) -> Vec<LowBatteryAlert> {
        reconcile_active_alerts(&self.backend_alerts, visible, &self.prefs.overrides)
    }

    pub fn active_alert_island(&self, now: Instant) -> Option<LowBatteryAlert> {
        if self.expanded {
            return None;
        }
        let id = self.alert_island_id.as_deref()?;
        if let Some(until) = self.alert_island_until
            && now >= until
        {
            return None;
        }
        let alert = self.backend_alerts.iter().find(|a| a.device_id == id)?;
        let dev = self.devices.iter().find(|d| d.id == id)?;
        if self.prefs.is_blocked_with_legacy(id, &self.legacy_blocks) {
            return None;
        }
        reconcile_active_alerts(
            std::slice::from_ref(alert),
            std::slice::from_ref(dev),
            &self.prefs.overrides,
        )
        .pop()
    }

    pub fn refresh_presentation(&mut self) {
        let mut visible = self.visible_devices();
        let hero_index = self
            .hero_device(&visible)
            .and_then(|hero| visible.iter().position(|d| d.id == hero.id));
        let compact =
            select_compact_devices(&visible, &self.prefs.overrides, self.prefs.low_threshold, 3);
        let alerts = self.active_alerts(&visible);
        for device in &mut visible {
            if self.prefs.overrides.contains_key(&device.id) {
                *device = resolve_device(device, &self.prefs.overrides).device;
            }
        }
        self.presentation = HudPresentation {
            visible,
            hero_index,
            compact,
            alerts,
            scanned: self.scanned_devices(),
            tracked: self.tracked_device_list(),
            blocked: self.blocked_device_list(),
        };
    }

    /// The dimensions themselves are the geometry digest. Only a change to the
    /// applied outer size should cause a telemetry-driven Win32 geometry request.
    pub fn window_dimensions(&self, now: Instant) -> (f64, f64) {
        let selection = if self.expanded {
            CompactSelection::default()
        } else {
            self.compact_selection()
        };
        let (total_count, alert_count, hero_has_sub_batteries, diag_item_count) = if self.expanded {
            let vis = self.visible_devices();
            let hero = self.hero_device(&vis);
            let alerts = self.active_alerts(&vis);
            let diag = if self.is_diagnostics_open() {
                self.scanned_devices().len()
                    + self.tracked_device_list().len()
                    + self.blocked_device_list().len()
            } else {
                0
            };
            (
                vis.len(),
                alerts.len(),
                hero.as_ref()
                    .and_then(|d| d.sub_batteries.as_ref())
                    .is_some_and(|s| !s.is_empty()),
                diag,
            )
        } else {
            (0, 0, false, 0)
        };
        compute_window_dimensions(&WindowDimOpts {
            expanded: self.expanded,
            edge: self.prefs.edge,
            visibility: self.scene.visibility,
            compact_count: selection.visible.len(),
            compact_items: selection
                .visible
                .iter()
                .map(|r| CompactItemWidthSpec {
                    percent: r.device.percent,
                    stale_or_unavailable: r.device.telemetry_unavailable
                        || has_stale_reading(&r.device),
                    charging: if has_current_power(&r.device) || is_live_charging(&r.device) {
                        r.device.charging
                    } else {
                        ChargingState::Unknown
                    },
                    is_active_audio_output: r.device.is_active_audio_output,
                })
                .collect(),
            overflow_count: selection.overflow,
            total_count,
            show_media_wing: if self.expanded {
                self.show_deck_media_bar()
            } else {
                self.show_pill_media_wing()
            },
            show_alert_island: self.active_alert_island(now).is_some(),
            show_diagnostics: self.is_diagnostics_open(),
            show_settings: self.is_settings_open(),
            diag_item_count,
            has_open_editor: self.editing_device_id.is_some(),
            alert_count,
            hero_has_sub_batteries,
            // The empty overview shows the error inline with its own retry button.
            error_banner_count: usize::from(self.prefs_error.is_some())
                + usize::from(
                    matches!(self.scan_status, ScanStatus::Failed(_))
                        && (self.deck_tab != DeckTab::Overview || total_count != 0),
                ),
            has_undo_banner: self.active_blocked_undo(now).is_some(),
            ghost_hint_visible: self.ghost_hint_visible && self.is_ghosted(),
        })
    }

    pub fn active_blocked_undo(&self, now: Instant) -> Option<&BlockedUndoState> {
        self.last_blocked_undo.as_ref().filter(|u| now < u.until)
    }

    pub fn apply_scan_status(&mut self, status: ScanStatus) -> Vec<HudEffect> {
        if self.scan_status == status {
            return Vec::new();
        }
        let changed_banner = matches!(self.scan_status, ScanStatus::Failed(_))
            != matches!(status, ScanStatus::Failed(_));
        self.scan_status = status;
        if self.expanded && changed_banner {
            vec![HudEffect::SyncGeometry, HudEffect::NotifyUi]
        } else {
            vec![HudEffect::NotifyUi]
        }
    }

    pub fn scanned_devices(&self) -> Vec<UnrecognizedDevice> {
        let mut out: Vec<UnrecognizedDevice> = self
            .unrecognized
            .iter()
            .filter(|u| {
                u.kind != DeviceKind::Phone
                    && !self
                        .prefs
                        .is_blocked_with_legacy(&u.id, &self.legacy_blocks)
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.name.cmp(&b.name)));
        out
    }

    /// P1-14: Always lists ALL tracked scanned devices (even when offline/unplugged!) so users can remove them.
    pub fn tracked_device_list(&self) -> Vec<TrackedScannedDevice> {
        let mut list: Vec<TrackedScannedDevice> =
            self.prefs.added_scanned_devices.values().cloned().collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub fn blocked_device_list(&self) -> Vec<BlockedDeviceRecord> {
        let mut v: Vec<BlockedDeviceRecord> =
            self.prefs.blocked_devices.values().cloned().collect();
        v.sort_by(|a, b| {
            b.blocked_at_ms
                .cmp(&a.blocked_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        v
    }

    pub fn is_scanned_added(&self, id: &str) -> bool {
        let key = canonical_physical_key(id);
        self.prefs.added_scanned_devices.contains_key(&key)
    }

    pub fn needs_continuous_animation(&self, now: Instant) -> bool {
        if !self.effective_visible() || !crate::window_ctrl::os_animations_enabled() {
            return false;
        }
        let has_effect = |id: &str| {
            self.plugin_bursts
                .get(id)
                .is_some_and(|t| now < *t + Duration::from_millis(900))
                || self
                    .full_flashes
                    .get(id)
                    .is_some_and(|t| now < *t + Duration::from_millis(1150))
        };
        if self.expanded {
            if self.deck_tab != DeckTab::Overview {
                return false;
            }
            // Secondary rows render charging sweeps, but only the hero renders the ring effects.
            return self.devices.iter().any(|d| {
                is_live_charging(d)
                    && !self
                        .prefs
                        .is_blocked_with_legacy(&d.id, &self.legacy_blocks)
            }) || (!self.full_flashes.is_empty() || !self.plugin_bursts.is_empty())
                && self
                    .hero_device(&self.visible_devices())
                    .is_some_and(|d| has_effect(&d.id));
        }
        if self.scene.visibility == HudVisibility::Mini
            || self.active_alert_island(now).is_some()
            || self.ghost_hint_visible && self.is_ghosted() && !is_vertical_edge(self.prefs.edge)
        {
            return false;
        }
        self.compact_selection()
            .visible
            .iter()
            .any(|r| is_live_charging(&r.device) || has_effect(&r.device.id))
    }

    // Sleeping devices and stale readings may remain unchanged when no scans finish.
    // Use the snapshot clock plus monotonic elapsed time, only while an age label is on screen.
    fn next_age_deadline(&self) -> Option<Instant> {
        if !self.effective_visible() || !self.expanded || self.deck_tab != DeckTab::Overview {
            return None;
        }
        self.devices
            .iter()
            .filter(|d| {
                (d.connection == ConnectionState::Sleeping || has_stale_reading(d))
                    && !self
                        .prefs
                        .is_blocked_with_legacy(&d.id, &self.legacy_blocks)
            })
            .map(|d| {
                let age = self.updated_at_ms.saturating_sub(d.observed_at_ms);
                self.age_anchor + Duration::from_millis(60_000 - age % 60_000)
            })
            .min()
    }

    // This deadline runs even on the collapsed pill and when both scanners are blocked.
    fn next_power_deadline(&self) -> Option<Instant> {
        self.devices
            .iter()
            .filter_map(power_deadline_ms)
            .min()
            .map(|at| {
                self.age_anchor
                    + Duration::from_millis(
                        at.saturating_sub(self.updated_at_ms).min(ONLINE_STALE_MS),
                    )
            })
    }

    pub fn next_oneshot_deadline(&self, now: Instant) -> Option<Duration> {
        [
            self.alert_island_until,
            self.ghost_hint_until,
            self.last_blocked_undo.as_ref().map(|u| u.until),
            self.next_age_deadline(),
            self.next_power_deadline(),
        ]
        .into_iter()
        .flatten()
        .chain(
            self.plugin_bursts
                .values()
                .map(|t| *t + Duration::from_millis(900)),
        )
        .chain(
            self.full_flashes
                .values()
                .map(|t| *t + Duration::from_millis(1150)),
        )
        .min()
        .map(|t| t.saturating_duration_since(now))
    }

    pub fn apply_telemetry(&mut self, mut snap: TelemetrySnapshot, now: Instant) -> Vec<HudEffect> {
        if snap.seq > 0 && snap.seq <= self.last_seq {
            return Vec::new();
        }
        let old_size = self.window_dimensions(now);
        let prev_updated_ms = self.updated_at_ms;
        let is_first_seq = self.last_seq == 0;
        let scan_changed = self.expanded && self.scan_duration_ms != snap.scan_duration_ms;
        let aliases_changed = self.legacy_blocks != snap.legacy_blocks;
        if snap.updated_at_ms > self.updated_at_ms || is_first_seq {
            self.updated_at_ms = snap.updated_at_ms;
            self.age_anchor = now;
        } else {
            // A pref/snooze republish can reuse a pre-expiry cache with a new sequence.
            let at_ms = self
                .updated_at_ms
                .saturating_add(now.saturating_duration_since(self.age_anchor).as_millis() as u64);
            expire_power(&mut snap.devices, &mut snap.alerts, at_ms);
        }
        self.last_seq = snap.seq;
        self.scan_duration_ms = snap.scan_duration_ms;
        self.legacy_blocks = snap.legacy_blocks;

        // Update tracked device presence in memory (P1-14)
        for (key, rec) in &mut self.prefs.added_scanned_devices {
            if let Some(native) = snap.devices.iter().find(|d| {
                canonical_physical_key(&d.id) == *key
                    || self
                        .legacy_blocks
                        .get(&d.id)
                        .is_some_and(|id| canonical_physical_key(id) == *key)
            }) {
                rec.connected = native.online;
                rec.last_seen_ms = rec.last_seen_ms.max(native.last_seen_ms);
            } else if let Some(u) = snap
                .unrecognized
                .iter()
                .find(|u| canonical_physical_key(&u.id) == *key)
            {
                rec.connected = u.connected;
                if u.connected {
                    rec.last_seen_ms = snap.updated_at_ms;
                }
            } else {
                rec.connected = false;
            }
        }

        let mut effects = Vec::new();
        let present = |id: &String, _: &mut Instant| snap.devices.iter().any(|d| &d.id == id);
        self.plugin_bursts.retain(present);
        self.full_flashes.retain(present);
        let mut new_vfx = false;
        let mut chosen_chime: Option<ChimeKind> = None;
        let sound_allowed = self.prefs.alert_sound_enabled
            && !self.scene.quiet_hours
            && self.scene.scene != SceneKind::Cinema
            && !self.manual_hidden;

        // P1-07 + P1-11: Deduplicate one-shot plug-in / full events and filter by visibility + blocklist
        for d in &snap.devices {
            if self
                .prefs
                .is_blocked_with_legacy(&d.id, &self.legacy_blocks)
            {
                continue;
            }
            if d.just_plugged_in && is_live_charging(d) {
                let already = self
                    .consumed_plugin
                    .get(&d.id)
                    .is_some_and(|&ts| ts == d.observed_at_ms);
                if !already {
                    self.consumed_plugin.insert(d.id.clone(), d.observed_at_ms);
                    new_vfx = true;
                    self.plugin_bursts.insert(d.id.clone(), now);
                    if sound_allowed && self.scene.visibility == HudVisibility::Normal {
                        chosen_chime = Some(
                            chosen_chime.map_or(ChimeKind::Plugin, |c| c.max(ChimeKind::Plugin)),
                        );
                    }
                }
            }
            if d.just_reached_full && has_current_power(d) {
                let already = self
                    .consumed_full
                    .get(&d.id)
                    .is_some_and(|&ts| ts == d.observed_at_ms);
                if !already {
                    self.consumed_full.insert(d.id.clone(), d.observed_at_ms);
                    new_vfx = true;
                    self.full_flashes.insert(d.id.clone(), now);
                }
            }
        }

        // Reconcile first: a hidden/offline alert must not mask a visible one.
        // Already sorted by severity DESC, percent ASC, stable device ID.
        let ranked = reconcile_active_alerts(&snap.alerts, &snap.devices, &self.prefs.overrides);
        let eligible = |a: &&LowBatteryAlert| {
            a.severity >= AlertSeverity::Urgent
                && !self
                    .prefs
                    .is_blocked_with_legacy(&a.device_id, &self.legacy_blocks)
        };
        let current = ranked.iter().filter(eligible).find(|a| {
            Some(&a.device_id) == self.alert_island_id.as_ref()
                && self.alert_island_until.is_some_and(|until| now < until)
        });
        let mut winner = None;
        for a in ranked
            .iter()
            .filter(eligible)
            .filter(|a| a.is_fresh_trigger)
        {
            let dedup_key = (a.device_id.clone(), a.severity, a.triggered_at_ms);
            if !self.consumed_alerts.insert(dedup_key) {
                continue;
            }
            winner.get_or_insert(a);
            if sound_allowed {
                let chime = if a.severity == AlertSeverity::Critical {
                    ChimeKind::Critical
                } else {
                    ChimeKind::Urgent
                };
                chosen_chime = Some(chosen_chime.map_or(chime, |c| c.max(chime)));
            }
        }

        let previous_island = self.alert_island_id.clone();
        let island_expired = self.alert_island_until.is_some_and(|until| now >= until);
        if current.is_none() {
            self.alert_island_id = None;
            self.alert_island_until = None;
        }
        if !self.expanded
            && let Some(a) = winner
            && current.is_none_or(|old| {
                a.severity > old.severity || a.severity == old.severity && a.percent <= old.percent
            })
        {
            let dur = Duration::from_secs(if self.scene.scene == SceneKind::Game {
                6
            } else {
                8
            });
            self.alert_island_id = Some(a.device_id.clone());
            self.alert_island_until = Some(now + dur);
            effects.push(HudEffect::ScheduleTimer(dur));
        }

        if self.consumed_alerts.len() > 256 {
            self.consumed_alerts.retain(|(id, severity, ts)| {
                snap.alerts.iter().any(|a| {
                    id == &a.device_id && *severity == a.severity && *ts == a.triggered_at_ms
                })
            });
        }

        let alerts_changed = self.backend_alerts != snap.alerts;
        let unrec_changed = self.unrecognized.as_ref() != snap.unrecognized.as_slice();
        let devices_changed = is_first_seq
            || !devices_visually_equal(
                &self.devices,
                prev_updated_ms,
                &snap.devices,
                self.updated_at_ms,
            );

        self.devices = Arc::from(snap.devices);
        self.unrecognized = Arc::from(snap.unrecognized);
        self.backend_alerts = snap.alerts;

        // P1-17: Reconcile focused & edited targets if device disappeared or became blocked
        self.reconcile_selection_and_editor();

        if let Some(chime) = chosen_chime {
            effects.push(HudEffect::PlayChime(chime));
        }

        let layout_changed = island_expired || old_size != self.window_dimensions(now);
        if layout_changed {
            effects.push(HudEffect::SyncGeometry);
        }
        if layout_changed
            || scan_changed
            || aliases_changed
            || devices_changed
            || alerts_changed
            || unrec_changed
            || new_vfx
            || previous_island != self.alert_island_id
        {
            effects.push(HudEffect::NotifyUi);
        }
        effects
    }

    pub fn apply_scene(&mut self, snap: SceneSnapshot, now: Instant) -> Vec<HudEffect> {
        let prev_mode = self.scene.input_mode;
        let prev_vis = self.effective_visible();
        self.scene = snap;

        let mut effects = Vec::new();
        // Mini is a layout constraint, even when entering the game already ghosted.
        // On the desktop, releasing Alt alone still leaves the deck open.
        let entering_ghost =
            prev_mode == InputMode::Interactive && self.scene.input_mode == InputMode::Ghost;
        if self.scene.visibility == HudVisibility::Mini || entering_ghost {
            self.expanded = false;
            self.deck_tab = DeckTab::Overview;
            self.editing_device_id = None;
        } else if prev_mode == InputMode::TemporaryInteractive
            && self.scene.input_mode == InputMode::Ghost
        {
            // Cleanly close any stray inline editor on leaving Alt-peek, without flashing ghost hint
            self.editing_device_id = None;
        }
        if self.scene.visibility != HudVisibility::Normal {
            self.ghost_hint_visible = false;
            self.ghost_hint_until = None;
        } else if entering_ghost {
            self.ghost_hint_visible = true;
            let dur = Duration::from_secs(3);
            self.ghost_hint_until = Some(now + dur);
            effects.push(HudEffect::ScheduleTimer(dur + Duration::from_millis(25)));
        }

        let next_vis = self.effective_visible();
        if next_vis != prev_vis {
            effects.push(HudEffect::SyncVisibility(next_vis));
        }
        effects.push(HudEffect::SyncGeometry);
        effects.push(HudEffect::NotifyUi);
        effects
    }

    // The caller sets the engine override first. Don't wait for a queued scene
    // event to stop rendering an empty Hidden surface after showing the HWND.
    fn reveal(&mut self) {
        self.manual_hidden = false;
        if self.scene.visibility != HudVisibility::Normal {
            self.scene.visibility = HudVisibility::Normal;
            if !self.scene.manual_ghost {
                self.scene.input_mode = InputMode::Interactive;
            }
        }
    }

    /// P1-04: Persistent manual hide/show toggle from tray menu.
    pub fn toggle_manual_hidden(&mut self) -> Vec<HudEffect> {
        let currently_visible = self.effective_visible();
        if currently_visible {
            self.manual_hidden = true;
            self.editing_device_id = None;
            vec![HudEffect::SyncVisibility(false), HudEffect::NotifyUi]
        } else {
            self.reveal();
            vec![
                HudEffect::SyncVisibility(true),
                HudEffect::SyncGeometry,
                HudEffect::NotifyUi,
            ]
        }
    }

    /// P1-09 + P1-17: Clean state transition when expanding/collapsing deck.
    pub fn set_expanded(&mut self, expanded: bool) -> Vec<HudEffect> {
        self.expanded = expanded;
        if expanded {
            self.reveal();
            // Clear collapsed alert island once user opens the full deck (v2.8 parity, P1-09!)
            self.alert_island_id = None;
            self.alert_island_until = None;
        } else {
            self.deck_tab = DeckTab::Overview;
            self.editing_device_id = None;
        }
        vec![
            HudEffect::SyncVisibility(self.effective_visible()),
            HudEffect::SyncGeometry,
            HudEffect::NotifyUi,
        ]
    }

    pub fn is_diagnostics_open(&self) -> bool {
        self.deck_tab == DeckTab::Devices
    }

    pub fn is_settings_open(&self) -> bool {
        self.deck_tab == DeckTab::Settings
    }

    pub fn set_deck_tab(&mut self, tab: DeckTab) -> Vec<HudEffect> {
        if self.deck_tab == tab {
            return Vec::new();
        }
        if tab != DeckTab::Overview {
            self.editing_device_id = None;
        }
        self.deck_tab = tab;
        vec![HudEffect::SyncGeometry, HudEffect::NotifyUi]
    }

    pub fn toggle_diagnostics(&mut self) -> Vec<HudEffect> {
        let next = if self.deck_tab == DeckTab::Devices {
            DeckTab::Overview
        } else {
            DeckTab::Devices
        };
        self.set_deck_tab(next)
    }

    pub fn toggle_settings(&mut self) -> Vec<HudEffect> {
        let next = if self.deck_tab == DeckTab::Settings {
            DeckTab::Overview
        } else {
            DeckTab::Settings
        };
        self.set_deck_tab(next)
    }

    /// P1-17: Switching focused hero device ALWAYS exits any active inline editor for another device.
    pub fn set_focused_device(&mut self, device_id: Option<String>) -> Vec<HudEffect> {
        if self.editing_device_id.is_some() && self.editing_device_id != device_id {
            self.editing_device_id = None;
        }
        self.focused_device_id = device_id;
        vec![HudEffect::SyncGeometry, HudEffect::NotifyUi]
    }

    pub fn cycle_focused_device(&mut self, step: isize) -> Vec<HudEffect> {
        let vis = self.visible_devices();
        if vis.len() <= 1 {
            return Vec::new();
        }
        let cur_idx = self
            .hero_device(&vis)
            .and_then(|hero| vis.iter().position(|d| d.id == hero.id))
            .unwrap_or(0);
        let next_idx = (cur_idx as isize + step).rem_euclid(vis.len() as isize) as usize;
        self.set_focused_device(Some(vis[next_idx].id.clone()))
    }

    pub fn leave_editor(&mut self) -> Vec<HudEffect> {
        if self.editing_device_id.take().is_some() {
            vec![HudEffect::SyncGeometry, HudEffect::NotifyUi]
        } else {
            Vec::new()
        }
    }

    pub fn commit_device_edit(&mut self, new_alias: &str) -> Vec<HudEffect> {
        let Some(id) = self.editing_device_id.take() else {
            return Vec::new();
        };
        // P1-17: Verify target is still visible before committing!
        let vis = self.visible_devices();
        if !vis.iter().any(|d| d.id == id) {
            return vec![HudEffect::SyncGeometry, HudEffect::NotifyUi];
        }
        use unicode_segmentation::UnicodeSegmentation;
        let trimmed = new_alias
            .trim()
            .graphemes(true)
            .take(crate::prefs::MAX_ALIAS_GRAPHEMES)
            .collect::<String>();
        let entry = self.prefs.overrides.entry(id).or_default();
        entry.alias = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        entry.kind = Some(self.kind_draft);
        self.prefs_dirty = true;
        vec![
            HudEffect::PersistPreferences,
            HudEffect::SyncGeometry,
            HudEffect::NotifyUi,
        ]
    }

    /// P1-14: Allows blocking real hardware devices directly from HeroGauge editor (restores v2.8!),
    /// now backed by a 6-second inline undo toast so accidental blocks are 1-click reversible.
    pub fn block_live_device(&mut self, device: &DeviceBattery) -> Vec<HudEffect> {
        self.block_live_device_at(device, Instant::now())
    }

    pub fn block_live_device_at(&mut self, device: &DeviceBattery, now: Instant) -> Vec<HudEffect> {
        let key = canonical_physical_key(&device.id);
        let prev_tracked = self.prefs.added_scanned_devices.remove(&key);
        self.prefs.blocked_devices.insert(
            key.clone(),
            BlockedDeviceRecord {
                id: device.id.clone(),
                name: device.name.clone(),
                kind: device.kind,
                vid_pid: None,
                blocked_at_ms: now_ms(),
            },
        );
        let dur = Duration::from_secs(6);
        self.last_blocked_undo = Some(BlockedUndoState {
            key,
            name: device.name.clone(),
            prev_tracked,
            until: now + dur,
        });
        self.editing_device_id = None;
        self.reconcile_selection_and_editor();
        self.prefs_dirty = true;
        vec![
            HudEffect::PersistPreferences,
            HudEffect::ScheduleTimer(dur + Duration::from_millis(25)),
            HudEffect::SyncGeometry,
            HudEffect::NotifyUi,
        ]
    }

    pub fn block_scanned_device(
        &mut self,
        dev: &UnrecognizedDevice,
        now: Instant,
    ) -> Vec<HudEffect> {
        let key = canonical_physical_key(&dev.id);
        let prev_tracked = self.prefs.added_scanned_devices.remove(&key);
        self.prefs.blocked_devices.insert(
            key.clone(),
            BlockedDeviceRecord {
                id: dev.id.clone(),
                name: dev.name.clone(),
                kind: dev.kind,
                vid_pid: dev.vid_pid.clone(),
                blocked_at_ms: now_ms(),
            },
        );
        let dur = Duration::from_secs(6);
        self.last_blocked_undo = Some(BlockedUndoState {
            key,
            name: dev.name.clone(),
            prev_tracked,
            until: now + dur,
        });
        self.reconcile_selection_and_editor();
        self.prefs_dirty = true;
        vec![
            HudEffect::PersistPreferences,
            HudEffect::ScheduleTimer(dur + Duration::from_millis(25)),
            HudEffect::SyncGeometry,
            HudEffect::NotifyUi,
        ]
    }

    pub fn undo_last_block(&mut self) -> Vec<HudEffect> {
        let Some(undo) = self.last_blocked_undo.take() else {
            return Vec::new();
        };
        self.prefs.blocked_devices.remove(&undo.key);
        if let Some(prev) = undo.prev_tracked {
            self.prefs.added_scanned_devices.insert(undo.key, prev);
        }
        self.reconcile_selection_and_editor();
        self.prefs_dirty = true;
        vec![
            HudEffect::PersistPreferences,
            HudEffect::SyncGeometry,
            HudEffect::NotifyUi,
        ]
    }

    pub fn reconcile_selection_and_editor(&mut self) {
        let vis = self.visible_devices();
        if let Some(ref fid) = self.focused_device_id
            && !vis.iter().any(|d| d.id == *fid)
        {
            self.focused_device_id = None;
        }
        if let Some(ref eid) = self.editing_device_id {
            let hero_id = self.hero_device(&vis).map(|d| &d.id);
            if hero_id != Some(eid) {
                self.editing_device_id = None;
            }
        }
    }

    pub fn tick_timers(&mut self, now: Instant) -> Vec<HudEffect> {
        let before_bursts = self.plugin_bursts.len() + self.full_flashes.len();
        self.plugin_bursts
            .retain(|_, t| now.saturating_duration_since(*t) < Duration::from_millis(900));
        self.full_flashes
            .retain(|_, t| now.saturating_duration_since(*t) < Duration::from_millis(1150));

        let mut geom_dirty = false;
        if let Some(until) = self.alert_island_until
            && now >= until
        {
            self.alert_island_id = None;
            self.alert_island_until = None;
            geom_dirty = true;
        }
        if let Some(until) = self.ghost_hint_until
            && now >= until
        {
            self.ghost_hint_visible = false;
            self.ghost_hint_until = None;
            geom_dirty = true;
        }
        if self
            .last_blocked_undo
            .as_ref()
            .is_some_and(|u| now >= u.until)
        {
            self.last_blocked_undo = None;
            geom_dirty = true;
        }

        let mut out = Vec::new();
        let power_expired = self
            .next_power_deadline()
            .is_some_and(|deadline| now >= deadline);
        let age_changed = self
            .next_age_deadline()
            .is_some_and(|deadline| now >= deadline);
        if age_changed || power_expired {
            self.updated_at_ms = self
                .updated_at_ms
                .saturating_add(now.saturating_duration_since(self.age_anchor).as_millis() as u64);
            self.age_anchor = now;
        }
        if power_expired {
            let before = self.window_dimensions(now);
            expire_power(
                Arc::make_mut(&mut self.devices),
                &mut self.backend_alerts,
                self.updated_at_ms,
            );
            if self
                .alert_island_id
                .as_ref()
                .is_some_and(|id| !self.backend_alerts.iter().any(|a| a.device_id == *id))
            {
                self.alert_island_id = None;
                self.alert_island_until = None;
            }
            self.reconcile_selection_and_editor();
            geom_dirty |= before != self.window_dimensions(now);
        }
        if geom_dirty {
            out.push(HudEffect::SyncGeometry);
        }
        if geom_dirty
            || power_expired
            || age_changed
            || before_bursts != self.plugin_bursts.len() + self.full_flashes.len()
        {
            out.push(HudEffect::NotifyUi);
        }
        out
    }

    pub fn cycle_theme(&mut self) -> Vec<HudEffect> {
        self.prefs.theme = match self.prefs.theme {
            ThemeMode::Auto => ThemeMode::Porcelain,
            ThemeMode::Porcelain => ThemeMode::Obsidian,
            ThemeMode::Obsidian => ThemeMode::Auto,
        };
        self.prefs_dirty = true;
        vec![HudEffect::PersistPreferences, HudEffect::NotifyUi]
    }

    pub fn set_edge(&mut self, edge: DockEdge) -> Vec<HudEffect> {
        let anchor = self.prefs.monitor_anchor;
        self.set_edge_on_monitor(edge, anchor)
    }

    pub fn set_edge_on_monitor(
        &mut self,
        edge: DockEdge,
        anchor: Option<MonitorAnchor>,
    ) -> Vec<HudEffect> {
        self.prefs.edge = edge;
        self.prefs.custom_position = None;
        if let Some(a) = anchor {
            self.prefs.monitor_anchor = Some(a);
        }
        self.prefs_dirty = true;
        vec![
            HudEffect::PersistPreferences,
            HudEffect::SyncGeometry,
            HudEffect::NotifyUi,
        ]
    }

    pub fn set_custom_position(
        &mut self,
        pos: CustomPosition,
        anchor: MonitorAnchor,
    ) -> Vec<HudEffect> {
        self.set_free_drop_placement(self.prefs.edge, pos, anchor)
    }

    pub fn set_free_drop_placement(
        &mut self,
        edge: DockEdge,
        pos: CustomPosition,
        anchor: MonitorAnchor,
    ) -> Vec<HudEffect> {
        if self.prefs.edge == edge
            && self.prefs.custom_position == Some(pos)
            && self.prefs.monitor_anchor == Some(anchor)
        {
            return Vec::new();
        }
        self.prefs.edge = edge;
        self.prefs.custom_position = Some(pos);
        self.prefs.monitor_anchor = Some(anchor);
        self.prefs_dirty = true;
        vec![
            HudEffect::PersistPreferences,
            HudEffect::SyncGeometry,
            HudEffect::NotifyUi,
        ]
    }
}

fn infer_transport_from_label(label: &str) -> TransportKind {
    let l = label.to_ascii_lowercase();
    if l.contains("ble") || l.contains("gatt") {
        TransportKind::BluetoothLe
    } else if l.contains("bluetooth") || l.contains("bt") {
        TransportKind::BluetoothClassic
    } else if l.contains("2.4g") || l.contains("rf") {
        TransportKind::Rf24G
    } else if l.contains("xinput") {
        TransportKind::XInput
    } else if l.contains("acpi") {
        TransportKind::Acpi
    } else {
        TransportKind::UsbHid
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::model::AxisAlign;

    #[test]
    fn audit_edge_live_sample_expires_without_another_scan() {
        let mut state = make_state();
        let now = Instant::now();
        state.apply_telemetry(
            telemetry(1, vec![sample_device("pad", 4, ChargingState::Discharging)]),
            now,
        );
        assert_eq!(
            state.next_oneshot_deadline(now),
            Some(Duration::from_secs(60))
        );
        state.tick_timers(now + Duration::from_secs(61));
        assert_eq!(state.devices[0].freshness, DataFreshness::Stale);
    }
    #[test]
    fn expired_power_and_alerts_cannot_return_on_an_old_snapshot_republish() {
        let mut state = make_state();
        let now = Instant::now();
        let device = sample_device("pad", 4, ChargingState::Discharging);
        let mut snap = telemetry(1, vec![device.clone()]);
        snap.alerts.push(alert(&device));
        state.apply_telemetry(snap.clone(), now);
        assert_eq!(state.backend_alerts.len(), 1);
        let elapsed = now + Duration::from_secs(60);
        state.tick_timers(elapsed);
        assert!(state.backend_alerts.is_empty());
        snap.seq = 2;
        state.apply_telemetry(snap.clone(), elapsed);
        assert!(state.backend_alerts.is_empty());
        assert_eq!(state.devices[0].freshness, DataFreshness::Stale);
        snap.seq = 3;
        snap.updated_at_ms += 61_000;
        snap.devices[0].observed_at_ms = snap.updated_at_ms;
        state.apply_telemetry(snap, elapsed + Duration::from_secs(1));
        assert_eq!(state.devices[0].freshness, DataFreshness::Live);
        assert_eq!(state.backend_alerts.len(), 1);
    }

    #[test]
    fn sapjoy_orthogonal_charge_and_power_clocks_expire_once_each() {
        let mut state = make_state();
        let now = Instant::now();
        let mut pad = sample_device("gamesir-mac:abc", 42, ChargingState::Charging);
        pad.last_seen_ms += 30_000;
        let mut snap = telemetry(1, vec![pad]);
        snap.updated_at_ms += 30_000;
        state.apply_telemetry(snap, now);
        assert_eq!(
            state.next_oneshot_deadline(now),
            Some(Duration::from_secs(30))
        );
        state.tick_timers(now + Duration::from_secs(30));
        assert_eq!(state.devices[0].freshness, DataFreshness::Stale);
        assert!(is_live_charging(&state.devices[0]));
        let deadline = now + Duration::from_secs(60);
        state.tick_timers(deadline);
        assert!(!is_live_charging(&state.devices[0]));
        assert_eq!(state.next_oneshot_deadline(deadline), None);
    }

    fn sample_device(id: &str, pct: u8, chg: ChargingState) -> DeviceBattery {
        DeviceBattery {
            id: id.into(),
            name: id.into(),
            vendor: "Test".into(),
            kind: DeviceKind::Mouse,
            transport: TransportKind::HidPlusPlus,
            protocol_label: "HID++".into(),
            percent: pct,
            precision: BatteryPrecision::Exact,
            charging: chg,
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
            just_plugged_in: false,
            just_reached_full: false,
            source_note: None,
        }
    }

    fn make_state() -> HudState {
        HudState::new(
            HudPreferences::default(),
            None,
            None,
            SceneSnapshot::default(),
            MediaSnapshot::default(),
            BackdropSnapshot::default(),
        )
    }

    #[test]
    fn p1_04_manual_hide_persists_across_scene_updates() {
        let mut st = make_state();
        let now = Instant::now();
        let eff = st.toggle_manual_hidden();
        assert!(eff.contains(&HudEffect::SyncVisibility(false)));
        assert!(!st.effective_visible());

        // Changing foreground process triggers Scene update, MUST stay hidden!
        let next_scene = SceneSnapshot {
            foreground_process: "chrome.exe".into(),
            ..Default::default()
        };
        let eff2 = st.apply_scene(next_scene, now);
        assert!(!eff2.contains(&HudEffect::SyncVisibility(true)));
        assert!(!st.effective_visible());
    }

    #[test]
    fn p1_05_alt_peek_exit_never_flashes_ghost_hint_or_collapses() {
        let mut st = make_state();
        let now = Instant::now();
        st.scene.input_mode = InputMode::TemporaryInteractive;
        st.expanded = true;

        let ghost_scene = SceneSnapshot {
            input_mode: InputMode::Ghost,
            ..Default::default()
        };
        st.apply_scene(ghost_scene, now);

        assert!(!st.ghost_hint_visible);
        assert!(st.expanded);
    }

    #[test]
    fn mini_after_alt_peek_collapses_the_deck_even_when_already_ghosted() {
        use crate::model::MediaStatus;
        use crate::scene::{ForegroundProbe, resolve_scene_snapshot};

        let now = Instant::now();
        let mut st = make_state();
        let prefs = st.prefs.to_backend_prefs();
        st.apply_telemetry(
            telemetry(
                1,
                vec![
                    sample_device("mouse", 95, ChargingState::Discharging),
                    sample_device("keyboard", 100, ChargingState::Discharging),
                ],
            ),
            now,
        );
        let scene = |probe: &ForegroundProbe| {
            resolve_scene_snapshot(
                probe,
                &prefs,
                MediaStatus::Idle,
                true,
                false,
                false,
                true,
                false,
                false,
            )
        };
        let desktop = ForegroundProbe::default();
        st.apply_scene(scene(&desktop), now);
        st.tick_timers(now + Duration::from_secs(4));
        let peek = ForegroundProbe {
            cursor_over_hud_with_alt: true,
            ..Default::default()
        };
        let later = now + Duration::from_secs(5);
        st.apply_scene(scene(&peek), later);
        assert_eq!(st.scene.input_mode, InputMode::TemporaryInteractive);
        st.set_expanded(true);
        st.apply_scene(scene(&desktop), later);
        assert_eq!(st.scene.input_mode, InputMode::Ghost);
        assert!(st.expanded);
        assert_eq!(st.window_dimensions(later), (460.0, 352.0));

        let game = ForegroundProbe {
            process_name: "game.exe".into(),
            fullscreen_on_hud_monitor: true,
            d3d_exclusive_game: true,
            ..Default::default()
        };
        let effects = st.apply_scene(scene(&game), later);
        assert_eq!(st.scene.visibility, HudVisibility::Mini);
        assert_eq!(st.scene.input_mode, InputMode::Ghost);
        assert!(!st.expanded);
        assert!(effects.contains(&HudEffect::SyncGeometry));
        assert_eq!(st.window_dimensions(later), (178.0, 46.0));

        // Explicit tray override remains able to re-open the deck over the game.
        st.set_expanded(true);
        assert_eq!(st.scene.visibility, HudVisibility::Normal);
        assert_eq!(st.window_dimensions(later), (460.0, 352.0));
    }

    #[test]
    fn p1_07_and_p1_11_priority_chime_and_dedup_no_replay() {
        let mut st = make_state();
        let now = Instant::now();
        let mut dev_c = sample_device("c", 60, ChargingState::Charging);
        dev_c.just_plugged_in = true;
        let dev_b = sample_device("b", 4, ChargingState::Discharging);
        let snap1 = TelemetrySnapshot {
            legacy_blocks: HashMap::new(),
            seq: 1,
            devices: vec![dev_c.clone(), dev_b.clone()],
            unrecognized: Vec::new(),
            alerts: vec![LowBatteryAlert {
                device_id: "b".into(),
                device_name: "b".into(),
                kind: DeviceKind::Mouse,
                percent: 4,
                severity: AlertSeverity::Critical,
                triggered_at_ms: 5000,
                snoozed_until_ms: None,
                is_fresh_trigger: true,
            }],
            scan_duration_ms: 10,
            updated_at_ms: 5000,
            active_audio_output: None,
        };
        let eff1 = st.apply_telemetry(snap1.clone(), now);
        // Critical strictly wins over Plugin in the same snapshot!
        assert!(eff1.contains(&HudEffect::PlayChime(ChimeKind::Critical)));
        assert!(!eff1.contains(&HudEffect::PlayChime(ChimeKind::Plugin)));

        // Re-delivering with higher seq MUST NOT replay sound or alert island!
        let mut snap2 = snap1;
        snap2.seq = 2;
        let eff2 = st.apply_telemetry(snap2, now);
        assert!(!eff2.iter().any(|e| matches!(e, HudEffect::PlayChime(_))));
    }

    #[test]
    fn p1_09_scene_based_alert_island_timing_and_expanded_sound() {
        let mut st = make_state();
        let now = Instant::now();
        st.expanded = true; // Expanded deck must NOT swallow sound!
        let snap = TelemetrySnapshot {
            legacy_blocks: HashMap::new(),
            seq: 1,
            devices: vec![sample_device("a", 9, ChargingState::Discharging)],
            unrecognized: Vec::new(),
            alerts: vec![LowBatteryAlert {
                device_id: "a".into(),
                device_name: "a".into(),
                kind: DeviceKind::Mouse,
                percent: 9,
                severity: AlertSeverity::Urgent,
                triggered_at_ms: 1000,
                snoozed_until_ms: None,
                is_fresh_trigger: true,
            }],
            scan_duration_ms: 10,
            updated_at_ms: 1000,
            active_audio_output: None,
        };
        let eff = st.apply_telemetry(snap, now);
        assert!(eff.contains(&HudEffect::PlayChime(ChimeKind::Urgent)));
        assert!(st.alert_island_id.is_none());
    }

    #[test]
    fn p1_17_switching_focus_cancels_hidden_editor() {
        let mut st = make_state();
        st.devices = Arc::from(vec![
            sample_device("a", 80, ChargingState::Discharging),
            sample_device("b", 70, ChargingState::Discharging),
        ]);
        st.editing_device_id = Some("a".into());
        st.set_focused_device(Some("b".into()));
        assert!(st.editing_device_id.is_none());
    }

    #[test]
    fn p1_18_urgent_device_auto_promotes_to_hero_when_unfocused() {
        let st = make_state();
        let vis = vec![
            sample_device("healthy", 95, ChargingState::Discharging),
            sample_device("charging", 60, ChargingState::Charging),
            sample_device("urgent", 8, ChargingState::Discharging),
        ];
        assert_eq!(st.hero_device(&vis).unwrap().id, "urgent");

        let vis2 = vec![
            sample_device("healthy", 95, ChargingState::Discharging),
            sample_device("charging", 60, ChargingState::Charging),
        ];
        assert_eq!(st.hero_device(&vis2).unwrap().id, "charging");
    }

    #[test]
    fn p1_13_legacy_blocks_hide_device_in_ui() {
        let mut st = make_state();
        st.prefs.blocked_devices.insert(
            "old-key".into(),
            BlockedDeviceRecord {
                id: "old-key".into(),
                name: "Old".into(),
                kind: DeviceKind::Mouse,
                vid_pid: None,
                blocked_at_ms: 1,
            },
        );
        st.legacy_blocks.insert("new-cid".into(), "old-key".into());
        st.devices = Arc::from(vec![sample_device(
            "new-cid",
            50,
            ChargingState::Discharging,
        )]);
        assert!(st.visible_devices().is_empty());
    }

    #[test]
    fn p1_14_tracked_device_reports_disconnected_when_absent_and_stays_removable() {
        let mut st = make_state();
        st.prefs.added_scanned_devices.insert(
            "bt-dev".into(),
            TrackedScannedDevice {
                id: "bt-unrec:bt-dev".into(),
                name: "Headset".into(),
                vendor: "Sony".into(),
                kind: DeviceKind::Headphones,
                transport_label: "Bluetooth Classic".into(),
                vid_pid: None,
                reason: "No HFP".into(),
                added_at_ms: 100,
                last_seen_ms: 100,
                connected: false,
            },
        );
        let vis = st.visible_devices();
        assert_eq!(vis.len(), 1);
        assert!(!vis[0].online);
        assert_eq!(vis[0].connection, ConnectionState::Disconnected);
        assert_eq!(vis[0].transport, TransportKind::BluetoothClassic);
        assert_eq!(st.tracked_device_list().len(), 1);
    }

    #[test]
    fn p2_01_identical_telemetry_snapshot_produces_zero_ui_notify() {
        let mut st = make_state();
        let now = Instant::now();
        let dev = sample_device("m1", 80, ChargingState::Discharging);
        let snap1 = TelemetrySnapshot {
            legacy_blocks: HashMap::new(),
            seq: 1,
            devices: vec![dev.clone()],
            unrecognized: Vec::new(),
            alerts: Vec::new(),
            scan_duration_ms: 10,
            updated_at_ms: 1000,
            active_audio_output: None,
        };
        assert!(
            st.apply_telemetry(snap1, now)
                .contains(&HudEffect::NotifyUi)
        );

        let snap2 = TelemetrySnapshot {
            legacy_blocks: HashMap::new(),
            seq: 2,
            devices: vec![dev],
            unrecognized: Vec::new(),
            alerts: Vec::new(),
            scan_duration_ms: 11,
            updated_at_ms: 2500,
            active_audio_output: None,
        };
        assert!(
            !st.apply_telemetry(snap2, now)
                .contains(&HudEffect::NotifyUi)
        );
    }

    #[test]
    fn deck_tabs_are_mutually_exclusive_and_close_inline_editor() {
        let mut st = make_state();
        st.editing_device_id = Some("m1".into());

        let eff = st.set_deck_tab(DeckTab::Devices);
        assert!(eff.contains(&HudEffect::SyncGeometry));
        assert!(st.is_diagnostics_open());
        assert!(!st.is_settings_open());
        assert!(st.editing_device_id.is_none());

        let _ = st.toggle_settings();
        assert!(st.is_settings_open());
        assert!(!st.is_diagnostics_open());

        let _ = st.toggle_settings();
        assert_eq!(st.deck_tab, DeckTab::Overview);
        assert!(!st.is_settings_open());
        assert!(!st.is_diagnostics_open());
    }
    fn telemetry(seq: u64, devices: Vec<DeviceBattery>) -> TelemetrySnapshot {
        TelemetrySnapshot {
            legacy_blocks: HashMap::new(),
            seq,
            devices,
            unrecognized: vec![],
            alerts: vec![],
            scan_duration_ms: 5,
            updated_at_ms: 1_000,
            active_audio_output: None,
        }
    }

    fn alert(d: &DeviceBattery) -> LowBatteryAlert {
        LowBatteryAlert {
            device_id: d.id.clone(),
            device_name: d.name.clone(),
            kind: d.kind,
            percent: d.percent,
            severity: if d.percent <= 5 {
                AlertSeverity::Critical
            } else {
                AlertSeverity::Urgent
            },
            triggered_at_ms: 1_000,
            snoozed_until_ms: None,
            is_fresh_trigger: true,
        }
    }

    #[test]
    fn island_picks_four_over_nine_in_both_orders_and_survives_later_urgent() {
        let now = Instant::now();
        for reverse in [false, true] {
            let mut st = make_state();
            let mut snap = telemetry(
                1,
                vec![
                    sample_device("critical", 4, ChargingState::Discharging),
                    sample_device("urgent", 9, ChargingState::Discharging),
                ],
            );
            snap.alerts = snap.devices.iter().map(alert).collect();
            if reverse {
                snap.alerts.reverse();
            }
            let effects = st.apply_telemetry(snap.clone(), now);
            assert_eq!(st.active_alert_island(now).unwrap().percent, 4);
            assert_eq!(
                effects
                    .iter()
                    .filter(|e| matches!(e, HudEffect::ScheduleTimer(_)))
                    .count(),
                1
            );
            let deadline = st.alert_island_until;
            snap.seq += 1;
            for a in &mut snap.alerts {
                a.is_fresh_trigger = a.severity == AlertSeverity::Urgent;
                if a.is_fresh_trigger {
                    a.triggered_at_ms += 10;
                }
            }
            st.apply_telemetry(snap, now + Duration::from_secs(1));
            assert_eq!(st.active_alert_island(now).unwrap().percent, 4);
            assert_eq!(st.alert_island_until, deadline);
            st.apply_telemetry(telemetry(3, vec![]), now + Duration::from_secs(2));
            assert_eq!(st.alert_island_id, None);
            assert_eq!(st.next_oneshot_deadline(now), None);
        }
    }

    proptest::proptest! {
        #[test]
        fn prop_island_is_lowest_eligible_percent(
            levels in proptest::collection::vec(1u8..=10,1..16)
        ) {
            let now = Instant::now();
            let mut st = make_state();
            let mut snap = telemetry(1, levels.iter().enumerate()
                .map(|(i, &level)| sample_device(&i.to_string(), level, ChargingState::Discharging)).collect());
            snap.alerts = snap.devices.iter().map(alert).collect();
            st.apply_telemetry(snap,now);
            proptest::prop_assert_eq!(st.active_alert_island(now).unwrap().percent, *levels.iter().min().unwrap());
        }
    }

    #[test]
    fn global_deadlines_cannot_be_postponed_by_later_effects() {
        let now = Instant::now();
        let mut st = make_state();
        let mut ghost = st.scene.clone();
        ghost.input_mode = InputMode::Ghost;
        st.apply_scene(ghost, now);
        let mut snap = telemetry(
            1,
            vec![sample_device("critical", 4, ChargingState::Discharging)],
        );
        snap.alerts = snap.devices.iter().map(alert).collect();
        st.apply_telemetry(snap, now + Duration::from_secs(1));
        assert_eq!(st.next_oneshot_deadline(now), Some(Duration::from_secs(3)));
        st.plugin_bursts.insert("a".into(), now);
        st.full_flashes.insert("b".into(), now);
        assert_eq!(
            st.next_oneshot_deadline(now),
            Some(Duration::from_millis(900))
        );
        assert_eq!(
            st.next_oneshot_deadline(now + Duration::from_secs(1)),
            Some(Duration::ZERO)
        );
        st.tick_timers(now + Duration::from_secs(1));
        assert_eq!(
            st.next_oneshot_deadline(now),
            Some(Duration::from_millis(1150))
        );
        let at_3 = now + Duration::from_secs(3);
        st.tick_timers(at_3);
        assert!(!st.ghost_hint_visible);
        assert!(st.active_alert_island(at_3).is_some());
        assert_eq!(st.next_oneshot_deadline(at_3), Some(Duration::from_secs(6)));
        st.tick_timers(now + Duration::from_secs(9));
        assert_eq!(st.next_oneshot_deadline(now), Some(Duration::from_secs(61)));
        st.tick_timers(now + Duration::from_secs(61));
        assert_eq!(st.next_oneshot_deadline(now), None);
    }

    #[test]
    fn sapjoy_live_charge_flag_does_not_refresh_last_percentage() {
        let mut pad = sample_device("gamesir-mac:abc", 64, ChargingState::Charging);
        pad.freshness = DataFreshness::Stale;
        pad.last_seen_ms = pad.observed_at_ms + 65_000;
        assert!(is_live_charging(&pad));
        assert_eq!(crate::telemetry_ui::compact_battery_text(&pad, true), "--");
        assert!(!can_warn_low_battery(&pad));
        pad.telemetry_unavailable = true;
        assert!(is_live_charging(&pad));
        pad.connection = ConnectionState::Sleeping;
        assert!(!is_live_charging(&pad));
    }

    #[test]
    fn stale_charging_reading_is_historical_without_animation_and_ages_in_place() {
        use crate::telemetry_ui::{HealthTier, compact_battery_text, device_health_tier};
        let now = Instant::now();
        let mut st = make_state();
        let mut old = sample_device("old", 4, ChargingState::Charging);
        old.freshness = DataFreshness::Stale;
        let current = sample_device("current", 72, ChargingState::Discharging);
        let mut snap = telemetry(1, vec![old.clone(), current]);
        snap.updated_at_ms += 959_500;
        snap.devices[1].observed_at_ms = snap.updated_at_ms;
        snap.devices[1].last_seen_ms = snap.updated_at_ms;
        st.apply_telemetry(snap, now);
        assert!(!st.needs_continuous_animation(now));
        assert_eq!(st.compact_selection().visible[0].device.id, "current");
        assert_eq!(compact_battery_text(&old, false), "--");
        assert_eq!(device_health_tier(&old, 20), HealthTier::Sleep);
        st.set_expanded(true);
        st.refresh_presentation();
        assert_eq!(st.presentation.hero().unwrap().id, "current");
        assert!(!st.needs_continuous_animation(now));
        st.set_focused_device(Some("old".into()));
        st.refresh_presentation();
        assert_eq!(st.presentation.hero().unwrap().percent, 4);
        assert_eq!(
            st.next_oneshot_deadline(now),
            Some(Duration::from_millis(500))
        );
        assert_eq!(
            st.tick_timers(now + Duration::from_millis(500)),
            vec![HudEffect::NotifyUi]
        );
        assert_eq!(
            crate::telemetry_ui::format_relative_age(old.observed_at_ms, st.updated_at_ms),
            "16 分钟前"
        );
    }

    #[test]
    fn timer_ages_visible_sleepers_at_minute_boundary_without_scans() {
        let now = Instant::now();
        let mut st = make_state();
        st.set_expanded(true);
        let mut dev = sample_device("s", 13, ChargingState::Discharging);
        dev.connection = ConnectionState::Sleeping;
        let mut snap = telemetry(1, vec![dev]);
        snap.updated_at_ms += 59_500;
        st.apply_telemetry(snap, now);
        let deadline = now + Duration::from_millis(500);
        assert_eq!(
            st.next_oneshot_deadline(now),
            Some(Duration::from_millis(500))
        );
        assert!(st.tick_timers(now).is_empty());
        assert_eq!(st.tick_timers(deadline), vec![HudEffect::NotifyUi]);
        assert_eq!(st.updated_at_ms, 61_000);
        assert_eq!(
            st.next_oneshot_deadline(deadline),
            Some(Duration::from_secs(60))
        );
        st.set_deck_tab(DeckTab::Settings);
        assert_eq!(st.next_oneshot_deadline(deadline), None);
    }

    #[test]
    fn content_only_updates_repaint_without_resizing() {
        let mut st = make_state();
        let now = Instant::now();
        let mut snap = telemetry(1, vec![sample_device("a", 50, ChargingState::Discharging)]);
        st.apply_telemetry(snap.clone(), now);
        let mut verify = |snap: &mut TelemetrySnapshot| {
            snap.seq += 1;
            assert_eq!(
                st.apply_telemetry(snap.clone(), now),
                vec![HudEffect::NotifyUi]
            );
        };
        snap.devices[0].protocol_label = "GATT".into();
        verify(&mut snap);
        snap.devices[0].precision = BatteryPrecision::Tiered;
        verify(&mut snap);
        snap.devices[0].sub_batteries = Some(vec![crate::model::SubBattery {
            label: "L".into(),
            percent: 35,
            charging: ChargingState::Discharging,
        }]);
        verify(&mut snap);
        snap.devices[0].sub_batteries.as_mut().unwrap()[0].percent += 1;
        verify(&mut snap);
        snap.devices[0].history.push(crate::model::HistoryPoint {
            ts_ms: 0,
            percent: 49,
        });
        verify(&mut snap);
        snap.devices[0].history[0].percent += 1;
        verify(&mut snap);
        snap.devices[0].connection = ConnectionState::Sleeping;
        verify(&mut snap);
        snap.updated_at_ms += 60_000;
        verify(&mut snap);
        assert_eq!(
            st.apply_scan_status(ScanStatus::Ready),
            vec![HudEffect::NotifyUi]
        );
        // Geometry change: adding a second device expands pill width beyond the 184px floor.
        snap.seq += 1;
        snap.devices
            .push(sample_device("b", 80, ChargingState::Discharging));
        assert!(
            st.apply_telemetry(snap, now)
                .contains(&HudEffect::SyncGeometry)
        );
    }

    #[test]
    fn partial_snapshots_never_finish_scanning_or_clear_an_error() {
        let mut st = make_state();
        let now = Instant::now();
        st.apply_telemetry(telemetry(1, vec![]), now);
        assert_eq!(st.scan_status.empty_pill_label(), "扫描外设…");
        st.set_expanded(true);
        let err = ScanStatus::Failed("BT".into());
        let empty = st.window_dimensions(now);
        assert!(
            st.apply_scan_status(err.clone())
                .contains(&HudEffect::SyncGeometry)
        );
        st.apply_telemetry(telemetry(2, vec![]), now);
        assert_eq!(st.scan_status, err);
        assert_eq!(st.scan_status.empty_pill_label(), "扫描失败");
        assert_eq!(
            st.window_dimensions(now),
            empty,
            "one inline error, no duplicate banner"
        );
        assert!(
            st.apply_scan_status(ScanStatus::Scanning)
                .contains(&HudEffect::SyncGeometry)
        );
        st.apply_telemetry(telemetry(3, vec![]), now);
        assert_eq!(st.scan_status.empty_deck_label(), "正在读取外设电量…");
        st.apply_scan_status(ScanStatus::Ready);
        assert_eq!(st.scan_status.empty_pill_label(), "暂无外设");
        assert!(st.apply_scan_status(ScanStatus::Ready).is_empty());
    }

    #[test]
    fn only_visible_animated_surfaces_request_continuous_animation() {
        let mut st = make_state();
        let now = Instant::now();
        let mut d = sample_device("a", 20, ChargingState::Charging);
        d.just_plugged_in = true;
        st.apply_telemetry(telemetry(1, vec![d]), now);
        assert!(st.needs_continuous_animation(now));
        st.set_expanded(true);
        for tab in [DeckTab::Settings, DeckTab::Devices] {
            st.set_deck_tab(tab);
            assert!(!st.needs_continuous_animation(now));
            assert!(st.tick_timers(now).is_empty());
            assert!(!st.needs_continuous_animation(now + Duration::from_secs(6)));
        }
        st.set_deck_tab(DeckTab::Overview);
        assert!(st.needs_continuous_animation(now));
        st.set_expanded(false);
        st.scene.visibility = HudVisibility::Mini;
        assert!(!st.needs_continuous_animation(now));
        st.scene.visibility = HudVisibility::Normal;
        let mut snap = telemetry(
            2,
            vec![
                sample_device("b", 4, ChargingState::Discharging),
                sample_device("a", 20, ChargingState::Charging),
            ],
        );
        snap.alerts.push(alert(&snap.devices[0]));
        st.apply_telemetry(snap, now);
        assert!(!st.needs_continuous_animation(now));
        st.apply_telemetry(telemetry(3, vec![]), now);
        assert!(st.plugin_bursts.is_empty());
    }

    #[test]
    fn tray_show_replaces_hidden_scene_before_show_effect() {
        let mut st = make_state();
        st.scene.scene = SceneKind::Cinema;
        st.scene.visibility = HudVisibility::Hidden;
        st.scene.input_mode = InputMode::Ghost;
        assert!(!st.effective_visible());
        let effects = st.toggle_manual_hidden();
        assert!(st.effective_visible());
        assert!(!st.is_ghosted());
        assert!(effects.contains(&HudEffect::SyncVisibility(true)));
    }

    #[test]
    fn expanded_tabs_anchor_cleanly_inside_work_area_across_edges_and_dpi() {
        use crate::window_ctrl::{PhysicalRect, compute_dock_rect};
        let mut st = make_state();
        let now = Instant::now();
        st.set_expanded(true);
        st.apply_telemetry(
            telemetry(1, vec![sample_device("a", 50, ChargingState::Discharging)]),
            now,
        );
        for edge in crate::telemetry_ui::ALL_DOCK_EDGES {
            st.set_edge(edge);
            for scale in [1.0, 1.25, 1.5, 2.0] {
                for height in [480, 1440] {
                    let work = PhysicalRect {
                        x: -1920,
                        y: 50,
                        width: 1920,
                        height,
                    };
                    let rect = |st: &HudState| {
                        let (w, h) = st.window_dimensions(now);
                        compute_dock_rect(edge, w, h, scale, work)
                    };
                    let base = rect(&st);
                    for tab in [DeckTab::Devices, DeckTab::Settings, DeckTab::Overview] {
                        st.set_deck_tab(tab);
                        let r = rect(&st);
                        assert!(
                            r.x >= work.x && r.x + r.width as i32 <= work.x + work.width as i32
                        );
                        assert!(
                            r.y >= work.y && r.y + r.height as i32 <= work.y + work.height as i32
                        );
                        match edge {
                            DockEdge::TopCenter | DockEdge::TopRight if height == 1440 => {
                                assert_eq!(r.y, base.y)
                            }
                            DockEdge::BottomRight if height == 1440 => {
                                assert_eq!(r.y + r.height as i32, base.y + base.height as i32);
                            }
                            _ => {}
                        }
                        assert!(st.set_deck_tab(tab).is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn block_undo_restores_device_and_tracked_state_or_auto_expires_after_6s() {
        let mut st = make_state();
        let now = Instant::now();
        st.set_expanded(true);
        let mouse = sample_device("hidpp:mouse-1", 85, ChargingState::Discharging);
        st.apply_telemetry(telemetry(1, vec![mouse.clone()]), now);
        let base_h = st.window_dimensions(now).1;

        let eff = st.block_live_device_at(&mouse, now);
        assert!(eff.contains(&HudEffect::SyncGeometry));
        assert!(st.visible_devices().is_empty());
        assert!(st.active_blocked_undo(now).is_some());
        assert!(st.window_dimensions(now).1 > base_h);

        let undo_eff = st.undo_last_block();
        assert!(undo_eff.contains(&HudEffect::PersistPreferences));
        assert_eq!(st.visible_devices().len(), 1);
        assert!(st.active_blocked_undo(now).is_none());
        assert_eq!(st.window_dimensions(now).1, base_h);

        // Blocking a tracked scanned device and letting the 6s timer expire clears the banner cleanly.
        let key = canonical_physical_key("bt-unrec:pad-9");
        st.prefs.added_scanned_devices.insert(
            key.clone(),
            TrackedScannedDevice {
                id: "bt-unrec:pad-9".into(),
                name: "Pro Controller".into(),
                vendor: "Nintendo".into(),
                kind: DeviceKind::Gamepad,
                transport_label: "Bluetooth Classic".into(),
                vid_pid: None,
                reason: "No HFP".into(),
                added_at_ms: 100,
                last_seen_ms: 100,
                connected: true,
            },
        );
        let unrec = UnrecognizedDevice {
            id: "bt-unrec:pad-9".into(),
            name: "Pro Controller".into(),
            vendor: "Nintendo".into(),
            kind: DeviceKind::Gamepad,
            transport_label: "Bluetooth Classic".into(),
            vid_pid: None,
            reason: "No HFP".into(),
            connected: true,
        };
        st.block_scanned_device(&unrec, now);
        assert!(!st.prefs.added_scanned_devices.contains_key(&key));
        assert!(
            st.tick_timers(now + Duration::from_secs(7))
                .contains(&HudEffect::SyncGeometry)
        );
        assert!(st.last_blocked_undo.is_none());
    }

    #[test]
    fn keyboard_device_cycling_wraps_cleanly_and_closes_inline_editor() {
        let mut st = make_state();
        let now = Instant::now();
        st.apply_telemetry(
            telemetry(
                1,
                vec![
                    sample_device("d1", 90, ChargingState::Discharging),
                    sample_device("d2", 75, ChargingState::Discharging),
                    sample_device("d3", 60, ChargingState::Discharging),
                ],
            ),
            now,
        );
        st.editing_device_id = Some("d1".into());
        st.cycle_focused_device(1);
        assert_eq!(st.focused_device_id.as_deref(), Some("d2"));
        assert!(st.editing_device_id.is_none());
        st.cycle_focused_device(-1);
        assert_eq!(st.focused_device_id.as_deref(), Some("d1"));
        st.cycle_focused_device(-1);
        assert_eq!(st.focused_device_id.as_deref(), Some("d3"));
    }

    #[test]
    fn free_custom_position_persists_and_resets_cleanly_on_magnetic_edge_pick() {
        let mut st = make_state();
        let anchor = MonitorAnchor {
            center_x: 960,
            center_y: 520,
        };
        let pos = CustomPosition {
            monitor_center_x: 960,
            monitor_center_y: 520,
            norm_x: 0.88,
            norm_y: 0.92,
            align_x: AxisAlign::End,
            align_y: AxisAlign::End,
        };
        let eff = st.set_custom_position(pos, anchor);
        assert!(eff.contains(&HudEffect::PersistPreferences));
        assert!(eff.contains(&HudEffect::SyncGeometry));
        assert_eq!(st.prefs.custom_position, Some(pos));
        assert_eq!(st.prefs.effective_anchor_edge(), DockEdge::BottomRight);

        // Idempotent duplicate drop emits no redundant disk writes
        assert!(st.set_custom_position(pos, anchor).is_empty());

        // Picking any magnetic preset clears custom_position while retaining monitor affinity
        let reset_eff = st.set_edge(DockEdge::TopCenter);
        assert!(reset_eff.contains(&HudEffect::PersistPreferences));
        assert!(st.prefs.custom_position.is_none());
        assert_eq!(st.prefs.monitor_anchor, Some(anchor));
        assert_eq!(st.prefs.effective_anchor_edge(), DockEdge::TopCenter);
    }
}
