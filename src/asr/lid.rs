use crate::asr::models;
use anyhow::{Result, anyhow};
use std::fs;
use std::path::Path;
use tracing::info;

pub struct LidDetector {
    model: tinyasr::lid::Model,
}

impl LidDetector {
    pub fn load(models_dir: &Path) -> Result<Self> {
        let lid_file = models::lid_path(models_dir);
        let vad_file = models::vad_path(models_dir);
        let lid_bytes = fs::read(&lid_file)
            .map_err(|e| anyhow!("failed to read {}: {e}", lid_file.display()))?;
        let mut model = tinyasr::lid::Model::from_bytes(&lid_bytes)
            .map_err(|e| anyhow!("failed to load tinylid: {e}"))?;
        if vad_file.exists() {
            let vad_bytes = fs::read(&vad_file)?;
            model
                .set_vad(&vad_bytes)
                .map_err(|e| anyhow!("failed to bind VAD to tinylid: {e}"))?;
        }
        info!("loaded tinylid from {}", lid_file.display());
        Ok(Self { model })
    }

    /// Detects the most probable language among `candidates` from 16 kHz mono PCM.
    pub fn detect(&mut self, pcm: &[f32], candidates: &[&str]) -> Option<(String, f32)> {
        if candidates.len() <= 1 {
            return candidates.first().map(|c| (c.to_string(), 1.0));
        }
        self.model.detect(pcm, candidates)
    }
}
