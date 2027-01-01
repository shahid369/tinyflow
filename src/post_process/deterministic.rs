use crate::config::PostProcessConfig;
use crate::post_process::{ProcessContext, TextPostProcessor};

#[derive(Debug, Clone)]
pub struct DeterministicProcessor {
    strip_fillers: bool,
    filler_words: Vec<String>,
    replacements: Vec<(String, String)>, // sorted longest-first for deterministic matching
    append_trailing_space: bool,
}

impl DeterministicProcessor {
    pub fn from_config(cfg: &PostProcessConfig) -> Self {
        let mut replacements: Vec<(String, String)> = cfg
            .replacements
            .iter()
            .filter(|(k, _)| !k.trim().is_empty())
            .map(|(k, v)| (k.trim().to_string(), v.clone()))
            .collect();
        replacements.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

        let filler_words = cfg
            .filler_words
            .iter()
            .map(|w| w.trim().to_lowercase())
            .filter(|w| !w.is_empty())
            .collect();

        Self {
            strip_fillers: cfg.strip_fillers,
            filler_words,
            replacements,
            append_trailing_space: cfg.append_trailing_space,
        }
    }
}

impl TextPostProcessor for DeterministicProcessor {
    fn process(&self, input: &str, _ctx: &ProcessContext<'_>) -> String {
        let mut out = normalize_whitespace(input);
        if out.is_empty() {
            return out;
        }

        if self.strip_fillers && !self.filler_words.is_empty() {
            out = strip_filler_words(&out, &self.filler_words);
        }

        for (needle, replacement) in &self.replacements {
            out = replace_whole_phrase_ci(&out, needle, replacement);
        }

        out = cleanup_punctuation_spacing(&normalize_whitespace(&out));

        if self.append_trailing_space && !out.is_empty() {
            out.push(' ');
        }
        out
    }
}

fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '\''
}

fn strip_filler_words(input: &str, fillers: &[String]) -> String {
    let mut kept = Vec::new();
    for token in input.split_whitespace() {
        let lead_end = token
            .find(|c: char| is_word_char(c))
            .unwrap_or(token.len());
        let trail_start = token
            .rfind(|c: char| is_word_char(c))
            .map(|idx| idx + token[idx..].chars().next().unwrap().len_utf8())
            .unwrap_or(0);

        if lead_end >= trail_start {
            kept.push(token.to_string());
            continue;
        }

        let core = token[lead_end..trail_start].to_lowercase();
        if fillers.iter().any(|f| f == &core) {
            let lead = &token[..lead_end];
            let trail = &token[trail_start..];
            // Preserve sentence-ending punctuation if a filler sits at the end of a sentence.
            if let Some(last) = kept.last_mut()
                && trail.chars().any(|c| matches!(c, '.' | '!' | '?'))
                && !last.ends_with(['.', '!', '?'])
            {
                let end_char = trail.chars().find(|c| matches!(c, '.' | '!' | '?')).unwrap();
                last.push(end_char);
            }
            let _ = lead;
            continue;
        }
        kept.push(token.to_string());
    }
    let joined = kept.join(" ");
    cleanup_punctuation_spacing(&joined)
}

fn cleanup_punctuation_spacing(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    for i in 0..chars.len() {
        let c = chars[i];
        if c == ' ' && i + 1 < chars.len() && matches!(chars[i + 1], ',' | '.' | '!' | '?' | ';' | ':') {
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

fn replace_whole_phrase_ci(input: &str, needle: &str, replacement: &str) -> String {
    let hay_chars: Vec<(usize, char)> = input.char_indices().collect();
    let needle_lower: Vec<char> = needle.chars().flat_map(|c| c.to_lowercase()).collect();
    if needle_lower.is_empty() {
        return input.to_string();
    }

    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < hay_chars.len() {
        if i + needle_lower.len() <= hay_chars.len() {
            let start_ok = i == 0 || !is_word_char(hay_chars[i - 1].1);
            if start_ok {
                let mut matched = true;
                for (offset, expected) in needle_lower.iter().enumerate() {
                    let mut actual = hay_chars[i + offset].1.to_lowercase();
                    if actual.next() != Some(*expected) || actual.next().is_some() {
                        matched = false;
                        break;
                    }
                }
                let end_idx = i + needle_lower.len();
                let end_ok = end_idx == hay_chars.len() || !is_word_char(hay_chars[end_idx].1);
                if matched && end_ok {
                    out.push_str(replacement);
                    i = end_idx;
                    continue;
                }
            }
        }
        out.push(hay_chars[i].1);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn normalizes_whitespace_and_preserves_punctuation() {
        let p = DeterministicProcessor::from_config(&PostProcessConfig::default());
        let ctx = ProcessContext { language: "en" };
        assert_eq!(p.process("  Hello,   world!  ", &ctx), "Hello, world!");
    }

    #[test]
    fn strips_fillers_when_enabled() {
        let cfg = PostProcessConfig {
            strip_fillers: true,
            filler_words: vec!["um".into(), "uh".into()],
            append_trailing_space: false,
            replacements: BTreeMap::new(),
        };
        let p = DeterministicProcessor::from_config(&cfg);
        let ctx = ProcessContext { language: "en" };
        assert_eq!(p.process("So um, I think uh we should go.", &ctx), "So I think we should go.");
        assert_eq!(p.process("Let's build an umbrella.", &ctx), "Let's build an umbrella.");
    }

    #[test]
    fn applies_case_insensitive_whole_phrase_replacements() {
        let mut replacements = BTreeMap::new();
        replacements.insert("my email".into(), "dev@example.com".into());
        replacements.insert("mithi".into(), "Mithi".into());
        let cfg = PostProcessConfig {
            replacements,
            ..Default::default()
        };
        let p = DeterministicProcessor::from_config(&cfg);
        let ctx = ProcessContext { language: "en" };
        assert_eq!(
            p.process("Send it to My Email for mithi team.", &ctx),
            "Send it to dev@example.com for Mithi team."
        );
    }

    #[test]
    fn appends_trailing_space_only_when_configured() {
        let cfg = PostProcessConfig {
            append_trailing_space: true,
            ..Default::default()
        };
        let p = DeterministicProcessor::from_config(&cfg);
        let ctx = ProcessContext { language: "en" };
        assert_eq!(p.process("hello", &ctx), "hello ");
        assert_eq!(p.process("   ", &ctx), "");
    }
}
