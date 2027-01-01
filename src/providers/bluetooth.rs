//! Windows Bluetooth Classic (HFP) & Bluetooth LE (GATT-synced) PnP battery provider (v2).
//! - Explicitly filters out host Bluetooth radios/enumerators/Intel Smart Sound adapters.
//! - Verifies connection status via `DEVPKEY_Device_IsConnected` (AEP/devnode) + `DEVPKEY_Device_IsPresent`
//!   and NEVER defaults missing connection properties on stale cached devices to connected.
//! - Returns BOTH battery readings (`merge_key = bt:<container_guid>`) AND connected Bluetooth peripherals
//!   that lack battery reporting (for the Hardware Diagnostics Drawer).

use std::collections::{HashMap, HashSet};

use crate::model::{
    BatteryPrecision, ChargingState, ConnectionState, DeviceKind, RawBatteryReading, TransportKind,
    UnrecognizedDevice,
};
use crate::providers::win_ffi::{
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CR_BUFFER_SMALL, CR_SUCCESS,
    CfgMgrApis, DEVINST, DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID,
    DEVPROP_TYPE_STRING, DEVPROP_TYPE_UINT32, DEVPROPKEY, DN_STARTED, GUID, ULONG, cfgmgr_apis,
    extract_bt_addr_from_device_path, format_guid, from_wide_null,
};

// {104EA319-6EE2-4701-BD47-8DDBF425BBE5}, pid 2 => DEVPKEY_Bluetooth_Battery
const DEVPKEY_BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        Data1: 0x104EA319,
        Data2: 0x6EE2,
        Data3: 0x4701,
        Data4: [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5],
    },
    pid: 2,
};

// {83DA6326-97A6-4088-9453-A1923F573B29}, pid 15 => DEVPKEY_Device_IsConnected (devnode)
const DEVPKEY_DEVICE_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        Data1: 0x83DA6326,
        Data2: 0x97A6,
        Data3: 0x4088,
        Data4: [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29],
    },
    pid: 15,
};

// {540B947E-8B40-45BC-A8A2-6A0B894CBDA2}, pid 5 => DEVPKEY_Device_IsPresent
const DEVPKEY_DEVICE_IS_PRESENT: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        Data1: 0x540B947E,
        Data2: 0x8B40,
        Data3: 0x45BC,
        Data4: [0xA8, 0xA2, 0x6A, 0x0B, 0x89, 0x4C, 0xBD, 0xA2],
    },
    pid: 5,
};

// {2BD67D8B-8BEB-48D5-87E0-6CDA3428040A}, pid 10 => DEVPKEY_Bluetooth_ClassOfDevice
const DEVPKEY_BLUETOOTH_COD: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        Data1: 0x2BD67D8B,
        Data2: 0x8BEB,
        Data3: 0x48D5,
        Data4: [0x87, 0xE0, 0x6C, 0xDA, 0x34, 0x28, 0x04, 0x0A],
    },
    pid: 10,
};

const DEVPKEY_DEVICE_FRIENDLY_NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        Data1: 0xA45C254E,
        Data2: 0xDF1C,
        Data3: 0x4EFD,
        Data4: [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0],
    },
    pid: 14,
};

const DEVPKEY_DEVICE_DESC: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        Data1: 0xA45C254E,
        Data2: 0xDF1C,
        Data3: 0x4EFD,
        Data4: [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0],
    },
    pid: 2,
};

const DEVPKEY_DEVICE_CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        Data1: 0x8C7ED206,
        Data2: 0x3F8A,
        Data3: 0x4827,
        Data4: [0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C],
    },
    pid: 2,
};

#[derive(Debug, Clone)]
pub struct ConnectedBleEndpoint {
    pub dev_id: String,
    pub name: String,
    pub container_id: Option<String>,
    pub bt_addr: Option<String>,
    /// Class-of-Device correlated from Windows container metadata (prevents phone CoD slipping past GATT).
    pub cod: Option<u32>,
    /// Pre-resolved unified device kind using correlated container name + CoD.
    pub resolved_kind: DeviceKind,
}

pub struct BluetoothProbeOutput {
    pub aep_complete: bool,
    pub readings: Vec<RawBatteryReading>,
    pub unrecognized: Vec<UnrecognizedDevice>,
    /// Physical keys (`cid:<guid>` / `bt-addr:<mac>`) that already returned fresh Exact BLE PnP readings.
    pub exact_ble_keys: HashSet<String>,
    /// Live connected non-phone BLE endpoints discovered in the single WinRT AQS pass (reused by `ble_gatt`!).
    pub ble_endpoints: Vec<ConnectedBleEndpoint>,
    /// One name per connected audio container. Preserve even identical display names
    /// so two nearby pairs cannot be mistaken for one unique audio endpoint.
    pub connected_audio_names: Vec<String>,
}

struct ContainerMeta {
    best_name: String,
    cod: Option<u32>,
    any_connected: bool,
    saw_connected_prop: bool,
    any_le: bool,
    container_guid: Option<String>,
    bt_addr: Option<String>,
}

#[derive(Debug, Clone)]
struct BatteryHit {
    container_key: String,
    container_guid: Option<String>,
    bt_addr: Option<String>,
    fallback_name: String,
    percent: u8,
    is_le: bool,
    cod: Option<u32>,
    connected: Option<bool>,
}

pub fn probe_until(deadline: std::time::Instant) -> BluetoothProbeOutput {
    let Some(api) = cfgmgr_apis() else {
        return BluetoothProbeOutput {
            aep_complete: false,
            readings: Vec::new(),
            unrecognized: Vec::new(),
            exact_ble_keys: HashSet::new(),
            ble_endpoints: Vec::new(),
            connected_audio_names: Vec::new(),
        };
    };

    let instance_ids = list_present_device_ids(api);
    let mut containers: HashMap<String, ContainerMeta> = HashMap::new();
    let mut hits: Vec<BatteryHit> = Vec::new();

    for id in instance_ids {
        let upper = id.to_ascii_uppercase();
        if !upper.starts_with("BTHENUM\\")
            && !upper.starts_with("BTHLE\\")
            && !upper.starts_with("BTHLEDEVICE\\")
        {
            continue;
        }

        let Some(devinst) = locate_devnode(api, &id) else {
            continue;
        };

        let mut status: ULONG = 0;
        let mut problem: ULONG = 0;
        if unsafe { (api.CM_Get_DevNode_Status)(&mut status, &mut problem, devinst, 0) }
            != CR_SUCCESS
            || (status & DN_STARTED) == 0
        {
            continue;
        }

        // Verify presence explicitly; skip ghost/disconnected cached nodes.
        if get_bool_prop(api, devinst, &DEVPKEY_DEVICE_IS_PRESENT) == Some(false) {
            continue;
        }

        let is_le = upper.starts_with("BTHLE");
        let connected = get_bool_prop(api, devinst, &DEVPKEY_DEVICE_IS_CONNECTED);
        let name = get_string_prop(api, devinst, &DEVPKEY_DEVICE_FRIENDLY_NAME)
            .or_else(|| get_string_prop(api, devinst, &DEVPKEY_DEVICE_DESC))
            .unwrap_or_default();
        if is_host_adapter_or_system_service(&name) {
            continue;
        }

        let cod = get_u32_prop(api, devinst, &DEVPKEY_BLUETOOTH_COD);
        let container_guid =
            get_guid_prop(api, devinst, &DEVPKEY_DEVICE_CONTAINER_ID).map(format_guid);
        let bt_addr = extract_bt_addr_from_device_path(&id);
        let container_key = container_guid
            .clone()
            .or_else(|| bt_addr.clone().map(|a| format!("bt-addr:{a}")))
            .unwrap_or_else(|| id.clone());

        let meta = containers
            .entry(container_key.clone())
            .or_insert_with(|| ContainerMeta {
                best_name: String::new(),
                cod: None,
                any_connected: false,
                saw_connected_prop: false,
                any_le: is_le,
                container_guid: container_guid.clone(),
                bt_addr: bt_addr.clone(),
            });
        meta.any_le |= is_le;
        if meta.container_guid.is_none() && container_guid.is_some() {
            meta.container_guid = container_guid.clone();
        }
        if meta.bt_addr.is_none() && bt_addr.is_some() {
            meta.bt_addr = bt_addr.clone();
        }
        if let Some(c) = connected {
            meta.saw_connected_prop = true;
            if c {
                meta.any_connected = true;
            }
        }
        if (meta.cod.is_none() && cod.is_some())
            || cod.and_then(classify_from_cod) == Some(DeviceKind::Phone)
        {
            meta.cod = cod;
        }
        if !name.is_empty()
            && !is_generic_bt_service_name(&name)
            && (meta.best_name.is_empty() || score_bt_name(&name) > score_bt_name(&meta.best_name))
        {
            meta.best_name = name.clone();
        }

        if let Some(pct) = get_byte_prop(api, devinst, &DEVPKEY_BLUETOOTH_BATTERY)
            && pct <= 100
        {
            hits.push(BatteryHit {
                container_key,
                container_guid,
                bt_addr,
                fallback_name: name,
                percent: pct,
                is_le,
                cod,
                connected,
            });
        }
    }

    // Enrich with live WinRT Bluetooth Classic + BLE AssociationEndpoints (`IsConnected:=True`)
    // in a SINGLE WinRT broker call and pass discovered BLE endpoints straight to `ble_gatt`!
    let (ble_endpoints, aep_complete) = enrich_connected_aep_devices(&mut containers, deadline);

    let mut best_by_container: HashMap<String, (BatteryHit, ConnectionState)> = HashMap::new();
    for hit in hits {
        let meta = containers.get(&hit.container_key);
        let conn_state = resolve_bt_connection(hit.connected, meta);
        if conn_state == ConnectionState::Disconnected {
            continue;
        }
        let replace = match best_by_container.get(&hit.container_key) {
            None => true,
            Some((prev, state)) => {
                (conn_state == ConnectionState::Online, hit_precedence(&hit))
                    > (*state == ConnectionState::Online, hit_precedence(prev))
            }
        };
        if replace {
            best_by_container.insert(hit.container_key.clone(), (hit, conn_state));
        }
    }

    let mut readings = Vec::with_capacity(best_by_container.len());
    let mut exact_ble_keys = HashSet::new();
    for (container_key, (hit, conn_state)) in &best_by_container {
        let meta = containers.get(container_key);
        let raw_name = meta
            .map(|m| m.best_name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&hit.fallback_name);
        let clean_name = sanitize_bt_name(raw_name);
        if clean_name.is_empty() || is_host_adapter_or_system_service(&clean_name) {
            continue;
        }
        if meta.and_then(|m| m.cod).and_then(classify_from_cod) == Some(DeviceKind::Phone) {
            continue;
        }
        let cod = hit.cod.or_else(|| meta.and_then(|m| m.cod));
        let kind = classify_bluetooth_device(&clean_name, cod);
        // Auto-ignore mobile phones (PC peripheral HUD does not track phone battery).
        if kind == DeviceKind::Phone {
            continue;
        }

        // HFP typically reports 10% steps; BLE GATT battery service reports 1% exact.
        let precision = if hit.is_le {
            BatteryPrecision::Exact
        } else {
            BatteryPrecision::Tiered
        };

        let real_cid = hit
            .container_guid
            .clone()
            .or_else(|| meta.and_then(|m| m.container_guid.clone()));
        let real_addr = hit
            .bt_addr
            .clone()
            .or_else(|| meta.and_then(|m| m.bt_addr.clone()));

        // P1-06: Physical canonical identity ONLY (ContainerId GUID or BT MAC, NEVER device name!).
        let merge_key = real_cid
            .as_ref()
            .map(|c| format!("cid:{c}"))
            .or_else(|| real_addr.as_ref().map(|a| format!("bt-addr:{a}")));

        if hit.is_le && *conn_state == ConnectionState::Online {
            if let Some(ref c) = real_cid {
                exact_ble_keys.insert(format!("cid:{c}"));
            }
            if let Some(ref a) = real_addr {
                exact_ble_keys.insert(format!("bt-addr:{a}"));
            }
        }

        readings.push(RawBatteryReading {
            id: format!("bt:{container_key}"),
            merge_key,
            container_id: real_cid,
            name: clean_name.clone(),
            vendor: infer_bt_vendor(&clean_name),
            kind,
            transport: if hit.is_le {
                TransportKind::BluetoothLe
            } else {
                TransportKind::BluetoothClassic
            },
            protocol_label: if hit.is_le {
                "BLE PnP".to_string()
            } else {
                "BT HFP".to_string()
            },
            source_priority: if hit.is_le { 70 } else { 60 },
            percent: hit.percent,
            precision,
            charging: ChargingState::Unknown,
            connection: *conn_state,
            voltage_mv: None,
            native_eta_minutes: None,
            sub_batteries: None,
            source_note: if *conn_state == ConnectionState::Unverified {
                Some("蓝牙连接态未确认".into())
            } else if !hit.is_le {
                Some("蓝牙 HFP 10% 步进".into())
            } else {
                None
            },
            retain_on_sleep: false,
            telemetry_unavailable: false,
            preserved_observed_at_ms: None,
        });
    }

    // Collect genuinely connected Bluetooth peripherals without battery telemetry for Diagnostics Drawer.
    let mut unrecognized = Vec::new();
    for (container_key, meta) in &containers {
        if best_by_container.contains_key(container_key) {
            continue;
        }
        if !meta.any_connected {
            continue;
        }
        let clean_name = sanitize_bt_name(&meta.best_name);
        if clean_name.is_empty() || is_host_adapter_or_system_service(&clean_name) {
            continue;
        }
        let kind = classify_bluetooth_device(&clean_name, meta.cod);
        if kind == DeviceKind::Phone {
            continue;
        }
        let diag_id = meta
            .container_guid
            .as_ref()
            .map(|c| format!("bt-unrec:cid:{c}"))
            .or_else(|| {
                meta.bt_addr
                    .as_ref()
                    .map(|a| format!("bt-unrec:bt-addr:{a}"))
            })
            .unwrap_or_else(|| format!("bt-unrec:{container_key}"));
        unrecognized.push(UnrecognizedDevice {
            id: diag_id,
            name: clean_name.clone(),
            vendor: infer_bt_vendor(&clean_name),
            kind,
            transport_label: if meta.any_le { "BLE" } else { "Bluetooth" }.into(),
            vid_pid: None,
            connected: true,
            reason: if kind == DeviceKind::Other {
                "蓝牙已连接，类别未知，尚无电量数据"
            } else if meta.any_le {
                "已识别 BLE 设备，暂未取得有效电量，可能无服务或读取受限"
            } else {
                "已识别蓝牙设备，Windows 暂未提供电量"
            }
            .into(),
        });
    }

    let mut connected_audio_names = Vec::new();
    for meta in containers.values() {
        if !meta.any_connected {
            continue;
        }
        let clean = sanitize_bt_name(&meta.best_name);
        if clean.is_empty() || is_host_adapter_or_system_service(&clean) {
            continue;
        }
        if matches!(
            classify_bluetooth_device(&clean, meta.cod),
            DeviceKind::Earbuds | DeviceKind::Headphones
        ) {
            connected_audio_names.push(clean.to_ascii_lowercase());
        }
    }

    BluetoothProbeOutput {
        readings,
        unrecognized,
        exact_ble_keys,
        ble_endpoints,
        aep_complete,
        connected_audio_names,
    }
}

fn resolve_bt_connection(hit_conn: Option<bool>, meta: Option<&ContainerMeta>) -> ConnectionState {
    match (hit_conn, meta) {
        (Some(true), _) => ConnectionState::Online,
        (Some(false), Some(m)) if m.any_connected => ConnectionState::Online,
        (Some(false), _) => ConnectionState::Disconnected,
        (None, Some(m)) if m.saw_connected_prop => {
            if m.any_connected {
                ConnectionState::Online
            } else {
                ConnectionState::Disconnected
            }
        }
        // When Windows exposes neither hit nor container IsConnected property, mark Unverified instead of blindly Online.
        (None, _) => ConnectionState::Unverified,
    }
}

#[cfg(windows)]
pub(crate) fn aep_additional_properties() -> windows_collections::IIterable<windows::core::HSTRING>
{
    use windows::core::HSTRING;
    windows_collections::IIterable::<HSTRING>::from(vec![
        HSTRING::from("System.Devices.ContainerId"),
        HSTRING::from("System.Devices.Aep.DeviceAddress"),
    ])
}

#[cfg(windows)]
pub(crate) fn extract_aep_device_address(
    info: &windows::Devices::Enumeration::DeviceInformation,
) -> Option<String> {
    use windows::Foundation::IPropertyValue;
    use windows::core::{HSTRING, Interface};

    let props = info.Properties().ok()?;
    let obj = props
        .Lookup(&HSTRING::from("System.Devices.Aep.DeviceAddress"))
        .ok()?;
    let pv: IPropertyValue = obj.cast().ok()?;
    let raw = pv.GetString().ok()?.to_string_lossy();
    let hex: String = raw
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if hex.len() == 12 && hex != "000000000000" && hex != "ffffffffffff" {
        Some(hex)
    } else {
        None
    }
}

#[cfg(windows)]
fn enrich_connected_aep_devices(
    containers: &mut HashMap<String, ContainerMeta>,
    deadline: std::time::Instant,
) -> (Vec<ConnectedBleEndpoint>, bool) {
    use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
    use windows::Foundation::IPropertyValue;
    use windows::core::{GUID as WinrtGuid, HSTRING, Interface};

    // Classic Bluetooth + Bluetooth LE currently connected AssociationEndpoints (1 single WinRT pass!).
    const AQS_CONNECTED_AEP: &str = "(System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" OR System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\") AND System.Devices.Aep.IsConnected:=System.StructuredQueryType.Boolean#True";

    // target key, device ID, raw name, container ID, Bluetooth address
    type PendingEndpoint = (String, String, String, Option<String>, Option<String>);
    let mut raw_ble_endpoints: Vec<PendingEndpoint> = Vec::new();
    if std::time::Instant::now() >= deadline {
        return (Vec::new(), false);
    }
    let props_iter = aep_additional_properties();
    let Ok(op) = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::from(AQS_CONNECTED_AEP),
        &props_iter,
        DeviceInformationKind::AssociationEndpoint,
    ) else {
        return (Vec::new(), false);
    };
    let Some(infos) = super::ble_gatt::bounded_result!(op, 900, deadline) else {
        return (Vec::new(), false);
    };

    let Ok(count) = infos.Size() else {
        return (Vec::new(), false);
    };
    let mut complete = true;
    for i in 0..count {
        if std::time::Instant::now() >= deadline {
            complete = false;
            break;
        }
        let Ok(info) = infos.GetAt(i) else {
            complete = false;
            continue;
        };
        let Ok(dev_id) = info.Id() else {
            complete = false;
            continue;
        };
        let dev_id_str = dev_id.to_string_lossy();
        let is_le = dev_id_str.to_ascii_lowercase().contains("bluetoothle");

        let raw_name = info.Name().map(|n| n.to_string_lossy()).unwrap_or_default();
        if is_host_adapter_or_system_service(&raw_name) {
            continue;
        }

        let container_guid = info
            .Properties()
            .ok()
            .and_then(|props| {
                props
                    .Lookup(&HSTRING::from("System.Devices.ContainerId"))
                    .ok()
            })
            .and_then(|obj| obj.cast::<IPropertyValue>().ok())
            .and_then(|pv| pv.GetGuid().ok())
            .filter(|g| *g != WinrtGuid::zeroed())
            .map(|g| {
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
            });

        let bt_addr = extract_aep_device_address(&info)
            .or_else(|| extract_bt_addr_from_device_path(&dev_id_str));

        let container_key = container_guid
            .clone()
            .or_else(|| bt_addr.clone().map(|a| format!("bt-addr:{a}")))
            .unwrap_or_else(|| dev_id_str.clone());

        // Match either by direct container_key or by existing bt_addr entry so CfgMgr32 hits flip Online immediately.
        let existing_key = if containers.contains_key(&container_key) {
            Some(container_key.clone())
        } else if let Some(ref addr) = bt_addr {
            containers
                .iter()
                .find(|(_, m)| {
                    m.bt_addr.as_deref() == Some(addr.as_str())
                        && (container_guid.is_none()
                            || m.container_guid.is_none()
                            || m.container_guid == container_guid)
                })
                .map(|(k, _)| k.clone())
        } else {
            None
        };

        let target_key = existing_key.unwrap_or(container_key);
        if is_le {
            raw_ble_endpoints.push((
                target_key.clone(),
                dev_id_str.clone(),
                raw_name.clone(),
                container_guid.clone(),
                bt_addr.clone(),
            ));
        }
        let meta = containers
            .entry(target_key)
            .or_insert_with(|| ContainerMeta {
                best_name: String::new(),
                cod: None,
                any_connected: true,
                saw_connected_prop: true,
                any_le: is_le,
                container_guid: container_guid.clone(),
                bt_addr: bt_addr.clone(),
            });
        meta.any_connected = true;
        meta.saw_connected_prop = true;
        meta.any_le |= is_le;
        if meta.container_guid.is_none() && container_guid.is_some() {
            meta.container_guid = container_guid;
        }
        if meta.bt_addr.is_none() && bt_addr.is_some() {
            meta.bt_addr = bt_addr;
        }
        if !raw_name.is_empty()
            && !is_generic_bt_service_name(&raw_name)
            && (meta.best_name.is_empty()
                || score_bt_name(&raw_name) > score_bt_name(&meta.best_name))
        {
            meta.best_name = raw_name;
        }
    }

    // Resolve BLE endpoint classification AFTER container metadata (including CoD!) has merged.
    let mut ble_endpoints = Vec::with_capacity(raw_ble_endpoints.len());
    for (target_key, dev_id, raw_name, container_id, bt_addr) in raw_ble_endpoints {
        let meta = containers.get(&target_key);
        let cod = meta.and_then(|m| m.cod);
        let best_name = meta
            .map(|m| m.best_name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&raw_name);
        let clean_name = sanitize_bt_name(best_name);
        let resolved_kind = classify_bluetooth_device(&clean_name, cod);
        if resolved_kind == DeviceKind::Phone {
            continue;
        }
        ble_endpoints.push(ConnectedBleEndpoint {
            dev_id,
            name: if !clean_name.is_empty() {
                clean_name
            } else {
                raw_name
            },
            container_id: container_id.or_else(|| meta.and_then(|m| m.container_guid.clone())),
            bt_addr: bt_addr.or_else(|| meta.and_then(|m| m.bt_addr.clone())),
            cod,
            resolved_kind,
        });
    }
    (ble_endpoints, complete)
}

#[cfg(not(windows))]
fn enrich_connected_aep_devices(
    _containers: &mut HashMap<String, ContainerMeta>,
    _deadline: std::time::Instant,
) -> (Vec<ConnectedBleEndpoint>, bool) {
    (Vec::new(), false)
}

fn hit_precedence(hit: &BatteryHit) -> (u8, u8) {
    let conn_rank = match hit.connected {
        Some(true) => 2,
        None => 1,
        Some(false) => 0,
    };
    let proto_rank = if hit.is_le { 1 } else { 0 };
    (conn_rank, proto_rank)
}

fn list_present_device_ids(api: &CfgMgrApis) -> Vec<String> {
    let mut out = Vec::new();
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    for enumerator in ["BTHENUM\0", "BTHLE\0", "BTHLEDEVICE\0"] {
        let filter_w: Vec<u16> = enumerator.encode_utf16().collect();
        for _ in 0..3 {
            let mut len: ULONG = 0;
            let rc =
                unsafe { (api.CM_Get_Device_ID_List_SizeW)(&mut len, filter_w.as_ptr(), flags) };
            if rc != CR_SUCCESS || len == 0 {
                break;
            }
            let mut buf = vec![0u16; len as usize];
            let rc = unsafe {
                (api.CM_Get_Device_ID_ListW)(filter_w.as_ptr(), buf.as_mut_ptr(), len, flags)
            };
            if rc == CR_BUFFER_SMALL {
                continue;
            }
            if rc == CR_SUCCESS {
                let mut start = 0usize;
                for (i, &ch) in buf.iter().enumerate() {
                    if ch == 0 {
                        if i > start {
                            out.push(String::from_utf16_lossy(&buf[start..i]));
                        }
                        start = i + 1;
                    }
                }
            }
            break;
        }
    }
    out
}

fn locate_devnode(api: &CfgMgrApis, instance_id: &str) -> Option<DEVINST> {
    let mut wide: Vec<u16> = instance_id
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut devinst: DEVINST = 0;
    let rc = unsafe { (api.CM_Locate_DevNodeW)(&mut devinst, wide.as_mut_ptr(), 0) };
    if rc == CR_SUCCESS {
        Some(devinst)
    } else {
        None
    }
}

fn get_byte_prop(api: &CfgMgrApis, devinst: DEVINST, key: &DEVPROPKEY) -> Option<u8> {
    let mut prop_type = 0;
    let mut val = 0u8;
    let mut size: ULONG = 1;
    let rc = unsafe {
        (api.CM_Get_DevNode_PropertyW)(devinst, key, &mut prop_type, &mut val, &mut size, 0)
    };
    if rc == CR_SUCCESS && prop_type == DEVPROP_TYPE_BYTE && size == 1 {
        Some(val)
    } else {
        None
    }
}

fn get_bool_prop(api: &CfgMgrApis, devinst: DEVINST, key: &DEVPROPKEY) -> Option<bool> {
    let mut prop_type = 0;
    let mut val = 0u8;
    let mut size: ULONG = 1;
    let rc = unsafe {
        (api.CM_Get_DevNode_PropertyW)(devinst, key, &mut prop_type, &mut val, &mut size, 0)
    };
    if rc == CR_SUCCESS && prop_type == DEVPROP_TYPE_BOOLEAN && size == 1 {
        Some(val != 0)
    } else {
        None
    }
}

fn get_u32_prop(api: &CfgMgrApis, devinst: DEVINST, key: &DEVPROPKEY) -> Option<u32> {
    let mut prop_type = 0;
    let mut buf = [0u8; 4];
    let mut size: ULONG = 4;
    let rc = unsafe {
        (api.CM_Get_DevNode_PropertyW)(devinst, key, &mut prop_type, buf.as_mut_ptr(), &mut size, 0)
    };
    if rc == CR_SUCCESS && prop_type == DEVPROP_TYPE_UINT32 && size == 4 {
        Some(u32::from_ne_bytes(buf))
    } else {
        None
    }
}

fn get_guid_prop(api: &CfgMgrApis, devinst: DEVINST, key: &DEVPROPKEY) -> Option<GUID> {
    let mut prop_type = 0;
    let mut guid = GUID::default();
    let mut size: ULONG = std::mem::size_of::<GUID>() as ULONG;
    let rc = unsafe {
        (api.CM_Get_DevNode_PropertyW)(
            devinst,
            key,
            &mut prop_type,
            (&mut guid as *mut GUID).cast::<u8>(),
            &mut size,
            0,
        )
    };
    if rc == CR_SUCCESS
        && prop_type == DEVPROP_TYPE_GUID
        && size as usize == std::mem::size_of::<GUID>()
        && (guid.Data1 != 0 || guid.Data2 != 0 || guid.Data3 != 0 || guid.Data4 != [0; 8])
    {
        Some(guid)
    } else {
        None
    }
}

fn get_string_prop(api: &CfgMgrApis, devinst: DEVINST, key: &DEVPROPKEY) -> Option<String> {
    let mut prop_type = 0;
    let mut size: ULONG = 0;
    unsafe {
        (api.CM_Get_DevNode_PropertyW)(
            devinst,
            key,
            &mut prop_type,
            std::ptr::null_mut(),
            &mut size,
            0,
        );
    }
    if size == 0 || size > 2048 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let rc = unsafe {
        (api.CM_Get_DevNode_PropertyW)(devinst, key, &mut prop_type, buf.as_mut_ptr(), &mut size, 0)
    };
    if rc != CR_SUCCESS || prop_type != DEVPROP_TYPE_STRING {
        return None;
    }
    let wide: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_ne_bytes(c))
        .collect();
    let s = from_wide_null(&wide);
    if s.is_empty() { None } else { Some(s) }
}

fn is_host_adapter_or_system_service(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    // "Microsoft Bluetooth" and "Wireless Bluetooth" are also peripheral name prefixes.
    let intel = lower.starts_with("intel") || lower.starts_with("英特尔");
    (intel
        && (lower.contains("wireless bluetooth")
            || lower.contains("smart sound technology")
            || lower.contains("无线蓝牙")
            || lower.contains("智音技术")))
        || lower.contains("bluetooth enumerator")
        || lower.contains("bluetooth le enumerator")
        || lower.contains("蓝牙枚举器")
        || lower.contains("蓝牙 le 枚举器")
        || lower.contains("rfcomm protocol")
        || lower == "microsoft bluetooth protocol support driver"
}

fn is_generic_bt_service_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("bluetooth le generic")
        || lower.starts_with("generic attribute")
        || lower.starts_with("generic access")
        || lower.contains("service discovery")
        || lower.contains("personal area network")
        || lower.contains("phonebook access")
        || lower.contains("object push")
        || lower == "bluetooth device"
}

fn score_bt_name(name: &str) -> i32 {
    let lower = name.to_ascii_lowercase();
    let mut score = 100 - (name.len() as i32).min(60);
    for suffix in ["hands-free", "avrcp", "stereo", "ag audio", "headset audio"] {
        if lower.contains(suffix) {
            score -= 50;
        }
    }
    score
}

pub fn sanitize_bt_name(name: &str) -> String {
    let mut s = name.trim().to_string();
    for suffix in [
        " Hands-Free AG Audio",
        " Hands-Free",
        " Avrcp Transport",
        " Stereo",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
        }
    }
    s
}

fn classify_from_cod(cod: u32) -> Option<DeviceKind> {
    let major = (cod >> 8) & 0x1F;
    let minor = (cod >> 2) & 0x3F;
    match major {
        0x02 => Some(DeviceKind::Phone),
        0x04 => Some(match minor {
            0x01 | 0x02 | 0x06 => DeviceKind::Headphones,
            0x05 | 0x07 | 0x08 | 0x0A => DeviceKind::Speaker,
            _ => DeviceKind::Headphones,
        }),
        0x05 => {
            let top = minor & 0x30;
            let low = minor & 0x0F;
            if low == 0x01 || low == 0x02 {
                return Some(DeviceKind::Gamepad);
            }
            Some(match top {
                0x10 => DeviceKind::Keyboard,
                0x20 => DeviceKind::Mouse,
                _ => DeviceKind::Other,
            })
        }
        _ => None,
    }
}

fn contains_standalone_word(haystack: &str, word: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == word)
}

pub fn classify_bluetooth_device(name: &str, cod: Option<u32>) -> DeviceKind {
    let lower = name.to_ascii_lowercase();
    let cod_kind = cod.and_then(classify_from_cod);

    // 1. Reliable Bluetooth Major Class-of-Device (`0x02 = Phone`) ALWAYS classifies as Phone,
    // even when the user gave their phone a plain custom name (e.g. "Alex").
    if cod_kind == Some(DeviceKind::Phone) {
        return DeviceKind::Phone;
    }

    // 2. Explicit peripheral names take precedence over phone-brand substrings (so "OPPO Enco",
    // "Apple Magic Trackpad", "USB Microphone", or "Headphone" are NEVER misclassified as phones!).
    if lower.contains("airpods")
        || lower.contains("buds")
        || lower.contains("wf-")
        || lower.contains("freebuds")
        || lower.contains("earbuds")
        || lower.contains("earphone")
        || lower.contains("pods")
        || lower.contains("enco")
        || lower.contains("tws")
    {
        return DeviceKind::Earbuds;
    }
    if lower.contains("wh-")
        || lower.contains("headphone")
        || lower.contains("headset")
        || lower.contains("quietcomfort")
        || lower.contains("qc ")
        || lower.contains("momentum")
        || lower.contains("beats")
        || lower.contains("arctis")
        || lower.contains("barracuda")
        || lower.contains("microphone")
        || contains_standalone_word(&lower, "mic")
        || lower.contains("耳机")
        || lower.contains("头戴")
        || lower.contains("麦克风")
    {
        return DeviceKind::Headphones;
    }
    if lower.contains("speaker")
        || lower.contains("soundlink")
        || lower.contains("jbl")
        || lower.contains("marshall")
        || lower.contains("homepod")
        || lower.contains("bose flex")
        || lower.contains("sonos")
        || lower.contains("音响")
        || lower.contains("音箱")
    {
        return DeviceKind::Speaker;
    }
    if lower.contains("mouse")
        || lower.contains("trackpad")
        || lower.contains("mx master")
        || lower.contains("mx anywhere")
        || lower.contains("deathadder")
        || lower.contains("viper")
        || lower.contains("superlight")
        || lower.contains("鼠标")
        || lower.contains("触控板")
    {
        return DeviceKind::Mouse;
    }
    if lower.contains("keyboard")
        || lower.contains("keychron")
        || lower.contains("mx keys")
        || lower.contains("hhkb")
        || lower.contains("nuphy")
        || lower.contains("键盘")
    {
        return DeviceKind::Keyboard;
    }
    if lower.contains("xbox")
        || lower.contains("dualsense")
        || lower.contains("dualshock")
        || lower.contains("wireless controller")
        || lower.contains("pro controller")
        || lower.contains("8bitdo")
        || lower.contains("gamepad")
        || lower.contains("手柄")
    {
        return DeviceKind::Gamepad;
    }
    if lower.contains("pencil")
        || lower.contains("stylus")
        || contains_standalone_word(&lower, "pen")
    {
        return DeviceKind::Stylus;
    }

    // 3. Reliable non-phone CoD (Audio/Video or Peripheral) prevents phone-brand heuristics
    // from misclassifying genuine peripherals (e.g. a Huawei mouse or Xiaomi speaker).
    if let Some(kind) = cod_kind {
        return kind;
    }

    // 4. Narrow phone heuristics when CoD is unavailable (BLE-only advertisements / uncategorized).
    if lower.contains("iphone")
        || lower.contains("find x")
        || lower.contains("find n")
        || lower.contains("reno")
        || lower.contains("oppo")
        || lower.contains("vivo")
        || lower.contains("iqoo")
        || lower.contains("oneplus")
        || lower.contains("redmi")
        || lower.contains("xiaomi")
        || lower.contains("mi 1")
        || lower.contains("mi 2")
        || lower.contains("huawei")
        || lower.contains("mate ")
        || lower.contains("pura ")
        || lower.contains("honor")
        || lower.contains("magic4")
        || lower.contains("magic5")
        || lower.contains("magic6")
        || lower.contains("magic7")
        || lower.contains("magic v")
        || lower.contains("galaxy s")
        || lower.contains("galaxy z")
        || lower.contains("galaxy a")
        || lower.contains("galaxy note")
        || lower.contains("pixel ")
        || lower.contains("nothing phone")
        || lower.contains("rog phone")
        || lower.contains("redmagic")
        || lower.contains("realme")
        || lower.contains("meizu")
        || lower.contains("nubia")
        || lower.contains("xperia")
        || lower.contains("smartphone")
        || contains_standalone_word(&lower, "phone")
        || lower.contains("手机")
    {
        return DeviceKind::Phone;
    }

    DeviceKind::Other
}

pub fn infer_bt_vendor(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for (kw, brand) in [
        ("airpods", "Apple"),
        ("apple", "Apple"),
        ("wh-", "Sony"),
        ("wf-", "Sony"),
        ("sony", "Sony"),
        ("dualsense", "Sony"),
        ("bose", "Bose"),
        ("jbl", "JBL"),
        ("marshall", "Marshall"),
        ("sennheiser", "Sennheiser"),
        ("xbox", "Microsoft"),
        ("microsoft bluetooth", "Microsoft"),
        ("logi", "Logitech"),
        ("mx ", "Logitech"),
        ("keychron", "Keychron"),
        ("razer", "Razer"),
        ("beats", "Beats"),
        ("samsung", "Samsung"),
        ("oppo", "OPPO"),
        ("huawei", "Huawei"),
    ] {
        if lower.contains(kw) {
            return brand.to_string();
        }
    }
    "Bluetooth".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_host_adapters_and_handles_unverified_connection() {
        assert!(is_host_adapter_or_system_service(
            "Intel(R) Wireless Bluetooth(R)"
        ));
        assert!(is_host_adapter_or_system_service(
            "Intel® Smart Sound Technology for Bluetooth® LE Audio"
        ));
        assert!(!is_host_adapter_or_system_service("Sony WH-1000XM5"));
        assert_eq!(
            resolve_bt_connection(None, None),
            ConnectionState::Unverified
        );
        assert_eq!(
            resolve_bt_connection(Some(false), None),
            ConnectionState::Disconnected
        );
        assert_eq!(
            resolve_bt_connection(Some(true), None),
            ConnectionState::Online
        );
    }

    #[test]
    fn microsoft_and_wireless_bluetooth_peripherals_are_not_adapters() {
        for (name, kind) in [
            ("Microsoft Bluetooth Mouse", DeviceKind::Mouse),
            ("Microsoft Bluetooth Keyboard", DeviceKind::Keyboard),
            ("Wireless Bluetooth Headphones", DeviceKind::Headphones),
        ] {
            assert!(!is_host_adapter_or_system_service(name), "{name}");
            assert_eq!(classify_bluetooth_device(name, None), kind);
        }
        for name in [
            "Microsoft Bluetooth Enumerator",
            "Microsoft Bluetooth LE Enumerator",
            "Microsoft 蓝牙 LE 枚举器",
            "Bluetooth Device (RFCOMM Protocol TDI)",
        ] {
            assert!(is_host_adapter_or_system_service(name), "{name}");
        }
    }

    #[test]
    fn auto_detects_phones_without_misclassifying_phone_brand_earbuds() {
        assert_eq!(
            classify_bluetooth_device("OPPO Find X9 Pro MAX", None),
            DeviceKind::Phone
        );
        assert_eq!(
            classify_bluetooth_device("iPhone 16 Pro", None),
            DeviceKind::Phone
        );
        assert_eq!(
            classify_bluetooth_device("Huawei Mate 70 Pro", None),
            DeviceKind::Phone
        );
        assert_eq!(
            classify_bluetooth_device("Xiaomi 15 Ultra", None),
            DeviceKind::Phone
        );
        assert_eq!(
            classify_bluetooth_device("vivo X200 Pro", None),
            DeviceKind::Phone
        );
        assert_eq!(
            classify_bluetooth_device("My Device", Some(0x00020C)),
            DeviceKind::Phone
        );
        assert_eq!(
            classify_bluetooth_device("OPPO Enco X3", None),
            DeviceKind::Earbuds
        );
        assert_eq!(
            classify_bluetooth_device("Huawei FreeBuds Pro 4", None),
            DeviceKind::Earbuds
        );
        assert_eq!(
            classify_bluetooth_device("Galaxy Buds3 Pro", None),
            DeviceKind::Earbuds
        );
        assert_eq!(
            classify_bluetooth_device("Xiaomi Buds 5", None),
            DeviceKind::Earbuds
        );
        assert_eq!(
            classify_bluetooth_device("Sony WH-1000XM5", None),
            DeviceKind::Headphones
        );
        // P1-10: Never misclassify Apple Magic Trackpad/Keyboard, microphones, or CoD peripherals as phones!
        assert_eq!(
            classify_bluetooth_device("Apple Magic Trackpad", None),
            DeviceKind::Mouse
        );
        assert_eq!(
            classify_bluetooth_device("Magic Keyboard", None),
            DeviceKind::Keyboard
        );
        assert_eq!(
            classify_bluetooth_device("Rode Wireless Microphone", None),
            DeviceKind::Headphones
        );
        assert_eq!(
            classify_bluetooth_device("Huawei Mouse", Some(0x002580)),
            DeviceKind::Mouse
        );
        assert_eq!(
            classify_bluetooth_device("Honor Magic6 Pro", None),
            DeviceKind::Phone
        );
    }
}
