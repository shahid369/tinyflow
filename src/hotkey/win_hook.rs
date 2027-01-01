use crate::hotkey::HotkeyCommand;
use crate::hotkey::chord_fsm::{ChordConfig, ChordFsm, KeyInput};
use anyhow::{Result, anyhow};
use crossbeam_channel::{Sender, bounded};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{error, info, warn};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, KillTimer, MSG,
    PM_REMOVE, PeekMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_TIMER,
};

/// Returns a per-process randomized sentinel tagged onto every synthetic SendInput event
/// produced by TinyFlow so external processes cannot easily spoof the hook bypass tag.
pub fn tinyflow_extra_info() -> usize {
    static SENTINEL: OnceLock<usize> = OnceLock::new();
    *SENTINEL.get_or_init(|| {
        let mut seed = std::process::id() as u64 ^ 0x5449_4E59_464C_4F57u64;
        if let Ok(d) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            seed ^= d.as_nanos() as u64;
        }
        let stack_addr = &seed as *const u64 as u64;
        seed ^= stack_addr.rotate_left(17);
        // SplitMix64 avalanche
        seed = (seed ^ (seed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        seed = (seed ^ (seed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        let val = (seed ^ (seed >> 31)) as usize;
        if val == 0 { 0xA5A5_5A5A } else { val }
    })
}

const TIMER_ID: usize = 1;
const WM_APP_SET_PAUSED: u32 = 0x8000 + 41;
const WM_APP_REHOOK: u32 = 0x8000 + 42;
const WM_APP_RECONFIG: u32 = 0x8000 + 43;

static HOOK_CMD_TX: OnceLock<Sender<HotkeyCommand>> = OnceLock::new();
static CALLBACK_FSM: OnceLock<Mutex<ChordFsm>> = OnceLock::new();
static PENDING_CFG: OnceLock<Mutex<Option<ChordConfig>>> = OnceLock::new();
static HOOK_PAUSED: AtomicBool = AtomicBool::new(false);
static HOOK_VK_A: AtomicU32 = AtomicU32::new(b'D' as u32);
static HOOK_VK_B: AtomicU32 = AtomicU32::new(b'F' as u32);
static HOOK_VK_CANCEL: AtomicU32 = AtomicU32::new(0x1B);
static HOOK_TRACK_COOLDOWN: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
pub struct HookHandle {
    thread_id: u32,
}

impl HookHandle {
    pub fn set_paused(&self, paused: bool) {
        unsafe {
            let _ = PostThreadMessageW(
                self.thread_id,
                WM_APP_SET_PAUSED,
                WPARAM(usize::from(paused)),
                LPARAM(0),
            );
        }
    }

    pub fn rehook(&self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_APP_REHOOK, WPARAM(0), LPARAM(0));
        }
    }

    pub fn update_config(&self, cfg: ChordConfig) {
        if let Ok(mut pending) = PENDING_CFG.get_or_init(|| Mutex::new(None)).lock() {
            *pending = Some(cfg);
        }
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_APP_RECONFIG, WPARAM(0), LPARAM(0));
        }
    }

    pub fn stop(&self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Spawns a dedicated WH_KEYBOARD_LL thread driving `ChordFsm` with a 15 ms flush timer.
pub fn spawn_hook(
    cfg: ChordConfig,
    cmd_tx: Sender<HotkeyCommand>,
) -> Result<(HookHandle, JoinHandle<()>)> {
    let _ = HOOK_CMD_TX.set(cmd_tx.clone());
    let _ = CALLBACK_FSM.set(Mutex::new(ChordFsm::new(cfg)));
    HOOK_VK_A.store(cfg.vk_a, Ordering::SeqCst);
    HOOK_VK_B.store(cfg.vk_b, Ordering::SeqCst);
    HOOK_VK_CANCEL.store(cfg.vk_cancel, Ordering::SeqCst);
    HOOK_TRACK_COOLDOWN.store(!cfg.typing_cooldown.is_zero(), Ordering::SeqCst);
    HOOK_PAUSED.store(false, Ordering::SeqCst);

    let (ready_tx, ready_rx) = bounded::<Result<u32>>(1);
    let handle = thread::Builder::new()
        .name("tinyflow-win-hook".into())
        .spawn(move || {
            let tid = unsafe { GetCurrentThreadId() };
            let mut tmp = MSG::default();
            unsafe {
                let _ = PeekMessageW(&mut tmp, HWND::default(), 0, 0, PM_REMOVE);
            }
            let mut hook = match install_hook() {
                Ok(h) => h,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let _ = unsafe { SetTimer(HWND::default(), TIMER_ID, 15, None) };
            let _ = ready_tx.send(Ok(tid));
            info!("WH_KEYBOARD_LL hook installed on thread {tid}");

            let mut msg = MSG::default();
            loop {
                let ret = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
                if !ret.as_bool() || ret.0 == -1 {
                    break;
                }
                match msg.message {
                    WM_TIMER if msg.wParam.0 == TIMER_ID => {
                        if let Some(m) = CALLBACK_FSM.get()
                            && let Ok(mut fsm) = m.try_lock()
                        {
                            let out = fsm.on_tick(Instant::now());
                            reinject_keys(&out.reinject);
                            if let Some(cmd) = out.command {
                                let _ = cmd_tx.try_send(cmd);
                            }
                        }
                    }
                    WM_APP_SET_PAUSED => {
                        let paused = msg.wParam.0 != 0;
                        HOOK_PAUSED.store(paused, Ordering::SeqCst);
                        if let Some(m) = CALLBACK_FSM.get()
                            && let Ok(mut fsm) = m.try_lock()
                        {
                            let out = fsm.set_paused(paused);
                            reinject_keys(&out.reinject);
                            if let Some(cmd) = out.command {
                                let _ = cmd_tx.try_send(cmd);
                            }
                        }
                    }
                    WM_APP_RECONFIG => {
                        if let Some(new_cfg) = PENDING_CFG
                            .get_or_init(|| Mutex::new(None))
                            .lock()
                            .ok()
                            .and_then(|mut g| g.take())
                        {
                            HOOK_VK_A.store(new_cfg.vk_a, Ordering::SeqCst);
                            HOOK_VK_B.store(new_cfg.vk_b, Ordering::SeqCst);
                            HOOK_VK_CANCEL.store(new_cfg.vk_cancel, Ordering::SeqCst);
                            HOOK_TRACK_COOLDOWN.store(!new_cfg.typing_cooldown.is_zero(), Ordering::SeqCst);
                            if let Some(m) = CALLBACK_FSM.get()
                                && let Ok(mut fsm) = m.lock()
                            {
                                *fsm = ChordFsm::new(new_cfg);
                            }
                            info!("keyboard chord config reloaded live");
                        }
                    }
                    WM_APP_REHOOK => {
                        unsafe {
                            let _ = UnhookWindowsHookEx(hook);
                        }
                        match install_hook() {
                            Ok(h) => {
                                hook = h;
                                info!("WH_KEYBOARD_LL hook reinstalled");
                            }
                            Err(e) => error!("failed to reinstall keyboard hook: {e}"),
                        }
                    }
                    _ => unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    },
                }
            }
            let _ = unsafe { KillTimer(HWND::default(), TIMER_ID) };
            unsafe {
                let _ = UnhookWindowsHookEx(hook);
            }
            info!("WH_KEYBOARD_LL hook thread exited");
        })?;

    let tid = ready_rx
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| anyhow!("timed out installing keyboard hook"))??;
    Ok((HookHandle { thread_id: tid }, handle))
}

fn install_hook() -> Result<HHOOK> {
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) }
        .map_err(|e| anyhow!("SetWindowsHookExW failed: {e}"))
}

fn any_modifier_down() -> bool {
    unsafe {
        (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0
    }
}

pub fn reinject_keys(events: &[(u32, bool)]) {
    if events.is_empty() {
        return;
    }
    let inputs: Vec<INPUT> = events
        .iter()
        .map(|&(vk, is_down)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk as u16),
                    wScan: 0,
                    dwFlags: if is_down {
                        Default::default()
                    } else {
                        KEYEVENTF_KEYUP
                    },
                    time: 0,
                    dwExtraInfo: tinyflow_extra_info(),
                },
            },
        })
        .collect();
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        warn!("SendInput failed to re-inject buffered key events");
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && !HOOK_PAUSED.load(Ordering::Relaxed) {
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if kb.dwExtraInfo == tinyflow_extra_info() {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        let is_down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let is_up = matches!(wparam.0 as u32, WM_KEYUP | WM_SYSKEYUP);
        if is_down || is_up {
            let vk = kb.vkCode;
            let vk_a = HOOK_VK_A.load(Ordering::Relaxed);
            let vk_b = HOOK_VK_B.load(Ordering::Relaxed);
            let vk_cancel = HOOK_VK_CANCEL.load(Ordering::Relaxed);
            let track_cd = HOOK_TRACK_COOLDOWN.load(Ordering::Relaxed);

            if vk == vk_a || vk == vk_b || vk == vk_cancel || track_cd {
                let ev = KeyInput {
                    vk,
                    is_down,
                    has_modifier: any_modifier_down(),
                    now: Instant::now(),
                };
                if let Some(m) = CALLBACK_FSM.get()
                    && let Ok(mut fsm) = m.try_lock()
                {
                    let out = fsm.on_key(ev);
                    reinject_keys(&out.reinject);
                    if let Some(cmd) = out.command
                        && let Some(tx) = HOOK_CMD_TX.get()
                    {
                        let _ = tx.try_send(cmd);
                    }
                    if out.suppress {
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) }
}
