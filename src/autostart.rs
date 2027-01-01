//! Native Windows per-user Launch-at-Startup manager (`HKCU\...\Run` + `StartupApproved\Run`).
//! - Zero admin rights required; integrates cleanly with Windows 11 Settings -> Startup Apps & Task Manager.
//! - Honors Task Manager `StartupApproved\Run` disabled flags when querying state and clears stale
//!   disabled flags when the user explicitly re-enables autostart inside VoltDock.
//! - Auto-refreshes the registered executable path on startup if the user moved `VoltDock.exe`.

use std::path::{Path, PathBuf};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const VALUE_NAME: &str = "VoltDock";

/// Formats an executable path into a safe, double-quoted Windows `Run` command string,
/// stripping any `\\?\` extended-length prefix so Task Manager displays a clean path.
pub fn format_run_command(exe_path: &Path) -> Result<String, String> {
    let raw = exe_path
        .to_str()
        .ok_or_else(|| "executable path contains non-UTF-8 characters".to_string())?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("executable path is empty".into());
    }
    if trimmed.contains('\0') || trimmed.contains('"') {
        return Err("executable path contains invalid characters".into());
    }
    // A verbatim UNC prefix encodes the two leading backslashes as "UNC\".
    // Stripping only "\\?\" would turn it into a relative startup command.
    let clean = if let Some(share) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{share}")
    } else {
        trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed).to_owned()
    };
    if !Path::new(&clean).is_absolute() {
        return Err("启动路径必须是绝对路径".into());
    }
    Ok(format!("\"{clean}\""))
}

/// Extracts the executable path portion from a Windows `Run` command string (quoted or unquoted).
pub fn parse_run_command_exe(cmd: &str) -> Option<&str> {
    let s = cmd.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        let inner = rest[..end].trim();
        if inner.is_empty() { None } else { Some(inner) }
    } else {
        s.split_whitespace().next().filter(|p| !p.is_empty())
    }
}

/// Decodes Windows 10/11 `Explorer\StartupApproved\Run` binary state.
/// Per Windows shell convention, an odd first byte (`0x03`, `0x01`, `0x05`, ...) indicates the user
/// disabled the startup entry in Task Manager or Windows Settings; even (`0x02`, `0x00`) or absent = enabled.
pub fn is_startup_approved_enabled(bytes: Option<&[u8]>) -> bool {
    match bytes {
        Some(b) if !b.is_empty() => (b[0] & 0x01) == 0,
        _ => true,
    }
}

fn current_exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))
}

fn is_voltdock_binary(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("VoltDock.exe"))
}

/// A second copy is not evidence of a move. Only repair our exact, argument-free
/// command when the old path is absent on an accessible local volume.
#[cfg(windows)]
fn moved_run_command(existing: &str, current: &Path) -> Option<String> {
    use std::path::{Component, Prefix};

    let original = Path::new(parse_run_command_exe(existing)?);
    let replacement = format_run_command(current).ok()?;
    let target = Path::new(parse_run_command_exe(&replacement)?);
    let local_binary = |path: &Path| {
        path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            && is_voltdock_binary(path)
    };
    if existing == replacement
        || !local_binary(original)
        || !local_binary(target)
        || format_run_command(original).ok()? != existing
        || !current.is_file()
        || !original.ancestors().last()?.is_dir()
    {
        return None;
    }
    // Do not follow a dangling link or mistake an access failure for a deletion.
    match std::fs::symlink_metadata(original) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(replacement),
        _ => None,
    }
}

#[cfg(windows)]
mod win_reg {
    use std::ffi::c_void;

    const HKEY_CURRENT_USER: isize = -2147483647_i32 as isize; // 0x80000001
    const KEY_READ: u32 = 0x20019;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const REG_BINARY: u32 = 3;
    const ERROR_SUCCESS: u32 = 0;
    const ERROR_FILE_NOT_FOUND: u32 = 2;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> u32;
        fn RegCreateKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *const u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const c_void,
            phk_result: *mut isize,
            lpdw_disposition: *mut u32,
        ) -> u32;
        fn RegQueryValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            lp_reserved: *const u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> u32;
        fn RegSetValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> u32;
        fn RegDeleteValueW(hkey: isize, lp_value_name: *const u16) -> u32;
        fn RegCloseKey(hkey: isize) -> u32;
        #[cfg(test)]
        fn RegDeleteKeyW(hkey: isize, lp_sub_key: *const u16) -> u32;
    }

    struct RegKeyGuard(isize);
    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn query_sz(subkey: &str, name: &str) -> Result<Option<String>, String> {
        let sub_w = to_wide(subkey);
        let name_w = to_wide(name);
        let mut hkey: isize = 0;
        let rc =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("打开注册表失败 (Win32 {rc})"));
        }
        let _guard = RegKeyGuard(hkey);

        let mut ty: u32 = 0;
        let mut cb: u32 = 0;
        let rc1 = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                std::ptr::null_mut(),
                &mut cb,
            )
        };
        if rc1 == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc1 != ERROR_SUCCESS {
            return Err(format!("读取注册表自启项失败 (Win32 {rc1})"));
        }
        if ty != REG_SZ || cb == 0 {
            return Err("开机自启项格式不正确".into());
        }

        let mut buf = vec![0u8; cb as usize];
        let mut cb2 = cb;
        let rc2 = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut cb2,
            )
        };
        if rc2 != ERROR_SUCCESS {
            return Err(format!("读取注册表自启项内容失败 (Win32 {rc2})"));
        }
        let (pairs, tail) = buf[..cb2 as usize].as_chunks::<2>();
        if ty != REG_SZ || !tail.is_empty() {
            return Err("开机自启项格式不正确".into());
        }
        let mut words: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
        while words.last() == Some(&0) {
            words.pop();
        }
        String::from_utf16(&words)
            .map(Some)
            .map_err(|_| "开机自启项路径编码不正确".into())
    }

    pub fn query_binary(subkey: &str, name: &str) -> Result<Option<Vec<u8>>, String> {
        let sub_w = to_wide(subkey);
        let name_w = to_wide(name);
        let mut hkey: isize = 0;
        let rc =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("打开 StartupApproved 失败 (Win32 {rc})"));
        }
        let _guard = RegKeyGuard(hkey);

        let mut ty: u32 = 0;
        let mut cb: u32 = 0;
        let rc1 = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                std::ptr::null_mut(),
                &mut cb,
            )
        };
        if rc1 == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc1 != ERROR_SUCCESS {
            return Err(format!("读取 StartupApproved 失败 (Win32 {rc1})"));
        }
        if ty != REG_BINARY {
            return Err("StartupApproved 格式不正确".into());
        }
        if cb == 0 {
            return Ok(Some(Vec::new()));
        }

        let mut buf = vec![0u8; cb as usize];
        let mut cb2 = cb;
        let rc2 = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut cb2,
            )
        };
        if rc2 != ERROR_SUCCESS {
            return Err(format!("读取 StartupApproved 数据失败 (Win32 {rc2})"));
        }
        if ty != REG_BINARY {
            return Err("StartupApproved 数据已变化".into());
        }
        buf.truncate(cb2 as usize);
        Ok(Some(buf))
    }

    pub fn write_sz(subkey: &str, name: &str, value: &str) -> Result<(), String> {
        let sub_w = to_wide(subkey);
        let name_w = to_wide(name);
        let val_w = to_wide(value);
        let mut hkey: isize = 0;
        let mut disp: u32 = 0;
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE | KEY_READ,
                std::ptr::null(),
                &mut hkey,
                &mut disp,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("打开自启注册表项失败 (Win32 {rc})"));
        }
        let _guard = RegKeyGuard(hkey);

        let cb = (val_w.len() * std::mem::size_of::<u16>()) as u32;
        let rc2 = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_SZ,
                val_w.as_ptr().cast::<u8>(),
                cb,
            )
        };
        if rc2 != ERROR_SUCCESS {
            return Err(format!("写入开机自启项失败 (Win32 {rc2})"));
        }
        Ok(())
    }

    pub fn delete_value(subkey: &str, name: &str) -> Result<(), String> {
        let sub_w = to_wide(subkey);
        let name_w = to_wide(name);
        let mut hkey: isize = 0;
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("打开自启注册表项失败 (Win32 {rc})"));
        }
        let _guard = RegKeyGuard(hkey);

        let rc2 = unsafe { RegDeleteValueW(hkey, name_w.as_ptr()) };
        if rc2 != ERROR_SUCCESS && rc2 != ERROR_FILE_NOT_FOUND {
            return Err(format!("移除开机自启项失败 (Win32 {rc2})"));
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn write_binary(subkey: &str, name: &str, bytes: &[u8]) -> Result<(), String> {
        let sub_w = to_wide(subkey);
        let name_w = to_wide(name);
        let mut hkey: isize = 0;
        let mut disp: u32 = 0;
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE | KEY_READ,
                std::ptr::null(),
                &mut hkey,
                &mut disp,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW failed ({rc})"));
        }
        let _guard = RegKeyGuard(hkey);
        let rc2 = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_BINARY,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        if rc2 != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW failed ({rc2})"));
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn delete_key(subkey: &str) {
        let sub_w = to_wide(subkey);
        unsafe {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, sub_w.as_ptr());
        }
    }
}

#[cfg(windows)]
fn enabled_command_in(
    run_subkey: &str,
    approved_subkey: &str,
    value_name: &str,
) -> Result<Option<String>, String> {
    let Some(cmd) = win_reg::query_sz(run_subkey, value_name)? else {
        return Ok(None);
    };
    if parse_run_command_exe(&cmd).is_none() {
        return Ok(None);
    }
    let approved = win_reg::query_binary(approved_subkey, value_name)?;
    Ok(is_startup_approved_enabled(approved.as_deref()).then_some(cmd))
}

#[cfg(windows)]
fn set_enabled_in(
    run_subkey: &str,
    approved_subkey: &str,
    value_name: &str,
    exe_path: &Path,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        let cmd = format_run_command(exe_path)?;
        // Read both entries first. In particular a malformed or inaccessible
        // StartupApproved value must never leave a newly created Run command.
        let original = win_reg::query_sz(run_subkey, value_name)?;
        let approved = win_reg::query_binary(approved_subkey, value_name)?;
        win_reg::write_sz(run_subkey, value_name, &cmd)?;
        // Restore the old command if removing the disabled flag fails. Do not
        // undo a concurrent change by Windows or another instance.
        if !is_startup_approved_enabled(approved.as_deref())
            && let Err(err) = win_reg::delete_value(approved_subkey, value_name)
        {
            if win_reg::query_sz(run_subkey, value_name)?.as_deref() == Some(&cmd) {
                match original {
                    Some(old) => win_reg::write_sz(run_subkey, value_name, &old)?,
                    None => win_reg::delete_value(run_subkey, value_name)?,
                }
            }
            return Err(err);
        }
        // Verify both the command and Task Manager state before showing success.
        let readback = enabled_command_in(run_subkey, approved_subkey, value_name)?;
        if readback.as_deref() != Some(cmd.as_str()) {
            return Err("开机自启项写入校验不一致".into());
        }
    } else {
        win_reg::delete_value(run_subkey, value_name)?;
        let _ = win_reg::delete_value(approved_subkey, value_name);
        if win_reg::query_sz(run_subkey, value_name)?.is_some() {
            return Err("开机自启项移除校验不一致".into());
        }
    }
    Ok(())
}

/// Returns true if VoltDock is currently enabled for per-user Windows startup
/// (present in `HKCU\...\Run` and not disabled in Task Manager `StartupApproved\Run`).
pub fn is_enabled() -> Result<bool, String> {
    #[cfg(windows)]
    {
        Ok(enabled_command_in(RUN_SUBKEY, APPROVED_SUBKEY, VALUE_NAME)?.is_some())
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

/// Enables or disables per-user Windows startup for the currently running `VoltDock.exe`.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        let exe = current_exe_path()?;
        set_enabled_in(RUN_SUBKEY, APPROVED_SUBKEY, VALUE_NAME, &exe, enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("仅支持在 Windows 上配置开机自启".into())
    }
}

/// Leave existing, custom, inaccessible and Task Manager-disabled entries alone.
pub fn reconcile_on_startup() -> Result<bool, String> {
    #[cfg(windows)]
    {
        let Some(command) = enabled_command_in(RUN_SUBKEY, APPROVED_SUBKEY, VALUE_NAME)? else {
            return Ok(false);
        };
        if let Some(replacement) = moved_run_command(&command, &current_exe_path()?) {
            // A settings change during the filesystem check takes precedence.
            let latest = enabled_command_in(RUN_SUBKEY, APPROVED_SUBKEY, VALUE_NAME)?;
            if latest.as_ref() != Some(&command) {
                return Ok(latest.is_some());
            }
            win_reg::write_sz(RUN_SUBKEY, VALUE_NAME, &replacement)?;
        }
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn is_enabled_in(run_subkey: &str, approved_subkey: &str, value_name: &str) -> bool {
        enabled_command_in(run_subkey, approved_subkey, value_name)
            .unwrap()
            .is_some()
    }

    #[test]
    fn audit_edge_unc_command_preserves_absolute_path_or_rejects() {
        let cmd = format_run_command(Path::new(r"\\?\UNC\server\share path\VoltDock.exe")).unwrap();
        let parsed = parse_run_command_exe(&cmd).unwrap();
        assert_eq!(parsed, r"\\server\share path\VoltDock.exe");
        assert!(Path::new(parsed).is_absolute());
        assert!(format_run_command(Path::new(r"UNC\server\share\VoltDock.exe")).is_err());
        assert!(format_run_command(Path::new(r"\\?\Volume{test}\VoltDock.exe")).is_err());
    }

    #[test]
    fn format_and_parse_run_command_handles_spaces_and_verbatim_prefix() {
        let p = Path::new(r"\\?\C:\Program Files\VoltDock\VoltDock.exe");
        let cmd = format_run_command(p).unwrap();
        assert_eq!(cmd, "\"C:\\Program Files\\VoltDock\\VoltDock.exe\"");
        assert_eq!(
            parse_run_command_exe(&cmd),
            Some(r"C:\Program Files\VoltDock\VoltDock.exe")
        );
        assert_eq!(
            parse_run_command_exe(r"C:\Tools\VoltDock.exe --minimized"),
            Some(r"C:\Tools\VoltDock.exe")
        );
        assert!(format_run_command(Path::new("")).is_err());
        assert!(format_run_command(Path::new("C:\\bad\"quote\\VoltDock.exe")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn only_repair_a_missing_installation_not_a_second_copy() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("正式版 Folder").join("VoltDock.exe");
        let copy = dir.path().join("VoltDock.exe");
        std::fs::create_dir(original.parent().unwrap()).unwrap();
        std::fs::write(&original, b"test").unwrap();
        std::fs::write(&copy, b"test").unwrap();
        let cmd = format_run_command(&original).unwrap();
        assert_eq!(moved_run_command(&cmd, &original), None);
        assert_eq!(moved_run_command(&cmd, &copy), None);
        std::fs::remove_file(&original).unwrap();
        assert_eq!(
            moved_run_command(&cmd, &copy),
            Some(format_run_command(&copy).unwrap())
        );
        for other in [
            format!("{cmd} --minimized"),
            cmd.replace("VoltDock.exe", "SomethingElse.exe"),
            cmd.trim_matches('"').to_string(),
            r#""relative\VoltDock.exe""#.to_string(),
            r#""\\server\share\VoltDock.exe""#.to_string(),
        ] {
            assert_eq!(moved_run_command(&other, &copy), None, "{other}");
        }
        let renamed = dir.path().join("Other.exe");
        std::fs::write(&renamed, b"test").unwrap();
        assert_eq!(moved_run_command(&cmd, &renamed), None);
    }

    #[test]
    fn startup_approved_flag_decoding_matches_windows_shell_rules() {
        assert!(is_startup_approved_enabled(None));
        assert!(is_startup_approved_enabled(Some(&[])));
        assert!(is_startup_approved_enabled(Some(&[
            0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ])));
        assert!(is_startup_approved_enabled(Some(&[0x00, 0, 0, 0])));
        assert!(!is_startup_approved_enabled(Some(&[
            0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ])));
        assert!(!is_startup_approved_enabled(Some(&[0x01, 0, 0, 0])));
    }

    #[cfg(windows)]
    #[test]
    fn malformed_approval_never_creates_or_replaces_the_run_command() {
        let pid = std::process::id();
        let run = format!(r"Software\VoltDock_BadRun_{pid}");
        let approved = format!(r"Software\VoltDock_BadApproved_{pid}");
        let key = "VoltDockUnitTest";
        let exe = Path::new(r"C:\Preview\VoltDock.exe");
        win_reg::write_sz(&approved, key, "not a binary flag").unwrap();
        assert!(set_enabled_in(&run, &approved, key, exe, true).is_err());
        assert_eq!(win_reg::query_sz(&run, key).unwrap(), None);
        win_reg::write_sz(&run, key, "old command").unwrap();
        assert!(set_enabled_in(&run, &approved, key, exe, true).is_err());
        assert_eq!(
            win_reg::query_sz(&run, key).unwrap().as_deref(),
            Some("old command")
        );
        win_reg::delete_key(&run);
        win_reg::delete_key(&approved);
    }

    #[cfg(windows)]
    #[test]
    fn win32_registry_round_trip_and_task_manager_override_recovery() {
        let pid = std::process::id();
        let run_key = format!(r"Software\VoltDock_TestRun_{pid}");
        let app_key = format!(r"Software\VoltDock_TestApproved_{pid}");
        let val = "VoltDockUnitTest";
        let fake_exe = Path::new(r"C:\Program Files\VoltDock Test\VoltDock.exe");

        // Clean initial state
        assert!(!is_enabled_in(&run_key, &app_key, val));

        // Enable -> readback verified -> enabled
        set_enabled_in(&run_key, &app_key, val, fake_exe, true).unwrap();
        assert!(is_enabled_in(&run_key, &app_key, val));
        assert_eq!(
            win_reg::query_sz(&run_key, val).unwrap().as_deref(),
            Some("\"C:\\Program Files\\VoltDock Test\\VoltDock.exe\"")
        );

        // Simulate user disabling VoltDock in Windows Task Manager (StartupApproved = 0x03...)
        win_reg::write_binary(&app_key, val, &[0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert!(
            !is_enabled_in(&run_key, &app_key, val),
            "Task Manager disabled override must report false"
        );

        // Re-enabling inside VoltDock clears the disabled override and restores enabled state
        set_enabled_in(&run_key, &app_key, val, fake_exe, true).unwrap();
        assert!(is_enabled_in(&run_key, &app_key, val));

        // Disable removes both Run value and Approved value cleanly (idempotent on 2nd call)
        set_enabled_in(&run_key, &app_key, val, fake_exe, false).unwrap();
        assert!(!is_enabled_in(&run_key, &app_key, val));
        set_enabled_in(&run_key, &app_key, val, fake_exe, false).unwrap();

        // Clean up temporary test registry keys
        win_reg::delete_key(&run_key);
        win_reg::delete_key(&app_key);
    }
}
