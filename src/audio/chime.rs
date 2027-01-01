use std::f32::consts::PI;
use std::sync::OnceLock;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::core::PCWSTR;

#[derive(Debug, Clone, Copy)]
pub enum ChimeKind {
    Start,
    Stop,
    Cancel,
}

static START_WAV: OnceLock<Vec<u8>> = OnceLock::new();
static STOP_WAV: OnceLock<Vec<u8>> = OnceLock::new();
static CANCEL_WAV: OnceLock<Vec<u8>> = OnceLock::new();

pub fn play(kind: ChimeKind, enabled: bool) {
    if !enabled {
        return;
    }
    let wav = match kind {
        ChimeKind::Start => START_WAV.get_or_init(|| synth_tone(&[(587.3, 55), (880.0, 65)], 0.16)),
        ChimeKind::Stop => STOP_WAV.get_or_init(|| synth_tone(&[(784.0, 50), (523.2, 70)], 0.14)),
        ChimeKind::Cancel => CANCEL_WAV.get_or_init(|| synth_tone(&[(330.0, 65), (247.0, 85)], 0.14)),
    };
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(wav.as_ptr() as *const u16),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

/// Builds a tiny 22.05 kHz mono 16-bit PCM WAV buffer in memory (zero external asset files).
fn synth_tone(notes: &[(f32, u32)], volume: f32) -> Vec<u8> {
    let sr: u32 = 22_050;
    let mut pcm: Vec<i16> = Vec::new();
    for &(freq, dur_ms) in notes {
        let samples = (sr * dur_ms / 1000) as usize;
        let fade = (samples / 5).max(1);
        for i in 0..samples {
            let t = i as f32 / sr as f32;
            let env = if i < fade {
                i as f32 / fade as f32
            } else if i + fade > samples {
                (samples - i) as f32 / fade as f32
            } else {
                1.0
            };
            let s = (2.0 * PI * freq * t).sin() * env * volume;
            pcm.push((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
        }
    }

    let data_bytes = (pcm.len() * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for sample in pcm {
        buf.extend_from_slice(&sample.to_le_bytes());
    }
    buf
}
