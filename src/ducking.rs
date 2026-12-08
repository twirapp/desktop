//! Microphone-driven Auto-Ducking monitor using `rodio::cpal`.
//!
//! Opens the default system microphone ONLY while auto-ducking is enabled, measures
//! real-time RMS speech loudness, and smoothly ramps a shared atomic gain multiplier
//! (`0.1..=1.0`) consumed sample-by-sample by [`crate::player::BufferedPcmSource`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use rodio::cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use rodio::cpal::{Sample as _, SampleFormat, Stream};

/// Shared lock-free ducking telemetry + gain multiplier read on the audio mixer thread.
#[derive(Debug)]
pub struct DuckingState {
    /// Current music gain multiplier (`0.1..=1.0`), stored as `f32::to_bits()`.
    gain_bits: AtomicU32,
    /// Smoothed input mic RMS level (`0.0..=1.0`), stored as `f32::to_bits()`.
    mic_level_bits: AtomicU32,
    /// Whether ducking is actively lowering music right now.
    active: AtomicBool,
}

impl Default for DuckingState {
    fn default() -> Self {
        Self::new()
    }
}

impl DuckingState {
    pub fn new() -> Self {
        Self {
            gain_bits: AtomicU32::new(1.0_f32.to_bits()),
            mic_level_bits: AtomicU32::new(0.0_f32.to_bits()),
            active: AtomicBool::new(false),
        }
    }

    /// Current linear gain multiplier applied to music PCM samples (`0.1..=1.0`).
    #[inline]
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed)).clamp(0.05, 1.0)
    }

    /// Latest microphone RMS level (`0.0..=1.0`) for UI visualization.
    pub fn mic_level(&self) -> f32 {
        f32::from_bits(self.mic_level_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }

    pub fn is_ducking(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    fn set_gain(&self, gain: f32) {
        self.gain_bits
            .store(gain.clamp(0.05, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn set_mic_level(&self, level: f32) {
        self.mic_level_bits
            .store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DuckingConfig {
    pub enabled: bool,
    /// Speech detection RMS threshold (`0.01..=0.5`, default `0.05`).
    pub threshold: f32,
    /// Target music volume percentage while talking (`10..=90`, default `35`).
    pub duck_percent: u8,
}

impl Default for DuckingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold: 0.05,
            duck_percent: 35,
        }
    }
}

enum DuckingCmd {
    Configure(DuckingConfig),
}

/// Handle to the background microphone auto-ducking monitor thread.
#[derive(Clone)]
pub struct MicDuckingService {
    tx: std_mpsc::Sender<DuckingCmd>,
    state: Arc<DuckingState>,
}

impl MicDuckingService {
    pub fn spawn(initial: DuckingConfig) -> Self {
        let state = Arc::new(DuckingState::new());
        let (tx, rx) = std_mpsc::channel();
        let thread_state = Arc::clone(&state);
        let _ = std::thread::Builder::new()
            .name("twir-mic-ducking".to_owned())
            .spawn(move || run_ducking_thread(rx, thread_state, initial));
        Self { tx, state }
    }

    pub fn state(&self) -> Arc<DuckingState> {
        Arc::clone(&self.state)
    }

    pub fn configure(&self, cfg: DuckingConfig) {
        let _ = self.tx.send(DuckingCmd::Configure(cfg));
    }
}

/// Pure envelope step function (unit-tested independently of OS audio hardware).
pub(crate) fn step_ducking_envelope(
    current_gain: f32,
    mic_rms: f32,
    threshold: f32,
    target_duck_gain: f32,
    hold_active: bool,
    dt_secs: f32,
) -> (f32, bool) {
    let speaking = mic_rms >= threshold || hold_active;
    let target = if speaking {
        target_duck_gain.clamp(0.1, 0.95)
    } else {
        1.0
    };
    let rate = if target < current_gain {
        // Fast attack (~80 ms) so music dips immediately when streamer speaks.
        12.0
    } else {
        // Gentle release (~700 ms) so music swells back smoothly between sentences.
        1.6
    };
    let alpha = (rate * dt_secs.max(0.001)).clamp(0.0, 1.0);
    let next = current_gain + (target - current_gain) * alpha;
    let clamped = if (next - target).abs() < 0.004 {
        target
    } else {
        next.clamp(0.1, 1.0)
    };
    (clamped, clamped < 0.98)
}

fn run_ducking_thread(
    rx: std_mpsc::Receiver<DuckingCmd>,
    state: Arc<DuckingState>,
    mut cfg: DuckingConfig,
) {
    let raw_rms_bits = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
    let mut active_stream: Option<Stream> = if cfg.enabled {
        open_mic_stream(Arc::clone(&raw_rms_bits))
    } else {
        None
    };
    let mut current_gain = 1.0_f32;
    let mut last_speech = Instant::now() - Duration::from_secs(10);
    let mut last_tick = Instant::now();

    loop {
        let wait = if cfg.enabled {
            Duration::from_millis(25)
        } else {
            Duration::from_millis(200)
        };
        match rx.recv_timeout(wait) {
            Ok(DuckingCmd::Configure(new_cfg)) => {
                let was_enabled = cfg.enabled;
                cfg = new_cfg;
                if cfg.enabled && !was_enabled {
                    raw_rms_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
                    if active_stream.is_none() {
                        active_stream = open_mic_stream(Arc::clone(&raw_rms_bits));
                    }
                    last_tick = Instant::now();
                } else if !cfg.enabled && was_enabled {
                    drop(active_stream.take());
                    current_gain = 1.0;
                    state.set_gain(1.0);
                    state.set_mic_level(0.0);
                    state.active.store(false, Ordering::Relaxed);
                }
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if !cfg.enabled {
            continue;
        }

        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f32();
        last_tick = now;

        let rms = f32::from_bits(raw_rms_bits.load(Ordering::Relaxed));
        let prev_level = state.mic_level();
        let smooth_level = prev_level * 0.65 + rms * 0.35;
        state.set_mic_level(smooth_level);

        if rms >= cfg.threshold {
            last_speech = now;
        }
        let hold_active = now.duration_since(last_speech) < Duration::from_millis(750);
        let target_gain = f32::from(cfg.duck_percent.clamp(10, 90)) / 100.0;

        let (next_gain, ducking) = step_ducking_envelope(
            current_gain,
            rms,
            cfg.threshold,
            target_gain,
            hold_active,
            dt,
        );
        current_gain = next_gain;
        state.set_gain(current_gain);
        state.active.store(ducking, Ordering::Relaxed);
    }
}

fn open_mic_stream(raw_rms_bits: Arc<AtomicU32>) -> Option<Stream> {
    let host = rodio::cpal::default_host();
    let device = match host.default_input_device() {
        Some(dev) => dev,
        None => {
            tracing::warn!("auto-ducking enabled, but no default input microphone found");
            return None;
        }
    };
    let supported = match device.default_input_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::warn!(error = %err, "could not query default microphone config");
            return None;
        }
    };
    let sample_format = supported.sample_format();
    let config = supported.into();
    let err_fn = |err| {
        tracing::debug!(error = %err, "microphone input stream error");
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _| update_rms_f32(data, &raw_rms_bits),
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            config,
            move |data: &[i16], _| {
                if data.is_empty() {
                    return;
                }
                let sum_sq: f64 = data
                    .iter()
                    .map(|&s| {
                        let v = f64::from(s.to_float_sample());
                        v * v
                    })
                    .sum();
                let rms = (sum_sq / data.len() as f64).sqrt() as f32;
                raw_rms_bits.store(rms.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            config,
            move |data: &[u16], _| {
                if data.is_empty() {
                    return;
                }
                let sum_sq: f64 = data
                    .iter()
                    .map(|&s| {
                        let v = f64::from(s.to_float_sample());
                        v * v
                    })
                    .sum();
                let rms = (sum_sq / data.len() as f64).sqrt() as f32;
                raw_rms_bits.store(rms.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            },
            err_fn,
            None,
        ),
        other => {
            tracing::warn!(
                ?other,
                "unsupported microphone sample format for auto-ducking"
            );
            return None;
        }
    };

    match stream {
        Ok(s) => {
            if let Err(err) = s.play() {
                tracing::warn!(error = %err, "failed to start microphone stream for auto-ducking");
                return None;
            }
            tracing::info!("auto-ducking microphone monitor active");
            Some(s)
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to open microphone stream for auto-ducking");
            None
        }
    }
}

fn update_rms_f32(data: &[f32], out: &AtomicU32) {
    if data.is_empty() {
        return;
    }
    let sum_sq: f64 = data
        .iter()
        .map(|&s| {
            let v = f64::from(s);
            v * v
        })
        .sum();
    let rms = (sum_sq / data.len() as f64).sqrt() as f32;
    out.store(rms.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ducking_envelope_attacks_quickly_and_releases_smoothly() {
        let mut gain = 1.0;
        let mut active = false;
        for _ in 0..8 {
            let (next, is_duck) = step_ducking_envelope(gain, 0.15, 0.05, 0.35, true, 0.025);
            gain = next;
            active = is_duck;
        }
        assert!(active);
        assert!(gain < 0.55, "expected quick ducking attack, got {gain}");

        for _ in 0..120 {
            let (next, is_duck) = step_ducking_envelope(gain, 0.0, 0.05, 0.35, false, 0.025);
            gain = next;
            active = is_duck;
        }
        assert!(!active);
        assert!((gain - 1.0).abs() < 0.01);
    }
}
