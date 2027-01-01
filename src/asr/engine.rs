use crate::asr::models;
use crate::config::ModelsConfig;
use anyhow::{Context, Result, anyhow, bail};
use std::collections::BTreeMap;
use std::path::Path;
use tinyasr::{Event, Models, Options, Session, Word};
use tracing::{info, warn};

/// Holds all loaded TinyASR language packs (kept warm in RAM for instant start on chord press).
pub struct EnginePool {
    packs: BTreeMap<String, Models>,
    lang_to_pack: BTreeMap<String, String>,
    pub default_pack: String,
    pub default_language: String,
}

impl EnginePool {
    pub fn load(models_dir: &Path, cfg: &ModelsConfig) -> Result<Self> {
        let vad = models::vad_path(models_dir);
        if !vad.exists() {
            bail!(
                "missing Silero VAD model at {}. Run `tinyflow models pull --defaults` first.",
                vad.display()
            );
        }

        let mut packs = BTreeMap::new();
        let mut lang_to_pack = BTreeMap::new();

        for pack_name in &cfg.active_packs {
            let resolved = models::find_pack(models_dir, pack_name)?;
            if !resolved.is_installed() {
                warn!(
                    "active pack {:?} not found at {} (skipping; run `tinyflow models pull {}`)",
                    pack_name,
                    resolved.local_file.display(),
                    resolved.pack_name
                );
                continue;
            }
            let mut m = Models::load_file(&resolved.local_file, &vad)
                .map_err(|e| anyhow!("failed to load pack {}: {e}", resolved.pack_name))?;
            m.set_threads(cfg.threads);
            let langs: Vec<String> = m.langs().iter().map(|s| s.to_string()).collect();
            info!(
                "loaded TinyASR pack {:?} (langs: {}, threads: {})",
                resolved.pack_name,
                langs.join(", "),
                cfg.threads
            );
            for l in &langs {
                lang_to_pack
                    .entry(normalize_lang(l))
                    .or_insert_with(|| resolved.pack_name.clone());
                let base = l.split(['-', '_']).next().unwrap_or(l);
                lang_to_pack
                    .entry(normalize_lang(base))
                    .or_insert_with(|| resolved.pack_name.clone());
            }
            packs.insert(resolved.pack_name, m);
        }

        if packs.is_empty() {
            bail!(
                "no TinyASR language packs are installed in {}. Run `tinyflow models pull --defaults` first.",
                models_dir.display()
            );
        }

        let default_pack = if packs.contains_key(&cfg.default_pack) {
            cfg.default_pack.clone()
        } else {
            packs.keys().next().unwrap().clone()
        };

        let default_language = cfg.default_language.clone();
        Ok(Self {
            packs,
            lang_to_pack,
            default_pack,
            default_language,
        })
    }

    pub fn loaded_pack_count(&self) -> usize {
        self.packs.len()
    }

    pub fn available_languages(&self) -> Vec<String> {
        let mut out = Vec::new();
        for m in self.packs.values() {
            for l in m.langs() {
                let s = l.to_string();
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        out
    }

    pub fn pack_for_language(&self, lang: &str) -> Option<&str> {
        let key = normalize_lang(lang);
        if let Some(p) = self.lang_to_pack.get(&key) {
            return Some(p.as_str());
        }
        let base = key.split('-').next().unwrap_or(&key);
        self.lang_to_pack.get(base).map(|s| s.as_str())
    }

    pub fn start_session(&self, language: &str) -> Result<LiveSession<'_>> {
        let (pack_name, lang_to_use) = match self.pack_for_language(language) {
            Some(p) => (p, language),
            None => {
                warn!(
                    "language {language:?} not present in loaded packs, falling back to {}",
                    self.default_language
                );
                (self.default_pack.as_str(), self.default_language.as_str())
            }
        };
        let models = self
            .packs
            .get(pack_name)
            .with_context(|| format!("pack {pack_name:?} not loaded"))?;
        let session = Session::new(models, lang_to_use, Options::default())
            .map_err(|e| anyhow!("TinyASR Session::new({lang_to_use:?}) failed: {e}"))?;
        Ok(LiveSession {
            session,
            language: lang_to_use.to_string(),
            committed: Vec::new(),
            last_partial: String::new(),
        })
    }
}

pub struct LiveSession<'m> {
    session: Session<'m>,
    #[allow(dead_code)]
    pub language: String,
    committed: Vec<Word>,
    last_partial: String,
}

impl<'m> LiveSession<'m> {
    /// Pushes 16 kHz mono f32 PCM and returns updated preview text if changed.
    pub fn push(&mut self, pcm: &[f32]) -> Option<String> {
        let events = self.session.push(pcm);
        self.apply_events(events)
    }

    /// Finalizes the session and returns the complete transcript text.
    pub fn finish(mut self) -> String {
        let events = self.session.finish();
        let _ = self.apply_events(events);
        join_words(&self.committed)
    }

    fn apply_events(&mut self, events: Vec<Event>) -> Option<String> {
        let mut changed = false;
        for ev in events {
            match ev {
                Event::Commit(words) => {
                    self.committed.extend(words);
                    self.last_partial.clear();
                    changed = true;
                }
                Event::Replace(words) => {
                    self.committed = words;
                    self.last_partial.clear();
                    changed = true;
                }
                Event::Partial { open, tail } => {
                    let mut preview = join_words(&open);
                    let tail_s = join_words(&tail);
                    if !tail_s.is_empty() {
                        if !preview.is_empty() {
                            preview.push(' ');
                        }
                        preview.push_str(&tail_s);
                    }
                    self.last_partial = preview;
                    changed = true;
                }
                Event::Eou { .. } => {}
            }
        }
        if !changed {
            return None;
        }
        let mut full = join_words(&self.committed);
        if !self.last_partial.is_empty() {
            if !full.is_empty() {
                full.push(' ');
            }
            full.push_str(&self.last_partial);
        }
        Some(full)
    }
}

pub fn join_words(words: &[Word]) -> String {
    let mut out = String::new();
    for w in words {
        let t = w.text.trim();
        if t.is_empty() {
            continue;
        }
        if !out.is_empty() && !w.join {
            out.push(' ');
        }
        out.push_str(t);
    }
    out
}

fn normalize_lang(code: &str) -> String {
    code.trim().to_ascii_lowercase().replace('_', "-")
}
