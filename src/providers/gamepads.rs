//! Gamepad wireless battery provider (v2):
//! 1. XInput 1.4 (`XInputGetBatteryInformation`) — skips wired controllers, marks `BatteryPrecision::Tiered`.
//! 2. Sony DualSense / DualSense Edge / DualShock 4 HID — distinguishes USB 64B vs BT 78B, skips minimal 0x01 BT frames.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, DeviceKind, RawBatteryReading, TransportKind,
};
use crate::providers::win_ffi::{
    BATTERY_DEVTYPE_GAMEPAD, BATTERY_DEVTYPE_HEADSET, BATTERY_TYPE_ALKALINE,
    BATTERY_TYPE_DISCONNECTED, BATTERY_TYPE_NIMH, BATTERY_TYPE_UNKNOWN, BATTERY_TYPE_WIRED,
    GENERIC_READ, HidInterfaceInfo, SafeHandle, XINPUT_BATTERY_INFORMATION, XINPUT_STATE, hid_apis,
    hid_device_instance_key, xinput_apis,
};

const SONY_VID: u16 = 0x054C;
const PID_DS4_V1: u16 = 0x05C4;
const PID_DS4_V2: u16 = 0x09CC;
const PID_DUALSENSE: u16 = 0x0CE6;
const PID_DUALSENSE_EDGE: u16 = 0x0DF2;

pub fn probe(interfaces: &[HidInterfaceInfo]) -> Vec<RawBatteryReading> {
    let mut results = Vec::new();
    results.extend(probe_xinput());
    results.extend(probe_sony_hid(interfaces));
    results
}

fn probe_xinput() -> Vec<RawBatteryReading> {
    let Some(api) = xinput_apis() else {
        return Vec::new();
    };
    let mut results = Vec::new();

    for slot in 0..4u32 {
        let mut state = XINPUT_STATE::default();
        if unsafe { (api.XInputGetState)(slot, &mut state) } != 0 {
            continue;
        }
        let mut batt = XINPUT_BATTERY_INFORMATION::default();
        if unsafe { (api.XInputGetBatteryInformation)(slot, BATTERY_DEVTYPE_GAMEPAD, &mut batt) }
            == 0
            && let Some((pct, charging, proto)) =
                parse_xinput_battery(batt.BatteryType, batt.BatteryLevel)
        {
            results.push(RawBatteryReading {
                id: format!("xinput:gamepad:{slot}"),
                merge_key: None,
                container_id: None,
                name: format!("Xbox Controller #{}", slot + 1),
                vendor: "Microsoft".into(),
                kind: DeviceKind::Gamepad,
                transport: TransportKind::XInput,
                protocol_label: proto.to_string(),
                source_priority: 85,
                percent: pct,
                precision: BatteryPrecision::Tiered,
                charging,
                connection: ConnectionState::Online,
                voltage_mv: None,
                native_eta_minutes: None,
                sub_batteries: None,
                source_note: Some("XInput 四档电量估算".into()),
                retain_on_sleep: false,
                telemetry_unavailable: false,
                preserved_observed_at_ms: None,
            });
        }

        let mut hs = XINPUT_BATTERY_INFORMATION::default();
        if unsafe { (api.XInputGetBatteryInformation)(slot, BATTERY_DEVTYPE_HEADSET, &mut hs) } == 0
            && let Some((pct, charging, _)) = parse_xinput_battery(hs.BatteryType, hs.BatteryLevel)
        {
            results.push(RawBatteryReading {
                id: format!("xinput:headset:{slot}"),
                merge_key: None,
                container_id: None,
                name: format!("Xbox Headset #{}", slot + 1),
                vendor: "Microsoft".into(),
                kind: DeviceKind::Headphones,
                transport: TransportKind::XInput,
                protocol_label: "XInput Audio".into(),
                source_priority: 85,
                percent: pct,
                precision: BatteryPrecision::Tiered,
                charging,
                connection: ConnectionState::Online,
                voltage_mv: None,
                native_eta_minutes: None,
                sub_batteries: None,
                source_note: Some("XInput 四档电量估算".into()),
                retain_on_sleep: false,
                telemetry_unavailable: false,
                preserved_observed_at_ms: None,
            });
        }
    }

    results
}

pub fn parse_xinput_battery(
    battery_type: u8,
    battery_level: u8,
) -> Option<(u8, ChargingState, &'static str)> {
    match battery_type {
        BATTERY_TYPE_DISCONNECTED | BATTERY_TYPE_UNKNOWN | BATTERY_TYPE_WIRED => None,
        BATTERY_TYPE_ALKALINE | BATTERY_TYPE_NIMH => {
            let pct = match battery_level {
                0 => 10,
                1 => 35,
                2 => 70,
                3 => 100,
                _ => return None,
            };
            Some((pct, ChargingState::Discharging, "XInput 4-Tier"))
        }
        _ => None,
    }
}

fn probe_sony_hid(interfaces: &[HidInterfaceInfo]) -> Vec<RawBatteryReading> {
    let mut results = Vec::new();
    let mut seen_paths = HashSet::new();

    for iface in interfaces {
        if iface.vid != SONY_VID {
            continue;
        }
        let is_dualsense = matches!(iface.pid, PID_DUALSENSE | PID_DUALSENSE_EDGE);
        let is_ds4 = matches!(iface.pid, PID_DS4_V1 | PID_DS4_V2);
        if (!is_dualsense && !is_ds4) || iface.usage_page != 0x0001 || iface.input_len < 64 {
            continue;
        }
        if !seen_paths.insert(iface.path.clone()) {
            continue;
        }
        let Some(handle) = SafeHandle::open_hid(&iface.path, GENERIC_READ, true) else {
            continue;
        };

        let is_usb_iface = iface.input_len == 64;
        // On Bluetooth, Sony DualSense / DS4 default to minimal 10B report 0x01 (no battery byte)
        // until calibration Feature Report 0x05 (DualSense) / 0x02 (DS4) is queried once.
        if !is_usb_iface && let Some(api) = hid_apis() {
            let mut feat = [0u8; 64];
            feat[0] = if is_dualsense { 0x05 } else { 0x02 };
            let feat_len = (iface.feature_len as usize).clamp(37, feat.len());
            unsafe {
                let _ = (api.HidD_GetFeature)(handle.0, feat.as_mut_ptr(), feat_len as u32);
            }
        }
        handle.flush_hid_queue();

        let deadline = Instant::now() + Duration::from_millis(140);
        let mut buf = vec![0u8; (iface.input_len as usize).max(78)];
        let mut parsed = None;

        for _ in 0..4 {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let Some(n) = handle.read_overlapped(&mut buf, rem.as_millis().max(1) as u32) else {
                break;
            };
            let hit = if is_dualsense {
                parse_dualsense_report(&buf[..n], is_usb_iface)
            } else {
                parse_ds4_report(&buf[..n], is_usb_iface)
            };
            if hit.is_some() {
                parsed = hit;
                break;
            }
        }

        if let Some((pct, charging, is_bt)) = parsed {
            let name = match iface.pid {
                PID_DUALSENSE_EDGE => "DualSense Edge",
                PID_DUALSENSE => "DualSense Controller",
                _ => "DualShock 4",
            };
            let inst = hid_device_instance_key(iface);
            results.push(RawBatteryReading {
                id: format!("sony:{:04x}:{:04x}:{inst}", iface.vid, iface.pid),
                merge_key: iface
                    .container_id
                    .as_ref()
                    .map(|c| format!("cid:{c}"))
                    .or_else(|| Some(format!("sony-hid:{inst}"))),
                container_id: iface.container_id.clone(),
                name: name.to_string(),
                vendor: "Sony".to_string(),
                kind: DeviceKind::Gamepad,
                transport: if is_bt {
                    TransportKind::BluetoothClassic
                } else {
                    TransportKind::UsbHid
                },
                protocol_label: if is_bt {
                    "Sony BT".into()
                } else {
                    "Sony USB".into()
                },
                source_priority: 90,
                percent: pct,
                precision: BatteryPrecision::Tiered,
                charging,
                connection: ConnectionState::Online,
                voltage_mv: None,
                native_eta_minutes: None,
                sub_batteries: None,
                source_note: Some("Sony 10% 步进电量".into()),
                retain_on_sleep: false,
                telemetry_unavailable: false,
                preserved_observed_at_ms: None,
            });
        }
    }

    results
}

pub fn parse_dualsense_report(
    report: &[u8],
    is_usb_iface: bool,
) -> Option<(u8, ChargingState, bool)> {
    // Windows hidclass.sys pads Bluetooth ReadFile buffers to max collection InputReportByteLength (up to 547B).
    let (offset, is_bt) = match report.first().copied()? {
        0x01 if is_usb_iface && report.len() >= 64 => (53usize, false),
        0x31 if !is_usb_iface && report.len() >= 78 => (54usize, true),
        _ => return None,
    };
    let raw = report[offset];
    let level = raw & 0x0F;
    let status = (raw >> 4) & 0x0F;

    let charging = match status {
        0x00 => ChargingState::Discharging,
        0x01 => ChargingState::Charging,
        0x02 => ChargingState::Full,
        0x0A | 0x0B | 0x0F => ChargingState::Error,
        _ => return None,
    };

    if level > 10 || charging == ChargingState::Error {
        return None;
    }
    if charging == ChargingState::Full {
        return Some((100, ChargingState::Full, is_bt));
    }
    let percent = (level * 10 + 5).min(100);
    Some((percent, charging, is_bt))
}

pub fn parse_ds4_report(report: &[u8], is_usb_iface: bool) -> Option<(u8, ChargingState, bool)> {
    let (offset, is_bt) = match report.first().copied()? {
        0x01 if is_usb_iface && report.len() >= 64 => (30usize, false),
        0x11 if !is_usb_iface && report.len() >= 78 => (32usize, true),
        _ => return None,
    };
    let raw = report[offset];
    let cable = (raw & 0x10) != 0;
    let level = raw & 0x0F;

    if cable {
        match level {
            0..=9 => Some((level * 10 + 5, ChargingState::Charging, is_bt)),
            10 => Some((100, ChargingState::Charging, is_bt)),
            11 => Some((100, ChargingState::Full, is_bt)),
            _ => None,
        }
    } else if level <= 10 {
        let pct = if level >= 10 {
            100
        } else {
            (level * 10 + 5).min(100)
        };
        Some((pct, ChargingState::Discharging, is_bt))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_wired_xinput_and_rejects_bt_minimal_dualsense() {
        assert_eq!(parse_xinput_battery(BATTERY_TYPE_WIRED, 3), None);
        let mut bt_minimal = [0u8; 78];
        bt_minimal[0] = 0x01;
        assert_eq!(parse_dualsense_report(&bt_minimal, false), None);

        let mut ds4 = [0u8; 64];
        ds4[0] = 0x01;
        ds4[30] = 0x1E;
        assert_eq!(parse_ds4_report(&ds4, true), None);
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn rejects_invalid_levels_and_mixed_transport() {
        assert!(parse_xinput_battery(BATTERY_TYPE_NIMH, 255).is_none());
        let mut f = [0; 78];
        f[0] = 0x31;
        assert!(parse_dualsense_report(&f, true).is_none());
        f[54] = 0x2f;
        assert!(parse_dualsense_report(&f, false).is_none());
        assert!(parse_dualsense_report(&f[..77], false).is_none());
    }

    proptest::proptest! {
        #[test]
        fn prop_dualsense_and_ds4_bt_accept_windows_hidclass_padded_reports(
            pad_len in 78usize..=547,
            level in 0u8..=10,
            charging_nib in 0u8..=2,
            pad_fill in proptest::prelude::any::<u8>(),
        ) {
            let mut ds = vec![pad_fill; pad_len];
            ds[0] = 0x31;
            ds[54] = (charging_nib << 4) | level;
            let expected = parse_dualsense_report(&ds[..78], false);
            proptest::prop_assert!(expected.is_some());
            proptest::prop_assert_eq!(parse_dualsense_report(&ds, false), expected);

            let mut ds4 = vec![pad_fill; pad_len];
            ds4[0] = 0x11;
            ds4[32] = if charging_nib > 0 { 0x10 | level } else { level };
            let expected4 = parse_ds4_report(&ds4[..78], false);
            proptest::prop_assert!(expected4.is_some());
            proptest::prop_assert_eq!(parse_ds4_report(&ds4, false), expected4);
        }
    }
}
