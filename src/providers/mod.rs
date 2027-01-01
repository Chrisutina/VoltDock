//! Parallel multi-protocol hardware telemetry orchestrator (v2.2).
//! Supports both:
//! - Full scan (HID + Bluetooth PnP + WinRT BLE GATT + Standard HID + Gamepads + ACPI + optional AirPods BLE)
//! - Fast HID/ACPI scan (~45ms, reuses latest Bluetooth snapshot to achieve <1.5s sleep/wake & plug-in response).

pub mod airpods_ble;
pub mod ble_gatt;
pub mod bluetooth;
pub mod gamepads;
pub mod gamesir;
pub mod hid_standard;
pub mod logitech;
pub mod pnp_watch;
pub mod rongyuan;
pub mod system;
pub mod win_ffi;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::model::{RawBatteryReading, UnrecognizedDevice};
use crate::prefs::canonical_physical_key;
use crate::providers::ble_gatt::UiDispatcher;
use crate::providers::win_ffi::{HidInterfaceInfo, hid_physical_device_key};

const HID_CACHE_TTL: Duration = Duration::from_secs(30);
const HID_INCOMPLETE_CACHE_TTL: Duration = Duration::from_secs(2);

struct CachedHidList {
    pnp_gen: u64,
    cached_at: Instant,
    ttl: Duration,
    interfaces: Vec<HidInterfaceInfo>,
}

fn hid_cache() -> &'static Mutex<Option<CachedHidList>> {
    static CELL: OnceLock<Mutex<Option<CachedHidList>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

/// Invalidates cached HID interface descriptors on PnP hotplug or manual refresh.
pub fn invalidate_hid_cache() {
    *hid_cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn get_hid_interfaces_cached(force_refresh: bool) -> Vec<HidInterfaceInfo> {
    let cur_gen = pnp_watch::pnp_generation();
    if !force_refresh {
        let guard = hid_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref c) = *guard
            && c.pnp_gen == cur_gen
            && c.cached_at.elapsed() < c.ttl
        {
            return c.interfaces.clone();
        }
    }
    let (fresh, incomplete) = win_ffi::enumerate_hid_interfaces_checked();
    let ttl = if incomplete || fresh.is_empty() {
        HID_INCOMPLETE_CACHE_TTL
    } else {
        HID_CACHE_TTL
    };
    *hid_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(CachedHidList {
        pnp_gen: cur_gen,
        cached_at: Instant::now(),
        ttl,
        interfaces: fresh.clone(),
    });
    fresh
}

pub struct ScanOutput {
    pub legacy_blocks: HashMap<String, String>,
    pub readings: Vec<RawBatteryReading>,
    pub unrecognized: Vec<UnrecognizedDevice>,
    pub present_dongle_prefixes: HashSet<String>,
    /// Deduplicated Bluetooth diagnostics when `include_bluetooth == true`, cached by caller for fast ticks.
    pub bt_unrecognized: Vec<UnrecognizedDevice>,
    pub scan_duration_ms: u64,
}

pub fn scan_all_devices(include_system_battery: bool, airpods_experimental: bool) -> ScanOutput {
    let empty_covered = HashSet::new();
    scan_all_devices_ex(
        include_system_battery,
        airpods_experimental,
        true,
        true,
        &[],
        &empty_covered,
        None,
    )
}

/// Identity coverage is independent of the GATT read budget. A failed AEP
/// enumeration cannot serve as negative evidence that a device disconnected.
#[derive(Debug, Clone, Default)]
pub struct BleCoverage {
    pub complete: bool,
    pub connected: HashSet<String>,
    /// Address key and container key from the same endpoint, never a cross-product.
    /// Keep conflicts intact for the registry's one-to-one arbitration.
    pub endpoint_pairs: Vec<(String, String)>,
    /// One lowercased name per connected audio container. Duplicate names are ambiguous.
    pub connected_audio_names: Vec<String>,
}

impl BleCoverage {
    pub fn from_probe(scan: &bluetooth::BluetoothProbeOutput) -> Self {
        let mut info = Self {
            complete: scan.aep_complete,
            connected_audio_names: scan.connected_audio_names.clone(),
            ..Self::default()
        };
        for ep in &scan.ble_endpoints {
            if let Some(c) = &ep.container_id {
                info.connected
                    .insert(format!("cid:{c}").to_ascii_lowercase());
            }
            if let Some(a) = &ep.bt_addr {
                info.connected
                    .insert(format!("bt-addr:{a}").to_ascii_lowercase());
            }
            if let (Some(mac), Some(cid)) = (&ep.bt_addr, &ep.container_id)
                && mac.len() == 12
                && mac.bytes().all(|b| b.is_ascii_hexdigit())
                && mac != "000000000000"
                && !mac.eq_ignore_ascii_case("ffffffffffff")
                && !cid.is_empty()
                && cid != "00000000-0000-0000-0000-000000000000"
            {
                info.endpoint_pairs.push((
                    format!("bt-addr:{mac}").to_ascii_lowercase(),
                    format!("cid:{cid}").to_ascii_lowercase(),
                ));
            }
            if ep.container_id.is_none() && ep.bt_addr.is_none() {
                info.complete = false;
            }
        }
        info
    }
}

pub(crate) fn add_reading_keys(keys: &mut HashSet<String>, r: &RawBatteryReading) {
    keys.insert(canonical_physical_key(&r.id));
    if let Some(mk) = &r.merge_key {
        keys.insert(canonical_physical_key(mk));
    }
    if let Some(c) = &r.container_id {
        keys.insert(format!("cid:{c}").to_ascii_lowercase());
    }
    if let Some(mac) =
        r.id.strip_prefix("ble-gatt:")
            .or_else(|| r.id.strip_prefix("airpods-ble:"))
            .filter(|m| m.len() == 12 && m.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        keys.insert(format!("bt-addr:{mac}").to_ascii_lowercase());
    }
}

fn uncovered(u: &UnrecognizedDevice, keys: &HashSet<String>) -> bool {
    u.kind != crate::model::DeviceKind::Phone && !keys.contains(&canonical_physical_key(&u.id))
}

/// Independent Bluetooth/BLE scan output for decoupled dual-channel scheduling (P1-19).
#[derive(Debug, Clone)]
pub struct BluetoothChannelOutput {
    /// Enumeration failure is distinct from an endpoint lacking stable identifiers.
    pub enumeration_complete: bool,
    pub coverage: BleCoverage,
    pub readings: Vec<RawBatteryReading>,
    pub unrecognized: Vec<UnrecognizedDevice>,
    pub scan_duration_ms: u64,
}

/// Runs Bluetooth PnP + WinRT BLE GATT + optional AirPods BLE independently from HID/ACPI (P1-19).
pub fn scan_bluetooth_channel(
    airpods_experimental: bool,
    force_gatt_refresh: bool,
    ui_dispatch: Option<&UiDispatcher>,
) -> BluetoothChannelOutput {
    let started = Instant::now();
    if force_gatt_refresh {
        ble_gatt::invalidate_cache();
    }
    let deadline = started + ble_gatt::ROUND_BUDGET;
    let bt = bluetooth::probe_until(deadline);
    let coverage = BleCoverage::from_probe(&bt);
    let gatt_out = ble_gatt::probe_until(
        &bt.exact_ble_keys,
        &bt.ble_endpoints,
        ui_dispatch,
        deadline,
        bt.aep_complete,
    );
    let mut readings = Vec::with_capacity(gatt_out.len() + bt.readings.len() + 2);
    readings.extend(gatt_out);
    readings.extend(bt.readings);
    if airpods_experimental {
        readings.extend(airpods_ble::snapshot_readings());
    }
    let mut unrecognized = bt.unrecognized;
    // P1-15: Deterministic ordering so HashMap iteration order never shuffles diagnostic buttons.
    unrecognized.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.name.cmp(&b.name)));
    BluetoothChannelOutput {
        enumeration_complete: bt.aep_complete,
        coverage,
        readings,
        unrecognized,
        scan_duration_ms: started.elapsed().as_millis() as u64,
    }
}

pub fn scan_all_devices_ex(
    include_system_battery: bool,
    airpods_experimental: bool,
    include_bluetooth: bool,
    force_hid_refresh: bool,
    cached_bt_unrecognized: &[UnrecognizedDevice],
    extra_covered_keys: &HashSet<String>,
    ui_dispatch: Option<&UiDispatcher>,
) -> ScanOutput {
    let started = Instant::now();
    if force_hid_refresh {
        invalidate_hid_cache();
        logitech::clear_slot_cache();
        ble_gatt::invalidate_cache();
    }
    let deadline = started + ble_gatt::ROUND_BUDGET;
    let hid_interfaces = get_hid_interfaces_cached(force_hid_refresh);

    let (logi_out, ry_out, gs_out, bt_out, mut gp_out, sys_out) = std::thread::scope(|s| {
        let h_logi = s.spawn(|| logitech::probe(&hid_interfaces));
        let h_ry = s.spawn(|| rongyuan::probe(&hid_interfaces));
        let h_gs = s.spawn(|| gamesir::probe(&hid_interfaces));
        let h_bt = s.spawn(|| {
            if include_bluetooth {
                Some(bluetooth::probe_until(deadline))
            } else {
                None
            }
        });
        let h_gp = s.spawn(|| gamepads::probe(&hid_interfaces));
        let h_sys = s.spawn(|| {
            if include_system_battery {
                system::probe()
            } else {
                None
            }
        });

        (
            h_logi
                .join()
                .unwrap_or_else(|_| logitech::LogitechProbeOutput {
                    readings: Vec::new(),
                    present_prefixes: HashSet::new(),
                    handled_instances: HashSet::new(),
                    present_instances: HashSet::new(),
                }),
            h_ry.join()
                .unwrap_or_else(|_| rongyuan::RongyuanProbeOutput {
                    readings: Vec::new(),
                    present_prefixes: HashSet::new(),
                    handled_instances: HashSet::new(),
                    present_instances: HashSet::new(),
                }),
            h_gs.join().unwrap_or_else(|_| gamesir::GameSirProbeOutput {
                readings: Vec::new(),
                present_prefixes: HashSet::new(),
                handled_instances: HashSet::new(),
                present_instances: HashSet::new(),
            }),
            h_bt.join().ok().flatten(),
            h_gp.join().unwrap_or_default(),
            h_sys.join().unwrap_or_default(),
        )
    });

    let (bt_readings, bt_unrecognized) = if let Some(bt) = bt_out {
        let gatt_out = ble_gatt::probe_until(
            &bt.exact_ble_keys,
            &bt.ble_endpoints,
            ui_dispatch,
            deadline,
            bt.aep_complete,
        );
        let mut combined_bt = Vec::with_capacity(gatt_out.len() + bt.readings.len());
        combined_bt.extend(gatt_out);
        combined_bt.extend(bt.readings);
        (combined_bt, bt.unrecognized)
    } else {
        // Fast HID/ACPI tick: do NOT re-feed stale BT readings into DeviceRegistry;
        // registry preserves live BT entries with their authentic timestamps instead!
        (Vec::new(), cached_bt_unrecognized.to_vec())
    };

    let mut handled_instances = HashSet::new();
    handled_instances.extend(logi_out.handled_instances);
    handled_instances.extend(ry_out.handled_instances);
    handled_instances.extend(gs_out.handled_instances);
    for r in &gp_out {
        if let Some(ref cid) = r.container_id {
            handled_instances.insert(format!("cid:{cid}"));
        }
    }
    for iface in &hid_interfaces {
        if iface.vid == 0x054C
            && gp_out.iter().any(|g| {
                g.container_id.is_some() && g.container_id == iface.container_id
                    || g.id.ends_with(&win_ffi::hid_device_instance_key(iface))
            })
        {
            handled_instances.insert(hid_physical_device_key(iface));
        }
    }

    // Track ONLY the exact physical receiver instances (keyed by ContainerId / USB instance)
    // whose paired peripheral is sleeping, without globally silencing distinct devices sharing a VID:PID!
    let mut sleeping_receiver_instances = HashSet::new();
    for inst in logi_out
        .present_instances
        .into_iter()
        .chain(ry_out.present_instances)
        .chain(gs_out.present_instances)
    {
        if !handled_instances.contains(&inst) {
            sleeping_receiver_instances.insert(inst);
        }
    }

    let std_hid = hid_standard::probe(
        &hid_interfaces,
        &handled_instances,
        &sleeping_receiver_instances,
    );

    let mut present_dongle_prefixes = logi_out.present_prefixes;
    present_dongle_prefixes.extend(ry_out.present_prefixes);
    present_dongle_prefixes.extend(gs_out.present_prefixes);

    let mut readings = Vec::new();
    readings.extend(logi_out.readings);
    readings.extend(ry_out.readings);
    readings.extend(gs_out.readings);
    readings.append(&mut gp_out);
    readings.extend(bt_readings.iter().cloned());
    readings.extend(std_hid.readings);
    if airpods_experimental {
        readings.extend(airpods_ble::snapshot_readings());
    }
    if let Some(sys_dev) = sys_out {
        readings.push(sys_dev);
    }
    // Auto-ignore mobile phones across every provider.
    readings.retain(|r| r.kind != crate::model::DeviceKind::Phone);

    let mut covered_phys_keys = extra_covered_keys
        .iter()
        .map(|k| canonical_physical_key(k))
        .collect();
    for r in &readings {
        add_reading_keys(&mut covered_phys_keys, r);
    }

    // Deduplicate Bluetooth diagnostics BEFORE caching so GATT-covered devices never reappear on fast ticks!
    let dedup_bt_unrecognized: Vec<UnrecognizedDevice> = bt_unrecognized
        .into_iter()
        .filter(|u| uncovered(u, &covered_phys_keys))
        .collect();

    let mut unrecognized = dedup_bt_unrecognized.clone();
    unrecognized.extend(
        std_hid
            .unrecognized
            .into_iter()
            .filter(|u| uncovered(u, &covered_phys_keys)),
    );

    // Match whole instance tokens including slot, not vendor or model.
    let mut legacy_blocks = HashMap::new();
    for iface in &hid_interfaces {
        let Some(old) = win_ffi::previous_path_key(iface) else {
            continue;
        };
        let current = win_ffi::hid_device_instance_key(iface);
        for id in readings
            .iter()
            .flat_map(|r| std::iter::once(r.id.as_str()).chain(r.merge_key.as_deref()))
            .chain(unrecognized.iter().map(|u| u.id.as_str()))
        {
            if id.contains(&format!(":{current}")) {
                legacy_blocks.insert(id.to_owned(), id.replace(&current, &old));
            }
        }
    }
    let scan_duration_ms = started.elapsed().as_millis() as u64;
    ScanOutput {
        legacy_blocks,
        readings,
        unrecognized,
        present_dongle_prefixes,
        bt_unrecognized: dedup_bt_unrecognized,
        scan_duration_ms,
    }
}
