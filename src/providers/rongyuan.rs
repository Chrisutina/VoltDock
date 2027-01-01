//! Rongyuan / YICHIP 2.4GHz wireless peripheral provider (VID 0x3151, v2).
//! - Whitelisted to verified 0xFFFF:0002 (65-byte feature report) wireless dongles.
//! - Reports present dongle prefixes so sleeping keyboards (like VGN Neon75 Extreme) remain
//!   gracefully visible as `Sleeping (Cached)` in the Device Registry instead of disappearing.

use std::collections::HashSet;
use std::time::Duration;

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, DeviceKind, RawBatteryReading, TransportKind,
};
use crate::providers::win_ffi::{
    GENERIC_READ, GENERIC_WRITE, HidInterfaceInfo, SafeHandle, hid_apis, hid_device_instance_key,
    hid_physical_device_key,
};

const RONGYUAN_VID: u16 = 0x3151;
const VENDOR_USAGE_PAGE: u16 = 0xFFFF;
const VENDOR_USAGE: u16 = 0x0002;
const FEATURE_LEN: usize = 65;
const CMD_BATTERY_QUERY: u8 = 0xF7;
const CMD_BATTERY_CHECKSUM: u8 = 0x08;

pub struct RongyuanProbeOutput {
    pub readings: Vec<RawBatteryReading>,
    pub present_prefixes: HashSet<String>,
    pub handled_instances: HashSet<String>,
    pub present_instances: HashSet<String>,
}

pub fn probe(interfaces: &[HidInterfaceInfo]) -> RongyuanProbeOutput {
    let Some(api) = hid_apis() else {
        return RongyuanProbeOutput {
            readings: Vec::new(),
            present_prefixes: HashSet::new(),
            handled_instances: HashSet::new(),
            present_instances: HashSet::new(),
        };
    };

    let mut readings = Vec::new();
    let mut present_prefixes = HashSet::new();
    let mut handled_instances = HashSet::new();
    let mut present_instances = HashSet::new();
    let mut seen_instances = HashSet::new();

    for iface in interfaces {
        if iface.vid != RONGYUAN_VID
            || iface.pid != 0x5055
            || iface.usage_page != VENDOR_USAGE_PAGE
            || iface.usage != VENDOR_USAGE
            || iface.feature_len as usize != FEATURE_LEN
        {
            continue;
        }
        let inst = hid_device_instance_key(iface);
        let phys_key = hid_physical_device_key(iface);
        present_instances.insert(phys_key.clone());
        present_prefixes.insert(format!(
            "rongyuan:{:04x}:{:04x}:{inst}",
            iface.vid, iface.pid
        ));

        if seen_instances.contains(&inst) {
            continue;
        }

        let Some(handle) = SafeHandle::open_hid(&iface.path, GENERIC_READ | GENERIC_WRITE, false)
        else {
            continue;
        };

        let mut tx = [0u8; FEATURE_LEN];
        tx[0] = 0x00;
        tx[1] = CMD_BATTERY_QUERY;
        tx[8] = CMD_BATTERY_CHECKSUM;

        let ok_set = unsafe { (api.HidD_SetFeature)(handle.0, tx.as_ptr(), FEATURE_LEN as u32) };
        if ok_set == 0 {
            continue;
        }
        // Adaptive wait: most 2.4G dongles answer within ~10-12ms; retry once at +25ms if still busy.
        let mut parsed = None;
        for delay_ms in [12u64, 25u64] {
            std::thread::sleep(Duration::from_millis(delay_ms));
            let mut rx = [0u8; FEATURE_LEN];
            let ok_get =
                unsafe { (api.HidD_GetFeature)(handle.0, rx.as_mut_ptr(), FEATURE_LEN as u32) };
            if ok_get != 0
                && let Some(hit) = parse_rongyuan_f7(&rx)
            {
                parsed = Some(hit);
                break;
            }
        }

        if let Some((percent, online)) = parsed {
            seen_instances.insert(inst.clone());
            handled_instances.insert(phys_key);
            let clean_name = clean_dongle_name(&iface.product, iface.pid);
            let vendor = infer_vendor(&clean_name);
            let kind = infer_kind(&clean_name);
            readings.push(RawBatteryReading {
                id: format!("rongyuan:{:04x}:{:04x}:{inst}", iface.vid, iface.pid),
                merge_key: None,
                container_id: iface.container_id.clone(),
                name: clean_name,
                vendor,
                kind,
                transport: TransportKind::Rf24G,
                protocol_label: "2.4G RF".to_string(),
                source_priority: 90,
                percent,
                precision: BatteryPrecision::Exact,
                charging: ChargingState::Unknown,
                connection: if online {
                    ConnectionState::Online
                } else {
                    ConnectionState::Sleeping
                },
                voltage_mv: None,
                native_eta_minutes: None,
                sub_batteries: None,
                source_note: Some("2.4G 接收器查询（不含充电位）".into()),
                retain_on_sleep: true,
                telemetry_unavailable: false,
                preserved_observed_at_ms: None,
            });
        }
    }

    RongyuanProbeOutput {
        readings,
        present_prefixes,
        handled_instances,
        present_instances,
    }
}

pub fn parse_rongyuan_f7(resp: &[u8]) -> Option<(u8, bool)> {
    if resp.len() != FEATURE_LEN || resp[0] != 0 || resp[1] != 0 {
        return None;
    }
    let pct = resp[2];
    if pct == 0 || pct > 100 {
        return None;
    }
    let has_status_signal = resp[5] != 0 || resp[6] != 0 || resp[7] != 0;
    let sleeping_flag = resp[4] != 0 && resp[5] == 0;
    let online = has_status_signal && !sleeping_flag;
    Some((pct, online))
}

pub fn clean_dongle_name(product: &str, pid: u16) -> String {
    let mut name = product.trim().to_string();
    for suffix in [
        " 2.4G Dongle",
        " 2.4GHz Dongle",
        " 2.4G Receiver",
        " Wireless Receiver",
        " Dongle",
        " Receiver",
    ] {
        if let Some(stripped) = name.strip_suffix(suffix) {
            name = stripped.trim().to_string();
        }
    }
    if name.is_empty() {
        format!("Wireless 2.4G ({pid:04X})")
    } else {
        name
    }
}

fn infer_vendor(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("vgn") || lower.contains("vxe") {
        "VGN".into()
    } else if lower.contains("atk") {
        "ATK".into()
    } else if lower.contains("monsgeek") {
        "MonsGeek".into()
    } else if lower.contains("akko") {
        "Akko".into()
    } else if lower.contains("aula") {
        "AULA".into()
    } else if lower.contains("epomaker") {
        "Epomaker".into()
    } else {
        "2.4G Wireless".into()
    }
}

fn infer_kind(name: &str) -> DeviceKind {
    let lower = name.to_ascii_lowercase();
    if lower.contains("mouse")
        || lower.contains("dragonfly")
        || lower.contains("f1 ")
        || lower.contains("r1 ")
    {
        DeviceKind::Mouse
    } else {
        DeviceKind::Keyboard
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_vgn_and_detects_sleep() {
        let mut resp = [0u8; 65];
        resp[..8].copy_from_slice(&[0x00, 0x00, 0x64, 0x00, 0x00, 0x01, 0x01, 0x01]);
        assert_eq!(parse_rongyuan_f7(&resp), Some((100, true)));

        let mut stale = [0u8; 65];
        stale[2] = 80;
        assert_eq!(parse_rongyuan_f7(&stale), Some((80, false)));
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn f7_rejects_echo_and_truncated_reports() {
        let mut f = [0; FEATURE_LEN];
        f[2] = 45;
        assert!(parse_rongyuan_f7(&f[..8]).is_none());
        f[1] = CMD_BATTERY_QUERY;
        assert!(parse_rongyuan_f7(&f).is_none());
    }
}
