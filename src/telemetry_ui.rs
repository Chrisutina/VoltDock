//! Pure-Rust UI telemetry logic, 4-tier battery palette, Apple Liquid Glass optical recipe,
//! WCAG 2.1 color-inverted ink computation, compact pill selection, and tight HWND sizing.
//! 1:1 port of the original `telemetry.ts` and `liquid-glass.ts` with full unit & proptest coverage.

use std::collections::HashMap;

use crate::model::{
    AlertSeverity, BatteryPrecision, ChargingState, ConnectionState, DataFreshness, DeviceBattery,
    DeviceKind, DockEdge, ForecastSource, HudVisibility, LowBatteryAlert, SceneKind,
};
use crate::prefs::{DeviceOverride, ResolvedGlassTone, ThemeMode};

pub const GLASS_LUMINANCE_THRESHOLD: f32 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthTier {
    Good,
    Warn,
    Crit,
    Charge,
    Ext,
    Sleep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlertThresholds {
    pub notice: u8,
    pub urgent: u8,
    pub critical: u8,
}

/// Canonical 3-tier thresholds matching `DeviceRegistry`.
pub fn get_alert_thresholds(notice_threshold: u8) -> AlertThresholds {
    let (notice, urgent, critical) = crate::model::alert_thresholds(notice_threshold);
    AlertThresholds {
        notice,
        urgent,
        critical,
    }
}

/// A connected BLE endpoint can outlive its last battery read. Short poll-cache
/// hits are still actionable; expired samples are historical only.
pub fn has_current_power(device: &DeviceBattery) -> bool {
    device.online
        && device.connection == ConnectionState::Online
        && device.freshness != DataFreshness::Stale
}

pub fn has_stale_reading(device: &DeviceBattery) -> bool {
    device.connection == ConnectionState::Online
        && !device.telemetry_unavailable
        && device.freshness == DataFreshness::Stale
}

pub fn is_live_charging(device: &DeviceBattery) -> bool {
    // SAPJoy 0xFF is a new charge observation even when no new percentage
    // is available. Keep the bolt, but don't promote the saved % to live.
    let charge_only = device.id.starts_with("gamesir-mac:")
        && device.online
        && device.connection == ConnectionState::Online
        && (device.telemetry_unavailable || device.last_seen_ms > device.observed_at_ms);
    device.charging == ChargingState::Charging && (has_current_power(device) || charge_only)
}

/// The expanded deck shows the timestamp alongside historical readings.
/// Compact surfaces have no room for that context, so avoid a misleading number.
pub fn compact_battery_text(device: &DeviceBattery, with_unit: bool) -> String {
    if device.telemetry_unavailable || has_stale_reading(device) {
        "--".into()
    } else if with_unit {
        format!("{}%", device.percent)
    } else {
        device.percent.to_string()
    }
}

pub fn can_warn_low_battery(device: &DeviceBattery) -> bool {
    has_current_power(device)
        && !device.telemetry_unavailable
        && matches!(
            device.charging,
            ChargingState::Discharging | ChargingState::Unknown
        )
}

pub fn device_health_tier(device: &DeviceBattery, low_threshold: u8) -> HealthTier {
    if device.telemetry_unavailable || !has_current_power(device) {
        return HealthTier::Sleep;
    }
    get_health_tier(
        device.percent,
        device.charging,
        low_threshold,
        device.connection,
    )
}

pub fn get_health_tier(
    percent: u8,
    charging: ChargingState,
    low_threshold: u8,
    connection: ConnectionState,
) -> HealthTier {
    // P1-18: Sleeping, Disconnected, AND Unverified all render in calm muted gray tier!
    if matches!(
        connection,
        ConnectionState::Sleeping | ConnectionState::Disconnected | ConnectionState::Unverified
    ) {
        return HealthTier::Sleep;
    }
    if charging == ChargingState::Charging {
        return HealthTier::Charge;
    }
    if charging == ChargingState::ExternalPower {
        return HealthTier::Ext;
    }
    let clamped = percent.min(100);
    let th = get_alert_thresholds(low_threshold);
    if clamped <= th.urgent {
        HealthTier::Crit
    } else if clamped <= th.notice {
        HealthTier::Warn
    } else {
        HealthTier::Good
    }
}

/// Discrete 4-tier battery color (NO rainbow gradient inside a bar):
/// - <= 20%: Red
/// - 21..49%: Yellow
/// - 50..79%: Blue
/// - 80..100%: Green
pub fn battery_tier_color_u32(percent: u8, dark_ink: bool) -> u32 {
    let p = percent.min(100);
    if dark_ink {
        if p <= 20 {
            0xE02438
        } else if p < 50 {
            0xD49200
        } else if p < 80 {
            0x1674E8
        } else {
            0x0FA95C
        }
    } else if p <= 20 {
        0xFF4D5A
    } else if p < 50 {
        0xF5C438
    } else if p < 80 {
        0x3B9EFF
    } else {
        0x2EE58A
    }
}

pub fn format_eta(
    minutes: Option<u32>,
    charging: ChargingState,
    precision: BatteryPrecision,
    connection: ConnectionState,
    percent: u8,
    observed_span_ms: u64,
) -> String {
    format_forecast_eta(
        minutes,
        if minutes.is_some() {
            ForecastSource::Live
        } else {
            ForecastSource::None
        },
        charging,
        precision,
        connection,
        percent,
        observed_span_ms,
    )
}

pub fn format_forecast_eta(
    minutes: Option<u32>,
    source: ForecastSource,
    charging: ChargingState,
    precision: BatteryPrecision,
    connection: ConnectionState,
    percent: u8,
    observed_span_ms: u64,
) -> String {
    if connection == ConnectionState::Sleeping {
        return "休眠缓存".into();
    }
    if connection != ConnectionState::Online {
        return "连接未确认".into();
    }
    if charging == ChargingState::Error {
        return "状态异常".into();
    }
    if charging == ChargingState::Full {
        return "已充满".into();
    }
    if charging == ChargingState::ExternalPower {
        return "外接供电".into();
    }
    if precision != BatteryPrecision::Exact {
        return if precision == BatteryPrecision::Tiered {
            "档位电量".into()
        } else {
            "估算电量".into()
        };
    }
    let Some(raw_mins) = minutes.filter(|&m| m > 0) else {
        if charging == ChargingState::Charging && percent < 100 {
            return "充电学习中…".into();
        }
        if percent >= 100 {
            return "满电状态".into();
        }
        if observed_span_ms >= 120_000 {
            return "续航待确认".into();
        }
        return "续航学习中…".into();
    };
    if charging == ChargingState::Charging && percent >= 100 {
        return "满电状态".into();
    }
    let step = if raw_mins >= 360 {
        30
    } else if raw_mins >= 20 {
        5
    } else {
        1
    };
    let rounded = (((raw_mins as f64) / step as f64).round() as u32 * step).max(1);
    let hrs = rounded / 60;
    let mins = rounded % 60;
    let prefix = match (charging == ChargingState::Charging, source) {
        (true, ForecastSource::Reference) => "参考充满约 ",
        (true, ForecastSource::Learned) => "预计充满约 ",
        (true, _) => "充满约 ",
        (false, ForecastSource::Reference) => "参考续航约 ",
        (false, ForecastSource::Learned) => "预计续航约 ",
        (false, _) => "续航约 ",
    };
    if hrs >= 48 {
        format!("{prefix}{}天", (hrs as f64 / 24.0).round() as u32)
    } else if hrs > 0 {
        if mins > 0 {
            format!("{prefix}{hrs}h {mins}m")
        } else {
            format!("{prefix}{hrs}h")
        }
    } else {
        format!("{prefix}{mins}m")
    }
}

pub fn format_relative_age(observed_at_ms: u64, now_ms: u64) -> String {
    let diff_sec = now_ms.saturating_sub(observed_at_ms) / 1000;
    if diff_sec < 60 {
        return "刚刚".into();
    }
    let mins = diff_sec / 60;
    if mins < 60 {
        return format!("{mins} 分钟前");
    }
    format!("{} 小时前", mins / 60)
}

pub fn format_drain_rate(rate: Option<f32>) -> Option<String> {
    let r = rate?;
    if !r.is_finite() || r.abs() < 0.1 {
        return None;
    }
    if r > 0.0 {
        Some(format!("-{:.1}%/h", r))
    } else {
        Some(format!("+{:.1}%/h", r.abs()))
    }
}

pub fn format_voltage(mv: Option<u16>) -> Option<String> {
    let v = mv?;
    if !(1000..=20000).contains(&v) {
        return None;
    }
    Some(format!("{:.2}V", v as f32 / 1000.0))
}

pub fn precision_label(precision: BatteryPrecision) -> &'static str {
    match precision {
        BatteryPrecision::Exact => "精确",
        BatteryPrecision::Tiered => "档位",
        BatteryPrecision::Estimated => "估算",
    }
}

pub fn scene_label(scene: SceneKind) -> &'static str {
    match scene {
        SceneKind::Desktop => "桌面",
        SceneKind::Game => "游戏模式",
        SceneKind::Cinema => "影院全屏",
        SceneKind::Presentation => "演示模式",
    }
}

pub fn kind_label(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Mouse => "无线鼠标",
        DeviceKind::Keyboard => "无线键盘",
        DeviceKind::Headphones => "头戴耳机",
        DeviceKind::Earbuds => "真无线耳机",
        DeviceKind::Gamepad => "无线手柄",
        DeviceKind::Speaker => "蓝牙音响",
        DeviceKind::Stylus => "手写笔",
        DeviceKind::Phone => "移动设备",
        DeviceKind::Laptop => "本机电池",
        DeviceKind::Other => "无线外设",
    }
}

pub fn kind_short_label(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Mouse => "鼠标",
        DeviceKind::Keyboard => "键盘",
        DeviceKind::Headphones => "头戴",
        DeviceKind::Earbuds => "真无线",
        DeviceKind::Gamepad => "手柄",
        DeviceKind::Speaker => "音响",
        DeviceKind::Stylus => "手写笔",
        DeviceKind::Phone => "手机",
        DeviceKind::Laptop => "本机",
        DeviceKind::Other => "其他",
    }
}

pub const ALL_DEVICE_KINDS: [DeviceKind; 10] = [
    DeviceKind::Mouse,
    DeviceKind::Keyboard,
    DeviceKind::Headphones,
    DeviceKind::Earbuds,
    DeviceKind::Gamepad,
    DeviceKind::Speaker,
    DeviceKind::Stylus,
    DeviceKind::Phone,
    DeviceKind::Laptop,
    DeviceKind::Other,
];

pub const ALL_DOCK_EDGES: [DockEdge; 5] = [
    DockEdge::TopCenter,
    DockEdge::TopRight,
    DockEdge::BottomRight,
    DockEdge::LeftRail,
    DockEdge::RightRail,
];

pub fn edge_label(edge: DockEdge) -> &'static str {
    match edge {
        DockEdge::TopCenter => "顶中灵动",
        DockEdge::TopRight => "右上悬浮",
        DockEdge::BottomRight => "右下托盘",
        DockEdge::LeftRail => "左侧竖轨",
        DockEdge::RightRail => "右侧竖轨",
    }
}

pub fn is_vertical_edge(edge: DockEdge) -> bool {
    matches!(edge, DockEdge::LeftRail | DockEdge::RightRail)
}

#[derive(Debug, Clone)]
pub struct ResolvedDevice {
    pub device: DeviceBattery,
    pub pinned: bool,
    pub hidden: bool,
}

pub fn resolve_device(
    device: &DeviceBattery,
    overrides: &HashMap<String, DeviceOverride>,
) -> ResolvedDevice {
    let mut d = device.clone();
    let mut pinned = false;
    let mut hidden = false;
    if let Some(ov) = overrides.get(&device.id) {
        if let Some(ref alias) = ov.alias {
            let trimmed = alias.trim();
            if !trimmed.is_empty() {
                d.name = trimmed.to_string();
            }
        }
        if let Some(k) = ov.kind {
            d.kind = k;
        }
        pinned = ov.pinned;
        hidden = ov.hidden;
    }
    ResolvedDevice {
        device: d,
        pinned,
        hidden,
    }
}

#[derive(Debug, Clone, Default)]
pub struct CompactSelection {
    pub visible: Vec<ResolvedDevice>,
    pub overflow: usize,
}

/// Selects up to `limit` devices for the compact pill (default 3).
/// Critical (rank 2) strictly outranks Urgent (rank 1) so a 1% Critical device NEVER gets crowded out!
pub fn select_compact_devices(
    devices: &[DeviceBattery],
    overrides: &HashMap<String, DeviceOverride>,
    low_threshold: u8,
    limit: usize,
) -> CompactSelection {
    let mut resolved: Vec<ResolvedDevice> = devices
        .iter()
        .map(|d| resolve_device(d, overrides))
        .filter(|r| !r.hidden)
        .collect();

    let th = get_alert_thresholds(low_threshold);
    let urgency_rank = |d: &DeviceBattery| -> u8 {
        if !can_warn_low_battery(d) {
            return 0;
        }
        if d.percent <= th.critical {
            2
        } else if d.percent <= th.urgent {
            1
        } else {
            0
        }
    };
    let tier_score = |t: HealthTier| -> u8 {
        match t {
            HealthTier::Crit => 3,
            HealthTier::Warn => 2,
            HealthTier::Charge => 1,
            _ => 0,
        }
    };

    resolved.sort_by(|a, b| {
        let au = urgency_rank(&a.device);
        let bu = urgency_rank(&b.device);
        bu.cmp(&au)
            .then_with(|| {
                a.device
                    .telemetry_unavailable
                    .cmp(&b.device.telemetry_unavailable)
            })
            .then_with(|| has_stale_reading(&a.device).cmp(&has_stale_reading(&b.device)))
            .then_with(|| b.pinned.cmp(&a.pinned))
            .then_with(|| b.device.online.cmp(&a.device.online))
            .then_with(|| {
                let at = device_health_tier(&a.device, low_threshold);
                let bt = device_health_tier(&b.device, low_threshold);
                tier_score(bt).cmp(&tier_score(at))
            })
    });

    let capped = limit.max(1);
    let overflow = resolved.len().saturating_sub(capped);
    resolved.truncate(capped);
    CompactSelection {
        visible: resolved,
        overflow,
    }
}

pub fn severity_rank(s: AlertSeverity) -> u8 {
    match s {
        AlertSeverity::Notice => 1,
        AlertSeverity::Urgent => 2,
        AlertSeverity::Critical => 3,
    }
}

/// Reconciles backend alerts against currently visible, online, discharging devices.
pub fn reconcile_active_alerts(
    backend_alerts: &[LowBatteryAlert],
    visible_devices: &[DeviceBattery],
    overrides: &HashMap<String, DeviceOverride>,
) -> Vec<LowBatteryAlert> {
    let by_id: HashMap<&str, ResolvedDevice> = visible_devices
        .iter()
        .map(|d| (d.id.as_str(), resolve_device(d, overrides)))
        .collect();

    let mut out = Vec::new();
    for a in backend_alerts {
        let Some(res) = by_id.get(a.device_id.as_str()) else {
            continue;
        };
        if res.hidden || !can_warn_low_battery(&res.device) {
            continue;
        }
        let mut cloned = a.clone();
        cloned.device_name = res.device.name.clone();
        cloned.kind = res.device.kind;
        out.push(cloned);
    }

    out.sort_by(|a, b| {
        severity_rank(b.severity)
            .cmp(&severity_rank(a.severity))
            .then_with(|| a.percent.cmp(&b.percent))
            .then_with(|| a.device_id.cmp(&b.device_id))
    });
    out
}

// ============================================================================
// Apple Liquid Glass Optical Recipe + WCAG 2.1 Color-Inverted Ink
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub struct GlassOpticalRecipe {
    pub tone: ResolvedGlassTone,
    pub tint_alpha: f32,
    pub tint_rgb: [u8; 3],
    pub brightness: f32,
}

pub fn resolve_glass_tone(
    mode: ThemeMode,
    luminance: f32,
    prev_tone: Option<ResolvedGlassTone>,
    backend_recommended: Option<&str>,
) -> ResolvedGlassTone {
    match mode {
        ThemeMode::Obsidian => ResolvedGlassTone::Dark,
        ThemeMode::Porcelain => ResolvedGlassTone::Light,
        ThemeMode::Auto => {
            if let Some(rec) = backend_recommended {
                return if rec == "light" {
                    ResolvedGlassTone::Light
                } else {
                    ResolvedGlassTone::Dark
                };
            }
            let l = if luminance.is_finite() {
                luminance.clamp(0.0, 1.0)
            } else {
                0.0
            };
            if l < GLASS_LUMINANCE_THRESHOLD - 0.02 {
                ResolvedGlassTone::Dark
            } else if l >= GLASS_LUMINANCE_THRESHOLD + 0.02 {
                ResolvedGlassTone::Light
            } else if let Some(prev) = prev_tone {
                prev
            } else if l < GLASS_LUMINANCE_THRESHOLD {
                ResolvedGlassTone::Dark
            } else {
                ResolvedGlassTone::Light
            }
        }
    }
}

pub fn compute_glass_recipe(tone: ResolvedGlassTone, complexity: f32) -> GlassOpticalRecipe {
    let c = if complexity.is_finite() {
        complexity.clamp(0.0, 1.0)
    } else {
        0.35
    };
    match tone {
        ResolvedGlassTone::Light => GlassOpticalRecipe {
            tone,
            // Authentic translucent Apple Liquid Glass veil (14%–32% adaptive frost, NOT 80% opaque plastic!)
            tint_alpha: 0.14 + c * 0.18,
            tint_rgb: [255, 255, 255],
            brightness: 1.06,
        },
        ResolvedGlassTone::Dark => GlassOpticalRecipe {
            tone,
            tint_alpha: 0.20 + c * 0.20,
            tint_rgb: [18, 20, 28],
            brightness: 0.84,
        },
    }
}

fn srgb_channel_to_linear(c8: u8) -> f32 {
    let s = c8 as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

pub fn srgb_relative_luminance(rgb: [u8; 3]) -> f32 {
    0.2126 * srgb_channel_to_linear(rgb[0])
        + 0.7152 * srgb_channel_to_linear(rgb[1])
        + 0.0722 * srgb_channel_to_linear(rgb[2])
}

pub fn wcag_contrast_ratio(fg: [u8; 3], bg: [u8; 3]) -> f32 {
    let l1 = srgb_relative_luminance(fg);
    let l2 = srgb_relative_luminance(bg);
    let hi = l1.max(l2);
    let lo = l1.min(l2);
    (hi + 0.05) / (lo + 0.05)
}

// ============================================================================
// Tight Shadow-Safe Window Dimensions
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub struct CompactItemWidthSpec {
    pub percent: u8,
    pub stale_or_unavailable: bool,
    pub charging: ChargingState,
    pub is_active_audio_output: bool,
}

#[derive(Debug, Clone)]
pub struct WindowDimOpts {
    pub expanded: bool,
    pub edge: DockEdge,
    pub visibility: HudVisibility,
    pub compact_count: usize,
    pub compact_items: Vec<CompactItemWidthSpec>,
    pub overflow_count: usize,
    pub total_count: usize,
    pub show_media_wing: bool,
    pub show_alert_island: bool,
    pub show_diagnostics: bool,
    pub show_settings: bool,
    pub diag_item_count: usize,
    pub has_open_editor: bool,
    pub alert_count: usize,
    pub hero_has_sub_batteries: bool,
    pub error_banner_count: usize,
    pub has_undo_banner: bool,
    pub ghost_hint_visible: bool,
}

/// Shared single source of truth for whether the expanded Deck MediaBar is visible (P1-22).
pub fn should_show_deck_media_bar(media: &crate::model::MediaSnapshot) -> bool {
    media.status != crate::model::MediaStatus::Idle && !media.title.is_empty()
}

/// Returns true only when battery history has enough points/variation to render a meaningful trend
/// curve rather than a misleading single-point horizontal "slider" line.
pub fn has_meaningful_sparkline(points: &[crate::model::HistoryPoint]) -> bool {
    if points.len() < 3 {
        return false;
    }
    let min_p = points.iter().map(|p| p.percent).min().unwrap_or(0);
    let max_p = points.iter().map(|p| p.percent).max().unwrap_or(0);
    if min_p != max_p {
        return true;
    }
    match (points.first(), points.last()) {
        (Some(a), Some(b)) => b.ts_ms.saturating_sub(a.ts_ms) >= 15 * 60_000,
        _ => false,
    }
}

pub fn compute_window_dimensions(opts: &WindowDimOpts) -> (f64, f64) {
    if !opts.expanded {
        if opts.visibility == HudVisibility::Hidden {
            return (8.0, 8.0);
        }
        if opts.visibility == HudVisibility::Mini {
            if opts.show_alert_island {
                return (344.0, 52.0);
            }
            if opts.compact_count == 0 {
                return (8.0, 8.0);
            }
            let slots = opts.compact_count.clamp(1, 4) as f64;
            return ((34.0 + slots * 72.0).clamp(150.0, 368.0), 46.0);
        }
        if opts.show_alert_island {
            return (434.0, 64.0);
        }
        if is_vertical_edge(opts.edge) {
            let slots = opts.compact_count.clamp(1, 4) as f64;
            let over_extra = if opts.overflow_count > 0 { 30.0 } else { 0.0 };
            return (74.0, (56.0 + slots * 48.0 + over_extra + 24.0).min(376.0));
        }

        // P2-08: 10px transparent margin on left/right/top + 14px bottom + symmetric 24px grip & chevron!
        let chrome_base = 20.0 + 14.0 + 24.0 + 24.0 + 16.0;
        let over_extra = if opts.overflow_count > 0 && !opts.ghost_hint_visible {
            42.0
        } else {
            0.0
        };
        let media_extra = if opts.show_media_wing { 182.0 } else { 0.0 };

        let items_width: f64 = if opts.ghost_hint_visible {
            246.0
        } else if !opts.compact_items.is_empty() {
            let capped = &opts.compact_items[..opts.compact_items.len().min(3)];
            let sum: f64 = capped
                .iter()
                .map(|item| {
                    let digits_px = if item.stale_or_unavailable {
                        22.0
                    } else if item.percent >= 100 {
                        36.0
                    } else if item.percent >= 10 {
                        29.0
                    } else {
                        22.0
                    };
                    let badge_px = if item.charging == ChargingState::Charging {
                        12.0
                    } else if item.charging == ChargingState::ExternalPower
                        || item.is_active_audio_output
                    {
                        10.0
                    } else {
                        0.0
                    };
                    48.0 + digits_px + badge_px
                })
                .sum();
            sum + capped.len().saturating_sub(1) as f64 * 4.0
        } else {
            let slots = opts.compact_count.clamp(1, 3);
            slots as f64 * 94.0 + slots.saturating_sub(1) as f64 * 4.0
        };

        let width = (chrome_base + items_width + over_extra + media_extra).clamp(184.0, 660.0);
        return (width, 62.0);
    }

    // Dynamic content-hugged footerless Deck height: adapts snugly to real device count & active tab!
    let alert_extra = if opts.alert_count > 0 { 48.0 } else { 0.0 };
    let banner_extra = (opts.error_banner_count.min(3) as f64) * 44.0;
    let undo_extra = if opts.has_undo_banner { 40.0 } else { 0.0 };
    let chrome = 134.0 + alert_extra + banner_extra + undo_extra;

    let estimated = if opts.show_settings {
        chrome + 422.0
    } else if opts.show_diagnostics {
        let rows_h = if opts.diag_item_count == 0 {
            0.0
        } else {
            24.0 + (opts.diag_item_count.min(5) as f64) * 82.0
        };
        chrome + 108.0 + rows_h
    } else if opts.total_count == 0 {
        chrome + 132.0 + if opts.show_media_wing { 68.0 } else { 0.0 }
    } else {
        let list_rows = opts.total_count.saturating_sub(1).min(5) as f64;
        let sub_extra = if opts.hero_has_sub_batteries {
            28.0
        } else {
            0.0
        };
        let media_extra = if opts.show_media_wing { 68.0 } else { 0.0 };
        let edit_extra = if opts.has_open_editor { 148.0 } else { 0.0 };
        chrome + 154.0 + sub_extra + list_rows * 64.0 + media_extra + edit_extra
    };

    (460.0, estimated.clamp(256.0, 720.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BackdropSnapshot;
    use proptest::prelude::*;

    #[test]
    fn four_tier_battery_color_boundaries() {
        assert_eq!(battery_tier_color_u32(20, false), 0xFF4D5A);
        assert_eq!(battery_tier_color_u32(21, false), 0xF5C438);
        assert_eq!(battery_tier_color_u32(49, false), 0xF5C438);
        assert_eq!(battery_tier_color_u32(50, false), 0x3B9EFF);
        assert_eq!(battery_tier_color_u32(79, false), 0x3B9EFF);
        assert_eq!(battery_tier_color_u32(80, false), 0x2EE58A);
        assert_eq!(battery_tier_color_u32(100, false), 0x2EE58A);
    }

    proptest! {
        #[test]
        fn prop_wcag_composited_glass_exceeds_aa_across_all_four_independent_quadrants(
            tl in any::<[u8; 3]>(),
            tr in any::<[u8; 3]>(),
            bl in any::<[u8; 3]>(),
            br in any::<[u8; 3]>(),
            complexity in 0.0f32..=1.0,
            mode_idx in 0usize..3,
        ) {
            let mode = [ThemeMode::Auto, ThemeMode::Obsidian, ThemeMode::Porcelain][mode_idx];
            let mean_luma = (srgb_relative_luminance(tl)
                + srgb_relative_luminance(tr)
                + srgb_relative_luminance(bl)
                + srgb_relative_luminance(br))
                * 0.25;
            let bg = BackdropSnapshot {
                luminance: mean_luma,
                complexity,
                recommended_tone: if mean_luma >= 0.5 { "light".into() } else { "dark".into() },
                quad_tl: tl,
                quad_tr: tr,
                quad_bl: bl,
                quad_br: br,
            };
            let theme = crate::ui::theme::GlassTheme::resolve(mode, &bg, None, true);
            let ink_rgb = theme.primary_ink_rgb();
            for (q_idx, corner_bg) in theme.composited_quadrant_rgbs().into_iter().enumerate() {
                let ratio = wcag_contrast_ratio(ink_rgb, corner_bg);
                prop_assert!(
                    ratio >= 4.5,
                    "quadrant {q_idx} contrast {ratio:.2} < 4.5 for mode={mode:?}, bg={corner_bg:?}, ink={ink_rgb:?}"
                );
            }
        }

        #[test]
        fn prop_window_dimensions_always_bounded(
            expanded in any::<bool>(),
            edge_idx in 0usize..5,
            vis_idx in 0usize..3,
            compact_count in 0usize..6,
            total_count in 0usize..12,
            show_media in any::<bool>(),
            show_alert in any::<bool>(),
            show_diag in any::<bool>(),
            show_settings in any::<bool>(),
            err_banners in 0usize..=2,
        ) {
            let vis = [HudVisibility::Normal, HudVisibility::Mini, HudVisibility::Hidden][vis_idx];
            let (w, h) = compute_window_dimensions(&WindowDimOpts {
                expanded,
                edge: ALL_DOCK_EDGES[edge_idx],
                visibility: vis,
                compact_count,
                compact_items: Vec::new(),
                overflow_count: total_count.saturating_sub(compact_count),
                total_count,
                show_media_wing: show_media,
                show_alert_island: show_alert,
                show_diagnostics: show_diag,
                show_settings,
                diag_item_count: total_count.min(6),
                has_open_editor: false,
                alert_count: usize::from(show_alert),
                hero_has_sub_batteries: false,
                error_banner_count: err_banners,
                has_undo_banner: false,
                ghost_hint_visible: false,
            });
            prop_assert!((8.0..=660.0).contains(&w));
            prop_assert!((8.0..=740.0).contains(&h));
        }

        #[test]
        fn prop_sparkline_requires_three_points_and_variation_or_15min_span(
            raw in proptest::collection::vec((0u64..3_600_000, 0u8..=100), 0..16),
        ) {
            let mut pts: Vec<crate::model::HistoryPoint> = raw
                .into_iter()
                .map(|(ts_ms, percent)| crate::model::HistoryPoint { ts_ms, percent })
                .collect();
            pts.sort_by_key(|p| p.ts_ms);
            let show = has_meaningful_sparkline(&pts);
            if pts.len() < 3 {
                prop_assert!(!show);
            } else {
                let min_p = pts.iter().map(|p| p.percent).min().unwrap();
                let max_p = pts.iter().map(|p| p.percent).max().unwrap();
                let span = pts.last().unwrap().ts_ms - pts.first().unwrap().ts_ms;
                prop_assert_eq!(show, min_p != max_p || span >= 15 * 60_000);
            }
        }
    }

    #[test]
    fn expanded_deck_height_scales_snugly_with_device_count_and_tab() {
        let mk = |total_count: usize,
                  show_diagnostics: bool,
                  show_settings: bool,
                  diag_item_count: usize| {
            compute_window_dimensions(&WindowDimOpts {
                expanded: true,
                edge: DockEdge::TopCenter,
                visibility: HudVisibility::Normal,
                compact_count: total_count.min(3),
                compact_items: Vec::new(),
                overflow_count: 0,
                total_count,
                show_media_wing: false,
                show_alert_island: false,
                show_diagnostics,
                show_settings,
                diag_item_count,
                has_open_editor: false,
                alert_count: 0,
                hero_has_sub_batteries: false,
                error_banner_count: 0,
                has_undo_banner: false,
                ghost_hint_visible: false,
            })
            .1
        };
        let h1 = mk(1, false, false, 0);
        let h2 = mk(2, false, false, 0);
        let h3 = mk(3, false, false, 0);
        let h_diag_empty = mk(2, true, false, 0);
        let h_set = mk(2, false, true, 0);
        assert!(
            h1 < h2 && h2 < h3,
            "expected 1<2<3 device heights, got {h1}, {h2}, {h3}"
        );
        assert!(
            h2 <= 420.0,
            "2-device overview must stay snug without giant empty void, got {h2}"
        );
        assert!(
            h_diag_empty <= 300.0,
            "empty devices tab must stay snug, got {h_diag_empty}"
        );
        assert!(
            (520.0..=570.0).contains(&h_set),
            "settings tab must fit comfortably, got {h_set}"
        );
    }
}
