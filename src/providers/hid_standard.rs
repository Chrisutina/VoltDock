//! Standard HID Battery System (`0x0085`) reader using verified HID Preparsed Value Caps
//! (`HidP_GetValueCaps` + `HidP_GetUsageValue` with real ReportID and logical range validation)
//! + Physical-instance deduplicated Unrecognized Connected Wireless HID Diagnostics collector.

use std::collections::HashSet;

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, DeviceKind, RawBatteryReading, TransportKind,
    UnrecognizedDevice,
};
use crate::providers::win_ffi::{
    GENERIC_READ, HidInterfaceInfo, SafeHandle, hid_apis, hid_device_instance_key,
    hid_physical_device_key,
};

const USAGE_PAGE_POWER: u16 = 0x0084;
const USAGE_PAGE_BATTERY: u16 = 0x0085;
/// HID Battery System Usages (USB HID Power Devices Usage Table 1.0):
/// 0x64 = RelativeStateOfCharge, 0x65 = AbsoluteStateOfCharge, 0x66 = RemainingCapacity.
const USAGE_RELATIVE_SOC: u16 = 0x0064;
const USAGE_ABSOLUTE_SOC: u16 = 0x0065;
const USAGE_REMAINING_CAPACITY: u16 = 0x0066;

const KNOWN_WIRELESS_VENDORS: &[(u16, &str)] = &[
    (0x1532, "Razer"),
    (0x1038, "SteelSeries"),
    (0x1B1C, "Corsair"),
    (0x0951, "HyperX"),
    (0x0B05, "ASUS ROG"),
    (0x3434, "Keychron"),
    (0x24AE, "Rapoo"),
    (0x258A, "SINO WEALTH"),
    (0x3554, "Compx 2.4G"),
    (0x046D, "Logitech"),
    (0x3151, "Rongyuan / VGN"),
    (0x3537, "GameSir"),
    (0x2DC8, "8BitDo"),
    (0x2F24, "Flydigi"),
    (0x057E, "Nintendo"),
    (0x054C, "Sony"),
    (0x31E3, "Wooting"),
    (0x3710, "WLMouse / Lamzu"),
];

pub struct StandardHidOutput {
    pub readings: Vec<RawBatteryReading>,
    pub unrecognized: Vec<UnrecognizedDevice>,
}

pub fn probe(
    interfaces: &[HidInterfaceInfo],
    handled_instances: &HashSet<String>,
    sleeping_receiver_instances: &HashSet<String>,
) -> StandardHidOutput {
    let mut readings = Vec::new();
    let mut unrecognized = Vec::new();
    let mut seen_power_devices = HashSet::new();
    let mut seen_unrec_devices = HashSet::new();

    for iface in interfaces {
        let phys_key = hid_physical_device_key(iface);

        if handled_instances.contains(&phys_key) || sleeping_receiver_instances.contains(&phys_key)
        {
            continue;
        }
        // 1. Standard USB/BLE HID Battery System (`0x0084` / `0x0085`) via verified Value Caps (P1-08).
        if matches!(iface.usage_page, USAGE_PAGE_POWER | USAGE_PAGE_BATTERY)
            && (2..=128).contains(&iface.feature_len)
            && !seen_power_devices.contains(&phys_key)
            && let Some(r) = try_read_hid_power_battery(iface, &phys_key)
        {
            seen_power_devices.insert(phys_key.clone());
            readings.push(r);
            continue;
        }

        let vendor_name = lookup_wireless_vendor(iface.vid).unwrap_or("USB HID");
        let prod_lower = iface.product.to_ascii_lowercase();
        let power = matches!(iface.usage_page, USAGE_PAGE_POWER | USAGE_PAGE_BATTERY);
        let receiver = ["receiver", "dongle", "接收器"]
            .iter()
            .any(|w| prod_lower.contains(w));
        // Names alone on a generic keyboard/mouse collection do not prove
        // that an independent wireless peripheral is present.
        if !power
            && !receiver
            && lookup_wireless_vendor(iface.vid).is_none()
            && matches!(iface.usage_page, 0x01 | 0x07 | 0x0c)
        {
            continue;
        }
        if super::bluetooth::classify_bluetooth_device(&iface.product, None) == DeviceKind::Phone {
            continue;
        }
        let looks_wireless = power
            || receiver
            || prod_lower.contains("wireless")
            || prod_lower.contains("2.4g")
            || prod_lower.contains("lightspeed")
            || prod_lower.contains("slipstream")
            || prod_lower.contains("hyperspeed")
            || prod_lower.contains("bluetooth")
            || prod_lower.contains("earbud")
            || prod_lower.contains("gamepad");
        if !looks_wireless {
            continue;
        }

        // P2-07: Deduplicate AND construct diagnostic ID using the exact same physical instance key!
        if !seen_unrec_devices.insert(phys_key.clone()) {
            continue;
        }

        let display_name = if iface.product.is_empty() {
            format!("{vendor_name} ({:04X}:{:04X})", iface.vid, iface.pid)
        } else {
            iface.product.clone()
        };
        let kind = if receiver {
            DeviceKind::Other
        } else {
            infer_hid_kind(&display_name)
        };

        let (transport, proto_label, diag_transport_label) = classify_hid_transport(&iface.path);
        let _ = (transport, proto_label);
        unrecognized.push(UnrecognizedDevice {
            id: format!("hid-unrec:{phys_key}"),
            name: display_name,
            vendor: vendor_name.to_string(),
            kind,
            transport_label: if receiver {
                "USB Receiver"
            } else {
                diag_transport_label
            }
            .into(),
            vid_pid: Some(format!("{:04X}:{:04X}", iface.vid, iface.pid)),
            connected: true,
            reason: if receiver {
                "仅发现接收器，无法确认配对外设或电量"
            } else if power {
                "检测到 HID 电源接口，暂未读到有效百分比"
            } else if kind == DeviceKind::Other {
                "无线设备类别未知，未确认电量协议"
            } else {
                "已识别设备类别，尚无支持的电量协议"
            }
            .into(),
        });
    }

    StandardHidOutput {
        readings,
        unrecognized,
    }
}

/// Validates and scales a raw HID Battery System value cap reading into a verified percentage `0..=100`.
/// Rejects ambiguous non-percentage usages (e.g., raw mAh/mWh or status flags) to prevent bogus readings (P1-08).
pub fn decode_hid_battery_cap_value(
    usage_page: u16,
    usage: u16,
    logical_min: i32,
    logical_max: i32,
    raw_value: u32,
) -> Option<u8> {
    if usage_page != USAGE_PAGE_BATTERY {
        return None;
    }
    let is_soc_usage = matches!(usage, USAGE_RELATIVE_SOC | USAGE_ABSOLUTE_SOC);
    let is_percent_remaining =
        usage == USAGE_REMAINING_CAPACITY && logical_min == 0 && logical_max == 100;
    if !is_soc_usage && !is_percent_remaining {
        return None;
    }
    if logical_min < 0 || logical_max <= logical_min || logical_max > 1000 {
        return None;
    }
    let val = raw_value as i64;
    let min = logical_min as i64;
    let max = logical_max as i64;
    if val < min || val > max {
        return None;
    }
    let scaled = ((val - min) * 100 + (max - min) / 2) / (max - min);
    Some(scaled.clamp(0, 100) as u8)
}

#[cfg(windows)]
fn try_read_hid_power_battery(
    iface: &HidInterfaceInfo,
    phys_key: &str,
) -> Option<RawBatteryReading> {
    use crate::providers::win_ffi::HIDP_CAPS;
    use std::ffi::c_void;
    use windows::Win32::Devices::HumanInterfaceDevice::{
        HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidP_Feature, HidP_GetUsageValue, HidP_GetValueCaps,
        PHIDP_PREPARSED_DATA,
    };

    let api = hid_apis()?;
    let handle = SafeHandle::open_hid(&iface.path, GENERIC_READ, false)?;

    let mut preparsed_raw: *mut c_void = std::ptr::null_mut();
    if unsafe { (api.HidD_GetPreparsedData)(handle.0, &mut preparsed_raw) } == 0
        || preparsed_raw.is_null()
    {
        return None;
    }

    struct PreparsedGuard {
        ptr: *mut c_void,
        free_fn: unsafe extern "system" fn(*mut c_void) -> u8,
    }
    impl Drop for PreparsedGuard {
        fn drop(&mut self) {
            unsafe {
                (self.free_fn)(self.ptr);
            }
        }
    }
    let _guard = PreparsedGuard {
        ptr: preparsed_raw,
        free_fn: api.HidD_FreePreparsedData,
    };

    let mut caps = HIDP_CAPS::default();
    if unsafe { (api.HidP_GetCaps)(preparsed_raw, &mut caps) } < 0
        || caps.NumberFeatureValueCaps == 0
        || caps.FeatureReportByteLength < 2
    {
        return None;
    }

    let mut count = caps.NumberFeatureValueCaps;
    let mut value_caps = vec![HIDP_VALUE_CAPS::default(); count as usize];
    let pp = PHIDP_PREPARSED_DATA(preparsed_raw as isize);
    let rc = unsafe { HidP_GetValueCaps(HidP_Feature, value_caps.as_mut_ptr(), &mut count, pp) };
    if rc != HIDP_STATUS_SUCCESS {
        return None;
    }
    value_caps.truncate(count as usize);

    // Search for an explicit, unambiguous Battery System percentage Value Cap.
    for cap in &value_caps {
        if cap.UsagePage != USAGE_PAGE_BATTERY || cap.IsRange {
            continue;
        }
        let usage = unsafe { cap.Anonymous.NotRange.Usage };
        let is_candidate = matches!(usage, USAGE_RELATIVE_SOC | USAGE_ABSOLUTE_SOC)
            || (usage == USAGE_REMAINING_CAPACITY && cap.LogicalMin >= 0 && cap.LogicalMax == 100);
        if !is_candidate {
            continue;
        }

        let mut buf = vec![0u8; caps.FeatureReportByteLength as usize];
        // P1-08: Populate the exact descriptor ReportID before invoking HidD_GetFeature!
        buf[0] = cap.ReportID;
        let ok = unsafe { (api.HidD_GetFeature)(handle.0, buf.as_mut_ptr(), buf.len() as u32) };
        if ok == 0 || buf[0] != cap.ReportID {
            continue;
        }

        let mut raw_val: u32 = 0;
        let status = unsafe {
            HidP_GetUsageValue(
                HidP_Feature,
                cap.UsagePage,
                Some(cap.LinkCollection),
                usage,
                &mut raw_val,
                pp,
                &buf,
            )
        };
        if status != HIDP_STATUS_SUCCESS {
            continue;
        }

        if let Some(pct) = decode_hid_battery_cap_value(
            cap.UsagePage,
            usage,
            cap.LogicalMin,
            cap.LogicalMax,
            raw_val,
        ) {
            let name = if iface.product.is_empty() {
                format!("HID Battery ({:04X}:{:04X})", iface.vid, iface.pid)
            } else {
                iface.product.clone()
            };
            let vendor = if iface.manufacturer.is_empty() {
                lookup_wireless_vendor(iface.vid)
                    .unwrap_or("HID Power")
                    .to_string()
            } else {
                iface.manufacturer.clone()
            };
            let inst = hid_device_instance_key(iface);
            let kind = infer_hid_kind(&name);
            let (transport, proto_label, _) = classify_hid_transport(&iface.path);
            return Some(RawBatteryReading {
                id: format!("hid-std:{:04x}:{:04x}:{inst}", iface.vid, iface.pid),
                merge_key: iface
                    .container_id
                    .as_ref()
                    .map(|c| format!("cid:{c}"))
                    .or_else(|| Some(format!("hid-std:{phys_key}"))),
                container_id: iface.container_id.clone(),
                name,
                vendor,
                kind,
                transport,
                protocol_label: proto_label.into(),
                source_priority: 65,
                percent: pct,
                precision: BatteryPrecision::Exact,
                charging: ChargingState::Unknown,
                connection: ConnectionState::Online,
                voltage_mv: None,
                native_eta_minutes: None,
                sub_batteries: None,
                source_note: Some("标准 HID 电池描述项 (0x85)".into()),
                retain_on_sleep: false,
                telemetry_unavailable: false,
                preserved_observed_at_ms: None,
            });
        }
    }

    None
}

#[cfg(not(windows))]
fn try_read_hid_power_battery(
    _iface: &HidInterfaceInfo,
    _phys_key: &str,
) -> Option<RawBatteryReading> {
    None
}

fn lookup_wireless_vendor(vid: u16) -> Option<&'static str> {
    KNOWN_WIRELESS_VENDORS
        .iter()
        .find(|&&(v, _)| v == vid)
        .map(|&(_, name)| name)
}

fn classify_hid_transport(path: &str) -> (TransportKind, &'static str, &'static str) {
    let lower = path.to_ascii_lowercase();
    if lower.contains("bthle") || lower.contains("00001812-") {
        (TransportKind::BluetoothLe, "BLE HID Battery", "BLE HID")
    } else if lower.contains("bthenum") || lower.contains("00001124-") {
        (
            TransportKind::BluetoothClassic,
            "BT HID Battery",
            "Bluetooth HID",
        )
    } else {
        (TransportKind::UsbHid, "HID Battery", "USB HID")
    }
}

pub fn infer_hid_kind(name: &str) -> DeviceKind {
    let lower = name.to_ascii_lowercase();
    if lower.contains("mouse")
        || lower.contains("viper")
        || lower.contains("basilisk")
        || lower.contains("deathadder")
        || lower.contains("aerox")
        || lower.contains("superlight")
        || lower.contains("keychron m")
        || lower.contains("lamzu")
        || lower.contains("wlmouse")
        || lower.contains("pulsar x")
    {
        DeviceKind::Mouse
    } else if lower.contains("keyboard")
        || lower.contains("keypad")
        || lower.contains("numpad")
        || lower.contains("keychron")
        || lower.contains("wooting")
        || lower.contains("nuphy")
    {
        DeviceKind::Keyboard
    } else if lower.contains("gamepad")
        || lower.contains("controller")
        || lower.contains("gamesir")
        || lower.contains("8bitdo")
        || lower.contains("flydigi")
        || lower.contains("pro controller")
    {
        DeviceKind::Gamepad
    } else if lower.contains("headset")
        || lower.contains("headphone")
        || lower.contains("arctis")
        || lower.contains("hyperx cloud")
        || lower.contains("cloud ii")
        || lower.contains("cloud alpha")
        || lower.contains("barracuda")
        || lower.contains("virtuoso")
    {
        DeviceKind::Headphones
    } else {
        DeviceKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hid_battery_cap_allows_zero_percent_and_rejects_raw_mah_or_wrong_page() {
        // 0% is valid and must NOT be discarded!
        assert_eq!(
            decode_hid_battery_cap_value(0x0085, 0x0066, 0, 100, 0),
            Some(0)
        );
        assert_eq!(
            decode_hid_battery_cap_value(0x0085, 0x0066, 0, 100, 100),
            Some(100)
        );
        assert_eq!(
            decode_hid_battery_cap_value(0x0085, 0x0064, 0, 200, 100),
            Some(50)
        );

        // RemainingCapacity with logical_max = 4500 (mAh) MUST be rejected as non-percentage!
        assert_eq!(
            decode_hid_battery_cap_value(0x0085, 0x0066, 0, 4500, 80),
            None
        );
        // Power Device page 0x0084 usage 0x0064 (PercentLoad) MUST be rejected!
        assert_eq!(
            decode_hid_battery_cap_value(0x0084, 0x0064, 0, 100, 42),
            None
        );
        // Out of logical range rejected!
        assert_eq!(
            decode_hid_battery_cap_value(0x0085, 0x0066, 0, 100, 101),
            None
        );
    }

    #[test]
    fn sleeping_supported_24g_receiver_never_pollutes_scan_drawer() {
        let receiver = HidInterfaceInfo {
            path: r"\\?\hid#vid_046d&pid_c543&mi_01&col01#test".into(),
            vid: 0x046D,
            pid: 0xC543,
            usage_page: 0xFF00,
            usage: 0x0002,
            input_len: 20,
            output_len: 20,
            feature_len: 0,
            product: "USB Receiver".into(),
            manufacturer: "Logitech".into(),
            serial: String::new(),
            container_id: Some("11111111-2222-3333-4444-555555555555".into()),
        };
        let mut a = receiver.clone();
        a.container_id = None;
        let mut b = a.clone();
        b.path = b.path.replace("test", "port2");
        assert_ne!(hid_physical_device_key(&a), hid_physical_device_key(&b));
        let old = super::super::win_ffi::previous_path_key(&a);
        assert!(old.is_some());
        assert_eq!(old, super::super::win_ffi::previous_path_key(&b));
        b.path = a.path.replace("col01", "col02");
        assert_eq!(hid_physical_device_key(&a), hid_physical_device_key(&b));
        let phys = hid_physical_device_key(&receiver);
        let handled = HashSet::new();
        let mut sleeping = HashSet::new();
        sleeping.insert(phys);

        let out = probe(std::slice::from_ref(&receiver), &handled, &sleeping);
        assert!(out.unrecognized.is_empty());

        // A SECOND distinct physical device sharing the same VID:PID MUST NOT be globally silenced!
        let mut second_physical = receiver;
        second_physical.container_id = Some("99999999-8888-7777-6666-555555555555".into());
        let out2 = probe(&[second_physical], &handled, &sleeping);
        assert_eq!(out2.unrecognized.len(), 1);
    }

    #[test]
    fn keychron_mice_and_bluetooth_hid_paths_classify_accurately() {
        assert_eq!(infer_hid_kind("Keychron M3 4K"), DeviceKind::Mouse);
        assert_eq!(infer_hid_kind("Keychron M6"), DeviceKind::Mouse);
        assert_eq!(infer_hid_kind("Keychron Q1 Pro"), DeviceKind::Keyboard);
        assert_eq!(infer_hid_kind("Cloud Storage Key"), DeviceKind::Other);
        assert_eq!(
            infer_hid_kind("HyperX Cloud III Wireless"),
            DeviceKind::Headphones
        );

        assert_eq!(
            classify_hid_transport(
                r"\\?\hid#{00001812-0000-1000-8000-00805f9b34fb}_dev_112233445566"
            )
            .0,
            TransportKind::BluetoothLe
        );
        assert_eq!(
            classify_hid_transport(r"\\?\hid#bthenum#dev_112233445566").0,
            TransportKind::BluetoothClassic
        );
        assert_eq!(
            classify_hid_transport(r"\\?\hid#vid_046d&pid_c548#7&1234").0,
            TransportKind::UsbHid
        );
    }

    proptest::proptest! {
        #[test]
        fn prop_hid_battery_cap_scaling_always_stays_within_0_to_100(
            min_v in 0i32..=200,
            span in 1i32..=800,
            raw in 0u32..=1200,
            usage_idx in 0usize..3,
        ) {
            let max_v = min_v + span;
            let usage = [USAGE_RELATIVE_SOC, USAGE_ABSOLUTE_SOC, USAGE_REMAINING_CAPACITY][usage_idx];
            if let Some(pct) = decode_hid_battery_cap_value(USAGE_PAGE_BATTERY, usage, min_v, max_v, raw) {
                proptest::prop_assert!(pct <= 100);
                proptest::prop_assert!((min_v as u32..=max_v as u32).contains(&raw));
            }
        }
    }
}
