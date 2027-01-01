use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::info;

const EMBEDDED_MANIFEST: &str = include_str!("../../assets/models.json");
const ALLOWED_MODEL_URL_PREFIX: &str =
    "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/";
/// Hard decompression cap (128 MiB) protects against malformed/malicious gzip bombs.
const MAX_UNPACKED_MODEL_BYTES: u64 = 128 * 1024 * 1024;

pub const VAD_KEY: &str = "silero-vad";
pub const LID_KEY: &str = "tinylid";
pub const PAR_KEY: &str = "tinypar";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ManifestEntry {
    pub languages: Vec<String>,
    pub model: String,
    pub version: u32,
}

#[derive(Debug, Clone)]
pub struct ResolvedPack {
    pub pack_name: String,
    pub languages: Vec<String>,
    pub url: String,
    #[allow(dead_code)]
    pub version: u32,
    pub local_file: PathBuf,
    pub is_helper: bool,
}

impl ResolvedPack {
    pub fn is_installed(&self) -> bool {
        self.local_file.exists()
    }
}

pub fn load_manifest() -> Result<Vec<ManifestEntry>> {
    serde_json::from_str(EMBEDDED_MANIFEST).context("failed to parse embedded models.json")
}

/// Resolves compatible packs for the linked `tinyasr::version()` following TinyASR's INTEGRATION.md rule.
pub fn resolve_all_packs(models_dir: &Path) -> Result<Vec<ResolvedPack>> {
    let entries = load_manifest()?;
    let lib_ver = tinyasr::version();

    // Per-code best entry with version <= lib_ver
    let mut best: BTreeMap<String, &ManifestEntry> = BTreeMap::new();
    for entry in &entries {
        if entry.version > lib_ver {
            continue;
        }
        for code in &entry.languages {
            let key = code.to_ascii_lowercase().replace('_', "-");
            let replace = match best.get(&key) {
                None => true,
                Some(prev) => entry.version > prev.version,
            };
            if replace {
                best.insert(key, entry);
            }
        }
    }

    // Deduplicate by URL while preserving manifest order
    let mut seen_urls: BTreeMap<String, ResolvedPack> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for entry in best.into_values() {
        if seen_urls.contains_key(&entry.model) {
            continue;
        }
        let pack_name = pack_name_from_url(&entry.model);
        let filename = unpacked_filename_from_url(&entry.model);
        let is_helper = entry
            .languages
            .iter()
            .all(|l| matches!(l.as_str(), VAD_KEY | LID_KEY | PAR_KEY));
        order.push(entry.model.clone());
        seen_urls.insert(
            entry.model.clone(),
            ResolvedPack {
                pack_name,
                languages: entry.languages.clone(),
                url: entry.model.clone(),
                version: entry.version,
                local_file: models_dir.join(filename),
                is_helper,
            },
        );
    }

    let mut packs: Vec<ResolvedPack> = order
        .into_iter()
        .filter_map(|u| seen_urls.remove(&u))
        .collect();
    packs.sort_by(|a, b| a.is_helper.cmp(&b.is_helper).then(a.pack_name.cmp(&b.pack_name)));
    Ok(packs)
}

pub fn find_pack(models_dir: &Path, name_or_lang: &str) -> Result<ResolvedPack> {
    let needle = name_or_lang.trim().to_ascii_lowercase().replace('_', "-");
    let packs = resolve_all_packs(models_dir)?;
    if let Some(p) = packs
        .iter()
        .find(|p| p.pack_name.to_ascii_lowercase() == needle)
    {
        return Ok(p.clone());
    }
    if let Some(p) = packs.iter().find(|p| {
        p.languages
            .iter()
            .any(|l| l.to_ascii_lowercase().replace('_', "-") == needle)
    }) {
        return Ok(p.clone());
    }
    bail!(
        "model pack or language {name_or_lang:?} not found in TinyASR manifest (version <= {})",
        tinyasr::version()
    );
}

pub fn vad_path(models_dir: &Path) -> PathBuf {
    models_dir.join("silero_vad.onnx")
}

pub fn lid_path(models_dir: &Path) -> PathBuf {
    models_dir.join("tinylid.bin")
}

pub fn pull_pack(models_dir: &Path, name: &str) -> Result<PathBuf> {
    fs::create_dir_all(models_dir)?;
    let pack = find_pack(models_dir, name)?;
    if pack.is_installed() {
        info!("{} already installed at {}", pack.pack_name, pack.local_file.display());
        return Ok(pack.local_file);
    }
    download_and_gunzip(&pack.url, &pack.local_file, &pack.pack_name)?;
    Ok(pack.local_file)
}

pub fn pull_defaults(models_dir: &Path, default_pack: &str, with_lid: bool) -> Result<()> {
    pull_pack(models_dir, VAD_KEY)?;
    pull_pack(models_dir, default_pack)?;
    if with_lid {
        pull_pack(models_dir, LID_KEY)?;
    }
    Ok(())
}

pub fn remove_pack(models_dir: &Path, name: &str) -> Result<()> {
    let pack = find_pack(models_dir, name)?;
    if !pack.is_installed() {
        bail!("pack {} is not installed", pack.pack_name);
    }
    fs::remove_file(&pack.local_file)
        .with_context(|| format!("failed to remove {}", pack.local_file.display()))?;
    println!("Removed {} ({})", pack.pack_name, pack.local_file.display());
    Ok(())
}

fn download_and_gunzip(url: &str, dest: &Path, label: &str) -> Result<()> {
    if !url.starts_with(ALLOWED_MODEL_URL_PREFIX) {
        bail!("refusing to download model from untrusted URL: {url}");
    }
    println!("Downloading {label} from {url} ...");
    let client = reqwest::blocking::Client::builder()
        .user_agent("tinyflow/0.1")
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .build()?;
    let resp = client
        .get(url)
        .send()
        .with_context(|| format!("HTTP GET failed for {url}"))?
        .error_for_status()
        .with_context(|| format!("HTTP error for {url}"))?;

    let tmp_path = dest.with_extension("tmp");
    let result = (|| -> Result<u64> {
        let mut decoder = GzDecoder::new(resp).take(MAX_UNPACKED_MODEL_BYTES + 1);
        let mut out = File::create(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        let bytes = io::copy(&mut decoder, &mut out)
            .with_context(|| format!("failed to download/decompress {label}"))?;
        if bytes > MAX_UNPACKED_MODEL_BYTES {
            bail!("{label} exceeded maximum allowed unpacked size ({MAX_UNPACKED_MODEL_BYTES} bytes)");
        }
        out.flush()?;
        Ok(bytes)
    })();

    let bytes = match result {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
    };

    fs::rename(&tmp_path, dest)
        .with_context(|| format!("failed to finalize {}", dest.display()))?;
    let mib = bytes as f64 / (1024.0 * 1024.0);
    println!("Installed {label} ({mib:.1} MiB) -> {}", dest.display());
    Ok(())
}

fn unpacked_filename_from_url(url: &str) -> String {
    let raw = url.rsplit('/').next().unwrap_or("model.bin.gz");
    let stripped = raw.strip_suffix(".gz").unwrap_or(raw);
    Path::new(stripped)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains("..") && !n.contains(['/', '\\']))
        .unwrap_or("model.bin")
        .to_string()
}

fn pack_name_from_url(url: &str) -> String {
    let unpacked = unpacked_filename_from_url(url);
    unpacked
        .strip_suffix(".tzf")
        .or_else(|| unpacked.strip_suffix(".onnx"))
        .or_else(|| unpacked.strip_suffix(".bin"))
        .or_else(|| unpacked.strip_suffix(".tpar"))
        .unwrap_or(&unpacked)
        .to_string()
        .replace('_', "-")
}
