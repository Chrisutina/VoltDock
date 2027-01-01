use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Headphones,
    Earbuds,
    Gamepad,
    Speaker,
    Stylus,
    Phone,
    Laptop,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    HidPlusPlus,
    Rf24G,
    BluetoothClassic,
    BluetoothLe,
    XInput,
    UsbHid,
    Acpi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargingState {
    Discharging,
    Charging,
    Full,
    /// Plugged into AC / external power without active battery charging (e.g. 80% battery conservation).
    ExternalPower,
    Error,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryPrecision {
    Estimated,
    Tiered,
    Exact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Online,
    Sleeping,
    Disconnected,
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataFreshness {
    Live,
    Cached,
    Stale,
}

/// Deadline shared by the scanner, alert dispatcher and HUD fallback timer.
pub const ONLINE_STALE_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockEdge {
    TopCenter,
    TopRight,
    BottomRight,
    LeftRail,
    RightRail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisAlign {
    Start,
    Center,
    End,
}

/// Persisted arbitrary screen placement normalized to the target monitor's `rcWork` work area,
/// paired with the monitor's virtual-screen center so multi-monitor setups restore accurately
/// and fall back safely inside the active monitor if an external display is unplugged.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CustomPosition {
    pub monitor_center_x: i32,
    pub monitor_center_y: i32,
    pub norm_x: f64,
    pub norm_y: f64,
    pub align_x: AxisAlign,
    pub align_y: AxisAlign,
}

/// Persisted monitor center in virtual-screen coordinates for multi-monitor magnetic presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MonitorAnchor {
    pub center_x: i32,
    pub center_y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneKind {
    Desktop,
    Game,
    Cinema,
    Presentation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudVisibility {
    Normal,
    Mini,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    Interactive,
    Ghost,
    TemporaryInteractive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaStatus {
    Idle,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPoint {
    pub ts_ms: u64,
    pub percent: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubBattery {
    pub label: String,
    pub percent: u8,
    pub charging: ChargingState,
}

/// Raw reading produced by a hardware provider before Registry arbitration & analytics.
#[derive(Debug, Clone)]
pub struct RawBatteryReading {
    pub id: String,
    /// Optional physical correlation key (e.g., Windows `ContainerId` GUID or Bluetooth MAC)
    /// used by the Device Registry as the stable canonical device ID across providers.
    pub merge_key: Option<String>,
    /// Optional Windows PnP / Core Audio `ContainerId` GUID for physical audio endpoint matching.
    pub container_id: Option<String>,
    pub name: String,
    pub vendor: String,
    pub kind: DeviceKind,
    pub transport: TransportKind,
    pub protocol_label: String,
    /// Priority rank used when two providers report the same device (higher wins).
    pub source_priority: u8,
    pub percent: u8,
    pub precision: BatteryPrecision,
    pub charging: ChargingState,
    pub connection: ConnectionState,
    pub voltage_mv: Option<u16>,
    pub native_eta_minutes: Option<u32>,
    pub sub_batteries: Option<Vec<SubBattery>>,
    pub source_note: Option<String>,
    /// True when the USB dongle/receiver or BT pairing is still present even if peripheral sleeps.
    pub retain_on_sleep: bool,
    /// True when device is connected/charging but firmware reports no valid percentage (never fake 100%).
    pub telemetry_unavailable: bool,
    /// Optional authentic earlier observation timestamp when preserving a cached percent (e.g. GameSir 0xFF).
    pub preserved_observed_at_ms: Option<u64>,
}

/// Connected wireless peripheral detected by Windows that does not expose a supported battery channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnrecognizedDevice {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub kind: DeviceKind,
    pub transport_label: String,
    pub vid_pid: Option<String>,
    pub connected: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForecastSource {
    #[default]
    None,
    /// Native OS / hardware firmware ETA (e.g. ACPI system battery).
    Native,
    /// Real-time measured multi-step rate from the current active session.
    Live,
    /// Persisted real discharge/charge rate learned from this exact device across restarts.
    Learned,
    /// Cold-start model/category reference prior before enough real drops are observed.
    Reference,
}

/// Enriched device telemetry pushed from the Device Registry to the HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceBattery {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub kind: DeviceKind,
    pub transport: TransportKind,
    pub protocol_label: String,
    pub percent: u8,
    pub precision: BatteryPrecision,
    pub charging: ChargingState,
    pub connection: ConnectionState,
    pub freshness: DataFreshness,
    pub voltage_mv: Option<u16>,
    pub online: bool,
    pub observed_at_ms: u64,
    pub last_seen_ms: u64,
    /// Positive = draining (% per hour), Negative = charging (% per hour). Only populated for `Exact` precision.
    pub drain_rate_per_hour: Option<f32>,
    pub eta_minutes: Option<u32>,
    /// Fast 4-tier display forecast (`minutes`): Native -> Live -> Learned -> Reference prior.
    #[serde(default)]
    pub forecast_eta_minutes: Option<u32>,
    /// Honest provenance of `forecast_eta_minutes` so UI clearly labels Reference vs Learned vs Live.
    #[serde(default)]
    pub forecast_source: ForecastSource,
    /// Signed rate (`%/h`) backing `Learned` forecast when live rate is unavailable (`None` for Reference).
    #[serde(default)]
    pub forecast_rate_per_hour: Option<f32>,
    /// Authoritative confirmed active milliseconds accumulated in the current charging/discharging regime.
    #[serde(default)]
    pub regime_active_ms: u64,
    /// True when connected/charging firmware provides no valid percentage yet.
    #[serde(default)]
    pub telemetry_unavailable: bool,
    pub history: Vec<HistoryPoint>,
    pub sub_batteries: Option<Vec<SubBattery>>,
    pub is_active_audio_output: bool,
    /// One-shot edge flag true on the snapshot where the device transitioned into `Charging`.
    pub just_plugged_in: bool,
    /// One-shot edge flag true on the snapshot where the device transitioned `Charging -> Full`.
    pub just_reached_full: bool,
    pub source_note: Option<String>,
}

/// Three-tier unified alert severity (Notice <= 20%, Urgent <= 10%, Critical <= 5%).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertSeverity {
    Notice,
    Urgent,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LowBatteryAlert {
    pub device_id: String,
    pub device_name: String,
    pub kind: DeviceKind,
    pub percent: u8,
    pub severity: AlertSeverity,
    pub triggered_at_ms: u64,
    pub snoozed_until_ms: Option<u64>,
    /// True once when a new Urgent/Critical tier fires (drives the 8s/6s collapsed alert island).
    pub is_fresh_trigger: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneSnapshot {
    pub scene: SceneKind,
    pub visibility: HudVisibility,
    pub input_mode: InputMode,
    pub media_state: MediaStatus,
    pub fullscreen_on_hud_monitor: bool,
    /// Windows `QUNS_QUIET_TIME` quiet-time flag (not full Win11 Focus/DND parity).
    pub quiet_hours: bool,
    pub foreground_process: String,
    pub manual_ghost: bool,
    pub ghost_available: bool,
    pub alt_peek_enabled: bool,
}

impl Default for SceneSnapshot {
    fn default() -> Self {
        Self {
            scene: SceneKind::Desktop,
            visibility: HudVisibility::Normal,
            input_mode: InputMode::Interactive,
            media_state: MediaStatus::Idle,
            fullscreen_on_hud_monitor: false,
            quiet_hours: false,
            foreground_process: String::new(),
            manual_ghost: false,
            ghost_available: true,
            alt_peek_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaSnapshot {
    pub status: MediaStatus,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app_id: String,
    /// Raw WinRT SMTC `SourceAppUserModelId` preserved for accurate browser/MSIX ownership matching.
    #[serde(default)]
    pub raw_aumid: String,
    pub thumbnail_data_url: Option<String>,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_prev: bool,
    /// Honest WASAPI master render peak amplitude in `[0.0, 1.0]` (0.0 when paused/hidden).
    pub audio_peak: f32,
    /// Default multimedia render endpoint friendly name from Windows Core Audio.
    pub active_output_name: Option<String>,
    /// Default multimedia render endpoint PnP `ContainerId` GUID (for exact peripheral matching).
    pub active_output_container_id: Option<String>,
}

/// Active Windows Core Audio default render endpoint identity.
#[derive(Debug, Clone, Default)]
pub struct ActiveAudioEndpoint {
    pub name: Option<String>,
    pub container_id: Option<String>,
}

impl Default for MediaSnapshot {
    fn default() -> Self {
        Self {
            status: MediaStatus::Idle,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            app_id: String::new(),
            raw_aumid: String::new(),
            thumbnail_data_url: None,
            can_play_pause: false,
            can_next: false,
            can_prev: false,
            audio_peak: 0.0,
            active_output_name: None,
            active_output_container_id: None,
        }
    }
}

/// Progress belongs to a combined scan, not to a partial HID/ACPI snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanStatus {
    Scanning,
    Ready,
    Failed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    #[serde(default)]
    pub legacy_blocks: std::collections::HashMap<String, String>,
    pub seq: u64,
    pub devices: Vec<DeviceBattery>,
    pub unrecognized: Vec<UnrecognizedDevice>,
    /// Authoritative list of currently active alerts (reconciled every scan, Critical -> Urgent -> Notice).
    pub alerts: Vec<LowBatteryAlert>,
    pub scan_duration_ms: u64,
    pub updated_at_ms: u64,
    pub active_audio_output: Option<String>,
}

/// Multi-point desktop backdrop luminance & visual complexity sample around VoltDock's HWND.
/// Drives Layer 4 adaptive tint opacity (6%-22% light / 16%-38% dark) and Layer 7 auto tone switching (< 0.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackdropSnapshot {
    /// Mean Rec. 709 perceived brightness in `[0.0, 1.0]`.
    pub luminance: f32,
    /// Normalized RGB standard deviation in `[0.0, 1.0]` representing background visual clutter.
    pub complexity: f32,
    /// `"dark"` when background luminance < 0.5 (light text on dark glass), `"light"` when >= 0.5.
    pub recommended_tone: String,
    /// Sampled 4-quadrant desktop perimeter colors (`[r, g, b]`) for real desktop glass underlayer.
    pub quad_tl: [u8; 3],
    pub quad_tr: [u8; 3],
    pub quad_bl: [u8; 3],
    pub quad_br: [u8; 3],
}

impl Default for BackdropSnapshot {
    fn default() -> Self {
        Self {
            luminance: 0.16,
            complexity: 0.35,
            recommended_tone: "dark".into(),
            quad_tl: [24, 28, 38],
            quad_tr: [28, 32, 44],
            quad_bl: [18, 22, 30],
            quad_br: [22, 26, 36],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPreferences {
    pub include_system_battery: bool,
    pub low_threshold: u8,
    pub auto_game_mode: bool,
    pub auto_cinema_hide: bool,
    pub alt_peek_enabled: bool,
    pub media_pill_enabled: bool,
    pub experimental_airpods_ble: bool,
    pub alert_sound_enabled: bool,
    /// Physical device identity keys explicitly blocked by the user (synced from frontend).
    #[serde(default)]
    pub blocked_keys: Vec<String>,
    /// The UI owns these aliases. Share them across polling tasks without
    /// duplicating them in the serialized preference file.
    #[serde(skip)]
    pub notification_aliases: std::sync::Arc<std::collections::HashMap<String, String>>,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            include_system_battery: true,
            low_threshold: 20,
            auto_game_mode: true,
            auto_cinema_hide: true,
            alt_peek_enabled: true,
            media_pill_enabled: true,
            experimental_airpods_ble: false,
            alert_sound_enabled: true,
            blocked_keys: Vec::new(),
            notification_aliases: Default::default(),
        }
    }
}

/// Monotonic process-anchored epoch clock (milliseconds):
/// - Anchored once to `SystemTime::now()` at startup so persisted timestamps remain Unix-epoch compatible.
/// - Advances strictly via `Instant::elapsed()` within the process so NTP steps / manual clock backward
///   jumps can NEVER wipe battery regression curves, freeze sparklines, or invert staleness timers.
pub fn now_ms() -> u64 {
    use std::sync::OnceLock;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};
    static ANCHOR: OnceLock<(u64, Instant)> = OnceLock::new();
    let &(base_ms, start) = ANCHOR.get_or_init(|| {
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(1_700_000_000_000);
        (epoch, Instant::now())
    });
    base_ms.saturating_add(start.elapsed().as_millis() as u64)
}

/// Canonical Urgent (<= 10% at default 20%) and Critical (<= 5%) thresholds shared with frontend.
pub fn alert_thresholds(notice_threshold: u8) -> (u8, u8, u8) {
    let notice = notice_threshold.clamp(15, 45);
    let urgent = (notice / 2).clamp(8, 15);
    let critical = (urgent / 2).clamp(4, 7);
    (notice, urgent, critical)
}
