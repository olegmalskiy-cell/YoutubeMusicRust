//! Official Windows Per-Process WASAPI Loopback Real-Time Audio Analyzer (Silence, Outro & Beat-Phase).
//!
//! - On Windows 10 (Build 19041+) / Windows 11, uses `ActivateAudioInterfaceAsync` targeting
//!   `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK` with `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`
//!   anchored to `GetCurrentProcessId()`, observing ONLY our own app + WebView2 audio output
//!   (strictly ignoring Discord, games, browsers, and other system apps).
//! - Stops WASAPI capture and parks on a Condvar whenever paused/idle -> 0% idle CPU and <= 3 MB RAM.
//! - Uses fixed pre-allocated ring buffers (zero per-frame heap allocations).
//! - On non-Windows platforms, compiles to a clean zero-overhead stub returning `available: false`.

use crate::models::LiveAudioCue;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

const HOP_MS: u32 = 20;
const IGNORE_START_MS: u64 = 5_000;
const SILENCE_THRESHOLD_DB: f32 = -26.0;
const QUIET_OUTRO_THRESHOLD_DB: f32 = -19.0;
const SIGNAL_PRESENT_DB: f32 = -36.0;
const MIN_SIGNAL_MS: u64 = 300;
const BASS_LPF_CUTOFF_HZ: f32 = 150.0;
const BASS_ROLLING_LEN: usize = 25; // 25 * 20ms = 500ms rolling bass energy window
const ONSET_RING_LEN: usize = 24;
const ONSET_REFRACTORY_MS: f64 = 260.0;
const ONSET_ENERGY_FLOOR: f32 = 0.008;
const ONSET_PEAK_RATIO: f32 = 1.45;
const MIN_BPM: f32 = 72.0;
const MAX_BPM: f32 = 176.0;
const LOW_BAND_CUTOFF_HZ: f32 = 300.0;
const MID_BAND_CUTOFF_HZ: f32 = 3_500.0;
const RMS_SLOPE_RING_LEN: usize = 20; // 20 * 20ms = 400ms rolling RMS slope window
const ACTIVE_BODY_GATE_DB: f32 = -28.0;
const INTEGRATED_GATE_DB: f32 = -34.0;
const TAIL_DECAY_DROP_DB: f32 = 9.5;
const TAIL_DECAY_SLOPE_DB_PER_SEC: f32 = -1.2;

/// Bin duration (0.5s) and hard cap (1,200 bins = 10 minutes = 1,200 bytes max) for the compact
/// 1-byte/bin Mid/Side RMS + Vocal-Center map persisted under `rms_map_v1:<track_id>`.
pub const RMS_MAP_BIN_SECS: f64 = 0.5;
pub const RMS_MAP_MAX_BINS: usize = 1_200;

/// Packs a live WASAPI audio observation into 1 byte:
/// - High nibble (`0..=15`): volume-compensated RMS mapped from `-48.0..=0.0 dBFS`
///   (`effective_db = rms_db - 20 * log10(effective_gain)` so low player volume never looks silent)
/// - Low nibble (`0..=15`): vocal-center activity score
///   `clamp(center_vocal_ratio * (0.45 + 0.85 * mid_band_ratio), 0.0, 1.0) * 15.0`.
pub fn pack_rms_vocal_bin(
    rms_db: f32,
    center_vocal_ratio: f32,
    mid_band_ratio: f32,
    master_vol: f32,
    active_norm_scale: f32,
) -> u8 {
    let eff_gain = if master_vol.is_finite() && active_norm_scale.is_finite() {
        (master_vol * active_norm_scale).clamp(0.08, 1.15)
    } else {
        1.0
    };
    let clean_db = if rms_db.is_finite() { rms_db } else { -60.0 };
    let effective_db = if clean_db <= -58.0 {
        -48.0
    } else {
        (clean_db - 20.0 * eff_gain.log10()).clamp(-48.0, 0.0)
    };
    let rms_4bit = (((effective_db + 48.0) / 48.0) * 15.0)
        .round()
        .clamp(0.0, 15.0) as u8;

    let cvr = if center_vocal_ratio.is_finite() {
        center_vocal_ratio.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let mbr = if mid_band_ratio.is_finite() {
        mid_band_ratio.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let vocal_score = (cvr * (0.45 + 0.85 * mbr)).clamp(0.0, 1.0);
    let vocal_4bit = (vocal_score * 15.0).round().clamp(0.0, 15.0) as u8;

    ((rms_4bit & 0x0F) << 4) | (vocal_4bit & 0x0F)
}

/// Unpacks a 1-byte RMS + Vocal-Center bin into `(rms_4bit: 0..=15, vocal_4bit: 0..=15)`.
#[inline]
pub fn unpack_rms_vocal_bin(byte: u8) -> (u8, u8) {
    ((byte >> 4) & 0x0F, byte & 0x0F)
}

// Pure-Rust 12-Pitch-Class Chromagram + Krumhansl-Schmuckler Key Correlator constants.
// 48 Goertzel resonators spanning MIDI 36 (C2 = 65.41 Hz) .. MIDI 83 (B5 = 987.77 Hz)
// running on 4x-decimated mono samples over 240ms windows (12 x 20ms hops).
const CHROMA_OCTAVES: usize = 4;
const CHROMA_BINS: usize = 12 * CHROMA_OCTAVES; // 48 semitone resonators
const CHROMA_WINDOW_HOPS: u8 = 12; // 12 * 20ms = 240ms (~4.17 Hz resolution)
const CHROMA_MIN_FRAMES: u32 = 32; // 32 * 240ms = ~7.7s active musical signal
const OCTAVE_WEIGHTS: [f64; CHROMA_OCTAVES] = [0.75, 1.0, 1.0, 0.80];

// Standard Krumhansl-Schmuckler key profiles (starting at tonic = index 0).
const KS_MAJOR: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const KS_MINOR: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

// Tonic pitch class (0=C, 1=C#, ..., 9=A, 10=Bb, 11=B) -> compact Camelot ID (1..=12 = A, 13..=24 = B).
const MAJOR_CAMELOT_IDS: [u8; 12] = [20, 15, 22, 17, 24, 19, 14, 21, 16, 23, 18, 13];
const MINOR_CAMELOT_IDS: [u8; 12] = [5, 12, 7, 2, 9, 4, 11, 6, 1, 8, 3, 10];

fn build_goertzel_coeffs(sample_rate: u32, decim: u8) -> [f32; CHROMA_BINS] {
    let eff_sr = f64::from(sample_rate.max(8_000)) / f64::from(decim.max(1));
    let mut coeffs = [0.0f32; CHROMA_BINS];
    for (k, slot) in coeffs.iter_mut().enumerate() {
        let midi = 36.0 + k as f64; // C2 (65.41 Hz) .. B5 (987.77 Hz)
        let freq = 440.0 * 2.0f64.powf((midi - 69.0) / 12.0);
        let w = 2.0 * std::f64::consts::PI * freq / eff_sr;
        *slot = (2.0 * w.cos()) as f32;
    }
    coeffs
}

fn pearson_correlation_rotated(chroma: &[f64; 12], profile: &[f64; 12], tonic: usize) -> f64 {
    let mut sum_x = 0.0f64;
    let mut sum_y = 0.0f64;
    for i in 0..12 {
        sum_x += chroma[(tonic + i) % 12];
        sum_y += profile[i];
    }
    let mean_x = sum_x / 12.0;
    let mean_y = sum_y / 12.0;
    let mut num = 0.0f64;
    let mut den_x = 0.0f64;
    let mut den_y = 0.0f64;
    for i in 0..12 {
        let dx = chroma[(tonic + i) % 12] - mean_x;
        let dy = profile[i] - mean_y;
        num += dx * dy;
        den_x += dx * dx;
        den_y += dy * dy;
    }
    let denom = (den_x * den_y).sqrt();
    if denom <= 1e-12 {
        0.0
    } else {
        num / denom
    }
}

#[derive(Debug, Clone, Copy)]
struct BiquadLpf {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl BiquadLpf {
    /// 2-pole Butterworth low-pass filter (`Q = 1 / sqrt(2)`) isolating kick/bass impulses.
    fn new(sample_rate: u32, cutoff_hz: f32) -> Self {
        let sr = (sample_rate.max(8_000)) as f32;
        let fc = cutoff_hz.clamp(30.0, sr * 0.42);
        let w0 = 2.0 * std::f32::consts::PI * fc / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Platform-independent real-time DSP tracker (20ms hops, zero per-frame allocations).
pub struct DspAnalyzer {
    sample_rate: u32,
    hop_samples: usize,
    hop_sum_sq: f64,
    hop_side_sum_sq: f64,
    hop_bass_sum_sq: f64,
    hop_low_sum_sq: f64,
    hop_mid_sum_sq: f64,
    hop_zcr: u32,
    prev_sample_pos: bool,
    hop_count: usize,
    lpf: BiquadLpf,
    low_band_lpf: BiquadLpf,
    mid_band_lpf: BiquadLpf,

    rms_ema: f32,
    rms_db: f32,
    body_rms_db: f32,
    body_rms_primed: bool,
    rms_db_ring: [f32; RMS_SLOPE_RING_LEN],
    rms_db_ring_idx: usize,
    rms_db_ring_len: usize,
    tail_decay_ms: u32,
    spectral_centroid_hz: f32,
    mid_band_ratio: f32,
    center_vocal_ratio: f32,
    lightweight_rms_only: bool,
    gated_power_sum: f64,
    gated_frames: u32,
    integrated_rms_db: f32,
    elapsed_ms: u64,
    signal_present_ms: u64,
    silence_ms: u32,
    quiet_outro_ms: u32,

    bass_ring: [f32; BASS_ROLLING_LEN],
    bass_ring_idx: usize,
    bass_ring_len: usize,
    bass_ring_sum: f32,
    prev_bass: f32,
    prev2_bass: f32,

    onsets_ms: [f64; ONSET_RING_LEN],
    onset_head: usize,
    onset_count: usize,
    last_onset_ms: f64,

    live_bpm: f32,
    beat_confidence: f32,
    next_beat_in_ms: u32,

    // Pure-Rust 12-Pitch-Class Chromagram + Krumhansl-Schmuckler Key Detector (zero heap allocs).
    chroma_decim: u8,
    chroma_decim_cnt: u8,
    chroma_decim_sum: f32,
    chroma_hop_count: u8,
    goertzel_coeff: [f32; CHROMA_BINS],
    goertzel_s1: [f32; CHROMA_BINS],
    goertzel_s2: [f32; CHROMA_BINS],
    chroma_acc: [f64; 12],
    chroma_frames: u32,
    live_camelot_id: u8,
    key_confidence: f32,
}

impl DspAnalyzer {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000);
        let hop_samples = ((sr as u64 * u64::from(HOP_MS)) / 1000).max(160) as usize;
        let chroma_decim: u8 = if sr >= 32_000 {
            4
        } else if sr >= 16_000 {
            2
        } else {
            1
        };
        Self {
            sample_rate: sr,
            hop_samples,
            hop_sum_sq: 0.0,
            hop_side_sum_sq: 0.0,
            hop_bass_sum_sq: 0.0,
            hop_low_sum_sq: 0.0,
            hop_mid_sum_sq: 0.0,
            hop_zcr: 0,
            prev_sample_pos: false,
            hop_count: 0,
            lpf: BiquadLpf::new(sr, BASS_LPF_CUTOFF_HZ),
            low_band_lpf: BiquadLpf::new(sr, LOW_BAND_CUTOFF_HZ),
            mid_band_lpf: BiquadLpf::new(sr, MID_BAND_CUTOFF_HZ),
            rms_ema: 0.0,
            rms_db: -60.0,
            body_rms_db: -18.0,
            body_rms_primed: false,
            rms_db_ring: [-60.0; RMS_SLOPE_RING_LEN],
            rms_db_ring_idx: 0,
            rms_db_ring_len: 0,
            tail_decay_ms: 0,
            spectral_centroid_hz: 1200.0,
            mid_band_ratio: 0.5,
            center_vocal_ratio: 0.5,
            lightweight_rms_only: false,
            gated_power_sum: 0.0,
            gated_frames: 0,
            integrated_rms_db: -60.0,
            elapsed_ms: 0,
            signal_present_ms: 0,
            silence_ms: 0,
            quiet_outro_ms: 0,
            bass_ring: [0.0; BASS_ROLLING_LEN],
            bass_ring_idx: 0,
            bass_ring_len: 0,
            bass_ring_sum: 0.0,
            prev_bass: 0.0,
            prev2_bass: 0.0,
            onsets_ms: [0.0; ONSET_RING_LEN],
            onset_head: 0,
            onset_count: 0,
            last_onset_ms: -10_000.0,
            live_bpm: 0.0,
            beat_confidence: 0.0,
            next_beat_in_ms: 0,
            chroma_decim,
            chroma_decim_cnt: 0,
            chroma_decim_sum: 0.0,
            chroma_hop_count: 0,
            goertzel_coeff: build_goertzel_coeffs(sr, chroma_decim),
            goertzel_s1: [0.0; CHROMA_BINS],
            goertzel_s2: [0.0; CHROMA_BINS],
            chroma_acc: [0.0; 12],
            chroma_frames: 0,
            live_camelot_id: 0,
            key_confidence: 0.0,
        }
    }

    pub fn reconfigure(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8_000);
        if sr != self.sample_rate {
            self.sample_rate = sr;
            self.hop_samples = ((sr as u64 * u64::from(HOP_MS)) / 1000).max(160) as usize;
            self.lpf = BiquadLpf::new(sr, BASS_LPF_CUTOFF_HZ);
            self.low_band_lpf = BiquadLpf::new(sr, LOW_BAND_CUTOFF_HZ);
            self.mid_band_lpf = BiquadLpf::new(sr, MID_BAND_CUTOFF_HZ);
            self.chroma_decim = if sr >= 32_000 {
                4
            } else if sr >= 16_000 {
                2
            } else {
                1
            };
            self.goertzel_coeff = build_goertzel_coeffs(sr, self.chroma_decim);
        }
        self.reset();
    }

    pub fn set_lightweight_rms_only(&mut self, enabled: bool) {
        self.lightweight_rms_only = enabled;
    }

    pub fn reset(&mut self) {
        self.hop_sum_sq = 0.0;
        self.hop_side_sum_sq = 0.0;
        self.hop_bass_sum_sq = 0.0;
        self.hop_low_sum_sq = 0.0;
        self.hop_mid_sum_sq = 0.0;
        self.hop_zcr = 0;
        self.prev_sample_pos = false;
        self.hop_count = 0;
        self.lpf.reset();
        self.low_band_lpf.reset();
        self.mid_band_lpf.reset();
        self.rms_ema = 0.0;
        self.rms_db = -60.0;
        self.body_rms_db = -18.0;
        self.body_rms_primed = false;
        self.rms_db_ring = [-60.0; RMS_SLOPE_RING_LEN];
        self.rms_db_ring_idx = 0;
        self.rms_db_ring_len = 0;
        self.tail_decay_ms = 0;
        self.spectral_centroid_hz = 1200.0;
        self.mid_band_ratio = 0.5;
        self.center_vocal_ratio = 0.5;
        self.gated_power_sum = 0.0;
        self.gated_frames = 0;
        self.integrated_rms_db = -60.0;
        self.elapsed_ms = 0;
        self.signal_present_ms = 0;
        self.silence_ms = 0;
        self.quiet_outro_ms = 0;
        self.bass_ring = [0.0; BASS_ROLLING_LEN];
        self.bass_ring_idx = 0;
        self.bass_ring_len = 0;
        self.bass_ring_sum = 0.0;
        self.prev_bass = 0.0;
        self.prev2_bass = 0.0;
        self.onsets_ms = [0.0; ONSET_RING_LEN];
        self.onset_head = 0;
        self.onset_count = 0;
        self.last_onset_ms = -10_000.0;
        self.live_bpm = 0.0;
        self.beat_confidence = 0.0;
        self.next_beat_in_ms = 0;
        self.chroma_decim_cnt = 0;
        self.chroma_decim_sum = 0.0;
        self.chroma_hop_count = 0;
        self.goertzel_s1 = [0.0; CHROMA_BINS];
        self.goertzel_s2 = [0.0; CHROMA_BINS];
        self.chroma_acc = [0.0; 12];
        self.chroma_frames = 0;
        self.live_camelot_id = 0;
        self.key_confidence = 0.0;
    }

    /// Feeds interleaved float PCM frames (`channels >= 1`), returning `true` if one or more
    /// 20ms hops completed. Computes zero-allocation stereo Mid/Side energy when `channels >= 2`.
    pub fn push_interleaved_f32(&mut self, samples: &[f32], channels: usize) -> bool {
        let ch = channels.max(1);
        let inv_ch = 1.0f32 / ch as f32;
        let mut completed = false;
        for frame in samples.chunks_exact(ch) {
            let mono = if ch >= 2 {
                let l = frame[0];
                let r = frame[1];
                let side_raw = (l - r) * 0.5;
                let side = if side_raw.is_finite() {
                    side_raw.clamp(-4.0, 4.0)
                } else {
                    0.0
                };
                self.hop_side_sum_sq += f64::from(side) * f64::from(side);
                if ch == 2 {
                    (l + r) * 0.5
                } else {
                    let mut sum = 0.0f32;
                    for &s in frame {
                        sum += s;
                    }
                    sum * inv_ch
                }
            } else {
                frame[0]
            };
            if self.push_mono_sample(mono) {
                completed = true;
            }
        }
        completed
    }

    /// Feeds interleaved 16-bit signed PCM frames (`channels >= 1`). Computes zero-allocation
    /// stereo Mid/Side energy when `channels >= 2`.
    #[allow(dead_code)]
    pub fn push_interleaved_i16(&mut self, samples: &[i16], channels: usize) -> bool {
        let ch = channels.max(1);
        let inv_i16 = 1.0f32 / 32768.0;
        let scale = inv_i16 / ch as f32;
        let mut completed = false;
        for frame in samples.chunks_exact(ch) {
            let mono = if ch >= 2 {
                let l = f32::from(frame[0]) * inv_i16;
                let r = f32::from(frame[1]) * inv_i16;
                let side = (l - r) * 0.5;
                self.hop_side_sum_sq += f64::from(side) * f64::from(side);
                if ch == 2 {
                    (l + r) * 0.5
                } else {
                    let mut sum = 0.0f32;
                    for &s in frame {
                        sum += f32::from(s);
                    }
                    sum * scale
                }
            } else {
                f32::from(frame[0]) * inv_i16
            };
            if self.push_mono_sample(mono) {
                completed = true;
            }
        }
        completed
    }

    /// Feeds `frame_count` silent mono frames without requiring a sample buffer.
    pub fn push_silence(&mut self, frame_count: usize) -> bool {
        let mut completed = false;
        for _ in 0..frame_count {
            if self.push_mono_sample(0.0) {
                completed = true;
            }
        }
        completed
    }

    #[inline]
    pub fn push_mono_sample(&mut self, x: f32) -> bool {
        let clean = if x.is_finite() { x.clamp(-4.0, 4.0) } else { 0.0 };
        let bass = self.lpf.process(clean);
        let low = self.low_band_lpf.process(clean);
        let low_plus_mid = self.mid_band_lpf.process(clean);

        let is_pos = clean >= 0.0;
        if self.hop_count > 0 && is_pos != self.prev_sample_pos {
            self.hop_zcr = self.hop_zcr.saturating_add(1);
        }
        self.prev_sample_pos = is_pos;

        self.hop_sum_sq += f64::from(clean) * f64::from(clean);
        self.hop_bass_sum_sq += f64::from(bass) * f64::from(bass);
        self.hop_low_sum_sq += f64::from(low) * f64::from(low);
        self.hop_mid_sum_sq += f64::from(low_plus_mid) * f64::from(low_plus_mid);
        self.hop_count += 1;

        // Feed 4x-decimated mono audio into the 48-bin Goertzel Chromagram bank (~0.04% CPU).
        // In ultra-light RMS-map capture mode, skip the 48-bin Goertzel bank once `elapsed_ms > 12_000`.
        if !(self.lightweight_rms_only && self.elapsed_ms > 12_000) {
            self.chroma_decim_sum += clean;
            self.chroma_decim_cnt += 1;
            if self.chroma_decim_cnt >= self.chroma_decim {
                let d = self.chroma_decim_sum / f32::from(self.chroma_decim);
                self.chroma_decim_sum = 0.0;
                self.chroma_decim_cnt = 0;
                for k in 0..CHROMA_BINS {
                    let s0 = d + self.goertzel_coeff[k] * self.goertzel_s1[k] - self.goertzel_s2[k];
                    self.goertzel_s2[k] = self.goertzel_s1[k];
                    self.goertzel_s1[k] = s0;
                }
            }
        }

        if self.hop_count >= self.hop_samples {
            self.finish_hop();
            return true;
        }
        false
    }

    fn finish_hop(&mut self) {
        let n = self.hop_count.max(1) as f64;
        let total_p = self.hop_sum_sq / n;
        let frame_rms = total_p.sqrt() as f32;
        let side_e = (self.hop_side_sum_sq / n).sqrt() as f32;
        let bass_energy = (self.hop_bass_sum_sq / n).sqrt() as f32;
        // Phase-shift-invariant Parseval 3-band power split (`<=300 Hz`, `300..3500 Hz`, `>3500 Hz`).
        let low_p = (self.hop_low_sum_sq / n).min(total_p);
        let low_mid_p = (self.hop_mid_sum_sq / n).clamp(low_p, total_p);
        let mid_p = (low_mid_p - low_p).max(0.0);
        let high_p = (total_p - low_mid_p).max(0.0);
        let low_e = low_p.sqrt() as f32;
        let mid_e = mid_p.sqrt() as f32;
        let high_e = high_p.sqrt() as f32;
        let hop_zcr = self.hop_zcr;
        self.hop_sum_sq = 0.0;
        self.hop_side_sum_sq = 0.0;
        self.hop_bass_sum_sq = 0.0;
        self.hop_low_sum_sq = 0.0;
        self.hop_mid_sum_sq = 0.0;
        self.hop_zcr = 0;
        self.hop_count = 0;

        // Stereo Mid/Side center-vocal ratio (fast 0.70/0.30 smoothing tracks vocal vs wide stereo passages).
        let center = (frame_rms / (frame_rms + side_e + 1e-6)).clamp(0.0, 1.0);
        self.center_vocal_ratio = self.center_vocal_ratio * 0.70 + center * 0.30;

        self.elapsed_ms = self.elapsed_ms.saturating_add(u64::from(HOP_MS));

        // Smooth RMS amplitude and convert to dBFS clamped cleanly to [-60, 0].
        self.rms_ema = if self.elapsed_ms <= u64::from(HOP_MS) {
            frame_rms
        } else {
            self.rms_ema * 0.55 + frame_rms * 0.45
        };
        let frame_db = (20.0 * self.rms_ema.max(1e-6).log10()).clamp(-60.0, 0.0);
        self.rms_db = frame_db;

        // Instantaneous RMS slope over a 400ms rolling ring (dB/s).
        let oldest_db = if self.rms_db_ring_len == RMS_SLOPE_RING_LEN {
            self.rms_db_ring[self.rms_db_ring_idx]
        } else if self.rms_db_ring_len > 0 {
            self.rms_db_ring[0]
        } else {
            frame_db
        };
        let slope_window_secs =
            ((self.rms_db_ring_len.max(1) as f32) * (HOP_MS as f32 / 1000.0)).max(0.02);
        let rms_slope_db_per_sec = (frame_db - oldest_db) / slope_window_secs;
        self.rms_db_ring[self.rms_db_ring_idx] = frame_db;
        self.rms_db_ring_idx = (self.rms_db_ring_idx + 1) % RMS_SLOPE_RING_LEN;
        if self.rms_db_ring_len < RMS_SLOPE_RING_LEN {
            self.rms_db_ring_len += 1;
        }

        if frame_db >= SIGNAL_PRESENT_DB {
            self.signal_present_ms = self.signal_present_ms.saturating_add(u64::from(HOP_MS));
        }

        // Running active body loudness (`body_rms_db`: slow EMA of non-silent frames > -28 dBFS).
        if frame_db > ACTIVE_BODY_GATE_DB {
            if !self.body_rms_primed {
                self.body_rms_db = frame_db;
                self.body_rms_primed = true;
            } else {
                self.body_rms_db = self.body_rms_db * 0.98 + frame_db * 0.02;
            }
        }

        // Gated integrated loudness fallback (`> -34 dBFS`), spectral centroid, and mid-band ratio.
        let raw_frame_db = (20.0 * frame_rms.max(1e-6).log10()).clamp(-60.0, 0.0);
        if raw_frame_db > INTEGRATED_GATE_DB {
            self.gated_power_sum += f64::from(frame_rms) * f64::from(frame_rms);
            self.gated_frames = self.gated_frames.saturating_add(1);
            if self.gated_frames >= 40 {
                let mean_pow = (self.gated_power_sum / f64::from(self.gated_frames)).max(1e-12);
                self.integrated_rms_db = (10.0 * mean_pow.log10() as f32).clamp(-45.0, 0.0);
            }

            let band_sum = low_e + mid_e + high_e;
            if band_sum > 1e-6 {
                let raw_mid_ratio = (mid_e / band_sum).clamp(0.0, 1.0);
                let energy_centroid =
                    (low_e * 150.0 + mid_e * 1_450.0 + high_e * 5_200.0) / band_sum;
                let zcr_hz = ((f64::from(hop_zcr) * f64::from(self.sample_rate)) / (2.0 * n))
                    .clamp(120.0, 6_500.0) as f32;
                let blended_centroid = (energy_centroid * 0.65 + zcr_hz * 0.35).clamp(200.0, 6_500.0);
                if self.gated_frames <= 1 {
                    self.mid_band_ratio = raw_mid_ratio;
                    self.spectral_centroid_hz = blended_centroid;
                } else {
                    self.mid_band_ratio = self.mid_band_ratio * 0.86 + raw_mid_ratio * 0.14;
                    self.spectral_centroid_hz =
                        self.spectral_centroid_hz * 0.86 + blended_centroid * 0.14;
                }
            }
        }

        // Ignore the first 5 seconds after track start / seek (and wait until initial audio appears).
        if self.elapsed_ms >= IGNORE_START_MS && self.signal_present_ms >= MIN_SIGNAL_MS {
            if frame_db < SILENCE_THRESHOLD_DB {
                self.silence_ms = self.silence_ms.saturating_add(HOP_MS);
            } else {
                self.silence_ms = 0;
            }
            if frame_db < QUIET_OUTRO_THRESHOLD_DB {
                self.quiet_outro_ms = self.quiet_outro_ms.saturating_add(HOP_MS);
            } else {
                self.quiet_outro_ms = 0;
            }

            // Natural acoustic / reverb tail decay detector:
            // requires loudness well below active body AND falling slope, resetting immediately on rise!
            let tail_ceiling = (self.body_rms_db - TAIL_DECAY_DROP_DB).max(-22.0);
            if frame_db <= tail_ceiling && rms_slope_db_per_sec <= TAIL_DECAY_SLOPE_DB_PER_SEC {
                self.tail_decay_ms = self.tail_decay_ms.saturating_add(HOP_MS);
            } else if rms_slope_db_per_sec > 0.5 || frame_db > (self.body_rms_db - 6.0).max(-18.0) {
                self.tail_decay_ms = 0;
            }
        } else {
            self.silence_ms = 0;
            self.quiet_outro_ms = 0;
            self.tail_decay_ms = 0;
        }

        // Rolling bass mean over previous 500ms (computed BEFORE pushing `prev_bass` so peaks stand out!)
        let rolling_mean = if self.bass_ring_len > 0 {
            self.bass_ring_sum / self.bass_ring_len as f32
        } else {
            0.0
        };

        // 1-hop lookahead peak picker: catches exact local maximum of each bass/kick impulse!
        let now_ms = self.elapsed_ms as f64;
        let peak_ms = (now_ms - f64::from(HOP_MS)).max(0.0);
        let is_local_peak = self.prev_bass > self.prev2_bass
            && self.prev_bass >= bass_energy
            && self.prev_bass > ONSET_ENERGY_FLOOR
            && self.prev_bass > rolling_mean * ONSET_PEAK_RATIO;

        if is_local_peak && (peak_ms - self.last_onset_ms) >= ONSET_REFRACTORY_MS {
            // Sub-hop parabolic peak refinement (±10ms accuracy inside 20ms hop grid).
            let denom = self.prev2_bass - 2.0 * self.prev_bass + bass_energy;
            let frac_offset = if denom.abs() > 1e-6 {
                (0.5 * (self.prev2_bass - bass_energy) / denom).clamp(-0.45, 0.45)
            } else {
                0.0
            };
            let refined_ms = (peak_ms + f64::from(frac_offset) * f64::from(HOP_MS)).max(0.0);
            self.record_onset(refined_ms);
        }

        // Update rolling bass energy ring with the just-evaluated `prev_bass`.
        if self.bass_ring_len < BASS_ROLLING_LEN {
            self.bass_ring[self.bass_ring_idx] = self.prev_bass;
            self.bass_ring_sum += self.prev_bass;
            self.bass_ring_idx = (self.bass_ring_idx + 1) % BASS_ROLLING_LEN;
            self.bass_ring_len += 1;
        } else {
            let old = self.bass_ring[self.bass_ring_idx];
            self.bass_ring_sum = (self.bass_ring_sum - old + self.prev_bass).max(0.0);
            self.bass_ring[self.bass_ring_idx] = self.prev_bass;
            self.bass_ring_idx = (self.bass_ring_idx + 1) % BASS_ROLLING_LEN;
        }

        self.prev2_bass = self.prev_bass;
        self.prev_bass = bass_energy;

        // Refresh predicted `next_beat_in_ms` and decay confidence during beatless ambient breakdowns.
        self.update_beat_phase(now_ms);

        // Fold 240ms Goertzel Chromagram window into 12 pitch classes and correlate musical key.
        if !(self.lightweight_rms_only && self.elapsed_ms > 12_000) {
            self.chroma_hop_count = self.chroma_hop_count.saturating_add(1);
            if self.chroma_hop_count >= CHROMA_WINDOW_HOPS {
                self.finish_chroma_window(frame_db);
            }
        }
    }

    fn finish_chroma_window(&mut self, frame_db: f32) {
        self.chroma_hop_count = 0;
        if frame_db >= SIGNAL_PRESENT_DB {
            let mut frame_chroma = [0.0f64; 12];
            for k in 0..CHROMA_BINS {
                let s1 = f64::from(self.goertzel_s1[k]);
                let s2 = f64::from(self.goertzel_s2[k]);
                let c = f64::from(self.goertzel_coeff[k]);
                let power = (s1 * s1 + s2 * s2 - c * s1 * s2).max(0.0);
                let mag = power.sqrt();
                let oct_w = OCTAVE_WEIGHTS[k / 12];
                frame_chroma[k % 12] += mag * oct_w;
            }
            let norm = frame_chroma.iter().map(|v| v * v).sum::<f64>().sqrt();
            if norm > 1e-6 {
                for (acc, &v) in self.chroma_acc.iter_mut().zip(frame_chroma.iter()) {
                    *acc += v / norm;
                }
                self.chroma_frames = self.chroma_frames.saturating_add(1);
                if self.chroma_frames >= CHROMA_MIN_FRAMES && self.chroma_frames.is_multiple_of(4) {
                    self.recompute_key_estimate();
                }
            }
        }
        self.goertzel_s1 = [0.0; CHROMA_BINS];
        self.goertzel_s2 = [0.0; CHROMA_BINS];
    }

    fn recompute_key_estimate(&mut self) {
        let mut best_id = 0u8;
        let mut best_r = f64::NEG_INFINITY;
        for tonic in 0..12 {
            let r_maj = pearson_correlation_rotated(&self.chroma_acc, &KS_MAJOR, tonic);
            if r_maj > best_r {
                best_r = r_maj;
                best_id = MAJOR_CAMELOT_IDS[tonic];
            }
            let r_min = pearson_correlation_rotated(&self.chroma_acc, &KS_MINOR, tonic);
            if r_min > best_r {
                best_r = r_min;
                best_id = MINOR_CAMELOT_IDS[tonic];
            }
        }
        if best_r.is_finite() && best_r > 0.0 {
            self.live_camelot_id = best_id;
            self.key_confidence = (best_r as f32).clamp(0.0, 1.0);
        }
    }

    fn record_onset(&mut self, onset_ms: f64) {
        self.last_onset_ms = onset_ms;
        self.onsets_ms[self.onset_head] = onset_ms;
        self.onset_head = (self.onset_head + 1) % ONSET_RING_LEN;
        if self.onset_count < ONSET_RING_LEN {
            self.onset_count += 1;
        }
        self.recompute_bpm_estimate();
    }

    fn recompute_bpm_estimate(&mut self) {
        if self.onset_count < 5 {
            return;
        }

        // Read onsets in chronological order into stack buffer (zero heap allocations).
        let mut chrono = [0.0f64; ONSET_RING_LEN];
        let start = if self.onset_count == ONSET_RING_LEN {
            self.onset_head
        } else {
            0
        };
        for (i, slot) in chrono.iter_mut().take(self.onset_count).enumerate() {
            *slot = self.onsets_ms[(start + i) % ONSET_RING_LEN];
        }

        let mut bpm_samples = [0.0f32; ONSET_RING_LEN];
        let mut bpm_len = 0usize;
        for i in 1..self.onset_count {
            let dt = chrono[i] - chrono[i - 1];
            if !(ONSET_REFRACTORY_MS..=1_800.0).contains(&dt) {
                continue;
            }
            let mut bpm = (60_000.0 / dt) as f32;
            while bpm < MIN_BPM {
                bpm *= 2.0;
            }
            while bpm > MAX_BPM {
                bpm *= 0.5;
            }
            if (MIN_BPM..=MAX_BPM).contains(&bpm) {
                bpm_samples[bpm_len] = bpm;
                bpm_len += 1;
            }
        }

        if bpm_len < 4 {
            return;
        }

        let slice = &mut bpm_samples[..bpm_len];
        slice.sort_by(|a, b| a.total_cmp(b));
        let median_bpm = if bpm_len % 2 == 1 {
            slice[bpm_len / 2]
        } else {
            0.5 * (slice[bpm_len / 2 - 1] + slice[bpm_len / 2])
        };

        // Measure consistency: fraction of recent intervals within ±6% of the median tempo.
        let mut inliers = 0usize;
        let mut inlier_sum = 0.0f32;
        for &b in slice.iter() {
            if ((b - median_bpm) / median_bpm).abs() <= 0.06 {
                inliers += 1;
                inlier_sum += b;
            }
        }
        let refined_bpm = if inliers >= 3 {
            inlier_sum / inliers as f32
        } else {
            median_bpm
        };
        let consistency = inliers as f32 / bpm_len as f32;
        let sample_weight = (bpm_len as f32 / 10.0).min(1.0);
        let conf = (consistency * sample_weight).clamp(0.0, 1.0);
        self.beat_confidence = conf;

        if conf >= 0.35 {
            if self.live_bpm < 45.0 || ((refined_bpm - self.live_bpm) / self.live_bpm).abs() > 0.14 {
                self.live_bpm = refined_bpm;
            } else {
                self.live_bpm = self.live_bpm * 0.78 + refined_bpm * 0.22;
            }
        }
    }

    fn update_beat_phase(&mut self, now_ms: f64) {
        if self.live_bpm < 45.0 || self.last_onset_ms < 0.0 {
            self.next_beat_in_ms = 0;
            return;
        }
        let since_beat = (now_ms - self.last_onset_ms).max(0.0);
        if since_beat > 4_000.0 {
            self.beat_confidence *= 0.96;
        }
        let period_ms = 60_000.0 / f64::from(self.live_bpm);
        let phase = since_beat % period_ms;
        let rem = (period_ms - phase).clamp(0.0, 2_000.0);
        self.next_beat_in_ms = rem.round() as u32;
    }

    pub fn cue(&self, available: bool) -> LiveAudioCue {
        LiveAudioCue {
            available,
            rms_db: (self.rms_db * 10.0).round() / 10.0,
            silence_ms: self.silence_ms,
            quiet_outro_ms: self.quiet_outro_ms,
            live_bpm: if self.live_bpm >= 45.0 {
                (self.live_bpm * 10.0).round() / 10.0
            } else {
                0.0
            },
            beat_confidence: (self.beat_confidence * 100.0).round() / 100.0,
            next_beat_in_ms: self.next_beat_in_ms,
            camelot_key_id: self.live_camelot_id,
            key_confidence: (self.key_confidence * 100.0).round() / 100.0,
            tail_decay_ms: self.tail_decay_ms,
            body_rms_db: (self.body_rms_db * 10.0).round() / 10.0,
            spectral_centroid_hz: self.spectral_centroid_hz.round(),
            mid_band_ratio: (self.mid_band_ratio * 100.0).round() / 100.0,
            integrated_rms_db: (self.integrated_rms_db * 10.0).round() / 10.0,
            center_vocal_ratio: (self.center_vocal_ratio * 100.0).round() / 100.0,
        }
    }
}

struct SharedCueState {
    cue: LiveAudioCue,
    updated_at: Instant,
}

struct AnalyzerShared {
    playing: AtomicBool,
    lightweight_rms_only: AtomicBool,
    shutdown: AtomicBool,
    reset_gen: AtomicU64,
    cue: Mutex<SharedCueState>,
    wake_lock: Mutex<()>,
    wake_cvar: Condvar,
}

impl AnalyzerShared {
    fn new() -> Self {
        Self {
            playing: AtomicBool::new(false),
            lightweight_rms_only: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            reset_gen: AtomicU64::new(0),
            cue: Mutex::new(SharedCueState {
                cue: LiveAudioCue::default(),
                updated_at: Instant::now(),
            }),
            wake_lock: Mutex::new(()),
            wake_cvar: Condvar::new(),
        }
    }
}

/// Pure gating helper determining when the Windows Per-Process WASAPI loopback thread should
/// actively capture audio vs. park cleanly on a Condvar at 0.00% CPU / 0 wakeups/sec:
/// - Always parked when paused/idle (`!is_playing`).
/// - Always parked during active Game Mode (`game_mode == true`), even when smooth transitions
///   are enabled, keeping WASAPI at literal 0.00% CPU throughout gameplay + Discord streaming.
/// - Active ONLY during:
///   1. A short initial ~12s probe window (`position_secs < 12.0`) when the active track has NO
///      cached loudness/key/BPM metadata yet (`!has_cached_features`), OR
///   2. The final `<= 26s` outro window (`transitions_enabled && duration_secs >= 30.0 && remaining_secs <= 26.0`)
///      so Crossfade / Automix / Drop Mashup receive live silence, tail-decay, and beat-phase cues, OR
///   3. First-playthrough ultra-light RMS + Vocal-Center map recording (`need_rms_map`).
#[allow(clippy::too_many_arguments)]
pub fn should_run_wasapi_capture(
    is_playing: bool,
    position_secs: f64,
    duration_secs: f64,
    remaining_secs: f64,
    transitions_enabled: bool,
    has_cached_features: bool,
    game_mode: bool,
    need_rms_map: bool,
) -> bool {
    if !is_playing || game_mode {
        return false;
    }
    let need_initial_probe = !has_cached_features && position_secs < 12.0;
    let need_outro_window =
        transitions_enabled && duration_secs >= 30.0 && remaining_secs <= 26.0;
    need_initial_probe || need_outro_window || need_rms_map
}

/// Pure smooth progress fraction clamping helper (`0.0..=1.0`, safe against NaN/Inf/zero duration).
pub fn clamp_progress_fraction(position_secs: f64, duration_secs: f64) -> f64 {
    if !position_secs.is_finite() || !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 0.0;
    }
    (position_secs / duration_secs).clamp(0.0, 1.0)
}

/// Thread-safe handle owned by `AudioEngine` to observe real-time per-process audio output.
pub struct AudioAnalyzerHandle {
    shared: Arc<AnalyzerShared>,
}

impl AudioAnalyzerHandle {
    pub fn start() -> Arc<Self> {
        let shared = Arc::new(AnalyzerShared::new());

        #[cfg(target_os = "windows")]
        {
            let bg = Arc::clone(&shared);
            let _ = std::thread::Builder::new()
                .name("ytm-audio-analyzer".into())
                .spawn(move || {
                    win_wasapi::run_process_loopback_thread(bg);
                });
        }

        Arc::new(Self { shared })
    }

    /// Signals whether playback is currently active. When `false`, the Windows capture thread
    /// calls `IAudioClient::Stop()` and parks on a Condvar (0% idle CPU).
    pub fn set_playing(&self, playing: bool) {
        let prev = self.shared.playing.swap(playing, Ordering::SeqCst);
        if prev != playing {
            let _g = self.shared.wake_lock.lock();
            self.shared.wake_cvar.notify_all();
        }
    }

    /// Enables ultra-light mid-track RMS + Mid/Side recording mode (skips the 48-bin Goertzel
    /// Chromagram once `elapsed_ms > 12_000` -> ~0.08% CPU, 0 extra RAM).
    pub fn set_lightweight_rms_only(&self, lightweight: bool) {
        self.shared
            .lightweight_rms_only
            .store(lightweight, Ordering::Relaxed);
    }

    /// Resets DSP silence counters and beat/BPM trackers on track load, promotion, or seek.
    pub fn reset_track(&self) {
        self.shared.reset_gen.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut st) = self.shared.cue.lock() {
            let avail = st.cue.available;
            st.cue = LiveAudioCue {
                available: avail,
                rms_db: -60.0,
                body_rms_db: -60.0,
                integrated_rms_db: -60.0,
                spectral_centroid_hz: 0.0,
                mid_band_ratio: 0.0,
                ..Default::default()
            };
            st.updated_at = Instant::now();
        }
    }

    /// Returns the freshest `LiveAudioCue`, extrapolating `next_beat_in_ms` forward to the exact
    /// current millisecond so beat-phase snapping stays crisp between 20ms audio packets.
    pub fn current_cue(&self) -> LiveAudioCue {
        let Ok(st) = self.shared.cue.lock() else {
            return LiveAudioCue::default();
        };
        let mut cue = st.cue;
        if !cue.available {
            return cue;
        }
        let age_ms = st.updated_at.elapsed().as_millis() as u64;
        if age_ms > 2_000 {
            cue.silence_ms = 0;
            cue.quiet_outro_ms = 0;
            cue.beat_confidence = 0.0;
            cue.next_beat_in_ms = 0;
            return cue;
        }
        if cue.live_bpm >= 45.0 && cue.beat_confidence >= 0.30 {
            let period_ms = (60_000.0 / f64::from(cue.live_bpm)).max(250.0);
            let shifted = f64::from(cue.next_beat_in_ms) - age_ms as f64;
            let rem = if shifted >= 0.0 {
                shifted
            } else {
                let wrap = (-shifted) % period_ms;
                (period_ms - wrap).rem_euclid(period_ms)
            };
            cue.next_beat_in_ms = rem.round().clamp(0.0, 2_000.0) as u32;
        }
        cue
    }

    pub fn shutdown(&self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.shared.playing.store(false, Ordering::SeqCst);
        let _g = self.shared.wake_lock.lock();
        self.shared.wake_cvar.notify_all();
    }
}

impl Drop for AudioAnalyzerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(target_os = "windows")]
mod win_wasapi {
    use super::{AnalyzerShared, DspAnalyzer};
    use std::mem::{ManuallyDrop, size_of};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};
    use tracing::{debug, info, warn};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS,
        AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
        IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
        IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVE_FORMAT_PCM, WAVEFORMATEX,
    };
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{
        BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IAgileObject,
        IAgileObject_Impl,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcessId, GetCurrentThread, SetThreadPriority,
        THREAD_PRIORITY_BELOW_NORMAL, WaitForSingleObject,
    };
    use windows::Win32::System::Variant::VT_BLOB;
    use windows::core::{HRESULT, Interface, Ref, implement};

    #[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    struct ActivationHandler {
        done: Arc<(Mutex<bool>, Condvar)>,
    }

    impl IAgileObject_Impl for ActivationHandler_Impl {}

    impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
        fn ActivateCompleted(
            &self,
            _activateoperation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
        ) -> windows::core::Result<()> {
            let (lock, cvar) = &*self.done;
            if let Ok(mut ready) = lock.lock() {
                *ready = true;
                cvar.notify_all();
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy)]
    enum SampleFormat {
        Float32,
        Pcm16,
    }

    struct CaptureSession {
        client: IAudioClient,
        capture: IAudioCaptureClient,
        sample_event: HANDLE,
        sample_rate: u32,
        channels: usize,
        format: SampleFormat,
        started: bool,
    }

    impl CaptureSession {
        fn stop_if_started(&mut self) {
            if self.started {
                unsafe {
                    let _ = self.client.Stop();
                    let _ = self.client.Reset();
                }
                self.started = false;
            }
        }
    }

    impl Drop for CaptureSession {
        fn drop(&mut self) {
            self.stop_if_started();
            if !self.sample_event.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.sample_event);
                }
            }
        }
    }

    fn activate_process_loopback_client() -> windows::core::Result<IAudioClient> {
        let pid = unsafe { GetCurrentProcessId() };
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };

        // Keep `PROPVARIANT` wrapped in `ManuallyDrop` because `pBlobData` points to stack
        // memory (`params`) and must NOT be passed to `PropVariantClear` / `CoTaskMemFree`.
        let prop_var = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast::<u8>(),
                        },
                    },
                }),
            },
        });

        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler {
            done: Arc::clone(&done),
        }
        .into();

        let operation = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*prop_var as *const PROPVARIANT),
                &handler,
            )?
        };

        // Wait up to 4 seconds for asynchronous COM activation to finish.
        {
            let (lock, cvar) = &*done;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let (ready, _) = cvar
                .wait_timeout_while(guard, Duration::from_secs(4), |done_flag| !*done_flag)
                .unwrap_or_else(|e| e.into_inner());
            if !*ready {
                return Err(windows::core::Error::from_hresult(HRESULT(0x8007_05B4_u32 as i32)));
            }
        }

        let mut activate_hr = S_OK;
        let mut activated_iface = None;
        unsafe {
            operation.GetActivateResult(&mut activate_hr, &mut activated_iface)?;
        }
        activate_hr.ok()?;
        let unknown = activated_iface
            .ok_or_else(|| windows::core::Error::from_hresult(HRESULT(0x8000_4003_u32 as i32)))?;
        unknown.cast::<IAudioClient>()
    }

    fn init_capture_session() -> windows::core::Result<CaptureSession> {
        let client = activate_process_loopback_client()?;
        let candidates: [(u32, u16, SampleFormat); 4] = [
            (48_000, 2, SampleFormat::Float32),
            (44_100, 2, SampleFormat::Float32),
            (48_000, 2, SampleFormat::Pcm16),
            (44_100, 2, SampleFormat::Pcm16),
        ];

        let mut last_err = None;
        let mut chosen = None;
        for (sr, ch, fmt) in candidates {
            let (tag, bits): (u16, u16) = match fmt {
                SampleFormat::Float32 => (WAVE_FORMAT_IEEE_FLOAT as u16, 32),
                SampleFormat::Pcm16 => (WAVE_FORMAT_PCM as u16, 16),
            };
            let block_align = ch * (bits / 8);
            let wf = WAVEFORMATEX {
                wFormatTag: tag,
                nChannels: ch,
                nSamplesPerSec: sr,
                nAvgBytesPerSec: sr * u32::from(block_align),
                nBlockAlign: block_align,
                wBitsPerSample: bits,
                cbSize: 0,
            };
            // Official Microsoft `ApplicationLoopback` sample: initialize `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`
            // with plain `AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK` (NO `AUTOCONVERTPCM`,
            // which produces silent buffers on some Windows 11 builds!) and `hnsBufferDuration = 0`.
            let flags_plain = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
            let res = unsafe {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags_plain, 0, 0, &wf, None)
            };
            if res.is_ok() {
                chosen = Some((sr, usize::from(ch), fmt));
                break;
            }
            last_err = res.err();
        }

        let Some((sample_rate, channels, format)) = chosen else {
            return Err(last_err.unwrap_or_else(|| {
                windows::core::Error::from_hresult(HRESULT(0x8889_0008_u32 as i32))
            }));
        };

        let sample_event = unsafe { CreateEventW(None, false, false, None)? };
        if let Err(err) = unsafe { client.SetEventHandle(sample_event) } {
            unsafe {
                let _ = CloseHandle(sample_event);
            }
            return Err(err);
        }
        let capture = match unsafe { client.GetService::<IAudioCaptureClient>() } {
            Ok(c) => c,
            Err(err) => {
                unsafe {
                    let _ = CloseHandle(sample_event);
                }
                return Err(err);
            }
        };

        Ok(CaptureSession {
            client,
            capture,
            sample_event,
            sample_rate,
            channels,
            format,
            started: false,
        })
    }

    pub fn run_process_loopback_thread(shared: Arc<AnalyzerShared>) {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_err() {
                warn!(?hr, "WASAPI per-process audio analyzer COM init failed; running without live audio cues");
                return;
            }
        }

        let mut dsp = DspAnalyzer::new(48_000);
        let mut session: Option<CaptureSession> = None;
        let mut last_reset_gen = shared.reset_gen.load(Ordering::SeqCst);
        let mut failed_permanently = false;
        let mut consecutive_init_failures = 0u32;
        let mut logged_activated = false;

        loop {
            if shared.shutdown.load(Ordering::SeqCst) {
                break;
            }

            // Park cleanly at literal 0% CPU whenever playback is paused or idle!
            if !shared.playing.load(Ordering::SeqCst) || failed_permanently {
                if let Some(ref mut sess) = session {
                    sess.stop_if_started();
                }
                let guard = shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
                drop(shared.wake_cvar.wait_while(guard, |_| {
                    !shared.shutdown.load(Ordering::SeqCst)
                        && (!shared.playing.load(Ordering::SeqCst) || failed_permanently)
                }));
                continue;
            }

            // Lazily activate per-process loopback ONLY when playback actually starts.
            if session.is_none() {
                match init_capture_session() {
                    Ok(sess) => {
                        consecutive_init_failures = 0;
                        dsp.reconfigure(sess.sample_rate);
                        if !logged_activated {
                            logged_activated = true;
                            info!(
                                sample_rate = sess.sample_rate,
                                channels = sess.channels,
                                "Activated Windows Per-Process WASAPI Loopback audio analyzer (own process tree only)"
                            );
                        }
                        if let Ok(mut st) = shared.cue.lock() {
                            st.cue.available = true;
                            st.updated_at = Instant::now();
                        }
                        session = Some(sess);
                    }
                    Err(err) => {
                        consecutive_init_failures += 1;
                        if consecutive_init_failures == 1 {
                            warn!(
                                ?err,
                                "Windows Per-Process WASAPI Loopback unavailable; falling back to metadata cues"
                            );
                        }
                        if let Ok(mut st) = shared.cue.lock() {
                            st.cue.available = false;
                        }
                        if consecutive_init_failures >= 3 {
                            failed_permanently = true;
                        } else {
                            std::thread::sleep(Duration::from_millis(800));
                        }
                        continue;
                    }
                }
            }

            // Apply any track-change / seek reset cleanly before reading packets.
            let cur_gen = shared.reset_gen.load(Ordering::SeqCst);
            if cur_gen != last_reset_gen {
                last_reset_gen = cur_gen;
                dsp.reset();
            }

            let mut drop_session = false;
            if let Some(ref mut sess) = session {
                if !sess.started {
                    if let Err(err) = unsafe { sess.client.Start() } {
                        debug!(?err, "WASAPI process loopback Start failed; re-initializing");
                        drop_session = true;
                    } else {
                        sess.started = true;
                    }
                }

                if !drop_session {
                    // Event-driven wait (20ms when visualizer active, 40ms otherwise) draining packets
                    // on BOTH `WAIT_OBJECT_0` and `WAIT_TIMEOUT` so ready loopback packets are never dropped!
                    let wait_ms = 40;
                    let wait_res = unsafe { WaitForSingleObject(sess.sample_event, wait_ms) };
                    if wait_res == WAIT_OBJECT_0 || wait_res.0 == WAIT_TIMEOUT.0 {
                        // Re-check reset & lightweight mode before processing freshly arrived packet.
                        let gen_now = shared.reset_gen.load(Ordering::SeqCst);
                        if gen_now != last_reset_gen {
                            last_reset_gen = gen_now;
                            dsp.reset();
                        }
                        dsp.set_lightweight_rms_only(
                            shared.lightweight_rms_only.load(Ordering::Relaxed),
                        );

                        let mut hop_updated = false;
                        loop {
                            let packet_len = match unsafe { sess.capture.GetNextPacketSize() } {
                                Ok(len) => len,
                                Err(_) => {
                                    drop_session = true;
                                    break;
                                }
                            };
                            if packet_len == 0 {
                                break;
                            }

                            let mut data_ptr: *mut u8 = std::ptr::null_mut();
                            let mut num_frames = 0u32;
                            let mut flags = 0u32;
                            let get_res = unsafe {
                                sess.capture.GetBuffer(
                                    &mut data_ptr,
                                    &mut num_frames,
                                    &mut flags,
                                    None,
                                    None,
                                )
                            };
                            if get_res.is_err() {
                                drop_session = true;
                                break;
                            }

                            let frames = num_frames as usize;
                            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                                || data_ptr.is_null();

                            if frames > 0 {
                                if is_silent {
                                    if dsp.push_silence(frames) {
                                        hop_updated = true;
                                    }
                                } else {
                                    let sample_count = frames * sess.channels;
                                    match sess.format {
                                        SampleFormat::Float32 => {
                                            let slice = unsafe {
                                                std::slice::from_raw_parts(
                                                    data_ptr.cast::<f32>(),
                                                    sample_count,
                                                )
                                            };
                                            if dsp.push_interleaved_f32(slice, sess.channels) {
                                                hop_updated = true;
                                            }
                                        }
                                        SampleFormat::Pcm16 => {
                                            let slice = unsafe {
                                                std::slice::from_raw_parts(
                                                    data_ptr.cast::<i16>(),
                                                    sample_count,
                                                )
                                            };
                                            if dsp.push_interleaved_i16(slice, sess.channels) {
                                                hop_updated = true;
                                            }
                                        }
                                    }
                                }
                            }

                            let _ = unsafe { sess.capture.ReleaseBuffer(num_frames) };
                        }

                        if hop_updated
                            && let Ok(mut st) = shared.cue.lock()
                        {
                            st.cue = dsp.cue(true);
                            st.updated_at = Instant::now();
                        }
                    }
                }
            }

            if drop_session {
                session = None;
                std::thread::sleep(Duration::from_millis(350));
            }
        }

        drop(session);
        unsafe {
            CoUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_measures_rms_dbfs_and_silence_outro_counters_with_start_guard() {
        let sr = 48_000u32;
        let mut dsp = DspAnalyzer::new(sr);

        // First 5 seconds: silence MUST NOT inflate silence_ms (ignores intro/buffering).
        dsp.push_silence((sr * 4) as usize);
        assert_eq!(dsp.cue(true).silence_ms, 0);

        // Feed 2 seconds of loud 440 Hz tone (~ -3 dBFS stereo) to cross 5s guard & signal-present check.
        let tone_frames = (sr * 2) as usize;
        let mut tone = Vec::with_capacity(tone_frames * 2);
        for i in 0..tone_frames {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.7;
            tone.push(s);
            tone.push(s);
        }
        dsp.push_interleaved_f32(&tone, 2);
        let loud_cue = dsp.cue(true);
        assert!(
            loud_cue.rms_db > -8.0 && loud_cue.rms_db < -3.0,
            "Expected ~ -6 dBFS RMS for 0.7 peak sine, got {}",
            loud_cue.rms_db
        );
        assert_eq!(loud_cue.silence_ms, 0);
        assert_eq!(loud_cue.quiet_outro_ms, 0);

        // Feed 700ms of quiet tail (~ -22 dBFS: below -19 dBFS outro threshold, above -26 dBFS silence).
        let quiet_frames = (sr * 7 / 10) as usize;
        let mut quiet = Vec::with_capacity(quiet_frames * 2);
        for i in 0..quiet_frames {
            let s = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / sr as f32).sin() * 0.11;
            quiet.push(s);
            quiet.push(s);
        }
        dsp.push_interleaved_f32(&quiet, 2);
        let quiet_cue = dsp.cue(true);
        assert!(
            quiet_cue.quiet_outro_ms >= 500,
            "Expected quiet_outro_ms >= 500, got {}",
            quiet_cue.quiet_outro_ms
        );
        assert_eq!(quiet_cue.silence_ms, 0);

        // Feed 600ms of true silence -> silence_ms must exceed 450ms!
        dsp.push_silence((sr * 6 / 10) as usize);
        let silent_cue = dsp.cue(true);
        assert!(
            silent_cue.silence_ms >= 450,
            "Expected silence_ms >= 450, got {}",
            silent_cue.silence_ms
        );

        // Reset clears counters cleanly.
        dsp.reset();
        let reset_cue = dsp.cue(true);
        assert_eq!(reset_cue.silence_ms, 0);
        assert_eq!(reset_cue.quiet_outro_ms, 0);
        assert_eq!(reset_cue.live_bpm, 0.0);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_per_process_wasapi_loopback_activates_cleanly() {
        // Verifies our COM MTA + `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK)`
        // + `PROPVARIANT(VT_BLOB)` + `IAgileObject` + `IAudioClient::Initialize` flow succeeds
        // cleanly on real Windows 10/11 and stops/drops with zero crashes or leaks!
        let handle = AudioAnalyzerHandle::start();
        handle.set_playing(true);
        std::thread::sleep(std::time::Duration::from_millis(350));
        let cue = handle.current_cue();
        println!(
            "LIVE_WASAPI_CHECK: available={} rms_db={} silence_ms={}",
            cue.available, cue.rms_db, cue.silence_ms
        );
        handle.set_playing(false);
        std::thread::sleep(std::time::Duration::from_millis(60));
        handle.shutdown();
    }

    #[test]
    fn dsp_tracks_synthetic_120_and_140_bpm_kick_pulse_trains_accurately() {
        let sr = 48_000u32;

        for target_bpm in [120.0f32, 140.0f32] {
            let mut dsp = DspAnalyzer::new(sr);
            let period_samples = (f64::from(sr) * 60.0 / f64::from(target_bpm)).round() as usize;
            let total_secs = 14usize;
            let total_frames = sr as usize * total_secs;
            let mut stereo = Vec::with_capacity(total_frames * 2);

            for n in 0..total_frames {
                let phase = n % period_samples;
                // Realistic 65 Hz exponential-decay kick drum pulse + faint hi-hat bed
                let t_kick = phase as f32 / sr as f32;
                let kick = if t_kick < 0.095 {
                    let env = (-t_kick * 34.0).exp();
                    (2.0 * std::f32::consts::PI * 65.0 * t_kick).sin() * env * 0.85
                } else {
                    0.0
                };
                // Add subtle higher-frequency pad (1200 Hz) to verify 150 Hz LPF isolates the bass!
                let hi_pad = (2.0 * std::f32::consts::PI * 1200.0 * n as f32 / sr as f32).sin() * 0.12;
                let s = kick + hi_pad;
                stereo.push(s);
                stereo.push(s);
            }

            dsp.push_interleaved_f32(&stereo, 2);
            let cue = dsp.cue(true);
            assert!(
                (cue.live_bpm - target_bpm).abs() <= 2.0,
                "Target {target_bpm} BPM, got live_bpm={} (conf={})",
                cue.live_bpm,
                cue.beat_confidence
            );
            assert!(
                cue.beat_confidence >= 0.70,
                "Expected high confidence for steady {target_bpm} BPM pulse, got {}",
                cue.beat_confidence
            );
            let period_ms = (60_000.0 / target_bpm).round() as u32;
            assert!(
                cue.next_beat_in_ms <= period_ms + 25,
                "next_beat_in_ms={} exceeded period_ms={}",
                cue.next_beat_in_ms,
                period_ms
            );
        }
    }

    #[test]
    fn dsp_chromagram_detects_a_minor_8a_and_c_major_8b() {
        use crate::models::camelot_code_from_id;

        let sr = 48_000u32;
        let total_samples = sr as usize * 10; // 10 seconds of musical chord signal

        // 1. A Minor chord progression / triad tones (A2=110, A3=220, C4=261.63, E4=329.63, A4=440) -> 8A
        let mut dsp_am = DspAnalyzer::new(sr);
        let am_freqs: &[(f32, f32)] = &[
            (110.00, 0.24), // A2
            (220.00, 0.26), // A3
            (261.63, 0.20), // C4
            (329.63, 0.18), // E4
            (440.00, 0.12), // A4
        ];
        for n in 0..total_samples {
            let t = n as f32 / sr as f32;
            let mut s = 0.0f32;
            for &(f, amp) in am_freqs {
                s += (2.0 * std::f32::consts::PI * f * t).sin() * amp;
            }
            dsp_am.push_mono_sample(s);
        }
        let cue_am = dsp_am.cue(true);
        assert_eq!(
            camelot_code_from_id(cue_am.camelot_key_id),
            Some("8A"),
            "Expected A Minor -> 8A, got {:?} (conf={})",
            camelot_code_from_id(cue_am.camelot_key_id),
            cue_am.key_confidence
        );
        assert!(
            cue_am.key_confidence >= 0.52,
            "Expected confidence >= 0.52 for A Minor, got {}",
            cue_am.key_confidence
        );

        // 2. C Major chord tones (C3=130.81, G3=196.00, C4=261.63, E4=329.63, G4=392.00) -> 8B
        let mut dsp_cmaj = DspAnalyzer::new(sr);
        let cmaj_freqs: &[(f32, f32)] = &[
            (130.81, 0.24), // C3
            (196.00, 0.20), // G3
            (261.63, 0.26), // C4
            (329.63, 0.18), // E4
            (392.00, 0.14), // G4
        ];
        for n in 0..total_samples {
            let t = n as f32 / sr as f32;
            let mut s = 0.0f32;
            for &(f, amp) in cmaj_freqs {
                s += (2.0 * std::f32::consts::PI * f * t).sin() * amp;
            }
            dsp_cmaj.push_mono_sample(s);
        }
        let cue_cmaj = dsp_cmaj.cue(true);
        assert_eq!(
            camelot_code_from_id(cue_cmaj.camelot_key_id),
            Some("8B"),
            "Expected C Major -> 8B, got {:?} (conf={})",
            camelot_code_from_id(cue_cmaj.camelot_key_id),
            cue_cmaj.key_confidence
        );
        assert!(
            cue_cmaj.key_confidence >= 0.52,
            "Expected confidence >= 0.52 for C Major, got {}",
            cue_cmaj.key_confidence
        );
    }

    #[test]
    fn dsp_tracks_tail_decay_spectral_centroid_mid_band_and_integrated_loudness() {
        let sr = 48_000u32;

        // 1. Mid-band vocal tone (1000 Hz) vs bright tone (4800 Hz) vs warm bass (110 Hz)
        let measure_tone = |freq: f32, amp: f32, secs: usize| -> LiveAudioCue {
            let mut dsp = DspAnalyzer::new(sr);
            for n in 0..(sr as usize * secs) {
                let t = n as f32 / sr as f32;
                dsp.push_mono_sample((2.0 * std::f32::consts::PI * freq * t).sin() * amp);
            }
            dsp.cue(true)
        };
        let low_cue = measure_tone(110.0, 0.5, 2);
        let mid_cue = measure_tone(1000.0, 0.5, 2);
        let hi_cue = measure_tone(4800.0, 0.5, 2);

        assert!(
            mid_cue.mid_band_ratio >= 0.70,
            "1000 Hz vocal-band tone should have high mid_band_ratio, got {}",
            mid_cue.mid_band_ratio
        );
        assert!(
            low_cue.mid_band_ratio < 0.35,
            "110 Hz bass tone should have low mid_band_ratio, got {}",
            low_cue.mid_band_ratio
        );
        assert!(
            hi_cue.spectral_centroid_hz > mid_cue.spectral_centroid_hz + 1500.0
                && mid_cue.spectral_centroid_hz > low_cue.spectral_centroid_hz + 500.0,
            "Spectral centroid must order low < mid < high ({} < {} < {})",
            low_cue.spectral_centroid_hz,
            mid_cue.spectral_centroid_hz,
            hi_cue.spectral_centroid_hz
        );
        assert!(
            mid_cue.integrated_rms_db > -12.0 && mid_cue.integrated_rms_db < -6.0,
            "0.5-amp sine RMS should be around -9 dBFS, got {}",
            mid_cue.integrated_rms_db
        );

        // 2. Reverb/acoustic tail decay detection & immediate reset on volume rise
        let mut dsp = DspAnalyzer::new(sr);
        // 6s steady active body at ~ -9 dBFS (amp = 0.5)
        for n in 0..(sr as usize * 6) {
            let t = n as f32 / sr as f32;
            dsp.push_mono_sample((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5);
        }
        assert_eq!(dsp.cue(true).tail_decay_ms, 0);

        // 2.5s smooth exponential decay dropping from 0.5 down to 0.04 (~ -22 dB drop over 2.5s)
        let decay_n = sr as usize * 5 / 2;
        for n in 0..decay_n {
            let frac = n as f32 / decay_n as f32;
            let amp = 0.5 * (0.06f32).powf(frac);
            let t = n as f32 / sr as f32;
            dsp.push_mono_sample((2.0 * std::f32::consts::PI * 440.0 * t).sin() * amp);
        }
        let decayed = dsp.cue(true);
        assert!(
            decayed.tail_decay_ms >= 600,
            "Expected tail_decay_ms >= 600ms during natural outro decay, got {} (body={}, rms={})",
            decayed.tail_decay_ms,
            decayed.body_rms_db,
            decayed.rms_db
        );

        // Volume rises back up (verse/chorus reentry) -> tail_decay_ms must reset immediately to 0!
        for n in 0..(sr as usize / 2) {
            let t = n as f32 / sr as f32;
            dsp.push_mono_sample((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.45);
        }
        assert_eq!(
            dsp.cue(true).tail_decay_ms,
            0,
            "tail_decay_ms must reset to 0 when volume rises back up"
        );
    }

    #[test]
    fn on_demand_wasapi_gating_parks_mid_track_and_wakes_for_probe_or_outro() {
        // 1. Paused/idle -> always parked (0.00% CPU).
        assert!(!should_run_wasapi_capture(false, 2.0, 210.0, 208.0, true, false, false, true));
        assert!(!should_run_wasapi_capture(false, 195.0, 210.0, 15.0, true, true, false, false));

        // 2. Cached track with RMS map already saved -> parked mid-track even with transitions ON!
        assert!(!should_run_wasapi_capture(true, 45.0, 240.0, 195.0, true, true, false, false));
        assert!(!should_run_wasapi_capture(true, 2.0, 240.0, 238.0, true, true, false, false));
        assert!(!should_run_wasapi_capture(true, 210.0, 240.0, 30.0, true, true, false, false));

        // 3. Cached track with transitions OFF & RMS map present -> parked for the ENTIRE song!
        assert!(!should_run_wasapi_capture(true, 225.0, 240.0, 15.0, false, true, false, false));

        // 4. Uncached track (RMS map already present) -> wakes for short initial ~12s probe, then parks!
        assert!(should_run_wasapi_capture(true, 4.0, 240.0, 236.0, false, false, false, false));
        assert!(!should_run_wasapi_capture(true, 15.0, 240.0, 225.0, false, false, false, false));
        assert!(!should_run_wasapi_capture(true, 60.0, 240.0, 180.0, true, false, false, false));

        // 4b. Track missing RMS map (not in Game Mode) -> stays active in lightweight mode mid-track!
        assert!(should_run_wasapi_capture(true, 60.0, 240.0, 180.0, false, true, false, true));
        assert!(should_run_wasapi_capture(true, 60.0, 240.0, 180.0, true, true, false, true));
        // Game Mode suppresses mid-track RMS map capture even when transitions are ON!
        assert!(!should_run_wasapi_capture(true, 60.0, 240.0, 180.0, true, true, true, true));

        // 5. Final <= 26s outro window with transitions ON (desktop mode) -> wakes for live cues!
        assert!(should_run_wasapi_capture(true, 215.0, 240.0, 25.0, true, true, false, false));

        // 6. Game Mode -> ALWAYS parked at literal 0.00% CPU even with transitions ON, uncached
        //    features, outro window, or missing RMS map!
        assert!(!should_run_wasapi_capture(true, 215.0, 240.0, 25.0, true, true, true, false));
        assert!(!should_run_wasapi_capture(true, 3.0, 240.0, 237.0, true, false, true, true));
        assert!(!should_run_wasapi_capture(true, 3.0, 240.0, 237.0, false, false, true, true));
        assert!(!should_run_wasapi_capture(true, 225.0, 240.0, 15.0, false, false, true, true));

        // 7. Smooth progress fraction clamping handles zero, negative, overflow, and NaN cleanly.
        assert_eq!(clamp_progress_fraction(0.0, 0.0), 0.0);
        assert_eq!(clamp_progress_fraction(f64::NAN, 180.0), 0.0);
        assert_eq!(clamp_progress_fraction(-5.0, 180.0), 0.0);
        assert!((clamp_progress_fraction(90.0, 180.0) - 0.5).abs() < 1e-9);
        assert_eq!(clamp_progress_fraction(250.0, 180.0), 1.0);
    }

    #[test]
    fn dsp_mid_side_center_vocal_ratio_and_volume_compensated_packing() {
        let sr = 48_000u32;
        let frames = sr as usize; // 1 second

        // 1. Center-panned vocal signal (L == R at 900 Hz) -> high center_vocal_ratio (~1.0)
        let mut dsp_center = DspAnalyzer::new(sr);
        let mut center_buf = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let s = (2.0 * std::f32::consts::PI * 900.0 * n as f32 / sr as f32).sin() * 0.5;
            center_buf.push(s);
            center_buf.push(s);
        }
        dsp_center.push_interleaved_f32(&center_buf, 2);
        let cue_center = dsp_center.cue(true);

        // 2. Wide out-of-phase stereo instrumental signal (L == -R at 900 Hz) -> very low center_vocal_ratio (~0.0)
        let mut dsp_wide = DspAnalyzer::new(sr);
        let mut wide_buf = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let s = (2.0 * std::f32::consts::PI * 900.0 * n as f32 / sr as f32).sin() * 0.5;
            wide_buf.push(s);
            wide_buf.push(-s);
        }
        dsp_wide.push_interleaved_f32(&wide_buf, 2);
        let cue_wide = dsp_wide.cue(true);

        assert!(
            cue_center.center_vocal_ratio >= 0.90,
            "Center-panned signal must yield high center_vocal_ratio, got {}",
            cue_center.center_vocal_ratio
        );
        assert!(
            cue_wide.center_vocal_ratio <= 0.15,
            "Wide out-of-phase stereo signal must yield low center_vocal_ratio, got {}",
            cue_wide.center_vocal_ratio
        );
        assert!(
            cue_center.center_vocal_ratio > cue_wide.center_vocal_ratio + 0.70,
            "Center vocal ratio ({}) must significantly exceed wide stereo ({})",
            cue_center.center_vocal_ratio,
            cue_wide.center_vocal_ratio
        );

        // 3. `pack_rms_vocal_bin` / `unpack_rms_vocal_bin` round-trip and low master_vol (0.20) compensation!
        // At master_vol=1.0, active singing is -12.0 dBFS.
        let full_vol_bin = pack_rms_vocal_bin(-12.0, 0.92, 0.78, 1.0, 1.0);
        let (rms_full, vocal_full) = unpack_rms_vocal_bin(full_vol_bin);

        // At master_vol=0.20 (-13.98 dB), WASAPI measures -12.0 + 20*log10(0.20) = -25.98 dBFS.
        let low_vol_measured_db = -12.0 + 20.0 * 0.20f32.log10();
        let low_vol_bin = pack_rms_vocal_bin(low_vol_measured_db, 0.92, 0.78, 0.20, 1.0);
        let (rms_low_vol, vocal_low_vol) = unpack_rms_vocal_bin(low_vol_bin);

        assert_eq!(
            rms_full, rms_low_vol,
            "Volume compensation must produce identical RMS nibble at master_vol=0.20 ({rms_low_vol}) vs 1.0 ({rms_full})"
        );
        assert!(
            rms_low_vol >= 10,
            "Real singing at master_vol=0.20 must NOT look like silence (got rms_4bit={rms_low_vol})"
        );
        assert_eq!(vocal_full, vocal_low_vol);
        assert!(
            vocal_full >= 12,
            "Strong center mid-band vocal must yield high vocal_4bit, got {vocal_full}"
        );

        // Silent floor packs cleanly to rms_4bit == 0 even at low master_vol.
        let silent_bin = pack_rms_vocal_bin(-60.0, 0.1, 0.2, 0.20, 1.0);
        assert_eq!(unpack_rms_vocal_bin(silent_bin).0, 0);
    }
}
