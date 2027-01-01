//! Logitech HID++ 2.0 wireless battery provider (v2).
//! - Reports honest `BatteryPrecision`: `Exact` (0x1004 SoC / 0x1000), `Tiered` (0x1004 milestone-only), `Estimated` (0x1001 voltage curve).
//! - Emits active receiver prefixes so the Device Registry retains sleeping Logitech devices gracefully.
//! - Zero Mutex held across HID I/O; full header + rotating `sw_id` + ping `0x5A` verification.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, DeviceKind, RawBatteryReading, TransportKind,
};
use crate::providers::win_ffi::{
    GENERIC_READ, GENERIC_WRITE, HidInterfaceInfo, SafeHandle, extract_bt_addr_from_device_path,
    hid_device_instance_key, hid_physical_device_key,
};

const LOGITECH_VID: u16 = 0x046D;
const HIDPP_USAGE_PAGE_USB: u16 = 0xFF00;
const HIDPP_USAGE_PAGE_BLE: u16 = 0xFF43;
const HIDPP_USAGE_BLE_LONG: u16 = 0x0202;
const HIDPP_LONG_REPORT_ID: u8 = 0x11;
const HIDPP_LONG_LEN: usize = 20;
const HIDPP_ERROR_10: u8 = 0x8F;
const HIDPP_ERROR_20: u8 = 0xFF;

const FEAT_UNIFIED_BATTERY: u16 = 0x1004;
const FEAT_BATTERY_STATUS: u16 = 0x1000;
const FEAT_BATTERY_VOLTAGE: u16 = 0x1001;
const FEAT_DEVICE_NAME: u16 = 0x0005;

const PING_ECHO_BYTE: u8 = 0x5A;
const PING_TIMEOUT_MS: u32 = 20;
const READ_TIMEOUT_MS: u32 = 80;
const MAX_SKIP_PACKETS: usize = 8;
const CACHE_TTL: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
struct CachedLogiSlot {
    battery_feature_id: u16,
    battery_feature_idx: u8,
    supports_soc: bool,
    name: String,
    kind: DeviceKind,
    cached_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExchangeError {
    TimeoutOrIo,
    DeviceError(u8),
}

pub struct LogitechProbeOutput {
    pub readings: Vec<RawBatteryReading>,
    pub present_prefixes: HashSet<String>,
    pub handled_instances: HashSet<String>,
    pub present_instances: HashSet<String>,
}

const EMPTY_SLOT_TTL: Duration = Duration::from_secs(60);

fn slot_cache() -> &'static Mutex<HashMap<(String, u8), CachedLogiSlot>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, u8), CachedLogiSlot>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Negative cache for unoccupied secondary receiver slots (`dev_idx >= 2`, e.g. slots 2..6 on a
/// 1-device Lightspeed receiver). Slot 1 is ALWAYS probed live so sleeping mice wake in <1.5s!
fn empty_slot_cache() -> &'static Mutex<HashMap<(String, u8), Instant>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, u8), Instant>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Invalidates cached HID++ slot descriptors on USB/PnP hotplug so cable charging switches
/// and newly paired Logitech peripherals are discovered immediately without waiting for TTL.
pub fn clear_slot_cache() {
    slot_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    empty_slot_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn next_sw_id() -> u8 {
    static COUNTER: AtomicU8 = AtomicU8::new(2);
    loop {
        let cur = COUNTER.load(Ordering::Relaxed);
        let next = if cur >= 0x0F { 0x02 } else { cur + 1 };
        if COUNTER
            .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return cur;
        }
    }
}

fn is_hidpp_long_interface(iface: &HidInterfaceInfo) -> bool {
    if iface.vid != LOGITECH_VID
        || (iface.input_len as usize) < HIDPP_LONG_LEN
        || (iface.output_len as usize) < HIDPP_LONG_LEN
    {
        return false;
    }
    if iface.usage_page == HIDPP_USAGE_PAGE_USB {
        // Accept standard 20B HID++ Long (0x11) on both USB receivers AND wired USB-C charging mice.
        return iface.input_len as usize == HIDPP_LONG_LEN
            && iface.output_len as usize == HIDPP_LONG_LEN;
    }
    iface.usage_page == HIDPP_USAGE_PAGE_BLE && iface.usage == HIDPP_USAGE_BLE_LONG
}

fn is_likely_direct_wired_logitech(iface: &HidInterfaceInfo) -> bool {
    // Receivers live in 0xC5xx (Unifying, Bolt, Lightspeed); direct USB-C mice/keyboards live in 0xC0xx/0xC3xx/0xBxxx.
    (iface.pid & 0xFF00) != 0xC500 && !iface.product.to_ascii_lowercase().contains("receiver")
}

fn is_single_slot_lightspeed_receiver(pid: u16) -> bool {
    // Lightspeed single-device receivers (PRO/PRO 2/Superlight/G915/G305/G502X/etc.) only ever pair slot 1.
    // Multi-device Unifying (0xC52B/0xC532) and Logi Bolt (0xC548) continue scanning slots 1..=6.
    matches!(
        pid,
        0xC539 | 0xC53A | 0xC53D | 0xC53F | 0xC541 | 0xC543 | 0xC545 | 0xC547 | 0xC54D
    )
}

pub fn probe(interfaces: &[HidInterfaceInfo]) -> LogitechProbeOutput {
    let mut readings = Vec::new();
    let mut present_prefixes = HashSet::new();
    let mut handled_instances = HashSet::new();
    let mut present_instances = HashSet::new();
    let mut seen_paths = HashSet::new();

    for iface in interfaces {
        if !is_hidpp_long_interface(iface) {
            continue;
        }
        if !seen_paths.insert(iface.path.clone()) {
            continue;
        }

        let is_ble = iface.usage_page == HIDPP_USAGE_PAGE_BLE;
        let inst = hid_device_instance_key(iface);
        let phys_key = hid_physical_device_key(iface);
        present_instances.insert(phys_key.clone());
        if !is_ble {
            present_prefixes.insert(format!("logi:{:04x}:{:04x}:{inst}:", iface.vid, iface.pid));
        }

        let Some(handle) = SafeHandle::open_hid(&iface.path, GENERIC_READ | GENERIC_WRITE, true)
        else {
            continue;
        };

        if is_ble {
            if let Some(reading) = query_device(&handle, iface, 0xFF, true)
                .or_else(|| query_device(&handle, iface, 0x00, true))
            {
                handled_instances.insert(phys_key);
                readings.push(reading);
            }
            continue;
        }

        let is_direct_wired = is_likely_direct_wired_logitech(iface);
        // Fast path for direct USB-C wired charging Logitech mice/keyboards: query 0xFF first (avoids slot timeouts!).
        if is_direct_wired && let Some(reading) = query_device(&handle, iface, 0xFF, false) {
            handled_instances.insert(phys_key);
            readings.push(reading);
            continue;
        }

        let max_slot: u8 = if is_single_slot_lightspeed_receiver(iface.pid) {
            1
        } else {
            6
        };
        let mut found_on_receiver = false;
        let mut consecutive_timeouts = 0u8;
        for dev_idx in 1u8..=max_slot {
            if dev_idx >= 2 {
                let skip_empty = empty_slot_cache()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(iface.path.clone(), dev_idx))
                    .is_some_and(|t| t.elapsed() < EMPTY_SLOT_TTL);
                if skip_empty {
                    continue;
                }
            }
            match probe_slot_or_reason(&handle, iface, dev_idx, false) {
                Ok(reading) => {
                    found_on_receiver = true;
                    consecutive_timeouts = 0;
                    handled_instances.insert(phys_key.clone());
                    readings.push(reading);
                }
                // Only definitively unpaired secondary slots (HID++ ERR_UNKNOWN_DEVICE 0x09) enter
                // the 60s negative cache; BUSY/sleeping/transient discovery failures retry next tick!
                Err(SlotMiss::DefinitivelyUnpaired) => {
                    consecutive_timeouts = 0;
                    if dev_idx >= 2 {
                        empty_slot_cache()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert((iface.path.clone(), dev_idx), Instant::now());
                    }
                }
                Err(SlotMiss::Transient) => {
                    consecutive_timeouts = 0;
                }
                Err(SlotMiss::Timeout) => {
                    consecutive_timeouts += 1;
                    // Only bail early on direct USB wired devices (never abort multi-slot receivers
                    // when slots 1-2 happen to be asleep!).
                    if is_direct_wired && !found_on_receiver && consecutive_timeouts >= 2 {
                        break;
                    }
                }
            }
        }

        // Only direct-wired devices respond on 0xFF; never waste a 20ms timeout probing 0xFF on a 0xC5xx USB receiver!
        if !found_on_receiver
            && is_direct_wired
            && let Some(reading) = query_device(&handle, iface, 0xFF, false)
        {
            handled_instances.insert(phys_key);
            readings.push(reading);
        }
    }

    LogitechProbeOutput {
        readings,
        present_prefixes,
        handled_instances,
        present_instances,
    }
}

enum SlotMiss {
    DefinitivelyUnpaired,
    Transient,
    Timeout,
}

fn probe_slot_or_reason(
    handle: &SafeHandle,
    iface: &HidInterfaceInfo,
    dev_idx: u8,
    is_ble: bool,
) -> Result<RawBatteryReading, SlotMiss> {
    let cache_key = (iface.path.clone(), dev_idx);

    let cached = {
        let guard = slot_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&cache_key)
            .filter(|c| c.cached_at.elapsed() < CACHE_TTL)
            .cloned()
    };

    if let Some(c) = cached {
        if let Ok((percent, charging, voltage_mv, precision)) = read_battery_by_feature(
            handle,
            dev_idx,
            c.battery_feature_id,
            c.battery_feature_idx,
            c.supports_soc,
        ) {
            return Ok(build_reading(
                iface, dev_idx, c.name, c.kind, is_ble, percent, precision, charging, voltage_mv,
            ));
        }
        slot_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&cache_key);
    }

    match ping_slot(handle, dev_idx) {
        Ok(()) => {}
        // HID++ 0x09 = ERR_UNKNOWN_DEVICE (unpaired receiver slot).
        // Other device errors (0x08 RESOURCE/BUSY, 0x05 HW, 0x0A LINK) are transient -> retry next tick!
        Err(ExchangeError::DeviceError(0x09)) => return Err(SlotMiss::DefinitivelyUnpaired),
        Err(ExchangeError::DeviceError(_)) => return Err(SlotMiss::Transient),
        Err(ExchangeError::TimeoutOrIo) => return Err(SlotMiss::Timeout),
    }

    discover_and_cache(handle, iface, dev_idx, is_ble).ok_or(SlotMiss::Transient)
}

fn query_device(
    handle: &SafeHandle,
    iface: &HidInterfaceInfo,
    dev_idx: u8,
    is_ble: bool,
) -> Option<RawBatteryReading> {
    probe_slot_or_reason(handle, iface, dev_idx, is_ble).ok()
}

fn discover_and_cache(
    handle: &SafeHandle,
    iface: &HidInterfaceInfo,
    dev_idx: u8,
    is_ble: bool,
) -> Option<RawBatteryReading> {
    let mut chosen = None;
    for feat_id in [
        FEAT_UNIFIED_BATTERY,
        FEAT_BATTERY_STATUS,
        FEAT_BATTERY_VOLTAGE,
    ] {
        let Some(feat_idx) = get_feature_index(handle, dev_idx, feat_id) else {
            continue;
        };
        let supports_soc = if feat_id == FEAT_UNIFIED_BATTERY {
            query_unified_supports_soc(handle, dev_idx, feat_idx)
        } else {
            true
        };
        if let Ok((percent, charging, voltage_mv, precision)) =
            read_battery_by_feature(handle, dev_idx, feat_id, feat_idx, supports_soc)
        {
            chosen = Some((
                feat_id,
                feat_idx,
                supports_soc,
                percent,
                charging,
                voltage_mv,
                precision,
            ));
            break;
        }
    }
    let (feat_id, feat_idx, supports_soc, percent, charging, voltage_mv, precision) = chosen?;

    let fallback = if iface.product.is_empty() || iface.product.eq_ignore_ascii_case("USB Receiver")
    {
        format!("Logitech HID++ #{dev_idx}")
    } else {
        iface.product.clone()
    };
    let (name, kind) = query_device_name_and_kind(handle, dev_idx, &fallback);

    slot_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            (iface.path.clone(), dev_idx),
            CachedLogiSlot {
                battery_feature_id: feat_id,
                battery_feature_idx: feat_idx,
                supports_soc,
                name: name.clone(),
                kind,
                cached_at: Instant::now(),
            },
        );

    Some(build_reading(
        iface, dev_idx, name, kind, is_ble, percent, precision, charging, voltage_mv,
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_reading(
    iface: &HidInterfaceInfo,
    dev_idx: u8,
    name: String,
    kind: DeviceKind,
    is_ble: bool,
    percent: u8,
    precision: BatteryPrecision,
    charging: ChargingState,
    voltage_mv: Option<u16>,
) -> RawBatteryReading {
    let inst = hid_device_instance_key(iface);
    let source_note = match precision {
        BatteryPrecision::Exact => None,
        BatteryPrecision::Tiered => Some("HID++ 档位上报".into()),
        BatteryPrecision::Estimated => Some("电压曲线估算".into()),
    };
    // P1-06: USB receivers identify uniquely by physical receiver instance + slot (`merge_key: None`),
    // so two identical MX Masters never falsely merge. BLE HID++ merges with WinRT GATT via physical
    // ContainerId or BT MAC address, never by device name!
    let merge_key = if is_ble {
        iface
            .container_id
            .as_ref()
            .map(|c| format!("cid:{c}"))
            .or_else(|| {
                extract_bt_addr_from_device_path(&iface.path).map(|mac| format!("bt-addr:{mac}"))
            })
    } else {
        None
    };

    RawBatteryReading {
        id: format!(
            "logi:{:04x}:{:04x}:{inst}:{dev_idx:02x}",
            iface.vid, iface.pid
        ),
        merge_key,
        container_id: iface.container_id.clone(),
        name,
        vendor: "Logitech".to_string(),
        kind,
        transport: if is_ble {
            TransportKind::BluetoothLe
        } else {
            TransportKind::HidPlusPlus
        },
        protocol_label: if is_ble {
            "HID++ BLE".to_string()
        } else {
            "HID++ 2.0".to_string()
        },
        source_priority: 95,
        percent,
        precision,
        charging,
        connection: ConnectionState::Online,
        voltage_mv,
        native_eta_minutes: None,
        sub_batteries: None,
        source_note,
        retain_on_sleep: !is_ble,
        telemetry_unavailable: false,
        preserved_observed_at_ms: None,
    }
}

pub fn classify_hidpp_response(
    rx: &[u8],
    dev_idx: u8,
    feat_idx: u8,
    fn_id: u8,
    sw_id: u8,
) -> Option<Result<(), ExchangeError>> {
    if rx.len() < 7 {
        return None;
    }
    let dev_match = rx[1] == dev_idx || (dev_idx == 0xFF && rx[1] == 0x00);
    if !dev_match {
        return None;
    }
    if matches!(rx[0], 0x10 | HIDPP_LONG_REPORT_ID)
        && rx[2] == HIDPP_ERROR_10
        && rx[3] == feat_idx
        && rx[4] == ((fn_id & 15) << 4 | (sw_id & 15))
    {
        return Some(Err(ExchangeError::DeviceError(rx[5])));
    }
    if rx[0] == HIDPP_LONG_REPORT_ID
        && rx[2] == HIDPP_ERROR_20
        && rx[3] == feat_idx
        && rx[4] == (((fn_id & 0x0F) << 4) | (sw_id & 0x0F))
    {
        return Some(Err(ExchangeError::DeviceError(rx[5])));
    }
    if rx[0] == HIDPP_LONG_REPORT_ID
        && rx[2] == feat_idx
        && (rx[3] >> 4) == (fn_id & 0x0F)
        && (rx[3] & 0x0F) == (sw_id & 0x0F)
    {
        return Some(Ok(()));
    }
    None
}

fn hidpp_exchange(
    handle: &SafeHandle,
    dev_idx: u8,
    feat_idx: u8,
    fn_id: u8,
    params: &[u8],
    timeout_ms: u32,
) -> Result<[u8; HIDPP_LONG_LEN], ExchangeError> {
    let sw_id = next_sw_id();
    let mut tx = [0u8; HIDPP_LONG_LEN];
    tx[0] = HIDPP_LONG_REPORT_ID;
    tx[1] = dev_idx;
    tx[2] = feat_idx;
    tx[3] = ((fn_id & 0x0F) << 4) | (sw_id & 0x0F);
    let copy_len = params.len().min(HIDPP_LONG_LEN - 4);
    tx[4..4 + copy_len].copy_from_slice(&params[..copy_len]);

    if !handle.write_overlapped(&tx, timeout_ms) {
        return Err(ExchangeError::TimeoutOrIo);
    }

    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut rx = [0u8; HIDPP_LONG_LEN];
    for _ in 0..MAX_SKIP_PACKETS {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        let Some(n) = handle.read_overlapped(&mut rx, rem.as_millis().max(1) as u32) else {
            return Err(ExchangeError::TimeoutOrIo);
        };
        if rx[0] == HIDPP_LONG_REPORT_ID && n != HIDPP_LONG_LEN {
            continue;
        }
        if let Some(outcome) = classify_hidpp_response(&rx[..n], dev_idx, feat_idx, fn_id, sw_id) {
            return outcome.map(|()| rx);
        }
    }
    Err(ExchangeError::TimeoutOrIo)
}

fn ping_slot(handle: &SafeHandle, dev_idx: u8) -> Result<(), ExchangeError> {
    let resp = hidpp_exchange(
        handle,
        dev_idx,
        0x00,
        0x01,
        &[0x00, 0x00, PING_ECHO_BYTE],
        PING_TIMEOUT_MS,
    )?;
    if resp[6] == PING_ECHO_BYTE {
        Ok(())
    } else {
        Err(ExchangeError::TimeoutOrIo)
    }
}

fn get_feature_index(handle: &SafeHandle, dev_idx: u8, feature_id: u16) -> Option<u8> {
    let resp = hidpp_exchange(
        handle,
        dev_idx,
        0x00,
        0x00,
        &[(feature_id >> 8) as u8, (feature_id & 0xFF) as u8],
        READ_TIMEOUT_MS,
    )
    .ok()?;
    if resp[4] == 0 { None } else { Some(resp[4]) }
}

fn query_unified_supports_soc(handle: &SafeHandle, dev_idx: u8, feat_idx: u8) -> bool {
    // P2-06: When capability query fails, degrade honestly to milestone/Tiered instead of
    // assuming SoC is supported (which could turn a milestone device's 0% byte into Exact 0%).
    match hidpp_exchange(handle, dev_idx, feat_idx, 0x00, &[], READ_TIMEOUT_MS) {
        Ok(resp) => (resp[5] & 0x02) != 0,
        Err(_) => false,
    }
}

fn read_battery_by_feature(
    handle: &SafeHandle,
    dev_idx: u8,
    feature_id: u16,
    feat_idx: u8,
    supports_soc: bool,
) -> Result<(u8, ChargingState, Option<u16>, BatteryPrecision), ExchangeError> {
    match feature_id {
        FEAT_UNIFIED_BATTERY => {
            let st = hidpp_exchange(handle, dev_idx, feat_idx, 0x01, &[], READ_TIMEOUT_MS)?;
            parse_unified_battery(&st, supports_soc)
                .map(|(pct, ch, prec)| (pct, ch, None, prec))
                .ok_or(ExchangeError::TimeoutOrIo)
        }
        FEAT_BATTERY_STATUS => {
            let st = hidpp_exchange(handle, dev_idx, feat_idx, 0x00, &[], READ_TIMEOUT_MS)?;
            parse_battery_status(&st)
                .map(|(pct, ch)| (pct, ch, None, BatteryPrecision::Exact))
                .ok_or(ExchangeError::TimeoutOrIo)
        }
        FEAT_BATTERY_VOLTAGE => {
            let st = hidpp_exchange(handle, dev_idx, feat_idx, 0x00, &[], READ_TIMEOUT_MS)?;
            parse_battery_voltage(&st)
                .map(|(pct, ch, mv)| (pct, ch, Some(mv), BatteryPrecision::Estimated))
                .ok_or(ExchangeError::TimeoutOrIo)
        }
        _ => Err(ExchangeError::TimeoutOrIo),
    }
}

fn query_device_name_and_kind(
    handle: &SafeHandle,
    dev_idx: u8,
    fallback_name: &str,
) -> (String, DeviceKind) {
    let Some(name_idx) = get_feature_index(handle, dev_idx, FEAT_DEVICE_NAME) else {
        return (
            fallback_name.to_string(),
            infer_logi_kind_from_name(fallback_name),
        );
    };

    let name = (|| -> Option<String> {
        let len_resp =
            hidpp_exchange(handle, dev_idx, name_idx, 0x00, &[], READ_TIMEOUT_MS).ok()?;
        let total = len_resp[4] as usize;
        if total == 0 || total > 96 {
            return None;
        }
        let mut bytes = Vec::with_capacity(total);
        let mut off = 0usize;
        while off < total {
            let chunk = hidpp_exchange(
                handle,
                dev_idx,
                name_idx,
                0x01,
                &[off as u8],
                READ_TIMEOUT_MS,
            )
            .ok()?;
            let take = (total - off).min(16);
            bytes.extend_from_slice(&chunk[4..4 + take]);
            off += take;
        }
        let s = String::from_utf8_lossy(&bytes)
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if s.is_empty() { None } else { Some(s) }
    })()
    .unwrap_or_else(|| fallback_name.to_string());

    let kind = hidpp_exchange(handle, dev_idx, name_idx, 0x02, &[], READ_TIMEOUT_MS)
        .ok()
        .map(|r| map_hidpp_device_type(r[4], &name))
        .unwrap_or_else(|| infer_logi_kind_from_name(&name));

    (name, kind)
}

pub fn parse_unified_battery(
    resp: &[u8],
    supports_soc: bool,
) -> Option<(u8, ChargingState, BatteryPrecision)> {
    if resp.len() < 7 || resp[0] != HIDPP_LONG_REPORT_ID {
        return None;
    }
    let soc = resp[4];
    let level_mask = resp[5];
    let charging_byte = resp[6];

    let charging = match charging_byte {
        0 => ChargingState::Discharging,
        1 | 2 => ChargingState::Charging,
        3 => ChargingState::Full,
        4 => ChargingState::Error,
        _ => ChargingState::Unknown,
    };

    if supports_soc {
        if soc > 100 {
            return None;
        }
        let pct = if soc == 0 && charging == ChargingState::Full {
            100
        } else {
            soc
        };
        return Some((pct, charging, BatteryPrecision::Exact));
    }

    if level_mask > 8 || level_mask.count_ones() > 1 {
        return None;
    }
    let pct = if level_mask != 0 {
        match level_mask {
            m if (m & 0x08) != 0 => 95,
            m if (m & 0x04) != 0 => 60,
            m if (m & 0x02) != 0 => 20,
            m if (m & 0x01) != 0 => 5,
            _ => return None,
        }
    } else if charging == ChargingState::Full {
        100
    } else {
        return None;
    };

    Some((pct, charging, BatteryPrecision::Tiered))
}

pub fn parse_battery_status(resp: &[u8]) -> Option<(u8, ChargingState)> {
    if resp.len() < 7 || resp[0] != HIDPP_LONG_REPORT_ID {
        return None;
    }
    let raw_level = resp[4];
    let status = resp[6];
    let charging = match status {
        0 => ChargingState::Discharging,
        1 | 2 | 4 => ChargingState::Charging,
        3 => ChargingState::Full,
        5..=7 => ChargingState::Error,
        _ => ChargingState::Unknown,
    };
    let level = if charging == ChargingState::Full && raw_level == 0 {
        100
    } else if raw_level <= 100 {
        raw_level
    } else {
        return None;
    };
    Some((level, charging))
}

pub fn parse_battery_voltage(resp: &[u8]) -> Option<(u8, ChargingState, u16)> {
    if resp.len() < 7 || resp[0] != HIDPP_LONG_REPORT_ID {
        return None;
    }
    let mv = u16::from_be_bytes([resp[4], resp[5]]);
    if !(2500..=5000).contains(&mv) {
        return None;
    }
    let flags = resp[6];
    let charging = if (flags & 0x80) != 0 {
        match flags & 0x07 {
            0 => ChargingState::Charging,
            1 => ChargingState::Full,
            2 => ChargingState::ExternalPower,
            3..=7 => ChargingState::Error,
            _ => ChargingState::Unknown,
        }
    } else {
        ChargingState::Discharging
    };
    Some((lipo_mv_to_percent(mv), charging, mv))
}

pub fn lipo_mv_to_percent(mv: u16) -> u8 {
    const LUT: &[(u16, u8)] = &[
        (3500, 0),
        (3650, 10),
        (3720, 20),
        (3770, 35),
        (3820, 50),
        (3900, 70),
        (4020, 85),
        (4120, 95),
        (4180, 100),
    ];
    if mv <= LUT[0].0 {
        return 0;
    }
    if mv >= LUT[LUT.len() - 1].0 {
        return 100;
    }
    for win in LUT.windows(2) {
        let (v0, p0) = win[0];
        let (v1, p1) = win[1];
        if mv >= v0 && mv <= v1 {
            let num = (mv - v0) as u32 * (p1 - p0) as u32;
            let den = (v1 - v0) as u32;
            return p0 + ((num + den / 2) / den) as u8;
        }
    }
    100
}

fn map_hidpp_device_type(code: u8, name: &str) -> DeviceKind {
    match code {
        0 | 2 => DeviceKind::Keyboard,
        3..=5 => DeviceKind::Mouse,
        8 => DeviceKind::Headphones,
        _ => infer_logi_kind_from_name(name),
    }
}

fn infer_logi_kind_from_name(name: &str) -> DeviceKind {
    let lower = name.to_ascii_lowercase();
    if lower.contains("key")
        || lower.contains("k380")
        || lower.contains("g915")
        || lower.contains("mx mech")
    {
        DeviceKind::Keyboard
    } else if lower.contains("headset")
        || lower.contains("g733")
        || lower.contains("g pro x 2")
        || lower.contains("zone")
    {
        DeviceKind::Headphones
    } else {
        DeviceKind::Mouse
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn parses_real_pro_2_and_honest_precision_tiers() {
        let raw = [0x11, 0x01, 0x07, 0x1a, 0x35, 0x04, 0x01, 0x01];
        assert_eq!(
            parse_unified_battery(&raw, true),
            Some((53, ChargingState::Charging, BatteryPrecision::Exact))
        );

        let milestone = [0x11, 0x01, 0x07, 0x1a, 0x00, 0x04, 0x00];
        assert_eq!(
            parse_unified_battery(&milestone, false),
            Some((60, ChargingState::Discharging, BatteryPrecision::Tiered))
        );

        let full_1000 = [0x11, 1, 5, 0x0A, 0, 0, 3];
        assert_eq!(
            parse_battery_status(&full_1000),
            Some((100, ChargingState::Full))
        );

        let v_ext = [0x11, 1, 5, 0x0A, 0x10, 0x18, 0x82];
        assert_eq!(
            parse_battery_voltage(&v_ext).map(|r| r.1),
            Some(ChargingState::ExternalPower)
        );
    }

    #[test]
    fn rejects_mismatched_function_id_and_sw_id() {
        let ping_reply = [0x11, 0x01, 0x00, 0x1A, 0x04, 0x05, 0x5A];
        assert_eq!(
            classify_hidpp_response(&ping_reply, 0x01, 0x00, 0x00, 0x0A),
            None
        );
        assert_eq!(
            classify_hidpp_response(&ping_reply, 0x01, 0x00, 0x01, 0x0A),
            Some(Ok(()))
        );
    }

    proptest! {
        #[test]
        fn prop_unified_battery_never_exceeds_100(
            soc in 0u8..=255u8,
            mask in 0u8..=255u8,
            ch in 0u8..=255u8,
            supports_soc in any::<bool>(),
        ) {
            let raw = [0x11, 0x01, 0x07, 0x1a, soc, mask, ch];
            if let Some((pct, _, _)) = parse_unified_battery(&raw, supports_soc) {
                prop_assert!(pct <= 100);
            }
        }
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn reject_unrelated_error_and_ambiguous_tier() {
        assert!(classify_hidpp_response(&[0x10, 1, 0x8f, 0, 0x1b, 8, 0], 1, 0, 1, 10).is_none());
        assert!(parse_unified_battery(&[17, 1, 7, 26, 0, 3, 0], false).is_none());
        assert!(parse_battery_voltage(&[17, 1, 7, 26, 0x18, 0x10, 0]).is_none());
        assert!(parse_battery_status(&[16, 1, 7, 26, 33, 0, 0]).is_none());
    }
}
