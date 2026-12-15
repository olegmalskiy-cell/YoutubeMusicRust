use crate::models::{
    AiHistoryEntry, AlbumSummary, AppSettings, ArtistStat, ArtistSummary, CacheStats,
    CollectionDetail, CustomThemeOverrides, DailyMix, ExploreFeed, HomeFeed, LibraryFeed,
    ListeningStats, LocalSearchResults, LyricsData, NewAiHistoryEntry, NewReleaseItem,
    PersistedPlaybackSession, PlayHistoryEntry, PlaylistSummary, RecentQueueSnapshot,
    SmartPlaylistDef, SmartPlaylistRule, Track, TrackAudioFeatures, TrackSegments, TrackStat,
    default_ambient_palette, default_ambient_rgb, sanitize_audio_codec_pref,
    sanitize_audio_quality_preset, sanitize_cache_limit_gb, sanitize_mini_mode,
    sanitize_mini_opacity, sanitize_playback_rate, sanitize_proxy_url, sanitize_theme_preset,
    sanitize_ui_lang, sanitize_ui_scale, sanitize_update_channel,
};
use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use lru::LruCache;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{debug, warn};

#[cfg(target_os = "android")]
const ART_LRU_CAPACITY: usize = 10;
#[cfg(not(target_os = "android"))]
const ART_LRU_CAPACITY: usize = 24;
const SETTINGS_FLUSH_DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone)]
pub struct CoverArtEntry {
    pub ambient_rgb: [u8; 3],
    pub ambient_palette: [[u8; 3]; 3],
    pub data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CanonicalLyricsEntry {
    duration_secs: u32,
    lyrics: LyricsData,
}

struct SettingsFlushState {
    dirty: bool,
    last_change: Instant,
    shutdown: bool,
}

pub struct AppCache {
    base_dir: PathBuf,
    db_path: PathBuf,
    db: Arc<Mutex<Connection>>,
    settings: Arc<Mutex<AppSettings>>,
    settings_sync: Arc<(Mutex<SettingsFlushState>, Condvar)>,
    active_account_id: RwLock<Option<String>>,
    art_lru: Mutex<LruCache<String, CoverArtEntry>>,
    art_dir: PathBuf,
    http: RwLock<reqwest::Client>,
    kv_writes: AtomicU64,
}

impl Drop for AppCache {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.settings_sync;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            cvar.notify_all();
        }
    }
}

fn sanitize_settings(settings: &mut AppSettings) {
    settings.transition = settings.transition.clone().sanitized();
    settings.volume = settings.volume.clamp(0.0, 1.0);
    settings.playback_rate = sanitize_playback_rate(settings.playback_rate);
    settings.cache_limit_gb = sanitize_cache_limit_gb(settings.cache_limit_gb);
    settings.audio_codec_pref = sanitize_audio_codec_pref(&settings.audio_codec_pref);
    settings.audio_quality_preset = sanitize_audio_quality_preset(&settings.audio_quality_preset);
    settings.ui_scale = sanitize_ui_scale(settings.ui_scale);
    settings.lyrics_offset_ms = crate::models::sanitize_lyrics_offset_ms(settings.lyrics_offset_ms);
    settings.ui_lang = sanitize_ui_lang(&settings.ui_lang);
    settings.theme_preset = sanitize_theme_preset(&settings.theme_preset);
    settings.mini_mode = sanitize_mini_mode(&settings.mini_mode);
    settings.mini_opacity = sanitize_mini_opacity(settings.mini_opacity);
    settings.proxy_url = sanitize_proxy_url(&settings.proxy_url);
    settings.update_channel = sanitize_update_channel(&settings.update_channel);
    let mut seen_sec = HashSet::new();
    settings.hidden_home_sections.retain(|sec| {
        let valid = matches!(
            sec.as_str(),
            "quick_picks" | "daily_mixes" | "forgotten_favorites" | "discovery_shelves"
        );
        valid && seen_sec.insert(sec.clone())
    });
    settings.window.width = settings.window.width.clamp(820, 3840);
    settings.window.height = settings.window.height.clamp(540, 2160);
    if settings.window.x.is_some_and(|x| x < -10_000) {
        settings.window.x = None;
    }
    if settings.window.y.is_some_and(|y| y < -10_000) {
        settings.window.y = None;
    }
}

fn build_http_client(proxy_url: &str) -> anyhow::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(6))
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(12)
        .http2_adaptive_window(true)
        .gzip(true)
        .brotli(true);
    let clean = sanitize_proxy_url(proxy_url);
    if !clean.is_empty() {
        let proxy = reqwest::Proxy::all(&clean)?;
        builder = builder.proxy(proxy);
    }
    Ok(builder.build()?)
}

fn write_kv_json<T: Serialize>(db: &Mutex<Connection>, key: &str, value: &T) {
    let Ok(payload) = serde_json::to_string(value) else {
        return;
    };
    let now = unix_now();
    if let Ok(conn) = db.lock()
        && let Err(err) = conn.execute(
            "INSERT INTO kv_cache (key, payload, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET payload = excluded.payload, updated_at = excluded.updated_at",
            params![key, payload, now],
        )
    {
        debug!(?err, key, "Failed writing kv_cache");
    }
}

impl AppCache {
    pub fn open(base_dir: &Path) -> anyhow::Result<Self> {
        fs::create_dir_all(base_dir)?;
        let art_dir = base_dir.join("art_cache");
        fs::create_dir_all(&art_dir)?;

        let db_path = base_dir.join("cache.db");
        let conn = Connection::open(&db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        #[cfg(target_os = "android")]
        {
            conn.pragma_update(None, "cache_size", -1500)?;
            conn.pragma_update(None, "mmap_size", 0)?;
            conn.pragma_update(None, "temp_store", "FILE")?;
        }
        #[cfg(not(target_os = "android"))]
        conn.pragma_update(None, "cache_size", -2000)?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS kv_cache (
                key TEXT PRIMARY KEY,
                payload TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS liked_tracks_v2 (
                account_id TEXT NOT NULL,
                track_id TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (account_id, track_id)
            );
            CREATE TABLE IF NOT EXISTS color_cache (
                url TEXT PRIMARY KEY,
                r INTEGER NOT NULL,
                g INTEGER NOT NULL,
                b INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS palette_cache_v3 (
                url TEXT PRIMARY KEY,
                r0 INTEGER NOT NULL, g0 INTEGER NOT NULL, b0 INTEGER NOT NULL,
                r1 INTEGER NOT NULL, g1 INTEGER NOT NULL, b1 INTEGER NOT NULL,
                r2 INTEGER NOT NULL, g2 INTEGER NOT NULL, b2 INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS play_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                account_id TEXT NOT NULL DEFAULT '',
                track_id TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT NOT NULL DEFAULT '',
                artwork_url TEXT NOT NULL DEFAULT '',
                duration_secs INTEGER NOT NULL DEFAULT 0,
                played_at INTEGER NOT NULL,
                listen_secs INTEGER NOT NULL DEFAULT 0,
                bpm REAL NOT NULL DEFAULT 0.0
            );
            CREATE INDEX IF NOT EXISTS idx_play_history_acc_time
                ON play_history (account_id, played_at DESC);
            CREATE TABLE IF NOT EXISTS scrobble_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                track_json TEXT NOT NULL,
                played_at INTEGER NOT NULL,
                target TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                next_retry_at INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_scrobble_queue_retry
                ON scrobble_queue (next_retry_at ASC, id ASC);
            CREATE TABLE IF NOT EXISTS ai_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                created_at TEXT NOT NULL,
                feature_type TEXT NOT NULL,
                input_summary TEXT NOT NULL,
                input_payload_json TEXT NOT NULL,
                result_summary TEXT NOT NULL,
                result_json TEXT NOT NULL,
                status TEXT NOT NULL,
                confidence REAL,
                provider_used TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_ai_history_id_desc
                ON ai_history (id DESC);
            DROP TABLE IF EXISTS palette_cache;
            DROP TABLE IF EXISTS palette_cache_v2;
            DROP TABLE IF EXISTS liked_tracks;
            DROP TABLE IF EXISTS takeout_history;
            DELETE FROM kv_cache
             WHERE key LIKE 'playlist:%'
                OR key LIKE 'lyrics:%'
                OR key LIKE 'lyrics_v2:%'
                OR key LIKE 'lyrics_v3:%'
                OR key LIKE 'lyrics_v4:%'
                OR key LIKE 'lyrics_v5:%'
                OR key LIKE 'lyrics_v6:%'
                OR key LIKE 'lyrics_v7:%'
                OR key LIKE 'lyrics_tr:%'
                OR key LIKE 'alt_ver:%'
                OR key LIKE 'features_v1:%'
                OR key = 'home_feed'
                OR key = 'home_feed_v2'
                OR key LIKE '%:home_feed_v2'
                OR key LIKE 'cloud_history_year_%'
                OR key LIKE 'recap_cloud_enrich_%';
            ",
        )?;

        let mut initial_settings: AppSettings = conn
            .query_row(
                "SELECT payload FROM kv_cache WHERE key = 'app_settings'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        sanitize_settings(&mut initial_settings);

        // One-time migration: switch legacy default `loudness_normalization = true` -> `false`
        // for native 1:1 YouTube Music / Chrome volume, while preserving any future manual toggle!
        let norm_migrated: bool = conn
            .query_row(
                "SELECT 1 FROM kv_cache WHERE key = 'loudness_norm_default_v2' LIMIT 1",
                [],
                |_| Ok(true),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(false);
        if !norm_migrated {
            initial_settings.loudness_normalization = false;
            let now = unix_now();
            let _ = conn.execute(
                "INSERT INTO kv_cache (key, payload, updated_at) VALUES ('loudness_norm_default_v2', '1', ?1)
                 ON CONFLICT(key) DO UPDATE SET payload = excluded.payload, updated_at = excluded.updated_at",
                params![now],
            );
            if let Ok(payload) = serde_json::to_string(&initial_settings) {
                let _ = conn.execute(
                    "INSERT INTO kv_cache (key, payload, updated_at) VALUES ('app_settings', ?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET payload = excluded.payload, updated_at = excluded.updated_at",
                    params![payload, now],
                );
            }
        }

        let http = match build_http_client(&initial_settings.proxy_url) {
            Ok(c) => c,
            Err(err) => {
                warn!(?err, "Invalid saved proxy URL; falling back to direct HTTP client");
                build_http_client("")?
            }
        };

        let db = Arc::new(Mutex::new(conn));
        let settings = Arc::new(Mutex::new(initial_settings));
        let settings_sync = Arc::new((
            Mutex::new(SettingsFlushState {
                dirty: false,
                last_change: Instant::now(),
                shutdown: false,
            }),
            Condvar::new(),
        ));

        // Dedicated 400 ms debounced SQLite writer thread so high-frequency window drags,
        // volume changes, or toggle bursts NEVER block UI/OS callbacks with synchronous disk I/O.
        {
            let db_bg = Arc::clone(&db);
            let settings_bg = Arc::clone(&settings);
            let sync_bg = Arc::clone(&settings_sync);
            let _ = std::thread::Builder::new()
                .name("ytm-settings-flush".into())
                .spawn(move || {
                    let (lock, cvar) = &*sync_bg;
                    loop {
                        let mut st = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while !st.dirty && !st.shutdown {
                            st = match cvar.wait(st) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if st.shutdown && !st.dirty {
                            break;
                        }
                        if !st.shutdown {
                            let elapsed = st.last_change.elapsed();
                            if elapsed < SETTINGS_FLUSH_DEBOUNCE {
                                let wait = SETTINGS_FLUSH_DEBOUNCE - elapsed;
                                let (g, _) = match cvar.wait_timeout(st, wait) {
                                    Ok(pair) => pair,
                                    Err(_) => return,
                                };
                                st = g;
                                if !st.shutdown && st.last_change.elapsed() < SETTINGS_FLUSH_DEBOUNCE
                                {
                                    continue;
                                }
                            }
                        }
                        if !st.dirty {
                            if st.shutdown {
                                break;
                            }
                            continue;
                        }
                        st.dirty = false;
                        let shutdown_after = st.shutdown;
                        drop(st);

                        let snapshot = settings_bg.lock().unwrap().clone();
                        write_kv_json(&db_bg, "app_settings", &snapshot);

                        if shutdown_after {
                            break;
                        }
                    }
                });
        }

        let cache = Self {
            base_dir: base_dir.to_path_buf(),
            db_path,
            db,
            settings,
            settings_sync,
            active_account_id: RwLock::new(None),
            art_lru: Mutex::new(LruCache::new(NonZeroUsize::new(ART_LRU_CAPACITY).unwrap())),
            art_dir,
            http: RwLock::new(http),
            kv_writes: AtomicU64::new(0),
        };
        cache.prune_storage_to_limit();
        Ok(cache)
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Switches the active per-account cache namespace so private Home, Library, Daily Mixes,
    /// playlists, and Liked Tracks stay strictly isolated between Google accounts!
    pub fn set_active_account_id(&self, account_id: Option<&str>) {
        let clean = account_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if let Ok(mut g) = self.active_account_id.write() {
            *g = clean;
        }
    }

    pub fn active_account_id(&self) -> Option<String> {
        self.active_account_id
            .read()
            .ok()
            .and_then(|g| g.clone())
    }

    fn account_ns(&self) -> String {
        match self.active_account_id() {
            Some(id) => format!("acc:{id}"),
            None => "acc:guest".to_string(),
        }
    }

    fn liked_account_key(&self) -> String {
        self.active_account_id()
            .unwrap_or_else(|| "guest".to_string())
    }

    /// Returns a cheap clone of the shared HTTP/2 pooled keep-alive `reqwest::Client`
    /// (shares the exact same underlying connection pool across `AppCache`, `YtmService`, and `ScrobbleService`).
    pub fn http_client(&self) -> reqwest::Client {
        self.http.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Rebuilds the shared HTTP client immediately with an optional HTTP/SOCKS5 proxy URL and
    /// persists it to `AppSettings` (WebView2 applies `--proxy-server` on next launch).
    pub fn set_proxy_url(&self, raw_proxy_url: &str) -> anyhow::Result<String> {
        let trimmed = raw_proxy_url.trim();
        let clean = sanitize_proxy_url(trimmed);
        if !trimmed.is_empty() && clean.is_empty() {
            return Err(anyhow::anyhow!(
                "Proxy URL must start with http://, https://, socks5://, or socks5h://"
            ));
        }
        let next_client = build_http_client(&clean)?;
        if let Ok(mut guard) = self.http.write() {
            *guard = next_client;
        }
        self.update_settings(|s| s.proxy_url = clean.clone());
        Ok(clean)
    }

    /// Clears cached localized Home and Explore feeds so switching UI language (`UA`/`EN`)
    /// immediately fetches fresh YTM shelf titles in the selected language.
    pub fn clear_localized_feed_cache(&self) {
        let home_key = format!("{}:home_feed_v3", self.account_ns());
        let old_home_key = format!("{}:home_feed_v2", self.account_ns());
        self.remove_key(&home_key);
        self.remove_key(&old_home_key);
        self.remove_key("explore_feed");
    }

    pub fn get_json<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let conn = self.db.lock().ok()?;
        let payload: Option<String> = conn
            .query_row(
                "SELECT payload FROM kv_cache WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        payload.and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn set_json<T: Serialize>(&self, key: &str, value: &T) {
        write_kv_json(&self.db, key, value);
        // Proactively check 90% storage cap every 200 cache writes (zero per-write stat overhead)
        let n = self.kv_writes.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_multiple_of(200) {
            self.prune_storage_to_limit();
        }
    }

    pub fn remove_key(&self, key: &str) {
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute("DELETE FROM kv_cache WHERE key = ?1", params![key]);
        }
    }

    /// Returns the live in-memory `AppSettings` snapshot in O(1) without touching SQLite.
    pub fn load_settings(&self) -> AppSettings {
        self.settings.lock().unwrap().clone()
    }

    /// Atomically mutates `AppSettings` under a single mutex (eliminating read-modify-write races
    /// between window drag events, volume sliders, tray toggles, and settings commands) and
    /// schedules a 400 ms debounced background SQLite flush.
    pub fn update_settings<F>(&self, f: F) -> AppSettings
    where
        F: FnOnce(&mut AppSettings),
    {
        let snapshot = {
            let mut guard = self.settings.lock().unwrap();
            f(&mut guard);
            sanitize_settings(&mut guard);
            guard.clone()
        };
        let (lock, cvar) = &*self.settings_sync;
        if let Ok(mut st) = lock.lock() {
            st.dirty = true;
            st.last_change = Instant::now();
            cvar.notify_one();
        }
        snapshot
    }

    pub fn save_settings(&self, settings: &AppSettings) {
        let next = settings.clone();
        self.update_settings(|s| *s = next);
    }

    /// Releases in-memory cover LRU and unused SQLite page cache memory cleanly when entering
    /// background/minimized mode (artwork stays cached on disk in `art_dir` for <1 ms reload).
    pub fn shrink_memory(&self) {
        if let Ok(mut lru) = self.art_lru.lock() {
            lru.clear();
        }
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute_batch("PRAGMA shrink_memory; PRAGMA wal_checkpoint(PASSIVE);");
        }
    }

    /// Loads the persisted per-track lyric timing offset in seconds (`-30.0..=30.0`, default `0.0`).
    pub fn get_lyric_offset(&self, track_id: &str) -> f32 {
        let vid = track_id.trim();
        if vid.is_empty() {
            return 0.0;
        }
        let key = format!("lyric_offset:{vid}");
        self.get_json::<f32>(&key)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-30.0, 30.0))
            .unwrap_or(0.0)
    }

    /// Persists a per-track lyric timing offset in seconds (`-30.0..=30.0`) in SQLite `kv_cache`.
    pub fn set_lyric_offset(&self, track_id: &str, offset_secs: f32) -> f32 {
        let clean = if offset_secs.is_finite() {
            ((offset_secs.clamp(-30.0, 30.0)) * 10.0).round() / 10.0
        } else {
            0.0
        };
        let vid = track_id.trim();
        if !vid.is_empty() {
            let key = format!("lyric_offset:{vid}");
            self.set_json(&key, &clean);
        }
        clean
    }

    /// Returns recently played track IDs and `(title, artist)` pairs within the last `max_age_secs`
    /// for the active account so Song Radio mixes demote recently heard songs cleanly.
    pub fn recent_played_tracks(
        &self,
        max_age_secs: u64,
        limit: usize,
    ) -> (HashSet<String>, Vec<(String, String)>) {
        let mut ids = HashSet::new();
        let mut pairs = Vec::new();
        let cutoff = unix_now().saturating_sub(max_age_secs as i64);
        let acc = self.account_ns();
        let cap = limit.clamp(1, 200) as i64;
        let Ok(conn) = self.db.lock() else {
            return (ids, pairs);
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT track_id, title, artist
             FROM play_history
             WHERE account_id = ?1 AND played_at >= ?2
             ORDER BY played_at DESC
             LIMIT ?3",
        ) else {
            return (ids, pairs);
        };
        if let Ok(rows) = stmt.query_map(params![acc, cutoff, cap], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        }) {
            for (tid, title, artist) in rows.flatten() {
                if !tid.is_empty() {
                    ids.insert(tid);
                }
                pairs.push((title, artist));
            }
        }
        (ids, pairs)
    }

    /// Synchronously flushes any pending debounced settings to SQLite and truncates the WAL file
    /// cleanly during application shutdown.
    pub fn flush_and_checkpoint(&self) {
        let (lock, cvar) = &*self.settings_sync;
        if let Ok(mut st) = lock.lock() {
            st.dirty = false;
            cvar.notify_all();
        }
        let snapshot = self.settings.lock().unwrap().clone();
        write_kv_json(&self.db, "app_settings", &snapshot);
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
    }

    pub fn load_cached_home(&self) -> Option<HomeFeed> {
        let key = format!("{}:home_feed_v3", self.account_ns());
        let mut feed: HomeFeed = self.get_json(&key)?;
        feed.from_cache = true;
        Some(feed)
    }

    pub fn save_home(&self, feed: &HomeFeed) {
        let key = format!("{}:home_feed_v3", self.account_ns());
        self.set_json(&key, feed);
        self.shrink_memory();
    }

    pub fn load_cached_explore(&self) -> Option<ExploreFeed> {
        let mut feed: ExploreFeed = self.get_json("explore_feed")?;
        feed.from_cache = true;
        Some(feed)
    }

    pub fn save_explore(&self, feed: &ExploreFeed) {
        self.set_json("explore_feed", feed);
        self.shrink_memory();
    }

    pub fn load_cached_library(&self) -> Option<LibraryFeed> {
        let key = format!("{}:library_feed", self.account_ns());
        let mut feed: LibraryFeed = self.get_json(&key)?;
        feed.from_cache = true;
        Some(feed)
    }

    pub fn save_library(&self, feed: &LibraryFeed) {
        let key = format!("{}:library_feed", self.account_ns());
        self.set_json(&key, feed);
        self.shrink_memory();
    }

    pub fn load_playback_session(&self) -> Option<PersistedPlaybackSession> {
        self.get_json("playback_session")
    }

    pub fn save_playback_session(&self, session: &PersistedPlaybackSession) {
        self.set_json("playback_session", session);
    }

    pub fn load_cached_playlist(&self, clean_id: &str) -> Option<CollectionDetail> {
        let key = format!("{}:playlist_v2:{clean_id}", self.account_ns());
        self.get_json(&key)
    }

    pub fn save_playlist(&self, clean_id: &str, detail: &CollectionDetail) {
        let key = format!("{}:playlist_v2:{clean_id}", self.account_ns());
        self.set_json(&key, detail);
        self.shrink_memory();
    }

    pub fn load_cached_artist(&self, artist_id: &str) -> Option<CollectionDetail> {
        self.get_json(&format!("artist:{artist_id}"))
    }

    pub fn save_artist(&self, artist_id: &str, detail: &CollectionDetail) {
        self.set_json(&format!("artist:{artist_id}"), detail);
    }

    pub fn load_cached_album(&self, album_id: &str) -> Option<CollectionDetail> {
        self.get_json(&format!("album:{album_id}"))
    }

    pub fn save_album(&self, album_id: &str, detail: &CollectionDetail) {
        self.set_json(&format!("album:{album_id}"), detail);
    }

    /// Versioned lyrics cache (`lyrics_v8:`) invalidates stale v1-v7 entries so tracks
    /// re-fetch via the Hybrid Karaoke waterfall (Better Lyrics word/syllable TTML -> LRCLIB
    /// Enhanced LRC -> official `ANDROID_MUSIC` `timedLyricsData` with `end_secs` -> LRCLIB
    /// line-synced -> human captions -> phonetic `Auto-Timed` fallback).
    pub fn lyrics_cache_key(track_id: &str) -> String {
        format!("lyrics_v8:{track_id}")
    }

    pub fn load_cached_lyrics(&self, track_id: &str) -> Option<LyricsData> {
        self.get_json(&Self::lyrics_cache_key(track_id))
    }

    pub fn save_lyrics(&self, track_id: &str, lyrics: &LyricsData) {
        self.set_json(&Self::lyrics_cache_key(track_id), lyrics);
    }

    pub fn delete_cached_lyrics(&self, track_id: &str) {
        let vid = track_id.trim();
        if !vid.is_empty() {
            self.remove_key(&Self::lyrics_cache_key(vid));
        }
    }

    /// Persistent user-imported `.lrc` lyrics (`custom_lrc:<track_id>`) — intentionally excluded
    /// from versioned cache sweeps so user-provided sync files survive app updates and cache bumps!
    pub fn custom_lrc_key(track_id: &str) -> String {
        format!("custom_lrc:{track_id}")
    }

    pub fn load_custom_lrc(&self, track_id: &str) -> Option<LyricsData> {
        let vid = track_id.trim();
        if vid.is_empty() {
            return None;
        }
        self.get_json(&Self::custom_lrc_key(vid))
    }

    pub fn save_custom_lrc(&self, track_id: &str, lyrics: &LyricsData) {
        let vid = track_id.trim();
        if !vid.is_empty() {
            self.set_json(&Self::custom_lrc_key(vid), lyrics);
        }
    }

    pub fn delete_custom_lrc(&self, track_id: &str) {
        let vid = track_id.trim();
        if !vid.is_empty() {
            self.remove_key(&Self::custom_lrc_key(vid));
        }
    }

    /// Cross-track canonical synced lyrics cache key (`lyrics_canon_v1:<canon_key>`).
    pub fn canonical_lyrics_cache_key(canon_key: &str) -> String {
        format!("lyrics_canon_v1:{canon_key}")
    }

    /// Cross-track canonical user-imported `.lrc` key (`custom_lrc_canon_v1:<canon_key>`).
    pub fn canonical_custom_lrc_key(canon_key: &str) -> String {
        format!("custom_lrc_canon_v1:{canon_key}")
    }

    /// Loads a cross-track canonical synced lyrics entry when `track_duration_secs > 15` and
    /// `|cached.duration_secs - track_duration_secs| <= 4`, cloning with `track_id` and unshifted flag.
    pub fn load_canonical_lyrics(
        &self,
        canon_key: &str,
        track_id: &str,
        track_duration_secs: u32,
    ) -> Option<LyricsData> {
        let ck = canon_key.trim();
        if ck.is_empty() || track_duration_secs <= 15 {
            return None;
        }
        let entry: CanonicalLyricsEntry = self.get_json(&Self::canonical_lyrics_cache_key(ck))?;
        if entry.duration_secs <= 15
            || entry.duration_secs.abs_diff(track_duration_secs) > 4
            || entry.lyrics.estimated
            || entry.lyrics.synced.is_empty()
        {
            return None;
        }
        let mut lyrics = entry.lyrics;
        lyrics.track_id = track_id.to_string();
        lyrics.intro_offset_applied = false;
        Some(lyrics)
    }

    /// Saves an unshifted non-estimated synced lyrics entry under the cross-track canonical key.
    pub fn save_canonical_lyrics(
        &self,
        canon_key: &str,
        duration_secs: u32,
        lyrics: &LyricsData,
    ) {
        let ck = canon_key.trim();
        if ck.is_empty()
            || duration_secs <= 15
            || lyrics.estimated
            || lyrics.synced.is_empty()
            || lyrics.intro_offset_applied
        {
            return;
        }
        let entry = CanonicalLyricsEntry {
            duration_secs,
            lyrics: lyrics.clone(),
        };
        self.set_json(&Self::canonical_lyrics_cache_key(ck), &entry);
    }

    /// Loads a cross-track canonical user-imported `.lrc` entry when `|dur - track_dur| <= 4`.
    pub fn load_canonical_custom_lrc(
        &self,
        canon_key: &str,
        track_id: &str,
        track_duration_secs: u32,
    ) -> Option<LyricsData> {
        let ck = canon_key.trim();
        if ck.is_empty() || track_duration_secs <= 15 {
            return None;
        }
        let entry: CanonicalLyricsEntry = self.get_json(&Self::canonical_custom_lrc_key(ck))?;
        if entry.duration_secs <= 15
            || entry.duration_secs.abs_diff(track_duration_secs) > 4
            || entry.lyrics.synced.is_empty()
        {
            return None;
        }
        let mut lyrics = entry.lyrics;
        lyrics.track_id = track_id.to_string();
        Some(lyrics)
    }

    /// Saves a user-imported `.lrc` entry under the cross-track canonical key.
    pub fn save_canonical_custom_lrc(
        &self,
        canon_key: &str,
        duration_secs: u32,
        lyrics: &LyricsData,
    ) {
        let ck = canon_key.trim();
        if ck.is_empty() || duration_secs <= 15 || lyrics.synced.is_empty() {
            return;
        }
        let entry = CanonicalLyricsEntry {
            duration_secs,
            lyrics: lyrics.clone(),
        };
        self.set_json(&Self::canonical_custom_lrc_key(ck), &entry);
    }

    /// Deletes a canonical user-imported `.lrc` entry if its stored `track_id` matches `track_id`.
    pub fn delete_canonical_custom_lrc_if_matches(&self, canon_key: &str, track_id: &str) {
        let ck = canon_key.trim();
        let vid = track_id.trim();
        if ck.is_empty() || vid.is_empty() {
            return;
        }
        let key = Self::canonical_custom_lrc_key(ck);
        if let Some(entry) = self.get_json::<CanonicalLyricsEntry>(&key)
            && entry.lyrics.track_id == vid
        {
            self.remove_key(&key);
        }
    }

    pub fn load_cached_segments(&self, video_id: &str) -> Option<TrackSegments> {
        self.get_json(&format!("segments:{video_id}"))
    }

    pub fn save_segments(&self, video_id: &str, seg: &TrackSegments) {
        self.set_json(&format!("segments:{video_id}"), seg);
    }

    pub fn load_cached_audio_features(&self, video_id: &str) -> Option<TrackAudioFeatures> {
        let mut feat: TrackAudioFeatures = self.get_json(&format!("features_v2:{video_id}"))?;
        sanitize_audio_features(&mut feat);
        Some(feat)
    }

    pub fn save_audio_features(&self, video_id: &str, features: &TrackAudioFeatures) {
        let mut clean = features.clone();
        sanitize_audio_features(&mut clean);
        self.set_json(&format!("features_v2:{video_id}"), &clean);
    }

    /// Compact 1-byte/0.5s Mid/Side RMS + Vocal-Center map key (`rms_map_v1:<track_id>`).
    pub fn rms_map_key(track_id: &str) -> String {
        format!("rms_map_v1:{track_id}")
    }

    /// Returns `true` if a compact RMS + Vocal-Center map is already persisted for `track_id`.
    pub fn has_rms_map(&self, track_id: &str) -> bool {
        let vid = track_id.trim();
        if vid.is_empty() {
            return false;
        }
        let key = Self::rms_map_key(vid);
        self.db
            .lock()
            .ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT 1 FROM kv_cache WHERE key = ?1 LIMIT 1",
                    params![key],
                    |_| Ok(true),
                )
                .optional()
                .ok()
                .flatten()
            })
            .unwrap_or(false)
    }

    /// Loads the compact 1-byte/0.5s RMS + Vocal-Center map (`rms_map_v1:<track_id>`).
    pub fn load_rms_map(&self, track_id: &str) -> Option<Vec<u8>> {
        let vid = track_id.trim();
        if vid.is_empty() {
            return None;
        }
        let key = Self::rms_map_key(vid);
        let conn = self.db.lock().ok()?;
        let payload: String = conn
            .query_row(
                "SELECT payload FROM kv_cache WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten()?;
        STANDARD_NO_PAD.decode(payload.trim()).ok().filter(|v| !v.is_empty())
    }

    /// Persists the compact 1-byte/0.5s RMS + Vocal-Center map (`rms_map_v1:<track_id>`, capped at
    /// 1,200 bins = 10 min). On first save for a track, invalidates any stale `Auto-Timed`
    /// (`estimated == true`) cached lyrics so the next play immediately regenerates with the real map!
    pub fn save_rms_map(&self, track_id: &str, bins: &[u8]) {
        let vid = track_id.trim();
        if vid.is_empty() || bins.is_empty() {
            return;
        }
        let capped = &bins[..bins.len().min(crate::audio::analyzer::RMS_MAP_MAX_BINS)];
        let is_first_save = !self.has_rms_map(vid);
        let encoded = STANDARD_NO_PAD.encode(capped);
        let key = Self::rms_map_key(vid);
        let now = unix_now();
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "INSERT INTO kv_cache (key, payload, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET payload = excluded.payload, updated_at = excluded.updated_at",
                params![key, encoded, now],
            );
        }
        if is_first_save
            && let Some(cached_lyrics) = self.load_cached_lyrics(vid)
            && cached_lyrics.estimated
        {
            self.delete_cached_lyrics(vid);
        }
    }

    // ── Offline SQLite Scrobble Retry Queue ──────────────────────────────────────────────

    pub fn enqueue_scrobble_row(&self, track: &Track, played_at: i64, target: &str) {
        let Ok(track_json) = serde_json::to_string(track) else {
            return;
        };
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "INSERT INTO scrobble_queue (track_json, played_at, target, attempts, next_retry_at)
                 VALUES (?1, ?2, ?3, 0, 0)",
                params![track_json, played_at, target],
            );
            // Keep offline queue bounded to 500 newest rows.
            let _ = conn.execute(
                "DELETE FROM scrobble_queue
                 WHERE id NOT IN (SELECT id FROM scrobble_queue ORDER BY id DESC LIMIT 500)",
                [],
            );
        }
    }

    pub fn load_due_scrobbles(&self, limit: usize) -> Vec<(i64, Track, i64, String, u32)> {
        let now = unix_now();
        let cap = limit.clamp(1, 100) as i64;
        let mut out = Vec::new();
        if let Ok(conn) = self.db.lock()
            && let Ok(mut stmt) = conn.prepare(
                "SELECT id, track_json, played_at, target, attempts
                 FROM scrobble_queue
                 WHERE next_retry_at <= ?1
                 ORDER BY id ASC
                 LIMIT ?2",
            )
            && let Ok(rows) = stmt.query_map(params![now, cap], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?.max(0) as u32,
                ))
            })
        {
            for (id, raw, played_at, target, attempts) in rows.flatten() {
                if let Ok(track) = serde_json::from_str::<Track>(&raw) {
                    out.push((id, track, played_at, target, attempts));
                }
            }
        }
        out
    }

    pub fn delete_scrobble_row(&self, id: i64) {
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute("DELETE FROM scrobble_queue WHERE id = ?1", params![id]);
        }
    }

    pub fn mark_scrobble_retry(&self, id: i64, attempts: u32, next_retry_at: i64) {
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "UPDATE scrobble_queue SET attempts = ?1, next_retry_at = ?2 WHERE id = ?3",
                params![i64::from(attempts), next_retry_at, id],
            );
        }
    }

    pub fn scrobble_queue_len(&self) -> usize {
        self.db
            .lock()
            .ok()
            .and_then(|conn| {
                conn.query_row("SELECT COUNT(*) FROM scrobble_queue", [], |r| {
                    r.get::<_, i64>(0)
                })
                .ok()
            })
            .unwrap_or(0)
            .max(0) as usize
    }

    // ── Custom User `theme.toml` Overrides ───────────────────────────────────────────────

    pub fn load_custom_theme(&self) -> CustomThemeOverrides {
        let path = self.base_dir.join("theme.toml");
        let file_path = path.to_string_lossy().to_string();
        let Ok(raw) = fs::read_to_string(&path) else {
            return CustomThemeOverrides {
                file_path,
                exists: false,
                ..Default::default()
            };
        };
        let mut parsed = parse_custom_theme_toml(&raw);
        parsed.file_path = file_path;
        parsed.exists = true;
        parsed
    }

    pub fn create_sample_theme_toml(&self) -> anyhow::Result<String> {
        let path = self.base_dir.join("theme.toml");
        if !path.exists() {
            let sample = concat!(
                "# YouTube Music Desktop — Custom Theme Overrides\n",
                "# Edit any uncommented values below and click Reload theme.toml in Settings.\n\n",
                "accent = \"#ff2d55\"\n",
                "bg = \"#0b0d12\"\n",
                "surface = \"#141821\"\n",
                "glass_opacity = 0.72\n",
                "radius_sm = 8\n",
                "radius_md = 12\n",
                "radius_lg = 18\n",
                "# font_family = \"Inter, Segoe UI, sans-serif\"\n",
            );
            fs::write(&path, sample)?;
        }
        Ok(path.to_string_lossy().to_string())
    }

    pub fn load_cached_alt_version(&self, track_id: &str) -> Option<Option<Track>> {
        self.get_json(&format!("alt_ver_v2:{track_id}"))
    }

    pub fn save_alt_version(&self, track_id: &str, alt: &Option<Track>) {
        self.set_json(&format!("alt_ver_v2:{track_id}"), alt);
    }

    /// Loads a cached working embeddable alternate `video_id` for `original_track_id`
    /// (`kv_cache` key `embed_alt:<original_track_id>`, 14-day TTL).
    pub fn load_cached_embed_alt(&self, original_track_id: &str) -> Option<String> {
        const EMBED_ALT_TTL_SECS: i64 = 14 * 24 * 3600;
        let key = format!("embed_alt:{original_track_id}");
        let conn = self.db.lock().ok()?;
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT payload, updated_at FROM kv_cache WHERE key = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let (payload, updated_at) = row?;
        if unix_now().saturating_sub(updated_at) > EMBED_ALT_TTL_SECS {
            return None;
        }
        serde_json::from_str::<String>(&payload)
            .ok()
            .filter(|id| !id.trim().is_empty() && id != original_track_id)
    }

    pub fn save_embed_alt(&self, original_track_id: &str, working_video_id: &str) {
        if original_track_id.trim().is_empty()
            || working_video_id.trim().is_empty()
            || original_track_id == working_video_id
        {
            return;
        }
        self.set_json(
            &format!("embed_alt:{original_track_id}"),
            &working_video_id.to_string(),
        );
    }

    pub fn delete_embed_alt(&self, original_track_id: &str) {
        let key = format!("embed_alt:{original_track_id}");
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute("DELETE FROM kv_cache WHERE key = ?1", params![key]);
        }
    }

    pub fn load_cached_new_releases(&self, max_age_secs: i64) -> Option<Vec<NewReleaseItem>> {
        let key = format!("{}:new_releases_v1", self.account_ns());
        let conn = self.db.lock().ok()?;
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT payload, updated_at FROM kv_cache WHERE key = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (payload, updated_at) = row?;
        let now = unix_now();
        if now.saturating_sub(updated_at) > max_age_secs {
            return None;
        }
        serde_json::from_str(&payload).ok()
    }

    pub fn save_new_releases(&self, items: &[NewReleaseItem]) {
        let key = format!("{}:new_releases_v1", self.account_ns());
        self.set_json(&key, &items);
    }

    // ── Listening History Timeline, Local Wrapped Stats & Session Queue Restore ───────────

    pub fn record_play_history(&self, track: &Track, listen_secs: u32) {
        self.record_play_history_internal(track, listen_secs, None, 5_000);
    }

    pub fn record_play_history_internal(
        &self,
        track: &Track,
        listen_secs: u32,
        played_at_override: Option<i64>,
        max_rows_per_account: usize,
    ) {
        if track.id.trim().is_empty() {
            return;
        }
        let acc = self.liked_account_key();
        let now = played_at_override.unwrap_or_else(unix_now);
        let bpm = track
            .bpm
            .filter(|&b| b >= 45.0)
            .or_else(|| {
                self.load_cached_audio_features(&track.id)
                    .map(|f| f.bpm)
                    .filter(|&b| b >= 45.0)
            })
            .unwrap_or(0.0);
        let album = track.album.as_deref().unwrap_or("");
        let cap = (max_rows_per_account.max(1)) as i64;

        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "INSERT INTO play_history
                 (account_id, track_id, title, artist, album, artwork_url, duration_secs, played_at, listen_secs, bpm)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    acc,
                    track.id,
                    track.title,
                    track.artist,
                    album,
                    track.artwork_url,
                    i64::from(track.duration_secs),
                    now,
                    i64::from(listen_secs),
                    f64::from(bpm),
                ],
            );
            let _ = conn.execute(
                "DELETE FROM play_history
                 WHERE account_id = ?1
                   AND id NOT IN (
                       SELECT id FROM play_history
                       WHERE account_id = ?1
                       ORDER BY played_at DESC, id DESC
                       LIMIT ?2
                   )",
                params![acc, cap],
            );
        }
    }

    pub fn get_play_history(&self, limit: u32, query: Option<&str>) -> Vec<PlayHistoryEntry> {
        let acc = self.liked_account_key();
        let max_n = limit.clamp(1, 500) as usize;
        let tokens: Vec<String> = query
            .unwrap_or("")
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        let fetch_limit = if tokens.is_empty() {
            max_n as i64
        } else {
            2000i64
        };

        let mut out = Vec::new();
        if let Ok(conn) = self.db.lock()
            && let Ok(mut stmt) = conn.prepare(
                "SELECT id, track_id, title, artist, album, artwork_url, duration_secs, played_at, listen_secs, bpm
                 FROM play_history
                 WHERE account_id = ?1
                 ORDER BY played_at DESC, id DESC
                 LIMIT ?2",
            )
            && let Ok(rows) = stmt.query_map(params![acc, fetch_limit], |r| {
                Ok(PlayHistoryEntry {
                    id: r.get(0)?,
                    track_id: r.get(1)?,
                    title: r.get(2)?,
                    artist: r.get(3)?,
                    album: r.get(4)?,
                    artwork_url: r.get(5)?,
                    duration_secs: r.get::<_, i64>(6)?.max(0) as u32,
                    played_at: r.get(7)?,
                    listen_secs: r.get::<_, i64>(8)?.max(0) as u32,
                    bpm: r.get::<_, f64>(9)? as f32,
                })
            })
        {
            for entry in rows.flatten() {
                if !tokens.is_empty() {
                    let hay = format!(
                        "{} {} {}",
                        entry.title.to_lowercase(),
                        entry.artist.to_lowercase(),
                        entry.album.to_lowercase()
                    );
                    if !tokens.iter().all(|tok| hay.contains(tok)) {
                        continue;
                    }
                }
                out.push(entry);
                if out.len() >= max_n {
                    break;
                }
            }
        }
        out
    }

    pub fn clear_play_history(&self) {
        let acc = self.liked_account_key();
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute("DELETE FROM play_history WHERE account_id = ?1", params![acc]);
        }
    }

    // ── Recent Search Queries History (per-account, max 12, case-insensitive dedup) ──
    fn recent_searches_key(&self) -> String {
        format!("{}:recent_searches_v1", self.account_ns())
    }

    pub fn get_recent_searches(&self) -> Vec<String> {
        let key = self.recent_searches_key();
        self.get_json::<Vec<String>>(&key).unwrap_or_default()
    }

    pub fn add_recent_search(&self, query: &str) -> Vec<String> {
        let clean = query.trim();
        if clean.is_empty() {
            return self.get_recent_searches();
        }
        let mut items = self.get_recent_searches();
        items.retain(|q| !q.eq_ignore_ascii_case(clean) && q.to_lowercase() != clean.to_lowercase());
        items.insert(0, clean.to_string());
        items.truncate(12);
        self.set_json(&self.recent_searches_key(), &items);
        items
    }

    pub fn remove_recent_search(&self, query: &str) -> Vec<String> {
        let clean = query.trim();
        let mut items = self.get_recent_searches();
        if !clean.is_empty() {
            let needle = clean.to_lowercase();
            items.retain(|q| q.to_lowercase() != needle);
            self.set_json(&self.recent_searches_key(), &items);
        }
        items
    }

    pub fn clear_recent_searches(&self) {
        self.remove_key(&self.recent_searches_key());
    }

    pub fn get_listening_stats(&self, range: &str) -> ListeningStats {
        let norm_range = match range.trim().to_ascii_lowercase().as_str() {
            "7d" => "7d",
            "30d" => "30d",
            _ => "all",
        };
        let now = unix_now();
        let cutoff = match norm_range {
            "7d" => now.saturating_sub(7 * 86_400),
            "30d" => now.saturating_sub(30 * 86_400),
            _ => 0,
        };
        let acc = self.liked_account_key();

        let mut total_listen_secs = 0u64;
        let mut total_plays = 0u32;
        let mut unique_tracks = HashSet::<String>::new();
        let mut unique_artists = HashSet::<String>::new();
        let mut bpm_sum = 0.0f64;
        let mut bpm_count = 0u32;
        let mut hourly_activity = [0u32; 24];

        // key: lowercased artist -> (display_name, play_count, listen_secs, artwork_url)
        let mut artist_map: HashMap<String, (String, u32, u64, String)> = HashMap::new();
        // key: track_id -> TrackStat
        let mut track_map: HashMap<String, TrackStat> = HashMap::new();

        if let Ok(conn) = self.db.lock()
            && let Ok(mut stmt) = conn.prepare(
                "SELECT track_id, title, artist, album, artwork_url, duration_secs, listen_secs, bpm,
                        CAST(strftime('%H', played_at, 'unixepoch', 'localtime') AS INTEGER)
                 FROM play_history
                 WHERE account_id = ?1 AND played_at >= ?2
                 ORDER BY played_at DESC",
            )
            && let Ok(rows) = stmt.query_map(params![acc, cutoff], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?.max(0) as u32,
                    r.get::<_, i64>(6)?.max(0) as u64,
                    r.get::<_, f64>(7)? as f32,
                    r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                ))
            })
        {
            for (tid, title, artist, album, art, dur, lsecs, bpm, hour) in rows.flatten() {
                total_plays = total_plays.saturating_add(1);
                total_listen_secs = total_listen_secs.saturating_add(lsecs);
                unique_tracks.insert(tid.clone());
                if (0..24).contains(&hour) {
                    hourly_activity[hour as usize] = hourly_activity[hour as usize].saturating_add(1);
                }
                if bpm >= 45.0 {
                    bpm_sum += f64::from(bpm);
                    bpm_count += 1;
                }

                let artist_clean = artist.trim();
                if !artist_clean.is_empty() {
                    let akey = artist_clean.to_lowercase();
                    unique_artists.insert(akey.clone());
                    let entry = artist_map
                        .entry(akey)
                        .or_insert_with(|| (artist_clean.to_string(), 0, 0, art.clone()));
                    entry.1 = entry.1.saturating_add(1);
                    entry.2 = entry.2.saturating_add(lsecs);
                    if entry.3.is_empty() && !art.is_empty() {
                        entry.3 = art.clone();
                    }
                }

                let t_entry = track_map.entry(tid.clone()).or_insert_with(|| TrackStat {
                    track_id: tid,
                    title,
                    artist,
                    album,
                    artwork_url: art.clone(),
                    duration_secs: dur,
                    play_count: 0,
                    listen_secs: 0,
                });
                t_entry.play_count = t_entry.play_count.saturating_add(1);
                t_entry.listen_secs = t_entry.listen_secs.saturating_add(lsecs);
                if t_entry.artwork_url.is_empty() && !art.is_empty() {
                    t_entry.artwork_url = art;
                }
            }
        }

        let mut top_artists: Vec<ArtistStat> = artist_map
            .into_values()
            .map(|(artist, play_count, listen_secs, artwork_url)| ArtistStat {
                artist,
                play_count,
                listen_secs,
                artwork_url,
            })
            .collect();
        top_artists.sort_by(|a, b| {
            b.play_count
                .cmp(&a.play_count)
                .then_with(|| b.listen_secs.cmp(&a.listen_secs))
        });
        top_artists.truncate(10);

        let mut top_tracks: Vec<TrackStat> = track_map.into_values().collect();
        top_tracks.sort_by(|a, b| {
            b.play_count
                .cmp(&a.play_count)
                .then_with(|| b.listen_secs.cmp(&a.listen_secs))
        });
        top_tracks.truncate(10);

        let avg_bpm = if bpm_count > 0 {
            ((bpm_sum / f64::from(bpm_count)) * 10.0).round() as f32 / 10.0
        } else {
            0.0
        };

        ListeningStats {
            range: norm_range.to_string(),
            total_listen_secs,
            total_plays,
            unique_tracks: unique_tracks.len() as u32,
            unique_artists: unique_artists.len() as u32,
            avg_bpm,
            top_artists,
            top_tracks,
            hourly_activity,
        }
    }

    pub fn push_recent_queue(&self, title: String, tracks: Vec<Track>, queue_index: usize) {
        if tracks.is_empty() {
            return;
        }
        let key = format!("{}:recent_queues", self.account_ns());
        let mut list: Vec<RecentQueueSnapshot> = self.get_json(&key).unwrap_or_default();
        let new_sig: Vec<&str> = tracks.iter().take(6).map(|t| t.id.as_str()).collect();
        list.retain(|q| {
            let sig: Vec<&str> = q.tracks.iter().take(6).map(|t| t.id.as_str()).collect();
            sig != new_sig
        });
        let capped_tracks: Vec<Track> = tracks.into_iter().take(120).collect();
        let safe_idx = queue_index.min(capped_tracks.len().saturating_sub(1));
        list.insert(
            0,
            RecentQueueSnapshot {
                saved_at: unix_now(),
                title,
                tracks: capped_tracks,
                queue_index: safe_idx,
            },
        );
        list.truncate(3);
        self.set_json(&key, &list);
    }

    pub fn load_recent_queues(&self) -> Vec<RecentQueueSnapshot> {
        let key = format!("{}:recent_queues", self.account_ns());
        self.get_json(&key).unwrap_or_default()
    }

    // ── Global Instant Local Library Search (< 10 ms, Zero Network I/O) ───────────────────

    pub fn search_local_library(&self, query: &str) -> LocalSearchResults {
        let q = query.trim();
        let tokens: Vec<String> = q
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.is_empty() {
            return LocalSearchResults {
                query: q.to_string(),
                ..Default::default()
            };
        }
        let matches_all = |hay: &str| {
            let low = hay.to_lowercase();
            tokens.iter().all(|tok| low.contains(tok))
        };

        let liked_set = self.liked_track_set();
        let mut seen_tracks = HashSet::<String>::new();
        let mut tracks = Vec::<Track>::new();
        let mut playlists = Vec::<PlaylistSummary>::new();
        let mut albums = Vec::<AlbumSummary>::new();
        let mut artists = Vec::<ArtistSummary>::new();

        if let Some(lib) = self.load_cached_library() {
            for p in lib.playlists {
                if !crate::ytm::is_system_liked_playlist(&p.id, &p.title)
                    && matches_all(&format!("{} {}", p.title, p.subtitle))
                {
                    playlists.push(p);
                    if playlists.len() >= 16 {
                        break;
                    }
                }
            }
            for a in lib.albums {
                if matches_all(&format!("{} {}", a.title, a.artist)) {
                    albums.push(a);
                    if albums.len() >= 16 {
                        break;
                    }
                }
            }
            for a in lib.artists {
                if matches_all(&a.name) {
                    artists.push(a);
                    if artists.len() >= 16 {
                        break;
                    }
                }
            }
            for mut t in lib.liked_tracks.into_iter().chain(lib.history) {
                if seen_tracks.contains(&t.id) {
                    continue;
                }
                let hay = format!(
                    "{} {} {}",
                    t.title,
                    t.artist,
                    t.album.as_deref().unwrap_or("")
                );
                if matches_all(&hay) {
                    t.is_liked = t.is_liked || liked_set.contains(&t.id);
                    seen_tracks.insert(t.id.clone());
                    tracks.push(t);
                    if tracks.len() >= 60 {
                        break;
                    }
                }
            }
        }

        // Scan cached playlist track lists for active account
        if tracks.len() < 60 {
            let pl_prefix = format!("{}:playlist_v2:%", self.account_ns());
            let payloads: Vec<String> = self
                .db
                .lock()
                .ok()
                .and_then(|conn| {
                    let mut stmt = conn
                        .prepare("SELECT payload FROM kv_cache WHERE key LIKE ?1 LIMIT 60")
                        .ok()?;
                    let rows = stmt
                        .query_map(params![pl_prefix], |r| r.get::<_, String>(0))
                        .ok()?;
                    Some(rows.flatten().collect())
                })
                .unwrap_or_default();

            'outer: for payload in payloads {
                let Ok(detail) = serde_json::from_str::<CollectionDetail>(&payload) else {
                    continue;
                };
                for mut t in detail.tracks {
                    if seen_tracks.contains(&t.id) {
                        continue;
                    }
                    let hay = format!(
                        "{} {} {} {}",
                        t.title,
                        t.artist,
                        t.album.as_deref().unwrap_or(""),
                        detail.title
                    );
                    if matches_all(&hay) {
                        t.is_liked = t.is_liked || liked_set.contains(&t.id);
                        seen_tracks.insert(t.id.clone());
                        tracks.push(t);
                        if tracks.len() >= 60 {
                            break 'outer;
                        }
                    }
                }
            }
        }

        // Scan local play_history
        if tracks.len() < 60 {
            for h in self.get_play_history(120, Some(q)) {
                if seen_tracks.insert(h.track_id.clone()) {
                    tracks.push(Track {
                        id: h.track_id.clone(),
                        title: h.title,
                        artist: h.artist,
                        artist_id: None,
                        album: (!h.album.is_empty()).then_some(h.album),
                        album_id: None,
                        duration_secs: h.duration_secs,
                        artwork_url: h.artwork_url,
                        is_liked: liked_set.contains(&h.track_id),
                        ambient_rgb: default_ambient_rgb(),
                        ambient_palette: default_ambient_palette(),
                        set_video_id: None,
                        bpm: (h.bpm >= 45.0).then_some(h.bpm),
                        camelot_key: None,
                        gain_db: None,
                    });
                    if tracks.len() >= 60 {
                        break;
                    }
                }
            }
        }

        LocalSearchResults {
            query: q.to_string(),
            tracks,
            playlists,
            albums,
            artists,
        }
    }

    // ── Smart Dynamic Playlists (Evaluated Purely Against Local SQLite Data) ──────────────

    pub fn default_smart_playlists() -> Vec<SmartPlaylistDef> {
        vec![
            SmartPlaylistDef {
                id: "smart:heavy_rotation".to_string(),
                name: "Heavy Rotation".to_string(),
                description: "Tracks you've played 3 or more times, ranked by plays".to_string(),
                rule: SmartPlaylistRule {
                    min_play_count: Some(3),
                    sort_by: "most_played".to_string(),
                    ..Default::default()
                },
            },
            SmartPlaylistDef {
                id: "smart:high_energy".to_string(),
                name: "High Energy (125+ BPM)".to_string(),
                description: "Up-tempo tracks at 125 BPM or faster".to_string(),
                rule: SmartPlaylistRule {
                    min_bpm: Some(125.0),
                    sort_by: "bpm_desc".to_string(),
                    ..Default::default()
                },
            },
            SmartPlaylistDef {
                id: "smart:late_night_chill".to_string(),
                name: "Late Night Chill (<= 98 BPM)".to_string(),
                description: "Laid-back tracks at 98 BPM or slower".to_string(),
                rule: SmartPlaylistRule {
                    max_bpm: Some(98.0),
                    sort_by: "bpm_asc".to_string(),
                    ..Default::default()
                },
            },
        ]
    }

    pub fn list_smart_playlists(&self) -> Vec<SmartPlaylistDef> {
        let key = format!("{}:smart_playlists", self.account_ns());
        if let Some(saved) = self.get_json::<Vec<SmartPlaylistDef>>(&key) {
            return saved;
        }
        let defaults = Self::default_smart_playlists();
        self.set_json(&key, &defaults);
        defaults
    }

    pub fn save_smart_playlist(&self, mut def: SmartPlaylistDef) -> Vec<SmartPlaylistDef> {
        let key = format!("{}:smart_playlists", self.account_ns());
        def.name = def.name.trim().to_string();
        if def.name.is_empty() {
            def.name = "Smart Playlist".to_string();
        }
        if def.id.trim().is_empty() {
            def.id = format!("smart:{}", unix_now_millis());
        } else if !def.id.starts_with("smart:") {
            def.id = format!("smart:{}", def.id.trim());
        }
        let mut list = self.list_smart_playlists();
        if let Some(existing) = list.iter_mut().find(|p| p.id == def.id) {
            *existing = def;
        } else {
            list.push(def);
        }
        self.set_json(&key, &list);
        list
    }

    pub fn delete_smart_playlist(&self, id: &str) -> Vec<SmartPlaylistDef> {
        let key = format!("{}:smart_playlists", self.account_ns());
        let mut list = self.list_smart_playlists();
        list.retain(|p| p.id != id);
        self.set_json(&key, &list);
        list
    }

    pub fn evaluate_smart_playlist(&self, id: &str) -> Option<CollectionDetail> {
        let def = self
            .list_smart_playlists()
            .into_iter()
            .find(|p| p.id == id)?;
        let liked_set = self.liked_track_set();

        // Collect play counts & last played timestamps per track_id from play_history
        let mut play_meta: HashMap<String, (u32, i64, f32)> = HashMap::new();
        let history_rows = self.get_play_history(500, None);
        for h in &history_rows {
            let entry = play_meta
                .entry(h.track_id.clone())
                .or_insert((0, h.played_at, 0.0));
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.max(h.played_at);
            if entry.2 < 45.0 && h.bpm >= 45.0 {
                entry.2 = h.bpm;
            }
        }

        // Gather all unique local tracks across Library, cached playlists, and play_history
        let mut track_pool: HashMap<String, Track> = HashMap::new();
        if let Some(lib) = self.load_cached_library() {
            for t in lib.liked_tracks.into_iter().chain(lib.history) {
                track_pool.entry(t.id.clone()).or_insert(t);
            }
        }
        let pl_prefix = format!("{}:playlist_v2:%", self.account_ns());
        let payloads: Vec<String> = self
            .db
            .lock()
            .ok()
            .and_then(|conn| {
                let mut stmt = conn
                    .prepare("SELECT payload FROM kv_cache WHERE key LIKE ?1 LIMIT 60")
                    .ok()?;
                let rows = stmt
                    .query_map(params![pl_prefix], |r| r.get::<_, String>(0))
                    .ok()?;
                Some(rows.flatten().collect())
            })
            .unwrap_or_default();
        for payload in payloads {
            if let Ok(detail) = serde_json::from_str::<CollectionDetail>(&payload) {
                for t in detail.tracks {
                    track_pool.entry(t.id.clone()).or_insert(t);
                }
            }
        }
        for h in history_rows {
            track_pool.entry(h.track_id.clone()).or_insert_with(|| Track {
                id: h.track_id.clone(),
                title: h.title,
                artist: h.artist,
                artist_id: None,
                album: (!h.album.is_empty()).then_some(h.album),
                album_id: None,
                duration_secs: h.duration_secs,
                artwork_url: h.artwork_url,
                is_liked: liked_set.contains(&h.track_id),
                ambient_rgb: default_ambient_rgb(),
                ambient_palette: default_ambient_palette(),
                set_video_id: None,
                bpm: (h.bpm >= 45.0).then_some(h.bpm),
                camelot_key: None,
                gain_db: None,
            });
        }

        // Batch-load cached audio features (`features_v2:*`) for fast BPM filtering
        let mut feature_map: HashMap<String, TrackAudioFeatures> = HashMap::new();
        if let Ok(conn) = self.db.lock()
            && let Ok(mut stmt) = conn
                .prepare("SELECT payload FROM kv_cache WHERE key LIKE 'features_v2:%'")
            && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
        {
            for payload in rows.flatten() {
                if let Ok(feat) = serde_json::from_str::<TrackAudioFeatures>(&payload)
                    && !feat.video_id.is_empty()
                {
                    feature_map.insert(feat.video_id.clone(), feat);
                }
            }
        }

        let rule = &def.rule;
        let query_tokens: Vec<String> = rule
            .text_query
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(|s| s.to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let mut matched: Vec<(Track, u32, i64)> = Vec::new();
        for (_, mut track) in track_pool {
            track.is_liked = track.is_liked || liked_set.contains(&track.id);
            if let Some(feat) = feature_map.get(&track.id) {
                if track.bpm.unwrap_or(0.0) < 45.0 && feat.bpm >= 45.0 {
                    track.bpm = Some(feat.bpm);
                }
                if track.camelot_key.is_none() && feat.camelot_key.is_some() {
                    track.camelot_key = feat.camelot_key.clone();
                }
                if track.gain_db.is_none() && feat.gain_db.is_some() {
                    track.gain_db = feat.gain_db;
                }
            }
            let (plays, last_played, hist_bpm) =
                play_meta.get(&track.id).copied().unwrap_or((0, 0, 0.0));
            if track.bpm.unwrap_or(0.0) < 45.0 && hist_bpm >= 45.0 {
                track.bpm = Some(hist_bpm);
            }

            if rule.liked_only && !track.is_liked {
                continue;
            }
            if let Some(min_plays) = rule.min_play_count
                && plays < min_plays
            {
                continue;
            }
            if let Some(min_bpm) = rule.min_bpm {
                let Some(b) = track.bpm.filter(|&v| v >= 45.0) else {
                    continue;
                };
                if b < min_bpm {
                    continue;
                }
            }
            if let Some(max_bpm) = rule.max_bpm {
                let Some(b) = track.bpm.filter(|&v| v >= 45.0) else {
                    continue;
                };
                if b > max_bpm {
                    continue;
                }
            }
            if let Some(min_dur) = rule.min_duration_secs
                && track.duration_secs < min_dur
            {
                continue;
            }
            if let Some(max_dur) = rule.max_duration_secs
                && (track.duration_secs == 0 || track.duration_secs > max_dur)
            {
                continue;
            }
            if !query_tokens.is_empty() {
                let hay = format!(
                    "{} {} {}",
                    track.title.to_lowercase(),
                    track.artist.to_lowercase(),
                    track.album.as_deref().unwrap_or("").to_lowercase()
                );
                if !query_tokens.iter().all(|tok| hay.contains(tok)) {
                    continue;
                }
            }

            matched.push((track, plays, last_played));
        }

        match rule.sort_by.trim().to_ascii_lowercase().as_str() {
            "most_played" => matched.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase()))
            }),
            "bpm_asc" => matched.sort_by(|a, b| {
                a.0.bpm
                    .unwrap_or(999.0)
                    .total_cmp(&b.0.bpm.unwrap_or(999.0))
                    .then_with(|| b.1.cmp(&a.1))
            }),
            "bpm_desc" => matched.sort_by(|a, b| {
                b.0.bpm
                    .unwrap_or(0.0)
                    .total_cmp(&a.0.bpm.unwrap_or(0.0))
                    .then_with(|| b.1.cmp(&a.1))
            }),
            "title" => matched.sort_by_key(|a| a.0.title.to_lowercase()),
            _ => matched.sort_by(|a, b| {
                b.2.cmp(&a.2)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase()))
            }),
        }

        let tracks: Vec<Track> = matched.into_iter().map(|(t, _, _)| t).collect();
        let artwork_url = tracks
            .first()
            .map(|t| t.artwork_url.clone())
            .unwrap_or_default();
        let subtitle = if def.description.is_empty() {
            format!("Smart Playlist · {} songs", tracks.len())
        } else {
            format!("Smart Playlist · {}", def.description)
        };

        Some(CollectionDetail {
            id: def.id,
            kind: "playlist".to_string(),
            title: def.name,
            subtitle,
            description: (!def.description.is_empty()).then_some(def.description),
            artwork_url,
            tracks,
            albums: Vec::new(),
            playlists: Vec::new(),
            related_artists: Vec::new(),
            tracks_playlist_id: None,
            radio_id: None,
            next_continuation: None,
            is_owned: false,
        })
    }

    pub fn load_daily_mixes(&self, date_key: &str) -> Option<Vec<DailyMix>> {
        let key = format!("{}:daily_mixes_v1:{date_key}", self.account_ns());
        self.get_json(&key)
    }

    pub fn save_daily_mixes(&self, date_key: &str, mixes: &[DailyMix]) {
        let ns = self.account_ns();
        let active_key = format!("{ns}:daily_mixes_v1:{date_key}");
        self.set_json(&active_key, &mixes);
        // Prune previous days' daily mix bundles & local mix playlists for this account cleanly.
        if let Ok(conn) = self.db.lock() {
            let mix_like = format!("{ns}:daily_mixes_v1:%");
            let _ = conn.execute(
                "DELETE FROM kv_cache WHERE key LIKE ?1 AND key != ?2",
                params![mix_like, active_key],
            );
            let pl_like = format!("{ns}:playlist_v2:daily_mix:%");
            let today_pl_prefix = format!("{ns}:playlist_v2:daily_mix:{date_key}:%");
            let _ = conn.execute(
                "DELETE FROM kv_cache WHERE key LIKE ?1 AND key NOT LIKE ?2",
                params![pl_like, today_pl_prefix],
            );
        }
    }

    pub fn cache_add_playlist_summary(&self, summary: &PlaylistSummary) {
        if let Some(mut lib) = self.load_cached_library() {
            lib.playlists.retain(|p| p.id != summary.id);
            lib.playlists.insert(0, summary.clone());
            self.save_library(&lib);
        }
    }

    pub fn cache_add_track_to_playlist(&self, clean_id: &str, track: &Track) {
        let mut new_count: Option<u64> = None;
        if let Some(mut detail) = self.load_cached_playlist(clean_id) {
            detail.tracks.push(track.clone());
            if detail.artwork_url.is_empty() && !track.artwork_url.is_empty() {
                detail.artwork_url = track.artwork_url.clone();
            }
            new_count = Some(detail.tracks.len() as u64);
            self.save_playlist(clean_id, &detail);
        }
        if let Some(mut lib) = self.load_cached_library() {
            if let Some(pl) = lib.playlists.iter_mut().find(|p| p.id == clean_id) {
                let c = new_count.unwrap_or_else(|| pl.track_count.unwrap_or(0) + 1);
                pl.track_count = Some(c);
                if pl.artwork_url.is_empty() && !track.artwork_url.is_empty() {
                    pl.artwork_url = track.artwork_url.clone();
                }
            }
            self.save_library(&lib);
        }
    }

    pub fn cache_remove_track_from_playlist(
        &self,
        clean_id: &str,
        video_id: &str,
        set_video_id: Option<&str>,
    ) {
        let mut new_count: Option<u64> = None;
        if let Some(mut detail) = self.load_cached_playlist(clean_id) {
            if let Some(svid) = set_video_id {
                if let Some(pos) = detail
                    .tracks
                    .iter()
                    .position(|t| t.set_video_id.as_deref() == Some(svid))
                {
                    detail.tracks.remove(pos);
                } else if let Some(pos) = detail.tracks.iter().position(|t| t.id == video_id) {
                    detail.tracks.remove(pos);
                }
            } else if let Some(pos) = detail.tracks.iter().position(|t| t.id == video_id) {
                detail.tracks.remove(pos);
            }
            new_count = Some(detail.tracks.len() as u64);
            self.save_playlist(clean_id, &detail);
        }
        if let Some(mut lib) = self.load_cached_library() {
            if let Some(pl) = lib.playlists.iter_mut().find(|p| p.id == clean_id) {
                let c = new_count.unwrap_or_else(|| pl.track_count.unwrap_or(1).saturating_sub(1));
                pl.track_count = Some(c);
            }
            self.save_library(&lib);
        }
    }

    pub fn cache_rename_playlist(&self, clean_id: &str, new_title: &str) {
        if let Some(mut detail) = self.load_cached_playlist(clean_id) {
            detail.title = new_title.to_string();
            self.save_playlist(clean_id, &detail);
        }
        if let Some(mut lib) = self.load_cached_library() {
            if let Some(pl) = lib.playlists.iter_mut().find(|p| p.id == clean_id) {
                pl.title = new_title.to_string();
            }
            self.save_library(&lib);
        }
    }

    pub fn cache_delete_playlist(&self, clean_id: &str) {
        let ns = self.account_ns();
        self.remove_key(&format!("{ns}:playlist_v2:{clean_id}"));
        self.remove_key(&format!("playlist_v2:{clean_id}"));
        self.remove_key(&format!("playlist:{clean_id}"));
        if let Some(mut lib) = self.load_cached_library() {
            lib.playlists.retain(|p| p.id != clean_id);
            self.save_library(&lib);
        }
    }

    /// Removes all cached private feeds, playlists, Daily Mixes, and liked tracks for a specific account ID.
    pub fn clear_account_cache(&self, account_id: &str) {
        let clean = account_id.trim();
        if clean.is_empty() {
            return;
        }
        let prefix = format!("acc:{clean}:%");
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute("DELETE FROM kv_cache WHERE key LIKE ?1", params![prefix]);
            let _ = conn.execute(
                "DELETE FROM liked_tracks_v2 WHERE account_id = ?1",
                params![clean],
            );
        }
    }

    pub fn clear_user_private_cache(&self) {
        let ns = self.account_ns();
        let acc_key = self.liked_account_key();
        let prefix = format!("{ns}:%");
        self.remove_key("library_feed");
        self.remove_key("home_feed");
        self.remove_key("home_feed_v2");
        self.remove_key("home_feed_v3");
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "DELETE FROM kv_cache WHERE key LIKE ?1 OR key LIKE 'playlist_v2:%' OR key LIKE 'playlist:%' OR key LIKE 'daily_mixes_v1:%'",
                params![prefix],
            );
            let _ = conn.execute(
                "DELETE FROM liked_tracks_v2 WHERE account_id = ?1",
                params![acc_key],
            );
        }
    }

    /// Computes live disk usage across SQLite cache, bounded artwork cache, and WebView2 cache.
    pub fn cache_stats(&self) -> CacheStats {
        let limit_gb = sanitize_cache_limit_gb(self.load_settings().cache_limit_gb);
        let db_bytes = file_len(&self.db_path)
            .saturating_add(file_len(&PathBuf::from(format!("{}-wal", self.db_path.display()))))
            .saturating_add(file_len(&PathBuf::from(format!("{}-shm", self.db_path.display()))));
        let (art_bytes, art_files) = dir_size_and_count(&self.art_dir);
        let wv_default = self.base_dir.join("webview-main").join("EBWebView").join("Default");
        let (wv_cache, _) = dir_size_and_count(&wv_default.join("Cache"));
        let (wv_code, _) = dir_size_and_count(&wv_default.join("Code Cache"));
        let (wv_gpu, _) = dir_size_and_count(&wv_default.join("GPUCache"));
        let webview_cache_bytes = wv_cache.saturating_add(wv_code).saturating_add(wv_gpu);
        let total_bytes = db_bytes
            .saturating_add(art_bytes)
            .saturating_add(webview_cache_bytes);

        CacheStats {
            total_bytes,
            db_bytes,
            art_bytes,
            webview_cache_bytes,
            limit_gb,
            art_files,
        }
    }

    /// Proactive 90% -> 75% LRU pruning enforcing the user's configured `1 / 2 / 3 / 5 GB` cache cap
    /// across artwork files, cached lyrics (`lyrics_v*`), and SQLite `kv_cache` / metadata entries
    /// (strictly preserving settings, playback session, custom `.lrc` lyrics, and user playlists).
    pub fn prune_storage_to_limit(&self) {
        let limit_gb = sanitize_cache_limit_gb(self.load_settings().cache_limit_gb);
        let cap_bytes = u64::from(limit_gb) * 1024 * 1024 * 1024;
        let high_watermark = cap_bytes.saturating_mul(9) / 10; // 90% trigger
        let low_watermark = cap_bytes.saturating_mul(3) / 4; // 75% target
        // Allocate up to 40% of cap (bounded safely to <= 1.5 GB) for disk artwork LRU.
        let art_cap_bytes = (cap_bytes / 5 * 2).min(1536 * 1024 * 1024);
        prune_disk_art_cache(&self.art_dir, art_cap_bytes);

        let stats = self.cache_stats();
        if stats.total_bytes >= high_watermark {
            // 1. Evict oldest-accessed artwork down to <= 33% of the 75% target first.
            let target_art_bytes = (low_watermark / 3).min(1024 * 1024 * 1024);
            prune_disk_art_cache(&self.art_dir, target_art_bytes);

            // 2. Evict oldest non-essential SQLite kv_cache entries (including cached lyrics_v* and
            //    stale metadata feeds, preserving custom user lyrics & settings) in LRU batches until <= 75%.
            for _ in 0..4 {
                if self.cache_stats().total_bytes <= low_watermark {
                    break;
                }
                let deleted = if let Ok(conn) = self.db.lock() {
                    let n = conn
                        .execute(
                            "DELETE FROM kv_cache
                             WHERE rowid IN (
                                 SELECT rowid FROM kv_cache
                                 WHERE key NOT IN ('app_settings', 'playback_session', 'midi_config_v1', 'loudness_norm_default_v2')
                                   AND key NOT LIKE 'daily_mixes_v1:%'
                                   AND key NOT LIKE 'lyrics_custom:%'
                                   AND key NOT LIKE 'custom_lrc:%'
                                   AND key NOT LIKE 'custom_lrc_canon_v1:%'
                                   AND key NOT LIKE '%:smart_playlists'
                                   AND key NOT LIKE '%:recent_queues'
                                 ORDER BY updated_at ASC
                                 LIMIT 400
                             )",
                            [],
                        )
                        .unwrap_or(0);
                    if n == 0 {
                        // Also trim oldest cached color/palette metadata rows if kv_cache is clean
                        let _ = conn.execute(
                            "DELETE FROM color_cache WHERE rowid IN (SELECT rowid FROM color_cache ORDER BY rowid ASC LIMIT 300)",
                            [],
                        );
                        let _ = conn.execute(
                            "DELETE FROM palette_cache_v3 WHERE rowid IN (SELECT rowid FROM palette_cache_v3 ORDER BY rowid ASC LIMIT 300)",
                            [],
                        );
                    }
                    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                    n
                } else {
                    0
                };
                if deleted == 0 {
                    break;
                }
            }
        }
    }

    /// Clears all local cached artwork, lyrics, features, segments, palettes, and catalog feeds
    /// while preserving user settings, Google auth session, liked IDs, and the current playback queue.
    pub fn clear_cache(&self) -> CacheStats {
        if let Ok(mut lru) = self.art_lru.lock() {
            lru.clear();
        }
        if let Ok(entries) = fs::read_dir(&self.art_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "DELETE FROM kv_cache
                 WHERE key NOT IN ('app_settings', 'playback_session', 'midi_config_v1')
                   AND key NOT LIKE '%:smart_playlists'
                   AND key NOT LIKE '%:recent_queues'",
                [],
            );
            let _ = conn.execute("DELETE FROM color_cache", []);
            let _ = conn.execute("DELETE FROM palette_cache_v3", []);
            let _ = conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
        }
        self.cache_stats()
    }

    pub fn set_liked_track(&self, track_id: &str, liked: bool) {
        let acc = self.liked_account_key();
        if let Ok(conn) = self.db.lock() {
            if liked {
                let _ = conn.execute(
                    "INSERT OR REPLACE INTO liked_tracks_v2 (account_id, track_id, updated_at) VALUES (?1, ?2, ?3)",
                    params![acc, track_id, unix_now()],
                );
            } else {
                let _ = conn.execute(
                    "DELETE FROM liked_tracks_v2 WHERE account_id = ?1 AND track_id = ?2",
                    params![acc, track_id],
                );
            }
        }
    }

    pub fn replace_liked_tracks(&self, ids: &[String]) {
        let acc = self.liked_account_key();
        if let Ok(mut conn) = self.db.lock()
            && let Ok(tx) = conn.transaction()
        {
            let _ = tx.execute(
                "DELETE FROM liked_tracks_v2 WHERE account_id = ?1",
                params![&acc],
            );
            let now = unix_now();
            for id in ids {
                let _ = tx.execute(
                    "INSERT OR IGNORE INTO liked_tracks_v2 (account_id, track_id, updated_at) VALUES (?1, ?2, ?3)",
                    params![&acc, id, now],
                );
            }
            let _ = tx.commit();
        }
    }

    pub fn liked_track_set(&self) -> HashSet<String> {
        let acc = self.liked_account_key();
        let mut out = HashSet::new();
        if let Ok(conn) = self.db.lock()
            && let Ok(mut stmt) = conn.prepare("SELECT track_id FROM liked_tracks_v2 WHERE account_id = ?1")
            && let Ok(rows) = stmt.query_map(params![acc], |r| r.get::<_, String>(0))
        {
            for id in rows.flatten() {
                out.insert(id);
            }
        }
        out
    }

    pub fn art_lru_len(&self) -> usize {
        self.art_lru.lock().map(|l| l.len()).unwrap_or(0)
    }

    /// Looks up or asynchronously extracts a dominant ambient RGB color for an artwork URL.
    pub async fn get_or_extract_ambient_rgb(&self, url: &str) -> [u8; 3] {
        self.get_or_extract_ambient_palette(url).await[0]
    }

    /// Looks up or asynchronously extracts a harmonious 3-color palette
    /// (`[dominant, vibrant_accent, deep_tone]`) from a track's artwork in one single pass
    /// (zero extra HTTP requests!), cached in RAM LRU + SQLite `palette_cache` + bounded disk cache.
    pub async fn get_or_extract_ambient_palette(&self, url: &str) -> [[u8; 3]; 3] {
        if url.is_empty() {
            return default_ambient_palette();
        }

        if let Ok(mut lru) = self.art_lru.lock()
            && let Some(entry) = lru.get(url)
        {
            return entry.ambient_palette;
        }

        if let Ok(conn) = self.db.lock()
            && let Ok(Some(pal)) = conn
                .query_row(
                    "SELECT r0, g0, b0, r1, g1, b1, r2, g2, b2 FROM palette_cache_v3 WHERE url = ?1",
                    params![url],
                    |row| {
                        Ok([
                            [row.get::<_, u8>(0)?, row.get::<_, u8>(1)?, row.get::<_, u8>(2)?],
                            [row.get::<_, u8>(3)?, row.get::<_, u8>(4)?, row.get::<_, u8>(5)?],
                            [row.get::<_, u8>(6)?, row.get::<_, u8>(7)?, row.get::<_, u8>(8)?],
                        ])
                    },
                )
                .optional()
        {
            if let Ok(mut lru) = self.art_lru.lock() {
                lru.put(
                    url.to_string(),
                    CoverArtEntry {
                        ambient_rgb: pal[0],
                        ambient_palette: pal,
                        data_url: None,
                    },
                );
            }
            return pal;
        }

        let fetch_url = crate::ytm::compact_artwork_url_for_color(url);
        let cache_file = self.art_dir.join(format!("{:016x}.img", fnv1a64(url.as_bytes())));
        let cache_file_read = cache_file.clone();
        let disk_bytes = tokio::task::spawn_blocking(move || fs::read(&cache_file_read).ok())
            .await
            .ok()
            .flatten();

        let (bytes, from_network) = if let Some(b) = disk_bytes {
            (Some(b), false)
        } else {
            match self.http_client().get(&fetch_url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(b) if b.len() <= 2 * 1024 * 1024 => (Some(b.to_vec()), true),
                    _ => (None, false),
                },
                Err(err) => {
                    debug!(?err, url, "Artwork fetch failed for ambient palette extraction");
                    (None, false)
                }
                _ => (None, false),
            }
        };

        let art_dir_bg = self.art_dir.clone();
        let limit_gb = sanitize_cache_limit_gb(self.load_settings().cache_limit_gb);
        let art_cap_bytes = (u64::from(limit_gb) * 1024 * 1024 * 1024 / 5 * 2).min(1536 * 1024 * 1024);
        let palette = if let Some(raw_bytes) = bytes {
            tokio::task::spawn_blocking(move || {
                if from_network {
                    let _ = fs::write(&cache_file, &raw_bytes);
                    prune_disk_art_cache(&art_dir_bg, art_cap_bytes);
                }
                extract_ambient_palette_from_bytes(&raw_bytes)
                    .unwrap_or_else(default_ambient_palette)
            })
            .await
            .unwrap_or_else(|_| default_ambient_palette())
        } else {
            default_ambient_palette()
        };

        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO color_cache (url, r, g, b) VALUES (?1, ?2, ?3, ?4)",
                params![url, palette[0][0], palette[0][1], palette[0][2]],
            );
            let _ = conn.execute(
                "INSERT OR REPLACE INTO palette_cache_v3 (url, r0, g0, b0, r1, g1, b1, r2, g2, b2)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    url,
                    palette[0][0],
                    palette[0][1],
                    palette[0][2],
                    palette[1][0],
                    palette[1][1],
                    palette[1][2],
                    palette[2][0],
                    palette[2][1],
                    palette[2][2]
                ],
            );
        }

        if let Ok(mut lru) = self.art_lru.lock() {
            lru.put(
                url.to_string(),
                CoverArtEntry {
                    ambient_rgb: palette[0],
                    ambient_palette: palette,
                    data_url: None,
                },
            );
        }

        palette
    }
}

fn sanitize_css_token(raw: &str, max_len: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("url(") || lower.contains("expression(") || lower.contains("javascript:") {
        return None;
    }
    if trimmed.chars().any(|c| {
        c.is_control() || matches!(c, ';' | '{' | '}' | '<' | '>' | '\\')
    }) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Parses optional user `theme.toml` CSS variable overrides safely, falling back cleanly on
/// syntax errors or unsafe values.
pub fn parse_custom_theme_toml(raw: &str) -> CustomThemeOverrides {
    let Ok(val) = toml::from_str::<toml::Value>(raw) else {
        return CustomThemeOverrides::default();
    };
    let Some(tbl) = val.as_table() else {
        return CustomThemeOverrides::default();
    };
    let get_str = |keys: &[&str], max_len: usize| -> Option<String> {
        keys.iter().find_map(|k| {
            tbl.get(*k)
                .and_then(toml::Value::as_str)
                .and_then(|s| sanitize_css_token(s, max_len))
        })
    };
    let get_rad = |keys: &[&str]| -> Option<u32> {
        keys.iter().find_map(|k| {
            tbl.get(*k).and_then(|v| {
                v.as_integer()
                    .or_else(|| v.as_float().map(|f| f.round() as i64))
                    .map(|i| i.clamp(0, 28) as u32)
            })
        })
    };
    let glass_opacity = tbl.get("glass_opacity").and_then(|v| {
        v.as_float()
            .or_else(|| v.as_integer().map(|i| i as f64))
            .map(|f| (f as f32).clamp(0.35, 0.98))
    });
    let base_rad = get_rad(&["border_radius"]);
    CustomThemeOverrides {
        accent: get_str(&["accent", "accent_color"], 48),
        bg: get_str(&["bg", "bg_primary"], 48),
        surface: get_str(&["surface", "bg_secondary"], 48),
        glass_opacity,
        radius_sm: get_rad(&["radius_sm"]).or_else(|| base_rad.map(|r| r.saturating_sub(4))),
        radius_md: get_rad(&["radius_md"]).or(base_rad),
        radius_lg: get_rad(&["radius_lg"]).or_else(|| base_rad.map(|r| (r + 4).min(28))),
        font_family: get_str(&["font_family"], 120),
        file_path: String::new(),
        exists: true,
    }
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn dir_size_and_count(root: &Path) -> (u64, usize) {
    if !root.exists() {
        return (0, 0);
    }
    let mut bytes = 0u64;
    let mut files = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
                files += 1;
            } else if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    (bytes, files)
}

fn prune_disk_art_cache(art_dir: &Path, max_bytes: u64) {
    let Ok(entries) = fs::read_dir(art_dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            let len = meta.len();
            total += len;
            let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
            files.push((entry.path(), len, mtime));
        }
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|f| f.2);
    let target = max_bytes * 3 / 4;
    for (path, len, _) in files {
        if total <= target {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        } else {
            warn!(?path, "Failed pruning old art cache file");
        }
    }
}

/// Extracts a vivid, dark-theme-friendly dominant ambient RGB from encoded image bytes.
pub fn extract_ambient_rgb_from_bytes(bytes: &[u8]) -> Option<[u8; 3]> {
    extract_ambient_palette_from_bytes(bytes).map(|p| p[0])
}

fn rgb_to_hue_deg(r: f64, g: f64, b: f64) -> f64 {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    if d <= 0.0001 {
        return 0.0;
    }
    let h = if (max - r).abs() < 1e-6 {
        ((g - b) / d) % 6.0
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    let deg = h * 60.0;
    if deg < 0.0 { deg + 360.0 } else { deg }
}

fn hue_distance_deg(a: f64, b: f64) -> f64 {
    let d = (a - b).abs() % 360.0;
    if d > 180.0 { 360.0 - d } else { d }
}

fn to_u8_rgb(r: f64, g: f64, b: f64) -> [u8; 3] {
    [
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn hsl_to_rgb(h_deg: f64, s: f64, l: f64) -> [f64; 3] {
    let h = ((h_deg % 360.0) + 360.0) % 360.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    ]
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = rgb_to_hue_deg(r, g, b);
    (h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn color_saturation(r: f64, g: f64, b: f64) -> f64 {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    if max > 0.001 { (max - min) / max } else { 0.0 }
}

/// Extracts an authentic 3-color palette (`[dominant, accent, deep_tone]`) using 24-bin hue
/// clustering for colorful artwork and faithful silver/graphite/obsidian palettes for true
/// monochrome or black-and-white covers (NEVER inventing fake red/purple tints!).
pub fn extract_ambient_palette_from_bytes(bytes: &[u8]) -> Option<[[u8; 3]; 3]> {
    let img = image::load_from_memory(bytes).ok()?;
    let small = img.thumbnail(32, 32).to_rgb8();

    const BINS: usize = 24;
    let mut bin_r = [0.0f64; BINS];
    let mut bin_g = [0.0f64; BINS];
    let mut bin_b = [0.0f64; BINS];
    let mut bin_w = [0.0f64; BINS];

    let mut total_pixels = 0usize;
    let mut chromatic_pixels = 0usize;
    let mut total_chrom_w = 0.0f64;
    let mut sum_lum = 0.0f64;

    let mut deep_r = 0.0f64;
    let mut deep_g = 0.0f64;
    let mut deep_b = 0.0f64;
    let mut deep_w = 0.0f64;

    for px in small.pixels() {
        let r = f64::from(px[0]) / 255.0;
        let g = f64::from(px[1]) / 255.0;
        let b = f64::from(px[2]) / 255.0;
        let sat = color_saturation(r, g, b);
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;

        total_pixels += 1;
        sum_lum += lum;

        if (0.05..=0.34).contains(&lum) {
            let dw = 0.25 + sat * 1.6;
            deep_r += r * dw;
            deep_g += g * dw;
            deep_b += b * dw;
            deep_w += dw;
        }

        if sat >= 0.16 && (0.07..=0.93).contains(&lum) {
            chromatic_pixels += 1;
            let hue = rgb_to_hue_deg(r, g, b);
            let idx = ((hue / 15.0).floor() as usize) % BINS;
            let w = sat * sat * (1.0 - (lum - 0.5).abs() * 0.75);
            bin_r[idx] += r * w;
            bin_g[idx] += g * w;
            bin_b[idx] += b * w;
            bin_w[idx] += w;
            total_chrom_w += w;
        }
    }

    if total_pixels == 0 {
        return Some(default_ambient_palette());
    }

    // Faithful Monochrome / B&W Handling (< 7% chromatic pixels -> silver/graphite/obsidian, ZERO fake red!)
    let chromatic_ratio = chromatic_pixels as f64 / total_pixels as f64;
    if chromatic_ratio < 0.07 || total_chrom_w <= 1e-4 {
        let avg_lum = sum_lum / total_pixels as f64;
        return if avg_lum >= 0.52 {
            // High-key light B&W cover (e.g. white background with dark artwork)
            Some([[148, 156, 168], [192, 200, 214], [22, 25, 31]])
        } else {
            // Low-key dark B&W cover (e.g. black background with silver/white artwork)
            Some([[84, 90, 102], [134, 142, 156], [14, 16, 21]])
        };
    }

    let cluster_stats = |center: usize| -> (f64, f64, f64, f64) {
        let prev = (center + BINS - 1) % BINS;
        let next = (center + 1) % BINS;
        let mut sr = 0.0;
        let mut sg = 0.0;
        let mut sb = 0.0;
        let mut sw = 0.0;
        for (i, mult) in [(prev, 0.45), (center, 1.0), (next, 0.45)] {
            sr += bin_r[i] * mult;
            sg += bin_g[i] * mult;
            sb += bin_b[i] * mult;
            sw += bin_w[i] * mult;
        }
        (sr, sg, sb, sw)
    };

    // 1. Dominant Color 0: winning peak hue bucket (+ immediate ±1 neighbors for smooth hue fidelity)
    let mut best_bin = 0usize;
    let mut best_w = -1.0f64;
    for b in 0..BINS {
        let (_, _, _, sw) = cluster_stats(b);
        if sw > best_w {
            best_w = sw;
            best_bin = b;
        }
    }
    let (dr, dg, db, dw) = cluster_stats(best_bin);
    let (h0, s0, l0) = rgb_to_hsl(
        (dr / dw).clamp(0.0, 1.0),
        (dg / dw).clamp(0.0, 1.0),
        (db / dw).clamp(0.0, 1.0),
    );
    let dom_s = (s0 * 1.08).clamp(0.24, 0.90);
    let dom_l = l0.clamp(0.28, 0.54);
    let dom_rgb = hsl_to_rgb(h0, dom_s, dom_l);

    // 2. Accent Color 1: strongest true secondary hue cluster >= 32 deg away holding >= 12% chromatic weight;
    //    otherwise a faithful tonal/analogous highlight (+14 deg) of Color 0 (NEVER an unrelated +58 deg tint!)
    let mut sec_bin: Option<usize> = None;
    let mut sec_best_w = 0.0f64;
    for b in 0..BINS {
        let bin_hue = (b as f64 + 0.5) * 15.0;
        if hue_distance_deg(bin_hue, h0) < 32.0 {
            continue;
        }
        let (_, _, _, sw) = cluster_stats(b);
        if sw > sec_best_w {
            sec_best_w = sw;
            sec_bin = Some(b);
        }
    }
    let accent_rgb = if let Some(sb_idx) = sec_bin
        && sec_best_w >= total_chrom_w * 0.12
    {
        let (ar, ag, ab, aw) = cluster_stats(sb_idx);
        let (h1, s1, l1) = rgb_to_hsl(
            (ar / aw).clamp(0.0, 1.0),
            (ag / aw).clamp(0.0, 1.0),
            (ab / aw).clamp(0.0, 1.0),
        );
        hsl_to_rgb(h1, (s1 * 1.06).clamp(0.28, 0.92), l1.clamp(0.36, 0.62))
    } else {
        hsl_to_rgb(
            h0 + 14.0,
            (dom_s * 0.90).clamp(0.22, 0.84),
            (dom_l + 0.12).clamp(0.42, 0.66),
        )
    };

    // 3. Deep Shadow Color 2: genuine dark shadow pixels or cohesive darkened Color 0 (L = 0.12..0.18)
    let deep_rgb = if deep_w >= total_pixels as f64 * 0.04 {
        let (hd, sd, ld) = rgb_to_hsl(
            (deep_r / deep_w).clamp(0.0, 1.0),
            (deep_g / deep_w).clamp(0.0, 1.0),
            (deep_b / deep_w).clamp(0.0, 1.0),
        );
        // Keep shadow hue grounded near cover tone if shadow pixels are nearly achromatic
        let use_h = if sd < 0.12 { h0 } else { hd };
        hsl_to_rgb(use_h, sd.clamp(0.14, 0.58), ld.clamp(0.10, 0.19))
    } else {
        hsl_to_rgb(h0, (dom_s * 0.72).clamp(0.18, 0.62), 0.14)
    };

    Some([
        to_u8_rgb(dom_rgb[0], dom_rgb[1], dom_rgb[2]),
        to_u8_rgb(accent_rgb[0], accent_rgb[1], accent_rgb[2]),
        to_u8_rgb(deep_rgb[0], deep_rgb[1], deep_rgb[2]),
    ])
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Strips unmeasured/poisoned live WASAPI acoustic readings (`0.0 dBFS`, `<= -55 dBFS`, or
/// `<= 50 Hz` centroid) so legacy poisoned `cache.db` rows can never distort Sound Check or Crossfade.
fn sanitize_audio_features(feat: &mut TrackAudioFeatures) {
    let valid_rms = feat
        .integrated_rms_db
        .filter(|r| r.is_finite() && *r > -55.0 && *r < -0.5);
    let valid_centroid = feat
        .spectral_centroid_hz
        .filter(|c| c.is_finite() && *c > 50.0 && *c <= 10_000.0);
    if valid_rms.is_none() && valid_centroid.is_none() {
        feat.integrated_rms_db = None;
        feat.spectral_centroid_hz = None;
        if feat.mid_band_ratio.is_some_and(|m| !m.is_finite() || m <= 0.001) {
            feat.mid_band_ratio = None;
        }
    } else {
        feat.integrated_rms_db = valid_rms;
        feat.spectral_centroid_hz = valid_centroid;
        feat.mid_band_ratio = feat
            .mid_band_ratio
            .filter(|m| m.is_finite())
            .map(|m| m.clamp(0.0, 1.0));
    }
}

impl AppCache {
    // ── AI Mood DJ & Track Analyzer Local History (SQLite — Lab 4 Base + Offline Queue) ──

    pub fn ai_history_list(&self, limit: usize) -> anyhow::Result<Vec<AiHistoryEntry>> {
        let cap = limit.clamp(1, 200) as i64;
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, created_at, feature_type, input_summary, input_payload_json,
                    result_summary, result_json, status, confidence, provider_used
             FROM ai_history
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![cap], row_to_ai_history_entry)?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    pub fn ai_history_get(&self, id: i64) -> anyhow::Result<Option<AiHistoryEntry>> {
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let item = conn
            .query_row(
                "SELECT id, created_at, feature_type, input_summary, input_payload_json,
                        result_summary, result_json, status, confidence, provider_used
                 FROM ai_history
                 WHERE id = ?1",
                params![id],
                row_to_ai_history_entry,
            )
            .optional()?;
        Ok(item)
    }

    pub fn ai_history_save(&self, entry: &NewAiHistoryEntry) -> anyhow::Result<AiHistoryEntry> {
        let feature = normalize_ai_feature_type(&entry.feature_type)?;
        let status = normalize_ai_status(&entry.status)?;
        let input_summary = entry.input_summary.trim().to_string();
        if input_summary.is_empty() {
            return Err(anyhow::anyhow!("input_summary cannot be empty"));
        }
        let result_summary = entry.result_summary.trim().to_string();
        let result_json = if entry.result_json.trim().is_empty() {
            "{}".to_string()
        } else {
            entry.result_json.trim().to_string()
        };
        let input_payload_json = if entry.input_payload_json.trim().is_empty() {
            "{}".to_string()
        } else {
            entry.input_payload_json.trim().to_string()
        };
        if status == "готово" {
            validate_ready_ai_result(&result_summary, &result_json)?;
        }
        let created_at = iso_utc_now();
        let confidence = entry.confidence.filter(|v| v.is_finite());
        let provider_used = entry
            .provider_used
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO ai_history (
                created_at, feature_type, input_summary, input_payload_json,
                result_summary, result_json, status, confidence, provider_used
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                created_at,
                feature,
                input_summary,
                input_payload_json,
                result_summary,
                result_json,
                status,
                confidence,
                provider_used,
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(AiHistoryEntry {
            id,
            created_at,
            feature_type: feature.to_string(),
            input_summary,
            input_payload_json,
            result_summary,
            result_json,
            status: status.to_string(),
            confidence,
            provider_used,
        })
    }

    pub fn ai_history_queue_offline(
        &self,
        feature_type: &str,
        input_summary: &str,
        input_payload_json: &str,
    ) -> anyhow::Result<AiHistoryEntry> {
        let entry = NewAiHistoryEntry {
            feature_type: feature_type.to_string(),
            input_summary: input_summary.to_string(),
            input_payload_json: input_payload_json.to_string(),
            result_summary: "Очікує відправлення (офлайн-черга)".to_string(),
            result_json: "{}".to_string(),
            status: "очікує".to_string(),
            confidence: None,
            provider_used: None,
        };
        self.ai_history_save(&entry)
    }

    pub fn ai_history_update_result(
        &self,
        id: i64,
        result_summary: &str,
        result_json: &str,
        status: &str,
        confidence: Option<f64>,
        provider_used: Option<&str>,
    ) -> anyhow::Result<Option<AiHistoryEntry>> {
        let norm_status = normalize_ai_status(status)?;
        let clean_summary = result_summary.trim();
        let clean_json = if result_json.trim().is_empty() {
            "{}"
        } else {
            result_json.trim()
        };
        if norm_status == "готово" {
            validate_ready_ai_result(clean_summary, clean_json)?;
        }
        let clean_conf = confidence.filter(|v| v.is_finite());
        let clean_prov = provider_used
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute(
            "UPDATE ai_history
             SET result_summary = ?1, result_json = ?2, status = ?3,
                 confidence = ?4, provider_used = ?5
             WHERE id = ?6",
            params![clean_summary, clean_json, norm_status, clean_conf, clean_prov, id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let updated = conn
            .query_row(
                "SELECT id, created_at, feature_type, input_summary, input_payload_json,
                        result_summary, result_json, status, confidence, provider_used
                 FROM ai_history
                 WHERE id = ?1",
                params![id],
                row_to_ai_history_entry,
            )
            .optional()?;
        Ok(updated)
    }

    pub fn ai_history_delete(&self, id: i64) -> anyhow::Result<bool> {
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let rows = conn.execute("DELETE FROM ai_history WHERE id = ?1", params![id])?;
        Ok(rows > 0)
    }

    pub fn ai_history_clear(&self) -> anyhow::Result<usize> {
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let rows = conn.execute("DELETE FROM ai_history", [])?;
        Ok(rows)
    }
}

fn row_to_ai_history_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<AiHistoryEntry> {
    Ok(AiHistoryEntry {
        id: row.get(0)?,
        created_at: row.get(1)?,
        feature_type: row.get(2)?,
        input_summary: row.get(3)?,
        input_payload_json: row.get(4)?,
        result_summary: row.get(5)?,
        result_json: row.get(6)?,
        status: row.get(7)?,
        confidence: row.get(8)?,
        provider_used: row.get(9)?,
    })
}

fn normalize_ai_feature_type(raw: &str) -> anyhow::Result<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "recommend" => Ok("recommend"),
        "analyze_track" => Ok("analyze_track"),
        other => Err(anyhow::anyhow!("Unsupported AI feature_type: {other}")),
    }
}

fn normalize_ai_status(raw: &str) -> anyhow::Result<&'static str> {
    match raw.trim().to_lowercase().as_str() {
        "готово" | "done" | "ready" => Ok("готово"),
        "очікує" | "pending" | "queued" => Ok("очікує"),
        "помилка" | "error" | "failed" => Ok("помилка"),
        other => Err(anyhow::anyhow!("Unsupported AI history status: {other}")),
    }
}

fn validate_ready_ai_result(result_summary: &str, result_json: &str) -> anyhow::Result<()> {
    if result_summary.trim().is_empty() {
        return Err(anyhow::anyhow!("Cannot save empty result as 'готово'"));
    }
    let parsed: serde_json::Value = serde_json::from_str(result_json)
        .map_err(|e| anyhow::anyhow!("Invalid result_json for 'готово' status: {e}"))?;
    if !parsed.is_object() {
        return Err(anyhow::anyhow!("result_json must be a JSON object"));
    }
    if parsed.get("usable").and_then(|v| v.as_bool()) == Some(false) {
        return Err(anyhow::anyhow!(
            "Unusable AI results must never be saved as 'готово'"
        ));
    }
    if parsed.get("error").is_some() {
        return Err(anyhow::anyhow!(
            "Error payloads must never be saved as 'готово'"
        ));
    }
    Ok(())
}

fn iso_utc_now() -> String {
    let secs = unix_now().max(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    // Howard Hinnant's civil_from_days algorithm (exact proleptic Gregorian UTC)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn unix_now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Strips a trailing YouTube auto-generated `" - Topic"` channel suffix safely on UTF-8 boundaries.
pub fn strip_topic_suffix(raw: &str) -> String {
    let s = raw.trim();
    if s.len() > 8
        && s.get(s.len() - 8..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(" - topic"))
    {
        return s.get(..s.len() - 8).unwrap_or(s).trim().to_string();
    }
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{TransitionConfig, TransitionMode};

    #[test]
    fn sqlite_settings_and_liked_tracks_roundtrip() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-cache-test-{uniq}"));
        let cache = AppCache::open(&dir).expect("open cache");

        let settings = AppSettings {
            transition: TransitionConfig {
                enabled: true,
                mode: TransitionMode::Crossfade,
                duration_secs: 15.0, // should clamp to 12.0
                preserve_album_gapless: false,
                ..Default::default()
            },
            volume: 0.62,
            discord_rpc: true,
            ..Default::default()
        };
        cache.save_settings(&settings);

        let loaded = cache.load_settings();
        assert_eq!(loaded.transition.mode, TransitionMode::Crossfade);
        assert_eq!(loaded.transition.duration_secs, 12.0);
        assert!(!loaded.transition.preserve_album_gapless);
        assert!(!loaded.close_to_tray);
        assert!((loaded.volume - 0.62).abs() < 0.001);
        assert!(loaded.discord_rpc);

        cache.set_liked_track("abc12345678", true);
        assert!(cache.liked_track_set().contains("abc12345678"));
        cache.set_liked_track("abc12345678", false);
        assert!(!cache.liked_track_set().contains("abc12345678"));

        // Verify debounced settings flush + WAL checkpoint survives full reopen!
        cache.update_settings(|s| {
            s.volume = 0.42;
            s.close_to_tray = true;
        });
        cache.flush_and_checkpoint();
        drop(cache);

        let reopened = AppCache::open(&dir).expect("reopen cache");
        let persisted = reopened.load_settings();
        assert!((persisted.volume - 0.42).abs() < 0.001);
        assert!(persisted.close_to_tray);
        drop(reopened);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_three_color_palette_and_persists_new_visual_and_speed_settings() {
        // Synthesize a small 16x16 multi-tone PNG in memory (no network I/O)
        let mut img = image::RgbImage::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                let px = if y >= 12 {
                    image::Rgb([22, 16, 38]) // deep twilight base
                } else if x < 9 {
                    image::Rgb([214, 48, 86]) // vibrant crimson dominant
                } else {
                    image::Rgb([42, 178, 224]) // bright cyan accent
                };
                img.put_pixel(x, y, px);
            }
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .expect("encode synthetic png");

        let pal = extract_ambient_palette_from_bytes(&png_bytes).expect("extract 3-color palette");
        assert_ne!(pal[0], pal[1], "dominant and accent colors should differ");
        let lum = |c: [u8; 3]| 0.2126 * f32::from(c[0]) + 0.7152 * f32::from(c[1]) + 0.0722 * f32::from(c[2]);
        assert!(
            lum(pal[2]) < lum(pal[0]),
            "deep shadow tone {:?} must be darker than dominant {:?}",
            pal[2],
            pal[0]
        );

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-pal-settings-test-{uniq}"));
        let cache = AppCache::open(&dir).expect("open cache");
        let defaults = AppSettings::default();
        assert!(defaults.mini_always_on_top);
        assert!(defaults.discord_rpc);

        let saved_settings = AppSettings {
            animated_bg: false,
            oled_black: true,
            mini_lyrics: false,
            mini_always_on_top: false,
            playback_rate: 1.21, // should sanitize cleanly to 1.25
            ..Default::default()
        };
        cache.save_settings(&saved_settings);
        let loaded = cache.load_settings();
        assert!(!loaded.animated_bg);
        assert!(loaded.oled_black);
        assert!(!loaded.mini_lyrics);
        assert!(!loaded.mini_always_on_top);
        assert!((loaded.playback_rate - 1.25).abs() < 0.001);

        // Verify strict per-account cache isolation (Liked tracks & Home feeds never bleed!)
        cache.set_active_account_id(Some("acc_a"));
        cache.set_liked_track("track_only_a", true);
        cache.set_active_account_id(Some("acc_b"));
        cache.set_liked_track("track_only_b", true);
        assert!(cache.liked_track_set().contains("track_only_b"));
        assert!(!cache.liked_track_set().contains("track_only_a"));
        cache.set_active_account_id(Some("acc_a"));
        assert!(cache.liked_track_set().contains("track_only_a"));
        assert!(!cache.liked_track_set().contains("track_only_b"));
        assert!((sanitize_playback_rate(9.0) - 1.5).abs() < 0.001);
        assert!((sanitize_playback_rate(0.1) - 0.75).abs() < 0.001);

        // Pure white + black B&W cover (e.g. Avenged Sevenfold Self-Titled) must yield a faithful
        // cool silver/graphite/obsidian palette — NEVER fake crimson red or purple!
        let mut bw_light = image::RgbImage::new(24, 24);
        for y in 0..24 {
            for x in 0..24 {
                let is_skull = (8..16).contains(&x) && (8..16).contains(&y);
                bw_light.put_pixel(
                    x,
                    y,
                    if is_skull {
                        image::Rgb([8, 8, 10])
                    } else {
                        image::Rgb([252, 252, 252])
                    },
                );
            }
        }
        let mut bw_light_png = Vec::new();
        image::DynamicImage::ImageRgb8(bw_light)
            .write_to(&mut std::io::Cursor::new(&mut bw_light_png), image::ImageFormat::Png)
            .expect("encode light bw png");
        let bw_light_pal = extract_ambient_palette_from_bytes(&bw_light_png).expect("light bw palette");
        let sat = |c: [u8; 3]| {
            color_saturation(
                f64::from(c[0]) / 255.0,
                f64::from(c[1]) / 255.0,
                f64::from(c[2]) / 255.0,
            )
        };
        assert_eq!(bw_light_pal[0], [148, 156, 168]);
        assert!(sat(bw_light_pal[0]) < 0.18, "Light B&W cover must stay neutral silver, got {:?}", bw_light_pal[0]);
        assert!(bw_light_pal[0][0] <= bw_light_pal[0][2], "B&W cover must NEVER inject crimson red!");

        // Dark B&W cover (e.g. Metallica Black Album) must yield faithful charcoal/obsidian palette!
        let mut bw_dark = image::RgbImage::new(24, 24);
        for y in 0..24 {
            for x in 0..24 {
                let is_logo = x == y;
                bw_dark.put_pixel(
                    x,
                    y,
                    if is_logo {
                        image::Rgb([180, 180, 185])
                    } else {
                        image::Rgb([10, 10, 12])
                    },
                );
            }
        }
        let mut bw_dark_png = Vec::new();
        image::DynamicImage::ImageRgb8(bw_dark)
            .write_to(&mut std::io::Cursor::new(&mut bw_dark_png), image::ImageFormat::Png)
            .expect("encode dark bw png");
        let bw_dark_pal = extract_ambient_palette_from_bytes(&bw_dark_png).expect("dark bw palette");
        assert_eq!(bw_dark_pal[0], [84, 90, 102]);
        assert!(sat(bw_dark_pal[0]) < 0.22);

        // Two-tone colorful artwork (crimson + cyan) must preserve BOTH real hues accurately!
        let hue_of = |c: [u8; 3]| {
            rgb_to_hue_deg(
                f64::from(c[0]) / 255.0,
                f64::from(c[1]) / 255.0,
                f64::from(c[2]) / 255.0,
            )
        };
        assert!(
            hue_distance_deg(hue_of(pal[0]), 346.0) < 22.0,
            "Dominant should preserve crimson hue (~346 deg), got {} ({:?})",
            hue_of(pal[0]),
            pal[0]
        );
        assert!(
            hue_distance_deg(hue_of(pal[1]), 195.0) < 24.0,
            "Accent should preserve cyan hue (~195 deg), got {} ({:?})",
            hue_of(pal[1]),
            pal[1]
        );

        // Verify cache_stats & clear_cache preserve settings cleanly
        cache.set_json("temp_catalog_key", &"cached_data");
        let stats_before = cache.cache_stats();
        assert_eq!(stats_before.limit_gb, 2);
        let _stats_after = cache.clear_cache();
        assert!(cache.get_json::<String>("temp_catalog_key").is_none());
        assert!(cache.load_settings().oled_black);

        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn play_history_prunes_to_cap_aggregates_stats_and_evaluates_smart_playlists() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-stage2-cache-test-{uniq}"));
        let cache = AppCache::open(&dir).expect("open cache");
        cache.set_active_account_id(Some("user_stage2"));

        let mk = |id: &str, title: &str, artist: &str, bpm: f32, dur: u32| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: Some("Test Album".to_string()),
            album_id: None,
            duration_secs: dur,
            artwork_url: "https://lh3.googleusercontent.com/art=w600-h600-l90-rj".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: Some(bpm),
            camelot_key: Some("8A".to_string()),
            gain_db: None,
        };

        let t_fast = mk("FAST1", "High Tempo Anthem", "Artist Alpha", 136.0, 200);
        let t_chill = mk("CHILL1", "Midnight Ambient", "Artist Beta", 84.0, 240);
        let t_mid = mk("MID1", "Cruising Track", "Artist Alpha", 110.0, 180);

        let now = unix_now();
        // Record 6 plays with a pruning cap of 5 -> oldest row must be pruned!
        cache.record_play_history_internal(&t_mid, 120, Some(now - 600), 5);
        cache.record_play_history_internal(&t_fast, 190, Some(now - 500), 5);
        cache.record_play_history_internal(&t_fast, 200, Some(now - 400), 5);
        cache.record_play_history_internal(&t_fast, 180, Some(now - 300), 5);
        cache.record_play_history_internal(&t_chill, 210, Some(now - 200), 5);
        cache.record_play_history_internal(&t_chill, 190, Some(now - 100), 5);

        let hist = cache.get_play_history(50, None);
        assert_eq!(hist.len(), 5, "play_history must prune cleanly to cap");
        assert_eq!(hist[0].track_id, "CHILL1");

        let stats = cache.get_listening_stats("7d");
        assert_eq!(stats.total_plays, 5);
        assert_eq!(stats.unique_tracks, 2);
        assert_eq!(stats.unique_artists, 2);
        assert_eq!(stats.total_listen_secs, 970);
        assert_eq!(stats.top_artists[0].artist, "Artist Alpha");
        assert_eq!(stats.top_artists[0].play_count, 3);
        assert_eq!(stats.top_tracks[0].track_id, "FAST1");
        assert_eq!(stats.top_tracks[0].play_count, 3);
        assert!(stats.avg_bpm > 100.0 && stats.avg_bpm < 125.0);

        // Smart Playlist evaluation: Heavy Rotation (min_play_count=3), High Energy (125+), Late Night Chill (<=98)
        cache.set_liked_track("CHILL1", true);
        let heavy = cache
            .evaluate_smart_playlist("smart:heavy_rotation")
            .expect("heavy rotation");
        assert_eq!(heavy.tracks.len(), 1);
        assert_eq!(heavy.tracks[0].id, "FAST1");

        let energy = cache
            .evaluate_smart_playlist("smart:high_energy")
            .expect("high energy");
        assert_eq!(energy.tracks.len(), 1);
        assert_eq!(energy.tracks[0].id, "FAST1");

        let chill = cache
            .evaluate_smart_playlist("smart:late_night_chill")
            .expect("late night chill");
        assert_eq!(chill.tracks.len(), 1);
        assert_eq!(chill.tracks[0].id, "CHILL1");

        // Custom smart playlist combining liked_only + max_bpm
        let custom = SmartPlaylistDef {
            id: "smart:liked_chill".to_string(),
            name: "Liked Chill".to_string(),
            description: "Liked slow tracks".to_string(),
            rule: SmartPlaylistRule {
                liked_only: true,
                max_bpm: Some(95.0),
                sort_by: "title".to_string(),
                ..Default::default()
            },
        };
        cache.save_smart_playlist(custom);
        let custom_res = cache
            .evaluate_smart_playlist("smart:liked_chill")
            .expect("custom");
        assert_eq!(custom_res.tracks.len(), 1);
        assert_eq!(custom_res.tracks[0].id, "CHILL1");

        // Instant local search across play_history & cached tracks
        let search_res = cache.search_local_library("high alpha");
        assert_eq!(search_res.tracks.len(), 1);
        assert_eq!(search_res.tracks[0].id, "FAST1");

        // Recent queue snapshots capped at 3
        cache.push_recent_queue("Q1".into(), vec![t_fast.clone()], 0);
        cache.push_recent_queue("Q2".into(), vec![t_chill.clone()], 0);
        cache.push_recent_queue("Q3".into(), vec![t_mid.clone()], 0);
        cache.push_recent_queue("Q4".into(), vec![t_fast, t_chill], 1);
        let rq = cache.load_recent_queues();
        assert_eq!(rq.len(), 3);
        assert_eq!(rq[0].title, "Q4");

        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_theme_toml_overrides_and_falls_back_safely() {
        let valid = r##"
            accent = "#7c5cff"
            bg = "#090b10"
            surface = "#151924"
            glass_opacity = 0.84
            radius_md = 16
            font_family = "Inter, sans-serif"
        "##;
        let parsed = parse_custom_theme_toml(valid);
        assert_eq!(parsed.accent.as_deref(), Some("#7c5cff"));
        assert_eq!(parsed.bg.as_deref(), Some("#090b10"));
        assert_eq!(parsed.surface.as_deref(), Some("#151924"));
        assert!((parsed.glass_opacity.unwrap() - 0.84).abs() < 0.001);
        assert_eq!(parsed.radius_md, Some(16));
        assert_eq!(parsed.font_family.as_deref(), Some("Inter, sans-serif"));

        // Clamping + CSS injection rejection
        let unsafe_toml = r##"
            accent = "#ff0000; background: url(evil)"
            glass_opacity = 5.0
            radius_lg = 999
        "##;
        let clamped = parse_custom_theme_toml(unsafe_toml);
        assert!(clamped.accent.is_none());
        assert!((clamped.glass_opacity.unwrap() - 0.98).abs() < 0.001);
        assert_eq!(clamped.radius_lg, Some(28));

        // Malformed TOML must never panic and must fall back cleanly to defaults
        let broken = parse_custom_theme_toml("accent = [unterminated");
        assert!(broken.accent.is_none());
        assert!(broken.glass_opacity.is_none());

        // Verify sample file creation & loading on disk
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-theme-test-{uniq}"));
        let cache = AppCache::open(&dir).expect("open cache");
        assert!(!cache.load_custom_theme().exists);
        let sample_path = cache.create_sample_theme_toml().expect("create sample");
        assert!(Path::new(&sample_path).is_file());
        let loaded = cache.load_custom_theme();
        assert!(loaded.exists);
        assert_eq!(loaded.accent.as_deref(), Some("#ff2d55"));
        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_searches_persists_deduplicates_caps_at_12_and_removes() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-recent-search-test-{uniq}"));
        let cache = AppCache::open(&dir).expect("open cache");

        assert!(cache.get_recent_searches().is_empty());
        // Blank queries are ignored.
        assert!(cache.add_recent_search("   ").is_empty());

        for i in 1..=14 {
            cache.add_recent_search(&format!("Query {i}"));
        }
        let list = cache.get_recent_searches();
        assert_eq!(list.len(), 12, "Must cap recent searches at 12 entries");
        assert_eq!(list[0], "Query 14");
        assert_eq!(list[11], "Query 3");

        // Case-insensitive deduplication moves existing query to front with updated casing.
        let deduped = cache.add_recent_search("query 5");
        assert_eq!(deduped.len(), 12);
        assert_eq!(deduped[0], "query 5");
        assert_eq!(
            deduped.iter().filter(|q| q.eq_ignore_ascii_case("Query 5")).count(),
            1
        );

        // Individual removal works case-insensitively.
        let after_rm = cache.remove_recent_search("QUERY 5");
        assert_eq!(after_rm.len(), 11);
        assert!(!after_rm.iter().any(|q| q.eq_ignore_ascii_case("Query 5")));

        // Clear wipes all entries cleanly.
        cache.clear_recent_searches();
        assert!(cache.get_recent_searches().is_empty());

        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn embed_alt_cache_roundtrip_ignores_self_and_deletes_cleanly() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-embed-alt-test-{uniq}"));
        let cache = AppCache::open(&dir).expect("open cache");

        assert_eq!(cache.load_cached_embed_alt("ORIG_101"), None);

        // Self-mapping is ignored.
        cache.save_embed_alt("ORIG_101", "ORIG_101");
        assert_eq!(cache.load_cached_embed_alt("ORIG_101"), None);

        // Valid alternate persists cleanly under `embed_alt:<id>`.
        cache.save_embed_alt("ORIG_101", "ALT_OK_99");
        assert_eq!(
            cache.load_cached_embed_alt("ORIG_101").as_deref(),
            Some("ALT_OK_99")
        );

        // Invalidating removes the cached alternate cleanly.
        cache.delete_embed_alt("ORIG_101");
        assert_eq!(cache.load_cached_embed_alt("ORIG_101"), None);

        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lyrics_cache_uses_v8_prefix_invalidates_v7_and_preserves_custom_lrc() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-lyrics-v8-test-{uniq}"));
        assert_eq!(AppCache::lyrics_cache_key("track_xyz"), "lyrics_v8:track_xyz");
        assert_eq!(AppCache::custom_lrc_key("track_xyz"), "custom_lrc:track_xyz");

        let stale = LyricsData {
            track_id: "track_xyz".to_string(),
            synced: vec![crate::models::LyricLine {
                time_secs: 5.0,
                end_secs: None,
                text: "Old cached line".to_string(),
                words: Vec::new(),
            }],
            plain: Some("Old cached line".to_string()),
            source: "YouTube Music · Auto-Timed".to_string(),
            estimated: true,
            intro_offset_applied: false,
        };
        let custom = LyricsData {
            track_id: "track_xyz".to_string(),
            synced: vec![crate::models::LyricLine {
                time_secs: 1.5,
                end_secs: Some(4.0),
                text: "User imported LRC line".to_string(),
                words: Vec::new(),
            }],
            plain: Some("User imported LRC line".to_string()),
            source: "Custom .lrc".to_string(),
            estimated: false,
            intro_offset_applied: false,
        };

        // Seed legacy `lyrics_v3:`..`lyrics_v7:` entries + `alt_ver:` + `custom_lrc:`,
        // then reopen AppCache to verify legacy caches purge while `custom_lrc:` survives!
        {
            let cache = AppCache::open(&dir).expect("open cache 1");
            cache.set_json("lyrics_v3:track_xyz", &stale);
            cache.set_json("lyrics_v4:track_xyz", &stale);
            cache.set_json("lyrics_v5:track_xyz", &stale);
            cache.set_json("lyrics_v6:track_xyz", &stale);
            cache.set_json("lyrics_v7:track_xyz", &stale);
            cache.set_json("alt_ver:track_xyz", &Option::<Track>::None);
            cache.save_custom_lrc("track_xyz", &custom);
            assert!(
                cache.load_cached_lyrics("track_xyz").is_none(),
                "load_cached_lyrics must NOT read legacy lyrics_v3..v7 keys"
            );
        }

        let cache = AppCache::open(&dir).expect("open cache 2");
        assert!(cache.get_json::<LyricsData>("lyrics_v3:track_xyz").is_none());
        assert!(cache.get_json::<LyricsData>("lyrics_v4:track_xyz").is_none());
        assert!(cache.get_json::<LyricsData>("lyrics_v5:track_xyz").is_none());
        assert!(cache.get_json::<LyricsData>("lyrics_v6:track_xyz").is_none());
        assert!(cache.get_json::<LyricsData>("lyrics_v7:track_xyz").is_none());
        assert!(cache.get_json::<Option<Track>>("alt_ver:track_xyz").is_none());
        let survived_custom = cache
            .load_custom_lrc("track_xyz")
            .expect("custom_lrc:* must survive AppCache::open cache sweeps");
        assert_eq!(survived_custom.source, "Custom .lrc");
        assert_eq!(survived_custom.synced[0].text, "User imported LRC line");

        let fresh = LyricsData {
            track_id: "track_xyz".to_string(),
            synced: vec![crate::models::LyricLine {
                time_secs: 10.2,
                end_secs: Some(14.5),
                text: "Fresh validated line".to_string(),
                words: Vec::new(),
            }],
            plain: Some("Fresh validated line".to_string()),
            source: "Synced Lyrics (Musixmatch)".to_string(),
            estimated: false,
            intro_offset_applied: false,
        };
        cache.save_lyrics("track_xyz", &fresh);
        let loaded = cache
            .load_cached_lyrics("track_xyz")
            .expect("must load under lyrics_v8:");
        assert_eq!(loaded.synced[0].text, "Fresh validated line");
        assert_eq!(loaded.synced[0].end_secs, Some(14.5));

        cache.delete_custom_lrc("track_xyz");
        assert!(cache.load_custom_lrc("track_xyz").is_none());

        // RMS + Vocal-Center map persistence & Smart Cache Upgrade for Auto-Timed lyrics:
        let est_lyrics = LyricsData {
            track_id: "track_rms_est".to_string(),
            synced: vec![crate::models::LyricLine {
                time_secs: 6.5,
                end_secs: None,
                text: "First play auto-timed line".to_string(),
                words: Vec::new(),
            }],
            plain: Some("First play auto-timed line".to_string()),
            source: "YouTube Music · Auto-Timed".to_string(),
            estimated: true,
            intro_offset_applied: false,
        };
        cache.save_lyrics("track_rms_est", &est_lyrics);
        assert!(cache.load_cached_lyrics("track_rms_est").is_some());
        assert!(!cache.has_rms_map("track_rms_est"));

        let sample_bins: Vec<u8> = (0u8..60).map(|i| ((i % 16) << 4) | ((15 - (i % 16)) & 0x0F)).collect();
        cache.save_rms_map("track_rms_est", &sample_bins);
        assert!(cache.has_rms_map("track_rms_est"));
        assert_eq!(cache.load_rms_map("track_rms_est").as_deref(), Some(sample_bins.as_slice()));
        assert!(
            cache.load_cached_lyrics("track_rms_est").is_none(),
            "First save of rms_map_v1 must invalidate stale estimated Auto-Timed lyrics"
        );

        // Real synced (estimated == false) lyrics must NOT be deleted when rms_map_v1 is saved!
        cache.save_rms_map("track_xyz", &sample_bins);
        assert!(
            cache.load_cached_lyrics("track_xyz").is_some(),
            "Real synced lyrics (estimated == false) must survive rms_map_v1 save"
        );

        // One-time loudness_norm_default_v2 migration resets legacy `true` -> `false`, then respects manual `true`!
        assert!(
            !cache.load_settings().loudness_normalization,
            "Fresh/migrated settings must default loudness_normalization to false"
        );
        cache.update_settings(|s| s.loudness_normalization = true);
        cache.flush_and_checkpoint();
        drop(cache);

        let cache_reopened = AppCache::open(&dir).expect("reopen cache after manual Norm enable");
        assert!(
            cache_reopened.load_settings().loudness_normalization,
            "Manual loudness_normalization = true must persist across restarts after migration"
        );

        drop(cache_reopened);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn canonical_lyrics_and_custom_lrc_cache_enforces_duration_and_studio_guards() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-canon-lyrics-test-{uniq}"));
        let cache = AppCache::open(&dir).expect("open cache");

        let studio = Track {
            id: "vid_album_1".to_string(),
            title: "Blinding Lights".to_string(),
            artist: "The Weeknd".to_string(),
            artist_id: None,
            album: Some("After Hours".to_string()),
            album_id: None,
            duration_secs: 200,
            artwork_url: String::new(),
            is_liked: false,
            ambient_rgb: [0, 0, 0],
            ambient_palette: [[0, 0, 0]; 3],
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let single = Track {
            id: "vid_single_2".to_string(),
            duration_secs: 203, // within ±4s
            ..studio.clone()
        };
        let long_mv = Track {
            id: "vid_long_mv_3".to_string(),
            duration_secs: 225, // >4s mismatch
            ..studio.clone()
        };
        let slowed = Track {
            id: "vid_slowed_4".to_string(),
            title: "Blinding Lights (Slowed + Reverb)".to_string(),
            duration_secs: 202,
            ..studio.clone()
        };
        let remix = Track {
            id: "vid_remix_5".to_string(),
            title: "Blinding Lights (Chromatics Remix)".to_string(),
            duration_secs: 201,
            ..studio.clone()
        };

        let ck = crate::ytm::canonical_lyrics_key_for_track(&studio).expect("studio canonical key");
        assert_eq!(
            crate::ytm::canonical_lyrics_key_for_track(&single).as_deref(),
            Some(ck.as_str())
        );
        assert!(
            crate::ytm::canonical_lyrics_key_for_track(&slowed).is_none(),
            "Slowed edits MUST NOT share canonical cache"
        );
        assert!(
            crate::ytm::canonical_lyrics_key_for_track(&remix).is_none(),
            "Remixes MUST NOT share canonical cache"
        );

        let synced = LyricsData {
            track_id: studio.id.clone(),
            synced: vec![
                crate::models::LyricLine {
                    time_secs: 10.0,
                    end_secs: Some(14.0),
                    text: "I've been tryna call".to_string(),
                    words: Vec::new(),
                },
                crate::models::LyricLine {
                    time_secs: 14.5,
                    end_secs: Some(18.0),
                    text: "I've been on my own for long enough".to_string(),
                    words: Vec::new(),
                },
                crate::models::LyricLine {
                    time_secs: 19.0,
                    end_secs: Some(23.0),
                    text: "Maybe you can show me how to love".to_string(),
                    words: Vec::new(),
                },
            ],
            plain: None,
            source: "Word-Synced (Better Lyrics)".to_string(),
            estimated: false,
            intro_offset_applied: false,
        };

        // 1. Estimated lyrics must NEVER be written to canonical cache
        let est = LyricsData {
            estimated: true,
            ..synced.clone()
        };
        cache.save_canonical_lyrics(&ck, studio.duration_secs, &est);
        assert!(cache.load_canonical_lyrics(&ck, &single.id, single.duration_secs).is_none());

        // 2. Real studio lyrics hit within ±4s and rewrite track_id cleanly
        cache.save_canonical_lyrics(&ck, studio.duration_secs, &synced);
        let hit = cache
            .load_canonical_lyrics(&ck, &single.id, single.duration_secs)
            .expect("±3s single must hit canonical lyrics cache");
        assert_eq!(hit.track_id, single.id);
        assert_eq!(hit.synced.len(), 3);
        assert!(!hit.intro_offset_applied);

        // 3. >4s duration mismatch MUST reject canonical cache hit
        assert!(
            cache
                .load_canonical_lyrics(&ck, &long_mv.id, long_mv.duration_secs)
                .is_none(),
            "25s duration diff MUST NOT hit canonical cache"
        );

        // 4. Canonical custom .lrc cache hit + matching delete
        let custom = LyricsData {
            source: "Custom .lrc".to_string(),
            ..synced.clone()
        };
        cache.save_canonical_custom_lrc(&ck, studio.duration_secs, &custom);
        let c_hit = cache
            .load_canonical_custom_lrc(&ck, &single.id, single.duration_secs)
            .expect("custom .lrc must share across ±4s studio duplicates");
        assert_eq!(c_hit.track_id, single.id);
        assert_eq!(c_hit.source, "Custom .lrc");

        // Clearing a DIFFERENT track_id must not wipe studio's canonical custom .lrc
        cache.delete_canonical_custom_lrc_if_matches(&ck, &single.id);
        assert!(cache.load_canonical_custom_lrc(&ck, &single.id, single.duration_secs).is_some());

        // Clearing the original track_id removes the canonical custom .lrc too
        cache.delete_canonical_custom_lrc_if_matches(&ck, &studio.id);
        assert!(cache.load_canonical_custom_lrc(&ck, &single.id, single.duration_secs).is_none());

        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_topic_suffix_safely_on_cyrillic_utf8_boundaries() {
        assert_eq!(
            strip_topic_suffix("Know how или Знаю как..."),
            "Know how или Знаю как..."
        );
        assert_eq!(
            strip_topic_suffix("MR. CREDO [Чародей]"),
            "MR. CREDO [Чародей]"
        );
        assert_eq!(strip_topic_suffix("Океан Ельзи - Topic"), "Океан Ельзи");
        assert_eq!(strip_topic_suffix("The Weeknd - Topic"), "The Weeknd");
    }

    #[test]
    fn ai_history_persists_validates_ready_results_and_supports_offline_queue() {
        let dir = std::env::temp_dir().join(format!(
            "ytm_ai_hist_test_{}_{}",
            std::process::id(),
            unix_now_millis()
        ));
        fs::create_dir_all(&dir).expect("temp dir");

        {
            let cache = AppCache::open(&dir).expect("open cache");
            assert!(cache.ai_history_list(50).expect("list").is_empty());

            // 1. Error / unusable payloads MUST NEVER be saved as "готово"
            let bad = NewAiHistoryEntry {
                feature_type: "recommend".into(),
                input_summary: "asdfghjkl".into(),
                input_payload_json: r#"{"prompt":"asdfghjkl"}"#.into(),
                result_summary: "Немає результату".into(),
                result_json: r#"{"usable":false}"#.into(),
                status: "готово".into(),
                confidence: Some(0.1),
                provider_used: Some("real".into()),
            };
            assert!(cache.ai_history_save(&bad).is_err());

            // 2. Valid "готово" record saves cleanly
            let good = NewAiHistoryEntry {
                feature_type: "recommend".into(),
                input_summary: "вечірня пробіжка під дощем".into(),
                input_payload_json: r#"{"prompt":"вечірня пробіжка під дощем"}"#.into(),
                result_summary: "Енергійний драйв · 138 BPM".into(),
                result_json: r#"{"usable":true,"mood":"energetic_workout","target_bpm":138}"#.into(),
                status: "готово".into(),
                confidence: Some(0.84),
                provider_used: Some("ytm-vibe-clf-v2.0".into()),
            };
            let saved1 = cache.ai_history_save(&good).expect("save good");
            assert_eq!(saved1.status, "готово");

            // 3. Offline queue record saves as "очікує" and appears first (newest first)
            let queued = cache
                .ai_history_queue_offline(
                    "analyze_track",
                    "Linkin Park — Numb",
                    r#"{"title":"Numb","artist":"Linkin Park"}"#,
                )
                .expect("queue offline");
            assert_eq!(queued.status, "очікує");
            assert!(queued.id > saved1.id);

            let list = cache.ai_history_list(50).expect("list");
            assert_eq!(list.len(), 2);
            assert_eq!(list[0].id, queued.id);
            assert_eq!(list[1].id, saved1.id);

            // 4. Updating offline queued record to "готово" persists cleanly
            let updated = cache
                .ai_history_update_result(
                    queued.id,
                    "Напружений рок · 110 BPM",
                    r#"{"usable":true,"mood":"rock_drive"}"#,
                    "готово",
                    Some(0.79),
                    Some("ytm-vibe-clf-v2.0"),
                )
                .expect("update")
                .expect("row exists");
            assert_eq!(updated.status, "готово");
            assert_eq!(updated.confidence, Some(0.79));
        }

        // 5. Reopen SQLite from disk (simulating full app restart!) and verify persistence + delete + clear
        {
            let cache2 = AppCache::open(&dir).expect("reopen cache");
            let persisted = cache2.ai_history_list(50).expect("persisted list");
            assert_eq!(persisted.len(), 2);
            assert_eq!(persisted[0].status, "готово");
            assert!(cache2.ai_history_get(persisted[0].id).expect("get").is_some());
            assert!(cache2.ai_history_delete(persisted[0].id).expect("delete"));
            assert_eq!(cache2.ai_history_list(50).expect("after delete").len(), 1);
            assert_eq!(cache2.ai_history_clear().expect("clear"), 1);
            assert!(cache2.ai_history_list(50).expect("after clear").is_empty());
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
