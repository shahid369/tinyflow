# TinyFlow

> **100% local, privacy-first Windows speech-to-text dictation powered by Telegram's TinyASR v10.**

Hold **`D` + `F`** together to start speaking, see a live animated waveform and streaming partial transcript in a floating dark pill overlay, and release to paste punctuated text straight into any Windows app — with **zero cloud calls, zero Ollama/LLM required, zero GPU usage, and ~5.5 MB idle physical RAM**.

---

## Highlights

- **100% Offline & Local** — embeds Telegram's **TinyASR v10** INT4 Zipformer/Zapformer engine (`~36.5 MiB` for English) directly inside a single **6.7 MB** native Rust binary. No Python, no Ollama, no telemetry, no network during dictation.
- **Hold-to-Talk `D` + `F` Chord** — pure unit-tested state machine detects simultaneous `D` + `F` within `50 ms`, suppresses them on activation, swallows trailing partner key-up, passes normal typing (`"pdf"`, `"handoff"`, `Ctrl+D`, `Win+D`) straight through, and lets you press **`Esc`** to cancel.
- **Ultra-Low RAM** — automatic **idle model unload** (`idle_unload_seconds = 30` default) + Windows `EmptyWorkingSet` trimming keeps idle physical RAM around **`~5.5 MB`** while reloading from OS page cache on your next `D+F` press (~100 ms).
- **Wispr Flow-Style Pill Overlay** — always-on-top, non-activating, click-through rounded pill with live waveform bars and streaming partial text (`#0F172A` slate + `#38BDF8` sky cyan).
- **Native Dark Management UI** — pure Win32 control panel (`0 MB` when closed, `< 2 MB` while open) with Windows 11 dark titlebar, rounded cards, live RAM monitor, mic picker, hotkey tuner, language pack downloader, custom dictionary editor, history viewer, and **Start with Windows** toggle.
- **Clipboard-Safe Injection** — snapshots previous UTF-16 clipboard text (capped at `1 MiB`), pastes via synthetic `Ctrl+V`, and restores the original clipboard only if unchanged (`GetClipboardSequenceNumber()`).
- **Security Hardened** — metadata-only logging (never logs dictated text), randomized per-process `SendInput` sentinel, `128 MiB` gzip-bomb cap, strict HTTPS Hugging Face URL prefix check, `ShellExecuteW`, single-instance mutex, and eager config validation.

---

## Architecture

```mermaid
flowchart LR
    KB["D+F Chord\n(WH_KEYBOARD_LL)"] --> APP["Coordinator\n(Main Thread)"]
    APP --> MIC["WASAPI Mic\n(cpal -> 16 kHz f32)"]
    MIC --> ASR["TinyASR v10\n(INT4 + Silero VAD\n+ optional tinylid)"]
    MIC --> PILL["Floating Pill\n(60 Hz Waveform)"]
    ASR --> PILL
    ASR --> POST["Deterministic Cleanup\n(Whitespace / Fillers /\nCustom Dictionary)"]
    POST --> INJ["Clipboard-Safe\nCtrl+V Injection"]
    POST --> HIST["Optional Local\nJSONL History"]
```

---

## Quick Start (Windows 11)

### Option 1: Installer (Recommended)

Run **`TinyFlow-Setup-0.1.0.exe`** (from GitHub Releases or built via [installer/tinyflow.iss](installer/tinyflow.iss)):
- Installs per-user to `%LOCALAPPDATA%\Programs\TinyFlow` (no admin prompt required)
- Adds Start Menu shortcuts (`TinyFlow` and `TinyFlow Manager`) and optional Desktop shortcut
- Registers **Start with Windows** (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\TinyFlow`) — toggleable anytime inside the Manager UI
- Downloads the default English model pack (`en-ru-uk.tzf` + `silero_vad.onnx`, ~39 MiB) on first install if missing
- Launches **TinyFlow Manager**

### Option 2: Build From Source

**Prerequisites:** Rust toolchain (`x86_64-pc-windows-msvc`), Visual Studio Build Tools (C++), and optionally [Inno Setup 6](https://jrsoftware.org/isinfo.php) to compile the installer.

```powershell
# Run unit tests
cargo test

# Build stripped release binary (target\release\tinyflow.exe)
cargo build --release

# Download default models (en-ru-uk + silero-vad)
.\target\release\tinyflow.exe models pull --defaults

# Optional: smoke-test your microphone for 5 seconds
.\target\release\tinyflow.exe test-mic --seconds 5

# Launch TinyFlow with the Manager UI open
.\target\release\tinyflow.exe ui
```

> **Note:** `vendor/tinyasr` vendors the Apache-2.0 source of [`dkaraush/tinyasr`](https://github.com/dkaraush/tinyasr) (v10, zero external dependencies, `#![deny(unsafe_code)]`) so builds stay lightweight and never clone the 2 GB upstream git repo containing all 38 model packs.

---

## CLI Commands

```powershell
tinyflow.exe                         # Run background tray app + pill overlay + D+F hook
tinyflow.exe ui                      # Run and open TinyFlow Manager immediately
tinyflow.exe models list             # List all TinyASR v10 packs & install status
tinyflow.exe models pull --defaults  # Download en-ru-uk + silero-vad
tinyflow.exe models pull hi-mr-ur --with-lid  # Add Hindi/Marathi/Urdu + tinylid auto-LID
tinyflow.exe models remove <pack>    # Delete an installed pack from disk
tinyflow.exe test-mic --seconds 5    # Live 5-second mic transcription test
tinyflow.exe paths                   # Print config, models, and history file paths
```

---

## Configuration

Config lives at `%APPDATA%\tinyflow\config\config.toml` (auto-created on first run; see [config.example.toml](config.example.toml)).  
Everything can be edited directly inside **TinyFlow Manager** (left-click the tray icon → **Save & Apply** reloads live without restarting):

| Tab | Key Settings |
| :--- | :--- |
| **General & Hotkey** | Key pair (`D`+`F`), chord window (`50 ms`), typing cooldown (`0` / `80 ms`), stop mode (`any_key_up` / `both_keys_up`), cancel key (`Escape`), microphone picker, chimes, pill overlay toggle & position, **Launch when Windows starts** |
| **Models & RAM** | Live RAM readout, **Unload Now** button, idle unload timer (`0` / `15` / `30` / `60` / `120` / `300 s`), CPU threads (`1–8`), default language, `tinylid` auto-detection, pack download/remove |
| **Post-Process** | Filler-word stripping toggle & list, trailing-space toggle, clipboard restore delay (`180 ms`), custom dictionary/snippet map (`trigger = replacement`) |
| **History & Privacy** | Save local text-only history toggle, max entries (`500`), recent transcripts viewer, Copy / Clear History, Open Data Folder |

---

## Privacy & Security

- **Raw audio is strictly ephemeral in RAM** — never written to disk.
- **No plaintext transcript logging** — logs record only metadata (`duration_ms`, `language`, `char_count`).
- **0 bytes network traffic** during startup and normal dictation. Network is only used when you explicitly download a model pack from `https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/`.
- **Optional local history** (`history.jsonl`) stores plaintext only if enabled and can be disabled or cleared in one click from **History & Privacy**.
- Hardened against gzip bombs (`128 MiB` cap), path traversal, clipboard heap leaks, static `SendInput` sentinel spoofing, PATH hijacking (`ShellExecuteW`), and duplicate instance hook conflicts.

---

## Troubleshooting

- **Paste doesn't work inside an elevated window (Task Manager / Admin Terminal):** Windows UIPI blocks `SendInput` from non-elevated processes into elevated apps. Run TinyFlow as Administrator only if needed.
- **Speed-typing words like `"pdf"` or `"handoff"` triggers dictation:** Lower `chord_window_ms` (e.g. `35–45 ms`) or set `typing_cooldown_ms = 80` in **General & Hotkey**.
- **Hotkey stops responding after sleep/wake:** Right-click the tray icon → **Re-hook Keyboard**.

---

## Project Layout

```text
tinyflow/
├── assets/
│   ├── models.json          # Embedded TinyASR v10 pack manifest
│   └── tinyflow.ico         # Multi-resolution app icon (16/32/48/256)
├── installer/
│   └── tinyflow.iss         # Inno Setup 6 installer script
├── src/
│   ├── app.rs               # Coordinator, single-instance guard, idle unload worker
│   ├── asr/                 # TinyASR pool, tinylid detector, hardened model downloader
│   ├── audio/               # cpal WASAPI capture, 16 kHz resampler, in-memory chimes
│   ├── hotkey/              # Pure-Rust chord FSM + WH_KEYBOARD_LL hook
│   ├── inject/              # Clipboard-safe UTF-16 Ctrl+V injector
│   ├── post_process/        # Deterministic cleanup & dictionary replacements
│   ├── ui/                  # Dark Win32 Manager UI, pill overlay, Win32 tray
│   ├── config.rs            # TOML config & strict validation
│   ├── history.rs           # Optional bounded JSONL history store
│   ├── mem.rs               # EmptyWorkingSet & live RAM monitor
│   └── startup.rs           # HKCU Run Windows startup toggle
├── vendor/tinyasr/          # Vendored Apache-2.0 TinyASR v10 runtime (zero deps)
├── build.rs                 # Embeds app icon & Windows version metadata
└── config.example.toml
```

---

## License

Licensed under the **Apache License 2.0** — see [LICENSE](LICENSE).  
Speech models & core runtime courtesy of **Telegram Messenger** (`TelegramMessenger/TinyASR` / `dkaraush/tinyasr`, Apache-2.0).
