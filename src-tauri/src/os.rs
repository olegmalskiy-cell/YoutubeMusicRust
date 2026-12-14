#[cfg(not(target_os = "android"))]
mod desktop {
    use crate::audio::AudioEngine;
    use crate::cache::AppCache;
    use crate::models::{PlayerSnapshot, Track, TransitionMode};
    use crate::windows::{MAIN_WINDOW_LABEL, WindowController};
    use discord_rich_presence::{DiscordIpc, DiscordIpcClient, activity};
    use souvlaki::{
        MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
        PlatformConfig, SeekDirection,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use tauri::{AppHandle, Emitter, Manager};
    use tauri_plugin_global_shortcut::{
        Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
    };
    use tracing::{info, warn};

    // Verified public Discord Application ID registered specifically as "YouTube Music"
    const DISCORD_APP_ID: &str = "463151177836658699";
    const DISCORD_RECONNECT_COOLDOWN: Duration = Duration::from_secs(10);
    const DISCORD_SEEK_THROTTLE: Duration = Duration::from_millis(1500);
    const YTM_BADGE_IMAGE_URL: &str = "https://music.youtube.com/img/favicon_144.png";

    const MENU_SHOW_HIDE: &str = "tray_show_hide";
    const MENU_MINI_PLAYER: &str = "tray_mini_player";
    const MENU_PLAY_PAUSE: &str = "tray_play_pause";
    const MENU_NEXT: &str = "tray_next";
    const MENU_PREVIOUS: &str = "tray_previous";
    const MENU_TRANSITION_TOGGLE: &str = "tray_transition_toggle";
    const MENU_TRANSITION_MODE: &str = "tray_transition_mode";
    const MENU_QUIT: &str = "tray_quit";

    enum DiscordCmd {
        Update {
            video_id: String,
            title: String,
            artist: String,
            album: Option<String>,
            artwork_url: String,
            position_secs: f64,
            duration_secs: f64,
            playback_rate: f32,
            is_playing: bool,
            force_immediate: bool,
        },
        Clear,
        Disconnect,
    }

    /// Enforces Discord Rich Presence's `2..=128` char string requirement safely on UTF-8 boundaries.
    pub fn clamp_discord_str(s: &str) -> String {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return "YouTube Music".to_string();
        }
        let count = trimmed.chars().count();
        if count < 2 {
            return format!("{trimmed} ");
        }
        if count > 128 {
            let mut out: String = trimmed.chars().take(125).collect();
            out.push_str("...");
            return out;
        }
        trimmed.to_string()
    }

    /// Computes `(start_ms, end_ms)` Unix millisecond timestamps for Discord's native live progress bar,
    /// accounting for playback speed cleanly. Returns `None` if duration is unknown or invalid.
    pub fn compute_discord_timestamps_ms(
        now_ms: i64,
        position_secs: f64,
        duration_secs: f64,
        playback_rate: f32,
    ) -> Option<(i64, i64)> {
        if !duration_secs.is_finite() || duration_secs <= 0.0 || !position_secs.is_finite() {
            return None;
        }
        let pos = position_secs.clamp(0.0, duration_secs);
        let rate = f64::from(playback_rate).clamp(0.25, 2.0);
        let elapsed_ms = (pos * 1000.0).round() as i64;
        let remaining_ms = (((duration_secs - pos).max(0.0) / rate) * 1000.0).round() as i64;
        Some((now_ms - elapsed_ms, now_ms + remaining_ms))
    }

    fn resolve_discord_artwork(artwork_url: &str, video_id: &str) -> String {
        let upgraded = crate::ytm::upgrade_artwork_url(artwork_url, 512);
        if !upgraded.is_empty() && upgraded.starts_with("http") {
            return upgraded;
        }
        if !video_id.trim().is_empty() {
            return format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", video_id.trim());
        }
        YTM_BADGE_IMAGE_URL.to_string()
    }

    pub struct OsIntegration {
        smtc: Mutex<Option<MediaControls>>,
        discord_enabled: AtomicBool,
        discord_status: Arc<Mutex<String>>,
        discord_tx: mpsc::Sender<DiscordCmd>,
        last_track_id: Mutex<Option<String>>,
        last_playing: Mutex<Option<bool>>,
        last_rate: Mutex<f32>,
    }

    impl OsIntegration {
        pub fn new(initial_discord_enabled: bool) -> Self {
            let (discord_tx, discord_rx) = mpsc::channel::<DiscordCmd>();
            let initial_status = if initial_discord_enabled {
                "Waiting for Discord".to_string()
            } else {
                "Off".to_string()
            };
            let discord_status = Arc::new(Mutex::new(initial_status));
            let status_bg = Arc::clone(&discord_status);
            // Run Discord IPC on a dedicated background thread so synchronous named-pipe/socket
            // `connect()` or `set_activity()` calls NEVER stall playback event callbacks!
            let _ = std::thread::Builder::new()
                .name("ytm-discord-rpc".into())
                .spawn(move || run_discord_worker(discord_rx, status_bg));

            Self {
                smtc: Mutex::new(None),
                discord_enabled: AtomicBool::new(initial_discord_enabled),
                discord_status,
                discord_tx,
                last_track_id: Mutex::new(None),
                last_playing: Mutex::new(None),
                last_rate: Mutex::new(1.0),
            }
        }

        pub fn discord_status(&self) -> String {
            if !self.discord_enabled.load(Ordering::Relaxed) {
                return "Off".to_string();
            }
            self.discord_status
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| "Waiting for Discord".to_string())
        }

        /// Initializes native OS media controls via `souvlaki`:
        /// - Windows: SMTC bound to the Main Window `HWND`
        /// - Linux (Ubuntu GNOME/KDE): D-Bus MPRIS (`org.mpris.MediaPlayer2.ytm_desktop`, `hwnd: None`)
        pub fn init_smtc(&self, app: &AppHandle, engine: Arc<AudioEngine>) {
            #[cfg(target_os = "windows")]
            let hwnd = app
                .get_webview_window(MAIN_WINDOW_LABEL)
                .and_then(|w| w.hwnd().ok())
                .map(|h| h.0);

            #[cfg(not(target_os = "windows"))]
            let hwnd: Option<*mut std::ffi::c_void> = None;

            let config = PlatformConfig {
                dbus_name: "ytm_desktop",
                display_name: "YouTube Music",
                hwnd,
            };

            match MediaControls::new(config) {
                Ok(mut controls) => {
                    let eng = Arc::clone(&engine);
                    let app_ev = app.clone();
                    if let Err(err) = controls.attach(move |event: MediaControlEvent| match event {
                        MediaControlEvent::Play => eng.set_playing(true),
                        MediaControlEvent::Pause => eng.set_playing(false),
                        MediaControlEvent::Toggle => eng.toggle_play_pause(),
                        MediaControlEvent::Next => eng.next_track(),
                        MediaControlEvent::Previous => eng.previous_track(),
                        MediaControlEvent::Stop => eng.set_playing(false),
                        MediaControlEvent::SetPosition(pos) => eng.seek(pos.0.as_secs_f64()),
                        MediaControlEvent::SeekBy(dir, delta) => {
                            let cur = eng.snapshot().position_secs;
                            let dt = delta.as_secs_f64();
                            let next = match dir {
                                SeekDirection::Forward => cur + dt,
                                SeekDirection::Backward => (cur - dt).max(0.0),
                            };
                            eng.seek(next);
                        }
                        MediaControlEvent::Raise => {
                            if let Some(win_ctrl) = app_ev.try_state::<Arc<WindowController>>() {
                                win_ctrl.show_and_focus_main(&app_ev);
                            }
                        }
                        MediaControlEvent::Quit => {
                            if let Some(win_ctrl) = app_ev.try_state::<Arc<WindowController>>() {
                                win_ctrl.quit_app_cleanly(&app_ev);
                            }
                        }
                        _ => {}
                    }) {
                        warn!(?err, "Failed attaching OS media controls event listener");
                        return;
                    }
                    *self.smtc.lock().unwrap() = Some(controls);
                    #[cfg(target_os = "windows")]
                    info!("Windows SMTC media controls initialized");
                    #[cfg(target_os = "linux")]
                    info!("Linux MPRIS D-Bus media controls initialized");
                    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
                    info!("OS media controls initialized");
                }
                Err(err) => {
                    warn!(?err, "Could not initialize OS media controls");
                }
            }
        }

        /// Immediately updates Windows SMTC & Discord Rich Presence the exact instant
        /// the Rust audio mixer commits `track` as the active playing track (`TrackActive`).
        pub fn sync_track_active(&self, track: &Track, snap: &PlayerSnapshot) {
            *self.last_track_id.lock().unwrap() = Some(track.id.clone());
            *self.last_playing.lock().unwrap() = Some(snap.is_playing);

            if let Ok(mut guard) = self.smtc.lock()
                && let Some(controls) = guard.as_mut()
            {
                let cover = (!track.artwork_url.is_empty()).then_some(track.artwork_url.as_str());
                let dur = (track.duration_secs > 0)
                    .then(|| Duration::from_secs(u64::from(track.duration_secs)));
                let _ = controls.set_metadata(MediaMetadata {
                    title: Some(&track.title),
                    artist: Some(&track.artist),
                    album: track.album.as_deref(),
                    cover_url: cover,
                    duration: dur,
                });
                let progress = Some(MediaPosition(Duration::from_secs_f64(
                    snap.position_secs.max(0.0),
                )));
                let playback = if snap.is_playing {
                    MediaPlayback::Playing { progress }
                } else {
                    MediaPlayback::Paused { progress }
                };
                let _ = controls.set_playback(playback);
            }

            *self.last_rate.lock().unwrap() = snap.playback_rate;
            self.update_discord_presence(snap, true);
        }

        /// Updates Windows SMTC and optional Discord Rich Presence from a PlayerSnapshot.
        pub fn sync_playback(&self, snap: &PlayerSnapshot) {
            let cur_id = snap.current_track.as_ref().map(|t| t.id.clone());
            let track_changed = {
                let mut last = self.last_track_id.lock().unwrap();
                if *last != cur_id {
                    *last = cur_id.clone();
                    true
                } else {
                    false
                }
            };
            let playing_changed = {
                let mut last = self.last_playing.lock().unwrap();
                if *last != Some(snap.is_playing) {
                    *last = Some(snap.is_playing);
                    true
                } else {
                    false
                }
            };
            let rate_changed = {
                let mut last = self.last_rate.lock().unwrap();
                if (*last - snap.playback_rate).abs() >= 0.01 {
                    *last = snap.playback_rate;
                    true
                } else {
                    false
                }
            };

            if let Ok(mut guard) = self.smtc.lock()
                && let Some(controls) = guard.as_mut()
            {
                if track_changed
                    && let Some(t) = &snap.current_track
                {
                    let cover = (!t.artwork_url.is_empty()).then_some(t.artwork_url.as_str());
                    let dur = (t.duration_secs > 0)
                        .then(|| Duration::from_secs(u64::from(t.duration_secs)));
                    let _ = controls.set_metadata(MediaMetadata {
                        title: Some(&t.title),
                        artist: Some(&t.artist),
                        album: t.album.as_deref(),
                        cover_url: cover,
                        duration: dur,
                    });
                }

                if track_changed || playing_changed {
                    let progress = Some(MediaPosition(Duration::from_secs_f64(
                        snap.position_secs.max(0.0),
                    )));
                    let playback = if snap.current_track.is_none() {
                        MediaPlayback::Stopped
                    } else if snap.is_playing {
                        MediaPlayback::Playing { progress }
                    } else {
                        MediaPlayback::Paused { progress }
                    };
                    let _ = controls.set_playback(playback);
                }
            }

            if track_changed || playing_changed || rate_changed {
                self.update_discord_presence(snap, track_changed || playing_changed);
            }
        }

        /// Immediately updates OS SMTC / MPRIS and Discord Rich Presence timeline when the user seeks.
        pub fn sync_seek_position(&self, snap: &PlayerSnapshot) {
            if let Ok(mut guard) = self.smtc.lock()
                && let Some(controls) = guard.as_mut()
            {
                let progress = Some(MediaPosition(Duration::from_secs_f64(
                    snap.position_secs.max(0.0),
                )));
                let playback = if snap.current_track.is_none() {
                    MediaPlayback::Stopped
                } else if snap.is_playing {
                    MediaPlayback::Playing { progress }
                } else {
                    MediaPlayback::Paused { progress }
                };
                let _ = controls.set_playback(playback);
            }
            self.update_discord_presence(snap, false);
        }

        pub fn set_discord_enabled(&self, enabled: bool, snap: &PlayerSnapshot) {
            self.discord_enabled.store(enabled, Ordering::Relaxed);
            if !enabled {
                if let Ok(mut st) = self.discord_status.lock() {
                    *st = "Off".to_string();
                }
                let _ = self.discord_tx.send(DiscordCmd::Disconnect);
            } else {
                if let Ok(mut st) = self.discord_status.lock() {
                    *st = "Waiting for Discord".to_string();
                }
                self.update_discord_presence(snap, true);
            }
        }

        fn update_discord_presence(&self, snap: &PlayerSnapshot, force_immediate: bool) {
            if !self.discord_enabled.load(Ordering::Relaxed) {
                return;
            }
            let cmd = if let Some(track) = &snap.current_track {
                let dur = if snap.duration_secs > 1.0 {
                    snap.duration_secs
                } else {
                    f64::from(track.duration_secs)
                };
                DiscordCmd::Update {
                    video_id: track.id.clone(),
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    album: track.album.clone(),
                    artwork_url: track.artwork_url.clone(),
                    position_secs: snap.position_secs,
                    duration_secs: dur,
                    playback_rate: snap.playback_rate,
                    is_playing: snap.is_playing,
                    force_immediate,
                }
            } else {
                DiscordCmd::Clear
            };
            let _ = self.discord_tx.send(cmd);
        }
    }

    fn set_status(status: &Arc<Mutex<String>>, text: &str) {
        if let Ok(mut g) = status.lock() {
            *g = text.to_string();
        }
    }

    fn run_discord_worker(rx: mpsc::Receiver<DiscordCmd>, status: Arc<Mutex<String>>) {
        let mut client: Option<DiscordIpcClient> = None;
        let mut last_connect_fail: Option<Instant> = None;
        let mut last_sent_at: Option<Instant> = None;

        while let Ok(mut cmd) = rx.recv() {
            // Coalesce burst updates so we always process only the latest state.
            while let Ok(newer) = rx.try_recv() {
                cmd = newer;
            }

            match cmd {
                DiscordCmd::Disconnect => {
                    if let Some(c) = client.as_mut() {
                        if let Err(err) = c.clear_activity() {
                            warn!(?err, "Discord RPC clear_activity failed on disconnect");
                        }
                        if let Err(err) = c.close() {
                            warn!(?err, "Discord RPC close failed on disconnect");
                        }
                    }
                    client = None;
                    last_connect_fail = None;
                    last_sent_at = None;
                    set_status(&status, "Off");
                }
                DiscordCmd::Clear => {
                    if let Some(c) = client.as_mut()
                        && let Err(err) = c.clear_activity()
                    {
                        warn!(?err, "Discord RPC clear_activity failed");
                        client = None;
                        set_status(&status, "Waiting for Discord");
                    }
                }
                DiscordCmd::Update {
                    video_id,
                    title,
                    artist,
                    album,
                    artwork_url,
                    position_secs,
                    duration_secs,
                    playback_rate,
                    is_playing,
                    force_immediate,
                } => {
                    // Throttle non-structural updates (e.g. rapid scrubbing / speed tweaks) to >= 1.5s!
                    if !force_immediate
                        && last_sent_at.is_some_and(|t| t.elapsed() < DISCORD_SEEK_THROTTLE)
                    {
                        continue;
                    }

                    if client.is_none() {
                        if last_connect_fail
                            .is_some_and(|t| t.elapsed() < DISCORD_RECONNECT_COOLDOWN)
                        {
                            continue;
                        }
                        let mut c = DiscordIpcClient::new(DISCORD_APP_ID);
                        match c.connect() {
                            Ok(()) => {
                                info!("Discord Rich Presence IPC connected");
                                client = Some(c);
                                last_connect_fail = None;
                                set_status(&status, "Connected");
                            }
                            Err(err) => {
                                warn!(?err, "Discord Rich Presence IPC connect failed (waiting for Discord)");
                                last_connect_fail = Some(Instant::now());
                                set_status(&status, "Waiting for Discord");
                                continue;
                            }
                        }
                    }

                    if let Some(c) = client.as_mut() {
                        let details_text = clamp_discord_str(&title);
                        let raw_state = if is_playing {
                            artist.clone()
                        } else {
                            format!("Paused · {artist}")
                        };
                        let state_text = clamp_discord_str(&raw_state);
                        let large_img = resolve_discord_artwork(&artwork_url, &video_id);
                        let large_txt = clamp_discord_str(
                            album
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(&title),
                        );
                        let small_txt = if is_playing {
                            "YouTube Music"
                        } else {
                            "Paused · YouTube Music"
                        };

                        let mut act = activity::Activity::new()
                            .activity_type(activity::ActivityType::Listening)
                            .name("YouTube Music")
                            .status_display_type(activity::StatusDisplayType::Name)
                            .details(&details_text)
                            .state(&state_text)
                            .assets(
                                activity::Assets::new()
                                    .large_image(&large_img)
                                    .large_text(&large_txt)
                                    .small_image(YTM_BADGE_IMAGE_URL)
                                    .small_text(small_txt),
                            );

                        if is_playing && duration_secs > 0.0 {
                            let now_ms = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_millis() as i64)
                                .unwrap_or(0);
                            if let Some((start_ms, end_ms)) = compute_discord_timestamps_ms(
                                now_ms,
                                position_secs,
                                duration_secs,
                                playback_rate,
                            ) {
                                act = act.timestamps(
                                    activity::Timestamps::new().start(start_ms).end(end_ms),
                                );
                            }
                        }

                        let watch_url = if !video_id.trim().is_empty() {
                            Some(format!(
                                "https://music.youtube.com/watch?v={}",
                                video_id.trim()
                            ))
                        } else {
                            None
                        };
                        if let Some(ref url) = watch_url {
                            act = act.buttons(vec![activity::Button::new(
                                "Listen on YouTube Music",
                                url.as_str(),
                            )]);
                        }

                        match c.set_activity(act) {
                            Ok(()) => {
                                last_sent_at = Some(Instant::now());
                                set_status(&status, "Connected");
                            }
                            Err(err) => {
                                warn!(?err, "Discord Rich Presence set_activity failed");
                                let _ = c.close();
                                client = None;
                                last_connect_fail = Some(Instant::now());
                                set_status(&status, "Waiting for Discord");
                            }
                        }
                    }
                }
            }
        }
    }

    /// Sets up the Windows System Tray with fail-safe Main Window recovery, async Mini-Player toggle,
    /// playback controls, Smooth Transitions toggles, and clean Quit.
    pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
        let show_hide =
            MenuItemBuilder::with_id(MENU_SHOW_HIDE, "Show / Hide YouTube Music").build(app)?;
        let mini = MenuItemBuilder::with_id(MENU_MINI_PLAYER, "Toggle Mini-Player").build(app)?;
        let sep1 = PredefinedMenuItem::separator(app)?;
        let play_pause = MenuItemBuilder::with_id(MENU_PLAY_PAUSE, "Play / Pause").build(app)?;
        let next = MenuItemBuilder::with_id(MENU_NEXT, "Next Track").build(app)?;
        let prev = MenuItemBuilder::with_id(MENU_PREVIOUS, "Previous Track").build(app)?;
        let sep2 = PredefinedMenuItem::separator(app)?;
        let toggle_xf =
            MenuItemBuilder::with_id(MENU_TRANSITION_TOGGLE, "Toggle Smooth Transitions")
                .build(app)?;
        let toggle_mode = MenuItemBuilder::with_id(
            MENU_TRANSITION_MODE,
            "Cycle Automix / Drop Mashup / Crossfade",
        )
        .build(app)?;
        let sep3 = PredefinedMenuItem::separator(app)?;
        let quit = MenuItemBuilder::with_id(MENU_QUIT, "Quit YouTube Music").build(app)?;

        let menu = MenuBuilder::new(app)
            .items(&[
                &show_hide,
                &mini,
                &sep1,
                &play_pause,
                &next,
                &prev,
                &sep2,
                &toggle_xf,
                &toggle_mode,
                &sep3,
                &quit,
            ])
            .build()?;

        let mut builder = TrayIconBuilder::with_id("ytm-standalone-tray")
            .tooltip("YouTube Music")
            .menu(&menu)
            .show_menu_on_left_click(false)
            .on_menu_event(|app, event| {
                let engine = Arc::clone(app.state::<Arc<AudioEngine>>().inner());
                let win_ctrl = Arc::clone(app.state::<Arc<WindowController>>().inner());
                let cache = Arc::clone(app.state::<Arc<AppCache>>().inner());

                match event.id().as_ref() {
                    MENU_SHOW_HIDE => win_ctrl.toggle_main_visibility(app),
                    MENU_MINI_PLAYER => {
                        // MUST run off the main UI thread so WebviewWindowBuilder::build() never deadlocks!
                        let app_bg = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = tokio::task::spawn_blocking(move || {
                                if let Err(err) = win_ctrl.toggle_mini_player(&app_bg) {
                                    warn!(?err, "Tray Mini-Player toggle failed");
                                }
                            })
                            .await;
                        });
                    }
                    MENU_PLAY_PAUSE => engine.toggle_play_pause(),
                    MENU_NEXT => engine.next_track(),
                    MENU_PREVIOUS => engine.previous_track(),
                    MENU_TRANSITION_TOGGLE => {
                        let settings = cache.update_settings(|s| {
                            s.transition.enabled = !s.transition.enabled;
                        });
                        engine.set_transition_config(settings.transition.clone());
                        let _ = app.emit_to(
                            MAIN_WINDOW_LABEL,
                            "transition-config-changed",
                            &settings.transition,
                        );
                    }
                    MENU_TRANSITION_MODE => {
                        let settings = cache.update_settings(|s| {
                            s.transition.mode = match s.transition.mode {
                                TransitionMode::Automix => TransitionMode::DropMashup,
                                TransitionMode::DropMashup => TransitionMode::Crossfade,
                                TransitionMode::Crossfade => TransitionMode::Automix,
                            };
                            s.transition.enabled = true;
                        });
                        engine.set_transition_config(settings.transition.clone());
                        let _ = app.emit_to(
                            MAIN_WINDOW_LABEL,
                            "transition-config-changed",
                            &settings.transition,
                        );
                    }
                    MENU_QUIT => {
                        info!("Quit requested from system tray");
                        win_ctrl.quit_app_cleanly(app);
                    }
                    _ => {}
                }
            })
            .on_tray_icon_event(|tray, event| {
                // Fail-safe #3: Left-clicking the tray icon ALWAYS restores & focuses Main Window!
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    let app = tray.app_handle();
                    let win_ctrl = app.state::<Arc<WindowController>>();
                    win_ctrl.show_and_focus_main(app);
                }
            });

        if let Some(icon) = app.default_window_icon().cloned() {
            builder = builder.icon(icon);
        }

        builder.build(app)?;
        Ok(())
    }

    /// Registers system-wide hardware media keys and fallback keyboard shortcuts.
    pub fn setup_global_hotkeys(app: &AppHandle) {
        let bindings: &[(&str, Shortcut, &str)] = &[
            (
                "MediaPlayPause",
                Shortcut::new(None, Code::MediaPlayPause),
                "play_pause",
            ),
            (
                "MediaTrackNext",
                Shortcut::new(None, Code::MediaTrackNext),
                "next",
            ),
            (
                "MediaTrackPrevious",
                Shortcut::new(None, Code::MediaTrackPrevious),
                "previous",
            ),
            ("MediaStop", Shortcut::new(None, Code::MediaStop), "stop"),
            (
                "Ctrl+Alt+Space",
                Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::Space),
                "play_pause",
            ),
            (
                "Ctrl+Alt+Right",
                Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::ArrowRight),
                "next",
            ),
            (
                "Ctrl+Alt+Left",
                Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::ArrowLeft),
                "previous",
            ),
            (
                "Ctrl+Alt+M",
                Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyM),
                "mini",
            ),
            (
                "Ctrl+Shift+Space",
                Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Space),
                "quick_search",
            ),
        ];

        let manager = app.global_shortcut();
        for &(label, shortcut, action) in bindings {
            let act = action.to_string();
            let res = manager.on_shortcut(shortcut, move |app, _shortcut, event| {
                if event.state != ShortcutState::Pressed {
                    return;
                }
                let engine = Arc::clone(app.state::<Arc<AudioEngine>>().inner());
                let win_ctrl = Arc::clone(app.state::<Arc<WindowController>>().inner());
                match act.as_str() {
                    "play_pause" => engine.toggle_play_pause(),
                    "next" => engine.next_track(),
                    "previous" => engine.previous_track(),
                    "stop" => engine.set_playing(false),
                    "quick_search" => {
                        win_ctrl.show_and_focus_main(app);
                        let _ = app.emit_to(MAIN_WINDOW_LABEL, "focus-quick-search", ());
                    }
                    "mini" => {
                        // Spawn off the UI thread so creating the Mini-Player never deadlocks WebView2!
                        let app_bg = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = tokio::task::spawn_blocking(move || {
                                if let Err(err) = win_ctrl.toggle_mini_player(&app_bg) {
                                    warn!(?err, "Hotkey Mini-Player toggle failed");
                                }
                            })
                            .await;
                        });
                    }
                    _ => {}
                }
            });

            match res {
                Ok(()) => info!(shortcut = label, action, "Registered global shortcut"),
                Err(err) => warn!(shortcut = label, ?err, "Global shortcut unavailable"),
            }
        }
    }
}

#[cfg(target_os = "android")]
mod android {
    use crate::audio::AudioEngine;
    use crate::models::{PlayerSnapshot, Track};
    use std::sync::Arc;
    use tauri::AppHandle;

    pub struct OsIntegration;

    impl OsIntegration {
        pub fn new(_initial_discord_enabled: bool) -> Self {
            Self
        }

        pub fn discord_status(&self) -> String {
            "Off".to_string()
        }

        pub fn init_smtc(&self, _app: &AppHandle, _engine: Arc<AudioEngine>) {}

        pub fn sync_track_active(&self, _track: &Track, _snap: &PlayerSnapshot) {}

        pub fn sync_playback(&self, _snap: &PlayerSnapshot) {}

        pub fn sync_seek_position(&self, _snap: &PlayerSnapshot) {}

        pub fn set_discord_enabled(&self, _enabled: bool, _snap: &PlayerSnapshot) {}
    }

    pub fn setup_tray(_app: &AppHandle) -> tauri::Result<()> {
        Ok(())
    }

    pub fn setup_global_hotkeys(_app: &AppHandle) {}
}

#[cfg(not(target_os = "android"))]
pub use desktop::{
    OsIntegration, clamp_discord_str, compute_discord_timestamps_ms, setup_global_hotkeys,
    setup_tray,
};
#[cfg(target_os = "android")]
pub use android::{OsIntegration, setup_global_hotkeys, setup_tray};

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn clamps_discord_strings_safely_on_unicode_boundaries() {
        assert_eq!(clamp_discord_str(""), "YouTube Music");
        assert_eq!(clamp_discord_str("   "), "YouTube Music");
        assert_eq!(clamp_discord_str("A"), "A ");
        assert_eq!(clamp_discord_str("Faint"), "Faint");

        let long_ua = "Пісня ".repeat(35); // > 128 chars with multi-byte Cyrillic UTF-8!
        let clamped = clamp_discord_str(&long_ua);
        assert!(clamped.chars().count() <= 128);
        assert!(clamped.ends_with("..."));
    }

    #[test]
    fn computes_discord_timestamps_ms_with_playback_speed() {
        let now_ms = 1_700_000_000_000i64;
        // Normal 1.0x: 45s into a 180s track -> start = now - 45s, end = now + 135s
        let (s1, e1) = compute_discord_timestamps_ms(now_ms, 45.0, 180.0, 1.0).unwrap();
        assert_eq!(s1, now_ms - 45_000);
        assert_eq!(e1, now_ms + 135_000);

        // 1.5x speed: 90s remaining plays in 60s wall clock!
        let (s2, e2) = compute_discord_timestamps_ms(now_ms, 90.0, 180.0, 1.5).unwrap();
        assert_eq!(s2, now_ms - 90_000);
        assert_eq!(e2, now_ms + 60_000);

        // Invalid or zero duration returns None
        assert!(compute_discord_timestamps_ms(now_ms, 10.0, 0.0, 1.0).is_none());
        assert!(compute_discord_timestamps_ms(now_ms, f64::NAN, 180.0, 1.0).is_none());
    }
}
