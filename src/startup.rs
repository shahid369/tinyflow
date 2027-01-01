use anyhow::{Context, Result};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::PCWSTR;

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "TinyFlow";

/// Returns true if TinyFlow is registered to auto-start on Windows login (HKCU Run key).
pub fn is_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(RUN_SUBKEY).as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data_len = 0u32;
        let exists = RegQueryValueExW(
            hkey,
            PCWSTR(to_wide(VALUE_NAME).as_ptr()),
            None,
            None,
            None,
            Some(&mut data_len),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        exists && data_len > 0
    }
}

/// Registers or removes TinyFlow from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn set_enabled(enabled: bool) -> Result<()> {
    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(RUN_SUBKEY).as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .ok()
        .context("failed to open HKCU Run registry key")?;

        let result = if enabled {
            let exe = std::env::current_exe().context("failed to locate current exe path")?;
            let cmd = format!("\"{}\"", exe.display());
            let wide = to_wide(&cmd);
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(
                hkey,
                PCWSTR(to_wide(VALUE_NAME).as_ptr()),
                0,
                REG_SZ,
                Some(bytes),
            )
            .ok()
            .context("failed to write TinyFlow Run registry value")
        } else {
            // Deleting a missing value is harmless.
            let _ = RegDeleteValueW(hkey, PCWSTR(to_wide(VALUE_NAME).as_ptr()));
            Ok(())
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}
