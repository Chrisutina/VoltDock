//! Connected-only WinRT BLE GATT Battery Service (`0x180F` / `0x2A19`) provider.
//! - Enumerates explicitly with `DeviceInformationKind::AssociationEndpoint` (P1-04).
//! - Initiates `BluetoothLEDevice::FromIdAsync` on the UI thread when an app dispatcher is supplied,
//!   without ever blocking `.join()` on the UI thread (P1-04).
//! - Skips devices already covered by fresh Windows PnP BLE battery readings, applies per-device
//!   poll budgets & exponential failure backoff rather than falsely claiming `Cached` guarantees zero
//!   radio access (P1-05), and deterministically closes every WinRT handle via RAII guards (P2-02).

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, RawBatteryReading, SubBattery, TransportKind,
};

// Called only from the blocking scan worker. WinRT can otherwise wait for
// a radio timeout while holding the single-flight HID scan gate.
#[cfg(windows)]
macro_rules! bounded_result {
    ($op:expr, $ms:expr, $deadline:expr) => {{
        let op = $op;
        let deadline =
            ($deadline).min(std::time::Instant::now() + std::time::Duration::from_millis($ms));
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                let _ = op.Cancel();
                break None;
            }
            match op.Status() {
                Ok(status) if status.0 == 0 => {
                    std::thread::sleep(std::time::Duration::from_millis(8).min(remaining));
                }
                Ok(_) => break op.GetResults().ok(),
                Err(_) => break None,
            }
        }
    }};
}
#[cfg(windows)]
pub(crate) use bounded_result;

/// Optional UI-thread dispatcher used to initiate `BluetoothLEDevice::FromIdAsync` per WinRT contract.
pub type UiDispatcher = dyn Fn(Box<dyn FnOnce() + Send>) + Sync;

pub const ROUND_BUDGET: Duration = Duration::from_millis(2800);

fn poll_order(n: usize, cursor: usize) -> impl Iterator<Item = usize> {
    (0..n.min(16)).map(move |offset| (cursor % n + offset) % n)
}

const GATT_POLL_BUDGET: Duration = Duration::from_secs(6);
const GATT_NO_SERVICE_BACKOFF: Duration = Duration::from_secs(180);
const GATT_BASE_FAILURE_BACKOFF: Duration = Duration::from_secs(4);
const GATT_MAX_FAILURE_BACKOFF: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GattFailure {
    Transient,
    NoBatteryService,
}

impl GattFailure {
    fn retry_delay(self, fail_streak: u32) -> Duration {
        match self {
            Self::NoBatteryService => GATT_NO_SERVICE_BACKOFF,
            Self::Transient => GATT_BASE_FAILURE_BACKOFF
                .saturating_mul(1 << fail_streak.saturating_sub(1).min(5))
                .min(GATT_MAX_FAILURE_BACKOFF),
        }
    }
}

/// Only a complete round can establish an exact minimum. A missing cell may be
/// the lowest one, and a failed query is not proof of an absent characteristic.
fn complete_battery_level(
    service_count: usize,
    confirmed_empty: usize,
    levels: &[u8],
) -> Result<u8, GattFailure> {
    if confirmed_empty == service_count {
        return Err(GattFailure::NoBatteryService);
    }
    if levels.len() != service_count {
        return Err(GattFailure::Transient);
    }
    levels.iter().copied().min().ok_or(GattFailure::Transient)
}

#[derive(Debug, Clone)]
struct GattDeviceBudget {
    next_poll_at: Instant,
    fail_streak: u32,
    cached_reading: Option<RawBatteryReading>,
}

fn budget_map() -> &'static Mutex<HashMap<String, GattDeviceBudget>> {
    static CELL: OnceLock<Mutex<HashMap<String, GattDeviceBudget>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clears per-device GATT poll/backoff caches immediately on Windows PnP arrival/removal so
/// newly connected or plugged-in BLE peripherals report within ~1s instead of waiting 30s!
pub fn invalidate_cache() {
    budget_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[cfg(windows)]
pub fn probe_until(
    pnp_exact_ble_keys: &HashSet<String>,
    ble_endpoints: &[crate::providers::bluetooth::ConnectedBleEndpoint],
    ui_dispatch: Option<&UiDispatcher>,
    round_deadline: Instant,
    enumeration_complete: bool,
) -> Vec<RawBatteryReading> {
    if enumeration_complete {
        // Entries outside this round's budget are not disconnected!
        let connected: HashSet<_> = ble_endpoints.iter().map(|ep| ep.dev_id.as_str()).collect();
        budget_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| connected.contains(id.as_str()));
    }
    if ble_endpoints.is_empty() || Instant::now() >= round_deadline {
        return Vec::new();
    }

    use windows::Devices::Bluetooth::GenericAttributeProfile::{
        GattCharacteristicUuids, GattCommunicationStatus, GattDeviceService, GattServiceUuids,
    };
    use windows::Devices::Bluetooth::{
        BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice,
    };
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Foundation::IPropertyValue;
    use windows::Storage::Streams::DataReader;
    use windows::core::{GUID, HSTRING, Interface};

    use crate::providers::bluetooth::{
        classify_bluetooth_device, infer_bt_vendor, sanitize_bt_name,
    };

    struct BleDeviceGuard(BluetoothLEDevice);
    impl Drop for BleDeviceGuard {
        fn drop(&mut self) {
            let _ = self.0.Close();
        }
    }

    struct GattServiceGuard(GattDeviceService);
    impl Drop for GattServiceGuard {
        fn drop(&mut self) {
            let _ = self.0.Close();
        }
    }

    struct DataReaderGuard(DataReader);
    impl Drop for DataReaderGuard {
        fn drop(&mut self) {
            let _ = self.0.Close();
        }
    }

    fn format_winrt_guid(g: GUID) -> String {
        format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            g.data1,
            g.data2,
            g.data3,
            g.data4[0],
            g.data4[1],
            g.data4[2],
            g.data4[3],
            g.data4[4],
            g.data4[5],
            g.data4[6],
            g.data4[7]
        )
    }

    fn extract_container_id(info: &DeviceInformation) -> Option<String> {
        let props = info.Properties().ok()?;
        let obj = props
            .Lookup(&HSTRING::from("System.Devices.ContainerId"))
            .ok()?;
        let pv: IPropertyValue = obj.cast().ok()?;
        let g = pv.GetGuid().ok()?;
        if g == GUID::zeroed() {
            return None;
        }
        Some(format_winrt_guid(g))
    }

    fn open_ble_device(
        dev_id: &HSTRING,
        ui_dispatch: Option<&UiDispatcher>,
        deadline: Instant,
    ) -> Option<BluetoothLEDevice> {
        if Instant::now() >= deadline {
            return None;
        }
        macro_rules! cancel_or_close_ble_op {
            ($op:expr) => {{
                let op_ref = &$op;
                let _ = op_ref.Cancel();
                if op_ref.Status().is_ok_and(|s| s.0 == 1)
                    && let Ok(dev) = op_ref.GetResults()
                {
                    let _ = dev.Close();
                }
            }};
        }

        let op = if let Some(dispatch) = ui_dispatch {
            let id_owned = dev_id.clone();
            let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let cancel_for_ui = std::sync::Arc::clone(&cancelled);
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            dispatch(Box::new(move || {
                // P1-19: Skip stale UI-dispatched FromIdAsync if the caller already timed out!
                if Instant::now() >= deadline
                    || cancel_for_ui.load(std::sync::atomic::Ordering::Acquire)
                {
                    return;
                }
                let res = BluetoothLEDevice::FromIdAsync(&id_owned).ok();
                if let Err(std::sync::mpsc::SendError(Some(op))) = tx.send(res) {
                    cancel_or_close_ble_op!(op);
                }
            }));
            match rx.recv_timeout(
                Duration::from_millis(500).min(deadline.saturating_duration_since(Instant::now())),
            ) {
                Ok(Some(op)) => op,
                _ => {
                    cancelled.store(true, std::sync::atomic::Ordering::Release);
                    return None;
                }
            }
        } else {
            BluetoothLEDevice::FromIdAsync(dev_id).ok()?
        };
        let res = bounded_result!(&op, 550, deadline);
        if res.is_none() {
            cancel_or_close_ble_op!(op);
        }
        res
    }

    let mut results = Vec::new();
    let Ok(batt_svc_uuid) = GattServiceUuids::Battery() else {
        return results;
    };
    let Ok(batt_char_uuid) = GattCharacteristicUuids::BatteryLevel() else {
        return results;
    };

    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    // Enumeration order is not stable. Even if only the first endpoint fits
    // within one round, every endpoint gets the first slot once per cycle.
    let mut endpoints: Vec<_> = ble_endpoints.iter().collect();
    endpoints.sort_by_key(|ep| &ep.dev_id);
    endpoints.dedup_by_key(|ep| &ep.dev_id);
    for index in poll_order(endpoints.len(), NEXT.fetch_add(1, Ordering::Relaxed)) {
        let ep = endpoints[index];
        if Instant::now() >= round_deadline {
            break;
        }
        let now = Instant::now();
        let dev_id_str = ep.dev_id.clone();
        let dev_id = HSTRING::from(&dev_id_str);
        if ep.resolved_kind == crate::model::DeviceKind::Phone {
            continue;
        }
        let preview_name = sanitize_bt_name(&ep.name);
        if classify_bluetooth_device(&preview_name, ep.cod) == crate::model::DeviceKind::Phone {
            continue;
        }

        let container_id = ep.container_id.clone();
        let addr_from_id = ep.bt_addr.clone();

        // P1-05: Prefer system-synced Windows PnP BLE battery when already freshly available!
        let covered_by_pnp = container_id
            .as_ref()
            .is_some_and(|c| pnp_exact_ble_keys.contains(&format!("cid:{c}")))
            || addr_from_id
                .as_ref()
                .is_some_and(|a| pnp_exact_ble_keys.contains(&format!("bt-addr:{a}")));
        if covered_by_pnp {
            continue;
        }

        // Check per-device poll budget / backoff before touching BLE GATT stack.
        let cached_action = {
            let guard = budget_map().lock().unwrap_or_else(|e| e.into_inner());
            guard.get(&dev_id_str).cloned()
        };
        if let Some(ref b) = cached_action
            && now < b.next_poll_at
        {
            if let Some(ref cached_r) = b.cached_reading {
                results.push(cached_r.clone());
            }
            continue;
        }

        let Some(raw_ble_dev) = open_ble_device(&dev_id, ui_dispatch, round_deadline) else {
            record_failure(&dev_id_str, now, round_deadline, GattFailure::Transient);
            continue;
        };
        let ble_dev = BleDeviceGuard(raw_ble_dev);

        if ble_dev.0.ConnectionStatus().ok() != Some(BluetoothConnectionStatus::Connected) {
            record_failure(&dev_id_str, now, round_deadline, GattFailure::Transient);
            continue;
        }

        // Try Cached first; if newly paired BLE device has empty Windows GATT cache, fall back once to Uncached!
        if Instant::now() >= round_deadline {
            break;
        }
        let cached_svcs = ble_dev
            .0
            .GetGattServicesForUuidWithCacheModeAsync(batt_svc_uuid, BluetoothCacheMode::Cached)
            .ok()
            .and_then(|o| bounded_result!(o, 550, round_deadline))
            .filter(|r| {
                r.Status().ok() == Some(GattCommunicationStatus::Success)
                    && r.Services().ok().is_some_and(|s| s.Size().unwrap_or(0) > 0)
            });

        let svcs_res = match cached_svcs.or_else(|| {
            if Instant::now() >= round_deadline {
                return None;
            }
            ble_dev
                .0
                .GetGattServicesForUuidWithCacheModeAsync(
                    batt_svc_uuid,
                    BluetoothCacheMode::Uncached,
                )
                .ok()
                .and_then(|o| bounded_result!(o, 550, round_deadline))
        }) {
            Some(r) => r,
            None => {
                record_failure(&dev_id_str, now, round_deadline, GattFailure::Transient);
                continue;
            }
        };
        if svcs_res.Status().ok() != Some(GattCommunicationStatus::Success) {
            record_failure(&dev_id_str, now, round_deadline, GattFailure::Transient);
            continue;
        }
        let Ok(services) = svcs_res.Services() else {
            record_failure(&dev_id_str, now, round_deadline, GattFailure::Transient);
            continue;
        };
        let Ok(svc_count) = services.Size() else {
            record_failure(&dev_id_str, now, round_deadline, GattFailure::Transient);
            continue;
        };
        // Deterministically wrap EVERY returned GattDeviceService in RAII Close() guards
        // so composite BLE peripherals (e.g. ZMK split keyboards) never leak GATT sessions!
        let mut service_guards = Vec::with_capacity(svc_count as usize);
        for i in 0..svc_count {
            if let Ok(raw_svc) = services.GetAt(i) {
                service_guards.push(GattServiceGuard(raw_svc));
            }
        }
        if service_guards.len() != svc_count as usize {
            record_failure(&dev_id_str, now, round_deadline, GattFailure::Transient);
            continue;
        }

        let mut cell_pcts: Vec<u8> = Vec::with_capacity(service_guards.len());
        let mut confirmed_empty = 0;
        for service in &service_guards {
            if Instant::now() >= round_deadline {
                break;
            }
            let cached_chars = service
                .0
                .GetCharacteristicsForUuidWithCacheModeAsync(
                    batt_char_uuid,
                    BluetoothCacheMode::Cached,
                )
                .ok()
                .and_then(|o| bounded_result!(o, 550, round_deadline))
                .filter(|r| {
                    r.Status().ok() == Some(GattCommunicationStatus::Success)
                        && r.Characteristics()
                            .ok()
                            .is_some_and(|c| c.Size().unwrap_or(0) > 0)
                });

            let Some(chars_res) = cached_chars.or_else(|| {
                if Instant::now() >= round_deadline {
                    return None;
                }
                service
                    .0
                    .GetCharacteristicsForUuidWithCacheModeAsync(
                        batt_char_uuid,
                        BluetoothCacheMode::Uncached,
                    )
                    .ok()
                    .and_then(|o| bounded_result!(o, 550, round_deadline))
            }) else {
                continue;
            };
            if chars_res.Status().ok() != Some(GattCommunicationStatus::Success) {
                continue;
            }
            let Ok(chars) = chars_res.Characteristics() else {
                continue;
            };
            let Ok(char_count) = chars.Size() else {
                continue;
            };
            if char_count == 0 {
                confirmed_empty += 1;
                continue;
            }
            let Ok(batt_char) = chars.GetAt(0) else {
                continue;
            };
            if Instant::now() >= round_deadline {
                break;
            }
            let Some(val_res) = batt_char
                .ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
                .ok()
                .and_then(|o| bounded_result!(o, 550, round_deadline))
            else {
                continue;
            };
            if val_res.Status().ok() != Some(GattCommunicationStatus::Success) {
                continue;
            }
            let Ok(buf) = val_res.Value() else {
                continue;
            };
            if buf.Length().unwrap_or(0) != 1 {
                continue;
            }
            let Ok(raw_reader) = DataReader::FromBuffer(&buf) else {
                continue;
            };
            let reader = DataReaderGuard(raw_reader);
            if let Ok(p) = reader.0.ReadByte()
                && p <= 100
            {
                cell_pcts.push(p);
            }
        }

        let pct = match complete_battery_level(svc_count as usize, confirmed_empty, &cell_pcts) {
            Ok(level) => level,
            Err(failure) => {
                record_failure(&dev_id_str, now, round_deadline, failure);
                continue;
            }
        };
        let sub_batteries = (cell_pcts.len() > 1).then(|| {
            cell_pcts
                .iter()
                .enumerate()
                .map(|(idx, &p)| SubBattery {
                    label: format!("#{}", idx + 1),
                    percent: p,
                    charging: ChargingState::Unknown,
                })
                .collect()
        });

        let raw_name = ble_dev
            .0
            .Name()
            .ok()
            .map(|h| h.to_string_lossy())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ep.name.clone());
        let clean_name = sanitize_bt_name(&raw_name);
        if clean_name.is_empty() {
            continue;
        }

        let addr = ble_dev.0.BluetoothAddress().unwrap_or(0);
        let addr = if (1..0xffffffffffff).contains(&addr) {
            Some(format!("{addr:012x}"))
        } else {
            addr_from_id
        };
        let resolved_cid = container_id.or_else(|| {
            ble_dev
                .0
                .DeviceInformation()
                .ok()
                .and_then(|di| extract_container_id(&di))
        });

        // P1-06: Physical canonical identity via ContainerId or Bluetooth MAC (never device name).
        let merge_key = resolved_cid
            .as_ref()
            .map(|c| format!("cid:{c}"))
            .or_else(|| addr.as_ref().map(|a| format!("bt-addr:{a}")));
        let Some(identity) = addr.or_else(|| resolved_cid.clone()) else {
            continue;
        };

        let kind = {
            let k = classify_bluetooth_device(&clean_name, ep.cod);
            if k == crate::model::DeviceKind::Other {
                ep.resolved_kind
            } else {
                k
            }
        };
        if kind == crate::model::DeviceKind::Phone {
            continue;
        }
        let reading = RawBatteryReading {
            id: format!("ble-gatt:{identity}"),
            merge_key,
            container_id: resolved_cid,
            name: clean_name.clone(),
            vendor: infer_bt_vendor(&clean_name),
            kind,
            transport: TransportKind::BluetoothLe,
            protocol_label: "BLE GATT".into(),
            source_priority: 82,
            percent: pct,
            precision: BatteryPrecision::Exact,
            charging: ChargingState::Unknown,
            connection: ConnectionState::Online,
            voltage_mv: None,
            native_eta_minutes: None,
            sub_batteries,
            source_note: Some("WinRT BLE GATT 0x180F（限频轮询）".into()),
            retain_on_sleep: false,
            telemetry_unavailable: false,
            preserved_observed_at_ms: None,
        };

        budget_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                dev_id_str,
                GattDeviceBudget {
                    next_poll_at: now + GATT_POLL_BUDGET,
                    fail_streak: 0,
                    cached_reading: Some(RawBatteryReading {
                        preserved_observed_at_ms: Some(crate::model::now_ms()),
                        ..reading.clone()
                    }),
                },
            );
        results.push(reading);
    }

    results
}

#[cfg(windows)]
fn record_failure(dev_id: &str, now: Instant, deadline: Instant, failure: GattFailure) {
    if Instant::now() >= deadline {
        return; // a truncated attempt must not poison backoff or erase cached telemetry
    }
    let mut guard = budget_map().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard
        .entry(dev_id.to_string())
        .or_insert_with(|| GattDeviceBudget {
            next_poll_at: now,
            fail_streak: 0,
            cached_reading: None,
        });
    entry.cached_reading = None;
    entry.fail_streak = entry.fail_streak.saturating_add(1);
    entry.next_poll_at = now + failure.retry_delay(entry.fail_streak);
}

#[cfg(not(windows))]
pub fn probe_until(
    _pnp_exact_ble_keys: &HashSet<String>,
    _ble_endpoints: &[crate::providers::bluetooth::ConnectedBleEndpoint],
    _ui_dispatch: Option<&UiDispatcher>,
    _deadline: Instant,
    _complete: bool,
) -> Vec<RawBatteryReading> {
    Vec::new()
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn partial_reads_never_replace_the_minimum_with_a_higher_level() {
        assert_eq!(complete_battery_level(2, 0, &[80, 5]), Ok(5));
        assert_eq!(
            complete_battery_level(2, 0, &[80]),
            Err(GattFailure::Transient)
        );
        assert_eq!(
            complete_battery_level(2, 1, &[80]),
            Err(GattFailure::Transient)
        );
        assert_eq!(complete_battery_level(2, 0, &[0, 80]), Ok(0));
    }

    #[test]
    fn negative_cache_requires_a_conclusive_empty_result() {
        for (services, empty) in [(0, 0), (1, 1), (2, 2)] {
            let failure = complete_battery_level(services, empty, &[]).unwrap_err();
            assert_eq!(failure.retry_delay(1), Duration::from_secs(180));
        }
        for (services, empty) in [(1, 0), (2, 0), (2, 1)] {
            let failure = complete_battery_level(services, empty, &[]).unwrap_err();
            assert_eq!(failure.retry_delay(1), Duration::from_secs(4));
            assert_eq!(failure.retry_delay(2), Duration::from_secs(8));
            assert_eq!(failure.retry_delay(u32::MAX), Duration::from_secs(120));
        }
    }

    #[test]
    fn even_one_slot_per_round_covers_more_than_sixteen_endpoints() {
        for n in 0..=100 {
            let starts: HashSet<_> = (0..n)
                .filter_map(|start| poll_order(n, start).next())
                .collect();
            assert_eq!(starts.len(), n);
            assert_eq!(
                poll_order(n, usize::MAX).collect::<HashSet<_>>().len(),
                n.min(16)
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn expired_round_cancels_without_waiting_or_fetching_results() {
        struct Pending(std::cell::Cell<bool>);
        #[allow(non_snake_case)]
        impl Pending {
            fn Cancel(&self) {
                self.0.set(true);
            }
            fn Status(&self) -> Result<(i32,), ()> {
                panic!("already expired")
            }
            fn GetResults(&self) -> Result<u8, ()> {
                panic!("already expired")
            }
        }
        let pending = Pending(false.into());
        assert_eq!(bounded_result!(&pending, 550, Instant::now()), None);
        assert!(pending.0.get());
    }
}
