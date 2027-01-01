//! Persistent HUD preferences stored atomically in `%LOCALAPPDATA%\VoltDock\preferences.json`.
//! Implements P0-02 (never silently overwrite on I/O, lock, corrupt, or future-schema errors;
//! keeps `.bak` backup of last valid config) and P1-12 (one-time v2.8 camelCase LocalStorage importer).

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{
    AxisAlign, CustomPosition, DeviceKind, DockEdge, MonitorAnchor, UserPreferences,
};

pub const CURRENT_PREFS_SCHEMA: u32 = 22;
pub const MAX_ALIAS_GRAPHEMES: usize = 36;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Auto,
    Obsidian,
    Porcelain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedGlassTone {
    Dark,
    Light,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<DeviceKind>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedDeviceRecord {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    #[serde(default)]
    pub vid_pid: Option<String>,
    #[serde(alias = "blockedAtMs")]
    pub blocked_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedScannedDevice {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub kind: DeviceKind,
    pub transport_label: String,
    #[serde(default)]
    pub vid_pid: Option<String>,
    pub reason: String,
    #[serde(alias = "addedAtMs")]
    pub added_at_ms: u64,
    #[serde(default)]
    pub last_seen_ms: u64,
    #[serde(default)]
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HudPreferences {
    pub schema_version: u32,
    pub edge: DockEdge,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_position: Option<CustomPosition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_anchor: Option<MonitorAnchor>,
    pub theme: ThemeMode,
    pub low_threshold: u8,
    pub include_system_battery: bool,
    pub auto_game_mode: bool,
    pub auto_cinema_hide: bool,
    pub alt_peek_enabled: bool,
    pub media_pill_enabled: bool,
    pub experimental_airpods_ble: bool,
    pub alert_sound_enabled: bool,
    pub overrides: HashMap<String, DeviceOverride>,
    pub blocked_devices: HashMap<String, BlockedDeviceRecord>,
    pub added_scanned_devices: HashMap<String, TrackedScannedDevice>,
}

impl Default for HudPreferences {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_PREFS_SCHEMA,
            edge: DockEdge::TopCenter,
            custom_position: None,
            monitor_anchor: None,
            theme: ThemeMode::Auto,
            low_threshold: 20,
            include_system_battery: true,
            auto_game_mode: true,
            auto_cinema_hide: true,
            alt_peek_enabled: true,
            media_pill_enabled: true,
            experimental_airpods_ble: false,
            alert_sound_enabled: true,
            overrides: HashMap::new(),
            blocked_devices: HashMap::new(),
            added_scanned_devices: HashMap::new(),
        }
    }
}

/// P1-12: Explicit camelCase schema matching v2.8 WebView LocalStorage (`voltdock:prefs:v2`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyHudPreferencesV22 {
    #[serde(default)]
    pub schema_version: Option<u32>,
    #[serde(default)]
    pub edge: Option<DockEdge>,
    #[serde(default)]
    pub theme: Option<ThemeMode>,
    #[serde(default)]
    pub low_threshold: Option<u8>,
    #[serde(default)]
    pub include_system_battery: Option<bool>,
    #[serde(default)]
    pub auto_game_mode: Option<bool>,
    #[serde(default)]
    pub auto_cinema_hide: Option<bool>,
    #[serde(default)]
    pub alt_peek_enabled: Option<bool>,
    #[serde(default)]
    pub media_pill_enabled: Option<bool>,
    #[serde(default)]
    pub experimental_airpods_ble: Option<bool>,
    #[serde(default)]
    pub alert_sound_enabled: Option<bool>,
    #[serde(default)]
    pub overrides: HashMap<String, DeviceOverride>,
    #[serde(default)]
    pub blocked_devices: HashMap<String, BlockedDeviceRecord>,
    #[serde(default)]
    pub added_scanned_devices: HashMap<String, TrackedScannedDevice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyReason {
    ReadFailed,
    Corrupt,
    FutureSchema,
    BackupRecovered,
}
impl ReadOnlyReason {
    pub fn action(self) -> &'static str {
        match self {
            Self::BackupRecovered => "恢复备份",
            _ => "重新读取",
        }
    }
}

/// Explicit load outcome so I/O/permission/lock/future-schema failures NEVER silently overwrite disk (P0-02).
#[derive(Debug, Clone)]
pub enum PrefsLoadOutcome {
    /// Successfully loaded from existing v3 `preferences.json`.
    Loaded(HudPreferences),
    /// Migrated once from legacy v2.8 storage (safe to persist).
    MigratedFromV2(HudPreferences),
    /// File did not exist yet (fresh install, safe to persist).
    NotFound(HudPreferences),
    /// File existed but could not be safely read or has a newer schema; enter read-only fallback!
    ReadOnlyFallback {
        prefs: HudPreferences,
        reason: ReadOnlyReason,
        message: String,
    },
}

impl PrefsLoadOutcome {
    pub fn into_parts(self) -> (HudPreferences, Option<ReadOnlyReason>, Option<String>, bool) {
        match self {
            Self::Loaded(p) => (p, None, None, false),
            Self::MigratedFromV2(p) => (p, None, None, true),
            Self::NotFound(p) => (p, None, None, false),
            Self::ReadOnlyFallback {
                prefs,
                reason,
                message,
            } => (prefs, Some(reason), Some(message), false),
        }
    }
}

/// Normalizes any device/diagnostic ID to its canonical physical key (ContainerId / MAC / instance).
pub fn canonical_physical_key(id: &str) -> String {
    let lower = id.trim().to_ascii_lowercase();
    for prefix in ["hid-unrec:", "bt-unrec:", "hid-std:", "manual:"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    lower
}

const NATIVE_PROVIDER_VID_PIDS: &[&str] = &[
    "3537:103E", // GameSir Super Nova / T4NPro 2.4G Dongle
    "3537:100E", // GameSir Super Nova USB
    "046D:C543", // Logitech Lightspeed Receiver
    "046D:C547", // Logitech Lightspeed Receiver
    "046D:C548", // Logitech Bolt Receiver
    "046D:C52B", // Logitech Unifying Receiver
    "3151:5055", // VGN Neon75 Extreme 2.4G Receiver
];

pub fn is_native_provider_vid_pid(vid_pid: Option<&str>) -> bool {
    let Some(vp) = vid_pid else {
        return false;
    };
    let upper = vp.trim().to_ascii_uppercase();
    NATIVE_PROVIDER_VID_PIDS.iter().any(|&known| known == upper)
}

impl HudPreferences {
    pub fn sanitize(&mut self) {
        if self.schema_version < 21 && self.theme == ThemeMode::Obsidian {
            self.theme = ThemeMode::Auto;
        }
        self.schema_version = CURRENT_PREFS_SCHEMA;
        self.low_threshold = self.low_threshold.clamp(15, 45);
        self.custom_position = self.custom_position.and_then(|mut pos| {
            if !pos.norm_x.is_finite() || !pos.norm_y.is_finite() {
                None
            } else {
                pos.norm_x = pos.norm_x.clamp(0.0, 1.0);
                pos.norm_y = pos.norm_y.clamp(0.0, 1.0);
                Some(pos)
            }
        });

        // Normalize blocked & tracked map keys to canonical physical keys
        let old_blocked = std::mem::take(&mut self.blocked_devices);
        for (k, v) in old_blocked {
            let ck = canonical_physical_key(&k);
            if !ck.is_empty() {
                self.blocked_devices.insert(ck, v);
            }
        }
        let old_added = std::mem::take(&mut self.added_scanned_devices);
        for (k, mut rec) in old_added {
            if rec.kind == DeviceKind::Phone || is_native_provider_vid_pid(rec.vid_pid.as_deref()) {
                continue;
            }
            if rec.last_seen_ms == 0 {
                rec.last_seen_ms = rec.added_at_ms;
            }
            let ck = canonical_physical_key(&k);
            if !ck.is_empty() {
                self.added_scanned_devices.insert(ck, rec);
            }
        }
    }

    pub fn to_backend_prefs(&self) -> UserPreferences {
        let mut blocked_keys: Vec<String> = self
            .blocked_devices
            .keys()
            .map(|k| canonical_physical_key(k))
            .collect();
        blocked_keys.sort();
        blocked_keys.dedup();
        UserPreferences {
            include_system_battery: self.include_system_battery,
            low_threshold: self.low_threshold,
            auto_game_mode: self.auto_game_mode,
            auto_cinema_hide: self.auto_cinema_hide,
            alt_peek_enabled: self.alt_peek_enabled,
            media_pill_enabled: self.media_pill_enabled,
            experimental_airpods_ble: self.experimental_airpods_ble,
            alert_sound_enabled: self.alert_sound_enabled,
            blocked_keys,
            notification_aliases: std::sync::Arc::new(
                self.overrides
                    .iter()
                    .filter_map(|(id, entry)| {
                        let alias = entry.alias.as_deref()?.trim();
                        (!alias.is_empty()).then(|| (id.clone(), alias.to_string()))
                    })
                    .collect(),
            ),
        }
    }

    pub fn is_blocked(&self, id: &str) -> bool {
        let key = canonical_physical_key(id);
        self.blocked_devices.contains_key(&key)
    }

    pub fn is_blocked_with_legacy(
        &self,
        id: &str,
        legacy_blocks: &HashMap<String, String>,
    ) -> bool {
        if self.is_blocked(id) {
            return true;
        }
        if let Some(legacy_key) = legacy_blocks.get(id)
            && self.is_blocked(legacy_key)
        {
            return true;
        }
        false
    }

    /// Resolves the directional anchor edge used for entrance motion and flex alignment,
    /// adapting naturally when VoltDock is parked at a free custom position.
    pub fn effective_anchor_edge(&self) -> DockEdge {
        let Some(pos) = self.custom_position else {
            return self.edge;
        };
        if crate::telemetry_ui::is_vertical_edge(self.edge) {
            if pos.align_x == AxisAlign::End {
                DockEdge::RightRail
            } else {
                DockEdge::LeftRail
            }
        } else {
            match (pos.align_y, pos.align_x) {
                (AxisAlign::End, _) => DockEdge::BottomRight,
                (_, AxisAlign::End) => DockEdge::TopRight,
                _ => DockEdge::TopCenter,
            }
        }
    }

    pub fn placement_spec(&self) -> crate::window_ctrl::PlacementSpec {
        match self.custom_position {
            Some(pos) => crate::window_ctrl::PlacementSpec::Custom(pos),
            None => crate::window_ctrl::PlacementSpec::Magnetic {
                edge: self.edge,
                monitor: self.monitor_anchor,
            },
        }
    }
}

pub fn import_legacy_v2_json(raw_json: &str) -> Result<HudPreferences, String> {
    let legacy: LegacyHudPreferencesV22 =
        serde_json::from_str(raw_json).map_err(|e| format!("旧版 v2 配置解析失败: {e}"))?;
    let mut prefs = HudPreferences::default();
    if let Some(ver) = legacy.schema_version {
        prefs.schema_version = ver;
    }
    if let Some(edge) = legacy.edge {
        prefs.edge = edge;
    }
    if let Some(theme) = legacy.theme {
        prefs.theme = theme;
    }
    if let Some(th) = legacy.low_threshold {
        prefs.low_threshold = th;
    }
    if let Some(v) = legacy.include_system_battery {
        prefs.include_system_battery = v;
    }
    if let Some(v) = legacy.auto_game_mode {
        prefs.auto_game_mode = v;
    }
    if let Some(v) = legacy.auto_cinema_hide {
        prefs.auto_cinema_hide = v;
    }
    if let Some(v) = legacy.alt_peek_enabled {
        prefs.alt_peek_enabled = v;
    }
    if let Some(v) = legacy.media_pill_enabled {
        prefs.media_pill_enabled = v;
    }
    if let Some(v) = legacy.experimental_airpods_ble {
        prefs.experimental_airpods_ble = v;
    }
    if let Some(v) = legacy.alert_sound_enabled {
        prefs.alert_sound_enabled = v;
    }
    prefs.overrides = legacy.overrides;
    prefs.blocked_devices = legacy.blocked_devices;
    prefs.added_scanned_devices = legacy.added_scanned_devices;
    prefs.sanitize();
    Ok(prefs)
}

/// Scans read-only WebView2 LevelDB files for the latest JSON object stored under `voltdock:prefs:v2`.
fn extract_v2_json_from_bytes(bytes: &[u8]) -> Option<String> {
    let needle = b"voltdock:prefs:v2";
    let mut last_match = None;
    let mut pos = 0;
    while pos + needle.len() < bytes.len() {
        if let Some(rel) = bytes[pos..].windows(needle.len()).position(|w| w == needle) {
            let start = pos + rel + needle.len();
            // Search forward within 64 bytes for '{' (UTF-8) or "{\0" (UTF-16LE)
            let scan_end = (start + 64).min(bytes.len());
            if let Some(brace_rel) = bytes[start..scan_end].iter().position(|&b| b == b'{') {
                let json_start = start + brace_rel;
                // Check UTF-16LE vs UTF-8
                if json_start + 1 < bytes.len() && bytes[json_start + 1] == 0 {
                    // Decode UTF-16LE balanced JSON object
                    let mut u16s = Vec::new();
                    let mut depth = 0i32;
                    let mut in_str = false;
                    let mut esc = false;
                    let mut idx = json_start;
                    while idx + 1 < bytes.len() && u16s.len() < 128_000 {
                        let unit = u16::from_le_bytes([bytes[idx], bytes[idx + 1]]);
                        idx += 2;
                        u16s.push(unit);
                        if in_str {
                            if esc {
                                esc = false;
                            } else if unit == b'\\' as u16 {
                                esc = true;
                            } else if unit == b'"' as u16 {
                                in_str = false;
                            }
                        } else if unit == b'"' as u16 {
                            in_str = true;
                        } else if unit == b'{' as u16 {
                            depth += 1;
                        } else if unit == b'}' as u16 {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    if depth == 0
                        && let Ok(s) = String::from_utf16(&u16s)
                        && s.contains("schemaVersion")
                    {
                        last_match = Some(s);
                    }
                } else {
                    // Decode UTF-8 balanced JSON object
                    let mut depth = 0i32;
                    let mut in_str = false;
                    let mut esc = false;
                    let mut end = json_start;
                    let limit = (json_start + 256_000).min(bytes.len());
                    while end < limit {
                        let b = bytes[end];
                        end += 1;
                        if in_str {
                            if esc {
                                esc = false;
                            } else if b == b'\\' {
                                esc = true;
                            } else if b == b'"' {
                                in_str = false;
                            }
                        } else if b == b'"' {
                            in_str = true;
                        } else if b == b'{' {
                            depth += 1;
                        } else if b == b'}' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    if depth == 0
                        && let Ok(s) = std::str::from_utf8(&bytes[json_start..end])
                        && s.contains("schemaVersion")
                    {
                        last_match = Some(s.to_string());
                    }
                }
            }
            pos = start;
        } else {
            break;
        }
    }
    last_match
}

fn try_probe_legacy_v2_preferences() -> Option<HudPreferences> {
    // 1. Explicit drop-in file `%LOCALAPPDATA%\VoltDock\legacy_prefs.json`
    if let Some(dir) = app_data_dir() {
        let drop_in = dir.join("legacy_prefs.json");
        if let Ok(raw) = std::fs::read_to_string(&drop_in)
            && let Ok(p) = import_legacy_v2_json(&raw)
        {
            return Some(p);
        }
    }

    // 2. Read-only scan of old Tauri WebView2 LocalStorage (`%LOCALAPPDATA%\io.voltdock.hud\EBWebView\Default\Local Storage\leveldb`)
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)?;
    let ldb_dir = base
        .join("io.voltdock.hud")
        .join("EBWebView")
        .join("Default")
        .join("Local Storage")
        .join("leveldb");
    let entries = std::fs::read_dir(&ldb_dir).ok()?;
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| matches!(p.extension().and_then(|s| s.to_str()), Some("log" | "ldb")))
        .filter_map(|p| {
            let mtime = std::fs::metadata(&p).ok()?.modified().ok()?;
            Some((mtime, p))
        })
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    for (_, path) in files.into_iter().take(6) {
        if let Ok(bytes) = std::fs::read(&path)
            && let Some(json) = extract_v2_json_from_bytes(&bytes)
            && let Ok(p) = import_legacy_v2_json(&json)
        {
            return Some(p);
        }
    }
    None
}

pub fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .map(|base| base.join("VoltDock"))
}

pub fn preferences_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("preferences.json"))
}

pub fn load_preferences() -> PrefsLoadOutcome {
    let Some(path) = preferences_path() else {
        return PrefsLoadOutcome::ReadOnlyFallback {
            prefs: HudPreferences::default(),
            reason: ReadOnlyReason::ReadFailed,
            message: "无法定位本地应用数据目录，已进入只读默认模式".into(),
        };
    };
    let outcome = load_preferences_from_path(&path);
    if matches!(outcome, PrefsLoadOutcome::NotFound(_))
        && let Some(migrated) = try_probe_legacy_v2_preferences()
    {
        return PrefsLoadOutcome::MigratedFromV2(migrated);
    }
    outcome
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    name.into()
}

fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn decode(bytes: &[u8]) -> Result<HudPreferences, ReadOnlyReason> {
    use ReadOnlyReason::*;
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| Corrupt)?;
    if !value.is_object() {
        return Err(Corrupt);
    }
    if let Some(version) = value.get("schema_version") {
        if version.as_u64().ok_or(Corrupt)? > u64::from(CURRENT_PREFS_SCHEMA) {
            return Err(FutureSchema);
        }
    } else if value.get("low_threshold").is_none() && value.get("edge").is_none() {
        return Err(Corrupt);
    }
    let mut prefs: HudPreferences = serde_json::from_slice(bytes).map_err(|_| Corrupt)?;
    prefs.sanitize();
    Ok(prefs)
}

pub fn load_preferences_from_path(path: &Path) -> PrefsLoadOutcome {
    use ReadOnlyReason::*;
    let fallback = |reason, message| PrefsLoadOutcome::ReadOnlyFallback {
        prefs: HudPreferences::default(),
        reason,
        message,
    };
    let primary = match read_optional(path) {
        Ok(bytes) => bytes,
        Err(e) => return fallback(ReadFailed, format!("偏好文件读取受阻（只读）: {e}")),
    };
    if let Some(bytes) = &primary {
        match decode(bytes) {
            Ok(prefs) => return PrefsLoadOutcome::Loaded(prefs),
            Err(FutureSchema) => {
                return fallback(FutureSchema, "偏好格式版本过高，已禁止降级保存".into());
            }
            Err(_) => {}
        }
    }
    match read_optional(&backup_path(path)) {
        Ok(None) if primary.is_none() => PrefsLoadOutcome::NotFound(HudPreferences::default()),
        Err(e) => fallback(ReadFailed, format!("偏好备份读取受阻（只读）: {e}")),
        Ok(Some(bytes)) => match decode(&bytes) {
            Ok(prefs) => PrefsLoadOutcome::ReadOnlyFallback {
                prefs,
                reason: BackupRecovered,
                message: "主配置损坏或缺失，当前为只读预览。恢复将重新载入备份，放弃临时修改。"
                    .into(),
            },
            Err(FutureSchema) => fallback(FutureSchema, "备份格式版本过高，禁止覆盖".into()),
            _ => fallback(Corrupt, "配置与备份均损坏，请修复文件后重新读取".into()),
        },
        Ok(None) => fallback(Corrupt, "配置损坏且无备份，请修复文件后重新读取".into()),
    }
}

fn verified_temp(path: &Path, bytes: &[u8]) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::{Error, Write};
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    let check = std::fs::read(tmp.path())?;
    if check != bytes || decode(&check).is_err() {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "配置临时文件回读校验失败",
        ));
    }
    Ok(tmp)
}

fn ensure_unchanged(path: &Path, before: Option<&[u8]>) -> std::io::Result<()> {
    if read_optional(path)?.as_deref() != before {
        return Err(std::io::Error::other("文件已变化，请重新读取"));
    }
    Ok(())
}

/// Only explicit recovery may replace a corrupt primary. Never rotate the backup here.
fn restore_at(path: &Path) -> std::io::Result<HudPreferences> {
    let primary = read_optional(path)?;
    if let Some(bytes) = &primary
        && !matches!(decode(bytes), Err(ReadOnlyReason::Corrupt))
    {
        return Err(std::io::Error::other("主配置已变化，请重新读取"));
    }
    let bak = backup_path(path);
    let bytes = std::fs::read(&bak)?;
    let prefs = decode(&bytes).map_err(|_| std::io::Error::other("备份失效，请重新读取"))?;
    let tmp = verified_temp(path, &bytes)?;
    ensure_unchanged(&bak, Some(&bytes))?;
    ensure_unchanged(path, primary.as_deref())?;
    if primary.is_some() {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    Ok(prefs)
}

pub fn restore_preferences() -> Result<HudPreferences, String> {
    let path = preferences_path().ok_or("无法定位配置目录")?;
    restore_at(&path).map_err(|e| format!("恢复备份失败: {e}"))
}

pub fn save_preferences(prefs: &HudPreferences) -> Result<(), String> {
    let path = preferences_path().ok_or("无法定位配置目录")?;
    save_preferences_to_path(&path, prefs).map_err(|e| format!("保存配置失败: {e}"))
}

fn persist_temp_with_retry(
    mut tmp: tempfile::NamedTempFile,
    dest: &Path,
    noclobber: bool,
) -> std::io::Result<()> {
    for delay_ms in [15u64, 40, 0] {
        let res = if noclobber {
            tmp.persist_noclobber(dest)
        } else {
            tmp.persist(dest)
        };
        match res {
            Ok(_) => return Ok(()),
            Err(err)
                if delay_ms > 0
                    && !noclobber
                    && err.error.kind() == ErrorKind::PermissionDenied =>
            {
                tmp = err.file;
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err.error),
        }
    }
    Ok(())
}

pub fn save_preferences_to_path(path: &Path, prefs: &HudPreferences) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(prefs)?;
    let tmp = verified_temp(path, &bytes)?;
    let bak = backup_path(path);
    if let Some(old) = read_optional(path)? {
        // Rotate only the exact bytes we validated.
        let backup = verified_temp(path, &old)?;
        if let Some(existing) = read_optional(&bak)?
            && matches!(decode(&existing), Err(ReadOnlyReason::FutureSchema))
        {
            return Err(std::io::Error::other("备份格式版本过高，禁止覆盖"));
        }
        ensure_unchanged(path, Some(&old))?;
        persist_temp_with_retry(backup, &bak, false)?;
        ensure_unchanged(path, Some(&old))?;
        persist_temp_with_retry(tmp, path, false)?;
    } else {
        if read_optional(&bak)?.is_some() {
            return Err(std::io::Error::other("主配置缺失，已有备份，请重新读取"));
        }
        persist_temp_with_retry(tmp, path, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::now_ms;

    #[test]
    fn canonical_physical_key_strips_known_prefixes() {
        assert_eq!(canonical_physical_key("bt-unrec:AA:BB:CC"), "aa:bb:cc");
        assert_eq!(canonical_physical_key("hid-std:{GUID-1}"), "{guid-1}");
        assert_eq!(canonical_physical_key("  manual:Foo  "), "foo");
    }

    #[test]
    fn legacy_autostart_snapshot_is_ignored_without_losing_other_preferences() {
        let json = br#"{"schema_version":22,"launch_at_startup":true,"low_threshold":30,"auto_game_mode":false}"#;
        let prefs = decode(json).unwrap();
        assert_eq!(prefs.low_threshold, 30);
        assert!(!prefs.auto_game_mode);
        assert!(
            serde_json::to_value(&prefs)
                .unwrap()
                .get("launch_at_startup")
                .is_none()
        );
    }

    #[test]
    fn preferences_round_trip_and_sanitize() {
        let dir = std::env::temp_dir().join(format!(
            "voltdock-prefs-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let path = dir.join("preferences.json");
        let mut p = HudPreferences {
            low_threshold: 99,
            edge: DockEdge::RightRail,
            custom_position: Some(CustomPosition {
                monitor_center_x: 2880,
                monitor_center_y: 720,
                norm_x: 1.25,
                norm_y: -0.2,
                align_x: AxisAlign::End,
                align_y: AxisAlign::Start,
            }),
            monitor_anchor: Some(MonitorAnchor {
                center_x: 2880,
                center_y: 720,
            }),
            ..Default::default()
        };
        p.added_scanned_devices.insert(
            "phone1".into(),
            TrackedScannedDevice {
                id: "phone1".into(),
                name: "iPhone".into(),
                vendor: "Apple".into(),
                kind: DeviceKind::Phone,
                transport_label: "Bluetooth".into(),
                vid_pid: None,
                reason: "phone".into(),
                added_at_ms: 1,
                last_seen_ms: 1,
                connected: true,
            },
        );
        save_preferences_to_path(&path, &p).unwrap();
        let (loaded, ro, err, _) = load_preferences_from_path(&path).into_parts();
        assert!(ro.is_none() && err.is_none());
        assert_eq!(loaded.low_threshold, 45);
        assert_eq!(loaded.edge, DockEdge::RightRail);
        let cp = loaded.custom_position.expect("custom position persisted");
        assert_eq!(cp.monitor_center_x, 2880);
        assert_eq!(cp.norm_x, 1.0);
        assert_eq!(cp.norm_y, 0.0);
        assert_eq!(
            loaded.monitor_anchor,
            Some(MonitorAnchor {
                center_x: 2880,
                center_y: 720,
            })
        );
        assert!(loaded.added_scanned_devices.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p0_02_corrupt_and_future_schema_enter_readonly_and_preserve_file() {
        let dir = std::env::temp_dir().join(format!(
            "voltdock-prefs-ro-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("preferences.json");

        // Future schema must not be downgraded
        std::fs::write(&path, r#"{"schema_version": 999, "low_threshold": 30}"#).unwrap();
        assert!(matches!(
            load_preferences_from_path(&path),
            PrefsLoadOutcome::ReadOnlyFallback { .. }
        ));

        // Corrupt JSON must enter ReadOnlyFallback without deleting original file
        std::fs::write(&path, "{broken json").unwrap();
        assert!(matches!(
            load_preferences_from_path(&path),
            PrefsLoadOutcome::ReadOnlyFallback { .. }
        ));
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p1_12_legacy_v2_camelcase_json_imports_cleanly() {
        let legacy = r#"{
            "schemaVersion": 22,
            "edge": "bottom_right",
            "theme": "porcelain",
            "lowThreshold": 25,
            "includeSystemBattery": false,
            "blockedDevices": {
                "bt-unrec:AA:BB:CC": {
                    "id": "bt-unrec:AA:BB:CC",
                    "name": "Old Speaker",
                    "kind": "speaker",
                    "blockedAtMs": 123456
                }
            },
            "overrides": {
                "mouse-1": { "alias": "主力鼠标", "pinned": true }
            }
        }"#;
        let p = import_legacy_v2_json(legacy).unwrap();
        assert_eq!(p.edge, DockEdge::BottomRight);
        assert_eq!(p.theme, ThemeMode::Porcelain);
        assert_eq!(p.low_threshold, 25);
        assert!(!p.include_system_battery);
        assert!(p.is_blocked("aa:bb:cc"));
        assert_eq!(
            p.overrides.get("mouse-1").and_then(|o| o.alias.as_deref()),
            Some("主力鼠标")
        );

        // Also test raw leveldb byte extraction
        let mut blob = b"prefix\x00voltdock:prefs:v2\x01".to_vec();
        blob.extend_from_slice(legacy.as_bytes());
        blob.extend_from_slice(b"\x00trailing");
        let extracted = extract_v2_json_from_bytes(&blob).unwrap();
        let p2 = import_legacy_v2_json(&extracted).unwrap();
        assert_eq!(p2.low_threshold, 25);
    }
}
