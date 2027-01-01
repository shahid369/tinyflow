use anyhow::{Context, Result, bail};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub hotkey: HotkeyConfig,
    pub audio: AudioConfig,
    pub models: ModelsConfig,
    pub post_process: PostProcessConfig,
    pub injection: InjectionConfig,
    pub overlay: OverlayConfig,
    pub history: HistoryConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub keys: Vec<String>,
    pub chord_window_ms: u64,
    pub typing_cooldown_ms: u64,
    pub stop_on: StopOn,
    pub cancel_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopOn {
    AnyKeyUp,
    BothKeysUp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    pub device: String,
    pub chimes_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelsConfig {
    pub default_pack: String,
    pub default_language: String,
    pub active_packs: Vec<String>,
    pub auto_detect_language: bool,
    pub threads: usize,
    /// Unload ASR weights from RAM after this many seconds idle (0 = keep warm forever).
    pub idle_unload_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PostProcessConfig {
    pub strip_fillers: bool,
    pub filler_words: Vec<String>,
    pub append_trailing_space: bool,
    pub replacements: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InjectionConfig {
    pub clipboard_restore_delay_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayConfig {
    pub enabled: bool,
    pub position: OverlayPosition,
    pub show_partial_text: bool,
    pub max_partial_chars: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayPosition {
    BottomCenter,
    TopCenter,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryConfig {
    pub enabled: bool,
    pub max_entries: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: HotkeyConfig::default(),
            audio: AudioConfig::default(),
            models: ModelsConfig::default(),
            post_process: PostProcessConfig::default(),
            injection: InjectionConfig::default(),
            overlay: OverlayConfig::default(),
            history: HistoryConfig::default(),
        }
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            keys: vec!["D".into(), "F".into()],
            chord_window_ms: 50,
            typing_cooldown_ms: 0,
            stop_on: StopOn::AnyKeyUp,
            cancel_key: "Escape".into(),
        }
    }
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            device: "default".into(),
            chimes_enabled: true,
        }
    }
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            default_pack: "en-ru-uk".into(),
            default_language: "en".into(),
            active_packs: vec!["en-ru-uk".into()],
            auto_detect_language: false,
            threads: 2,
            idle_unload_seconds: 30,
        }
    }
}

impl Default for PostProcessConfig {
    fn default() -> Self {
        Self {
            strip_fillers: false,
            filler_words: vec!["um".into(), "uh".into(), "er".into(), "ah".into()],
            append_trailing_space: false,
            replacements: BTreeMap::new(),
        }
    }
}

impl Default for InjectionConfig {
    fn default() -> Self {
        Self {
            clipboard_restore_delay_ms: 180,
        }
    }
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            position: OverlayPosition::BottomCenter,
            show_partial_text: true,
            max_partial_chars: 72,
        }
    }
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries: 500,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
    pub config_file: PathBuf,
    pub models_dir: PathBuf,
    pub history_file: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        let proj = ProjectDirs::from("", "", "tinyflow")
            .context("could not resolve %APPDATA%\\tinyflow directory")?;
        let root = proj.config_dir().to_path_buf();
        Ok(Self {
            config_file: root.join("config.toml"),
            models_dir: root.join("models"),
            history_file: root.join("history.jsonl"),
            root,
        })
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.root)
            .with_context(|| format!("failed to create {}", self.root.display()))?;
        fs::create_dir_all(&self.models_dir)
            .with_context(|| format!("failed to create {}", self.models_dir.display()))?;
        Ok(())
    }
}

impl Config {
    pub fn load_or_create(paths: &AppPaths) -> Result<Self> {
        paths.ensure_dirs()?;
        if !paths.config_file.exists() {
            let cfg = Config::default();
            cfg.save(paths)?;
            return Ok(cfg);
        }
        let raw = fs::read_to_string(&paths.config_file)
            .with_context(|| format!("failed to read {}", paths.config_file.display()))?;
        let cfg: Config = toml::from_str(&raw)
            .with_context(|| format!("failed to parse {}", paths.config_file.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        paths.ensure_dirs()?;
        let text = toml::to_string_pretty(self).context("failed to serialize config.toml")?;
        fs::write(&paths.config_file, text)
            .with_context(|| format!("failed to write {}", paths.config_file.display()))?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if self.hotkey.keys.len() != 2 {
            bail!(
                "hotkey.keys must contain exactly 2 key names, got {}",
                self.hotkey.keys.len()
            );
        }
        if self.hotkey.keys[0].eq_ignore_ascii_case(&self.hotkey.keys[1]) {
            bail!("hotkey.keys must contain 2 distinct keys");
        }
        if !(15..=250).contains(&self.hotkey.chord_window_ms) {
            bail!(
                "hotkey.chord_window_ms must be between 15 and 250, got {}",
                self.hotkey.chord_window_ms
            );
        }
        if self.models.active_packs.is_empty() {
            bail!("models.active_packs must contain at least one pack");
        }
        if self.models.threads == 0 || self.models.threads > 32 {
            bail!(
                "models.threads must be between 1 and 32, got {}",
                self.models.threads
            );
        }
        if self.models.idle_unload_seconds > 86_400 {
            bail!("models.idle_unload_seconds must be <= 86400");
        }
        if self.injection.clipboard_restore_delay_ms > 2_000 {
            bail!("injection.clipboard_restore_delay_ms must be <= 2000");
        }
        if self.post_process.filler_words.len() > 200 {
            bail!("post_process.filler_words must contain <= 200 entries");
        }
        if self.post_process.replacements.len() > 500 {
            bail!("post_process.replacements must contain <= 500 entries");
        }
        if self.history.max_entries > 10_000 {
            bail!("history.max_entries must be <= 10000");
        }
        // Validate configured key names eagerly so broken configs fail before installing hooks.
        let _ = parse_vk_code(&self.hotkey.keys[0])?;
        let _ = parse_vk_code(&self.hotkey.keys[1])?;
        let _ = parse_vk_code(&self.hotkey.cancel_key)?;
        Ok(())
    }
}

/// Maps human-readable key names (e.g. "D", "F", "Escape", "Space", "F9") to Win32 virtual-key codes.
pub fn parse_vk_code(name: &str) -> Result<u32> {
    let trimmed = name.trim();
    if trimmed.len() == 1 {
        let ch = trimmed.chars().next().unwrap().to_ascii_uppercase();
        if ch.is_ascii_alphabetic() || ch.is_ascii_digit() {
            return Ok(ch as u32);
        }
    }
    let upper = trimmed.to_ascii_uppercase();
    let vk = match upper.as_str() {
        "ESCAPE" | "ESC" => 0x1B,
        "SPACE" => 0x20,
        "TAB" => 0x09,
        "ENTER" | "RETURN" => 0x0D,
        "BACKSPACE" => 0x08,
        "CAPSLOCK" => 0x14,
        "F1" => 0x70,
        "F2" => 0x71,
        "F3" => 0x72,
        "F4" => 0x73,
        "F5" => 0x74,
        "F6" => 0x75,
        "F7" => 0x76,
        "F8" => 0x77,
        "F9" => 0x78,
        "F10" => 0x79,
        "F11" => 0x7A,
        "F12" => 0x7B,
        "OEM_3" | "BACKQUOTE" | "GRAVE" => 0xC0,
        "SEMICOLON" => 0xBA,
        "QUOTE" => 0xDE,
        "COMMA" => 0xBC,
        "PERIOD" => 0xBE,
        "SLASH" => 0xBF,
        _ => bail!("unsupported key name in config.toml: {name:?}"),
    };
    Ok(vk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        let cfg = Config::default();
        assert!(cfg.validate().is_ok());
        assert_eq!(parse_vk_code(&cfg.hotkey.keys[0]).unwrap(), b'D' as u32);
        assert_eq!(parse_vk_code(&cfg.hotkey.keys[1]).unwrap(), b'F' as u32);
        assert_eq!(parse_vk_code(&cfg.hotkey.cancel_key).unwrap(), 0x1B);
    }

    #[test]
    fn config_roundtrip_toml() {
        let cfg = Config::default();
        let s = toml::to_string_pretty(&cfg).unwrap();
        let parsed: Config = toml::from_str(&s).unwrap();
        assert!(parsed.validate().is_ok());
        assert_eq!(parsed.hotkey.chord_window_ms, 50);
    }

    #[test]
    fn invalid_hotkey_keys_rejected() {
        let mut cfg = Config::default();
        cfg.hotkey.keys = vec!["D".into(), "d".into()];
        assert!(cfg.validate().is_err());
        cfg.hotkey.keys = vec!["D".into()];
        assert!(cfg.validate().is_err());
    }
}
