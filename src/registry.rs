//! Unified v2 Device Registry, Multi-Source Physical Arbitration, Sleep Retention,
//! Precision-Gated Drain Analytics, and 3-Tier Unified Alert Center.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::model::{
    ActiveAudioEndpoint, AlertSeverity, BatteryPrecision, ChargingState, ConnectionState,
    DataFreshness, DeviceBattery, DeviceKind, ForecastSource, HistoryPoint, LowBatteryAlert,
    ONLINE_STALE_MS, RawBatteryReading, alert_thresholds,
};
use crate::providers::{BleCoverage, add_reading_keys};

pub const HISTORY_CAPACITY: usize = 36;
const REGIME_POINTS_CAPACITY: usize = 24;
const MIN_SAMPLE_INTERVAL_MS: u64 = 15_000;
const MIN_REGRESSION_SPAN_MS: u64 = 60_000;
const MAX_SINGLE_ACTIVE_STEP_MS: u64 = 120_000;
const MAX_RATE_PER_HOUR: f32 = 200.0;
const MAX_ETA_MINUTES: u32 = 999 * 60;
const HYSTERESIS_RECOVERY_DELTA: u8 = 5;
/// After 15 min without a live reading, cached sleep readings transition from Cached -> Stale.
const SLEEP_STALE_MS: u64 = 15 * 60_000;
/// Retain sleeping wireless peripherals (e.g. VGN Neon75 / PRO 2 LIGHTSPEED) for 2 hours.
const SLEEP_RETENTION_MS: u64 = 2 * 3_600_000;
/// Non-retained devices vanish after 30s absence (2+ scans) and prune completely after 1 hour.
const ABSENCE_RESET_MS: u64 = 30_000;
const ABSENCE_PRUNE_MS: u64 = 3_600_000;

/// Cross-restart active-time anchor allowing slow-drain peripherals (mice/keyboards dropping 1% per 1-2h)
/// to carry accumulated online active time cleanly across PC restarts without ever counting sleep/off time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedActiveAnchor {
    pub percent: u8,
    pub active_ms_at_percent: u64,
    pub saved_at_ms: u64,
    /// Optional prior confirmed single-drop discharge rate (`rate * 100`, hundredths of `%/h`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_drop_rate_x100: Option<u32>,
}

/// Per-device persisted real discharge/charge learning profile (`learned_rates.json` v2).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LearnedProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discharge_rate: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge_rate: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<PersistedActiveAnchor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedStore {
    pub version: u32,
    pub profiles: HashMap<String, LearnedProfile>,
}

const ANCHOR_MAX_AGE_MS: u64 = 48 * 3_600_000;
const MIN_CROSS_RESTART_DROP_MS: u64 = 5 * 60_000;
const MIN_FAST_CHARGE_STEP_MS: u64 = 35_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AlertLatch {
    severity: AlertSeverity,
    triggered_at_ms: u64,
    emitted_fresh: bool,
}

#[derive(Debug, Clone)]
struct DeviceEntry {
    canonical_id: String,
    container_id: Option<String>,
    last_reading: RawBatteryReading,
    cached_gatt: bool,
    history: VecDeque<HistoryPoint>,
    /// Long-horizon active-time transitions `(active_ms, percent)` in the current charging regime.
    /// Pauses cleanly during peripheral sleep instead of wiping history!
    regime_points: VecDeque<HistoryPoint>,
    /// Cumulative confirmed online active milliseconds in the current charging regime.
    active_ms: u64,
    /// Carried active milliseconds from a prior session at the same discharging percent (never pollutes `regime_points`).
    carried_anchor_ms: u64,
    carried_anchor_pct: Option<u8>,
    carried_prev_drop_rate: Option<f32>,
    /// Last confirmed percent in the current regime.
    regime_last_pct: u8,
    last_charging: ChargingState,
    last_was_online: bool,
    latch: Option<AlertLatch>,
    /// Temporary time-bounded snooze (P1-09: expires -> re-triggers fresh alert once!).
    snoozed_until_ms: Option<u64>,
    /// Explicit permanent dismissal for the current severity tier until escalation or recovery.
    dismissed_at_severity: Option<AlertSeverity>,
    /// Timestamp of the last confirmed online observation (or initial observation if first seen sleeping).
    observed_at_ms: u64,
    last_seen_ms: u64,
    absent_since_ms: Option<u64>,
}

impl DeviceEntry {
    fn new(canonical_id: String, reading: RawBatteryReading, ts_ms: u64) -> Self {
        let pct = reading.percent.min(100);
        let is_live = reading.connection == ConnectionState::Online;
        let has_valid_pct = !reading.telemetry_unavailable;
        let obs_ts = reading
            .preserved_observed_at_ms
            .map(|t| t.min(ts_ms))
            .unwrap_or(ts_ms);
        let mut history = VecDeque::with_capacity(HISTORY_CAPACITY);
        if is_live && has_valid_pct && reading.preserved_observed_at_ms.is_none() {
            history.push_back(HistoryPoint {
                ts_ms: obs_ts,
                percent: pct,
            });
        }
        let mut regime_points = VecDeque::with_capacity(REGIME_POINTS_CAPACITY);
        // P2-04: Only confirmed Online + Exact + valid-percent readings initialize long-horizon drain tracking.
        if is_live
            && has_valid_pct
            && reading.preserved_observed_at_ms.is_none()
            && reading.precision == BatteryPrecision::Exact
        {
            regime_points.push_back(HistoryPoint {
                ts_ms: 0,
                percent: pct,
            });
        }
        Self {
            canonical_id,
            container_id: reading.container_id.clone(),
            last_charging: reading.charging,
            last_was_online: is_live,
            last_reading: reading,
            cached_gatt: false,
            history,
            regime_points,
            active_ms: 0,
            carried_anchor_ms: 0,
            carried_anchor_pct: None,
            carried_prev_drop_rate: None,
            regime_last_pct: pct,
            latch: None,
            snoozed_until_ms: None,
            dismissed_at_severity: None,
            observed_at_ms: obs_ts,
            last_seen_ms: ts_ms,
            absent_since_ms: None,
        }
    }

    fn reset_regime(&mut self, pct: u8, init_anchor: bool) {
        self.regime_points.clear();
        self.active_ms = 0;
        self.carried_anchor_ms = 0;
        self.carried_anchor_pct = None;
        self.regime_last_pct = pct;
        if init_anchor {
            self.regime_points.push_back(HistoryPoint {
                ts_ms: 0,
                percent: pct,
            });
        }
    }
}

/// Output of one Registry ingestion pass.
pub struct IngestResult {
    pub devices: Vec<DeviceBattery>,
    pub alerts: Vec<LowBatteryAlert>,
    /// Newly fired `Critical` alerts that deserve an OS-level Windows notification.
    pub os_notify_alerts: Vec<LowBatteryAlert>,
}

#[derive(Debug)]
pub struct DeviceRegistry {
    entries: HashMap<String, DeviceEntry>,
    /// Persisted real per-device discharge/charge rates & cross-restart active anchors.
    learned_profiles: HashMap<String, LearnedProfile>,
    learned_rates_version: u64,
    learned_rates_persisted_version: u64,
    /// Normalized physical device keys explicitly blocked by the user (suppresses alerts/OS toasts).
    alerts_ready: bool,
    blocked_keys: HashSet<String>,
    pub(crate) legacy_blocks: HashMap<String, String>,
    notice_threshold: u8,
    urgent_threshold: u8,
    critical_threshold: u8,
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self::new(20)
    }
}

impl DeviceRegistry {
    pub fn starting() -> Self {
        Self {
            alerts_ready: false,
            ..Self::new(20)
        }
    }

    pub fn current_notifications(
        &self,
        pending: &[LowBatteryAlert],
        now: u64,
    ) -> Vec<LowBatteryAlert> {
        pending
            .iter()
            .filter_map(|a| {
                let e = self.entries.get(&a.device_id)?;
                let r = &e.last_reading;
                let latch = e.latch?;
                if !self.alerts_ready
                    || now.saturating_sub(e.observed_at_ms) >= ONLINE_STALE_MS
                    || latch.triggered_at_ms != a.triggered_at_ms
                    || latch.severity != AlertSeverity::Critical
                    || e.snoozed_until_ms.is_some()
                    || e.dismissed_at_severity.is_some()
                    || r.connection != ConnectionState::Online
                    || e.absent_since_ms.is_some()
                    || is_charging_regime(r.charging)
                    || r.telemetry_unavailable
                    || r.percent > self.critical_threshold
                    || self.is_device_blocked(&a.device_id, &r.id, e.container_id.as_deref())
                {
                    return None;
                }
                Some(LowBatteryAlert {
                    percent: r.percent,
                    device_name: r.name.clone(),
                    ..a.clone()
                })
            })
            .collect()
    }

    pub fn new(notice_threshold: u8) -> Self {
        let (n, u, c) = alert_thresholds(notice_threshold);
        Self {
            entries: HashMap::new(),
            learned_profiles: HashMap::new(),
            learned_rates_version: 0,
            learned_rates_persisted_version: 0,
            alerts_ready: true,
            blocked_keys: HashSet::new(),
            legacy_blocks: HashMap::new(),
            notice_threshold: n,
            urgent_threshold: u,
            critical_threshold: c,
        }
    }

    /// Loads legacy flat discharge rates (`canonical_id -> %/h`) across restarts.
    pub fn load_learned_rates(&mut self, rates: HashMap<String, f32>) {
        for (id, rate) in rates {
            if rate.is_finite() && (0.08..=MAX_RATE_PER_HOUR).contains(&rate) {
                self.learned_profiles.entry(id).or_default().discharge_rate = Some(rate);
            }
        }
    }

    /// Loads v2 per-device learned profiles (discharge rate, charge rate, cross-restart active anchor).
    pub fn load_learned_profiles(&mut self, profiles: HashMap<String, LearnedProfile>) {
        for (id, mut prof) in profiles {
            prof.discharge_rate = prof
                .discharge_rate
                .filter(|r| r.is_finite() && (0.08..=MAX_RATE_PER_HOUR).contains(r));
            prof.charge_rate = prof
                .charge_rate
                .filter(|r| r.is_finite() && (2.0..=MAX_RATE_PER_HOUR).contains(r));
            if prof.discharge_rate.is_some() || prof.charge_rate.is_some() || prof.anchor.is_some()
            {
                self.learned_profiles.insert(id, prof);
            }
        }
    }

    /// Returns `(version, discharge_map)` whenever learned rates have unpersisted updates.
    pub fn pending_learned_rates(&self) -> Option<(u64, HashMap<String, f32>)> {
        if self.learned_rates_version <= self.learned_rates_persisted_version {
            return None;
        }
        let map = self
            .learned_profiles
            .iter()
            .filter_map(|(k, v)| v.discharge_rate.map(|r| (k.clone(), r)))
            .collect();
        Some((self.learned_rates_version, map))
    }

    /// Returns `(version, store)` whenever learned profiles have unpersisted updates.
    pub fn pending_learned_profiles(&self) -> Option<(u64, LearnedStore)> {
        if self.learned_rates_version <= self.learned_rates_persisted_version {
            return None;
        }
        Some((
            self.learned_rates_version,
            LearnedStore {
                version: 2,
                profiles: self.learned_profiles.clone(),
            },
        ))
    }

    /// Snapshots ONLY the active discharging time spent at the device's current `%` (`>= 2 min`)
    /// into `learned_profiles` right before clean shutdown so slow mice/keyboards never lose drop
    /// progress across reboots — and clears stale anchors on charging/full devices!
    pub fn snapshot_active_anchors_for_shutdown(&mut self, now_ms: u64) {
        for (cid, entry) in &self.entries {
            let r = &entry.last_reading;
            if is_charging_regime(r.charging) || r.percent >= 100 {
                if let Some(prof) = self.learned_profiles.get_mut(cid)
                    && prof.anchor.take().is_some()
                {
                    self.learned_rates_version = self.learned_rates_version.saturating_add(1);
                }
                continue;
            }
            if r.precision != BatteryPrecision::Exact || r.telemetry_unavailable || r.percent == 0 {
                continue;
            }
            // P1-03: Measure ONLY time spent at the current `%` (never cumulative time from earlier drops!)
            let session_at_pct_ms = entry
                .regime_points
                .back()
                .filter(|p| p.percent == r.percent)
                .map_or(0, |p| entry.active_ms.saturating_sub(p.ts_ms));
            let carried_ms =
                if entry.regime_points.len() <= 1 && entry.carried_anchor_pct == Some(r.percent) {
                    entry.carried_anchor_ms
                } else {
                    0
                };
            let total_ms = session_at_pct_ms.saturating_add(carried_ms);
            if total_ms < 120_000 {
                continue;
            }
            let prof = self.learned_profiles.entry(cid.clone()).or_default();
            let prev_drop_rate_x100 = entry
                .carried_prev_drop_rate
                .or_else(|| {
                    prof.anchor
                        .and_then(|a| a.prev_drop_rate_x100.map(|v| v as f32 / 100.0))
                })
                .map(|v| (v * 100.0).round() as u32);
            prof.anchor = Some(PersistedActiveAnchor {
                percent: r.percent,
                active_ms_at_percent: total_ms,
                saved_at_ms: now_ms,
                prev_drop_rate_x100,
            });
            self.learned_rates_version = self.learned_rates_version.saturating_add(1);
        }
    }

    pub fn mark_learned_rates_persisted(&mut self, version: u64) {
        self.learned_rates_persisted_version = self.learned_rates_persisted_version.max(version);
    }

    /// Updates physical identity keys blocked by the user (strictly canonical ID / CID / MAC, never name or bare VID:PID).
    pub fn set_blocked_keys(&mut self, keys: Vec<String>) {
        self.alerts_ready = true;
        self.blocked_keys = keys
            .into_iter()
            .filter_map(|k| normalize_physical_key(&k))
            .collect();
    }

    pub fn is_device_blocked(
        &self,
        canonical_id: &str,
        source_id: &str,
        container_id: Option<&str>,
    ) -> bool {
        if self.blocked_keys.is_empty() {
            return false;
        }
        if let Some(e) = self.entries.get(canonical_id) {
            return entry_matches_blocked(
                canonical_id,
                &e.last_reading.id,
                e.container_id.as_deref(),
                &self.blocked_keys,
                &self.legacy_blocks,
            );
        }
        entry_matches_blocked(
            canonical_id,
            source_id,
            container_id,
            &self.blocked_keys,
            &self.legacy_blocks,
        )
    }

    /// Drop the source, not just its display row: the same entry owns the
    /// alert latch, snooze, history and any pending notification identity.
    pub(crate) fn remove_airpods(&mut self) {
        self.entries.retain(|id, e| {
            !id.starts_with("airpods-ble:") && !e.last_reading.id.starts_with("airpods-ble:")
        });
        self.legacy_blocks
            .retain(|id, _| !id.starts_with("airpods-ble:"));
    }

    /// Physical identity keys of currently preserved/visible Bluetooth entries (used to prevent
    /// GATT-covered devices from reappearing in Scan diagnostics during fast HID ticks).
    pub fn covered_bluetooth_keys(&self) -> HashSet<String> {
        let mut keys = HashSet::new();
        for (cid, entry) in &self.entries {
            if matches!(
                entry.last_reading.transport,
                crate::model::TransportKind::BluetoothClassic
                    | crate::model::TransportKind::BluetoothLe
            ) && entry.last_reading.connection != ConnectionState::Disconnected
                && entry.absent_since_ms.is_none()
            {
                keys.insert(crate::prefs::canonical_physical_key(cid));
                if let Some(other) = self.legacy_blocks.get(cid) {
                    keys.insert(other.clone());
                }
                add_reading_keys(&mut keys, &entry.last_reading);
                if let Some(ref c) = entry.container_id {
                    keys.insert(format!("cid:{c}").to_ascii_lowercase());
                }
            }
        }
        keys
    }

    pub fn set_low_threshold(&mut self, threshold: u8) {
        let (n, u, c) = alert_thresholds(threshold);
        self.notice_threshold = n;
        self.urgent_threshold = u;
        self.critical_threshold = c;
    }

    pub fn snooze_device(&mut self, device_id: &str, until_ms: u64) {
        if let Some(entry) = self.find_entry_mut(device_id) {
            entry.snoozed_until_ms = Some(until_ms);
            entry.dismissed_at_severity = None;
        }
    }

    /// P1-08: Version-checked snooze that rejects stale UI clicks if alert escalated or re-triggered.
    pub fn snooze_device_checked(
        &mut self,
        device_id: &str,
        expected_severity: AlertSeverity,
        expected_triggered_at_ms: u64,
        until_ms: u64,
    ) -> bool {
        let Some(entry) = self.find_entry_mut(device_id) else {
            return false;
        };
        let Some(latch) = entry.latch else {
            return false;
        };
        if latch.severity != expected_severity || latch.triggered_at_ms != expected_triggered_at_ms
        {
            return false;
        }
        entry.snoozed_until_ms = Some(until_ms);
        entry.dismissed_at_severity = None;
        true
    }

    pub fn dismiss_device_alert(&mut self, device_id: &str) {
        if let Some(entry) = self.find_entry_mut(device_id)
            && let Some(ref mut latch) = entry.latch
        {
            latch.emitted_fresh = true;
            entry.snoozed_until_ms = None;
            entry.dismissed_at_severity = Some(latch.severity);
        }
    }

    /// P1-08: Version-checked dismiss so clicking a stale Urgent never kills a newly escalated Critical!
    pub fn dismiss_device_alert_checked(
        &mut self,
        device_id: &str,
        expected_severity: AlertSeverity,
        expected_triggered_at_ms: u64,
    ) -> bool {
        let Some(entry) = self.find_entry_mut(device_id) else {
            return false;
        };
        let Some(ref mut latch) = entry.latch else {
            return false;
        };
        if latch.severity != expected_severity || latch.triggered_at_ms != expected_triggered_at_ms
        {
            return false;
        }
        latch.emitted_fresh = true;
        entry.snoozed_until_ms = None;
        entry.dismissed_at_severity = Some(latch.severity);
        true
    }

    fn find_entry_mut(&mut self, device_id: &str) -> Option<&mut DeviceEntry> {
        if self.entries.contains_key(device_id) {
            return self.entries.get_mut(device_id);
        }
        self.entries
            .values_mut()
            .find(|e| e.last_reading.id == device_id)
    }

    /// Arbitrates multiple raw readings by stable physical `merge_key` (canonical ID),
    /// updates sleep-retained entries without leaking past the 2h cap, computes precision-gated
    /// analytics, and reconciles the 3-tier alert state machine.
    pub fn ingest(
        &mut self,
        raw_readings: Vec<RawBatteryReading>,
        present_dongle_prefixes: &HashSet<String>,
        active_audio: Option<&ActiveAudioEndpoint>,
        ts_ms: u64,
    ) -> IngestResult {
        self.ingest_with_options(
            raw_readings,
            present_dongle_prefixes,
            active_audio,
            ts_ms,
            false,
        )
    }

    /// Same as [`Self::ingest`], with `preserve_bluetooth` for fast HID/ACPI ticks (~1.5s) where
    /// Bluetooth providers were intentionally skipped: existing BT entries remain visible with
    /// their authentic prior `observed_at_ms`, `history`, and `regime_samples` untouched.
    pub fn ingest_with_options(
        &mut self,
        raw_readings: Vec<RawBatteryReading>,
        present_dongle_prefixes: &HashSet<String>,
        active_audio: Option<&ActiveAudioEndpoint>,
        ts_ms: u64,
        preserve_bluetooth: bool,
    ) -> IngestResult {
        let full = BleCoverage {
            complete: true,
            ..Default::default()
        };
        self.ingest_with_coverage(
            raw_readings,
            present_dongle_prefixes,
            active_audio,
            ts_ms,
            (!preserve_bluetooth).then_some(&full),
        )
    }

    /// Keep the original public key (preferences, history and notification tokens)
    /// while the device remains present. A fresh GATT sample or a connected
    /// endpoint can prove a pair; names and cached readings cannot.
    fn resolve_ble_links(
        &mut self,
        readings: &[RawBatteryReading],
        coverage: &BleCoverage,
    ) -> HashMap<String, String> {
        let mut pairs = BlePairs::from_readings(readings);
        // Exact PnP data deliberately skips the GATT read. In that case only
        // the endpoint can connect the PnP container to the previous address.
        if coverage.complete {
            for (addr, cid) in &coverage.endpoint_pairs {
                pairs.add(addr.clone(), cid.clone());
            }
        }
        self.legacy_blocks.retain(|key, other| {
            let (addr, cid) = if key.starts_with("bt-addr:") && other.starts_with("cid:") {
                (key.as_str(), other.as_str())
            } else if key.starts_with("cid:") && other.starts_with("bt-addr:") {
                (other.as_str(), key.as_str())
            } else {
                return true; // unrelated legacy HID block key
            };
            if self
                .entries
                .get(key)
                .is_some_and(|entry| entry.absent_since_ms.is_none())
            {
                pairs.add(addr.to_owned(), cid.to_owned());
            }
            false
        });

        let mut links = HashMap::new();
        for (addr, cid) in pairs.unique() {
            let (primary, other) =
                if self.entries.contains_key(&addr) && !self.entries.contains_key(&cid) {
                    (addr, cid)
                } else {
                    (cid, addr)
                };
            // A prior scan may have seen both providers before a sample linked
            // them. Do not keep the losing key alive via the coverage cache.
            self.entries.remove(&other);
            self.legacy_blocks.insert(primary.clone(), other.clone());
            links.insert(other, primary);
        }
        links
    }

    /// None means no BT scan. Otherwise, AEP presence (not GATT read
    /// success) is authoritative for the independent BLE channel.
    pub(crate) fn ingest_with_coverage(
        &mut self,
        raw_readings: Vec<RawBatteryReading>,
        present_dongle_prefixes: &HashSet<String>,
        active_audio: Option<&ActiveAudioEndpoint>,
        ts_ms: u64,
        coverage: Option<&BleCoverage>,
    ) -> IngestResult {
        // Remove only a replaced pad on this receiver, even if A slept before B appeared.
        for r in &raw_readings {
            if r.transport == crate::model::TransportKind::Rf24G
                && r.id.starts_with("gamesir:")
                && r.connection == ConnectionState::Online
                && let Some((port, _)) = r.id.rsplit_once(':')
            {
                self.entries.retain(|id, old| {
                    present_dongle_prefixes.contains(id)
                        || old
                            .last_reading
                            .id
                            .rsplit_once(':')
                            .is_none_or(|(p, _)| p != port)
                        || r.merge_key.as_ref() == Some(id)
                });
            }
        }
        let links = if let Some(scan) = coverage {
            self.resolve_ble_links(&raw_readings, scan)
        } else {
            HashMap::new()
        };
        let arbitrated = arbitrate_with_links(raw_readings, &links)
            .into_iter()
            .filter(|(id, r)| {
                // Never resurrect an expired device from a sleeping packet or an old GATT value.
                if r.id.starts_with("ble-gatt:") && r.preserved_observed_at_ms.is_some() {
                    return self.entries.get(id).is_some_and(|entry| {
                        entry.absent_since_ms.is_none()
                            && entry.last_was_online
                            && entry.last_reading.id == r.id
                    });
                }
                self.entries.contains_key(id) || r.connection != ConnectionState::Sleeping
            })
            .collect::<Vec<_>>();
        let present_ids: HashSet<String> = arbitrated.iter().map(|(cid, _)| cid.clone()).collect();

        // Count nearby AirPods/Beats BLE broadcasts per model family so we only auto-confirm
        // via Classic Bluetooth audio when the broadcast family on this PC is unambiguous (count == 1).
        let mut airpods_family_counts: HashMap<&'static str, usize> = HashMap::new();
        for (_, r) in &arbitrated {
            if r.id.starts_with("airpods-ble:")
                && let Some(fam) = airpods_model_family(&r.name)
            {
                *airpods_family_counts.entry(fam).or_insert(0) += 1;
            }
        }
        if coverage.is_some() {
            // Immediately drop rotated-away BLE RPA entries when a newer RPA of the same model is present.
            let active_airpods_models: HashSet<&str> = arbitrated
                .iter()
                .filter(|(_, r)| r.id.starts_with("airpods-ble:"))
                .map(|(_, r)| r.name.as_str())
                .collect();
            if !active_airpods_models.is_empty() {
                self.entries.retain(|cid, old| {
                    !cid.starts_with("airpods-ble:")
                        || present_ids.contains(cid)
                        || !active_airpods_models.contains(old.last_reading.name.as_str())
                });
            }
        }

        let mut just_plugged_ids: HashSet<String> = HashSet::new();
        let mut just_full_ids: HashSet<String> = HashSet::new();
        let mut fresh_discharge_drop_ids: HashSet<String> = HashSet::new();
        let mut fresh_charge_step_ids: HashSet<String> = HashSet::new();
        let mut cross_restart_drop_samples: HashMap<String, f32> = HashMap::new();

        for (canonical_id, mut reading) in arbitrated {
            // Passive proximity broadcasts use rotating BLE RPAs while Windows audio pairs over
            // Classic Bluetooth public BD_ADDRs. Confirm ownership via exact BLE MAC OR an
            // unambiguous single connected Classic/LE audio endpoint of the matching model family.
            if let Some(mac) = reading.id.strip_prefix("airpods-ble:") {
                let confirmed = coverage.is_some_and(|scan| {
                    scan.connected.contains(&format!("bt-addr:{mac}"))
                        || (scan.complete
                            && airpods_model_family(&reading.name).is_some_and(|fam| {
                                let mut endpoints = scan
                                    .connected_audio_names
                                    .iter()
                                    .filter(|name| airpods_model_family(name) == Some(fam));
                                airpods_family_counts.get(fam) == Some(&1)
                                    && endpoints.next().is_some_and(|name| {
                                        // The family alone cannot distinguish Pro 2 from Pro 3.
                                        let model =
                                            name.strip_suffix(" - find my").unwrap_or(name).trim();
                                        model.eq_ignore_ascii_case(&reading.name)
                                    })
                                    && endpoints.next().is_none()
                            }))
                });
                reading.connection = if confirmed {
                    ConnectionState::Online
                } else {
                    ConnectionState::Unverified
                };
            }
            let pct = reading.percent.min(100);
            let is_live = reading.connection == ConnectionState::Online;
            let has_valid_pct = !reading.telemetry_unavailable;
            let is_exact = has_valid_pct
                && reading.precision == BatteryPrecision::Exact
                && reading.preserved_observed_at_ms.is_none();

            if let Some(entry) = self.entries.get_mut(&canonical_id) {
                if reading.id.starts_with("ble-gatt:") && reading.preserved_observed_at_ms.is_some()
                {
                    entry.cached_gatt = true;
                    // Cache hits are not measurements, including after PnP failover.
                    continue;
                }
                entry.cached_gatt = false;
                if reading.connection == ConnectionState::Sleeping {
                    entry.last_was_online = false;
                    entry.last_reading.connection = ConnectionState::Sleeping;
                    continue;
                }
                // SAPJoy 0xFF is a live charging observation, not a live
                // percentage. Reset the alert cycle even if that percentage
                // has already expired or was never reported.
                if is_live
                    && reading.id.starts_with("gamesir:")
                    && is_charging_regime(reading.charging)
                {
                    entry.latch = None;
                    entry.snoozed_until_ms = None;
                    entry.dismissed_at_severity = None;
                }
                let prev_charging = entry.last_charging;
                let prev_was_online = entry.last_was_online;
                let was_disconnected =
                    entry.last_reading.connection == ConnectionState::Disconnected;
                let was_absent_long = entry
                    .absent_since_ms
                    .take()
                    .is_some_and(|start| ts_ms.saturating_sub(start) >= ABSENCE_RESET_MS);

                // P1-09: Only clear latch/snooze/regime after true Disconnected absence, NEVER after Sleeping!
                if was_absent_long && was_disconnected {
                    entry.reset_regime(pct, false);
                    entry.latch = None;
                    entry.snoozed_until_ms = None;
                    entry.dismissed_at_severity = None;
                }

                // P2-05: Charging edge triggers require a trustworthy prior Online state.
                // `Unknown -> Charging` and waking from sleep do NOT fire fake plug-in bursts.
                if is_live && prev_was_online {
                    if prev_charging == ChargingState::Discharging
                        && reading.charging == ChargingState::Charging
                    {
                        just_plugged_ids.insert(canonical_id.clone());
                    }
                    if prev_charging == ChargingState::Charging
                        && reading.charging == ChargingState::Full
                    {
                        just_full_ids.insert(canonical_id.clone());
                    }
                }

                let prev_observed_ms = entry.observed_at_ms;
                if is_live {
                    let raw_dt = ts_ms.saturating_sub(prev_observed_ms);
                    let sleep_discontinuity = prev_was_online && raw_dt > MAX_SINGLE_ACTIVE_STEP_MS;
                    // A source/charging change invalidates the slope even if both states
                    // previously belonged to the same "plugged in" group.
                    let changed = prev_charging != reading.charging
                        || entry.last_reading.id != reading.id
                        || entry.last_reading.precision != reading.precision;
                    if !is_exact
                        || matches!(
                            reading.charging,
                            ChargingState::Error
                                | ChargingState::Full
                                | ChargingState::ExternalPower
                        )
                    {
                        entry.reset_regime(pct, false);
                    } else {
                        let delta = pct as i16 - entry.regime_last_pct as i16;
                        let reverse = if reading.charging == ChargingState::Charging {
                            delta < 0
                        } else {
                            delta > 0
                        };
                        // Reject discontinuities and never infer a transition across a gap.
                        if changed
                            || reverse
                            || delta.abs() > 5
                            || ((sleep_discontinuity || !prev_was_online) && delta != 0)
                            || ts_ms <= prev_observed_ms
                        {
                            entry.reset_regime(pct, is_exact);
                        } else if prev_was_online
                            && ts_ms > prev_observed_ms
                            && !sleep_discontinuity
                        {
                            // Accumulate ONLY continuous confirmed online active time (exclude suspend gaps).
                            entry.active_ms = entry.active_ms.saturating_add(raw_dt);
                        }
                    }

                    entry.last_charging = reading.charging;
                    if let Some(orig_ts) = reading.preserved_observed_at_ms {
                        entry.observed_at_ms = orig_ts.min(ts_ms);
                    } else if has_valid_pct {
                        entry.observed_at_ms = ts_ms;
                    }
                    entry.last_seen_ms = ts_ms;
                } else if reading.id.starts_with("airpods-ble:") {
                    if let Some(obs) = reading.preserved_observed_at_ms {
                        entry.observed_at_ms = obs.min(ts_ms);
                        entry.last_seen_ms = entry.observed_at_ms;
                    }
                } else {
                    // Explicit Sleeping / Unverified packet: pause active_ms WITHOUT wiping prior
                    // discharge observations (sleeping 5 min should NEVER erase a mouse's drain curve!).
                }

                entry.last_was_online = is_live;
                if reading.container_id.is_some() {
                    entry.container_id = reading.container_id.clone();
                }
                entry.last_reading = reading;

                if is_live && has_valid_pct {
                    if entry.last_reading.preserved_observed_at_ms.is_none() {
                        let should_append_hist = match entry.history.back() {
                            None => true,
                            Some(last) => {
                                ts_ms > last.ts_ms
                                    && (last.percent != pct
                                        || ts_ms - last.ts_ms >= MIN_SAMPLE_INTERVAL_MS)
                            }
                        };
                        if should_append_hist {
                            push_bounded(
                                &mut entry.history,
                                HistoryPoint {
                                    ts_ms,
                                    percent: pct,
                                },
                            );
                        }
                    }

                    if is_exact {
                        if entry.regime_points.is_empty() {
                            entry.reset_regime(pct, true);
                        } else if entry.regime_last_pct != pct {
                            let prev_pct = entry.regime_last_pct;
                            let same_active_ts = entry
                                .regime_points
                                .back()
                                .is_some_and(|last| entry.active_ms <= last.ts_ms);
                            if same_active_ts {
                                // Percent changed with 0ms active time: re-anchor cleanly instead of vertical dt=0 cliff.
                                entry.reset_regime(pct, true);
                            } else {
                                if entry.regime_points.len() >= REGIME_POINTS_CAPACITY {
                                    entry.regime_points.pop_front();
                                }
                                entry.regime_points.push_back(HistoryPoint {
                                    ts_ms: entry.active_ms,
                                    percent: pct,
                                });
                                entry.regime_last_pct = pct;
                                if !is_charging_regime(entry.last_reading.charging)
                                    && pct < prev_pct
                                    && entry.regime_points.len() >= 2
                                {
                                    fresh_discharge_drop_ids.insert(canonical_id.clone());
                                    // Cross-restart active anchor: capture combined active time across sessions!
                                    if entry.regime_points.len() == 2
                                        && entry.carried_anchor_pct == Some(prev_pct)
                                        && entry.carried_anchor_ms > 0
                                    {
                                        let combined_ms =
                                            entry.carried_anchor_ms.saturating_add(entry.active_ms);
                                        if combined_ms >= MIN_CROSS_RESTART_DROP_MS {
                                            let dp = (prev_pct - pct) as f32;
                                            let rate = dp * 3_600_000.0 / combined_ms as f32;
                                            if rate.is_finite() && (0.08..=25.0).contains(&rate) {
                                                cross_restart_drop_samples
                                                    .insert(canonical_id.clone(), rate);
                                            }
                                        }
                                        entry.carried_anchor_ms = 0;
                                        entry.carried_anchor_pct = None;
                                    }
                                } else if entry.last_reading.charging == ChargingState::Charging
                                    && pct > prev_pct
                                    && entry.regime_points.len() >= 3
                                {
                                    fresh_charge_step_ids.insert(canonical_id.clone());
                                }
                            }
                        }
                    } else {
                        entry.reset_regime(pct, false);
                    }
                }
            } else {
                let mut new_entry = DeviceEntry::new(canonical_id.clone(), reading, ts_ms);
                // Hydrate cross-restart discharging active anchor if fresh (<= 7d) & exact same percent!
                if new_entry.last_reading.precision == BatteryPrecision::Exact
                    && !new_entry.last_reading.telemetry_unavailable
                    && !is_charging_regime(new_entry.last_reading.charging)
                    && let Some(anchor) = self
                        .learned_profiles
                        .get(&canonical_id)
                        .and_then(|p| p.anchor)
                    && anchor.percent == pct
                    && anchor.active_ms_at_percent > 0
                    && ts_ms.saturating_sub(anchor.saved_at_ms) <= ANCHOR_MAX_AGE_MS
                {
                    new_entry.carried_anchor_ms = anchor.active_ms_at_percent;
                    new_entry.carried_anchor_pct = Some(pct);
                    new_entry.carried_prev_drop_rate =
                        anchor.prev_drop_rate_x100.map(|v| v as f32 / 100.0);
                }
                self.entries.insert(canonical_id, new_entry);
            }
        }

        // Fast HID/ACPI ticks skip Bluetooth probing: preserve live Bluetooth entries untouched
        // (never fabricating fake `observed_at_ms` bumps or synthetic OLS samples!).
        let mut preserved_bt_ids = HashSet::new();
        for (cid, entry) in &mut self.entries {
            use crate::model::TransportKind::{BluetoothClassic, BluetoothLe};
            let r = &entry.last_reading;
            if present_ids.contains(cid)
                || !matches!(r.transport, BluetoothLe | BluetoothClassic)
                || r.connection == ConnectionState::Disconnected
                || entry.absent_since_ms.is_some()
            {
                continue;
            }
            if let Some(scan) = coverage {
                // AirPods have their own TTL and are unrelated to AEP presence.
                if r.id.starts_with("airpods-ble:") {
                    continue;
                }
                if scan.complete {
                    if r.transport != BluetoothLe {
                        continue;
                    }
                    let mut keys = HashSet::from([cid.clone()]);
                    if let Some(other) = self.legacy_blocks.get(cid) {
                        keys.insert(other.clone());
                    }
                    add_reading_keys(&mut keys, r);
                    if keys.is_disjoint(&scan.connected) {
                        continue;
                    }
                }
                // Not measured this round. Preserve observation time/history,
                // but never present the old battery value as a live sample.
                entry.cached_gatt = true;
            }
            preserved_bt_ids.insert(cid.clone());
        }

        // Handle absent devices & enforce strict 2h sleep retention based on `observed_at_ms` (P2-04).
        self.entries.retain(|cid, entry| {
            let sleeping_age = ts_ms.saturating_sub(entry.observed_at_ms);

            if preserved_bt_ids.contains(cid) {
                return true;
            }

            if present_ids.contains(cid) {
                if entry.last_reading.connection != ConnectionState::Online
                    && sleeping_age >= SLEEP_RETENTION_MS
                {
                    // Explicit sleeping packet exceeded 2-hour cap since last live observation.
                    entry.latch = None;
                    entry.snoozed_until_ms = None;
                    entry.dismissed_at_severity = None;
                    return false;
                }
                return true;
            }

            let absent_start = *entry.absent_since_ms.get_or_insert(ts_ms);
            let absent_for = ts_ms.saturating_sub(absent_start);
            let dongle_still_here = entry.last_reading.retain_on_sleep
                && dongle_prefix_present(cid, &entry.last_reading.id, present_dongle_prefixes);

            if dongle_still_here && sleeping_age < SLEEP_RETENTION_MS {
                entry.last_reading.connection = ConnectionState::Sleeping;
                entry.last_was_online = false;
                // Pause active-time tracking cleanly without wiping accumulated drain transitions!
                return true;
            }

            if absent_for >= ABSENCE_PRUNE_MS
                || (dongle_still_here && sleeping_age >= SLEEP_RETENTION_MS)
            {
                return false;
            }
            entry.last_was_online = false;
            if absent_for >= ABSENCE_RESET_MS {
                entry.latch = None;
                entry.snoozed_until_ms = None;
                entry.dismissed_at_severity = None;
                entry.reset_regime(entry.last_reading.percent, false);
                entry.last_was_online = false;
                entry.last_reading.connection = ConnectionState::Disconnected;
            }
            true
        });

        let mut visible_ids = present_ids.clone();
        visible_ids.extend(preserved_bt_ids.iter().cloned());

        // Pre-resolve active audio peripheral unambiguously across the visible fleet (P2-11).
        let active_audio_ids = resolve_active_audio_ids(&self.entries, &visible_ids, active_audio);

        let mut out_devices = Vec::new();
        let mut active_alerts = Vec::new();
        let mut os_notify_alerts = Vec::new();

        for (cid, entry) in self.entries.iter_mut() {
            let is_present = visible_ids.contains(cid);
            let is_sleeping_retained =
                !is_present && entry.last_reading.connection == ConnectionState::Sleeping;

            if !is_present && !is_sleeping_retained {
                continue;
            }

            let reading = &entry.last_reading;
            let pct = reading.percent.min(100);
            let age_ms = ts_ms.saturating_sub(entry.observed_at_ms);
            let online = reading.connection == ConnectionState::Online;
            let stale_after_ms = if online {
                ONLINE_STALE_MS
            } else {
                SLEEP_STALE_MS
            };
            let freshness = if age_ms >= stale_after_ms {
                DataFreshness::Stale
            } else if online && !entry.cached_gatt && reading.preserved_observed_at_ms.is_none() {
                DataFreshness::Live
            } else {
                DataFreshness::Cached
            };

            let has_valid_pct = !reading.telemetry_unavailable;
            let measurable = freshness == DataFreshness::Live
                && has_valid_pct
                && reading.precision == BatteryPrecision::Exact;
            let raw_live_rate = if measurable {
                compute_long_horizon_drain_rate(&entry.regime_points, entry.active_ms, pct)
            } else {
                None
            };
            // Enforce strict sign consistency with charging state so discharging never emits "+XX%/h".
            let live_drain_rate = match reading.charging {
                ChargingState::Charging => raw_live_rate.filter(|&r| r < -0.25),
                ChargingState::Discharging | ChargingState::Unknown => {
                    raw_live_rate.filter(|&r| r > 0.08)
                }
                ChargingState::Full | ChargingState::ExternalPower | ChargingState::Error => None,
            };
            // Clear stale discharging anchor whenever device enters charging/full state so it never resurrects!
            if (is_charging_regime(reading.charging) || pct >= 100)
                && let Some(prof) = self.learned_profiles.get_mut(cid)
                && prof.anchor.is_some()
            {
                prof.anchor = None;
                self.learned_rates_version = self.learned_rates_version.saturating_add(1);
            }

            // Train learned discharge EMA ONLY on freshly observed discharge drops.
            if fresh_discharge_drop_ids.contains(cid) && !is_charging_regime(reading.charging) {
                if let Some(rate) = live_drain_rate
                    && rate > 0.08
                {
                    let clamped = rate.clamp(0.08, MAX_RATE_PER_HOUR);
                    let prof = self.learned_profiles.entry(cid.clone()).or_default();
                    let smoothed = match prof.discharge_rate {
                        Some(prev) => (prev * 0.65 + clamped * 0.35).clamp(0.08, MAX_RATE_PER_HOUR),
                        None => clamped,
                    };
                    if prof
                        .discharge_rate
                        .is_none_or(|prev| (prev - smoothed).abs() >= 0.05)
                    {
                        prof.discharge_rate = Some(smoothed);
                        self.learned_rates_version = self.learned_rates_version.saturating_add(1);
                    }
                } else if let Some(&single_rate) = cross_restart_drop_samples.get(cid) {
                    // Cross-restart 1% drop with Bayesian shrinkage against prior/carried drop!
                    let prof = self.learned_profiles.entry(cid.clone()).or_default();
                    let prior = prof.discharge_rate.or(entry.carried_prev_drop_rate);
                    if let Some(p) = prior {
                        prof.anchor = None;
                        if single_rate >= p * 0.4 && single_rate <= p * 2.5 {
                            let smoothed = (p * 0.68 + single_rate * 0.32).clamp(0.08, 25.0);
                            if prof
                                .discharge_rate
                                .is_none_or(|prev| (prev - smoothed).abs() >= 0.04)
                            {
                                prof.discharge_rate = Some(smoothed);
                                self.learned_rates_version =
                                    self.learned_rates_version.saturating_add(1);
                            }
                        }
                    } else {
                        entry.carried_prev_drop_rate = Some(single_rate);
                        prof.anchor = Some(PersistedActiveAnchor {
                            percent: pct,
                            active_ms_at_percent: 0,
                            saved_at_ms: ts_ms,
                            prev_drop_rate_x100: Some((single_rate * 100.0).round() as u32),
                        });
                        self.learned_rates_version = self.learned_rates_version.saturating_add(1);
                    }
                }
            }

            // P1-04: Fast charging rate learning strictly gated on fresh charging steps (never re-applied
            // on flat 1.5s polls!), and normalizes CV-zone (>80%) steps back to CC equivalent!
            if fresh_charge_step_ids.contains(cid)
                && reading.charging == ChargingState::Charging
                && measurable
            {
                let raw_chg_rate =
                    live_drain_rate
                        .filter(|&r| r < -0.25)
                        .map(|r| -r)
                        .or_else(|| {
                            if entry.regime_points.len() >= 3 {
                                let len = entry.regime_points.len();
                                let a = entry.regime_points[len - 2];
                                let b = entry.regime_points[len - 1];
                                let dt = b.ts_ms.saturating_sub(a.ts_ms);
                                if b.percent > a.percent && dt >= MIN_FAST_CHARGE_STEP_MS {
                                    let step_rate =
                                        (b.percent - a.percent) as f32 * 3_600_000.0 / dt as f32;
                                    if step_rate.is_finite()
                                        && (5.0..=MAX_RATE_PER_HOUR).contains(&step_rate)
                                    {
                                        return Some(step_rate);
                                    }
                                }
                            }
                            None
                        });
                if let Some(observed) = raw_chg_rate {
                    // Normalize >80% CV-tapered steps back to CC rate so `estimate_charge_minutes_cv_taper` never double-penalizes!
                    let cc_equiv = if pct > 80 { observed * 1.55 } else { observed };
                    let clamped = cc_equiv.clamp(2.0, MAX_RATE_PER_HOUR);
                    let prof = self.learned_profiles.entry(cid.clone()).or_default();
                    let smoothed = match prof.charge_rate {
                        Some(prev) => (prev * 0.60 + clamped * 0.40).clamp(2.0, MAX_RATE_PER_HOUR),
                        None => clamped,
                    };
                    if prof
                        .charge_rate
                        .is_none_or(|prev| (prev - smoothed).abs() >= 0.5)
                    {
                        prof.charge_rate = Some(smoothed);
                        self.learned_rates_version = self.learned_rates_version.saturating_add(1);
                    }
                }
            }

            // Strict live-measured rate (`drain_rate` & `eta_minutes` preserve 100% pure live invariants!)
            let learned_prof = self.learned_profiles.get(cid);
            let drain_rate =
                live_drain_rate.map(|rate| match learned_prof.and_then(|p| p.discharge_rate) {
                    Some(prior)
                        if rate > 0.0
                            && (prior - rate).abs() <= rate * 0.25
                            && entry.regime_points.len() < 6 =>
                    {
                        rate * 0.8 + prior * 0.2
                    }
                    _ => rate,
                });
            let native = reading.native_eta_minutes.filter(|&m| {
                measurable
                    && reading.charging == ChargingState::Discharging
                    && pct > 0
                    && m > 0
                    && m <= MAX_ETA_MINUTES
            });
            let eta_minutes =
                native.or_else(|| estimate_eta_minutes(pct, reading.charging, drain_rate));

            // 4-Tier Fast Honest Display Forecast: Native -> Live -> Learned (cross-restart) -> Model/Category Reference
            let (forecast_eta_minutes, forecast_source, forecast_rate_per_hour) =
                if let Some(n) = native {
                    (Some(n), ForecastSource::Native, drain_rate)
                } else if let Some(live_eta) = eta_minutes {
                    (Some(live_eta), ForecastSource::Live, drain_rate)
                } else if measurable {
                    resolve_fast_forecast(
                        pct,
                        reading.charging,
                        &reading.name,
                        &reading.vendor,
                        reading.kind,
                        learned_prof,
                    )
                } else {
                    (None, ForecastSource::None, None)
                };

            let blocked = !self.blocked_keys.is_empty()
                && entry_matches_blocked(
                    cid,
                    &entry.last_reading.id,
                    entry.container_id.as_deref(),
                    &self.blocked_keys,
                    &self.legacy_blocks,
                );
            if has_valid_pct
                && age_ms < ONLINE_STALE_MS
                && reading.charging != ChargingState::Error
                && self.alerts_ready
            {
                if blocked {
                    // P1-10: Keep alert state evolution (charging/recovery resets) active while blocked,
                    // only suppressing alert emission so unblocking after a full charge never keeps stale dismissals!
                    if is_charging_regime(reading.charging)
                        || (reading.connection == ConnectionState::Online
                            && pct
                                >= self
                                    .notice_threshold
                                    .saturating_add(HYSTERESIS_RECOVERY_DELTA))
                    {
                        entry.latch = None;
                        entry.snoozed_until_ms = None;
                        entry.dismissed_at_severity = None;
                    }
                } else if let Some((alert, trigger_os)) = evaluate_three_tier_alert(
                    entry,
                    pct,
                    ts_ms,
                    self.notice_threshold,
                    self.urgent_threshold,
                    self.critical_threshold,
                ) {
                    if trigger_os {
                        os_notify_alerts.push(alert.clone());
                    }
                    active_alerts.push(alert);
                }
            }

            out_devices.push(DeviceBattery {
                id: entry.canonical_id.clone(),
                name: entry.last_reading.name.clone(),
                vendor: entry.last_reading.vendor.clone(),
                kind: entry.last_reading.kind,
                transport: entry.last_reading.transport,
                protocol_label: entry.last_reading.protocol_label.clone(),
                percent: pct,
                precision: entry.last_reading.precision,
                charging: entry.last_reading.charging,
                connection: entry.last_reading.connection,
                freshness,
                voltage_mv: entry.last_reading.voltage_mv,
                online,
                observed_at_ms: entry.observed_at_ms,
                last_seen_ms: entry.last_seen_ms,
                drain_rate_per_hour: drain_rate,
                eta_minutes,
                forecast_eta_minutes,
                forecast_source,
                forecast_rate_per_hour,
                regime_active_ms: entry.active_ms,
                telemetry_unavailable: entry.last_reading.telemetry_unavailable,
                history: entry.history.iter().copied().collect(),
                sub_batteries: entry.last_reading.sub_batteries.clone(),
                is_active_audio_output: active_audio_ids.contains(cid),
                just_plugged_in: just_plugged_ids.contains(cid),
                just_reached_full: just_full_ids.contains(cid),
                source_note: entry.last_reading.source_note.clone(),
            });
        }

        out_devices.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| kind_sort_rank(a.kind).cmp(&kind_sort_rank(b.kind)))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
        });

        active_alerts.sort_by(|a, b| {
            b.severity
                .cmp(&a.severity)
                .then_with(|| a.percent.cmp(&b.percent))
                .then_with(|| a.device_id.cmp(&b.device_id))
        });

        IngestResult {
            devices: out_devices,
            alerts: active_alerts,
            os_notify_alerts,
        }
    }
}

/// Only one-to-one pairs are safe to carry across scans. A duplicated address
/// or an address shared by two containers must never merge their alert state.
#[derive(Default)]
struct BlePairs {
    by_addr: HashMap<String, Option<String>>,
    by_cid: HashMap<String, Option<String>>,
}

impl BlePairs {
    fn add(&mut self, addr: String, cid: String) {
        for (map, key, value) in [
            (&mut self.by_addr, &addr, &cid),
            (&mut self.by_cid, &cid, &addr),
        ] {
            let slot = map
                .entry(key.clone())
                .or_insert_with(|| Some(value.clone()));
            if slot.as_ref() != Some(value) {
                *slot = None;
            }
        }
    }

    fn from_readings(readings: &[RawBatteryReading]) -> Self {
        let mut pairs = Self::default();
        for r in readings {
            if r.connection == ConnectionState::Online
                && r.preserved_observed_at_ms.is_none()
                && r.percent <= 100
                && r.charging != ChargingState::Error
                && let Some(cid) = r.container_id.as_deref().filter(|c| !c.is_empty())
                && let Some(mac) = r.id.strip_prefix("ble-gatt:")
                && mac.len() == 12
                && mac.bytes().all(|b| b.is_ascii_hexdigit())
                && mac != "000000000000"
                && !mac.eq_ignore_ascii_case("ffffffffffff")
            {
                pairs.add(format!("bt-addr:{mac}"), format!("cid:{cid}"));
            }
        }
        pairs
    }

    fn unique(self) -> impl Iterator<Item = (String, String)> {
        self.by_addr.into_iter().filter_map(move |(addr, cid)| {
            let cid = cid?;
            (self.by_cid.get(&cid)?.as_ref()? == &addr).then_some((addr, cid))
        })
    }
}

/// Return (canonical ID, winning reading) for every physical device.
pub fn arbitrate_readings(readings: Vec<RawBatteryReading>) -> Vec<(String, RawBatteryReading)> {
    let links = BlePairs::from_readings(&readings).unique().collect();
    arbitrate_with_links(readings, &links)
}

fn arbitrate_with_links(
    readings: Vec<RawBatteryReading>,
    links: &HashMap<String, String>,
) -> Vec<(String, RawBatteryReading)> {
    let mut winners: BTreeMap<String, RawBatteryReading> = BTreeMap::new();
    let mut best_cids: HashMap<String, String> = HashMap::new();
    for r in readings {
        if r.percent > 100 || r.charging == ChargingState::Error {
            continue;
        }
        let canonical = r.merge_key.clone().unwrap_or_else(|| r.id.clone());
        let canonical = links.get(&canonical).cloned().unwrap_or(canonical);
        if let Some(ref cid) = r.container_id {
            best_cids
                .entry(canonical.clone())
                .and_modify(|cur| {
                    if *cid < *cur {
                        cur.clone_from(cid);
                    }
                })
                .or_insert_with(|| cid.clone());
        }
        match winners.get_mut(&canonical) {
            None => {
                winners.insert(canonical, r);
            }
            Some(prev) => {
                if reading_total_key(&r) > reading_total_key(prev) {
                    *prev = r;
                }
            }
        }
    }
    winners
        .into_iter()
        .map(|(k, mut v)| {
            if v.container_id.is_none()
                && let Some(cid) = best_cids.remove(&k)
            {
                v.container_id = Some(cid);
            }
            (k, v)
        })
        .collect()
}

fn airpods_model_family(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("airpods max") {
        Some("airpods max")
    } else if lower.contains("airpods pro") {
        Some("airpods pro")
    } else if lower.contains("airpods") {
        Some("airpods")
    } else if lower.contains("powerbeats") {
        Some("powerbeats")
    } else if lower.contains("beats solo") {
        Some("beats solo")
    } else if lower.contains("beats studio") {
        Some("beats studio")
    } else if lower.contains("beats") {
        Some("beats")
    } else {
        None
    }
}

type ReadingTotalKey<'a> = (
    (u8, bool, bool, BatteryPrecision, u8),
    u8,
    &'a str,
    &'a str,
    &'a str,
);

fn reading_total_key(r: &RawBatteryReading) -> ReadingTotalKey<'_> {
    (
        reading_rank(r),
        r.percent,
        r.id.as_str(),
        r.protocol_label.as_str(),
        r.name.as_str(),
    )
}

fn reading_rank(r: &RawBatteryReading) -> (u8, bool, bool, BatteryPrecision, u8) {
    let conn = match r.connection {
        ConnectionState::Online => 3,
        ConnectionState::Sleeping => 2,
        ConnectionState::Unverified => 1,
        ConnectionState::Disconnected => 0,
    };
    (
        conn,
        !r.telemetry_unavailable,
        r.preserved_observed_at_ms.is_none(),
        r.precision,
        r.source_priority,
    )
}

fn dongle_prefix_present(canonical_id: &str, source_id: &str, prefixes: &HashSet<String>) -> bool {
    prefixes
        .iter()
        .any(|p| canonical_id.starts_with(p) || source_id.starts_with(p))
}

/// P2-11: ContainerId-first active audio matching; exact normalized endpoint name second;
/// substring fallback ONLY when uniquely matching a single audio peripheral.
fn resolve_active_audio_ids(
    entries: &HashMap<String, DeviceEntry>,
    present_ids: &HashSet<String>,
    active_audio: Option<&ActiveAudioEndpoint>,
) -> HashSet<String> {
    let mut matched = HashSet::new();
    let Some(ep) = active_audio else {
        return matched;
    };

    let audio_candidates: Vec<(&String, &DeviceEntry)> = entries
        .iter()
        .filter(|(cid, e)| {
            let visible = present_ids.contains(*cid)
                || e.last_reading.connection == ConnectionState::Sleeping;
            visible
                && matches!(
                    e.last_reading.kind,
                    DeviceKind::Headphones | DeviceKind::Earbuds | DeviceKind::Speaker
                )
        })
        .collect();

    if audio_candidates.is_empty() {
        return matched;
    }

    // Tier 1: Exact Windows PnP / Core Audio ContainerId GUID match.
    if let Some(ep_cid) = ep.container_id.as_deref().map(normalize_guid)
        && !ep_cid.is_empty()
    {
        for (cid, entry) in &audio_candidates {
            if entry
                .container_id
                .as_deref()
                .map(normalize_guid)
                .is_some_and(|d| d == ep_cid)
            {
                matched.insert((*cid).clone());
            }
        }
        if !matched.is_empty() {
            return matched;
        }
    }

    // Tier 2: Exact normalized device name match against parenthesized Core Audio endpoint label.
    let Some(ep_name) = ep.name.as_deref() else {
        return matched;
    };
    let norm_ep = normalize_audio_endpoint_name(ep_name);
    if norm_ep.len() < 3 {
        return matched;
    }

    for (cid, entry) in &audio_candidates {
        let norm_dev = normalize_audio_endpoint_name(&entry.last_reading.name);
        if !norm_dev.is_empty() && norm_dev == norm_ep {
            matched.insert((*cid).clone());
        }
    }
    if !matched.is_empty() {
        return matched;
    }

    // Tier 3: Substring fallback ONLY if uniquely matching a single audio peripheral.
    let sub_hits: Vec<String> = audio_candidates
        .iter()
        .filter(|(_, entry)| {
            let norm_dev = normalize_audio_endpoint_name(&entry.last_reading.name);
            norm_dev.len() >= 3 && (norm_ep.contains(&norm_dev) || norm_dev.contains(&norm_ep))
        })
        .map(|(cid, _)| (*cid).clone())
        .collect();

    if sub_hits.len() == 1 {
        matched.insert(sub_hits[0].clone());
    }
    matched
}

fn normalize_guid(g: &str) -> String {
    g.trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .to_ascii_lowercase()
}

fn normalize_audio_endpoint_name(raw: &str) -> String {
    let trimmed = raw.trim();
    // Extract inner device name from Windows Core Audio format like "耳机 (WH-1000XM5 Stereo)" or "Headphones (AirPods Pro)".
    let inner = if let (Some(open), Some(close)) = (trimmed.find('('), trimmed.rfind(')'))
        && close > open + 1
    {
        &trimmed[open + 1..close]
    } else {
        trimmed
    };
    let mut s = inner.trim().to_ascii_lowercase();
    for suffix in [
        " hands-free ag audio",
        " hands-free audio",
        " hands-free",
        " stereo",
        " avrcp transport",
        " headset",
        " headphones",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
        }
    }
    s
}

fn evaluate_three_tier_alert(
    entry: &mut DeviceEntry,
    percent: u8,
    ts_ms: u64,
    notice_th: u8,
    urgent_th: u8,
    critical_th: u8,
) -> Option<(LowBatteryAlert, bool)> {
    let r = &entry.last_reading;
    let charging = r.charging;
    let online = r.connection == ConnectionState::Online;

    // Confirmed charging / full / external power always clears alerts, snoozes & dismissals.
    if is_charging_regime(charging) {
        entry.latch = None;
        entry.snoozed_until_ms = None;
        entry.dismissed_at_severity = None;
        return None;
    }

    // P1-09: Sleeping / Unverified pauses alert emission while PRESERVING latch, snooze & dismissal!
    if !online {
        return None;
    }

    if percent >= notice_th.saturating_add(HYSTERESIS_RECOVERY_DELTA) {
        entry.latch = None;
        entry.snoozed_until_ms = None;
        entry.dismissed_at_severity = None;
        return None;
    }

    let raw_tier = if percent <= critical_th {
        Some(AlertSeverity::Critical)
    } else if percent <= urgent_th {
        Some(AlertSeverity::Urgent)
    } else if percent <= notice_th {
        Some(AlertSeverity::Notice)
    } else {
        None
    };

    let mut is_fresh = false;
    let mut trigger_os = false;

    match entry.latch {
        None => {
            let severity = raw_tier?;
            entry.latch = Some(AlertLatch {
                severity,
                triggered_at_ms: ts_ms,
                emitted_fresh: true,
            });
            is_fresh = severity >= AlertSeverity::Urgent;
            trigger_os = severity == AlertSeverity::Critical;
        }
        Some(mut prev) => {
            // Escalation: break BOTH snooze & dismissal and fire fresh trigger once.
            if let Some(target) = raw_tier
                && target > prev.severity
            {
                prev.severity = target;
                prev.triggered_at_ms = ts_ms;
                prev.emitted_fresh = true;
                entry.latch = Some(prev);
                entry.snoozed_until_ms = None;
                entry.dismissed_at_severity = None;
                is_fresh = target >= AlertSeverity::Urgent;
                trigger_os = target == AlertSeverity::Critical;
            } else {
                // P2-05: Per-tier recovery hysteresis (e.g., Critical 5% -> 15% downgrades to Notice).
                let downgraded = match prev.severity {
                    AlertSeverity::Critical
                        if percent >= critical_th.saturating_add(HYSTERESIS_RECOVERY_DELTA) =>
                    {
                        if percent >= urgent_th.saturating_add(HYSTERESIS_RECOVERY_DELTA) {
                            AlertSeverity::Notice
                        } else {
                            AlertSeverity::Urgent
                        }
                    }
                    AlertSeverity::Urgent
                        if percent >= urgent_th.saturating_add(HYSTERESIS_RECOVERY_DELTA) =>
                    {
                        AlertSeverity::Notice
                    }
                    other => other,
                };
                if downgraded != prev.severity {
                    prev.severity = downgraded;
                    entry.latch = Some(prev);
                }
            }
        }
    }

    let latch = entry.latch?;

    // Check permanent dismissal for current tier (broken only by escalation or recovery).
    if let Some(dis_sev) = entry.dismissed_at_severity
        && latch.severity <= dis_sev
    {
        return None;
    }

    // P1-09: Distinguish active snooze from expired snooze -> expiry consumes timer & re-fires fresh Urgent/Critical reminder once (and Critical OS notification)!
    if let Some(until) = entry.snoozed_until_ms {
        if ts_ms < until {
            return None;
        }
        entry.snoozed_until_ms = None;
        if latch.severity >= AlertSeverity::Urgent {
            if let Some(ref mut l) = entry.latch {
                l.triggered_at_ms = ts_ms;
            }
            is_fresh = true;
            if latch.severity == AlertSeverity::Critical {
                trigger_os = true;
            }
        }
    }

    let updated_latch = entry.latch?;
    Some((
        LowBatteryAlert {
            device_id: entry.canonical_id.clone(),
            device_name: r.name.clone(),
            kind: r.kind,
            percent,
            severity: updated_latch.severity,
            triggered_at_ms: updated_latch.triggered_at_ms,
            snoozed_until_ms: entry.snoozed_until_ms,
            is_fresh_trigger: is_fresh,
        },
        trigger_os,
    ))
}

fn is_charging_regime(state: ChargingState) -> bool {
    matches!(
        state,
        ChargingState::Charging | ChargingState::Full | ChargingState::ExternalPower
    )
}

fn push_bounded(buf: &mut VecDeque<HistoryPoint>, pt: HistoryPoint) {
    if buf.len() >= HISTORY_CAPACITY {
        buf.pop_front();
    }
    buf.push_back(pt);
}

fn kind_sort_rank(kind: DeviceKind) -> u8 {
    match kind {
        DeviceKind::Mouse => 0,
        DeviceKind::Keyboard => 1,
        DeviceKind::Headphones => 2,
        DeviceKind::Earbuds => 3,
        DeviceKind::Gamepad => 4,
        DeviceKind::Speaker => 5,
        DeviceKind::Stylus => 6,
        DeviceKind::Phone => 7,
        DeviceKind::Other => 8,
        DeviceKind::Laptop => 9,
    }
}

/// Long-horizon active-time drain/charge rate estimator (`%/h`).
/// Evaluates complete observed `(active_ms, percent)` transitions with a plateau timeout so
/// low-power wireless peripherals (dropping 1% every 30-60 min across multiple sleep cycles)
/// retain accurate drain rates instead of losing history after 9 minutes!
pub fn compute_long_horizon_drain_rate(
    regime_points: &VecDeque<HistoryPoint>,
    current_active_ms: u64,
    current_pct: u8,
) -> Option<f32> {
    // The first interval is left-censored (the meter was already at this
    // integer when we started); the current plateau is right-censored.
    // Only use complete transitions, never a fabricated polling endpoint.
    let last = regime_points.back()?;
    if last.percent != current_pct || regime_points.len() < 4 {
        return None;
    }
    let rising = current_pct > regime_points.front()?.percent;
    let limit = if rising && current_pct >= 80 { 3 } else { 5 };
    let mut rates = Vec::with_capacity(limit);
    for i in (2..regime_points.len()).rev().take(limit) {
        let a = regime_points[i - 1];
        let b = regime_points[i];
        let dt = b.ts_ms.checked_sub(a.ts_ms)?;
        let dp = a.percent as f32 - b.percent as f32;
        let rate = dp * 3_600_000.0 / dt as f32;
        if !rate.is_finite()
            || rate.abs() > MAX_RATE_PER_HOUR
            || rate.abs() < 0.08
            || (rate < 0.0) != rising
        {
            break;
        }
        rates.push(rate);
    }
    if rates.len() < 2
        || last.ts_ms - regime_points[regime_points.len() - 1 - rates.len()].ts_ms
            < MIN_REGRESSION_SPAN_MS
    {
        return None;
    }
    let newest = rates[0];
    let previous = rates[1];
    rates.sort_by(f32::total_cmp);
    let mid = rates.len() / 2;
    let median = (rates[mid] + rates[(rates.len() - 1) / 2]) * 0.5;
    let consistent = |x: f32, y: f32| (x - y).abs() <= 0.4 * y.abs();
    // Follow two mutually consistent transitions after a change of load/taper.
    let rate = if consistent(newest, previous) && !consistent(newest, median) {
        (newest + previous) * 0.5
    } else if rates.iter().filter(|&&r| consistent(r, median)).count() >= 2
        && consistent(newest, median)
    {
        median
    } else {
        return None;
    };
    let step = last
        .percent
        .abs_diff(regime_points[regime_points.len() - 2].percent) as f32;
    let overdue =
        current_active_ms.saturating_sub(last.ts_ms) as f32 > 2.5 * step * 3_600_000.0 / rate.abs();
    (!overdue).then_some(rate)
}

#[cfg(test)]
pub fn compute_drain_rate_per_hour(samples: &VecDeque<HistoryPoint>) -> Option<f32> {
    if samples.len() < 2 {
        return None;
    }
    let first = samples.front()?;
    let last = samples.back()?;
    let span_ms = last.ts_ms.saturating_sub(first.ts_ms);
    if span_ms < MIN_REGRESSION_SPAN_MS {
        return None;
    }
    let t0 = first.ts_ms as f64;
    let n = samples.len() as f64;
    let (mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0);
    for pt in samples {
        let x = (pt.ts_ms as f64 - t0) / 3_600_000.0;
        let y = pt.percent as f64;
        sx += x;
        sy += y;
        sxx += x * x;
        sxy += x * y;
    }
    let denom = n * sxx - sx * sx;
    if denom.abs() < 1e-12 {
        return None;
    }
    let drain = -((n * sxy - sx * sy) / denom);
    if !drain.is_finite() || drain.abs() < 0.08 {
        return None;
    }
    Some(drain.clamp(-MAX_RATE_PER_HOUR as f64, MAX_RATE_PER_HOUR as f64) as f32)
}

fn normalize_physical_key(raw: &str) -> Option<String> {
    let key = crate::prefs::canonical_physical_key(raw);
    (!key.is_empty()).then_some(key)
}

fn extract_bt_addr_token(id: &str) -> Option<String> {
    let lower = id.to_ascii_lowercase();
    for prefix in ["bt-addr:", "ble-gatt:", "airpods-ble:", "gamesir-mac:"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let hex: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            if hex.len() == 12 {
                return Some(hex);
            }
        }
    }
    None
}

fn entry_matches_blocked(
    canonical_id: &str,
    source_id: &str,
    container_id: Option<&str>,
    blocked: &HashSet<String>,
    legacy: &HashMap<String, String>,
) -> bool {
    if [canonical_id, source_id].iter().any(|id| {
        legacy
            .get(*id)
            .and_then(|k| normalize_physical_key(k))
            .is_some_and(|k| blocked.contains(&k))
    }) {
        return true;
    }
    if let Some(k) = normalize_physical_key(canonical_id)
        && blocked.contains(&k)
    {
        return true;
    }
    if let Some(k) = normalize_physical_key(source_id)
        && blocked.contains(&k)
    {
        return true;
    }
    if let Some(cid) = container_id {
        let key = format!("cid:{}", cid.trim().to_ascii_lowercase());
        if blocked.contains(&key) {
            return true;
        }
    }
    if let Some(mac) =
        extract_bt_addr_token(canonical_id).or_else(|| extract_bt_addr_token(source_id))
        && blocked.contains(&format!("bt-addr:{mac}"))
    {
        return true;
    }
    false
}

/// Conservative real-world `(discharge_rate_%/h, charge_rate_%/h)` reference prior by model/category.
/// Always labeled honestly as `ForecastSource::Reference` (`参考续航约 …` / `参考充满约 …`)
/// until replaced by this device's own measured/learned history.
pub fn reference_rates_for_device(name: &str, vendor: &str, kind: DeviceKind) -> (f32, f32) {
    let lower_name = name.to_ascii_lowercase();
    let lower_vendor = vendor.to_ascii_lowercase();

    if kind == DeviceKind::Mouse
        && (lower_vendor.contains("logitech")
            || lower_name.contains("lightspeed")
            || lower_name.contains("superlight")
            || lower_name.contains("mx master")
            || lower_name.contains("g304")
            || lower_name.contains("g502"))
    {
        return (1.25, 62.0);
    }
    if kind == DeviceKind::Keyboard
        && (lower_name.contains("vgn")
            || lower_name.contains("neon")
            || lower_name.contains("keychron")
            || lower_name.contains("nuphy")
            || lower_name.contains("mx mechanical")
            || lower_name.contains("rog"))
    {
        return (1.05, 36.0);
    }
    if kind == DeviceKind::Earbuds
        && (lower_name.contains("airpods") || lower_name.contains("buds"))
    {
        return (16.0, 120.0);
    }

    match kind {
        DeviceKind::Mouse => (1.55, 55.0),
        DeviceKind::Keyboard => (1.15, 35.0),
        DeviceKind::Headphones => (2.60, 50.0),
        DeviceKind::Earbuds => (16.5, 115.0),
        DeviceKind::Gamepad => (4.50, 45.0),
        DeviceKind::Speaker => (8.50, 40.0),
        DeviceKind::Stylus => (9.00, 140.0),
        DeviceKind::Phone => (8.00, 75.0),
        DeviceKind::Laptop => (14.0, 65.0),
        DeviceKind::Other => (2.50, 45.0),
    }
}

/// Li-Ion charging time estimator incorporating 80%->100% Constant-Voltage (CV) taper (~1.55x slower).
pub fn estimate_charge_minutes_cv_taper(percent: u8, cc_rate_per_hour: f32) -> Option<u32> {
    if percent >= 100 || !cc_rate_per_hour.is_finite() || cc_rate_per_hour < 0.25 {
        return None;
    }
    let cc_pct = 80u8.saturating_sub(percent) as f32;
    let cv_pct = (100u8 - percent.max(80)) as f32;
    let hours = cc_pct / cc_rate_per_hour + (cv_pct * 1.55) / cc_rate_per_hour;
    let mins = (hours * 60.0).round();
    if mins.is_finite() && mins >= 1.0 && mins <= MAX_ETA_MINUTES as f32 {
        Some((mins as u32).min(MAX_ETA_MINUTES))
    } else {
        None
    }
}

fn resolve_fast_forecast(
    percent: u8,
    charging: ChargingState,
    name: &str,
    vendor: &str,
    kind: DeviceKind,
    learned: Option<&LearnedProfile>,
) -> (Option<u32>, ForecastSource, Option<f32>) {
    match charging {
        ChargingState::Charging if percent < 100 => {
            if let Some(rate) = learned.and_then(|p| p.charge_rate)
                && let Some(mins) = estimate_charge_minutes_cv_taper(percent, rate)
            {
                return (Some(mins), ForecastSource::Learned, Some(-rate));
            }
            let (_, ref_chg) = reference_rates_for_device(name, vendor, kind);
            if let Some(mins) = estimate_charge_minutes_cv_taper(percent, ref_chg) {
                return (Some(mins), ForecastSource::Reference, None);
            }
            (None, ForecastSource::None, None)
        }
        ChargingState::Discharging | ChargingState::Unknown if percent > 0 && percent < 100 => {
            if let Some(rate) = learned.and_then(|p| p.discharge_rate)
                && let Some(mins) = estimate_eta_minutes(percent, charging, Some(rate))
            {
                return (Some(mins), ForecastSource::Learned, Some(rate));
            }
            let (ref_dis, _) = reference_rates_for_device(name, vendor, kind);
            if let Some(mins) = estimate_eta_minutes(percent, charging, Some(ref_dis)) {
                return (Some(mins), ForecastSource::Reference, None);
            }
            (None, ForecastSource::None, None)
        }
        _ => (None, ForecastSource::None, None),
    }
}

pub fn estimate_eta_minutes(
    percent: u8,
    charging: ChargingState,
    drain_rate_per_hour: Option<f32>,
) -> Option<u32> {
    let rate = drain_rate_per_hour?;
    match charging {
        ChargingState::Charging => {
            if rate < -0.25 && percent < 100 {
                let mins = ((100 - percent) as f32 / (-rate) * 60.0).round();
                if mins.is_finite() && mins >= 1.0 && mins <= MAX_ETA_MINUTES as f32 {
                    return Some((mins as u32).min(MAX_ETA_MINUTES));
                }
            }
            None
        }
        ChargingState::Discharging | ChargingState::Unknown => {
            if rate > 0.08 && percent > 0 {
                let mins = (percent as f32 / rate * 60.0).round();
                if mins.is_finite() && mins >= 1.0 && mins <= MAX_ETA_MINUTES as f32 {
                    return Some((mins as u32).min(MAX_ETA_MINUTES));
                }
            }
            None
        }
        ChargingState::Full | ChargingState::ExternalPower | ChargingState::Error => None,
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::model::TransportKind;
    use proptest::prelude::*;

    #[test]
    fn audit_edge_ble_identity_promotion() {
        let mut reg = DeviceRegistry::new(20);
        let mut r = mk_raw(
            "ble-gatt:020000000001",
            4,
            ChargingState::Unknown,
            BatteryPrecision::Exact,
        );
        r.transport = TransportKind::BluetoothLe;
        r.retain_on_sleep = false;
        r.merge_key = Some("bt-addr:020000000001".into());
        let mut cov = BleCoverage {
            complete: true,
            connected: HashSet::from(["bt-addr:020000000001".into()]),
            ..Default::default()
        };
        let first =
            reg.ingest_with_coverage(vec![r.clone()], &HashSet::new(), None, 1_000, Some(&cov));
        assert_eq!(first.devices.len(), 1);
        assert_eq!(first.alerts.len(), 1);
        let cid = "11111111-2222-3333-4444-555555555555";
        r.container_id = Some(cid.into());
        r.merge_key = Some(format!("cid:{cid}"));
        cov.connected.insert(format!("cid:{cid}"));
        let second = reg.ingest_with_coverage(vec![r], &HashSet::new(), None, 21_000, Some(&cov));
        assert_eq!((second.devices.len(), second.alerts.len()), (1, 1));
        assert_eq!(second.devices[0].id, first.devices[0].id);
        assert!(second.os_notify_alerts.is_empty());
        assert!(!second.alerts[0].is_fresh_trigger);

        // A PnP-only round can report just the container and must retain the MAC slot.
        let mut pnp = mk_raw(
            "bt:test",
            4,
            ChargingState::Unknown,
            BatteryPrecision::Exact,
        );
        pnp.container_id = Some(cid.into());
        pnp.merge_key = Some(format!("cid:{cid}"));
        pnp.transport = TransportKind::BluetoothLe;
        reg.snooze_device(&first.devices[0].id, 90_000);
        let third = reg.ingest_with_coverage(vec![pnp], &HashSet::new(), None, 41_000, Some(&cov));
        assert_eq!(third.devices.len(), 1);
        assert_eq!(third.devices[0].id, first.devices[0].id);
        assert!(third.alerts.is_empty());
        assert!(
            reg.covered_bluetooth_keys()
                .contains("bt-addr:020000000001")
        );
    }

    fn endpoint_coverage(complete: bool, pairs: &[(&str, &str)]) -> BleCoverage {
        use crate::providers::bluetooth::{BluetoothProbeOutput, ConnectedBleEndpoint};
        BleCoverage::from_probe(&BluetoothProbeOutput {
            aep_complete: complete,
            readings: vec![],
            unrecognized: vec![],
            exact_ble_keys: HashSet::new(),
            connected_audio_names: vec![],
            ble_endpoints: pairs
                .iter()
                .enumerate()
                .map(|(i, (mac, cid))| ConnectedBleEndpoint {
                    dev_id: format!("endpoint-{i}"),
                    name: "Mouse".into(),
                    cod: None,
                    container_id: Some((*cid).into()),
                    bt_addr: Some((*mac).into()),
                    resolved_kind: DeviceKind::Mouse,
                })
                .collect(),
        })
    }

    #[test]
    fn mac_only_gatt_to_cid_only_pnp_uses_paired_endpoint_without_realerting() {
        let mut reg = DeviceRegistry::new(20);
        let mut r = mk_raw(
            "ble-gatt:02000000001a",
            4,
            ChargingState::Unknown,
            BatteryPrecision::Exact,
        );
        r.transport = TransportKind::BluetoothLe;
        r.merge_key = Some("bt-addr:02000000001a".into());
        let first = reg.ingest(vec![r.clone()], &HashSet::new(), None, 1_000);
        assert_eq!(first.os_notify_alerts.len(), 1);
        let cov = endpoint_coverage(true, &[("02000000001A", "CID-A")]);
        r.id = "bt:cid-a".into();
        r.merge_key = Some("cid:cid-a".into());
        r.container_id = Some("cid-a".into());
        r.protocol_label = "BLE PnP".into();
        r.percent = 3;
        let second = reg.ingest_with_coverage(vec![r], &HashSet::new(), None, 21_000, Some(&cov));
        assert_eq!(second.devices.len(), 1);
        assert_eq!(second.devices[0].id, first.devices[0].id);
        assert_eq!(second.devices[0].percent, 3);
        assert_eq!(second.alerts.len(), 1);
        assert!(second.os_notify_alerts.is_empty());
        assert!(!second.alerts[0].is_fresh_trigger);
        assert_eq!(reg.legacy_blocks[&second.devices[0].id], "cid:cid-a");
    }

    #[test]
    fn truncated_or_ambiguous_endpoint_pairs_do_not_join_devices() {
        let pair = ("02000000001a", "a");
        for scan in [
            endpoint_coverage(false, &[pair]),
            endpoint_coverage(true, &[pair, ("02000000001a", "b")]),
            endpoint_coverage(true, &[pair, ("02000000001b", "a")]),
            endpoint_coverage(true, &[("000000000000", "a")]),
        ] {
            let mut reg = DeviceRegistry::new(20);
            assert!(reg.resolve_ble_links(&[], &scan).is_empty());
            assert!(reg.legacy_blocks.is_empty());
        }
    }

    #[test]
    fn ble_cid_to_address_fallback_keeps_identity_and_block() {
        let mut reg = DeviceRegistry::new(20);
        let mut r = mk_raw(
            "ble-gatt:020000000011",
            4,
            ChargingState::Unknown,
            BatteryPrecision::Exact,
        );
        r.transport = TransportKind::BluetoothLe;
        r.container_id = Some("primary".into());
        r.merge_key = Some("cid:primary".into());
        let cov = BleCoverage {
            complete: true,
            connected: HashSet::from(["bt-addr:020000000011".into()]),
            ..Default::default()
        };
        let first =
            reg.ingest_with_coverage(vec![r.clone()], &HashSet::new(), None, 1000, Some(&cov));
        assert_eq!(first.devices[0].id, "cid:primary");
        reg.set_blocked_keys(vec!["bt-addr:020000000011".into()]);
        r.container_id = None;
        r.merge_key = Some("bt-addr:020000000011".into());
        let second = reg.ingest_with_coverage(vec![r], &HashSet::new(), None, 21000, Some(&cov));
        assert_eq!(second.devices.len(), 1);
        assert_eq!(second.devices[0].id, "cid:primary");
        assert!(second.alerts.is_empty());
    }

    #[test]
    fn ble_links_require_fresh_one_to_one_evidence() {
        let make = |mac: &str, cid: &str| {
            let mut r = mk_raw(
                &format!("ble-gatt:{mac}"),
                4,
                ChargingState::Unknown,
                BatteryPrecision::Exact,
            );
            r.container_id = Some(cid.into());
            r.merge_key = Some(format!("cid:{cid}"));
            r
        };
        let live = make("020000000011", "a");
        let mut cached = live.clone();
        cached.preserved_observed_at_ms = Some(123);
        assert!(BlePairs::from_readings(&[cached]).unique().next().is_none());
        for conflict in [make("020000000012", "a"), make("020000000011", "b")] {
            assert!(
                BlePairs::from_readings(&[live.clone(), conflict])
                    .unique()
                    .next()
                    .is_none()
            );
        }
    }

    #[test]
    fn audit_edge_airpods_conflicting_generation() {
        let mut reg = DeviceRegistry::new(20);
        let mut r = mk_raw(
            "airpods-ble:420000000002",
            0,
            ChargingState::Discharging,
            BatteryPrecision::Tiered,
        );
        r.merge_key = Some(r.id.clone());
        r.connection = ConnectionState::Unverified;
        r.name = "AirPods Pro 3".into();
        r.kind = DeviceKind::Earbuds;
        r.transport = TransportKind::BluetoothLe;
        r.retain_on_sleep = false;
        for (complete, names) in [
            (true, vec!["airpods pro 2"]),
            (true, vec!["airpods pro 3", "airpods pro 3"]),
            (true, vec!["airpods pro 2", "airpods pro 3"]),
            (false, vec!["airpods pro 3"]),
        ] {
            let cov = BleCoverage {
                complete,
                connected: HashSet::from(["bt-addr:020000000003".into()]),
                connected_audio_names: names.into_iter().map(str::to_owned).collect(),
                ..Default::default()
            };
            let out =
                reg.ingest_with_coverage(vec![r.clone()], &HashSet::new(), None, 1_000, Some(&cov));
            assert_eq!(out.devices[0].connection, ConnectionState::Unverified);
            assert!(out.alerts.is_empty() && out.os_notify_alerts.is_empty());
        }
    }

    #[test]
    fn audit_edge_gamesir_fresh_charge_resets_dismissal() {
        let mut reg = DeviceRegistry::new(20);
        let key = "gamesir-mac:020000000004";
        let present = HashSet::from([key.to_owned()]);
        let mut r = mk_raw(
            "gamesir:3537:103e:port:020000000004",
            4,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        r.merge_key = Some(key.into());
        r.transport = TransportKind::Rf24G;
        r.kind = DeviceKind::Gamepad;
        assert_eq!(
            reg.ingest(vec![r.clone()], &present, None, 1_000)
                .alerts
                .len(),
            1
        );
        reg.dismiss_device_alert(key);
        let _ = reg.ingest(vec![], &present, None, 61_500);
        let charging = RawBatteryReading {
            charging: ChargingState::Charging,
            precision: BatteryPrecision::Estimated,
            preserved_observed_at_ms: Some(1_000),
            ..r.clone()
        };
        let after = reg.ingest(vec![charging], &present, None, 62_000);
        assert_eq!(after.devices[0].charging, ChargingState::Charging);
        let unplugged = reg.ingest(vec![r], &present, None, 66_000);
        assert_eq!(unplugged.alerts.len(), 1);
    }

    fn mk_raw(
        id: &str,
        pct: u8,
        charging: ChargingState,
        precision: BatteryPrecision,
    ) -> RawBatteryReading {
        RawBatteryReading {
            id: id.into(),
            merge_key: None,
            container_id: None,
            name: format!("Dev {id}"),
            vendor: "Test".into(),
            kind: DeviceKind::Mouse,
            transport: TransportKind::HidPlusPlus,
            protocol_label: "HID++ 2.0".into(),
            source_priority: 50,
            percent: pct,
            precision,
            charging,
            connection: ConnectionState::Online,
            voltage_mv: None,
            native_eta_minutes: None,
            sub_batteries: None,
            source_note: None,
            retain_on_sleep: true,
            telemetry_unavailable: false,
            preserved_observed_at_ms: None,
        }
    }

    // Synthetic minute-resolution trajectories. Compare only times where both
    // models return a value; report coverage and time to first prediction too.
    #[test]
    fn synthetic_eta_comparison() {
        for charging in [false, true] {
            let mode = if charging {
                ChargingState::Charging
            } else {
                ChargingState::Discharging
            };
            let mut reg = DeviceRegistry::new(20);
            let mut old = VecDeque::new();
            let (mut old_err, mut new_err, mut n) = (0, 0, 0);
            let mut first = None;
            let mut old_first = None;
            // Discharge starts part-way through a 6-minute step. Charge
            // transitions at 1min/% until 90%, then 4min/% to 100%.
            let end: u32 = if charging { 50 } else { 61 };
            for m in 0..=end {
                let pct = if charging {
                    if m <= 10 { 80 + m } else { 90 + (m - 10) / 4 }
                } else {
                    11 - m.div_ceil(6)
                } as u8;
                let ts_ms = m as u64 * 60_000;
                let d = &reg
                    .ingest(
                        vec![mk_raw("sim", pct, mode, BatteryPrecision::Exact)],
                        &HashSet::new(),
                        None,
                        ts_ms,
                    )
                    .devices[0];
                if old.back().is_none_or(|p: &HistoryPoint| p.percent != pct) {
                    old.push_back(HistoryPoint {
                        ts_ms,
                        percent: pct,
                    });
                }
                let mut baseline = old.clone();
                if old.back().unwrap().ts_ms < ts_ms {
                    baseline.push_back(HistoryPoint {
                        ts_ms,
                        percent: pct,
                    });
                }
                let prev = estimate_eta_minutes(pct, mode, compute_drain_rate_per_hour(&baseline));
                if prev.is_some() {
                    old_first.get_or_insert(m);
                }
                if d.eta_minutes.is_some() {
                    first.get_or_insert(m);
                }
                if m == end {
                    assert_eq!(d.eta_minutes, None);
                }
                if let (Some(x), Some(y)) = (prev, d.eta_minutes) {
                    old_err += x.abs_diff(end - m);
                    new_err += y.abs_diff(end - m);
                    n += 1;
                }
            }
            println!(
                "synthetic {mode:?}: common={n}/{end}, first={old_first:?}->{first:?}, MAE min {:.2}->{:.2}",
                old_err as f32 / n as f32,
                new_err as f32 / n as f32
            );
            assert!(n >= 30 && new_err < old_err);
        }
    }

    #[test]
    fn synthetic_plateau_spike_recovery_and_power_change() {
        let mut reg = DeviceRegistry::new(20);
        let mut sample = |m: u64, pct, mode, missing| {
            let mut raw = mk_raw("sim", pct, mode, BatteryPrecision::Exact);
            raw.telemetry_unavailable = missing;
            if mode == ChargingState::Charging {
                raw.native_eta_minutes = Some(999);
            }
            reg.ingest(vec![raw], &HashSet::new(), None, m * 60000)
                .devices
                .remove(0)
        };
        let dis = ChargingState::Discharging;
        for m in 0..3 {
            assert!(sample(m, 7 - m as u8, dis, false).eta_minutes.is_none());
        }
        assert_eq!(sample(3, 4, dis, false).eta_minutes, Some(4));
        for m in 4..=6 {
            let d = sample(m, 4, dis, false);
            if m == 6 {
                assert!(d.eta_minutes.is_none());
            }
        }
        assert!(sample(7, 82, dis, false).eta_minutes.is_none());
        assert!(sample(8, 4, dis, false).eta_minutes.is_none());
        assert!(sample(9, 0, dis, true).eta_minutes.is_none());
        for m in 10..=13 {
            let d = sample(m, 50 - (m - 10) as u8, dis, false);
            if m == 13 {
                assert_eq!(d.eta_minutes, Some(47));
            }
        }
        for m in 14..=18 {
            let d = sample(m, 96 + (m - 14) as u8, ChargingState::Charging, false);
            assert_eq!(d.eta_minutes, if m == 17 { Some(1) } else { None });
        }
    }

    #[test]
    fn synthetic_jitter_and_hidden_charge_do_not_retrain() {
        let mut reg = DeviceRegistry::new(20);
        let mut now = 1_000;
        let empty = HashSet::new();
        let mut feed = |reg: &mut DeviceRegistry, pct, dt| {
            now += dt;
            reg.ingest(
                vec![mk_raw(
                    "noisy",
                    pct,
                    ChargingState::Unknown,
                    BatteryPrecision::Exact,
                )],
                &empty,
                None,
                now,
            )
            .devices
            .remove(0)
        };
        for (pct, dt) in [
            (80, 1000),
            (79, 30000),
            (78, 65000),
            (77, 55000),
            (76, 60000),
        ] {
            let d = feed(&mut reg, pct, dt);
            if pct == 76 {
                assert!(d.eta_minutes.unwrap().abs_diff(76) <= 2);
            }
        }
        let (version, _) = reg.pending_learned_rates().unwrap();
        reg.mark_learned_rates_persisted(version);
        for pct in [77, 76, 77, 78, 79, 80, 81] {
            assert!(feed(&mut reg, pct, 60000).eta_minutes.is_none());
        }
        assert!(reg.pending_learned_rates().is_none());
    }

    #[test]
    fn synthetic_registry_latency() {
        let mut reg = DeviceRegistry::new(20);
        let mut times = Vec::new();
        for tick in 0..1000 {
            let raw = (0..8)
                .map(|i| {
                    mk_raw(
                        &format!("sim:{i}"),
                        80 - (tick / 50) as u8,
                        ChargingState::Discharging,
                        BatteryPrecision::Exact,
                    )
                })
                .collect();
            let start = std::time::Instant::now();
            let r = reg.ingest(raw, &HashSet::new(), None, tick * 1500);
            times.push(start.elapsed().as_nanos());
            assert_eq!(r.devices.len(), 8);
        }
        times.sort_unstable();
        println!(
            "synthetic debug registry only 8 devices 1000 iterations p50={}ns p95={}ns",
            times[499], times[949]
        );
    }

    #[test]
    fn audit_startup_and_retry_blocking() {
        let mut reg = DeviceRegistry::starting();
        let low = mk_raw(
            "mouse:1",
            4,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        let poll =
            |r: &mut DeviceRegistry, t| r.ingest(vec![low.clone()], &HashSet::new(), None, t);
        assert!(poll(&mut reg, 1000).os_notify_alerts.is_empty());
        reg.set_blocked_keys(vec![]);
        let pending = poll(&mut reg, 2000).os_notify_alerts;
        assert_eq!(pending.len(), 1);
        reg.set_blocked_keys(vec![low.id.clone()]);
        assert!(reg.current_notifications(&pending, 2_000).is_empty());
    }

    #[test]
    fn audit_physical_aliases_and_invalid_frames() {
        let mut a = mk_raw(
            "ble-gatt:123456789abc",
            60,
            ChargingState::Unknown,
            BatteryPrecision::Exact,
        );
        a.container_id = Some("one".into());
        a.merge_key = Some("cid:one".into());
        let mut b = a.clone();
        b.id = "bt:123456789abc".into();
        b.merge_key = Some("bt-addr:123456789abc".into());
        b.container_id = None;
        let mut c = b.clone();
        c.merge_key = Some("bt-addr:123456789abd".into());
        let mut bad = c.clone();
        bad.merge_key = None;
        bad.percent = 255;
        assert_eq!(arbitrate_readings(vec![a, b, c, bad]).len(), 2);
    }

    #[test]
    fn legacy_block_survives_port_key_change_without_merging_slots() {
        let mut reg = DeviceRegistry::starting();
        let old = "logi:046d:c543:p:00000001:01";
        let id = "logi:046d:c543:p:11111111:01";
        let other = "logi:046d:c543:p:11111111:02";
        reg.legacy_blocks.insert(id.into(), old.into());
        reg.set_blocked_keys(vec![old.into()]);
        let low = |key| mk_raw(key, 3, ChargingState::Discharging, BatteryPrecision::Exact);
        let result = reg.ingest(vec![low(id), low(other)], &HashSet::new(), None, 1_000);
        assert_eq!(result.devices.len(), 2);
        assert_eq!(result.os_notify_alerts.len(), 1);
        assert_eq!(result.os_notify_alerts[0].device_id, other);
        assert_eq!(
            reg.current_notifications(&result.os_notify_alerts, 1_000)
                .len(),
            1
        );
        reg.set_blocked_keys(vec![]);
        assert!(!reg.is_device_blocked(id, id, None));
        reg.legacy_blocks
            .insert("sony-hid:p:12345678".into(), "sony-hid:p:00000001".into());
        reg.set_blocked_keys(vec!["sony-hid:p:00000001".into()]);
        assert!(reg.is_device_blocked("sony-hid:p:12345678", "sony:054c:0ce6:p:12345678", None));
    }

    #[test]
    fn audit_retry_filters_each_device() {
        let mut reg = DeviceRegistry::new(20);
        let devices = ["mouse:1", "mouse:2"]
            .map(|id| mk_raw(id, 4, ChargingState::Discharging, BatteryPrecision::Exact));
        let pending = reg
            .ingest(devices.to_vec(), &HashSet::new(), None, 1000)
            .os_notify_alerts;
        reg.set_blocked_keys(vec!["mouse:1".into()]);
        let kept = reg.current_notifications(&pending, 1_000);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].device_id, "mouse:2");
        reg.dismiss_device_alert("mouse:2");
        assert!(reg.current_notifications(&pending, 1_000).is_empty());
    }

    #[test]
    fn audit_ble_cache_does_not_advance_clock() {
        let mut reg = DeviceRegistry::new(20);
        let mut r = mk_raw(
            "ble-gatt:111111111111",
            80,
            ChargingState::Unknown,
            BatteryPrecision::Exact,
        );
        r.transport = TransportKind::BluetoothLe;
        reg.ingest(vec![r.clone()], &HashSet::new(), None, 1000);
        r.preserved_observed_at_ms = Some(1000);
        for t in [3000, 5000] {
            let d = &reg
                .ingest(vec![r.clone()], &HashSet::new(), None, t)
                .devices[0];
            assert_eq!(d.observed_at_ms, 1000);
            assert_eq!(d.history.len(), 1);
            assert_eq!(d.regime_active_ms, 0);
            assert_eq!(d.freshness, DataFreshness::Cached);
        }
        let empty = HashSet::new();
        assert!(reg.ingest(vec![], &empty, None, 6000).devices.is_empty());
        assert!(
            reg.ingest(vec![r.clone()], &empty, None, 7000)
                .devices
                .is_empty()
        );
        r.preserved_observed_at_ms = None;
        r.percent = 0;
        let out = reg.ingest(vec![r], &empty, None, 8000);
        assert_eq!(out.devices[0].percent, 0);
        assert_eq!(out.devices[0].observed_at_ms, 8000);
        assert_eq!(out.devices[0].regime_active_ms, 0);
        assert!(out.devices[0].eta_minutes.is_none());
        assert_eq!(out.os_notify_alerts.len(), 1);
    }

    #[test]
    fn audit_sleep_then_swap_keeps_other_receiver() {
        let mut reg = DeviceRegistry::new(20);
        let pad = |port: &str, mac: &str| {
            let mut r = mk_raw(
                &format!("gamesir:3537:103e:{port}:{mac}"),
                40,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            );
            r.name = "same model".into();
            r.merge_key = Some(format!("gamesir-mac:{mac}"));
            r.transport = TransportKind::Rf24G;
            r
        };
        let keys = |m: &str| HashSet::from([format!("gamesir-mac:{m}"), "gamesir-mac:c".into()]);
        reg.ingest(
            vec![pad("p1", "a"), pad("p2", "c")],
            &keys("a"),
            None,
            10000,
        );
        reg.ingest(vec![], &keys("a"), None, 11500);
        let out = reg.ingest(vec![pad("p1", "b")], &keys("b"), None, 13000);
        assert_eq!(out.devices.len(), 2);
        assert!(out.devices.iter().any(|d| d.id == "gamesir-mac:c"));
        assert!(!out.devices.iter().any(|d| d.id == "gamesir-mac:a"));
    }

    #[test]
    fn three_tier_alert_replay_21_20_19_10_9_5_charging_fires_each_tier_once() {
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();

        let r = reg.ingest(
            vec![mk_raw(
                "m1",
                21,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            1_000,
        );
        assert!(r.alerts.is_empty());

        let r = reg.ingest(
            vec![mk_raw(
                "m1",
                20,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        assert_eq!(r.alerts.len(), 1);
        assert_eq!(r.alerts[0].severity, AlertSeverity::Notice);
        assert!(!r.alerts[0].is_fresh_trigger);
        assert!(r.os_notify_alerts.is_empty());

        let r = reg.ingest(
            vec![mk_raw(
                "m1",
                19,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            20_000,
        );
        assert_eq!(r.alerts[0].severity, AlertSeverity::Notice);
        assert_eq!(r.alerts[0].triggered_at_ms, 10_000);

        let r = reg.ingest(
            vec![mk_raw(
                "m1",
                10,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            30_000,
        );
        assert_eq!(r.alerts[0].severity, AlertSeverity::Urgent);
        assert!(r.alerts[0].is_fresh_trigger);
        assert!(r.os_notify_alerts.is_empty());

        let r = reg.ingest(
            vec![mk_raw(
                "m1",
                9,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            40_000,
        );
        assert_eq!(r.alerts[0].severity, AlertSeverity::Urgent);
        assert!(!r.alerts[0].is_fresh_trigger);

        let r = reg.ingest(
            vec![mk_raw(
                "m1",
                5,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            50_000,
        );
        assert_eq!(r.alerts[0].severity, AlertSeverity::Critical);
        assert!(r.alerts[0].is_fresh_trigger);
        assert_eq!(r.os_notify_alerts.len(), 1);

        let r = reg.ingest(
            vec![mk_raw(
                "m1",
                5,
                ChargingState::Charging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            60_000,
        );
        assert!(r.alerts.is_empty());
        assert!(r.devices[0].just_plugged_in);
    }

    #[test]
    fn sleep_preserves_critical_latch_and_dismissal_on_wake() {
        // Regression test for P1-09: mouse 5% Critical -> sleep -> wake 5% must NOT re-trigger Critical!
        let mut reg = DeviceRegistry::new(20);
        let mut dongles = HashSet::new();
        dongles.insert("logi:046d:c543:sn1:".to_string());

        let r1 = reg.ingest(
            vec![mk_raw(
                "logi:046d:c543:sn1:01",
                5,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &dongles,
            None,
            10_000,
        );
        assert_eq!(r1.os_notify_alerts.len(), 1);
        reg.dismiss_device_alert("logi:046d:c543:sn1:01");

        // Mouse enters sleep for 2 minutes (dongle stays attached).
        let r2 = reg.ingest(vec![], &dongles, None, 130_000);
        assert_eq!(r2.devices.len(), 1);
        assert_eq!(r2.devices[0].connection, ConnectionState::Sleeping);
        assert!(r2.alerts.is_empty());

        // Mouse wakes up still at 5%: latch & dismissal MUST survive sleep!
        let r3 = reg.ingest(
            vec![mk_raw(
                "logi:046d:c543:sn1:01",
                5,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &dongles,
            None,
            140_000,
        );
        assert!(r3.os_notify_alerts.is_empty());
        assert!(r3.alerts.is_empty());
    }

    #[test]
    fn snooze_expiry_refires_fresh_urgent_reminder_once() {
        // Regression test for P1-09: 30m snooze expires while still at 9% -> fresh trigger fires again once!
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();

        let r1 = reg.ingest(
            vec![mk_raw(
                "hp1",
                9,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        assert_eq!(r1.alerts.len(), 1);
        assert!(r1.alerts[0].is_fresh_trigger);

        reg.snooze_device("hp1", 10_000 + 1_800_000);
        let r2 = reg.ingest(
            vec![mk_raw(
                "hp1",
                9,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            20_000,
        );
        assert!(r2.alerts.is_empty());

        // 30m elapsed -> MUST re-fire fresh trigger once!
        let r3 = reg.ingest(
            vec![mk_raw(
                "hp1",
                9,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000 + 1_800_000,
        );
        assert_eq!(r3.alerts.len(), 1);
        assert!(r3.alerts[0].is_fresh_trigger);

        // Next scan after re-fire -> active, NOT fresh again.
        let r4 = reg.ingest(
            vec![mk_raw(
                "hp1",
                9,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000 + 1_808_000,
        );
        assert_eq!(r4.alerts.len(), 1);
        assert!(!r4.alerts[0].is_fresh_trigger);
    }

    #[test]
    fn canonical_id_survives_gatt_to_pnp_failover_without_losing_history_or_alerts() {
        // Regression test for P1-06: same ContainerId keeps canonical ID across provider failover.
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();

        let mut gatt = mk_raw(
            "ble-gatt:aabbccddeeff",
            9,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        gatt.merge_key = Some("cid:11111111-2222-3333-4444-555555555555".into());
        gatt.container_id = Some("11111111-2222-3333-4444-555555555555".into());
        gatt.source_priority = 82;

        let r1 = reg.ingest(vec![gatt], &empty, None, 10_000);
        assert_eq!(r1.devices[0].id, "cid:11111111-2222-3333-4444-555555555555");
        assert_eq!(r1.alerts.len(), 1);
        reg.snooze_device(&r1.devices[0].id, 10_000 + 1_800_000);

        // Next scan: GATT fails, falls back to PnP with different source ID but same ContainerId!
        let mut pnp = mk_raw(
            "bt:11111111-2222-3333-4444-555555555555",
            9,
            ChargingState::Discharging,
            BatteryPrecision::Tiered,
        );
        pnp.merge_key = Some("cid:11111111-2222-3333-4444-555555555555".into());
        pnp.container_id = Some("11111111-2222-3333-4444-555555555555".into());
        pnp.source_priority = 60;

        let r2 = reg.ingest(vec![pnp], &empty, None, 20_000);
        assert_eq!(r2.devices.len(), 1);
        assert_eq!(r2.devices[0].id, "cid:11111111-2222-3333-4444-555555555555");
        assert!(
            r2.alerts.is_empty(),
            "snooze must persist across GATT->PnP failover"
        );
    }

    #[test]
    fn unknown_to_charging_does_not_trigger_plugin_and_critical_downgrades_on_recovery() {
        // Regression test for P2-05.
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();

        let _ = reg.ingest(
            vec![mk_raw(
                "m2",
                40,
                ChargingState::Unknown,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            1_000,
        );
        let r_chg = reg.ingest(
            vec![mk_raw(
                "m2",
                41,
                ChargingState::Charging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        assert!(
            !r_chg.devices[0].just_plugged_in,
            "Unknown -> Charging must not fire plug-in burst"
        );

        // Critical at 5% recovering to 15% downgrades cleanly to Notice (not stuck at Critical).
        let _ = reg.ingest(
            vec![mk_raw(
                "m3",
                5,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            1_000,
        );
        let r_rec = reg.ingest(
            vec![mk_raw(
                "m3",
                15,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        assert_eq!(r_rec.alerts.len(), 1);
        assert_eq!(r_rec.alerts[0].severity, AlertSeverity::Notice);
        assert!(!r_rec.alerts[0].is_fresh_trigger);
    }

    #[test]
    fn explicit_sleeping_packets_do_not_bypass_two_hour_retention_or_pollute_ols() {
        // Regression test for P2-04.
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();

        let mut sleeping = mk_raw("ry1", 80, ChargingState::Unknown, BatteryPrecision::Exact);
        sleeping.connection = ConnectionState::Sleeping;

        assert!(
            reg.ingest(vec![sleeping.clone()], &empty, None, 0)
                .devices
                .is_empty()
        );
        let mut active = sleeping.clone();
        active.connection = ConnectionState::Online;
        reg.ingest(vec![active], &empty, None, 500);
        sleeping.percent = 10;
        let r1 = reg.ingest(vec![sleeping.clone()], &empty, None, 1_000);
        assert_eq!(r1.devices[0].percent, 80);
        assert_eq!(r1.devices.len(), 1);
        assert!(r1.devices[0].drain_rate_per_hour.is_none());

        // Still sleeping after 2h + 1s -> MUST expire even if dongle keeps replying with sleeping packet!
        let r2 = reg.ingest(
            vec![sleeping],
            &empty,
            None,
            1_000 + SLEEP_RETENTION_MS + 1_000,
        );
        assert!(r2.devices.is_empty());
    }

    #[test]
    fn active_audio_matching_prefers_container_id_and_avoids_airpods_prefix_collision() {
        // Regression test for P2-11.
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();

        let mut a1 = mk_raw(
            "ap1",
            90,
            ChargingState::Discharging,
            BatteryPrecision::Tiered,
        );
        a1.name = "AirPods".into();
        a1.kind = DeviceKind::Earbuds;
        a1.container_id = Some("aaaa-1111".into());

        let mut a2 = mk_raw(
            "ap2",
            80,
            ChargingState::Discharging,
            BatteryPrecision::Tiered,
        );
        a2.name = "AirPods Pro".into();
        a2.kind = DeviceKind::Earbuds;
        a2.container_id = Some("bbbb-2222".into());

        let ep = ActiveAudioEndpoint {
            name: Some("Headphones (AirPods Pro Stereo)".into()),
            container_id: Some("{BBBB-2222}".into()),
        };

        let r = reg.ingest(vec![a1, a2], &empty, Some(&ep), 5_000);
        let ap = r.devices.iter().find(|d| d.id == "ap1").unwrap();
        let ap_pro = r.devices.iter().find(|d| d.id == "ap2").unwrap();
        assert!(!ap.is_active_audio_output);
        assert!(ap_pro.is_active_audio_output);
    }

    #[test]
    fn sleep_retention_keeps_last_known_percent_when_dongle_stays_connected() {
        let mut reg = DeviceRegistry::new(20);
        let mut dongles = HashSet::new();
        dongles.insert("rongyuan:3151:5055:".to_string());

        let r1 = reg.ingest(
            vec![mk_raw(
                "rongyuan:3151:5055:sn:1",
                88,
                ChargingState::Unknown,
                BatteryPrecision::Exact,
            )],
            &dongles,
            None,
            10_000,
        );
        assert_eq!(r1.devices.len(), 1);
        assert_eq!(r1.devices[0].connection, ConnectionState::Online);

        let r2 = reg.ingest(vec![], &dongles, None, 10_000 + 600_000);
        assert_eq!(r2.devices.len(), 1);
        assert_eq!(r2.devices[0].percent, 88);
        assert_eq!(r2.devices[0].connection, ConnectionState::Sleeping);
        assert_eq!(r2.devices[0].freshness, DataFreshness::Cached);
        assert!(r2.devices[0].eta_minutes.is_none());
    }

    #[test]
    fn fast_1500ms_polling_preserves_60s_ols_window_and_produces_eta() {
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        let mut last_out = None;
        // Simulate 100 fast 1.5s ticks (150 seconds total), draining 80% -> 77% steadily.
        for i in 0u64..100 {
            let ts = 10_000 + i * 1_500;
            let pct = 80u8.saturating_sub((i / 30) as u8);
            last_out = Some(reg.ingest(
                vec![mk_raw(
                    "mouse:1",
                    pct,
                    ChargingState::Discharging,
                    BatteryPrecision::Exact,
                )],
                &empty,
                None,
                ts,
            ));
        }
        let dev = &last_out.unwrap().devices[0];
        assert!(
            dev.drain_rate_per_hour.is_some_and(|r| r > 0.0),
            "expected positive discharge drain rate (%/h) after 150s of 1.5s polling, got {:?}",
            dev.drain_rate_per_hour
        );
        assert!(dev.eta_minutes.is_some());
    }

    #[test]
    fn fast_tick_with_preserve_bluetooth_does_not_refresh_bt_timestamps_or_mask_later_disconnect() {
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();

        let mut bt = mk_raw(
            "bt:headset",
            85,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        bt.transport = crate::model::TransportKind::BluetoothLe;
        bt.retain_on_sleep = false;

        let r1 = reg.ingest_with_options(vec![bt], &empty, None, 10_000, false);
        assert_eq!(r1.devices.len(), 1);
        assert_eq!(r1.devices[0].observed_at_ms, 10_000);

        // Fast HID/ACPI tick (BT skipped, preserve_bluetooth = true): BT stays visible with original observed_at_ms!
        let r2 = reg.ingest_with_options(vec![], &empty, None, 11_500, true);
        assert_eq!(r2.devices.len(), 1);
        assert_eq!(r2.devices[0].observed_at_ms, 10_000);
        assert_eq!(r2.devices[0].last_seen_ms, 10_000);
        assert_eq!(r2.devices[0].history.len(), 1);

        // Full BT scan confirms headset disconnected: immediately enters absence tracking and vanishes from output.
        let r3 = reg.ingest_with_options(vec![], &empty, None, 13_000, false);
        assert!(r3.devices.is_empty());
    }

    #[test]
    fn sleep_pause_preserves_active_drain_window_and_persists_learned_rate() {
        let mut reg = DeviceRegistry::new(20);
        let mut dongles = HashSet::new();
        dongles.insert("logi:046d:c543:".to_string());

        // 20 min active at 97% (20 steps x 60s)
        let mut t = 10_000u64;
        for _ in 0..=20 {
            let _ = reg.ingest(
                vec![mk_raw(
                    "logi:046d:c543:1",
                    97,
                    ChargingState::Discharging,
                    BatteryPrecision::Exact,
                )],
                &dongles,
                None,
                t,
            );
            t += 60_000;
        }
        // Mouse sleeps 30 minutes (dongle stays plugged) -> MUST pause active clock, NOT wipe samples!
        let _ = reg.ingest(vec![], &dongles, None, t + 10_000);
        t += 30 * 60_000;

        // Wakes up and runs another 20 min active -> drops 97% -> 96% (40m active total -> ~1.5%/h!)
        for _ in 0..20 {
            let _ = reg.ingest(
                vec![mk_raw(
                    "logi:046d:c543:1",
                    97,
                    ChargingState::Discharging,
                    BatteryPrecision::Exact,
                )],
                &dongles,
                None,
                t,
            );
            t += 60_000;
        }
        let drop_out = reg.ingest(
            vec![mk_raw(
                "logi:046d:c543:1",
                96,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &dongles,
            None,
            t,
        );
        assert_eq!(drop_out.devices[0].regime_active_ms, 40 * 60_000);
        assert!(drop_out.devices[0].eta_minutes.is_none());
        // Two complete steps confirm the slope; the initial partial step cannot train it.
        for m in 1..80 {
            t += 60_000;
            reg.ingest(
                vec![mk_raw(
                    "logi:046d:c543:1",
                    96 - (m / 40) as u8,
                    ChargingState::Discharging,
                    BatteryPrecision::Exact,
                )],
                &dongles,
                None,
                t,
            );
        }
        t += 60_000;
        let drop_out = reg.ingest(
            vec![mk_raw(
                "logi:046d:c543:1",
                94,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &dongles,
            None,
            t,
        );
        let rate = drop_out.devices[0]
            .drain_rate_per_hour
            .expect("must compute drain rate across sleep pause");
        assert!(
            rate > 1.0 && rate < 2.2,
            "expected ~1.5%/h active rate, got {rate}"
        );
        assert!(drop_out.devices[0].eta_minutes.is_some());

        // Even 15 min later while holding steady at 94%, long-horizon ETA MUST NOT vanish!
        for _ in 0..15 {
            t += 60_000;
            let hold = reg.ingest(
                vec![mk_raw(
                    "logi:046d:c543:1",
                    94,
                    ChargingState::Discharging,
                    BatteryPrecision::Exact,
                )],
                &dongles,
                None,
                t,
            );
            assert!(hold.devices[0].eta_minutes.is_some());
        }

        // Learned rate persists cleanly to a fresh DeviceRegistry across app restarts!
        let (ver, saved) = reg.pending_learned_rates().expect("dirty learned rates");
        assert!(ver >= 1);
        reg.mark_learned_rates_persisted(ver);
        assert!(reg.pending_learned_rates().is_none());
        let mut reg2 = DeviceRegistry::new(20);
        reg2.load_learned_rates(saved);
        let reboot = reg2.ingest(
            vec![mk_raw(
                "logi:046d:c543:1",
                95,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &dongles,
            None,
            5_000,
        );
        assert!(
            reg2.learned_profiles
                .get("logi:046d:c543:1")
                .and_then(|p| p.discharge_rate)
                .is_some()
        );
        assert!(
            reboot.devices[0].eta_minutes.is_none(),
            "prior alone is not evidence of current load"
        );
        assert_eq!(reboot.devices[0].forecast_source, ForecastSource::Learned);
        assert!(reboot.devices[0].forecast_eta_minutes.is_some());
    }

    #[test]
    fn system_sleep_gap_does_not_fabricate_drain_rate_or_poison_learned_rates() {
        // Regression test for Codex P1 #1: 90% -> 1h PC sleep -> 89% must NOT learn 30%/h!
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        let _ = reg.ingest(
            vec![mk_raw(
                "mouse:sleep",
                90,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        // 1 hour later (> MAX_SINGLE_ACTIVE_STEP_MS = 120s), battery dropped 1% during sleep:
        let wake = reg.ingest(
            vec![mk_raw(
                "mouse:sleep",
                89,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000 + 3_600_000,
        );
        assert!(wake.devices[0].drain_rate_per_hour.is_none());
        assert!(wake.devices[0].eta_minutes.is_none());
        assert_eq!(wake.devices[0].regime_active_ms, 0);
        assert!(reg.pending_learned_rates().is_none());
    }

    #[test]
    fn preserved_bt_fast_ticks_never_retrain_ema_on_stale_rate() {
        // Regression test for Codex P1 #2: fast ticks skipping BT must NOT re-apply EMA!
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        let mut init_rates = HashMap::new();
        init_rates.insert("bt:buds".to_string(), 1.0);
        reg.load_learned_rates(init_rates);

        let mut bt = mk_raw(
            "bt:buds",
            80,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        bt.transport = crate::model::TransportKind::BluetoothLe;
        bt.retain_on_sleep = false;

        // Establish 6 min active discharge at 10%/h (80% -> 79% over 6 min = 360_000 ms in 60s steps).
        let mut t = 10_000u64;
        for _ in 0..6 {
            let _ = reg.ingest_with_options(vec![bt.clone()], &empty, None, t, false);
            t += 60_000;
        }
        let mut bt_drop = bt.clone();
        bt_drop.percent = 79;
        let _ = reg.ingest_with_options(vec![bt_drop], &empty, None, t, false);
        assert!(reg.pending_learned_rates().is_none());
        for m in 1..=12 {
            t += 60_000;
            bt.percent = 79 - (m / 6) as u8;
            reg.ingest(vec![bt.clone()], &empty, None, t);
        }
        let (v1, snap1) = reg
            .pending_learned_rates()
            .expect("learned once on real drop");
        let rate_after_drop = snap1["bt:buds"];
        assert!(
            (rate_after_drop - 4.15).abs() < 0.25,
            "expected ~4.15%/h EMA, got {rate_after_drop}"
        );
        reg.mark_learned_rates_persisted(v1);

        // Now run 5 fast HID ticks (`preserve_bluetooth = true`): EMA MUST remain untouched!
        for i in 1..=5 {
            let _ = reg.ingest_with_options(vec![], &empty, None, t + i * 1_500, true);
        }
        assert!(reg.pending_learned_rates().is_none());
    }

    #[test]
    fn gradual_hidden_recharge_never_emits_positive_charge_rate_while_discharging() {
        // Regression test for Codex P1 #3: 50->51->52->53->52 while charging=Unknown must never emit +XX%/h!
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        let mut t = 10_000u64;
        for pct in [50u8, 51, 52, 53, 52] {
            let out = reg.ingest(
                vec![mk_raw(
                    "vgn:1",
                    pct,
                    ChargingState::Unknown,
                    BatteryPrecision::Exact,
                )],
                &empty,
                None,
                t,
            );
            let rate = out.devices[0].drain_rate_per_hour;
            assert!(
                rate.is_none_or(|r| r > 0.0),
                "discharging/unknown device must never emit negative drain (+charging) rate, got {rate:?} at {pct}%"
            );
            t += 60_000;
        }
    }

    #[test]
    fn gamesir_swapped_mac_drops_old_controller_immediately_and_blocked_keys_suppress_alerts() {
        // Regression test for Codex P1 #8 & #11:
        let mut reg = DeviceRegistry::new(20);
        let mut prefixes = HashSet::new();
        prefixes.insert("gamesir-mac:aaaaaaaaaaaa".to_string());

        let mut pad_a = mk_raw(
            "gamesir:3537:103e:p1:aaaaaaaaaaaa",
            40,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        pad_a.merge_key = Some("gamesir-mac:aaaaaaaaaaaa".into());
        let _ = reg.ingest(vec![pad_a], &prefixes, None, 10_000);

        // Receiver switches to controller B -> prefixes only carries B's MAC, NOT A's or receiver prefix!
        let mut prefixes_b = HashSet::new();
        prefixes_b.insert("gamesir-mac:bbbbbbbbbbbb".to_string());
        let mut pad_b = mk_raw(
            "gamesir:3537:103e:p1:bbbbbbbbbbbb",
            4,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        pad_b.merge_key = Some("gamesir-mac:bbbbbbbbbbbb".into());
        let r = reg.ingest(vec![pad_b.clone()], &prefixes_b, None, 12_000);
        assert_eq!(
            r.devices.len(),
            1,
            "old swapped controller A must NOT linger as Sleeping!"
        );
        assert_eq!(r.devices[0].id, "gamesir-mac:bbbbbbbbbbbb");
        assert_eq!(r.alerts.len(), 1);
        assert_eq!(r.os_notify_alerts.len(), 1);

        // Blocking pad B suppresses alerts & OS notifications immediately!
        reg.set_blocked_keys(vec!["gamesir-mac:bbbbbbbbbbbb".into()]);
        let r_blocked = reg.ingest(vec![pad_b], &prefixes_b, None, 14_000);
        assert!(r_blocked.alerts.is_empty());
        assert!(r_blocked.os_notify_alerts.is_empty());
    }

    #[test]
    fn p1_08_stale_urgent_dismiss_rejected_after_critical_escalation() {
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        // 1. Trigger Urgent at 9%
        let r1 = reg.ingest(
            vec![mk_raw(
                "m1",
                9,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        assert_eq!(r1.alerts.len(), 1);
        assert_eq!(r1.alerts[0].severity, AlertSeverity::Urgent);
        let urgent_ts = r1.alerts[0].triggered_at_ms;

        // 2. Escalate to Critical at 4%
        let r2 = reg.ingest(
            vec![mk_raw(
                "m1",
                4,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            20_000,
        );
        assert_eq!(r2.alerts.len(), 1);
        assert_eq!(r2.alerts[0].severity, AlertSeverity::Critical);
        let crit_ts = r2.alerts[0].triggered_at_ms;

        // 3. Stale UI click carrying old Urgent token must be rejected!
        assert!(!reg.dismiss_device_alert_checked("m1", AlertSeverity::Urgent, urgent_ts));
        assert!(!reg.snooze_device_checked(
            "m1",
            AlertSeverity::Urgent,
            urgent_ts,
            21_000 + 30 * 60_000
        ));

        // 4. Matching Critical token succeeds!
        assert!(reg.dismiss_device_alert_checked("m1", AlertSeverity::Critical, crit_ts));
        let r3 = reg.ingest(
            vec![mk_raw(
                "m1",
                4,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            25_000,
        );
        assert!(r3.alerts.is_empty());
    }

    #[test]
    fn p1_09_critical_snooze_expiry_refires_os_notification_and_fresh_trigger() {
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        let r1 = reg.ingest(
            vec![mk_raw(
                "m1",
                4,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        assert_eq!(r1.os_notify_alerts.len(), 1);
        let ts = r1.alerts[0].triggered_at_ms;

        // Snooze for 60s
        assert!(reg.snooze_device_checked("m1", AlertSeverity::Critical, ts, 72_000));
        let r_during = reg.ingest(
            vec![mk_raw(
                "m1",
                4,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            40_000,
        );
        assert!(r_during.alerts.is_empty());
        assert!(r_during.os_notify_alerts.is_empty());

        // After snooze expires (>= 72_000): must fire fresh trigger AND OS notification!
        let r_after = reg.ingest(
            vec![mk_raw(
                "m1",
                4,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            80_000,
        );
        assert_eq!(r_after.alerts.len(), 1);
        assert!(r_after.alerts[0].is_fresh_trigger);
        assert_eq!(r_after.os_notify_alerts.len(), 1);
    }

    #[test]
    fn p1_10_charging_while_blocked_resets_prior_dismissal() {
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        // 1. Trigger Critical at 4% and dismiss it.
        let r1 = reg.ingest(
            vec![mk_raw(
                "m1",
                4,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        assert_eq!(r1.alerts.len(), 1);
        let ts = r1.alerts[0].triggered_at_ms;
        assert!(reg.dismiss_device_alert_checked("m1", AlertSeverity::Critical, ts));

        // 2. Block device, then plug it in to charge to 80%.
        reg.set_blocked_keys(vec!["m1".into()]);
        let _ = reg.ingest(
            vec![mk_raw(
                "m1",
                80,
                ChargingState::Charging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            20_000,
        );

        // 3. Unblock device and drop back to 4%: old dismissal must have been reset!
        reg.set_blocked_keys(vec![]);
        let r2 = reg.ingest(
            vec![mk_raw(
                "m1",
                4,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            30_000,
        );
        assert_eq!(r2.alerts.len(), 1);
        assert_eq!(r2.alerts[0].severity, AlertSeverity::Critical);
        assert!(r2.alerts[0].is_fresh_trigger);
    }

    proptest! {
        #[test]
        fn tiered_precision_never_produces_ols_drain_rate(
            p1 in 10u8..=100u8,
            p2 in 10u8..=100u8,
            dt in 60_000u64..600_000u64,
        ) {
            let mut reg = DeviceRegistry::new(20);
            let empty = HashSet::new();
            let _ = reg.ingest(vec![mk_raw("t1", p1, ChargingState::Discharging, BatteryPrecision::Tiered)], &empty, None, 1_000);
            let out = reg.ingest(vec![mk_raw("t1", p2, ChargingState::Discharging, BatteryPrecision::Tiered)], &empty, None, 1_000 + dt);
            prop_assert!(out.devices[0].drain_rate_per_hour.is_none());
            prop_assert!(out.devices[0].eta_minutes.is_none());
        }
    }

    #[test]
    fn nearby_broadcast_requires_matching_endpoint_before_it_can_alert() {
        let mut reg = DeviceRegistry::default();
        let mut buds = mk_raw(
            "airpods-ble:abcdef012345",
            0,
            ChargingState::Discharging,
            BatteryPrecision::Tiered,
        );
        buds.transport = TransportKind::BluetoothLe;
        buds.kind = DeviceKind::Earbuds;
        buds.preserved_observed_at_ms = Some(1_000);
        let mut coverage = BleCoverage {
            complete: true,
            connected: HashSet::from(["bt-addr:111111111111".into()]),
            ..Default::default()
        };
        let other = reg.ingest_with_coverage(
            vec![buds.clone()],
            &HashSet::new(),
            None,
            1_000,
            Some(&coverage),
        );
        assert_eq!(other.devices[0].connection, ConnectionState::Unverified);
        assert!(other.alerts.is_empty() && other.os_notify_alerts.is_empty());
        coverage.connected.insert("bt-addr:abcdef012345".into());
        let mine =
            reg.ingest_with_coverage(vec![buds], &HashSet::new(), None, 2_000, Some(&coverage));
        assert_eq!(mine.devices[0].connection, ConnectionState::Online);
        assert_eq!(mine.os_notify_alerts.len(), 1);
    }

    #[test]
    fn connected_ble_expiry_yields_hero_and_pill_to_live_urgent_device_until_recovery() {
        use crate::hud_state::HudState;
        use crate::model::TelemetrySnapshot;
        use crate::telemetry_ui::compact_battery_text;
        use std::time::{Duration, Instant};

        let mut reg = DeviceRegistry::default();
        let mut hud = HudState::new(
            Default::default(),
            None,
            None,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        let start = Instant::now();
        let ble_id = "bt-addr:abcdef012345";
        let mut ble = mk_raw(
            "ble-gatt:abcdef012345",
            4,
            ChargingState::Unknown,
            BatteryPrecision::Exact,
        );
        ble.transport = TransportKind::BluetoothLe;
        ble.merge_key = Some(ble_id.into());
        ble.retain_on_sleep = false;
        let coverage = BleCoverage {
            complete: true,
            connected: HashSet::from([ble_id.into()]),
            ..Default::default()
        };
        let mut pending = Vec::new();
        // GATT stops returning values, but the endpoint remains connected.
        for (elapsed, expected) in [
            (0, DataFreshness::Live),
            (15_000, DataFreshness::Cached),
            (59_999, DataFreshness::Cached),
            (60_000, DataFreshness::Stale),
            (960_000, DataFreshness::Stale),
            (975_000, DataFreshness::Live),
        ] {
            let mut readings = vec![mk_raw(
                "hid",
                9,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            )];
            if expected == DataFreshness::Live {
                readings.push(ble.clone());
            }
            let ts = 1_000 + elapsed;
            let res =
                reg.ingest_with_coverage(readings, &HashSet::new(), None, ts, Some(&coverage));
            if elapsed == 0 {
                pending = res.os_notify_alerts;
                assert_eq!(pending.len(), 1);
            }
            if elapsed <= 960_000 {
                assert_eq!(
                    reg.current_notifications(&pending, ts).is_empty(),
                    elapsed >= 60_000
                );
            }
            hud.apply_telemetry(
                TelemetrySnapshot {
                    seq: ts,
                    devices: res.devices,
                    alerts: res.alerts,
                    legacy_blocks: HashMap::new(),
                    unrecognized: Vec::new(),
                    scan_duration_ms: 5,
                    updated_at_ms: ts,
                    active_audio_output: None,
                },
                start + Duration::from_millis(elapsed),
            );
            hud.refresh_presentation();
            let device = hud
                .presentation
                .visible
                .iter()
                .find(|d| d.id == ble_id)
                .unwrap();
            assert!(device.online);
            assert_eq!(device.freshness, expected);
            assert_eq!(
                device.observed_at_ms,
                if expected == DataFreshness::Live {
                    ts
                } else {
                    1_000
                }
            );
            let stale = expected == DataFreshness::Stale;
            let priority = if stale { "hid" } else { ble_id };
            assert_eq!(
                compact_battery_text(device, true),
                if stale { "--" } else { "4%" }
            );
            assert_eq!(hud.presentation.hero().unwrap().id, priority);
            assert_eq!(hud.presentation.compact.visible[0].device.id, priority);
            assert_eq!(hud.presentation.alerts[0].device_id, priority);
            assert_eq!(hud.presentation.alerts.len(), if stale { 1 } else { 2 });
        }
    }

    #[test]
    fn incomplete_or_unpolled_gatt_keeps_only_unconfirmed_entries() {
        let mut reg = DeviceRegistry::default();
        let ble = |id: &str| {
            let mut r = mk_raw(
                &format!("ble-gatt:{id}"),
                9,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            );
            r.transport = TransportKind::BluetoothLe;
            r.merge_key = Some(format!("bt-addr:{id}"));
            r
        };
        let empty = HashSet::new();
        let first = reg.ingest(
            vec![ble("abcdef012345"), ble("000000000001")],
            &empty,
            None,
            1000,
        );
        assert_eq!(first.alerts.len(), 2);
        let unknown = BleCoverage::default();
        let next = reg.ingest_with_coverage(vec![], &empty, None, 5000, Some(&unknown));
        assert_eq!(next.devices.len(), 2);
        let truncated = BleCoverage {
            complete: true,
            connected: HashSet::from(["bt-addr:abcdef012345".into()]),
            ..Default::default()
        };
        let tail = reg.ingest_with_coverage(vec![], &empty, None, 8000, Some(&truncated));
        assert_eq!(tail.devices.len(), 1);
        let d = &tail.devices[0];
        assert_eq!(d.id, "bt-addr:abcdef012345");
        assert_eq!(d.observed_at_ms, 1000);
        assert_eq!(d.history.len(), 1);
        assert_eq!(d.freshness, DataFreshness::Cached);
        assert!(!tail.alerts[0].is_fresh_trigger);
        let recovered = reg.ingest(vec![ble("abcdef012345")], &empty, None, 10000);
        assert_eq!(recovered.devices[0].freshness, DataFreshness::Live);
        assert!(!recovered.alerts[0].is_fresh_trigger);
        assert!(reg.ingest(vec![], &empty, None, 11000).devices.is_empty());
    }

    #[test]
    fn cold_start_reference_prior_provides_immediate_honest_forecast() {
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        let mut mouse = mk_raw(
            "logi:pro2",
            95,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        mouse.name = "PRO 2 LIGHTSPEED".into();
        mouse.vendor = "Logitech".into();
        mouse.kind = DeviceKind::Mouse;

        let out = reg.ingest(vec![mouse.clone()], &empty, None, 10_000);
        let d = &out.devices[0];
        assert!(
            d.eta_minutes.is_none(),
            "strict live eta stays None on cold start"
        );
        assert_eq!(d.forecast_source, ForecastSource::Reference);
        assert!(
            d.forecast_rate_per_hour.is_none(),
            "reference must not fabricate decimal rate"
        );
        assert_eq!(d.forecast_eta_minutes, Some(4560)); // 95% / 1.25%/h = 76h

        // At 100% discharging, no reference ETA overrides "满电状态"
        let mut full_kb = mk_raw(
            "vgn:neon75",
            100,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        full_kb.name = "VGN Neon75 Extreme".into();
        full_kb.kind = DeviceKind::Keyboard;
        let out_full = reg.ingest(vec![full_kb], &empty, None, 20_000);
        assert_eq!(out_full.devices[0].forecast_source, ForecastSource::None);
        assert!(out_full.devices[0].forecast_eta_minutes.is_none());
    }

    #[test]
    fn cross_restart_anchor_learns_slow_peripheral_across_reboots() {
        let empty = HashSet::new();
        // Session 1: active 40 minutes at 95% without dropping yet, then clean shutdown!
        let mut reg1 = DeviceRegistry::new(20);
        let mut t = 100_000u64;
        for _ in 0..=40 {
            let mut m = mk_raw(
                "logi:pro2",
                95,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            );
            m.name = "PRO 2 LIGHTSPEED".into();
            m.vendor = "Logitech".into();
            let _ = reg1.ingest(vec![m], &empty, None, t);
            t += 60_000;
        }
        reg1.snapshot_active_anchors_for_shutdown(t);
        let (_, store1) = reg1.pending_learned_profiles().expect("anchor saved");

        // Session 2 (12 hours later after PC reboot): active 20 more minutes at 95%, then drops to 94%!
        let mut reg2 = DeviceRegistry::new(20);
        reg2.load_learned_profiles(store1.profiles);
        let mut t2 = t + 12 * 3_600_000;
        for _ in 0..=20 {
            let mut m = mk_raw(
                "logi:pro2",
                95,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            );
            m.name = "PRO 2 LIGHTSPEED".into();
            let _ = reg2.ingest(vec![m], &empty, None, t2);
            t2 += 60_000;
        }
        let mut drop1 = mk_raw(
            "logi:pro2",
            94,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        drop1.name = "PRO 2 LIGHTSPEED".into();
        let _ = reg2.ingest(vec![drop1], &empty, None, t2);
        // Active 60m at 94%, then shutdown and Session 3 drops 94% -> 93%!
        for _ in 1..=60 {
            t2 += 60_000;
            let mut m = mk_raw(
                "logi:pro2",
                94,
                ChargingState::Discharging,
                BatteryPrecision::Exact,
            );
            m.name = "PRO 2 LIGHTSPEED".into();
            let _ = reg2.ingest(vec![m], &empty, None, t2);
        }
        reg2.snapshot_active_anchors_for_shutdown(t2);
        let (_, store2) = reg2
            .pending_learned_profiles()
            .expect("carried prev_drop_rate + anchor");

        let mut reg3 = DeviceRegistry::new(20);
        reg3.load_learned_profiles(store2.profiles);
        let mut t3 = t2 + 8 * 3_600_000;
        let mut m3 = mk_raw(
            "logi:pro2",
            94,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        m3.name = "PRO 2 LIGHTSPEED".into();
        let _ = reg3.ingest(vec![m3], &empty, None, t3);
        t3 += 60_000;
        let mut drop2 = mk_raw(
            "logi:pro2",
            93,
            ChargingState::Discharging,
            BatteryPrecision::Exact,
        );
        drop2.name = "PRO 2 LIGHTSPEED".into();
        let out3 = reg3.ingest(vec![drop2], &empty, None, t3);
        assert_eq!(out3.devices[0].forecast_source, ForecastSource::Learned);
        let learned_rate = out3.devices[0]
            .forecast_rate_per_hour
            .expect("learned rate");
        assert!(
            (learned_rate - 1.0).abs() < 0.04,
            "P1-3 regression: expected exact ~1.00%/h (not skewed by earlier drops), got {learned_rate}"
        );
    }

    #[test]
    fn fast_charging_learns_after_two_steps_with_cv_taper() {
        let mut reg = DeviceRegistry::new(20);
        let empty = HashSet::new();
        // Cold start charging at 60%: immediately shows honest Reference charging forecast
        let out0 = reg.ingest(
            vec![mk_raw(
                "mouse:chg",
                60,
                ChargingState::Charging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            10_000,
        );
        assert_eq!(out0.devices[0].forecast_source, ForecastSource::Reference);
        assert!(out0.devices[0].forecast_eta_minutes.is_some());

        // Climb 60 -> 61 -> 62 (1 min per % = +60%/h): trains Learned charge_rate after just 2 steps!
        let _ = reg.ingest(
            vec![mk_raw(
                "mouse:chg",
                61,
                ChargingState::Charging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            70_000,
        );
        let out2 = reg.ingest(
            vec![mk_raw(
                "mouse:chg",
                62,
                ChargingState::Charging,
                BatteryPrecision::Exact,
            )],
            &empty,
            None,
            130_000,
        );
        assert_eq!(out2.devices[0].forecast_source, ForecastSource::Learned);
        // Remaining 62->80 (18% @ 60%/h = 18m) + 80->100 (20% * 1.55 @ 60%/h = 31m) = 49m!
        assert_eq!(out2.devices[0].forecast_eta_minutes, Some(49));
        assert_eq!(estimate_charge_minutes_cv_taper(90, 60.0), Some(16));

        // P1-4 regression: flat 1.5s charging polls at 62% must NOT re-trigger EMA or dirty persistence!
        let (ver, _) = reg
            .pending_learned_profiles()
            .expect("learned charge rate pending");
        reg.mark_learned_rates_persisted(ver);
        for step in 1..=10 {
            let _ = reg.ingest(
                vec![mk_raw(
                    "mouse:chg",
                    62,
                    ChargingState::Charging,
                    BatteryPrecision::Exact,
                )],
                &empty,
                None,
                130_000 + step * 1_500,
            );
        }
        assert!(
            reg.pending_learned_profiles().is_none(),
            "flat charging polls must never re-apply EMA or spam learned_rates.json"
        );
    }

    #[test]
    fn airpods_rpa_confirms_via_classic_bt_audio_and_prunes_rotated_ghost_cards() {
        let mut reg = DeviceRegistry::default();
        let mut rpa1 = mk_raw(
            "airpods-ble:5a1122334455",
            8,
            ChargingState::Discharging,
            BatteryPrecision::Tiered,
        );
        rpa1.name = "AirPods Pro 2".into();
        rpa1.vendor = "Apple".into();
        rpa1.kind = DeviceKind::Earbuds;
        rpa1.transport = TransportKind::BluetoothLe;

        // Connected via Classic Bluetooth public BD_ADDR (different MAC from BLE RPA!)
        let cov = BleCoverage {
            complete: true,
            connected: HashSet::from(["bt-addr:aabbcc112233".into()]),
            connected_audio_names: vec!["airpods pro 2 - find my".into()],
            ..Default::default()
        };
        let out1 =
            reg.ingest_with_coverage(vec![rpa1.clone()], &HashSet::new(), None, 1_000, Some(&cov));
        assert_eq!(out1.devices.len(), 1);
        assert_eq!(out1.devices[0].connection, ConnectionState::Online);
        assert_eq!(out1.alerts.len(), 1);

        // AirPods rotate BLE RPA to 6b9988776655: old RPA entry must be pruned immediately (zero duplicate card!)
        let mut rpa2 = rpa1.clone();
        rpa2.id = "airpods-ble:6b9988776655".into();
        rpa2.merge_key = Some("airpods-ble:6b9988776655".into());
        let out2 =
            reg.ingest_with_coverage(vec![rpa2.clone()], &HashSet::new(), None, 7_000, Some(&cov));
        assert_eq!(out2.devices.len(), 1);
        assert_eq!(out2.devices[0].id, "airpods-ble:6b9988776655");
        assert_eq!(out2.devices[0].connection, ConnectionState::Online);

        // Two simultaneous nearby AirPods Pro broadcasts -> ambiguous ownership -> both stay Unverified!
        let mut neighbor = rpa1;
        neighbor.id = "airpods-ble:7f0011223344".into();
        neighbor.merge_key = Some("airpods-ble:7f0011223344".into());
        let out_crowd = reg.ingest_with_coverage(
            vec![rpa2, neighbor],
            &HashSet::new(),
            None,
            13_000,
            Some(&cov),
        );
        assert_eq!(out_crowd.devices.len(), 2);
        assert!(
            out_crowd
                .devices
                .iter()
                .all(|d| d.connection == ConnectionState::Unverified)
        );
        assert!(out_crowd.alerts.is_empty());
    }

    proptest! {
        #[test]
        fn prop_arbitrate_readings_is_strictly_permutation_invariant(
            specs in prop::collection::vec(
                (0u8..3, 0u8..=100, 40u8..=95, 0u8..3, any::<bool>(), any::<bool>()),
                1..12,
            ),
            rot in 0usize..24,
            rev in any::<bool>(),
        ) {
            let readings: Vec<RawBatteryReading> = specs
                .iter()
                .enumerate()
                .map(|(idx, &(slot, pct, prio, prec_i, online, has_cid))| {
                    let precision = [
                        BatteryPrecision::Estimated,
                        BatteryPrecision::Tiered,
                        BatteryPrecision::Exact,
                    ][prec_i as usize];
                    let mut r = mk_raw(
                        &format!("src:{idx}:slot:{slot}"),
                        pct,
                        ChargingState::Discharging,
                        precision,
                    );
                    r.merge_key = Some(format!("phys:dev-{slot}"));
                    r.source_priority = prio;
                    r.connection = if online {
                        ConnectionState::Online
                    } else {
                        ConnectionState::Sleeping
                    };
                    r.container_id = has_cid.then(|| format!("00000000-0000-0000-0000-{idx:012x}"));
                    r
                })
                .collect();

            let mut permuted = readings.clone();
            let len = permuted.len();
            permuted.rotate_left(rot % len);
            if rev {
                permuted.reverse();
            }

            let base = arbitrate_readings(readings);
            let perm = arbitrate_readings(permuted);
            prop_assert_eq!(base.len(), perm.len());
            for ((k1, a), (k2, b)) in base.iter().zip(perm.iter()) {
                prop_assert_eq!(k1, k2);
                prop_assert_eq!(&a.id, &b.id);
                prop_assert_eq!(a.percent, b.percent);
                prop_assert_eq!(a.precision, b.precision);
                prop_assert_eq!(a.source_priority, b.source_priority);
                prop_assert_eq!(&a.container_id, &b.container_id);
            }
        }
    }
}
