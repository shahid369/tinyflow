use crate::asr::engine::EnginePool;
use crate::asr::lid::LidDetector;
use crate::asr::models;
use crate::audio::capture::{ActiveCapture, AudioPacket, start_capture};
use crate::audio::chime::{self, ChimeKind};
use crate::config::{AppPaths, Config, ModelsConfig, parse_vk_code};
use crate::history::HistoryStore;
use crate::hotkey::HotkeyCommand;
use crate::hotkey::chord_fsm::ChordConfig;
use crate::hotkey::win_hook::spawn_hook;
use crate::inject::clipboard;
use crate::mem;
use crate::post_process::deterministic::DeterministicProcessor;
use crate::post_process::{ProcessContext, TextPostProcessor};
use crate::ui::OverlayState;
use crate::ui::manager::{ManagerEvent, ManagerWindow};
use crate::ui::overlay::PillOverlay;
use crate::ui::tray::{AppTray, TrayAction, TrayStatus};
use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tracing::{error, info, warn};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_SHOWNORMAL, TranslateMessage,
};
use windows::core::PCWSTR;

const LID_BUFFER_SAMPLES: usize = 16_000 * 6 / 5; // ~1.2 s of 16 kHz audio

enum UiEvent {
    State(OverlayState),
    Partial(String),
    Tray(TrayStatus),
}

enum WorkerCmd {
    Start { language: String },
    Stop,
    Cancel,
    Audio(Vec<f32>),
    UnloadNow,
    UpdateConfig {
        models: ModelsConfig,
        auto_detect: bool,
        post: Arc<DeterministicProcessor>,
        history_enabled: bool,
        history_max: usize,
        restore_delay_ms: u64,
    },
    Shutdown,
}

struct SingleInstanceGuard(windows::Win32::Foundation::HANDLE);

impl SingleInstanceGuard {
    fn acquire() -> Result<Self> {
        let name: Vec<u16> = OsStr::new("Local\\TinyFlow_SingleInstance_Mutex")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) }
            .context("CreateMutexW failed")?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
            bail!("TinyFlow is already running (check your system tray)");
        }
        Ok(Self(handle))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

pub fn run_app(paths: AppPaths, mut cfg: Config, open_ui_on_start: bool) -> Result<()> {
    let _instance = SingleInstanceGuard::acquire()?;

    // Ensure default models exist before launching (warn clearly if missing).
    let initial_pool = EnginePool::load(&paths.models_dir, &cfg.models)?;
    let langs = initial_pool.available_languages();
    let initial_lang = cfg.models.default_language.clone();

    let mut initial_lid = None;
    if cfg.models.auto_detect_language && initial_pool.loaded_pack_count() > 1 {
        match LidDetector::load(&paths.models_dir) {
            Ok(d) => initial_lid = Some(d),
            Err(e) => warn!("auto_detect_language enabled but tinylid failed to load: {e}"),
        }
    }

    // Drop warm pool immediately only if user explicitly configured idle_unload_seconds == 0? No, keep warm at boot,
    // and let the worker's idle timer unload after idle_unload_seconds.
    let models_loaded = Arc::new(AtomicBool::new(true));

    let (hotkey_tx, hotkey_rx) = bounded::<HotkeyCommand>(32);
    let (ui_tx, ui_rx) = bounded::<UiEvent>(256);
    let (worker_tx, worker_rx) = bounded::<WorkerCmd>(128);
    let last_transcript = Arc::new(Mutex::new(String::new()));

    let chord_cfg = build_chord_config(&cfg)?;
    let (hook_handle, _hook_thread) = spawn_hook(chord_cfg, hotkey_tx)?;
    let mut overlay = PillOverlay::new(cfg.overlay.clone())?;
    let tray = AppTray::new(&langs, &initial_lang)?;

    let post_processor = Arc::new(DeterministicProcessor::from_config(&cfg.post_process));
    let worker_models_dir = paths.models_dir.clone();
    let worker_history_path = paths.history_file.clone();
    let worker_models_cfg = cfg.models.clone();
    let worker_restore_delay = cfg.injection.clipboard_restore_delay_ms;
    let worker_hist_en = cfg.history.enabled;
    let worker_hist_max = cfg.history.max_entries;
    let worker_auto_detect = cfg.models.auto_detect_language;
    let worker_ui_tx = ui_tx.clone();
    let worker_last = Arc::clone(&last_transcript);
    let worker_loaded = Arc::clone(&models_loaded);

    let worker_handle = thread::Builder::new()
        .name("tinyflow-asr-worker".into())
        .spawn(move || {
            run_asr_worker(
                worker_rx,
                worker_models_dir,
                worker_models_cfg,
                Some(initial_pool),
                initial_lid,
                worker_auto_detect,
                post_processor,
                worker_history_path,
                worker_hist_en,
                worker_hist_max,
                worker_restore_delay,
                worker_ui_tx,
                worker_last,
                worker_loaded,
            );
        })?;

    // Trim excess heap pages left over from startup model initialization.
    mem::trim_working_set();

    let mut current_lang = initial_lang;
    let mut paused = false;
    let mut active_capture: Option<ActiveCapture> = None;
    let mut audio_rx: Option<Receiver<AudioPacket>> = None;
    let mut manager: Option<ManagerWindow> = None;
    let mut last_ui_refresh = Instant::now();

    if open_ui_on_start {
        match ManagerWindow::open(
            paths.clone(),
            &cfg,
            paused,
            models_loaded.load(Ordering::Relaxed),
        ) {
            Ok(win) => manager = Some(win),
            Err(e) => error!("failed to open Manager UI: {e}"),
        }
    }

    info!(
        "TinyFlow ready — hold {}+{} to dictate (lang={current_lang}, idle_unload={}s, ws={:.1} MB)",
        cfg.hotkey.keys[0],
        cfg.hotkey.keys[1],
        cfg.models.idle_unload_seconds,
        mem::working_set_mb()
    );

    let mut msg = MSG::default();
    'main: loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    break 'main;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if let Some(rx) = &audio_rx {
            while let Ok(pkt) = rx.try_recv() {
                match pkt {
                    AudioPacket::Pcm(samples) => {
                        let _ = worker_tx.try_send(WorkerCmd::Audio(samples));
                    }
                    AudioPacket::Level(lvl) => overlay.push_level(lvl),
                }
            }
        }

        while let Ok(cmd) = hotkey_rx.try_recv() {
            match cmd {
                HotkeyCommand::StartRecording if !paused && active_capture.is_none() => {
                    let (a_tx, a_rx) = bounded::<AudioPacket>(256);
                    match start_capture(&cfg.audio.device, a_tx) {
                        Ok(cap) => {
                            active_capture = Some(cap);
                            audio_rx = Some(a_rx);
                            chime::play(ChimeKind::Start, cfg.audio.chimes_enabled);
                            let _ = worker_tx.send(WorkerCmd::Start {
                                language: current_lang.clone(),
                            });
                            overlay.set_state(OverlayState::Listening {
                                partial: String::new(),
                            });
                            tray.set_status(TrayStatus::Listening);
                        }
                        Err(e) => {
                            error!("failed to start audio capture: {e}");
                            overlay.set_state(OverlayState::Error(format!("Mic error: {e}")));
                            tray.set_status(TrayStatus::Error);
                        }
                    }
                }
                HotkeyCommand::StopRecording if active_capture.is_some() => {
                    if let Some(rx) = audio_rx.take() {
                        drop(active_capture.take());
                        while let Ok(pkt) = rx.try_recv() {
                            if let AudioPacket::Pcm(samples) = pkt {
                                let _ = worker_tx.send(WorkerCmd::Audio(samples));
                            }
                        }
                    } else {
                        drop(active_capture.take());
                    }
                    chime::play(ChimeKind::Stop, cfg.audio.chimes_enabled);
                    overlay.set_state(OverlayState::Processing);
                    tray.set_status(TrayStatus::Ready);
                    let _ = worker_tx.send(WorkerCmd::Stop);
                }
                HotkeyCommand::CancelRecording => {
                    drop(active_capture.take());
                    audio_rx = None;
                    chime::play(ChimeKind::Cancel, cfg.audio.chimes_enabled);
                    overlay.set_state(OverlayState::Cancelled);
                    tray.set_status(if paused {
                        TrayStatus::Paused
                    } else {
                        TrayStatus::Ready
                    });
                    let _ = worker_tx.send(WorkerCmd::Cancel);
                }
                _ => {}
            }
        }

        while let Ok(ev) = ui_rx.try_recv() {
            match ev {
                UiEvent::State(s) => overlay.set_state(s),
                UiEvent::Partial(p) => overlay.set_partial(p),
                UiEvent::Tray(st) => tray.set_status(st),
            }
        }

        while let Some(action) = tray.poll_action() {
            match action {
                TrayAction::OpenManager => {
                    if let Some(win) = &manager {
                        win.focus();
                    } else {
                        match ManagerWindow::open(
                            paths.clone(),
                            &cfg,
                            paused,
                            models_loaded.load(Ordering::Relaxed),
                        ) {
                            Ok(win) => manager = Some(win),
                            Err(e) => error!("failed to open Manager UI: {e}"),
                        }
                    }
                }
                TrayAction::TogglePause => {
                    paused = !paused;
                    hook_handle.set_paused(paused);
                    if paused {
                        drop(active_capture.take());
                        audio_rx = None;
                        let _ = worker_tx.send(WorkerCmd::Cancel);
                        tray.set_status(TrayStatus::Paused);
                    } else {
                        tray.set_status(TrayStatus::Ready);
                    }
                }
                TrayAction::SelectLanguage(lang) => {
                    info!("switched active language to {lang:?}");
                    tray.set_language(&lang);
                    current_lang = lang;
                }
                TrayAction::CopyLast => {
                    if let Ok(last) = last_transcript.lock()
                        && !last.is_empty()
                    {
                        let _ = clipboard::copy_to_clipboard(&last);
                    }
                }
                TrayAction::OpenConfig => open_path_safe(&paths.config_file, false),
                TrayAction::OpenHistory => open_path_safe(&paths.root, true),
                TrayAction::Rehook => hook_handle.rehook(),
                TrayAction::Exit => break 'main,
            }
        }

        // Poll Management UI events (zero cost when closed!).
        let mut close_manager = false;
        if let Some(win) = manager.as_mut() {
            for ev in win.poll_events() {
                match ev {
                    ManagerEvent::Closed => close_manager = true,
                    ManagerEvent::TogglePause => {
                        paused = !paused;
                        hook_handle.set_paused(paused);
                        if paused {
                            drop(active_capture.take());
                            audio_rx = None;
                            let _ = worker_tx.send(WorkerCmd::Cancel);
                            tray.set_status(TrayStatus::Paused);
                        } else {
                            tray.set_status(TrayStatus::Ready);
                        }
                    }
                    ManagerEvent::UnloadModelsNow => {
                        let _ = worker_tx.send(WorkerCmd::UnloadNow);
                    }
                    ManagerEvent::OpenDataFolder => open_path_safe(&paths.root, true),
                    ManagerEvent::PackTaskDone(Ok(_)) => {
                        if let Ok(packs) = models::resolve_all_packs(&paths.models_dir) {
                            let installed: Vec<String> = packs
                                .into_iter()
                                .filter(|p| !p.is_helper && p.is_installed())
                                .map(|p| p.pack_name)
                                .collect();
                            if !installed.is_empty() {
                                cfg.models.active_packs = installed;
                                let _ = cfg.save(&paths);
                            }
                        }
                    }
                    ManagerEvent::PackTaskDone(Err(_)) => {}
                    ManagerEvent::ApplyConfig(new_cfg) => {
                        cfg = *new_cfg;
                        current_lang = cfg.models.default_language.clone();
                        tray.set_language(&current_lang);
                        overlay.update_config(cfg.overlay.clone());
                        if let Ok(cc) = build_chord_config(&cfg) {
                            hook_handle.update_config(cc);
                        }
                        let new_post = Arc::new(DeterministicProcessor::from_config(&cfg.post_process));
                        let _ = worker_tx.send(WorkerCmd::UpdateConfig {
                            models: cfg.models.clone(),
                            auto_detect: cfg.models.auto_detect_language,
                            post: new_post,
                            history_enabled: cfg.history.enabled,
                            history_max: cfg.history.max_entries,
                            restore_delay_ms: cfg.injection.clipboard_restore_delay_ms,
                        });
                        info!("applied updated configuration live");
                    }
                }
            }
            if last_ui_refresh.elapsed() >= Duration::from_secs(1) {
                win.update_status(paused, models_loaded.load(Ordering::Relaxed));
                last_ui_refresh = Instant::now();
            }
        }
        if close_manager {
            drop(manager.take());
            mem::trim_working_set();
        }

        overlay.tick();
        thread::sleep(Duration::from_millis(if active_capture.is_some() { 16 } else { 40 }));
    }

    drop(manager.take());
    drop(active_capture.take());
    hook_handle.stop();
    let _ = worker_tx.send(WorkerCmd::Shutdown);
    let _ = worker_handle.join();
    Ok(())
}

fn build_chord_config(cfg: &Config) -> Result<ChordConfig> {
    Ok(ChordConfig {
        vk_a: parse_vk_code(&cfg.hotkey.keys[0])?,
        vk_b: parse_vk_code(&cfg.hotkey.keys[1])?,
        vk_cancel: parse_vk_code(&cfg.hotkey.cancel_key)?,
        chord_window: Duration::from_millis(cfg.hotkey.chord_window_ms),
        typing_cooldown: Duration::from_millis(cfg.hotkey.typing_cooldown_ms),
        stop_on: cfg.hotkey.stop_on,
    })
}

/// Opens a config file or directory safely via ShellExecuteW (avoids bare PATH lookups).
fn open_path_safe(path: &Path, is_dir: bool) {
    let verb: Vec<u16> = OsStr::new(if is_dir { "explore" } else { "open" })
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_asr_worker(
    rx: Receiver<WorkerCmd>,
    models_dir: std::path::PathBuf,
    mut models_cfg: ModelsConfig,
    mut pool: Option<EnginePool>,
    mut lid: Option<LidDetector>,
    mut auto_detect: bool,
    mut post: Arc<DeterministicProcessor>,
    history_path: std::path::PathBuf,
    history_enabled: bool,
    history_max: usize,
    mut restore_delay_ms: u64,
    ui_tx: Sender<UiEvent>,
    last_transcript: Arc<Mutex<String>>,
    models_loaded: Arc<AtomicBool>,
) {
    let mut history = HistoryStore::new(&history_path, history_enabled, history_max);
    let mut last_activity = Instant::now();

    let unload_all = |pool: &mut Option<EnginePool>,
                      lid: &mut Option<LidDetector>,
                      flag: &AtomicBool| {
        if pool.is_some() || lid.is_some() {
            *pool = None;
            *lid = None;
            flag.store(false, Ordering::Relaxed);
            mem::trim_working_set();
            info!("idle-unloaded TinyASR weights (ws={:.1} MB)", mem::working_set_mb());
        }
    };

    'worker: loop {
        let timeout = if pool.is_some() && models_cfg.idle_unload_seconds > 0 {
            let idle_dur = Duration::from_secs(models_cfg.idle_unload_seconds);
            Some(idle_dur.saturating_sub(last_activity.elapsed()))
        } else {
            None
        };

        let cmd = match timeout {
            Some(d) if d.is_zero() => {
                unload_all(&mut pool, &mut lid, &models_loaded);
                continue;
            }
            Some(d) => match rx.recv_timeout(d) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => {
                    unload_all(&mut pool, &mut lid, &models_loaded);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => break,
            },
        };

        match cmd {
            WorkerCmd::UnloadNow => unload_all(&mut pool, &mut lid, &models_loaded),
            WorkerCmd::UpdateConfig {
                models,
                auto_detect: new_auto,
                post: new_post,
                history_enabled,
                history_max,
                restore_delay_ms: new_delay,
            } => {
                let need_reload = models.threads != models_cfg.threads
                    || models.active_packs != models_cfg.active_packs
                    || models.default_pack != models_cfg.default_pack;
                models_cfg = models;
                auto_detect = new_auto;
                post = new_post;
                history = HistoryStore::new(&history_path, history_enabled, history_max);
                restore_delay_ms = new_delay;
                if need_reload {
                    unload_all(&mut pool, &mut lid, &models_loaded);
                }
                last_activity = Instant::now();
            }
            WorkerCmd::Start { language } => {
                last_activity = Instant::now();
                if pool.is_none() {
                    match EnginePool::load(&models_dir, &models_cfg) {
                        Ok(p) => {
                            if auto_detect && p.loaded_pack_count() > 1 {
                                lid = LidDetector::load(&models_dir).ok();
                            }
                            pool = Some(p);
                            models_loaded.store(true, Ordering::Relaxed);
                        }
                        Err(e) => {
                            error!("failed to load TinyASR models: {e}");
                            let _ = ui_tx.try_send(UiEvent::State(OverlayState::Error(format!(
                                "Model error: {e}"
                            ))));
                            let _ = ui_tx.try_send(UiEvent::Tray(TrayStatus::Error));
                            continue;
                        }
                    }
                }

                // Scoped inner session loop guarantees `pool` is never dropped/unloaded mid-session.
                if let Some(p) = pool.as_ref() {
                    let wait_lid = auto_detect && lid.is_some() && p.loaded_pack_count() > 1;
                    let should_shutdown = run_one_session(
                        &rx,
                        p,
                        lid.as_mut(),
                        wait_lid,
                        &language,
                        &post,
                        &history,
                        restore_delay_ms,
                        &ui_tx,
                        &last_transcript,
                    );
                    last_activity = Instant::now();
                    mem::trim_working_set();
                    if should_shutdown {
                        break 'worker;
                    }
                }
            }
            WorkerCmd::Audio(_) | WorkerCmd::Stop | WorkerCmd::Cancel => {}
            WorkerCmd::Shutdown => break 'worker,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_one_session(
    rx: &Receiver<WorkerCmd>,
    pool: &EnginePool,
    mut lid: Option<&mut LidDetector>,
    mut waiting_for_lid: bool,
    initial_lang: &str,
    post: &DeterministicProcessor,
    history: &HistoryStore,
    restore_delay_ms: u64,
    ui_tx: &Sender<UiEvent>,
    last_transcript: &Arc<Mutex<String>>,
) -> bool {
    let session_started = Instant::now();
    let mut session_lang = initial_lang.to_string();
    let mut lid_buf: Vec<f32> = Vec::new();
    let mut session = if waiting_for_lid {
        None
    } else {
        match pool.start_session(initial_lang) {
            Ok(s) => Some(s),
            Err(e) => {
                error!("failed to start TinyASR session: {e}");
                let _ = ui_tx.try_send(UiEvent::State(OverlayState::Error(format!(
                    "ASR error: {e}"
                ))));
                let _ = ui_tx.try_send(UiEvent::Tray(TrayStatus::Error));
                return false;
            }
        }
    };

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCmd::Audio(pcm) => {
                if waiting_for_lid {
                    lid_buf.extend_from_slice(&pcm);
                    if lid_buf.len() >= LID_BUFFER_SAMPLES {
                        let all_langs = pool.available_languages();
                        let chosen = detect_or_default(
                            lid.as_deref_mut(),
                            &lid_buf,
                            &all_langs,
                            &session_lang,
                        );
                        session_lang = chosen.clone();
                        waiting_for_lid = false;
                        match pool.start_session(&chosen) {
                            Ok(mut s) => {
                                if let Some(preview) = s.push(&lid_buf) {
                                    let _ = ui_tx.try_send(UiEvent::Partial(preview));
                                }
                                session = Some(s);
                            }
                            Err(e) => error!("failed to start LID session ({chosen}): {e}"),
                        }
                        lid_buf.clear();
                    }
                    continue;
                }
                if let Some(s) = session.as_mut()
                    && let Some(preview) = s.push(&pcm)
                {
                    let _ = ui_tx.try_send(UiEvent::Partial(preview));
                }
            }
            WorkerCmd::Stop => {
                let duration_ms = session_started.elapsed().as_millis() as u64;
                if waiting_for_lid && !lid_buf.is_empty() {
                    let all_langs = pool.available_languages();
                    let chosen = detect_or_default(
                        lid.as_deref_mut(),
                        &lid_buf,
                        &all_langs,
                        &session_lang,
                    );
                    session_lang = chosen.clone();
                    if let Ok(mut s) = pool.start_session(&chosen) {
                        let _ = s.push(&lid_buf);
                        session = Some(s);
                    }
                }
                let raw = session.map(|s| s.finish()).unwrap_or_default();
                let ctx = ProcessContext {
                    language: &session_lang,
                };
                let clean = post.process(&raw, &ctx);
                if clean.trim().is_empty() {
                    let _ = ui_tx.try_send(UiEvent::State(OverlayState::Done("No speech".into())));
                    return false;
                }
                // Privacy fix: never log dictated plaintext, only metadata.
                info!(
                    "dictated ({duration_ms} ms, {session_lang}, {} chars)",
                    clean.chars().count()
                );
                if let Ok(mut last) = last_transcript.lock() {
                    *last = clean.clone();
                }
                if let Err(e) = history.append(&session_lang, duration_ms, &clean) {
                    warn!("failed to write history: {e}");
                }
                match clipboard::inject_text(&clean, restore_delay_ms) {
                    Ok(()) => {
                        let _ = ui_tx.try_send(UiEvent::State(OverlayState::Done(clean)));
                    }
                    Err(e) => {
                        error!("clipboard injection failed: {e}");
                        let _ = ui_tx.try_send(UiEvent::State(OverlayState::Error(format!(
                            "Paste failed: {e}"
                        ))));
                        let _ = ui_tx.try_send(UiEvent::Tray(TrayStatus::Error));
                    }
                }
                return false;
            }
            WorkerCmd::Cancel | WorkerCmd::UnloadNow => return false,
            WorkerCmd::Shutdown => return true,
            WorkerCmd::Start { .. } | WorkerCmd::UpdateConfig { .. } => {}
        }
    }
    true
}

fn detect_or_default(
    lid: Option<&mut LidDetector>,
    pcm: &[f32],
    all_langs: &[String],
    fallback: &str,
) -> String {
    let Some(det) = lid else {
        return fallback.to_string();
    };
    let refs: Vec<&str> = all_langs.iter().map(|s| s.as_str()).collect();
    if let Some((lang, prob)) = det.detect(pcm, &refs) {
        info!("tinylid selected {lang:?} (p={prob:.2})");
        lang
    } else {
        fallback.to_string()
    }
}

pub fn run_mic_test(paths: &AppPaths, cfg: &Config, seconds: u64) -> Result<()> {
    let pool = EnginePool::load(&paths.models_dir, &cfg.models)?;
    let mut session = pool.start_session(&cfg.models.default_language)?;
    let (tx, rx) = bounded::<AudioPacket>(256);
    println!("Recording for {seconds} seconds... speak now!");
    let cap = start_capture(&cfg.audio.device, tx)?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        while let Ok(pkt) = rx.try_recv() {
            if let AudioPacket::Pcm(pcm) = pkt
                && let Some(preview) = session.push(&pcm)
            {
                print!("\r{preview}    ");
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    drop(cap);
    while let Ok(pkt) = rx.try_recv() {
        if let AudioPacket::Pcm(pcm) = pkt {
            let _ = session.push(&pcm);
        }
    }
    let final_text = session.finish();
    let post = DeterministicProcessor::from_config(&cfg.post_process);
    let clean = post.process(
        &final_text,
        &ProcessContext {
            language: &cfg.models.default_language,
        },
    );
    println!("\n--- Final Transcript ---\n{clean}");
    Ok(())
}

pub fn ensure_paths_and_config() -> Result<(AppPaths, Config)> {
    let paths = AppPaths::resolve()?;
    let cfg = Config::load_or_create(&paths).context("failed to load TinyFlow config")?;
    Ok((paths, cfg))
}
