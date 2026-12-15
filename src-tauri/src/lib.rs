pub mod audio;
pub mod auth;
pub mod cache;
pub mod commands;
pub mod connect;
pub mod deck_bridge;
pub mod midi;
pub mod models;
pub mod os;
pub mod scrobble;
pub mod tv_remote;
pub mod windows;
pub mod ytm;

use audio::{AudioEngine, EngineEvent};
use auth::AuthManager;
use cache::AppCache;
use connect::ConnectService;
use midi::MidiController;
use os::OsIntegration;
use scrobble::ScrobbleService;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
#[cfg(target_os = "windows")]
use std::sync::atomic::Ordering;
#[cfg(target_os = "windows")]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Emitter, Manager};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
#[cfg(not(target_os = "android"))]
use windows::MINI_WINDOW_LABEL;
use windows::{MAIN_WINDOW_LABEL, WindowController};
use ytm::YtmService;

pub struct PortableModeState(pub bool);
pub struct GameModeState(pub Arc<AtomicBool>);

/// Resolves the app data directory, automatically activating **Portable Mode** if a `data/`
/// directory exists directly alongside the executable (`<exe_dir>/data`).
pub fn resolve_data_dir(exe_path: Option<&Path>, default_dir: PathBuf) -> (PathBuf, bool) {
    if let Some(parent) = exe_path.and_then(Path::parent) {
        let portable = parent.join("data");
        if portable.is_dir() {
            return (portable, true);
        }
    }
    (default_dir, false)
}

fn install_crash_panic_hook(crash_dir: PathBuf) {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::fs::create_dir_all(&crash_dir);
        let log_path = crash_dir.join("crash.log");
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let _ = writeln!(file, "[unix:{ts}] PANIC at {loc}: {msg}");
        }
        prev_hook(info);
    }));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    let applied_dmabuf_guard = configure_linux_webkit_env();

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("ytm_desktop_lib=info,warn"));
    let _ = tracing_subscriber::fmt().with_env_filter(env_filter).try_init();

    let early_exe = std::env::current_exe().ok();
    let (early_crash_dir, _) = resolve_data_dir(early_exe.as_deref(), fallback_local_data_dir());
    install_crash_panic_hook(early_crash_dir);

    #[cfg(target_os = "linux")]
    if applied_dmabuf_guard {
        info!("Enabled WEBKIT_DISABLE_DMABUF_RENDERER=1 before WebKitGTK init (Wayland+NVIDIA, WSLg, or software EGL guard)");
    }

    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "android"))]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            info!("Second instance detected; focusing existing window");
            let win_ctrl = app.state::<Arc<WindowController>>();
            win_ctrl.show_and_focus_main(app);
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build());

    builder
        .invoke_handler(tauri::generate_handler![
            commands::get_cached_home,
            commands::fetch_home,
            commands::get_cached_explore,
            commands::fetch_explore,
            commands::get_cached_library,
            commands::fetch_library,
            commands::search_music,
            commands::instant_search,
            commands::search_suggestions,
            commands::get_cached_playlist,
            commands::get_playlist,
            commands::get_playlist_more,
            commands::get_cached_album,
            commands::get_album,
            commands::get_cached_artist,
            commands::get_artist,
            commands::get_artist_tracks,
            commands::get_genre,
            commands::get_lyrics,
            commands::import_custom_lrc,
            commands::clear_custom_lrc,
            commands::publish_lrc_to_lrclib,
            commands::get_lyric_offset,
            commands::set_lyric_offset,
            commands::get_song_radio,
            commands::get_track_segments,
            commands::prefetch_playlist,
            commands::create_playlist,
            commands::add_track_to_playlist,
            commands::remove_track_from_playlist,
            commands::rename_playlist,
            commands::delete_playlist,
            commands::get_player_snapshot,
            commands::play_queue,
            commands::play_queue_shuffled,
            commands::play_track_radio,
            commands::play_queue_index,
            commands::play_next,
            commands::append_to_queue,
            commands::reorder_queue,
            commands::remove_from_queue,
            commands::clear_queue,
            commands::set_sleep_timer,
            commands::get_sleep_timer,
            commands::toggle_play_pause,
            commands::next_track,
            commands::previous_track,
            commands::seek_to,
            commands::set_scrubbing,
            commands::set_volume,
            commands::toggle_mute,
            commands::set_playback_rate,
            commands::toggle_shuffle,
            commands::cycle_repeat,
            commands::deck_report_active,
            commands::deck_report_progress,
            commands::deck_report_promoted,
            commands::deck_report_ended,
            commands::deck_report_embed_error,
            commands::set_android_fast_progress,
            commands::resolve_direct_audio_stream,
            commands::test_transition,
            commands::toggle_like,
            commands::get_settings,
            commands::set_transition_config,
            commands::set_winter_vibe,
            commands::set_animated_bg,
            commands::set_oled_black,
            commands::set_mini_lyrics,
            commands::set_mini_always_on_top,
            commands::set_close_to_tray,
            commands::set_discord_rpc,
            commands::get_discord_status,
            commands::set_loudness_normalization,
            commands::set_audio_preferences,
            commands::set_ui_scale,
            commands::set_compact_table,
            commands::set_karaoke_sweep,
            commands::set_lyrics_offset_ms,
            commands::pulse_hidden_playback_wake,
            commands::search_local_library,
            commands::get_play_history,
            commands::clear_play_history,
            commands::get_recent_queues,
            commands::restore_recent_queue,
            commands::get_listening_stats,
            commands::list_smart_playlists,
            commands::save_smart_playlist,
            commands::delete_smart_playlist,
            commands::evaluate_smart_playlist,
            commands::find_playlist_duplicates,
            commands::export_playlist_file,
            commands::import_playlist_content,
            commands::fetch_new_releases,
            commands::find_alternate_track_version,
            commands::switch_track_version,
            commands::search_by_lyrics,
            commands::get_debug_hud_stats,
            commands::set_prefer_audio_version,
            commands::set_ui_lang,
            commands::set_theme_preset,
            commands::get_custom_theme,
            commands::create_sample_theme_toml,
            commands::set_hidden_home_sections,
            commands::set_mini_appearance,
            commands::set_proxy_url,
            deck_bridge::get_deck_bridge_url,
            commands::get_tv_remote_url,
            commands::get_connect_devices,
            commands::connect_refresh_devices,
            commands::connect_transfer_playback,
            commands::connect_set_control_target,
            commands::connect_remote_control,
            commands::set_connect_settings,
            commands::ai_history_list,
            commands::ai_history_get,
            commands::ai_history_save,
            commands::ai_history_queue_offline,
            commands::ai_history_update_result,
            commands::ai_history_delete,
            commands::ai_history_clear,
            commands::ai_backend_request,
            commands::trim_webview_memory,
            commands::get_recent_searches,
            commands::add_recent_search,
            commands::remove_recent_search,
            commands::clear_recent_searches,
            commands::get_artwork_palette,
            commands::set_update_channel,
            commands::set_dj_set_mode,
            commands::set_dj_set_vibe,
            commands::remix_dj_queue,
            commands::get_scrobble_status,
            commands::save_scrobble_settings,
            commands::clear_scrobble_credentials,
            commands::test_scrobble_connection,
            commands::get_midi_status,
            commands::connect_midi_port,
            commands::disconnect_midi,
            commands::start_midi_learn,
            commands::clear_midi_binding,
            commands::get_cache_stats,
            commands::set_cache_limit_gb,
            commands::clear_cache,
            commands::get_auth_status,
            commands::list_saved_accounts,
            commands::open_google_login,
            commands::add_google_account,
            commands::complete_android_google_login,
            commands::switch_account,
            commands::remove_saved_account,
            commands::sign_out,
            commands::win_start_dragging,
            commands::win_minimize,
            commands::win_toggle_maximize,
            commands::win_close,
            commands::get_window_maximized,
            commands::win_set_fullscreen,
            commands::win_toggle_fullscreen,
            commands::get_window_fullscreen,
            commands::enter_mini_player,
            commands::exit_mini_player,
            commands::toggle_mini_player,
            commands::mini_start_dragging,
            commands::mini_close_to_main,
            commands::get_memory_stats,
            commands::get_power_status,
            commands::get_app_version,
            commands::check_for_updates,
            commands::download_and_install_update,
            commands::open_release_page,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let default_dir = handle
                .path()
                .app_local_data_dir()
                .unwrap_or_else(|_| fallback_local_data_dir());
            let exe_path = std::env::current_exe().ok();
            let (base_dir, portable_mode) = resolve_data_dir(exe_path.as_deref(), default_dir);
            if portable_mode {
                info!(?base_dir, "Portable Mode active (using ./data next to executable)");
            }
            install_crash_panic_hook(base_dir.clone());
            let game_mode_active = Arc::new(AtomicBool::new(false));

            let cache = Arc::new(AppCache::open(&base_dir)?);
            let settings = cache.load_settings();
            ytm::set_innertube_hl(&settings.ui_lang);
            let ytm = Arc::new(YtmService::new(Arc::clone(&cache))?);
            let auth = Arc::new(AuthManager::new(base_dir.clone()));
            let win_ctrl = Arc::new(WindowController::new(Arc::clone(&cache), base_dir.clone()));
            let os_int = Arc::new(OsIntegration::new(settings.discord_rpc));
            let scrobbler = ScrobbleService::new(
                Arc::clone(&cache),
                base_dir.clone(),
                tauri::async_runtime::handle().inner().clone(),
            );
            let midi = MidiController::new(Arc::clone(&cache));

            // Synchronously restore active account from the encrypted multi-account vault BEFORE
            // creating Main Window (< 1 ms) so the very first UI frame & catalog request are authenticated!
            let restored_account = auth.active_account();
            if let Some(ref saved) = restored_account {
                let status = auth.enrich_auth_status(ytm.restore_account_immediately(saved));
                info!(?status, "Synchronously restored encrypted Google YouTube Music account");
            }

            let app_ev = handle.clone();
            let win_ev_ctrl = Arc::clone(&win_ctrl);
            let os_ev = Arc::clone(&os_int);
            let scrobbler_ev = Arc::clone(&scrobbler);
            let engine = AudioEngine::start(
                Arc::clone(&ytm),
                Arc::clone(&cache),
                tauri::async_runtime::handle().inner().clone(),
                settings.volume,
                settings.transition.clone(),
                settings.shuffle,
                settings.repeat,
                settings.playback_rate,
                move |event| match event {
                    EngineEvent::DeckCommand(cmd) => {
                        // Briefly pulse WebView2 controller visibility on `LoadTrack` (NEVER on
                        // `CueStandby`) while hidden in System Tray or Game Mode; cancelled early
                        // in `TrackActive` as soon as playback starts (~0.6-1.0s)!
                        match &cmd {
                            crate::models::DeckCommand::LoadTrack { request_id, .. } => {
                                win_ev_ctrl.pulse_main_controller_for_deck_load(&app_ev, *request_id);
                            }
                            crate::models::DeckCommand::TestTransition {
                                for_request_id, ..
                            } => {
                                win_ev_ctrl
                                    .pulse_main_controller_for_deck_load(&app_ev, *for_request_id);
                            }
                            _ => {}
                        }
                        let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "deck-cmd", &cmd);
                    }
                    EngineEvent::TrackLoading(ev) => {
                        let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "track-loading", &ev);
                        #[cfg(not(target_os = "android"))]
                        if let Some(mini) = app_ev.get_webview_window(MINI_WINDOW_LABEL)
                            && mini.is_visible().unwrap_or(false)
                        {
                            let _ = app_ev.emit_to(MINI_WINDOW_LABEL, "track-loading", &ev);
                        }
                    }
                    EngineEvent::TrackActive(ev) => {
                        // Immediately close any hidden deck-load pulse now that audio is playing!
                        win_ev_ctrl.end_deck_load_pulse_if_hidden(&app_ev, ev.request_id);
                        // Reclaim old cover art & previous track buffers 4s after track switch when open!
                        if win_ev_ctrl.is_main_webview_visible() {
                            win_ev_ctrl.schedule_open_low_memory_settle(&app_ev);
                        }
                        // Keep Win32 main window title fixed to "YouTube Music" so Discord's
                        // Game Activity scanner NEVER hijacks track names as "Playing <song>".
                        if let Some(eng) = app_ev.try_state::<Arc<AudioEngine>>() {
                            let snap = eng.snapshot();
                            os_ev.sync_track_active(&ev.track, &snap);
                        }
                        scrobbler_ev.notify_now_playing(&ev.track);
                        windows::update_taskbar_play_state(&app_ev, true);
                        if let Some(c) = app_ev.try_state::<Arc<ConnectService>>() {
                            c.notify_state_changed();
                        }
                        let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "track-active", &ev);
                        #[cfg(not(target_os = "android"))]
                        if let Some(mini) = app_ev.get_webview_window(MINI_WINDOW_LABEL)
                            && mini.is_visible().unwrap_or(false)
                        {
                            let _ = app_ev.emit_to(MINI_WINDOW_LABEL, "track-active", &ev);
                        }
                    }
                    EngineEvent::Progress(prog) => {
                        let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "player-progress", &prog);
                        #[cfg(not(target_os = "android"))]
                        if let Some(mini) = app_ev.get_webview_window(MINI_WINDOW_LABEL)
                            && mini.is_visible().unwrap_or(false)
                        {
                            let _ = app_ev.emit_to(MINI_WINDOW_LABEL, "player-progress", &prog);
                        }
                    }
                    EngineEvent::ScrobbleTrack(track) => {
                        scrobbler_ev.enqueue_scrobble(&track);
                    }
                    EngineEvent::EndOfTrackWake(req_id) => {
                        win_ev_ctrl.pulse_main_controller_for_deck_load(&app_ev, req_id);
                    }
                    EngineEvent::Seeked(snap) => {
                        os_ev.sync_seek_position(&snap);
                        if let Some(c) = app_ev.try_state::<Arc<ConnectService>>() {
                            c.notify_state_changed();
                        }
                        let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "player-state", snap.as_ref());
                        #[cfg(not(target_os = "android"))]
                        if let Some(mini) = app_ev.get_webview_window(MINI_WINDOW_LABEL)
                            && mini.is_visible().unwrap_or(false)
                        {
                            let _ = app_ev.emit_to(MINI_WINDOW_LABEL, "player-state", snap.as_ref());
                        }
                    }
                    EngineEvent::SleepTimerChanged(status) => {
                        let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "sleep-timer-changed", &status);
                    }
                    EngineEvent::StateChanged(snap) => {
                        os_ev.sync_playback(&snap);
                        windows::update_taskbar_play_state(&app_ev, snap.is_playing);
                        if let Some(c) = app_ev.try_state::<Arc<ConnectService>>() {
                            c.notify_state_changed();
                        }
                        let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "player-state", snap.as_ref());
                        #[cfg(not(target_os = "android"))]
                        if let Some(mini) = app_ev.get_webview_window(MINI_WINDOW_LABEL)
                            && mini.is_visible().unwrap_or(false)
                        {
                            let _ = app_ev.emit_to(MINI_WINDOW_LABEL, "player-state", snap.as_ref());
                        }
                    }
                },
            );

            let connect = ConnectService::start(
                handle.clone(),
                Arc::clone(&engine),
                Arc::clone(&ytm),
                Arc::clone(&auth),
                Arc::clone(&cache),
            );

            app.manage(Arc::clone(&cache));
            app.manage(Arc::clone(&ytm));
            app.manage(Arc::clone(&auth));
            app.manage(Arc::clone(&win_ctrl));
            app.manage(Arc::clone(&os_int));
            app.manage(Arc::clone(&scrobbler));
            app.manage(Arc::clone(&midi));
            app.manage(Arc::clone(&engine));
            app.manage(Arc::clone(&connect));
            app.manage(PortableModeState(portable_mode));
            app.manage(GameModeState(Arc::clone(&game_mode_active)));

            // Automatic Windows Game Mode Detector: pauses canvas/spatial GPU loops, engages EcoQoS,
            // throttles background UI IPC, and parks WASAPI while a fullscreen or borderless-fullscreen
            // game is active (`0%` background GPU/CPU while gaming).
            // Requires 2 consecutive positive polls (~4 seconds) to ACTIVATE so 1-2s screenshot
            // overlays / Alt+Tab transitions can NEVER trigger Game Mode, while DEACTIVATING
            // immediately on the very first poll when returning to desktop/normal window!
            #[cfg(target_os = "windows")]
            {
                let app_gm = handle.clone();
                let ctrl_gm = Arc::clone(&win_ctrl);
                let engine_gm = Arc::clone(&engine);
                let gm_flag = Arc::clone(&game_mode_active);
                let _ = std::thread::Builder::new()
                    .name("ytm-game-mode-watch".into())
                    .spawn(move || {
                        let mut prev = false;
                        let mut consecutive_hits: u8 = 0;
                        let mut prev_on_battery: Option<bool> = None;
                        while !ctrl_gm.is_quitting() {
                            std::thread::sleep(Duration::from_secs(2));
                            if ctrl_gm.is_quitting() {
                                break;
                            }
                            let on_battery = windows::is_windows_on_battery();
                            if prev_on_battery != Some(on_battery) {
                                prev_on_battery = Some(on_battery);
                                let _ = app_gm.emit_to(
                                    MAIN_WINDOW_LABEL,
                                    "power-source-changed",
                                    on_battery,
                                );
                            }
                            let raw_active = windows::is_windows_game_mode_active();
                            let next = if raw_active {
                                consecutive_hits = consecutive_hits.saturating_add(1);
                                prev || consecutive_hits >= 2
                            } else {
                                consecutive_hits = 0;
                                false
                            };
                            if next != prev {
                                prev = next;
                                gm_flag.store(next, Ordering::SeqCst);
                                engine_gm.set_game_mode(next);
                                ctrl_gm.apply_game_mode_state(&app_gm, next);
                                let _ = app_gm.emit_to(MAIN_WINDOW_LABEL, "game-mode-changed", next);
                                if let Some(mini) = app_gm.get_webview_window(MINI_WINDOW_LABEL)
                                    && mini.is_visible().unwrap_or(false)
                                {
                                    let _ = app_gm.emit_to(
                                        MINI_WINDOW_LABEL,
                                        "game-mode-changed",
                                        next,
                                    );
                                }
                            }
                        }
                    });
            }

            // Reclaim disk space from orphaned legacy WebView2 profiles (`webview-miniplayer`,
            // `EBWebView`, `webview2-profile`) and stale temp login folders in the background.
            {
                let cleanup_dir = base_dir.clone();
                std::thread::spawn(move || {
                    windows::cleanup_orphaned_profiles(&cleanup_dir);
                });
            }

            // Configure Linux WebKitGTK memory pressure thresholds BEFORE creating the first WebView!
            windows::init_linux_memory_pressure_early();

            // Create ONLY the frameless standalone Main Window at startup (`webview-main`).
            // The Mini-Player shares the EXACT SAME WebView2 profile & browser args and is
            // created lazily on first Mini-Player click — eliminating ~530 MB of idle RAM!
            let main_win = win_ctrl.create_main_window(&handle)?;
            windows::init_taskbar_toolbar(&handle, &main_win);
            #[cfg(not(target_os = "android"))]
            let _ = main_win.set_focus();

            os_int.init_smtc(&handle, Arc::clone(&engine));
            os::setup_tray(&handle)?;
            os::setup_global_hotkeys(&handle);

            // On Android TV, launch the built-in local LAN Phone Wi-Fi Remote (`http://<ip>:8765`).
            #[cfg(target_os = "android")]
            tv_remote::start_server(
                handle.clone(),
                Arc::clone(&engine),
                Arc::clone(&ytm),
                Arc::clone(&auth),
                Arc::clone(&cache),
            );

            // Hydrate RustyPipe cookie store & refresh Google profile silently in the background,
            // emitting enriched `auth:restored` once ready so Library & avatar stay seamlessly synced!
            if let Some(saved) = restored_account {
                let app_auth = handle.clone();
                let auth_bg = Arc::clone(&auth);
                let ytm_bg = Arc::clone(&ytm);
                tauri::async_runtime::spawn(async move {
                    let raw_status = ytm_bg.hydrate_saved_account(&saved).await;
                    if raw_status.signed_in
                        && (raw_status.account_name != saved.account_name
                            || raw_status.account_handle != saved.account_handle
                            || raw_status.avatar_url != saved.avatar_url)
                        && let Err(err) = auth_bg.update_account_metadata(
                            &saved.id,
                            raw_status.account_name.clone(),
                            raw_status.account_handle.clone(),
                            raw_status.avatar_url.clone(),
                        )
                    {
                        warn!(?err, "Failed updating cached Google profile metadata");
                    }
                    let status = auth_bg.enrich_auth_status(raw_status);
                    if let Some(c) = app_auth.try_state::<Arc<ConnectService>>() {
                        c.notify_config_or_auth_changed();
                    }
                    let _ = app_auth.emit_to(MAIN_WINDOW_LABEL, "auth:restored", &status);
                });
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running YouTube Music Desktop");
}

/// Pure decision helper for Linux WebKitGTK GPU environment guards:
/// - `disable_dmabuf`: enabled ONLY on `(is_wayland && has_nvidia)`, WSLg (`is_wsl`), or
///   software/headless EGL (`!has_dri || libgl_always_software`). Real Intel/AMD Linux desktops
///   keep native zero-copy GPU DMA-BUF enabled for silky 60 FPS without CPU SHM copies!
/// - `disable_compositing`: enabled ONLY on headless/software EGL (`!has_dri || libgl_always_software`)
///   — NEVER on real hardware GPUs and NEVER just because of Wayland or WSLg.
pub fn decide_linux_webkit_env(
    is_wayland: bool,
    has_nvidia: bool,
    has_dri: bool,
    libgl_always_software: bool,
    is_wsl: bool,
) -> (bool, bool) {
    let is_software_egl = !has_dri || libgl_always_software;
    let disable_dmabuf = (is_wayland && has_nvidia) || is_wsl || is_software_egl;
    let disable_compositing = is_software_egl;
    (disable_dmabuf, disable_compositing)
}

#[cfg(target_os = "linux")]
fn configure_linux_webkit_env() -> bool {
    // Must execute single-threaded BEFORE Tauri / GTK / Tokio initialize.
    // Force WebKitGTK onto glibc malloc (`Malloc=1`, disabling bmalloc's retained arenas),
    // cap glibc malloc arenas, lower mmap threshold so freed buffers return to Linux immediately,
    // cap JavaScriptCore GC heap growth to 48 MB, and prevent GStreamer from initializing a
    // ~150-200 MB CUDA video decoder context inside `WebKitWebProcess` for audio playback.
    // SAFETY: Called at the very start of `run()` before any background threads or runtimes spawn.
    unsafe {
        if std::env::var_os("Malloc").is_none() {
            std::env::set_var("Malloc", "1");
        }
        if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
            std::env::set_var("MALLOC_ARENA_MAX", "2");
        }
        if std::env::var_os("MALLOC_MMAP_THRESHOLD_").is_none() {
            std::env::set_var("MALLOC_MMAP_THRESHOLD_", "131072");
        }
        if std::env::var_os("JSC_gcMaxHeapSize").is_none() {
            std::env::set_var("JSC_gcMaxHeapSize", "134217728");
        }
        if std::env::var_os("GST_PLUGIN_FEATURE_RANK").is_none() {
            std::env::set_var(
                "GST_PLUGIN_FEATURE_RANK",
                "nvh264dec:NONE,nvvp9dec:NONE,nvav1dec:NONE,nvh265dec:NONE,nvh264sldec:NONE,nvvp9sldec:NONE,nvav1sldec:NONE,cudaconvert:NONE,cudadownload:NONE,cudaupload:NONE",
            );
        }
    }

    let is_wayland = std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
        || std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false);
    let has_nvidia = std::path::Path::new("/proc/driver/nvidia/version").exists()
        || std::path::Path::new("/sys/module/nvidia").exists()
        || std::path::Path::new("/dev/nvidia0").exists();
    let has_dri = std::path::Path::new("/dev/dri").exists();
    let libgl_always_software = std::env::var("LIBGL_ALWAYS_SOFTWARE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let is_wsl = std::env::var_os("WSL_DISTRO_NAME").is_some()
        || std::env::var_os("WSL_INTEROP").is_some();

    let (want_disable_dmabuf, want_disable_compositing) = decide_linux_webkit_env(
        is_wayland,
        has_nvidia,
        has_dri,
        libgl_always_software,
        is_wsl,
    );

    let mut applied_dmabuf_guard = false;
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() && want_disable_dmabuf {
        // SAFETY: Called at the very start of `run()` before any background threads or runtimes spawn.
        unsafe {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
        applied_dmabuf_guard = true;
    }

    if std::env::var_os("WEBKIT_DISABLE_COMPOSITING_MODE").is_none() && want_disable_compositing {
        // Only disable GPU compositing when truly running headless/software without `/dev/dri`
        // or with `LIBGL_ALWAYS_SOFTWARE=1`.
        // SAFETY: Called at the very start of `run()` before any background threads or runtimes spawn.
        unsafe {
            std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
        }
    }

    applied_dmabuf_guard
}

fn fallback_local_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join("com.ytmdesktop.app");
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("com.ytmdesktop.app");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("com.ytmdesktop.app");
        }
    }

    std::env::temp_dir().join("com.ytmdesktop.app")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn resolve_data_dir_detects_portable_data_folder_next_to_exe() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("ytm-portable-test-{uniq}"));
        let default_dir = root.join("appdata");
        let fake_exe = root.join("ytm-desktop.exe");
        std::fs::create_dir_all(&root).unwrap();

        // Without sibling `data/` directory -> normal OS data dir, portable = false.
        let (dir1, portable1) = resolve_data_dir(Some(&fake_exe), default_dir.clone());
        assert_eq!(dir1, default_dir);
        assert!(!portable1);

        // With sibling `data/` directory -> portable mode enabled cleanly!
        let portable_dir = root.join("data");
        std::fs::create_dir_all(&portable_dir).unwrap();
        let (dir2, portable2) = resolve_data_dir(Some(&fake_exe), default_dir.clone());
        assert_eq!(dir2, portable_dir);
        assert!(portable2);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn linux_webkit_env_keeps_gpu_compositing_on_real_wayland_and_disables_on_software_egl() {
        // 1. Real Intel/AMD Wayland (has_dri=true, has_nvidia=false, is_wsl=false)
        //    -> keep native zero-copy GPU DMA-BUF AND GPU compositing ON!
        assert_eq!(
            decide_linux_webkit_env(true, false, true, false, false),
            (false, false)
        );
        // 2. Real NVIDIA Wayland (has_nvidia=true, is_wayland=true)
        //    -> disable DMA-BUF only, keep GPU compositing ON!
        assert_eq!(
            decide_linux_webkit_env(true, true, true, false, false),
            (true, false)
        );
        // 3. WSLg (is_wsl=true, has_dri=true)
        //    -> disable DMA-BUF (+446 MB D3D12 staging bloat), keep GPU compositing ON!
        assert_eq!(
            decide_linux_webkit_env(true, false, true, false, true),
            (true, false)
        );
        // 4. Headless / no `/dev/dri` (has_dri=false) or explicit `LIBGL_ALWAYS_SOFTWARE=1`
        //    -> disable DMA-BUF AND compositing mode!
        assert_eq!(
            decide_linux_webkit_env(true, false, false, false, false),
            (true, true)
        );
        assert_eq!(
            decide_linux_webkit_env(false, false, true, true, false),
            (true, true)
        );
    }
}
