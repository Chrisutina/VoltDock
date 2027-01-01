//! Opt-in experimental passive Apple AirPods / Beats BLE Proximity Pairing advertisement listener.
//! - Disabled by default; proximity alone is not proof of ownership.
//! - Strictly passive (`BluetoothLEScanningMode::Passive`), zero disk logging, strict RSSI >= -65 dBm
//!   proximity filter, full 27-byte paired-mode frame validation, and hardware-verified bit-5 (`0x20`)
//!   left/right flip mapping (matching `ha-airpods-bridge` / `podpower` / `OpenPods`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, DeviceKind, RawBatteryReading, SubBattery,
    TransportKind,
};

const APPLE_COMPANY_ID: u16 = 0x004C;
const PROXIMITY_PAIRING_TYPE: u8 = 0x07;
const PROXIMITY_PAIRING_PAYLOAD_LEN: u8 = 0x19;
const PROXIMITY_PAIRED_MODE_PREFIX: u8 = 0x01;
const PROXIMITY_FRAME_MIN_LEN: usize = 27;
const MIN_RSSI_DBM: i16 = -65;
const ADVERTISEMENT_TTL: Duration = Duration::from_secs(60);
const LIVE_WINDOW: Duration = Duration::from_secs(8);
const MAX_CACHED_ADDRS: usize = 16;

static ENABLED_FLAG: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAirPods {
    pub model_name: &'static str,
    pub left: Option<u8>,
    pub right: Option<u8>,
    pub case: Option<u8>,
    pub left_charging: bool,
    pub right_charging: bool,
    pub case_charging: bool,
}

#[derive(Debug, Clone)]
struct ObservedAirPods {
    parsed: ParsedAirPods,
    seen_at: Instant,
    observed_ms: u64,
}

fn cache() -> &'static Mutex<HashMap<u64, ObservedAirPods>> {
    static CELL: OnceLock<Mutex<HashMap<u64, ObservedAirPods>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Parses Apple Continuity Proximity Pairing (type `0x07`, payload len `0x19`, total 27 bytes,
/// paired mode prefix `0x01`) manufacturer data after company ID `0x004C`.
///
/// Verified byte layout (`ha-airpods-bridge` / `OpenPods` / `podpower`):
/// - `data[0]`: `0x07` (Proximity Pairing)
/// - `data[1]`: `0x19` (25 bytes follow -> 27 bytes total)
/// - `data[2]`: `0x01` (Paired mode)
/// - `data[3..=4]`: big-endian 16-bit model ID
/// - `data[5]`: status flags; bit 5 (`0x20`) clear => flipped (right pod advertising)
/// - `data[6]`: pod battery nibbles: high = right, low = left (SWAPPED when flipped)
/// - `data[7]`: high nibble charging (`0x1` left, `0x2` right [swapped when flipped], `0x4` case);
///   low nibble = case battery
pub fn parse_apple_proximity_payload(data: &[u8]) -> Option<ParsedAirPods> {
    if data.len() < PROXIMITY_FRAME_MIN_LEN
        || data[0] != PROXIMITY_PAIRING_TYPE
        || data[1] != PROXIMITY_PAIRING_PAYLOAD_LEN
        || data[2] != PROXIMITY_PAIRED_MODE_PREFIX
    {
        return None;
    }

    let model_id = u16::from_be_bytes([data[3], data[4]]);
    let model_name = match model_id {
        0x0220 => "AirPods (1st Gen)",
        0x0F20 => "AirPods (2nd Gen)",
        0x1320 => "AirPods (3rd Gen)",
        0x1920 => "AirPods 4",
        0x1B20 => "AirPods 4 ANC",
        0x0E20 => "AirPods Pro",
        0x1420 => "AirPods Pro 2",
        0x2420 => "AirPods Pro 2 (USB-C)",
        0x2720 => "AirPods Pro 3",
        0x0A20 => "AirPods Max",
        0x1F20 => "AirPods Max (USB-C)",
        0x0620 => "Beats Solo 3",
        0x0B20 => "Powerbeats Pro",
        0x1120 => "Beats Studio Buds",
        _ => return None,
    };

    let status_flags = data[5];
    let flipped = (status_flags & 0x20) == 0;
    let batt_lr = data[6];
    let batt_case_and_charge = data[7];

    let raw_hi = (batt_lr >> 4) & 0x0F;
    let raw_lo = batt_lr & 0x0F;
    let raw_case = batt_case_and_charge & 0x0F;
    let charge_bits = (batt_case_and_charge >> 4) & 0x0F;

    // 0..=10 -> 0..=100%, reserved or absent nibbles carry no percentage.
    let decode_nibble = |n: u8| -> Option<u8> {
        match n {
            0..=10 => Some(n * 10),
            _ => None,
        }
    };

    // Unflipped (bit 5 set): high nibble = right, low nibble = left; charge 0x01 = left, 0x02 = right.
    // Flipped   (bit 5 clear): high nibble = left,  low nibble = right; charge 0x02 = left, 0x01 = right.
    let (left, right, left_charging, right_charging) = if flipped {
        (
            decode_nibble(raw_hi),
            decode_nibble(raw_lo),
            (charge_bits & 0x02) != 0,
            (charge_bits & 0x01) != 0,
        )
    } else {
        (
            decode_nibble(raw_lo),
            decode_nibble(raw_hi),
            (charge_bits & 0x01) != 0,
            (charge_bits & 0x02) != 0,
        )
    };
    let case = decode_nibble(raw_case);
    let case_charging = (charge_bits & 0x04) != 0;

    if left.is_none() && right.is_none() && case.is_none() {
        return None;
    }

    Some(ParsedAirPods {
        model_name,
        left,
        right,
        case,
        left_charging,
        right_charging,
        case_charging,
    })
}

#[cfg(windows)]
mod watcher_win {
    use super::*;
    use std::sync::Mutex;
    use windows::Devices::Bluetooth::Advertisement::{
        BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementWatcherStatus, BluetoothLEScanningMode,
    };
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::Streams::DataReader;

    struct ActiveWatcher {
        watcher: BluetoothLEAdvertisementWatcher,
        token: i64,
    }

    struct WatcherState {
        desired_enabled: bool,
        active: Option<ActiveWatcher>,
    }

    static WATCHER: OnceLock<Mutex<WatcherState>> = OnceLock::new();

    fn watcher_mutex() -> &'static Mutex<WatcherState> {
        WATCHER.get_or_init(|| {
            Mutex::new(WatcherState {
                desired_enabled: false,
                active: None,
            })
        })
    }

    fn stop_inner(slot_guard: &mut Option<ActiveWatcher>) {
        // Bump generation FIRST under lock so any in-flight Received callbacks discard their payload (P1-20).
        GENERATION.fetch_add(1, Ordering::AcqRel);
        if let Some(active) = slot_guard.take() {
            let _ = active.watcher.RemoveReceived(active.token);
            let _ = active.watcher.Stop();
        }
    }

    fn start_watcher_if_needed(guard: &mut WatcherState) {
        if !guard.desired_enabled {
            return;
        }
        if let Some(ref active) = guard.active {
            let status = active.watcher.Status().ok();
            let healthy = matches!(status, Some(BluetoothLEAdvertisementWatcherStatus::Started));
            if healthy {
                return;
            }
            stop_inner(&mut guard.active);
        }

        let Ok(watcher) = BluetoothLEAdvertisementWatcher::new() else {
            return;
        };
        let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Passive);

        let my_gen = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        let handler = TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_, args| {
            if GENERATION.load(Ordering::Acquire) != my_gen {
                return Ok(());
            }
            if let Some(args) = args.as_ref() {
                let rssi = args.RawSignalStrengthInDBm().unwrap_or(-127);
                if rssi < MIN_RSSI_DBM {
                    return Ok(());
                }
                let addr = args.BluetoothAddress().unwrap_or(0);
                if let Ok(adv) = args.Advertisement()
                    && let Ok(list) = adv.ManufacturerData()
                {
                    let len = list.Size().unwrap_or(0);
                    for i in 0..len {
                        if let Ok(item) = list.GetAt(i)
                            && item.CompanyId().ok() == Some(APPLE_COMPANY_ID)
                            && let Ok(buf) = item.Data()
                        {
                            let blen = buf.Length().unwrap_or(0) as usize;
                            if (PROXIMITY_FRAME_MIN_LEN..=64).contains(&blen)
                                && let Ok(reader) = DataReader::FromBuffer(&buf)
                            {
                                let mut bytes = vec![0u8; blen];
                                let read_ok = reader.ReadBytes(&mut bytes).is_ok();
                                let _ = reader.Close();
                                if read_ok
                                    && addr != 0
                                    && addr != 0xffffffffffff
                                    && let Some(parsed) = parse_apple_proximity_payload(&bytes)
                                {
                                    // P1-20: Re-check generation WHILE HOLDING cache lock so disabled callbacks can never race!
                                    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
                                    if GENERATION.load(Ordering::Acquire) == my_gen
                                        && ENABLED_FLAG.load(Ordering::Acquire)
                                    {
                                        upsert_airpods_observation(
                                            &mut map,
                                            addr,
                                            parsed,
                                            Instant::now(),
                                            crate::model::now_ms(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        });

        if let Ok(token) = watcher.Received(&handler) {
            if watcher.Start().is_ok() {
                guard.active = Some(ActiveWatcher { watcher, token });
            } else {
                let _ = watcher.RemoveReceived(token);
            }
        }
    }

    pub fn set_enabled(enabled: bool) {
        let mut guard = watcher_mutex().lock().unwrap_or_else(|e| e.into_inner());
        guard.desired_enabled = enabled;
        ENABLED_FLAG.store(enabled, Ordering::Release);

        if !enabled {
            stop_inner(&mut guard.active);
            cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
            return;
        }
        start_watcher_if_needed(&mut guard);
    }

    /// P1-20: Health check runs strictly inside the same serialized state machine; NEVER flips desired_enabled!
    pub fn ensure_healthy_if_enabled() {
        let mut guard = watcher_mutex().lock().unwrap_or_else(|e| e.into_inner());
        if guard.desired_enabled {
            start_watcher_if_needed(&mut guard);
        }
    }
}

fn upsert_airpods_observation(
    map: &mut HashMap<u64, ObservedAirPods>,
    addr: u64,
    parsed: ParsedAirPods,
    now_inst: Instant,
    observed_ms: u64,
) {
    map.retain(|_, v| now_inst.saturating_duration_since(v.seen_at) < ADVERTISEMENT_TTL);
    // Silence alone cannot distinguish RPA rotation from a second nearby pair.
    // Preserve the ambiguity until the old address expires.
    if !map.contains_key(&addr)
        && map.len() >= MAX_CACHED_ADDRS
        && let Some(oldest) = map.iter().min_by_key(|(_, v)| v.seen_at).map(|(&k, _)| k)
    {
        map.remove(&oldest);
    }
    map.insert(
        addr,
        ObservedAirPods {
            parsed,
            seen_at: now_inst,
            observed_ms,
        },
    );
}

pub fn set_enabled(enabled: bool) {
    #[cfg(windows)]
    watcher_win::set_enabled(enabled);
    #[cfg(not(windows))]
    {
        ENABLED_FLAG.store(enabled, Ordering::Release);
        if !enabled {
            cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }
}

pub fn snapshot_readings() -> Vec<RawBatteryReading> {
    #[cfg(windows)]
    watcher_win::ensure_healthy_if_enabled();

    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|_, v| v.seen_at.elapsed() < ADVERTISEMENT_TTL);

    let mut out = Vec::new();
    for (&addr, obs) in guard.iter() {
        let p = &obs.parsed;
        let mut cells = Vec::new();
        if let Some(l) = p.left {
            cells.push(SubBattery {
                label: "L".into(),
                percent: l,
                charging: if p.left_charging {
                    ChargingState::Charging
                } else {
                    ChargingState::Discharging
                },
            });
        }
        if let Some(r) = p.right {
            cells.push(SubBattery {
                label: "R".into(),
                percent: r,
                charging: if p.right_charging {
                    ChargingState::Charging
                } else {
                    ChargingState::Discharging
                },
            });
        }
        if let Some(c) = p.case {
            cells.push(SubBattery {
                label: "盒".into(),
                percent: c,
                charging: if p.case_charging {
                    ChargingState::Charging
                } else {
                    ChargingState::Discharging
                },
            });
        }

        // Bind headline percentage AND charging state to the SAME primary cell (lowest active bud, else case)
        // so e.g. Left 10% discharging + Right 80% charging never suppresses a low-battery alert!
        let bud_cells: Vec<(u8, bool)> = [
            p.left.map(|pct| (pct, p.left_charging)),
            p.right.map(|pct| (pct, p.right_charging)),
        ]
        .into_iter()
        .flatten()
        .collect();
        let Some((primary, primary_charging)) = bud_cells
            .into_iter()
            .min_by_key(|&(pct, chg)| (pct, chg)) // prefer lower %, and discharging over charging on tie
            .or_else(|| p.case.map(|pct| (pct, p.case_charging)))
        else {
            continue;
        };
        let is_max = p.model_name.contains("Max") || p.model_name.contains("Solo");

        // P1-06: Physical BLE broadcast address identity (never merge two pairs by model name!).
        out.push(RawBatteryReading {
            id: format!("airpods-ble:{addr:012x}"),
            merge_key: Some(format!("airpods-ble:{addr:012x}")),
            container_id: None,
            name: p.model_name.to_string(),
            vendor: if p.model_name.contains("Beats") || p.model_name.contains("Powerbeats") {
                "Beats".into()
            } else {
                "Apple".into()
            },
            kind: if is_max {
                DeviceKind::Headphones
            } else {
                DeviceKind::Earbuds
            },
            transport: TransportKind::BluetoothLe,
            protocol_label: "BLE 实验".into(),
            source_priority: 50,
            percent: primary,
            precision: BatteryPrecision::Tiered,
            charging: if primary_charging {
                ChargingState::Charging
            } else {
                ChargingState::Discharging
            },
            // A nearby advertising pair is not necessarily connected to this PC.
            connection: ConnectionState::Unverified,
            voltage_mv: None,
            native_eta_minutes: None,
            sub_batteries: if cells.is_empty() { None } else { Some(cells) },
            source_note: Some("近距 BLE 广播实验解析 (10% 步进)".into()),
            retain_on_sleep: false,
            telemetry_unavailable: false,
            preserved_observed_at_ms: (obs.seen_at.elapsed() >= LIVE_WINDOW)
                .then_some(obs.observed_ms),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unflipped_and_flipped_airpods_pro_2_with_asymmetric_pods_and_single_charging() {
        // Real-structure vector 1: Unflipped (bit 5 = 0x20 SET -> left pod advertising).
        // Type=0x07, Len=0x19, Paired=0x01, Model=0x1420 (AirPods Pro 2),
        // Status=0x24 (bit 5 set = unflipped),
        // Byte 6: high nibble=right (9 -> 90%), low nibble=left (4 -> 40%) => 0x94
        // Byte 7: high nibble charge=0x01 (left charging only) + 0x04 (case charging) = 0x5,
        //         low nibble case=7 (70%) => 0x57
        let mut unflipped = [0u8; 27];
        unflipped[0] = 0x07;
        unflipped[1] = 0x19;
        unflipped[2] = 0x01;
        unflipped[3] = 0x14;
        unflipped[4] = 0x20;
        unflipped[5] = 0x24;
        unflipped[6] = 0x94;
        unflipped[7] = 0x57;

        let p1 = parse_apple_proximity_payload(&unflipped).expect("valid unflipped frame");
        assert_eq!(p1.model_name, "AirPods Pro 2");
        assert_eq!(p1.left, Some(40));
        assert_eq!(p1.right, Some(90));
        assert_eq!(p1.case, Some(70));
        assert!(p1.left_charging);
        assert!(!p1.right_charging);
        assert!(p1.case_charging);

        // Real-structure vector 2: Flipped (bit 5 = 0x20 CLEAR -> right pod advertising).
        // Status=0x02 (bit 5 CLEAR -> flipped! Notice old buggy code treated 0x02 as unflipped!).
        // Byte 6: high nibble=left (4 -> 40%), low nibble=right (9 -> 90%) => 0x49
        // Byte 7: high nibble charge=0x02 (left charging when flipped!), low nibble case=7 => 0x27
        let mut flipped = [0u8; 27];
        flipped[0] = 0x07;
        flipped[1] = 0x19;
        flipped[2] = 0x01;
        flipped[3] = 0x14;
        flipped[4] = 0x20;
        flipped[5] = 0x02;
        flipped[6] = 0x49;
        flipped[7] = 0x27;

        let p2 = parse_apple_proximity_payload(&flipped).expect("valid flipped frame");
        assert_eq!(p2.left, Some(40));
        assert_eq!(p2.right, Some(90));
        assert_eq!(p2.case, Some(70));
        assert!(p2.left_charging);
        assert!(!p2.right_charging);
        assert!(!p2.case_charging);
    }

    #[test]
    fn rejects_truncated_or_non_paired_frames() {
        let mut short = [0u8; 16];
        short[0] = 0x07;
        short[1] = 0x19;
        short[2] = 0x01;
        short[3] = 0x14;
        short[4] = 0x20;
        assert!(parse_apple_proximity_payload(&short).is_none());

        let mut unpaired = [0u8; 27];
        unpaired[0] = 0x07;
        unpaired[1] = 0x19;
        unpaired[2] = 0x00; // Setup/unpaired mode, NOT 0x01!
        unpaired[3] = 0x14;
        unpaired[4] = 0x20;
        unpaired[6] = 0x88;
        assert!(parse_apple_proximity_payload(&unpaired).is_none());
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn reserved_battery_codes_do_not_mean_full() {
        let mut data = [0; 27];
        data[..8].copy_from_slice(&[7, 25, 1, 20, 32, 36, 0xbe, 0x0f]);
        assert!(parse_apple_proximity_payload(&data).is_none());
    }

    #[test]
    fn same_model_broadcasts_stay_distinct_until_expiry_and_cache_is_bounded() {
        let mut map = HashMap::new();
        let t0 = Instant::now();
        let mk = |model_name| ParsedAirPods {
            model_name,
            left: Some(80),
            right: Some(80),
            case: Some(90),
            left_charging: false,
            right_charging: false,
            case_charging: false,
        };
        upsert_airpods_observation(&mut map, 0x1111, mk("AirPods Pro 2"), t0, 1_000);
        // Active second pair within 500ms stays distinct
        upsert_airpods_observation(
            &mut map,
            0x2222,
            mk("AirPods Pro 2"),
            t0 + Duration::from_millis(500),
            1_500,
        );
        assert_eq!(map.len(), 2);

        // A third address must not evict an unexpired same-model observation.
        upsert_airpods_observation(
            &mut map,
            0x3333,
            mk("AirPods Pro 2"),
            t0 + Duration::from_millis(3_100),
            4_100,
        );
        assert_eq!(map.len(), 3);
        assert!(map.contains_key(&0x1111));

        upsert_airpods_observation(
            &mut map,
            0x3333,
            mk("AirPods Pro 2"),
            t0 + ADVERTISEMENT_TTL,
            61_000,
        );
        assert_eq!(map.len(), 2);
        assert!(!map.contains_key(&0x1111));
        assert!(map.contains_key(&0x2222));
        assert!(map.contains_key(&0x3333));

        // Broadcast spam never exceeds MAX_CACHED_ADDRS
        for i in 0..40u64 {
            upsert_airpods_observation(
                &mut map,
                0x9000 + i,
                mk("Beats Studio Buds"),
                t0 + ADVERTISEMENT_TTL + Duration::from_millis(i * 10),
                61_000 + i * 10,
            );
        }
        assert!(map.len() <= MAX_CACHED_ADDRS);
    }
}
