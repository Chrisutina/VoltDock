//! GameSir SAPJoy (`0xFFA0`) wireless 2.4G dongle & wired USB battery provider.
//! Supports GameSir Super Nova / Nova Pro (`T4NPro`, `VID_3537&PID_103E` 2.4G dongle & `PID_100E` USB)
//! and compatible SAPJoy `0xFFA0` (`out=32B` Report ID `0x07`, `in=64B` Report ID `0x06`) controllers.
//!
//! Wire protocol (verified live on real `3537:103E` hardware):
//! - Host -> Pad (32B): `[0x07, 0x03, 0x0A, 0x01, 0x00 * 28]` (`SAPJoyUniDevice_GetDeviceInfo`)
//! - Pad -> Host (64B): `[0x06, len(0x0E), 0x0A, 0x01, dev_id, fw_hi, fw_lo, mac[6], battery, dev_type, ...]`
//!   - `battery == 0..=100`: exact percentage (1% precision)
//!   - `battery == 0xFF (255)`: actively charging (preserve last known percentage per MAC)

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, DeviceKind, RawBatteryReading, TransportKind,
    now_ms,
};
use crate::providers::win_ffi::{
    GENERIC_READ, GENERIC_WRITE, HidInterfaceInfo, SafeHandle, hid_device_instance_key,
    hid_physical_device_key,
};

const GAMESIR_VID: u16 = 0x3537;
const SAPJOY_USAGE_PAGE: u16 = 0xFFA0;
const SAPJOY_OUT_LEN: usize = 32;
const SAPJOY_IN_LEN: usize = 64;
const SAPJOY_OUT_REPORT_ID: u8 = 0x07;
const SAPJOY_IN_REPORT_ID: u8 = 0x06;
const SAPJOY_CMD_DEVICE_INFO: u8 = 0x0A;
const SAPJOY_SUB_DEVICE_INFO: u8 = 0x01;

const MAX_READ_PACKETS: usize = 40;
const QUERY_TIMEOUT_MS: u64 = 45;

pub struct GameSirProbeOutput {
    pub readings: Vec<RawBatteryReading>,
    pub present_prefixes: HashSet<String>,
    pub handled_instances: HashSet<String>,
    pub present_instances: HashSet<String>,
}

/// Per-MAC last known valid `(battery %, observed_at_ms)` (used when firmware reports `0xFF` = Charging)
/// plus dongle-instance -> currently bound MAC memory so sleeping controllers stay retained on the HUD
/// while swapping to a different paired controller immediately releases the old MAC!
struct GameSirCache {
    last_percent_by_mac: HashMap<String, (u8, u64)>,
    mac_by_dongle_key: HashMap<String, String>,
}

fn cache() -> &'static Mutex<GameSirCache> {
    static CELL: OnceLock<Mutex<GameSirCache>> = OnceLock::new();
    CELL.get_or_init(|| {
        Mutex::new(GameSirCache {
            last_percent_by_mac: HashMap::new(),
            mac_by_dongle_key: HashMap::new(),
        })
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedGameSirInfo {
    pub device_id: u8,
    pub firmware: String,
    pub mac_hex: String,
    pub raw_battery: u8,
    pub device_type: u8,
}

/// Pure parser for a 64-byte SAPJoy `0x06` GetDeviceInfo response frame.
pub fn parse_sapjoy_device_info(buf: &[u8]) -> Option<ParsedGameSirInfo> {
    if buf.len() < 15 {
        return None;
    }
    if buf[0] != SAPJOY_IN_REPORT_ID
        || buf[1] < 0x0E
        || buf[1] as usize >= buf.len()
        || (101..=254).contains(&buf[13])
        || buf[2] != SAPJOY_CMD_DEVICE_INFO
        || buf[3] != SAPJOY_SUB_DEVICE_INFO
    {
        return None;
    }
    let mac = &buf[7..13];
    // All-zero MAC indicates the 2.4G dongle is plugged in with no active paired gamepad linked.
    if mac.iter().all(|&b| b == 0) || mac.iter().all(|&b| b == 255) {
        return None;
    }
    let mac_hex = format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    Some(ParsedGameSirInfo {
        device_id: buf[4],
        firmware: format!("{:02x}{:02x}", buf[5], buf[6]),
        mac_hex,
        raw_battery: buf[13],
        device_type: buf[14],
    })
}

/// Maps GameSir SAPJoy device ID + USB product fallback to a clean display name.
pub fn gamesir_model_name(device_id: u8, usb_product: &str) -> String {
    match device_id {
        0x03 => "GameSir Super Nova".to_string(),
        0x01 => "GameSir Tarantula Pro".to_string(),
        0x02 => "GameSir Cyclone 2".to_string(),
        _ => {
            let trimmed = usb_product.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("GameSir-Dongle") {
                "GameSir Gamepad".to_string()
            } else {
                trimmed.to_string()
            }
        }
    }
}

fn is_sapjoy_interface(iface: &HidInterfaceInfo) -> bool {
    iface.vid == GAMESIR_VID
        && matches!(iface.pid, 0x103E | 0x100E)
        && iface.usage_page == SAPJOY_USAGE_PAGE
        && iface.output_len as usize == SAPJOY_OUT_LEN
        && iface.input_len as usize == SAPJOY_IN_LEN
}

pub fn probe(interfaces: &[HidInterfaceInfo]) -> GameSirProbeOutput {
    let mut readings = Vec::new();
    let mut present_prefixes = HashSet::new();
    let mut handled_instances = HashSet::new();
    let mut present_instances = HashSet::new();
    let mut seen_paths = HashSet::new();

    for iface in interfaces {
        if !is_sapjoy_interface(iface) {
            continue;
        }
        if !seen_paths.insert(iface.path.clone()) {
            continue;
        }

        let inst = hid_device_instance_key(iface);
        let phys_key = hid_physical_device_key(iface);
        let dongle_prefix = format!("gamesir:{:04x}:{:04x}:{inst}:", iface.vid, iface.pid);
        present_instances.insert(phys_key.clone());

        let Some(handle) = SafeHandle::open_hid(&iface.path, GENERIC_READ | GENERIC_WRITE, true)
        else {
            retain_bound_mac_prefix(&phys_key, &mut present_prefixes);
            continue;
        };

        handle.flush_hid_queue();

        let mut tx = [0u8; SAPJOY_OUT_LEN];
        tx[0] = SAPJOY_OUT_REPORT_ID;
        tx[1] = 0x03;
        tx[2] = SAPJOY_CMD_DEVICE_INFO;
        tx[3] = SAPJOY_SUB_DEVICE_INFO;

        if !handle.write_overlapped(&tx, 100) {
            retain_bound_mac_prefix(&phys_key, &mut present_prefixes);
            continue;
        }

        let deadline = Instant::now() + Duration::from_millis(QUERY_TIMEOUT_MS);
        let mut rx = [0u8; SAPJOY_IN_LEN];
        let mut parsed = None;

        for _ in 0..MAX_READ_PACKETS {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let wait_ms = (rem.as_millis() as u32).clamp(1, 120);
            let Some(n) = handle.read_overlapped(&mut rx, wait_ms) else {
                break;
            };
            if n == SAPJOY_IN_LEN
                && let Some(info) = parse_sapjoy_device_info(&rx[..n])
            {
                parsed = Some(info);
                break;
            }
        }

        let Some(info) = parsed else {
            // No active linked pad right now -> retain ONLY the last bound MAC for this dongle.
            retain_bound_mac_prefix(&phys_key, &mut present_prefixes);
            continue;
        };

        let is_dongle =
            iface.pid == 0x103E || iface.product.to_ascii_lowercase().contains("dongle");
        let Some(resolved) =
            resolve_gamesir_battery_at(&info.mac_hex, info.raw_battery, !is_dongle, now_ms())
        else {
            retain_bound_mac_prefix(&phys_key, &mut present_prefixes);
            continue;
        };

        // Bind this dongle exclusively to the active pad's MAC (never keeping an old swapped MAC alive!).
        {
            let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
            guard
                .mac_by_dongle_key
                .insert(phys_key.clone(), info.mac_hex.clone());
        }

        let mac_key = format!("gamesir-mac:{}", info.mac_hex);
        present_prefixes.insert(mac_key.clone());
        handled_instances.insert(phys_key);

        let name = gamesir_model_name(info.device_id, &iface.product);
        let source_note = if resolved.telemetry_unavailable {
            format!(
                "SAPJoy 0xFFA0 · FW {}（充电中，固件未上报实时电量）",
                info.firmware
            )
        } else if info.raw_battery == 0xFF {
            format!("SAPJoy 0xFFA0 · FW {}（充电中沿用上次电量）", info.firmware)
        } else {
            format!("SAPJoy 0xFFA0 · FW {}", info.firmware)
        };
        readings.push(RawBatteryReading {
            id: format!("{dongle_prefix}{}", info.mac_hex),
            merge_key: Some(mac_key),
            container_id: iface.container_id.clone(),
            name,
            vendor: "GameSir".to_string(),
            kind: DeviceKind::Gamepad,
            transport: if is_dongle {
                TransportKind::Rf24G
            } else {
                TransportKind::UsbHid
            },
            protocol_label: if is_dongle {
                "GameSir 2.4G".to_string()
            } else {
                "GameSir USB".to_string()
            },
            source_priority: 92,
            percent: resolved.percent,
            precision: resolved.precision,
            charging: resolved.charging,
            connection: ConnectionState::Online,
            voltage_mv: None,
            native_eta_minutes: None,
            sub_batteries: None,
            source_note: Some(source_note),
            retain_on_sleep: is_dongle,
            telemetry_unavailable: resolved.telemetry_unavailable,
            preserved_observed_at_ms: resolved.preserved_observed_at_ms,
        });
    }

    GameSirProbeOutput {
        readings,
        present_prefixes,
        handled_instances,
        present_instances,
    }
}

fn retain_bound_mac_prefix(phys_key: &str, present_prefixes: &mut HashSet<String>) {
    let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(prev_mac) = guard.mac_by_dongle_key.get(phys_key) {
        present_prefixes.insert(format!("gamesir-mac:{prev_mac}"));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedGameSirBattery {
    pub percent: u8,
    pub charging: ChargingState,
    pub precision: BatteryPrecision,
    pub telemetry_unavailable: bool,
    pub preserved_observed_at_ms: Option<u64>,
}

/// Resolves GameSir SAPJoy raw battery byte:
/// - `0..=100`: authentic Exact percentage (cached with observation timestamp)
/// - `0xFF`: actively charging; reuses cached percentage as `Estimated` with original timestamp,
///   or marks `telemetry_unavailable = true` if no history exists (NEVER fabricates 100% Exact!)
/// - `101..=254`: invalid/corrupt byte -> rejected (`None`)
pub fn resolve_gamesir_battery_at(
    mac_hex: &str,
    raw_battery: u8,
    is_wired_usb: bool,
    observed_at_ms: u64,
) -> Option<ResolvedGameSirBattery> {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if raw_battery == 0xFF {
        return match guard.last_percent_by_mac.get(mac_hex).copied() {
            Some((prev_pct, prev_ts)) => Some(ResolvedGameSirBattery {
                percent: prev_pct,
                charging: ChargingState::Charging,
                precision: BatteryPrecision::Estimated,
                telemetry_unavailable: false,
                preserved_observed_at_ms: Some(prev_ts),
            }),
            None => Some(ResolvedGameSirBattery {
                percent: 0,
                charging: ChargingState::Charging,
                precision: BatteryPrecision::Estimated,
                telemetry_unavailable: true,
                preserved_observed_at_ms: None,
            }),
        };
    }
    if raw_battery > 100 {
        return None;
    }
    guard
        .last_percent_by_mac
        .insert(mac_hex.to_string(), (raw_battery, observed_at_ms));
    let charging = if is_wired_usb {
        if raw_battery >= 100 {
            ChargingState::Full
        } else {
            ChargingState::Charging
        }
    } else {
        ChargingState::Discharging
    };
    Some(ResolvedGameSirBattery {
        percent: raw_battery,
        charging,
        precision: BatteryPrecision::Exact,
        telemetry_unavailable: false,
        preserved_observed_at_ms: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_gamesir_super_nova_packet() {
        // SAPJoy test frame with a synthetic, locally administered address.
        let mut frame = [0u8; 64];
        let head = [
            0x06, 0x0e, 0x0a, 0x01, 0x03, 0x01, 0x06, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, 0x40,
            0x00,
        ];
        frame[..head.len()].copy_from_slice(&head);

        let info = parse_sapjoy_device_info(&frame).expect("valid SAPJoy packet");
        assert_eq!(info.device_id, 3);
        assert_eq!(info.firmware, "0106");
        assert_eq!(info.mac_hex, "020000000001");
        assert_eq!(info.raw_battery, 64);
        assert_eq!(
            gamesir_model_name(info.device_id, "GameSir-Dongle"),
            "GameSir Super Nova"
        );

        let r1 = resolve_gamesir_battery_at(&info.mac_hex, info.raw_battery, false, 10_000)
            .expect("valid 0..=100 battery");
        assert_eq!(r1.percent, 64);
        assert_eq!(r1.charging, ChargingState::Discharging);
        assert_eq!(r1.precision, BatteryPrecision::Exact);
        assert!(!r1.telemetry_unavailable);

        // Plugging into charger reports 0xFF -> Charging while preserving 64% + original timestamp as Estimated!
        let r2 = resolve_gamesir_battery_at(&info.mac_hex, 0xFF, false, 20_000)
            .expect("valid 0xFF charging");
        assert_eq!(r2.percent, 64);
        assert_eq!(r2.charging, ChargingState::Charging);
        assert_eq!(r2.precision, BatteryPrecision::Estimated);
        assert_eq!(r2.preserved_observed_at_ms, Some(10_000));
        assert!(!r2.telemetry_unavailable);

        // Unknown 0xFF with NO prior cached percent -> telemetry_unavailable = true (never fabricates 100% Exact!)
        let r3 = resolve_gamesir_battery_at("aabbccddeeff", 0xFF, false, 20_000)
            .expect("valid 0xFF without history");
        assert!(r3.telemetry_unavailable);
        assert_eq!(r3.charging, ChargingState::Charging);
        assert_eq!(r3.precision, BatteryPrecision::Estimated);

        // Out-of-range 101..=254 bytes MUST be rejected!
        assert!(resolve_gamesir_battery_at("aabbccddeeff", 101, false, 20_000).is_none());
        assert!(resolve_gamesir_battery_at("aabbccddeeff", 254, false, 20_000).is_none());
    }

    #[test]
    fn rejects_idle_or_unlinked_dongle_frames() {
        let mut idle = [0u8; 64];
        idle[0] = 0x06;
        assert!(parse_sapjoy_device_info(&idle).is_none());

        // Header echoed but all-zero MAC -> no controller linked to dongle
        let mut unlinked = [0u8; 64];
        unlinked[..15].copy_from_slice(&[
            0x06, 0x0e, 0x0a, 0x01, 0x03, 0x01, 0x06, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        assert!(parse_sapjoy_device_info(&unlinked).is_none());
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn sapjoy_rejects_invalid_length_command_and_mac() {
        let valid = [6, 14, 10, 1, 3, 1, 6, 1, 2, 3, 4, 5, 6, 70, 0];
        assert!(parse_sapjoy_device_info(&valid).is_some());
        for n in 0..15 {
            assert!(parse_sapjoy_device_info(&valid[..n]).is_none());
        }
        for (i, v) in [(0, 5), (1, 99), (2, 4), (3, 2), (13, 254)] {
            let mut bad = valid;
            bad[i] = v;
            assert!(parse_sapjoy_device_info(&bad).is_none());
        }
        let mut bad = valid;
        bad[7..13].fill(255);
        assert!(parse_sapjoy_device_info(&bad).is_none());
    }
}
