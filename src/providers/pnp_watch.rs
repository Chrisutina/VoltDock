//! Event-driven Win32 Plug-and-Play (`CM_Register_Notification`) and fast ACPI power watcher.
//! - Filters `CM_Register_Notification` device interface callbacks to relevant peripheral classes
//!   (HID, USB, Classic Bluetooth, BLE, Audio Render/Capture, Battery, XUSB) so unrelated OS
//!   storage/network/display churn never causes spurious scans or cache wipes.
//! - Exposes a monotonic `pnp_generation()` counter so the scanner loop can coalesce rapid
//!   multi-interface USB/BT enumeration storms into a single clean scan + settle follow-up.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::Notify;

static PNP_NOTIFY: OnceLock<Arc<Notify>> = OnceLock::new();
static PNP_GEN: AtomicU64 = AtomicU64::new(0);

pub fn pnp_notify() -> Arc<Notify> {
    Arc::clone(PNP_NOTIFY.get_or_init(|| Arc::new(Notify::new())))
}

/// Monotonic counter incremented on every relevant peripheral interface arrival or removal.
pub fn pnp_generation() -> u64 {
    PNP_GEN.load(Ordering::Acquire)
}

/// Lightweight 20-microsecond ACPI power/charging signature for sub-second plug-in detection.
pub fn read_acpi_power_signature() -> Option<(u8, u8, u8)> {
    #[cfg(windows)]
    {
        use crate::providers::win_ffi::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut sps = SYSTEM_POWER_STATUS::default();
        if unsafe { GetSystemPowerStatus(&mut sps) } == 0 {
            return None;
        }
        Some((sps.ACLineStatus, sps.BatteryFlag, sps.BatteryLifePercent))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
mod win_pnp {
    use super::*;
    use std::ffi::c_void;
    use std::sync::Mutex;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL,
        CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER,
        CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        CM_Register_Notification, CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
    };
    use windows::core::GUID;

    // Relevant peripheral/audio/battery interface classes only (ignores disks, NICs, GPUs, virtual cameras).
    const RELEVANT_INTERFACE_CLASSES: [GUID; 9] = [
        // GUID_DEVINTERFACE_HID {4D1E55B2-F16F-11CF-88CB-001111000030}
        GUID::from_u128(0x4D1E55B2_F16F_11CF_88CB_001111000030),
        // GUID_DEVINTERFACE_USB_DEVICE {A5DCBF10-6530-11D2-901F-00C04FB951ED}
        GUID::from_u128(0xA5DCBF10_6530_11D2_901F_00C04FB951ED),
        // GUID_DEVINTERFACE_BLUETOOTH_DEVICE {00F40965-E89D-4487-9890-87C3ABB211F4}
        GUID::from_u128(0x00F40965_E89D_4487_9890_87C3ABB211F4),
        // GUID_BLUETOOTHLE_DEVICE_INTERFACE {781AEE18-7733-4CE4-ADD0-91F41C67B592}
        GUID::from_u128(0x781AEE18_7733_4CE4_ADD0_91F41C67B592),
        // GUID_BTHPORT_DEVICE_INTERFACE {0850302A-B344-4FDA-9BE9-90576B8D46F0}
        GUID::from_u128(0x0850302A_B344_4FDA_9BE9_90576B8D46F0),
        // DEVINTERFACE_AUDIO_RENDER {E6327CAD-DCEC-4949-AE8A-991E976A79D2}
        GUID::from_u128(0xE6327CAD_DCEC_4949_AE8A_991E976A79D2),
        // DEVINTERFACE_AUDIO_CAPTURE {2EEF81BE-33FA-4800-9670-1CD474972C3F}
        GUID::from_u128(0x2EEF81BE_33FA_4800_9670_1CD474972C3F),
        // GUID_DEVINTERFACE_BATTERY {72631E54-78A4-11D0-BCF7-00AA00B7B32A}
        GUID::from_u128(0x72631E54_78A4_11D0_BCF7_00AA00B7B32A),
        // GUID_DEVINTERFACE_XUSB (Xbox wireless/USB gamepads) {EC87F1E3-C13B-4100-B5F7-8B84D54260CB}
        GUID::from_u128(0xEC87F1E3_C13B_4100_B5F7_8B84D54260CB),
    ];

    struct HandleBox(isize);
    static REGISTRATION: OnceLock<Mutex<Option<HandleBox>>> = OnceLock::new();

    unsafe extern "system" fn on_cm_notify(
        _hnotify: HCMNOTIFICATION,
        _context: *const c_void,
        action: CM_NOTIFY_ACTION,
        eventdata: *const CM_NOTIFY_EVENT_DATA,
        eventdatasize: u32,
    ) -> u32 {
        if action == CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL
            || action == CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL
        {
            let relevant = if !eventdata.is_null()
                && (eventdatasize as usize) >= std::mem::size_of::<CM_NOTIFY_EVENT_DATA>()
            {
                let class_guid = unsafe { (*eventdata).u.DeviceInterface.ClassGuid };
                RELEVANT_INTERFACE_CLASSES.contains(&class_guid)
            } else {
                false
            };

            if relevant {
                PNP_GEN.fetch_add(1, Ordering::Release);
                if let Some(n) = PNP_NOTIFY.get() {
                    n.notify_one();
                }
            }
        }
        0 // ERROR_SUCCESS
    }

    pub fn start() {
        let _ = pnp_notify();
        let slot = REGISTRATION.get_or_init(|| Mutex::new(None));
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return;
        }

        let filter = CM_NOTIFY_FILTER {
            cbSize: std::mem::size_of::<CM_NOTIFY_FILTER>() as u32,
            Flags: CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        let mut handle = HCMNOTIFICATION::default();
        let rc =
            unsafe { CM_Register_Notification(&filter, None, Some(on_cm_notify), &mut handle) };
        if rc == CR_SUCCESS && !handle.0.is_null() {
            *guard = Some(HandleBox(handle.0 as isize));
        }
    }

    pub fn stop() {
        if let Some(slot) = REGISTRATION.get() {
            let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(HandleBox(raw)) = guard.take() {
                unsafe {
                    let _ = CM_Unregister_Notification(HCMNOTIFICATION(raw as *mut _));
                }
            }
        }
    }
}

pub fn start_pnp_watcher() {
    #[cfg(windows)]
    win_pnp::start();
}

pub fn stop_pnp_watcher() {
    #[cfg(windows)]
    win_pnp::stop();
}
