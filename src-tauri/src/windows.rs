#[cfg(not(target_os = "android"))]
use crate::audio::AudioEngine;
#[cfg(not(target_os = "android"))]
use crate::auth::{AuthManager, LOGIN_WINDOW_LABEL};
use crate::cache::AppCache;
use crate::models::{MemoryStats, sanitize_mini_mode};
#[cfg(not(target_os = "android"))]
use crate::models::{SavedWindowState, sanitize_mini_opacity};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_os = "android"))]
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
#[cfg(not(target_os = "android"))]
use std::sync::Mutex;
#[cfg(not(target_os = "android"))]
use std::time::Duration;
use tauri::webview::Color;
use tauri::{AppHandle, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
#[cfg(not(target_os = "android"))]
use tauri::{Emitter, LogicalSize, Manager, PhysicalPosition, Size, WindowEvent};
use tracing::{info, warn};

pub const MAIN_WINDOW_LABEL: &str = "main";
pub const MINI_WINDOW_LABEL: &str = "mini";

pub const MINI_WIDTH: f64 = 396.0;
pub const MINI_HEIGHT: f64 = 132.0;
#[cfg(not(target_os = "android"))]
const MIN_MAIN_WIDTH: f64 = 860.0;
#[cfg(not(target_os = "android"))]
const MIN_MAIN_HEIGHT: f64 = 560.0;

pub fn mini_dimensions_for_mode(mode: &str) -> (f64, f64, f64) {
    match sanitize_mini_mode(mode).as_str() {
        "bar" => (430.0, 58.0, 16.0),
        "cover" => (186.0, 186.0, 18.0),
        _ => (MINI_WIDTH, MINI_HEIGHT, 18.0),
    }
}

#[cfg(not(target_os = "android"))]
fn build_webview_browser_args(proxy_url: &str) -> String {
    let trimmed = proxy_url.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"')
    {
        return WEBVIEW_BROWSER_ARGS.to_string();
    }
    format!(
        "{WEBVIEW_BROWSER_ARGS} --proxy-server={trimmed} --proxy-bypass-list=localhost;127.0.0.1"
    )
}

/// Identical low-memory WebView2 browser flags passed to BOTH `main` and `mini` so they share
/// ONE Chromium browser + GPU process (avoiding both the ~530 MB duplicate WebView2 instance
/// AND Windows WebView2 `HRESULT(0x8007139F)` environment option collisions).
/// - `--disable-quic` forces clean TCP/HTTP2 for `youtube.com` & `*.googlevideo.com` so VPNs,
///   local proxies (v2rayN/Hiddify/Nekoray/Amnezia/Clash), and DPI networks never stall on UDP 433.
/// - `--disable-accelerated-video-decode` eliminates ~150-250 MB of DXVA/D3D11 hardware video
///   decode surfaces for hidden audio-only YouTube IFrames while keeping 2D/CSS GPU compositing!
/// - `CalculateNativeWinOcclusion` is intentionally left ENABLED so occluded/hidden windows
///   automatically release compositor memory.
#[cfg(not(target_os = "android"))]
const WEBVIEW_BROWSER_ARGS: &str = concat!(
    "--autoplay-policy=no-user-gesture-required ",
    "--disable-quic ",
    "--disable-accelerated-video-decode ",
    "--disable-background-timer-throttling ",
    "--disable-renderer-backgrounding ",
    "--disable-backgrounding-occluded-windows ",
    "--disable-background-networking ",
    "--disable-component-update ",
    "--disable-sync ",
    "--disable-default-apps ",
    "--disable-extensions ",
    "--disable-domain-reliability ",
    "--disable-breakpad ",
    "--disable-webgl ",
    "--disable-webgl2 ",
    "--disable-3d-apis ",
    "--disable-speech-api ",
    "--disable-spell-checking ",
    "--disable-notifications ",
    "--renderer-process-limit=2 ",
    "--num-raster-threads=2 ",
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,Translate,OptimizationGuideModelDownloading,MediaRouter,AutofillServerCommunication ",
    "--disk-cache-size=8388608 ",
    "--media-cache-size=16777216 ",
    "--js-flags=\"--max-old-space-size=64\""
);

/// Removes legacy/orphaned WebView2 profile folders (`EBWebView`, `webview2-profile`,
/// `webview-miniplayer`) from `base_dir` and stale temporary `ytm-desktop-login-*` folders from
/// the OS temp directory so disk space stays lean.
pub fn cleanup_orphaned_profiles(base_dir: &Path) {
    for legacy in ["EBWebView", "webview2-profile", "webview-miniplayer"] {
        let path = base_dir.join(legacy);
        if path.exists() {
            match fs::remove_dir_all(&path) {
                Ok(()) => info!(?path, "Removed orphaned legacy WebView2 profile directory"),
                Err(err) => warn!(?path, ?err, "Could not remove legacy profile directory"),
            }
        }
    }

    let tmp_dir = std::env::temp_dir();
    if let Ok(entries) = fs::read_dir(&tmp_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with("ytm-desktop-login-")
                && entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
            {
                let path = entry.path();
                if fs::remove_dir_all(&path).is_ok() {
                    info!(?path, "Cleaned up stale temporary login WebView directory");
                }
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
struct ReentrancyGuard<'a>(&'a AtomicBool);

#[cfg(not(target_os = "android"))]
impl<'a> ReentrancyGuard<'a> {
    fn try_enter(flag: &'a AtomicBool) -> Option<Self> {
        if flag.swap(true, Ordering::SeqCst) {
            None
        } else {
            Some(Self(flag))
        }
    }
}

#[cfg(not(target_os = "android"))]
impl Drop for ReentrancyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[cfg(target_os = "android")]
pub struct WindowController {
    cache: Arc<AppCache>,
    quitting: AtomicBool,
}

#[cfg(target_os = "android")]
impl WindowController {
    pub fn new(cache: Arc<AppCache>, _base_dir: PathBuf) -> Self {
        Self {
            cache,
            quitting: AtomicBool::new(false),
        }
    }

    pub fn create_main_window(&self, app: &AppHandle) -> tauri::Result<WebviewWindow> {
        let bg = Color(6, 6, 11, 255);
        WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App("index.html".into()))
            .background_color(bg)
            .build()
    }

    pub fn pulse_main_controller_for_deck_load(&self, _app: &AppHandle, _req_id: u64) {}

    pub fn end_deck_load_pulse_if_hidden(&self, _app: &AppHandle, _req_id: u64) {}

    pub fn pulse_hidden_playback_wake_fallback(&self, _app: &AppHandle) {}

    pub fn is_main_webview_visible(&self) -> bool {
        true
    }

    pub fn schedule_open_low_memory_settle(&self, _app: &AppHandle) {}

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::Relaxed)
    }

    pub fn mark_quitting(&self) {
        self.quitting.store(true, Ordering::SeqCst);
    }

    pub fn quit_app_cleanly(&self, _app: &AppHandle) {
        self.quitting.store(true, Ordering::SeqCst);
        self.cache.flush_and_checkpoint();
    }

    pub fn enter_mini_player(&self, _app: &AppHandle) -> tauri::Result<()> {
        Ok(())
    }

    pub fn exit_mini_player(&self, _app: &AppHandle) -> tauri::Result<()> {
        Ok(())
    }

    pub fn toggle_mini_player(&self, _app: &AppHandle) -> tauri::Result<bool> {
        Ok(false)
    }

    pub fn set_fullscreen(&self, _app: &AppHandle, _fullscreen: bool) -> tauri::Result<bool> {
        Ok(true)
    }

    pub fn toggle_fullscreen(&self, _app: &AppHandle) -> tauri::Result<bool> {
        Ok(true)
    }

    pub fn is_fullscreen(&self, _app: &AppHandle) -> bool {
        true
    }

    pub fn show_and_focus_main(&self, _app: &AppHandle) {}

    pub fn capture_and_save_main(&self, _win: &WebviewWindow) {}

    pub fn set_mini_appearance(
        &self,
        _app: &AppHandle,
        mode: Option<String>,
        opacity: Option<f32>,
    ) -> (String, f32) {
        let m = mode.map(|v| sanitize_mini_mode(&v)).unwrap_or_else(|| "card".to_string());
        let o = opacity.unwrap_or(0.96);
        (m, o)
    }
}

#[cfg(not(target_os = "android"))]
pub struct WindowController {
    cache: Arc<AppCache>,
    base_dir: PathBuf,
    saved_window: Mutex<SavedWindowState>,
    quitting: AtomicBool,
    mini_destroy_gen: Arc<AtomicU64>,
    main_focused: AtomicBool,
    mini_focused: AtomicBool,
    game_mode: AtomicBool,
    main_ui_visible: AtomicBool,
    main_wv_visible: AtomicBool,
    main_event_reentry: AtomicBool,
    trim_gen: Arc<AtomicU64>,
    pulse_gen: Arc<AtomicU64>,
    active_pulse_req_id: AtomicU64,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    low_mem_gen: Arc<AtomicU64>,
}

#[cfg(not(target_os = "android"))]
impl WindowController {
    pub fn new(cache: Arc<AppCache>, base_dir: PathBuf) -> Self {
        let saved = cache.load_settings().window;
        Self {
            cache,
            base_dir,
            saved_window: Mutex::new(saved),
            quitting: AtomicBool::new(false),
            mini_destroy_gen: Arc::new(AtomicU64::new(0)),
            main_focused: AtomicBool::new(true),
            mini_focused: AtomicBool::new(false),
            game_mode: AtomicBool::new(false),
            main_ui_visible: AtomicBool::new(true),
            main_wv_visible: AtomicBool::new(true),
            main_event_reentry: AtomicBool::new(false),
            trim_gen: Arc::new(AtomicU64::new(0)),
            pulse_gen: Arc::new(AtomicU64::new(0)),
            active_pulse_req_id: AtomicU64::new(0),
            low_mem_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Single authoritative guard verifying that the Win32 main window is genuinely hidden or
    /// occluded in Game Mode BEFORE calling `SetIsVisible(false)` on WebView2's controller —
    /// making a solid `#06060b` black open/focused window mathematically impossible!
    fn can_hide_main_webview_controller(&self, main: &WebviewWindow) -> bool {
        if main.is_focused().unwrap_or(false) {
            return false;
        }
        let is_visible = main.is_visible().unwrap_or(false);
        let is_game = self.game_mode.load(Ordering::Relaxed);
        !is_visible || is_game
    }

    fn restore_main_webview_visible(&self, main: &WebviewWindow) {
        self.pulse_gen.fetch_add(1, Ordering::SeqCst);
        self.main_wv_visible.store(true, Ordering::SeqCst);
        set_webview_controller_visible(main, true);
    }

    fn clear_game_mode_if_active(&self, app: &AppHandle) {
        if self.game_mode.swap(false, Ordering::SeqCst) {
            if let Some(engine) = app.try_state::<Arc<AudioEngine>>() {
                engine.set_game_mode(false);
            }
            let _ = app.emit_to(MAIN_WINDOW_LABEL, "game-mode-changed", false);
        }
    }

    /// Briefly wakes WebView2's `ICoreWebView2Controller` (`SetIsVisible(true)`) for up to 6.0s
    /// when a new track (`LoadTrack`) or end-of-track advance (`EndOfTrackWake`) occurs while
    /// minimized/hidden in System Tray OR Game Mode — WITHOUT showing the Win32 HWND and WITHOUT
    /// clearing `body.bg-suspended` (hidden UI work is deferred so GPU stays ~0%!). Cancelled early
    /// by `end_deck_load_pulse_if_hidden()` the moment `TrackActive` confirms playback started (~0.8s).
    pub fn pulse_main_controller_for_deck_load(&self, app: &AppHandle, req_id: u64) {
        if req_id > 0 {
            self.active_pulse_req_id.fetch_max(req_id, Ordering::SeqCst);
        }
        if self.main_wv_visible.load(Ordering::Relaxed) {
            return;
        }
        let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
            return;
        };
        if !self.can_hide_main_webview_controller(&main) {
            self.restore_main_webview_visible(&main);
            return;
        }
        let token = self.pulse_gen.fetch_add(1, Ordering::SeqCst) + 1;
        set_webview_controller_visible(&main, true);

        let pulse_gen = Arc::clone(&self.pulse_gen);
        let app_bg = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(6000));
            if pulse_gen.load(Ordering::SeqCst) != token {
                return;
            }
            if let Some(ctrl) = app_bg.try_state::<Arc<WindowController>>()
                && let Some(m) = app_bg.get_webview_window(MAIN_WINDOW_LABEL)
            {
                if !ctrl.can_hide_main_webview_controller(&m) {
                    ctrl.restore_main_webview_visible(&m);
                    return;
                }
                if ctrl.main_wv_visible.load(Ordering::Relaxed) {
                    return;
                }
                set_webview_controller_visible(&m, false);
                enforce_webview_low_memory_mode(&m);
                ctrl.cache.shrink_memory();
                if ctrl.game_mode.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
                if pulse_gen.load(Ordering::SeqCst) == token
                    && !ctrl.main_wv_visible.load(Ordering::Relaxed)
                    && ctrl.can_hide_main_webview_controller(&m)
                    && !ctrl.game_mode.load(Ordering::Relaxed)
                    && !ctrl.is_quitting()
                {
                    trim_process_tree_working_sets();
                }
            }
        });
    }

    /// Ends an active hidden deck-load pulse shortly after `EngineEvent::TrackActive` fires,
    /// giving YouTube's audio pipeline + `postDeckTrueVolume` a 600 ms settle grace before
    /// returning WebView2 to `SetIsVisible(false)`. Guards against BOTH stale `TrackActive`
    /// events (`req_id < active_pulse_req_id`) AND open/focused windows (`can_hide_main_webview_controller`).
    pub fn end_deck_load_pulse_if_hidden(&self, app: &AppHandle, req_id: u64) {
        if req_id < self.active_pulse_req_id.load(Ordering::SeqCst) {
            return;
        }
        if self.main_wv_visible.load(Ordering::Relaxed) {
            return;
        }
        let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
            return;
        };
        if !self.can_hide_main_webview_controller(&main) {
            self.restore_main_webview_visible(&main);
            return;
        }
        let token = self.pulse_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let pulse_gen = Arc::clone(&self.pulse_gen);
        let app_bg = app.clone();
        std::thread::spawn(move || {
            // 600 ms audio-settle grace so first PCM frames & `__ytmTrueVol` commit cleanly.
            std::thread::sleep(Duration::from_millis(600));
            if pulse_gen.load(Ordering::SeqCst) != token {
                return;
            }
            let Some(ctrl) = app_bg.try_state::<Arc<WindowController>>() else {
                return;
            };
            if ctrl.is_quitting() || ctrl.main_wv_visible.load(Ordering::Relaxed) {
                return;
            }
            let Some(m) = app_bg.get_webview_window(MAIN_WINDOW_LABEL) else {
                return;
            };
            if !ctrl.can_hide_main_webview_controller(&m) {
                ctrl.restore_main_webview_visible(&m);
                return;
            }
            set_webview_controller_visible(&m, false);
            enforce_webview_low_memory_mode(&m);
            ctrl.cache.shrink_memory();

            if ctrl.game_mode.load(Ordering::Relaxed) {
                return;
            }
            // Two staged trims in normal System Tray mode: 600 ms + 2500 ms to reclaim delayed
            // WebView2 `LOW`-memory V8/Blink pages cleanly!
            for delay_ms in [600u64, 2500u64] {
                std::thread::sleep(Duration::from_millis(delay_ms));
                if pulse_gen.load(Ordering::SeqCst) != token {
                    return;
                }
                if ctrl.is_quitting()
                    || ctrl.main_wv_visible.load(Ordering::Relaxed)
                    || ctrl.game_mode.load(Ordering::Relaxed)
                {
                    return;
                }
                let Some(m_check) = app_bg.get_webview_window(MAIN_WINDOW_LABEL) else {
                    return;
                };
                if !ctrl.can_hide_main_webview_controller(&m_check) {
                    return;
                }
                trim_process_tree_working_sets();
            }
        });
    }

    /// Fallback wake invoked ONLY by `hiddenLoadWatchdog` when playback genuinely stalls > 2.5s
    /// while hidden. In Game Mode, uses a 2500 ms wake (cancelled early on `TrackActive`) and SKIPS
    /// working-set trimming so active fullscreen gameplay never hits page-fault hitches.
    pub fn pulse_hidden_playback_wake_fallback(&self, app: &AppHandle) {
        if self.main_wv_visible.load(Ordering::Relaxed) {
            return;
        }
        let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
            return;
        };
        if !self.can_hide_main_webview_controller(&main) {
            self.restore_main_webview_visible(&main);
            return;
        }
        if !self.game_mode.load(Ordering::Relaxed) {
            let cur_req = self.active_pulse_req_id.load(Ordering::SeqCst);
            self.pulse_main_controller_for_deck_load(app, cur_req);
            return;
        }
        let token = self.pulse_gen.fetch_add(1, Ordering::SeqCst) + 1;
        set_webview_controller_visible(&main, true);

        let pulse_gen = Arc::clone(&self.pulse_gen);
        let app_bg = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2500));
            if pulse_gen.load(Ordering::SeqCst) != token {
                return;
            }
            if let Some(ctrl) = app_bg.try_state::<Arc<WindowController>>()
                && let Some(m) = app_bg.get_webview_window(MAIN_WINDOW_LABEL)
            {
                if !ctrl.can_hide_main_webview_controller(&m) {
                    ctrl.restore_main_webview_visible(&m);
                    return;
                }
                if ctrl.main_wv_visible.load(Ordering::Relaxed) {
                    return;
                }
                set_webview_controller_visible(&m, false);
                enforce_webview_low_memory_mode(&m);
                ctrl.cache.shrink_memory();
                // Intentionally skip `trim_process_tree_working_sets()` while in Game Mode!
            }
        });
    }

    pub fn is_main_webview_visible(&self) -> bool {
        self.main_wv_visible.load(Ordering::Relaxed)
    }

    /// Zero-stutter open-window RAM optimizer: keeps `NORMAL` memory target briefly during
    /// immediate clicks/focus transitions, then drops WebView2 to `LOW` + shrinks SQLite cache
    /// after 4 seconds and gently repeats every 45 seconds while open (NEVER calls
    /// `K32EmptyWorkingSet` while open, so zero UI stutter!).
    #[cfg(target_os = "windows")]
    pub fn schedule_open_low_memory_settle(&self, app: &AppHandle) {
        let token = self.low_mem_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let low_gen = Arc::clone(&self.low_mem_gen);
        let app_bg = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            loop {
                if low_gen.load(Ordering::SeqCst) != token {
                    return;
                }
                let Some(ctrl) = app_bg.try_state::<Arc<WindowController>>() else {
                    return;
                };
                if ctrl.is_quitting() || !ctrl.main_wv_visible.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(m) = app_bg.get_webview_window(MAIN_WINDOW_LABEL) {
                    enforce_webview_low_memory_mode(&m);
                }
                ctrl.cache.shrink_memory();
                // Gentle 45-second periodic settle while open (sleeping in 5s chunks for crisp exit)
                for _ in 0..9 {
                    std::thread::sleep(Duration::from_secs(5));
                    if low_gen.load(Ordering::SeqCst) != token || ctrl.is_quitting() {
                        return;
                    }
                }
            }
        });
    }

    #[cfg(not(target_os = "windows"))]
    pub fn schedule_open_low_memory_settle(&self, _app: &AppHandle) {}

    /// Emits `"window-visibility-changed"` to pause/resume CSS/Canvas/rAF layers (`0.00%` GPU!)
    /// WITHOUT tearing down WebView2's DirectComposition swapchain — used on normal taskbar
    /// minimize/restore to eliminate 144 Hz / VRR flickering while keeping background track
    /// switching 100% rock-solid!
    pub fn set_main_ui_visible(&self, app: &AppHandle, main: &WebviewWindow, visible: bool) {
        let prev_ui = self.main_ui_visible.swap(visible, Ordering::SeqCst);
        if visible {
            // Ensure WebView2 controller is visible if returning from tray or Game Mode.
            if !self.main_wv_visible.swap(true, Ordering::SeqCst) {
                self.pulse_gen.fetch_add(1, Ordering::SeqCst);
                set_webview_controller_visible(main, true);
            }
            if !prev_ui {
                let _ = app.emit_to(MAIN_WINDOW_LABEL, "window-visibility-changed", true);
            }
        } else if prev_ui {
            let _ = app.emit_to(MAIN_WINDOW_LABEL, "window-visibility-changed", false);
        }
    }

    /// Synchronizes WebView2's `ICoreWebView2Controller::SetIsVisible` AND emits an explicit
    /// `"window-visibility-changed"` event to the Main Window. Used ONLY when explicitly hidden
    /// to System Tray (`win.hide()`), switching to Mini-Player, or fullscreen Game Mode —
    /// NEVER on normal taskbar minimize/restore (preventing 144 Hz / VRR swapchain flicker!).
    pub fn set_main_render_visible(&self, app: &AppHandle, main: &WebviewWindow, visible: bool) {
        let prev_ui = self.main_ui_visible.swap(visible, Ordering::SeqCst);
        let prev_wv = self.main_wv_visible.swap(visible, Ordering::SeqCst);
        self.pulse_gen.fetch_add(1, Ordering::SeqCst);
        if visible {
            // Restore WebView2 controller visibility BEFORE showing the window or resuming UI animations
            if !prev_wv {
                set_webview_controller_visible(main, true);
            }
            if !prev_ui {
                let _ = app.emit_to(MAIN_WINDOW_LABEL, "window-visibility-changed", true);
            }
        } else {
            // Notify UI FIRST to add `body.bg-suspended` & drop rAF/GPU layers, then suspend controller!
            if prev_ui {
                let _ = app.emit_to(MAIN_WINDOW_LABEL, "window-visibility-changed", false);
            }
            if prev_wv {
                set_webview_controller_visible(main, false);
            }
        }
    }

    /// Synchronizes Windows EcoQoS (`ProcessPowerThrottling`), SQLite page cache, working-set
    /// trimming, and background 1 Hz UI IPC throttling based on visibility + Game Mode state.
    /// Side-by-side visible usage (e.g., Telegram on top) stays fluid at full NORMAL QoS & 4 Hz IPC;
    /// minimized, hidden to tray, or Game Mode engages EcoQoS, LOW WebView2 memory, and 1 Hz IPC!
    pub fn sync_background_state(&self, app: &AppHandle, trim_if_background: bool) {
        let game_mode = self.game_mode.load(Ordering::Relaxed);
        let mini_visible = app
            .get_webview_window(MINI_WINDOW_LABEL)
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false);
        let main_focused = app
            .get_webview_window(MAIN_WINDOW_LABEL)
            .and_then(|w| w.is_focused().ok())
            .unwrap_or(false);
        let main_minimized_or_hidden = app
            .get_webview_window(MAIN_WINDOW_LABEL)
            .map(|w| !w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(false))
            .unwrap_or(true);

        let bg_efficiency = !main_focused && (game_mode || (main_minimized_or_hidden && !mini_visible));
        let ui_backgrounded = bg_efficiency;

        set_windows_background_efficiency(bg_efficiency);
        if let Some(engine) = app.try_state::<Arc<AudioEngine>>() {
            engine.set_ui_backgrounded(ui_backgrounded);
        }
        if bg_efficiency && trim_if_background {
            self.cache.shrink_memory();
            trim_current_process_working_set();
            // Schedule a short 450ms delayed full process-tree working-set trim (after WebView2
            // processes `SetIsVisible(false)` + `LOW` memory).
            // In Game Mode, stop right after this ONE initial trim so active gameplay NEVER suffers
            // periodic working-set page-fault hitches; in normal non-game tray/minimized mode,
            // repeat gently every 90s so tray RAM stays pinned at ~65-85 MB indefinitely.
            let token = self.trim_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let gen_bg = Arc::clone(&self.trim_gen);
            let app_bg = app.clone();
            let started_in_game_mode = game_mode;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(450));
                if gen_bg.load(Ordering::SeqCst) != token {
                    return;
                }
                trim_process_tree_working_sets();
                if started_in_game_mode {
                    return;
                }

                // Follow-up trim 3.0s later in normal System Tray / minimized mode (after WebView2
                // finishes releasing delayed `LOW`-memory Blink/V8 pages) to pin Tray RAM ~75-90 MB.
                for _ in 0..3 {
                    std::thread::sleep(Duration::from_secs(1));
                    if gen_bg.load(Ordering::SeqCst) != token {
                        return;
                    }
                    if let Some(ctrl) = app_bg.try_state::<Arc<WindowController>>()
                        && (ctrl.is_quitting() || ctrl.game_mode.load(Ordering::Relaxed))
                    {
                        return;
                    }
                }
                if gen_bg.load(Ordering::SeqCst) != token {
                    return;
                }
                if let Some(ctrl) = app_bg.try_state::<Arc<WindowController>>() {
                    if ctrl.is_quitting() || ctrl.game_mode.load(Ordering::Relaxed) {
                        return;
                    }
                    trim_process_tree_working_sets();
                }

                loop {
                    for _ in 0..90 {
                        std::thread::sleep(Duration::from_secs(1));
                        if gen_bg.load(Ordering::SeqCst) != token {
                            return;
                        }
                        if let Some(ctrl) = app_bg.try_state::<Arc<WindowController>>()
                            && (ctrl.is_quitting() || ctrl.game_mode.load(Ordering::Relaxed))
                        {
                            return;
                        }
                    }
                    if gen_bg.load(Ordering::SeqCst) != token {
                        return;
                    }
                    let Some(ctrl) = app_bg.try_state::<Arc<WindowController>>() else {
                        return;
                    };
                    if ctrl.is_quitting() || ctrl.game_mode.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some(main) = app_bg.get_webview_window(MAIN_WINDOW_LABEL) {
                        enforce_webview_low_memory_mode(&main);
                    }
                    ctrl.cache.shrink_memory();
                    trim_process_tree_working_sets();
                }
            });
        } else if !bg_efficiency {
            self.trim_gen.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Applies Windows Game Mode transitions cleanly across WebView2 visibility, memory targets, & EcoQoS.
    pub fn apply_game_mode_state(&self, app: &AppHandle, active: bool) {
        self.game_mode.store(active, Ordering::SeqCst);
        if active {
            if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                // Suspend WebView2 controller during Game Mode whenever main is occluded/not foreground
                // so fullscreen DX12 games (e.g. F1 2021 + Discord screenshare) get literal 0.0% GPU overhead!
                if !self.main_focused.load(Ordering::Relaxed)
                    || !main.is_visible().unwrap_or(false)
                    || main.is_minimized().unwrap_or(false)
                {
                    self.set_main_render_visible(app, &main, false);
                }
                enforce_webview_low_memory_mode(&main);
            }
            if let Some(mini) = app.get_webview_window(MINI_WINDOW_LABEL) {
                enforce_webview_low_memory_mode(&mini);
            }
            self.sync_background_state(app, true);
        } else {
            if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL)
                && main.is_visible().unwrap_or(false)
                && !main.is_minimized().unwrap_or(false)
            {
                // Uses guarded `set_main_render_visible` (checks state transition + COM `IsVisible`)
                // so exiting Game Mode cleanly restores WebView2 + UI without redundant COM calls.
                self.set_main_render_visible(app, &main, true);
                set_webview_memory_target_normal(&main);
            }
            if let Some(mini) = app.get_webview_window(MINI_WINDOW_LABEL)
                && mini.is_visible().unwrap_or(false)
            {
                set_webview_memory_target_normal(&mini);
            }
            let still_hidden = app
                .get_webview_window(MAIN_WINDOW_LABEL)
                .map(|w| !w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(false))
                .unwrap_or(true);
            self.sync_background_state(app, still_hidden);
        }
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::Relaxed)
    }

    pub fn mark_quitting(&self) {
        self.quitting.store(true, Ordering::SeqCst);
    }

    /// Cleanly terminates the entire desktop application (audio engine, all windows, login watcher,
    /// and process exit) so clicking `X` or Tray Quit NEVER leaves a zombie process behind.
    pub fn quit_app_cleanly(&self, app: &AppHandle) {
        if self.quitting.swap(true, Ordering::SeqCst) {
            return;
        }
        self.mini_destroy_gen.fetch_add(1, Ordering::SeqCst);
        info!("Shutting down YouTube Music Desktop cleanly");

        if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            if main.is_fullscreen().unwrap_or(false) {
                let _ = main.set_fullscreen(false);
            }
            self.capture_and_save_main(&main);
        }
        if let Some(mini) = app.get_webview_window(MINI_WINDOW_LABEL) {
            self.capture_and_save_mini(&mini);
            let _ = mini.destroy();
        }
        if let Some(auth) = app.try_state::<Arc<AuthManager>>() {
            auth.cancel_login_watcher();
        }
        if let Some(login) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
            let _ = login.destroy();
        }
        if let Some(engine) = app.try_state::<Arc<AudioEngine>>() {
            engine.shutdown();
        }
        self.cache.flush_and_checkpoint();

        // Last-resort process watchdog ONLY if Windows COM/WebView2 teardown ever stalls past 1.5s.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(1500));
            std::process::exit(0);
        });

        app.exit(0);
    }

/// Document-start init script injected into all frames of the main window (`WebView2` & `WebKitGTK`).
/// Strictly scoped to `youtube.com/embed/*` iframes:
/// 1. Intercepts `HTMLMediaElement.prototype.volume` BEFORE YouTube's `base.js` loads so YouTube's
///    `-14 LUFS` attenuation (`~0.44`) never squashes `<video>.volume` below our exact target (`1.0`).
/// 2. Intercepts `HTMLMediaElement.prototype.playbackRate` for continuous pitch-preserving Automix
///    tempo lock (`[0.92, 1.08]` via `__ytmTrueRate`, `null` restores normal user playback speeds).
/// 3. Provides safe, lazy DJ Bass-Swap low-shelf EQ (`220 Hz`, `-18..=0 dB` via `__ytmBassDb`),
///    creating ZERO Web Audio nodes until `__ytmBassDb < -0.25` on verified `blob:` MSE streams.
const YT_EMBED_TRUE_VOLUME_SCRIPT: &str = r#"(() => {
  try {
    if (
      !/(^|\.)youtube(?:-nocookie)?\.com$/i.test(location.hostname) ||
      !location.pathname.startsWith("/embed/")
    ) {
      return;
    }
    const proto = typeof HTMLMediaElement !== "undefined" && HTMLMediaElement.prototype;
    if (!proto) return;
    const desc = Object.getOwnPropertyDescriptor(proto, "volume");
    if (!desc || typeof desc.get !== "function" || typeof desc.set !== "function") {
      return;
    }
    const nativeGet = desc.get;
    const nativeSet = desc.set;
    let targetTrueVol = null;
    let inApply = false;

    const rateDesc = Object.getOwnPropertyDescriptor(proto, "playbackRate");
    const nativeRateGet = rateDesc && typeof rateDesc.get === "function" ? rateDesc.get : null;
    const nativeRateSet = rateDesc && typeof rateDesc.set === "function" ? rateDesc.set : null;
    let targetTrueRate = null;
    let inRateApply = false;

    const dspMap = typeof WeakMap !== "undefined" ? new WeakMap() : null;
    let dspArmed = false;
    let targetBassDb = 0;
    let targetMidDb = 0;
    let targetHpfHz = 20;
    let targetBlendGain = 1;

    const hasDspEntry = (el) => {
      if (!dspMap || !(el instanceof HTMLMediaElement)) return false;
      const entry = dspMap.get(el);
      return Boolean(entry && entry !== false);
    };

    const effectiveMediaVol = (el) => {
      if (targetTrueVol === null) return null;
      if (el.muted) return 0;
      return hasDspEntry(el)
        ? targetTrueVol
        : Math.max(0, Math.min(1, targetTrueVol * targetBlendGain));
    };

    const applyVolToEl = (el) => {
      const expected = effectiveMediaVol(el);
      if (expected === null) return;
      inApply = true;
      try {
        nativeSet.call(el, expected);
      } catch {} finally {
        inApply = false;
      }
    };

    const applyToAllMedia = () => {
      if (targetTrueVol === null) return;
      const list = document.querySelectorAll("video, audio");
      for (let i = 0; i < list.length; i++) {
        applyVolToEl(list[i]);
      }
    };

    const applyRateToEl = (el) => {
      if (targetTrueRate === null || !nativeRateSet) return;
      inRateApply = true;
      try {
        try {
          el.preservesPitch = true;
          el.mozPreservesPitch = true;
          el.webkitPreservesPitch = true;
        } catch {}
        nativeRateSet.call(el, targetTrueRate);
      } catch {} finally {
        inRateApply = false;
      }
    };

    const applyRateToAllMedia = () => {
      if (targetTrueRate === null || !nativeRateSet) return;
      const list = document.querySelectorAll("video, audio");
      for (let i = 0; i < list.length; i++) {
        applyRateToEl(list[i]);
      }
    };

    // Pre-attaches the 3-band DJ Isolator + GainNode + Soft-Limiter ONCE before playback starts
    // (on loadedmetadata or while paused) — NEVER detaches an already-playing <video> mid-song!
    const attachDspIfEligible = (el, fromLoadedMetadata = false) => {
      if (!dspArmed || !dspMap || !(el instanceof HTMLMediaElement)) return null;
      const existing = dspMap.get(el);
      if (existing === false) return null;
      if (existing) return existing;
      // Strict same-origin MSE safety gate (never risk CORS zeroing).
      const src = typeof el.src === "string" ? el.src : "";
      if (!src.startsWith("blob:")) return null;
      // Never attach mid-song on an actively playing element (eliminates 50-150 ms audio tear/pop!)
      if (!fromLoadedMetadata && !el.paused && el.currentTime > 0.05) return null;
      try {
        const AudioCtx = window.AudioContext || window.webkitAudioContext;
        if (!AudioCtx) {
          dspMap.set(el, false);
          return null;
        }
        const ctx = new AudioCtx();
        const source = ctx.createMediaElementSource(el);
        const lowShelf = ctx.createBiquadFilter();
        lowShelf.type = "lowshelf";
        lowShelf.frequency.value = 220;
        lowShelf.Q.value = 0.707;
        lowShelf.gain.value = targetBassDb;
        const midPeak = ctx.createBiquadFilter();
        midPeak.type = "peaking";
        midPeak.frequency.value = 1200;
        midPeak.Q.value = 0.85;
        midPeak.gain.value = targetMidDb;
        const highPass = ctx.createBiquadFilter();
        highPass.type = "highpass";
        highPass.frequency.value = targetHpfHz;
        highPass.Q.value = 0.707;
        const blendGain = ctx.createGain();
        blendGain.gain.value = targetBlendGain;
        const limiter = ctx.createDynamicsCompressor();
        limiter.threshold.value = -1.5;
        limiter.knee.value = 6;
        limiter.ratio.value = 12;
        limiter.attack.value = 0.002;
        limiter.release.value = 0.08;
        source.connect(lowShelf);
        lowShelf.connect(midPeak);
        midPeak.connect(highPass);
        highPass.connect(blendGain);
        blendGain.connect(limiter);
        limiter.connect(ctx.destination);
        const entry = { ctx, source, lowShelf, midPeak, highPass, blendGain, limiter };
        dspMap.set(el, entry);
        applyVolToEl(el);
        return entry;
      } catch {
        dspMap.set(el, false);
        return null;
      }
    };

    const applyDspParamsToEl = (el) => {
      if (!dspMap || !(el instanceof HTMLMediaElement)) return;
      const entry = dspMap.get(el);
      if (!entry || entry === false) {
        applyVolToEl(el);
        return;
      }
      try {
        if (entry.ctx && entry.ctx.state === "suspended") {
          entry.ctx.resume().catch(() => {});
        }
        const now = entry.ctx.currentTime;
        const bassTc = targetBassDb === 0 ? 0.042 : 0.032;
        entry.lowShelf.gain.setTargetAtTime(targetBassDb, now, bassTc);
        const midTc = targetMidDb === 0 ? 0.042 : 0.032;
        entry.midPeak.gain.setTargetAtTime(targetMidDb, now, midTc);
        if (targetHpfHz > 25) {
          entry.highPass.frequency.setTargetAtTime(targetHpfHz, now, 0.032);
          entry.highPass.Q.setTargetAtTime(0.78, now, 0.04);
        } else {
          entry.highPass.frequency.setTargetAtTime(20, now, 0.03);
          entry.highPass.Q.setTargetAtTime(0.707, now, 0.035);
        }
        entry.blendGain.gain.setTargetAtTime(targetBlendGain, now, 0.025);
      } catch {}
    };

    const applyDspToAllMedia = (tryAttachPaused = false) => {
      const list = document.querySelectorAll("video, audio");
      for (let i = 0; i < list.length; i++) {
        const el = list[i];
        if (tryAttachPaused) attachDspIfEligible(el, false);
        applyDspParamsToEl(el);
      }
    };

    window.addEventListener("message", (ev) => {
      const d = ev && ev.data;
      if (!d || typeof d !== "object") return;
      if (typeof d.__ytmDspArm === "boolean") {
        dspArmed = d.__ytmDspArm;
        if (!dspArmed) {
          targetBassDb = 0;
          targetMidDb = 0;
          targetHpfHz = 20;
          targetBlendGain = 1;
        }
        applyDspToAllMedia(dspArmed);
      }
      if (typeof d.__ytmTrueVol === "number" && Number.isFinite(d.__ytmTrueVol)) {
        targetTrueVol = Math.max(0, Math.min(1, d.__ytmTrueVol));
        applyToAllMedia();
      }
      if ("__ytmTrueRate" in d) {
        if (d.__ytmTrueRate === null) {
          targetTrueRate = null;
        } else if (typeof d.__ytmTrueRate === "number" && Number.isFinite(d.__ytmTrueRate)) {
          targetTrueRate = Math.max(0.92, Math.min(1.08, d.__ytmTrueRate));
          applyRateToAllMedia();
        }
      }
      let dspDirty = false;
      if (typeof d.__ytmBassDb === "number" && Number.isFinite(d.__ytmBassDb)) {
        targetBassDb = Math.max(-24, Math.min(0, d.__ytmBassDb));
        dspDirty = true;
      }
      if (typeof d.__ytmMidDb === "number" && Number.isFinite(d.__ytmMidDb)) {
        targetMidDb = Math.max(-12, Math.min(0, d.__ytmMidDb));
        dspDirty = true;
      }
      if (typeof d.__ytmHpfHz === "number" && Number.isFinite(d.__ytmHpfHz)) {
        targetHpfHz = Math.max(20, Math.min(2200, d.__ytmHpfHz));
        dspDirty = true;
      }
      if (typeof d.__ytmBlendGain === "number" && Number.isFinite(d.__ytmBlendGain)) {
        targetBlendGain = Math.max(0, Math.min(1, d.__ytmBlendGain));
        dspDirty = true;
      }
      if (dspDirty) {
        applyDspToAllMedia(false);
      }
    });

    Object.defineProperty(proto, "volume", {
      configurable: true,
      enumerable: desc.enumerable,
      get() {
        return nativeGet.call(this);
      },
      set(v) {
        if (inApply) {
          return nativeSet.call(this, v);
        }
        const expected = effectiveMediaVol(this);
        if (expected !== null) {
          return nativeSet.call(this, expected);
        }
        return nativeSet.call(this, v);
      },
    });

    if (nativeRateGet && nativeRateSet) {
      Object.defineProperty(proto, "playbackRate", {
        configurable: true,
        enumerable: rateDesc.enumerable,
        get() {
          return nativeRateGet.call(this);
        },
        set(v) {
          if (inRateApply) {
            return nativeRateSet.call(this, v);
          }
          if (targetTrueRate !== null) {
            try {
              this.preservesPitch = true;
              this.mozPreservesPitch = true;
              this.webkitPreservesPitch = true;
            } catch {}
            return nativeRateSet.call(this, targetTrueRate);
          }
          return nativeRateSet.call(this, v);
        },
      });
    }

    const enforceOnMedia = (ev) => {
      const el = ev && ev.target;
      if (!(el instanceof HTMLMediaElement)) return;
      if (ev.type === "loadedmetadata" && dspArmed) {
        attachDspIfEligible(el, true);
        applyDspParamsToEl(el);
      } else if (ev.type === "play" && hasDspEntry(el)) {
        applyDspParamsToEl(el);
      }
      if (targetTrueVol !== null && !inApply) {
        const expected = effectiveMediaVol(el);
        try {
          if (expected !== null && Math.abs(nativeGet.call(el) - expected) > 0.004) {
            applyVolToEl(el);
          }
        } catch {}
      }
      if (targetTrueRate !== null && !inRateApply && nativeRateGet && nativeRateSet) {
        try {
          if (Math.abs(nativeRateGet.call(el) - targetTrueRate) > 0.002) {
            applyRateToEl(el);
          }
        } catch {}
      }
    };

    document.addEventListener("play", enforceOnMedia, true);
    document.addEventListener("loadedmetadata", enforceOnMedia, true);
    document.addEventListener("volumechange", enforceOnMedia, true);
    document.addEventListener("ratechange", enforceOnMedia, true);
  } catch {}
})();"#;

    /// Creates the frameless standalone Main Window (`index.html`, `#030303` OLED theme)
    /// pinned to a fixed persistent `%LOCALAPPDATA%\com.ytmdesktop.app\webview-main` profile so
    /// YouTube/Google browser session state persists cleanly across restarts.
    pub fn create_main_window(&self, app: &AppHandle) -> tauri::Result<WebviewWindow> {
        let saved = self.saved_window.lock().unwrap().clone();
        let initial_settings = self.cache.load_settings();
        let browser_args = build_webview_browser_args(&initial_settings.proxy_url);
        let bg = Color(6, 6, 11, 255);
        let main_data_dir = self.base_dir.join("webview-main");
        let _ = fs::create_dir_all(&main_data_dir);

        let mut builder =
            WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App("index.html".into()))
                .title("YouTube Music")
                .decorations(false)
                .shadow(true)
                .resizable(true)
                .inner_size(f64::from(saved.width), f64::from(saved.height))
                .min_inner_size(MIN_MAIN_WIDTH, MIN_MAIN_HEIGHT)
                .background_color(bg)
                .data_directory(main_data_dir)
                .additional_browser_args(&browser_args)
                .initialization_script_for_all_frames(Self::YT_EMBED_TRUE_VOLUME_SCRIPT)
                .visible(true);

        if saved.x.is_none() || saved.y.is_none() {
            builder = builder.center();
        }

        let win = builder.build()?;

        if !is_linux_wayland()
            && let (Some(x), Some(y)) = (saved.x, saved.y)
            && is_pos_on_any_monitor(&win, x, y)
        {
            let _ = win.set_position(PhysicalPosition::new(x, y));
        }

        if let Some(icon) = app.default_window_icon().cloned() {
            let _ = win.set_icon(icon);
        }

        apply_windows_frame_polish(&win, 0x001F_1F1F, true);
        apply_main_dark_bg(&win);
        configure_webview_navigation_guard(&win);
        // On Windows: use NORMAL memory target while focused & visible so WebView2 keeps decoded
        // cover textures warm without mid-animation GC hitches; automatically drop to LOW on
        // blur/minimize/tray/Game Mode. Linux keeps its WebKitGTK low-memory policy unchanged.
        #[cfg(target_os = "windows")]
        {
            set_webview_memory_target_normal(&win);
            self.schedule_open_low_memory_settle(app);
        }
        #[cfg(not(target_os = "windows"))]
        enforce_webview_low_memory_mode(&win);

        // Apply saved UI scale cleanly on startup.
        let saved_scale = self.cache.load_settings().ui_scale;
        if (saved_scale - 1.0).abs() > 0.005 {
            let _ = win.set_zoom(f64::from(saved_scale));
        }

        // Trim startup working-set overhead on the Rust host process once initialization settles.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(5));
            trim_current_process_working_set();
        });

        if saved.maximized {
            let _ = win.maximize();
        }

        let app_ev = app.clone();
        let win_ev = win.clone();
        win.on_window_event(move |event| match event {
            WindowEvent::Resized(_) => {
                let ctrl = app_ev.state::<Arc<WindowController>>();
                let Some(_reentry_guard) = ReentrancyGuard::try_enter(&ctrl.main_event_reentry)
                else {
                    return;
                };
                if let Ok(is_max) = win_ev.is_maximized() {
                    let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "window-maximized", is_max);
                }
                if win_ev.is_minimized().unwrap_or(false) {
                    ctrl.main_focused.store(false, Ordering::SeqCst);
                    // Taskbar minimize: suspend UI layers (`0.00%` GPU) + EcoQoS + LOW memory
                    // WITHOUT calling `SetIsVisible(false)` so 144 Hz / VRR displays never flicker!
                    ctrl.set_main_ui_visible(&app_ev, &win_ev, false);
                    enforce_webview_low_memory_mode(&win_ev);
                    ctrl.sync_background_state(&app_ev, true);
                } else if !ctrl.game_mode.load(Ordering::Relaxed)
                    && win_ev.is_visible().unwrap_or(false)
                {
                    ctrl.set_main_ui_visible(&app_ev, &win_ev, true);
                    #[cfg(target_os = "windows")]
                    {
                        set_webview_memory_target_normal(&win_ev);
                        ctrl.schedule_open_low_memory_settle(&app_ev);
                    }
                    ctrl.sync_background_state(&app_ev, false);
                }
            }
            WindowEvent::Focused(true) => {
                let ctrl = app_ev.state::<Arc<WindowController>>();
                // Always restore focus, clear Game Mode, and drop EcoQoS BEFORE checking reentrancy
                // so a synchronous `Resized` event during restore/maximize can never skip priority recovery!
                ctrl.main_focused.store(true, Ordering::SeqCst);
                ctrl.clear_game_mode_if_active(&app_ev);
                ctrl.sync_background_state(&app_ev, false);
                let Some(_reentry_guard) = ReentrancyGuard::try_enter(&ctrl.main_event_reentry)
                else {
                    return;
                };
                // Always self-heal WebView2 controller visibility on focus so a stale pulse can
                // never leave an open window stuck black!
                ctrl.restore_main_webview_visible(&win_ev);
                ctrl.set_main_ui_visible(&app_ev, &win_ev, true);
                #[cfg(target_os = "windows")]
                {
                    set_webview_memory_target_normal(&win_ev);
                    ctrl.schedule_open_low_memory_settle(&app_ev);
                }
                #[cfg(not(target_os = "windows"))]
                enforce_webview_low_memory_mode(&win_ev);
            }
            WindowEvent::Focused(false) => {
                let ctrl = app_ev.state::<Arc<WindowController>>();
                let Some(_reentry_guard) = ReentrancyGuard::try_enter(&ctrl.main_event_reentry)
                else {
                    return;
                };
                ctrl.main_focused.store(false, Ordering::SeqCst);
                ctrl.capture_and_save_main(&win_ev);
                // Keep NORMAL memory target & fluid animations while visible side-by-side
                // (e.g. Telegram on top). On taskbar minimize: suspend UI layers WITHOUT tearing
                // down WebView2 swapchain; on hidden-to-tray or Game Mode: suspend controller too!
                let is_minimized = win_ev.is_minimized().unwrap_or(false);
                let is_hidden = !win_ev.is_visible().unwrap_or(false);
                let is_game = ctrl.game_mode.load(Ordering::Relaxed);
                let is_bg = is_minimized || is_hidden || is_game;
                if is_hidden || is_game {
                    ctrl.set_main_render_visible(&app_ev, &win_ev, false);
                    enforce_webview_low_memory_mode(&win_ev);
                } else if is_minimized {
                    ctrl.set_main_ui_visible(&app_ev, &win_ev, false);
                    enforce_webview_low_memory_mode(&win_ev);
                }
                ctrl.sync_background_state(&app_ev, is_bg);
            }
            WindowEvent::CloseRequested { api, .. } => {
                // Strictly handle ONLY the main window by label.
                if win_ev.label() != MAIN_WINDOW_LABEL {
                    return;
                }
                let ctrl = app_ev.state::<Arc<WindowController>>();
                if ctrl.is_quitting() {
                    return;
                }
                let close_to_tray = ctrl.cache.load_settings().close_to_tray;
                if close_to_tray {
                    if win_ev.is_fullscreen().unwrap_or(false) {
                        let _ = win_ev.set_fullscreen(false);
                        let _ = app_ev.emit_to(MAIN_WINDOW_LABEL, "window-fullscreen", false);
                    }
                    ctrl.capture_and_save_main(&win_ev);
                    api.prevent_close();
                    ctrl.set_main_render_visible(&app_ev, &win_ev, false);
                    let _ = win_ev.hide();
                    ctrl.main_focused.store(false, Ordering::SeqCst);
                    enforce_webview_low_memory_mode(&win_ev);
                    ctrl.sync_background_state(&app_ev, true);
                    info!("Main window hidden to System Tray (WebView2 SetIsVisible(false) + low-memory mode enabled)");
                } else {
                    // Default behavior: clicking X quits the entire application cleanly!
                    api.prevent_close();
                    ctrl.quit_app_cleanly(&app_ev);
                }
            }
            _ => {}
        });

        let _ = win.show();
        let _ = win.set_focus();
        Ok(win)
    }

    /// Lazily creates (on first Mini-Player click) or retrieves the Always-on-Top Mini-Player
    /// window (`mini.html`), sharing the EXACT SAME `webview-main` data directory AND identical
    /// `WEBVIEW_BROWSER_ARGS` as the Main Window.
    ///
    /// Because WebView2 environment options match bit-for-bit, Windows reuses the existing single
    /// Chromium browser + GPU process instead of spawning a second ~530 MB Chromium stack (and
    /// avoids `HRESULT(0x8007139F)` environment collisions). Once created, the window is simply
    /// shown/hidden for instant (< 20 ms) toggling.
    pub fn ensure_mini_window(&self, app: &AppHandle) -> tauri::Result<WebviewWindow> {
        self.mini_destroy_gen.fetch_add(1, Ordering::SeqCst);
        if let Some(existing) = app.get_webview_window(MINI_WINDOW_LABEL) {
            return Ok(existing);
        }

        let saved = self.saved_window.lock().unwrap().clone();
        let cur_settings = self.cache.load_settings();
        let pinned = cur_settings.mini_always_on_top;
        let (mini_w, mini_h, mini_r) = mini_dimensions_for_mode(&cur_settings.mini_mode);
        let browser_args = build_webview_browser_args(&cur_settings.proxy_url);
        let bg = Color(0, 0, 0, 0);
        let shared_data_dir = self.base_dir.join("webview-main");
        let _ = fs::create_dir_all(&shared_data_dir);

        let mini =
            WebviewWindowBuilder::new(app, MINI_WINDOW_LABEL, WebviewUrl::App("mini.html".into()))
                .title("YouTube Music Mini-Player")
                .decorations(false)
                .shadow(false)
                .transparent(true)
                .resizable(false)
                .always_on_top(pinned)
                .inner_size(mini_w, mini_h)
                .min_inner_size(mini_w, mini_h)
                .max_inner_size(mini_w, mini_h)
                .background_color(bg)
                .data_directory(shared_data_dir)
                .additional_browser_args(&browser_args)
                .visible(false)
                .build()?;

        if let Some(icon) = app.default_window_icon().cloned() {
            let _ = mini.set_icon(icon);
        }

        apply_windows_frame_polish(&mini, 0x0034_2E28, false);
        apply_mini_transparent_bg(&mini);
        apply_mini_rounded_region(&mini, mini_r);
        configure_webview_navigation_guard(&mini);
        enforce_webview_low_memory_mode(&mini);

        // Wayland compositors disallow client-driven global positioning; gracefully skip there.
        if !is_linux_wayland() {
            if let (Some(x), Some(y)) = (saved.mini_x, saved.mini_y)
                && is_pos_on_any_monitor(&mini, x, y)
            {
                let _ = mini.set_position(PhysicalPosition::new(x, y));
            } else if let Some(pos) = default_mini_position(&mini, mini_w, mini_h) {
                let _ = mini.set_position(pos);
            }
        }

        // Fail-safe #2: Closing the Mini-Player ALWAYS restores the main window cleanly!
        let app_ev = app.clone();
        let mini_ev = mini.clone();
        mini.on_window_event(move |event| match event {
            WindowEvent::Moved(_) => {
                let ctrl = app_ev.state::<Arc<WindowController>>();
                ctrl.capture_and_save_mini(&mini_ev);
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                let ctrl = app_ev.state::<Arc<WindowController>>();
                let (_, _, r) = mini_dimensions_for_mode(&ctrl.cache.load_settings().mini_mode);
                apply_mini_rounded_region(&mini_ev, r);
            }
            WindowEvent::Focused(focused) => {
                let ctrl = app_ev.state::<Arc<WindowController>>();
                ctrl.mini_focused.store(*focused, Ordering::SeqCst);
                if *focused {
                    #[cfg(target_os = "windows")]
                    set_webview_memory_target_normal(&mini_ev);
                    ctrl.sync_background_state(&app_ev, false);
                } else {
                    ctrl.capture_and_save_mini(&mini_ev);
                    let is_bg = !mini_ev.is_visible().unwrap_or(false)
                        || ctrl.game_mode.load(Ordering::Relaxed);
                    if is_bg {
                        enforce_webview_low_memory_mode(&mini_ev);
                    }
                    ctrl.sync_background_state(&app_ev, is_bg);
                }
                let (_, _, r) = mini_dimensions_for_mode(&ctrl.cache.load_settings().mini_mode);
                apply_mini_rounded_region(&mini_ev, r);
            }
            WindowEvent::CloseRequested { api, .. } => {
                if mini_ev.label() != MINI_WINDOW_LABEL {
                    return;
                }
                let ctrl = app_ev.state::<Arc<WindowController>>();
                ctrl.capture_and_save_mini(&mini_ev);
                if !ctrl.is_quitting() {
                    api.prevent_close();
                    let _ = ctrl.exit_mini_player(&app_ev);
                }
            }
            _ => {}
        });

        Ok(mini)
    }

    /// Atomic Show-Before-Hide with rollback: creates, displays, and focuses the Mini-Player
    /// FIRST and confirms it is visible BEFORE hiding the Main Window. If anything fails,
    /// the Main Window stays visible so the user can NEVER be trapped hidden!
    pub fn enter_mini_player(&self, app: &AppHandle) -> tauri::Result<()> {
        // Cancel any pending 6-second Mini-Player destruction timer immediately!
        self.mini_destroy_gen.fetch_add(1, Ordering::SeqCst);

        if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            if main.is_fullscreen().unwrap_or(false) {
                let _ = main.set_fullscreen(false);
                let _ = app.emit_to(MAIN_WINDOW_LABEL, "window-fullscreen", false);
            }
            self.capture_and_save_main(&main);
        }

        let mini = match self.ensure_mini_window(app) {
            Ok(w) => w,
            Err(err) => {
                warn!(?err, "Failed creating Mini-Player window; keeping Main Window visible");
                return Err(err);
            }
        };

        if let Err(err) = mini.show() {
            warn!(?err, "Failed showing Mini-Player; keeping Main Window visible");
            return Err(err);
        }
        enforce_webview_low_memory_mode(&mini);
        let settings = self.cache.load_settings();
        let (mw, mh, mr) = mini_dimensions_for_mode(&settings.mini_mode);
        apply_mini_mode_size(&mini, mw, mh);
        apply_mini_transparent_bg(&mini);
        apply_mini_rounded_region(&mini, mr);
        let _ = mini.unminimize();
        let _ = mini.set_always_on_top(settings.mini_always_on_top);
        let _ = mini.set_focus();
        apply_mini_rounded_region(&mini, mr);

        // Confirm Mini-Player actually became visible before hiding Main Window.
        if !mini.is_visible().unwrap_or(false) {
            return Err(tauri::Error::Anyhow(anyhow::anyhow!(
                "Mini-Player did not become visible; keeping main window open"
            )));
        }

        // Push current live player snapshot & visual preferences immediately.
        let engine = app.state::<Arc<AudioEngine>>();
        let snap = engine.snapshot();
        let _ = app.emit_to(MINI_WINDOW_LABEL, "player-state", &snap);
        let _ = app.emit_to(MINI_WINDOW_LABEL, "winter-vibe-changed", settings.winter_vibe);
        let _ = app.emit_to(MINI_WINDOW_LABEL, "oled-black-changed", settings.oled_black);
        let _ = app.emit_to(MINI_WINDOW_LABEL, "theme-preset-changed", &settings.theme_preset);
        let _ = app.emit_to(MINI_WINDOW_LABEL, "ui-lang-changed", &settings.ui_lang);
        let _ = app.emit_to(MINI_WINDOW_LABEL, "mini-lyrics-changed", settings.mini_lyrics);
        let _ = app.emit_to(
            MINI_WINDOW_LABEL,
            "mini-always-on-top-changed",
            settings.mini_always_on_top,
        );
        let _ = app.emit_to(
            MINI_WINDOW_LABEL,
            "mini-appearance-changed",
            serde_json::json!({
                "mode": settings.mini_mode,
                "opacity": settings.mini_opacity,
            }),
        );

        if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            let _ = main.hide();
            self.set_main_render_visible(app, &main, false);
            self.main_focused.store(false, Ordering::SeqCst);
            enforce_webview_low_memory_mode(&main);
            self.sync_background_state(app, true);
        }
        Ok(())
    }

    /// Restores the Main Window FIRST to its exact previous size, position, and maximized
    /// state, hides the Mini-Player immediately for instant responsiveness, and schedules a
    /// cancellable 6-second timer to destroy the hidden Mini-Player WebView (~22.5 MB reclaimed!).
    pub fn exit_mini_player(&self, app: &AppHandle) -> tauri::Result<()> {
        if let Some(mini) = app.get_webview_window(MINI_WINDOW_LABEL) {
            self.capture_and_save_mini(&mini);
        }

        if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            self.set_main_render_visible(app, &main, true);
            #[cfg(target_os = "windows")]
            set_webview_memory_target_normal(&main);
            #[cfg(not(target_os = "windows"))]
            enforce_webview_low_memory_mode(&main);
            let saved = self.saved_window.lock().unwrap().clone();
            let _ = main.show();
            let _ = main.unminimize();
            if saved.maximized {
                let _ = main.maximize();
            } else if !is_linux_wayland()
                && let (Some(x), Some(y)) = (saved.x, saved.y)
                && is_pos_on_any_monitor(&main, x, y)
            {
                let _ = main.set_position(PhysicalPosition::new(x, y));
            }
            let _ = main.set_focus();
            self.main_focused.store(true, Ordering::SeqCst);
            self.mini_focused.store(false, Ordering::SeqCst);
            self.clear_game_mode_if_active(app);
            self.sync_background_state(app, false);
            if let Ok(is_max) = main.is_maximized() {
                let _ = app.emit_to(MAIN_WINDOW_LABEL, "window-maximized", is_max);
            }
        }

        if let Some(mini) = app.get_webview_window(MINI_WINDOW_LABEL) {
            let _ = mini.hide();
            enforce_webview_low_memory_mode(&mini);

            // Schedule cancellable teardown (2s on Linux WebKitGTK, 6s on Windows) so hidden
            // Mini-Player never keeps a zombie renderer allocated!
            let token = self.mini_destroy_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let gen_bg = Arc::clone(&self.mini_destroy_gen);
            let app_bg = app.clone();
            let grace_secs: u64 = if cfg!(target_os = "linux") { 2 } else { 6 };
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(grace_secs));
                if gen_bg.load(Ordering::SeqCst) != token {
                    return;
                }
                if let Some(m) = app_bg.get_webview_window(MINI_WINDOW_LABEL)
                    && !m.is_visible().unwrap_or(false)
                {
                    let _ = m.destroy();
                    trim_current_process_working_set();
                    info!(
                        grace_secs,
                        "Destroyed hidden Mini-Player WebView after grace period to reclaim RAM"
                    );
                }
            });
        }
        Ok(())
    }

    pub fn set_fullscreen(&self, app: &AppHandle, fullscreen: bool) -> tauri::Result<bool> {
        if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            if fullscreen {
                let _ = self.exit_mini_player(app);
                #[cfg(target_os = "windows")]
                set_webview_memory_target_normal(&main);
                #[cfg(not(target_os = "windows"))]
                enforce_webview_low_memory_mode(&main);
            }
            main.set_fullscreen(fullscreen)?;
            let actual = main.is_fullscreen().unwrap_or(fullscreen);
            apply_windows_fullscreen_chrome(&main, actual);
            let _ = app.emit_to(MAIN_WINDOW_LABEL, "window-fullscreen", actual);
            return Ok(actual);
        }
        Ok(false)
    }

    pub fn toggle_fullscreen(&self, app: &AppHandle) -> tauri::Result<bool> {
        let cur = self.is_fullscreen(app);
        self.set_fullscreen(app, !cur)
    }

    pub fn is_fullscreen(&self, app: &AppHandle) -> bool {
        app.get_webview_window(MAIN_WINDOW_LABEL)
            .and_then(|w| w.is_fullscreen().ok())
            .unwrap_or(false)
    }

    pub fn toggle_mini_player(&self, app: &AppHandle) -> tauri::Result<bool> {
        let mini_visible = app
            .get_webview_window(MINI_WINDOW_LABEL)
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false);

        if mini_visible {
            self.exit_mini_player(app)?;
            Ok(false)
        } else {
            self.enter_mini_player(app)?;
            Ok(true)
        }
    }

    /// Fail-safe #3 (System Tray click / second instance): ALWAYS restores & focuses Main Window
    /// and hides Mini-Player so the app can NEVER get trapped hidden!
    pub fn show_and_focus_main(&self, app: &AppHandle) {
        self.clear_game_mode_if_active(app);
        if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            self.restore_main_webview_visible(&main);
        }
        let _ = self.exit_mini_player(app);
    }

    pub fn toggle_main_visibility(&self, app: &AppHandle) {
        let mini_visible = app
            .get_webview_window(MINI_WINDOW_LABEL)
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false);
        if mini_visible {
            // If Mini-Player was open, clicking tray Show/Hide brings Main Window right back.
            let _ = self.exit_mini_player(app);
            return;
        }

        if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            let visible = main.is_visible().unwrap_or(false);
            let minimized = main.is_minimized().unwrap_or(false);
            if visible && !minimized {
                self.capture_and_save_main(&main);
                self.set_main_render_visible(app, &main, false);
                let _ = main.hide();
                self.main_focused.store(false, Ordering::SeqCst);
                enforce_webview_low_memory_mode(&main);
                self.sync_background_state(app, true);
            } else {
                self.show_and_focus_main(app);
            }
        }
    }

    pub fn capture_and_save_main(&self, win: &WebviewWindow) {
        if win.is_minimized().unwrap_or(false) {
            return;
        }
        let maximized = win.is_maximized().unwrap_or(false);
        let mut g = self.saved_window.lock().unwrap();
        g.maximized = maximized;
        if !maximized {
            if let Ok(size) = win.inner_size() {
                let scale = win.scale_factor().unwrap_or(1.0);
                let lw = (f64::from(size.width) / scale).round() as u32;
                let lh = (f64::from(size.height) / scale).round() as u32;
                if lw >= MIN_MAIN_WIDTH as u32 && lh >= MIN_MAIN_HEIGHT as u32 {
                    g.width = lw;
                    g.height = lh;
                }
            }
            if let Ok(pos) = win.outer_position()
                && pos.x > -10_000
                && pos.y > -10_000
            {
                g.x = Some(pos.x);
                g.y = Some(pos.y);
            }
        }
        let snapshot = g.clone();
        drop(g);

        self.cache.update_settings(|s| {
            s.window = snapshot;
        });
    }

    pub fn set_mini_appearance(
        &self,
        app: &AppHandle,
        mode: Option<String>,
        opacity: Option<f32>,
    ) -> (String, f32) {
        let updated = self.cache.update_settings(|s| {
            if let Some(ref m) = mode {
                s.mini_mode = sanitize_mini_mode(m);
            }
            if let Some(op) = opacity {
                s.mini_opacity = sanitize_mini_opacity(op);
            }
        });
        let (w, h, r) = mini_dimensions_for_mode(&updated.mini_mode);
        if let Some(mini) = app.get_webview_window(MINI_WINDOW_LABEL) {
            apply_mini_mode_size(&mini, w, h);
            apply_mini_transparent_bg(&mini);
            apply_mini_rounded_region(&mini, r);
            let _ = app.emit_to(
                MINI_WINDOW_LABEL,
                "mini-appearance-changed",
                serde_json::json!({
                    "mode": updated.mini_mode,
                    "opacity": updated.mini_opacity,
                }),
            );
        }
        let _ = app.emit_to(
            MAIN_WINDOW_LABEL,
            "mini-appearance-changed",
            serde_json::json!({
                "mode": updated.mini_mode,
                "opacity": updated.mini_opacity,
            }),
        );
        (updated.mini_mode, updated.mini_opacity)
    }

    pub fn capture_and_save_mini(&self, mini: &WebviewWindow) {
        if mini.is_minimized().unwrap_or(false) {
            return;
        }
        if let Ok(pos) = mini.outer_position()
            && pos.x > -10_000
            && pos.y > -10_000
        {
            let mut g = self.saved_window.lock().unwrap();
            g.mini_x = Some(pos.x);
            g.mini_y = Some(pos.y);
            let snapshot = g.clone();
            drop(g);

            self.cache.update_settings(|s| {
                s.window = snapshot;
            });
        }
    }
}

#[cfg(not(target_os = "android"))]
fn is_pos_on_any_monitor(win: &WebviewWindow, x: i32, y: i32) -> bool {
    let Ok(monitors) = win.available_monitors() else {
        return true;
    };
    if monitors.is_empty() {
        return true;
    }
    monitors.iter().any(|m| {
        let p = m.position();
        let s = m.size();
        let right = p.x + s.width as i32;
        let bottom = p.y + s.height as i32;
        x >= p.x - 60 && x <= right - 80 && y >= p.y - 30 && y <= bottom - 60
    })
}

#[cfg(not(target_os = "android"))]
fn default_mini_position(
    win: &WebviewWindow,
    mini_w: f64,
    mini_h: f64,
) -> Option<PhysicalPosition<i32>> {
    let monitor = win
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| win.primary_monitor().ok().flatten())?;
    let scale = monitor.scale_factor();
    let pos = monitor.position();
    let size = monitor.size();
    let margin = (20.0 * scale).round() as i32;
    let taskbar = (64.0 * scale).round() as i32;
    let w = (mini_w * scale).round() as i32;
    let h = (mini_h * scale).round() as i32;

    Some(PhysicalPosition::new(
        (pos.x + size.width as i32 - w - margin).max(pos.x + margin),
        (pos.y + size.height as i32 - h - taskbar).max(pos.y + margin),
    ))
}

/// Physically clips the 4 outer corner triangles off the floating Mini-Player HWND using Win32 GDI
/// `CreateRoundRectRgn` + `SetWindowRgn`, eliminating unfocused white corner artifacts completely
/// while keeping zero Windows drop shadows.
#[cfg(target_os = "windows")]
pub fn apply_mini_rounded_region(win: &WebviewWindow, radius_logical_px: f64) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn};

    let Ok(hwnd) = win.hwnd() else {
        return;
    };
    let Ok(size) = win.inner_size() else {
        return;
    };
    if size.width == 0 || size.height == 0 {
        return;
    }
    let scale = win.scale_factor().unwrap_or(1.0);
    let phys_w = size.width as i32;
    let phys_h = size.height as i32;
    let diam = (radius_logical_px * scale * 2.0).round().max(2.0) as i32;

    unsafe {
        let hrgn = CreateRoundRectRgn(0, 0, phys_w + 1, phys_h + 1, diam, diam);
        if !hrgn.is_invalid() {
            // NOTE: When `SetWindowRgn` succeeds (non-zero), Windows takes ownership of `hrgn`
            // and we MUST NOT call `DeleteObject`. Only delete on failure (`== 0`).
            if SetWindowRgn(HWND(hwnd.0), Some(hrgn), true) == 0 {
                let _ = DeleteObject(hrgn.into());
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn apply_mini_rounded_region(_win: &WebviewWindow, _radius_logical_px: f64) {}

/// Installs `NULL_BRUSH` on the Mini-Player HWND class background AND sets WebView2's controller
/// default background color to transparent `(0, 0, 0, 0)` so no white flash or sub-pixel halo occurs.
#[cfg(target_os = "windows")]
fn apply_mini_transparent_bg(win: &WebviewWindow) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{GetStockObject, NULL_BRUSH};
    use windows::Win32::UI::WindowsAndMessaging::{GCLP_HBRBACKGROUND, SetClassLongPtrW};

    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let null_brush = GetStockObject(NULL_BRUSH);
            let _ = SetClassLongPtrW(HWND(hwnd.0), GCLP_HBRBACKGROUND, null_brush.0 as isize);
        }
    }

    let _ = win.with_webview(|wv| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_COLOR, ICoreWebView2Controller2,
        };
        use windows::core::Interface;

        let controller = wv.controller();
        unsafe {
            if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
                let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                    A: 0,
                    R: 0,
                    G: 0,
                    B: 0,
                });
            }
        }
    });
}

/// Resizes the floating Mini-Player to exact logical `(w, h)` dimensions.
/// On Linux GTK3/Mutter, temporarily relaxes `resizable`/`min`/`max` constraints and calls
/// `gtk_window.set_size_request` + `resize` so switching between Card (376x132), Bar (430x58),
/// and Cover (186x186) physically shrinks/expands the GTK window with zero black padding!
#[cfg(not(target_os = "android"))]
fn apply_mini_mode_size(mini: &WebviewWindow, w: f64, h: f64) {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::{GtkWindowExt, WidgetExt};

        let _ = mini.set_resizable(true);
        let _ = mini.set_min_size(None::<Size>);
        let _ = mini.set_max_size(None::<Size>);
        if let Ok(gtk_win) = mini.gtk_window() {
            let iw = w.round().max(48.0) as i32;
            let ih = h.round().max(48.0) as i32;
            gtk_win.set_size_request(iw, ih);
            gtk_win.resize(iw, ih);
        }
        let _ = mini.set_size(Size::Logical(LogicalSize::new(w, h)));
        let _ = mini.set_min_size(Some(Size::Logical(LogicalSize::new(w, h))));
        let _ = mini.set_max_size(Some(Size::Logical(LogicalSize::new(w, h))));
        let _ = mini.set_resizable(false);
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = mini.set_min_size(Some(Size::Logical(LogicalSize::new(120.0, 48.0))));
        let _ = mini.set_max_size(Some(Size::Logical(LogicalSize::new(800.0, 400.0))));
        let _ = mini.set_size(Size::Logical(LogicalSize::new(w, h)));
        let _ = mini.set_min_size(Some(Size::Logical(LogicalSize::new(w, h))));
        let _ = mini.set_max_size(Some(Size::Logical(LogicalSize::new(w, h))));
    }
}

/// Configures true RGBA transparency on the Linux GTK3 window and WebKitGTK WebView so Mini-Player
/// rounded corners and mode switches never show solid black padding.
#[cfg(target_os = "linux")]
fn apply_mini_transparent_bg(win: &WebviewWindow) {
    use gtk::prelude::WidgetExt;
    use webkit2gtk::WebViewExt;

    if let Ok(gtk_win) = win.gtk_window() {
        if let Some(screen) = gtk_win.screen()
            && let Some(visual) = screen.rgba_visual()
        {
            gtk_win.set_visual(Some(&visual));
        }
        gtk_win.set_app_paintable(true);
    }
    let _ = win.with_webview(|wv| {
        let rgba = gdk::RGBA::new(0.0, 0.0, 0.0, 0.0);
        wv.inner().set_background_color(&rgba);
    });
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
fn apply_mini_transparent_bg(_win: &WebviewWindow) {}

/// Installs a dark `#06060b` brush on the Main Window HWND class background AND sets WebView2's
/// default background color to `#06060b` so fullscreen transitions & DPI sub-pixel edges NEVER
/// expose 1px white host-window lines!
#[cfg(target_os = "windows")]
fn apply_main_dark_bg(win: &WebviewWindow) {
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::Graphics::Gdi::CreateSolidBrush;
    use windows::Win32::UI::WindowsAndMessaging::{GCLP_HBRBACKGROUND, SetClassLongPtrW};

    static DARK_BRUSH: OnceLock<isize> = OnceLock::new();
    if let Ok(hwnd) = win.hwnd() {
        let brush_raw = *DARK_BRUSH.get_or_init(|| unsafe {
            // Win32 COLORREF is 0x00BBGGRR: #06060b -> B=0x0B, G=0x06, R=0x06
            CreateSolidBrush(COLORREF(0x000B_0606)).0 as isize
        });
        if brush_raw != 0 {
            unsafe {
                let _ = SetClassLongPtrW(HWND(hwnd.0), GCLP_HBRBACKGROUND, brush_raw);
            }
        }
    }

    let _ = win.with_webview(|wv| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_COLOR, ICoreWebView2Controller2,
        };
        use windows::core::Interface;

        let controller = wv.controller();
        unsafe {
            if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
                let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                    A: 255,
                    R: 6,
                    G: 6,
                    B: 11,
                });
            }
        }
    });
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
fn apply_main_dark_bg(_win: &WebviewWindow) {}

/// Suppresses the Windows 11 1px DWM border & rounded corners while fullscreen (`DWMWA_COLOR_NONE`
/// + `DWMWCP_DONOTROUND`) and restores subtle `#1F1F1F` rounded frame on exit.
#[cfg(target_os = "windows")]
fn apply_windows_fullscreen_chrome(win: &WebviewWindow, fullscreen: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
        DwmSetWindowAttribute,
    };

    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    const NORMAL_BORDER_BGR: u32 = 0x001F_1F1F;

    let Ok(hwnd) = win.hwnd() else {
        return;
    };
    let hwnd = HWND(hwnd.0);
    unsafe {
        let corner = if fullscreen {
            DWMWCP_DONOTROUND
        } else {
            DWMWCP_ROUND
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::addr_of!(corner).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
        let border = if fullscreen {
            DWMWA_COLOR_NONE
        } else {
            NORMAL_BORDER_BGR
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            std::ptr::addr_of!(border).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
fn apply_windows_fullscreen_chrome(_win: &WebviewWindow, _fullscreen: bool) {}

// ── Native Windows Taskbar Thumbnail Media Toolbar (`ITaskbarList3`) ────────────────────

#[cfg(target_os = "windows")]
mod taskbar_toolbar {
    use crate::audio::AudioEngine;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    use tauri::{AppHandle, Manager, WebviewWindow};
    use tracing::debug;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPV5HEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
        GetDC, ReleaseDC,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{
        ITaskbarList3, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBF_ENABLED, THBN_CLICKED, THUMBBUTTON,
        TaskbarList,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, CreateIconIndirect, GWLP_WNDPROC, HICON, ICONINFO, RegisterWindowMessageW,
        SetWindowLongPtrW, WM_COMMAND, WNDPROC,
    };
    use windows::core::PCWSTR;

    const BTN_PREV: u32 = 4101;
    const BTN_PLAY: u32 = 4102;
    const BTN_NEXT: u32 = 4103;

    #[derive(Clone, Copy)]
    struct ToolbarIcons {
        prev: isize,
        play: isize,
        pause: isize,
        next: isize,
    }

    struct SubclassEntry {
        prev_proc: isize,
        app: AppHandle,
        taskbar_msg: u32,
        icons: ToolbarIcons,
        buttons_added: bool,
        is_playing: bool,
    }

    static SUBCLASS_MAP: OnceLock<Mutex<HashMap<isize, SubclassEntry>>> = OnceLock::new();

    fn map() -> &'static Mutex<HashMap<isize, SubclassEntry>> {
        SUBCLASS_MAP.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn make_16x16_icon(draw_pixel: impl Fn(i32, i32) -> bool) -> HICON {
        unsafe {
            let bi = BITMAPV5HEADER {
                bV5Size: std::mem::size_of::<BITMAPV5HEADER>() as u32,
                bV5Width: 16,
                bV5Height: -16, // top-down
                bV5Planes: 1,
                bV5BitCount: 32,
                bV5Compression: BI_RGB,
                bV5RedMask: 0x00FF_0000,
                bV5GreenMask: 0x0000_FF00,
                bV5BlueMask: 0x0000_00FF,
                bV5AlphaMask: 0xFF00_0000,
                ..Default::default()
            };

            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let hdc = GetDC(None);
            let hbm_color = CreateDIBSection(
                Some(hdc),
                (&bi as *const BITMAPV5HEADER).cast(),
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            );
            let _ = ReleaseDC(None, hdc);
            let Ok(hbm_color) = hbm_color else {
                return HICON::default();
            };
            if !bits_ptr.is_null() {
                let pixels = std::slice::from_raw_parts_mut(bits_ptr.cast::<u32>(), 16 * 16);
                for y in 0..16 {
                    for x in 0..16 {
                        pixels[(y * 16 + x) as usize] = if draw_pixel(x, y) {
                            0xFFFF_FFFF // crisp opaque white BGRA
                        } else {
                            0x0000_0000
                        };
                    }
                }
            }
            let hbm_mask = CreateBitmap(16, 16, 1, 1, None);
            let ii = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let icon = CreateIconIndirect(&ii).unwrap_or_default();
            let _ = DeleteObject(hbm_color.into());
            let _ = DeleteObject(hbm_mask.into());
            icon
        }
    }

    fn build_toolbar_icons() -> ToolbarIcons {
        let prev = make_16x16_icon(|x, y| {
            let in_bar = (2..=3).contains(&x) && (3..=12).contains(&y);
            let dy = (y as f32 - 7.5).abs();
            let in_tri = (5..=13).contains(&x) && dy <= ((x - 5) as f32 * 0.62);
            in_bar || in_tri
        });
        let play = make_16x16_icon(|x, y| {
            let dy = (y as f32 - 7.5).abs();
            (4..=13).contains(&x) && dy <= ((13 - x) as f32 * 0.62)
        });
        let pause = make_16x16_icon(|x, y| {
            ((3..=6).contains(&x) || (9..=12).contains(&x)) && (3..=12).contains(&y)
        });
        let next = make_16x16_icon(|x, y| {
            let in_bar = (12..=13).contains(&x) && (3..=12).contains(&y);
            let dy = (y as f32 - 7.5).abs();
            let in_tri = (2..=10).contains(&x) && dy <= ((10 - x) as f32 * 0.62);
            in_bar || in_tri
        });
        ToolbarIcons {
            prev: prev.0 as isize,
            play: play.0 as isize,
            pause: pause.0 as isize,
            next: next.0 as isize,
        }
    }

    fn make_thumb_button(id: u32, icon_raw: isize, tip: &str) -> THUMBBUTTON {
        let mut btn = THUMBBUTTON {
            dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
            iId: id,
            hIcon: HICON(icon_raw as *mut std::ffi::c_void),
            dwFlags: THBF_ENABLED,
            ..Default::default()
        };
        for (slot, ch) in btn.szTip.iter_mut().zip(tip.encode_utf16()) {
            *slot = ch;
        }
        btn
    }

    fn apply_buttons_on_main_thread(hwnd_raw: isize, icons: ToolbarIcons, is_playing: bool, add_first: bool) -> bool {
        let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
        let buttons = [
            make_thumb_button(BTN_PREV, icons.prev, "Previous"),
            make_thumb_button(
                BTN_PLAY,
                if is_playing { icons.pause } else { icons.play },
                if is_playing { "Pause" } else { "Play" },
            ),
            make_thumb_button(BTN_NEXT, icons.next, "Next"),
        ];
        unsafe {
            let Ok(tb): windows::core::Result<ITaskbarList3> =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            else {
                return false;
            };
            if tb.HrInit().is_err() {
                return false;
            }
            if add_first {
                tb.ThumbBarAddButtons(hwnd, &buttons).is_ok()
                    || tb.ThumbBarUpdateButtons(hwnd, &buttons).is_ok()
            } else {
                tb.ThumbBarUpdateButtons(hwnd, &buttons).is_ok()
            }
        }
    }

    unsafe extern "system" fn taskbar_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let key = hwnd.0 as isize;
        let info = map()
            .lock()
            .ok()
            .and_then(|g| {
                g.get(&key)
                    .map(|e| (e.prev_proc, e.app.clone(), e.taskbar_msg, e.icons, e.is_playing))
            });

        if let Some((prev_proc, app, tb_msg, icons, is_playing)) = info {
            if tb_msg != 0 && msg == tb_msg {
                let added = apply_buttons_on_main_thread(key, icons, is_playing, true);
                if added && let Ok(mut g) = map().lock() && let Some(e) = g.get_mut(&key) {
                    e.buttons_added = true;
                }
            } else if msg == WM_COMMAND {
                let notify_code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                let btn_id = (wparam.0 & 0xFFFF) as u32;
                if notify_code == THBN_CLICKED
                    && let Some(engine) = app.try_state::<Arc<AudioEngine>>()
                {
                    match btn_id {
                        BTN_PREV => engine.inner().previous_track(),
                        BTN_PLAY => engine.inner().toggle_play_pause(),
                        BTN_NEXT => engine.inner().next_track(),
                        _ => {}
                    }
                    return LRESULT(0);
                }
            }
            let prev_fn: WNDPROC = unsafe { std::mem::transmute(prev_proc) };
            return unsafe { CallWindowProcW(prev_fn, hwnd, msg, wparam, lparam) };
        }
        LRESULT(0)
    }

    pub fn init(app: &AppHandle, main: &WebviewWindow) {
        let Ok(hwnd) = main.hwnd() else {
            return;
        };
        let hwnd_raw = hwnd.0 as isize;
        let app_c = app.clone();
        let _ = main.run_on_main_thread(move || {
            let icons = build_toolbar_icons();
            let wide: Vec<u16> = "TaskbarButtonCreated\0".encode_utf16().collect();
            let tb_msg = unsafe { RegisterWindowMessageW(PCWSTR(wide.as_ptr())) };
            let prev_proc = unsafe {
                SetWindowLongPtrW(
                    HWND(hwnd_raw as *mut std::ffi::c_void),
                    GWLP_WNDPROC,
                    taskbar_wnd_proc as *const () as isize,
                )
            };
            let added = apply_buttons_on_main_thread(hwnd_raw, icons, false, true);
            if let Ok(mut g) = map().lock() {
                g.insert(
                    hwnd_raw,
                    SubclassEntry {
                        prev_proc,
                        app: app_c,
                        taskbar_msg: tb_msg,
                        icons,
                        buttons_added: added,
                        is_playing: false,
                    },
                );
            }
            debug!(added, "Initialized Windows Taskbar ITaskbarList3 media toolbar");
        });
    }

    pub fn update_play_state(app: &AppHandle, is_playing: bool) {
        let Some(main) = app.get_webview_window(crate::windows::MAIN_WINDOW_LABEL) else {
            return;
        };
        let Ok(hwnd) = main.hwnd() else {
            return;
        };
        let hwnd_raw = hwnd.0 as isize;
        let task = map().lock().ok().and_then(|mut g| {
            let entry = g.get_mut(&hwnd_raw)?;
            if entry.is_playing == is_playing && entry.buttons_added {
                return None;
            }
            entry.is_playing = is_playing;
            Some((entry.icons, !entry.buttons_added))
        });
        if let Some((icons, need_add)) = task {
            let _ = main.run_on_main_thread(move || {
                let ok = apply_buttons_on_main_thread(hwnd_raw, icons, is_playing, need_add);
                if ok && need_add && let Ok(mut g) = map().lock() && let Some(e) = g.get_mut(&hwnd_raw) {
                    e.buttons_added = true;
                }
            });
        }
    }
}

#[cfg(target_os = "windows")]
pub fn init_taskbar_toolbar(app: &AppHandle, main: &WebviewWindow) {
    taskbar_toolbar::init(app, main);
}

#[cfg(not(target_os = "windows"))]
pub fn init_taskbar_toolbar(_app: &AppHandle, _main: &WebviewWindow) {}

#[cfg(target_os = "windows")]
pub fn update_taskbar_play_state(app: &AppHandle, is_playing: bool) {
    taskbar_toolbar::update_play_state(app, is_playing);
}

#[cfg(not(target_os = "windows"))]
pub fn update_taskbar_play_state(_app: &AppHandle, _is_playing: bool) {}

#[cfg(target_os = "windows")]
fn apply_windows_frame_polish(win: &WebviewWindow, border_color_bgr: u32, with_shadow: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_NCRENDERING_POLICY,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
        DWMWCP_ROUND, DwmSetWindowAttribute,
    };

    let Ok(hwnd) = win.hwnd() else {
        return;
    };
    let hwnd = HWND(hwnd.0);
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::addr_of!(dark).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        if with_shadow {
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                std::ptr::addr_of!(corner).cast(),
                std::mem::size_of_val(&corner) as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                std::ptr::addr_of!(border_color_bgr).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        } else {
            // Strictly suppress ALL Windows 10/11 outer DWM drop shadows on the floating Mini-Player!
            let policy = DWMNCRP_DISABLED;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY,
                std::ptr::addr_of!(policy).cast(),
                std::mem::size_of_val(&policy) as u32,
            );
            let corner = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                std::ptr::addr_of!(corner).cast(),
                std::mem::size_of_val(&corner) as u32,
            );
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
fn apply_windows_frame_polish(_win: &WebviewWindow, _border_color_bgr: u32, _with_shadow: bool) {}

pub fn current_memory_stats(login_webview_active: bool, art_cache_entries: usize) -> MemoryStats {
    let pid = std::process::id();
    let (rust_core_mb, webview_mb, total_ram_mb, process_count) = read_process_tree_working_set();
    MemoryStats {
        total_ram_mb,
        rust_core_mb,
        webview_mb,
        process_count,
        process_id: pid,
        login_webview_active,
        art_cache_entries,
    }
}

#[cfg(target_os = "linux")]
fn is_linux_wayland() -> bool {
    std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
        || std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn is_linux_wayland() -> bool {
    false
}

fn round_mb(bytes: u64) -> f64 {
    ((bytes as f64 / (1024.0 * 1024.0)) * 10.0).round() / 10.0
}

#[cfg(target_os = "windows")]
fn configure_webview_navigation_guard(win: &WebviewWindow) {
    // Prevent WebView2's built-in browser back/forward navigation (Mouse4/Mouse5, touchpad
    // horizontal swipes, Alt+Left/Right, F5/Ctrl+R) from reloading or unloading the SPA,
    // while keeping JS mousedown/mouseup/keydown and clipboard shortcuts (Ctrl+C/V/X/A) intact.
    let _ = win.with_webview(|wv| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2Settings3, ICoreWebView2Settings6,
        };
        use windows::core::Interface;

        let controller = wv.controller();
        unsafe {
            if let Ok(core) = controller.CoreWebView2()
                && let Ok(settings) = core.Settings()
            {
                if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
                    let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
                }
                if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
                    let _ = s6.SetIsSwipeNavigationEnabled(false);
                }
            }
        }
    });
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
fn configure_webview_navigation_guard(_win: &WebviewWindow) {}

/// Explicitly toggles WebView2's `ICoreWebView2Controller::SetIsVisible` on Windows so hiding
/// the HWND to tray immediately releases the D3D11/DirectComposition GPU swapchain (`0.0%` GPU!)
/// while audio playback inside YouTube IFrame continues seamlessly!
/// Checks `controller.IsVisible()` first so redundant calls are strict no-ops (preventing COM
/// STA `WM_SETFOCUS` re-entrancy loops).
#[cfg(target_os = "windows")]
pub fn set_webview_controller_visible(win: &WebviewWindow, visible: bool) {
    let _ = win.with_webview(move |wv| {
        let controller = wv.controller();
        unsafe {
            let mut cur_visible = windows_core::BOOL::default();
            if controller.IsVisible(&mut cur_visible).is_ok() && cur_visible.as_bool() == visible {
                return;
            }
            let _ = controller.SetIsVisible(visible);
        }
    });
}

#[cfg(not(target_os = "windows"))]
pub fn set_webview_controller_visible(_win: &WebviewWindow, _visible: bool) {}

#[cfg(target_os = "windows")]
pub fn set_webview_memory_target_normal(win: &WebviewWindow) {
    let _ = win.with_webview(move |wv| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, ICoreWebView2_19,
        };
        use windows::core::Interface;

        let controller = wv.controller();
        unsafe {
            if let Ok(core) = controller.CoreWebView2()
                && let Ok(core19) = core.cast::<ICoreWebView2_19>()
            {
                let _ =
                    core19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
            }
        }
    });
}

#[cfg(not(target_os = "windows"))]
pub fn set_webview_memory_target_normal(_win: &WebviewWindow) {}

#[cfg(target_os = "windows")]
pub fn enforce_webview_low_memory_mode(win: &WebviewWindow) {
    let _ = win.with_webview(move |wv| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, ICoreWebView2_19,
        };
        use windows::core::Interface;

        let controller = wv.controller();
        unsafe {
            if let Ok(core) = controller.CoreWebView2()
                && let Ok(core19) = core.cast::<ICoreWebView2_19>()
            {
                let _ = core19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
            }
        }
    });
}

/// Configures WebKitGTK's global `MemoryPressureSettings` BEFORE the first `WebContext` / `WebView`
/// is created so conservative (52%) and strict (78%) GC thresholds take effect immediately.
#[cfg(target_os = "linux")]
pub fn init_linux_memory_pressure_early() {
    use std::sync::Once;
    use webkit2gtk::{MemoryPressureSettings, WebsiteDataManager};

    static PRESSURE_INIT: Once = Once::new();
    PRESSURE_INIT.call_once(|| {
        let mut pressure = MemoryPressureSettings::new();
        pressure.set_memory_limit(128);
        // MUST set strict_threshold (0.78) BEFORE conservative_threshold (0.52) because
        // WebKitGTK's default strict threshold is 0.50 and asserts `conservative < strict`!
        pressure.set_strict_threshold(0.78);
        pressure.set_conservative_threshold(0.52);
        pressure.set_poll_interval(2.0);
        WebsiteDataManager::set_memory_pressure_settings(&mut pressure);
    });
}

#[cfg(not(target_os = "linux"))]
pub fn init_linux_memory_pressure_early() {}

#[cfg(target_os = "linux")]
pub fn enforce_webview_low_memory_mode(win: &WebviewWindow) {
    init_linux_memory_pressure_early();
    let _ = win.with_webview(|wv| {
        use webkit2gtk::{
            CacheModel, HardwareAccelerationPolicy, SettingsExt, WebContextExt, WebViewExt,
        };

        let webview = wv.inner();
        if let Some(ctx) = webview.context() {
            // `DocumentBrowser` keeps decoded UI textures smoothly without caching full navigation
            // histories or bloating tile memory, preventing WebKitGTK image decode flicker.
            ctx.set_cache_model(CacheModel::DocumentBrowser);
        }
        if let Some(settings) = webview.settings() {
            settings.set_enable_page_cache(false);
            settings.set_enable_webgl(false);
            // `OnDemand` GPU-accelerates active composited animations & 3D covers WITHOUT eagerly
            // allocating ~200 MB of idle uncompressed GL backing tiles for hidden overlays!
            settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::OnDemand);
        }
    });
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn enforce_webview_low_memory_mode(_win: &WebviewWindow) {}

/// Trims unused cold pages from the Rust host process working set cleanly via Win32 `K32EmptyWorkingSet`
/// (Windows) or glibc `malloc_trim(0)` (Linux).
#[cfg(target_os = "windows")]
pub fn trim_current_process_working_set() {
    use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Reads a Windows process command line via `NtQueryInformationProcess(ProcessCommandLineInformation)`
/// using only `PROCESS_QUERY_LIMITED_INFORMATION` so sandboxed WebView2 child processes can be
/// identified reliably without touching their PEB memory.
#[cfg(target_os = "windows")]
fn read_process_command_line(handle: windows::Win32::Foundation::HANDLE) -> Option<String> {
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process_handle: *mut std::ffi::c_void,
            process_information_class: u32,
            process_information: *mut std::ffi::c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

    let mut buf = vec![0u8; 4096];
    let mut ret_len: u32 = 0;
    let status = unsafe {
        NtQueryInformationProcess(
            handle.0,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut ret_len,
        )
    };
    if status < 0 && ret_len as usize > buf.len() && ret_len <= 65_536 {
        buf.resize(ret_len as usize, 0);
        let retry = unsafe {
            NtQueryInformationProcess(
                handle.0,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut ret_len,
            )
        };
        if retry < 0 {
            return None;
        }
    } else if status < 0 {
        return None;
    }
    if buf.len() < std::mem::size_of::<UnicodeString>() {
        return None;
    }
    let us = unsafe { &*(buf.as_ptr().cast::<UnicodeString>()) };
    if us.buffer.is_null() || us.length == 0 {
        return None;
    }
    let wide_len = (us.length / 2) as usize;
    let slice = unsafe { std::slice::from_raw_parts(us.buffer, wide_len) };
    Some(String::from_utf16_lossy(slice))
}

#[cfg(target_os = "windows")]
fn is_webview_gpu_process(handle: windows::Win32::Foundation::HANDLE) -> bool {
    read_process_command_line(handle)
        .map(|cmd| cmd.to_ascii_lowercase().contains("--type=gpu-process"))
        .unwrap_or(false)
}

/// Trims unused cold pages from our Rust host AND cold browser/renderer/utility WebView2
/// child processes (`K32EmptyWorkingSet`) when hidden/minimized/Game Mode — STRICTLY skipping
/// `msedgewebview2 --type=gpu-process` so D3D11/DirectComposition surfaces never evict and
/// 144 Hz / VRR displays never flicker on restore!
#[cfg(target_os = "windows")]
pub fn trim_process_tree_working_sets() {
    use std::collections::{HashMap, HashSet, VecDeque};
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    };

    let root_pid = std::process::id();
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }

    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            && snap != INVALID_HANDLE_VALUE
        {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    children_map
                        .entry(entry.th32ParentProcessID)
                        .or_default()
                        .push(entry.th32ProcessID);
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }

    let mut queue = VecDeque::new();
    queue.push_back(root_pid);
    let mut visited = HashSet::new();
    visited.insert(root_pid);

    while let Some(parent) = queue.pop_front() {
        if let Some(children) = children_map.get(&parent) {
            for &child_pid in children {
                if !visited.insert(child_pid) {
                    continue;
                }
                queue.push_back(child_pid);
                unsafe {
                    if let Ok(h) = OpenProcess(
                        PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                        false,
                        child_pid,
                    ) {
                        // NEVER evict `msedgewebview2 --type=gpu-process` working set!
                        if !is_webview_gpu_process(h) {
                            let _ = K32EmptyWorkingSet(h);
                        }
                        let _ = CloseHandle(h);
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub fn trim_current_process_working_set() {
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

#[cfg(target_os = "linux")]
pub fn trim_process_tree_working_sets() {
    trim_current_process_working_set();
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn trim_current_process_working_set() {}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn trim_process_tree_working_sets() {}

/// Pure classifier determining which WebView2 child processes receive `BELOW_NORMAL` + `EcoQoS`
/// when backgrounded or in Game Mode:
/// - Applies ONLY to WebView2 `--type=renderer` and the root WebView2 `browser` process.
/// - STRICTLY SKIPS `--type=gpu-process` (zero 144 Hz flicker) and
///   `--utility-sub-type=audio.mojom.AudioService` (zero audio crackles during gaming!).
pub fn should_apply_webview_child_eco_qos(cmd_line: &str) -> bool {
    let lower = cmd_line.to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.contains("--type=gpu-process")
        || lower.contains("--utility-sub-type=audio.mojom.audioservice")
    {
        return false;
    }
    if lower.contains("--type=renderer") {
        return true;
    }
    // Root WebView2 browser process: `msedgewebview2.exe` with NO `--type=` child switch.
    lower.contains("msedgewebview2") && !lower.contains("--type=")
}

/// Toggles Windows EcoQoS (`ProcessPowerThrottling` / `EXECUTION_SPEED`) and `BELOW_NORMAL`
/// priority class on BOTH our Rust host AND WebView2 `renderer` / `browser` child processes when
/// the UI is backgrounded, minimized, hidden, or a fullscreen game is active so neither Rust nor
/// YouTube's JS renderer steals CPU cycles from games (e.g. F1 2021) or Discord streaming!
/// STRICTLY skips `--type=gpu-process` and `--utility-sub-type=audio.mojom.AudioService`.
#[cfg(target_os = "windows")]
pub fn set_windows_background_efficiency(enabled: bool) {
    use std::collections::{HashMap, HashSet, VecDeque};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, NORMAL_PRIORITY_CLASS, OpenProcess,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SET_INFORMATION, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    };

    static ECO_ACTIVE: AtomicBool = AtomicBool::new(false);
    if ECO_ACTIVE.swap(enabled, Ordering::SeqCst) == enabled {
        return;
    }

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };
    let prio = if enabled {
        BELOW_NORMAL_PRIORITY_CLASS
    } else {
        NORMAL_PRIORITY_CLASS
    };
    let apply_handle = |h: HANDLE| unsafe {
        let _ = SetProcessInformation(
            h,
            ProcessPowerThrottling,
            std::ptr::addr_of!(state).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        let _ = SetPriorityClass(h, prio);
    };

    unsafe {
        apply_handle(GetCurrentProcess());
    }

    let root_pid = std::process::id();
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            && snap != INVALID_HANDLE_VALUE
        {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    children_map
                        .entry(entry.th32ParentProcessID)
                        .or_default()
                        .push(entry.th32ProcessID);
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }

    let mut queue = VecDeque::new();
    queue.push_back(root_pid);
    let mut visited = HashSet::new();
    visited.insert(root_pid);

    while let Some(parent) = queue.pop_front() {
        if let Some(children) = children_map.get(&parent) {
            for &child_pid in children {
                if !visited.insert(child_pid) {
                    continue;
                }
                queue.push_back(child_pid);
                unsafe {
                    if let Ok(h) = OpenProcess(
                        PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
                        false,
                        child_pid,
                    ) {
                        if read_process_command_line(h)
                            .as_deref()
                            .is_some_and(should_apply_webview_child_eco_qos)
                        {
                            apply_handle(h);
                        }
                        let _ = CloseHandle(h);
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_windows_background_efficiency(_enabled: bool) {}

/// Pure geometry check: returns `true` when `win` (`left, top, right, bottom`) covers `>= 98%`
/// of its monitor rectangle `mon` (identifying borderless fullscreen games & fullscreen video).
pub fn rect_covers_monitor_fullscreen(
    win: (i32, i32, i32, i32),
    mon: (i32, i32, i32, i32),
) -> bool {
    let mon_w = i64::from(mon.2) - i64::from(mon.0);
    let mon_h = i64::from(mon.3) - i64::from(mon.1);
    if mon_w < 320 || mon_h < 200 {
        return false;
    }
    let inter_w = (i64::from(win.2.min(mon.2)) - i64::from(win.0.max(mon.0))).max(0);
    let inter_h = (i64::from(win.3.min(mon.3)) - i64::from(win.1.max(mon.1))).max(0);
    let inter_area = inter_w as f64 * inter_h as f64;
    let mon_area = mon_w as f64 * mon_h as f64;
    inter_area >= mon_area * 0.98
}

/// Returns `true` when a foreground window is a Windows shell / screenshot snipping / OSD
/// overlay that MUST NEVER trigger Game Mode (preventing `Win+Shift+S`, Snipping Tool,
/// ShareX, Lightshot, etc. from suspending animations or breaking frosted blur!).
pub fn is_excluded_game_mode_overlay(ex_style: u32, exe_basename: &str) -> bool {
    const WS_EX_TRANSPARENT_BIT: u32 = 0x0000_0020;
    const WS_EX_TOOLWINDOW_BIT: u32 = 0x0000_0080;
    const WS_EX_LAYERED_BIT: u32 = 0x0008_0000;

    if (ex_style & (WS_EX_LAYERED_BIT | WS_EX_TRANSPARENT_BIT | WS_EX_TOOLWINDOW_BIT)) != 0 {
        return true;
    }

    let base = exe_basename
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("");
    const EXCLUDED_EXES: &[&str] = &[
        "screenclippinghost.exe",
        "snippingtool.exe",
        "shellexperiencehost.exe",
        "searchhost.exe",
        "startmenuexperiencehost.exe",
        "textinputhost.exe",
        "applicationframehost.exe",
        "explorer.exe",
        "sharex.exe",
        "lightshot.exe",
        "greenshot.exe",
        "flameshot.exe",
    ];
    EXCLUDED_EXES.iter().any(|e| base.eq_ignore_ascii_case(e))
}

/// Detects BOTH exclusive Direct3D fullscreen games (`QUNS_RUNNING_D3D_FULL_SCREEN`) AND modern
/// DX12/Vulkan Borderless Fullscreen games (`F1 2021`, etc., even while Discord is screensharing!)
/// by checking whether another visible non-shell, non-overlay foreground window covers `>= 98%`
/// of its monitor. Strictly rejects screenshot overlays (`Win+Shift+S`, Snipping Tool, ShareX,
/// Lightshot, `WS_EX_LAYERED` / `WS_EX_TRANSPARENT` / `WS_EX_TOOLWINDOW`) and our own PID!
#[cfg(target_os = "windows")]
pub fn is_windows_game_mode_active() -> bool {
    use windows::Win32::Foundation::{CloseHandle, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };
    use windows::core::PWSTR;

    unsafe {
        let fg = GetForegroundWindow();
        let mut fg_pid: u32 = 0;
        if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, Some(&mut fg_pid));
            if fg_pid == GetCurrentProcessId() {
                return false;
            }
        }
        if matches!(
            SHQueryUserNotificationState(),
            Ok(QUNS_RUNNING_D3D_FULL_SCREEN)
        ) {
            return true;
        }
        if fg.is_invalid() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return false;
        }

        let mut class_buf = [0u16; 128];
        let class_len = GetClassNameW(fg, &mut class_buf);
        if class_len > 0 {
            let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
            if matches!(
                class_name.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
        }

        let ex_style = GetWindowLongW(fg, GWL_EXSTYLE) as u32;
        let mut exe_name = String::new();
        if fg_pid != 0
            && let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, fg_pid)
        {
            let mut path_buf = [0u16; 520];
            let mut path_len = path_buf.len() as u32;
            if QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_WIN32,
                PWSTR(path_buf.as_mut_ptr()),
                &mut path_len,
            )
            .is_ok()
                && path_len > 0
            {
                exe_name = String::from_utf16_lossy(&path_buf[..path_len as usize]);
            }
            let _ = CloseHandle(h);
        }
        if is_excluded_game_mode_overlay(ex_style, &exe_name) {
            return false;
        }

        let mut wrect = RECT::default();
        if GetWindowRect(fg, &mut wrect).is_err() {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return false;
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        let mr = mi.rcMonitor;
        rect_covers_monitor_fullscreen(
            (wrect.left, wrect.top, wrect.right, wrect.bottom),
            (mr.left, mr.top, mr.right, mr.bottom),
        )
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_windows_game_mode_active() -> bool {
    false
}

/// Returns `true` when the Windows host is running strictly on battery power
/// (`SYSTEM_POWER_STATUS.ACLineStatus == 0`). Desktops and AC-powered laptops return `false`.
#[cfg(target_os = "windows")]
pub fn is_windows_on_battery() -> bool {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut status).is_ok() {
            return status.ACLineStatus == 0;
        }
    }
    false
}

#[cfg(not(target_os = "windows"))]
pub fn is_windows_on_battery() -> bool {
    false
}

#[cfg(target_os = "windows")]
fn read_handle_private_ws_bytes(handle: windows::Win32::Foundation::HANDLE) -> u64 {
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        PROCESS_MEMORY_COUNTERS_EX2,
    };

    unsafe {
        // Exact Windows Task Manager "Memory" column (`PrivateWorkingSetSize`), avoiding
        // 8x double-counting of shared read-only `msedge.dll` pages across WebView2 processes!
        let mut pmc2 = PROCESS_MEMORY_COUNTERS_EX2::default();
        let size2 = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
        pmc2.cb = size2;
        if K32GetProcessMemoryInfo(handle, std::ptr::addr_of_mut!(pmc2).cast(), size2).as_bool()
            && pmc2.PrivateWorkingSetSize > 0
        {
            return pmc2.PrivateWorkingSetSize as u64;
        }

        // Clean fallback for older Windows 10 builds without `PROCESS_MEMORY_COUNTERS_EX2`.
        let mut pmc_ex = PROCESS_MEMORY_COUNTERS_EX::default();
        let size_ex = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        pmc_ex.cb = size_ex;
        if K32GetProcessMemoryInfo(handle, std::ptr::addr_of_mut!(pmc_ex).cast(), size_ex)
            .as_bool()
        {
            if pmc_ex.PrivateUsage > 0 {
                return pmc_ex.PrivateUsage as u64;
            }
            return pmc_ex.WorkingSetSize as u64;
        }

        let mut pmc = PROCESS_MEMORY_COUNTERS::default();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(handle, &mut pmc, size).as_bool() {
            return pmc.WorkingSetSize as u64;
        }
    }
    0
}

#[cfg(target_os = "windows")]
fn read_process_tree_working_set() -> (f64, f64, f64, usize) {
    use std::collections::{HashMap, VecDeque};
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    let root_pid = std::process::id();
    let rust_bytes = unsafe { read_handle_private_ws_bytes(GetCurrentProcess()) };

    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            && snap != INVALID_HANDLE_VALUE
        {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    children_map
                        .entry(entry.th32ParentProcessID)
                        .or_default()
                        .push(entry.th32ProcessID);
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }

    let mut webview_bytes = 0u64;
    let mut process_count = 1usize;
    let mut queue = VecDeque::new();
    queue.push_back(root_pid);
    let mut visited = std::collections::HashSet::new();
    visited.insert(root_pid);

    while let Some(parent) = queue.pop_front() {
        if let Some(children) = children_map.get(&parent) {
            for &child_pid in children {
                if !visited.insert(child_pid) {
                    continue;
                }
                process_count += 1;
                queue.push_back(child_pid);

                unsafe {
                    let handle = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                        false,
                        child_pid,
                    )
                    .or_else(|_| {
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, child_pid)
                    });
                    if let Ok(h) = handle {
                        webview_bytes =
                            webview_bytes.saturating_add(read_handle_private_ws_bytes(h));
                        let _ = CloseHandle(h);
                    }
                }
            }
        }
    }

    (
        round_mb(rust_bytes),
        round_mb(webview_bytes),
        round_mb(rust_bytes.saturating_add(webview_bytes)),
        process_count,
    )
}

#[cfg(target_os = "linux")]
fn read_linux_proc_pss_or_rss_kb(proc_dir: &Path) -> u64 {
    if let Ok(rollup) = fs::read_to_string(proc_dir.join("smaps_rollup")) {
        for line in rollup.lines() {
            if let Some(rest) = line.strip_prefix("Pss:")
                && let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
            {
                return kb;
            }
        }
    }
    if let Ok(status) = fs::read_to_string(proc_dir.join("status")) {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:")
                && let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
            {
                return kb;
            }
        }
    }
    0
}

#[cfg(target_os = "linux")]
fn read_process_tree_working_set() -> (f64, f64, f64, usize) {
    use std::collections::{HashMap, HashSet, VecDeque};

    let root_pid = std::process::id();
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();

    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(status) = fs::read_to_string(entry.path().join("status")) else {
                continue;
            };
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("PPid:")
                    && let Some(ppid) = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u32>().ok())
                {
                    children_map.entry(ppid).or_default().push(pid);
                    break;
                }
            }
        }
    }

    let rust_bytes =
        read_linux_proc_pss_or_rss_kb(&PathBuf::from(format!("/proc/{root_pid}"))) * 1024;
    let mut webview_bytes = 0u64;
    let mut process_count = 1usize;
    let mut queue = VecDeque::new();
    let mut visited = HashSet::new();
    queue.push_back(root_pid);
    visited.insert(root_pid);

    while let Some(parent) = queue.pop_front() {
        if let Some(children) = children_map.get(&parent) {
            for &child in children {
                if !visited.insert(child) {
                    continue;
                }
                process_count += 1;
                queue.push_back(child);
                let kb = read_linux_proc_pss_or_rss_kb(&PathBuf::from(format!("/proc/{child}")));
                webview_bytes = webview_bytes.saturating_add(kb * 1024);
            }
        }
    }

    (
        round_mb(rust_bytes),
        round_mb(webview_bytes),
        round_mb(rust_bytes.saturating_add(webview_bytes)),
        process_count,
    )
}

#[cfg(target_os = "android")]
fn read_process_tree_working_set() -> (f64, f64, f64, usize) {
    let mut mem_kb: u64 = 0;
    // Prefer real proportional memory (`Pss:`) from `/proc/self/smaps_rollup` so shared
    // OS WebView code (~118 MB) is not double-counted; fall back to `VmRSS:` in `/proc/self/status`.
    if let Ok(rollup) = fs::read_to_string("/proc/self/smaps_rollup") {
        for line in rollup.lines() {
            if let Some(rest) = line.strip_prefix("Pss:")
                && let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
            {
                mem_kb = kb;
                break;
            }
        }
    }
    if mem_kb == 0
        && let Ok(status) = fs::read_to_string("/proc/self/status")
    {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:")
                && let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
            {
                mem_kb = kb;
                break;
            }
        }
    }
    let total_mb = round_mb(mem_kb * 1024);
    (total_mb, 0.0, total_mb, 1)
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
fn read_process_tree_working_set() -> (f64, f64, f64, usize) {
    (0.0, 0.0, 0.0, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_tree_memory_stats_reports_real_working_set() {
        let stats = current_memory_stats(false, 7);
        assert_eq!(stats.process_id, std::process::id());
        assert_eq!(stats.art_cache_entries, 7);
        assert!(stats.process_count >= 1);
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            assert!(stats.rust_core_mb > 0.0, "rust_core_mb must be > 0");
            assert!(
                stats.total_ram_mb >= stats.rust_core_mb,
                "total_ram_mb must be >= rust_core_mb"
            );
        }
    }

    #[test]
    fn borderless_fullscreen_monitor_coverage_detects_games_and_ignores_windowed() {
        let mon = (0, 0, 1920, 1080);
        // Exact borderless fullscreen game (100% coverage)
        assert!(rect_covers_monitor_fullscreen((0, 0, 1920, 1080), mon));
        // Slightly overscanned borderless window (-8..1928) -> still 100% of monitor covered
        assert!(rect_covers_monitor_fullscreen((-8, -8, 1928, 1088), mon));
        // Maximized window leaving 40px taskbar (~96.3% coverage < 98%) -> NOT fullscreen!
        assert!(!rect_covers_monitor_fullscreen((0, 0, 1920, 1040), mon));
        // Normal windowed app -> NOT fullscreen!
        assert!(!rect_covers_monitor_fullscreen((120, 80, 1400, 900), mon));
        // Secondary monitor borderless fullscreen
        let mon2 = (1920, 0, 4480, 1440);
        assert!(rect_covers_monitor_fullscreen((1920, 0, 4480, 1440), mon2));
    }

    #[test]
    fn webview_browser_args_disable_quic_and_bypass_localhost_for_proxy() {
        let direct = build_webview_browser_args("");
        assert!(direct.contains("--disable-quic"));
        assert!(direct.contains("--num-raster-threads=2"));
        assert!(!direct.contains("--aggressive-cache-discard"));
        assert!(direct.contains("--disk-cache-size=8388608"));
        assert!(direct.contains("--media-cache-size=16777216"));
        assert!(direct.contains("--max-old-space-size=64"));
        assert!(!direct.contains("--force-gpu-mem-available-mb="));
        assert!(!direct.contains("--gpu-program-cache-size-kb="));
        assert!(!direct.contains("--proxy-server="));

        let proxied = build_webview_browser_args("socks5://127.0.0.1:10808");
        assert!(proxied.contains("--disable-quic"));
        assert!(proxied.contains("--proxy-server=socks5://127.0.0.1:10808"));
        assert!(proxied.contains("--proxy-bypass-list=localhost;127.0.0.1"));

        #[cfg(target_os = "windows")]
        {
            use windows::Win32::System::Threading::GetCurrentProcess;
            let cmd = unsafe { read_process_command_line(GetCurrentProcess()) };
            assert!(
                cmd.as_deref().is_some_and(|s| !s.is_empty()),
                "NtQueryInformationProcess must return current process command line"
            );
            assert!(!unsafe { is_webview_gpu_process(GetCurrentProcess()) });
        }
    }

    #[test]
    fn excludes_screenshot_and_shell_overlays_from_game_mode() {
        // Screenshot & Windows shell overlays MUST be excluded even with ex_style == 0
        for exe in [
            r"C:\Windows\SystemApps\ScreenClippingHost.exe",
            r"C:\Program Files\WindowsApps\SnippingTool.exe",
            "ShareX.exe",
            "Lightshot.exe",
            "Greenshot.exe",
            "flameshot.exe",
            "ShellExperienceHost.exe",
            "SearchHost.exe",
            "StartMenuExperienceHost.exe",
            "TextInputHost.exe",
            "ApplicationFrameHost.exe",
            "explorer.exe",
        ] {
            assert!(
                is_excluded_game_mode_overlay(0, exe),
                "{exe} must be excluded from Game Mode"
            );
        }
        // Layered / Transparent / Toolwindow extended styles MUST be excluded
        assert!(is_excluded_game_mode_overlay(0x0008_0000, "custom_osd.exe"));
        assert!(is_excluded_game_mode_overlay(0x0000_0020, "custom_osd.exe"));
        assert!(is_excluded_game_mode_overlay(0x0000_0080, "custom_osd.exe"));

        // Genuine fullscreen DX12 game (normal window style) MUST NOT be excluded!
        assert!(!is_excluded_game_mode_overlay(
            0x0004_0000,
            r"C:\Games\F1 2021\F1_2021_dx12.exe"
        ));
    }

    #[test]
    fn classifies_webview_child_eco_qos_processes_safely() {
        // Renderer & WebView2 browser processes MUST receive EcoQoS + BELOW_NORMAL in background/Game Mode
        assert!(should_apply_webview_child_eco_qos(
            r#""C:\Program Files\msedgewebview2.exe" --type=renderer --lang=en-US"#
        ));
        assert!(should_apply_webview_child_eco_qos(
            r#""C:\Program Files\msedgewebview2.exe" --embedded-browser-webview=1 --user-data-dir=foo"#
        ));
        // GPU process MUST be strictly skipped (prevents 144 Hz flicker!)
        assert!(!should_apply_webview_child_eco_qos(
            r#""C:\Program Files\msedgewebview2.exe" --type=gpu-process --gpu-preferences=abc"#
        ));
        // AudioService utility process MUST be strictly skipped (prevents audio crackles while gaming!)
        assert!(!should_apply_webview_child_eco_qos(
            r#""C:\Program Files\msedgewebview2.exe" --type=utility --utility-sub-type=audio.mojom.AudioService"#
        ));
        // Other utility / crashpad processes skipped
        assert!(!should_apply_webview_child_eco_qos(
            r#""C:\Program Files\msedgewebview2.exe" --type=utility --utility-sub-type=network.mojom.NetworkService"#
        ));
    }
}
