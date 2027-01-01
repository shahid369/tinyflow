use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use crossbeam_channel::Sender;
use tracing::{error, info};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
const CHUNK_SAMPLES: usize = 1024; // ~64 ms at 16 kHz

pub enum AudioPacket {
    Pcm(Vec<f32>),
    Level(f32),
}

pub struct ActiveCapture {
    _stream: Stream,
}

/// Lists available microphone input device names (starting with "default").
pub fn list_input_devices() -> Vec<String> {
    let mut out = vec!["default".to_string()];
    let host = cpal::default_host();
    if let Ok(devices) = host.input_devices() {
        for dev in devices {
            if let Ok(name) = dev.name()
                && !name.trim().is_empty()
                && !out.iter().any(|existing| existing == &name)
            {
                out.push(name);
            }
        }
    }
    out
}

pub fn start_capture(device_name: &str, tx: Sender<AudioPacket>) -> Result<ActiveCapture> {
    let host = cpal::default_host();
    let device = if device_name.eq_ignore_ascii_case("default") || device_name.trim().is_empty() {
        host.default_input_device()
            .context("no default microphone input device found")?
    } else {
        host.input_devices()
            .context("failed to enumerate input devices")?
            .find(|d| {
                d.name()
                    .map(|n| n.to_lowercase().contains(&device_name.to_lowercase()))
                    .unwrap_or(false)
            })
            .with_context(|| format!("microphone device matching {device_name:?} not found"))?
    };

    let dev_name = device.name().unwrap_or_else(|_| "unknown".into());
    let supported = device
        .default_input_config()
        .context("failed to query default input format")?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let src_rate = config.sample_rate.0;
    let channels = config.channels as usize;

    info!("audio capture started on {dev_name:?} ({src_rate} Hz, {channels} ch, {sample_format:?})");

    let mut resampler = MonoResampler::new(src_rate, TARGET_SAMPLE_RATE);
    let mut chunk_buf: Vec<f32> = Vec::with_capacity(CHUNK_SAMPLES * 2);
    let mut rms_acc = 0.0f32;
    let mut rms_count = 0usize;
    let rms_window = (TARGET_SAMPLE_RATE / 60) as usize; // ~60 Hz level updates

    let mut push_mono = move |mono: &[f32]| {
        let prev_len = chunk_buf.len();
        resampler.push(mono, &mut chunk_buf);

        for &s in &chunk_buf[prev_len..] {
            rms_acc += s * s;
            rms_count += 1;
            if rms_count >= rms_window {
                let rms = (rms_acc / rms_count as f32).sqrt();
                let scaled = (rms * 4.5).clamp(0.0, 1.0);
                let _ = tx.try_send(AudioPacket::Level(scaled));
                rms_acc = 0.0;
                rms_count = 0;
            }
        }

        if chunk_buf.len() >= CHUNK_SAMPLES {
            let drained: Vec<f32> = chunk_buf.drain(..).collect();
            let _ = tx.try_send(AudioPacket::Pcm(drained));
        }
    };

    let err_fn = |err| error!("cpal input stream error: {err}");

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            &config,
            move |data: &[f32], _| {
                let mono = downmix_f32(data, channels);
                push_mono(&mono);
            },
            err_fn,
            None,
        )?,
        SampleFormat::I16 => device.build_input_stream(
            &config,
            move |data: &[i16], _| {
                let mono = downmix_i16(data, channels);
                push_mono(&mono);
            },
            err_fn,
            None,
        )?,
        SampleFormat::U16 => device.build_input_stream(
            &config,
            move |data: &[u16], _| {
                let mono = downmix_u16(data, channels);
                push_mono(&mono);
            },
            err_fn,
            None,
        )?,
        other => bail!("unsupported input sample format: {other:?}"),
    };

    stream.play().context("failed to start microphone stream")?;
    Ok(ActiveCapture { _stream: stream })
}

fn downmix_f32(data: &[f32], ch: usize) -> Vec<f32> {
    if ch <= 1 {
        return data.to_vec();
    }
    data.chunks_exact(ch)
        .map(|f| f.iter().copied().sum::<f32>() / ch as f32)
        .collect()
}

fn downmix_i16(data: &[i16], ch: usize) -> Vec<f32> {
    let scale = 1.0 / 32768.0;
    data.chunks_exact(ch.max(1))
        .map(|f| f.iter().map(|&s| s as f32 * scale).sum::<f32>() / ch.max(1) as f32)
        .collect()
}

fn downmix_u16(data: &[u16], ch: usize) -> Vec<f32> {
    data.chunks_exact(ch.max(1))
        .map(|f| {
            f.iter()
                .map(|&s| (s as f32 - 32768.0) / 32768.0)
                .sum::<f32>()
                / ch.max(1) as f32
        })
        .collect()
}

/// Lightweight stateful linear resampler suited for low-latency speech capture to 16 kHz.
struct MonoResampler {
    ratio: f64,
    pos: f64,
    prev: f32,
    has_prev: bool,
}

impl MonoResampler {
    fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            ratio: src_rate as f64 / dst_rate as f64,
            pos: 0.0,
            prev: 0.0,
            has_prev: false,
        }
    }

    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if (self.ratio - 1.0).abs() < 1e-6 {
            out.extend_from_slice(input);
            return;
        }
        if !self.has_prev {
            self.prev = input[0];
            self.has_prev = true;
        }

        let total = input.len();
        while self.pos < total as f64 {
            let idx = self.pos.floor() as usize;
            let frac = (self.pos - idx as f64) as f32;
            let s0 = if idx == 0 { self.prev } else { input[idx - 1] };
            let s1 = input[idx];
            out.push(s0 + (s1 - s0) * frac);
            self.pos += self.ratio;
        }
        self.pos -= total as f64;
        self.prev = input[total - 1];
    }
}
