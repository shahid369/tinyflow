use crate::asr::models::{self, ResolvedPack};
use crate::audio::capture;
use crate::config::{AppPaths, Config, OverlayPosition, StopOn};
use crate::history::HistoryStore;
use crate::inject::clipboard;
use crate::mem;
use crate::startup;
use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, OnceLock};
use std::thread;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, Ellipse, EndPaint,
    FillRect, HBRUSH, HFONT, HPEN, PAINTSTRUCT, PS_SOLID, RoundRect, SelectObject, SetBkColor,
    SetBkMode, SetTextColor, TRANSPARENT, DrawTextW, DT_CENTER, DT_LEFT, DT_SINGLELINE,
    DT_VCENTER, InvalidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_OWNERDRAW, CB_ADDSTRING, CB_GETCURSEL,
    CB_SETCURSEL, CBS_DROPDOWNLIST, CreateWindowExW, DefWindowProcW, DestroyWindow,
    ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, GetDlgItem,
    GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, LB_ADDSTRING, LB_GETCURSEL,
    LB_RESETCONTENT, LBS_NOTIFY, RegisterClassW,
    SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW, SendMessageW, SetForegroundWindow,
    SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DRAWITEM,
    WM_ERASEBKGND, WM_PAINT, WM_SETFONT, WS_BORDER, WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::PCWSTR;

// === Design System Tokens (TinyFlow Dark — Swiss Minimal + High-Contrast AA+) ===
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

const COL_BG: COLORREF = rgb(11, 15, 23);         // #0B0F17 app canvas
const COL_SIDEBAR: COLORREF = rgb(15, 23, 42);    // #0F172A sidebar
const COL_CARD: COLORREF = rgb(21, 28, 44);       // #151C2C elevated card
const COL_CARD_BORDER: COLORREF = rgb(36, 48, 69);// #243045 hairline border
const COL_INPUT: COLORREF = rgb(13, 19, 31);      // #0D131F recessed input
const COL_ACCENT: COLORREF = rgb(56, 189, 248);   // #38BDF8 sky cyan
const COL_ACCENT_BTN: COLORREF = rgb(2, 132, 199);// #0284C7 AA button fill
const COL_ACCENT_BTN_ACTIVE: COLORREF = rgb(3, 105, 161);
const COL_BTN_SEC: COLORREF = rgb(30, 41, 59);    // #1E293B secondary button
const COL_BTN_SEC_BORDER: COLORREF = rgb(51, 65, 85);
const COL_BTN_DANGER: COLORREF = rgb(127, 29, 29);// #7F1D1D danger button
const COL_TEXT: COLORREF = rgb(241, 245, 249);    // #F1F5F9 primary text (>14:1)
const COL_MUTED: COLORREF = rgb(148, 163, 184);   // #94A3B8 secondary text (>5.8:1)
const COL_SUCCESS: COLORREF = rgb(52, 211, 153);  // #34D399 emerald ready dot
const COL_WARN: COLORREF = rgb(251, 191, 36);     // #FBBF24 amber paused dot

const WIN_W: i32 = 760;
const WIN_H: i32 = 576;
const SIDEBAR_W: i32 = 196;
const CONTENT_X: i32 = SIDEBAR_W + 22;
const CONTENT_W: i32 = WIN_W - SIDEBAR_W - 60;
const BST_CHECKED_VAL: usize = 1;

// Sidebar Navigation & Global Buttons
const ID_NAV_BASE: usize = 110; // 110..=113
const ID_BTN_SAVE: usize = 101;
const ID_BTN_CLOSE: usize = 102;
const ID_BTN_PAUSE: usize = 104;
const ID_LBL_STATUS: usize = 103;

// Tab 0: General & Hotkey
const ID_KEY_A: usize = 201;
const ID_KEY_B: usize = 202;
const ID_CHORD_MS: usize = 203;
const ID_COOLDOWN_MS: usize = 204;
const ID_STOP_ON: usize = 205;
const ID_CANCEL_KEY: usize = 206;
const ID_MIC_DEV: usize = 207;
const ID_CHK_CHIMES: usize = 208;
const ID_CHK_OVERLAY: usize = 209;
const ID_OVERLAY_POS: usize = 210;
const ID_CHK_PARTIAL: usize = 211;
const ID_CHK_STARTUP: usize = 213;

// Tab 1: Models & RAM
const ID_BTN_UNLOAD: usize = 302;
const ID_IDLE_UNLOAD: usize = 303;
const ID_THREADS: usize = 304;
const ID_DEFAULT_LANG: usize = 305;
const ID_CHK_AUTOLID: usize = 306;
const ID_LIST_PACKS: usize = 307;
const ID_BTN_PULL_PACK: usize = 308;
const ID_BTN_REMOVE_PACK: usize = 309;
const ID_BTN_REFRESH_PACKS: usize = 310;
const ID_LBL_RAM_CARD: usize = 311;

// Tab 2: Post-Process
const ID_CHK_FILLERS: usize = 401;
const ID_EDIT_FILLERS: usize = 402;
const ID_CHK_TRAILING: usize = 403;
const ID_EDIT_RESTORE_MS: usize = 404;
const ID_EDIT_REPLACEMENTS: usize = 405;

// Tab 3: Privacy & History
const ID_CHK_HIST_EN: usize = 501;
const ID_EDIT_HIST_MAX: usize = 502;
const ID_LIST_HIST: usize = 503;
const ID_BTN_HIST_COPY: usize = 504;
const ID_BTN_HIST_REFRESH: usize = 505;
const ID_BTN_HIST_CLEAR: usize = 506;
const ID_BTN_OPEN_FOLDER: usize = 507;

#[derive(Debug, Clone)]
pub enum ManagerEvent {
    ApplyConfig(Box<Config>),
    TogglePause,
    UnloadModelsNow,
    OpenDataFolder,
    PackTaskDone(Result<String, String>),
    Closed,
}

#[derive(Debug, Clone)]
struct TabControl {
    tab: usize,
    hwnd: HWND,
}

#[derive(Debug)]
enum ManagerCommand {
    Button(usize),
    Close,
}

struct PaintSnapshot {
    current_tab: usize,
    paused: bool,
    models_loaded: bool,
    ram_mb: f64,
}

struct ManagerState {
    paths: AppPaths,
    packs: Vec<ResolvedPack>,
    mic_devices: Vec<String>,
    history_entries: Vec<String>,
    status_hwnd: HWND,
    ram_card_hwnd: HWND,
    pause_btn: HWND,
    pull_btn: HWND,
    packs_list: HWND,
    hist_list: HWND,
    nav_btns: [HWND; 4],
    controls: Vec<TabControl>,
    current_tab: usize,
    paused: bool,
    models_loaded: bool,
    busy_downloading: bool,
    base_cfg: Config,
}

struct SharedUi {
    cmd_tx: Option<Sender<ManagerCommand>>,
    paint: PaintSnapshot,
    br_bg: isize,
    br_card: isize,
    br_input: isize,
    br_sidebar: isize,
    font_title: isize,
    font_body: isize,
    font_mono: isize,
    font_btn: isize,
}

static SHARED_UI: OnceLock<Mutex<SharedUi>> = OnceLock::new();

pub struct ManagerWindow {
    hwnd: HWND,
    cmd_rx: Receiver<ManagerCommand>,
    dl_tx: Sender<Result<String, String>>,
    dl_rx: Receiver<Result<String, String>>,
    state: ManagerState,
}

impl ManagerWindow {
    pub fn open(
        paths: AppPaths,
        cfg: &Config,
        paused: bool,
        models_loaded: bool,
    ) -> Result<Self> {
        let (cmd_tx, cmd_rx) = bounded::<ManagerCommand>(32);
        let (dl_tx, dl_rx) = bounded::<Result<String, String>>(4);

        let br_bg = unsafe { CreateSolidBrush(COL_BG) };
        let br_card = unsafe { CreateSolidBrush(COL_CARD) };
        let br_input = unsafe { CreateSolidBrush(COL_INPUT) };
        let br_sidebar = unsafe { CreateSolidBrush(COL_SIDEBAR) };
        let font_title = make_font("Segoe UI", -19, 600);
        let font_body = make_font("Segoe UI", -13, 400);
        let font_btn = make_font("Segoe UI", -13, 600);
        let font_mono = make_font("Consolas", -13, 600);

        let ui_slot = SHARED_UI.get_or_init(|| {
            Mutex::new(SharedUi {
                cmd_tx: None,
                paint: PaintSnapshot {
                    current_tab: 0,
                    paused,
                    models_loaded,
                    ram_mb: mem::working_set_mb(),
                },
                br_bg: br_bg.0 as isize,
                br_card: br_card.0 as isize,
                br_input: br_input.0 as isize,
                br_sidebar: br_sidebar.0 as isize,
                font_title: font_title.0 as isize,
                font_body: font_body.0 as isize,
                font_mono: font_mono.0 as isize,
                font_btn: font_btn.0 as isize,
            })
        });
        if let Ok(mut g) = ui_slot.lock() {
            g.cmd_tx = Some(cmd_tx);
            g.paint = PaintSnapshot {
                current_tab: 0,
                paused,
                models_loaded,
                ram_mb: mem::working_set_mb(),
            };
            g.br_bg = br_bg.0 as isize;
            g.br_card = br_card.0 as isize;
            g.br_input = br_input.0 as isize;
            g.br_sidebar = br_sidebar.0 as isize;
            g.font_title = font_title.0 as isize;
            g.font_body = font_body.0 as isize;
            g.font_mono = font_mono.0 as isize;
            g.font_btn = font_btn.0 as isize;
        }

        let hinstance = unsafe { GetModuleHandleW(None) }?;
        let hi: HINSTANCE = hinstance.into();
        let class_name = to_wide("TinyFlowProManager");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(manager_wnd_proc),
            hInstance: hi,
            hbrBackground: br_bg,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }

        let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let px = ((sw - WIN_W) / 2).max(20);
        let py = ((sh - WIN_H) / 2).max(20);

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(to_wide("TinyFlow").as_ptr()),
                WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
                px,
                py,
                WIN_W,
                WIN_H,
                None,
                None,
                hinstance,
                None,
            )
        }
        .map_err(|e| anyhow!("CreateWindowExW failed for manager window: {e}"))?;

        // Enable native Windows 11 dark titlebar & rounded corners.
        unsafe {
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const _ as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const _,
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
        }

        // === Sidebar owner-drawn navigation buttons ===
        let nav_labels = ["General & Hotkey", "Models & RAM", "Post-Process", "History & Privacy"];
        let mut nav_btns = [HWND::default(); 4];
        for (i, label) in nav_labels.iter().enumerate() {
            nav_btns[i] = create_ctrl(
                hwnd,
                hi,
                "BUTTON",
                label,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                12,
                96 + (i as i32) * 44,
                SIDEBAR_W - 24,
                38,
                ID_NAV_BASE + i,
                font_btn,
            )?;
        }

        let pause_btn = create_ctrl(
            hwnd,
            hi,
            "BUTTON",
            if paused { "Resume" } else { "Pause Hotkey" },
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            16,
            WIN_H - 90,
            SIDEBAR_W - 32,
            34,
            ID_BTN_PAUSE,
            font_btn,
        )?;

        let mut controls: Vec<TabControl> = Vec::new();
        let add_lbl = |controls: &mut Vec<TabControl>, tab, text, x, y, w, font| -> Result<HWND> {
            let h = create_ctrl(hwnd, hi, "STATIC", text, WS_CHILD, x, y, w, 20, 0, font)?;
            controls.push(TabControl { tab, hwnd: h });
            Ok(h)
        };
        let add_edit = |controls: &mut Vec<TabControl>, tab, id, text, x, y, w, h, extra: WINDOW_STYLE, font| -> Result<HWND> {
            let ctrl = create_ctrl(
                hwnd,
                hi,
                "EDIT",
                text,
                WS_CHILD | WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32) | extra,
                x,
                y,
                w,
                h,
                id,
                font,
            )?;
            controls.push(TabControl { tab, hwnd: ctrl });
            Ok(ctrl)
        };
        let add_combo = |controls: &mut Vec<TabControl>, tab, id, x, y, w, h| -> Result<HWND> {
            let ctrl = create_ctrl(
                hwnd,
                hi,
                "COMBOBOX",
                "",
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_VSCROLL,
                x,
                y,
                w,
                h,
                id,
                font_body,
            )?;
            controls.push(TabControl { tab, hwnd: ctrl });
            Ok(ctrl)
        };
        let add_chk = |controls: &mut Vec<TabControl>, tab, id, text, checked, x, y, w| -> Result<HWND> {
            let ctrl = create_ctrl(
                hwnd,
                hi,
                "BUTTON",
                text,
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                x,
                y,
                w,
                22,
                id,
                font_body,
            )?;
            unsafe {
                SendMessageW(ctrl, BM_SETCHECK, WPARAM(usize::from(checked)), LPARAM(0));
            }
            controls.push(TabControl { tab, hwnd: ctrl });
            Ok(ctrl)
        };
        let add_btn = |controls: &mut Vec<TabControl>, tab, id, text, x, y, w, h| -> Result<HWND> {
            let ctrl = create_ctrl(
                hwnd,
                hi,
                "BUTTON",
                text,
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                x,
                y,
                w,
                h,
                id,
                font_btn,
            )?;
            controls.push(TabControl { tab, hwnd: ctrl });
            Ok(ctrl)
        };

        let cx = CONTENT_X + 18;
        let rx = CONTENT_X + 195;

        // === TAB 0: General & Hotkey ===
        // Card 1: Hotkey Chord (y: 86..244)
        add_lbl(&mut controls, 0, "HOTKEY CHORD", cx, 98, 220, font_btn)?;
        add_lbl(&mut controls, 0, "Hold Keys Together", cx, 128, 160, font_body)?;
        add_edit(&mut controls, 0, ID_KEY_A, &cfg.hotkey.keys[0], rx, 125, 60, 26, WINDOW_STYLE(0), font_mono)?;
        add_lbl(&mut controls, 0, "+", rx + 68, 128, 16, font_btn)?;
        add_edit(&mut controls, 0, ID_KEY_B, &cfg.hotkey.keys[1], rx + 86, 125, 60, 26, WINDOW_STYLE(0), font_mono)?;
        add_lbl(&mut controls, 0, "Cancel:", rx + 162, 128, 52, font_body)?;
        add_edit(&mut controls, 0, ID_CANCEL_KEY, &cfg.hotkey.cancel_key, rx + 216, 125, 84, 26, WINDOW_STYLE(0), font_mono)?;

        add_lbl(&mut controls, 0, "Chord Window (ms)", cx, 164, 160, font_body)?;
        let chord_s = cfg.hotkey.chord_window_ms.to_string();
        add_edit(&mut controls, 0, ID_CHORD_MS, &chord_s, rx, 161, 80, 26, WINDOW_STYLE(0), font_mono)?;
        add_lbl(&mut controls, 0, "Typing Cooldown", rx + 96, 164, 112, font_body)?;
        let cd_s = cfg.hotkey.typing_cooldown_ms.to_string();
        add_edit(&mut controls, 0, ID_COOLDOWN_MS, &cd_s, rx + 216, 161, 84, 26, WINDOW_STYLE(0), font_mono)?;

        add_lbl(&mut controls, 0, "Stop Dictation On", cx, 200, 160, font_body)?;
        let stop_cb = add_combo(&mut controls, 0, ID_STOP_ON, rx, 197, 300, 120)?;
        combo_add(stop_cb, "any_key_up  (snappiest release)");
        combo_add(stop_cb, "both_keys_up");
        combo_sel(stop_cb, if cfg.hotkey.stop_on == StopOn::AnyKeyUp { 0 } else { 1 });

        // Card 2: Audio & Overlay (y: 260..404)
        add_lbl(&mut controls, 0, "AUDIO & OVERLAY", cx, 272, 220, font_btn)?;
        add_lbl(&mut controls, 0, "Microphone Input", cx, 302, 160, font_body)?;
        let mic_devices = capture::list_input_devices();
        let mic_cb = add_combo(&mut controls, 0, ID_MIC_DEV, rx, 299, 300, 180)?;
        let mut sel_mic = 0usize;
        for (i, d) in mic_devices.iter().enumerate() {
            combo_add(mic_cb, d);
            if d.eq_ignore_ascii_case(&cfg.audio.device) {
                sel_mic = i;
            }
        }
        combo_sel(mic_cb, sel_mic);

        add_lbl(&mut controls, 0, "Pill Position", cx, 338, 160, font_body)?;
        let pos_cb = add_combo(&mut controls, 0, ID_OVERLAY_POS, rx, 335, 180, 100)?;
        combo_add(pos_cb, "bottom_center");
        combo_add(pos_cb, "top_center");
        combo_sel(pos_cb, if cfg.overlay.position == OverlayPosition::BottomCenter { 0 } else { 1 });

        add_chk(&mut controls, 0, ID_CHK_CHIMES, "Audio chimes", cfg.audio.chimes_enabled, cx, 372, 130)?;
        add_chk(&mut controls, 0, ID_CHK_OVERLAY, "Floating pill", cfg.overlay.enabled, cx + 140, 372, 130)?;
        add_chk(&mut controls, 0, ID_CHK_PARTIAL, "Live partial text", cfg.overlay.show_partial_text, cx + 280, 372, 175)?;

        // Card 3: System Startup (y: 420..476)
        let startup_on = startup::is_enabled();
        add_chk(
            &mut controls,
            0,
            ID_CHK_STARTUP,
            "Launch TinyFlow automatically when Windows starts",
            startup_on,
            cx,
            437,
            420,
        )?;

        // === TAB 1: Models & RAM ===
        // Card 1: Memory Optimizer (y: 86..202)
        add_lbl(&mut controls, 1, "MEMORY & PERFORMANCE", cx, 98, 250, font_btn)?;
        let ram_card_hwnd = create_ctrl(
            hwnd,
            hi,
            "STATIC",
            &format_ram_label(models_loaded),
            WS_CHILD,
            cx,
            126,
            325,
            22,
            ID_LBL_RAM_CARD,
            font_mono,
        )?;
        controls.push(TabControl { tab: 1, hwnd: ram_card_hwnd });
        add_btn(&mut controls, 1, ID_BTN_UNLOAD, "Unload Now", rx + 184, 121, 116, 30)?;

        add_lbl(&mut controls, 1, "Idle Unload", cx, 163, 95, font_body)?;
        let idle_cb = add_combo(&mut controls, 1, ID_IDLE_UNLOAD, cx + 92, 160, 170, 160)?;
        let idle_opts = [0u64, 15, 30, 60, 120, 300];
        let mut idle_sel = 2usize;
        for (i, &secs) in idle_opts.iter().enumerate() {
            let lbl = if secs == 0 {
                "0 s (Always Warm)".to_string()
            } else {
                format!("{secs} s (Low RAM)")
            };
            combo_add(idle_cb, &lbl);
            if cfg.models.idle_unload_seconds == secs {
                idle_sel = i;
            }
        }
        combo_sel(idle_cb, idle_sel);

        add_lbl(&mut controls, 1, "CPU Threads:", cx + 286, 163, 92, font_body)?;
        let thr_cb = add_combo(&mut controls, 1, ID_THREADS, cx + 382, 160, 82, 160)?;
        let thr_opts = [1usize, 2, 4, 6, 8];
        let mut thr_sel = 1usize;
        for (i, &t) in thr_opts.iter().enumerate() {
            combo_add(thr_cb, &t.to_string());
            if cfg.models.threads == t {
                thr_sel = i;
            }
        }
        combo_sel(thr_cb, thr_sel);

        // Card 2: Language Packs (y: 218..476)
        add_lbl(&mut controls, 1, "TINYASR V10 LANGUAGE PACKS", cx, 230, 280, font_btn)?;
        add_lbl(&mut controls, 1, "Default Lang", cx, 258, 92, font_body)?;
        add_edit(&mut controls, 1, ID_DEFAULT_LANG, &cfg.models.default_language, cx + 96, 255, 76, 24, WINDOW_STYLE(0), font_mono)?;
        add_chk(&mut controls, 1, ID_CHK_AUTOLID, "Auto-detect language (tinylid)", cfg.models.auto_detect_language, cx + 194, 256, 270)?;

        let packs_list = create_ctrl(
            hwnd,
            hi,
            "LISTBOX",
            "",
            WS_CHILD | WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
            cx,
            290,
            CONTENT_W - 36,
            132,
            ID_LIST_PACKS,
            font_mono,
        )?;
        controls.push(TabControl { tab: 1, hwnd: packs_list });

        let pull_btn = add_btn(&mut controls, 1, ID_BTN_PULL_PACK, "Download Pack", cx, 434, 140, 32)?;
        add_btn(&mut controls, 1, ID_BTN_REMOVE_PACK, "Remove Pack", cx + 150, 434, 126, 32)?;
        add_btn(&mut controls, 1, ID_BTN_REFRESH_PACKS, "Refresh", cx + 286, 434, 92, 32)?;

        // === TAB 2: Post-Process ===
        // Card 1: Cleanup Rules (y: 86..238)
        add_lbl(&mut controls, 2, "TEXT CLEANUP RULES (NO LLM NEEDED)", cx, 98, 320, font_btn)?;
        add_chk(&mut controls, 2, ID_CHK_FILLERS, "Strip filler words automatically", cfg.post_process.strip_fillers, cx, 128, 280)?;
        add_lbl(&mut controls, 2, "Filler Words", cx, 162, 100, font_body)?;
        let fillers_s = cfg.post_process.filler_words.join(", ");
        add_edit(&mut controls, 2, ID_EDIT_FILLERS, &fillers_s, cx + 110, 159, 354, 26, WINDOW_STYLE(0), font_body)?;

        add_chk(&mut controls, 2, ID_CHK_TRAILING, "Append trailing space", cfg.post_process.append_trailing_space, cx, 198, 190)?;
        add_lbl(&mut controls, 2, "Clipboard Restore (ms):", cx + 210, 199, 158, font_body)?;
        let restore_s = cfg.injection.clipboard_restore_delay_ms.to_string();
        add_edit(&mut controls, 2, ID_EDIT_RESTORE_MS, &restore_s, cx + 374, 196, 90, 26, WINDOW_STYLE(0), font_mono)?;

        // Card 2: Dictionary & Snippets (y: 254..476)
        add_lbl(&mut controls, 2, "CUSTOM DICTIONARY & SNIPPETS", cx, 266, 300, font_btn)?;
        add_lbl(&mut controls, 2, "One rule per line:   trigger = replacement", cx, 290, 380, font_body)?;
        let repl_text = cfg
            .post_process
            .replacements
            .iter()
            .map(|(k, v)| format!("{k} = {v}"))
            .collect::<Vec<_>>()
            .join("\r\n");
        add_edit(
            &mut controls,
            2,
            ID_EDIT_REPLACEMENTS,
            &repl_text,
            cx,
            314,
            CONTENT_W - 36,
            146,
            WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32) | WS_VSCROLL,
            font_mono,
        )?;

        // === TAB 3: History & Privacy ===
        // Card 1: Privacy Settings (y: 86..168)
        add_lbl(&mut controls, 3, "PRIVACY CONTROLS", cx, 98, 250, font_btn)?;
        add_chk(&mut controls, 3, ID_CHK_HIST_EN, "Save local text history (audio is NEVER saved)", cfg.history.enabled, cx, 128, 330)?;
        add_lbl(&mut controls, 3, "Max:", cx + 346, 129, 42, font_body)?;
        let hist_max_s = cfg.history.max_entries.to_string();
        add_edit(&mut controls, 3, ID_EDIT_HIST_MAX, &hist_max_s, cx + 390, 126, 74, 26, WINDOW_STYLE(0), font_mono)?;

        // Card 2: Transcripts (y: 184..476)
        add_lbl(&mut controls, 3, "RECENT TRANSCRIPTS", cx, 196, 250, font_btn)?;
        let hist_list = create_ctrl(
            hwnd,
            hi,
            "LISTBOX",
            "",
            WS_CHILD | WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOTIFY as u32),
            cx,
            222,
            CONTENT_W - 36,
            200,
            ID_LIST_HIST,
            font_body,
        )?;
        controls.push(TabControl { tab: 3, hwnd: hist_list });

        add_btn(&mut controls, 3, ID_BTN_HIST_COPY, "Copy Selected", cx, 434, 120, 32)?;
        add_btn(&mut controls, 3, ID_BTN_HIST_REFRESH, "Refresh", cx + 130, 434, 84, 32)?;
        add_btn(&mut controls, 3, ID_BTN_HIST_CLEAR, "Clear History", cx + 224, 434, 112, 32)?;
        add_btn(&mut controls, 3, ID_BTN_OPEN_FOLDER, "Open Folder", cx + 346, 434, 118, 32)?;

        // === Bottom Bar ===
        let status_hwnd = create_ctrl(
            hwnd,
            hi,
            "STATIC",
            "100% local · Zero cloud · Press D+F anytime",
            WS_CHILD | WS_VISIBLE,
            CONTENT_X,
            WIN_H - 84,
            280,
            22,
            ID_LBL_STATUS,
            font_body,
        )?;
        create_ctrl(
            hwnd,
            hi,
            "BUTTON",
            "Save & Apply",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            WIN_W - 246,
            WIN_H - 90,
            122,
            34,
            ID_BTN_SAVE,
            font_btn,
        )?;
        create_ctrl(
            hwnd,
            hi,
            "BUTTON",
            "Close",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            WIN_W - 114,
            WIN_H - 90,
            78,
            34,
            ID_BTN_CLOSE,
            font_btn,
        )?;

        let mut win = Self {
            hwnd,
            cmd_rx,
            dl_tx,
            dl_rx,
            state: ManagerState {
                paths,
                packs: Vec::new(),
                mic_devices,
                history_entries: Vec::new(),
                status_hwnd,
                ram_card_hwnd,
                pause_btn,
                pull_btn,
                packs_list,
                hist_list,
                nav_btns,
                controls,
                current_tab: 0,
                paused,
                models_loaded,
                busy_downloading: false,
                base_cfg: cfg.clone(),
            },
        };
        win.refresh_packs();
        win.refresh_history();
        win.switch_tab(0);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(win)
    }

    pub fn focus(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn update_status(&mut self, paused: bool, models_loaded: bool) {
        self.state.paused = paused;
        self.state.models_loaded = models_loaded;
        set_text(
            self.state.pause_btn,
            if paused { "Resume" } else { "Pause Hotkey" },
        );
        set_text(self.state.ram_card_hwnd, &format_ram_label(models_loaded));
        if let Some(m) = SHARED_UI.get()
            && let Ok(mut ui) = m.lock()
        {
            ui.paint.paused = paused;
            ui.paint.models_loaded = models_loaded;
            ui.paint.ram_mb = mem::working_set_mb();
        }
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn poll_events(&mut self) -> Vec<ManagerEvent> {
        let mut out = Vec::new();
        while let Ok(res) = self.dl_rx.try_recv() {
            self.state.busy_downloading = false;
            set_text(self.state.pull_btn, "Download Pack");
            match &res {
                Ok(msg) => set_text(self.state.status_hwnd, msg),
                Err(err) => set_text(self.state.status_hwnd, &format!("Error: {err}")),
            }
            self.refresh_packs();
            out.push(ManagerEvent::PackTaskDone(res));
        }

        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                ManagerCommand::Close => out.push(ManagerEvent::Closed),
                ManagerCommand::Button(id) if (ID_NAV_BASE..ID_NAV_BASE + 4).contains(&id) => {
                    self.switch_tab(id - ID_NAV_BASE);
                }
                ManagerCommand::Button(id) => self.handle_button(id, &mut out),
            }
        }
        out
    }

    fn switch_tab(&mut self, tab: usize) {
        self.state.current_tab = tab;
        if let Some(m) = SHARED_UI.get()
            && let Ok(mut ui) = m.lock()
        {
            ui.paint.current_tab = tab;
        }
        unsafe {
            for c in &self.state.controls {
                let _ = ShowWindow(c.hwnd, if c.tab == tab { SW_SHOW } else { SW_HIDE });
            }
            for b in &self.state.nav_btns {
                let _ = InvalidateRect(*b, None, false);
            }
            let _ = InvalidateRect(self.hwnd, None, true);
        }
        if tab == 1 {
            self.refresh_packs();
        } else if tab == 3 {
            self.refresh_history();
        }
    }

    fn refresh_packs(&mut self) {
        unsafe {
            SendMessageW(self.state.packs_list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        }
        if let Ok(packs) = models::resolve_all_packs(&self.state.paths.models_dir) {
            for p in &packs {
                let st = if p.is_installed() { "● Installed" } else { "○ Available" };
                let label = format!("{st:<12}  {:<22}  {}", p.pack_name, p.languages.join(", "));
                list_add(self.state.packs_list, &label);
            }
            self.state.packs = packs;
        }
    }

    fn refresh_history(&mut self) {
        unsafe {
            SendMessageW(self.state.hist_list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        }
        let store = HistoryStore::new(&self.state.paths.history_file, true, 500);
        let entries = store.read_recent(100);
        self.state.history_entries.clear();
        for e in entries {
            list_add(self.state.hist_list, &format!("[{}]  {}", e.language, e.text));
            self.state.history_entries.push(e.text);
        }
    }

    fn handle_button(&mut self, id: usize, out: &mut Vec<ManagerEvent>) {
        match id {
            ID_BTN_CLOSE => out.push(ManagerEvent::Closed),
            ID_BTN_PAUSE => out.push(ManagerEvent::TogglePause),
            ID_BTN_UNLOAD => out.push(ManagerEvent::UnloadModelsNow),
            ID_BTN_OPEN_FOLDER => out.push(ManagerEvent::OpenDataFolder),
            ID_BTN_REFRESH_PACKS => {
                self.refresh_packs();
                set_text(self.state.status_hwnd, "Pack list refreshed.");
            }
            ID_BTN_PULL_PACK => {
                if self.state.busy_downloading {
                    return;
                }
                let sel = list_sel(self.state.packs_list);
                if let Some(pack) = sel.and_then(|i| self.state.packs.get(i)).cloned() {
                    if pack.is_installed() {
                        set_text(self.state.status_hwnd, &format!("{} is already installed.", pack.pack_name));
                        return;
                    }
                    self.state.busy_downloading = true;
                    set_text(self.state.pull_btn, "Downloading…");
                    set_text(self.state.status_hwnd, &format!("Downloading {}…", pack.pack_name));
                    let dir = self.state.paths.models_dir.clone();
                    let tx = self.dl_tx.clone();
                    let name = pack.pack_name.clone();
                    thread::spawn(move || {
                        let res = models::pull_pack(&dir, &name)
                            .map(|_| format!("Installed {name}."))
                            .map_err(|e| e.to_string());
                        let _ = tx.send(res);
                    });
                }
            }
            ID_BTN_REMOVE_PACK => {
                let sel = list_sel(self.state.packs_list);
                if let Some(pack) = sel.and_then(|i| self.state.packs.get(i)).cloned() {
                    match models::remove_pack(&self.state.paths.models_dir, &pack.pack_name) {
                        Ok(()) => {
                            self.refresh_packs();
                            set_text(self.state.status_hwnd, &format!("Removed {}.", pack.pack_name));
                        }
                        Err(e) => set_text(self.state.status_hwnd, &format!("Remove failed: {e}")),
                    }
                }
            }
            ID_BTN_HIST_REFRESH => {
                self.refresh_history();
                set_text(self.state.status_hwnd, "History refreshed.");
            }
            ID_BTN_HIST_COPY => {
                if let Some(idx) = list_sel(self.state.hist_list)
                    && let Some(text) = self.state.history_entries.get(idx)
                {
                    let _ = clipboard::copy_to_clipboard(text);
                    set_text(self.state.status_hwnd, "Copied transcript to clipboard.");
                }
            }
            ID_BTN_HIST_CLEAR => {
                let store = HistoryStore::new(&self.state.paths.history_file, true, 500);
                match store.clear() {
                    Ok(()) => {
                        self.refresh_history();
                        set_text(self.state.status_hwnd, "History cleared.");
                    }
                    Err(e) => set_text(self.state.status_hwnd, &format!("Clear failed: {e}")),
                }
            }
            ID_BTN_SAVE => match self.collect_config() {
                Ok(new_cfg) => {
                    let want_startup = is_checked(self.hwnd, ID_CHK_STARTUP);
                    if let Err(e) = startup::set_enabled(want_startup) {
                        set_text(self.state.status_hwnd, &format!("Startup toggle error: {e}"));
                        return;
                    }
                    match new_cfg.save(&self.state.paths) {
                        Ok(()) => {
                            self.state.base_cfg = new_cfg.clone();
                            set_text(self.state.status_hwnd, "Saved & applied live.");
                            out.push(ManagerEvent::ApplyConfig(Box::new(new_cfg)));
                        }
                        Err(e) => set_text(self.state.status_hwnd, &format!("Save error: {e}")),
                    }
                }
                Err(e) => set_text(self.state.status_hwnd, &format!("Invalid: {e}")),
            },
            _ => {}
        }
    }

    fn collect_config(&self) -> Result<Config> {
        let mut cfg = self.state.base_cfg.clone();

        cfg.hotkey.keys = vec![
            get_ctrl_text(self.hwnd, ID_KEY_A).trim().to_string(),
            get_ctrl_text(self.hwnd, ID_KEY_B).trim().to_string(),
        ];
        cfg.hotkey.chord_window_ms = get_ctrl_text(self.hwnd, ID_CHORD_MS)
            .trim()
            .parse()
            .map_err(|_| anyhow!("chord window must be a number"))?;
        cfg.hotkey.typing_cooldown_ms = get_ctrl_text(self.hwnd, ID_COOLDOWN_MS)
            .trim()
            .parse()
            .map_err(|_| anyhow!("cooldown must be a number"))?;
        cfg.hotkey.stop_on = if combo_get(self.hwnd, ID_STOP_ON) == 1 {
            StopOn::BothKeysUp
        } else {
            StopOn::AnyKeyUp
        };
        cfg.hotkey.cancel_key = get_ctrl_text(self.hwnd, ID_CANCEL_KEY).trim().to_string();

        if let Some(dev) = self.state.mic_devices.get(combo_get(self.hwnd, ID_MIC_DEV)) {
            cfg.audio.device = dev.clone();
        }
        cfg.audio.chimes_enabled = is_checked(self.hwnd, ID_CHK_CHIMES);
        cfg.overlay.enabled = is_checked(self.hwnd, ID_CHK_OVERLAY);
        cfg.overlay.show_partial_text = is_checked(self.hwnd, ID_CHK_PARTIAL);
        cfg.overlay.position = if combo_get(self.hwnd, ID_OVERLAY_POS) == 1 {
            OverlayPosition::TopCenter
        } else {
            OverlayPosition::BottomCenter
        };

        let idle_opts = [0u64, 15, 30, 60, 120, 300];
        cfg.models.idle_unload_seconds = *idle_opts.get(combo_get(self.hwnd, ID_IDLE_UNLOAD)).unwrap_or(&30);
        let thr_opts = [1usize, 2, 4, 6, 8];
        cfg.models.threads = *thr_opts.get(combo_get(self.hwnd, ID_THREADS)).unwrap_or(&2);
        cfg.models.default_language = get_ctrl_text(self.hwnd, ID_DEFAULT_LANG).trim().to_string();
        cfg.models.auto_detect_language = is_checked(self.hwnd, ID_CHK_AUTOLID);

        if let Ok(packs) = models::resolve_all_packs(&self.state.paths.models_dir) {
            let installed: Vec<String> = packs
                .into_iter()
                .filter(|p| !p.is_helper && p.is_installed())
                .map(|p| p.pack_name)
                .collect();
            if !installed.is_empty() {
                cfg.models.active_packs = installed;
            }
        }

        cfg.post_process.strip_fillers = is_checked(self.hwnd, ID_CHK_FILLERS);
        cfg.post_process.filler_words = get_ctrl_text(self.hwnd, ID_EDIT_FILLERS)
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        cfg.post_process.append_trailing_space = is_checked(self.hwnd, ID_CHK_TRAILING);
        cfg.injection.clipboard_restore_delay_ms = get_ctrl_text(self.hwnd, ID_EDIT_RESTORE_MS)
            .trim()
            .parse()
            .map_err(|_| anyhow!("restore delay must be a number"))?;

        let mut replacements = BTreeMap::new();
        for line in get_ctrl_text(self.hwnd, ID_EDIT_REPLACEMENTS).lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                if !key.is_empty() {
                    replacements.insert(key.to_string(), v.trim().to_string());
                }
            }
        }
        cfg.post_process.replacements = replacements;
        cfg.history.enabled = is_checked(self.hwnd, ID_CHK_HIST_EN);
        cfg.history.max_entries = get_ctrl_text(self.hwnd, ID_EDIT_HIST_MAX)
            .trim()
            .parse()
            .map_err(|_| anyhow!("max entries must be a number"))?;

        cfg.validate()?;
        Ok(cfg)
    }
}

impl Drop for ManagerWindow {
    fn drop(&mut self) {
        let handles = if let Some(m) = SHARED_UI.get()
            && let Ok(mut ui) = m.lock()
        {
            ui.cmd_tx = None;
            Some((
                ui.br_bg, ui.br_card, ui.br_input, ui.br_sidebar, ui.font_title, ui.font_body,
                ui.font_mono, ui.font_btn,
            ))
        } else {
            None
        };
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if let Some((b1, b2, b3, b4, f1, f2, f3, f4)) = handles {
                for h in [b1, b2, b3, b4, f1, f2, f3, f4] {
                    let _ = DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ(h as *mut _));
                }
            }
        }
    }
}

fn format_ram_label(models_loaded: bool) -> String {
    let mb = mem::working_set_mb();
    let st = if models_loaded { "Warm" } else { "Unloaded" };
    format!("RAM: {mb:.1} MB  ·  Models: {st}")
}

unsafe extern "system" fn manager_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_canvas(hwnd);
            LRESULT(0)
        }
        WM_DRAWITEM => {
            let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            draw_button(dis);
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let cid = unsafe { windows::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(child) } as usize;
            let is_bottom_status = cid == ID_LBL_STATUS;
            let bg = if is_bottom_status { COL_BG } else { COL_CARD };
            let txt = if cid == ID_LBL_RAM_CARD {
                COL_ACCENT
            } else if is_bottom_status {
                COL_MUTED
            } else {
                COL_TEXT
            };
            let br_val = if let Some(m) = SHARED_UI.get()
                && let Ok(ui) = m.lock()
            {
                if is_bottom_status { ui.br_bg } else { ui.br_card }
            } else {
                0
            };
            unsafe {
                SetBkMode(hdc, TRANSPARENT);
                SetBkColor(hdc, bg);
                SetTextColor(hdc, txt);
            }
            LRESULT(br_val)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            let br_val = if let Some(m) = SHARED_UI.get()
                && let Ok(ui) = m.lock()
            {
                ui.br_input
            } else {
                0
            };
            unsafe {
                SetBkColor(hdc, COL_INPUT);
                SetTextColor(hdc, COL_TEXT);
            }
            LRESULT(br_val)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = (wparam.0 >> 16) & 0xFFFF;
            if code == 0 && id >= ID_BTN_SAVE {
                send_cmd(ManagerCommand::Button(id));
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            send_cmd(ManagerCommand::Close);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn paint_canvas(hwnd: HWND) {
    let (tab, paused, ram_mb, br_bg, br_card, br_sidebar, font_title, font_body, font_mono) = {
        let Some(m) = SHARED_UI.get() else { return };
        let Ok(ui) = m.lock() else { return };
        (
            ui.paint.current_tab,
            ui.paint.paused,
            ui.paint.ram_mb,
            HBRUSH(ui.br_bg as *mut _),
            HBRUSH(ui.br_card as *mut _),
            HBRUSH(ui.br_sidebar as *mut _),
            HFONT(ui.font_title as *mut _),
            HFONT(ui.font_body as *mut _),
            HFONT(ui.font_mono as *mut _),
        )
    };

    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };

    unsafe {
        // Fill main background & sidebar
        let bg_rc = RECT { left: 0, top: 0, right: WIN_W, bottom: WIN_H };
        FillRect(hdc, &bg_rc, br_bg);
        let side_rc = RECT { left: 0, top: 0, right: SIDEBAR_W, bottom: WIN_H };
        FillRect(hdc, &side_rc, br_sidebar);

        // Subtle sidebar divider
        let div_pen: HPEN = CreatePen(PS_SOLID, 1, COL_CARD_BORDER);
        let old_pen = SelectObject(hdc, div_pen);
        let _ = windows::Win32::Graphics::Gdi::MoveToEx(hdc, SIDEBAR_W, 0, None);
        let _ = windows::Win32::Graphics::Gdi::LineTo(hdc, SIDEBAR_W, WIN_H);

        // Brand badge (cyan circle with waveform bars)
        let badge_br = CreateSolidBrush(COL_ACCENT);
        let old_br = SelectObject(hdc, badge_br);
        let _ = Ellipse(hdc, 20, 26, 52, 58);
        let inner_br = CreateSolidBrush(COL_SIDEBAR);
        SelectObject(hdc, inner_br);
        let _ = Ellipse(hdc, 23, 29, 49, 55);
        SelectObject(hdc, badge_br);
        let _ = RoundRect(hdc, 29, 37, 32, 47, 2, 2);
        let _ = RoundRect(hdc, 35, 33, 38, 51, 2, 2);
        let _ = RoundRect(hdc, 41, 37, 44, 47, 2, 2);
        let _ = DeleteObject(inner_br);
        let _ = DeleteObject(badge_br);

        SetBkMode(hdc, TRANSPARENT);
        let old_font = SelectObject(hdc, font_title);
        SetTextColor(hdc, COL_TEXT);
        let mut r_brand = RECT { left: 62, top: 21, right: SIDEBAR_W - 8, bottom: 45 };
        DrawTextW(hdc, &mut to_wide("TinyFlow"), &mut r_brand, DT_LEFT | DT_SINGLELINE | DT_VCENTER);

        SelectObject(hdc, font_body);
        SetTextColor(hdc, COL_MUTED);
        let mut r_sub = RECT { left: 62, top: 43, right: SIDEBAR_W - 8, bottom: 61 };
        DrawTextW(hdc, &mut to_wide("TinyASR v10 · Local"), &mut r_sub, DT_LEFT | DT_SINGLELINE | DT_VCENTER);

        // Bottom sidebar status chip
        SelectObject(hdc, br_card);
        SelectObject(hdc, div_pen);
        let _ = RoundRect(hdc, 14, WIN_H - 146, SIDEBAR_W - 14, WIN_H - 98, 10, 10);
        let dot_col = if paused { COL_WARN } else { COL_SUCCESS };
        let dot_br = CreateSolidBrush(dot_col);
        SelectObject(hdc, dot_br);
        let dot_pen = CreatePen(PS_SOLID, 1, dot_col);
        SelectObject(hdc, dot_pen);
        let _ = Ellipse(hdc, 26, WIN_H - 134, 34, WIN_H - 126);
        let _ = DeleteObject(dot_br);
        let _ = DeleteObject(dot_pen);

        SelectObject(hdc, font_body);
        SetTextColor(hdc, COL_TEXT);
        let st_txt = if paused { "Paused" } else { "Ready (D+F)" };
        let mut r_st = RECT { left: 42, top: WIN_H - 140, right: SIDEBAR_W - 18, bottom: WIN_H - 120 };
        DrawTextW(hdc, &mut to_wide(st_txt), &mut r_st, DT_LEFT | DT_SINGLELINE | DT_VCENTER);

        SelectObject(hdc, font_mono);
        SetTextColor(hdc, COL_ACCENT);
        let ram_txt = format!("RAM: {ram_mb:.1} MB");
        let mut r_ram = RECT { left: 26, top: WIN_H - 121, right: SIDEBAR_W - 18, bottom: WIN_H - 102 };
        DrawTextW(hdc, &mut to_wide(&ram_txt), &mut r_ram, DT_LEFT | DT_SINGLELINE | DT_VCENTER);

        // Page Header
        let (title, subtitle) = match tab {
            0 => ("General & Hotkey", "Configure your chord trigger, microphone, overlay, and Windows startup."),
            1 => ("Models & RAM", "Manage local TinyASR v10 language packs and idle memory unloading."),
            2 => ("Post-Process", "Deterministic whitespace, filler-word stripping, and custom snippets."),
            _ => ("History & Privacy", "Control optional local text history. Audio is never written to disk."),
        };
        SelectObject(hdc, font_title);
        SetTextColor(hdc, COL_TEXT);
        let mut r_h = RECT { left: CONTENT_X, top: 22, right: WIN_W - 24, bottom: 48 };
        DrawTextW(hdc, &mut to_wide(title), &mut r_h, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
        SelectObject(hdc, font_body);
        SetTextColor(hdc, COL_MUTED);
        let mut r_hs = RECT { left: CONTENT_X, top: 49, right: WIN_W - 24, bottom: 70 };
        DrawTextW(hdc, &mut to_wide(subtitle), &mut r_hs, DT_LEFT | DT_SINGLELINE | DT_VCENTER);

        // Rounded content cards for the active tab
        SelectObject(hdc, br_card);
        SelectObject(hdc, div_pen);
        let draw_card = |top: i32, bottom: i32| {
            let _ = RoundRect(hdc, CONTENT_X, top, CONTENT_X + CONTENT_W, bottom, 12, 12);
        };
        match tab {
            0 => {
                draw_card(84, 242);
                draw_card(258, 408);
                draw_card(424, 476);
            }
            1 => {
                draw_card(84, 202);
                draw_card(218, 478);
            }
            2 => {
                draw_card(84, 238);
                draw_card(254, 478);
            }
            _ => {
                draw_card(84, 168);
                draw_card(184, 478);
            }
        }

        SelectObject(hdc, old_font);
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(div_pen);
    }

    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

fn draw_button(dis: &DRAWITEMSTRUCT) {
    let id = dis.CtlID as usize;
    let selected = dis.itemState.0 & ODS_SELECTED.0 != 0;
    let focused = dis.itemState.0 & ODS_FOCUS.0 != 0;
    let disabled = dis.itemState.0 & ODS_DISABLED.0 != 0;

    let (current_tab, font_btn) = {
        let Some(m) = SHARED_UI.get() else { return };
        let Ok(ui) = m.lock() else { return };
        (ui.paint.current_tab, HFONT(ui.font_btn as *mut _))
    };

    let rc = dis.rcItem;
    let is_nav = (ID_NAV_BASE..ID_NAV_BASE + 4).contains(&id);
    let is_active_nav = is_nav && (id - ID_NAV_BASE) == current_tab;
    let is_primary = id == ID_BTN_SAVE || id == ID_BTN_PULL_PACK;
    let is_danger = id == ID_BTN_HIST_CLEAR || id == ID_BTN_REMOVE_PACK;

    let (fill, border, txt_col) = if is_nav {
        if is_active_nav {
            (rgb(24, 38, 60), rgb(44, 68, 102), COL_TEXT)
        } else if selected {
            (rgb(21, 31, 49), rgb(36, 48, 69), COL_TEXT)
        } else {
            (COL_SIDEBAR, COL_SIDEBAR, COL_MUTED)
        }
    } else if disabled {
        (COL_BTN_SEC, COL_CARD_BORDER, COL_MUTED)
    } else if is_primary {
        if selected {
            (COL_ACCENT_BTN_ACTIVE, COL_ACCENT, rgb(255, 255, 255))
        } else {
            (COL_ACCENT_BTN, COL_ACCENT, rgb(255, 255, 255))
        }
    } else if is_danger {
        (if selected { rgb(153, 27, 27) } else { COL_BTN_DANGER }, rgb(185, 28, 28), rgb(254, 226, 226))
    } else {
        (
            if selected { rgb(42, 56, 78) } else { COL_BTN_SEC },
            if focused { COL_ACCENT } else { COL_BTN_SEC_BORDER },
            COL_TEXT,
        )
    };

    unsafe {
        let bg_fill = CreateSolidBrush(if is_nav { COL_SIDEBAR } else { COL_CARD });
        FillRect(dis.hDC, &rc, bg_fill);
        let _ = DeleteObject(bg_fill);

        let br = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, if focused { 2 } else { 1 }, border);
        let old_br = SelectObject(dis.hDC, br);
        let old_pen = SelectObject(dis.hDC, pen);
        let _ = RoundRect(dis.hDC, rc.left, rc.top, rc.right, rc.bottom, 8, 8);

        if is_active_nav {
            let bar_br = CreateSolidBrush(COL_ACCENT);
            let bar_rc = RECT {
                left: rc.left + 3,
                top: rc.top + 8,
                right: rc.left + 6,
                bottom: rc.bottom - 8,
            };
            FillRect(dis.hDC, &bar_rc, bar_br);
            let _ = DeleteObject(bar_br);
        }

        let len = GetWindowTextLengthW(dis.hwndItem);
        let mut buf = vec![0u16; (len.max(0) + 1) as usize];
        let n = GetWindowTextW(dis.hwndItem, &mut buf);
        let old_font = SelectObject(dis.hDC, font_btn);
        SetBkMode(dis.hDC, TRANSPARENT);
        SetTextColor(dis.hDC, txt_col);

        let mut text_rc = rc;
        let flags = if is_nav {
            text_rc.left += 16;
            DT_LEFT | DT_VCENTER | DT_SINGLELINE
        } else {
            DT_CENTER | DT_VCENTER | DT_SINGLELINE
        };
        DrawTextW(dis.hDC, &mut buf[..n.max(0) as usize], &mut text_rc, flags);

        SelectObject(dis.hDC, old_font);
        SelectObject(dis.hDC, old_br);
        SelectObject(dis.hDC, old_pen);
        let _ = DeleteObject(br);
        let _ = DeleteObject(pen);
    }
}

fn send_cmd(cmd: ManagerCommand) {
    if let Some(m) = SHARED_UI.get()
        && let Ok(g) = m.lock()
        && let Some(tx) = g.cmd_tx.as_ref()
    {
        let _ = tx.try_send(cmd);
    }
}

fn make_font(name: &str, height: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            5, // CLEARTYPE_QUALITY
            0,
            PCWSTR(to_wide(name).as_ptr()),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn create_ctrl(
    parent: HWND,
    hinstance: HINSTANCE,
    class: &str,
    text: &str,
    style: WINDOW_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
    font: HFONT,
) -> Result<HWND> {
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(to_wide(class).as_ptr()),
            PCWSTR(to_wide(text).as_ptr()),
            style,
            x,
            y,
            w,
            h,
            parent,
            windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _),
            hinstance,
            None,
        )
    }
    .map_err(|e| anyhow!("CreateWindowExW {class} ({id}) failed: {e}"))?;
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    }
    Ok(hwnd)
}

fn combo_add(hwnd: HWND, text: &str) {
    let wide = to_wide(text);
    unsafe {
        SendMessageW(hwnd, CB_ADDSTRING, WPARAM(0), LPARAM(wide.as_ptr() as isize));
    }
}

fn combo_sel(hwnd: HWND, idx: usize) {
    unsafe {
        SendMessageW(hwnd, CB_SETCURSEL, WPARAM(idx), LPARAM(0));
    }
}

fn combo_get(parent: HWND, id: usize) -> usize {
    if let Ok(h) = unsafe { GetDlgItem(parent, id as i32) } {
        let idx = unsafe { SendMessageW(h, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 };
        if idx >= 0 {
            return idx as usize;
        }
    }
    0
}

fn list_add(hwnd: HWND, text: &str) {
    let wide = to_wide(text);
    unsafe {
        SendMessageW(hwnd, LB_ADDSTRING, WPARAM(0), LPARAM(wide.as_ptr() as isize));
    }
}

fn list_sel(hwnd: HWND) -> Option<usize> {
    let idx = unsafe { SendMessageW(hwnd, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 };
    if idx >= 0 { Some(idx as usize) } else { None }
}

fn is_checked(parent: HWND, id: usize) -> bool {
    unsafe { GetDlgItem(parent, id as i32) }.is_ok_and(|h| {
        unsafe { SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as usize == BST_CHECKED_VAL }
    })
}

fn set_text(hwnd: HWND, text: &str) {
    let wide = to_wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
    }
}

fn get_ctrl_text(parent: HWND, id: usize) -> String {
    let Ok(h) = (unsafe { GetDlgItem(parent, id as i32) }) else {
        return String::new();
    };
    let len = unsafe { GetWindowTextLengthW(h) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}
