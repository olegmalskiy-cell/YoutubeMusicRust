use crate::audio::AudioEngine;
use crate::auth::AuthManager;
use crate::cache::AppCache;
use crate::connect::{ConnectService, RemoteControlPayload, sanitize_relay_url_input};
use crate::midi::MidiController;
use crate::models::{
    AiHistoryEntry, AiProxyResponse, AppSettings, AuthStatus, CacheStats, CollectionDetail,
    ConnectStateSnapshot, CustomThemeOverrides, DebugHudStats, DirectAudioStream,
    DuplicateTrackGroup, ExploreFeed, HomeFeed, ImportPlaylistResult, ImportProgressEvent,
    InstantSearchResponse, LibraryFeed, ListeningStats, LocalSearchResults, LyricsData,
    LyricsSearchHit, MemoryStats, MidiStatus, NewAiHistoryEntry, NewReleaseItem, PlayHistoryEntry,
    PlayerSnapshot, PlaylistContinuationPage, PlaylistSummary, RecentQueueSnapshot, RepeatMode,
    SavedAccountSummary, ScrobbleSettings, ScrobbleStatus, SearchResults, SleepTimerStatus,
    SmartPlaylistDef, SongRadioResponse, Track, TrackSegments, TransitionConfig, UpdateCheckResult,
    UpdateProgressEvent, sanitize_audio_codec_pref, sanitize_audio_quality_preset,
    sanitize_cache_limit_gb, sanitize_dj_set_vibe, sanitize_theme_preset, sanitize_ui_lang,
    sanitize_ui_scale, sanitize_update_channel,
};
use crate::os::OsIntegration;
use crate::scrobble::ScrobbleService;
use crate::windows::{
    MAIN_WINDOW_LABEL, WindowController, current_memory_stats,
};
#[cfg(not(target_os = "android"))]
use crate::windows::{MINI_WINDOW_LABEL, apply_mini_rounded_region, mini_dimensions_for_mode};
use crate::ytm::YtmService;
use crate::{GameModeState, PortableModeState};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
#[cfg(not(target_os = "android"))]
use tauri_plugin_updater::UpdaterExt;

// ── Catalog & Cache Commands (Instant Cold-Start + Live YTM Sync) ────────────────────────

#[tauri::command]
pub fn get_cached_home(cache: State<'_, Arc<AppCache>>) -> Option<HomeFeed> {
    let mut feed = cache.load_cached_home()?;
    let hist = crate::ytm::recent_history_tracks_for_quick_picks(&cache, 30);
    if !hist.is_empty() {
        feed.quick_picks = crate::ytm::blend_quick_picks_with_history(feed.quick_picks, hist, 8, 20);
    }
    Some(feed)
}

#[tauri::command]
pub async fn fetch_home(ytm: State<'_, Arc<YtmService>>) -> Result<HomeFeed, String> {
    Box::pin(ytm.fetch_home()).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_cached_explore(cache: State<'_, Arc<AppCache>>) -> Option<ExploreFeed> {
    cache.load_cached_explore()
}

#[tauri::command]
pub async fn fetch_explore(ytm: State<'_, Arc<YtmService>>) -> Result<ExploreFeed, String> {
    Box::pin(ytm.fetch_explore())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_cached_library(
    cache: State<'_, Arc<AppCache>>,
    ytm: State<'_, Arc<YtmService>>,
) -> Option<LibraryFeed> {
    let mut feed = cache.load_cached_library()?;
    ytm.hydrate_playlist_counts(&mut feed.playlists);
    Some(feed)
}

#[tauri::command]
pub async fn fetch_library(ytm: State<'_, Arc<YtmService>>) -> Result<LibraryFeed, String> {
    Box::pin(ytm.fetch_library())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn search_music(
    query: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<SearchResults, String> {
    Box::pin(ytm.search(&query))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn instant_search(
    query: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<InstantSearchResponse, String> {
    Ok(Box::pin(ytm.instant_search(&query)).await)
}

#[tauri::command]
pub async fn search_suggestions(
    query: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<Vec<String>, String> {
    Ok(Box::pin(ytm.search_suggestions(&query)).await)
}

#[tauri::command]
pub fn get_cached_playlist(
    id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Option<CollectionDetail> {
    ytm.load_cached_playlist(&id)
}

#[tauri::command]
pub async fn get_playlist(
    id: String,
    app: AppHandle,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<CollectionDetail, String> {
    let detail = Box::pin(ytm.fetch_playlist(&id))
        .await
        .map_err(|e| e.to_string())?;
    if let Some((pl_id, count)) = ytm.record_playlist_count(&detail) {
        emit_playlist_count(&app, &pl_id, count);
    }
    Ok(detail)
}

fn emit_playlist_count(app: &AppHandle, id: &str, count: u64) {
    let _ = app.emit_to(
        MAIN_WINDOW_LABEL,
        "playlist-track-count",
        serde_json::json!({ "id": id, "count": count }),
    );
}

/// Trims WebView2 working set after closing heavy full-window surfaces (Now Playing / Cinema).
#[tauri::command]
pub fn trim_webview_memory(app: AppHandle) {
    #[cfg(not(target_os = "android"))]
    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        crate::windows::enforce_webview_low_memory_mode(&win);
    }
    #[cfg(target_os = "android")]
    let _ = app;
}

/// Returns the TV's local Wi-Fi Phone Remote URL (e.g. `http://192.168.1.42:8765`) on Android TV,
/// or `None` on desktop platforms.
#[tauri::command]
pub fn get_tv_remote_url() -> Option<String> {
    crate::tv_remote::remote_url()
}

#[tauri::command]
pub fn get_recent_searches(cache: State<'_, Arc<AppCache>>) -> Vec<String> {
    cache.get_recent_searches()
}

#[tauri::command]
pub fn add_recent_search(query: String, cache: State<'_, Arc<AppCache>>) -> Vec<String> {
    cache.add_recent_search(&query)
}

#[tauri::command]
pub fn remove_recent_search(query: String, cache: State<'_, Arc<AppCache>>) -> Vec<String> {
    cache.remove_recent_search(&query)
}

#[tauri::command]
pub fn clear_recent_searches(cache: State<'_, Arc<AppCache>>) {
    cache.clear_recent_searches();
}

/// Returns the 3 dominant RGB palette colors extracted from any artwork/avatar URL
/// (backed by persistent SQLite `palette_cache_v3` -> instant on repeat).
#[tauri::command]
pub async fn get_artwork_palette(
    url: String,
    cache: State<'_, Arc<AppCache>>,
) -> Result<Option<[[u8; 3]; 3]>, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(cache.get_or_extract_ambient_palette(trimmed).await))
}

#[tauri::command]
pub async fn get_playlist_more(
    id: String,
    token: String,
    existing_ids: Vec<String>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<PlaylistContinuationPage, String> {
    Box::pin(ytm.fetch_playlist_continuation(&id, &token, &existing_ids))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_cached_album(
    id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Option<CollectionDetail> {
    ytm.load_cached_album(&id)
}

#[tauri::command]
pub async fn get_album(
    id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<CollectionDetail, String> {
    Box::pin(ytm.fetch_album(&id))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_cached_artist(
    id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Option<CollectionDetail> {
    ytm.load_cached_artist(&id)
}

#[tauri::command]
pub async fn get_artist(
    id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<CollectionDetail, String> {
    Box::pin(ytm.fetch_artist(&id))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_artist_tracks(
    playlist_id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<Vec<Track>, String> {
    Box::pin(ytm.fetch_artist_tracks_playlist(&playlist_id))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_genre(
    id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<CollectionDetail, String> {
    Box::pin(ytm.fetch_genre(&id))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_lyrics(
    track: Track,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<LyricsData, String> {
    Ok(Box::pin(ytm.fetch_lyrics(&track)).await)
}

#[tauri::command]
pub fn import_custom_lrc(
    track_id: String,
    lrc_content: String,
    cache: State<'_, Arc<AppCache>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<LyricsData, String> {
    let vid = track_id.trim().to_string();
    if vid.is_empty() {
        return Err("No active track selected.".to_string());
    }
    let lines = crate::ytm::parse_lrc(&lrc_content);
    if lines.is_empty() {
        return Err(
            "No valid LRC timestamps found. Expected lines like [00:12.50] Lyric text.".to_string(),
        );
    }
    let plain = Some(
        lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let data = LyricsData {
        track_id: vid.clone(),
        synced: lines,
        plain,
        source: "Custom .lrc".to_string(),
        estimated: false,
        intro_offset_applied: false,
    };
    cache.save_custom_lrc(&vid, &data);
    cache.save_lyrics(&vid, &data);
    let snap = engine.snapshot();
    let matched_track = snap
        .current_track
        .as_ref()
        .filter(|t| t.id == vid)
        .or_else(|| snap.queue.iter().find(|t| t.id == vid));
    if let Some(track) = matched_track
        && let Some(canon_key) = crate::ytm::canonical_lyrics_key_for_track(track)
    {
        cache.save_canonical_custom_lrc(&canon_key, track.duration_secs, &data);
    }
    Ok(data)
}

#[tauri::command]
pub fn clear_custom_lrc(
    track_id: String,
    cache: State<'_, Arc<AppCache>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<(), String> {
    let vid = track_id.trim();
    if !vid.is_empty() {
        cache.delete_custom_lrc(vid);
        cache.delete_cached_lyrics(vid);
        let snap = engine.snapshot();
        let matched_track = snap
            .current_track
            .as_ref()
            .filter(|t| t.id == vid)
            .or_else(|| snap.queue.iter().find(|t| t.id == vid));
        if let Some(track) = matched_track
            && let Some(canon_key) = crate::ytm::canonical_lyrics_key_for_track(track)
        {
            cache.delete_canonical_custom_lrc_if_matches(&canon_key, vid);
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn publish_lrc_to_lrclib(
    track: Track,
    synced_lrc: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<(), String> {
    Box::pin(ytm.publish_lrc_to_lrclib(&track, &synced_lrc)).await
}

#[tauri::command]
pub fn get_lyric_offset(track_id: String, cache: State<'_, Arc<AppCache>>) -> f32 {
    cache.get_lyric_offset(&track_id)
}

#[tauri::command]
pub fn set_lyric_offset(
    track_id: String,
    offset_secs: f32,
    cache: State<'_, Arc<AppCache>>,
) -> f32 {
    cache.set_lyric_offset(&track_id, offset_secs)
}

#[tauri::command]
pub async fn get_song_radio(
    video_id: String,
    continuation: Option<String>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<SongRadioResponse, String> {
    Box::pin(ytm.fetch_song_radio(&video_id, continuation.as_deref()))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_track_segments(
    video_id: String,
    duration_secs: Option<f64>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<TrackSegments, String> {
    Ok(Box::pin(ytm.fetch_track_segments(&video_id, duration_secs.unwrap_or(0.0))).await)
}

#[tauri::command]
pub fn prefetch_playlist(
    id: String,
    app: AppHandle,
    ytm: State<'_, Arc<YtmService>>,
    cache: State<'_, Arc<AppCache>>,
) {
    if cache.load_settings().data_saver {
        return;
    }
    let ytm_bg = Arc::clone(ytm.inner());
    tauri::async_runtime::spawn(async move {
        if let Some((pl_id, count)) = ytm_bg.prefetch_playlist(&id).await {
            emit_playlist_count(&app, &pl_id, count);
        }
    });
}

#[tauri::command]
pub async fn create_playlist(
    title: String,
    description: Option<String>,
    privacy: Option<String>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<PlaylistSummary, String> {
    ytm.create_playlist(
        &title,
        description.as_deref().unwrap_or(""),
        privacy.as_deref().unwrap_or("PRIVATE"),
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn add_track_to_playlist(
    playlist_id: String,
    track: Track,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<Option<String>, String> {
    ytm.add_track_to_playlist(&playlist_id, &track)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn remove_track_from_playlist(
    playlist_id: String,
    video_id: String,
    set_video_id: Option<String>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<(), String> {
    ytm.remove_track_from_playlist(&playlist_id, &video_id, set_video_id.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn rename_playlist(
    playlist_id: String,
    new_title: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<(), String> {
    ytm.rename_playlist(&playlist_id, &new_title)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_playlist(
    playlist_id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<(), String> {
    ytm.delete_playlist(&playlist_id)
        .await
        .map_err(|e| e.to_string())
}

// ── Native Rust Dual-Deck Playback & Queue Commands ──────────────────────────────────────

#[tauri::command]
pub fn get_player_snapshot(engine: State<'_, Arc<AudioEngine>>) -> PlayerSnapshot {
    engine.snapshot()
}

#[tauri::command]
pub async fn play_queue(
    tracks: Vec<Track>,
    start_index: usize,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<(), String> {
    Box::pin(engine.inner().play_queue_preupgraded(tracks, start_index)).await;
    Ok(())
}

#[tauri::command]
pub async fn play_queue_shuffled(
    tracks: Vec<Track>,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<(), String> {
    Box::pin(engine.inner().play_queue_shuffled_preupgraded(tracks)).await;
    Ok(())
}

#[tauri::command]
pub async fn play_track_radio(
    track: Track,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<(), String> {
    Box::pin(engine.inner().play_track_radio_preupgraded(track)).await;
    Ok(())
}

#[tauri::command]
pub async fn play_queue_index(
    index: usize,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<(), String> {
    Box::pin(engine.inner().play_queue_index_preupgraded(index)).await;
    Ok(())
}

#[tauri::command]
pub fn play_next(track: Track, engine: State<'_, Arc<AudioEngine>>) {
    engine.inner().play_next(track);
}

#[tauri::command]
pub fn append_to_queue(track: Track, engine: State<'_, Arc<AudioEngine>>) {
    engine.append_to_queue(track);
}

#[tauri::command]
pub fn reorder_queue(from_index: usize, to_index: usize, engine: State<'_, Arc<AudioEngine>>) {
    engine.inner().reorder_queue(from_index, to_index);
}

#[tauri::command]
pub fn remove_from_queue(index: usize, engine: State<'_, Arc<AudioEngine>>) {
    engine.inner().remove_from_queue(index);
}

#[tauri::command]
pub fn clear_queue(engine: State<'_, Arc<AudioEngine>>) {
    engine.clear_queue();
}

#[tauri::command]
pub fn set_sleep_timer(mode: String, engine: State<'_, Arc<AudioEngine>>) -> SleepTimerStatus {
    engine.inner().set_sleep_timer(&mode)
}

#[tauri::command]
pub fn get_sleep_timer(engine: State<'_, Arc<AudioEngine>>) -> SleepTimerStatus {
    engine.sleep_timer_status()
}

#[tauri::command]
pub fn toggle_play_pause(engine: State<'_, Arc<AudioEngine>>) {
    engine.inner().toggle_play_pause();
}

#[tauri::command]
pub fn next_track(engine: State<'_, Arc<AudioEngine>>) {
    engine.inner().next_track();
}

#[tauri::command]
pub fn previous_track(engine: State<'_, Arc<AudioEngine>>) {
    engine.inner().previous_track();
}

#[tauri::command]
pub fn seek_to(position_secs: f64, engine: State<'_, Arc<AudioEngine>>) {
    engine.seek(position_secs);
}

#[tauri::command]
pub fn set_scrubbing(scrubbing: bool, engine: State<'_, Arc<AudioEngine>>) {
    engine.set_scrubbing(scrubbing);
}

#[tauri::command]
pub fn set_volume(
    volume: f32,
    engine: State<'_, Arc<AudioEngine>>,
    cache: State<'_, Arc<AppCache>>,
    connect: State<'_, Arc<ConnectService>>,
) {
    let clamped = volume.clamp(0.0, 1.0);
    engine.set_volume(clamped);
    cache.update_settings(|s| s.volume = clamped);
    connect.notify_state_changed();
}

#[tauri::command]
pub fn toggle_mute(
    engine: State<'_, Arc<AudioEngine>>,
    connect: State<'_, Arc<ConnectService>>,
) {
    engine.toggle_mute();
    connect.notify_state_changed();
}

#[tauri::command]
pub fn set_playback_rate(rate: f32, engine: State<'_, Arc<AudioEngine>>) -> f32 {
    engine.set_playback_rate(rate)
}

#[tauri::command]
pub fn toggle_shuffle(engine: State<'_, Arc<AudioEngine>>) -> bool {
    engine.inner().toggle_shuffle()
}

#[tauri::command]
pub fn cycle_repeat(engine: State<'_, Arc<AudioEngine>>) -> RepeatMode {
    engine.inner().cycle_repeat()
}

// ── Official YouTube IFrame Dual-Deck -> Rust Controller State Reports ───────────────────

#[tauri::command]
pub fn deck_report_active(
    request_id: u64,
    duration_secs: f64,
    active_deck: String,
    engine: State<'_, Arc<AudioEngine>>,
) {
    engine
        .inner()
        .on_deck_active(request_id, duration_secs, active_deck);
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn deck_report_progress(
    request_id: u64,
    position_secs: f64,
    duration_secs: f64,
    is_playing: bool,
    is_buffering: bool,
    transition_active: bool,
    transition_progress: f32,
    active_deck: String,
    engine: State<'_, Arc<AudioEngine>>,
) {
    engine.inner().on_deck_progress(
        request_id,
        position_secs,
        duration_secs,
        is_playing,
        is_buffering,
        transition_active,
        transition_progress,
        active_deck,
    );
}

#[tauri::command]
pub fn deck_report_promoted(
    from_request_id: u64,
    promoted_track_id: String,
    position_secs: f64,
    duration_secs: f64,
    active_deck: String,
    engine: State<'_, Arc<AudioEngine>>,
) -> Option<u64> {
    engine.inner().on_deck_promoted(
        from_request_id,
        &promoted_track_id,
        position_secs,
        duration_secs,
        active_deck,
    )
}

#[tauri::command]
pub fn deck_report_ended(request_id: u64, engine: State<'_, Arc<AudioEngine>>) {
    engine.inner().on_deck_ended(request_id);
}

#[tauri::command]
pub fn set_android_fast_progress(active: bool, engine: State<'_, Arc<AudioEngine>>) {
    engine.inner().set_android_fast_progress(active);
}

#[tauri::command]
pub async fn resolve_direct_audio_stream(
    video_id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<DirectAudioStream, String> {
    Box::pin(ytm.resolve_direct_audio_stream(&video_id))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn deck_report_embed_error(
    request_id: u64,
    track_id: String,
    failed_video_id: Option<String>,
    code: i32,
    reason: String,
    is_standby: Option<bool>,
    engine: State<'_, Arc<AudioEngine>>,
) {
    engine.inner().on_deck_error(
        request_id,
        &track_id,
        failed_video_id.as_deref(),
        code,
        &reason,
        is_standby.unwrap_or(false),
    );
}

#[tauri::command]
pub async fn test_transition(
    app: AppHandle,
    engine: State<'_, Arc<AudioEngine>>,
    cache: State<'_, Arc<AppCache>>,
) -> Result<String, String> {
    // Ensure transitions are enabled when user clicks "Test Transition (-12s)".
    if !cache.load_settings().transition.enabled {
        let settings = cache.update_settings(|s| s.transition.enabled = true);
        engine.inner().set_transition_config(settings.transition.clone());
        let _ = app.emit_to(
            MAIN_WINDOW_LABEL,
            "transition-config-changed",
            &settings.transition,
        );
    }
    Box::pin(engine.inner().test_transition())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn toggle_like(
    track_id: String,
    liked: bool,
    ytm: State<'_, Arc<YtmService>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<bool, String> {
    let res = ytm
        .set_like_status(&track_id, liked)
        .await
        .map_err(|e| e.to_string())?;
    engine.update_track_liked_flag(&track_id, res);
    Ok(res)
}

// ── Transitions, Winter Vibe, Settings & Discord RPC ─────────────────────────────────────

#[tauri::command]
pub fn get_settings(cache: State<'_, Arc<AppCache>>) -> AppSettings {
    cache.load_settings()
}

#[tauri::command]
pub fn set_transition_config(
    config: TransitionConfig,
    app: AppHandle,
    engine: State<'_, Arc<AudioEngine>>,
    cache: State<'_, Arc<AppCache>>,
) -> TransitionConfig {
    let clean = config.sanitized();
    cache.update_settings(|s| s.transition = clean.clone());
    engine.inner().set_transition_config(clean.clone());
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "transition-config-changed", &clean);
    clean
}

#[tauri::command]
pub fn set_winter_vibe(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> bool {
    cache.update_settings(|s| s.winter_vibe = enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "winter-vibe-changed", enabled);
    #[cfg(not(target_os = "android"))]
    if app.get_webview_window(MINI_WINDOW_LABEL).is_some() {
        let _ = app.emit_to(MINI_WINDOW_LABEL, "winter-vibe-changed", enabled);
    }
    enabled
}

#[tauri::command]
pub fn set_animated_bg(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> bool {
    cache.update_settings(|s| s.animated_bg = enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "animated-bg-changed", enabled);
    enabled
}

#[tauri::command]
pub fn set_oled_black(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> bool {
    cache.update_settings(|s| s.oled_black = enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "oled-black-changed", enabled);
    #[cfg(not(target_os = "android"))]
    if app.get_webview_window(MINI_WINDOW_LABEL).is_some() {
        let _ = app.emit_to(MINI_WINDOW_LABEL, "oled-black-changed", enabled);
    }
    enabled
}

#[tauri::command]
pub fn set_mini_lyrics(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> bool {
    cache.update_settings(|s| s.mini_lyrics = enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "mini-lyrics-changed", enabled);
    #[cfg(not(target_os = "android"))]
    if app.get_webview_window(MINI_WINDOW_LABEL).is_some() {
        let _ = app.emit_to(MINI_WINDOW_LABEL, "mini-lyrics-changed", enabled);
    }
    enabled
}

#[tauri::command]
pub fn set_mini_always_on_top(
    pinned: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> bool {
    let updated = cache.update_settings(|s| s.mini_always_on_top = pinned);
    #[cfg(not(target_os = "android"))]
    if let Some(mini) = app.get_webview_window(MINI_WINDOW_LABEL) {
        let _ = mini.set_always_on_top(pinned);
        let (_, _, radius) = mini_dimensions_for_mode(&updated.mini_mode);
        apply_mini_rounded_region(&mini, radius);
        let _ = app.emit_to(MINI_WINDOW_LABEL, "mini-always-on-top-changed", pinned);
    }
    #[cfg(target_os = "android")]
    let _ = updated;
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "mini-always-on-top-changed", pinned);
    pinned
}

#[tauri::command]
pub fn set_close_to_tray(enabled: bool, cache: State<'_, Arc<AppCache>>) -> bool {
    cache.update_settings(|s| s.close_to_tray = enabled);
    enabled
}

#[tauri::command]
pub fn set_discord_rpc(
    enabled: bool,
    cache: State<'_, Arc<AppCache>>,
    os: State<'_, Arc<OsIntegration>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> bool {
    cache.update_settings(|s| s.discord_rpc = enabled);
    let snap = engine.snapshot();
    os.set_discord_enabled(enabled, &snap);
    enabled
}

#[tauri::command]
pub fn get_discord_status(os: State<'_, Arc<OsIntegration>>) -> String {
    os.discord_status()
}

#[tauri::command]
pub fn set_loudness_normalization(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> bool {
    cache.update_settings(|s| s.loudness_normalization = enabled);
    let applied = engine.set_loudness_normalization(enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "loudness-norm-changed", applied);
    applied
}

#[tauri::command]
pub fn set_audio_preferences(
    codec_pref: Option<String>,
    quality_preset: Option<String>,
    data_saver: Option<bool>,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> AppSettings {
    let updated = cache.update_settings(|s| {
        if let Some(ref c) = codec_pref {
            s.audio_codec_pref = sanitize_audio_codec_pref(c);
        }
        if let Some(ref q) = quality_preset {
            let clean_q = sanitize_audio_quality_preset(q);
            s.audio_quality_preset = clean_q.clone();
            if data_saver.is_none() {
                s.data_saver = clean_q == "data_saver";
            }
        }
        if let Some(ds) = data_saver {
            s.data_saver = ds;
            if ds {
                s.audio_quality_preset = "data_saver".to_string();
            } else if s.audio_quality_preset == "data_saver" {
                s.audio_quality_preset = "high".to_string();
            }
        }
    });
    engine.set_data_saver_and_quality(
        updated.data_saver,
        updated.audio_quality_preset.clone(),
        updated.audio_codec_pref.clone(),
    );
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "audio-prefs-changed", &updated);
    updated
}

#[tauri::command]
pub fn get_cache_stats(cache: State<'_, Arc<AppCache>>) -> CacheStats {
    cache.cache_stats()
}

#[tauri::command]
pub fn set_cache_limit_gb(limit_gb: u32, cache: State<'_, Arc<AppCache>>) -> CacheStats {
    let clean = sanitize_cache_limit_gb(limit_gb);
    cache.update_settings(|s| s.cache_limit_gb = clean);
    cache.prune_storage_to_limit();
    cache.cache_stats()
}

#[tauri::command]
pub fn clear_cache(cache: State<'_, Arc<AppCache>>) -> CacheStats {
    cache.clear_cache()
}

// ── Google Sign-In & Multi-Account Vault (Async Non-Blocking Popup -> Encrypted Vault) ───

#[tauri::command]
pub fn get_auth_status(
    auth: State<'_, Arc<AuthManager>>,
    ytm: State<'_, Arc<YtmService>>,
) -> AuthStatus {
    auth.enrich_auth_status(ytm.auth_status())
}

#[tauri::command]
pub fn list_saved_accounts(auth: State<'_, Arc<AuthManager>>) -> Vec<SavedAccountSummary> {
    auth.list_saved_accounts()
}

/// CRITICAL P0 FIX: `async fn` + `spawn_blocking` ensures `WebviewWindowBuilder::build()`
/// NEVER executes synchronously on the Windows UI thread, eliminating WebView2 deadlocks!
#[tauri::command]
pub async fn open_google_login(
    app: AppHandle,
    auth: State<'_, Arc<AuthManager>>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<(), String> {
    let auth_arc = Arc::clone(auth.inner());
    let ytm_arc = Arc::clone(ytm.inner());
    tokio::task::spawn_blocking(move || auth_arc.open_google_login_popup(&app, ytm_arc, false))
        .await
        .map_err(|e| format!("Login task join error: {e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn add_google_account(
    app: AppHandle,
    auth: State<'_, Arc<AuthManager>>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<(), String> {
    let auth_arc = Arc::clone(auth.inner());
    let ytm_arc = Arc::clone(ytm.inner());
    tokio::task::spawn_blocking(move || auth_arc.open_google_login_popup(&app, ytm_arc, true))
        .await
        .map_err(|e| format!("Add account task join error: {e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn complete_android_google_login(
    cookies: String,
    app: AppHandle,
    auth: State<'_, Arc<AuthManager>>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<AuthStatus, String> {
    auth.sign_in_with_pasted_cookies(&app, ytm.inner(), &cookies)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn switch_account(
    account_id: String,
    app: AppHandle,
    auth: State<'_, Arc<AuthManager>>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<AuthStatus, String> {
    auth.switch_account(&app, ytm.inner(), &account_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn remove_saved_account(
    account_id: String,
    app: AppHandle,
    auth: State<'_, Arc<AuthManager>>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<AuthStatus, String> {
    auth.remove_saved_account(&app, ytm.inner(), &account_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn sign_out(
    app: AppHandle,
    auth: State<'_, Arc<AuthManager>>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<AuthStatus, String> {
    auth.sign_out(&app, ytm.inner())
        .await
        .map_err(|e| e.to_string())
}

// ── Window & Dedicated Mini-Player Controls (Async, Atomic Show-Before-Hide) ─────────────

#[tauri::command]
pub fn win_start_dragging(app: AppHandle) {
    #[cfg(not(target_os = "android"))]
    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = win.start_dragging();
    }
    #[cfg(target_os = "android")]
    let _ = app;
}

#[tauri::command]
pub fn win_minimize(app: AppHandle) {
    #[cfg(not(target_os = "android"))]
    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = win.minimize();
    }
    #[cfg(target_os = "android")]
    let _ = app;
}

#[tauri::command]
pub fn win_toggle_maximize(app: AppHandle) {
    #[cfg(not(target_os = "android"))]
    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let is_max = win.is_maximized().unwrap_or(false);
        if is_max {
            let _ = win.unmaximize();
        } else {
            let _ = win.maximize();
        }
        let now_max = win.is_maximized().unwrap_or(!is_max);
        let _ = app.emit_to(MAIN_WINDOW_LABEL, "window-maximized", now_max);
    }
    #[cfg(target_os = "android")]
    let _ = app;
}

#[tauri::command]
pub fn win_close(
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
    cache: State<'_, Arc<AppCache>>,
) {
    #[cfg(not(target_os = "android"))]
    if cache.load_settings().close_to_tray {
        if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            win_ctrl.capture_and_save_main(&win);
            let _ = win.hide();
        }
    } else {
        win_ctrl.quit_app_cleanly(&app);
    }
    #[cfg(target_os = "android")]
    {
        let _ = (app, win_ctrl, cache);
    }
}

#[tauri::command]
pub fn get_window_maximized(app: AppHandle) -> bool {
    #[cfg(not(target_os = "android"))]
    {
        app.get_webview_window(MAIN_WINDOW_LABEL)
            .and_then(|w| w.is_maximized().ok())
            .unwrap_or(false)
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        true
    }
}

#[tauri::command]
pub fn win_set_fullscreen(
    fullscreen: bool,
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) -> Result<bool, String> {
    win_ctrl
        .set_fullscreen(&app, fullscreen)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn win_toggle_fullscreen(
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) -> Result<bool, String> {
    win_ctrl.toggle_fullscreen(&app).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_window_fullscreen(
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) -> bool {
    win_ctrl.is_fullscreen(&app)
}

/// CRITICAL P0 FIX: `async fn` + `spawn_blocking` prevents WebView2 creation deadlock on Windows
/// AND enforces atomic show-before-hide with rollback inside `WindowController::enter_mini_player`.
#[tauri::command]
pub async fn enter_mini_player(
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) -> Result<(), String> {
    let ctrl = Arc::clone(win_ctrl.inner());
    tokio::task::spawn_blocking(move || ctrl.enter_mini_player(&app))
        .await
        .map_err(|e| format!("Mini-Player task error: {e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn exit_mini_player(
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) -> Result<(), String> {
    let ctrl = Arc::clone(win_ctrl.inner());
    tokio::task::spawn_blocking(move || ctrl.exit_mini_player(&app))
        .await
        .map_err(|e| format!("Restore Main Window task error: {e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn toggle_mini_player(
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) -> Result<bool, String> {
    let ctrl = Arc::clone(win_ctrl.inner());
    tokio::task::spawn_blocking(move || ctrl.toggle_mini_player(&app))
        .await
        .map_err(|e| format!("Toggle Mini-Player task error: {e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn mini_start_dragging(app: AppHandle) {
    #[cfg(not(target_os = "android"))]
    if let Some(mini) = app.get_webview_window(MINI_WINDOW_LABEL) {
        let _ = mini.start_dragging();
    }
    #[cfg(target_os = "android")]
    let _ = app;
}

/// Fail-safe #2: Clicking Close (X) in the Mini-Player ALWAYS restores the Main Window cleanly!
#[tauri::command]
pub async fn mini_close_to_main(
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) -> Result<(), String> {
    let ctrl = Arc::clone(win_ctrl.inner());
    tokio::task::spawn_blocking(move || ctrl.exit_mini_player(&app))
        .await
        .map_err(|e| format!("Restore Main Window task error: {e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_memory_stats(
    auth: State<'_, Arc<AuthManager>>,
    cache: State<'_, Arc<AppCache>>,
) -> MemoryStats {
    current_memory_stats(auth.is_login_window_active(), cache.art_lru_len())
}

#[tauri::command]
pub fn get_power_status() -> bool {
    crate::windows::is_windows_on_battery()
}

#[tauri::command]
pub fn set_ui_scale(
    scale: f32,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> f32 {
    let clean = sanitize_ui_scale(scale);
    cache.update_settings(|s| s.ui_scale = clean);
    #[cfg(not(target_os = "android"))]
    if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = main.set_zoom(f64::from(clean));
    }
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "ui-scale-changed", clean);
    clean
}

#[tauri::command]
pub fn set_compact_table(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> bool {
    cache.update_settings(|s| s.compact_table = enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "compact-table-changed", enabled);
    enabled
}

#[tauri::command]
pub fn set_karaoke_sweep(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> bool {
    cache.update_settings(|s| s.karaoke_sweep = enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "karaoke-sweep-changed", enabled);
    enabled
}

#[tauri::command]
pub fn set_lyrics_offset_ms(
    offset_ms: i32,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> i32 {
    let clamped = crate::models::sanitize_lyrics_offset_ms(offset_ms);
    cache.update_settings(|s| s.lyrics_offset_ms = clamped);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "lyrics-offset-ms-changed", clamped);
    clamped
}

#[tauri::command]
pub fn pulse_hidden_playback_wake(
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) {
    win_ctrl.pulse_hidden_playback_wake_fallback(&app);
}

// ── Stage 2: Local Search, History Timeline, Wrapped Stats, Smart Playlists,
//    Duplicate Cleaner, Export/Import, New Releases, Audio/Video Switch & Next-Gen Lyrics ──

#[tauri::command]
pub fn search_local_library(
    query: String,
    cache: State<'_, Arc<AppCache>>,
) -> LocalSearchResults {
    cache.search_local_library(&query)
}

#[tauri::command]
pub async fn get_play_history(
    limit: Option<u32>,
    query: Option<String>,
    cache: State<'_, Arc<AppCache>>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<Vec<PlayHistoryEntry>, String> {
    let max_limit = limit.unwrap_or(200).clamp(1, 500);
    let local = cache.get_play_history(max_limit, query.as_deref());
    let cloud = Box::pin(ytm.fetch_cloud_history(max_limit as usize))
        .await
        .unwrap_or_default();
    if cloud.is_empty() {
        return Ok(local);
    }

    let q_low = query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let now_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut local_by_id: std::collections::HashMap<&str, &PlayHistoryEntry> =
        std::collections::HashMap::with_capacity(local.len());
    for entry in &local {
        local_by_id.entry(entry.track_id.as_str()).or_insert(entry);
    }

    let mut merged: Vec<PlayHistoryEntry> = Vec::with_capacity(max_limit as usize);
    let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for (idx, t) in cloud.into_iter().enumerate() {
        if t.id.is_empty() || !seen_ids.insert(t.id.clone()) {
            continue;
        }
        if let Some(ref ql) = q_low {
            let matches = t.title.to_lowercase().contains(ql)
                || t.artist.to_lowercase().contains(ql)
                || t.album.as_deref().unwrap_or("").to_lowercase().contains(ql);
            if !matches {
                continue;
            }
        }
        let local_match = local_by_id.get(t.id.as_str()).copied();
        let dur_secs = if t.duration_secs > 0 {
            t.duration_secs
        } else {
            local_match.map(|e| e.duration_secs).unwrap_or(0)
        };
        let art_url = if !t.artwork_url.is_empty() {
            t.artwork_url
        } else {
            local_match
                .map(|e| e.artwork_url.clone())
                .unwrap_or_default()
        };
        merged.push(PlayHistoryEntry {
            id: local_match.map(|e| e.id).unwrap_or(-(idx as i64 + 1)),
            track_id: t.id,
            title: t.title,
            artist: t.artist,
            album: t.album.unwrap_or_default(),
            artwork_url: art_url,
            duration_secs: dur_secs,
            played_at: local_match
                .map(|e| e.played_at)
                .unwrap_or_else(|| now_ts.saturating_sub((idx as i64) * 60)),
            listen_secs: local_match
                .map(|e| e.listen_secs)
                .unwrap_or(dur_secs),
            bpm: local_match
                .map(|e| e.bpm)
                .unwrap_or_else(|| t.bpm.unwrap_or(0.0)),
        });
        if merged.len() >= max_limit as usize {
            return Ok(merged);
        }
    }

    for entry in local {
        if seen_ids.insert(entry.track_id.clone()) {
            merged.push(entry);
            if merged.len() >= max_limit as usize {
                break;
            }
        }
    }

    Ok(merged)
}

#[tauri::command]
pub fn clear_play_history(cache: State<'_, Arc<AppCache>>) {
    cache.clear_play_history();
}

#[tauri::command]
pub fn get_recent_queues(cache: State<'_, Arc<AppCache>>) -> Vec<RecentQueueSnapshot> {
    cache.load_recent_queues()
}

#[tauri::command]
pub fn restore_recent_queue(
    index: usize,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<usize, String> {
    engine.inner().restore_recent_queue(index)
}

#[tauri::command]
pub fn get_listening_stats(
    range: Option<String>,
    cache: State<'_, Arc<AppCache>>,
) -> ListeningStats {
    cache.get_listening_stats(range.as_deref().unwrap_or("30d"))
}

#[tauri::command]
pub fn list_smart_playlists(cache: State<'_, Arc<AppCache>>) -> Vec<SmartPlaylistDef> {
    cache.list_smart_playlists()
}

#[tauri::command]
pub fn save_smart_playlist(
    def: SmartPlaylistDef,
    cache: State<'_, Arc<AppCache>>,
) -> Vec<SmartPlaylistDef> {
    cache.save_smart_playlist(def)
}

#[tauri::command]
pub fn delete_smart_playlist(
    id: String,
    cache: State<'_, Arc<AppCache>>,
) -> Vec<SmartPlaylistDef> {
    cache.delete_smart_playlist(&id)
}

#[tauri::command]
pub fn evaluate_smart_playlist(
    id: String,
    cache: State<'_, Arc<AppCache>>,
) -> Result<CollectionDetail, String> {
    cache
        .evaluate_smart_playlist(&id)
        .ok_or_else(|| "Smart playlist not found".to_string())
}

#[tauri::command]
pub async fn find_playlist_duplicates(
    playlist_id: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<Vec<DuplicateTrackGroup>, String> {
    Box::pin(ytm.find_playlist_duplicates(&playlist_id))
        .await
        .map_err(|e| e.to_string())
}

fn sanitize_download_stem(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '(' | ')') {
            out.push(ch);
        } else if ch == '/' || ch == '\\' || ch == ':' {
            out.push('-');
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        "playlist-export".to_string()
    } else {
        trimmed
    }
}

fn resolve_downloads_dir(app: &AppHandle) -> std::path::PathBuf {
    if let Ok(dir) = app.path().download_dir() {
        return dir;
    }
    #[cfg(target_os = "windows")]
    if let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        return std::path::PathBuf::from(profile).join("Downloads");
    }
    #[cfg(not(target_os = "windows"))]
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return std::path::PathBuf::from(home).join("Downloads");
    }
    std::env::temp_dir()
}

#[tauri::command]
pub async fn export_playlist_file(
    playlist_id: String,
    format: String,
    app: AppHandle,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<String, String> {
    let (title, content, ext) = Box::pin(ytm.export_playlist_content(&playlist_id, &format))
        .await
        .map_err(|e| e.to_string())?;
    let dir = resolve_downloads_dir(&app);
    let _ = std::fs::create_dir_all(&dir);
    let stem = sanitize_download_stem(&title);
    let mut target = dir.join(format!("{stem}.{ext}"));
    if target.exists() {
        for idx in 1..=99 {
            let cand = dir.join(format!("{stem} ({idx}).{ext}"));
            if !cand.exists() {
                target = cand;
                break;
            }
        }
    }
    std::fs::write(&target, content.as_bytes())
        .map_err(|e| format!("Failed writing export file: {e}"))?;
    Ok(target.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn import_playlist_content(
    name: String,
    format: String,
    content: String,
    app: AppHandle,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<ImportPlaylistResult, String> {
    let app_ev = app.clone();
    Box::pin(ytm.import_playlist_content(
        &name,
        &format,
        &content,
        move |ev: ImportProgressEvent| {
            let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "import-progress", &ev);
        },
    ))
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn fetch_new_releases(
    force_refresh: Option<bool>,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<Vec<NewReleaseItem>, String> {
    Ok(Box::pin(ytm.fetch_new_releases(force_refresh.unwrap_or(false))).await)
}

#[tauri::command]
pub async fn find_alternate_track_version(
    track: Track,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<Option<Track>, String> {
    Ok(Box::pin(ytm.find_alternate_track_version(&track)).await)
}

#[tauri::command]
pub fn switch_track_version(
    track: Track,
    manual_video_lock: Option<bool>,
    engine: State<'_, Arc<AudioEngine>>,
) {
    if manual_video_lock == Some(true) {
        engine.set_manual_video_lock(Some(track.id.clone()));
    } else {
        engine.set_manual_video_lock(None);
    }
    engine
        .inner()
        .replace_current_track_preserving_position(track);
}

#[tauri::command]
pub async fn search_by_lyrics(
    snippet: String,
    ytm: State<'_, Arc<YtmService>>,
) -> Result<Vec<LyricsSearchHit>, String> {
    Box::pin(ytm.search_by_lyrics(&snippet))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_debug_hud_stats(
    auth: State<'_, Arc<AuthManager>>,
    cache: State<'_, Arc<AppCache>>,
    engine: State<'_, Arc<AudioEngine>>,
    os: State<'_, Arc<OsIntegration>>,
    portable: State<'_, PortableModeState>,
    game_mode: State<'_, GameModeState>,
) -> DebugHudStats {
    let snap = engine.snapshot();
    DebugHudStats {
        memory: current_memory_stats(auth.is_login_window_active(), cache.art_lru_len()),
        cache: cache.cache_stats(),
        live_audio: engine.current_live_audio(),
        is_playing: snap.is_playing,
        active_deck: snap.active_deck,
        automix_plan: snap.automix_plan,
        discord_status: os.discord_status(),
        portable_mode: portable.0,
        game_mode_active: game_mode.0.load(Ordering::Relaxed),
    }
}

// ── Stage 3: Audio Preference, i18n, Theme Studio, Mini Modes,
//    Proxy, Update Channels, DJ-Set Curator, Scrobbling & Optional MIDI ─────────────────

#[tauri::command]
pub fn set_prefer_audio_version(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> bool {
    cache.update_settings(|s| s.prefer_audio_version = enabled);
    engine.set_prefer_audio_version(enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "prefer-audio-version-changed", enabled);
    enabled
}

#[tauri::command]
pub fn set_ui_lang(
    lang: String,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> String {
    let clean = sanitize_ui_lang(&lang);
    cache.update_settings(|s| s.ui_lang = clean.clone());
    crate::ytm::set_innertube_hl(&clean);
    cache.clear_localized_feed_cache();
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "ui-lang-changed", &clean);
    #[cfg(not(target_os = "android"))]
    if app.get_webview_window(MINI_WINDOW_LABEL).is_some() {
        let _ = app.emit_to(MINI_WINDOW_LABEL, "ui-lang-changed", &clean);
    }
    clean
}

#[tauri::command]
pub fn set_theme_preset(
    preset: String,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> String {
    let clean = sanitize_theme_preset(&preset);
    let is_oled = clean == "oled_black";
    let is_winter = matches!(
        clean.as_str(),
        "winter_frost" | "rainy_window" | "aurora_borealis" | "cyberpunk_neon"
    );
    cache.update_settings(|s| {
        s.theme_preset = clean.clone();
        s.oled_black = is_oled;
        s.winter_vibe = is_winter;
    });
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "theme-preset-changed", &clean);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "oled-black-changed", is_oled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "winter-vibe-changed", is_winter);
    #[cfg(not(target_os = "android"))]
    if app.get_webview_window(MINI_WINDOW_LABEL).is_some() {
        let _ = app.emit_to(MINI_WINDOW_LABEL, "theme-preset-changed", &clean);
        let _ = app.emit_to(MINI_WINDOW_LABEL, "oled-black-changed", is_oled);
    }
    clean
}

#[tauri::command]
pub fn get_custom_theme(cache: State<'_, Arc<AppCache>>) -> CustomThemeOverrides {
    cache.load_custom_theme()
}

#[tauri::command]
pub fn create_sample_theme_toml(cache: State<'_, Arc<AppCache>>) -> Result<String, String> {
    cache
        .create_sample_theme_toml()
        .map_err(|e| format!("Failed creating theme.toml: {e}"))
}

#[tauri::command]
pub fn set_hidden_home_sections(
    sections: Vec<String>,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> Vec<String> {
    let updated = cache.update_settings(|s| s.hidden_home_sections = sections);
    let _ = app.emit_to(
        MAIN_WINDOW_LABEL,
        "hidden-home-sections-changed",
        &updated.hidden_home_sections,
    );
    updated.hidden_home_sections
}

#[tauri::command]
pub fn set_mini_appearance(
    mode: Option<String>,
    opacity: Option<f32>,
    app: AppHandle,
    win_ctrl: State<'_, Arc<WindowController>>,
) -> (String, f32) {
    win_ctrl.set_mini_appearance(&app, mode, opacity)
}

#[tauri::command]
pub fn set_proxy_url(
    proxy_url: String,
    cache: State<'_, Arc<AppCache>>,
) -> Result<String, String> {
    cache.set_proxy_url(&proxy_url).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_update_channel(
    channel: String,
    cache: State<'_, Arc<AppCache>>,
) -> String {
    let clean = sanitize_update_channel(&channel);
    cache.update_settings(|s| s.update_channel = clean.clone());
    clean
}

#[tauri::command]
pub fn set_dj_set_mode(
    enabled: bool,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> bool {
    cache.update_settings(|s| s.dj_set_mode = enabled);
    engine.set_dj_set_mode(enabled);
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "dj-set-mode-changed", enabled);
    enabled
}

#[tauri::command]
pub fn set_dj_set_vibe(
    vibe: String,
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> String {
    let clean = sanitize_dj_set_vibe(&vibe);
    cache.update_settings(|s| s.dj_set_vibe = clean.clone());
    engine.set_dj_set_vibe(clean.clone());
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "dj-set-vibe-changed", &clean);
    clean
}

#[tauri::command]
pub fn remix_dj_queue(
    _app: AppHandle,
    engine: State<'_, Arc<AudioEngine>>,
) -> usize {
    engine.remix_dj_queue()
}

#[tauri::command]
pub fn get_scrobble_status(scrobbler: State<'_, Arc<ScrobbleService>>) -> ScrobbleStatus {
    scrobbler.status()
}

#[tauri::command]
pub fn save_scrobble_settings(
    settings: ScrobbleSettings,
    scrobbler: State<'_, Arc<ScrobbleService>>,
) -> Result<ScrobbleStatus, String> {
    scrobbler
        .update_settings(settings)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn clear_scrobble_credentials(
    target: String,
    scrobbler: State<'_, Arc<ScrobbleService>>,
) -> Result<ScrobbleStatus, String> {
    scrobbler
        .clear_credentials(&target)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn test_scrobble_connection(
    target: String,
    scrobbler: State<'_, Arc<ScrobbleService>>,
) -> Result<String, String> {
    scrobbler.test_connection(&target).await
}

#[tauri::command]
pub fn get_midi_status(midi: State<'_, Arc<MidiController>>) -> MidiStatus {
    midi.status()
}

#[tauri::command]
pub fn connect_midi_port(
    port_name: String,
    app: AppHandle,
    midi: State<'_, Arc<MidiController>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<MidiStatus, String> {
    midi.connect_port(app, Arc::clone(engine.inner()), &port_name)
}

#[tauri::command]
pub fn disconnect_midi(midi: State<'_, Arc<MidiController>>) -> MidiStatus {
    midi.disconnect()
}

#[tauri::command]
pub fn start_midi_learn(action: String, midi: State<'_, Arc<MidiController>>) -> MidiStatus {
    midi.start_learn(&action)
}

#[tauri::command]
pub fn clear_midi_binding(action: String, midi: State<'_, Arc<MidiController>>) -> MidiStatus {
    midi.clear_binding(&action)
}

// ── Cryptographically Signed Automatic In-App Updates (Releases-Only GitHub Workflow) ────

const RELEASES_URL_PREFIX: &str = "https://github.com/olegmalskiy-cell/YoutubeMusicRust/";
const RELEASES_DOWNLOAD_PREFIX: &str =
    "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/download/";
const RELEASES_LATEST_URL: &str =
    "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/latest";
const UPDATER_STABLE_MANIFEST: &str =
    "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/latest/download/latest.json";
#[cfg(not(target_os = "android"))]
const UPDATER_BETA_MANIFEST: &str =
    "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/latest/download/beta.json";
pub const UPDATER_PUBKEY_B64: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDM2OUE2ODQ4RDA4RkYxRjEKUldUeDhZL1FTR2lhTnE1MVpsRXRHN1FtRUNUVXllT0NkNm1XWkRqMTdLNlJGZStVTzRuRmN4Yk8K";

#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
struct AndroidPlatformEntry {
    url: String,
    #[serde(default)]
    sha256: String,
}

#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
struct AndroidReleaseManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    pub_date: Option<String>,
    #[serde(default)]
    platforms: std::collections::HashMap<String, AndroidPlatformEntry>,
}

pub fn parse_semver_triple(v: &str) -> Option<(u64, u64, u64)> {
    let core = v
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()?
        .trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_semver(current: &str, candidate: &str) -> bool {
    match (parse_semver_triple(current), parse_semver_triple(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub fn validate_apk_download_url(url: &str) -> Result<&str, String> {
    let trimmed = validate_release_url(url)?;
    if !trimmed.starts_with(RELEASES_DOWNLOAD_PREFIX) || !trimmed.ends_with(".apk") {
        return Err("Refused to download APK outside official release downloads".to_string());
    }
    Ok(trimmed)
}

pub fn android_manifest_platform_key(arch: &str) -> &'static str {
    if arch == "arm" {
        "android-tv-armv7"
    } else {
        "android-tv-universal"
    }
}

pub fn normalize_sha256_hex(hex: &str) -> Option<String> {
    let cleaned = hex.trim().to_ascii_lowercase();
    if cleaned.len() == 64 && cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(cleaned)
    } else {
        None
    }
}

pub fn verify_sha256_hex(actual_hex: &str, expected_hex: &str) -> Result<(), String> {
    let expected = normalize_sha256_hex(expected_hex)
        .ok_or_else(|| "Release manifest missing valid SHA-256 checksum".to_string())?;
    let actual = normalize_sha256_hex(actual_hex)
        .ok_or_else(|| "Computed SHA-256 checksum is invalid".to_string())?;
    if actual != expected {
        return Err(format!(
            "APK SHA-256 checksum mismatch (expected {expected}, got {actual})"
        ));
    }
    Ok(())
}

#[cfg(target_os = "android")]
fn select_android_platform_entry<'a>(
    manifest: &'a AndroidReleaseManifest,
) -> Option<&'a AndroidPlatformEntry> {
    let primary = android_manifest_platform_key(std::env::consts::ARCH);
    manifest
        .platforms
        .get(primary)
        .or_else(|| manifest.platforms.get("android-tv-universal"))
}

#[cfg(not(target_os = "android"))]
fn manifest_url_for_channel(channel: &str) -> &'static str {
    if sanitize_update_channel(channel) == "beta" {
        UPDATER_BETA_MANIFEST
    } else {
        UPDATER_STABLE_MANIFEST
    }
}

#[cfg(not(target_os = "android"))]
fn build_channel_updater(
    app: &AppHandle,
    channel: &str,
) -> Result<tauri_plugin_updater::Updater, String> {
    let manifest_url = manifest_url_for_channel(channel);
    let parsed = tauri::Url::parse(manifest_url).map_err(|e| e.to_string())?;
    app.updater_builder()
        .endpoints(vec![parsed])
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())
}

/// Detects a system-installed Linux `.deb` package that can self-update via `pkexec apt-get`.
#[cfg(target_os = "linux")]
fn is_linux_deb_pkexec_install() -> bool {
    if std::env::var_os("APPIMAGE").is_some() {
        return false;
    }
    let has_pkexec = std::path::Path::new("/usr/bin/pkexec").is_file();
    let has_apt = std::path::Path::new("/usr/bin/apt-get").is_file();
    let installed_under_usr = std::env::current_exe()
        .ok()
        .map(|p| p.starts_with("/usr/"))
        .unwrap_or(false);
    has_pkexec && has_apt && installed_under_usr
}

#[cfg(not(target_os = "android"))]
fn can_auto_install_updates() -> bool {
    #[cfg(target_os = "windows")]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("APPIMAGE").is_some() || is_linux_deb_pkexec_install()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        true
    }
}

fn validate_release_url(url: &str) -> Result<&str, String> {
    let trimmed = url.trim();
    if !trimmed.starts_with(RELEASES_URL_PREFIX) {
        return Err("Refused to open URL outside official releases repository".to_string());
    }
    if trimmed.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '"' | '\'' | '`' | '$' | '&' | '|' | ';' | '<' | '>')
    }) {
        return Err("Refused to open malformed release URL".to_string());
    }
    Ok(trimmed)
}

#[cfg(not(target_os = "android"))]
pub fn validate_deb_download_url(url: &str) -> Result<&str, String> {
    let trimmed = validate_release_url(url)?;
    if !trimmed.starts_with(RELEASES_DOWNLOAD_PREFIX) || !trimmed.ends_with(".deb") {
        return Err("Refused to download .deb outside official release downloads".to_string());
    }
    Ok(trimmed)
}

/// Cryptographically verifies a downloaded payload against a Tauri/minisign Ed25519 signature
/// (accepts both Base64-wrapped `.sig` text from `latest.json` and raw 4-line minisign text).
#[cfg(not(target_os = "android"))]
pub fn verify_minisign_payload(
    data: &[u8],
    signature_str: &str,
    pubkey_b64: &str,
) -> Result<(), String> {
    use base64::Engine as _;

    let pk_bytes = base64::engine::general_purpose::STANDARD
        .decode(pubkey_b64.trim())
        .map_err(|e| format!("Invalid updater public key base64: {e}"))?;
    let pk_text = String::from_utf8(pk_bytes)
        .map_err(|e| format!("Invalid updater public key UTF-8: {e}"))?;
    let pubkey = minisign_verify::PublicKey::decode(&pk_text)
        .map_err(|e| format!("Invalid minisign public key: {e}"))?;

    let trimmed_sig = signature_str.trim();
    let sig_decoded_text = base64::engine::general_purpose::STANDARD
        .decode(trimmed_sig)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .filter(|s| s.contains("untrusted comment:"));
    let sig_text = sig_decoded_text.as_deref().unwrap_or(trimmed_sig);
    let signature = minisign_verify::Signature::decode(sig_text)
        .map_err(|e| format!("Invalid minisign signature format: {e}"))?;

    pubkey
        .verify(data, &signature, false)
        .map_err(|e| format!("Cryptographic signature verification failed: {e}"))
}

#[cfg(target_os = "linux")]
#[derive(serde::Deserialize)]
struct DebPlatformEntry {
    url: String,
    signature: String,
}

#[cfg(target_os = "linux")]
#[derive(serde::Deserialize)]
struct DebReleaseManifest {
    version: String,
    platforms: std::collections::HashMap<String, DebPlatformEntry>,
}

#[cfg(target_os = "linux")]
async fn download_and_install_linux_deb(
    app: &AppHandle,
    channel: &str,
    cache: &Arc<AppCache>,
    win_ctrl: &Arc<WindowController>,
    engine: &Arc<AudioEngine>,
) -> Result<(), String> {
    let manifest_url = manifest_url_for_channel(channel);
    let client = reqwest::Client::builder()
        .user_agent("YouTubeMusicDesktop/1.0 (Linux Deb Updater)")
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let manifest: DebReleaseManifest = client
        .get(manifest_url)
        .send()
        .await
        .map_err(|e| format!("Failed fetching release manifest: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Release manifest HTTP error: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Invalid release manifest JSON: {e}"))?;

    let deb_entry = manifest
        .platforms
        .get("linux-x86_64-deb")
        .ok_or_else(|| {
            "Signed .deb update entry is not available in this release yet; download the .deb from Releases."
                .to_string()
        })?;
    let deb_url = validate_deb_download_url(&deb_entry.url)?;

    let _ = app.emit_to(
        MAIN_WINDOW_LABEL,
        "update-progress",
        UpdateProgressEvent {
            downloaded: 0,
            total: None,
            percent: 0,
        },
    );

    let mut resp = client
        .get(deb_url)
        .send()
        .await
        .map_err(|e| format!("Failed downloading .deb update: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Failed downloading .deb update: {e}"))?;

    let content_len = resp.content_length();
    const MAX_DEB_BYTES: usize = 100 * 1024 * 1024;
    let mut deb_bytes: Vec<u8> =
        Vec::with_capacity(content_len.unwrap_or(8 * 1024 * 1024).min(MAX_DEB_BYTES as u64) as usize);
    let mut downloaded: u64 = 0;
    let mut last_percent: u8 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download interrupted: {e}"))?
    {
        if deb_bytes.len().saturating_add(chunk.len()) > MAX_DEB_BYTES {
            return Err("Downloaded .deb exceeds maximum allowed size".to_string());
        }
        deb_bytes.extend_from_slice(&chunk);
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        let percent = content_len
            .filter(|&tot| tot > 0)
            .map(|tot| ((downloaded.saturating_mul(95)) / tot).min(95) as u8)
            .unwrap_or(0);
        let now = Instant::now();
        if percent >= last_percent.saturating_add(2)
            || now.duration_since(last_emit) >= Duration::from_millis(120)
        {
            last_percent = percent;
            last_emit = now;
            let _ = app.emit_to(
                MAIN_WINDOW_LABEL,
                "update-progress",
                UpdateProgressEvent {
                    downloaded,
                    total: content_len,
                    percent,
                },
            );
        }
    }

    // Strictly verify Ed25519 minisign signature BEFORE writing or invoking pkexec!
    verify_minisign_payload(&deb_bytes, &deb_entry.signature, UPDATER_PUBKEY_B64)?;

    let safe_ver: String = manifest
        .version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let safe_ver = if safe_ver.is_empty() {
        "latest".to_string()
    } else {
        safe_ver
    };
    let deb_path = std::path::PathBuf::from(format!("/tmp/ytm-desktop-update-{safe_ver}.deb"));
    std::fs::write(&deb_path, &deb_bytes)
        .map_err(|e| format!("Failed writing verified .deb to /tmp: {e}"))?;

    let _ = app.emit_to(
        MAIN_WINDOW_LABEL,
        "update-progress",
        UpdateProgressEvent {
            downloaded,
            total: content_len.or(Some(downloaded)),
            percent: 98,
        },
    );

    let deb_path_arg = deb_path.to_string_lossy().into_owned();
    let install_res = tokio::task::spawn_blocking(move || {
        std::process::Command::new("/usr/bin/pkexec")
            .args([
                "/usr/bin/apt-get",
                "install",
                "-y",
                "--allow-downgrades",
                &deb_path_arg,
            ])
            .output()
    })
    .await
    .map_err(|e| format!("Installer task error: {e}"));

    // Always clean up the temporary .deb file.
    let _ = std::fs::remove_file(&deb_path);

    let output = install_res?.map_err(|e| {
        format!("Could not launch system installer (pkexec): {e}. Download the .deb from GitHub Releases.")
    })?;

    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        if code == 126 || code == 127 {
            return Err(
                "Update cancelled (authentication dismissed). You can also download the .deb from GitHub Releases."
                    .to_string(),
            );
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit code {code}")
        } else {
            stderr.lines().last().unwrap_or(&stderr).to_string()
        };
        return Err(format!(
            "Package installation failed ({detail}). You can also download the .deb from GitHub Releases."
        ));
    }

    let _ = app.emit_to(
        MAIN_WINDOW_LABEL,
        "update-progress",
        UpdateProgressEvent {
            downloaded,
            total: content_len.or(Some(downloaded)),
            percent: 100,
        },
    );
    engine.shutdown();
    cache.flush_and_checkpoint();
    win_ctrl.mark_quitting();
    app.restart();
}

#[tauri::command]
pub fn get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
) -> Result<UpdateCheckResult, String> {
    #[cfg(target_os = "android")]
    {
        let _ = (app, cache);
        Box::pin(async move {
            let current_version = env!("CARGO_PKG_VERSION").to_string();
            let release_url = RELEASES_LATEST_URL.to_string();
            let client = match reqwest::Client::builder()
                .user_agent("YouTubeMusicTV/1.0 (Android TV OTA Updater)")
                .timeout(Duration::from_secs(8))
                .build()
            {
                Ok(c) => c,
                Err(_) => {
                    return Ok(UpdateCheckResult {
                        available: false,
                        current_version,
                        latest_version: None,
                        notes: None,
                        date: None,
                        can_auto_install: true,
                        release_url,
                        offline: true,
                    });
                }
            };

            let resp = match client.get(UPDATER_STABLE_MANIFEST).send().await {
                Ok(r) => r,
                Err(err) => {
                    tracing::debug!(?err, "Android TV update check failed (network)");
                    return Ok(UpdateCheckResult {
                        available: false,
                        current_version,
                        latest_version: None,
                        notes: None,
                        date: None,
                        can_auto_install: true,
                        release_url,
                        offline: true,
                    });
                }
            };
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                return Ok(UpdateCheckResult {
                    available: false,
                    current_version,
                    latest_version: None,
                    notes: None,
                    date: None,
                    can_auto_install: true,
                    release_url,
                    offline: false,
                });
            }
            let manifest: AndroidReleaseManifest = match resp.error_for_status() {
                Ok(ok_resp) => match ok_resp.json().await {
                    Ok(m) => m,
                    Err(err) => {
                        tracing::debug!(?err, "Android TV update manifest parse error");
                        return Ok(UpdateCheckResult {
                            available: false,
                            current_version,
                            latest_version: None,
                            notes: None,
                            date: None,
                            can_auto_install: true,
                            release_url,
                            offline: false,
                        });
                    }
                },
                Err(err) => {
                    tracing::debug!(?err, "Android TV update manifest HTTP error");
                    return Ok(UpdateCheckResult {
                        available: false,
                        current_version,
                        latest_version: None,
                        notes: None,
                        date: None,
                        can_auto_install: true,
                        release_url,
                        offline: true,
                    });
                }
            };

            let valid_entry = select_android_platform_entry(&manifest).filter(|entry| {
                validate_apk_download_url(&entry.url).is_ok()
                    && normalize_sha256_hex(&entry.sha256).is_some()
            });

            if is_newer_semver(&current_version, &manifest.version) && valid_entry.is_some() {
                Ok(UpdateCheckResult {
                    available: true,
                    current_version,
                    latest_version: Some(manifest.version),
                    notes: manifest.notes,
                    date: manifest.pub_date,
                    can_auto_install: true,
                    release_url,
                    offline: false,
                })
            } else {
                Ok(UpdateCheckResult {
                    available: false,
                    current_version,
                    latest_version: None,
                    notes: None,
                    date: None,
                    can_auto_install: true,
                    release_url,
                    offline: false,
                })
            }
        })
        .await
    }
    #[cfg(not(target_os = "android"))]
    {
        let cache_arc = Arc::clone(cache.inner());
        Box::pin(async move {
            let current_version = env!("CARGO_PKG_VERSION").to_string();
            let can_auto_install = can_auto_install_updates();
            let release_url = RELEASES_LATEST_URL.to_string();
            let channel = cache_arc.load_settings().update_channel;

            let updater = match build_channel_updater(&app, &channel) {
                Ok(u) => u,
                Err(err) => {
                    tracing::debug!(?err, "Updater unavailable");
                    return Ok(UpdateCheckResult {
                        available: false,
                        current_version,
                        latest_version: None,
                        notes: None,
                        date: None,
                        can_auto_install,
                        release_url,
                        offline: true,
                    });
                }
            };

            match updater.check().await {
                Ok(Some(update)) => Ok(UpdateCheckResult {
                    available: true,
                    current_version,
                    latest_version: Some(update.version.clone()),
                    notes: update.body.clone(),
                    date: update.date.map(|d| d.to_string()),
                    can_auto_install,
                    release_url,
                    offline: false,
                }),
                Ok(None) => Ok(UpdateCheckResult {
                    available: false,
                    current_version,
                    latest_version: None,
                    notes: None,
                    date: None,
                    can_auto_install,
                    release_url,
                    offline: false,
                }),
                Err(err) => {
                    let msg = err.to_string().to_ascii_lowercase();
                    // 404 / no release published yet is not an error or offline condition.
                    let is_no_release = msg.contains("404")
                        || msg.contains("not found")
                        || msg.contains("valid release json")
                        || msg.contains("no release");
                    tracing::debug!(?err, is_no_release, "Update check returned no update");
                    Ok(UpdateCheckResult {
                        available: false,
                        current_version,
                        latest_version: None,
                        notes: None,
                        date: None,
                        can_auto_install,
                        release_url,
                        offline: !is_no_release,
                    })
                }
            }
        })
        .await
    }
}

#[tauri::command]
pub async fn download_and_install_update(
    app: AppHandle,
    cache: State<'_, Arc<AppCache>>,
    win_ctrl: State<'_, Arc<WindowController>>,
    engine: State<'_, Arc<AudioEngine>>,
) -> Result<Option<String>, String> {
    #[cfg(target_os = "android")]
    {
        let _ = (win_ctrl, engine);
        let cache_arc = Arc::clone(cache.inner());
        Box::pin(async move {
            use sha2::{Digest, Sha256};
            use tokio::io::AsyncWriteExt;

            let client = reqwest::Client::builder()
                .user_agent("YouTubeMusicTV/1.0 (Android TV OTA Updater)")
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(180))
                .build()
                .map_err(|e| format!("HTTP client error: {e}"))?;

            let manifest: AndroidReleaseManifest = client
                .get(UPDATER_STABLE_MANIFEST)
                .send()
                .await
                .map_err(|e| format!("Failed fetching update manifest: {e}"))?
                .error_for_status()
                .map_err(|e| format!("Update manifest HTTP error: {e}"))?
                .json()
                .await
                .map_err(|e| format!("Invalid update manifest JSON: {e}"))?;

            if !is_newer_semver(env!("CARGO_PKG_VERSION"), &manifest.version) {
                return Err("Application is already up to date.".to_string());
            }

            let entry = select_android_platform_entry(&manifest).ok_or_else(|| {
                "Android TV APK entry is not available in this release manifest.".to_string()
            })?;
            let apk_url = validate_apk_download_url(&entry.url)?.to_string();
            let expected_sha = normalize_sha256_hex(&entry.sha256)
                .ok_or_else(|| "Release manifest missing valid SHA-256 checksum.".to_string())?;

            let cache_dir = app
                .path()
                .app_cache_dir()
                .map_err(|e| format!("Cannot resolve Android app cache dir: {e}"))?;
            tokio::fs::create_dir_all(&cache_dir)
                .await
                .map_err(|e| format!("Failed creating cache dir: {e}"))?;
            let apk_path = cache_dir.join("ytm-update.apk");
            let _ = tokio::fs::remove_file(&apk_path).await;

            let _ = app.emit_to(
                MAIN_WINDOW_LABEL,
                "update-progress",
                UpdateProgressEvent {
                    downloaded: 0,
                    total: None,
                    percent: 0,
                },
            );

            let mut resp = client
                .get(&apk_url)
                .send()
                .await
                .map_err(|e| format!("Failed downloading APK update: {e}"))?
                .error_for_status()
                .map_err(|e| format!("APK download HTTP error: {e}"))?;

            let content_len = resp.content_length();
            const MAX_APK_BYTES: u64 = 120 * 1024 * 1024;
            if let Some(len) = content_len
                && len > MAX_APK_BYTES
            {
                return Err("Update APK exceeds maximum allowed size.".to_string());
            }

            let mut file = tokio::fs::File::create(&apk_path)
                .await
                .map_err(|e| format!("Failed creating APK cache file: {e}"))?;
            let mut hasher = Sha256::new();
            let mut downloaded: u64 = 0;
            let mut last_percent: u8 = 0;
            let mut last_emit = Instant::now() - Duration::from_secs(1);

            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("APK download interrupted: {e}"))?
            {
                downloaded = downloaded.saturating_add(chunk.len() as u64);
                if downloaded > MAX_APK_BYTES {
                    drop(file);
                    let _ = tokio::fs::remove_file(&apk_path).await;
                    return Err("Update APK exceeds maximum allowed size.".to_string());
                }
                hasher.update(&chunk);
                if let Err(e) = file.write_all(&chunk).await {
                    drop(file);
                    let _ = tokio::fs::remove_file(&apk_path).await;
                    return Err(format!("Failed writing APK to cache: {e}"));
                }

                let percent = content_len
                    .filter(|&tot| tot > 0)
                    .map(|tot| ((downloaded.saturating_mul(98)) / tot).min(98) as u8)
                    .unwrap_or(0);
                let now = Instant::now();
                if percent >= last_percent.saturating_add(2)
                    || now.duration_since(last_emit) >= Duration::from_millis(120)
                {
                    last_percent = percent;
                    last_emit = now;
                    let _ = app.emit_to(
                        MAIN_WINDOW_LABEL,
                        "update-progress",
                        UpdateProgressEvent {
                            downloaded,
                            total: content_len,
                            percent,
                        },
                    );
                }
            }
            if let Err(e) = file.flush().await {
                drop(file);
                let _ = tokio::fs::remove_file(&apk_path).await;
                return Err(format!("Failed flushing APK file: {e}"));
            }
            drop(file);

            let actual_hex: String = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if let Err(err) = verify_sha256_hex(&actual_hex, &expected_sha) {
                let _ = tokio::fs::remove_file(&apk_path).await;
                return Err(err);
            }

            cache_arc.flush_and_checkpoint();
            let _ = app.emit_to(
                MAIN_WINDOW_LABEL,
                "update-progress",
                UpdateProgressEvent {
                    downloaded,
                    total: content_len.or(Some(downloaded)),
                    percent: 100,
                },
            );

            Ok(Some(apk_path.to_string_lossy().into_owned()))
        })
        .await
    }
    #[cfg(not(target_os = "android"))]
    {
        let cache_arc = Arc::clone(cache.inner());
        let win_arc = Arc::clone(win_ctrl.inner());
        let engine_arc = Arc::clone(engine.inner());
        Box::pin(async move {
            if !can_auto_install_updates() {
                return Err(
                    "System .deb package cannot self-replace; download the latest .deb from Releases."
                        .to_string(),
                );
            }

            let channel = cache_arc.load_settings().update_channel;

            #[cfg(target_os = "linux")]
            if is_linux_deb_pkexec_install() {
                download_and_install_linux_deb(
                    &app,
                    &channel,
                    &cache_arc,
                    &win_arc,
                    &engine_arc,
                )
                .await?;
                return Ok(None);
            }

            let updater = build_channel_updater(&app, &channel)
                .map_err(|e| format!("Updater initialization failed: {e}"))?;
            let Some(update) = updater
                .check()
                .await
                .map_err(|e| format!("Update check failed: {e}"))?
            else {
                return Err("Application is already up to date.".to_string());
            };

            let app_prog = app.clone();
            let app_done = app.clone();
            let cache_done = Arc::clone(&cache_arc);
            let win_done = Arc::clone(&win_arc);
            let engine_done = Arc::clone(&engine_arc);

            let mut downloaded: u64 = 0;
            let mut last_percent: u8 = 0;
            let mut last_emit = Instant::now() - Duration::from_secs(1);

            let _ = app.emit_to(
                MAIN_WINDOW_LABEL,
                "update-progress",
                UpdateProgressEvent {
                    downloaded: 0,
                    total: None,
                    percent: 0,
                },
            );

            update
                .download_and_install(
                    move |chunk_len, content_len| {
                        downloaded = downloaded.saturating_add(chunk_len as u64);
                        let percent = content_len
                            .filter(|&tot| tot > 0)
                            .map(|tot| ((downloaded.saturating_mul(100)) / tot).min(99) as u8)
                            .unwrap_or(0);
                        let now = Instant::now();
                        let should_emit = percent >= last_percent.saturating_add(2)
                            || now.duration_since(last_emit) >= Duration::from_millis(120);
                        if should_emit {
                            last_percent = percent;
                            last_emit = now;
                            let _ = app_prog.emit_to(
                                MAIN_WINDOW_LABEL,
                                "update-progress",
                                UpdateProgressEvent {
                                    downloaded,
                                    total: content_len,
                                    percent,
                                },
                            );
                        }
                    },
                    move || {
                        // Signature verified! Flush SQLite WAL, stop playback, and mark quitting cleanly
                        // BEFORE Windows passive NSIS installer or Linux AppImage swap takes over.
                        let _ = app_done.emit_to(
                            MAIN_WINDOW_LABEL,
                            "update-progress",
                            UpdateProgressEvent {
                                downloaded: 0,
                                total: None,
                                percent: 100,
                            },
                        );
                        engine_done.shutdown();
                        cache_done.flush_and_checkpoint();
                        win_done.mark_quitting();
                    },
                )
                .await
                .map_err(|e| format!("Failed to download/install update: {e}"))?;

            cache_arc.flush_and_checkpoint();
            win_arc.mark_quitting();
            app.restart();
        })
        .await
    }
}

#[tauri::command]
pub fn open_release_page(url: String) -> Result<(), String> {
    let valid_url = validate_release_url(&url)?;

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", valid_url])
            .spawn()
            .map_err(|e| format!("Failed to open browser: {e}"))?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(valid_url)
            .spawn()
            .map_err(|e| format!("Failed to open browser: {e}"))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(valid_url)
            .spawn()
            .map_err(|e| format!("Failed to open browser: {e}"))?;
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        let _ = valid_url;
        Err("Opening browser is unsupported on this OS".to_string())
    }
}

// ── Hybrid Cross-Device Connect (LAN + E2E-Encrypted Cloudflare Relay) ───────────────────

#[tauri::command]
pub fn get_connect_devices(connect: State<'_, Arc<ConnectService>>) -> ConnectStateSnapshot {
    connect.state_snapshot()
}

#[tauri::command]
pub fn connect_refresh_devices(connect: State<'_, Arc<ConnectService>>) -> ConnectStateSnapshot {
    connect.refresh_devices()
}

#[tauri::command]
pub async fn connect_transfer_playback(
    source_device_id: Option<String>,
    target_device_id: Option<String>,
    connect: State<'_, Arc<ConnectService>>,
) -> Result<(), String> {
    connect
        .transfer_playback(source_device_id, target_device_id)
        .await
}

#[tauri::command]
pub fn connect_set_control_target(
    device_id: Option<String>,
    connect: State<'_, Arc<ConnectService>>,
) -> ConnectStateSnapshot {
    connect.set_control_target(device_id)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn connect_remote_control(
    device_id: String,
    action: String,
    position_secs: Option<f64>,
    volume: Option<f32>,
    track: Option<Track>,
    tracks: Option<Vec<Track>>,
    start_index: Option<usize>,
    connect: State<'_, Arc<ConnectService>>,
) -> Result<(), String> {
    connect
        .remote_control(
            &device_id,
            RemoteControlPayload {
                action,
                position_secs,
                volume,
                track,
                tracks,
                start_index,
            },
        )
        .await
}

#[tauri::command]
pub fn set_connect_settings(
    device_name: String,
    relay_url: String,
    cache: State<'_, Arc<AppCache>>,
    connect: State<'_, Arc<ConnectService>>,
) -> Result<AppSettings, String> {
    let clean_name = device_name.trim().chars().take(48).collect::<String>();
    let clean_url = sanitize_relay_url_input(&relay_url);
    if !relay_url.trim().is_empty() && clean_url.is_empty() {
        return Err("Relay URL must be a valid https:// or wss:// URL without spaces".to_string());
    }
    let updated = cache.update_settings(|s| {
        s.connect_device_name = clean_name;
        s.connect_relay_url = clean_url;
    });
    connect.notify_config_or_auth_changed();
    Ok(updated)
}

// ── AI Mood DJ & Track Analyzer Local SQLite History Commands (Lab 4) ───────────────────

#[tauri::command]
pub fn ai_history_list(
    limit: Option<usize>,
    cache: State<'_, Arc<AppCache>>,
) -> Result<Vec<AiHistoryEntry>, String> {
    cache
        .ai_history_list(limit.unwrap_or(100))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ai_history_get(
    id: i64,
    cache: State<'_, Arc<AppCache>>,
) -> Result<Option<AiHistoryEntry>, String> {
    cache.ai_history_get(id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ai_history_save(
    entry: NewAiHistoryEntry,
    cache: State<'_, Arc<AppCache>>,
) -> Result<AiHistoryEntry, String> {
    cache.ai_history_save(&entry).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ai_history_queue_offline(
    feature_type: String,
    input_summary: String,
    input_payload_json: String,
    cache: State<'_, Arc<AppCache>>,
) -> Result<AiHistoryEntry, String> {
    cache
        .ai_history_queue_offline(&feature_type, &input_summary, &input_payload_json)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ai_history_update_result(
    id: i64,
    result_summary: String,
    result_json: String,
    status: String,
    confidence: Option<f64>,
    provider_used: Option<String>,
    cache: State<'_, Arc<AppCache>>,
) -> Result<Option<AiHistoryEntry>, String> {
    cache
        .ai_history_update_result(
            id,
            &result_summary,
            &result_json,
            &status,
            confidence,
            provider_used.as_deref(),
        )
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ai_history_delete(id: i64, cache: State<'_, Arc<AppCache>>) -> Result<bool, String> {
    cache.ai_history_delete(id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ai_history_clear(cache: State<'_, Arc<AppCache>>) -> Result<usize, String> {
    cache.ai_history_clear().map_err(|e| e.to_string())
}

fn validate_ai_backend_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("URL бекенда має починатися з http:// або https://".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL бекенда не може містити пробілів або керуючих символів".to_string());
    }
    Ok(trimmed.to_string())
}

/// Native Rust HTTP proxy for the FastAPI AI backend (`GET /health`, `POST /api/v1/ai/*`).
/// Bypasses Android WebView Mixed Content, CORS, and Private Network Access (PNA) restrictions
/// so BlueStacks, Android Studio Emulator, and physical phones connect cleanly over HTTP LAN!
#[tauri::command]
pub async fn ai_backend_request(
    url: String,
    method: String,
    body_json: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    timeout_ms: Option<u64>,
) -> Result<AiProxyResponse, String> {
    let valid_url = validate_ai_backend_url(&url)?;
    let clamped_ms = timeout_ms.unwrap_or(8500).clamp(1000, 30_000);
    let http_method = match method.trim().to_ascii_uppercase().as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        other => return Err(format!("Unsupported HTTP method: {other}")),
    };

    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(clamped_ms.min(5000)))
        .timeout(Duration::from_millis(clamped_ms))
        .build()
        .map_err(|e| format!("NETWORK: {e}"))?;

    let mut req = client.request(http_method, &valid_url);
    if let Some(hdrs) = headers {
        for (k, v) in hdrs {
            let key = k.trim();
            if !key.is_empty() {
                req = req.header(key, v);
            }
        }
    }
    if let Some(body) = body_json {
        req = req
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body);
    }

    let resp = req.send().await.map_err(|e| {
        if e.is_timeout() {
            format!("TIMEOUT: {e}")
        } else {
            format!("NETWORK: {e}")
        }
    })?;

    let status = resp.status().as_u16();
    let body = resp.text().await.map_err(|e| {
        if e.is_timeout() {
            format!("TIMEOUT: {e}")
        } else {
            format!("NETWORK: {e}")
        }
    })?;

    Ok(AiProxyResponse { status, body })
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::{
        UPDATER_PUBKEY_B64, android_manifest_platform_key, is_newer_semver,
        validate_apk_download_url, validate_deb_download_url, validate_release_url,
        verify_minisign_payload, verify_sha256_hex,
    };

    #[test]
    fn validates_android_ota_semver_urls_arch_and_sha256() {
        assert!(is_newer_semver("1.0.6", "1.0.7"));
        assert!(is_newer_semver("1.0.6", "v1.1.0"));
        assert!(!is_newer_semver("1.0.7", "1.0.7"));
        assert!(!is_newer_semver("1.0.7", "1.0.6"));

        assert_eq!(android_manifest_platform_key("arm"), "android-tv-armv7");
        assert_eq!(android_manifest_platform_key("aarch64"), "android-tv-universal");
        assert_eq!(android_manifest_platform_key("x86_64"), "android-tv-universal");

        assert!(
            validate_apk_download_url(
                "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/download/v1.0.7/YouTube-Music_1.0.7_android-tv-universal.apk"
            )
            .is_ok()
        );
        assert!(
            validate_apk_download_url(
                "https://evil.example.com/YouTube-Music_1.0.7_android-tv-universal.apk"
            )
            .is_err()
        );
        assert!(
            validate_apk_download_url(
                "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/download/v1.0.7/YouTube-Music_1.0.7_x64-setup.exe"
            )
            .is_err()
        );

        let good_sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert!(verify_sha256_hex(good_sha, &good_sha.to_uppercase()).is_ok());
        assert!(
            verify_sha256_hex(
                good_sha,
                "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
            )
            .is_err()
        );
        assert!(verify_sha256_hex(good_sha, "short").is_err());
    }

    #[test]
    fn validates_official_github_release_urls_strictly() {
        assert!(
            validate_release_url(
                "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/latest"
            )
            .is_ok()
        );
        assert!(
            validate_release_url(
                "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/tag/v1.0.1"
            )
            .is_ok()
        );
        assert!(validate_release_url("https://evil.example.com/releases").is_err());
        assert!(
            validate_release_url(
                "https://github.com/olegmalskiy-cell/YoutubeMusicRust.evil.com/releases"
            )
            .is_err()
        );
        assert!(
            validate_release_url(
                "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/latest&calc"
            )
            .is_err()
        );
        assert!(
            validate_deb_download_url(
                "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/download/v1.0.2/YouTube-Music_1.0.2_amd64.deb"
            )
            .is_ok()
        );
        assert!(
            validate_deb_download_url(
                "https://github.com/olegmalskiy-cell/YoutubeMusicRust/releases/download/v1.0.2/YouTube-Music_1.0.2_amd64.sh"
            )
            .is_err()
        );
    }

    #[test]
    fn verifies_minisign_ed25519_signatures_and_rejects_tampered_payloads() {
        use base64::Engine as _;

        // Official minisign-verify test vector (Ed25519 prehashed signature over b"test").
        let pk_raw = "untrusted comment: minisign public key E7620F1842B4E81F\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n";
        let sig_raw = concat!(
            "untrusted comment: signature from minisign secret key\n",
            "RUTf6LRCGA9i5zK6P2j+1M6o4m3g3jM6V6N1J2J1V2J1V2J1V2J1V2J1V2J1V2J1V2J1V2J1V2J1V2J1V2J1V2J1V2J1V2J1Vw==\n",
            "trusted comment: timestamp:1556193335\tfile:test\n",
            "00000000000000000000000000000000000000000000000000000000000000000000000000000000000000==\n"
        );
        let pk_b64 = base64::engine::general_purpose::STANDARD.encode(pk_raw);
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig_raw);

        // 1. Embedded app public key must decode cleanly!
        let embedded_pk_bytes = base64::engine::general_purpose::STANDARD
            .decode(UPDATER_PUBKEY_B64)
            .expect("valid base64 pubkey");
        let embedded_pk_str = String::from_utf8(embedded_pk_bytes).expect("utf8 pubkey");
        assert!(minisign_verify::PublicKey::decode(&embedded_pk_str).is_ok());

        // 2. Tampered / forged signature MUST fail hard!
        assert!(verify_minisign_payload(b"fake deb bytes", &sig_b64, &pk_b64).is_err());
        assert!(verify_minisign_payload(b"fake deb bytes", "not-a-valid-sig", UPDATER_PUBKEY_B64).is_err());

        // 3. Verify against real locally signed artifacts (`v1.0.2` and `v1.0.3` .exe, .deb, .AppImage),
        // confirming genuine Ed25519 verification succeeds and flipping 1 bit fails hard!
        let release_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("release");
        let artifact_pairs = [
            ("v1.0.2", "YouTube-Music_1.0.2_x64-setup.exe"),
            ("v1.0.3", "YouTube-Music_1.0.3_x64-setup.exe"),
            ("v1.0.3", "YouTube-Music_1.0.3_amd64.deb"),
            ("v1.0.3", "YouTube-Music_1.0.3_amd64.AppImage"),
            ("v1.0.4", "YouTube-Music_1.0.4_x64-setup.exe"),
            ("v1.0.4", "YouTube-Music_1.0.4_amd64.deb"),
            ("v1.0.4", "YouTube-Music_1.0.4_amd64.AppImage"),
        ];
        let mut verified_v104_deb = false;
        for (tag, filename) in artifact_pairs {
            let bin_path = release_root.join(tag).join(filename);
            let sig_path = release_root.join(tag).join(format!("{filename}.sig"));
            if let (Ok(mut real_bytes), Ok(real_sig_b64)) =
                (std::fs::read(&bin_path), std::fs::read_to_string(&sig_path))
            {
                assert!(
                    verify_minisign_payload(&real_bytes, &real_sig_b64, UPDATER_PUBKEY_B64).is_ok(),
                    "Genuine signed {tag}/{filename} artifact must verify cleanly against embedded pubkey"
                );
                // Flip 1 bit in the binary -> verification MUST fail!
                real_bytes[0] ^= 0x01;
                assert!(
                    verify_minisign_payload(&real_bytes, &real_sig_b64, UPDATER_PUBKEY_B64).is_err(),
                    "Tampered {tag}/{filename} with 1 flipped bit MUST be rejected!"
                );
                if filename == "YouTube-Music_1.0.4_amd64.deb" {
                    verified_v104_deb = true;
                }
            }
        }
        if release_root.join("v1.0.4").join("YouTube-Music_1.0.4_amd64.deb").exists() {
            assert!(verified_v104_deb, "v1.0.4 .deb signature must be verified");
        }
    }
}
