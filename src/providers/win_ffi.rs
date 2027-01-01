//! Hardened zero-C-dependency dynamic Win32 API bindings for HID, SetupAPI, CfgMgr32, XInput, Kernel32 & User32.
//! - Uses `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` cached once per DLL (no refcount leaks or CWD hijacking).
//! - Overlapped HID I/O checks `GetLastError() == ERROR_IO_PENDING` and uses `CancelIoEx` + `GetOverlappedResult(..., TRUE)`
//!   so stack `OVERLAPPED` and buffers are NEVER freed while kernel I/O is still in flight (fixes P0-01).

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;
use std::sync::OnceLock;

pub type BOOL = i32;
pub type BYTE = u8;
pub type WORD = u16;
pub type USHORT = u16;
pub type DWORD = u32;
pub type ULONG = u32;
pub type LONG = i32;
pub type HANDLE = *mut c_void;
pub type HWND = *mut c_void;
pub type HMODULE = *mut c_void;
pub type HMONITOR = *mut c_void;
pub type DEVINST = u32;
pub type CONFIGRET = u32;
pub type DEVPROPTYPE = u32;

pub const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
pub const GENERIC_READ: DWORD = 0x8000_0000;
pub const GENERIC_WRITE: DWORD = 0x4000_0000;
pub const FILE_SHARE_READ: DWORD = 0x0000_0001;
pub const FILE_SHARE_WRITE: DWORD = 0x0000_0002;
pub const OPEN_EXISTING: DWORD = 3;
pub const FILE_FLAG_OVERLAPPED: DWORD = 0x4000_0000;
pub const WAIT_OBJECT_0: DWORD = 0;
pub const ERROR_IO_PENDING: DWORD = 997;
pub const LOAD_LIBRARY_SEARCH_SYSTEM32: DWORD = 0x0000_0800;

pub const DIGCF_PRESENT: DWORD = 0x0000_0002;
pub const DIGCF_DEVICEINTERFACE: DWORD = 0x0000_0010;

pub const CR_SUCCESS: CONFIGRET = 0;
pub const CR_BUFFER_SMALL: CONFIGRET = 0x0000_001A;
pub const CM_GETIDLIST_FILTER_ENUMERATOR: ULONG = 0x0000_0001;
pub const CM_GETIDLIST_FILTER_PRESENT: ULONG = 0x0000_0100;
pub const DN_STARTED: ULONG = 0x0000_0008;
pub const ERROR_ACCESS_DENIED: DWORD = 5;

pub const DEVPROP_TYPE_BYTE: DEVPROPTYPE = 0x0000_0003;
pub const DEVPROP_TYPE_UINT32: DEVPROPTYPE = 0x0000_0007;
pub const DEVPROP_TYPE_GUID: DEVPROPTYPE = 0x0000_000D;
pub const DEVPROP_TYPE_BOOLEAN: DEVPROPTYPE = 0x0000_0011;
pub const DEVPROP_TYPE_STRING: DEVPROPTYPE = 0x0000_0012;

pub const BATTERY_DEVTYPE_GAMEPAD: BYTE = 0x00;
pub const BATTERY_DEVTYPE_HEADSET: BYTE = 0x01;
pub const BATTERY_TYPE_DISCONNECTED: BYTE = 0x00;
pub const BATTERY_TYPE_WIRED: BYTE = 0x01;
pub const BATTERY_TYPE_ALKALINE: BYTE = 0x02;
pub const BATTERY_TYPE_NIMH: BYTE = 0x03;
pub const BATTERY_TYPE_UNKNOWN: BYTE = 0xFF;

pub const GWL_EXSTYLE: i32 = -20;
pub const WS_EX_TOOLWINDOW: isize = 0x0000_0080;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct GUID {
    pub Data1: DWORD,
    pub Data2: WORD,
    pub Data3: WORD,
    pub Data4: [BYTE; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DEVPROPKEY {
    pub fmtid: GUID,
    pub pid: ULONG,
}

#[repr(C)]
pub struct SP_DEVICE_INTERFACE_DATA {
    pub cbSize: DWORD,
    pub InterfaceClassGuid: GUID,
    pub Flags: DWORD,
    pub Reserved: usize,
}

#[repr(C)]
pub struct SP_DEVINFO_DATA {
    pub cbSize: DWORD,
    pub ClassGuid: GUID,
    pub DevInst: DEVINST,
    pub Reserved: usize,
}

pub const DEVPKEY_DEVICE_CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        Data1: 0x8C7ED206,
        Data2: 0x3F8A,
        Data3: 0x4827,
        Data4: [0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C],
    },
    pid: 2,
};

pub fn format_guid(g: GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.Data1,
        g.Data2,
        g.Data3,
        g.Data4[0],
        g.Data4[1],
        g.Data4[2],
        g.Data4[3],
        g.Data4[4],
        g.Data4[5],
        g.Data4[6],
        g.Data4[7]
    )
}

#[repr(C)]
pub struct HIDD_ATTRIBUTES {
    pub Size: ULONG,
    pub VendorID: USHORT,
    pub ProductID: USHORT,
    pub VersionNumber: USHORT,
}

#[repr(C)]
#[derive(Default)]
pub struct HIDP_CAPS {
    pub Usage: USHORT,
    pub UsagePage: USHORT,
    pub InputReportByteLength: USHORT,
    pub OutputReportByteLength: USHORT,
    pub FeatureReportByteLength: USHORT,
    pub Reserved: [USHORT; 17],
    pub NumberLinkCollectionNodes: USHORT,
    pub NumberInputButtonCaps: USHORT,
    pub NumberInputValueCaps: USHORT,
    pub NumberInputDataIndices: USHORT,
    pub NumberOutputButtonCaps: USHORT,
    pub NumberOutputValueCaps: USHORT,
    pub NumberOutputDataIndices: USHORT,
    pub NumberFeatureButtonCaps: USHORT,
    pub NumberFeatureValueCaps: USHORT,
    pub NumberFeatureDataIndices: USHORT,
}

#[repr(C)]
#[derive(Default)]
pub struct OVERLAPPED {
    pub Internal: usize,
    pub InternalHigh: usize,
    pub Offset: DWORD,
    pub OffsetHigh: DWORD,
    pub hEvent: HANDLE,
}

#[repr(C)]
#[derive(Default)]
pub struct SYSTEM_POWER_STATUS {
    pub ACLineStatus: BYTE,
    pub BatteryFlag: BYTE,
    pub BatteryLifePercent: BYTE,
    pub SystemStatusFlag: BYTE,
    pub BatteryLifeTime: DWORD,
    pub BatteryFullLifeTime: DWORD,
}

#[repr(C)]
#[derive(Default)]
pub struct XINPUT_BATTERY_INFORMATION {
    pub BatteryType: BYTE,
    pub BatteryLevel: BYTE,
}

#[repr(C)]
#[derive(Default)]
pub struct XINPUT_GAMEPAD {
    pub wButtons: WORD,
    pub bLeftTrigger: BYTE,
    pub bRightTrigger: BYTE,
    pub sThumbLX: i16,
    pub sThumbLY: i16,
    pub sThumbRX: i16,
    pub sThumbRY: i16,
}

#[repr(C)]
#[derive(Default)]
pub struct XINPUT_STATE {
    pub dwPacketNumber: DWORD,
    pub Gamepad: XINPUT_GAMEPAD,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn LoadLibraryExW(lpLibFileName: *const u16, hFile: HANDLE, dwFlags: DWORD) -> HMODULE;
    pub fn FreeLibrary(hLibModule: HMODULE) -> BOOL;
    pub fn GetProcAddress(hModule: HMODULE, lpProcName: *const u8) -> *const c_void;
    pub fn GetLastError() -> DWORD;
    pub fn CreateFileW(
        lpFileName: *const u16,
        dwDesiredAccess: DWORD,
        dwShareMode: DWORD,
        lpSecurityAttributes: *mut c_void,
        dwCreationDisposition: DWORD,
        dwFlagsAndAttributes: DWORD,
        hTemplateFile: HANDLE,
    ) -> HANDLE;
    pub fn CloseHandle(hObject: HANDLE) -> BOOL;
    pub fn ReadFile(
        hFile: HANDLE,
        lpBuffer: *mut u8,
        nNumberOfBytesToRead: DWORD,
        lpNumberOfBytesRead: *mut DWORD,
        lpOverlapped: *mut OVERLAPPED,
    ) -> BOOL;
    pub fn WriteFile(
        hFile: HANDLE,
        lpBuffer: *const u8,
        nNumberOfBytesToWrite: DWORD,
        lpNumberOfBytesWritten: *mut DWORD,
        lpOverlapped: *mut OVERLAPPED,
    ) -> BOOL;
    pub fn CreateEventW(
        lpEventAttributes: *mut c_void,
        bManualReset: BOOL,
        bInitialState: BOOL,
        lpName: *const u16,
    ) -> HANDLE;
    pub fn ResetEvent(hEvent: HANDLE) -> BOOL;
    pub fn WaitForSingleObject(hHandle: HANDLE, dwMilliseconds: DWORD) -> DWORD;
    pub fn GetOverlappedResult(
        hFile: HANDLE,
        lpOverlapped: *mut OVERLAPPED,
        lpNumberOfBytesTransferred: *mut DWORD,
        bWait: BOOL,
    ) -> BOOL;
    pub fn CancelIoEx(hFile: HANDLE, lpOverlapped: *mut OVERLAPPED) -> BOOL;
    pub fn GetSystemPowerStatus(lpSystemPowerStatus: *mut SYSTEM_POWER_STATUS) -> BOOL;
}

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    #[cfg(target_pointer_width = "64")]
    pub fn GetWindowLongPtrW(hWnd: HWND, nIndex: i32) -> isize;
    #[cfg(target_pointer_width = "64")]
    pub fn SetWindowLongPtrW(hWnd: HWND, nIndex: i32, dwNewLong: isize) -> isize;
    #[cfg(target_pointer_width = "32")]
    pub fn GetWindowLongW(hWnd: HWND, nIndex: i32) -> isize;
    #[cfg(target_pointer_width = "32")]
    pub fn SetWindowLongW(hWnd: HWND, nIndex: i32, dwNewLong: isize) -> isize;
}

#[cfg(windows)]
/// # Safety
/// `hwnd` must identify a live window and `index` a valid window attribute.
/// A pointer-valued result is not an owned reference.
pub unsafe fn get_window_long_ptr(hwnd: HWND, index: i32) -> isize {
    #[cfg(target_pointer_width = "64")]
    unsafe {
        GetWindowLongPtrW(hwnd, index)
    }
    #[cfg(target_pointer_width = "32")]
    unsafe {
        GetWindowLongW(hwnd, index)
    }
}

#[cfg(windows)]
/// # Safety
/// The caller must own the live window and pass an attribute-compatible value.
/// Stored pointers and callbacks must remain valid until replaced or destroyed.
pub unsafe fn set_window_long_ptr(hwnd: HWND, index: i32, value: isize) -> isize {
    #[cfg(target_pointer_width = "64")]
    unsafe {
        SetWindowLongPtrW(hwnd, index, value)
    }
    #[cfg(target_pointer_width = "32")]
    unsafe {
        SetWindowLongW(hwnd, index, value)
    }
}

pub fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide_null(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

#[cfg(windows)]
struct SystemDll(HMODULE);

#[cfg(windows)]
impl SystemDll {
    fn load(name: &str) -> Option<Self> {
        let wide = to_wide_null(name);
        let h = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if h.is_null() { None } else { Some(Self(h)) }
    }

    unsafe fn sym<T: Copy>(&self, sym: &[u8]) -> Option<T> {
        let p = unsafe { GetProcAddress(self.0, sym.as_ptr()) };
        if p.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy(&p) })
        }
    }

    /// Leaks the validated module intentionally once stored in a process-lifetime `OnceLock`.
    fn leak(self) {
        std::mem::forget(self);
    }
}

#[cfg(windows)]
impl Drop for SystemDll {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
}

pub struct HidApis {
    pub HidD_GetHidGuid: unsafe extern "system" fn(*mut GUID),
    pub HidD_GetAttributes: unsafe extern "system" fn(HANDLE, *mut HIDD_ATTRIBUTES) -> BYTE,
    pub HidD_GetPreparsedData: unsafe extern "system" fn(HANDLE, *mut *mut c_void) -> BYTE,
    pub HidP_GetCaps: unsafe extern "system" fn(*mut c_void, *mut HIDP_CAPS) -> LONG,
    pub HidD_FreePreparsedData: unsafe extern "system" fn(*mut c_void) -> BYTE,
    pub HidD_GetProductString: unsafe extern "system" fn(HANDLE, *mut c_void, ULONG) -> BYTE,
    pub HidD_GetManufacturerString: unsafe extern "system" fn(HANDLE, *mut c_void, ULONG) -> BYTE,
    pub HidD_GetSerialNumberString: unsafe extern "system" fn(HANDLE, *mut c_void, ULONG) -> BYTE,
    pub HidD_SetFeature: unsafe extern "system" fn(HANDLE, *const u8, ULONG) -> BYTE,
    pub HidD_GetFeature: unsafe extern "system" fn(HANDLE, *mut u8, ULONG) -> BYTE,
    pub HidD_FlushQueue: unsafe extern "system" fn(HANDLE) -> BYTE,
    pub SetupDiGetClassDevsW:
        unsafe extern "system" fn(*const GUID, *const u16, HWND, DWORD) -> HANDLE,
    pub SetupDiEnumDeviceInterfaces: unsafe extern "system" fn(
        HANDLE,
        *mut c_void,
        *const GUID,
        DWORD,
        *mut SP_DEVICE_INTERFACE_DATA,
    ) -> BOOL,
    pub SetupDiGetDeviceInterfaceDetailW: unsafe extern "system" fn(
        HANDLE,
        *mut SP_DEVICE_INTERFACE_DATA,
        *mut c_void,
        DWORD,
        *mut DWORD,
        *mut c_void,
    ) -> BOOL,
    pub SetupDiDestroyDeviceInfoList: unsafe extern "system" fn(HANDLE) -> BOOL,
}

pub fn hid_apis() -> Option<&'static HidApis> {
    static CELL: OnceLock<Option<HidApis>> = OnceLock::new();
    CELL.get_or_init(|| {
        #[cfg(windows)]
        unsafe {
            let hid = SystemDll::load("hid.dll")?;
            let setup = SystemDll::load("setupapi.dll")?;
            let apis = HidApis {
                HidD_GetHidGuid: hid.sym(b"HidD_GetHidGuid\0")?,
                HidD_GetAttributes: hid.sym(b"HidD_GetAttributes\0")?,
                HidD_GetPreparsedData: hid.sym(b"HidD_GetPreparsedData\0")?,
                HidP_GetCaps: hid.sym(b"HidP_GetCaps\0")?,
                HidD_FreePreparsedData: hid.sym(b"HidD_FreePreparsedData\0")?,
                HidD_GetProductString: hid.sym(b"HidD_GetProductString\0")?,
                HidD_GetManufacturerString: hid.sym(b"HidD_GetManufacturerString\0")?,
                HidD_GetSerialNumberString: hid.sym(b"HidD_GetSerialNumberString\0")?,
                HidD_SetFeature: hid.sym(b"HidD_SetFeature\0")?,
                HidD_GetFeature: hid.sym(b"HidD_GetFeature\0")?,
                HidD_FlushQueue: hid.sym(b"HidD_FlushQueue\0")?,
                SetupDiGetClassDevsW: setup.sym(b"SetupDiGetClassDevsW\0")?,
                SetupDiEnumDeviceInterfaces: setup.sym(b"SetupDiEnumDeviceInterfaces\0")?,
                SetupDiGetDeviceInterfaceDetailW: setup
                    .sym(b"SetupDiGetDeviceInterfaceDetailW\0")?,
                SetupDiDestroyDeviceInfoList: setup.sym(b"SetupDiDestroyDeviceInfoList\0")?,
            };
            hid.leak();
            setup.leak();
            Some(apis)
        }
        #[cfg(not(windows))]
        {
            None
        }
    })
    .as_ref()
}

pub struct CfgMgrApis {
    pub CM_Get_Device_ID_List_SizeW:
        unsafe extern "system" fn(*mut ULONG, *const u16, ULONG) -> CONFIGRET,
    pub CM_Get_Device_ID_ListW:
        unsafe extern "system" fn(*const u16, *mut u16, ULONG, ULONG) -> CONFIGRET,
    pub CM_Locate_DevNodeW: unsafe extern "system" fn(*mut DEVINST, *const u16, ULONG) -> CONFIGRET,
    pub CM_Get_DevNode_PropertyW: unsafe extern "system" fn(
        DEVINST,
        *const DEVPROPKEY,
        *mut DEVPROPTYPE,
        *mut u8,
        *mut ULONG,
        ULONG,
    ) -> CONFIGRET,
    pub CM_Get_DevNode_Status:
        unsafe extern "system" fn(*mut ULONG, *mut ULONG, DEVINST, ULONG) -> CONFIGRET,
}

pub fn cfgmgr_apis() -> Option<&'static CfgMgrApis> {
    static CELL: OnceLock<Option<CfgMgrApis>> = OnceLock::new();
    CELL.get_or_init(|| {
        #[cfg(windows)]
        unsafe {
            let cm = SystemDll::load("cfgmgr32.dll")?;
            let apis = CfgMgrApis {
                CM_Get_Device_ID_List_SizeW: cm.sym(b"CM_Get_Device_ID_List_SizeW\0")?,
                CM_Get_Device_ID_ListW: cm.sym(b"CM_Get_Device_ID_ListW\0")?,
                CM_Locate_DevNodeW: cm.sym(b"CM_Locate_DevNodeW\0")?,
                CM_Get_DevNode_PropertyW: cm.sym(b"CM_Get_DevNode_PropertyW\0")?,
                CM_Get_DevNode_Status: cm.sym(b"CM_Get_DevNode_Status\0")?,
            };
            cm.leak();
            Some(apis)
        }
        #[cfg(not(windows))]
        {
            None
        }
    })
    .as_ref()
}

pub struct XInputApis {
    pub XInputGetState: unsafe extern "system" fn(DWORD, *mut XINPUT_STATE) -> DWORD,
    pub XInputGetBatteryInformation:
        unsafe extern "system" fn(DWORD, BYTE, *mut XINPUT_BATTERY_INFORMATION) -> DWORD,
}

pub fn xinput_apis() -> Option<&'static XInputApis> {
    static CELL: OnceLock<Option<XInputApis>> = OnceLock::new();
    CELL.get_or_init(|| {
        #[cfg(windows)]
        unsafe {
            for dll_name in ["xinput1_4.dll", "xinput1_3.dll"] {
                if let Some(dll) = SystemDll::load(dll_name)
                    && let (Some(get_state), Some(get_batt)) = (
                        dll.sym(b"XInputGetState\0"),
                        dll.sym(b"XInputGetBatteryInformation\0"),
                    )
                {
                    dll.leak();
                    return Some(XInputApis {
                        XInputGetState: get_state,
                        XInputGetBatteryInformation: get_batt,
                    });
                }
            }
            None
        }
        #[cfg(not(windows))]
        {
            None
        }
    })
    .as_ref()
}

/// RAII Win32 HANDLE wrapper with reusable manual-reset event and memory-safe overlapped I/O cancellation.
pub struct SafeHandle(pub HANDLE, HANDLE);

impl SafeHandle {
    pub fn open_hid(path: &str, access: DWORD, overlapped: bool) -> Option<Self> {
        #[cfg(windows)]
        {
            let wide = to_wide_null(path);
            let flags = if overlapped { FILE_FLAG_OVERLAPPED } else { 0 };
            let h = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    access,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    flags,
                    std::ptr::null_mut(),
                )
            };
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return None;
            }
            let ev = if overlapped {
                let e = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
                if e.is_null() {
                    unsafe {
                        CloseHandle(h);
                    }
                    return None;
                }
                e
            } else {
                std::ptr::null_mut()
            };
            Some(Self(h, ev))
        }
        #[cfg(not(windows))]
        {
            let _ = (path, access, overlapped);
            None
        }
    }

    /// Synchronously completes or safely cancels an overlapped Win32 I/O operation before
    /// returning, guaranteeing `ov` and the caller's buffer are never accessed by the kernel after return.
    /// Per Win32 contract, `lpNumberOfBytesRead/Written` on `ReadFile/WriteFile` MUST be NULL for
    /// overlapped handles and byte counts retrieved exclusively via `GetOverlappedResult`.
    #[cfg(windows)]
    unsafe fn finish_overlapped(
        &self,
        initial_ok: BOOL,
        ov: &mut OVERLAPPED,
        timeout_ms: u32,
    ) -> Option<usize> {
        let mut transferred: DWORD = 0;
        if initial_ok != 0 {
            let ok = unsafe { GetOverlappedResult(self.0, ov, &mut transferred, 0) };
            return (ok != 0).then_some(transferred as usize);
        }
        if unsafe { GetLastError() } != ERROR_IO_PENDING {
            return None;
        }
        let wait_rc = unsafe { WaitForSingleObject(ov.hEvent, timeout_ms) };
        if wait_rc == WAIT_OBJECT_0 {
            let ok = unsafe { GetOverlappedResult(self.0, ov, &mut transferred, 1) };
            return (ok != 0).then_some(transferred as usize);
        }

        // Timed out: cancel this exact OVERLAPPED request and WAIT for kernel completion
        // before freeing `ov` or caller's buffer!
        unsafe {
            let _ = CancelIoEx(self.0, ov);
            let _ = GetOverlappedResult(self.0, ov, &mut transferred, 1);
        }
        None
    }

    pub fn flush_hid_queue(&self) {
        #[cfg(windows)]
        if let Some(api) = hid_apis() {
            unsafe {
                let _ = (api.HidD_FlushQueue)(self.0);
            }
        }
    }

    pub fn write_overlapped(&self, data: &[u8], timeout_ms: u32) -> bool {
        #[cfg(windows)]
        unsafe {
            if self.1.is_null() || ResetEvent(self.1) == 0 {
                return false;
            }
            let mut ov = OVERLAPPED {
                hEvent: self.1,
                ..Default::default()
            };
            let ok = WriteFile(
                self.0,
                data.as_ptr(),
                data.len() as DWORD,
                std::ptr::null_mut(),
                &mut ov,
            );
            self.finish_overlapped(ok, &mut ov, timeout_ms) == Some(data.len())
        }
        #[cfg(not(windows))]
        {
            let _ = (data, timeout_ms);
            false
        }
    }

    pub fn read_overlapped(&self, buf: &mut [u8], timeout_ms: u32) -> Option<usize> {
        #[cfg(windows)]
        unsafe {
            if self.1.is_null() || ResetEvent(self.1) == 0 {
                return None;
            }
            let mut ov = OVERLAPPED {
                hEvent: self.1,
                ..Default::default()
            };
            let ok = ReadFile(
                self.0,
                buf.as_mut_ptr(),
                buf.len() as DWORD,
                std::ptr::null_mut(),
                &mut ov,
            );
            self.finish_overlapped(ok, &mut ov, timeout_ms)
        }
        #[cfg(not(windows))]
        {
            let _ = (buf, timeout_ms);
            None
        }
    }
}

impl Drop for SafeHandle {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.1.is_null() {
                CloseHandle(self.1);
            }
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                CloseHandle(self.0);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct HidInterfaceInfo {
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_len: u16,
    pub output_len: u16,
    pub feature_len: u16,
    pub product: String,
    pub manufacturer: String,
    pub serial: String,
    pub container_id: Option<String>,
}

/// Stable short FNV-1a 64-bit hash used to derive deterministic instance discriminators when serial is absent.
pub fn stable_instance_tag(s: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.to_ascii_lowercase().as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08x}", (hash >> 32) ^ (hash & 0xffff_ffff))
}

/// Derives a collision-resistant hardware instance key from serial number or Windows HID device path.
pub fn hid_device_instance_key(iface: &HidInterfaceInfo) -> String {
    let serial = iface.serial.trim();
    if !serial.is_empty() && !serial.chars().all(|c| c == '0') {
        return format!("sn:{}", stable_instance_tag(serial));
    }
    // Strip trailing interface collection (`&col01`, etc.) so sibling collections share one physical device key,
    // while keeping the USB port / instance segment distinct between two identical dongles.
    let lower = iface.path.to_ascii_lowercase();
    let trimmed = lower.split("#{4d1e55b2").next().unwrap_or(&lower);
    // Strip interface suffixes from the hardware segment only. Truncating
    // the entire path here used to discard the instance after the next #.
    let mut parts = trimmed.split('#');
    let prefix = parts.next().unwrap_or_default();
    let hardware = parts.next().unwrap_or_default();
    let instance = parts.next().unwrap_or_default();
    if hardware.is_empty() || instance.is_empty() {
        return format!("p:{}", stable_instance_tag(trimmed));
    }
    let base = hardware
        .split('&')
        .filter(|part| !part.starts_with("col") && !part.starts_with("mi_"))
        .collect::<Vec<_>>()
        .join("&");
    format!(
        "p:{}",
        stable_instance_tag(&format!("{prefix}#{base}#{instance}"))
    )
}

/// v2.8 dropped the port suffix on composite devices. This lossy key
/// is only for honoring existing blocks, never fusion or rate learning.
pub fn previous_path_key(iface: &HidInterfaceInfo) -> Option<String> {
    let current = hid_device_instance_key(iface);
    if !current.starts_with("p:") {
        return None;
    }
    let lower = iface.path.to_ascii_lowercase();
    let base = lower
        .split("#{4d1e55b2")
        .next()?
        .split("&col")
        .next()?
        .split("&mi_")
        .next()?;
    let old = format!("p:{}", stable_instance_tag(base));
    (old != current).then_some(old)
}

/// Unique physical device identity across sibling HID collections (prefers Windows ContainerId).
pub fn hid_physical_device_key(iface: &HidInterfaceInfo) -> String {
    if let Some(ref cid) = iface.container_id
        && !cid.is_empty()
    {
        return format!("cid:{cid}");
    }
    format!(
        "{:04x}:{:04x}:{}",
        iface.vid,
        iface.pid,
        hid_device_instance_key(iface)
    )
}

/// Extracts a 12-hex Bluetooth MAC address if present inside a Windows BTH/BTHLE device path or ID.
pub fn extract_bt_addr_from_device_path(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    for marker in ["dev_", "_"] {
        let mut rest = lower.as_str();
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos + marker.len()..];
            if let Some(candidate) = after.get(..12) {
                let boundary_ok = after
                    .as_bytes()
                    .get(12)
                    .is_none_or(|b| !b.is_ascii_hexdigit());
                if boundary_ok
                    && candidate.bytes().all(|b| b.is_ascii_hexdigit())
                    && candidate != "000000000000"
                    && candidate != "ffffffffffff"
                {
                    return Some(candidate.to_string());
                }
            }
            rest = &rest[pos + marker.len()..];
        }
    }
    None
}

/// Enumerates all present HID interfaces ONCE per scan cycle.
/// Enumerates present HID interfaces and reports whether any interface failed to open/query
/// (incomplete enumeration during USB hotplug driver init should use a short cache TTL).
pub fn enumerate_hid_interfaces_checked() -> (Vec<HidInterfaceInfo>, bool) {
    let mut results = Vec::new();
    let mut incomplete = false;
    #[cfg(windows)]
    {
        let Some(api) = hid_apis() else {
            return (results, true);
        };
        struct DevInfoGuard(HANDLE, unsafe extern "system" fn(HANDLE) -> BOOL);
        impl Drop for DevInfoGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = (self.1)(self.0);
                }
            }
        }
        unsafe {
            let mut guid = GUID::default();
            (api.HidD_GetHidGuid)(&mut guid);
            let hdev = (api.SetupDiGetClassDevsW)(
                &guid,
                std::ptr::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if hdev.is_null() || hdev == INVALID_HANDLE_VALUE {
                return (results, true);
            }
            let _hdev_guard = DevInfoGuard(hdev, api.SetupDiDestroyDeviceInfoList);
            let mut devinst_strings: std::collections::HashMap<DEVINST, (String, String, String)> =
                std::collections::HashMap::new();

            let mut idx: DWORD = 0;
            let mut did = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as DWORD,
                InterfaceClassGuid: GUID::default(),
                Flags: 0,
                Reserved: 0,
            };

            while (api.SetupDiEnumDeviceInterfaces)(
                hdev,
                std::ptr::null_mut(),
                &guid,
                idx,
                &mut did,
            ) != 0
            {
                idx += 1;
                let mut req_len: DWORD = 0;
                (api.SetupDiGetDeviceInterfaceDetailW)(
                    hdev,
                    &mut did,
                    std::ptr::null_mut(),
                    0,
                    &mut req_len,
                    std::ptr::null_mut(),
                );
                if !(8..=4096).contains(&req_len) {
                    continue;
                }
                // 4-byte aligned storage for SP_DEVICE_INTERFACE_DETAIL_DATA_W (fixes P3-29).
                let word_count = (req_len as usize).div_ceil(4);
                let mut detail_words = vec![0u32; word_count];
                let cb_size: DWORD = if std::mem::size_of::<usize>() == 8 {
                    8
                } else {
                    6
                };
                detail_words[0] = cb_size;

                let mut dev_info = SP_DEVINFO_DATA {
                    cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as DWORD,
                    ClassGuid: GUID::default(),
                    DevInst: 0,
                    Reserved: 0,
                };
                if (api.SetupDiGetDeviceInterfaceDetailW)(
                    hdev,
                    &mut did,
                    detail_words.as_mut_ptr() as *mut c_void,
                    req_len,
                    std::ptr::null_mut(),
                    (&mut dev_info as *mut SP_DEVINFO_DATA).cast(),
                ) == 0
                {
                    continue;
                }

                let container_id = if dev_info.DevInst != 0 {
                    cfgmgr_apis().and_then(|cm| {
                        let mut prop_type: DEVPROPTYPE = 0;
                        let mut guid_val = GUID::default();
                        let mut len = std::mem::size_of::<GUID>() as ULONG;
                        let rc = (cm.CM_Get_DevNode_PropertyW)(
                            dev_info.DevInst,
                            &DEVPKEY_DEVICE_CONTAINER_ID,
                            &mut prop_type,
                            (&mut guid_val as *mut GUID).cast(),
                            &mut len,
                            0,
                        );
                        if rc == CR_SUCCESS
                            && prop_type == DEVPROP_TYPE_GUID
                            && (guid_val.Data1 != 0 || guid_val.Data2 != 0 || guid_val.Data3 != 0)
                        {
                            Some(format_guid(guid_val))
                        } else {
                            None
                        }
                    })
                } else {
                    None
                };

                let byte_slice = std::slice::from_raw_parts(
                    detail_words.as_ptr() as *const u8,
                    req_len as usize,
                );
                let wide_path: Vec<u16> = byte_slice[4..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&c| u16::from_ne_bytes(c))
                    .collect();
                let path = from_wide_null(&wide_path);
                if path.is_empty() {
                    continue;
                }

                let Some(handle) = SafeHandle::open_hid(&path, 0, false) else {
                    if GetLastError() != ERROR_ACCESS_DENIED {
                        incomplete = true;
                    }
                    continue;
                };

                let mut attr = HIDD_ATTRIBUTES {
                    Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as ULONG,
                    VendorID: 0,
                    ProductID: 0,
                    VersionNumber: 0,
                };
                if (api.HidD_GetAttributes)(handle.0, &mut attr) == 0 {
                    if GetLastError() != ERROR_ACCESS_DENIED {
                        incomplete = true;
                    }
                    continue;
                }

                let mut preparsed: *mut c_void = std::ptr::null_mut();
                let mut caps = HIDP_CAPS::default();
                if (api.HidD_GetPreparsedData)(handle.0, &mut preparsed) != 0 {
                    (api.HidP_GetCaps)(preparsed, &mut caps);
                    (api.HidD_FreePreparsedData)(preparsed);
                }

                // Deduplicate USB descriptor string control transfers per DevInst so sibling
                // collections (&col01..&col06) do not hammer sleeping peripherals 18x on cold scan!
                let (product, manufacturer, serial) = if dev_info.DevInst != 0
                    && let Some(cached_strs) = devinst_strings.get(&dev_info.DevInst)
                {
                    cached_strs.clone()
                } else {
                    let mut prod_buf = [0u16; 128];
                    let prod = if (api.HidD_GetProductString)(
                        handle.0,
                        prod_buf.as_mut_ptr() as *mut c_void,
                        (prod_buf.len() * 2) as ULONG,
                    ) != 0
                    {
                        from_wide_null(&prod_buf)
                    } else {
                        String::new()
                    };

                    let mut mfg_buf = [0u16; 128];
                    let mfg = if (api.HidD_GetManufacturerString)(
                        handle.0,
                        mfg_buf.as_mut_ptr() as *mut c_void,
                        (mfg_buf.len() * 2) as ULONG,
                    ) != 0
                    {
                        from_wide_null(&mfg_buf)
                    } else {
                        String::new()
                    };

                    let mut ser_buf = [0u16; 128];
                    let ser = if (api.HidD_GetSerialNumberString)(
                        handle.0,
                        ser_buf.as_mut_ptr() as *mut c_void,
                        (ser_buf.len() * 2) as ULONG,
                    ) != 0
                    {
                        from_wide_null(&ser_buf)
                    } else {
                        String::new()
                    };
                    let triple = (prod, mfg, ser);
                    if dev_info.DevInst != 0 {
                        devinst_strings.insert(dev_info.DevInst, triple.clone());
                    }
                    triple
                };

                results.push(HidInterfaceInfo {
                    path,
                    vid: attr.VendorID,
                    pid: attr.ProductID,
                    usage_page: caps.UsagePage,
                    usage: caps.Usage,
                    input_len: caps.InputReportByteLength,
                    output_len: caps.OutputReportByteLength,
                    feature_len: caps.FeatureReportByteLength,
                    product,
                    manufacturer,
                    serial,
                    container_id,
                });
            }
        }
    }
    (results, incomplete)
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn mac_boundaries() {
        assert_eq!(
            extract_bt_addr_from_device_path("BTHLE#Dev_112233445566#"),
            Some("112233445566".into())
        );
        for bad in [
            "dev_ffffffffffff",
            "dev_000000000000",
            "dev_1122334455667",
            "dev_12345678901中文",
        ] {
            assert_eq!(extract_bt_addr_from_device_path(bad), None);
        }
    }
}
