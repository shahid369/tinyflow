use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryEntry {
    pub timestamp_unix_ms: u64,
    pub duration_ms: u64,
    pub language: String,
    pub text: String,
}

pub struct HistoryStore {
    enabled: bool,
    max_entries: usize,
    path: std::path::PathBuf,
}

impl HistoryStore {
    pub fn new(path: impl AsRef<Path>, enabled: bool, max_entries: usize) -> Self {
        Self {
            enabled,
            max_entries,
            path: path.as_ref().to_path_buf(),
        }
    }

    pub fn append(&self, language: &str, duration_ms: u64, text: &str) -> Result<()> {
        if !self.enabled || self.max_entries == 0 || text.trim().is_empty() {
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let entry = HistoryEntry {
            timestamp_unix_ms: ts,
            duration_ms,
            language: language.to_string(),
            text: text.to_string(),
        };
        let mut line = serde_json::to_string(&entry).context("serialize history entry")?;
        line.push('\n');

        {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .with_context(|| format!("open history {}", self.path.display()))?;
            file.write_all(line.as_bytes())?;
        }

        self.prune_if_needed()?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        if self.path.exists() {
            fs::remove_file(&self.path)
                .with_context(|| format!("failed to clear {}", self.path.display()))?;
        }
        Ok(())
    }

    pub fn read_recent(&self, limit: usize) -> Vec<HistoryEntry> {
        if !self.path.exists() || limit == 0 {
            return Vec::new();
        }
        let Ok(content) = read_capped_tail(&self.path, 2 * 1024 * 1024) else {
            return Vec::new();
        };
        content
            .lines()
            .rev()
            .filter_map(|line| serde_json::from_str::<HistoryEntry>(line).ok())
            .take(limit)
            .collect()
    }

    fn prune_if_needed(&self) -> Result<()> {
        let content = read_capped_tail(&self.path, 2 * 1024 * 1024)?;
        let lines: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.len() <= self.max_entries {
            return Ok(());
        }
        let start = lines.len() - self.max_entries;
        let mut out = lines[start..].join("\n");
        out.push('\n');
        fs::write(&self.path, out)?;
        Ok(())
    }
}

fn read_capped_tail(path: &Path, max_bytes: u64) -> Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = fs::File::open(path)?;
    let len = f.metadata()?.len();
    let skip_first_partial = len > max_bytes;
    if skip_first_partial {
        f.seek(SeekFrom::Start(len - max_bytes))?;
    }
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let s = String::from_utf8_lossy(&buf);
    if skip_first_partial
        && let Some(pos) = s.find('\n')
    {
        return Ok(s[pos + 1..].to_string());
    }
    Ok(s.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_store_writes_nothing() {
        let path = std::env::temp_dir().join("tinyflow_test_disabled_history.jsonl");
        let _ = fs::remove_file(&path);
        let store = HistoryStore::new(&path, false, 10);
        store.append("en", 500, "hello world").unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn prunes_to_max_entries() {
        let path = std::env::temp_dir().join("tinyflow_test_prune_history.jsonl");
        let _ = fs::remove_file(&path);
        let store = HistoryStore::new(&path, true, 3);
        for i in 0..5 {
            store.append("en", 1000 + i, &format!("msg {i}")).unwrap();
        }
        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3);
        let first: HistoryEntry = serde_json::from_str(lines[0]).unwrap();
        let last: HistoryEntry = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(first.text, "msg 2");
        assert_eq!(last.text, "msg 4");
        let _ = fs::remove_file(&path);
    }
}
