use crate::hotkey::win_hook::tinyflow_extra_info;
use anyhow::{Result, bail};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::thread;
use std::time::Duration;
use tracing::{debug, warn};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    VK_CONTROL,
};

const CF_UNICODETEXT_FMT: u32 = 13;
const VK_V: u16 = 0x56;
/// Cap snapshotted clipboard text to 1 MiB to avoid copying huge blobs into heap during paste.
const MAX_CLIPBOARD_SNAPSHOT_BYTES: usize = 1024 * 1024;

/// Injects text into the active window using clipboard-safe Ctrl+V,
/// restoring previous UTF-16 clipboard text if unchanged by the user.
pub fn inject_text(text: &str, restore_delay_ms: u64) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }

    let previous = read_clipboard_unicode();
    write_clipboard_unicode(text)?;
    let seq_after_write = unsafe { GetClipboardSequenceNumber() };

    send_ctrl_v()?;

    if restore_delay_ms > 0 {
        let prev_clone = previous;
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(restore_delay_ms));
            let current_seq = unsafe { GetClipboardSequenceNumber() };
            if current_seq != seq_after_write {
                debug!("clipboard changed externally after paste; skipping restore");
                return;
            }
            if let Some(prev_text) = prev_clone {
                if let Err(e) = write_clipboard_unicode(&prev_text) {
                    warn!("failed to restore previous clipboard text: {e}");
                }
            }
        });
    }

    Ok(())
}

pub fn copy_to_clipboard(text: &str) -> Result<()> {
    write_clipboard_unicode(text)
}

fn open_clipboard_with_retry() -> Result<()> {
    for _ in 0..8 {
        if unsafe { OpenClipboard(HWND::default()) }.is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(12));
    }
    bail!("OpenClipboard failed after retries (clipboard locked by another app)")
}

fn read_clipboard_unicode() -> Option<String> {
    if open_clipboard_with_retry().is_err() {
        return None;
    }
    let result = unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT_FMT).ok()?;
        let hglobal = HGLOBAL(handle.0);
        let size = GlobalSize(hglobal);
        if size < 2 || size > MAX_CLIPBOARD_SNAPSHOT_BYTES {
            None
        } else {
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                None
            } else {
                let max_u16 = size / 2;
                let slice = std::slice::from_raw_parts(ptr, max_u16);
                let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                let text = String::from_utf16_lossy(&slice[..len]);
                let _ = GlobalUnlock(hglobal);
                Some(text)
            }
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    result
}

fn write_clipboard_unicode(text: &str) -> Result<()> {
    let mut wide: Vec<u16> = OsStr::new(text).encode_wide().collect();
    wide.push(0);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    open_clipboard_with_retry()?;
    let res = unsafe {
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        match hmem {
            Ok(mem) => {
                let dst = GlobalLock(mem) as *mut u16;
                if dst.is_null() {
                    let _ = GlobalFree(mem);
                    Err(anyhow_msg("GlobalLock returned null"))
                } else {
                    ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                    let _ = GlobalUnlock(mem);
                    // On success, the clipboard owns `mem`; on failure, we must free it.
                    match SetClipboardData(CF_UNICODETEXT_FMT, HANDLE(mem.0)) {
                        Ok(_) => Ok(()),
                        Err(e) => {
                            let _ = GlobalFree(mem);
                            Err(anyhow_msg(&format!("SetClipboardData failed: {e}")))
                        }
                    }
                }
            }
            Err(e) => Err(anyhow_msg(&format!("GlobalAlloc failed: {e}"))),
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    res
}

fn anyhow_msg(msg: &str) -> anyhow::Error {
    anyhow::anyhow!("{msg}")
}

fn send_ctrl_v() -> Result<()> {
    let key = |vk: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: tinyflow_extra_info(),
            },
        },
    };
    let inputs = [
        key(VK_CONTROL.0, false),
        key(VK_V, false),
        key(VK_V, true),
        key(VK_CONTROL.0, true),
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        bail!("SendInput sent {sent}/{} events (foreground window may be elevated/UIPI)", inputs.len());
    }
    Ok(())
}
