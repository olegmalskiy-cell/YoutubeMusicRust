use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: Option<String>,
    pub album: Option<String>,
    pub album_id: Option<String>,
    pub duration_secs: u32,
    pub artwork_url: String,
    #[serde(default)]
    pub is_liked: bool,
    #[serde(default = "default_ambient_rgb")]
    pub ambient_rgb: [u8; 3],
    #[serde(default = "default_ambient_palette")]
    pub ambient_palette: [[u8; 3]; 3],
    #[serde(default)]
    pub set_video_id: Option<String>,
    #[serde(default)]
    pub bpm: Option<f32>,
    #[serde(default)]
    pub camelot_key: Option<String>,
    #[serde(default)]
    pub gain_db: Option<f32>,
}

pub fn default_ambient_rgb() -> [u8; 3] {
    [180, 28, 52]
}

pub fn default_ambient_palette() -> [[u8; 3]; 3] {
    [[180, 28, 52], [222, 74, 108], [44, 16, 30]]
}

pub fn default_playback_rate() -> f32 {
    1.0
}

pub fn default_one() -> f32 {
    1.0
}

pub fn default_mashup_bars() -> u32 {
    12
}

pub fn default_mashup_entry_bias() -> String {
    "early_intro".to_string()
}

pub fn default_mashup_curve() -> String {
    "drop_mashup".to_string()
}

pub fn default_cache_limit_gb() -> u32 {
    2
}

pub fn default_audio_codec_pref() -> String {
    "auto".to_string()
}

pub fn default_audio_quality_preset() -> String {
    "high".to_string()
}

pub fn sanitize_cache_limit_gb(gb: u32) -> u32 {
    match gb {
        0..=1 => 1,
        2 => 2,
        3 => 3,
        _ => 5,
    }
}

pub fn sanitize_audio_codec_pref(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "opus" => "opus".to_string(),
        "aac" => "aac".to_string(),
        _ => "auto".to_string(),
    }
}

pub fn sanitize_audio_quality_preset(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "balanced" => "balanced".to_string(),
        "data_saver" => "data_saver".to_string(),
        _ => "high".to_string(),
    }
}

/// Snaps any requested playback speed to the nearest supported step (`0.75`, `1.0`, `1.25`, `1.5`).
pub fn sanitize_playback_rate(rate: f32) -> f32 {
    if !rate.is_finite() {
        return 1.0;
    }
    const STEPS: [f32; 4] = [0.75, 1.0, 1.25, 1.5];
    STEPS
        .into_iter()
        .min_by(|a, b| (a - rate).abs().total_cmp(&(b - rate).abs()))
        .unwrap_or(1.0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlbumSummary {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<u16>,
    pub artwork_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub id: String,
    pub name: String,
    pub subscribers: Option<String>,
    pub avatar_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub track_count: Option<u64>,
    pub artwork_url: String,
    #[serde(default)]
    pub is_owned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenreSummary {
    pub id: String,
    pub name: String,
    pub color_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeShelf {
    pub title: String,
    pub kind: String, // "tracks" | "albums" | "playlists" | "artists"
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub albums: Vec<AlbumSummary>,
    #[serde(default)]
    pub playlists: Vec<PlaylistSummary>,
    #[serde(default)]
    pub artists: Vec<ArtistSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyMix {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub accent_hex: String,
    pub artwork_url: String,
    #[serde(default)]
    pub is_local_mix: bool,
    #[serde(default)]
    pub track_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HomeFeed {
    pub quick_picks: Vec<Track>,
    #[serde(default)]
    pub daily_mixes: Vec<DailyMix>,
    pub shelves: Vec<HomeShelf>,
    pub from_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExploreFeed {
    pub top_tracks: Vec<Track>,
    pub trending_tracks: Vec<Track>,
    pub new_albums: Vec<AlbumSummary>,
    pub playlists: Vec<PlaylistSummary>,
    pub genres: Vec<GenreSummary>,
    pub from_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SearchResults {
    pub query: String,
    #[serde(default)]
    pub top_artist: Option<ArtistSummary>,
    #[serde(default)]
    pub top_track: Option<Track>,
    pub tracks: Vec<Track>,
    pub albums: Vec<AlbumSummary>,
    pub artists: Vec<ArtistSummary>,
    pub playlists: Vec<PlaylistSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InstantSearchResponse {
    pub query: String,
    pub suggestions: Vec<String>,
    pub top_artist: Option<ArtistSummary>,
    pub songs: Vec<Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlaylistContinuationPage {
    pub playlist_id: String,
    pub tracks: Vec<Track>,
    pub next_continuation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SongRadioResponse {
    pub video_id: String,
    pub playlist_id: String,
    pub tracks: Vec<Track>,
    pub next_continuation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrackSegments {
    pub video_id: String,
    /// Detected start of non-music/silent intro in seconds (0.0 if starting at beginning).
    #[serde(default)]
    pub intro_start_secs: f64,
    /// Detected end of non-music/silent intro in seconds (0.0 if none).
    pub intro_end_secs: f64,
    /// Detected start of non-music/silent outro in seconds, if any.
    pub outro_start_secs: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrackAudioFeatures {
    pub video_id: String,
    /// Detected tempo in BPM (0.0 if unknown).
    pub bpm: f32,
    /// ReplayGain-style track loudness gain in dB from Deezer (e.g. -8.2).
    pub gain_db: Option<f32>,
    /// Musical key in Camelot Wheel notation (e.g. "12A", "8B"), if available.
    #[serde(default)]
    pub camelot_key: Option<String>,
    /// Gated active-frame integrated loudness in dBFS measured live via WASAPI (fallback when Deezer `gain_db` is missing).
    #[serde(default)]
    pub integrated_rms_db: Option<f32>,
    /// Smoothed spectral brightness centroid in Hz (`~200..6500 Hz`).
    #[serde(default)]
    pub spectral_centroid_hz: Option<f32>,
    /// Fraction of RMS energy in the `300-3500 Hz` vocal/guitar presence band (`0.0..=1.0`).
    #[serde(default)]
    pub mid_band_ratio: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AutomixCuePlan {
    pub out_track_id: String,
    pub in_track_id: String,
    #[serde(default)]
    pub mode: TransitionMode,
    pub out_bpm: f32,
    pub in_bpm: f32,
    #[serde(default)]
    pub out_camelot_key: Option<String>,
    #[serde(default)]
    pub in_camelot_key: Option<String>,
    /// "exact" | "adjacent" | "relative" | "energy" | "none" | ""
    #[serde(default)]
    pub harmonic_match: String,
    /// Exact timestamp on Deck A where blend finishes (seconds).
    pub out_point_secs: f64,
    /// Last synced vocal timestamp on Deck A (seconds), if synced lyrics exist (used with WASAPI quiet-outro detection).
    #[serde(default)]
    pub out_last_vocal_secs: Option<f64>,
    /// Exact timestamp on Deck B where melody begins (seconds).
    pub in_point_secs: f64,
    /// Opening vocal timestamp on Deck B (seconds, relative to track B), if synced lyrics exist.
    #[serde(default)]
    pub in_first_vocal_secs: Option<f64>,
    /// Detected timestamp of Track B's first major energy/beat drop from `in_rms_map`, if present.
    #[serde(default)]
    pub in_drop_secs: Option<f64>,
    /// Bar-quantized overlap duration in seconds (or user duration in Crossfade mode).
    pub overlap_secs: f64,
    /// 4/4 phrase length in bars (0 when BPM unknown or in Crossfade mode).
    pub bars: u32,
    /// Loudness balance multiplier for incoming Deck B (0.72..=1.18).
    pub in_gain_scale: f32,
    /// Normalized playback gain scale for incoming Deck B after promotion (0.50..=1.15).
    #[serde(default = "default_one")]
    pub in_norm_scale: f32,
    /// Safe subtle playback rate ratio for Deck B (0.94..=1.06; 1.0 when unused).
    pub tempo_ratio: f32,
    /// Drop Mashup curve style: "drop_mashup" | "vocal_ride" | "smooth_build".
    #[serde(default = "default_mashup_curve")]
    pub mashup_curve: String,
    /// Spotify-style Automix archetype: "harmonic_beatmatch" | "phrase_handoff" | "smart_clash_dip" | "outro_tail_glide" | "".
    #[serde(default)]
    pub automix_style: String,
    #[serde(default)]
    pub out_gain_db: Option<f32>,
    #[serde(default)]
    pub in_gain_db: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LibraryFeed {
    pub authenticated: bool,
    pub liked_tracks: Vec<Track>,
    pub playlists: Vec<PlaylistSummary>,
    pub albums: Vec<AlbumSummary>,
    pub artists: Vec<ArtistSummary>,
    pub history: Vec<Track>,
    pub from_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionDetail {
    pub id: String,
    pub kind: String, // "playlist" | "album" | "artist" | "genre"
    pub title: String,
    pub subtitle: String,
    pub description: Option<String>,
    pub artwork_url: String,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub albums: Vec<AlbumSummary>,
    #[serde(default)]
    pub playlists: Vec<PlaylistSummary>,
    #[serde(default)]
    pub related_artists: Vec<ArtistSummary>,
    #[serde(default)]
    pub tracks_playlist_id: Option<String>,
    #[serde(default)]
    pub radio_id: Option<String>,
    #[serde(default)]
    pub next_continuation: Option<String>,
    #[serde(default)]
    pub is_owned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LyricWord {
    pub time_secs: f64,
    #[serde(default)]
    pub end_secs: Option<f64>,
    pub text: String,
    #[serde(default = "default_true")]
    pub space_after: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_secs: f64,
    #[serde(default)]
    pub end_secs: Option<f64>,
    pub text: String,
    #[serde(default)]
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LyricsData {
    pub track_id: String,
    pub synced: Vec<LyricLine>,
    pub plain: Option<String>,
    pub source: String,
    #[serde(default)]
    pub estimated: bool,
    /// Guard flag preventing SponsorBlock `music_offtopic` intro auto-offset from ever double-shifting.
    #[serde(default)]
    pub intro_offset_applied: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransitionMode {
    Crossfade,
    #[default]
    Automix,
    DropMashup,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TransitionConfig {
    pub enabled: bool,
    pub mode: TransitionMode,
    /// Crossfade / Automix overlap duration in seconds (clamped 1.0..=12.0, default 5.0).
    pub duration_secs: f32,
    /// Preserve 0 ms gapless playback between consecutive tracks on the same album.
    pub preserve_album_gapless: bool,
    /// Drop Mashup phrase overlap length in 4/4 bars: 8, 12, or 16 (default 12).
    #[serde(default = "default_mashup_bars")]
    pub mashup_bars: u32,
    /// Drop Mashup entry timing bias: "early_intro" | "on_beat".
    #[serde(default = "default_mashup_entry_bias")]
    pub mashup_entry_bias: String,
    /// Drop Mashup curve style: "drop_mashup" | "vocal_ride" | "smooth_build".
    #[serde(default = "default_mashup_curve")]
    pub mashup_curve: String,
    /// Enable lazy DJ low-shelf Bass-Swap EQ during Automix transitions (default true).
    #[serde(default = "default_true")]
    pub automix_bass_swap: bool,
}

impl Default for TransitionConfig {
    fn default() -> Self {
        Self {
            // Keep Android TV single-deck by default for 1.5 GB RAM TVs (can still be toggled on).
            enabled: !cfg!(target_os = "android"),
            mode: TransitionMode::Automix,
            duration_secs: 5.0,
            preserve_album_gapless: true,
            mashup_bars: default_mashup_bars(),
            mashup_entry_bias: default_mashup_entry_bias(),
            mashup_curve: default_mashup_curve(),
            automix_bass_swap: true,
        }
    }
}

impl TransitionConfig {
    pub fn sanitized(mut self) -> Self {
        self.duration_secs = self.duration_secs.clamp(1.0, 12.0);
        self.mashup_bars = match self.mashup_bars {
            0..=9 => 8,
            10..=13 => 12,
            _ => 16,
        };
        self.mashup_entry_bias = match self.mashup_entry_bias.trim().to_ascii_lowercase().as_str() {
            "on_beat" => "on_beat".to_string(),
            _ => "early_intro".to_string(),
        };
        self.mashup_curve = match self.mashup_curve.trim().to_ascii_lowercase().as_str() {
            "vocal_ride" => "vocal_ride".to_string(),
            "smooth_build" => "smooth_build".to_string(),
            _ => "drop_mashup".to_string(),
        };
        self
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedWindowState {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
    pub mini_x: Option<i32>,
    pub mini_y: Option<i32>,
}

impl Default for SavedWindowState {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: 1320,
            height: 840,
            maximized: false,
            mini_x: None,
            mini_y: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub transition: TransitionConfig,
    pub volume: f32,
    #[serde(default = "default_true")]
    pub discord_rpc: bool,
    #[serde(default = "default_true")]
    pub winter_vibe: bool,
    #[serde(default = "default_true")]
    pub animated_bg: bool,
    #[serde(default)]
    pub oled_black: bool,
    #[serde(default = "default_true")]
    pub mini_lyrics: bool,
    #[serde(default = "default_true")]
    pub mini_always_on_top: bool,
    #[serde(default = "default_playback_rate")]
    pub playback_rate: f32,
    #[serde(default)]
    pub close_to_tray: bool,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat: RepeatMode,
    #[serde(default)]
    pub loudness_normalization: bool,
    #[serde(default = "default_cache_limit_gb")]
    pub cache_limit_gb: u32,
    #[serde(default = "default_audio_codec_pref")]
    pub audio_codec_pref: String,
    #[serde(default = "default_audio_quality_preset")]
    pub audio_quality_preset: String,
    #[serde(default)]
    pub data_saver: bool,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    #[serde(default)]
    pub compact_table: bool,
    #[serde(default = "default_true")]
    pub karaoke_sweep: bool,
    #[serde(default)]
    pub lyrics_offset_ms: i32,
    #[serde(default = "default_true")]
    pub prefer_audio_version: bool,
    #[serde(default = "default_ui_lang")]
    pub ui_lang: String,
    #[serde(default = "default_theme_preset")]
    pub theme_preset: String,
    #[serde(default)]
    pub hidden_home_sections: Vec<String>,
    #[serde(default = "default_mini_mode")]
    pub mini_mode: String,
    #[serde(default = "default_mini_opacity")]
    pub mini_opacity: f32,
    #[serde(default)]
    pub proxy_url: String,
    #[serde(default = "default_update_channel")]
    pub update_channel: String,
    #[serde(default)]
    pub dj_set_mode: bool,
    #[serde(default = "default_dj_set_vibe")]
    pub dj_set_vibe: String,
    #[serde(default)]
    pub connect_device_name: String,
    #[serde(default)]
    pub connect_relay_url: String,
    pub window: SavedWindowState,
}

fn default_true() -> bool {
    true
}

fn default_ui_scale() -> f32 {
    1.0
}

pub fn default_ui_lang() -> String {
    "en".to_string()
}

pub fn default_theme_preset() -> String {
    "winter_frost".to_string()
}

pub fn default_mini_mode() -> String {
    "card".to_string()
}

pub fn default_mini_opacity() -> f32 {
    0.96
}

pub fn default_update_channel() -> String {
    "stable".to_string()
}

pub fn default_dj_set_vibe() -> String {
    "smooth".to_string()
}

pub fn sanitize_dj_set_vibe(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "energy_build" | "build" => "energy_build".to_string(),
        "peak" => "peak".to_string(),
        "chill" | "late_night" => "chill".to_string(),
        _ => "smooth".to_string(),
    }
}

pub fn sanitize_ui_lang(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "uk" | "ua" | "uk-ua" | "ukrainian" => "uk".to_string(),
        _ => "en".to_string(),
    }
}

pub fn sanitize_theme_preset(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rainy_window" => "rainy_window".to_string(),
        "aurora_borealis" => "aurora_borealis".to_string(),
        "cyberpunk_neon" => "cyberpunk_neon".to_string(),
        "minimal_studio" => "minimal_studio".to_string(),
        "oled_black" => "oled_black".to_string(),
        _ => "winter_frost".to_string(),
    }
}

pub fn sanitize_mini_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bar" => "bar".to_string(),
        "cover" => "cover".to_string(),
        _ => "card".to_string(),
    }
}

pub fn sanitize_mini_opacity(v: f32) -> f32 {
    if !v.is_finite() {
        return 0.96;
    }
    ((v.clamp(0.60, 1.0)) * 100.0).round() / 100.0
}

pub fn sanitize_update_channel(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "beta" => "beta".to_string(),
        _ => "stable".to_string(),
    }
}

pub fn sanitize_proxy_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let low = trimmed.to_ascii_lowercase();
    if low.starts_with("http://")
        || low.starts_with("https://")
        || low.starts_with("socks5://")
        || low.starts_with("socks5h://")
    {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

pub fn sanitize_ui_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return 1.0;
    }
    let clamped = scale.clamp(0.8, 1.5);
    (clamped * 100.0).round() / 100.0
}

pub fn sanitize_lyrics_offset_ms(ms: i32) -> i32 {
    ms.clamp(-1000, 1000)
}

impl Default for AppSettings {
    fn default() -> Self {
        let is_android = cfg!(target_os = "android");
        Self {
            transition: TransitionConfig::default(),
            volume: 0.85,
            discord_rpc: !is_android,
            winter_vibe: true,
            animated_bg: true,
            oled_black: false,
            mini_lyrics: true,
            mini_always_on_top: true,
            playback_rate: 1.0,
            close_to_tray: false,
            shuffle: false,
            repeat: RepeatMode::Off,
            loudness_normalization: false,
            cache_limit_gb: default_cache_limit_gb(),
            audio_codec_pref: default_audio_codec_pref(),
            audio_quality_preset: default_audio_quality_preset(),
            data_saver: false,
            ui_scale: default_ui_scale(),
            compact_table: false,
            karaoke_sweep: true,
            lyrics_offset_ms: 0,
            prefer_audio_version: true,
            ui_lang: default_ui_lang(),
            theme_preset: default_theme_preset(),
            hidden_home_sections: Vec::new(),
            mini_mode: default_mini_mode(),
            mini_opacity: default_mini_opacity(),
            proxy_url: String::new(),
            update_channel: default_update_channel(),
            dj_set_mode: false,
            dj_set_vibe: default_dj_set_vibe(),
            connect_device_name: String::new(),
            connect_relay_url: String::new(),
            window: SavedWindowState::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConnectPeerInfo {
    pub device_id: String,
    pub device_name: String,
    /// `"desktop"` | `"tv"`
    pub device_type: String,
    pub is_self: bool,
    pub is_playing: bool,
    pub track_id: Option<String>,
    pub track_title: Option<String>,
    pub track_artist: Option<String>,
    pub track_artwork_url: Option<String>,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: f32,
    pub muted: bool,
    pub via_lan: bool,
    pub via_cloud: bool,
    pub last_seen_ts: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConnectStateSnapshot {
    pub self_device: ConnectPeerInfo,
    pub peers: Vec<ConnectPeerInfo>,
    pub active_target_device_id: Option<String>,
    /// `"disabled"` | `"connecting"` | `"connected"` | `"error"`
    pub relay_status: String,
    pub signed_in: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CacheStats {
    pub total_bytes: u64,
    pub db_bytes: u64,
    pub art_bytes: u64,
    pub webview_cache_bytes: u64,
    pub limit_gb: u32,
    pub art_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistedPlaybackSession {
    pub queue: Vec<Track>,
    #[serde(default)]
    pub original_queue: Vec<Track>,
    pub queue_index: Option<usize>,
    pub position_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackLifecycleEvent {
    pub request_id: u64,
    pub track: Track,
    #[serde(default)]
    pub user_initiated: bool,
}

/// Direct audio-only adaptive stream resolved via InnerTube (`IOS` / `ANDROID_VR`) for native Android playback.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectAudioStream {
    pub url: String,
    pub mime_type: String,
    pub user_agent: String,
    #[serde(default)]
    pub content_length: u64,
    pub duration_secs: f64,
    pub loudness_db: Option<f32>,
}

/// Persistent SQLite record for the AI Mood DJ & Track Analyzer history (Lab 4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiHistoryEntry {
    pub id: i64,
    pub created_at: String,
    pub feature_type: String,
    pub input_summary: String,
    pub input_payload_json: String,
    pub result_summary: String,
    pub result_json: String,
    pub status: String,
    pub confidence: Option<f64>,
    pub provider_used: Option<String>,
}

/// Input payload for inserting a new `ai_history` record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewAiHistoryEntry {
    pub feature_type: String,
    pub input_summary: String,
    pub input_payload_json: String,
    pub result_summary: String,
    pub result_json: String,
    pub status: String,
    pub confidence: Option<f64>,
    pub provider_used: Option<String>,
}

/// Raw HTTP response returned by the native Rust `ai_backend_request` proxy command.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiProxyResponse {
    pub status: u16,
    pub body: String,
}

fn default_silence_db() -> f32 {
    -60.0
}

/// Compact real-time per-process WASAPI audio observation (attached to 4 Hz `PlayerProgress`
/// only when playback is running -> ~48 bytes, zero new IPC events).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct LiveAudioCue {
    pub available: bool,
    /// Smoothed RMS loudness in dBFS (`-60.0..=0.0`).
    #[serde(default = "default_silence_db")]
    pub rms_db: f32,
    /// Continuous duration (ms) below `-26 dBFS` (genuine silence / fadeout tail).
    #[serde(default)]
    pub silence_ms: u32,
    /// Continuous duration (ms) below `-19 dBFS` (quiet outro tail).
    #[serde(default)]
    pub quiet_outro_ms: u32,
    /// Live estimated tempo in BPM (`0.0` until confident).
    #[serde(default)]
    pub live_bpm: f32,
    /// Confidence in `live_bpm` and beat phase (`0.0..=1.0`).
    #[serde(default)]
    pub beat_confidence: f32,
    /// Predicted milliseconds until the next live beat/kick impulse (`0..=2000`).
    #[serde(default)]
    pub next_beat_in_ms: u32,
    /// Live detected Camelot Wheel key ID (`0` = none, `1..=12` = `1A..12A`, `13..=24` = `1B..12B`).
    #[serde(default)]
    pub camelot_key_id: u8,
    /// Correlation confidence (`0.0..=1.0`) for `camelot_key_id`.
    #[serde(default)]
    pub key_confidence: f32,
    /// Continuous duration (ms) of natural acoustic/reverb decay tail (`rms_db <= body_rms_db - 9.5` & falling slope).
    #[serde(default)]
    pub tail_decay_ms: u32,
    /// Running active song body loudness in dBFS (slow EMA of non-silent frames > -28 dBFS).
    #[serde(default = "default_silence_db")]
    pub body_rms_db: f32,
    /// Real-time spectral brightness centroid in Hz (`200..=6500 Hz`).
    #[serde(default)]
    pub spectral_centroid_hz: f32,
    /// Fraction of live RMS energy in the `300-3500 Hz` vocal/guitar presence band (`0.0..=1.0`).
    #[serde(default)]
    pub mid_band_ratio: f32,
    /// Gated active-frame integrated loudness in dBFS (`-60.0` until enough active audio accumulated).
    #[serde(default = "default_silence_db")]
    pub integrated_rms_db: f32,
    /// Stereo Mid/Side center-vocal ratio (`0.0..=1.0`, higher for center-panned lead vocals).
    #[serde(default)]
    pub center_vocal_ratio: f32,
}

impl Default for LiveAudioCue {
    fn default() -> Self {
        Self {
            available: false,
            rms_db: -60.0,
            silence_ms: 0,
            quiet_outro_ms: 0,
            live_bpm: 0.0,
            beat_confidence: 0.0,
            next_beat_in_ms: 0,
            camelot_key_id: 0,
            key_confidence: 0.0,
            tail_decay_ms: 0,
            body_rms_db: -60.0,
            spectral_centroid_hz: 0.0,
            mid_band_ratio: 0.0,
            integrated_rms_db: -60.0,
            center_vocal_ratio: 0.5,
        }
    }
}

/// Converts compact Camelot key ID (`1..=12` -> `1A..12A`, `13..=24` -> `1B..12B`) to string.
pub fn camelot_code_from_id(id: u8) -> Option<&'static str> {
    match id {
        1 => Some("1A"),
        2 => Some("2A"),
        3 => Some("3A"),
        4 => Some("4A"),
        5 => Some("5A"),
        6 => Some("6A"),
        7 => Some("7A"),
        8 => Some("8A"),
        9 => Some("9A"),
        10 => Some("10A"),
        11 => Some("11A"),
        12 => Some("12A"),
        13 => Some("1B"),
        14 => Some("2B"),
        15 => Some("3B"),
        16 => Some("4B"),
        17 => Some("5B"),
        18 => Some("6B"),
        19 => Some("7B"),
        20 => Some("8B"),
        21 => Some("9B"),
        22 => Some("10B"),
        23 => Some("11B"),
        24 => Some("12B"),
        _ => None,
    }
}

/// Lightweight (~120–160 bytes) progress-only payload emitted at 4 Hz while playing
/// and 0 Hz when paused — completely eliminates the 10 Hz full-queue JSON IPC storm!
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerProgress {
    pub request_id: u64,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub is_playing: bool,
    pub is_buffering: bool,
    pub transition_active: bool,
    pub transition_progress: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_audio: Option<LiveAudioCue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SleepTimerStatus {
    /// "off" | "timed" | "end_of_track"
    pub mode: String,
    pub remaining_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerSnapshot {
    pub request_id: u64,
    #[serde(default)]
    pub queue_version: u64,
    pub current_track: Option<Track>,
    pub loading_track: Option<Track>,
    pub is_playing: bool,
    pub is_buffering: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: f32,
    pub muted: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub queue: Vec<Track>,
    pub queue_index: Option<usize>,
    pub transition_active: bool,
    pub transition_progress: f32,
    pub active_deck: String,
    pub ambient_rgb: [u8; 3],
    #[serde(default = "default_ambient_palette")]
    pub ambient_palette: [[u8; 3]; 3],
    #[serde(default = "default_playback_rate")]
    pub playback_rate: f32,
    pub error: Option<String>,
    #[serde(default)]
    pub automix_plan: Option<AutomixCuePlan>,
    #[serde(default)]
    pub loudness_normalization: bool,
    #[serde(default)]
    pub norm_gain_db: Option<f32>,
    #[serde(default = "default_one")]
    pub norm_gain_scale: f32,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            request_id: 0,
            queue_version: 0,
            current_track: None,
            loading_track: None,
            is_playing: false,
            is_buffering: false,
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: 0.85,
            muted: false,
            shuffle: false,
            repeat: RepeatMode::Off,
            queue: Vec::new(),
            queue_index: None,
            transition_active: false,
            transition_progress: 0.0,
            active_deck: "A".to_string(),
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            playback_rate: 1.0,
            error: None,
            automix_plan: None,
            loudness_normalization: false,
            norm_gain_db: None,
            norm_gain_scale: 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SavedAccountSummary {
    pub id: String,
    pub account_name: String,
    pub account_handle: Option<String>,
    pub avatar_url: Option<String>,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AuthStatus {
    pub signed_in: bool,
    pub account_name: Option<String>,
    #[serde(default)]
    pub account_handle: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub active_account_id: Option<String>,
    #[serde(default)]
    pub saved_accounts: Vec<SavedAccountSummary>,
}

/// Honest total process-tree RAM telemetry (Rust core + ALL descendant WebView2 child processes).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryStats {
    pub total_ram_mb: f64,
    pub rust_core_mb: f64,
    pub webview_mb: f64,
    pub process_count: usize,
    pub process_id: u32,
    pub login_webview_active: bool,
    pub art_cache_entries: usize,
}

/// Deterministic command emitted by the Rust PlaybackController (single source of truth)
/// to the lightweight Dual-Deck official YouTube IFrame Player hosted in the main webview.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeckCommand {
    LoadTrack {
        request_id: u64,
        track: Track,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        playback_video_id: Option<String>,
        start_secs: f64,
        autoplay: bool,
        volume: f32,
        muted: bool,
        #[serde(default = "default_playback_rate")]
        playback_rate: f32,
        #[serde(default)]
        loudness_norm_enabled: bool,
        #[serde(default = "default_one")]
        norm_gain_scale: f32,
    },
    CueStandby {
        for_request_id: u64,
        track: Track,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        playback_video_id: Option<String>,
        same_album_gapless: bool,
        intro_end_secs: f64,
        #[serde(default)]
        automix_plan: Option<Box<AutomixCuePlan>>,
    },
    SetActiveSegments {
        for_request_id: u64,
        outro_start_secs: Option<f64>,
    },
    ClearStandby,
    AbortTransition,
    SetPlaying {
        playing: bool,
    },
    Seek {
        position_secs: f64,
    },
    SetVolume {
        volume: f32,
        muted: bool,
    },
    SetLoudnessNorm {
        enabled: bool,
        active_gain_scale: f32,
    },
    SetDataSaver {
        enabled: bool,
        quality_preset: String,
        codec_pref: String,
    },
    SetTransitionConfig {
        config: TransitionConfig,
    },
    SetRepeatOne {
        repeat_one: bool,
    },
    SetPlaybackRate {
        rate: f32,
    },
    TestTransition {
        for_request_id: u64,
        seek_to_secs: f64,
        next_track: Track,
        same_album_gapless: bool,
        intro_end_secs: f64,
        outro_start_secs: Option<f64>,
        #[serde(default)]
        automix_plan: Option<Box<AutomixCuePlan>>,
    },
    Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub available: bool,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub notes: Option<String>,
    pub date: Option<String>,
    pub can_auto_install: bool,
    pub release_url: String,
    #[serde(default)]
    pub offline: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgressEvent {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub percent: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugHudStats {
    pub memory: MemoryStats,
    pub cache: CacheStats,
    pub live_audio: LiveAudioCue,
    pub is_playing: bool,
    pub active_deck: String,
    pub automix_plan: Option<AutomixCuePlan>,
    pub discord_status: String,
    pub portable_mode: bool,
    pub game_mode_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct CustomThemeOverrides {
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default)]
    pub bg: Option<String>,
    #[serde(default)]
    pub surface: Option<String>,
    #[serde(default)]
    pub glass_opacity: Option<f32>,
    #[serde(default)]
    pub radius_sm: Option<u32>,
    #[serde(default)]
    pub radius_md: Option<u32>,
    #[serde(default)]
    pub radius_lg: Option<u32>,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScrobbleSettings {
    #[serde(default)]
    pub listenbrainz_enabled: bool,
    #[serde(default)]
    pub listenbrainz_token: String,
    #[serde(default)]
    pub lastfm_enabled: bool,
    #[serde(default)]
    pub lastfm_api_key: String,
    #[serde(default)]
    pub lastfm_api_secret: String,
    #[serde(default)]
    pub lastfm_session_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScrobbleStatus {
    pub listenbrainz_enabled: bool,
    pub listenbrainz_configured: bool,
    pub lastfm_enabled: bool,
    pub lastfm_configured: bool,
    pub queued_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MidiBinding {
    pub action: String, // "play_pause" | "next" | "previous" | "volume" | "like"
    pub status_mask: u8, // 0x90 (NoteOn) or 0xB0 (CC)
    pub data1: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MidiConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub port_name: String,
    #[serde(default)]
    pub bindings: Vec<MidiBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidiStatus {
    pub ports: Vec<String>,
    pub connected_port: Option<String>,
    pub learning_action: Option<String>,
    pub bindings: Vec<MidiBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LocalSearchResults {
    pub query: String,
    pub tracks: Vec<Track>,
    pub playlists: Vec<PlaylistSummary>,
    pub albums: Vec<AlbumSummary>,
    pub artists: Vec<ArtistSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayHistoryEntry {
    pub id: i64,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: String,
    pub duration_secs: u32,
    pub played_at: i64,
    pub listen_secs: u32,
    pub bpm: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentQueueSnapshot {
    pub saved_at: i64,
    pub title: String,
    pub tracks: Vec<Track>,
    pub queue_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistStat {
    pub artist: String,
    pub play_count: u32,
    pub listen_secs: u64,
    pub artwork_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackStat {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: String,
    pub duration_secs: u32,
    pub play_count: u32,
    pub listen_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ListeningStats {
    pub range: String,
    pub total_listen_secs: u64,
    pub total_plays: u32,
    pub unique_tracks: u32,
    pub unique_artists: u32,
    pub avg_bpm: f32,
    pub top_artists: Vec<ArtistStat>,
    pub top_tracks: Vec<TrackStat>,
    pub hourly_activity: [u32; 24],
}

fn default_smart_sort() -> String {
    "recent".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SmartPlaylistRule {
    #[serde(default)]
    pub min_bpm: Option<f32>,
    #[serde(default)]
    pub max_bpm: Option<f32>,
    #[serde(default)]
    pub liked_only: bool,
    #[serde(default)]
    pub min_play_count: Option<u32>,
    #[serde(default)]
    pub text_query: Option<String>,
    #[serde(default)]
    pub min_duration_secs: Option<u32>,
    #[serde(default)]
    pub max_duration_secs: Option<u32>,
    #[serde(default = "default_smart_sort")]
    pub sort_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartPlaylistDef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub rule: SmartPlaylistRule,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateTrackGroup {
    pub canonical_label: String,
    pub keep: Track,
    pub duplicates: Vec<Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportPlaylistResult {
    pub playlist_id: Option<String>,
    pub name: String,
    pub matched_count: usize,
    pub total_entries: usize,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportProgressEvent {
    pub processed: usize,
    pub total: usize,
    pub matched: usize,
    pub current_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewReleaseItem {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: Option<String>,
    pub year: Option<u16>,
    pub release_type: String,
    pub artwork_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsSearchHit {
    pub track: Track,
    pub matched_excerpt: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_ui_scale_bounds_and_non_finite_values() {
        assert!((sanitize_ui_scale(1.0) - 1.0).abs() < 0.001);
        assert!((sanitize_ui_scale(0.5) - 0.8).abs() < 0.001);
        assert!((sanitize_ui_scale(2.4) - 1.5).abs() < 0.001);
        assert!((sanitize_ui_scale(1.254) - 1.25).abs() < 0.001);
        assert!((sanitize_ui_scale(f32::NAN) - 1.0).abs() < 0.001);
        assert!((sanitize_ui_scale(f32::INFINITY) - 1.0).abs() < 0.001);
    }
}
