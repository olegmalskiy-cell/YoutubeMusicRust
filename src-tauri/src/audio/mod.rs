pub mod analyzer;

use crate::cache::AppCache;
use crate::models::{
    AutomixCuePlan, DeckCommand, LiveAudioCue, LyricsData, PersistedPlaybackSession,
    PlayerProgress, PlayerSnapshot, RepeatMode, SleepTimerStatus, Track, TrackAudioFeatures,
    TrackLifecycleEvent, TrackSegments, TransitionConfig, TransitionMode, camelot_code_from_id,
    default_ambient_palette, sanitize_dj_set_vibe, sanitize_playback_rate,
};
use crate::ytm::{
    YtmService, camelot_compatibility, is_speed_modified_title,
    should_auto_upgrade_video_to_audio, track_looks_like_video, tracks_are_canonical_duplicates,
};
use analyzer::{
    AudioAnalyzerHandle, RMS_MAP_BIN_SECS, RMS_MAP_MAX_BINS, pack_rms_vocal_bin,
    should_run_wasapi_capture, unpack_rms_vocal_bin,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

const MAX_CONSECUTIVE_EMBED_SKIPS: u32 = 3;

/// Computes gentle `-14 LUFS` loudness normalization multiplier (`0.71..=1.15`) and display
/// dB delta (rounded to 0.1 dB, e.g. `-2.0`) from a track's effective `gain_db` (`-18 LUFS` ref).
/// YouTube Music already applies server-side `-14 LUFS` attenuation, so we cap attenuation gently
/// at `-3.0 dB` (`0.71`) to prevent double-attenuation when the user explicitly enables `Norm`.
pub fn compute_loudness_norm(enabled: bool, gain_db: Option<f32>) -> (f32, Option<f32>) {
    if !enabled {
        return (1.0, None);
    }
    let Some(raw) = gain_db.filter(|g| g.is_finite()) else {
        return (1.0, None);
    };
    // Deezer ReplayGain (`-18 LUFS` ref) -> YouTube Music native `-14 LUFS` target: `+4.0 dB` offset.
    let adj_db = (raw + 4.0).clamp(-3.0, 1.2);
    let scale = 10.0f32.powf(adj_db / 20.0).clamp(0.71, 1.15);
    let disp_db = (adj_db * 10.0).round() / 10.0;
    (scale, Some(disp_db))
}

/// Resolves a track's effective ReplayGain-equivalent dB value, preferring catalog `gain_db`
/// and seamlessly falling back to our live WASAPI gated `integrated_rms_db` measurement
/// referenced to `-18 LUFS` so `compute_loudness_norm` aligns both to `-16 LUFS`.
/// Strictly rejects unmeasured/corrupted `integrated_rms_db` (`<= -55.0` or `>= -0.5 dBFS`).
pub fn effective_track_gain_db(feat: &TrackAudioFeatures) -> Option<f32> {
    feat.gain_db.filter(|g| g.is_finite()).or_else(|| {
        feat.integrated_rms_db
            .filter(|r| r.is_finite() && *r > -55.0 && *r < -0.5)
            .map(|rms| (-18.0 - rms).clamp(-14.0, 8.0))
    })
}

/// Validates that a live WASAPI `LiveAudioCue` carries genuine measured acoustic energy
/// (rejecting unmeasured/default `-60.0` or poisoned `0.0 dBFS` / `0 Hz` cues before persistence).
pub fn is_valid_live_acoustic_cue(cue: &LiveAudioCue) -> bool {
    cue.available
        && cue.integrated_rms_db.is_finite()
        && cue.integrated_rms_db > -55.0
        && cue.integrated_rms_db < -0.5
        && cue.spectral_centroid_hz.is_finite()
        && cue.spectral_centroid_hz > 50.0
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// Deterministic command sent to the Dual-Deck official YouTube IFrame player in `main`.
    DeckCommand(DeckCommand),
    /// Emitted when a track load begins (UI shows loading indicator without desyncing active audio).
    TrackLoading(TrackLifecycleEvent),
    /// Emitted ONLY when the active deck actually starts/promotes `track`.
    TrackActive(TrackLifecycleEvent),
    /// Ultra-lightweight (~120 bytes) live progress tick emitted at 4 Hz while playing (0 Hz paused).
    Progress(PlayerProgress),
    /// Emitted once per track play when standard Last.fm/ListenBrainz scrobble threshold is reached.
    ScrobbleTrack(Track),
    /// Emitted once per track within `<= 2.2s` of track end while hidden/Game Mode so WebView2
    /// wakes briefly to deliver YouTube's `ENDED` event cleanly for uninterrupted auto-advance!
    EndOfTrackWake(u64),
    /// Emitted on explicit seek so OS SMTC / MPRIS timeline updates immediately.
    Seeked(Box<PlayerSnapshot>),
    /// Emitted whenever the Sleep Timer state changes.
    SleepTimerChanged(SleepTimerStatus),
    /// Full playback snapshot emitted ONLY on structural state changes (track, queue, volume, etc.).
    StateChanged(Box<PlayerSnapshot>),
}

#[derive(Debug, Clone)]
enum SleepTimerState {
    Off,
    EndOfTrack,
    Countdown { deadline: Instant },
}

/// Ultra-light 0.5-second bin recorder (`~420 B` for a 3.5-min song, capped at 1,200 bins = 10 min)
/// allocated ONLY while playing a track that does not yet have `rms_map_v1:<track_id>` in SQLite.
struct RmsMapRecorder {
    track_id: String,
    expected_bins: usize,
    bins: Vec<u8>,
    filled: Vec<bool>,
    filled_count: usize,
    saved: bool,
}

impl RmsMapRecorder {
    fn new(track_id: String, duration_secs: f64) -> Self {
        let expected_bins = if duration_secs.is_finite() && duration_secs > 1.0 {
            ((duration_secs / RMS_MAP_BIN_SECS).ceil() as usize).clamp(1, RMS_MAP_MAX_BINS)
        } else {
            0
        };
        Self {
            track_id,
            expected_bins,
            bins: vec![0u8; expected_bins],
            filled: vec![false; expected_bins],
            filled_count: 0,
            saved: false,
        }
    }

    fn ensure_duration(&mut self, duration_secs: f64) {
        if !duration_secs.is_finite() || duration_secs <= 1.0 {
            return;
        }
        let target =
            ((duration_secs / RMS_MAP_BIN_SECS).ceil() as usize).clamp(1, RMS_MAP_MAX_BINS);
        if target > self.expected_bins {
            self.expected_bins = target;
        }
        if self.bins.len() < self.expected_bins {
            self.bins.resize(self.expected_bins, 0);
        }
        if self.filled.len() < self.expected_bins {
            self.filled.resize(self.expected_bins, false);
        }
    }

    fn record(&mut self, position_secs: f64, packed: u8) {
        if self.saved || !position_secs.is_finite() || position_secs < 0.0 {
            return;
        }
        let idx = (position_secs / RMS_MAP_BIN_SECS).floor() as usize;
        if idx >= RMS_MAP_MAX_BINS {
            return;
        }
        if idx >= self.bins.len() || idx >= self.filled.len() {
            let new_len = (idx + 1).min(RMS_MAP_MAX_BINS);
            if self.bins.len() < new_len {
                self.bins.resize(new_len, 0);
            }
            if self.filled.len() < new_len {
                self.filled.resize(new_len, false);
            }
            self.expected_bins = self.expected_bins.max(new_len);
        }
        if idx >= self.bins.len() || idx >= self.filled.len() {
            return;
        }
        if !self.filled[idx] {
            self.bins[idx] = packed;
            self.filled[idx] = true;
            self.filled_count += 1;
        } else {
            let (r0, v0) = unpack_rms_vocal_bin(self.bins[idx]);
            let (r1, v1) = unpack_rms_vocal_bin(packed);
            let r = (u16::from(r0) + u16::from(r1)).div_ceil(2).min(15) as u8;
            let v = (u16::from(v0) + u16::from(v1)).div_ceil(2).min(15) as u8;
            self.bins[idx] = ((r & 0x0F) << 4) | (v & 0x0F);
        }
    }

    fn interpolate_gaps(bins: &mut [u8], filled: &[bool]) {
        let len = bins.len().min(filled.len());
        let mut i = 0usize;
        while i < len {
            if filled[i] {
                i += 1;
                continue;
            }
            let start = i;
            while i < len && !filled[i] {
                i += 1;
            }
            let end = i; // [start..end) is unfilled
            let left = start
                .checked_sub(1)
                .filter(|&l| l < len && filled[l])
                .and_then(|l| bins.get(l).copied());
            let right = (end < len && filled[end])
                .then(|| bins.get(end).copied())
                .flatten();
            match (left, right) {
                (Some(lb), Some(rb)) => {
                    let (lr, lv) = unpack_rms_vocal_bin(lb);
                    let (rr, rv) = unpack_rms_vocal_bin(rb);
                    let steps = (end - start + 1) as f32;
                    for (k, slot) in bins[start..end].iter_mut().enumerate() {
                        let t = (k + 1) as f32 / steps;
                        let r = (f32::from(lr) * (1.0 - t) + f32::from(rr) * t)
                            .round()
                            .clamp(0.0, 15.0) as u8;
                        let v = (f32::from(lv) * (1.0 - t) + f32::from(rv) * t)
                            .round()
                            .clamp(0.0, 15.0) as u8;
                        *slot = ((r & 0x0F) << 4) | (v & 0x0F);
                    }
                }
                (Some(lb), None) => {
                    for slot in &mut bins[start..end] {
                        *slot = lb;
                    }
                }
                (None, Some(rb)) => {
                    for slot in &mut bins[start..end] {
                        *slot = rb;
                    }
                }
                (None, None) => {}
            }
        }
    }

    /// Triggers an early flush once `>= 80%` of expected bins are filled (`>= 20` bins), freeing
    /// the temporary buffer immediately so WASAPI can park for the rest of mid-track playback.
    fn try_early_flush(&mut self) -> Option<(String, Vec<u8>)> {
        if self.saved || self.expected_bins < 20 || self.filled_count < 20 {
            return None;
        }
        if self.filled_count * 100 < self.expected_bins * 80 {
            return None;
        }
        let len = self
            .expected_bins
            .min(self.bins.len())
            .min(self.filled.len());
        if len < 20 {
            return None;
        }
        let mut out = self.bins[..len].to_vec();
        Self::interpolate_gaps(&mut out, &self.filled[..len]);
        self.saved = true;
        self.bins = Vec::new();
        self.filled = Vec::new();
        Some((self.track_id.clone(), out))
    }

    /// Finalizes on track completion / track switch if `>= 20` bins and `>= 60%` coverage.
    fn finalize_if_eligible(mut self) -> Option<(String, Vec<u8>)> {
        if self.saved || self.expected_bins < 20 || self.filled_count < 20 {
            return None;
        }
        if self.filled_count * 100 < self.expected_bins * 60 {
            return None;
        }
        let len = self
            .expected_bins
            .min(self.bins.len())
            .min(self.filled.len());
        if len < 20 {
            return None;
        }
        self.bins.truncate(len);
        self.filled.truncate(len);
        Self::interpolate_gaps(&mut self.bins, &self.filled);
        Some((self.track_id, self.bins))
    }
}

struct QueueState {
    /// Active deterministic playback order (shuffled when `shuffle == true`, original when `false`).
    queue: Vec<Track>,
    /// Unshuffled base queue preserved so toggling Shuffle OFF restores exact original order!
    original_queue: Vec<Track>,
    /// Monotonic queue revision incremented on EVERY queue/order change (fixes Up Next freeze!).
    queue_version: u64,
    index: Option<usize>,
    shuffle: bool,
    repeat: RepeatMode,
    volume: f32,
    muted: bool,
    playback_rate: f32,
    loudness_normalization: bool,
    data_saver: bool,
    prefer_audio_version: bool,
    dj_set_mode: bool,
    dj_set_vibe: String,
    manual_video_lock_id: Option<String>,
    scrubbing: bool,
    transition_config: TransitionConfig,
    /// Track ID currently mounted & pre-warmed on lazy standby Deck B (only within <= 22s).
    cued_standby_id: Option<String>,
    radio_fetched_for_id: Option<String>,
    radio_seed_id: Option<String>,
    radio_continuation: Option<String>,
    consecutive_embed_errors: u32,
    pending_track: Option<Track>,
    /// True if an in-flight track load should begin audible playback upon `on_deck_active`.
    /// Cleared to `false` by `force_pause()` / `set_playing(false)` so handoff pauses mid-load tracks cleanly!
    pending_autoplay: bool,
    active_embed_orig_id: Option<String>,
    active_embed_playback_id: Option<String>,
    active_embed_tried_ids: Vec<String>,
    standby_embed_orig_id: Option<String>,
    standby_embed_playback_id: Option<String>,
    standby_embed_tried_ids: Vec<String>,
    live_bpm_applied_req_id: u64,
    live_bpm_value: f32,
    live_key_applied_req_id: u64,
    live_key_confidence: f32,
    live_acoustic_persisted_req_id: u64,
    active_has_cached_acoustic: bool,
    active_has_rms_map: bool,
    rms_recorder: Option<RmsMapRecorder>,
    history_logged_req_id: u64,
    scrobble_submitted_req_id: u64,
    cloud_playback_reported_req_id: u64,
    cloud_watchtime_reported_req_id: u64,
    /// Strict manual-play gate: true ONLY when the active track was explicitly started by the user.
    /// Auto-advanced tracks (crossfade promotion, end-of-track auto-next, error auto-skip, session restore)
    /// are false and MUST NOT be recorded into local play_history, cloud watch history, or Quick Picks recency.
    active_track_user_initiated: bool,
    end_of_track_wake_req_id: u64,
    active_listen_accum_secs: f64,
    last_progress_pos_secs: f64,
    sleep_timer: SleepTimerState,
    snapshot: PlayerSnapshot,
}

fn bump_queue_version(g: &mut QueueState) {
    g.queue_version = g.queue_version.wrapping_add(1).max(1);
    g.snapshot.queue = g.queue.clone();
    g.snapshot.queue_version = g.queue_version;
}

/// Rust PlaybackController (Single Source of Truth):
/// Owns queue, monotonic `playback_request_id`, shuffle/repeat/volume/transition state,
/// Sleep Timer, SQLite session persistence, live YTM radio expansion, dominant ambient color
/// extraction, real-time per-process WASAPI audio analyzer, and deterministic synchronization
/// across the Lazy Dual-Deck official YouTube IFrame Player, Windows SMTC / Linux MPRIS
/// (`souvlaki`), Discord RPC, and Mini-Player.
pub struct AudioEngine {
    state: Arc<Mutex<QueueState>>,
    ytm: Arc<YtmService>,
    cache: Arc<AppCache>,
    analyzer: Arc<AudioAnalyzerHandle>,
    runtime: tokio::runtime::Handle,
    on_event: Arc<dyn Fn(EngineEvent) + Send + Sync>,
    /// Monotonic request ID — Single Source of Truth preventing ANY track title/audio desync!
    playback_request_id: Arc<AtomicU64>,
    /// Monotonic generation token for cancelling active Sleep Timer countdowns cleanly.
    sleep_generation: Arc<AtomicU64>,
    /// True when main window is unfocused/minimized/hidden (and Mini-Player is not visible).
    ui_backgrounded: Arc<AtomicBool>,
    /// True when Windows fullscreen / borderless-fullscreen Game Mode is active.
    game_mode: Arc<AtomicBool>,
    /// True on Android TV when Cinema / Now Playing lyrics overlay is open (140ms cadence vs 450ms catalog).
    android_fast_progress: Arc<AtomicBool>,
    /// Timestamp of the last `EngineEvent::Progress` emitted to WebView2 (throttled to 1 Hz in background).
    last_ui_progress_emit: Mutex<Option<Instant>>,
}

impl AudioEngine {
    #[allow(clippy::too_many_arguments)]
    pub fn start<F>(
        ytm: Arc<YtmService>,
        cache: Arc<AppCache>,
        runtime: tokio::runtime::Handle,
        initial_volume: f32,
        initial_transition: TransitionConfig,
        initial_shuffle: bool,
        initial_repeat: RepeatMode,
        initial_playback_rate: f32,
        on_event: F,
    ) -> Arc<Self>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        let on_event: Arc<dyn Fn(EngineEvent) + Send + Sync> = Arc::new(on_event);
        let vol = initial_volume.clamp(0.0, 1.0);
        let tr_cfg = initial_transition.sanitized();
        let rate = sanitize_playback_rate(initial_playback_rate);

        // Restore last persisted playback session (queue + track + position, paused cleanly).
        let restored = cache.load_playback_session().unwrap_or_default();
        let restored_idx = restored
            .queue_index
            .filter(|&i| i < restored.queue.len());
        let restored_track = restored_idx.and_then(|i| restored.queue.get(i).cloned());
        let restored_dur = restored_track
            .as_ref()
            .map(|t| f64::from(t.duration_secs))
            .unwrap_or(0.0);
        let restored_rgb = restored_track
            .as_ref()
            .map(|t| t.ambient_rgb)
            .unwrap_or_else(crate::models::default_ambient_rgb);
        let restored_palette = restored_track
            .as_ref()
            .map(|t| t.ambient_palette)
            .unwrap_or_else(default_ambient_palette);

        let restored_original = if restored.original_queue.is_empty() {
            restored.queue.clone()
        } else {
            restored.original_queue.clone()
        };
        let initial_settings = cache.load_settings();
        let loudness_norm = initial_settings.loudness_normalization;
        let data_saver = initial_settings.data_saver;
        let prefer_audio_version = initial_settings.prefer_audio_version;
        let dj_set_mode = initial_settings.dj_set_mode;
        let dj_set_vibe = sanitize_dj_set_vibe(&initial_settings.dj_set_vibe);
        let (norm_scale, norm_db) = compute_loudness_norm(
            loudness_norm,
            restored_track.as_ref().and_then(|t| t.gain_db),
        );

        let initial_snapshot = PlayerSnapshot {
            request_id: 0,
            current_track: restored_track,
            loading_track: None,
            is_playing: false,
            is_buffering: false,
            position_secs: restored.position_secs.min(restored_dur.max(0.0)),
            duration_secs: restored_dur,
            volume: vol,
            muted: false,
            shuffle: initial_shuffle,
            repeat: initial_repeat,
            queue: restored.queue.clone(),
            queue_version: 1,
            queue_index: restored_idx,
            transition_active: false,
            transition_progress: 0.0,
            active_deck: "A".to_string(),
            ambient_rgb: restored_rgb,
            ambient_palette: restored_palette,
            playback_rate: rate,
            error: None,
            automix_plan: None,
            loudness_normalization: loudness_norm,
            norm_gain_db: norm_db,
            norm_gain_scale: norm_scale,
        };

        let state = Arc::new(Mutex::new(QueueState {
            original_queue: restored_original,
            queue: restored.queue,
            queue_version: 1,
            index: restored_idx,
            shuffle: initial_shuffle,
            repeat: initial_repeat,
            volume: vol,
            muted: false,
            playback_rate: rate,
            loudness_normalization: loudness_norm,
            data_saver,
            prefer_audio_version,
            dj_set_mode,
            dj_set_vibe,
            manual_video_lock_id: None,
            scrubbing: false,
            transition_config: tr_cfg,
            cued_standby_id: None,
            radio_fetched_for_id: None,
            radio_seed_id: None,
            radio_continuation: None,
            consecutive_embed_errors: 0,
            pending_track: None,
            pending_autoplay: false,
            active_embed_orig_id: None,
            active_embed_playback_id: None,
            active_embed_tried_ids: Vec::new(),
            standby_embed_orig_id: None,
            standby_embed_playback_id: None,
            standby_embed_tried_ids: Vec::new(),
            live_bpm_applied_req_id: 0,
            live_bpm_value: 0.0,
            live_key_applied_req_id: 0,
            live_key_confidence: 0.0,
            live_acoustic_persisted_req_id: 0,
            active_has_cached_acoustic: false,
            active_has_rms_map: false,
            rms_recorder: None,
            history_logged_req_id: 0,
            scrobble_submitted_req_id: 0,
            cloud_playback_reported_req_id: 0,
            cloud_watchtime_reported_req_id: 0,
            active_track_user_initiated: false,
            end_of_track_wake_req_id: 0,
            active_listen_accum_secs: 0.0,
            last_progress_pos_secs: 0.0,
            sleep_timer: SleepTimerState::Off,
            snapshot: initial_snapshot,
        }));

        let analyzer = AudioAnalyzerHandle::start();

        Arc::new(Self {
            state,
            ytm,
            cache,
            analyzer,
            runtime,
            on_event,
            playback_request_id: Arc::new(AtomicU64::new(0)),
            sleep_generation: Arc::new(AtomicU64::new(0)),
            ui_backgrounded: Arc::new(AtomicBool::new(false)),
            game_mode: Arc::new(AtomicBool::new(false)),
            android_fast_progress: Arc::new(AtomicBool::new(false)),
            last_ui_progress_emit: Mutex::new(None),
        })
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        self.state.lock().unwrap().snapshot.clone()
    }

    pub fn transition_config(&self) -> TransitionConfig {
        self.state.lock().unwrap().transition_config.clone()
    }

    pub fn sleep_timer_status(&self) -> SleepTimerStatus {
        let g = self.state.lock().unwrap();
        sleep_timer_status_from_state(&g.sleep_timer)
    }

    pub fn current_live_audio(&self) -> LiveAudioCue {
        self.analyzer.current_cue()
    }

    /// Signals whether the UI is currently backgrounded (main unfocused/minimized/hidden and
    /// Mini-Player not visible) so `player-progress` IPC throttles from 4 Hz to 1 Hz and hidden
    /// Tray playback suspends standby Deck B pre-warming cleanly.
    pub fn set_ui_backgrounded(&self, backgrounded: bool) {
        let prev = self.ui_backgrounded.swap(backgrounded, Ordering::SeqCst);
        if prev != backgrounded {
            let mut clear_standby = false;
            if backgrounded {
                let mut g = self.state.lock().unwrap();
                if !g.snapshot.transition_active && g.cued_standby_id.is_some() {
                    g.cued_standby_id = None;
                    clear_standby = true;
                }
            } else if let Ok(mut last) = self.last_ui_progress_emit.lock() {
                *last = None;
            }
            if clear_standby {
                (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
            }
        }
    }

    /// On Android TV, raises `player-progress` IPC cadence to ~7 Hz (140ms) only while Cinema or
    /// Now Playing lyrics is open, and drops back to ~2.2 Hz (450ms) during catalog browsing.
    pub fn set_android_fast_progress(&self, active: bool) {
        let prev = self.android_fast_progress.swap(active, Ordering::Relaxed);
        if !prev && active
            && let Ok(mut last) = self.last_ui_progress_emit.lock()
        {
            *last = None;
        }
    }

    /// Signals Windows fullscreen / borderless-fullscreen Game Mode so background IPC throttles
    /// to 1 Hz, WASAPI capture parks at 0.00% CPU, and dual-deck standby pre-warming suspends
    /// (clearing any parked standby deck immediately unless a blend is already in progress).
    pub fn set_game_mode(&self, active: bool) {
        let prev = self.game_mode.swap(active, Ordering::SeqCst);
        if prev != active {
            let mut clear_standby = false;
            if active {
                let mut g = self.state.lock().unwrap();
                if !g.snapshot.transition_active {
                    g.cued_standby_id = None;
                    clear_standby = true;
                }
            } else if let Ok(mut last) = self.last_ui_progress_emit.lock() {
                *last = None;
            }
            if clear_standby {
                (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
            }
            self.sync_wasapi_capture_state();
        }
    }

    fn track_has_cached_acoustic(&self, track_id: &str) -> bool {
        self.cache
            .load_cached_audio_features(track_id)
            .is_some_and(|feat| {
                effective_track_gain_db(&feat).is_some()
                    && feat.camelot_key.is_some()
                    && feat.bpm >= 45.0
            })
    }

    fn sync_wasapi_capture_state(&self) {
        let game_mode = self.game_mode.load(Ordering::Relaxed);
        let (want, lightweight) = {
            let g = self.state.lock().unwrap();
            let dur = g.snapshot.duration_secs;
            let pos = g.snapshot.position_secs;
            let effective_end = g
                .snapshot
                .automix_plan
                .as_ref()
                .filter(|p| p.out_point_secs > 15.0 && p.out_point_secs <= dur)
                .map(|p| p.out_point_secs)
                .unwrap_or(dur);
            let remaining = (effective_end - pos).max(0.0);
            let need_rms_map =
                !g.active_has_rms_map && g.rms_recorder.as_ref().is_some_and(|r| !r.saved);
            let want = should_run_wasapi_capture(
                g.snapshot.is_playing,
                pos,
                dur,
                remaining,
                g.transition_config.enabled,
                g.active_has_cached_acoustic,
                game_mode,
                need_rms_map,
            );
            (want, need_rms_map)
        };
        self.analyzer.set_lightweight_rms_only(lightweight);
        self.analyzer.set_playing(want);
    }

    pub fn set_prefer_audio_version(&self, enabled: bool) {
        if let Ok(mut g) = self.state.lock() {
            g.prefer_audio_version = enabled;
        }
    }

    pub fn set_dj_set_mode(self: &Arc<Self>, enabled: bool) {
        let (maybe_snap, clear_standby, req_id) = {
            let mut g = self.state.lock().unwrap();
            g.dj_set_mode = enabled;
            if !enabled {
                (None, false, 0)
            } else {
                if g.original_queue.len() < g.queue.len() {
                    g.original_queue = g.queue.clone();
                }
                let mut clear_stby = false;
                if let Some(cur_idx) = g.index
                    && g.queue.len() > cur_idx + 1
                {
                    let anchor_idx = if g.snapshot.transition_active && cur_idx + 1 < g.queue.len() {
                        cur_idx + 1
                    } else {
                        cur_idx
                    };
                    let vibe = g.dj_set_vibe.clone();
                    let mut rng = seed_entropy_u64();
                    curate_dj_set_tail(&mut g.queue, anchor_idx, &vibe, &self.cache, &mut rng);
                    if !g.snapshot.transition_active && g.cued_standby_id.is_some() {
                        g.cued_standby_id = None;
                        clear_stby = true;
                    }
                    bump_queue_version(&mut g);
                    (
                        Some(g.snapshot.clone()),
                        clear_stby,
                        self.playback_request_id.load(Ordering::SeqCst),
                    )
                } else {
                    (
                        None,
                        false,
                        self.playback_request_id.load(Ordering::SeqCst),
                    )
                }
            }
        };

        if clear_standby {
            (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
        }
        if let Some(snap) = maybe_snap {
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
            self.persist_session();
        }
        if enabled && req_id > 0 {
            self.schedule_automix_plan_async(req_id, 120);
            self.prefetch_dj_set_upcoming_features_async(req_id);
        }
    }

    pub fn set_dj_set_vibe(self: &Arc<Self>, vibe: String) {
        let clean = sanitize_dj_set_vibe(&vibe);
        let should_remix = {
            let mut g = self.state.lock().unwrap();
            g.dj_set_vibe = clean;
            g.dj_set_mode
        };
        if should_remix {
            let _ = self.remix_dj_queue();
        }
    }

    pub fn remix_dj_queue(self: &Arc<Self>) -> usize {
        let (curated_count, maybe_snap, clear_standby, req_id) = {
            let mut g = self.state.lock().unwrap();
            if g.original_queue.len() < g.queue.len() {
                g.original_queue = g.queue.clone();
            }
            let Some(cur_idx) = g.index else {
                return 0;
            };
            let anchor_idx = if g.snapshot.transition_active && cur_idx + 1 < g.queue.len() {
                cur_idx + 1
            } else {
                cur_idx
            };
            let tail_len = g.queue.len().saturating_sub(anchor_idx + 1);
            if tail_len == 0 {
                return 0;
            }
            let vibe = g.dj_set_vibe.clone();
            let mut rng = seed_entropy_u64();
            curate_dj_set_tail(&mut g.queue, anchor_idx, &vibe, &self.cache, &mut rng);
            let mut clear_stby = false;
            if !g.snapshot.transition_active && g.cued_standby_id.is_some() {
                g.cued_standby_id = None;
                clear_stby = true;
            }
            bump_queue_version(&mut g);
            (
                tail_len,
                Some(g.snapshot.clone()),
                clear_stby,
                self.playback_request_id.load(Ordering::SeqCst),
            )
        };

        if clear_standby {
            (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
        }
        if let Some(snap) = maybe_snap {
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
            self.persist_session();
        }
        if req_id > 0 {
            self.schedule_automix_plan_async(req_id, 120);
            self.prefetch_dj_set_upcoming_features_async(req_id);
        }
        curated_count
    }

    pub fn set_manual_video_lock(&self, track_id: Option<String>) {
        if let Ok(mut g) = self.state.lock() {
            g.manual_video_lock_id = track_id;
        }
    }

    /// Configures the built-in Sleep Timer (`"off"`, `"end_of_track"`, or minutes `"15"|"30"|"45"|"60"`).
    /// Countdown mode performs a smooth 5-second fade-out, pauses playback, and restores the saved
    /// volume cleanly so playback resumes at normal volume the next time you listen!
    pub fn set_sleep_timer(self: &Arc<Self>, mode: &str) -> SleepTimerStatus {
        let timer_gen = self.sleep_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let normalized = mode.trim().to_ascii_lowercase();

        let (status, clear_standby, countdown_secs) = {
            let mut g = self.state.lock().unwrap();
            if normalized.is_empty() || normalized == "off" || normalized == "0" {
                g.sleep_timer = SleepTimerState::Off;
                (sleep_timer_status_from_state(&g.sleep_timer), false, None)
            } else if normalized == "end_of_track" || normalized == "eot" {
                g.sleep_timer = SleepTimerState::EndOfTrack;
                g.cued_standby_id = None;
                (sleep_timer_status_from_state(&g.sleep_timer), true, None)
            } else if let Ok(mins) = normalized.parse::<u64>() {
                let clamped_mins = mins.clamp(1, 240);
                let secs = clamped_mins * 60;
                g.sleep_timer = SleepTimerState::Countdown {
                    deadline: Instant::now() + Duration::from_secs(secs),
                };
                (
                    sleep_timer_status_from_state(&g.sleep_timer),
                    false,
                    Some(secs),
                )
            } else {
                g.sleep_timer = SleepTimerState::Off;
                (sleep_timer_status_from_state(&g.sleep_timer), false, None)
            }
        };

        if clear_standby {
            (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
        }
        (self.on_event)(EngineEvent::SleepTimerChanged(status.clone()));

        if let Some(total_secs) = countdown_secs {
            let eng = Arc::clone(self);
            self.runtime.spawn(async move {
                let deadline = Instant::now() + Duration::from_secs(total_secs);
                let fade_secs = 5u64;
                let mut last_emitted_rem = u64::MAX;

                loop {
                    if eng.sleep_generation.load(Ordering::SeqCst) != timer_gen {
                        return;
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let rem = deadline.saturating_duration_since(now).as_secs();
                    if rem <= fade_secs {
                        break;
                    }
                    if last_emitted_rem == u64::MAX
                        || rem <= 60
                        || last_emitted_rem.saturating_sub(rem) >= 15
                    {
                        last_emitted_rem = rem;
                        (eng.on_event)(EngineEvent::SleepTimerChanged(SleepTimerStatus {
                            mode: "timed".to_string(),
                            remaining_secs: rem,
                        }));
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }

                if eng.sleep_generation.load(Ordering::SeqCst) != timer_gen {
                    return;
                }

                // Smooth 5-second fade-out before pausing!
                let (saved_vol, muted) = {
                    let g = eng.state.lock().unwrap();
                    (g.volume, g.muted)
                };
                let steps = 10u32;
                for step in 1..=steps {
                    if eng.sleep_generation.load(Ordering::SeqCst) != timer_gen {
                        (eng.on_event)(EngineEvent::DeckCommand(DeckCommand::SetVolume {
                            volume: saved_vol,
                            muted,
                        }));
                        return;
                    }
                    let frac = 1.0 - (step as f32 / steps as f32);
                    let rem = ((steps - step) as f32 * 0.5).ceil() as u64;
                    (eng.on_event)(EngineEvent::SleepTimerChanged(SleepTimerStatus {
                        mode: "timed".to_string(),
                        remaining_secs: rem,
                    }));
                    (eng.on_event)(EngineEvent::DeckCommand(DeckCommand::SetVolume {
                        volume: (saved_vol * frac).max(0.0),
                        muted,
                    }));
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }

                if eng.sleep_generation.load(Ordering::SeqCst) != timer_gen {
                    (eng.on_event)(EngineEvent::DeckCommand(DeckCommand::SetVolume {
                        volume: saved_vol,
                        muted,
                    }));
                    return;
                }

                {
                    let mut g = eng.state.lock().unwrap();
                    g.sleep_timer = SleepTimerState::Off;
                }
                eng.set_playing(false);
                (eng.on_event)(EngineEvent::SleepTimerChanged(SleepTimerStatus {
                    mode: "off".to_string(),
                    remaining_secs: 0,
                }));
                tokio::time::sleep(Duration::from_millis(250)).await;
                let (cur_vol, cur_muted) = {
                    let g = eng.state.lock().unwrap();
                    (g.volume, g.muted)
                };
                (eng.on_event)(EngineEvent::DeckCommand(DeckCommand::SetVolume {
                    volume: cur_vol,
                    muted: cur_muted,
                }));
            });
        }

        status
    }

    /// Replaces the queue and starts playing `tracks[start_index]` immediately on active Deck A
    /// (Tick-0 parallel startup), aborting any active crossfade and incrementing `playback_request_id`.
    /// When Shuffle is already ON, locks `tracks[start_index]` at index 0 and generates a
    /// deterministic shuffled playback order for the remaining tracks!
    /// Fast pre-start Official Studio Audio resolver for manual clicks / track launches:
    /// 1. Checks SQLite `alt_ver` cache instantaneously (`< 1 ms`).
    /// 2. If uncached, races `find_canonical_studio_audio` with a crisp `550 ms` timeout BEFORE
    ///    sending `LoadTrack` to the deck so playback launches directly into Studio Audio with
    ///    ZERO audible mid-song pause!
    pub async fn resolve_prestart_studio_audio(&self, track: Track) -> Track {
        let (prefer_audio, manual_lock) = {
            let g = self.state.lock().unwrap();
            (g.prefer_audio_version, g.manual_video_lock_id.clone())
        };
        if !should_auto_upgrade_video_to_audio(&track, prefer_audio, manual_lock.as_deref()) {
            return track;
        }
        if let Some(cached) = self.cache.load_cached_alt_version(&track.id) {
            return match cached {
                Some(alt)
                    if !track_looks_like_video(&alt)
                        && tracks_are_canonical_duplicates(&track, &alt) =>
                {
                    alt
                }
                _ => track,
            };
        }
        match tokio::time::timeout(
            Duration::from_millis(550),
            self.ytm.find_canonical_studio_audio(&track),
        )
        .await
        {
            Ok(Some(studio)) => studio,
            _ => track,
        }
    }

    pub async fn play_queue_preupgraded(
        self: &Arc<Self>,
        mut tracks: Vec<Track>,
        start_index: usize,
    ) {
        if tracks.is_empty() {
            return;
        }
        let idx = start_index.min(tracks.len() - 1);
        let resolved = self.resolve_prestart_studio_audio(tracks[idx].clone()).await;
        tracks[idx] = resolved;
        self.play_queue(tracks, idx);
    }

    pub async fn play_queue_shuffled_preupgraded(self: &Arc<Self>, mut tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        let start_idx = random_usize(tracks.len());
        let resolved = self
            .resolve_prestart_studio_audio(tracks[start_idx].clone())
            .await;
        tracks[start_idx] = resolved;
        {
            let mut g = self.state.lock().unwrap();
            g.shuffle = true;
            g.snapshot.shuffle = true;
        }
        self.play_queue(tracks, start_idx);
    }

    pub async fn play_track_radio_preupgraded(self: &Arc<Self>, track: Track) {
        let resolved = self.resolve_prestart_studio_audio(track).await;
        self.play_track_radio(resolved);
    }

    pub async fn play_queue_index_preupgraded(self: &Arc<Self>, index: usize) {
        let target_opt = {
            let g = self.state.lock().unwrap();
            g.queue.get(index).cloned()
        };
        if let Some(orig) = target_opt {
            let resolved = self.resolve_prestart_studio_audio(orig.clone()).await;
            if resolved.id != orig.id {
                let mut g = self.state.lock().unwrap();
                if g.queue.get(index).is_some_and(|t| t.id == orig.id) {
                    g.queue[index] = resolved.clone();
                    if let Some(o_slot) = g.original_queue.iter_mut().find(|t| t.id == orig.id) {
                        *o_slot = resolved;
                    }
                    bump_queue_version(&mut g);
                }
            }
        }
        self.play_queue_index_internal(index, 0.0, false, true);
    }

    pub fn play_queue(self: &Arc<Self>, tracks: Vec<Track>, start_index: usize) {
        self.play_queue_at_position(tracks, start_index, 0.0, true);
    }

    pub fn play_queue_at_position(
        self: &Arc<Self>,
        tracks: Vec<Track>,
        start_index: usize,
        start_secs: f64,
        autoplay: bool,
    ) {
        if tracks.is_empty() {
            return;
        }
        let clamped_start = if start_secs.is_finite() && start_secs > 1.5 {
            start_secs
        } else {
            0.0
        };
        let orig_idx = start_index.min(tracks.len() - 1);
        let mut target = tracks[orig_idx].clone();
        if let Some(feat) = self.cache.load_cached_audio_features(&target.id) {
            if feat.bpm >= 45.0 {
                target.bpm = Some(feat.bpm);
            }
            if feat.camelot_key.is_some() {
                target.camelot_key = feat.camelot_key;
            }
            if feat.gain_db.is_some() {
                target.gain_db = feat.gain_db;
            }
        }
        let req_id = self.playback_request_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.analyzer.reset_track();

        let (snap, vol, muted, rate, loudness_norm_enabled, norm_scale, prev_queue_snap, finished_rms) = {
            let mut g = self.state.lock().unwrap();
            let finished_rms = g
                .rms_recorder
                .take()
                .and_then(RmsMapRecorder::finalize_if_eligible);
            g.active_has_rms_map = false;
            let prev_q = if !g.queue.is_empty() {
                let title = g
                    .index
                    .and_then(|i| g.queue.get(i))
                    .or_else(|| g.queue.first())
                    .map(|t| format!("{} · {} tracks", t.title, g.queue.len()))
                    .unwrap_or_else(|| format!("{} tracks", g.queue.len()));
                Some((title, g.queue.clone(), g.index.unwrap_or(0)))
            } else {
                None
            };
            let (ns, ndb) = compute_loudness_norm(g.loudness_normalization, target.gain_db);
            g.original_queue = tracks.clone();
            let smart_harmonic = g.transition_config.enabled
                && matches!(
                    g.transition_config.mode,
                    TransitionMode::Automix | TransitionMode::DropMashup
                );
            let (mut active_queue, active_idx) = if g.shuffle && tracks.len() > 1 {
                (
                    build_smart_shuffled_queue(&tracks, orig_idx, smart_harmonic, &self.cache),
                    0,
                )
            } else {
                (tracks, orig_idx)
            };
            if let Some(slot) = active_queue.get_mut(active_idx) {
                slot.bpm = target.bpm;
                slot.camelot_key = target.camelot_key.clone();
                slot.gain_db = target.gain_db;
            }
            if g.dj_set_mode && active_queue.len() > active_idx + 1 {
                let vibe = g.dj_set_vibe.clone();
                let mut rng = seed_entropy_u64();
                curate_dj_set_tail(&mut active_queue, active_idx, &vibe, &self.cache, &mut rng);
            }
            g.queue = active_queue;
            g.index = Some(active_idx);
            g.cued_standby_id = None;
            g.radio_fetched_for_id = None;
            g.radio_seed_id = None;
            g.radio_continuation = None;
            g.consecutive_embed_errors = 0;
            g.pending_track = Some(target.clone());
            g.pending_autoplay = autoplay;
            g.live_bpm_applied_req_id = 0;
            g.live_bpm_value = 0.0;
            g.live_key_applied_req_id = 0;
            g.live_key_confidence = 0.0;
            g.history_logged_req_id = 0;
            g.scrobble_submitted_req_id = 0;
            g.cloud_playback_reported_req_id = 0;
            g.cloud_watchtime_reported_req_id = 0;
            g.active_track_user_initiated = true;
            g.manual_video_lock_id = None;
            g.active_listen_accum_secs = 0.0;
            g.last_progress_pos_secs = clamped_start;
            bump_queue_version(&mut g);
            g.snapshot.queue_index = Some(active_idx);
            g.snapshot.loading_track = Some(target.clone());
            g.snapshot.is_playing = autoplay;
            g.snapshot.is_buffering = autoplay;
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.position_secs = clamped_start;
            g.snapshot.error = None;
            g.snapshot.automix_plan = None;
            g.snapshot.norm_gain_scale = ns;
            g.snapshot.norm_gain_db = ndb;
            (
                g.snapshot.clone(),
                g.volume,
                g.muted,
                g.playback_rate,
                g.loudness_normalization,
                ns,
                prev_q,
                finished_rms,
            )
        };
        if let Some((tid, bins)) = finished_rms {
            self.cache.save_rms_map(&tid, &bins);
        }
        if let Some((q_title, q_tracks, q_idx)) = prev_queue_snap {
            self.cache.push_recent_queue(q_title, q_tracks, q_idx);
        }

        // Tick-0: send LoadTrack FIRST so audio begins with zero blocking!
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::AbortTransition));
        let cached_playback_vid = self.cache.load_cached_embed_alt(&target.id);
        {
            let mut g = self.state.lock().unwrap();
            g.active_embed_orig_id = Some(target.id.clone());
            g.active_embed_playback_id = cached_playback_vid.clone();
            g.active_embed_tried_ids.clear();
            g.standby_embed_orig_id = None;
            g.standby_embed_playback_id = None;
            g.standby_embed_tried_ids.clear();
        }
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::LoadTrack {
            request_id: req_id,
            track: target.clone(),
            playback_video_id: cached_playback_vid,
            start_secs: clamped_start,
            autoplay,
            volume: vol,
            muted,
            playback_rate: rate,
            loudness_norm_enabled,
            norm_gain_scale: norm_scale,
        }));
        (self.on_event)(EngineEvent::TrackLoading(TrackLifecycleEvent {
            request_id: req_id,
            track: target.clone(),
            user_initiated: true,
        }));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));

        // Parallel non-blocking background tasks: segments, BPM/Key/gain, lyrics, radio, RGB, SQLite!
        self.maybe_auto_upgrade_video_to_audio(req_id, target.clone());
        self.pre_upgrade_upcoming_queue_async(req_id);
        self.fetch_active_segments_async(req_id, target.id.clone(), f64::from(target.duration_secs));
        self.prefetch_lyrics_and_features_async(req_id, target.clone());
        self.maybe_expand_radio_queue(&target.id);
        self.extract_and_apply_ambient_rgb(target.id.clone(), target.artwork_url.clone());
        self.persist_session();
    }

    /// Replaces the queue using an unbiased OS-entropy Fisher-Yates shuffle, turns Shuffle ON,
    /// preserves `original_queue` for later un-shuffling, and immediately plays the random first track!
    pub fn play_queue_shuffled(self: &Arc<Self>, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        let start_idx = random_usize(tracks.len());
        {
            let mut g = self.state.lock().unwrap();
            g.shuffle = true;
            g.snapshot.shuffle = true;
        }
        self.cache.update_settings(|s| s.shuffle = true);
        self.play_queue(tracks, start_idx);
    }

    /// Tick-0 song-specific Radio Mix starter (used for Quick Picks, single-track Search clicks,
    /// and the right-click "Start Radio" action):
    /// 1. Starts playing `track` IMMEDIATELY on millisecond 0!
    /// 2. In parallel queries `/youtubei/v1/next` (`RDAMVM{track.id}`) to populate `Up Next`
    ///    with deduplicated official-audio tracks tailored to this song (with continuation support).
    /// 3. In parallel fetches SponsorBlock segments, Deezer BPM/gain, synced lyrics, and ambient RGB.
    pub fn play_track_radio(self: &Arc<Self>, mut track: Track) {
        if let Some(feat) = self.cache.load_cached_audio_features(&track.id) {
            if feat.bpm >= 45.0 {
                track.bpm = Some(feat.bpm);
            }
            if feat.camelot_key.is_some() {
                track.camelot_key = feat.camelot_key;
            }
            if feat.gain_db.is_some() {
                track.gain_db = feat.gain_db;
            }
        }
        let req_id = self.playback_request_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.analyzer.reset_track();

        let (snap, vol, muted, rate, loudness_norm_enabled, norm_scale, prev_queue_snap, finished_rms) = {
            let mut g = self.state.lock().unwrap();
            let finished_rms = g
                .rms_recorder
                .take()
                .and_then(RmsMapRecorder::finalize_if_eligible);
            g.active_has_rms_map = false;
            let prev_q = if !g.queue.is_empty() {
                let title = g
                    .index
                    .and_then(|i| g.queue.get(i))
                    .or_else(|| g.queue.first())
                    .map(|t| format!("{} · {} tracks", t.title, g.queue.len()))
                    .unwrap_or_else(|| format!("{} tracks", g.queue.len()));
                Some((title, g.queue.clone(), g.index.unwrap_or(0)))
            } else {
                None
            };
            let (ns, ndb) = compute_loudness_norm(g.loudness_normalization, track.gain_db);
            g.queue = vec![track.clone()];
            g.original_queue = vec![track.clone()];
            g.index = Some(0);
            g.cued_standby_id = None;
            g.radio_fetched_for_id = Some(track.id.clone());
            g.radio_seed_id = Some(track.id.clone());
            g.radio_continuation = None;
            g.consecutive_embed_errors = 0;
            g.pending_track = Some(track.clone());
            g.pending_autoplay = true;
            g.live_bpm_applied_req_id = 0;
            g.live_bpm_value = 0.0;
            g.live_key_applied_req_id = 0;
            g.live_key_confidence = 0.0;
            g.history_logged_req_id = 0;
            g.scrobble_submitted_req_id = 0;
            g.cloud_playback_reported_req_id = 0;
            g.cloud_watchtime_reported_req_id = 0;
            g.active_track_user_initiated = true;
            g.manual_video_lock_id = None;
            g.active_listen_accum_secs = 0.0;
            g.last_progress_pos_secs = 0.0;
            bump_queue_version(&mut g);
            g.snapshot.queue_index = Some(0);
            g.snapshot.loading_track = Some(track.clone());
            g.snapshot.is_buffering = true;
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.position_secs = 0.0;
            g.snapshot.error = None;
            g.snapshot.automix_plan = None;
            g.snapshot.norm_gain_scale = ns;
            g.snapshot.norm_gain_db = ndb;
            (
                g.snapshot.clone(),
                g.volume,
                g.muted,
                g.playback_rate,
                g.loudness_normalization,
                ns,
                prev_q,
                finished_rms,
            )
        };
        if let Some((tid, bins)) = finished_rms {
            self.cache.save_rms_map(&tid, &bins);
        }
        if let Some((q_title, q_tracks, q_idx)) = prev_queue_snap {
            self.cache.push_recent_queue(q_title, q_tracks, q_idx);
        }

        // Tick-0: emit LoadTrack immediately before ANY network call!
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::AbortTransition));
        let cached_playback_vid = self.cache.load_cached_embed_alt(&track.id);
        {
            let mut g = self.state.lock().unwrap();
            g.active_embed_orig_id = Some(track.id.clone());
            g.active_embed_playback_id = cached_playback_vid.clone();
            g.active_embed_tried_ids.clear();
            g.standby_embed_orig_id = None;
            g.standby_embed_playback_id = None;
            g.standby_embed_tried_ids.clear();
        }
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::LoadTrack {
            request_id: req_id,
            track: track.clone(),
            playback_video_id: cached_playback_vid,
            start_secs: 0.0,
            autoplay: true,
            volume: vol,
            muted,
            playback_rate: rate,
            loudness_norm_enabled,
            norm_gain_scale: norm_scale,
        }));
        (self.on_event)(EngineEvent::TrackLoading(TrackLifecycleEvent {
            request_id: req_id,
            track: track.clone(),
            user_initiated: true,
        }));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));

        // Parallel background work: song-specific RDAMVM radio mix, segments, BPM/Key, lyrics, RGB!
        self.maybe_auto_upgrade_video_to_audio(req_id, track.clone());
        self.fetch_active_segments_async(req_id, track.id.clone(), f64::from(track.duration_secs));
        self.prefetch_lyrics_and_features_async(req_id, track.clone());
        self.extract_and_apply_ambient_rgb(track.id.clone(), track.artwork_url.clone());
        self.persist_session();

        let eng = Arc::clone(self);
        let seed_id = track.id.clone();
        self.runtime.spawn(async move {
            #[cfg(target_os = "android")]
            {
                tokio::time::sleep(Duration::from_millis(450)).await;
                if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                    return;
                }
            }
            let Ok(resp) = eng.ytm.fetch_song_radio(&seed_id, None).await else {
                return;
            };
            if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                return; // User switched tracks before radio arrived; discard cleanly.
            }
            let maybe_snap = {
                let mut g = eng.state.lock().unwrap();
                let incoming = if g.dj_set_mode
                    && let Some(anchor) = g.snapshot.current_track.as_ref().or(g.pending_track.as_ref())
                {
                    let vibe = g.dj_set_vibe.clone();
                    rank_dj_set_candidates(anchor, resp.tracks, &g.queue, Some(&eng.cache), &vibe)
                } else {
                    resp.tracks
                };
                let mut added = 0usize;
                for t in incoming {
                    let is_dup_queue = g.queue.iter().any(|e| tracks_are_canonical_duplicates(e, &t));
                    let is_dup_orig = g
                        .original_queue
                        .iter()
                        .any(|e| tracks_are_canonical_duplicates(e, &t));
                    let is_dup_cur = g
                        .snapshot
                        .current_track
                        .as_ref()
                        .or(g.pending_track.as_ref())
                        .is_some_and(|cur| tracks_are_canonical_duplicates(cur, &t));
                    if !is_dup_queue && !is_dup_orig && !is_dup_cur {
                        g.queue.push(t.clone());
                        g.original_queue.push(t);
                        added += 1;
                    }
                }
                g.radio_continuation = resp.next_continuation;
                if added > 0 {
                    if g.dj_set_mode
                        && let Some(cur_idx) = g.index
                    {
                        let vibe = g.dj_set_vibe.clone();
                        let mut rng = seed_entropy_u64();
                        curate_dj_set_tail(&mut g.queue, cur_idx, &vibe, &eng.cache, &mut rng);
                    } else if g.shuffle
                        && g.transition_config.enabled
                        && matches!(
                            g.transition_config.mode,
                            TransitionMode::Automix | TransitionMode::DropMashup
                        )
                        && let Some(cur_idx) = g.index
                    {
                        reorder_tail_harmonically(&mut g.queue, cur_idx, &eng.cache);
                    }
                    bump_queue_version(&mut g);
                    Some(g.snapshot.clone())
                } else {
                    None
                }
            };
            if let Some(snap) = maybe_snap {
                (eng.on_event)(EngineEvent::StateChanged(Box::new(snap)));
                eng.persist_session();
                // Compute lightweight Automix/Drop Mashup cue plan & warm next 2-3 tracks!
                eng.pre_upgrade_upcoming_queue_async(req_id);
                eng.schedule_automix_plan_async(req_id, 600);
                eng.prefetch_upcoming_queue_async(req_id);
            }
        });
    }

    pub fn play_queue_index(self: &Arc<Self>, index: usize) {
        self.play_queue_index_internal(index, 0.0, false, true);
    }

    /// Restores one of the saved previous playback queues (`0..3`) cleanly in 1 click.
    pub fn restore_recent_queue(self: &Arc<Self>, index: usize) -> Result<usize, String> {
        let saved = self.cache.load_recent_queues();
        let Some(target) = saved.into_iter().nth(index) else {
            return Err("No saved previous queue at that slot".to_string());
        };
        let count = target.tracks.len();
        if count == 0 {
            return Err("Saved queue is empty".to_string());
        }
        let start = target.queue_index.min(count - 1);
        self.play_queue(target.tracks, start);
        Ok(count)
    }

    /// Seamlessly replaces the active track slot with an alternate version (Studio Audio <-> Official Video)
    /// while preserving the exact current playback position and Up Next queue!
    pub fn replace_current_track_preserving_position(self: &Arc<Self>, mut alt_track: Track) {
        if let Some(feat) = self.cache.load_cached_audio_features(&alt_track.id) {
            if feat.bpm >= 45.0 {
                alt_track.bpm = Some(feat.bpm);
            }
            if feat.camelot_key.is_some() {
                alt_track.camelot_key = feat.camelot_key;
            }
            if feat.gain_db.is_some() {
                alt_track.gain_db = feat.gain_db;
            }
        }
        let req_id = self.playback_request_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.analyzer.reset_track();

        let (snap, resume_pos, autoplay, vol, muted, rate, loudness_norm_enabled, norm_scale, finished_rms, user_initiated) = {
            let mut g = self.state.lock().unwrap();
            let finished_rms = g
                .rms_recorder
                .take()
                .and_then(RmsMapRecorder::finalize_if_eligible);
            g.active_has_rms_map = false;
            let old_id = g.snapshot.current_track.as_ref().map(|t| t.id.clone());
            let pos = g.snapshot.position_secs.max(0.0);
            let was_playing = g.snapshot.is_playing;
            let (ns, ndb) = compute_loudness_norm(g.loudness_normalization, alt_track.gain_db);
            if let Some(cur_idx) = g.index
                && cur_idx < g.queue.len()
            {
                g.queue[cur_idx] = alt_track.clone();
            }
            if let Some(ref oid) = old_id
                && let Some(orig_slot) = g.original_queue.iter_mut().find(|t| &t.id == oid)
            {
                *orig_slot = alt_track.clone();
            }
            g.cued_standby_id = None;
            g.pending_track = Some(alt_track.clone());
            g.pending_autoplay = true;
            g.consecutive_embed_errors = 0;
            g.live_bpm_applied_req_id = 0;
            g.live_bpm_value = 0.0;
            g.live_key_applied_req_id = 0;
            g.live_key_confidence = 0.0;
            g.history_logged_req_id = req_id; // Don't double-log when toggling Audio/Video mid-song
            g.cloud_playback_reported_req_id = req_id;
            g.cloud_watchtime_reported_req_id = req_id;
            g.active_listen_accum_secs = 0.0;
            g.last_progress_pos_secs = pos;
            bump_queue_version(&mut g);
            g.snapshot.loading_track = Some(alt_track.clone());
            g.snapshot.is_buffering = true;
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.position_secs = pos;
            g.snapshot.error = None;
            g.snapshot.automix_plan = None;
            g.snapshot.norm_gain_scale = ns;
            g.snapshot.norm_gain_db = ndb;
            (
                g.snapshot.clone(),
                pos,
                was_playing,
                g.volume,
                g.muted,
                g.playback_rate,
                g.loudness_normalization,
                ns,
                finished_rms,
                g.active_track_user_initiated,
            )
        };
        if let Some((tid, bins)) = finished_rms {
            self.cache.save_rms_map(&tid, &bins);
        }

        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::AbortTransition));
        let cached_playback_vid = self.cache.load_cached_embed_alt(&alt_track.id);
        {
            let mut g = self.state.lock().unwrap();
            g.active_embed_orig_id = Some(alt_track.id.clone());
            g.active_embed_playback_id = cached_playback_vid.clone();
            g.active_embed_tried_ids.clear();
        }
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::LoadTrack {
            request_id: req_id,
            track: alt_track.clone(),
            playback_video_id: cached_playback_vid,
            start_secs: resume_pos,
            autoplay,
            volume: vol,
            muted,
            playback_rate: rate,
            loudness_norm_enabled,
            norm_gain_scale: norm_scale,
        }));
        (self.on_event)(EngineEvent::TrackLoading(TrackLifecycleEvent {
            request_id: req_id,
            track: alt_track.clone(),
            user_initiated,
        }));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        self.fetch_active_segments_async(
            req_id,
            alt_track.id.clone(),
            f64::from(alt_track.duration_secs),
        );
        self.prefetch_lyrics_and_features_async(req_id, alt_track.clone());
        self.extract_and_apply_ambient_rgb(alt_track.id.clone(), alt_track.artwork_url.clone());
        self.persist_session();
    }

    fn play_queue_index_at(self: &Arc<Self>, index: usize, start_secs: f64) {
        // Cold-start session restore is NOT a fresh user-selected play.
        self.play_queue_index_internal(index, start_secs, false, false);
    }

    fn play_queue_index_internal(
        self: &Arc<Self>,
        index: usize,
        start_secs: f64,
        keep_error: bool,
        user_initiated: bool,
    ) {
        let req_id = self.playback_request_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.analyzer.reset_track();

        let mut target_opt = {
            let g = self.state.lock().unwrap();
            g.queue.get(index).cloned()
        };
        let Some(mut target) = target_opt.take() else {
            return;
        };
        if let Some(feat) = self.cache.load_cached_audio_features(&target.id) {
            if feat.bpm >= 45.0 {
                target.bpm = Some(feat.bpm);
            }
            if feat.camelot_key.is_some() {
                target.camelot_key = feat.camelot_key;
            }
            if feat.gain_db.is_some() {
                target.gain_db = feat.gain_db;
            }
        }

        let (snap, vol, muted, rate, loudness_norm_enabled, norm_scale, finished_rms) = {
            let mut g = self.state.lock().unwrap();
            if index >= g.queue.len() {
                return;
            }
            let finished_rms = g
                .rms_recorder
                .take()
                .and_then(RmsMapRecorder::finalize_if_eligible);
            g.active_has_rms_map = false;
            let (ns, ndb) = compute_loudness_norm(g.loudness_normalization, target.gain_db);
            g.queue[index].bpm = target.bpm;
            g.queue[index].camelot_key = target.camelot_key.clone();
            g.queue[index].gain_db = target.gain_db;
            g.index = Some(index);
            g.cued_standby_id = None;
            g.pending_track = Some(target.clone());
            g.pending_autoplay = true;
            g.live_bpm_applied_req_id = 0;
            g.live_bpm_value = 0.0;
            g.live_key_applied_req_id = 0;
            g.live_key_confidence = 0.0;
            g.history_logged_req_id = 0;
            g.scrobble_submitted_req_id = 0;
            g.cloud_playback_reported_req_id = 0;
            g.cloud_watchtime_reported_req_id = 0;
            g.active_track_user_initiated = user_initiated;
            g.manual_video_lock_id = None;
            g.active_listen_accum_secs = 0.0;
            g.last_progress_pos_secs = start_secs.max(0.0);
            g.snapshot.queue_index = Some(index);
            g.snapshot.loading_track = Some(target.clone());
            g.snapshot.is_buffering = true;
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.position_secs = start_secs;
            if !keep_error {
                g.snapshot.error = None;
            }
            g.snapshot.automix_plan = None;
            g.snapshot.norm_gain_scale = ns;
            g.snapshot.norm_gain_db = ndb;
            (
                g.snapshot.clone(),
                g.volume,
                g.muted,
                g.playback_rate,
                g.loudness_normalization,
                ns,
                finished_rms,
            )
        };
        if let Some((tid, bins)) = finished_rms {
            self.cache.save_rms_map(&tid, &bins);
        }

        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::AbortTransition));
        let cached_playback_vid = self.cache.load_cached_embed_alt(&target.id);
        {
            let mut g = self.state.lock().unwrap();
            g.active_embed_orig_id = Some(target.id.clone());
            g.active_embed_playback_id = cached_playback_vid.clone();
            g.active_embed_tried_ids.clear();
            g.standby_embed_orig_id = None;
            g.standby_embed_playback_id = None;
            g.standby_embed_tried_ids.clear();
        }
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::LoadTrack {
            request_id: req_id,
            track: target.clone(),
            playback_video_id: cached_playback_vid,
            start_secs,
            autoplay: true,
            volume: vol,
            muted,
            playback_rate: rate,
            loudness_norm_enabled,
            norm_gain_scale: norm_scale,
        }));
        (self.on_event)(EngineEvent::TrackLoading(TrackLifecycleEvent {
            request_id: req_id,
            track: target.clone(),
            user_initiated,
        }));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));

        self.maybe_auto_upgrade_video_to_audio(req_id, target.clone());
        self.pre_upgrade_upcoming_queue_async(req_id);
        self.fetch_active_segments_async(req_id, target.id.clone(), f64::from(target.duration_secs));
        self.prefetch_lyrics_and_features_async(req_id, target.clone());
        self.maybe_expand_radio_queue(&target.id);
        self.extract_and_apply_ambient_rgb(target.id.clone(), target.artwork_url.clone());
        self.persist_session();
    }

    /// Inserts `track` immediately after the currently playing track ("Play Next").
    pub fn play_next(self: &Arc<Self>, track: Track) {
        let snap = {
            let mut g = self.state.lock().unwrap();
            let insert_at = g.index.map(|i| (i + 1).min(g.queue.len())).unwrap_or(0);
            g.queue.insert(insert_at, track.clone());
            g.original_queue.push(track);
            g.cued_standby_id = None;
            bump_queue_version(&mut g);
            g.snapshot.automix_plan = None;
            g.snapshot.clone()
        };
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        self.persist_session();
        let req_id = self.playback_request_id.load(Ordering::SeqCst);
        if req_id > 0 {
            self.pre_upgrade_upcoming_queue_async(req_id);
            self.schedule_automix_plan_async(req_id, 350);
        }
    }

    pub fn append_to_queue(&self, track: Track) {
        let snap = {
            let mut g = self.state.lock().unwrap();
            g.queue.push(track.clone());
            g.original_queue.push(track);
            bump_queue_version(&mut g);
            g.snapshot.clone()
        };
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        self.persist_session();
    }

    /// Moves a queued track from `from_index` to `to_index` without interrupting playback.
    /// Keeps `queue_index` anchored to the active song and re-plans Automix / Drop Mashup
    /// whenever the immediate next track changes!
    pub fn reorder_queue(self: &Arc<Self>, from_index: usize, to_index: usize) {
        let (snap_opt, next_changed) = {
            let mut g = self.state.lock().unwrap();
            if from_index >= g.queue.len()
                || to_index >= g.queue.len()
                || from_index == to_index
            {
                (None, false)
            } else {
                let prev_next_id = compute_next_index(&g)
                    .and_then(|i| g.queue.get(i))
                    .map(|t| t.id.clone());

                let item = g.queue.remove(from_index);
                g.queue.insert(to_index, item);

                if let Some(cur) = g.index {
                    let next_cur = if cur == from_index {
                        to_index
                    } else if from_index < cur && to_index >= cur {
                        cur - 1
                    } else if from_index > cur && to_index <= cur {
                        cur + 1
                    } else {
                        cur
                    };
                    g.index = Some(next_cur);
                    g.snapshot.queue_index = Some(next_cur);
                }

                if !g.shuffle && g.original_queue.len() == g.queue.len() {
                    let orig_item = g.original_queue.remove(from_index);
                    g.original_queue.insert(to_index, orig_item);
                }

                let new_next_id = compute_next_index(&g)
                    .and_then(|i| g.queue.get(i))
                    .map(|t| t.id.clone());
                let changed = prev_next_id != new_next_id;
                if changed {
                    g.cued_standby_id = None;
                    g.snapshot.automix_plan = None;
                }
                bump_queue_version(&mut g);
                (Some(g.snapshot.clone()), changed)
            }
        };

        if let Some(snap) = snap_opt {
            if next_changed {
                (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
            }
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
            self.persist_session();
            let req_id = self.playback_request_id.load(Ordering::SeqCst);
            if next_changed && req_id > 0 {
                self.schedule_automix_plan_async(req_id, 250);
            }
        }
    }

    /// Removes a queued track at `index` without interrupting the currently playing track.
    pub fn remove_from_queue(self: &Arc<Self>, index: usize) {
        let (snap_opt, invalidated_next) = {
            let mut g = self.state.lock().unwrap();
            if index >= g.queue.len() || g.index == Some(index) {
                (None, false)
            } else {
                let removed = g.queue.remove(index);
                if let Some(pos) = g.original_queue.iter().position(|t| t.id == removed.id) {
                    g.original_queue.remove(pos);
                }
                let mut inv_next = false;
                if let Some(cur) = g.index {
                    if index < cur {
                        g.index = Some(cur - 1);
                        g.snapshot.queue_index = g.index;
                    } else if index == cur + 1 {
                        inv_next = true;
                        g.cued_standby_id = None;
                        g.snapshot.automix_plan = None;
                    }
                }
                bump_queue_version(&mut g);
                (Some(g.snapshot.clone()), inv_next)
            }
        };
        if let Some(snap) = snap_opt {
            if invalidated_next {
                (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
            }
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
            self.persist_session();
            let req_id = self.playback_request_id.load(Ordering::SeqCst);
            if invalidated_next && req_id > 0 {
                self.schedule_automix_plan_async(req_id, 250);
            }
        }
    }

    /// Clears all upcoming (and past) tracks from Up Next while keeping the active track playing.
    pub fn clear_queue(&self) {
        let snap = {
            let mut g = self.state.lock().unwrap();
            if let Some(cur_idx) = g.index
                && let Some(cur_track) = g.queue.get(cur_idx).cloned()
            {
                g.queue = vec![cur_track.clone()];
                g.original_queue = vec![cur_track];
                g.index = Some(0);
                g.snapshot.queue_index = Some(0);
            } else {
                g.queue.clear();
                g.original_queue.clear();
                g.index = None;
                g.snapshot.queue_index = None;
            }
            g.cued_standby_id = None;
            g.radio_continuation = None;
            g.snapshot.automix_plan = None;
            bump_queue_version(&mut g);
            g.snapshot.clone()
        };
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        self.persist_session();
    }

    pub fn toggle_play_pause(self: &Arc<Self>) {
        // Cold-start restored session: load restored track on first Play press.
        let (has_loaded_deck, restored_idx, restored_pos) = {
            let g = self.state.lock().unwrap();
            (
                self.playback_request_id.load(Ordering::SeqCst) > 0,
                g.index,
                g.snapshot.position_secs,
            )
        };
        if !has_loaded_deck
            && let Some(idx) = restored_idx
        {
            self.play_queue_index_at(idx, restored_pos);
            return;
        }

        let target = {
            let mut g = self.state.lock().unwrap();
            if g.snapshot.current_track.is_none() && g.pending_track.is_none() {
                return;
            }
            let next = !g.snapshot.is_playing;
            g.pending_autoplay = next;
            g.snapshot.is_playing = next;
            if !next {
                g.snapshot.is_buffering = false;
            }
            let snap = g.snapshot.clone();
            drop(g);
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
            next
        };
        self.sync_wasapi_capture_state();
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetPlaying {
            playing: target,
        }));
    }

    pub fn set_playing(self: &Arc<Self>, playing: bool) {
        if playing {
            let (has_loaded_deck, restored_idx, restored_pos) = {
                let g = self.state.lock().unwrap();
                (
                    self.playback_request_id.load(Ordering::SeqCst) > 0,
                    g.index,
                    g.snapshot.position_secs,
                )
            };
            if !has_loaded_deck
                && let Some(idx) = restored_idx
            {
                self.play_queue_index_at(idx, restored_pos);
                return;
            }
        }
        {
            let mut g = self.state.lock().unwrap();
            if g.snapshot.current_track.is_none()
                && g.pending_track.is_none()
                && g.snapshot.loading_track.is_none()
            {
                return;
            }
            g.pending_autoplay = playing;
            g.snapshot.is_playing = playing;
            if !playing {
                g.snapshot.is_buffering = false;
            }
            let snap = g.snapshot.clone();
            drop(g);
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        }
        self.sync_wasapi_capture_state();
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetPlaying { playing }));
    }

    /// Unconditionally pauses local playback AND cancels any in-flight track load autoplay so a
    /// Connect handoff or remote pause NEVER leaks audio when a buffering track finishes opening!
    pub fn force_pause(self: &Arc<Self>) {
        let snap = {
            let mut g = self.state.lock().unwrap();
            g.pending_autoplay = false;
            g.snapshot.is_playing = false;
            g.snapshot.is_buffering = false;
            g.snapshot.clone()
        };
        self.sync_wasapi_capture_state();
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetPlaying {
            playing: false,
        }));
    }

    pub fn next_track(self: &Arc<Self>) {
        {
            let mut g = self.state.lock().unwrap();
            g.consecutive_embed_errors = 0;
        }
        let next_idx = {
            let g = self.state.lock().unwrap();
            compute_next_index(&g)
        };
        if let Some(idx) = next_idx {
            self.play_queue_index(idx);
        } else {
            self.set_playing(false);
        }
    }

    pub fn previous_track(self: &Arc<Self>) {
        let (pos, cur_idx, len, repeat) = {
            let mut g = self.state.lock().unwrap();
            g.consecutive_embed_errors = 0;
            (g.snapshot.position_secs, g.index, g.queue.len(), g.repeat)
        };
        if pos > 3.0 {
            self.seek(0.0);
            return;
        }
        if let Some(idx) = cur_idx {
            if idx > 0 {
                self.play_queue_index(idx - 1);
            } else if repeat == RepeatMode::All && len > 0 {
                self.play_queue_index(len - 1);
            } else {
                self.seek(0.0);
            }
        }
    }

    pub fn seek(&self, position_secs: f64) {
        let clamped = position_secs.max(0.0);
        self.analyzer.reset_track();
        let snap = {
            let mut g = self.state.lock().unwrap();
            let dur = g.snapshot.duration_secs.max(clamped);
            g.snapshot.position_secs = clamped.min(dur);
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.clone()
        };
        self.sync_wasapi_capture_state();
        (self.on_event)(EngineEvent::Seeked(Box::new(snap)));
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::Seek {
            position_secs: clamped,
        }));
    }

    /// Pre-cues the next queued track on standby Deck B (fetching live YTM radio if needed)
    /// and seeks active Deck A to 12 seconds before end so the user can live-test smooth blending!
    pub async fn test_transition(self: &Arc<Self>) -> anyhow::Result<String> {
        let (cur_track, dur_secs, next_track_opt) = {
            let g = self.state.lock().unwrap();
            let next_t = compute_next_index(&g).and_then(|i| g.queue.get(i).cloned());
            (g.snapshot.current_track.clone(), g.snapshot.duration_secs, next_t)
        };

        let Some(track) = cur_track else {
            return Err(anyhow::anyhow!(
                "Start playing a track first to test transitions"
            ));
        };
        if dur_secs < 30.0 {
            return Err(anyhow::anyhow!(
                "Current track is shorter than 30s (crossfade auto-skips short tracks)"
            ));
        }

        let next_track = match next_track_opt {
            Some(t) => t,
            None => {
                let radio = self.ytm.fetch_radio_queue(&track.id).await;
                if radio.is_empty() {
                    return Err(anyhow::anyhow!("No next track in queue to blend into"));
                }
                let mut g = self.state.lock().unwrap();
                for t in radio {
                    if !g.queue.iter().any(|e| tracks_are_canonical_duplicates(e, &t)) {
                        g.queue.push(t.clone());
                        g.original_queue.push(t);
                    }
                }
                bump_queue_version(&mut g);
                let next_t = compute_next_index(&g)
                    .and_then(|i| g.queue.get(i).cloned())
                    .ok_or_else(|| anyhow::anyhow!("No next track in queue"))?;
                let snap = g.snapshot.clone();
                drop(g);
                (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
                next_t
            }
        };

        let req_id = self.playback_request_id.load(Ordering::SeqCst);
        let cfg = self.transition_config();
        let loudness_norm = self.state.lock().unwrap().loudness_normalization;
        let same_album_gapless =
            cfg.preserve_album_gapless && tracks_share_album(&track, &next_track);

        // Fetch SponsorBlock segments, synced lyrics, and BPM/Camelot/ReplayGain for BOTH tracks in parallel!
        let (cur_seg, next_seg, cur_lyrics, next_lyrics, mut cur_feat, next_feat) = tokio::join!(
            Box::pin(self.ytm.fetch_track_segments(&track.id, dur_secs)),
            Box::pin(
                self.ytm
                    .fetch_track_segments(&next_track.id, f64::from(next_track.duration_secs))
            ),
            Box::pin(self.ytm.fetch_lyrics(&track)),
            Box::pin(self.ytm.fetch_lyrics(&next_track)),
            Box::pin(self.ytm.fetch_track_audio_features(&track)),
            Box::pin(self.ytm.fetch_track_audio_features(&next_track)),
        );
        self.apply_live_bpm_override(&track, &mut cur_feat);
        let cur_rms_map = self.cache.load_rms_map(&track.id);
        let next_rms_map = self.cache.load_rms_map(&next_track.id);

        let plan = compute_automix_cue_plan(
            &track,
            dur_secs,
            &cur_seg,
            Some(&cur_lyrics),
            &cur_feat,
            &next_track,
            &next_seg,
            Some(&next_lyrics),
            &next_feat,
            &cfg,
            same_album_gapless,
            loudness_norm,
            cur_rms_map.as_deref(),
            next_rms_map.as_deref(),
        );
        // Leave >= overlap_secs + 5.0s runway so Deck B finishes pre-warming cleanly BEFORE blend entry!
        let jump_lead = (plan.overlap_secs + 5.5).clamp(14.0, 26.0);
        let target_pos = (plan.out_point_secs - jump_lead).max(0.0);
        self.analyzer.reset_track();
        self.analyzer.set_playing(true);

        let snap = {
            let mut g = self.state.lock().unwrap();
            g.cued_standby_id = Some(next_track.id.clone());
            g.snapshot.is_playing = true;
            g.snapshot.position_secs = target_pos;
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.automix_plan = Some(plan.clone());
            g.snapshot.clone()
        };

        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::TestTransition {
            for_request_id: req_id,
            seek_to_secs: target_pos,
            next_track,
            same_album_gapless,
            intro_end_secs: plan.in_point_secs,
            outro_start_secs: Some(plan.out_point_secs),
            automix_plan: Some(Box::new(plan.clone())),
        }));

        let key_note = match (&plan.out_camelot_key, &plan.in_camelot_key) {
            (Some(a), Some(b)) => format!(" · {a}->{b}"),
            _ => String::new(),
        };
        let bpm_note = if plan.out_bpm > 0.0 && plan.in_bpm > 0.0 && plan.bars > 0 {
            format!(
                " ({:.0}->{:.0} BPM{key_note}, {} bars)",
                plan.out_bpm, plan.in_bpm, plan.bars
            )
        } else if !key_note.is_empty() {
            format!(" ({})", key_note.trim_start_matches(" · "))
        } else {
            String::new()
        };
        Ok(format!(
            "Jumped to -{:.0}s — {}{} pre-warming Deck B",
            jump_lead.round(),
            match cfg.mode {
                TransitionMode::DropMashup => "Drop Mashup",
                TransitionMode::Automix => "Smart Automix",
                TransitionMode::Crossfade => "Classic Crossfade",
            },
            bpm_note
        ))
    }

    pub fn set_scrubbing(&self, scrubbing: bool) {
        self.state.lock().unwrap().scrubbing = scrubbing;
    }

    pub fn set_volume(&self, volume: f32) {
        let v = volume.clamp(0.0, 1.0);
        let (snap, muted) = {
            let mut g = self.state.lock().unwrap();
            g.volume = v;
            if v > 0.001 {
                g.muted = false;
                g.snapshot.muted = false;
            }
            g.snapshot.volume = v;
            (g.snapshot.clone(), g.muted)
        };
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetVolume {
            volume: v,
            muted,
        }));
    }

    pub fn toggle_mute(&self) {
        let (snap, vol, muted) = {
            let mut g = self.state.lock().unwrap();
            g.muted = !g.muted;
            g.snapshot.muted = g.muted;
            (g.snapshot.clone(), g.volume, g.muted)
        };
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetVolume {
            volume: vol,
            muted,
        }));
    }

    pub fn set_playback_rate(&self, rate: f32) -> f32 {
        let clean = sanitize_playback_rate(rate);
        let snap = {
            let mut g = self.state.lock().unwrap();
            g.playback_rate = clean;
            g.snapshot.playback_rate = clean;
            g.snapshot.clone()
        };
        self.cache.update_settings(|s| s.playback_rate = clean);
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetPlaybackRate {
            rate: clean,
        }));
        clean
    }

    pub fn set_loudness_normalization(&self, enabled: bool) -> bool {
        let (snap, norm_scale) = {
            let mut g = self.state.lock().unwrap();
            g.loudness_normalization = enabled;
            let cur_gain_db = g
                .snapshot
                .current_track
                .as_ref()
                .and_then(|t| t.gain_db)
                .or_else(|| g.pending_track.as_ref().and_then(|t| t.gain_db));
            let (ns, ndb) = compute_loudness_norm(enabled, cur_gain_db);
            g.snapshot.loudness_normalization = enabled;
            g.snapshot.norm_gain_scale = ns;
            g.snapshot.norm_gain_db = ndb;
            (g.snapshot.clone(), ns)
        };
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetLoudnessNorm {
            enabled,
            active_gain_scale: norm_scale,
        }));
        enabled
    }

    pub fn set_data_saver_and_quality(
        &self,
        data_saver: bool,
        quality_preset: String,
        codec_pref: String,
    ) {
        {
            let mut g = self.state.lock().unwrap();
            g.data_saver = data_saver;
        }
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetDataSaver {
            enabled: data_saver,
            quality_preset,
            codec_pref,
        }));
    }

    /// Toggles deterministic Shuffle ON/OFF mid-song without interrupting Deck A:
    /// - Turning ON: locks currently playing track at index 0, deterministically shuffles remaining
    ///   tracks into `queue[1..]` (preserving `original_queue`), and immediately re-warms Deck B!
    /// - Turning OFF: restores `original_queue` cleanly with the currently playing track preserved,
    ///   and immediately re-warms Deck B with the linear next track!
    pub fn toggle_shuffle(self: &Arc<Self>) -> bool {
        let (shuffle, snap) = {
            let mut g = self.state.lock().unwrap();
            g.shuffle = !g.shuffle;
            g.snapshot.shuffle = g.shuffle;

            if !g.queue.is_empty() {
                let cur_id = g
                    .index
                    .and_then(|i| g.queue.get(i))
                    .map(|t| t.id.clone());

                if g.shuffle {
                    if g.original_queue.len() < g.queue.len() {
                        g.original_queue = g.queue.clone();
                    }
                    let cur_idx = g.index.unwrap_or(0).min(g.queue.len() - 1);
                    let smart_harmonic = g.transition_config.enabled
                        && matches!(
                            g.transition_config.mode,
                            TransitionMode::Automix | TransitionMode::DropMashup
                        );
                    g.queue = build_smart_shuffled_queue(
                        &g.queue,
                        cur_idx,
                        smart_harmonic,
                        &self.cache,
                    );
                    g.index = Some(0);
                } else if !g.original_queue.is_empty() {
                    g.queue = g.original_queue.clone();
                    g.index = cur_id
                        .as_deref()
                        .and_then(|id| g.queue.iter().position(|t| t.id == id))
                        .or(Some(0));
                }
                bump_queue_version(&mut g);
                g.snapshot.queue_index = g.index;
            }

            g.cued_standby_id = None;
            g.snapshot.automix_plan = None;
            (g.shuffle, g.snapshot.clone())
        };
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));

        self.cache.update_settings(|s| s.shuffle = shuffle);
        self.persist_session();

        // Compute lightweight Automix cue plan for the exact new next shuffled/linear track!
        let req_id = self.playback_request_id.load(Ordering::SeqCst);
        if req_id > 0 {
            self.schedule_automix_plan_async(req_id, 250);
        }
        shuffle
    }

    pub fn cycle_repeat(self: &Arc<Self>) -> RepeatMode {
        let (repeat, snap) = {
            let mut g = self.state.lock().unwrap();
            g.repeat = match g.repeat {
                RepeatMode::Off => RepeatMode::All,
                RepeatMode::All => RepeatMode::One,
                RepeatMode::One => RepeatMode::Off,
            };
            g.snapshot.repeat = g.repeat;
            g.cued_standby_id = None;
            g.snapshot.automix_plan = None;
            (g.repeat, g.snapshot.clone())
        };
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetRepeatOne {
            repeat_one: repeat == RepeatMode::One,
        }));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));

        self.cache.update_settings(|s| s.repeat = repeat);

        let req_id = self.playback_request_id.load(Ordering::SeqCst);
        if req_id > 0 && repeat != RepeatMode::One {
            self.schedule_automix_plan_async(req_id, 300);
        }
        repeat
    }

    pub fn set_transition_config(self: &Arc<Self>, config: TransitionConfig) {
        let cfg = config.sanitized();
        let enabled = cfg.enabled;
        {
            let mut g = self.state.lock().unwrap();
            g.transition_config = cfg.clone();
            if !enabled {
                g.cued_standby_id = None;
            }
        }
        if !enabled {
            (self.on_event)(EngineEvent::DeckCommand(DeckCommand::ClearStandby));
        }
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetTransitionConfig {
            config: cfg,
        }));
        let req_id = self.playback_request_id.load(Ordering::SeqCst);
        if req_id > 0 && enabled {
            self.schedule_automix_plan_async(req_id, 80);
        }
        self.sync_wasapi_capture_state();
    }

    pub fn update_track_liked_flag(&self, track_id: &str, liked: bool) {
        let snap = {
            let mut g = self.state.lock().unwrap();
            if let Some(cur) = &mut g.snapshot.current_track
                && cur.id == track_id
            {
                cur.is_liked = liked;
            }
            for t in &mut g.queue {
                if t.id == track_id {
                    t.is_liked = liked;
                }
            }
            bump_queue_version(&mut g);
            g.snapshot.clone()
        };
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
    }

    // ── Deterministic State Reports From Dual-Deck YouTube IFrame Player ────────────────

    /// Called when the active YouTube IFrame deck actually begins playing `request_id`.
    pub fn on_deck_active(self: &Arc<Self>, request_id: u64, duration_secs: f64, active_deck: String) {
        if self.playback_request_id.load(Ordering::SeqCst) != request_id {
            return; // Stale request ignored cleanly!
        }
        self.analyzer.reset_track();

        let (committed, snap, save_alt, user_initiated, should_play) = {
            let mut g = self.state.lock().unwrap();
            let track = g
                .pending_track
                .take()
                .or_else(|| g.snapshot.loading_track.clone())
                .or_else(|| g.snapshot.current_track.clone());
            let Some(mut t) = track else {
                return;
            };
            let should_play = g.pending_autoplay;
            if duration_secs > 1.0 {
                t.duration_secs = duration_secs.round() as u32;
            }
            let effective_dur = if duration_secs > 1.0 {
                duration_secs
            } else {
                f64::from(t.duration_secs)
            };
            let has_rms_map = self.cache.has_rms_map(&t.id);
            g.active_has_cached_acoustic = self.track_has_cached_acoustic(&t.id);
            g.active_has_rms_map = has_rms_map;
            g.rms_recorder = (!has_rms_map).then(|| RmsMapRecorder::new(t.id.clone(), effective_dur));
            g.consecutive_embed_errors = 0;
            g.snapshot.request_id = request_id;
            g.snapshot.current_track = Some(t.clone());
            g.snapshot.loading_track = None;
            g.snapshot.is_buffering = false;
            g.snapshot.is_playing = should_play;
            g.snapshot.duration_secs = if duration_secs > 1.0 {
                duration_secs
            } else {
                f64::from(t.duration_secs)
            };
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.active_deck = active_deck;
            g.snapshot.ambient_rgb = t.ambient_rgb;
            g.snapshot.ambient_palette = t.ambient_palette;
            g.snapshot.error = None;
            let save_alt = match (&g.active_embed_orig_id, &g.active_embed_playback_id) {
                (Some(orig), Some(alt)) if orig == &t.id && alt != orig => {
                    Some((orig.clone(), alt.clone()))
                }
                _ => None,
            };
            (t, g.snapshot.clone(), save_alt, g.active_track_user_initiated, should_play)
        };

        self.sync_wasapi_capture_state();
        if let Some((orig_id, alt_vid)) = save_alt {
            self.cache.save_embed_alt(&orig_id, &alt_vid);
            info!(orig_id, alt_vid, "Saved verified embeddable alternate video_id in SQLite");
        }

        if !should_play {
            // Track finished loading after `force_pause()` / `set_playing(false)` -> immediately silence deck!
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
            (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetPlaying {
                playing: false,
            }));
            return;
        }

        (self.on_event)(EngineEvent::TrackActive(TrackLifecycleEvent {
            request_id,
            track: committed,
            user_initiated,
        }));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        self.persist_session();

        // Compute lightweight JSON Automix/Drop Mashup cue plan + lookahead + next 2-3 track pre-buffering!
        // Heavy Deck B IFrame mounting is deferred until within the active cue lead window!
        self.schedule_automix_plan_async(request_id, 1200);
        self.prefetch_upcoming_queue_async(request_id);
        if self.state.lock().unwrap().dj_set_mode {
            self.prefetch_dj_set_upcoming_features_async(request_id);
        }
    }

    /// Periodic live playback telemetry from the active YouTube IFrame deck (4 Hz while playing,
    /// 0 Hz when paused). Emits ONLY a lightweight ~120-byte `EngineEvent::Progress` payload
    /// instead of serializing the entire queue on every tick, and lazily mounts Deck B ONLY when
    /// within `<= 22s` of `out_point_secs` with Smooth Transitions enabled!
    #[allow(clippy::too_many_arguments)]
    pub fn on_deck_progress(
        self: &Arc<Self>,
        request_id: u64,
        position_secs: f64,
        duration_secs: f64,
        is_playing: bool,
        is_buffering: bool,
        transition_active: bool,
        transition_progress: f32,
        active_deck: String,
    ) {
        if self.playback_request_id.load(Ordering::SeqCst) != request_id {
            return; // Ignore stale deck reports!
        }

        enum LazyCueAction {
            None,
            EmitReadyPlan {
                track: Box<Track>,
                same_album: bool,
                plan: Box<AutomixCuePlan>,
            },
            ComputeAndCue {
                track: Box<Track>,
                same_album: bool,
            },
        }

        let mut cloud_report_to_spawn: Option<(String, f64, f64, bool)> = None;

        let (
            progress,
            playing_changed_snap,
            cue_action,
            refresh_plan_for_live_features,
            features_to_persist,
            rms_map_to_persist,
            history_to_record,
            scrobble_to_emit,
            eot_wake_req,
        ) = {
            let mut g = self.state.lock().unwrap();
            let prev_playing = g.snapshot.is_playing;
            let has_pending = g.pending_track.is_some();
            g.snapshot.request_id = request_id;
            if !g.scrubbing {
                g.snapshot.position_secs = position_secs.max(0.0);
            }
            if duration_secs > 1.0 && !has_pending {
                g.snapshot.duration_secs = duration_secs;
            }
            g.snapshot.is_playing = is_playing;
            g.snapshot.is_buffering = is_buffering || has_pending;
            g.snapshot.transition_active = transition_active;
            g.snapshot.transition_progress = if transition_active {
                transition_progress.clamp(0.0, 1.0)
            } else {
                0.0
            };
            g.snapshot.active_deck = active_deck;

            // Track genuine listening time and record play_history once >= 20s (or >= 50% of <40s track),
            // and trigger standard Last.fm / ListenBrainz scrobble at >= min(240s, 50% duration) for >=30s tracks.
            let mut history_to_record: Option<(Track, u32)> = None;
            let mut scrobble_to_emit: Option<Track> = None;
            if is_playing && !is_buffering && !g.scrubbing {
                let delta = position_secs - g.last_progress_pos_secs;
                if delta > 0.0 && delta <= 2.5 {
                    g.active_listen_accum_secs += delta;
                }
                g.last_progress_pos_secs = position_secs;
                let eff_dur = g.snapshot.duration_secs;
                // Strict Manual-Play Rule: ONLY explicitly user-selected tracks may be recorded
                // into YouTube Music Cloud watch-history or local SQLite play_history.
                if g.active_track_user_initiated {
                    if g.cloud_playback_reported_req_id != request_id
                        && g.active_listen_accum_secs >= 8.0
                        && let Some(cur_id) = g.snapshot.current_track.as_ref().map(|c| c.id.clone())
                    {
                        g.cloud_playback_reported_req_id = request_id;
                        cloud_report_to_spawn = Some((
                            cur_id,
                            eff_dur,
                            position_secs.max(g.active_listen_accum_secs),
                            false,
                        ));
                    } else if g.cloud_playback_reported_req_id == request_id
                        && g.cloud_watchtime_reported_req_id != request_id
                    {
                        let wt_threshold = if eff_dur > 1.0 {
                            (eff_dur * 0.5).clamp(16.0, 30.0)
                        } else {
                            30.0
                        };
                        if g.active_listen_accum_secs >= wt_threshold
                            && let Some(cur_id) =
                                g.snapshot.current_track.as_ref().map(|c| c.id.clone())
                        {
                            g.cloud_watchtime_reported_req_id = request_id;
                            cloud_report_to_spawn = Some((
                                cur_id,
                                eff_dur,
                                position_secs.max(g.active_listen_accum_secs),
                                true,
                            ));
                        }
                    }
                    let threshold = if eff_dur > 1.0 && eff_dur < 40.0 {
                        (eff_dur * 0.5).max(8.0)
                    } else {
                        20.0
                    };
                    if g.history_logged_req_id != request_id
                        && g.active_listen_accum_secs >= threshold
                        && let Some(cur) = g.snapshot.current_track.clone()
                    {
                        g.history_logged_req_id = request_id;
                        let logged_secs = if eff_dur > 1.0 {
                            eff_dur.round() as u32
                        } else {
                            g.active_listen_accum_secs.round().max(threshold) as u32
                        };
                        history_to_record = Some((cur, logged_secs));
                    }
                }
                let scrobble_threshold = (eff_dur * 0.5).min(240.0);
                if eff_dur >= 30.0
                    && g.scrobble_submitted_req_id != request_id
                    && g.active_listen_accum_secs >= scrobble_threshold
                    && let Some(cur) = g.snapshot.current_track.clone()
                {
                    g.scrobble_submitted_req_id = request_id;
                    scrobble_to_emit = Some(cur);
                }
            } else if g.scrubbing {
                g.last_progress_pos_secs = position_secs;
            }

            let live_audio = if is_playing {
                let cue = self.analyzer.current_cue();
                cue.available.then_some(cue)
            } else {
                None
            };

            // Automatically feed confident live WASAPI `live_bpm`, Chromagram `camelot_key`,
            // and acoustic crossfade metrics (`integrated_rms_db`, `spectral_centroid_hz`,
            // `mid_band_ratio`) into active track, queue, `AutomixCuePlan`, and SQLite!
            let mut features_updated = false;
            let mut persist_vid: Option<String> = None;
            let mut persist_bpm: Option<f32> = None;
            let mut persist_key: Option<String> = None;
            let mut persist_acoustic: Option<(f32, f32, f32)> = None;

            if is_playing
                && !transition_active
                && let Some(cue) = live_audio
                && let Some((cur_id, cur_bpm, cur_speed_mod)) = g
                    .snapshot
                    .current_track
                    .as_ref()
                    .map(|c| (c.id.clone(), c.bpm.unwrap_or(0.0), is_speed_modified_title(&c.title)))
            {
                if position_secs >= 15.0 && cue.beat_confidence >= 0.60 && cue.live_bpm >= 55.0 {
                    let had_no_bpm = cur_bpm < 45.0;
                    let needs_live_bpm =
                        had_no_bpm || cur_speed_mod || g.live_bpm_applied_req_id == request_id;
                    let refined_enough = g.live_bpm_applied_req_id != request_id
                        || (cue.live_bpm - g.live_bpm_value).abs() >= 2.5;
                    if needs_live_bpm && refined_enough {
                        let rounded = cue.live_bpm.round();
                        g.live_bpm_applied_req_id = request_id;
                        g.live_bpm_value = cue.live_bpm;
                        if let Some(active_t) = &mut g.snapshot.current_track {
                            active_t.bpm = Some(rounded);
                        }
                        for q_item in &mut g.queue {
                            if q_item.id == cur_id {
                                q_item.bpm = Some(rounded);
                            }
                        }
                        if let Some(plan) = &mut g.snapshot.automix_plan
                            && plan.out_track_id == cur_id
                        {
                            plan.out_bpm = rounded;
                        }
                        if had_no_bpm && !cur_speed_mod {
                            persist_vid = Some(cur_id.clone());
                            persist_bpm = Some(rounded);
                        }
                        features_updated = true;
                    }
                }

                if cue.key_confidence >= 0.52
                    && let Some(key_str) = camelot_code_from_id(cue.camelot_key_id)
                {
                    let cur_key_missing = g
                        .snapshot
                        .current_track
                        .as_ref()
                        .and_then(|t| t.camelot_key.as_ref())
                        .is_none();
                    let can_refine_key = cur_key_missing
                        || (g.live_key_applied_req_id == request_id
                            && cue.key_confidence > g.live_key_confidence + 0.08);
                    if can_refine_key {
                        let key_owned = key_str.to_string();
                        g.live_key_applied_req_id = request_id;
                        g.live_key_confidence = cue.key_confidence;
                        if let Some(active_t) = &mut g.snapshot.current_track {
                            active_t.camelot_key = Some(key_owned.clone());
                        }
                        for q_item in &mut g.queue {
                            if q_item.id == cur_id {
                                q_item.camelot_key = Some(key_owned.clone());
                            }
                        }
                        if let Some(plan) = &mut g.snapshot.automix_plan
                            && plan.out_track_id == cur_id
                        {
                            plan.out_camelot_key = Some(key_owned.clone());
                        }
                        persist_vid = Some(cur_id.clone());
                        persist_key = Some(key_owned);
                        features_updated = true;
                    }
                }

                // Persist gated integrated loudness, spectral centroid & mid-band vocal density once per play.
                // Strictly rejects unmeasured `-60.0` or poisoned `0.0 dBFS` / `0 Hz` cues!
                if position_secs >= 8.0
                    && g.live_acoustic_persisted_req_id != request_id
                    && is_valid_live_acoustic_cue(&cue)
                {
                    g.live_acoustic_persisted_req_id = request_id;
                    if g.snapshot
                        .current_track
                        .as_ref()
                        .is_some_and(|t| t.camelot_key.is_some() && t.bpm.is_some_and(|b| b >= 45.0))
                    {
                        g.active_has_cached_acoustic = true;
                    }
                    persist_vid = Some(cur_id);
                    persist_acoustic = Some((
                        cue.integrated_rms_db,
                        cue.spectral_centroid_hz,
                        cue.mid_band_ratio,
                    ));
                }

                if features_updated {
                    bump_queue_version(&mut g);
                }
            }
            let features_to_persist =
                persist_vid.map(|vid| (vid, persist_bpm, persist_key, persist_acoustic));

            // Record compact 1-byte/0.5s Mid/Side RMS + Vocal-Center bin ONLY when playing cleanly
            // (unbuffered, unmuted, effective_gain >= 0.08, not scrubbing, not transitioning).
            let mut rms_map_to_persist: Option<(String, Vec<u8>)> = None;
            let effective_gain = g.volume * g.snapshot.norm_gain_scale;
            if is_playing
                && !is_buffering
                && !g.muted
                && !g.scrubbing
                && effective_gain >= 0.08
                && !transition_active
                && let Some(cue) = live_audio
                && let Some(cur_id) = g.snapshot.current_track.as_ref().map(|c| c.id.clone())
            {
                let vol_now = g.volume;
                let norm_now = g.snapshot.norm_gain_scale;
                let dur_now = g.snapshot.duration_secs;
                if let Some(rec) = g.rms_recorder.as_mut()
                    && rec.track_id == cur_id
                {
                    rec.ensure_duration(dur_now);
                    let packed = pack_rms_vocal_bin(
                        cue.rms_db,
                        cue.center_vocal_ratio,
                        cue.mid_band_ratio,
                        vol_now,
                        norm_now,
                    );
                    rec.record(position_secs, packed);
                    if let Some((tid, bins)) = rec.try_early_flush() {
                        rms_map_to_persist = Some((tid, bins));
                        g.active_has_rms_map = true;
                    }
                }
            }

            let progress = PlayerProgress {
                request_id,
                position_secs: g.snapshot.position_secs,
                duration_secs: g.snapshot.duration_secs,
                is_playing,
                is_buffering: g.snapshot.is_buffering,
                transition_active,
                transition_progress: g.snapshot.transition_progress,
                live_audio,
            };

            // Lazy-mount standby Deck B strictly within `<= 18s` of the transition point so only
            // ONE YouTube IFrame decoder stays allocated in RAM during ~90% of playback!
            let plan_overlap = g
                .snapshot
                .automix_plan
                .as_ref()
                .map(|p| p.overlap_secs)
                .unwrap_or_else(|| f64::from(g.transition_config.duration_secs));
            let lazy_lead_secs = if g.data_saver {
                (plan_overlap + 4.0).clamp(10.0, 15.0)
            } else {
                (plan_overlap + 8.0).clamp(12.0, 18.0)
            };
            let effective_end = g
                .snapshot
                .automix_plan
                .as_ref()
                .filter(|p| p.out_point_secs > 15.0 && p.out_point_secs <= g.snapshot.duration_secs)
                .map(|p| p.out_point_secs)
                .unwrap_or(g.snapshot.duration_secs);
            let remaining = (effective_end - position_secs).max(0.0);
            let sleep_eot = matches!(g.sleep_timer, SleepTimerState::EndOfTrack);

            let mut action = LazyCueAction::None;
            if is_playing
                && !self.game_mode.load(Ordering::Relaxed)
                && !self.ui_backgrounded.load(Ordering::Relaxed)
                && g.transition_config.enabled
                && !sleep_eot
                && g.snapshot.duration_secs >= 30.0
                && remaining <= lazy_lead_secs
                && g.repeat != RepeatMode::One
                && let Some(cur) = g.snapshot.current_track.clone()
                && let Some(next_idx) = compute_next_index(&g)
                && let Some(next_t) = g.queue.get(next_idx).cloned()
                && g.cued_standby_id.as_deref() != Some(next_t.id.as_str())
            {
                let same_album = g.transition_config.preserve_album_gapless
                    && tracks_share_album(&cur, &next_t);
                g.cued_standby_id = Some(next_t.id.clone());
                if let Some(plan) = g
                    .snapshot
                    .automix_plan
                    .as_ref()
                    .filter(|p| p.out_track_id == cur.id && p.in_track_id == next_t.id)
                    .cloned()
                {
                    action = LazyCueAction::EmitReadyPlan {
                        track: Box::new(next_t),
                        same_album,
                        plan: Box::new(plan),
                    };
                } else {
                    action = LazyCueAction::ComputeAndCue {
                        track: Box::new(next_t),
                        same_album,
                    };
                }
            }

            let mut eot_wake_req: Option<u64> = None;
            if (self.game_mode.load(Ordering::Relaxed)
                || self.ui_backgrounded.load(Ordering::Relaxed))
                && is_playing
                && !transition_active
                && g.snapshot.duration_secs >= 10.0
                && (g.snapshot.duration_secs - position_secs) <= 2.2
                && g.end_of_track_wake_req_id != request_id
            {
                g.end_of_track_wake_req_id = request_id;
                eot_wake_req = Some(request_id);
            }

            let state_snap =
                (prev_playing != is_playing || features_updated).then(|| g.snapshot.clone());
            let need_rms_map =
                !g.active_has_rms_map && g.rms_recorder.as_ref().is_some_and(|r| !r.saved);
            let want_wasapi = should_run_wasapi_capture(
                is_playing,
                position_secs,
                g.snapshot.duration_secs,
                remaining,
                g.transition_config.enabled,
                g.active_has_cached_acoustic,
                self.game_mode.load(Ordering::Relaxed),
                need_rms_map,
            );
            self.analyzer.set_lightweight_rms_only(need_rms_map);
            self.analyzer.set_playing(want_wasapi);
            (
                progress,
                state_snap,
                action,
                features_updated,
                features_to_persist,
                rms_map_to_persist,
                history_to_record,
                scrobble_to_emit,
                eot_wake_req,
            )
        };

        if let Some(wake_req) = eot_wake_req {
            (self.on_event)(EngineEvent::EndOfTrackWake(wake_req));
        }

        if let Some((tid, bins)) = rms_map_to_persist {
            self.cache.save_rms_map(&tid, &bins);
        }

        if let Some((vid, live_bpm, live_key, live_acoustic)) = features_to_persist {
            let mut feat = self
                .cache
                .load_cached_audio_features(&vid)
                .unwrap_or_default();
            if let Some(b) = live_bpm
                && feat.bpm < 45.0
            {
                feat.bpm = b;
            }
            if let Some(k) = live_key {
                feat.camelot_key = Some(k);
            }
            if let Some((rms_db, centroid_hz, mid_ratio)) = live_acoustic {
                feat.integrated_rms_db = Some(rms_db);
                if centroid_hz.is_finite() && centroid_hz > 0.0 {
                    feat.spectral_centroid_hz = Some(centroid_hz);
                }
                if mid_ratio.is_finite() {
                    feat.mid_band_ratio = Some(mid_ratio.clamp(0.0, 1.0));
                }
            }
            self.cache.save_audio_features(&vid, &feat);
        }

        if let Some((hist_track, listen_secs)) = history_to_record {
            self.cache.record_play_history(&hist_track, listen_secs);
        }
        if let Some(scrob_track) = scrobble_to_emit {
            (self.on_event)(EngineEvent::ScrobbleTrack(scrob_track));
        }

        if let Some((vid, dur_secs, watched_secs, watchtime_only)) = cloud_report_to_spawn {
            let ytm = self.ytm.clone();
            self.runtime.spawn(async move {
                ytm.report_cloud_playback(&vid, dur_secs, watched_secs, watchtime_only)
                    .await;
            });
        }

        match cue_action {
            LazyCueAction::EmitReadyPlan {
                track,
                same_album,
                plan,
            } => {
                debug!(
                    track = %track.title,
                    "Lazily mounting standby Deck B (cached cue plan)"
                );
                let in_point_secs = plan.in_point_secs;
                let stby_alt = self.cache.load_cached_embed_alt(&track.id);
                {
                    let mut g = self.state.lock().unwrap();
                    g.standby_embed_orig_id = Some(track.id.clone());
                    g.standby_embed_playback_id = stby_alt.clone();
                    g.standby_embed_tried_ids.clear();
                }
                (self.on_event)(EngineEvent::DeckCommand(DeckCommand::CueStandby {
                    for_request_id: request_id,
                    track: *track,
                    playback_video_id: stby_alt,
                    same_album_gapless: same_album,
                    intro_end_secs: in_point_secs,
                    automix_plan: Some(plan),
                }));
            }
            LazyCueAction::ComputeAndCue { track, same_album } => {
                debug!(
                    track = %track.title,
                    "Lazily mounting standby Deck B (computing cue plan)"
                );
                self.cue_standby_with_segments_async(request_id, *track, same_album);
            }
            LazyCueAction::None => {}
        }

        let ui_bg =
            self.ui_backgrounded.load(Ordering::Relaxed) || self.game_mode.load(Ordering::Relaxed);
        #[cfg(target_os = "android")]
        let emit_progress = if transition_active || playing_changed_snap.is_some() {
            if let Ok(mut last) = self.last_ui_progress_emit.lock() {
                *last = Some(Instant::now());
            }
            true
        } else if let Ok(mut last) = self.last_ui_progress_emit.lock() {
            let interval_ms = if ui_bg {
                950
            } else if self.android_fast_progress.load(Ordering::Relaxed) {
                140
            } else {
                450
            };
            let due = last
                .map(|t| t.elapsed() >= Duration::from_millis(interval_ms))
                .unwrap_or(true);
            if due {
                *last = Some(Instant::now());
            }
            due
        } else {
            true
        };
        #[cfg(not(target_os = "android"))]
        let emit_progress = if !ui_bg || transition_active || playing_changed_snap.is_some() {
            if let Ok(mut last) = self.last_ui_progress_emit.lock() {
                *last = Some(Instant::now());
            }
            true
        } else if let Ok(mut last) = self.last_ui_progress_emit.lock() {
            let due = last
                .map(|t| t.elapsed() >= Duration::from_millis(950))
                .unwrap_or(true);
            if due {
                *last = Some(Instant::now());
            }
            due
        } else {
            true
        };
        if emit_progress {
            (self.on_event)(EngineEvent::Progress(progress));
        }
        if let Some(snap) = playing_changed_snap {
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
        }
        if refresh_plan_for_live_features {
            self.schedule_automix_plan_async(request_id, 40);
        }
    }

    /// Atomically promotes standby Deck B -> active Deck A when a crossfade/automix completes.
    /// Returns the newly minted monotonic `request_id` so the promoted deck immediately locks to it
    /// with `transition_active = false` and Deck B's exact elapsed `position_secs`.
    pub fn on_deck_promoted(
        self: &Arc<Self>,
        from_request_id: u64,
        promoted_track_id: &str,
        position_secs: f64,
        duration_secs: f64,
        active_deck: String,
    ) -> Option<u64> {
        if self.playback_request_id.load(Ordering::SeqCst) != from_request_id {
            return None;
        }
        let new_req_id = self.playback_request_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.analyzer.reset_track();

        let cached_feat = self.cache.load_cached_audio_features(promoted_track_id);
        let has_cached_acoustic = cached_feat.as_ref().is_some_and(|feat| {
            effective_track_gain_db(feat).is_some()
                && feat.camelot_key.is_some()
                && feat.bpm >= 45.0
        });
        let promoted_has_rms_map = self.cache.has_rms_map(promoted_track_id);
        let (promoted_track, snap, norm_enabled, norm_scale, promoted_save_alt, finished_rms) = {
            let mut g = self.state.lock().unwrap();
            let finished_rms = g
                .rms_recorder
                .take()
                .and_then(RmsMapRecorder::finalize_if_eligible);
            g.active_has_cached_acoustic = has_cached_acoustic;
            g.active_has_rms_map = promoted_has_rms_map;
            let target_idx = compute_next_index(&g)
                .filter(|&i| g.queue.get(i).is_some_and(|t| t.id == promoted_track_id))
                .or_else(|| g.queue.iter().position(|t| t.id == promoted_track_id));

            let mut promoted = target_idx
                .and_then(|i| g.queue.get(i).cloned())
                .or_else(|| g.snapshot.current_track.clone())?;

            if let Some(ref feat) = cached_feat {
                if feat.bpm >= 45.0 {
                    promoted.bpm = Some(feat.bpm);
                }
                if feat.camelot_key.is_some() {
                    promoted.camelot_key = feat.camelot_key.clone();
                }
                if feat.gain_db.is_some() {
                    promoted.gain_db = feat.gain_db;
                }
            }

            if let Some(idx) = target_idx {
                g.index = Some(idx);
                g.snapshot.queue_index = Some(idx);
                if let Some(slot) = g.queue.get_mut(idx) {
                    slot.bpm = promoted.bpm;
                    slot.camelot_key = promoted.camelot_key.clone();
                    slot.gain_db = promoted.gain_db;
                }
            }
            if duration_secs > 1.0 {
                promoted.duration_secs = duration_secs.round() as u32;
            }
            let promoted_dur = if duration_secs > 1.0 {
                duration_secs
            } else {
                f64::from(promoted.duration_secs)
            };
            g.rms_recorder = (!promoted_has_rms_map)
                .then(|| RmsMapRecorder::new(promoted.id.clone(), promoted_dur));
            let (ns, ndb) = compute_loudness_norm(g.loudness_normalization, promoted.gain_db);
            g.cued_standby_id = None;
            g.pending_track = None;
            g.consecutive_embed_errors = 0;
            g.live_bpm_applied_req_id = 0;
            g.live_bpm_value = 0.0;
            g.live_key_applied_req_id = 0;
            g.live_key_confidence = 0.0;
            g.history_logged_req_id = 0;
            g.scrobble_submitted_req_id = 0;
            g.cloud_playback_reported_req_id = 0;
            g.cloud_watchtime_reported_req_id = 0;
            g.active_track_user_initiated = false;
            g.manual_video_lock_id = None;
            g.active_listen_accum_secs = 0.0;
            g.last_progress_pos_secs = position_secs.max(0.0);

            g.snapshot.request_id = new_req_id;
            g.snapshot.current_track = Some(promoted.clone());
            g.snapshot.loading_track = None;
            g.snapshot.is_buffering = false;
            g.snapshot.is_playing = true;
            g.snapshot.position_secs = position_secs.max(0.0);
            g.snapshot.duration_secs = if duration_secs > 1.0 {
                duration_secs
            } else {
                f64::from(promoted.duration_secs)
            };
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.active_deck = active_deck;
            g.snapshot.ambient_rgb = promoted.ambient_rgb;
            g.snapshot.ambient_palette = promoted.ambient_palette;
            g.snapshot.error = None;
            g.snapshot.automix_plan = None;
            g.snapshot.norm_gain_scale = ns;
            g.snapshot.norm_gain_db = ndb;
            let promoted_save_alt = match (&g.standby_embed_orig_id, &g.standby_embed_playback_id) {
                (Some(orig), Some(alt)) if orig == &promoted.id && alt != orig => {
                    Some((orig.clone(), alt.clone()))
                }
                _ => None,
            };
            g.active_embed_orig_id = Some(promoted.id.clone());
            g.active_embed_playback_id = promoted_save_alt.as_ref().map(|(_, a)| a.clone());
            g.active_embed_tried_ids.clear();
            g.standby_embed_orig_id = None;
            g.standby_embed_playback_id = None;
            g.standby_embed_tried_ids.clear();
            (promoted, g.snapshot.clone(), g.loudness_normalization, ns, promoted_save_alt, finished_rms)
        };

        if let Some((tid, bins)) = finished_rms {
            self.cache.save_rms_map(&tid, &bins);
        }
        if let Some((orig_id, alt_vid)) = promoted_save_alt {
            self.cache.save_embed_alt(&orig_id, &alt_vid);
        }
        self.sync_wasapi_capture_state();
        #[cfg(target_os = "linux")]
        crate::windows::trim_current_process_working_set();

        info!(
            track = %promoted_track.title,
            new_req_id,
            pos = position_secs,
            "Promoted standby Deck B -> Active (Blending cleared)"
        );

        let tid = promoted_track.id.clone();
        let art = promoted_track.artwork_url.clone();
        let dur_f = f64::from(promoted_track.duration_secs);
        let promoted_clone = promoted_track.clone();

        (self.on_event)(EngineEvent::TrackActive(TrackLifecycleEvent {
            request_id: new_req_id,
            track: promoted_track,
            user_initiated: false,
        }));
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetLoudnessNorm {
            enabled: norm_enabled,
            active_gain_scale: norm_scale,
        }));
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));

        self.maybe_auto_upgrade_video_to_audio(new_req_id, promoted_clone.clone());
        self.pre_upgrade_upcoming_queue_async(new_req_id);
        self.fetch_active_segments_async(new_req_id, tid.clone(), dur_f);
        self.prefetch_lyrics_and_features_async(new_req_id, promoted_clone);
        self.maybe_expand_radio_queue(&tid);
        self.extract_and_apply_ambient_rgb(tid, art);
        self.persist_session();
        self.schedule_automix_plan_async(new_req_id, 1200);
        self.prefetch_upcoming_queue_async(new_req_id);
        if self.state.lock().unwrap().dj_set_mode {
            self.prefetch_dj_set_upcoming_features_async(new_req_id);
        }
        Some(new_req_id)
    }

    /// Called when the active deck reaches natural track end without an active crossfade.
    pub fn on_deck_ended(self: &Arc<Self>, request_id: u64) {
        if self.playback_request_id.load(Ordering::SeqCst) != request_id {
            return;
        }
        // Flush any completed RMS + Vocal-Center map for the finished track before advancing/stopping.
        let finished_rms = {
            let mut g = self.state.lock().unwrap();
            g.rms_recorder
                .take()
                .and_then(RmsMapRecorder::finalize_if_eligible)
        };
        if let Some((tid, bins)) = finished_rms {
            self.cache.save_rms_map(&tid, &bins);
        }
        // Sleep Timer: "End of track" stops cleanly right here without advancing!
        let sleep_eot_hit = {
            let mut g = self.state.lock().unwrap();
            if matches!(g.sleep_timer, SleepTimerState::EndOfTrack) {
                g.sleep_timer = SleepTimerState::Off;
                g.snapshot.is_playing = false;
                Some(g.snapshot.clone())
            } else {
                None
            }
        };
        if let Some(snap) = sleep_eot_hit {
            self.sleep_generation.fetch_add(1, Ordering::SeqCst);
            (self.on_event)(EngineEvent::SleepTimerChanged(SleepTimerStatus {
                mode: "off".to_string(),
                remaining_secs: 0,
            }));
            (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));
            (self.on_event)(EngineEvent::DeckCommand(DeckCommand::SetPlaying {
                playing: false,
            }));
            return;
        }

        let repeat = self.state.lock().unwrap().repeat;
        if repeat == RepeatMode::One {
            self.seek(0.0);
            self.set_playing(true);
            return;
        }
        // Strict Manual-Play Rule: natural end-of-track auto-advance MUST NOT mark `user_initiated = true`.
        let next_idx = {
            let mut g = self.state.lock().unwrap();
            g.consecutive_embed_errors = 0;
            compute_next_index(&g)
        };
        if let Some(idx) = next_idx {
            self.play_queue_index_internal(idx, 0.0, false, false);
        } else {
            self.set_playing(false);
        }
    }

    /// Handles YouTube IFrame errors (e.g., error 101 / 150 where a rights holder disabled
    /// embedding):
    /// - For Error 101 / 150 on Deck A or Standby Deck B, automatically searches for up to 3
    ///   oEmbed-verified embeddable alternate video IDs while keeping ALL original track metadata
    ///   (title, artist, album, artwork, lyrics, liked status) intact!
    /// - Persists the first working alternate in SQLite (`embed_alt:<id>`) on `PLAYING` for instant
    ///   future playback, and falls back cleanly to bounded auto-skip if no alternate exists.
    pub fn on_deck_error(
        self: &Arc<Self>,
        request_id: u64,
        track_id: &str,
        failed_video_id: Option<&str>,
        code: i32,
        reason: &str,
        is_standby: bool,
    ) {
        if self.playback_request_id.load(Ordering::SeqCst) != request_id {
            return;
        }

        let failed_vid = failed_video_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(track_id);

        // Invalidate a previously cached embeddable alternate if it just failed embedding.
        if matches!(code, 101 | 150)
            && self
                .cache
                .load_cached_embed_alt(track_id)
                .as_deref()
                == Some(failed_vid)
        {
            self.cache.delete_embed_alt(track_id);
        }

        // ── Standby Deck B Error 101 / 150: resolve embeddable alternate silently for seamless mix ──
        if is_standby {
            if !matches!(code, 101 | 150) {
                return;
            }
            let stby_job = {
                let mut g = self.state.lock().unwrap();
                if g.standby_embed_orig_id.as_deref() != Some(track_id) {
                    g.standby_embed_orig_id = Some(track_id.to_string());
                    g.standby_embed_tried_ids.clear();
                }
                if !g.standby_embed_tried_ids.iter().any(|id| id == track_id) {
                    g.standby_embed_tried_ids.push(track_id.to_string());
                }
                if !g.standby_embed_tried_ids.iter().any(|id| id == failed_vid) {
                    g.standby_embed_tried_ids.push(failed_vid.to_string());
                }
                if g.standby_embed_tried_ids.len() > 4 {
                    None
                } else {
                    let stby_track = g
                        .queue
                        .iter()
                        .find(|t| t.id == track_id)
                        .cloned();
                    let plan_opt = g
                        .snapshot
                        .automix_plan
                        .as_ref()
                        .filter(|p| p.in_track_id == track_id)
                        .cloned();
                    let same_album = g
                        .snapshot
                        .current_track
                        .as_ref()
                        .zip(stby_track.as_ref())
                        .is_some_and(|(cur, nxt)| {
                            g.transition_config.preserve_album_gapless
                                && tracks_share_album(cur, nxt)
                        });
                    stby_track.map(|t| (t, g.standby_embed_tried_ids.clone(), plan_opt, same_album))
                }
            };
            if let Some((stby_track, tried, plan_opt, same_album)) = stby_job {
                let eng = Arc::clone(self);
                self.runtime.spawn(async move {
                    let Some(alt_vid) = eng.ytm.find_embeddable_alternate(&stby_track, &tried).await
                    else {
                        return;
                    };
                    if eng.playback_request_id.load(Ordering::SeqCst) != request_id
                        || eng.game_mode.load(Ordering::Relaxed)
                        || eng.ui_backgrounded.load(Ordering::Relaxed)
                    {
                        return;
                    }
                    {
                        let mut g = eng.state.lock().unwrap();
                        g.standby_embed_orig_id = Some(stby_track.id.clone());
                        g.standby_embed_playback_id = Some(alt_vid.clone());
                    }
                    let intro_secs = plan_opt.as_ref().map(|p| p.in_point_secs).unwrap_or(0.0);
                    info!(
                        orig_id = %stby_track.id,
                        alt_vid = %alt_vid,
                        "Re-cueing standby Deck B with embeddable alternate"
                    );
                    (eng.on_event)(EngineEvent::DeckCommand(DeckCommand::CueStandby {
                        for_request_id: request_id,
                        track: stby_track,
                        playback_video_id: Some(alt_vid),
                        same_album_gapless: same_album,
                        intro_end_secs: intro_secs,
                        automix_plan: plan_opt.map(Box::new),
                    }));
                });
            }
            return;
        }

        // ── Active Deck A Error 101 / 150: find playable alternate (up to 3 attempts) before skipping ──
        if matches!(code, 101 | 150) {
            let resolve_job = {
                let mut g = self.state.lock().unwrap();
                if g.active_embed_orig_id.as_deref() != Some(track_id) {
                    g.active_embed_orig_id = Some(track_id.to_string());
                    g.active_embed_tried_ids.clear();
                }
                if !g.active_embed_tried_ids.iter().any(|id| id == track_id) {
                    g.active_embed_tried_ids.push(track_id.to_string());
                }
                if !g.active_embed_tried_ids.iter().any(|id| id == failed_vid) {
                    g.active_embed_tried_ids.push(failed_vid.to_string());
                }
                // Original + up to 3 alternates = at most 4 tried IDs
                if g.active_embed_tried_ids.len() <= 4 {
                    let orig_track = g
                        .pending_track
                        .as_ref()
                        .filter(|t| t.id == track_id)
                        .or_else(|| g.snapshot.current_track.as_ref().filter(|t| t.id == track_id))
                        .or_else(|| g.queue.iter().find(|t| t.id == track_id))
                        .cloned();
                    if let Some(t) = orig_track {
                        g.snapshot.is_buffering = true;
                        g.snapshot.is_playing = false;
                        g.snapshot.transition_active = false;
                        g.snapshot.transition_progress = 0.0;
                        g.snapshot.error = Some("Finding playable version...".to_string());
                        Some((
                            t,
                            g.active_embed_tried_ids.clone(),
                            g.snapshot.clone(),
                            g.volume,
                            g.muted,
                            g.playback_rate,
                            g.loudness_normalization,
                            g.snapshot.norm_gain_scale,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            if let Some((
                orig_track,
                tried,
                finding_snap,
                vol,
                muted,
                rate,
                loudness_norm_enabled,
                norm_scale,
            )) = resolve_job
            {
                self.analyzer.set_playing(false);
                (self.on_event)(EngineEvent::StateChanged(Box::new(finding_snap)));

                let eng = Arc::clone(self);
                let reason_owned = reason.to_string();
                let track_id_owned = track_id.to_string();
                self.runtime.spawn(async move {
                    info!(
                        track = %orig_track.title,
                        orig_id = %orig_track.id,
                        attempt = tried.len(),
                        "YouTube Error 101/150: searching for embeddable alternate"
                    );
                    let alt_opt = eng.ytm.find_embeddable_alternate(&orig_track, &tried).await;
                    if eng.playback_request_id.load(Ordering::SeqCst) != request_id {
                        return;
                    }
                    if let Some(alt_vid) = alt_opt {
                        {
                            let mut g = eng.state.lock().unwrap();
                            g.active_embed_orig_id = Some(orig_track.id.clone());
                            g.active_embed_playback_id = Some(alt_vid.clone());
                            g.pending_track = Some(orig_track.clone());
                            g.snapshot.loading_track = Some(orig_track.clone());
                            g.snapshot.is_buffering = true;
                            g.snapshot.error = None;
                        }
                        info!(
                            track = %orig_track.title,
                            orig_id = %orig_track.id,
                            alt_vid = %alt_vid,
                            "Resolved embeddable alternate; loading on Deck A while preserving original metadata"
                        );
                        (eng.on_event)(EngineEvent::DeckCommand(DeckCommand::LoadTrack {
                            request_id,
                            track: orig_track,
                            playback_video_id: Some(alt_vid),
                            start_secs: 0.0,
                            autoplay: true,
                            volume: vol,
                            muted,
                            playback_rate: rate,
                            loudness_norm_enabled,
                            norm_gain_scale: norm_scale,
                        }));
                    } else {
                        eng.finish_unplayable_skip(request_id, &track_id_owned, code, &reason_owned);
                    }
                });
                return;
            }
        }

        self.finish_unplayable_skip(request_id, track_id, code, reason);
    }

    fn finish_unplayable_skip(
        self: &Arc<Self>,
        request_id: u64,
        track_id: &str,
        code: i32,
        reason: &str,
    ) {
        if self.playback_request_id.load(Ordering::SeqCst) != request_id {
            return;
        }
        let (should_skip, next_idx, snap) = {
            let mut g = self.state.lock().unwrap();
            g.consecutive_embed_errors += 1;
            let title = g
                .pending_track
                .as_ref()
                .filter(|t| t.id == track_id)
                .or(g.snapshot.current_track.as_ref())
                .map(|t| t.title.clone())
                .unwrap_or_else(|| track_id.to_string());

            let next = compute_next_index(&g);
            let can_skip = g.consecutive_embed_errors <= MAX_CONSECUTIVE_EMBED_SKIPS
                && next.is_some();

            let msg = if matches!(code, 101 | 150) {
                if can_skip {
                    format!("Embedding disabled by rights holder for \"{title}\" — skipping to next track")
                } else {
                    format!("Embedding disabled by rights holder for \"{title}\"")
                }
            } else if can_skip {
                format!("Playback unavailable for \"{title}\" ({reason}) — skipping to next track")
            } else {
                format!("Playback unavailable for \"{title}\": {reason}")
            };

            warn!(track_id, code, reason, skips = g.consecutive_embed_errors, "YouTube IFrame player error");
            g.snapshot.is_buffering = false;
            g.snapshot.is_playing = false;
            g.snapshot.transition_active = false;
            g.snapshot.transition_progress = 0.0;
            g.snapshot.error = Some(msg);
            (can_skip, next, g.snapshot.clone())
        };

        self.analyzer.set_playing(false);
        (self.on_event)(EngineEvent::StateChanged(Box::new(snap)));

        if should_skip && let Some(idx) = next_idx {
            // Keep `snapshot.error` populated across the auto-skip so the UI displays why
            // the restricted track was skipped instead of clearing it immediately!
            // Auto-skip is NOT user-initiated.
            self.play_queue_index_internal(idx, 0.0, true, false);
        }
    }

    pub fn persist_session(&self) {
        let session = {
            let g = self.state.lock().unwrap();
            PersistedPlaybackSession {
                queue: g.queue.iter().take(100).cloned().collect(),
                original_queue: g.original_queue.iter().take(100).cloned().collect(),
                queue_index: g.index,
                position_secs: g.snapshot.position_secs,
            }
        };
        self.cache.save_playback_session(&session);
    }

    pub fn shutdown(&self) {
        self.sleep_generation.fetch_add(1, Ordering::SeqCst);
        self.analyzer.shutdown();
        self.persist_session();
        (self.on_event)(EngineEvent::DeckCommand(DeckCommand::Stop));
    }

    fn apply_live_bpm_override(&self, track: &Track, feat: &mut TrackAudioFeatures) {
        if feat.bpm < 45.0 || is_speed_modified_title(&track.title) {
            let cue = self.analyzer.current_cue();
            if cue.available && cue.beat_confidence >= 0.55 && cue.live_bpm >= 55.0 {
                feat.bpm = cue.live_bpm.round();
            } else if let Some(tbpm) = track.bpm.filter(|&b| b >= 45.0) {
                feat.bpm = tbpm;
            }
        }
    }

    fn extract_and_apply_ambient_rgb(&self, track_id: String, artwork_url: String) {
        if artwork_url.is_empty() {
            return;
        }
        let cache = Arc::clone(&self.cache);
        let state = Arc::clone(&self.state);
        let on_event = Arc::clone(&self.on_event);
        self.runtime.spawn(async move {
            let palette = cache.get_or_extract_ambient_palette(&artwork_url).await;
            let rgb = palette[0];
            let maybe_snap = {
                let mut g = state.lock().unwrap();
                for t in &mut g.queue {
                    if t.id == track_id {
                        t.ambient_rgb = rgb;
                        t.ambient_palette = palette;
                    }
                }
                if let Some(p) = &mut g.pending_track
                    && p.id == track_id
                {
                    p.ambient_rgb = rgb;
                    p.ambient_palette = palette;
                }
                if g.snapshot
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == track_id)
                {
                    let changed =
                        g.snapshot.ambient_rgb != rgb || g.snapshot.ambient_palette != palette;
                    g.snapshot.ambient_rgb = rgb;
                    g.snapshot.ambient_palette = palette;
                    if let Some(cur) = &mut g.snapshot.current_track {
                        cur.ambient_rgb = rgb;
                        cur.ambient_palette = palette;
                    }
                    changed.then(|| g.snapshot.clone())
                } else {
                    None
                }
            };
            if let Some(snap) = maybe_snap {
                (on_event)(EngineEvent::StateChanged(Box::new(snap)));
            }
        });
    }

    fn fetch_active_segments_async(&self, req_id: u64, video_id: String, duration_secs: f64) {
        let ytm = Arc::clone(&self.ytm);
        let on_event = Arc::clone(&self.on_event);
        let req_counter = Arc::clone(&self.playback_request_id);
        self.runtime.spawn(async move {
            #[cfg(target_os = "android")]
            {
                tokio::time::sleep(Duration::from_millis(450)).await;
                if req_counter.load(Ordering::SeqCst) != req_id {
                    return;
                }
            }
            let seg = ytm.fetch_track_segments(&video_id, duration_secs).await;
            if req_counter.load(Ordering::SeqCst) != req_id {
                return;
            }
            (on_event)(EngineEvent::DeckCommand(DeckCommand::SetActiveSegments {
                for_request_id: req_id,
                outro_start_secs: seg.outro_start_secs,
            }));
        });
    }

    fn prefetch_lyrics_and_features_async(&self, req_id: u64, track: Track) {
        let ytm = Arc::clone(&self.ytm);
        let state = Arc::clone(&self.state);
        let on_event = Arc::clone(&self.on_event);
        let req_counter = Arc::clone(&self.playback_request_id);
        self.runtime.spawn(async move {
            #[cfg(target_os = "android")]
            {
                tokio::time::sleep(Duration::from_millis(450)).await;
                if req_counter.load(Ordering::SeqCst) != req_id {
                    return;
                }
            }
            let (_, feat) = tokio::join!(
                Box::pin(ytm.fetch_lyrics(&track)),
                Box::pin(ytm.fetch_track_audio_features(&track)),
            );
            let bpm_opt = (feat.bpm >= 45.0).then_some(feat.bpm);
            if bpm_opt.is_none() && feat.camelot_key.is_none() && feat.gain_db.is_none() {
                return;
            }
            let (maybe_snap, maybe_norm) = {
                let mut g = state.lock().unwrap();
                for t in &mut g.queue {
                    if t.id == track.id {
                        if bpm_opt.is_some() {
                            t.bpm = bpm_opt;
                        }
                        if feat.camelot_key.is_some() {
                            t.camelot_key = feat.camelot_key.clone();
                        }
                        if feat.gain_db.is_some() {
                            t.gain_db = feat.gain_db;
                        }
                    }
                }
                if let Some(p) = &mut g.pending_track
                    && p.id == track.id
                {
                    if bpm_opt.is_some() {
                        p.bpm = bpm_opt;
                    }
                    if feat.camelot_key.is_some() {
                        p.camelot_key = feat.camelot_key.clone();
                    }
                    if feat.gain_db.is_some() {
                        p.gain_db = feat.gain_db;
                    }
                }
                let is_active = req_counter.load(Ordering::SeqCst) == req_id
                    && g.snapshot
                        .current_track
                        .as_ref()
                        .or(g.pending_track.as_ref())
                        .is_some_and(|t| t.id == track.id);
                if is_active {
                    if let Some(cur) = &mut g.snapshot.current_track
                        && cur.id == track.id
                    {
                        if bpm_opt.is_some() {
                            cur.bpm = bpm_opt;
                        }
                        if feat.camelot_key.is_some() {
                            cur.camelot_key = feat.camelot_key.clone();
                        }
                        if feat.gain_db.is_some() {
                            cur.gain_db = feat.gain_db;
                        }
                    }
                    let (ns, ndb) = compute_loudness_norm(g.loudness_normalization, feat.gain_db);
                    g.snapshot.norm_gain_scale = ns;
                    g.snapshot.norm_gain_db = ndb;
                    bump_queue_version(&mut g);
                    (
                        Some(g.snapshot.clone()),
                        Some((g.loudness_normalization, ns)),
                    )
                } else {
                    (None, None)
                }
            };
            if let Some((enabled, scale)) = maybe_norm {
                (on_event)(EngineEvent::DeckCommand(DeckCommand::SetLoudnessNorm {
                    enabled,
                    active_gain_scale: scale,
                }));
            }
            if let Some(snap) = maybe_snap {
                (on_event)(EngineEvent::StateChanged(Box::new(snap)));
            }
        });
    }

    /// Smart background pre-buffering for the next 2–3 queued tracks:
    /// warms lyrics, BPM/Camelot/ReplayGain features, SponsorBlock segments, and cover artwork
    /// palettes in SQLite (automatically skipped when Data Saver is enabled!).
    fn prefetch_upcoming_queue_async(&self, req_id: u64) {
        let upcoming: Vec<Track> = {
            let g = self.state.lock().unwrap();
            if g.data_saver {
                return;
            }
            let Some(cur) = g.index else {
                return;
            };
            let start = cur + 1;
            let end = (start + 3).min(g.queue.len());
            if start >= end {
                return;
            }
            g.queue[start..end].to_vec()
        };

        let ytm = Arc::clone(&self.ytm);
        let cache = Arc::clone(&self.cache);
        let state = Arc::clone(&self.state);
        let on_event = Arc::clone(&self.on_event);
        let req_counter = Arc::clone(&self.playback_request_id);

        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(900)).await;
            let mut updated_any = false;

            for t in upcoming {
                if req_counter.load(Ordering::SeqCst) != req_id {
                    return;
                }
                if state.lock().unwrap().data_saver {
                    return;
                }
                let (_, feat, _, _) = tokio::join!(
                    Box::pin(ytm.fetch_lyrics(&t)),
                    Box::pin(ytm.fetch_track_audio_features(&t)),
                    Box::pin(ytm.fetch_track_segments(&t.id, f64::from(t.duration_secs))),
                    Box::pin(cache.get_or_extract_ambient_palette(&t.artwork_url)),
                );
                let bpm_opt = (feat.bpm >= 45.0).then_some(feat.bpm);
                if bpm_opt.is_some() || feat.camelot_key.is_some() || feat.gain_db.is_some() {
                    let mut g = state.lock().unwrap();
                    for q_item in &mut g.queue {
                        if q_item.id == t.id {
                            if bpm_opt.is_some() && q_item.bpm != bpm_opt {
                                q_item.bpm = bpm_opt;
                                updated_any = true;
                            }
                            if feat.camelot_key.is_some() && q_item.camelot_key != feat.camelot_key
                            {
                                q_item.camelot_key = feat.camelot_key.clone();
                                updated_any = true;
                            }
                            if feat.gain_db.is_some() && q_item.gain_db != feat.gain_db {
                                q_item.gain_db = feat.gain_db;
                                updated_any = true;
                            }
                        }
                    }
                }
            }

            if updated_any && req_counter.load(Ordering::SeqCst) == req_id {
                let snap = {
                    let mut g = state.lock().unwrap();
                    bump_queue_version(&mut g);
                    g.snapshot.clone()
                };
                (on_event)(EngineEvent::StateChanged(Box::new(snap)));
            }
        });
    }

    /// Bounded background BPM/Key/Loudness feature hydration for Endless DJ-Set Curator:
    /// Fetches lightweight audio features for up to 8 uncached upcoming tracks (`cur_idx + 1..cur_idx + 14`)
    /// at bounded concurrency = 2, then smoothly re-curates the remaining queue tail without ever
    /// yanking an already-warmed standby track!
    fn prefetch_dj_set_upcoming_features_async(self: &Arc<Self>, req_id: u64) {
        let targets: Vec<Track> = {
            let g = self.state.lock().unwrap();
            if !g.dj_set_mode || g.data_saver {
                return;
            }
            let Some(cur) = g.index else {
                return;
            };
            let start = cur + 1;
            let end = (cur + 14).min(g.queue.len());
            if start >= end {
                return;
            }
            let mut list = Vec::new();
            for t in &g.queue[start..end] {
                if list.len() >= 8 {
                    break;
                }
                let cached = self.cache.load_cached_audio_features(&t.id);
                let has_useful = cached
                    .as_ref()
                    .is_some_and(|f| f.bpm >= 45.0 || f.camelot_key.is_some());
                if !has_useful {
                    list.push(t.clone());
                }
            }
            list
        };

        if targets.is_empty() {
            return;
        }

        let eng = Arc::clone(self);
        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(450)).await;
            let mut hydrated_count = 0usize;

            for pair in targets.chunks(2) {
                if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                    return;
                }
                {
                    let g = eng.state.lock().unwrap();
                    if !g.dj_set_mode || g.data_saver {
                        return;
                    }
                }

                let fetched: Vec<(String, TrackAudioFeatures)> = if pair.len() == 2 {
                    let (f0, f1) = tokio::join!(
                        Box::pin(eng.ytm.fetch_track_audio_features(&pair[0])),
                        Box::pin(eng.ytm.fetch_track_audio_features(&pair[1])),
                    );
                    vec![(pair[0].id.clone(), f0), (pair[1].id.clone(), f1)]
                } else {
                    let f0 = Box::pin(eng.ytm.fetch_track_audio_features(&pair[0])).await;
                    vec![(pair[0].id.clone(), f0)]
                };

                if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                    return;
                }

                {
                    let mut g = eng.state.lock().unwrap();
                    for (tid, feat) in fetched {
                        let bpm_opt = (feat.bpm >= 45.0).then_some(feat.bpm);
                        if bpm_opt.is_some() || feat.camelot_key.is_some() || feat.gain_db.is_some()
                        {
                            let mut track_changed = false;
                            for q_item in &mut g.queue {
                                if q_item.id == tid {
                                    if bpm_opt.is_some() && q_item.bpm != bpm_opt {
                                        q_item.bpm = bpm_opt;
                                        track_changed = true;
                                    }
                                    if feat.camelot_key.is_some()
                                        && q_item.camelot_key != feat.camelot_key
                                    {
                                        q_item.camelot_key = feat.camelot_key.clone();
                                        track_changed = true;
                                    }
                                    if feat.gain_db.is_some() && q_item.gain_db != feat.gain_db {
                                        q_item.gain_db = feat.gain_db;
                                        track_changed = true;
                                    }
                                }
                            }
                            if track_changed {
                                hydrated_count += 1;
                            }
                        }
                    }
                }
            }

            if hydrated_count == 0 || eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                return;
            }

            let (maybe_snap, replan_automix) = {
                let mut g = eng.state.lock().unwrap();
                if !g.dj_set_mode {
                    (None, false)
                } else {
                    let mut replan = false;
                    if hydrated_count >= 2
                        && !g.snapshot.transition_active
                        && let Some(cur_idx) = g.index
                        && g.queue.len() > cur_idx + 1
                    {
                        // Never yank an already-warmed standby track; re-curate strictly after it!
                        let anchor_idx =
                            if g.cued_standby_id.is_some() && cur_idx + 1 < g.queue.len() {
                                cur_idx + 1
                            } else {
                                cur_idx
                            };
                        let vibe = g.dj_set_vibe.clone();
                        let mut rng = seed_entropy_u64();
                        curate_dj_set_tail(&mut g.queue, anchor_idx, &vibe, &eng.cache, &mut rng);
                        replan = anchor_idx == cur_idx;
                    }
                    bump_queue_version(&mut g);
                    (Some(g.snapshot.clone()), replan)
                }
            };

            if let Some(snap) = maybe_snap {
                (eng.on_event)(EngineEvent::StateChanged(Box::new(snap)));
                if replan_automix {
                    eng.schedule_automix_plan_async(req_id, 150);
                }
            }
        });
    }

    /// Lightweight (~5 KB JSON) background Automix planner (ZERO video decoder RAM!):
    /// 1. When Shuffle + Smart Automix are BOTH ON, evaluates a 5-track lookahead batch in the
    ///    deterministic shuffle order to promote the most BPM-compatible song into `cur + 1`
    ///    (incrementing `queue_version` so Up Next immediately updates!).
    /// 2. Computes the full `AutomixCuePlan` (individual `out_point` / `in_point`, 4/4 bars,
    ///    loudness scale, tempo ratio) and pre-warms next track's lyrics & ambient RGB.
    /// 3. DOES NOT mount heavy standby Deck B here — Deck B is lazily mounted inside
    ///    `on_deck_progress` ONLY when within `<= 22s` of `out_point_secs`!
    fn schedule_automix_plan_async(self: &Arc<Self>, req_id: u64, delay_ms: u64) {
        let eng = Arc::clone(self);
        self.runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                return;
            }

            // Step 1: Smart Automix & Drop Mashup + Shuffle BPM & Camelot-aware lookahead batch!
            let bpm_lookahead_ctx = {
                let g = eng.state.lock().unwrap();
                if g.shuffle
                    && g.transition_config.enabled
                    && matches!(
                        g.transition_config.mode,
                        TransitionMode::Automix | TransitionMode::DropMashup
                    )
                    && g.repeat != RepeatMode::One
                    && let Some(cur_idx) = g.index
                    && let Some(cur_t) = g.queue.get(cur_idx).cloned()
                {
                    let start = cur_idx + 1;
                    let end = (start + 5).min(g.queue.len());
                    if end > start + 1 {
                        Some((
                            cur_idx,
                            cur_t,
                            g.queue[start..end].to_vec(),
                            g.transition_config.mode == TransitionMode::DropMashup,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            if let Some((cur_idx, cur_t, batch, is_drop_mashup)) = bpm_lookahead_ctx {
                let cur_feat = eng.ytm.fetch_track_audio_features(&cur_t).await;
                if (cur_feat.bpm > 45.0 || (is_drop_mashup && cur_feat.camelot_key.is_some()))
                    && eng.playback_request_id.load(Ordering::SeqCst) == req_id
                {
                    let mut handles = Vec::with_capacity(batch.len());
                    for cand in &batch {
                        let ytm_c = Arc::clone(&eng.ytm);
                        let c_clone = cand.clone();
                        handles.push(tokio::spawn(async move {
                            let feat = ytm_c.fetch_track_audio_features(&c_clone).await;
                            (c_clone.id, feat)
                        }));
                    }
                    let mut scored: Vec<(String, TrackAudioFeatures)> = Vec::with_capacity(handles.len());
                    for h in handles {
                        if let Ok(pair) = h.await {
                            scored.push(pair);
                        }
                    }

                    // Populate fetched BPM/Camelot onto queue items right away!
                    {
                        let mut g = eng.state.lock().unwrap();
                        for (cid, cf) in &scored {
                            if let Some(q_item) = g.queue.iter_mut().find(|t| &t.id == cid) {
                                if cf.bpm >= 45.0 {
                                    q_item.bpm = Some(cf.bpm);
                                }
                                if cf.camelot_key.is_some() {
                                    q_item.camelot_key = cf.camelot_key.clone();
                                }
                                if cf.gain_db.is_some() {
                                    q_item.gain_db = cf.gain_db;
                                }
                            }
                        }
                    }

                    let max_bpm_dist = if is_drop_mashup { 0.085 } else { 0.10 };
                    let best_pick = scored
                        .iter()
                        .filter_map(|(id, feat)| {
                            let bpm_dist = bpm_compatibility_distance(cur_feat.bpm, feat.bpm);
                            let (harm_label, harm_pen) = camelot_compatibility(
                                cur_feat.camelot_key.as_deref(),
                                feat.camelot_key.as_deref(),
                            );
                            if is_drop_mashup {
                                let d = bpm_dist.unwrap_or(0.09);
                                if d > max_bpm_dist && !matches!(harm_label, "exact" | "adjacent" | "relative") {
                                    return None;
                                }
                                Some((id.clone(), d + harm_pen))
                            } else {
                                let d = bpm_dist?;
                                (d <= max_bpm_dist).then_some((id.clone(), d))
                            }
                        })
                        .min_by(|a, b| a.1.total_cmp(&b.1));

                    if let Some((best_id, best_score)) = best_pick {
                        let maybe_snap = {
                            let mut g = eng.state.lock().unwrap();
                            if g.shuffle
                                && g.index == Some(cur_idx)
                                && cur_idx + 1 < g.queue.len()
                                && g.queue[cur_idx + 1].id != best_id
                                && let Some(rel) = g.queue[cur_idx + 1..]
                                    .iter()
                                    .take(5)
                                    .position(|t| t.id == best_id)
                            {
                                g.queue.swap(cur_idx + 1, cur_idx + 1 + rel);
                                bump_queue_version(&mut g);
                                debug!(
                                    best_id = %best_id,
                                    score = best_score,
                                    drop_mashup = is_drop_mashup,
                                    "Promoted BPM/Camelot-compatible next track in Shuffle lookahead"
                                );
                                Some(g.snapshot.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(snap) = maybe_snap {
                            (eng.on_event)(EngineEvent::StateChanged(Box::new(snap)));
                        }
                    }
                }
            }

            if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                return;
            }

            // Step 2: Compute lightweight JSON `AutomixCuePlan` (NO heavy Deck B mount yet!).
            let plan_target = {
                let g = eng.state.lock().unwrap();
                if g.repeat == RepeatMode::One || !g.transition_config.enabled {
                    None
                } else if let Some(cur) = g
                    .snapshot
                    .current_track
                    .as_ref()
                    .or(g.pending_track.as_ref())
                    .cloned()
                    && let Some(next_idx) = compute_next_index(&g)
                    && let Some(next_t) = g.queue.get(next_idx).cloned()
                {
                    let same_album = g.transition_config.preserve_album_gapless
                        && tracks_share_album(&cur, &next_t);
                    let cur_dur = if g.snapshot.duration_secs > 1.0 {
                        g.snapshot.duration_secs
                    } else {
                        f64::from(cur.duration_secs)
                    };
                    Some((
                        cur,
                        cur_dur,
                        next_t,
                        same_album,
                        g.transition_config.clone(),
                        g.loudness_normalization,
                    ))
                } else {
                    None
                }
            };

            let Some((cur, cur_dur, next_t, same_album, cfg, loudness_norm)) = plan_target else {
                return;
            };

            let (next_seg, next_lyrics, next_feat, cur_seg, cur_lyrics, mut cur_feat) = tokio::join!(
                Box::pin(
                    eng.ytm
                        .fetch_track_segments(&next_t.id, f64::from(next_t.duration_secs))
                ),
                Box::pin(eng.ytm.fetch_lyrics(&next_t)),
                Box::pin(eng.ytm.fetch_track_audio_features(&next_t)),
                Box::pin(eng.ytm.fetch_track_segments(&cur.id, cur_dur)),
                Box::pin(eng.ytm.fetch_lyrics(&cur)),
                Box::pin(eng.ytm.fetch_track_audio_features(&cur)),
            );
            eng.apply_live_bpm_override(&cur, &mut cur_feat);

            if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                return;
            }

            let cur_rms_map = eng.cache.load_rms_map(&cur.id);
            let next_rms_map = eng.cache.load_rms_map(&next_t.id);
            let plan = compute_automix_cue_plan(
                &cur,
                cur_dur,
                &cur_seg,
                Some(&cur_lyrics),
                &cur_feat,
                &next_t,
                &next_seg,
                Some(&next_lyrics),
                &next_feat,
                &cfg,
                same_album,
                loudness_norm,
                cur_rms_map.as_deref(),
                next_rms_map.as_deref(),
            );

            let (maybe_snap, maybe_recue_plan) = {
                let mut g = eng.state.lock().unwrap();
                if eng.playback_request_id.load(Ordering::SeqCst) == req_id {
                    // Sync BPM/Camelot onto queue items for Up Next display!
                    for (tid, feat) in [(&cur.id, &cur_feat), (&next_t.id, &next_feat)] {
                        if let Some(q_item) = g.queue.iter_mut().find(|t| &t.id == tid) {
                            if feat.bpm >= 45.0 {
                                q_item.bpm = Some(feat.bpm);
                            }
                            if feat.camelot_key.is_some() {
                                q_item.camelot_key = feat.camelot_key.clone();
                            }
                            if feat.gain_db.is_some() {
                                q_item.gain_db = feat.gain_db;
                            }
                        }
                    }
                    if let Some(active_cur) = &mut g.snapshot.current_track
                        && active_cur.id == cur.id
                    {
                        if cur_feat.bpm >= 45.0 {
                            active_cur.bpm = Some(cur_feat.bpm);
                        }
                        if cur_feat.camelot_key.is_some() {
                            active_cur.camelot_key = cur_feat.camelot_key.clone();
                        }
                        if cur_feat.gain_db.is_some() {
                            active_cur.gain_db = cur_feat.gain_db;
                        }
                    }
                    bump_queue_version(&mut g);
                    let recue = (!eng.game_mode.load(Ordering::Relaxed)
                        && !eng.ui_backgrounded.load(Ordering::Relaxed)
                        && g.cued_standby_id.as_deref() == Some(next_t.id.as_str())
                        && g.transition_config.enabled)
                        .then(|| plan.clone());
                    g.snapshot.automix_plan = Some(plan);
                    (Some(g.snapshot.clone()), recue)
                } else {
                    (None, None)
                }
            };
            if let Some(snap) = maybe_snap {
                (eng.on_event)(EngineEvent::StateChanged(Box::new(snap)));
            }
            if let Some(updated_plan) = maybe_recue_plan {
                let in_pt = updated_plan.in_point_secs;
                let stby_alt = eng.cache.load_cached_embed_alt(&next_t.id);
                {
                    let mut g = eng.state.lock().unwrap();
                    g.standby_embed_orig_id = Some(next_t.id.clone());
                    g.standby_embed_playback_id = stby_alt.clone();
                }
                (eng.on_event)(EngineEvent::DeckCommand(DeckCommand::CueStandby {
                    for_request_id: req_id,
                    track: next_t.clone(),
                    playback_video_id: stby_alt,
                    same_album_gapless: same_album,
                    intro_end_secs: in_pt,
                    automix_plan: Some(Box::new(updated_plan)),
                }));
            }

            // Quietly warm ambient RGB for the upcoming track in SQLite / LRU cache.
            let _ = eng
                .cache
                .get_or_extract_ambient_rgb(&next_t.artwork_url)
                .await;
        });
    }

    fn cue_standby_with_segments_async(
        &self,
        req_id: u64,
        next_track: Track,
        same_album_gapless: bool,
    ) {
        if self.game_mode.load(Ordering::Relaxed) || self.ui_backgrounded.load(Ordering::Relaxed) {
            return;
        }
        let ytm = Arc::clone(&self.ytm);
        let cache = Arc::clone(&self.cache);
        let analyzer = Arc::clone(&self.analyzer);
        let state = Arc::clone(&self.state);
        let on_event = Arc::clone(&self.on_event);
        let req_counter = Arc::clone(&self.playback_request_id);
        let game_mode = Arc::clone(&self.game_mode);
        let ui_backgrounded = Arc::clone(&self.ui_backgrounded);

        self.runtime.spawn(async move {
            let (cur_track_opt, cur_dur, cfg, loudness_norm) = {
                let g = state.lock().unwrap();
                let cur = g
                    .snapshot
                    .current_track
                    .clone()
                    .or_else(|| g.pending_track.clone());
                (
                    cur,
                    g.snapshot.duration_secs,
                    g.transition_config.clone(),
                    g.loudness_normalization,
                )
            };

            // Fetch SponsorBlock segments, synced lyrics, and BPM/Camelot/ReplayGain in parallel!
            let (next_seg, next_lyrics, next_feat, cur_seg_opt, cur_lyrics_opt, cur_feat_opt) =
                if let Some(ref cur) = cur_track_opt {
                    let dur_f = if cur_dur > 1.0 {
                        cur_dur
                    } else {
                        f64::from(cur.duration_secs)
                    };
                    let (ns, nl, nf, cs, cl, cf) = tokio::join!(
                        Box::pin(
                            ytm.fetch_track_segments(
                                &next_track.id,
                                f64::from(next_track.duration_secs)
                            )
                        ),
                        Box::pin(ytm.fetch_lyrics(&next_track)),
                        Box::pin(ytm.fetch_track_audio_features(&next_track)),
                        Box::pin(ytm.fetch_track_segments(&cur.id, dur_f)),
                        Box::pin(ytm.fetch_lyrics(cur)),
                        Box::pin(ytm.fetch_track_audio_features(cur)),
                    );
                    (ns, nl, nf, Some(cs), Some(cl), Some(cf))
                } else {
                    let (ns, nl, nf) = tokio::join!(
                        Box::pin(
                            ytm.fetch_track_segments(
                                &next_track.id,
                                f64::from(next_track.duration_secs)
                            )
                        ),
                        Box::pin(ytm.fetch_lyrics(&next_track)),
                        Box::pin(ytm.fetch_track_audio_features(&next_track)),
                    );
                    (ns, nl, nf, None, None, None)
                };

            if req_counter.load(Ordering::SeqCst) != req_id
                || game_mode.load(Ordering::Relaxed)
                || ui_backgrounded.load(Ordering::Relaxed)
            {
                return;
            }

            let plan_opt = cur_track_opt.as_ref().map(|cur| {
                let dur_f = if cur_dur > 1.0 {
                    cur_dur
                } else {
                    f64::from(cur.duration_secs)
                };
                let cs = cur_seg_opt.unwrap_or_default();
                let mut cf = cur_feat_opt.unwrap_or_default();
                if cf.bpm < 45.0 || is_speed_modified_title(&cur.title) {
                    let cue = analyzer.current_cue();
                    if cue.available && cue.beat_confidence >= 0.55 && cue.live_bpm >= 55.0 {
                        cf.bpm = cue.live_bpm.round();
                    } else if let Some(tbpm) = cur.bpm.filter(|&b| b >= 45.0) {
                        cf.bpm = tbpm;
                    }
                }
                let cur_rms_map = cache.load_rms_map(&cur.id);
                let next_rms_map = cache.load_rms_map(&next_track.id);
                compute_automix_cue_plan(
                    cur,
                    dur_f,
                    &cs,
                    cur_lyrics_opt.as_ref(),
                    &cf,
                    &next_track,
                    &next_seg,
                    Some(&next_lyrics),
                    &next_feat,
                    &cfg,
                    same_album_gapless,
                    loudness_norm,
                    cur_rms_map.as_deref(),
                    next_rms_map.as_deref(),
                )
            });

            if let Some(ref plan) = plan_opt {
                let maybe_snap = {
                    let mut g = state.lock().unwrap();
                    if req_counter.load(Ordering::SeqCst) == req_id {
                        g.snapshot.automix_plan = Some(plan.clone());
                        Some(g.snapshot.clone())
                    } else {
                        None
                    }
                };
                if let Some(snap) = maybe_snap {
                    (on_event)(EngineEvent::StateChanged(Box::new(snap)));
                }
            }

            let intro_entry = plan_opt
                .as_ref()
                .map(|p| p.in_point_secs)
                .unwrap_or(next_seg.intro_end_secs);
            let track_for_bg = next_track.clone();
            let stby_alt = cache.load_cached_embed_alt(&next_track.id);
            {
                let mut g = state.lock().unwrap();
                g.standby_embed_orig_id = Some(next_track.id.clone());
                g.standby_embed_playback_id = stby_alt.clone();
                g.standby_embed_tried_ids.clear();
            }
            (on_event)(EngineEvent::DeckCommand(DeckCommand::CueStandby {
                for_request_id: req_id,
                track: next_track,
                playback_video_id: stby_alt,
                same_album_gapless,
                intro_end_secs: intro_entry,
                automix_plan: plan_opt.map(Box::new),
            }));

            // Warm ambient RGB for the upcoming song quietly in the background.
            let _ = cache
                .get_or_extract_ambient_rgb(&track_for_bg.artwork_url)
                .await;
        });
    }

    /// Queue Lookahead Pre-Upgrade: asynchronously resolves `find_canonical_studio_audio()` for
    /// the next 3 upcoming tracks in `queue[idx + 1 ..= idx + 3]` and replaces video slots in-place
    /// BEFORE Automix or Next ever reaches them — zero mid-song pauses!
    fn pre_upgrade_upcoming_queue_async(self: &Arc<Self>, req_id: u64) {
        let candidates: Vec<Track> = {
            let g = self.state.lock().unwrap();
            if !g.prefer_audio_version {
                return;
            }
            let Some(cur_idx) = g.index else {
                return;
            };
            let start = cur_idx + 1;
            let end = (start + 3).min(g.queue.len());
            if start >= end {
                return;
            }
            g.queue[start..end]
                .iter()
                .filter(|t| should_auto_upgrade_video_to_audio(t, true, None))
                .cloned()
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let eng = Arc::clone(self);
        self.runtime.spawn(async move {
            let mut any_upgraded = false;
            let mut next_slot_upgraded = false;
            for cand in candidates {
                if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                    return;
                }
                let Some(mut studio) = eng.ytm.find_canonical_studio_audio(&cand).await else {
                    continue;
                };
                if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                    return;
                }
                if let Some(feat) = eng.cache.load_cached_audio_features(&studio.id) {
                    if feat.bpm >= 45.0 {
                        studio.bpm = Some(feat.bpm);
                    }
                    if feat.camelot_key.is_some() {
                        studio.camelot_key = feat.camelot_key;
                    }
                    if feat.gain_db.is_some() {
                        studio.gain_db = feat.gain_db;
                    }
                }
                let mut g = eng.state.lock().unwrap();
                if !g.prefer_audio_version {
                    return;
                }
                let cur_idx = g.index.unwrap_or(0);
                let mut replaced_here = false;
                for (i, slot) in g.queue.iter_mut().enumerate() {
                    if i > cur_idx && slot.id == cand.id {
                        *slot = studio.clone();
                        replaced_here = true;
                        if i == cur_idx + 1 {
                            next_slot_upgraded = true;
                        }
                    }
                }
                if replaced_here {
                    if let Some(orig) = g.original_queue.iter_mut().find(|t| t.id == cand.id) {
                        *orig = studio.clone();
                    }
                    if g.cued_standby_id.as_deref() == Some(cand.id.as_str()) {
                        g.cued_standby_id = None;
                    }
                    if g.snapshot
                        .automix_plan
                        .as_ref()
                        .is_some_and(|p| p.in_track_id == cand.id)
                    {
                        g.snapshot.automix_plan = None;
                    }
                    any_upgraded = true;
                    info!(
                        from_id = %cand.id,
                        to_id = %studio.id,
                        title = %studio.title,
                        "Pre-upgraded upcoming queue slot to official studio Audio"
                    );
                }
            }
            if any_upgraded && eng.playback_request_id.load(Ordering::SeqCst) == req_id {
                let snap = {
                    let mut g = eng.state.lock().unwrap();
                    bump_queue_version(&mut g);
                    g.snapshot.clone()
                };
                (eng.on_event)(EngineEvent::StateChanged(Box::new(snap)));
                eng.persist_session();
                if next_slot_upgraded {
                    eng.schedule_automix_plan_async(req_id, 150);
                }
            }
        });
    }

    fn maybe_auto_upgrade_video_to_audio(self: &Arc<Self>, req_id: u64, track: Track) {
        let (prefer_audio, manual_lock) = {
            let g = self.state.lock().unwrap();
            (g.prefer_audio_version, g.manual_video_lock_id.clone())
        };
        if !should_auto_upgrade_video_to_audio(&track, prefer_audio, manual_lock.as_deref()) {
            return;
        }
        let eng = Arc::clone(self);
        self.runtime.spawn(async move {
            let Some(studio_audio) = eng.ytm.find_canonical_studio_audio(&track).await else {
                return;
            };
            if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                return;
            }
            let still_allowed = {
                let g = eng.state.lock().unwrap();
                should_auto_upgrade_video_to_audio(
                    &track,
                    g.prefer_audio_version,
                    g.manual_video_lock_id.as_deref(),
                )
            };
            if !still_allowed {
                return;
            }
            info!(
                from_id = %track.id,
                to_id = %studio_audio.id,
                title = %studio_audio.title,
                "Auto-upgraded music video to official studio Audio version"
            );
            eng.replace_current_track_preserving_position(studio_audio);
        });
    }

    fn maybe_expand_radio_queue(self: &Arc<Self>, track_id: &str) {
        let fetch_plan = {
            let mut g = self.state.lock().unwrap();
            let remaining = g
                .index
                .map(|i| g.queue.len().saturating_sub(i + 1))
                .unwrap_or(0);
            let min_rem = if g.dj_set_mode { 5 } else { 3 };
            if remaining <= min_rem && g.radio_fetched_for_id.as_deref() != Some(track_id) {
                g.radio_fetched_for_id = Some(track_id.to_string());
                let seed = g
                    .radio_seed_id
                    .clone()
                    .unwrap_or_else(|| track_id.to_string());
                let cont = g.radio_continuation.take();
                Some((seed, cont))
            } else {
                None
            }
        };

        let Some((seed_id, cont)) = fetch_plan else {
            return;
        };

        let eng = Arc::clone(self);
        let ytm = Arc::clone(&self.ytm);
        let cache = Arc::clone(&self.cache);
        let state = Arc::clone(&self.state);
        let on_event = Arc::clone(&self.on_event);
        let fallback_tid = track_id.to_string();
        #[cfg(target_os = "android")]
        let req_id = self.playback_request_id.load(Ordering::SeqCst);

        self.runtime.spawn(async move {
            #[cfg(target_os = "android")]
            {
                tokio::time::sleep(Duration::from_millis(450)).await;
                if eng.playback_request_id.load(Ordering::SeqCst) != req_id {
                    return;
                }
            }
            let resp = match ytm.fetch_song_radio(&seed_id, cont.as_deref()).await {
                Ok(r) if !r.tracks.is_empty() => r,
                _ => match ytm.fetch_song_radio(&fallback_tid, None).await {
                    Ok(r) => r,
                    Err(_) => return,
                },
            };
            if resp.tracks.is_empty() {
                return;
            }
            let maybe_snap = {
                let mut g = state.lock().unwrap();
                let incoming = if g.dj_set_mode
                    && let Some(anchor) = g.snapshot.current_track.as_ref().or(g.pending_track.as_ref())
                {
                    let vibe = g.dj_set_vibe.clone();
                    rank_dj_set_candidates(anchor, resp.tracks, &g.queue, Some(&cache), &vibe)
                } else {
                    resp.tracks
                };
                let mut added = 0;
                for t in incoming {
                    let is_dup_queue = g.queue.iter().any(|e| tracks_are_canonical_duplicates(e, &t));
                    let is_dup_orig = g
                        .original_queue
                        .iter()
                        .any(|e| tracks_are_canonical_duplicates(e, &t));
                    let is_dup_cur = g
                        .snapshot
                        .current_track
                        .as_ref()
                        .or(g.pending_track.as_ref())
                        .is_some_and(|cur| tracks_are_canonical_duplicates(cur, &t));
                    if !is_dup_queue && !is_dup_orig && !is_dup_cur {
                        g.queue.push(t.clone());
                        g.original_queue.push(t);
                        added += 1;
                    }
                }
                g.radio_continuation = resp.next_continuation;
                if added > 0 {
                    if g.dj_set_mode
                        && let Some(cur_idx) = g.index
                    {
                        let vibe = g.dj_set_vibe.clone();
                        let mut rng = seed_entropy_u64();
                        curate_dj_set_tail(&mut g.queue, cur_idx, &vibe, &cache, &mut rng);
                    } else if g.shuffle
                        && g.transition_config.enabled
                        && matches!(
                            g.transition_config.mode,
                            TransitionMode::Automix | TransitionMode::DropMashup
                        )
                        && let Some(cur_idx) = g.index
                    {
                        reorder_tail_harmonically(&mut g.queue, cur_idx, &cache);
                    }
                    bump_queue_version(&mut g);
                    Some(g.snapshot.clone())
                } else {
                    None
                }
            };
            if let Some(snap) = maybe_snap {
                (on_event)(EngineEvent::StateChanged(Box::new(snap)));
                let cur_req = eng.playback_request_id.load(Ordering::SeqCst);
                if cur_req > 0 {
                    eng.pre_upgrade_upcoming_queue_async(cur_req);
                    if eng.state.lock().unwrap().dj_set_mode {
                        eng.prefetch_dj_set_upcoming_features_async(cur_req);
                    }
                }
            }
        });
    }
}

/// Computes a normalized `0.0..=1.0` perceptual track energy score combining:
/// 1. Cached `rms_map_v1` mean active RMS (4-bit `0..15` -> `0.0..1.0`)
/// 2. Loudness (`effective_track_gain_db` / ReplayGain / integrated LUFS: louder master -> higher energy)
/// 3. Timbral brightness (`spectral_centroid_hz`: brighter -> higher energy)
/// 4. Tempo (`bpm`: `60..160 BPM` -> `0.0..1.0`)
///
/// Gracefully falls back to `0.5` when no acoustic signals are available.
pub fn compute_track_energy_01(feat: &TrackAudioFeatures, rms_map: Option<&[u8]>) -> f32 {
    let mut sum = 0.0f32;
    let mut weight = 0.0f32;

    if let Some(bins) = rms_map
        && !bins.is_empty()
    {
        let mut active_sum = 0u64;
        let mut active_cnt = 0u64;
        for &b in bins {
            let (rms4, _) = unpack_rms_vocal_bin(b);
            if rms4 > 1 {
                active_sum += u64::from(rms4);
                active_cnt += 1;
            }
        }
        if active_cnt > 0 {
            let mean_rms = (active_sum as f32 / active_cnt as f32) / 15.0;
            sum += mean_rms.clamp(0.0, 1.0) * 0.35;
            weight += 0.35;
        }
    }

    if let Some(gain_db) = effective_track_gain_db(feat) {
        // ReplayGain (`-18 LUFS` ref): `-10 dB` -> `-8 LUFS` (loud banger), `0 dB` -> `-18 LUFS` (quiet)
        let est_lufs = -18.0 - gain_db;
        let loud_norm = ((est_lufs + 20.0) / 14.0).clamp(0.0, 1.0);
        sum += loud_norm * 0.30;
        weight += 0.30;
    }

    if let Some(centroid) = feat
        .spectral_centroid_hz
        .filter(|c| c.is_finite() && *c > 100.0)
    {
        let bright_norm = ((centroid - 700.0) / 2800.0).clamp(0.0, 1.0);
        sum += bright_norm * 0.20;
        weight += 0.20;
    }

    if feat.bpm.is_finite() && feat.bpm >= 45.0 {
        let bpm_norm = ((feat.bpm - 60.0) / 100.0).clamp(0.0, 1.0);
        sum += bpm_norm * 0.25;
        weight += 0.25;
    }

    if weight <= 0.0 {
        0.5
    } else {
        (sum / weight).clamp(0.0, 1.0)
    }
}

fn dj_track_acoustic_profile(
    track: &Track,
    cache: Option<&AppCache>,
) -> (f32, Option<f32>) {
    let mut feat = cache
        .and_then(|c| c.load_cached_audio_features(&track.id))
        .unwrap_or_default();
    if feat.bpm < 45.0
        && let Some(b) = track.bpm.filter(|&v| v >= 45.0)
    {
        feat.bpm = b;
    }
    if feat.gain_db.is_none() {
        feat.gain_db = track.gain_db;
    }
    if feat.camelot_key.is_none() {
        feat.camelot_key = track.camelot_key.clone();
    }
    let rms_map = cache.and_then(|c| c.load_rms_map(&track.id));
    let energy = compute_track_energy_01(&feat, rms_map.as_deref());
    (energy, feat.spectral_centroid_hz)
}

#[allow(clippy::too_many_arguments)]
fn score_dj_transition_5factor(
    prev: &Track,
    prev_energy: f32,
    prev_centroid: Option<f32>,
    cand: &Track,
    cand_energy: f32,
    cand_centroid: Option<f32>,
    recent_artists: &[String],
    vibe: &str,
    step_in_wave: usize,
) -> f32 {
    let prev_bpm = prev.bpm.unwrap_or(0.0);
    let cand_bpm = cand.bpm.unwrap_or(0.0);

    // 1. BPM Lock Compatibility (tuned to ±6% Beatmatch engine across 1x / 2x / 0.5x!)
    let bpm_term = match bpm_compatibility_distance(prev_bpm, cand_bpm) {
        Some(d) if d <= 0.04 => -0.42 + d * 0.2,
        Some(d) if d <= 0.06 => -0.28 + d * 0.2,
        Some(d) if d <= 0.08 => -0.10 + d * 0.2,
        Some(d) => {
            let min_abs_diff = [cand_bpm, cand_bpm * 2.0, cand_bpm * 0.5]
                .into_iter()
                .map(|b| (prev_bpm - b).abs())
                .fold(f32::INFINITY, f32::min);
            let jump_pen = if min_abs_diff > 25.0 { 0.45 } else { 0.0 };
            d * 1.45 + jump_pen
        }
        None => 0.16,
    };

    // 2. Camelot Harmonic Wheel
    let (harm_kind, _) =
        camelot_compatibility(prev.camelot_key.as_deref(), cand.camelot_key.as_deref());
    let harm_term: f32 = match harm_kind {
        "exact" => -0.48,
        "adjacent" => -0.38,
        "relative" => -0.32,
        "energy" => {
            if vibe == "energy_build" || vibe == "peak" {
                -0.24
            } else {
                -0.12
            }
        }
        "clash" => 0.52,
        _ => 0.0,
    };

    // 3. Vibe Arc & Energy/Timbre Continuity
    let vibe_term: f32 = match vibe {
        "energy_build" => {
            if (1..=6).contains(&step_in_wave) {
                let d_e = cand_energy - prev_energy;
                let energy_arc = if (0.02..=0.08).contains(&d_e) {
                    -0.18
                } else {
                    (d_e - 0.05).abs() * 0.48
                };
                let bpm_lift = if prev_bpm >= 45.0 && cand_bpm >= 45.0 {
                    let ratio = [cand_bpm, cand_bpm * 2.0, cand_bpm * 0.5]
                        .into_iter()
                        .map(|b| b / prev_bpm)
                        .min_by(|a, b| (a - 1.0).abs().total_cmp(&(b - 1.0).abs()))
                        .unwrap_or(1.0);
                    if (1.0..=1.05).contains(&ratio) {
                        -0.14
                    } else if ratio < 0.94 {
                        0.12
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                energy_arc + bpm_lift
            } else {
                // Steps 7..=9 & 0: smooth cool-down toward mid energy before next wave!
                let cool_target = (cand_energy - 0.48).abs() * 0.42;
                let cool_dir = if cand_energy > prev_energy + 0.06 {
                    0.16
                } else {
                    -0.06
                };
                cool_target + cool_dir
            }
        }
        "peak" => {
            let energy_score = (1.0 - cand_energy) * 0.45;
            let bpm_score = if cand_bpm >= 115.0 {
                -0.24
            } else if (58.0..=85.0).contains(&cand_bpm) {
                -0.12
            } else if cand_bpm >= 45.0 {
                0.14
            } else {
                0.0
            };
            energy_score + bpm_score
        }
        "chill" => {
            let energy_score = cand_energy * 0.45;
            let bpm_score = if (45.0..=112.0).contains(&cand_bpm) {
                -0.22
            } else if cand_bpm > 125.0 {
                0.22
            } else {
                0.0
            };
            let warm_bonus = cand_centroid
                .filter(|c| c.is_finite() && *c > 100.0)
                .map(|c| if c <= 1650.0 { -0.08 } else if c >= 2600.0 { 0.12 } else { 0.0 })
                .unwrap_or(0.0);
            energy_score + bpm_score + warm_bonus
        }
        _ => {
            // "smooth": minimal energy swings + avoid harsh timbral jumps
            let energy_swing = (cand_energy - prev_energy).abs() * 0.55;
            let spectral_pen = match (prev_centroid, cand_centroid) {
                (Some(pc), Some(cc)) if pc.is_finite() && cc.is_finite() && (pc - cc).abs() > 2000.0 => {
                    0.18
                }
                _ => 0.0,
            };
            energy_swing + spectral_pen
        }
    };

    // 4. Artist Diversity Cooldown (Last 3 Tracks: pos-1: +0.70, pos-2: +0.40, pos-3: +0.20)
    let cand_artist = cand.artist.trim().to_lowercase();
    let mut artist_pen = 0.0f32;
    if !cand_artist.is_empty() {
        for (dist_back, prev_artist) in recent_artists.iter().rev().take(3).enumerate() {
            if !prev_artist.is_empty() && prev_artist == &cand_artist {
                let pen = match dist_back {
                    0 => 0.70,
                    1 => 0.40,
                    _ => 0.20,
                };
                artist_pen = artist_pen.max(pen);
                break;
            }
        }
    }

    // 5. Spoken-Word / Podcast Filter: spoken-word tracks are non-musical, so they never receive
    //    BPM/Camelot/vibe bonuses and sink cleanly out of DJ sets (+1.50 heavy penalty)!
    if is_spoken_word_or_podcast(cand) {
        return 1.50
            + bpm_term.max(0.0)
            + harm_term.max(0.0)
            + vibe_term.max(0.0)
            + artist_pen;
    }

    bpm_term + harm_term + vibe_term + artist_pen
}

/// Full-Queue 5-Factor DJ-Set Curator:
/// Hydrates cached features into `queue[anchor_idx..]`, then for each upcoming slot `pos` scans up
/// to `LOOKAHEAD_WINDOW = 24` candidates and picks the lowest-cost transition combining:
/// 1. `±6%` Beatmatch BPM lock (1x / 2x / 0.5x)
/// 2. Camelot Harmonic Wheel compatibility
/// 3. Vibe Arc (`smooth`, `energy_build`, `peak`, `chill`) & energy/timbre continuity
/// 4. 3-track artist diversity cooldown
/// 5. Spoken-word / podcast auto-sink filter
pub fn curate_dj_set_tail(
    queue: &mut [Track],
    anchor_idx: usize,
    vibe: &str,
    cache: &AppCache,
    rng_state: &mut u64,
) {
    const LOOKAHEAD_WINDOW: usize = 24;
    if queue.len() <= anchor_idx + 2 {
        return;
    }
    let clean_vibe = sanitize_dj_set_vibe(vibe);
    hydrate_cached_features_into_tracks(&mut queue[anchor_idx..], cache);

    // Precompute acoustic profile (energy_01, spectral_centroid_hz) once per track in tail!
    let mut profiles: std::collections::HashMap<String, (f32, Option<f32>)> =
        std::collections::HashMap::with_capacity(queue.len().saturating_sub(anchor_idx));
    for t in &queue[anchor_idx..] {
        profiles
            .entry(t.id.clone())
            .or_insert_with(|| dj_track_acoustic_profile(t, Some(cache)));
    }

    for pos in (anchor_idx + 1)..(queue.len().saturating_sub(1)) {
        let prev = queue[pos - 1].clone();
        let (prev_energy, prev_centroid) = profiles.get(&prev.id).copied().unwrap_or((0.5, None));
        let recent_artists: Vec<String> = queue[pos.saturating_sub(3)..pos]
            .iter()
            .map(|t| t.artist.trim().to_lowercase())
            .collect();
        let step_in_wave = (pos - anchor_idx) % 10;

        let end = (pos + LOOKAHEAD_WINDOW).min(queue.len());
        let mut best_idx = pos;
        let mut best_score = f32::INFINITY;

        for (cand_idx, cand) in queue.iter().enumerate().take(end).skip(pos) {
            let (cand_energy, cand_centroid) =
                profiles.get(&cand.id).copied().unwrap_or((0.5, None));
            let base_score = score_dj_transition_5factor(
                &prev,
                prev_energy,
                prev_centroid,
                cand,
                cand_energy,
                cand_centroid,
                &recent_artists,
                &clean_vibe,
                step_in_wave,
            );
            let jitter = ((next_xorshift64(rng_state) & 0xFFFF) as f32 / 65535.0) * 0.025;
            let score = base_score + jitter;
            if score < best_score {
                best_score = score;
                best_idx = cand_idx;
            }
        }
        if best_idx != pos {
            queue.swap(pos, best_idx);
        }
    }
}

/// Endless DJ-Set Curator for incoming radio tracks: filters duplicates and ranks candidates using
/// the same 5-factor Vibe Arc scoring (BPM ±6% lock, Camelot Wheel, energy/vibe continuity, 3-track
/// artist cooldown, and spoken-word penalty).
pub fn rank_dj_set_candidates(
    anchor: &Track,
    mut candidates: Vec<Track>,
    existing_queue: &[Track],
    cache: Option<&AppCache>,
    vibe: &str,
) -> Vec<Track> {
    if let Some(c) = cache {
        hydrate_cached_features_into_tracks(&mut candidates, c);
    }
    let clean_vibe = sanitize_dj_set_vibe(vibe);
    let (anchor_energy, anchor_centroid) = dj_track_acoustic_profile(anchor, cache);

    let mut recent_artists: Vec<String> = existing_queue
        .iter()
        .rev()
        .take(3)
        .map(|t| t.artist.trim().to_lowercase())
        .collect();
    recent_artists.reverse();
    let anchor_artist = anchor.artist.trim().to_lowercase();
    if !anchor_artist.is_empty() && recent_artists.last() != Some(&anchor_artist) {
        recent_artists.push(anchor_artist);
        if recent_artists.len() > 3 {
            recent_artists.remove(0);
        }
    }

    let mut deduped: Vec<Track> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        if existing_queue
            .iter()
            .any(|e| tracks_are_canonical_duplicates(e, &cand))
            || deduped
                .iter()
                .any(|e| tracks_are_canonical_duplicates(e, &cand))
        {
            continue;
        }
        deduped.push(cand);
    }

    let step_in_wave = (existing_queue.len() % 10).max(1);
    let mut scored: Vec<(f32, Track)> = deduped
        .into_iter()
        .map(|cand| {
            let (cand_energy, cand_centroid) = dj_track_acoustic_profile(&cand, cache);
            let score = score_dj_transition_5factor(
                anchor,
                anchor_energy,
                anchor_centroid,
                &cand,
                cand_energy,
                cand_centroid,
                &recent_artists,
                &clean_vibe,
                step_in_wave,
            );
            (score, cand)
        })
        .collect();

    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    scored.into_iter().map(|(_, t)| t).collect()
}

fn sleep_timer_status_from_state(st: &SleepTimerState) -> SleepTimerStatus {
    match st {
        SleepTimerState::Off => SleepTimerStatus {
            mode: "off".to_string(),
            remaining_secs: 0,
        },
        SleepTimerState::EndOfTrack => SleepTimerStatus {
            mode: "end_of_track".to_string(),
            remaining_secs: 0,
        },
        SleepTimerState::Countdown { deadline } => SleepTimerStatus {
            mode: "timed".to_string(),
            remaining_secs: deadline.saturating_duration_since(Instant::now()).as_secs(),
        },
    }
}

fn random_usize(upper: usize) -> usize {
    if upper <= 1 {
        return 0;
    }
    let mut bytes = [0u8; 8];
    let val = if getrandom::getrandom(&mut bytes).is_ok() {
        u64::from_le_bytes(bytes)
    } else {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15)
    };
    (val as usize) % upper
}

fn next_xorshift64(state: &mut u64) -> u64 {
    *state ^= *state >> 12;
    *state ^= *state << 25;
    *state ^= *state >> 27;
    state.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

fn seed_entropy_u64() -> u64 {
    let mut seed_bytes = [0u8; 8];
    let mut rng_state: u64 = if getrandom::getrandom(&mut seed_bytes).is_ok() {
        u64::from_le_bytes(seed_bytes)
    } else {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15)
    };
    if rng_state == 0 {
        rng_state = 0x5851_f42d_4c95_7f2d;
    }
    rng_state
}

fn hydrate_cached_features_into_tracks(tracks: &mut [Track], cache: &AppCache) {
    for t in tracks.iter_mut() {
        if (t.bpm.is_none() || t.camelot_key.is_none() || t.gain_db.is_none())
            && let Some(feat) = cache.load_cached_audio_features(&t.id)
        {
            if t.bpm.is_none() && feat.bpm >= 45.0 {
                t.bpm = Some(feat.bpm);
            }
            if t.camelot_key.is_none() && feat.camelot_key.is_some() {
                t.camelot_key = feat.camelot_key;
            }
            if t.gain_db.is_none() && feat.gain_db.is_some() {
                t.gain_db = feat.gain_db;
            }
        }
    }
}

/// Applies a lightweight greedy sliding-window harmonic & BPM ordering pass over the next `6`
/// candidates at each step (with tiny RNG jitter so shuffles stay fresh and non-repetitive!).
/// Lower score is better: rewards BPM proximity (`<= 4%` across 1x/2x/0.5x) + Camelot harmony.
pub fn apply_harmonic_shuffle_window(tracks: &mut [Track], start_after_idx: usize, rng_state: &mut u64) {
    const LOOKAHEAD_WINDOW: usize = 6;
    if tracks.len() <= start_after_idx + 2 {
        return;
    }
    for pos in (start_after_idx + 1)..(tracks.len().saturating_sub(1)) {
        let prev_bpm = tracks[pos - 1].bpm.unwrap_or(0.0);
        let prev_key = tracks[pos - 1].camelot_key.clone();
        if prev_bpm < 45.0 && prev_key.is_none() {
            continue;
        }
        let end = (pos + LOOKAHEAD_WINDOW).min(tracks.len());
        let mut best_idx = pos;
        let mut best_score = f32::INFINITY;

        for (cand_idx, cand) in tracks.iter().enumerate().take(end).skip(pos) {
            let cand_bpm = cand.bpm.unwrap_or(0.0);
            let bpm_term = match bpm_compatibility_distance(prev_bpm, cand_bpm) {
                Some(d) if d <= 0.04 => d * 0.5 - 0.06,
                Some(d) if d <= 0.08 => d * 0.8 - 0.02,
                Some(d) => d.min(0.25),
                None => 0.075,
            };
            let (_, harm_pen) = camelot_compatibility(prev_key.as_deref(), cand.camelot_key.as_deref());
            // Subtle random jitter (`0.0..0.022`) keeps every shuffle fresh while preserving strong pairs!
            let jitter = ((next_xorshift64(rng_state) & 0xFFFF) as f32 / 65535.0) * 0.022;
            let score = bpm_term + harm_pen + jitter;
            if score < best_score {
                best_score = score;
                best_idx = cand_idx;
            }
        }
        if best_idx != pos {
            tracks.swap(pos, best_idx);
        }
    }
}

fn reorder_tail_harmonically(queue: &mut [Track], cur_idx: usize, cache: &AppCache) {
    if queue.len() <= cur_idx + 2 {
        return;
    }
    hydrate_cached_features_into_tracks(&mut queue[cur_idx..], cache);
    let mut rng = seed_entropy_u64();
    apply_harmonic_shuffle_window(queue, cur_idx, &mut rng);
}

/// Generates a deterministic Fisher-Yates shuffled queue using OS entropy (`getrandom`),
/// keeping `tracks[current_idx]` locked cleanly at index `0`, and when `smart_harmonic == true`
/// runs the 6-track greedy BPM + Camelot lookahead pass so Drop Mashup & Smart Automix stay in sync!
fn build_smart_shuffled_queue(
    tracks: &[Track],
    current_idx: usize,
    smart_harmonic: bool,
    cache: &AppCache,
) -> Vec<Track> {
    if tracks.len() <= 1 {
        return tracks.to_vec();
    }
    let idx = current_idx.min(tracks.len() - 1);
    let mut out = Vec::with_capacity(tracks.len());
    out.push(tracks[idx].clone());
    let mut rest: Vec<Track> = tracks
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != idx)
        .map(|(_, t)| t.clone())
        .collect();

    let mut rng_state = seed_entropy_u64();
    for i in (1..rest.len()).rev() {
        let rnd = next_xorshift64(&mut rng_state);
        let j = (rnd as usize) % (i + 1);
        rest.swap(i, j);
    }

    out.extend(rest);
    if smart_harmonic && out.len() > 2 {
        hydrate_cached_features_into_tracks(&mut out, cache);
        apply_harmonic_shuffle_window(&mut out, 0, &mut rng_state);
    }
    out
}

/// Computes normalized relative BPM distance across direct (1x), double-time (2x), and half-time (0.5x).
/// Returns `None` if either track lacks a valid BPM.
pub fn bpm_compatibility_distance(bpm_a: f32, bpm_b: f32) -> Option<f32> {
    if bpm_a < 45.0 || bpm_b < 45.0 {
        return None;
    }
    let best = [bpm_b, bpm_b * 2.0, bpm_b * 0.5]
        .into_iter()
        .map(|cand| ((bpm_a - cand) / bpm_a).abs())
        .fold(f32::INFINITY, f32::min);
    best.is_finite().then_some(best)
}

/// Returns `true` when a track looks like a podcast, interview, audiobook, or long spoken-word
/// episode (`>= 15 min` or matching spoken-word title/artist/album keywords), so Automix / Drop
/// Mashup automatically skips overlapping vocal blends in favor of a clean cut.
pub fn is_spoken_word_or_podcast(track: &Track) -> bool {
    if track.duration_secs >= 900 {
        return true;
    }
    let haystacks = [
        track.title.to_lowercase(),
        track.artist.to_lowercase(),
        track.album.as_deref().unwrap_or("").to_lowercase(),
    ];
    const SPOKEN_KEYWORDS: &[&str] = &[
        "podcast",
        "episode",
        "interview",
        "подкаст",
        "інтерв'ю",
        "інтерв’ю",
        "интервью",
        "audiobook",
        "аудіокнига",
        "аудиокнига",
        "ted talk",
    ];
    haystacks
        .iter()
        .any(|h| SPOKEN_KEYWORDS.iter().any(|kw| h.contains(kw)))
}

/// Scans the final 22 seconds of a compact 0.5s `rms_map` backwards to detect a sustained natural
/// quiet fade-out tail (`rms_4bit <= 4` for `>= 2.5s` = `>= 5` contiguous bins). Stops immediately
/// on any louder bin (`rms_4bit > 4`) so active vocals and guitar solos are NEVER chopped!
pub fn detect_rms_map_quiet_outro_secs(rms_map: &[u8], out_dur_secs: f64) -> Option<f64> {
    if !out_dur_secs.is_finite() || out_dur_secs < 30.0 || rms_map.len() < 20 {
        return None;
    }
    let end_bin = ((out_dur_secs / RMS_MAP_BIN_SECS).ceil() as usize).min(rms_map.len());
    if (end_bin as f64 * RMS_MAP_BIN_SECS) < out_dur_secs - 3.0 {
        return None;
    }
    let min_bin = ((out_dur_secs - 22.0).max(0.0) / RMS_MAP_BIN_SECS).floor() as usize;
    let mut quiet_tail_bins = 0usize;
    let mut idx = end_bin;
    while idx > min_bin {
        idx -= 1;
        let (rms_4bit, _) = unpack_rms_vocal_bin(rms_map[idx]);
        if rms_4bit <= 4 {
            quiet_tail_bins += 1;
        } else {
            break;
        }
    }
    // Require >= 2.5s (>= 5 contiguous 0.5s bins) of sustained quiet tail!
    if quiet_tail_bins < 5 {
        return None;
    }
    let fade_start = (end_bin - quiet_tail_bins) as f64 * RMS_MAP_BIN_SECS;
    if fade_start > 20.0 && fade_start < out_dur_secs - 1.0 {
        Some(fade_start)
    } else {
        None
    }
}

/// Scans the opening 0.5s bins of a cached `in_rms_map` to detect dead silence or a barely audible
/// lead-in (`rms_4bit <= 3`), stopping as soon as musical energy rises (`rms_4bit >= 5` for 2
/// consecutive bins, or `rms_4bit == 4` gentle entrance). Returns `Some(secs)` ONLY when `>= 1.5s`,
/// strictly clamped `<= 12.0s` AND strictly `< (in_first_vocal - 1.5s)` so loud guitar/drum intros
/// and opening vocals are NEVER clipped.
pub fn detect_rms_map_quiet_intro_secs(
    rms_map: &[u8],
    in_dur_secs: f64,
    in_first_vocal: Option<f64>,
) -> Option<f64> {
    if !in_dur_secs.is_finite() || in_dur_secs < 20.0 || rms_map.len() < 8 {
        return None;
    }
    let max_bins = ((12.5 / RMS_MAP_BIN_SECS).ceil() as usize).min(rms_map.len());
    let mut quiet_end_bin = 0usize;
    let mut loud_streak = 0usize;
    let mut in_quiet_prefix = true;
    for (idx, &packed) in rms_map.iter().enumerate().take(max_bins) {
        let (rms_4bit, _) = unpack_rms_vocal_bin(packed);
        if rms_4bit <= 3 && in_quiet_prefix {
            quiet_end_bin = idx + 1;
            loud_streak = 0;
        } else if rms_4bit >= 5 {
            loud_streak += 1;
            in_quiet_prefix = false;
            if loud_streak >= 2 {
                break;
            }
        } else {
            loud_streak = 0;
            in_quiet_prefix = false;
            if rms_4bit == 4 {
                break;
            }
        }
    }
    let mut secs = quiet_end_bin as f64 * RMS_MAP_BIN_SECS;
    if secs < 1.5 {
        return None;
    }
    secs = secs.min(12.0).min((in_dur_secs * 0.2).max(0.0));
    if let Some(fv) = in_first_vocal.filter(|v| v.is_finite()) {
        // Strictly `< in_first_vocal - 1.5s`
        let vocal_cap = ((fv - 1.51) * 10.0).floor() / 10.0;
        if vocal_cap < 1.5 {
            return None;
        }
        secs = secs.min(vocal_cap);
    }
    let rounded = (secs * 10.0).round() / 10.0;
    (rounded >= 1.5).then_some(rounded)
}

/// Scans cached `in_rms_map` (`0.5s` bins, 4-bit RMS `0..=15`) from `8.0s` (`bin 16`) up to
/// `min(55.0s, 35% of track duration)` to detect Track B's first major energy/beat drop:
/// returns the first bin `i` where the 2.0s post-drop average RMS (`i..i+4`) reaches `>= 9.5`
/// AND rises by `>= 3.2` above the 2.0s pre-drop average (`i-4..i`).
pub fn detect_rms_map_drop_secs(rms_map: &[u8], in_dur_secs: f64) -> Option<f64> {
    if !in_dur_secs.is_finite() || in_dur_secs < 30.0 || rms_map.len() < 24 {
        return None;
    }
    let start_bin = 16usize; // 8.0s
    let dur_cap_bin = ((in_dur_secs * 0.35) / RMS_MAP_BIN_SECS).floor() as usize;
    let end_bin = 110usize
        .min(dur_cap_bin)
        .min(rms_map.len().saturating_sub(4));
    if end_bin <= start_bin {
        return None;
    }

    for i in start_bin..end_bin {
        // Ensure bin `i` itself is already on the drop edge (never triggers 0.5s early on a quiet bin!)
        if unpack_rms_vocal_bin(rms_map[i]).0 < 9 {
            continue;
        }
        let mut prev_sum = 0u32;
        for &b in &rms_map[(i - 4)..i] {
            prev_sum += u32::from(unpack_rms_vocal_bin(b).0);
        }
        let mut post_sum = 0u32;
        for &b in &rms_map[i..(i + 4)] {
            post_sum += u32::from(unpack_rms_vocal_bin(b).0);
        }
        let prev_avg = f64::from(prev_sum) * 0.25;
        let post_avg = f64::from(post_sum) * 0.25;
        if post_avg >= 9.5 && (post_avg - prev_avg) >= 3.2 {
            return Some(i as f64 * RMS_MAP_BIN_SECS);
        }
    }
    None
}

/// Fallback vocal-end detector used ONLY when synced lyrics are unavailable: scans the final 35s
/// of `out_rms_map` backwards for 2 consecutive bins with strong vocal/lead-center energy
/// (`rms_4bit >= 6 && vocal_4bit >= 9`) so Automix avoids cutting active vocal phrases prematurely.
fn detect_rms_map_last_vocal_secs(rms_map: &[u8], out_dur_secs: f64) -> Option<f64> {
    if !out_dur_secs.is_finite() || out_dur_secs < 30.0 || rms_map.len() < 20 {
        return None;
    }
    let end_bin = ((out_dur_secs / RMS_MAP_BIN_SECS).ceil() as usize).min(rms_map.len());
    if (end_bin as f64 * RMS_MAP_BIN_SECS) < out_dur_secs - 3.0 {
        return None;
    }
    let min_bin = ((out_dur_secs - 35.0).max(0.0) / RMS_MAP_BIN_SECS).floor() as usize;
    let mut vocal_streak = 0usize;
    let mut idx = end_bin;
    while idx > min_bin {
        idx -= 1;
        let (rms_4bit, vocal_4bit) = unpack_rms_vocal_bin(rms_map[idx]);
        if rms_4bit >= 6 && vocal_4bit >= 9 {
            vocal_streak += 1;
            if vocal_streak >= 2 {
                // `idx + 2` is the exclusive end of the 2-bin vocal phrase
                let end_secs = ((idx + 2) as f64 * RMS_MAP_BIN_SECS).min(out_dur_secs);
                if end_secs > 10.0 {
                    return Some(end_secs);
                }
                return None;
            }
        } else {
            vocal_streak = 0;
        }
    }
    None
}

/// Computes a musical Spotify-style `AutomixCuePlan` supporting all 3 transition modes:
/// - `Crossfade`: pure equal-power S-curve over `cfg.duration_secs` (natural end / 0.0s entry)
/// - `Automix`: 4-archetype DJ blend (`harmonic_beatmatch`, `phrase_handoff`, `smart_clash_dip`,
///   `outro_tail_glide`) with `±6%` pitch-preserving BPM beatmatch, Bass-Swap EQ, and vocal/intro protection
/// - `DropMashup`: extended 8/12/16-bar (~12–22s) harmonic dual-track build-up + drop ride
///   with Camelot Wheel compatibility, ReplayGain matching, and clean opening-verse downbeat exit!
#[allow(clippy::too_many_arguments)]
pub fn compute_automix_cue_plan(
    out_track: &Track,
    out_dur_secs: f64,
    out_seg: &TrackSegments,
    out_lyrics: Option<&LyricsData>,
    out_feat: &TrackAudioFeatures,
    in_track: &Track,
    in_seg: &TrackSegments,
    in_lyrics: Option<&LyricsData>,
    in_feat: &TrackAudioFeatures,
    cfg: &TransitionConfig,
    same_album_gapless: bool,
    loudness_normalization: bool,
    out_rms_map: Option<&[u8]>,
    in_rms_map: Option<&[u8]>,
) -> AutomixCuePlan {
    let out_dur = if out_dur_secs > 1.0 {
        out_dur_secs
    } else {
        f64::from(out_track.duration_secs)
    };
    let in_dur = f64::from(in_track.duration_secs);
    let user_dur = f64::from(cfg.duration_secs).clamp(1.0, 12.0);
    let (harm_label, _) = camelot_compatibility(
        out_feat.camelot_key.as_deref(),
        in_feat.camelot_key.as_deref(),
    );
    let out_eff_gain = effective_track_gain_db(out_feat);
    let in_eff_gain = effective_track_gain_db(in_feat);
    let (in_norm_scale, _) = compute_loudness_norm(loudness_normalization, in_eff_gain);
    let out_last_vocal = out_lyrics
        .and_then(|l| l.synced.last())
        .filter(|line| line.time_secs.is_finite() && line.time_secs > 10.0 && line.time_secs < out_dur)
        .map(|line| {
            line.end_secs
                .filter(|&e| e.is_finite() && e > line.time_secs)
                .unwrap_or(line.time_secs + 3.0)
                .min(out_dur)
        })
        .or_else(|| {
            out_rms_map.and_then(|map| detect_rms_map_last_vocal_secs(map, out_dur))
        });
    let in_first_vocal = in_lyrics
        .and_then(|l| l.synced.first())
        .map(|line| line.time_secs)
        .filter(|&t| t.is_finite() && t > 1.0 && t < in_dur.max(60.0));
    let effective_outro_start = out_seg.outro_start_secs.or_else(|| {
        out_rms_map
            .and_then(|map| detect_rms_map_quiet_outro_secs(map, out_dur))
            .filter(|&o| out_last_vocal.is_none_or(|lv| o >= lv + 2.0))
    });

    // Loudness Matching (`in_gain_scale` from catalog ReplayGain or live `-16 LUFS` integrated RMS):
    let in_gain_scale = match (out_eff_gain, in_eff_gain) {
        (Some(out_db), Some(in_db)) => {
            let delta_db = (in_db - out_db).clamp(-6.0, 4.0);
            10.0f32.powf(delta_db / 20.0).clamp(0.72, 1.18)
        }
        _ => 1.0,
    };

    let spoken_word_skip =
        is_spoken_word_or_podcast(out_track) || is_spoken_word_or_podcast(in_track);

    // Same-Album Gapless or Spoken-Word / Podcast auto-skip:
    // pure 0.0s entry, natural track end, no BPM quantizing or vocal overlap.
    if same_album_gapless || spoken_word_skip {
        return AutomixCuePlan {
            out_track_id: out_track.id.clone(),
            in_track_id: in_track.id.clone(),
            mode: TransitionMode::Crossfade,
            out_bpm: out_feat.bpm,
            in_bpm: in_feat.bpm,
            out_camelot_key: out_feat.camelot_key.clone(),
            in_camelot_key: in_feat.camelot_key.clone(),
            harmonic_match: harm_label.to_string(),
            out_point_secs: out_dur,
            out_last_vocal_secs: out_last_vocal,
            in_point_secs: 0.0,
            in_first_vocal_secs: in_first_vocal,
            in_drop_secs: None,
            overlap_secs: if same_album_gapless { 0.0 } else { 0.4 },
            bars: 0,
            in_gain_scale: 1.0,
            in_norm_scale,
            tempo_ratio: 1.0,
            mashup_curve: cfg.mashup_curve.clone(),
            automix_style: String::new(),
            out_gain_db: out_eff_gain,
            in_gain_db: in_eff_gain,
        };
    }

    // ── Mode 1: Apple Music–Grade Adaptive Equal-Power Crossfade ──
    // Combines `-16 LUFS` Sound Check loudness alignment, Camelot harmonic & spectral-centroid
    // timbral compatibility, mid-band vocal clash protection, and vocal-safe SponsorBlock tail/intro trimming.
    if cfg.mode == TransitionMode::Crossfade {
        let out_point_secs = effective_outro_start
            .filter(|&o| o > 20.0 && o < out_dur - 1.0)
            .filter(|&o| out_last_vocal.is_none_or(|lv| o >= lv + 2.5))
            .unwrap_or(out_dur);

        let in_point_secs = if in_seg.intro_end_secs > 0.5
            && in_seg.intro_end_secs < in_dur.max(30.0) - 5.0
        {
            let clamped = in_seg.intro_end_secs.clamp(0.0, 6.0);
            if in_first_vocal.is_none_or(|fv| clamped < fv - 0.5) {
                clamped
            } else {
                0.0
            }
        } else {
            0.0
        };

        let harm_mult = match harm_label {
            "exact" | "adjacent" | "relative" => 1.05,
            "energy" => 0.92,
            "none" | "clash" => 0.58,
            _ => 0.90,
        };

        let mut overlap = user_dur * harm_mult;

        let mid_vocal_clash = out_feat.mid_band_ratio.unwrap_or(0.0) >= 0.58
            && in_feat.mid_band_ratio.unwrap_or(0.0) >= 0.58;
        let lyric_boundary_clash = out_last_vocal.is_some_and(|lv| out_dur - lv <= 4.5)
            && in_first_vocal.is_some_and(|fv| fv <= 3.5);
        if mid_vocal_clash || lyric_boundary_clash {
            overlap *= 0.62;
        }

        if let (Some(out_c), Some(in_c)) =
            (out_feat.spectral_centroid_hz, in_feat.spectral_centroid_hz)
            && (out_c - in_c).abs() > 1800.0
        {
            overlap *= 0.78;
        }

        let max_cap = user_dur.clamp(2.0, 12.0);
        let overlap_secs = ((overlap.clamp(1.8, max_cap)) * 10.0).round() / 10.0;

        return AutomixCuePlan {
            out_track_id: out_track.id.clone(),
            in_track_id: in_track.id.clone(),
            mode: TransitionMode::Crossfade,
            out_bpm: out_feat.bpm,
            in_bpm: in_feat.bpm,
            out_camelot_key: out_feat.camelot_key.clone(),
            in_camelot_key: in_feat.camelot_key.clone(),
            harmonic_match: harm_label.to_string(),
            out_point_secs,
            out_last_vocal_secs: out_last_vocal,
            in_point_secs,
            in_first_vocal_secs: in_first_vocal,
            in_drop_secs: None,
            overlap_secs,
            bars: 0,
            in_gain_scale,
            in_norm_scale,
            tempo_ratio: 1.0,
            mashup_curve: cfg.mashup_curve.clone(),
            automix_style: String::new(),
            out_gain_db: out_eff_gain,
            in_gain_db: in_eff_gain,
        };
    }

    let ref_bpm = if out_feat.bpm >= 55.0 && out_feat.bpm <= 210.0 {
        out_feat.bpm
    } else if in_feat.bpm >= 55.0 && in_feat.bpm <= 210.0 {
        in_feat.bpm
    } else {
        0.0
    };

    // ── Mode 3: Drop Mashup (Honors 8 / 12 / 16 Bars Gracefully + Harmonic Build-Up & Drop Ride!) ──
    if cfg.mode == TransitionMode::DropMashup {
        let bpm_diff = bpm_compatibility_distance(out_feat.bpm, in_feat.bpm);
        let target_bars = match cfg.mashup_bars {
            0..=9 => 8u32,
            10..=13 => 12u32,
            _ => 16u32,
        };
        let fallback_bar_secs = match target_bars {
            8 => 9.0,
            12 => 12.0,
            _ => 14.5,
        };

        let (overlap_secs, bars) = match bpm_diff {
            Some(d) if d <= 0.025 => {
                // Close/matched BPMs (<= 2.5%): honor full 8 / 12 / 16 bars cleanly inside 10..=18s!
                let bar_sec = 240.0 / f64::from(ref_bpm.max(60.0));
                let desired = (f64::from(target_bars) * bar_sec).clamp(10.0, 18.0);
                let snapped = [16u32, 12, 8, 6]
                    .into_iter()
                    .map(|b| (b, f64::from(b) * bar_sec))
                    .filter(|&(_, secs)| (10.0 - 0.35..=18.0 + 0.35).contains(&secs))
                    .min_by(|a, b| (a.1 - desired).abs().total_cmp(&(b.1 - desired).abs()));
                match snapped {
                    Some((b, secs)) => (secs.clamp(10.0, 18.0), b),
                    None => (desired, ((desired / bar_sec).round() as u32).clamp(6, 16)),
                }
            }
            Some(d) if d <= 0.065 => {
                // Moderate BPM delta (2.5%..6.5%): smooth 8.5..=12.0s (6–8 bars) before beats drift!
                let bar_sec = 240.0 / f64::from(ref_bpm.max(60.0));
                let desired = (f64::from(target_bars) * bar_sec).clamp(8.5, 12.0);
                let snapped = [8u32, 6, 4]
                    .into_iter()
                    .map(|b| (b, f64::from(b) * bar_sec))
                    .filter(|&(_, secs)| (8.5 - 0.35..=12.0 + 0.35).contains(&secs))
                    .min_by(|a, b| (a.1 - desired).abs().total_cmp(&(b.1 - desired).abs()));
                match snapped {
                    Some((b, secs)) => (secs.clamp(8.5, 12.0), b),
                    None => (desired, ((desired / bar_sec).round() as u32).clamp(4, 8)),
                }
            }
            Some(_) => {
                // Large BPM clash (> 6.5%): crisp 6.5..=9.0s hand-off without muddy drum clash!
                let bar_sec = 240.0 / f64::from(ref_bpm.max(60.0));
                let desired = (f64::from(target_bars) * bar_sec).clamp(6.5, 9.0);
                let snapped = [6u32, 4]
                    .into_iter()
                    .map(|b| (b, f64::from(b) * bar_sec))
                    .filter(|&(_, secs)| (6.5 - 0.35..=9.0 + 0.35).contains(&secs))
                    .min_by(|a, b| (a.1 - desired).abs().total_cmp(&(b.1 - desired).abs()));
                match snapped {
                    Some((b, secs)) => (secs.clamp(6.5, 9.0), b),
                    None => (desired, ((desired / bar_sec).round() as u32).clamp(4, 6)),
                }
            }
            None => {
                // One or both BPMs unknown (even after live estimation): honor user's 8/12/16 bar
                // preference gracefully (`9.0s / 12.0s / 14.5s`) instead of collapsing to 7.5s!
                if ref_bpm > 0.0 {
                    let bar_sec = 240.0 / f64::from(ref_bpm);
                    let snapped = [12u32, 8, 6, 4]
                        .into_iter()
                        .map(|b| (b, f64::from(b) * bar_sec))
                        .filter(|&(_, secs)| (8.0..=15.5).contains(&secs))
                        .min_by(|a, b| {
                            (a.1 - fallback_bar_secs)
                                .abs()
                                .total_cmp(&(b.1 - fallback_bar_secs).abs())
                        });
                    match snapped {
                        Some((b, secs)) => (secs.clamp(8.0, 15.5), b),
                        None => (fallback_bar_secs, target_bars),
                    }
                } else {
                    (fallback_bar_secs, target_bars)
                }
            }
        };

        // Exit Point on Deck A: trim early ONLY on explicit SponsorBlock outro OR verified quiet RMS tail
        // (never chop active vocals or guitar solos!).
        let mut out_point = out_dur;
        if let Some(sb_outro) = effective_outro_start
            && sb_outro > 25.0
            && sb_outro < out_dur - 1.0
        {
            out_point = sb_outro;
        }
        let min_out = (out_dur - 22.0).max(overlap_secs + 4.0).min(out_dur);
        out_point = out_point.clamp(min_out, out_dur);

        // Safe artifact-free WSOLA tempo lock (`0.955..=1.045`, ±4.5%) across 1x / 2x / 0.5x!
        let tempo_ratio = if out_feat.bpm >= 55.0 && in_feat.bpm >= 55.0 {
            let best_ratio = [in_feat.bpm, in_feat.bpm * 2.0, in_feat.bpm * 0.5]
                .into_iter()
                .map(|cand| out_feat.bpm / cand)
                .min_by(|a, b| (a - 1.0).abs().total_cmp(&(b - 1.0).abs()))
                .unwrap_or(1.0);
            if (0.94..=1.06).contains(&best_ratio) {
                best_ratio.clamp(0.955, 1.045)
            } else {
                1.0
            }
        } else {
            1.0
        };

        let in_drop_secs = in_rms_map.and_then(|m| detect_rms_map_drop_secs(m, in_dur));

        // Entry Point on Deck B: preserve iconic musical intros & avoid DASH keyframe seek drift!
        // Skip dead silence via SponsorBlock (`0.5..=12.0s`) or cached `in_rms_map` quiet intro detection.
        let base_in = if in_seg.intro_end_secs > 0.5 && in_seg.intro_end_secs <= 12.0 {
            in_seg.intro_end_secs
        } else {
            in_rms_map
                .and_then(|m| detect_rms_map_quiet_intro_secs(m, in_dur, in_first_vocal))
                .unwrap_or(0.0)
        };
        let mut in_point = base_in;
        let on_beat_bias = cfg.mashup_entry_bias.eq_ignore_ascii_case("on_beat");
        if on_beat_bias {
            if let Some(drop_secs) = in_drop_secs
                && (10.0..=55.0).contains(&drop_secs)
            {
                // Tempo-adjusted anchor point alignment: accounts for Deck B's playbackRate so its
                // REAL DROP lands on the exact cut beat (~70% of overlap) even when tempo_ratio != 1.0!
                let effective_pre_drop = (overlap_secs * 0.70) * f64::from(tempo_ratio);
                let raw_in = (drop_secs - effective_pre_drop).max(base_in);
                in_point = if ref_bpm > 0.0 && raw_in > base_in + 0.25 {
                    let bar_sec = 240.0 / f64::from(ref_bpm);
                    let bars_in = (raw_in / bar_sec).round().max(1.0);
                    (bars_in * bar_sec).max(base_in)
                } else {
                    raw_in
                };
            } else if let Some(first_vocal) = in_first_vocal
                && first_vocal > 24.0
                && first_vocal <= 64.0
            {
                // Only trim long dead/silent intros (> 24s before first vocal) on `on_beat`, snapped cleanly to bars!
                let lead = overlap_secs.clamp(8.0, 14.0);
                let raw_in = (first_vocal - lead).max(base_in);
                in_point = if ref_bpm > 0.0 {
                    let bar_sec = 240.0 / f64::from(ref_bpm);
                    let bars_in = (raw_in / bar_sec).round().max(1.0);
                    (bars_in * bar_sec).max(base_in)
                } else {
                    raw_in
                };
            }
        }
        let max_safe_in = if in_dur > 24.0 {
            (in_dur * 0.25).min(32.0)
        } else {
            0.0
        };
        in_point = in_point.clamp(0.0, max_safe_in);

        return AutomixCuePlan {
            out_track_id: out_track.id.clone(),
            in_track_id: in_track.id.clone(),
            mode: TransitionMode::DropMashup,
            out_bpm: out_feat.bpm,
            in_bpm: in_feat.bpm,
            out_camelot_key: out_feat.camelot_key.clone(),
            in_camelot_key: in_feat.camelot_key.clone(),
            harmonic_match: harm_label.to_string(),
            out_point_secs: out_point,
            out_last_vocal_secs: out_last_vocal,
            in_point_secs: in_point,
            in_first_vocal_secs: in_first_vocal,
            in_drop_secs,
            overlap_secs,
            bars,
            in_gain_scale,
            in_norm_scale,
            tempo_ratio,
            mashup_curve: cfg.mashup_curve.clone(),
            automix_style: String::new(),
            out_gain_db: out_feat.gain_db,
            in_gain_db: in_feat.gain_db,
        };
    }

    // ── Mode 2: Spotify-Grade Smart Automix (4 Archetypes + ±6% Tempo Lock + Bass-Swap EQ) ──
    // 1. Entry Point (`in_point_secs` on Deck B): prefer SponsorBlock non-music intro (`0.5..=12.0s`),
    //    falling back to `detect_rms_map_quiet_intro_secs` — strictly `< in_first_vocal - 1.5s` so
    //    iconic musical intros and opening vocals are NEVER clipped!
    let in_point = if in_seg.intro_end_secs > 0.5
        && in_seg.intro_end_secs <= 12.0
        && in_first_vocal.is_none_or(|fv| in_seg.intro_end_secs < fv - 1.5)
    {
        in_seg.intro_end_secs
    } else {
        in_rms_map
            .and_then(|map| detect_rms_map_quiet_intro_secs(map, in_dur, in_first_vocal))
            .unwrap_or(0.0)
    };

    // 2. Smart Outro Detection (NEVER chop active vocals or guitar solos!):
    //    Trim `out_point` ONLY from vocal-safe SponsorBlock `outro_start_secs` or verified sustained
    //    quiet tail (`rms_4bit <= 4` for `>= 2.5s`) in cached `rms_map_v1`.
    let vocal_safe_outro = effective_outro_start
        .filter(|&o| o > 20.0 && o < out_dur - 1.0)
        .filter(|&o| out_last_vocal.is_none_or(|lv| o >= lv + 2.0));
    let mut out_point = vocal_safe_outro.unwrap_or(out_dur);

    // 3. Acoustic & Harmonic Signals for 4-Archetype Spotify Automix Selection:
    let bpm_diff = bpm_compatibility_distance(out_feat.bpm, in_feat.bpm);
    let mid_vocal_clash = out_feat.mid_band_ratio.unwrap_or(0.0) >= 0.58
        && in_feat.mid_band_ratio.unwrap_or(0.0) >= 0.58;
    let lyric_boundary_clash = out_last_vocal.is_some_and(|lv| out_point - lv <= 4.0)
        && in_first_vocal.is_some_and(|fv| (fv - in_point) <= 3.0);
    let key_compatible = matches!(harm_label, "exact" | "adjacent" | "relative");
    let key_clash = matches!(harm_label, "clash" | "none");
    let has_quiet_outro = vocal_safe_outro.is_some()
        || out_last_vocal.is_some_and(|lv| out_point - lv >= 7.0);

    // Safe continuous artifact-free WSOLA tempo lock (`0.955..=1.045`, ±4.5%) across 1x / 2x / 0.5x!
    let compute_tempo_lock = || -> f32 {
        if out_feat.bpm >= 55.0 && in_feat.bpm >= 55.0 {
            let best_ratio = [in_feat.bpm, in_feat.bpm * 2.0, in_feat.bpm * 0.5]
                .into_iter()
                .map(|cand| out_feat.bpm / cand)
                .min_by(|a, b| (a - 1.0).abs().total_cmp(&(b - 1.0).abs()))
                .unwrap_or(1.0);
            if (0.94..=1.06).contains(&best_ratio) {
                best_ratio.clamp(0.955, 1.045)
            } else {
                1.0
            }
        } else {
            1.0
        }
    };

    let (automix_style, overlap_secs, bars, tempo_ratio) =
        if key_clash || bpm_diff.is_some_and(|d| d > 0.08) || lyric_boundary_clash {
            // Archetype 1: `"smart_clash_dip"` (2.2..=3.4s, tempo_ratio = 1.0)
            // Crisp punchy Spotify-style phrase dip preventing dissonant key/tempo/vocal trainwrecks!
            let dip_secs = ((user_dur * 0.42).clamp(2.2, 3.4) * 10.0).round() / 10.0;
            ("smart_clash_dip", dip_secs, 0u32, 1.0f32)
        } else if key_compatible && bpm_diff.is_some_and(|d| d <= 0.06) && !mid_vocal_clash {
            // Archetype 2: `"harmonic_beatmatch"` (6 or 8 bars, clamped 6.5..=11.5s, ±6% tempo lock)
            let bar_sec = 240.0 / f64::from(ref_bpm.max(60.0));
            let target_sec = user_dur.clamp(7.5, 11.0);
            let snapped = [6u32, 8u32]
                .into_iter()
                .map(|b| (b, f64::from(b) * bar_sec))
                .filter(|&(_, secs)| (6.5 - 0.35..=11.5 + 0.35).contains(&secs))
                .min_by(|a, b| {
                    (a.1 - target_sec)
                        .abs()
                        .total_cmp(&(b.1 - target_sec).abs())
                });
            let (secs, b) = match snapped {
                Some((b, s)) => (s.clamp(6.5, 11.5), b),
                None => {
                    // Fallback for very slow/fast tempos where neither 6 nor 8 bars falls in 6.5..=11.5s
                    let fb = [4u32, 6u32, 8u32]
                        .into_iter()
                        .map(|b| (b, f64::from(b) * bar_sec))
                        .min_by(|a, b| {
                            (a.1 - target_sec)
                                .abs()
                                .total_cmp(&(b.1 - target_sec).abs())
                        })
                        .unwrap_or((6, target_sec));
                    (fb.1.clamp(6.5, 11.5), fb.0)
                }
            };
            ("harmonic_beatmatch", secs, b, compute_tempo_lock())
        } else if has_quiet_outro {
            // Archetype 3: `"outro_tail_glide"` (4.0..=6.5s, tempo-locked if bpm_diff <= 0.06)
            let (secs, b) = if ref_bpm > 0.0 {
                let bar_sec = 240.0 / f64::from(ref_bpm);
                let target_sec = user_dur.clamp(4.0, 6.5);
                let snapped = [2u32, 4u32]
                    .into_iter()
                    .map(|b| (b, f64::from(b) * bar_sec))
                    .filter(|&(_, s)| (4.0 - 0.25..=6.5 + 0.25).contains(&s))
                    .min_by(|a, b| {
                        (a.1 - target_sec)
                            .abs()
                            .total_cmp(&(b.1 - target_sec).abs())
                    });
                match snapped {
                    Some((b, s)) => (s.clamp(4.0, 6.5), b),
                    None => (target_sec, 0),
                }
            } else {
                (user_dur.clamp(4.0, 6.5), 0)
            };
            let tr = if bpm_diff.is_some_and(|d| d <= 0.06) {
                compute_tempo_lock()
            } else {
                1.0
            };
            ("outro_tail_glide", secs, b, tr)
        } else {
            // Archetype 4: `"phrase_handoff"` (4 bars if BPM known, clamped 4.5..=8.0s; *0.78 on mid_vocal_clash)
            let (mut secs, b) = if ref_bpm > 0.0 {
                let bar_sec = 240.0 / f64::from(ref_bpm);
                let four_bars = 4.0 * bar_sec;
                if (4.5 - 0.35..=8.0 + 0.35).contains(&four_bars) {
                    (four_bars.clamp(4.5, 8.0), 4u32)
                } else {
                    let target_sec = user_dur.clamp(4.5, 8.0);
                    let snapped = [2u32, 4u32, 6u32]
                        .into_iter()
                        .map(|b| (b, f64::from(b) * bar_sec))
                        .filter(|&(_, s)| (4.5 - 0.35..=8.0 + 0.35).contains(&s))
                        .min_by(|a, b| {
                            (a.1 - target_sec)
                                .abs()
                                .total_cmp(&(b.1 - target_sec).abs())
                        });
                    match snapped {
                        Some((b, s)) => (s.clamp(4.5, 8.0), b),
                        None => (target_sec, 0),
                    }
                }
            } else {
                (user_dur.clamp(4.5, 8.0), 0)
            };
            if mid_vocal_clash {
                secs = ((secs * 0.78).clamp(3.2, 6.5) * 10.0).round() / 10.0;
            }
            let tr = if bpm_diff.is_some_and(|d| d <= 0.06) {
                compute_tempo_lock()
            } else {
                1.0
            };
            ("phrase_handoff", secs, b, tr)
        };

    let min_out_amx = (out_dur - 22.0).max(overlap_secs + 1.0).min(out_dur);
    out_point = out_point.clamp(min_out_amx, out_dur);

    AutomixCuePlan {
        out_track_id: out_track.id.clone(),
        in_track_id: in_track.id.clone(),
        mode: TransitionMode::Automix,
        out_bpm: out_feat.bpm,
        in_bpm: in_feat.bpm,
        out_camelot_key: out_feat.camelot_key.clone(),
        in_camelot_key: in_feat.camelot_key.clone(),
        harmonic_match: harm_label.to_string(),
        out_point_secs: out_point,
        out_last_vocal_secs: out_last_vocal,
        in_point_secs: in_point,
        in_first_vocal_secs: in_first_vocal,
        in_drop_secs: None,
        overlap_secs,
        bars,
        in_gain_scale,
        in_norm_scale,
        tempo_ratio,
        mashup_curve: cfg.mashup_curve.clone(),
        automix_style: automix_style.to_string(),
        out_gain_db: out_eff_gain,
        in_gain_db: in_eff_gain,
    }
}

fn compute_next_index(g: &QueueState) -> Option<usize> {
    let cur = g.index?;
    let len = g.queue.len();
    if len == 0 {
        return None;
    }
    if g.repeat == RepeatMode::One {
        return Some(cur);
    }
    if cur + 1 < len {
        Some(cur + 1)
    } else if g.repeat == RepeatMode::All {
        Some(0)
    } else {
        None
    }
}

fn tracks_share_album(a: &Track, b: &Track) -> bool {
    if let (Some(id_a), Some(id_b)) = (&a.album_id, &b.album_id)
        && !id_a.is_empty()
        && id_a == id_b
    {
        return true;
    }
    if let (Some(alb_a), Some(alb_b)) = (&a.album, &b.album)
        && !alb_a.is_empty()
        && alb_a.eq_ignore_ascii_case(alb_b)
        && a.artist.eq_ignore_ascii_case(&b.artist)
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::default_ambient_rgb;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn dummy_track(id: &str, dur: u32) -> Track {
        Track {
            id: id.to_string(),
            title: format!("Track {id}"),
            artist: "Artist".to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: dur,
            artwork_url: String::new(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        }
    }

    #[tokio::test]
    async fn deck_promotion_mints_new_request_id_resets_position_and_clears_blending() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-engine-test-{uniq}"));
        let cache = Arc::new(AppCache::open(&dir).expect("cache"));
        let ytm = Arc::new(YtmService::new(Arc::clone(&cache)).expect("ytm"));

        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let ev_sink = Arc::clone(&events);

        let engine = AudioEngine::start(
            ytm,
            cache,
            tokio::runtime::Handle::current(),
            0.85,
            TransitionConfig::default(),
            false,
            RepeatMode::Off,
            1.0,
            move |ev| {
                ev_sink.lock().unwrap().push(ev);
            },
        );

        engine.play_queue(vec![dummy_track("A", 180), dummy_track("B", 210)], 0);
        engine.on_deck_active(1, 180.0, "A".to_string());
        engine.on_deck_progress(1, 176.0, 180.0, true, false, true, 0.5, "A".to_string());
        assert!(engine.snapshot().transition_active);

        let promoted_req = engine
            .on_deck_promoted(1, "B", 4.2, 210.0, "B".to_string())
            .expect("Deck B promotion must succeed");
        assert_eq!(promoted_req, 2);

        let snap = engine.snapshot();
        assert_eq!(snap.request_id, 2);
        assert_eq!(snap.current_track.as_ref().unwrap().id, "B");
        assert!(!snap.transition_active, "Blending must clear immediately on promotion");
        assert_eq!(snap.transition_progress, 0.0);
        assert!((snap.position_secs - 4.2).abs() < 0.01);
        assert_eq!(snap.duration_secs, 210.0);

        // Subsequent progress ticks on req_id 2 must be accepted cleanly!
        engine.on_deck_progress(2, 5.0, 210.0, true, false, false, 0.0, "B".to_string());
        assert!((engine.snapshot().position_secs - 5.0).abs() < 0.01);

        // Stale tick from req_id 1 must be ignored!
        engine.on_deck_progress(1, 180.0, 180.0, true, false, true, 1.0, "A".to_string());
        assert!((engine.snapshot().position_secs - 5.0).abs() < 0.01);
        assert!(!engine.snapshot().transition_active);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn automix_cue_planner_quantizes_bars_aligns_vocals_and_matches_loudness() {
        let out_t = dummy_track("OUT", 220);
        let in_t = dummy_track("IN", 200);
        let out_seg = TrackSegments {
            video_id: "OUT".to_string(),
            intro_end_secs: 0.0,
            outro_start_secs: Some(206.0),
            ..Default::default()
        };
        let in_seg = TrackSegments {
            video_id: "IN".to_string(),
            intro_end_secs: 4.2,
            outro_start_secs: None,
            ..Default::default()
        };
        let out_lyrics = LyricsData {
            track_id: "OUT".to_string(),
            synced: vec![crate::models::LyricLine {
                time_secs: 192.0,
                end_secs: None,
                text: "Final chorus line".to_string(),
                words: Vec::new(),
            }],
            plain: None,
            source: "Synced".to_string(),
            estimated: false,
            intro_offset_applied: false,
        };
        let in_lyrics = LyricsData {
            track_id: "IN".to_string(),
            synced: vec![crate::models::LyricLine {
                time_secs: 10.5,
                end_secs: None,
                text: "Opening verse".to_string(),
                words: Vec::new(),
            }],
            plain: None,
            source: "Synced".to_string(),
            estimated: false,
            intro_offset_applied: false,
        };
        let out_feat = TrackAudioFeatures {
            video_id: "OUT".to_string(),
            bpm: 124.0,
            gain_db: Some(-6.0),
            camelot_key: Some("12A".to_string()),
            ..Default::default()
        };
        let in_feat = TrackAudioFeatures {
            video_id: "IN".to_string(),
            bpm: 126.0,
            gain_db: Some(-10.0),
            camelot_key: Some("12A".to_string()),
            ..Default::default()
        };
        let cfg = TransitionConfig {
            enabled: true,
            mode: TransitionMode::Automix,
            duration_secs: 6.5,
            preserve_album_gapless: true,
            ..Default::default()
        };

        let plan = compute_automix_cue_plan(
            &out_t,
            220.0,
            &out_seg,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        // Exact Camelot match (12A -> 12A) + close BPM (124 -> 126, 1.6%) -> "harmonic_beatmatch" (6 bars, 11.5s)
        assert_eq!(plan.automix_style, "harmonic_beatmatch");
        assert_eq!(plan.bars, 6);
        assert!((6.5..=11.5).contains(&plan.overlap_secs), "overlap={}", plan.overlap_secs);
        assert!(plan.out_point_secs <= 206.0 && plan.out_point_secs > 195.0);
        // `end_secs: None` uses conservative `time_secs + 3.0 = 195.0s` vocal end protection
        assert_eq!(plan.out_last_vocal_secs, Some(195.0));
        assert!(plan.in_point_secs >= 4.2 && plan.in_point_secs <= 10.2);
        // Incoming track is 4 dB louder (-10 vs -6) -> attenuated cleanly (< 0.85)
        assert!(plan.in_gain_scale < 0.85 && plan.in_gain_scale >= 0.72);
        // 124 / 126 = 0.984 (within ±6% safe tempo window!)
        assert!((plan.tempo_ratio - (124.0 / 126.0)).abs() < 0.002);
        assert_eq!(plan.harmonic_match, "exact");

        // Without SponsorBlock outro, Smart Automix MUST NOT blindly chop active guitar solos at last_vocal+5s!
        let no_sb_out = TrackSegments {
            video_id: "OUT".to_string(),
            intro_end_secs: 0.0,
            outro_start_secs: None,
            ..Default::default()
        };
        let solo_plan = compute_automix_cue_plan(
            &out_t,
            220.0,
            &no_sb_out,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(solo_plan.out_point_secs, 220.0);
        assert_eq!(solo_plan.out_last_vocal_secs, Some(195.0));

        // With cached `rms_map_v1` showing a sustained 8-second quiet fade-out tail (212..220s, rms_4bit <= 4),
        // Automix refines `out_point_secs` to ~212.0s; with a loud guitar solo at the end, it keeps 220.0s!
        let mut quiet_tail_map = vec![(11u8 << 4) | 8u8; 440]; // 220s at 0.5s/bin
        for slot in &mut quiet_tail_map[424..440] {
            *slot = (2u8 << 4) | 1u8; // last 8 seconds quiet fade-out tail
        }
        let rms_outro_plan = compute_automix_cue_plan(
            &out_t,
            220.0,
            &no_sb_out,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &in_feat,
            &cfg,
            false,
            true,
            Some(&quiet_tail_map),
            None,
        );
        assert!(
            (rms_outro_plan.out_point_secs - 212.0).abs() < 0.5,
            "Expected RMS quiet-tail outro around 212.0s, got {}",
            rms_outro_plan.out_point_secs
        );
        let loud_solo_map = vec![(11u8 << 4) | 3u8; 440]; // loud guitar solo right to the end
        let loud_solo_plan = compute_automix_cue_plan(
            &out_t,
            220.0,
            &no_sb_out,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &in_feat,
            &cfg,
            false,
            true,
            Some(&loud_solo_map),
            None,
        );
        assert_eq!(loud_solo_plan.out_point_secs, 220.0);

        // Adaptive Equal-Power Crossfade trims SponsorBlock non-music intro cleanly when before opening vocal,
        // keeps bars = 0 & tempo_ratio = 1.0, and preserves pure 0.0s gapless on same-album tracks.
        let xf_cfg = TransitionConfig {
            mode: TransitionMode::Crossfade,
            ..cfg.clone()
        };
        let xf_plan = compute_automix_cue_plan(
            &out_t,
            220.0,
            &out_seg,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &in_feat,
            &xf_cfg,
            false,
            true,
            None,
            None,
        );
        assert!((xf_plan.in_point_secs - 4.2).abs() < 0.01);
        assert!((xf_plan.out_point_secs - 206.0).abs() < 0.01);
        assert_eq!(xf_plan.bars, 0);
        assert_eq!(xf_plan.tempo_ratio, 1.0);

        let album_plan = compute_automix_cue_plan(
            &out_t,
            220.0,
            &out_seg,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &in_feat,
            &xf_cfg,
            true,
            true,
            None,
            None,
        );
        assert_eq!(album_plan.in_point_secs, 0.0);
        assert_eq!(album_plan.out_point_secs, 220.0);
        assert_eq!(album_plan.overlap_secs, 0.0);
    }

    #[test]
    fn drop_mashup_cue_planner_builds_extended_harmonic_overlap_and_loudness_norm() {
        // Post Malone - Take What You Want [140 bpm | 12A] -> Linkin Park - Faint [135 bpm | 12A]
        let out_t = dummy_track("TWYW", 229);
        let in_t = dummy_track("FAINT", 162);
        let out_seg = TrackSegments {
            video_id: "TWYW".to_string(),
            intro_end_secs: 0.0,
            outro_start_secs: None,
            ..Default::default()
        };
        let in_seg = TrackSegments {
            video_id: "FAINT".to_string(),
            intro_end_secs: 0.5,
            outro_start_secs: None,
            ..Default::default()
        };
        let out_lyrics = LyricsData {
            track_id: "TWYW".to_string(),
            synced: vec![crate::models::LyricLine {
                time_secs: 214.0,
                end_secs: None,
                text: "Take what you want from me".to_string(),
                words: Vec::new(),
            }],
            plain: None,
            source: "Synced".to_string(),
            estimated: false,
            intro_offset_applied: false,
        };
        let in_lyrics = LyricsData {
            track_id: "FAINT".to_string(),
            synced: vec![crate::models::LyricLine {
                time_secs: 20.4,
                end_secs: None,
                text: "I am a little bit of loneliness".to_string(),
                words: Vec::new(),
            }],
            plain: None,
            source: "Synced".to_string(),
            estimated: false,
            intro_offset_applied: false,
        };
        let out_feat = TrackAudioFeatures {
            video_id: "TWYW".to_string(),
            bpm: 140.0,
            gain_db: Some(-6.0),
            camelot_key: Some("12A".to_string()),
            ..Default::default()
        };
        let in_feat = TrackAudioFeatures {
            video_id: "FAINT".to_string(),
            bpm: 135.0,
            gain_db: Some(-6.6),
            camelot_key: Some("12A".to_string()),
            ..Default::default()
        };
        let cfg = TransitionConfig {
            enabled: true,
            mode: TransitionMode::DropMashup,
            duration_secs: 5.0,
            preserve_album_gapless: true,
            mashup_bars: 12,
            mashup_entry_bias: "early_intro".to_string(),
            mashup_curve: "drop_mashup".to_string(),
            ..Default::default()
        };

        let plan = compute_automix_cue_plan(
            &out_t,
            229.0,
            &out_seg,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );

        assert_eq!(plan.mode, TransitionMode::DropMashup);
        assert_eq!(plan.harmonic_match, "exact");
        assert_eq!(plan.out_camelot_key.as_deref(), Some("12A"));
        assert_eq!(plan.in_camelot_key.as_deref(), Some("12A"));
        // 140 vs 135 BPM (~3.57% diff -> moderate delta): capped cleanly inside 8.5..=12.0s (4–8 bars)
        // so build-up rides smoothly into the drop before beats drift out of phase!
        assert!((8.5..=12.0).contains(&plan.overlap_secs), "overlap_secs={}", plan.overlap_secs);
        assert!((4..=8).contains(&plan.bars), "bars={}", plan.bars);
        // `early_intro` preserves 0.0s intro cleanly (NEVER arbitrarily chops at 6.7s!)
        assert_eq!(plan.in_point_secs, 0.0);
        assert!(plan.in_first_vocal_secs.is_some());
        // 140 / 135 = 1.037 (within safe ±6% tempo lock!)
        assert!((plan.tempo_ratio - (140.0 / 135.0)).abs() < 0.005);

        // Closely matched BPMs (<= 2.5% delta, e.g. 140 -> 140 BPM) honor full 8 / 12 / 16 bars inside 10..=18s!
        let close_in_feat = TrackAudioFeatures {
            video_id: "FAINT".to_string(),
            bpm: 140.0,
            gain_db: Some(-6.6),
            camelot_key: Some("12A".to_string()),
            ..Default::default()
        };
        let close_plan = compute_automix_cue_plan(
            &out_t,
            229.0,
            &out_seg,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &close_in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert!(
            (10.0..=18.0).contains(&close_plan.overlap_secs),
            "close overlap={}",
            close_plan.overlap_secs
        );
        assert_eq!(close_plan.in_point_secs, 0.0);

        // Clashing BPMs (> 6.5% delta) stay strictly within 6.5..=9.0s crisp hand-off!
        let clash_in_feat = TrackAudioFeatures {
            video_id: "FAINT".to_string(),
            bpm: 100.0,
            gain_db: Some(-6.6),
            camelot_key: Some("5B".to_string()),
            ..Default::default()
        };
        let clash_plan = compute_automix_cue_plan(
            &out_t,
            229.0,
            &out_seg,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &clash_in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert!(
            (6.5..=9.0).contains(&clash_plan.overlap_secs),
            "clash overlap={}",
            clash_plan.overlap_secs
        );

        // Unknown BPM gracefully honors user's 8 / 12 / 16 bar preference (9.0s / 12.0s / 14.5s) instead of 7.5s!
        let zero_feat = TrackAudioFeatures {
            video_id: "UNK".to_string(),
            bpm: 0.0,
            gain_db: None,
            camelot_key: None,
            ..Default::default()
        };
        for (req_bars, expect_secs) in [(8u32, 9.0f64), (12, 12.0), (16, 14.5)] {
            let b_cfg = TransitionConfig {
                mashup_bars: req_bars,
                ..cfg.clone()
            };
            let unk_plan = compute_automix_cue_plan(
                &out_t,
                229.0,
                &out_seg,
                Some(&out_lyrics),
                &zero_feat,
                &in_t,
                &in_seg,
                Some(&in_lyrics),
                &zero_feat,
                &b_cfg,
                false,
                true,
                None,
                None,
            );
            assert!(
                (unk_plan.overlap_secs - expect_secs).abs() < 0.01,
                "req_bars={req_bars} expected {expect_secs}s, got {}",
                unk_plan.overlap_secs
            );
        }

        // Explicit SponsorBlock non-music intro silence (e.g. 4.0s) is respected cleanly
        let sb_in_seg = TrackSegments {
            video_id: "FAINT".to_string(),
            intro_end_secs: 4.0,
            outro_start_secs: None,
            ..Default::default()
        };
        let sb_plan = compute_automix_cue_plan(
            &out_t,
            229.0,
            &out_seg,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &sb_in_seg,
            Some(&in_lyrics),
            &in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert!((sb_plan.in_point_secs - 4.0).abs() < 0.01);

        // Gentle `-14 LUFS` Loudness Normalization clamping check (`0.71..=1.15`, `-3.0..=1.2 dB`)
        let (loud_scale, loud_db) = compute_loudness_norm(true, Some(-11.0));
        assert!((loud_scale - 0.71).abs() < 0.02, "got loud_scale={loud_scale}");
        assert!((loud_db.unwrap() - (-3.0)).abs() < 0.05);

        let (mid_scale, mid_db) = compute_loudness_norm(true, Some(-6.0));
        assert!((mid_db.unwrap() - (-2.0)).abs() < 0.05);
        assert!(mid_scale > 0.77 && mid_scale < 0.82, "got mid_scale={mid_scale}");

        let (quiet_scale, quiet_db) = compute_loudness_norm(true, Some(1.0));
        assert!((quiet_scale - 1.15).abs() < 0.01);
        assert!((quiet_db.unwrap() - 1.2).abs() < 0.05);

        let (off_scale, off_db) = compute_loudness_norm(false, Some(-10.0));
        assert_eq!(off_scale, 1.0);
        assert!(off_db.is_none());
    }

    #[test]
    fn rms_map_recorder_handles_trailing_leading_empty_and_overrun_bins_without_panicking() {
        // 1. Unfilled trailing bins (`end == len`) — regression test for index-out-of-bounds panic!
        let mut trailing_bins = vec![0x86, 0x86, 0xA8, 0, 0];
        let trailing_filled = vec![true, true, true, false, false];
        RmsMapRecorder::interpolate_gaps(&mut trailing_bins, &trailing_filled);
        assert_eq!(trailing_bins[3], 0xA8);
        assert_eq!(trailing_bins[4], 0xA8);

        // 2. Unfilled leading bins (`start == 0`)
        let mut leading_bins = vec![0, 0, 0x64, 0x86];
        let leading_filled = vec![false, false, true, true];
        RmsMapRecorder::interpolate_gaps(&mut leading_bins, &leading_filled);
        assert_eq!(leading_bins[0], 0x64);
        assert_eq!(leading_bins[1], 0x64);

        // 3. All-unfilled slice & mismatched `filled.len() != bins.len()`
        let mut empty_bins = vec![0u8; 6];
        let empty_filled = vec![false; 4];
        RmsMapRecorder::interpolate_gaps(&mut empty_bins, &empty_filled);
        assert_eq!(empty_bins, vec![0u8; 6]);

        // 4. `try_early_flush` at 80% with unfilled trailing bins AND `position_secs > duration_secs`
        let mut rec = RmsMapRecorder::new("trk_bounds".to_string(), 150.5); // 301 bins!
        // Fill bins 0..241 (80.06% of 301), leaving trailing bins 241..301 unfilled!
        let mut flushed = None;
        for b in 0..242 {
            rec.record(b as f64 * 0.5, 0x97);
            if flushed.is_none() {
                flushed = rec.try_early_flush();
            }
        }
        let (tid, out_bins) = flushed.expect("Must flush cleanly at >= 80% with unfilled trailing bins");
        assert_eq!(tid, "trk_bounds");
        assert_eq!(out_bins.len(), 301);
        assert_eq!(*out_bins.last().unwrap(), 0x97);

        // 5. `position_secs > duration_secs` grows cleanly and `finalize_if_eligible` never panics!
        let mut rec2 = RmsMapRecorder::new("trk_overrun".to_string(), 15.0); // 30 bins
        for b in 0..24 {
            rec2.record(b as f64 * 0.5, 0x85);
        }
        // Position slightly beyond initial duration (e.g. 17.2s -> bin 34)
        rec2.record(17.2, 0xA6);
        let (tid2, out2) = rec2
            .finalize_if_eligible()
            .expect("Must finalize cleanly when position_secs exceeds initial duration_secs");
        assert_eq!(tid2, "trk_overrun");
        assert_eq!(out2.len(), 35);
        assert_eq!(out2[34], 0xA6);
    }

    #[test]
    fn adaptive_equal_power_crossfade_handles_harmony_vocals_timbre_tail_and_soundcheck() {
        let out_t = dummy_track("CF_OUT", 200);
        let in_t = dummy_track("CF_IN", 200);
        let cfg = TransitionConfig {
            enabled: true,
            mode: TransitionMode::Crossfade,
            duration_secs: 8.0,
            preserve_album_gapless: true,
            ..Default::default()
        };
        let out_lyrics = LyricsData {
            track_id: "CF_OUT".into(),
            synced: vec![crate::models::LyricLine {
                time_secs: 185.0,
                end_secs: None,
                text: "Last vocal line".into(),
                words: vec![],
            }],
            plain: None,
            source: "lrclib".into(),
            estimated: false,
            intro_offset_applied: false,
        };
        let in_lyrics = LyricsData {
            track_id: "CF_IN".into(),
            synced: vec![crate::models::LyricLine {
                time_secs: 5.5,
                end_secs: None,
                text: "Opening verse".into(),
                words: vec![],
            }],
            plain: None,
            source: "lrclib".into(),
            estimated: false,
            intro_offset_applied: false,
        };

        // 1. Compatible harmony + SponsorBlock intro/outro cleanly outside vocal boundaries + Sound Check RMS fallback.
        let out_seg = TrackSegments {
            intro_end_secs: 0.0,
            outro_start_secs: Some(191.0), // >= 185.0 + 2.5 -> allowed!
            ..Default::default()
        };
        let in_seg = TrackSegments {
            intro_end_secs: 4.0, // < 5.5 - 0.5 -> allowed!
            ..Default::default()
        };
        let out_feat = TrackAudioFeatures {
            bpm: 120.0,
            camelot_key: Some("8A".into()),
            gain_db: None,
            integrated_rms_db: Some(-14.0), // effective gain_db = -4.0 -> -2.0 dB at -16 LUFS
            spectral_centroid_hz: Some(1400.0),
            mid_band_ratio: Some(0.42),
            ..Default::default()
        };
        let in_feat = TrackAudioFeatures {
            bpm: 122.0,
            camelot_key: Some("9A".into()), // adjacent -> 1.05x
            gain_db: None,
            integrated_rms_db: Some(-18.0), // effective gain_db = 0.0 -> +2.0 dB -> clamped +1.22 dB
            spectral_centroid_hz: Some(1650.0),
            mid_band_ratio: Some(0.38),
            ..Default::default()
        };
        let smooth = compute_automix_cue_plan(
            &out_t,
            200.0,
            &out_seg,
            Some(&out_lyrics),
            &out_feat,
            &in_t,
            &in_seg,
            Some(&in_lyrics),
            &in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(smooth.mode, TransitionMode::Crossfade);
        assert!((smooth.out_point_secs - 191.0).abs() < 0.01);
        assert!((smooth.in_point_secs - 4.0).abs() < 0.01);
        assert!(
            (smooth.overlap_secs - 8.0).abs() < 0.05,
            "Harmonic compatible crossfade should keep full user overlap (~8.0s), got {}",
            smooth.overlap_secs
        );
        assert!(
            smooth.in_norm_scale > 1.10 && smooth.in_gain_scale > 1.10,
            "Quieter incoming track should receive positive Sound Check & relative alignment: norm={} gain={}",
            smooth.in_norm_scale,
            smooth.in_gain_scale
        );

        // 2. Harmonic clash + dense vocal mid-band + large timbral jump + vocal-unsafe intro/outro -> tight blend & no vocal clip!
        let clash_out_seg = TrackSegments {
            outro_start_secs: Some(186.0), // < 185.0 + 2.5 -> MUST reject to protect last vocal!
            ..Default::default()
        };
        let clash_in_seg = TrackSegments {
            intro_end_secs: 5.2, // >= 5.5 - 0.5 -> MUST reject to protect opening vocal!
            ..Default::default()
        };
        let clash_out_feat = TrackAudioFeatures {
            camelot_key: Some("1A".into()),
            spectral_centroid_hz: Some(900.0),
            mid_band_ratio: Some(0.68),
            ..Default::default()
        };
        let clash_in_feat = TrackAudioFeatures {
            camelot_key: Some("6B".into()), // clash -> 0.58x
            spectral_centroid_hz: Some(3600.0), // delta > 1800 Hz -> 0.78x
            mid_band_ratio: Some(0.65), // dense vocals -> 0.62x
            ..Default::default()
        };
        let tight = compute_automix_cue_plan(
            &out_t,
            200.0,
            &clash_out_seg,
            Some(&out_lyrics),
            &clash_out_feat,
            &in_t,
            &clash_in_seg,
            Some(&in_lyrics),
            &clash_in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert!((tight.out_point_secs - 200.0).abs() < 0.01);
        assert!((tight.in_point_secs - 0.0).abs() < 0.01);
        assert!(
            tight.overlap_secs <= 3.0 && tight.overlap_secs >= 1.8,
            "Clashing harmony + vocals + timbre must tighten crossfade cleanly, got {}",
            tight.overlap_secs
        );

        // 3. Verify quintic smootherstep trigonometric Equal-Power curve invariant: gOut^2 + gIn^2 == 1.0 everywhere!
        for step in 0..=100 {
            let t = step as f64 / 100.0;
            let s = t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
            let g_out = (s * std::f64::consts::FRAC_PI_2).cos();
            let g_in = (s * std::f64::consts::FRAC_PI_2).sin();
            let power_sum = g_out * g_out + g_in * g_in;
            assert!(
                (power_sum - 1.0).abs() < 1e-12,
                "Equal-power invariant failed at t={t}: sum={power_sum}"
            );
        }

        // 4. Verify Sound Check anti-poisoning guards: default LiveAudioCue is -60.0 dBFS (never 0.0!)
        // and unmeasured/poisoned 0.0 dBFS cues are NEVER persisted or applied by Sound Check.
        let def_cue = LiveAudioCue::default();
        assert_eq!(def_cue.rms_db, -60.0);
        assert_eq!(def_cue.body_rms_db, -60.0);
        assert_eq!(def_cue.integrated_rms_db, -60.0);
        assert!(!is_valid_live_acoustic_cue(&def_cue));

        let poisoned_cue = LiveAudioCue {
            available: true,
            rms_db: -60.0,
            integrated_rms_db: 0.0,
            spectral_centroid_hz: 0.0,
            mid_band_ratio: 0.0,
            ..Default::default()
        };
        assert!(!is_valid_live_acoustic_cue(&poisoned_cue));

        let genuine_cue = LiveAudioCue {
            available: true,
            rms_db: -14.5,
            body_rms_db: -14.2,
            integrated_rms_db: -14.2,
            spectral_centroid_hz: 1_480.0,
            mid_band_ratio: 0.56,
            ..Default::default()
        };
        assert!(is_valid_live_acoustic_cue(&genuine_cue));

        let poisoned_feat = TrackAudioFeatures {
            gain_db: None,
            integrated_rms_db: Some(0.0),
            ..Default::default()
        };
        assert_eq!(effective_track_gain_db(&poisoned_feat), None);
        let (safe_scale, safe_db) =
            compute_loudness_norm(true, effective_track_gain_db(&poisoned_feat));
        assert_eq!(safe_scale, 1.0);
        assert!(safe_db.is_none());
    }

    #[test]
    fn smart_harmonic_shuffle_pairs_compatible_bpm_and_camelot_keys() {
        let mk = |id: &str, bpm: f32, key: &str| {
            let mut t = dummy_track(id, 180);
            t.bpm = Some(bpm);
            t.camelot_key = Some(key.to_string());
            t
        };
        let mut queue = vec![
            mk("START", 140.0, "12A"),
            mk("CLASH1", 92.0, "5B"),
            mk("CLASH2", 104.0, "7B"),
            mk("MATCH1", 138.0, "12A"), // <= 1.5% BPM & exact key!
            mk("CLASH3", 88.0, "4B"),
            mk("MATCH2", 140.0, "11A"), // exact BPM & adjacent key!
            mk("CLASH4", 96.0, "6B"),
        ];
        let mut rng = 0x1234_5678_9abc_def0u64;
        apply_harmonic_shuffle_window(&mut queue, 0, &mut rng);

        // Active track stays pinned at index 0; index 1 MUST pick one of the 138-140 BPM harmonic matches!
        assert_eq!(queue[0].id, "START");
        assert!(
            queue[1].id == "MATCH1" || queue[1].id == "MATCH2",
            "Expected harmonic/BPM match right after START, got {} ({:?} BPM, {:?})",
            queue[1].id,
            queue[1].bpm,
            queue[1].camelot_key
        );
        assert!(
            queue[2].id == "MATCH1" || queue[2].id == "MATCH2",
            "Expected second harmonic/BPM match chained at index 2, got {}",
            queue[2].id
        );
        // All 7 tracks preserved with zero loss or duplication.
        assert_eq!(queue.len(), 7);
    }

    #[tokio::test]
    async fn reorder_queue_preserves_active_track_and_replans_when_next_changes() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-reorder-test-{uniq}"));
        let cache = Arc::new(AppCache::open(&dir).expect("cache"));
        let ytm = Arc::new(YtmService::new(Arc::clone(&cache)).expect("ytm"));

        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let ev_sink = Arc::clone(&events);

        let engine = AudioEngine::start(
            ytm,
            cache,
            tokio::runtime::Handle::current(),
            0.85,
            TransitionConfig::default(),
            false,
            RepeatMode::Off,
            1.0,
            move |ev| {
                ev_sink.lock().unwrap().push(ev);
            },
        );

        let tracks = vec![
            dummy_track("A", 180),
            dummy_track("B", 180),
            dummy_track("C", 180),
            dummy_track("D", 180),
            dummy_track("E", 180),
        ];
        engine.play_queue(tracks, 1); // Active track: "B" at index 1; next is "C" at index 2
        engine.on_deck_active(1, 180.0, "A".to_string());
        events.lock().unwrap().clear();

        // 1. Move "E" (4) -> index 3 (after next track "C"): next track stays "C", NO ClearStandby!
        engine.reorder_queue(4, 3);
        let s1 = engine.snapshot();
        assert_eq!(s1.queue_index, Some(1));
        assert_eq!(s1.current_track.as_ref().unwrap().id, "B");
        assert_eq!(
            s1.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["A", "B", "C", "E", "D"]
        );
        let cleared_1 = events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, EngineEvent::DeckCommand(DeckCommand::ClearStandby)));
        assert!(!cleared_1, "Moving behind next track must not clear standby");

        // 2. Move "D" (4) -> index 2 (new immediate next track!): MUST emit ClearStandby!
        events.lock().unwrap().clear();
        engine.reorder_queue(4, 2);
        let s2 = engine.snapshot();
        assert_eq!(s2.queue_index, Some(1));
        assert_eq!(s2.current_track.as_ref().unwrap().id, "B");
        assert_eq!(
            s2.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["A", "B", "D", "C", "E"]
        );
        let cleared_2 = events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, EngineEvent::DeckCommand(DeckCommand::ClearStandby)));
        assert!(cleared_2, "Changing immediate next track must clear standby");

        // 3. Move "A" (0) -> index 3 (across active index 1): active "B" shifts cleanly to index 0!
        engine.reorder_queue(0, 3);
        let s3 = engine.snapshot();
        assert_eq!(s3.queue_index, Some(0));
        assert_eq!(s3.queue[0].id, "B");
        assert_eq!(s3.current_track.as_ref().unwrap().id, "B");

        // 4. Move active track "B" (0) -> index 2: active index follows "B" to 2 without restarting!
        events.lock().unwrap().clear();
        engine.reorder_queue(0, 2);
        let s4 = engine.snapshot();
        assert_eq!(s4.queue_index, Some(2));
        assert_eq!(s4.queue[2].id, "B");
        let reloaded = events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, EngineEvent::DeckCommand(DeckCommand::LoadTrack { .. })));
        assert!(!reloaded, "Reordering must NEVER reload/restart the active track");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn deterministic_shuffle_preserves_active_track_and_history() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-shuffle-test-{uniq}"));
        let cache = Arc::new(AppCache::open(&dir).expect("cache"));
        let ytm = Arc::new(YtmService::new(Arc::clone(&cache)).expect("ytm"));

        let engine = AudioEngine::start(
            ytm,
            cache,
            tokio::runtime::Handle::current(),
            0.85,
            TransitionConfig::default(),
            false,
            RepeatMode::Off,
            1.0,
            |_| {},
        );

        let tracks = vec![
            dummy_track("T0", 180),
            dummy_track("T1", 180),
            dummy_track("T2", 180),
            dummy_track("T3", 180),
            dummy_track("T4", 180),
        ];
        engine.play_queue(tracks, 2); // Start on T2
        assert_eq!(engine.snapshot().queue_index, Some(2));

        // Toggle Shuffle ON -> T2 moves cleanly to index 0, remaining 4 tracks shuffled deterministically
        assert!(engine.toggle_shuffle());
        let snap_on = engine.snapshot();
        assert_eq!(snap_on.queue_index, Some(0));
        assert_eq!(snap_on.queue[0].id, "T2");
        let expected_next = snap_on.queue[1].id.clone();

        // Next goes deterministically to queue[1], Previous goes right back to T2!
        engine.next_track();
        assert_eq!(engine.snapshot().queue_index, Some(1));
        assert_eq!(engine.snapshot().loading_track.as_ref().unwrap().id, expected_next);
        engine.previous_track();
        assert_eq!(engine.snapshot().queue_index, Some(0));
        assert_eq!(engine.snapshot().loading_track.as_ref().unwrap().id, "T2");

        // Toggle Shuffle OFF -> restores original order [T0..T4] with T2 back at index 2!
        assert!(!engine.toggle_shuffle());
        let snap_off = engine.snapshot();
        assert_eq!(snap_off.queue_index, Some(2));
        assert_eq!(
            snap_off.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["T0", "T1", "T2", "T3", "T4"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn queue_version_management_progress_split_and_sleep_timer_eot() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-qmgmt-test-{uniq}"));
        let cache = Arc::new(AppCache::open(&dir).expect("cache"));
        let ytm = Arc::new(YtmService::new(Arc::clone(&cache)).expect("ytm"));

        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let ev_sink = Arc::clone(&events);

        let engine = AudioEngine::start(
            ytm,
            Arc::clone(&cache),
            tokio::runtime::Handle::current(),
            0.85,
            TransitionConfig::default(),
            false,
            RepeatMode::Off,
            1.0,
            move |ev| ev_sink.lock().unwrap().push(ev),
        );

        let tracks = vec![
            dummy_track("A", 180),
            dummy_track("B", 190),
            dummy_track("C", 200),
            dummy_track("D", 210),
        ];
        engine.play_queue(tracks.clone(), 0);
        engine.on_deck_active(1, 180.0, "A".to_string());
        let v1 = engine.snapshot().queue_version;

        // Progress tick while playing must emit EngineEvent::Progress (NOT StateChanged)!
        events.lock().unwrap().clear();
        engine.on_deck_progress(1, 12.5, 180.0, true, false, false, 0.0, "A".to_string());
        {
            let evs = events.lock().unwrap();
            assert!(
                evs.iter().any(|e| matches!(e, EngineEvent::Progress(_))),
                "on_deck_progress must emit lightweight EngineEvent::Progress"
            );
            assert!(
                !evs.iter().any(|e| matches!(e, EngineEvent::StateChanged(_))),
                "steady progress tick must NOT emit full-queue StateChanged"
            );
        }

        // Remove index 2 ("C") bumps queue_version and keeps active track A playing.
        engine.remove_from_queue(2);
        let snap_after_rem = engine.snapshot();
        assert!(snap_after_rem.queue_version > v1);
        assert_eq!(
            snap_after_rem.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["A", "B", "D"]
        );

        // Clear queue keeps ONLY active track A and bumps queue_version.
        let v2 = snap_after_rem.queue_version;
        engine.clear_queue();
        let snap_after_clear = engine.snapshot();
        assert!(snap_after_clear.queue_version > v2);
        assert_eq!(snap_after_clear.queue.len(), 1);
        assert_eq!(snap_after_clear.queue[0].id, "A");

        // play_queue_shuffled enables shuffle, preserves original_queue in SQLite!
        engine.play_queue_shuffled(tracks);
        assert!(engine.snapshot().shuffle);
        let persisted = cache.load_playback_session().expect("persisted session");
        assert_eq!(persisted.original_queue.len(), 4);

        // Sleep Timer "end_of_track" pauses on track end instead of advancing!
        let st = engine.set_sleep_timer("end_of_track");
        assert_eq!(st.mode, "end_of_track");
        let cur_req = engine.snapshot().request_id;
        engine.on_deck_active(cur_req.max(2), 180.0, "A".to_string());
        let active_req = engine.snapshot().request_id;
        let idx_before = engine.snapshot().queue_index;
        engine.on_deck_ended(active_req);
        assert_eq!(engine.snapshot().queue_index, idx_before);
        assert!(!engine.snapshot().is_playing);
        assert_eq!(engine.sleep_timer_status().mode, "off");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn playback_rate_persists_and_propagates_to_load_track() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-speed-test-{uniq}"));
        let cache = Arc::new(AppCache::open(&dir).expect("cache"));
        let ytm = Arc::new(YtmService::new(Arc::clone(&cache)).expect("ytm"));

        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let ev_sink = Arc::clone(&events);

        let engine = AudioEngine::start(
            ytm,
            Arc::clone(&cache),
            tokio::runtime::Handle::current(),
            0.85,
            TransitionConfig::default(),
            false,
            RepeatMode::Off,
            1.0,
            move |ev| ev_sink.lock().unwrap().push(ev),
        );

        let applied = engine.set_playback_rate(1.26);
        assert!((applied - 1.25).abs() < 0.001);
        assert!((engine.snapshot().playback_rate - 1.25).abs() < 0.001);
        cache.flush_and_checkpoint();
        assert!((cache.load_settings().playback_rate - 1.25).abs() < 0.001);

        {
            let evs = events.lock().unwrap();
            assert!(evs.iter().any(|e| matches!(
                e,
                EngineEvent::DeckCommand(DeckCommand::SetPlaybackRate { rate }) if (*rate - 1.25).abs() < 0.001
            )));
        }

        events.lock().unwrap().clear();
        engine.play_queue(vec![dummy_track("SPD1", 180)], 0);
        {
            let evs = events.lock().unwrap();
            assert!(evs.iter().any(|e| matches!(
                e,
                EngineEvent::DeckCommand(DeckCommand::LoadTrack { playback_rate, .. }) if (*playback_rate - 1.25).abs() < 0.001
            )));
        }

        let slow = engine.set_playback_rate(0.71);
        assert!((slow - 0.75).abs() < 0.001);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn podcast_and_spoken_word_tracks_auto_skip_automix_overlap() {
        let mut music = dummy_track("M1", 210);
        music.title = "Blinding Lights".to_string();
        music.artist = "The Weeknd".to_string();

        let mut pod_by_title = dummy_track("P1", 420);
        pod_by_title.title = "Tech Podcast Episode 42".to_string();
        pod_by_title.artist = "Host".to_string();

        let mut pod_by_len = dummy_track("P2", 1800);
        pod_by_len.title = "Deep Dive Session".to_string();

        let mut pod_ua = dummy_track("P3", 300);
        pod_ua.title = "Ексклюзивне інтерв'ю з гуртом".to_string();

        assert!(!is_spoken_word_or_podcast(&music));
        assert!(is_spoken_word_or_podcast(&pod_by_title));
        assert!(is_spoken_word_or_podcast(&pod_by_len));
        assert!(is_spoken_word_or_podcast(&pod_ua));

        let cfg = TransitionConfig {
            enabled: true,
            mode: TransitionMode::DropMashup,
            duration_secs: 8.0,
            preserve_album_gapless: true,
            mashup_bars: 12,
            mashup_entry_bias: "early_intro".to_string(),
            mashup_curve: "drop_mashup".to_string(),
            ..Default::default()
        };
        let feat = TrackAudioFeatures {
            video_id: "M1".to_string(),
            bpm: 124.0,
            gain_db: Some(-7.0),
            camelot_key: Some("8A".to_string()),
            ..Default::default()
        };
        let seg = TrackSegments::default();
        let plan = compute_automix_cue_plan(
            &music,
            210.0,
            &seg,
            None,
            &feat,
            &pod_by_title,
            &seg,
            None,
            &feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(plan.mode, TransitionMode::Crossfade);
        assert!(plan.overlap_secs <= 0.45);
        assert_eq!(plan.bars, 0);
        assert_eq!(plan.in_point_secs, 0.0);
    }

    #[test]
    fn spotify_automix_four_archetypes_rms_intro_end_secs_and_tempo_lock() {
        let out_t = dummy_track("AMX_OUT", 210);
        let in_t = dummy_track("AMX_IN", 200);
        let empty_seg = TrackSegments::default();
        let cfg = TransitionConfig {
            enabled: true,
            mode: TransitionMode::Automix,
            duration_secs: 7.0,
            preserve_album_gapless: true,
            automix_bass_swap: true,
            ..Default::default()
        };

        // 1. `harmonic_beatmatch`: compatible Camelot key + BPM within ±6% (including 2x/0.5x!) + no vocal clash
        let hb_out = TrackAudioFeatures {
            bpm: 128.0,
            camelot_key: Some("8A".into()),
            mid_band_ratio: Some(0.42),
            ..Default::default()
        };
        let hb_in = TrackAudioFeatures {
            bpm: 122.0, // 128/122 = 1.0492 (within ±6%!)
            camelot_key: Some("9A".into()), // adjacent
            mid_band_ratio: Some(0.40),
            ..Default::default()
        };
        let hb_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            None,
            &hb_out,
            &in_t,
            &empty_seg,
            None,
            &hb_in,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(hb_plan.automix_style, "harmonic_beatmatch");
        assert!((6.5..=11.5).contains(&hb_plan.overlap_secs), "hb overlap={}", hb_plan.overlap_secs);
        assert!(hb_plan.bars == 6 || hb_plan.bars == 8, "hb bars={}", hb_plan.bars);
        // Clamped to artifact-free WSOLA range `0.955..=1.045` (128/122 = 1.0492 -> 1.045)
        assert!((hb_plan.tempo_ratio - 1.045).abs() < 0.002, "hb ratio={}", hb_plan.tempo_ratio);

        // Verify half-time / double-time ±6% tempo lock (128 BPM -> 62 BPM * 2 = 124 -> ratio 1.0323)
        let half_in = TrackAudioFeatures {
            bpm: 62.0,
            camelot_key: Some("8B".into()), // relative major
            ..Default::default()
        };
        let half_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            None,
            &hb_out,
            &in_t,
            &empty_seg,
            None,
            &half_in,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(half_plan.automix_style, "harmonic_beatmatch");
        assert!((half_plan.tempo_ratio - (128.0 / 124.0)).abs() < 0.002);

        // 2. `smart_clash_dip`: key clash OR >8% BPM jump OR lyric boundary clash -> 2.2..=3.4s, tempo_ratio = 1.0
        let clash_in = TrackAudioFeatures {
            bpm: 128.0,
            camelot_key: Some("2B".into()), // clash with 8A!
            ..Default::default()
        };
        let clash_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            None,
            &hb_out,
            &in_t,
            &empty_seg,
            None,
            &clash_in,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(clash_plan.automix_style, "smart_clash_dip");
        assert!((2.2..=3.4).contains(&clash_plan.overlap_secs), "clash overlap={}", clash_plan.overlap_secs);
        assert_eq!(clash_plan.bars, 0);
        assert_eq!(clash_plan.tempo_ratio, 1.0);

        let bpm_clash_in = TrackAudioFeatures {
            bpm: 100.0, // > 8% jump from 128
            camelot_key: Some("8A".into()),
            ..Default::default()
        };
        let bpm_clash_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            None,
            &hb_out,
            &in_t,
            &empty_seg,
            None,
            &bpm_clash_in,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(bpm_clash_plan.automix_style, "smart_clash_dip");
        assert_eq!(bpm_clash_plan.tempo_ratio, 1.0);

        // 3. `outro_tail_glide`: verified fading outro / long instrumental tail when not harmonic_beatmatch
        let tail_out_feat = TrackAudioFeatures {
            bpm: 120.0,
            camelot_key: None, // unknown key -> not harmonic_beatmatch, not key_clash
            ..Default::default()
        };
        let tail_in_feat = TrackAudioFeatures {
            bpm: 122.0,
            camelot_key: None,
            ..Default::default()
        };
        let tail_out_lyrics = LyricsData {
            track_id: "AMX_OUT".into(),
            synced: vec![crate::models::LyricLine {
                time_secs: 190.0,
                end_secs: Some(196.0), // 14s before 210s -> has_quiet_outro!
                text: "Final chorus line".into(),
                words: vec![],
            }],
            plain: None,
            source: "Synced".into(),
            estimated: false,
            intro_offset_applied: false,
        };
        let tail_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            Some(&tail_out_lyrics),
            &tail_out_feat,
            &in_t,
            &empty_seg,
            None,
            &tail_in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(tail_plan.automix_style, "outro_tail_glide");
        assert!((4.0..=6.5).contains(&tail_plan.overlap_secs), "tail overlap={}", tail_plan.overlap_secs);
        assert_eq!(tail_plan.out_last_vocal_secs, Some(196.0));
        assert!((tail_plan.tempo_ratio - (120.0 / 122.0)).abs() < 0.002);

        // 4. `phrase_handoff`: balanced default when no quiet outro & no harmonic_beatmatch (plus mid_vocal_clash tightening)
        let ph_out_lyrics = LyricsData {
            track_id: "AMX_OUT".into(),
            synced: vec![crate::models::LyricLine {
                time_secs: 200.0,
                end_secs: Some(204.5), // 5.5s before end -> not >= 7s tail, not <= 4s boundary clash
                text: "Outro phrase".into(),
                words: vec![],
            }],
            plain: None,
            source: "Synced".into(),
            estimated: false,
            intro_offset_applied: false,
        };
        let ph_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            Some(&ph_out_lyrics),
            &tail_out_feat,
            &in_t,
            &empty_seg,
            None,
            &tail_in_feat,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(ph_plan.automix_style, "phrase_handoff");
        assert!((4.5..=8.0).contains(&ph_plan.overlap_secs), "ph overlap={}", ph_plan.overlap_secs);

        // Dense mid-band vocal clash tightens `phrase_handoff` cleanly (even if keys are compatible!)
        let dense_out = TrackAudioFeatures {
            bpm: 124.0,
            camelot_key: Some("8A".into()),
            mid_band_ratio: Some(0.65),
            ..Default::default()
        };
        let dense_in = TrackAudioFeatures {
            bpm: 124.0,
            camelot_key: Some("8A".into()),
            mid_band_ratio: Some(0.62),
            ..Default::default()
        };
        let dense_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            Some(&ph_out_lyrics),
            &dense_out,
            &in_t,
            &empty_seg,
            None,
            &dense_in,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(dense_plan.automix_style, "phrase_handoff");
        assert!(dense_plan.overlap_secs < 6.5, "dense vocal clash should tighten overlap, got {}", dense_plan.overlap_secs);

        // 5. Exact `line.end_secs` vocal protection prevents premature SponsorBlock outro cut & detects lyric boundary clash!
        let exact_end_lyrics = LyricsData {
            track_id: "AMX_OUT".into(),
            synced: vec![crate::models::LyricLine {
                time_secs: 201.0,
                end_secs: Some(207.2), // Long held note until 207.2s!
                text: "Held final note".into(),
                words: vec![],
            }],
            plain: None,
            source: "Synced".into(),
            estimated: false,
            intro_offset_applied: false,
        };
        let early_in_lyrics = LyricsData {
            track_id: "AMX_IN".into(),
            synced: vec![crate::models::LyricLine {
                time_secs: 2.2,
                end_secs: Some(5.0),
                text: "Immediate verse".into(),
                words: vec![],
            }],
            plain: None,
            source: "Synced".into(),
            estimated: false,
            intro_offset_applied: false,
        };
        let bad_outro_seg = TrackSegments {
            outro_start_secs: Some(205.0), // < 207.2 + 2.0 -> MUST be rejected!
            ..Default::default()
        };
        let exact_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &bad_outro_seg,
            Some(&exact_end_lyrics),
            &hb_out,
            &in_t,
            &empty_seg,
            Some(&early_in_lyrics),
            &hb_in,
            &cfg,
            false,
            true,
            None,
            None,
        );
        assert_eq!(exact_plan.out_last_vocal_secs, Some(207.2));
        assert_eq!(exact_plan.out_point_secs, 210.0, "Premature outro must not chop held vocal");
        assert_eq!(
            exact_plan.automix_style, "smart_clash_dip",
            "Vocal ending 2.8s before end + incoming vocal at 2.2s must trigger smart_clash_dip"
        );

        // 6. `detect_rms_map_quiet_intro_secs`: skips dead silence, never chops loud intros or vocals!
        // Case A: 4.5s dead silence (9 bins rms=1), then loud drums (rms=10)
        let mut silent_intro_map = vec![(10u8 << 4) | 4u8; 400];
        for slot in &mut silent_intro_map[0..9] {
            *slot = 1u8 << 4;
        }
        assert_eq!(
            detect_rms_map_quiet_intro_secs(&silent_intro_map, 200.0, Some(12.0)),
            Some(4.5)
        );
        // Case B: Opening vocal at 4.0s -> strictly < 4.0 - 1.5 = 2.5s!
        let vocal_capped = detect_rms_map_quiet_intro_secs(&silent_intro_map, 200.0, Some(4.0))
            .expect("should trim silence before vocal cap");
        assert!((1.5..2.5).contains(&vocal_capped), "got {vocal_capped}");
        // Case C: Opening vocal at 2.2s -> cap < 1.5s -> returns None!
        assert_eq!(detect_rms_map_quiet_intro_secs(&silent_intro_map, 200.0, Some(2.2)), None);
        // Case D: Loud guitar/drum intro from 0.0s -> returns None!
        let loud_intro_map = vec![(11u8 << 4) | 5u8; 400];
        assert_eq!(detect_rms_map_quiet_intro_secs(&loud_intro_map, 200.0, Some(15.0)), None);
        // Case E: Wired into `compute_automix_cue_plan` when SponsorBlock has no intro_end_secs
        let rms_in_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            None,
            &hb_out,
            &in_t,
            &empty_seg,
            None,
            &hb_in,
            &cfg,
            false,
            true,
            None,
            Some(&silent_intro_map),
        );
        assert!((rms_in_plan.in_point_secs - 4.5).abs() < 0.01);
    }

    #[test]
    fn dj_set_curator_ranks_compatible_bpm_and_camelot_tracks_first() {
        let mut anchor = dummy_track("ANC1", 210);
        anchor.artist = "Anchor Artist".to_string();
        anchor.bpm = Some(124.0);
        anchor.camelot_key = Some("8A".to_string());

        let mut clash = dummy_track("CLASH", 210);
        clash.title = "Tempo Clash".to_string();
        clash.artist = "Other A".to_string();
        clash.bpm = Some(82.0);
        clash.camelot_key = Some("2B".to_string());

        let mut perfect = dummy_track("PERF", 210);
        perfect.title = "Harmonic Match".to_string();
        perfect.artist = "Other B".to_string();
        perfect.bpm = Some(125.0);
        perfect.camelot_key = Some("9A".to_string());

        let mut half_time = dummy_track("HALF", 210);
        half_time.title = "Half Time Match".to_string();
        half_time.artist = "Other C".to_string();
        half_time.bpm = Some(62.0); // 2x = 124 BPM exact!
        half_time.camelot_key = Some("8B".to_string()); // Relative major!

        let dup_anchor = anchor.clone();

        let existing = vec![anchor.clone()];
        let ranked = rank_dj_set_candidates(
            &anchor,
            vec![clash, dup_anchor, half_time, perfect],
            &existing,
            None,
            "smooth",
        );
        assert_eq!(ranked.len(), 3, "Duplicate of anchor must be filtered out");
        assert!(
            matches!(ranked[0].id.as_str(), "PERF" | "HALF"),
            "Top candidate must be BPM & Camelot compatible, got {}",
            ranked[0].id
        );
        assert_eq!(
            ranked[2].id, "CLASH",
            "Incompatible BPM/Key track must rank last"
        );
    }

    #[test]
    fn dj_set_curator_five_factor_window_artist_cooldown_podcast_sink_and_vibe_arcs() {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-dj-curator-test-{uniq}"));
        let cache = AppCache::open(&dir).expect("cache");

        // 1. `sanitize_dj_set_vibe` handles valid & invalid inputs cleanly
        assert_eq!(sanitize_dj_set_vibe("smooth"), "smooth");
        assert_eq!(sanitize_dj_set_vibe("ENERGY_BUILD"), "energy_build");
        assert_eq!(sanitize_dj_set_vibe("peak"), "peak");
        assert_eq!(sanitize_dj_set_vibe("chill"), "chill");
        assert_eq!(sanitize_dj_set_vibe("invalid_vibe"), "smooth");
        assert_eq!(sanitize_dj_set_vibe(""), "smooth");

        // 2. `compute_track_energy_01` responds monotonically to loud/bright/fast vs quiet/warm/slow
        let loud_fast = TrackAudioFeatures {
            bpm: 132.0,
            gain_db: Some(-10.0), // -8 LUFS loud master
            spectral_centroid_hz: Some(2900.0),
            ..Default::default()
        };
        let quiet_slow = TrackAudioFeatures {
            bpm: 78.0,
            gain_db: Some(-1.0), // -17 LUFS quiet master
            spectral_centroid_hz: Some(1050.0),
            ..Default::default()
        };
        let e_loud = compute_track_energy_01(&loud_fast, Some(&[13u8 << 4; 30]));
        let e_quiet = compute_track_energy_01(&quiet_slow, Some(&[4u8 << 4; 30]));
        assert!(e_loud > 0.75 && e_quiet < 0.35, "e_loud={e_loud}, e_quiet={e_quiet}");
        assert!((compute_track_energy_01(&TrackAudioFeatures::default(), None) - 0.5).abs() < 1e-6);

        let make_track = |id: &str, artist: &str, bpm: f32, key: &str, gain_db: f32| {
            let mut t = dummy_track(id, 200);
            t.artist = artist.to_string();
            t.bpm = Some(bpm);
            t.camelot_key = Some(key.to_string());
            t.gain_db = Some(gain_db);
            t
        };

        // 3. 24-track lookahead pulls a ±6% BPM + exact Camelot match from index 19 into slot 1
        //    (well beyond the old 6-track window!) and sinks a spoken-word podcast to the end!
        let mut pool = Vec::new();
        pool.push(make_track("ANCHOR", "Anchor DJ", 124.0, "8A", -7.0));
        let mut podcast = dummy_track("POD1", 1200);
        podcast.title = "Tech Podcast Episode 42".to_string();
        podcast.artist = "Host X".to_string();
        podcast.bpm = Some(124.0);
        podcast.camelot_key = Some("8A".to_string());
        pool.push(podcast);
        for i in 0..17 {
            pool.push(make_track(
                &format!("CLASH_{i}"),
                &format!("ClashArtist_{i}"),
                86.0,
                "2B",
                -5.0,
            ));
        }
        // Index 19: deep in the 20-track pool, perfect ±6% beatmatch + exact 8A!
        pool.push(make_track("DEEP_MATCH", "Deep Artist", 126.0, "8A", -7.2));

        let mut rng = 0x1234_5678_9abc_def0u64;
        curate_dj_set_tail(&mut pool, 0, "smooth", &cache, &mut rng);
        assert_eq!(
            pool[1].id, "DEEP_MATCH",
            "24-track lookahead must promote deep ±6% + Camelot match into slot 1, got {}",
            pool[1].id
        );
        assert_eq!(
            pool.last().unwrap().id,
            "POD1",
            "Spoken-word podcast must sink to the end of a DJ set"
        );

        // 4. Artist diversity cooldown avoids back-to-back same-artist placements when alternatives exist
        let mut artist_q = vec![
            make_track("A0", "Same Artist", 124.0, "8A", -7.0),
            make_track("A1", "Same Artist", 124.0, "8A", -7.0),
            make_track("B1", "Fresh Artist", 125.0, "8A", -7.0),
            make_track("C1", "Another Artist", 123.0, "9A", -7.0),
        ];
        curate_dj_set_tail(&mut artist_q, 0, "smooth", &cache, &mut rng);
        assert_ne!(
            artist_q[1].artist, "Same Artist",
            "Artist cooldown must avoid back-to-back Same Artist when compatible alternative exists"
        );

        // 5. Vibe arcs (`smooth`, `energy_build`, `peak`, `chill`) visibly shape energy/BPM ordering
        let build_vibe_pool = || {
            vec![
                make_track("V_ANC", "Anchor", 112.0, "8A", -6.0),
                make_track("CHILL_LOCK", "Chill A", 108.0, "8A", -1.5), // quiet chill within ±4%
                make_track("PEAK_LOCK", "Banger A", 116.0, "8A", -10.8), // loud high-energy within ±4%
                make_track("CHILL_2", "Chill B", 102.0, "9A", -2.0),
                make_track("PEAK_2", "Banger B", 122.0, "9A", -10.5),
                make_track("MID_BUILD", "Builder A", 114.5, "8A", -6.8), // gentle +0.05 energy & +2% BPM lift
            ]
        };

        let mut peak_q = build_vibe_pool();
        let mut rng_p = 0x55aa_1122_3344_5566u64;
        curate_dj_set_tail(&mut peak_q, 0, "peak", &cache, &mut rng_p);

        let mut chill_q = build_vibe_pool();
        let mut rng_c = 0x55aa_1122_3344_5566u64;
        curate_dj_set_tail(&mut chill_q, 0, "chill", &cache, &mut rng_c);

        assert_eq!(
            peak_q[1].id, "PEAK_LOCK",
            "Peak vibe must favor highest energy/BPM banger first, got {}",
            peak_q[1].id
        );
        assert_eq!(
            chill_q[1].id, "CHILL_LOCK",
            "Chill vibe must favor lower energy/BPM relaxed track first, got {}",
            chill_q[1].id
        );
        assert!(peak_q[1].bpm.unwrap_or(0.0) > chill_q[1].bpm.unwrap_or(0.0));

        let mut build_q = build_vibe_pool();
        let mut rng_b = 0x55aa_1122_3344_5566u64;
        curate_dj_set_tail(&mut build_q, 0, "energy_build", &cache, &mut rng_b);
        assert_eq!(
            build_q[1].id, "MID_BUILD",
            "Energy Build step 1 should choose gentle upward BPM/energy lift (112 -> 114.5 BPM), got {}",
            build_q[1].id
        );

        let mut smooth_q = build_vibe_pool();
        let mut rng_s = 0x55aa_1122_3344_5566u64;
        curate_dj_set_tail(&mut smooth_q, 0, "smooth", &cache, &mut rng_s);
        assert_eq!(
            smooth_q[1].id, "MID_BUILD",
            "Smooth Flow should choose minimal energy swing next to anchor, got {}",
            smooth_q[1].id
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_mashup_detects_rms_map_drop_and_aligns_on_beat_entry() {
        // 1. Quiet intro/buildup (0..24.0s -> rms=5) followed by a huge drop at 24.0s (bin 48 -> rms=13)
        let mut drop_map = vec![(5u8 << 4) | 2u8; 400]; // 200s @ 0.5s/bin
        for slot in &mut drop_map[48..200] {
            *slot = (13u8 << 4) | 7u8;
        }
        let detected = detect_rms_map_drop_secs(&drop_map, 200.0);
        assert_eq!(
            detected,
            Some(24.0),
            "Expected exact drop at 24.0s (bin 48), got {detected:?}"
        );

        // 2. Flat/constant loudness track (no energy jump) returns `None`
        let flat_loud = vec![(12u8 << 4) | 6u8; 400];
        assert_eq!(detect_rms_map_drop_secs(&flat_loud, 200.0), None);
        let flat_quiet = vec![(4u8 << 4) | 2u8; 400];
        assert_eq!(detect_rms_map_drop_secs(&flat_quiet, 200.0), None);

        // 3. Drop Mashup `on_beat` aligns `in_point_secs` so Track B's 24.0s drop lands near ~70% of overlap!
        let out_t = dummy_track("DM_OUT", 210);
        let in_t = dummy_track("DM_IN", 200);
        let empty_seg = TrackSegments::default();
        let out_feat = TrackAudioFeatures {
            bpm: 128.0,
            camelot_key: Some("8A".into()),
            ..Default::default()
        };
        let in_feat = TrackAudioFeatures {
            bpm: 128.0,
            camelot_key: Some("8A".into()),
            ..Default::default()
        };
        let dm_cfg = TransitionConfig {
            enabled: true,
            mode: TransitionMode::DropMashup,
            duration_secs: 6.0,
            preserve_album_gapless: true,
            mashup_bars: 8, // 8 bars @ 128 BPM = 15.0s overlap -> 70% = 10.5s -> raw_in ~13.5s -> 7 bars = 13.125s
            mashup_entry_bias: "on_beat".to_string(),
            mashup_curve: "drop_mashup".to_string(),
            ..Default::default()
        };
        let plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            None,
            &out_feat,
            &in_t,
            &empty_seg,
            None,
            &in_feat,
            &dm_cfg,
            false,
            true,
            None,
            Some(&drop_map),
        );
        assert_eq!(plan.mode, TransitionMode::DropMashup);
        assert_eq!(plan.in_drop_secs, Some(24.0));
        let drop_offset = 24.0 - plan.in_point_secs;
        let drop_t = drop_offset / plan.overlap_secs;
        assert!(
            plan.in_point_secs > 10.0 && (0.58..=0.84).contains(&drop_t),
            "Expected on_beat in_point_secs to align 24s drop near ~70% of overlap ({}), got in_point={} (drop_t={})",
            plan.overlap_secs,
            plan.in_point_secs,
            drop_t
        );

        // Verify Automix & Crossfade leave `in_drop_secs == None`
        let amx_cfg = TransitionConfig {
            mode: TransitionMode::Automix,
            ..dm_cfg.clone()
        };
        let amx_plan = compute_automix_cue_plan(
            &out_t,
            210.0,
            &empty_seg,
            None,
            &out_feat,
            &in_t,
            &empty_seg,
            None,
            &in_feat,
            &amx_cfg,
            false,
            true,
            None,
            Some(&drop_map),
        );
        assert_eq!(amx_plan.in_drop_secs, None);
    }

    #[tokio::test]
    async fn strict_manual_play_rule_gates_history_and_lifecycle_events() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-manual-play-rule-{uniq}"));
        let cache = Arc::new(AppCache::open(&dir).expect("cache"));
        let ytm = Arc::new(YtmService::new(Arc::clone(&cache)).expect("ytm"));

        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let ev_sink = Arc::clone(&events);

        let engine = AudioEngine::start(
            ytm,
            Arc::clone(&cache),
            tokio::runtime::Handle::current(),
            0.85,
            TransitionConfig::default(),
            false,
            RepeatMode::Off,
            1.0,
            move |ev| {
                ev_sink.lock().unwrap().push(ev);
            },
        );

        let tracks = vec![
            dummy_track("MANUAL_A", 180),
            dummy_track("AUTO_PROMO_B", 180),
            dummy_track("AUTO_END_C", 180),
            dummy_track("MANUAL_CLICK_D", 180),
        ];

        // 1. User manually plays track A via play_queue -> user_initiated == true -> recorded in play_history!
        engine.play_queue(tracks, 0);
        engine.on_deck_active(1, 180.0, "A".to_string());
        for step in 1..=25 {
            engine.on_deck_progress(
                1,
                step as f64,
                180.0,
                true,
                false,
                false,
                0.0,
                "A".to_string(),
            );
        }
        let hist1 = cache.get_play_history(10, None);
        assert_eq!(hist1.len(), 1);
        assert_eq!(hist1[0].track_id, "MANUAL_A");
        assert!(events.lock().unwrap().iter().any(|e| matches!(
            e,
            EngineEvent::TrackActive(ev) if ev.track.id == "MANUAL_A" && ev.user_initiated
        )));

        // 2. Automix / Crossfade promotes Deck B -> user_initiated == false -> MUST NOT be recorded!
        events.lock().unwrap().clear();
        let promoted_req = engine
            .on_deck_promoted(1, "AUTO_PROMO_B", 2.0, 180.0, "B".to_string())
            .expect("promoted request id");
        for step in 3..=35 {
            engine.on_deck_progress(
                promoted_req,
                step as f64,
                180.0,
                true,
                false,
                false,
                0.0,
                "B".to_string(),
            );
        }
        let hist2 = cache.get_play_history(10, None);
        assert_eq!(
            hist2.len(),
            1,
            "Auto-promoted crossfade track MUST NOT be logged to play_history"
        );
        assert!(events.lock().unwrap().iter().any(|e| matches!(
            e,
            EngineEvent::TrackActive(ev) if ev.track.id == "AUTO_PROMO_B" && !ev.user_initiated
        )));

        // 3. Natural end-of-track auto-advances to C -> user_initiated == false -> MUST NOT be recorded!
        events.lock().unwrap().clear();
        engine.on_deck_ended(promoted_req);
        let ended_req = engine.snapshot().request_id.max(promoted_req + 1);
        engine.on_deck_active(ended_req, 180.0, "A".to_string());
        for step in 1..=30 {
            engine.on_deck_progress(
                ended_req,
                step as f64,
                180.0,
                true,
                false,
                false,
                0.0,
                "A".to_string(),
            );
        }
        let hist3 = cache.get_play_history(10, None);
        assert_eq!(
            hist3.len(),
            1,
            "Natural end-of-track auto-advanced track MUST NOT be logged to play_history"
        );
        assert!(events.lock().unwrap().iter().any(|e| matches!(
            e,
            EngineEvent::TrackActive(ev) if ev.track.id == "AUTO_END_C" && !ev.user_initiated
        )));

        // 4. User explicitly clicks track D in queue (play_queue_index) -> user_initiated == true -> recorded!
        events.lock().unwrap().clear();
        engine.play_queue_index(3);
        let click_req = ended_req + 1;
        engine.on_deck_active(click_req, 180.0, "A".to_string());
        for step in 1..=25 {
            engine.on_deck_progress(
                click_req,
                step as f64,
                180.0,
                true,
                false,
                false,
                0.0,
                "A".to_string(),
            );
        }
        let hist4 = cache.get_play_history(10, None);
        assert_eq!(hist4.len(), 2);
        assert_eq!(hist4[0].track_id, "MANUAL_CLICK_D");
        assert_eq!(hist4[1].track_id, "MANUAL_A");
        assert!(events.lock().unwrap().iter().any(|e| matches!(
            e,
            EngineEvent::TrackActive(ev) if ev.track.id == "MANUAL_CLICK_D" && ev.user_initiated
        )));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
