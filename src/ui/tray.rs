use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;
use std::sync::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, GetCursorPos, HICON, ICONINFO, MF_CHECKED,
    MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TrackPopupMenu, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::core::PCWSTR;

const WM_TRAY_CALLBACK: u32 = 0x8000 + 101;
const WM_LBUTTONUP_CODE: u32 = 0x0202;
const WM_LBUTTONDBLCLK_CODE: u32 = 0x0203;
const WM_RBUTTONUP_CODE: u32 = 0x0205;
const WM_CONTEXTMENU_CODE: u32 = 0x007B;
const TRAY_ICON_ID: u32 = 1;

const ID_OPEN_MANAGER: usize = 1000;
const ID_PAUSE: usize = 1001;
const ID_COPY_LAST: usize = 1002;
const ID_OPEN_CONFIG: usize = 1003;
const ID_OPEN_HISTORY: usize = 1004;
const ID_REHOOK: usize = 1005;
const ID_EXIT: usize = 1006;
const ID_LANG_BASE: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Ready,
    Listening,
    Paused,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    OpenManager,
    TogglePause,
    SelectLanguage(String),
    CopyLast,
    OpenConfig,
    OpenHistory,
    Rehook,
    Exit,
}

struct TraySharedState {
    status: TrayStatus,
    languages: Vec<String>,
    current_lang: String,
    action_tx: Sender<TrayAction>,
    hicon: isize,
    taskbar_created_msg: u32,
}

static TRAY_STATE: OnceLock<Mutex<TraySharedState>> = OnceLock::new();

pub struct AppTray {
    hwnd: HWND,
    action_rx: Receiver<TrayAction>,
}

impl AppTray {
    pub fn new(languages: &[String], current_lang: &str) -> Result<Self> {
        let (action_tx, action_rx) = bounded::<TrayAction>(16);
        let hicon = create_hicon(TrayStatus::Ready)?;
        let taskbar_created_msg =
            unsafe { RegisterWindowMessageW(PCWSTR(to_wide("TaskbarCreated").as_ptr())) };

        let _ = TRAY_STATE.set(Mutex::new(TraySharedState {
            status: TrayStatus::Ready,
            languages: languages.to_vec(),
            current_lang: current_lang.to_string(),
            action_tx,
            hicon: hicon.0 as isize,
            taskbar_created_msg,
        }));

        let hwnd = create_message_window()?;
        if let Err(e) = add_tray_icon(hwnd, hicon, "TinyFlow — Ready (Hold D+F)") {
            tracing::warn!(
                "system tray unavailable right now ({e}); running without icon until TaskbarCreated fires"
            );
        }

        Ok(Self { hwnd, action_rx })
    }

    pub fn set_status(&self, status: TrayStatus) {
        let tip = match status {
            TrayStatus::Ready => "TinyFlow — Ready (Hold D+F)",
            TrayStatus::Listening => "TinyFlow — Listening…",
            TrayStatus::Paused => "TinyFlow — Paused",
            TrayStatus::Error => "TinyFlow — Error",
        };
        if let Ok(new_icon) = create_hicon(status) {
            if let Some(m) = TRAY_STATE.get()
                && let Ok(mut st) = m.lock()
            {
                let old_icon = HICON(st.hicon as *mut core::ffi::c_void);
                st.status = status;
                st.hicon = new_icon.0 as isize;
                modify_tray_icon(self.hwnd, new_icon, tip);
                unsafe {
                    let _ = DestroyIcon(old_icon);
                }
            }
        }
    }

    pub fn set_language(&self, lang: &str) {
        if let Some(m) = TRAY_STATE.get()
            && let Ok(mut st) = m.lock()
        {
            st.current_lang = lang.to_string();
        }
    }

    pub fn poll_action(&self) -> Option<TrayAction> {
        self.action_rx.try_recv().ok()
    }
}

impl Drop for AppTray {
    fn drop(&mut self) {
        remove_tray_icon(self.hwnd);
        if let Some(m) = TRAY_STATE.get()
            && let Ok(st) = m.lock()
        {
            unsafe {
                let _ = DestroyIcon(HICON(st.hicon as *mut core::ffi::c_void));
            }
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn fill_tip(buf: &mut [u16; 128], tip: &str) {
    buf.fill(0);
    let wide: Vec<u16> = OsStr::new(tip).encode_wide().collect();
    let n = wide.len().min(127);
    buf[..n].copy_from_slice(&wide[..n]);
}

fn add_tray_icon(hwnd: HWND, hicon: HICON, tip: &str) -> Result<()> {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: hicon,
        ..Default::default()
    };
    fill_tip(&mut nid.szTip, tip);
    let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
    if !ok.as_bool() {
        return Err(anyhow!(
            "Shell_NotifyIconW(NIM_ADD) failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn modify_tray_icon(hwnd: HWND, hicon: HICON, tip: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_TIP,
        hIcon: hicon,
        ..Default::default()
    };
    fill_tip(&mut nid.szTip, tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TRAY_CALLBACK {
        let event = (lparam.0 & 0xFFFF) as u32;
        if event == WM_RBUTTONUP_CODE || event == WM_CONTEXTMENU_CODE {
            show_context_menu(hwnd);
            return LRESULT(0);
        } else if (event == WM_LBUTTONUP_CODE || event == WM_LBUTTONDBLCLK_CODE)
            && let Some(m) = TRAY_STATE.get()
            && let Ok(st) = m.lock()
        {
            let _ = st.action_tx.try_send(TrayAction::OpenManager);
            return LRESULT(0);
        }
    } else if let Some(m) = TRAY_STATE.get()
        && let Ok(st) = m.lock()
        && msg == st.taskbar_created_msg
    {
        let hicon = HICON(st.hicon as *mut core::ffi::c_void);
        drop(st);
        let _ = add_tray_icon(hwnd, hicon, "TinyFlow — Ready (Hold D+F)");
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn show_context_menu(hwnd: HWND) {
    let Some(m) = TRAY_STATE.get() else { return };
    let (status, languages, current_lang, tx) = {
        let Ok(st) = m.lock() else { return };
        (
            st.status,
            st.languages.clone(),
            st.current_lang.clone(),
            st.action_tx.clone(),
        )
    };

    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let status_label = match status {
            TrayStatus::Ready => "Status: Ready (D+F)",
            TrayStatus::Listening => "Status: Listening…",
            TrayStatus::Paused => "Status: Paused",
            TrayStatus::Error => "Status: Error",
        };
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(to_wide(status_label).as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            ID_OPEN_MANAGER,
            PCWSTR(to_wide("Open TinyFlow Manager…").as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let pause_label = if status == TrayStatus::Paused {
            "Resume Hotkey"
        } else {
            "Pause Hotkey"
        };
        let _ = AppendMenuW(menu, MF_STRING, ID_PAUSE, PCWSTR(to_wide(pause_label).as_ptr()));

        if !languages.is_empty()
            && let Ok(lang_menu) = CreatePopupMenu()
        {
            for (i, lang) in languages.iter().enumerate() {
                let flags = if lang.eq_ignore_ascii_case(&current_lang) {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                let _ = AppendMenuW(
                    lang_menu,
                    flags,
                    ID_LANG_BASE + i,
                    PCWSTR(to_wide(lang).as_ptr()),
                );
            }
            let _ = AppendMenuW(
                menu,
                MF_POPUP,
                lang_menu.0 as usize,
                PCWSTR(to_wide("Active Language").as_ptr()),
            );
        }

        let _ = AppendMenuW(menu, MF_STRING, ID_COPY_LAST, PCWSTR(to_wide("Copy Last Transcript").as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN_CONFIG, PCWSTR(to_wide("Open Config File").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN_HISTORY, PCWSTR(to_wide("Open Data Folder").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, ID_REHOOK, PCWSTR(to_wide("Re-hook Keyboard").as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, PCWSTR(to_wide("Exit TinyFlow").as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, 0, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        let id = cmd.0 as usize;
        if id == ID_OPEN_MANAGER {
            let _ = tx.try_send(TrayAction::OpenManager);
        } else if id == ID_PAUSE {
            let _ = tx.try_send(TrayAction::TogglePause);
        } else if id == ID_COPY_LAST {
            let _ = tx.try_send(TrayAction::CopyLast);
        } else if id == ID_OPEN_CONFIG {
            let _ = tx.try_send(TrayAction::OpenConfig);
        } else if id == ID_OPEN_HISTORY {
            let _ = tx.try_send(TrayAction::OpenHistory);
        } else if id == ID_REHOOK {
            let _ = tx.try_send(TrayAction::Rehook);
        } else if id == ID_EXIT {
            let _ = tx.try_send(TrayAction::Exit);
        } else if id >= ID_LANG_BASE {
            let idx = id - ID_LANG_BASE;
            if let Some(lang) = languages.get(idx) {
                let _ = tx.try_send(TrayAction::SelectLanguage(lang.clone()));
            }
        }
    }
}

fn create_message_window() -> Result<HWND> {
    let class_name = to_wide("TinyFlowTrayWindow");
    let hinstance = unsafe { GetModuleHandleW(None) }?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(to_wide("TinyFlowTray").as_ptr()),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )
    }
    .map_err(|e| anyhow!("CreateWindowExW failed for tray window: {e}"))?;
    Ok(hwnd)
}

/// Generates a crisp 32x32 BGRA HICON badge directly via Win32 (zero external `.ico` file).
fn create_hicon(status: TrayStatus) -> Result<HICON> {
    let size = 32usize;
    let mut bgra = vec![0u32; size * size];
    let (ar, ag, ab) = match status {
        TrayStatus::Ready => (56u32, 189u32, 248u32),     // cyan
        TrayStatus::Listening => (52u32, 211u32, 153u32), // emerald
        TrayStatus::Paused => (148u32, 163u32, 184u32),   // slate
        TrayStatus::Error => (248u32, 113u32, 113u32),    // red
    };

    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5) - 16.0;
            let dy = (y as f32 + 0.5) - 16.0;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 14.5 {
                let a = ((14.5 - dist).clamp(0.0, 1.0) * 255.0) as u32;
                let bar = (x == 11 || x == 12) && (12..20).contains(&y)
                    || (x == 15 || x == 16) && (8..24).contains(&y)
                    || (x == 19 || x == 20) && (12..20).contains(&y);
                let ring = (12.0..=14.0).contains(&dist);
                if bar || ring {
                    bgra[y * size + x] = (0xFF << 24) | (ar << 16) | (ag << 8) | ab;
                } else {
                    bgra[y * size + x] = (a << 24) | (17 << 16) | (24 << 8) | 39;
                }
            }
        }
    }

    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm_color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| anyhow!("CreateDIBSection failed: {e}"))?;
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u32, bgra.len());
        }
        let mask = vec![0u8; size * size / 8];
        let hbm_mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask.as_ptr() as *const _));

        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&info).map_err(|e| anyhow!("CreateIconIndirect failed: {e}"))?;
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        Ok(hicon)
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}
