use crate::auth::{PersistedAuthAccount, PersistedAuthSession};
use crate::cache::AppCache;
use crate::models::{
    AlbumSummary, ArtistSummary, AuthStatus, CollectionDetail, DailyMix, DirectAudioStream,
    DuplicateTrackGroup, ExploreFeed, GenreSummary, HomeFeed, HomeShelf, ImportPlaylistResult,
    ImportProgressEvent, InstantSearchResponse, LibraryFeed, LyricLine, LyricWord, LyricsData,
    LyricsSearchHit, NewReleaseItem, PlayHistoryEntry, PlaylistContinuationPage, PlaylistSummary,
    SearchResults, SongRadioResponse, Track, TrackAudioFeatures, TrackSegments,
    default_ambient_palette, default_ambient_rgb,
};
use anyhow::{Context, anyhow};
use reqwest::header::{AUTHORIZATION, COOKIE, CONTENT_TYPE, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use rustypipe::client::RustyPipe;
use rustypipe::model::richtext::ToPlaintext;
use rustypipe::model::{
    AlbumItem, ArtistItem, MusicItem, MusicPlaylistItem, Thumbnail, TrackItem, VideoItem,
};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{debug, info, warn};

const YTM_ORIGIN: &str = "https://music.youtube.com";
const WEB_REMIX_CLIENT_VERSION: &str = "1.20260301.01.00";
const ANDROID_MUSIC_CLIENT_VERSION: &str = "7.27.52";
const ANDROID_MUSIC_USER_AGENT: &str =
    "com.google.android.apps.youtube.music/7.27.52 (Linux; U; Android 14)";
const ANDROID_VR_CLIENT_VERSION: &str = "1.60.19";
const ANDROID_VR_USER_AGENT: &str = "com.google.android.apps.youtube.vr.oculus/1.60.19 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";
const IOS_AUDIO_CLIENT_VERSION: &str = "20.10.4";
const IOS_AUDIO_USER_AGENT: &str =
    "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
const IOS_VISITOR_DATA_TTL: Duration = Duration::from_secs(30 * 60);
const DIRECT_AUDIO_TIMEOUT: Duration = Duration::from_secs(6);
const PLAYLIST_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const INSTANT_SEARCH_TIMEOUT: Duration = Duration::from_secs(4);
const SPONSORBLOCK_TIMEOUT: Duration = Duration::from_millis(1500);
const DEEZER_TIMEOUT: Duration = Duration::from_millis(2200);
const MUSICBRAINZ_TIMEOUT: Duration = Duration::from_millis(2600);
const ACOUSTICBRAINZ_TIMEOUT: Duration = Duration::from_millis(2400);
const MUSICBRAINZ_USER_AGENT: &str =
    "YouTubeMusicDesktop/1.0.0 (https://github.com/ytm-desktop-player)";
const PLAYLIST_PREFETCH_TTL: Duration = Duration::from_secs(120);
const WEB_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36";

struct InFlightGuard<'a> {
    map: &'a Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    key: String,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        let notify = self
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
        if let Some(n) = notify {
            n.notify_waiters();
        }
    }
}

#[derive(Default)]
struct AuthSession {
    account_id: Option<String>,
    cookie: Option<String>,
    sapisid: Option<String>,
    auth_user: String,
    page_id: Option<String>,
    account_name: Option<String>,
    account_handle: Option<String>,
    avatar_url: Option<String>,
}

pub struct YtmService {
    rp: RustyPipe,
    session: RwLock<AuthSession>,
    session_hydrated: Arc<tokio::sync::Notify>,
    needs_hydration: AtomicBool,
    cache: Arc<AppCache>,
    in_flight_prefetch: Mutex<HashSet<String>>,
    in_flight_lyrics: Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    in_flight_features: Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    in_flight_segments: Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    playlist_fresh_at: RwLock<HashMap<String, Instant>>,
    musicbrainz_last_req: tokio::sync::Mutex<Option<Instant>>,
    cloud_history_cache: RwLock<Option<CloudHistoryCacheEntry>>,
    direct_audio_cache: RwLock<HashMap<String, (Instant, DirectAudioStream)>>,
    ios_visitor_data: RwLock<Option<(Instant, String)>>,
}

type CloudHistoryCacheEntry = (Instant, Option<String>, Vec<Track>);

impl YtmService {
    pub fn new(cache: Arc<AppCache>) -> anyhow::Result<Self> {
        // Force HTTP/1.1 on RustyPipe's client: on Android (`rustls`), `music.youtube.com`
        // resets HTTP/2 ALPN stream 1 with `PROTOCOL_ERROR` during `visitor_data` & search.
        let rp_client = reqwest::Client::builder()
            .http1_only()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(6));
        let rp = RustyPipe::builder()
            .no_storage()
            .no_reporter()
            .no_botguard()
            .timeout(Duration::from_secs(15))
            .n_http_retries(2)
            .build_with_client(rp_client)
            .map_err(|e| anyhow!("Failed initializing RustyPipe client: {e}"))?;

        Ok(Self {
            rp,
            session: RwLock::new(AuthSession {
                auth_user: "0".to_string(),
                ..Default::default()
            }),
            session_hydrated: Arc::new(tokio::sync::Notify::new()),
            needs_hydration: AtomicBool::new(false),
            cache,
            in_flight_prefetch: Mutex::new(HashSet::new()),
            in_flight_lyrics: Mutex::new(HashMap::new()),
            in_flight_features: Mutex::new(HashMap::new()),
            in_flight_segments: Mutex::new(HashMap::new()),
            playlist_fresh_at: RwLock::new(HashMap::new()),
            musicbrainz_last_req: tokio::sync::Mutex::new(None),
            cloud_history_cache: RwLock::new(None),
            direct_audio_cache: RwLock::new(HashMap::new()),
            ios_visitor_data: RwLock::new(None),
        })
    }

    fn http(&self) -> reqwest::Client {
        self.cache.http_client()
    }

    pub fn auth_status(&self) -> AuthStatus {
        let g = self.session.read().unwrap_or_else(|e| e.into_inner());
        AuthStatus {
            signed_in: g.cookie.is_some(),
            account_name: g.account_name.clone(),
            account_handle: g.account_handle.clone(),
            avatar_url: g.avatar_url.clone(),
            active_account_id: g.account_id.clone(),
            saved_accounts: Vec::new(),
        }
    }

    pub fn set_active_account_id(&self, account_id: Option<&str>) {
        let clean = account_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if let Ok(mut g) = self.session.write() {
            g.account_id = clean.clone();
        }
        self.cache.set_active_account_id(clean.as_deref());
        if let Ok(mut pf) = self.playlist_fresh_at.write() {
            pf.clear();
        }
    }

    pub fn clear_account_cache(&self, account_id: &str) {
        self.cache.clear_account_cache(account_id);
        if let Ok(mut pf) = self.playlist_fresh_at.write() {
            pf.clear();
        }
    }

    pub fn is_signed_in(&self) -> bool {
        self.session
            .read()
            .map(|g| g.cookie.is_some())
            .unwrap_or(false)
    }

    /// Synchronously restores a persisted multi-account vault entry (< 1 ms, zero network blocking)
    /// and binds its isolated SQLite cache namespace so the first UI frame is already authenticated!
    pub fn restore_account_immediately(&self, account: &PersistedAuthAccount) -> AuthStatus {
        let sapisid = if !account.sapisid.trim().is_empty() {
            account.sapisid.clone()
        } else {
            extract_cookie_value(&account.cookie_header, "SAPISID")
                .or_else(|| extract_cookie_value(&account.cookie_header, "__Secure-3PAPISID"))
                .unwrap_or_default()
        };

        if account.cookie_header.trim().is_empty() || sapisid.is_empty() {
            return AuthStatus::default();
        }

        self.cache.set_active_account_id(Some(&account.id));
        if let Ok(mut pf) = self.playlist_fresh_at.write() {
            pf.clear();
        }
        {
            let mut g = self.session.write().unwrap_or_else(|e| e.into_inner());
            g.account_id = Some(account.id.clone());
            g.cookie = Some(account.cookie_header.clone());
            g.sapisid = Some(sapisid);
            g.auth_user = "0".to_string();
            g.page_id = None;
            g.account_name = account
                .account_name
                .clone()
                .or_else(|| Some("Google Account".to_string()));
            g.account_handle = account.account_handle.clone();
            g.avatar_url = account.avatar_url.clone();
        }
        self.needs_hydration.store(true, Ordering::Release);
        self.auth_status()
    }

    /// Backward-compatible wrapper around `restore_account_immediately`.
    pub fn restore_session_immediately(&self, saved: &PersistedAuthSession) -> AuthStatus {
        let acc = PersistedAuthAccount {
            id: crate::auth::derive_account_id(
                None,
                saved.account_name.as_deref(),
                saved.avatar_url.as_deref(),
                &saved.sapisid,
            ),
            cookie_header: saved.cookie_header.clone(),
            sapisid: saved.sapisid.clone(),
            account_name: saved.account_name.clone(),
            account_handle: None,
            avatar_url: saved.avatar_url.clone(),
            updated_at: saved.updated_at,
        };
        self.restore_account_immediately(&acc)
    }

    /// Immediately switches active RustyPipe + InnerTube cookies and cache namespace to `account`.
    pub async fn activate_persisted_account(&self, account: &PersistedAuthAccount) -> AuthStatus {
        let _ = self.restore_account_immediately(account);
        if let Err(err) = tokio::time::timeout(
            Duration::from_secs(6),
            self.rp.user_auth_set_cookie(&account.cookie_header),
        )
        .await
        {
            debug!(?err, "RustyPipe cookie switch timed out");
        }
        self.needs_hydration.store(false, Ordering::Release);
        self.session_hydrated.notify_waiters();
        self.auth_status()
    }

    /// Configures RustyPipe's cookie store and refreshes profile name/handle/avatar in the background
    /// after startup restore without ever dropping the user's restored session on transient errors.
    pub async fn hydrate_saved_account(&self, saved: &PersistedAuthAccount) -> AuthStatus {
        if let Err(err) = tokio::time::timeout(
            Duration::from_secs(8),
            self.rp.user_auth_set_cookie(&saved.cookie_header),
        )
        .await
        {
            debug!(?err, "Background RustyPipe cookie hydration timed out");
        }
        self.needs_hydration.store(false, Ordering::Release);
        self.session_hydrated.notify_waiters();

        let sapisid = if !saved.sapisid.trim().is_empty() {
            saved.sapisid.clone()
        } else {
            extract_cookie_value(&saved.cookie_header, "SAPISID")
                .or_else(|| extract_cookie_value(&saved.cookie_header, "__Secure-3PAPISID"))
                .unwrap_or_default()
        };

        if !sapisid.is_empty()
            && let Ok(Ok((name_opt, handle_opt, avatar_opt, page_id))) = tokio::time::timeout(
                Duration::from_secs(8),
                self.fetch_account_profile(&saved.cookie_header, &sapisid),
            )
            .await
        {
            let mut g = self.session.write().unwrap_or_else(|e| e.into_inner());
            if g.account_id.as_deref() == Some(saved.id.as_str()) {
                if let Some(name) = name_opt {
                    g.account_name = Some(name);
                }
                if let Some(handle) = handle_opt {
                    g.account_handle = Some(handle);
                }
                if let Some(avatar) = avatar_opt {
                    g.avatar_url = Some(avatar);
                }
                if page_id.is_some() {
                    g.page_id = page_id;
                }
            }
        }

        self.auth_status()
    }

    /// Authenticates RustyPipe + direct InnerTube client using the captured Google cookies.
    pub async fn sign_in_with_cookie(&self, cookie_header: &str) -> anyhow::Result<AuthStatus> {
        let sapisid = extract_cookie_value(cookie_header, "SAPISID")
            .or_else(|| extract_cookie_value(cookie_header, "__Secure-3PAPISID"))
            .ok_or_else(|| anyhow!("Missing SAPISID session cookie"))?;

        // Configure RustyPipe's authenticated cookie session (also validates login with YouTube).
        if let Err(err) = self.rp.user_auth_set_cookie(cookie_header).await {
            warn!(?err, "RustyPipe cookie check returned warning; continuing with InnerTube session");
        }

        // Fetch authenticated account display name, handle & avatar from InnerTube `account/account_menu`.
        let (account_name, account_handle, avatar_url, page_id) = self
            .fetch_account_profile(cookie_header, &sapisid)
            .await
            .unwrap_or((Some("Google Account".to_string()), None, None, None));

        {
            let mut g = self.session.write().unwrap_or_else(|e| e.into_inner());
            g.cookie = Some(cookie_header.to_string());
            g.sapisid = Some(sapisid);
            g.auth_user = "0".to_string();
            g.page_id = page_id;
            g.account_name = account_name;
            g.account_handle = account_handle;
            g.avatar_url = avatar_url;
        }
        self.needs_hydration.store(false, Ordering::Release);
        self.session_hydrated.notify_waiters();

        Ok(self.auth_status())
    }

    pub async fn sign_out(&self) {
        let _ = self.rp.user_auth_remove_cookie().await;
        if let Ok(mut g) = self.session.write() {
            *g = AuthSession {
                auth_user: "0".to_string(),
                ..Default::default()
            };
        }
        self.needs_hydration.store(false, Ordering::Release);
        self.session_hydrated.notify_waiters();
        self.cache.clear_user_private_cache();
        self.cache.set_active_account_id(None);
        if let Ok(mut pf) = self.playlist_fresh_at.write() {
            pf.clear();
        }
    }

    /// Fetches real live YouTube Music Home (personalized shelves + Quick Picks when signed in,
    /// or real live YouTube Music Charts + Quick Picks + New Releases when browsing signed out).
    pub async fn fetch_home(&self) -> anyhow::Result<HomeFeed> {
        let liked = self.cache.liked_track_set();

        // Try direct InnerTube `FEmusic_home` first for authentic personalized YouTube Music Home.
        // Also fetch Google Cloud watch history (`FEmusic_history`) in parallel (4s timeout, 45s TTL)
        // so tracks played on iPhone/PC/TV immediately blend into Quick Picks without added latency.
        let mut quick_picks = Vec::new();
        let mut shelves = Vec::new();
        let (home_res, cloud_hist_res) = tokio::join!(
            Box::pin(self.fetch_innertube_home(&liked)),
            Box::pin(self.fetch_cloud_history(20)),
        );

        match home_res {
            Ok(feed) => {
                quick_picks = feed.quick_picks;
                shelves = feed.shelves;
            }
            Err(e) => {
                warn!(err = ?e, "Direct InnerTube FEmusic_home failed");
            }
        }

        // Enrich with live Charts / Quick Picks / New Releases if signed out or sparse.
        if quick_picks.is_empty() || shelves.len() < 3 {
            let q = self.rp.query();
            let (charts_res, albums_res) = tokio::join!(
                Box::pin(q.music_charts(None)),
                Box::pin(q.music_new_albums()),
            );

            match charts_res {
                Ok(charts) => {
                    let top: Vec<Track> = charts
                        .top_tracks
                        .into_iter()
                        .map(|t| map_track(t, &liked))
                        .collect();
                    let trending: Vec<Track> = charts
                        .trending_tracks
                        .into_iter()
                        .map(|t| map_track(t, &liked))
                        .collect();

                    if quick_picks.is_empty() {
                        quick_picks = if !top.is_empty() {
                            top.iter().take(16).cloned().collect()
                        } else {
                            trending.iter().take(16).cloned().collect()
                        };
                    }
                    if !trending.is_empty() && !shelves.iter().any(|s| s.title == "Trending Songs") {
                        shelves.push(HomeShelf {
                            title: "Trending Songs".to_string(),
                            kind: "tracks".to_string(),
                            tracks: trending,
                            albums: Vec::new(),
                            playlists: Vec::new(),
                            artists: Vec::new(),
                        });
                    }
                    if !charts.playlists.is_empty()
                        && !shelves.iter().any(|s| s.title == "Featured Charts & Mixes")
                    {
                        shelves.push(HomeShelf {
                            title: "Featured Charts & Mixes".to_string(),
                            kind: "playlists".to_string(),
                            tracks: Vec::new(),
                            albums: Vec::new(),
                            playlists: charts.playlists.into_iter().map(map_playlist).collect(),
                            artists: Vec::new(),
                        });
                    }
                    if !charts.artists.is_empty()
                        && !shelves.iter().any(|s| s.title == "Top Artists")
                    {
                        shelves.push(HomeShelf {
                            title: "Top Artists".to_string(),
                            kind: "artists".to_string(),
                            tracks: Vec::new(),
                            albums: Vec::new(),
                            playlists: Vec::new(),
                            artists: charts.artists.into_iter().map(map_artist).collect(),
                        });
                    }
                }
                Err(e) => {
                    warn!(err = ?e, "RustyPipe music_charts fallback failed");
                }
            }

            match albums_res {
                Ok(albums) => {
                    if !albums.is_empty() && !shelves.iter().any(|s| s.title == "New Releases") {
                        shelves.push(HomeShelf {
                            title: "New Releases".to_string(),
                            kind: "albums".to_string(),
                            tracks: Vec::new(),
                            albums: albums.into_iter().map(map_album).collect(),
                            playlists: Vec::new(),
                            artists: Vec::new(),
                        });
                    }
                }
                Err(e) => {
                    warn!(err = ?e, "RustyPipe music_new_albums fallback failed");
                }
            }
        }

        if quick_picks.is_empty()
            && let Some(idx) = shelves.iter().position(|s| {
                !s.tracks.is_empty()
                    && !is_forgotten_favorites_shelf(&s.title)
                    && !is_covers_and_remixes_shelf(&s.title)
            })
        {
            quick_picks = shelves.remove(idx).tracks.into_iter().take(16).collect();
        }
        if quick_picks.is_empty()
            && let Ok(vids) = Box::pin(self.rp.query().music_new_videos()).await
        {
            quick_picks = vids
                .into_iter()
                .take(16)
                .map(|t| map_track(t, &liked))
                .collect();
        }

        if quick_picks.is_empty() && shelves.is_empty() {
            return Err(anyhow!("Unable to fetch YouTube Music Home feed"));
        }

        // Remove Recap & Covers/Remixes shelves, strip any duplicate Quick picks shelf from
        // `shelves`, and blend recent listening history into Quick Picks.
        shelves = filter_home_recap_shelves(shelves);
        shelves.retain(|s| !is_quick_picks_shelf(&s.title));

        let recent_hist = {
            let local_hist = recent_history_tracks_for_quick_picks(&self.cache, 30);
            let cloud_hist = cloud_hist_res.unwrap_or_default();
            if cloud_hist.is_empty() {
                local_hist
            } else {
                let mut seen_ids: HashSet<String> = HashSet::new();
                let mut merged = Vec::with_capacity(cloud_hist.len() + local_hist.len());
                for t in cloud_hist.into_iter().chain(local_hist) {
                    if !t.id.is_empty() && seen_ids.insert(t.id.clone()) {
                        merged.push(t);
                    }
                }
                merged
            }
        };
        if !recent_hist.is_empty() {
            quick_picks = blend_quick_picks_with_history(quick_picks, recent_hist, 8, 20);
        }

        // Always enrich/restore `Forgotten favorites` at index 0 of `shelves` (right below
        // Daily Mixes) using a synchronous helper so `fetch_home` async Future stays < 16 KB.
        finalize_home_shelves_from_cache(&self.cache, &quick_picks, &mut shelves, &liked);

        let daily_mixes = Box::pin(self.build_or_load_daily_mixes(&quick_picks, &shelves)).await;

        let feed = HomeFeed {
            quick_picks,
            daily_mixes,
            shelves,
            from_cache: false,
        };
        self.cache.save_home(&feed);
        Ok(feed)
    }

    pub async fn fetch_explore(&self) -> anyhow::Result<ExploreFeed> {
        let liked = self.cache.liked_track_set();
        let q = self.rp.query();
        let (charts_res, albums_res, genres_res) = tokio::join!(
            Box::pin(q.music_charts(None)),
            Box::pin(q.music_new_albums()),
            Box::pin(q.music_genres()),
        );

        let mut feed = ExploreFeed::default();
        if let Ok(charts) = charts_res {
            feed.top_tracks = charts
                .top_tracks
                .into_iter()
                .map(|t| map_track(t, &liked))
                .collect();
            feed.trending_tracks = charts
                .trending_tracks
                .into_iter()
                .map(|t| map_track(t, &liked))
                .collect();
            feed.playlists = charts.playlists.into_iter().map(map_playlist).collect();
        }
        if let Ok(albums) = albums_res {
            feed.new_albums = albums.into_iter().map(map_album).collect();
        }
        if let Ok(genres) = genres_res {
            feed.genres = genres
                .into_iter()
                .map(|g| GenreSummary {
                    id: g.id,
                    name: g.name,
                    color_hex: format!("#{:06x}", g.color & 0x00FF_FFFF),
                })
                .collect();
        }

        feed.from_cache = false;
        self.cache.save_explore(&feed);
        Ok(feed)
    }

    /// Structured YouTube Music Search: runs Top-Result (`music_search_main`) in parallel with
    /// Songs, Albums, Artists, and Playlists so searching an artist prominently puts their
    /// Artist card at the top with their matching tracks right underneath!
    pub async fn search(&self, query: &str) -> anyhow::Result<SearchResults> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(SearchResults::default());
        }
        let liked = self.cache.liked_track_set();

        let rq = self.rp.query();
        let (main_res, tracks_res, albums_res, artists_res, playlists_res) = tokio::join!(
            Box::pin(tokio::time::timeout(
                PLAYLIST_REQUEST_TIMEOUT,
                rq.music_search_main(q)
            )),
            Box::pin(tokio::time::timeout(
                PLAYLIST_REQUEST_TIMEOUT,
                rq.music_search_tracks(q)
            )),
            Box::pin(tokio::time::timeout(
                PLAYLIST_REQUEST_TIMEOUT,
                rq.music_search_albums(q)
            )),
            Box::pin(tokio::time::timeout(
                PLAYLIST_REQUEST_TIMEOUT,
                rq.music_search_artists(q)
            )),
            Box::pin(tokio::time::timeout(
                PLAYLIST_REQUEST_TIMEOUT,
                rq.music_search_playlists(q, false)
            )),
        );

        let mut main_artist: Option<ArtistSummary> = None;
        let mut main_tracks: Vec<Track> = Vec::new();
        let mut main_albums: Vec<AlbumSummary> = Vec::new();
        let mut main_artists: Vec<ArtistSummary> = Vec::new();
        let mut main_playlists: Vec<PlaylistSummary> = Vec::new();

        match main_res {
            Ok(Ok(main)) => {
                for (idx, item) in main.items.items.into_iter().enumerate() {
                    match item {
                        MusicItem::Artist(a) => {
                            let mapped = map_artist(a);
                            if main_artist.is_none() && idx < 3 {
                                main_artist = Some(mapped.clone());
                            }
                            main_artists.push(mapped);
                        }
                        MusicItem::Track(t) => main_tracks.push(map_track(t, &liked)),
                        MusicItem::Album(a) => main_albums.push(map_album(a)),
                        MusicItem::Playlist(p) => main_playlists.push(map_playlist(p)),
                        MusicItem::User(_) => {}
                    }
                }
            }
            Ok(Err(e)) => warn!(query = q, err = ?e, "RustyPipe music_search_main failed"),
            Err(_) => warn!(query = q, "RustyPipe music_search_main timed out"),
        }

        let mut tracks: Vec<Track> = match tracks_res {
            Ok(Ok(r)) => r
                .items
                .items
                .into_iter()
                .map(|t| map_track(t, &liked))
                .collect(),
            Ok(Err(e)) => {
                warn!(query = q, err = ?e, "RustyPipe music_search_tracks failed");
                Vec::new()
            }
            Err(_) => {
                warn!(query = q, "RustyPipe music_search_tracks timed out");
                Vec::new()
            }
        };
        let mut albums: Vec<AlbumSummary> = match albums_res {
            Ok(Ok(r)) => r.items.items.into_iter().map(map_album).collect(),
            Ok(Err(e)) => {
                warn!(query = q, err = ?e, "RustyPipe music_search_albums failed");
                Vec::new()
            }
            Err(_) => {
                warn!(query = q, "RustyPipe music_search_albums timed out");
                Vec::new()
            }
        };
        let mut artists: Vec<ArtistSummary> = match artists_res {
            Ok(Ok(r)) => r.items.items.into_iter().map(map_artist).collect(),
            Ok(Err(e)) => {
                warn!(query = q, err = ?e, "RustyPipe music_search_artists failed");
                Vec::new()
            }
            Err(_) => {
                warn!(query = q, "RustyPipe music_search_artists timed out");
                Vec::new()
            }
        };
        let mut playlists: Vec<PlaylistSummary> = match playlists_res {
            Ok(Ok(r)) => r.items.items.into_iter().map(map_playlist).collect(),
            Ok(Err(e)) => {
                warn!(query = q, err = ?e, "RustyPipe music_search_playlists failed");
                Vec::new()
            }
            Err(_) => {
                warn!(query = q, "RustyPipe music_search_playlists timed out");
                Vec::new()
            }
        };

        // Merge any high-relevance tracks/artists/albums from `music_search_main` without duplicates.
        if !main_tracks.is_empty() {
            let mut seen: HashSet<String> = HashSet::new();
            let mut merged = Vec::with_capacity(main_tracks.len() + tracks.len());
            for t in main_tracks.into_iter().chain(tracks) {
                if seen.insert(t.id.clone()) {
                    merged.push(t);
                }
            }
            tracks = merged;
        }
        if artists.is_empty() {
            artists = main_artists;
        } else if let Some(ref ma) = main_artist
            && !artists.iter().any(|a| a.id == ma.id)
        {
            artists.insert(0, ma.clone());
        }
        if albums.is_empty() {
            albums = main_albums;
        }
        if playlists.is_empty() {
            playlists = main_playlists;
        }

        // Fast direct InnerTube `POST /youtubei/v1/search` fallback if RustyPipe returned empty
        // results (guarantees search never silently comes back blank!).
        if tracks.is_empty() && albums.is_empty() && artists.is_empty() && playlists.is_empty() {
            match Box::pin(self.search_innertube_fallback(q, &liked)).await {
                Ok((fb_tracks, fb_albums, fb_artists, fb_playlists)) => {
                    tracks = fb_tracks;
                    albums = fb_albums;
                    artists = fb_artists;
                    playlists = fb_playlists;
                }
                Err(e) => {
                    warn!(query = q, err = ?e, "Direct InnerTube search fallback failed");
                }
            }
        }

        let top_artist = pick_top_artist_match(q, main_artist, &artists);
        let top_track = tracks.first().cloned();

        Ok(SearchResults {
            query: q.to_string(),
            top_artist,
            top_track,
            tracks,
            albums,
            artists,
            playlists,
        })
    }

    /// Direct InnerTube `POST /youtubei/v1/search` fallback so search always returns songs,
    /// albums, artists, and playlists even if RustyPipe fails or resets on a restricted network.
    async fn search_innertube_fallback(
        &self,
        query: &str,
        liked: &HashSet<String>,
    ) -> anyhow::Result<(
        Vec<Track>,
        Vec<AlbumSummary>,
        Vec<ArtistSummary>,
        Vec<PlaylistSummary>,
    )> {
        let body = json!({
            "context": innertube_web_remix_context(),
            "query": query,
        });
        let data = self.innertube_post("search", &body).await?;
        let mut tracks = Vec::new();
        let mut albums = Vec::new();
        let mut playlists = Vec::new();
        let mut artists = Vec::new();

        let mut stack: Vec<&Value> = vec![&data];
        while let Some(node) = stack.pop() {
            match node {
                Value::Object(map) => {
                    if let Some(mrlir) = map.get("musicResponsiveListItemRenderer") {
                        if let Some(t) = parse_mrlir_track(mrlir, liked) {
                            tracks.push(t);
                            continue;
                        }
                        if let Some(nav_id) = mrlir
                            .pointer("/navigationEndpoint/browseEndpoint/browseId")
                            .and_then(Value::as_str)
                        {
                            let title = mrlir
                                .pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            let sub = mrlir
                                .pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text/runs")
                                .and_then(Value::as_array)
                                .map(|runs| {
                                    runs.iter()
                                        .filter_map(|r| r.get("text").and_then(Value::as_str))
                                        .collect::<String>()
                                })
                                .unwrap_or_default();
                            let thumb = mrlir
                                .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
                                .and_then(Value::as_array)
                                .and_then(|arr| arr.last())
                                .and_then(|v| v.get("url"))
                                .and_then(Value::as_str)
                                .map(|u| upgrade_artwork_url(u, 226))
                                .unwrap_or_default();
                            if !title.is_empty() {
                                if nav_id.starts_with("UC") {
                                    artists.push(ArtistSummary {
                                        id: nav_id.to_string(),
                                        name: title,
                                        subscribers: (!sub.is_empty()).then_some(sub),
                                        avatar_url: thumb,
                                    });
                                } else if nav_id.starts_with("MPREb_") {
                                    albums.push(AlbumSummary {
                                        id: nav_id.to_string(),
                                        title,
                                        artist: sub,
                                        year: None,
                                        artwork_url: thumb,
                                    });
                                } else if nav_id.starts_with("VL") || nav_id.starts_with("PL") || nav_id.starts_with("RDCLAK") {
                                    playlists.push(PlaylistSummary {
                                        id: nav_id.trim_start_matches("VL").to_string(),
                                        title,
                                        subtitle: sub,
                                        track_count: None,
                                        artwork_url: thumb,
                                        is_owned: false,
                                    });
                                }
                            }
                        }
                        continue;
                    }
                    if let Some(mtrir) = map.get("musicTwoRowItemRenderer") {
                        parse_mtrir(mtrir, liked, &mut tracks, &mut albums, &mut playlists, &mut artists);
                        continue;
                    }
                    for v in map.values() {
                        if matches!(v, Value::Object(_) | Value::Array(_)) {
                            stack.push(v);
                        }
                    }
                }
                Value::Array(arr) => {
                    for v in arr.iter().rev() {
                        if matches!(v, Value::Object(_) | Value::Array(_)) {
                            stack.push(v);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok((
            deduplicate_tracks_prefer_official(tracks),
            albums,
            artists,
            playlists,
        ))
    }

    /// Starts Google OAuth Device Code sign-in via RustyPipe (`google.com/device` + 8-char code).
    pub async fn start_oauth_device_login(
        &self,
    ) -> anyhow::Result<rustypipe::client::OauthDeviceCode> {
        self.rp
            .user_auth_get_code()
            .await
            .map_err(|e| anyhow!("OAuth device code request failed: {e}"))
    }

    /// Polls a pending Google OAuth Device Code login (`Ok(true)` once authorized).
    pub async fn poll_oauth_device_login(
        &self,
        code: &rustypipe::client::OauthDeviceCode,
    ) -> anyhow::Result<bool> {
        self.rp
            .user_auth_login(code)
            .await
            .map_err(|e| anyhow!("OAuth device login poll failed: {e}"))
    }

    /// Fast live instant search for the search dropdown: runs YouTube Music suggestions +
    /// top results in parallel (4s timeout) to return query completions, matching Artist,
    /// and directly playable top Songs in a single round-trip!
    pub async fn instant_search(&self, query: &str) -> InstantSearchResponse {
        let q = query.trim();
        if q.is_empty() {
            return InstantSearchResponse::default();
        }
        let liked = self.cache.liked_track_set();
        let rq = self.rp.query();

        let (sug_res, main_res) = tokio::join!(
            Box::pin(tokio::time::timeout(
                INSTANT_SEARCH_TIMEOUT,
                rq.music_search_suggestion(q)
            )),
            Box::pin(tokio::time::timeout(
                INSTANT_SEARCH_TIMEOUT,
                rq.music_search_main(q)
            )),
        );

        let mut suggestions: Vec<String> = Vec::new();
        let mut top_artist: Option<ArtistSummary> = None;
        let mut songs: Vec<Track> = Vec::new();
        let mut seen_tracks: HashSet<String> = HashSet::new();

        if let Ok(Ok(sug)) = sug_res {
            suggestions = sug.terms.into_iter().take(6).collect();
            for item in sug.items {
                match item {
                    MusicItem::Artist(a) if top_artist.is_none() => {
                        top_artist = Some(map_artist(a));
                    }
                    MusicItem::Track(t) if songs.len() < 5 => {
                        let mapped = map_track(t, &liked);
                        if seen_tracks.insert(mapped.id.clone()) {
                            songs.push(mapped);
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Ok(Ok(main)) = main_res {
            let mut candidate_artists: Vec<ArtistSummary> = Vec::new();
            for item in main.items.items {
                match item {
                    MusicItem::Artist(a) => {
                        candidate_artists.push(map_artist(a));
                    }
                    MusicItem::Track(t) if songs.len() < 5 => {
                        let mapped = map_track(t, &liked);
                        if seen_tracks.insert(mapped.id.clone()) {
                            songs.push(mapped);
                        }
                    }
                    _ => {}
                }
            }
            if top_artist.is_none() {
                top_artist = pick_top_artist_match(q, None, &candidate_artists);
            }
        }

        InstantSearchResponse {
            query: q.to_string(),
            suggestions,
            top_artist,
            songs,
        }
    }

    pub async fn search_suggestions(&self, query: &str) -> Vec<String> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        tokio::time::timeout(INSTANT_SEARCH_TIMEOUT, self.rp.query().music_search_suggestion(q))
            .await
            .ok()
            .and_then(Result::ok)
            .map(|s| s.terms)
            .unwrap_or_default()
    }

    pub async fn fetch_library(&self) -> anyhow::Result<LibraryFeed> {
        if !self.is_signed_in() {
            return Ok(LibraryFeed {
                authenticated: false,
                ..Default::default()
            });
        }

        // Wait (bounded to 4s) for background RustyPipe cookie hydration on cold startup so
        // authenticated library queries never race ahead with an empty cookie jar.
        if self.needs_hydration.load(Ordering::Acquire) {
            let waiter = self.session_hydrated.notified();
            if self.needs_hydration.load(Ordering::Acquire) {
                let _ = tokio::time::timeout(Duration::from_secs(4), waiter).await;
            }
        }

        let q = self.rp.query().authenticated();
        let (liked_res, playlists_res, albums_res, artists_res, history_res) = tokio::join!(
            Box::pin(q.music_liked_tracks()),
            Box::pin(q.music_saved_playlists()),
            Box::pin(q.music_saved_albums()),
            Box::pin(q.music_saved_artists()),
            Box::pin(q.music_history()),
        );

        let mut liked_ids = self.cache.liked_track_set();
        let mut fresh_liked_ids: Option<Vec<String>> = None;
        let liked_tracks: Vec<Track> = match liked_res {
            Ok(pl) => {
                let ids: Vec<String> = pl.tracks.items.iter().map(|t| t.id.clone()).collect();
                for id in &ids {
                    liked_ids.insert(id.clone());
                }
                fresh_liked_ids = Some(ids);
                pl.tracks
                    .items
                    .into_iter()
                    .map(|t| {
                        let mut mapped = map_track(t, &liked_ids);
                        mapped.is_liked = true;
                        mapped
                    })
                    .collect()
            }
            Err(err) => {
                warn!(?err, "Failed fetching liked tracks from RustyPipe");
                Vec::new()
            }
        };

        let account_name = self
            .session
            .read()
            .ok()
            .and_then(|g| g.account_name.clone());

        let mut playlists: Vec<PlaylistSummary> = playlists_res
            .map(|p| {
                p.items
                    .into_iter()
                    .map(|item| {
                        let ch_name = item.channel.as_ref().map(|c| c.name.as_str());
                        let is_owned = item.id.starts_with("PL")
                            && match (&account_name, ch_name) {
                                (_, None) => true,
                                (Some(acc), Some(ch)) => acc.eq_ignore_ascii_case(ch),
                                (None, Some(_)) => true,
                            };
                        let mut mapped = map_playlist(item);
                        mapped.is_owned = is_owned;
                        mapped
                    })
                    .filter(|p| !is_system_liked_playlist(&p.id, &p.title))
                    .collect()
            })
            .unwrap_or_default();
        let albums: Vec<AlbumSummary> = albums_res
            .map(|a| a.items.into_iter().map(map_album).collect())
            .unwrap_or_default();
        let artists: Vec<ArtistSummary> = artists_res
            .map(|a| a.items.into_iter().map(map_artist).collect())
            .unwrap_or_default();
        let history: Vec<Track> = history_res
            .map(|h| {
                h.items
                    .into_iter()
                    .map(|entry| map_track(entry.item, &liked_ids))
                    .collect()
            })
            .unwrap_or_default();

        self.hydrate_playlist_counts(&mut playlists);

        let all_empty = liked_tracks.is_empty()
            && playlists.is_empty()
            && albums.is_empty()
            && artists.is_empty()
            && history.is_empty();

        // Guard: NEVER wipe a non-empty cached SQLite LibraryFeed when RustyPipe returns all-empty
        // lists (e.g., transient auth/network failure during startup).
        if all_empty
            && let Some(mut cached) = self.cache.load_cached_library()
            && (!cached.liked_tracks.is_empty()
                || !cached.playlists.is_empty()
                || !cached.albums.is_empty()
                || !cached.artists.is_empty()
                || !cached.history.is_empty())
        {
            warn!("Library refresh returned all-empty lists; preserving cached SQLite library");
            cached.playlists.retain(|p| !is_system_liked_playlist(&p.id, &p.title));
            self.hydrate_playlist_counts(&mut cached.playlists);
            cached.authenticated = true;
            return Ok(cached);
        }

        if let Some(ids) = fresh_liked_ids {
            self.cache.replace_liked_tracks(&ids);
        }

        let feed = LibraryFeed {
            authenticated: true,
            liked_tracks,
            playlists,
            albums,
            artists,
            history,
            from_cache: false,
        };
        self.cache.save_library(&feed);
        Ok(feed)
    }

    /// Fills missing sidebar `track_count` values from SQLite-cached playlists (fully loaded only).
    pub fn hydrate_playlist_counts(&self, playlists: &mut [PlaylistSummary]) {
        for p in playlists.iter_mut() {
            if p.track_count.unwrap_or(0) > 0 {
                continue;
            }
            if let Some(d) = self.load_cached_playlist(&p.id)
                && d.next_continuation.is_none()
                && !d.tracks.is_empty()
            {
                p.track_count = Some(d.tracks.len() as u64);
            }
        }
    }

    /// Persists a fully loaded playlist's real track count into the cached `LibraryFeed` when the
    /// library entry has no count yet. Returns `(library_playlist_id, count)` when changed.
    pub fn record_playlist_count(&self, detail: &CollectionDetail) -> Option<(String, u64)> {
        if detail.kind != "playlist" || detail.next_continuation.is_some() || detail.tracks.is_empty()
        {
            return None;
        }
        let (clean_id, _) = normalize_playlist_ids(&detail.id);
        let count = detail.tracks.len() as u64;
        let mut feed = self.cache.load_cached_library()?;
        let mut changed: Option<(String, u64)> = None;
        for p in feed.playlists.iter_mut() {
            if normalize_playlist_ids(&p.id).0 == clean_id && p.track_count.unwrap_or(0) == 0 {
                p.track_count = Some(count);
                changed = Some((p.id.clone(), count));
                break;
            }
        }
        if changed.is_some() {
            self.cache.save_library(&feed);
        }
        changed
    }

    pub fn load_cached_playlist(&self, playlist_id: &str) -> Option<CollectionDetail> {
        let (clean_id, _) = normalize_playlist_ids(playlist_id);
        self.cache.load_cached_playlist(&clean_id)
    }

    pub fn load_cached_artist(&self, artist_id: &str) -> Option<CollectionDetail> {
        let mut detail = self.cache.load_cached_artist(artist_id.trim())?;
        detail.tracks = clean_artist_top_songs(detail.tracks);
        Some(detail)
    }

    pub fn load_cached_album(&self, album_id: &str) -> Option<CollectionDetail> {
        self.cache.load_cached_album(album_id.trim())
    }

    /// Lightweight deduplicated background playlist prefetcher (used on card hover ~150ms
    /// and low-priority startup warm-up of pinned sidebar playlists).
    pub async fn prefetch_playlist(&self, playlist_id: &str) -> Option<(String, u64)> {
        let (clean_id, _) = normalize_playlist_ids(playlist_id);
        if clean_id.is_empty() {
            return None;
        }
        // Skip if freshly synced in this session and already cached in SQLite.
        let is_fresh = self
            .playlist_fresh_at
            .read()
            .ok()
            .and_then(|m| m.get(&clean_id).copied())
            .is_some_and(|t| t.elapsed() < PLAYLIST_PREFETCH_TTL);
        if is_fresh && self.cache.load_cached_playlist(&clean_id).is_some() {
            return None;
        }
        // Deduplicate concurrent prefetches for the same playlist ID.
        {
            let mut inflight = self
                .in_flight_prefetch
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !inflight.insert(clean_id.clone()) {
                return None;
            }
        }
        let fetched = self.fetch_playlist(&clean_id).await;
        if let Ok(mut inflight) = self.in_flight_prefetch.lock() {
            inflight.remove(&clean_id);
        }
        fetched.ok().and_then(|d| self.record_playlist_count(&d))
    }

    /// Ultra-fast, zero-crash playlist loader:
    /// 1. Direct InnerTube `browse` Page 1 FIRST on our shared HTTP/2 pooled client (~250-450 ms!):
    ///    handles ALL playlists (`PL...`, `LR...`, `RD...`, `OLAK...`, `LM`), preserves mixed-album
    ///    tracks, extracts `setVideoId` for removing tracks, detects `is_owned`, and returns
    ///    `next_continuation` for lazy background streaming.
    /// 2. Falls back to RustyPipe `music_playlist` / `playlist` ONLY if direct InnerTube fails
    ///    or returns empty without header metadata.
    /// 3. Caches loaded playlists in SQLite so reopening them is instantaneous (< 20 ms).
    pub async fn fetch_playlist(&self, playlist_id: &str) -> anyhow::Result<CollectionDetail> {
        let (clean_id, browse_id) = normalize_playlist_ids(playlist_id);
        // Locally generated Daily Taste Mixes are persisted directly in SQLite.
        if clean_id.starts_with("daily_mix:") {
            return self
                .cache
                .load_cached_playlist(&clean_id)
                .ok_or_else(|| anyhow!("Daily mix {clean_id} expired — refresh Home to rebuild"));
        }
        let liked = self.cache.liked_track_set();

        // Step 1 (Fast-Path): Direct pooled HTTP/2 InnerTube Page 1 loader (~250-450ms!).
        match self
            .fetch_innertube_playlist_page1(&clean_id, &browse_id, &liked)
            .await
        {
            Ok(detail) if !detail.tracks.is_empty() || detail.is_owned => {
                self.cache.save_playlist(&clean_id, &detail);
                if let Ok(mut fresh) = self.playlist_fresh_at.write() {
                    fresh.insert(clean_id.clone(), Instant::now());
                }
                info!(
                    playlist_id = %clean_id,
                    tracks = detail.tracks.len(),
                    owned = detail.is_owned,
                    has_more = detail.next_continuation.is_some(),
                    "Loaded playlist Page 1 via fast pooled InnerTube"
                );
                return Ok(detail);
            }
            Ok(_) => {
                debug!(playlist_id = %clean_id, "Direct InnerTube returned empty non-owned playlist; trying RustyPipe fallback");
            }
            Err(err) => {
                debug!(playlist_id = %clean_id, ?err, "Direct InnerTube browse failed; trying RustyPipe fallback");
            }
        }

        // For Recap (`LR...`) and Mix (`RD...`), don't waste time on RustyPipe fallback.
        if is_recap_or_mix_playlist_id(&clean_id) {
            if let Some(cached) = self.cache.load_cached_playlist(&clean_id) {
                return Ok(cached);
            }
            return Err(anyhow!("Failed loading mix/recap playlist {clean_id}"));
        }

        let query = if self.is_signed_in() {
            self.rp.query().authenticated()
        } else {
            self.rp.query()
        };

        // Step 2: RustyPipe `music_playlist` fallback with strict 10-second timeout.
        if let Ok(Ok(pl)) =
            tokio::time::timeout(PLAYLIST_REQUEST_TIMEOUT, query.music_playlist(&clean_id)).await
            && !pl.tracks.items.is_empty()
        {
            let tracks: Vec<Track> = pl
                .tracks
                .items
                .into_iter()
                .map(|t| map_track(t, &liked))
                .collect();
            let subtitle = pl
                .channel
                .map(|c| c.name)
                .unwrap_or_else(|| {
                    format!("{} tracks", pl.track_count.unwrap_or(tracks.len() as u64))
                });
            let detail = CollectionDetail {
                id: clean_id.clone(),
                kind: "playlist".to_string(),
                title: pl.name,
                subtitle,
                description: pl.description.map(|d| d.to_plaintext()),
                artwork_url: upgrade_artwork_url(&best_thumbnail(&pl.thumbnail), 1000),
                tracks,
                albums: Vec::new(),
                playlists: pl
                    .related_playlists
                    .items
                    .into_iter()
                    .map(map_playlist)
                    .collect(),
                related_artists: Vec::new(),
                tracks_playlist_id: None,
                radio_id: None,
                next_continuation: None,
                is_owned: false,
            };
            self.cache.save_playlist(&clean_id, &detail);
            if let Ok(mut fresh) = self.playlist_fresh_at.write() {
                fresh.insert(clean_id.clone(), Instant::now());
            }
            return Ok(detail);
        }

        // Step 3: Standard YouTube playlist fallback (no single-album assertion, 10s timeout).
        if let Ok(Ok(pl)) =
            tokio::time::timeout(PLAYLIST_REQUEST_TIMEOUT, query.playlist(&clean_id)).await
            && !pl.videos.items.is_empty()
        {
            let tracks: Vec<Track> = pl
                .videos
                .items
                .into_iter()
                .map(|v| map_video_item(v, &liked))
                .collect();
            let subtitle = pl
                .channel
                .map(|c| c.name)
                .unwrap_or_else(|| format!("{} tracks", tracks.len()));
            let detail = CollectionDetail {
                id: clean_id.clone(),
                kind: "playlist".to_string(),
                title: pl.name,
                subtitle,
                description: pl.description.map(|d| d.to_plaintext()),
                artwork_url: upgrade_artwork_url(&best_thumbnail(&pl.thumbnail), 1000),
                tracks,
                albums: Vec::new(),
                playlists: Vec::new(),
                related_artists: Vec::new(),
                tracks_playlist_id: None,
                radio_id: None,
                next_continuation: None,
                is_owned: false,
            };
            self.cache.save_playlist(&clean_id, &detail);
            if let Ok(mut fresh) = self.playlist_fresh_at.write() {
                fresh.insert(clean_id.clone(), Instant::now());
            }
            return Ok(detail);
        }

        if let Some(cached) = self.cache.load_cached_playlist(&clean_id) {
            return Ok(cached);
        }
        Err(anyhow!("Failed loading playlist {clean_id}"))
    }

    /// Fetches a single lazy continuation page for a large Recap/Mix/Playlist in the background,
    /// guards against duplicate track IDs and repeat continuation tokens, and updates SQLite cache.
    pub async fn fetch_playlist_continuation(
        &self,
        playlist_id: &str,
        token: &str,
        existing_ids: &[String],
    ) -> anyhow::Result<PlaylistContinuationPage> {
        let (clean_id, _) = normalize_playlist_ids(playlist_id);
        let tok = token.trim();
        if tok.is_empty() {
            return Ok(PlaylistContinuationPage {
                playlist_id: clean_id,
                tracks: Vec::new(),
                next_continuation: None,
            });
        }

        let liked = self.cache.liked_track_set();
        let cont_body = json!({
            "context": innertube_web_remix_context(),
            "continuation": tok
        });

        let page_data = tokio::time::timeout(
            PLAYLIST_REQUEST_TIMEOUT,
            self.innertube_post("browse", &cont_body),
        )
        .await
        .map_err(|_| anyhow!("Playlist continuation timed out after 10s"))??;

        let mut seen_ids: HashSet<String> = existing_ids.iter().cloned().collect();
        let mut new_tracks: Vec<Track> = Vec::new();
        let mut next_token: Option<String> = None;

        collect_playlist_shelf_strict(
            &page_data,
            &liked,
            &mut new_tracks,
            &mut seen_ids,
            &mut next_token,
            true,
        );

        // Guard against repeat-token infinite loops or empty continuation pages.
        if new_tracks.is_empty() || next_token.as_deref() == Some(tok) {
            next_token = None;
        }

        // Merge appended tracks into SQLite cache so subsequent opens show the complete list!
        if !new_tracks.is_empty()
            && let Some(mut cached) = self.cache.load_cached_playlist(&clean_id)
        {
            let mut cached_seen: HashSet<String> =
                cached.tracks.iter().map(|t| t.id.clone()).collect();
            for t in &new_tracks {
                if cached_seen.insert(t.id.clone()) {
                    cached.tracks.push(t.clone());
                }
            }
            cached.next_continuation = next_token.clone();
            self.cache.save_playlist(&clean_id, &cached);
        }

        Ok(PlaylistContinuationPage {
            playlist_id: clean_id,
            tracks: new_tracks,
            next_continuation: next_token,
        })
    }

    pub async fn fetch_album(&self, album_id: &str) -> anyhow::Result<CollectionDetail> {
        let liked = self.cache.liked_track_set();
        let album = match tokio::time::timeout(
            PLAYLIST_REQUEST_TIMEOUT,
            self.rp.query().music_album(album_id),
        )
        .await
        {
            Ok(Ok(a)) => a,
            Ok(Err(e)) => {
                if let Some(cached) = self.cache.load_cached_album(album_id) {
                    return Ok(cached);
                }
                return Err(anyhow!("Failed loading album {album_id}: {e}"));
            }
            Err(_) => {
                if let Some(cached) = self.cache.load_cached_album(album_id) {
                    return Ok(cached);
                }
                return Err(anyhow!("Loading album {album_id} timed out"));
            }
        };

        let cover = upgrade_artwork_url(&best_thumbnail(&album.cover), 1000);
        let artist = join_artists(&album.artists);
        let album_title = album.name.clone();
        let aid = album.id.clone();

        let tracks: Vec<Track> = album
            .tracks
            .into_iter()
            .map(|t| {
                let mut m = map_track(t, &liked);
                if m.artwork_url.is_empty() {
                    m.artwork_url = cover.clone();
                }
                if m.album.is_none() {
                    m.album = Some(album_title.clone());
                }
                if m.album_id.is_none() {
                    m.album_id = Some(aid.clone());
                }
                if m.artist.is_empty() {
                    m.artist = artist.clone();
                }
                m
            })
            .collect();

        let subtitle = match album.year {
            Some(y) => format!("{artist} • {y} • {} tracks", tracks.len()),
            None => format!("{artist} • {} tracks", tracks.len()),
        };

        let detail = CollectionDetail {
            id: album.id.clone(),
            kind: "album".to_string(),
            title: album.name,
            subtitle,
            description: album.description.map(|d| d.to_plaintext()),
            artwork_url: cover,
            tracks,
            albums: album.variants.into_iter().map(map_album).collect(),
            playlists: Vec::new(),
            related_artists: Vec::new(),
            tracks_playlist_id: None,
            radio_id: None,
            next_continuation: None,
            is_owned: false,
        };
        self.cache.save_album(&detail.id, &detail);
        Ok(detail)
    }

    pub async fn fetch_artist(&self, artist_id: &str) -> anyhow::Result<CollectionDetail> {
        let clean_artist_id = artist_id.trim();
        let liked = self.cache.liked_track_set();

        let rp_res = tokio::time::timeout(
            PLAYLIST_REQUEST_TIMEOUT,
            self.rp.query().music_artist(clean_artist_id, false),
        )
        .await;

        if let Ok(Ok(artist)) = rp_res {
            let raw_tracks: Vec<Track> = artist
                .tracks
                .into_iter()
                .map(|t| map_track(t, &liked))
                .collect();
            let tracks = clean_artist_top_songs(raw_tracks);
            let subtitle = artist
                .subscriber_count
                .map(format_subscribers)
                .unwrap_or_else(|| "Artist".to_string());
            let detail = CollectionDetail {
                id: artist.id.clone(),
                kind: "artist".to_string(),
                title: artist.name,
                subtitle,
                description: artist.description,
                artwork_url: upgrade_artwork_url(&best_thumbnail(&artist.header_image), 1000),
                tracks,
                albums: artist.albums.into_iter().map(map_album).collect(),
                playlists: artist.playlists.into_iter().map(map_playlist).collect(),
                related_artists: artist.similar_artists.into_iter().map(map_artist).collect(),
                tracks_playlist_id: artist.tracks_playlist_id,
                radio_id: artist.radio_id,
                next_continuation: None,
                is_owned: false,
            };
            self.cache.save_artist(clean_artist_id, &detail);
            return Ok(detail);
        }

        // Zero-crash iterative InnerTube fallback for artist channels RustyPipe couldn't parse.
        let body = json!({
            "context": innertube_web_remix_context(),
            "browseId": clean_artist_id
        });
        match tokio::time::timeout(PLAYLIST_REQUEST_TIMEOUT, self.innertube_post("browse", &body))
            .await
        {
            Ok(Ok(data)) => {
                let detail = extract_artist_page_from_json(clean_artist_id, &data, &liked);
                if !detail.title.is_empty() {
                    self.cache.save_artist(clean_artist_id, &detail);
                    return Ok(detail);
                }
            }
            Ok(Err(err)) => {
                warn!(artist_id = %clean_artist_id, ?err, "Direct InnerTube artist fallback failed");
            }
            Err(_) => {
                warn!(artist_id = %clean_artist_id, "Direct InnerTube artist fallback timed out");
            }
        }

        if let Some(mut cached) = self.cache.load_cached_artist(clean_artist_id) {
            cached.tracks = clean_artist_top_songs(cached.tracks);
            return Ok(cached);
        }
        Err(anyhow!("Failed loading artist {clean_artist_id}"))
    }

    /// Loads an artist's expanded `tracks_playlist_id` ("Show all" Top Songs), strictly filtering
    /// out music-video clips and deduplicating to clean official studio audio tracks.
    pub async fn fetch_artist_tracks_playlist(&self, playlist_id: &str) -> anyhow::Result<Vec<Track>> {
        let detail = self.fetch_playlist(playlist_id).await?;
        Ok(clean_artist_top_songs(detail.tracks))
    }

    pub async fn fetch_genre(&self, genre_id: &str) -> anyhow::Result<CollectionDetail> {
        let genre = self
            .rp
            .query()
            .music_genre(genre_id)
            .await
            .map_err(|e| anyhow!("Failed loading genre {genre_id}: {e}"))?;

        let playlists: Vec<PlaylistSummary> = genre
            .sections
            .into_iter()
            .flat_map(|s| s.playlists)
            .map(map_playlist)
            .collect();
        let artwork = playlists
            .first()
            .map(|p| p.artwork_url.clone())
            .unwrap_or_default();

        Ok(CollectionDetail {
            id: genre.id,
            kind: "genre".to_string(),
            title: genre.name,
            subtitle: format!("{} curated playlists", playlists.len()),
            description: None,
            artwork_url: upgrade_artwork_url(&artwork, 1000),
            tracks: Vec::new(),
            albums: Vec::new(),
            playlists,
            related_artists: Vec::new(),
            tracks_playlist_id: None,
            radio_id: None,
            next_continuation: None,
            is_owned: false,
        })
    }

    /// Queries YouTube Music's `/youtubei/v1/next` endpoint with `playlistId: RDAMVM{video_id}`
    /// (`isAudioOnly: true`, `enablePersistentPlaylistPanel: true`) to build a fresh, varied
    /// song-specific Radio Mix (~35-45 candidate pool rotated across tuner modes, demoting
    /// recently played tracks, tiered time-seeded shuffle, and artist spacing!).
    pub async fn fetch_song_radio(
        &self,
        video_id: &str,
        continuation: Option<&str>,
    ) -> anyhow::Result<SongRadioResponse> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static RADIO_TUNER_ROTATION: AtomicUsize = AtomicUsize::new(0);
        const TUNER_MODES: [&str; 3] = [
            "AUTOMIX_SETTING_NORMAL",
            "AUTOMIX_SETTING_DISCOVERY",
            "AUTOMIX_SETTING_DEEP_CUTS",
        ];

        let vid = video_id.trim();
        let playlist_id = format!("RDAMVM{vid}");
        let liked = self.cache.liked_track_set();

        let tuner = if continuation.is_none() {
            let slot = RADIO_TUNER_ROTATION.fetch_add(1, Ordering::Relaxed);
            TUNER_MODES[slot % TUNER_MODES.len()]
        } else {
            "AUTOMIX_SETTING_NORMAL"
        };

        let body = if let Some(tok) = continuation.filter(|s| !s.trim().is_empty()) {
            json!({
                "context": innertube_web_remix_context(),
                "continuation": tok.trim(),
                "isAudioOnly": true,
                "enablePersistentPlaylistPanel": true
            })
        } else {
            json!({
                "context": innertube_web_remix_context(),
                "videoId": vid,
                "playlistId": playlist_id,
                "isAudioOnly": true,
                "enablePersistentPlaylistPanel": true,
                "tunerSettingValue": tuner
            })
        };

        let mut tracks: Vec<Track> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        if continuation.is_none() {
            seen_ids.insert(vid.to_string()); // Seed song is already playing at index 0!
        }
        let mut next_token: Option<String> = None;

        if let Ok(Ok(data)) = tokio::time::timeout(
            PLAYLIST_REQUEST_TIMEOUT,
            self.innertube_post("next", &body),
        )
        .await
        {
            collect_playlist_json(&data, &liked, &mut tracks, &mut seen_ids, &mut next_token);
            if next_token.as_deref() == continuation {
                next_token = None;
            }
        }

        // On initial radio launch, if page 1 returned < 35 tracks and a continuation exists,
        // fetch ONE extra page immediately to assemble a richer ~35-45 track diversity pool!
        if continuation.is_none()
            && tracks.len() < 35
            && let Some(page2_tok) = next_token.clone()
        {
            let body2 = json!({
                "context": innertube_web_remix_context(),
                "continuation": page2_tok,
                "isAudioOnly": true,
                "enablePersistentPlaylistPanel": true
            });
            if let Ok(Ok(data2)) = tokio::time::timeout(
                Duration::from_secs(4),
                self.innertube_post("next", &body2),
            )
            .await
            {
                let mut tok2: Option<String> = None;
                collect_playlist_json(&data2, &liked, &mut tracks, &mut seen_ids, &mut tok2);
                next_token = tok2.filter(|t| t != &page2_tok);
            }
        }

        // Fallback to RustyPipe's music_radio_track if direct /next returned empty on initial page.
        if tracks.is_empty()
            && continuation.is_none()
            && let Ok(Ok(paginator)) = tokio::time::timeout(
                PLAYLIST_REQUEST_TIMEOUT,
                Box::pin(self.rp.query().music_radio_track(vid)),
            )
            .await
        {
            for t in paginator.items {
                if seen_ids.insert(t.id.clone()) {
                    tracks.push(map_track(t, &liked));
                }
            }
        }

        // When `prefer_audio_version` is enabled, upgrade Music Videos & uploader-channel
        // `"Artist - Title"` entries in the radio pool to verified Official Studio Audio
        // (bounded to 4 concurrent heap-boxed lookups inside a 2.5s budget) BEFORE deduplicating!
        if self.cache.load_settings().prefer_audio_version && !tracks.is_empty() {
            let upgrade_indices: Vec<(usize, Track)> = tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    (track_looks_like_video(t) || track_looks_like_uploader_channel(t))
                        && !track_has_unique_non_studio_edit(&t.title)
                })
                .take(8)
                .map(|(i, t)| (i, t.clone()))
                .collect();

            if !upgrade_indices.is_empty() {
                let sem = Arc::new(tokio::sync::Semaphore::new(4));
                let _ = tokio::time::timeout(
                    Duration::from_millis(2500),
                    Box::pin(async {
                        let mut futs = Vec::with_capacity(upgrade_indices.len());
                        for (idx, trk) in upgrade_indices {
                            let sem_c = Arc::clone(&sem);
                            futs.push(Box::pin(async move {
                                let Ok(_permit) = sem_c.acquire_owned().await else {
                                    return (idx, None);
                                };
                                let upgraded =
                                    Box::pin(self.find_canonical_studio_audio(&trk)).await;
                                (idx, upgraded)
                            }));
                        }
                        let mut upgraded_pairs: Vec<(usize, Option<Track>)> =
                            Vec::with_capacity(futs.len());
                        let mut iter = futs.into_iter();
                        loop {
                            let a = iter.next();
                            let b = iter.next();
                            let c = iter.next();
                            let d = iter.next();
                            if a.is_none() {
                                break;
                            }
                            let (ra, rb, rc, rd) = tokio::join!(
                                async {
                                    match a {
                                        Some(f) => Some(f.await),
                                        None => None,
                                    }
                                },
                                async {
                                    match b {
                                        Some(f) => Some(f.await),
                                        None => None,
                                    }
                                },
                                async {
                                    match c {
                                        Some(f) => Some(f.await),
                                        None => None,
                                    }
                                },
                                async {
                                    match d {
                                        Some(f) => Some(f.await),
                                        None => None,
                                    }
                                },
                            );
                            for item in [ra, rb, rc, rd].into_iter().flatten() {
                                upgraded_pairs.push(item);
                            }
                        }
                        for (idx, alt_opt) in upgraded_pairs {
                            if let Some(alt) = alt_opt
                                && idx < tracks.len()
                            {
                                tracks[idx] = alt;
                            }
                        }
                    }),
                )
                .await;
            }
        }

        // Deduplicate radio tracks by canonical (title, primary_artist) keeping official square-art audio,
        // then demote recently played songs (last 3 hours), apply time-seeded tiered shuffle, and space artists!
        let deduped = deduplicate_tracks_prefer_official(tracks);
        let (recent_ids, recent_pairs) = self.cache.recent_played_tracks(10_800, 60);
        let recent_canonical: HashSet<(String, String)> = recent_pairs
            .iter()
            .map(|(t, a)| canonical_track_key(t, a))
            .filter(|(t, _)| !t.is_empty())
            .collect();
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
            ^ (RADIO_TUNER_ROTATION.load(Ordering::Relaxed) as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let varied = diversify_radio_candidates(deduped, &recent_ids, &recent_canonical, seed);

        info!(
            video_id = vid,
            tuner,
            radio_tracks = varied.len(),
            has_more = next_token.is_some(),
            "Fetched fresh diversified song-specific RDAMVM radio mix"
        );

        Ok(SongRadioResponse {
            video_id: vid.to_string(),
            playlist_id,
            tracks: varied,
            next_continuation: next_token,
        })
    }

    /// Convenience wrapper returning just the tailored radio tracks for `AudioEngine`.
    pub async fn fetch_radio_queue(&self, track_id: &str) -> Vec<Track> {
        self.fetch_song_radio(track_id, None)
            .await
            .map(|r| r.tracks)
            .unwrap_or_default()
    }

    /// Queries the free public Deezer API (`search` -> `track/{id}`) with a strict 2.2s
    /// non-blocking timeout, in-flight request deduplication, and SQLite cache (`features_v1:{video_id}`)
    /// to retrieve exact BPM and ReplayGain loudness (`gain_db`) for beat-matched Automix.
    /// NEVER caches `bpm: 0.0` on network timeouts, HTTP 429/5xx, or Deezer rate-limit responses.
    pub async fn fetch_track_audio_features(&self, track: &Track) -> TrackAudioFeatures {
        let vid = track.id.trim();
        if vid.is_empty() {
            return TrackAudioFeatures::default();
        }
        if let Some(cached) = self.cache.load_cached_audio_features(vid) {
            return cached;
        }

        // Deduplicate concurrent lookups for the same video ID.
        let waiter = {
            let mut map = self
                .in_flight_features
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(notify) = map.get(vid) {
                Some(Arc::clone(notify).notified_owned())
            } else {
                map.insert(vid.to_string(), Arc::new(tokio::sync::Notify::new()));
                None
            }
        };
        if let Some(w) = waiter {
            let _ = tokio::time::timeout(Duration::from_secs(5), w).await;
            return self
                .cache
                .load_cached_audio_features(vid)
                .unwrap_or_else(|| TrackAudioFeatures {
                    video_id: vid.to_string(),
                    ..Default::default()
                });
        }
        let _guard = InFlightGuard {
            map: &self.in_flight_features,
            key: vid.to_string(),
        };

        let (clean_title, artists, speed_modified) =
            extract_query_title_and_artists(&track.title, &track.artist);
        let primary_artist = artists.first().cloned().unwrap_or_default();
        if clean_title.is_empty() {
            return TrackAudioFeatures {
                video_id: vid.to_string(),
                ..Default::default()
            };
        }

        let query = if primary_artist.is_empty() {
            clean_title.clone()
        } else {
            format!("{clean_title} {primary_artist}")
        };

        let search_val = match self
            .http()
            .get("https://api.deezer.com/search")
            .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
            .query(&[("q", query.as_str()), ("limit", "6")])
            .timeout(DEEZER_TIMEOUT)
            .send()
            .await
        {
            Ok(resp) if resp.status() == reqwest::StatusCode::OK => {
                resp.json::<Value>().await.ok()
            }
            _ => None,
        };

        // Never cache transient errors, timeouts, 429/5xx, or Deezer JSON quota errors.
        let Some(search_json) = search_val.filter(|v| v.get("error").is_none()) else {
            return TrackAudioFeatures {
                video_id: vid.to_string(),
                ..Default::default()
            };
        };

        // Slowed/sped-up edits shift track duration by ~15-30% compared to the studio master,
        // so pass `0` duration filter when speed-modified to still recover key & ReplayGain!
        let deezer_dur_hint = if speed_modified { 0 } else { track.duration_secs };
        let Some(deezer_id) = pick_best_deezer_track_id(
            &search_json,
            &clean_title,
            &artists,
            deezer_dur_hint,
        ) else {
            // Try MusicBrainz + AcousticBrainz by title/artist before caching negative lookup.
            let (mb_key, mb_bpm) = self
                .lookup_camelot_and_bpm(None, &clean_title, &primary_artist)
                .await;
            let features = TrackAudioFeatures {
                video_id: vid.to_string(),
                bpm: if speed_modified { 0.0 } else { mb_bpm.unwrap_or(0.0) },
                gain_db: None,
                camelot_key: mb_key,
                ..Default::default()
            };
            self.cache.save_audio_features(vid, &features);
            return features;
        };

        let detail_url = format!("https://api.deezer.com/track/{deezer_id}");
        let detail_val = match self
            .http()
            .get(&detail_url)
            .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
            .timeout(DEEZER_TIMEOUT)
            .send()
            .await
        {
            Ok(resp) if resp.status() == reqwest::StatusCode::OK => {
                resp.json::<Value>().await.ok()
            }
            _ => None,
        };

        // Only cache detail results when Deezer returned a genuine HTTP 200 without JSON error.
        let Some(detail_json) = detail_val.filter(|v| v.get("error").is_none()) else {
            return TrackAudioFeatures {
                video_id: vid.to_string(),
                bpm: 0.0,
                gain_db: None,
                camelot_key: None,
                ..Default::default()
            };
        };

        let mut features = parse_deezer_track_features(vid, &detail_json);
        let isrc = detail_json
            .get("isrc")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // Enrich with musical Camelot key (and fallback BPM when Deezer has bpm=0) via
        // free CC0 MusicBrainz ISRC -> AcousticBrainz low-level analysis!
        if !self.cache.load_settings().data_saver {
            let (ab_key, ab_bpm) = self
                .lookup_camelot_and_bpm(isrc, &clean_title, &primary_artist)
                .await;
            if ab_key.is_some() {
                features.camelot_key = ab_key;
            }
            if features.bpm < 45.0
                && let Some(bpm_val) = ab_bpm
                && (45.0..=240.0).contains(&bpm_val)
            {
                features.bpm = bpm_val;
            }
        }

        if speed_modified {
            // Original studio BPM does not match a slowed/sped-up upload — zero BPM so live
            // WASAPI beat analysis supplies the track's true real-time tempo while preserving key/gain!
            features.bpm = 0.0;
        }

        self.cache.save_audio_features(vid, &features);
        debug!(
            video_id = vid,
            bpm = features.bpm,
            gain_db = ?features.gain_db,
            camelot_key = ?features.camelot_key,
            "Fetched BPM, ReplayGain & Camelot harmonic features"
        );
        features
    }

    /// Politely queries free public CC0 MusicBrainz (by ISRC first, else title+artist) ->
    /// AcousticBrainz `/api/v1/low-level` to obtain authentic Camelot musical key (`12A`, `8B`)
    /// and fallback BPM without any API keys!
    async fn lookup_camelot_and_bpm(
        &self,
        isrc: Option<&str>,
        clean_title: &str,
        primary_artist: &str,
    ) -> (Option<String>, Option<f32>) {
        // Respect MusicBrainz 1 req/sec public API etiquette across concurrent lookahead tasks.
        {
            let mut last_guard = self.musicbrainz_last_req.lock().await;
            if let Some(prev) = *last_guard {
                let elapsed = prev.elapsed();
                if elapsed < Duration::from_millis(1050) {
                    tokio::time::sleep(Duration::from_millis(1050) - elapsed).await;
                }
            }
            *last_guard = Some(Instant::now());
        }

        let mb_json: Option<Value> = if let Some(code) = isrc {
            let url = format!("https://musicbrainz.org/ws/2/isrc/{code}?fmt=json");
            match self
                .http()
                .get(&url)
                .header(USER_AGENT, MUSICBRAINZ_USER_AGENT)
                .timeout(MUSICBRAINZ_TIMEOUT)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
                _ => None,
            }
        } else if !clean_title.is_empty() && !primary_artist.is_empty() {
            let lucene_q = format!(
                "recording:\"{}\" AND artist:\"{}\"",
                clean_title.replace('"', ""),
                primary_artist.replace('"', "")
            );
            match self
                .http()
                .get("https://musicbrainz.org/ws/2/recording")
                .header(USER_AGENT, MUSICBRAINZ_USER_AGENT)
                .query(&[("query", lucene_q.as_str()), ("fmt", "json"), ("limit", "3")])
                .timeout(MUSICBRAINZ_TIMEOUT)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
                _ => None,
            }
        } else {
            None
        };

        let Some(mb_val) = mb_json else {
            return (None, None);
        };
        let mbids: Vec<&str> = mb_val
            .get("recordings")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| r.get("id").and_then(Value::as_str))
                    .take(4)
                    .collect()
            })
            .unwrap_or_default();
        if mbids.is_empty() {
            return (None, None);
        }

        let joined_ids = mbids.join(";");
        let ab_val = match self
            .http()
            .get("https://acousticbrainz.org/api/v1/low-level")
            .header(USER_AGENT, MUSICBRAINZ_USER_AGENT)
            .query(&[("recording_ids", joined_ids.as_str())])
            .timeout(ACOUSTICBRAINZ_TIMEOUT)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
            _ => None,
        };

        let Some(ab_json) = ab_val else {
            return (None, None);
        };
        parse_acousticbrainz_low_level(&ab_json)
    }

    /// Builds (or serves from today's SQLite cache) the Home screen's **"Daily Mixes For You"**
    /// shelf combining:
    /// 1. 3–5 tailored Genre/Vibe Daily Mixes analyzed dynamically from the user's real Liked Songs
    ///    & Listening History (enriched with live YTM song radio when a taste bucket is small), AND
    /// 2. YouTube Music's own personalized mixes surfaced on Home (`My Mix 1..7`, `My Supermix`,
    ///    `Replay Mix`, `Discover Mix`, localized Ukrainian mixes).
    pub async fn build_or_load_daily_mixes(
        &self,
        quick_picks: &[Track],
        shelves: &[HomeShelf],
    ) -> Vec<DailyMix> {
        let today = today_date_key();
        let cached_lib = self.cache.load_cached_library();
        let has_lib_seeds = cached_lib
            .as_ref()
            .is_some_and(|l| !l.liked_tracks.is_empty() || !l.history.is_empty());

        if let Some(cached) = self.cache.load_daily_mixes(&today)
            && !cached.is_empty()
        {
            // If user already has library tracks, make sure cached mixes include local genre mixes
            // (and aren't stale signed-out mixes from before library sync finished).
            let has_local = cached.iter().any(|m| m.is_local_mix);
            if !has_lib_seeds || has_local {
                return cached;
            }
        }

        // Gather real YTM personalized mixes already parsed from FEmusic_home shelves (0 extra HTTP calls!).
        let ytm_mixes = extract_ytm_personalized_mixes(shelves);

        // Gather user's real Liked Songs + Listening History (falling back to Quick Picks + Home shelves).
        let mut seed_tracks: Vec<Track> = Vec::new();
        if let Some(lib) = cached_lib {
            seed_tracks.extend(lib.liked_tracks);
            seed_tracks.extend(lib.history);
        }
        if seed_tracks.len() < 12 {
            seed_tracks.extend(quick_picks.iter().cloned());
            for shelf in shelves {
                if shelf.kind == "tracks" {
                    seed_tracks.extend(shelf.tracks.iter().cloned());
                }
            }
        }
        let deduped_seeds = deduplicate_tracks_prefer_official(seed_tracks);

        // Cluster user's tracks into 3–5 distinct taste/genre buckets!
        let mut clusters = build_taste_daily_clusters(&deduped_seeds, &today);

        // Gently enrich any smaller cluster (< 14 tracks) via up to 3 parallel lightweight song-radio calls
        // (skipped on Android TV to eliminate cold-start RDAMVM stampede & when Data Saver is enabled!).
        if !cfg!(target_os = "android") && !self.cache.load_settings().data_saver {
            let mut enrich_targets: Vec<(usize, String)> = Vec::new();
            for (idx, cluster) in clusters.iter().enumerate() {
                if cluster.tracks.len() < 14
                    && let Some(seed) = cluster.tracks.first()
                    && enrich_targets.len() < 3
                {
                    enrich_targets.push((idx, seed.id.clone()));
                }
            }
            if !enrich_targets.is_empty() {
                let mut iter = enrich_targets.into_iter();
                let t0 = iter.next();
                let t1 = iter.next();
                let t2 = iter.next();
                let run_one = |item: Option<(usize, String)>| {
                    Box::pin(async move {
                        match item {
                            Some((c_idx, vid)) => {
                                Some((c_idx, Box::pin(self.fetch_radio_queue(&vid)).await))
                            }
                            None => None,
                        }
                    })
                };
                let (r0, r1, r2) = tokio::join!(run_one(t0), run_one(t1), run_one(t2));
                for (c_idx, extra) in [r0, r1, r2].into_iter().flatten() {
                    if let Some(cluster) = clusters.get_mut(c_idx) {
                        for t in extra {
                            if cluster.tracks.len() >= 24 {
                                break;
                            }
                            if !cluster
                                .tracks
                                .iter()
                                .any(|e| tracks_are_canonical_duplicates(e, &t))
                            {
                                cluster.tracks.push(t);
                            }
                        }
                    }
                }
            }
        }

        let mut mixes: Vec<DailyMix> = Vec::new();
        for (i, cluster) in clusters.into_iter().take(5).enumerate() {
            if cluster.tracks.is_empty() {
                continue;
            }
            let deduped_tracks = deduplicate_tracks_prefer_official(cluster.tracks);
            let mix_id = format!("daily_mix:{today}:{}_{i}", cluster.slug);
            let artwork = deduped_tracks
                .first()
                .map(|t| upgrade_artwork_url(&t.artwork_url, 600))
                .unwrap_or_default();
            let featured = summarize_featured_artists(&deduped_tracks, 3);
            let subtitle = if featured.is_empty() {
                format!("{} songs · Refreshed daily", deduped_tracks.len())
            } else {
                featured.clone()
            };
            let track_count = deduped_tracks.len();

            let detail = CollectionDetail {
                id: mix_id.clone(),
                kind: "playlist".to_string(),
                title: cluster.title.clone(),
                subtitle: format!("Personalized Daily Mix · {subtitle}"),
                description: Some(format!(
                    "Built from your listening taste for {today} ({track_count} deduplicated tracks)."
                )),
                artwork_url: upgrade_artwork_url(&artwork, 1000),
                tracks: deduped_tracks,
                albums: Vec::new(),
                playlists: Vec::new(),
                related_artists: Vec::new(),
                tracks_playlist_id: None,
                radio_id: None,
                next_continuation: None,
                is_owned: false,
            };
            self.cache.save_playlist(&mix_id, &detail);

            mixes.push(DailyMix {
                id: mix_id,
                title: cluster.title,
                subtitle,
                badge: format!("Daily Mix {}", i + 1),
                accent_hex: cluster.accent_hex.to_string(),
                artwork_url: artwork,
                is_local_mix: true,
                track_count,
            });
        }

        // Append YouTube Music's real personalized mixes (My Mix 1..7, Supermix, Replay Mix, Discover Mix).
        for ym in ytm_mixes.into_iter().take(5) {
            if !mixes.iter().any(|m| m.id == ym.id) {
                mixes.push(ym);
            }
        }

        if !mixes.is_empty() {
            self.cache.save_daily_mixes(&today, &mixes);
        }
        mixes
    }

    /// Queries the public SponsorBlock API (`category=music_offtopic`) with a strict 1.5s
    /// non-blocking timeout, in-flight deduplication, & SQLite cache to detect exact non-music
    /// intro & outro timestamps for Smart Automix melody-aware blending.
    pub async fn fetch_track_segments(
        &self,
        video_id: &str,
        fallback_duration_secs: f64,
    ) -> TrackSegments {
        let vid = video_id.trim();
        if vid.is_empty() {
            return TrackSegments::default();
        }
        if let Some(cached) = self.cache.load_cached_segments(vid) {
            return cached;
        }

        let waiter = {
            let mut map = self
                .in_flight_segments
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(notify) = map.get(vid) {
                Some(Arc::clone(notify).notified_owned())
            } else {
                map.insert(vid.to_string(), Arc::new(tokio::sync::Notify::new()));
                None
            }
        };
        if let Some(w) = waiter {
            let _ = tokio::time::timeout(Duration::from_secs(4), w).await;
            return self
                .cache
                .load_cached_segments(vid)
                .unwrap_or_else(|| TrackSegments {
                    video_id: vid.to_string(),
                    ..Default::default()
                });
        }
        let _guard = InFlightGuard {
            map: &self.in_flight_segments,
            key: vid.to_string(),
        };

        let url = format!(
            "https://sponsor.ajay.app/api/skipSegments?videoID={vid}&category=music_offtopic"
        );
        let resp = match self
            .http()
            .get(&url)
            .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
            .timeout(SPONSORBLOCK_TIMEOUT)
            .send()
            .await
        {
            Ok(r) => r,
            Err(err) => {
                debug!(?err, video_id = vid, "SponsorBlock request skipped/timed out");
                return TrackSegments {
                    video_id: vid.to_string(),
                    ..Default::default()
                };
            }
        };

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            let empty = TrackSegments {
                video_id: vid.to_string(),
                intro_start_secs: 0.0,
                intro_end_secs: 0.0,
                outro_start_secs: None,
            };
            self.cache.save_segments(vid, &empty);
            return empty;
        }

        if !resp.status().is_success() {
            return TrackSegments {
                video_id: vid.to_string(),
                ..Default::default()
            };
        }

        match resp.json::<Value>().await {
            Ok(val) => {
                let seg = parse_sponsorblock_segments(vid, &val, fallback_duration_secs);
                self.cache.save_segments(vid, &seg);
                seg
            }
            Err(_) => TrackSegments {
                video_id: vid.to_string(),
                ..Default::default()
            },
        }
    }

    // ── Authenticated Custom Playlist CRUD (Synced With YouTube Music Account) ──────────

    pub async fn create_playlist(
        &self,
        title: &str,
        description: &str,
        privacy: &str,
    ) -> anyhow::Result<PlaylistSummary> {
        if !self.is_signed_in() {
            return Err(anyhow!("Sign in with Google to create playlists"));
        }
        let clean_title = title.trim();
        if clean_title.is_empty() {
            return Err(anyhow!("Playlist title cannot be empty"));
        }
        let privacy_status = match privacy.trim().to_ascii_uppercase().as_str() {
            "PUBLIC" => "PUBLIC",
            "UNLISTED" => "UNLISTED",
            _ => "PRIVATE",
        };
        let body = json!({
            "context": innertube_web_remix_context(),
            "title": clean_title,
            "description": description.trim(),
            "privacyStatus": privacy_status
        });
        let data = self.innertube_post("playlist/create", &body).await?;
        let playlist_id = data
            .get("playlistId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("YouTube Music did not return a playlistId"))?
            .to_string();

        let privacy_label = match privacy_status {
            "PUBLIC" => "Public",
            "UNLISTED" => "Unlisted",
            _ => "Private",
        };
        let summary = PlaylistSummary {
            id: playlist_id.clone(),
            title: clean_title.to_string(),
            subtitle: format!("{privacy_label} • 0 songs"),
            track_count: Some(0),
            artwork_url: String::new(),
            is_owned: true,
        };
        let detail = CollectionDetail {
            id: playlist_id.clone(),
            kind: "playlist".to_string(),
            title: clean_title.to_string(),
            subtitle: privacy_label.to_string(),
            description: (!description.trim().is_empty()).then(|| description.trim().to_string()),
            artwork_url: String::new(),
            tracks: Vec::new(),
            albums: Vec::new(),
            playlists: Vec::new(),
            related_artists: Vec::new(),
            tracks_playlist_id: None,
            radio_id: None,
            next_continuation: None,
            is_owned: true,
        };
        self.cache.save_playlist(&playlist_id, &detail);
        self.cache.cache_add_playlist_summary(&summary);
        info!(playlist_id = %playlist_id, title = %clean_title, "Created new YouTube Music playlist");
        Ok(summary)
    }

    pub async fn add_track_to_playlist(
        &self,
        playlist_id: &str,
        track: &Track,
    ) -> anyhow::Result<Option<String>> {
        if !self.is_signed_in() {
            return Err(anyhow!("Sign in with Google to edit playlists"));
        }
        let (clean_id, _) = normalize_playlist_ids(playlist_id);
        let body = json!({
            "context": innertube_web_remix_context(),
            "playlistId": clean_id,
            "actions": [{
                "action": "ACTION_ADD_VIDEO",
                "addedVideoId": track.id
            }]
        });
        let data = self.innertube_post("browse/edit_playlist", &body).await?;
        if let Some(status) = data.get("status").and_then(Value::as_str)
            && status != "STATUS_SUCCEEDED"
        {
            return Err(anyhow!("Failed adding song to playlist ({status})"));
        }

        let added_set_video_id = data
            .pointer("/playlistEditResults/0/playlistEditVideoAddedResultData/setVideoId")
            .and_then(Value::as_str)
            .map(ToString::to_string);

        let mut cached_track = track.clone();
        if added_set_video_id.is_some() {
            cached_track.set_video_id = added_set_video_id.clone();
        }
        self.cache.cache_add_track_to_playlist(&clean_id, &cached_track);
        info!(playlist_id = %clean_id, track_id = %track.id, "Added track to YouTube Music playlist");
        Ok(added_set_video_id)
    }

    pub async fn remove_track_from_playlist(
        &self,
        playlist_id: &str,
        video_id: &str,
        set_video_id: Option<&str>,
    ) -> anyhow::Result<()> {
        if !self.is_signed_in() {
            return Err(anyhow!("Sign in with Google to edit playlists"));
        }
        let (clean_id, browse_id) = normalize_playlist_ids(playlist_id);

        // Resolve `setVideoId` from caller, SQLite cache, or live InnerTube playlist refresh.
        let mut resolved_svid = set_video_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        if resolved_svid.is_none()
            && let Some(cached) = self.cache.load_cached_playlist(&clean_id)
        {
            resolved_svid = cached
                .tracks
                .iter()
                .find(|t| t.id == video_id && t.set_video_id.is_some())
                .and_then(|t| t.set_video_id.clone());
        }

        if resolved_svid.is_none() {
            let liked = self.cache.liked_track_set();
            if let Ok(fresh) = self
                .fetch_innertube_playlist_page1(&clean_id, &browse_id, &liked)
                .await
            {
                resolved_svid = fresh
                    .tracks
                    .iter()
                    .find(|t| t.id == video_id && t.set_video_id.is_some())
                    .and_then(|t| t.set_video_id.clone());
            }
        }

        let svid = resolved_svid.ok_or_else(|| {
            anyhow!("Unable to locate playlist entry ID (only playlists you own can be edited)")
        })?;

        let body = json!({
            "context": innertube_web_remix_context(),
            "playlistId": clean_id,
            "actions": [{
                "action": "ACTION_REMOVE_VIDEO",
                "setVideoId": svid,
                "removedVideoId": video_id
            }]
        });
        let data = self.innertube_post("browse/edit_playlist", &body).await?;
        if let Some(status) = data.get("status").and_then(Value::as_str)
            && status != "STATUS_SUCCEEDED"
        {
            return Err(anyhow!("Failed removing song from playlist ({status})"));
        }

        self.cache
            .cache_remove_track_from_playlist(&clean_id, video_id, Some(&svid));
        info!(playlist_id = %clean_id, video_id, "Removed track from YouTube Music playlist");
        Ok(())
    }

    pub async fn rename_playlist(&self, playlist_id: &str, new_title: &str) -> anyhow::Result<()> {
        if !self.is_signed_in() {
            return Err(anyhow!("Sign in with Google to rename playlists"));
        }
        let clean_title = new_title.trim();
        if clean_title.is_empty() {
            return Err(anyhow!("Playlist title cannot be empty"));
        }
        let (clean_id, _) = normalize_playlist_ids(playlist_id);
        let body = json!({
            "context": innertube_web_remix_context(),
            "playlistId": clean_id,
            "actions": [{
                "action": "ACTION_SET_PLAYLIST_NAME",
                "playlistName": clean_title
            }]
        });
        let data = self.innertube_post("browse/edit_playlist", &body).await?;
        if let Some(status) = data.get("status").and_then(Value::as_str)
            && status != "STATUS_SUCCEEDED"
        {
            return Err(anyhow!("Failed renaming playlist ({status})"));
        }

        self.cache.cache_rename_playlist(&clean_id, clean_title);
        info!(playlist_id = %clean_id, new_title = %clean_title, "Renamed YouTube Music playlist");
        Ok(())
    }

    pub async fn delete_playlist(&self, playlist_id: &str) -> anyhow::Result<()> {
        if !self.is_signed_in() {
            return Err(anyhow!("Sign in with Google to delete playlists"));
        }
        let (clean_id, _) = normalize_playlist_ids(playlist_id);
        let body = json!({
            "context": innertube_web_remix_context(),
            "playlistId": clean_id
        });
        self.innertube_post("playlist/delete", &body).await?;
        self.cache.cache_delete_playlist(&clean_id);
        if let Ok(mut fresh) = self.playlist_fresh_at.write() {
            fresh.remove(&clean_id);
        }
        info!(playlist_id = %clean_id, "Deleted YouTube Music playlist");
        Ok(())
    }

    // ── Stage 2: Duplicate Cleaner, Playlist Export/Import, New Releases, Version Switch,
    //    Lyrics Translation & Search by Lyrics ──────────────────────────────────────────────

    /// Scans a playlist (loading up to 2 continuation pages if needed) and groups BOTH exact
    /// duplicate `videoId`s and canonical Audio/Video duplicates via `tracks_are_canonical_duplicates`.
    pub async fn find_playlist_duplicates(
        &self,
        playlist_id: &str,
    ) -> anyhow::Result<Vec<DuplicateTrackGroup>> {
        let (clean_id, _) = normalize_playlist_ids(playlist_id);
        let mut detail = self.fetch_playlist(&clean_id).await?;
        let mut next_tok = detail.next_continuation.clone();
        let mut pages = 0u8;
        while let Some(tok) = next_tok
            && pages < 2
        {
            pages += 1;
            let existing: Vec<String> = detail.tracks.iter().map(|t| t.id.clone()).collect();
            match self
                .fetch_playlist_continuation(&clean_id, &tok, &existing)
                .await
            {
                Ok(page) => {
                    detail.tracks.extend(page.tracks);
                    next_tok = page.next_continuation;
                }
                Err(_) => break,
            }
        }
        Ok(detect_playlist_duplicates(&detail.tracks))
    }

    /// Resolves a playlist's tracks (including Liked Music `"LM"` and Smart Playlists `"smart:*"`)
    /// and formats them as JSON, CSV, or M3U8.
    pub async fn export_playlist_content(
        &self,
        playlist_id: &str,
        format: &str,
    ) -> anyhow::Result<(String, String, &'static str)> {
        let detail = if playlist_id.starts_with("smart:") {
            self.cache
                .evaluate_smart_playlist(playlist_id)
                .ok_or_else(|| anyhow!("Smart playlist not found"))?
        } else if playlist_id.eq_ignore_ascii_case("LM") {
            let lib = self.cache.load_cached_library();
            let tracks = lib.map(|l| l.liked_tracks).unwrap_or_default();
            if !tracks.is_empty() {
                CollectionDetail {
                    id: "LM".to_string(),
                    kind: "playlist".to_string(),
                    title: "Liked Music".to_string(),
                    subtitle: format!("{} songs", tracks.len()),
                    description: None,
                    artwork_url: String::new(),
                    tracks,
                    albums: Vec::new(),
                    playlists: Vec::new(),
                    related_artists: Vec::new(),
                    tracks_playlist_id: None,
                    radio_id: None,
                    next_continuation: None,
                    is_owned: false,
                }
            } else {
                self.fetch_playlist("LM").await?
            }
        } else if playlist_id.starts_with("MPREb_") {
            if let Some(cached) = self.load_cached_album(playlist_id)
                && !cached.tracks.is_empty()
            {
                cached
            } else {
                self.fetch_album(playlist_id).await?
            }
        } else if let Some(cached) = self.load_cached_playlist(playlist_id)
            && !cached.tracks.is_empty()
        {
            cached
        } else {
            self.fetch_playlist(playlist_id).await?
        };
        let (content, ext) = format_playlist_export(&detail.title, &detail.tracks, format)?;
        Ok((detail.title, content, ext))
    }

    /// Parses `.json`, `.csv`, or `.m3u8` playlist content, resolves entries to playable YouTube
    /// Music tracks (reusing direct YouTube `videoId`s or politely searching `Artist - Title`
    /// with a 200ms throttle), emits live progress callbacks, and creates an owned YTM playlist
    /// when signed in.
    pub async fn import_playlist_content<F>(
        &self,
        name: &str,
        format: &str,
        content: &str,
        mut on_progress: F,
    ) -> anyhow::Result<ImportPlaylistResult>
    where
        F: FnMut(ImportProgressEvent),
    {
        let clean_name = name.trim();
        let pl_name = if clean_name.is_empty() {
            "Imported Playlist".to_string()
        } else {
            clean_name.to_string()
        };
        let entries: Vec<ParsedImportEntry> = parse_import_playlist_entries(format, content)
            .into_iter()
            .take(150)
            .collect();
        let total = entries.len();
        if total == 0 {
            return Err(anyhow!("No tracks found in imported file"));
        }

        let liked = self.cache.liked_track_set();
        let mut resolved: Vec<Track> = Vec::new();
        let mut seen_ids = HashSet::<String>::new();

        for (idx, entry) in entries.into_iter().enumerate() {
            let label = if !entry.artist.is_empty() && !entry.title.is_empty() {
                format!("{} - {}", entry.artist, entry.title)
            } else if !entry.title.is_empty() {
                entry.title.clone()
            } else {
                entry.video_id.clone().unwrap_or_else(|| format!("Track {}", idx + 1))
            };

            if let Some(vid) = entry.video_id
                && is_valid_yt_video_id(&vid)
            {
                if seen_ids.insert(vid.clone()) {
                    resolved.push(Track {
                        id: vid.clone(),
                        title: if entry.title.is_empty() {
                            vid.clone()
                        } else {
                            entry.title
                        },
                        artist: if entry.artist.is_empty() {
                            "YouTube Music".to_string()
                        } else {
                            entry.artist
                        },
                        artist_id: None,
                        album: None,
                        album_id: None,
                        duration_secs: entry.duration_secs,
                        artwork_url: format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg"),
                        is_liked: liked.contains(&vid),
                        ambient_rgb: default_ambient_rgb(),
                        ambient_palette: default_ambient_palette(),
                        set_video_id: None,
                        bpm: None,
                        camelot_key: None,
                        gain_db: None,
                    });
                }
            } else {
                let q = label.trim();
                if !q.is_empty() {
                    if let Ok(Ok(res)) = tokio::time::timeout(
                        Duration::from_secs(5),
                        self.rp.query().music_search_tracks(q),
                    )
                    .await
                        && let Some(first) = res.items.items.into_iter().next()
                    {
                        let mapped = map_track(first, &liked);
                        if seen_ids.insert(mapped.id.clone()) {
                            resolved.push(mapped);
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }

            on_progress(ImportProgressEvent {
                processed: idx + 1,
                total,
                matched: resolved.len(),
                current_label: label,
            });
        }

        let mut created_playlist_id: Option<String> = None;
        if self.is_signed_in()
            && !resolved.is_empty()
            && let Ok(summary) = self
                .create_playlist(&pl_name, "Imported via YouTube Music Desktop", "PRIVATE")
                .await
        {
            let pid = summary.id.clone();
            // Batch-add tracks in chunks of 40 via InnerTube browse/edit_playlist
            for chunk in resolved.chunks(40) {
                let actions: Vec<Value> = chunk
                    .iter()
                    .map(|t| {
                        json!({
                            "action": "ACTION_ADD_VIDEO",
                            "addedVideoId": t.id
                        })
                    })
                    .collect();
                let body = json!({
                    "context": innertube_web_remix_context(),
                    "playlistId": pid,
                    "actions": actions
                });
                if self.innertube_post("browse/edit_playlist", &body).await.is_ok() {
                    for t in chunk {
                        self.cache.cache_add_track_to_playlist(&pid, t);
                    }
                }
            }
            created_playlist_id = Some(pid);
        }

        Ok(ImportPlaylistResult {
            playlist_id: created_playlist_id,
            name: pl_name,
            matched_count: resolved.len(),
            total_entries: total,
            tracks: resolved,
        })
    }

    /// Followed Artists New Releases Radar: fetches latest albums/singles across up to 16
    /// followed/top artists with concurrency bounded to 4 (6s timeout/artist) and caches for 6h.
    pub async fn fetch_new_releases(&self, force_refresh: bool) -> Vec<NewReleaseItem> {
        if !force_refresh
            && let Some(cached) = self.cache.load_cached_new_releases(6 * 3600)
        {
            return cached;
        }

        let mut target_artists: Vec<(String, String)> = Vec::new();
        let mut seen_artist_ids = HashSet::<String>::new();

        if let Some(lib) = self.cache.load_cached_library() {
            for a in lib.artists {
                if !a.id.is_empty() && seen_artist_ids.insert(a.id.clone()) {
                    target_artists.push((a.id, a.name));
                    if target_artists.len() >= 16 {
                        break;
                    }
                }
            }
            // Supplement from liked tracks artist_ids if fewer than 6 followed artists
            if target_artists.len() < 6 {
                for t in lib.liked_tracks {
                    if let Some(aid) = t.artist_id
                        && !aid.is_empty()
                        && seen_artist_ids.insert(aid.clone())
                    {
                        target_artists.push((aid, t.artist));
                        if target_artists.len() >= 12 {
                            break;
                        }
                    }
                }
            }
        }

        // Supplement from top play_history artists via quick artist lookup if still < 6
        if target_artists.len() < 6 {
            let stats = self.cache.get_listening_stats("all");
            for top_a in stats.top_artists.into_iter().take(6) {
                if target_artists.len() >= 10 {
                    break;
                }
                if let Ok(Ok(res)) = tokio::time::timeout(
                    Duration::from_secs(4),
                    self.rp.query().music_search_artists(&top_a.artist),
                )
                .await
                    && let Some(first) = res.items.items.into_iter().next()
                    && !first.id.is_empty()
                    && seen_artist_ids.insert(first.id.clone())
                {
                    target_artists.push((first.id, first.name));
                }
            }
        }

        if target_artists.is_empty() {
            return Vec::new();
        }

        let sem = Arc::new(tokio::sync::Semaphore::new(4));
        let mut handles = Vec::with_capacity(target_artists.len());
        for (aid, aname) in target_artists {
            let sem_c = Arc::clone(&sem);
            let rp_c = self.rp.clone();
            let cache_c = Arc::clone(&self.cache);
            handles.push(tokio::spawn(async move {
                let Ok(_permit) = sem_c.acquire().await else {
                    return Vec::new();
                };
                let albums_from_cache = if !force_refresh {
                    cache_c.load_cached_artist(&aid).map(|d| d.albums)
                } else {
                    None
                };
                let albums = if let Some(albs) = albums_from_cache {
                    albs
                } else {
                    match tokio::time::timeout(
                        Duration::from_secs(6),
                        rp_c.query().music_artist(&aid, false),
                    )
                    .await
                    {
                        Ok(Ok(artist)) => artist.albums.into_iter().map(map_album).collect(),
                        _ => Vec::new(),
                    }
                };
                albums
                    .into_iter()
                    .take(4)
                    .map(|alb| {
                        let rtype = if alb.title.to_lowercase().contains("single") {
                            "Single"
                        } else if alb.title.to_lowercase().contains("ep") {
                            "EP"
                        } else {
                            "Release"
                        };
                        NewReleaseItem {
                            id: alb.id,
                            title: alb.title,
                            artist: if alb.artist.is_empty() {
                                aname.clone()
                            } else {
                                alb.artist
                            },
                            artist_id: Some(aid.clone()),
                            year: alb.year,
                            release_type: rtype.to_string(),
                            artwork_url: upgrade_artwork_url(&alb.artwork_url, 360),
                        }
                    })
                    .collect::<Vec<_>>()
            }));
        }

        let mut seen_album_ids = HashSet::<String>::new();
        let mut releases: Vec<NewReleaseItem> = Vec::new();
        for h in handles {
            if let Ok(batch) = h.await {
                for item in batch {
                    if !item.id.is_empty() && seen_album_ids.insert(item.id.clone()) {
                        releases.push(item);
                    }
                }
            }
        }

        releases.sort_by(|a, b| {
            b.year
                .unwrap_or(0)
                .cmp(&a.year.unwrap_or(0))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        releases.truncate(40);
        if !releases.is_empty() {
            self.cache.save_new_releases(&releases);
        }
        releases
    }

    /// Finds the paired Studio Audio <-> Official Music Video counterpart for `track`,
    /// cached cleanly in SQLite under `alt_ver_v2:<track_id>`.
    /// Strictly verifies artist + title + duration so it NEVER returns a different song!
    pub async fn find_alternate_track_version(&self, track: &Track) -> Option<Track> {
        if track.id.trim().is_empty() {
            return None;
        }
        if let Some(cached) = self.cache.load_cached_alt_version(&track.id) {
            return cached;
        }
        let is_video = track_looks_like_video(track) || track_looks_like_uploader_channel(track);
        let (mut clean_title, artists, _) =
            extract_query_title_and_artists(&track.title, &track.artist);
        let mut primary_artist = artists.first().cloned().unwrap_or_default();

        // Handle uploader channels (e.g. artist="StarPro", title="Нюша - Чудо") cleanly so we
        // query "Чудо Нюша" instead of searching the uploader's channel name!
        if let Some((left, right)) = track.title.split_once(" - ") {
            let l_clean = clean_lyric_artist(left);
            let r_clean = clean_lyric_title(right);
            if !l_clean.is_empty()
                && !r_clean.is_empty()
                && !texts_match_fuzzy(&l_clean, &primary_artist)
                && track_looks_like_uploader_channel(track)
            {
                primary_artist = l_clean;
                clean_title = r_clean;
            }
        }

        if clean_title.is_empty() {
            return None;
        }
        let query = if primary_artist.is_empty() {
            clean_title.clone()
        } else {
            format!("{clean_title} {primary_artist}")
        };
        let liked = self.cache.liked_track_set();

        let candidates: Vec<Track> = if is_video {
            tokio::time::timeout(
                Duration::from_secs(5),
                self.rp.query().music_search_tracks(&query),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .map(|r| {
                r.items
                    .items
                    .into_iter()
                    .map(|t| map_track(t, &liked))
                    .collect()
            })
            .unwrap_or_default()
        } else {
            tokio::time::timeout(
                Duration::from_secs(5),
                self.rp.query().music_search_videos(&query),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .map(|r| {
                r.items
                    .items
                    .into_iter()
                    .map(|t| map_track(t, &liked))
                    .collect()
            })
            .unwrap_or_default()
        };

        let found = candidates
            .into_iter()
            .find(|c| is_valid_alternate_track_candidate(track, c, is_video));

        self.cache.save_alt_version(&track.id, &found);
        if let Some(ref alt) = found
            && self.cache.load_cached_alt_version(&alt.id).is_none()
        {
            self.cache.save_alt_version(&alt.id, &Some(track.clone()));
        }
        found
    }

    /// Resolves a verified canonical Studio Audio counterpart for a Music Video or uploader-channel
    /// track so `prefer_audio_version` defaults cleanly to official album audio while preserving
    /// `is_liked`, `set_video_id`, and caching the reverse `Video` mapping for 1-click toggling.
    pub async fn find_canonical_studio_audio(&self, video_track: &Track) -> Option<Track> {
        if (!track_looks_like_video(video_track) && !track_looks_like_uploader_channel(video_track))
            || track_has_unique_non_studio_edit(&video_track.title)
        {
            return None;
        }
        let mut alt = self.find_alternate_track_version(video_track).await?;
        if track_looks_like_video(&alt)
            || !is_valid_alternate_track_candidate(video_track, &alt, true)
        {
            return None;
        }
        alt.is_liked = alt.is_liked || video_track.is_liked;
        if alt.set_video_id.is_none() {
            alt.set_video_id = video_track.set_video_id.clone();
        }
        self.cache
            .save_alt_version(&alt.id, &Some(video_track.clone()));
        Some(alt)
    }

    /// Pre-validates whether a YouTube video allows embedding via YouTube's official oEmbed
    /// endpoint (`1.8s` timeout). Returns `false` on HTTP `401` / `403` / `404` so non-embeddable
    /// candidates are filtered out before ever touching the IFrame!
    pub async fn is_youtube_video_embeddable(&self, video_id: &str) -> bool {
        let vid = video_id.trim();
        if vid.is_empty() {
            return false;
        }
        let oembed_url = format!(
            "https://www.youtube.com/oembed?url=https://www.youtube.com/watch?v={vid}&format=json"
        );
        match self
            .http()
            .get(&oembed_url)
            .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
            .timeout(Duration::from_millis(1800))
            .send()
            .await
        {
            Ok(resp) => {
                let code = resp.status().as_u16();
                !matches!(code, 401 | 403 | 404)
            }
            Err(_) => false,
        }
    }

    /// Searches for an embeddable alternate `video_id` when YouTube IFrame rejects a track with
    /// Error 101/150 ("Embedding disabled by rights holder"), keeping original track metadata
    /// untouched in the UI:
    /// 1. Tries the opposite Studio Audio / Official Video counterpart first.
    /// 2. Searches YTM Songs & Videos for `"{artist} {title}"` and `"{title} {artist} official audio"`,
    ///    ranks by canonical title + artist similarity and duration closeness (`±30s`), excluding
    ///    `tried_ids`, and oEmbed pre-validates top candidates.
    pub async fn find_embeddable_alternate(
        &self,
        track: &Track,
        tried_ids: &[String],
    ) -> Option<String> {
        let is_tried = |id: &str| id == track.id || tried_ids.iter().any(|t| t == id);

        // 1. Fast path: try paired opposite audio/video counterpart if not already tried.
        if let Some(alt) = self.find_alternate_track_version(track).await
            && !is_tried(&alt.id)
            && self.is_youtube_video_embeddable(&alt.id).await
        {
            return Some(alt.id);
        }

        let (clean_title, artists, _) =
            extract_query_title_and_artists(&track.title, &track.artist);
        if clean_title.is_empty() {
            return None;
        }
        let primary_artist = artists.first().map(String::as_str).unwrap_or("");
        let base_query = if primary_artist.is_empty() {
            clean_title.clone()
        } else {
            format!("{primary_artist} {clean_title}")
        };
        let audio_query = if primary_artist.is_empty() {
            format!("{clean_title} official audio")
        } else {
            format!("{clean_title} {primary_artist} official audio")
        };

        let liked = self.cache.liked_track_set();
        let q_songs = self.rp.query();
        let q_videos = self.rp.query();
        let (songs_res, videos_res) = tokio::join!(
            Box::pin(tokio::time::timeout(
                Duration::from_secs(4),
                q_songs.music_search_tracks(&base_query)
            )),
            Box::pin(tokio::time::timeout(
                Duration::from_secs(4),
                q_videos.music_search_videos(&base_query)
            )),
        );

        let mut pool: Vec<Track> = Vec::new();
        if let Ok(Ok(r)) = songs_res {
            pool.extend(r.items.items.into_iter().map(|t| map_track(t, &liked)));
        }
        if let Ok(Ok(r)) = videos_res {
            pool.extend(r.items.items.into_iter().map(|t| map_track(t, &liked)));
        }

        if pool.len() < 4 {
            let q_es = self.rp.query();
            let q_ev = self.rp.query();
            let (extra_songs, extra_videos) = tokio::join!(
                Box::pin(tokio::time::timeout(
                    Duration::from_secs(4),
                    q_es.music_search_tracks(&audio_query)
                )),
                Box::pin(tokio::time::timeout(
                    Duration::from_secs(4),
                    q_ev.music_search_videos(&audio_query)
                )),
            );
            if let Ok(Ok(r)) = extra_songs {
                pool.extend(r.items.items.into_iter().map(|t| map_track(t, &liked)));
            }
            if let Ok(Ok(r)) = extra_videos {
                pool.extend(r.items.items.into_iter().map(|t| map_track(t, &liked)));
            }
        }

        let mut seen = HashSet::new();
        let mut ranked: Vec<(i32, Track)> = Vec::new();
        for cand in pool {
            if cand.id.trim().is_empty() || is_tried(&cand.id) || !seen.insert(cand.id.clone()) {
                continue;
            }
            let sc = score_embeddable_candidate(track, &cand);
            if sc >= 45 {
                ranked.push((sc, cand));
            }
        }
        ranked.sort_by_key(|b| std::cmp::Reverse(b.0));

        for (_, cand) in ranked.into_iter().take(6) {
            if self.is_youtube_video_embeddable(&cand.id).await {
                return Some(cand.id);
            }
        }
        None
    }

    /// Searches songs by a remembered lyric snippet via LRCLIB and resolves the top 6 unique
    /// matches in parallel (concurrency <= 4) into playable YouTube Music tracks!
    pub async fn search_by_lyrics(&self, snippet: &str) -> anyhow::Result<Vec<LyricsSearchHit>> {
        let q = snippet.trim();
        if q.chars().count() < 3 {
            return Ok(Vec::new());
        }
        let candidates = self
            .lrclib_search_query(&[("q", q)])
            .await
            .unwrap_or_default();
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let q_low = q.to_lowercase();
        let q_words: Vec<&str> = q_low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 2)
            .collect();

        let mut unique_hits: Vec<(String, String, String)> = Vec::new();
        let mut seen = HashSet::<String>::new();
        for item in candidates {
            let track_name = item
                .get("trackName")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let artist_name = item
                .get("artistName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if track_name.is_empty() {
                continue;
            }
            let dedupe_key = format!("{}|{}", compact_alnum(track_name), compact_alnum(artist_name));
            if !seen.insert(dedupe_key) {
                continue;
            }
            let plain = item
                .get("plainLyrics")
                .and_then(Value::as_str)
                .unwrap_or("");
            let excerpt = find_matching_lyric_excerpt(plain, &q_low, &q_words);
            unique_hits.push((track_name.to_string(), artist_name.to_string(), excerpt));
            if unique_hits.len() >= 6 {
                break;
            }
        }

        let sem = Arc::new(tokio::sync::Semaphore::new(4));
        let liked = Arc::new(self.cache.liked_track_set());
        let mut handles = Vec::with_capacity(unique_hits.len());
        for (title, artist, excerpt) in unique_hits {
            let sem_c = Arc::clone(&sem);
            let rp_c = self.rp.clone();
            let liked_c = Arc::clone(&liked);
            handles.push(tokio::spawn(async move {
                let Ok(_permit) = sem_c.acquire().await else {
                    return None;
                };
                let search_q = if artist.is_empty() {
                    title.clone()
                } else {
                    format!("{title} {artist}")
                };
                let res = tokio::time::timeout(
                    Duration::from_secs(5),
                    rp_c.query().music_search_tracks(&search_q),
                )
                .await
                .ok()?
                .ok()?;
                let first = res.items.items.into_iter().next()?;
                let track = map_track(first, &liked_c);
                Some(LyricsSearchHit {
                    track,
                    matched_excerpt: excerpt,
                })
            }));
        }

        let mut out = Vec::new();
        let mut seen_track_ids = HashSet::<String>::new();
        for h in handles {
            if let Ok(Some(hit)) = h.await
                && seen_track_ids.insert(hit.track.id.clone())
            {
                out.push(hit);
            }
        }
        Ok(out)
    }

    /// Fetches timestamped synced lyrics following the strict official-first waterfall:
    /// 1. User-imported custom `.lrc` (`custom_lrc:<track_id>`) if present
    /// 2. Official YouTube Music `ANDROID_MUSIC` `timedLyricsData` OR LRCLIB (preferring
    /// 2. Concurrent Word-Synced & Official Synced Lyrics stage (`Box::pin` futures keep stack < 16 KB):
    ///    - Better Lyrics Apple Music TTML (`lyrics-api.boidu.dev`, real word/syllable timing)
    ///    - Official YouTube Music `ANDROID_MUSIC` `timedLyricsData` (Musixmatch / LyricFind + `end_secs`)
    ///    - LRCLIB Enhanced LRC `<mm:ss.xx>` or line-synced LRC
    /// 3. Stage 2C LRCLIB recovery (Cyrillic/romanized + lyric-verified)
    /// 4. Human-authored YouTube Video Timed Captions (`captionTracks` `json3`, non-ASR)
    /// 5. Improved phonetic `Auto-Timed (Estimated)` fallback (or clean static plain lyrics)
    async fn maybe_apply_sponsorblock_intro_offset(&self, track: &Track, lyrics: &mut LyricsData) {
        if track.duration_secs <= 15
            || lyrics.intro_offset_applied
            || lyrics.estimated
            || lyrics.synced.is_empty()
            || !is_studio_metadata_lyrics_source(&lyrics.source)
            || self.cache.get_lyric_offset(&track.id).abs() >= 0.001
        {
            return;
        }
        let segs = match self.cache.load_cached_segments(&track.id) {
            Some(s) => s,
            None => match tokio::time::timeout(
                Duration::from_millis(1500),
                Box::pin(self.fetch_track_segments(&track.id, f64::from(track.duration_secs))),
            )
            .await
            {
                Ok(s) => s,
                Err(_) => return,
            },
        };
        apply_sponsorblock_intro_offset(lyrics, &segs, track.duration_secs);
    }

    pub async fn fetch_lyrics(&self, track: &Track) -> LyricsData {
        let canon_key = canonical_lyrics_key_for_track(track);

        // 1. User-imported `.lrc` ALWAYS takes precedence (direct videoId -> canonical ±4s)!
        if let Some(custom) = self.cache.load_custom_lrc(&track.id)
            && !custom.synced.is_empty()
        {
            return custom;
        }
        if let Some(ref ck) = canon_key
            && let Some(custom) =
                self.cache
                    .load_canonical_custom_lrc(ck, &track.id, track.duration_secs)
        {
            return custom;
        }

        // 2. Local SQLite cache (direct videoId -> canonical ±4s studio share)
        if let Some(cached) = self.cache.load_cached_lyrics(&track.id)
            && (!cached.synced.is_empty() || cached.plain.is_some())
        {
            return cached;
        }
        if let Some(ref ck) = canon_key
            && let Some(mut cached) =
                self.cache
                    .load_canonical_lyrics(ck, &track.id, track.duration_secs)
        {
            Box::pin(self.maybe_apply_sponsorblock_intro_offset(track, &mut cached)).await;
            self.cache.save_lyrics(&track.id, &cached);
            return cached;
        }

        let waiter = {
            let mut map = self
                .in_flight_lyrics
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(notify) = map.get(&track.id) {
                Some(Arc::clone(notify).notified_owned())
            } else {
                map.insert(track.id.clone(), Arc::new(tokio::sync::Notify::new()));
                None
            }
        };
        if let Some(w) = waiter {
            let _ = tokio::time::timeout(Duration::from_secs(10), w).await;
            if let Some(custom) = self.cache.load_custom_lrc(&track.id)
                && !custom.synced.is_empty()
            {
                return custom;
            }
            return self
                .cache
                .load_cached_lyrics(&track.id)
                .unwrap_or_else(|| LyricsData {
                    track_id: track.id.clone(),
                    synced: Vec::new(),
                    plain: None,
                    source: String::new(),
                    estimated: false,
                    intro_offset_applied: false,
                });
        }
        let _guard = InFlightGuard {
            map: &self.in_flight_lyrics,
            key: track.id.clone(),
        };

        // 3. Stage 2 Concurrent Network Fetch (ALL 6 futures `Box::pin(...)`ed so `fetch_lyrics`
        //    Future stays strictly tiny for Windows 1 MB thread stacks!):
        let (
            better_ttml,
            binimum_hit,
            simpmusic_hit,
            ytm_bundle,
            (lrc_synced_hit, lrc_plain_fallback),
            yt_captions,
        ) = tokio::join!(
            Box::pin(self.fetch_better_lyrics_ttml(track)),
            Box::pin(self.fetch_binimum_ttml_lyrics(track)),
            Box::pin(self.fetch_simpmusic_lyrics(track)),
            Box::pin(self.fetch_ytm_official_lyrics_bundle(&track.id)),
            Box::pin(self.fetch_lrclib_synced(track)),
            Box::pin(self.fetch_yt_caption_timed_lyrics(&track.id)),
        );

        let binimum_word = binimum_hit.as_ref().is_some_and(|(_, ws)| *ws);
        let simpmusic_word = simpmusic_hit.as_ref().is_some_and(|(_, ws)| *ws);
        let lrc_has_word_tags = lrc_synced_hit
            .as_ref()
            .is_some_and(|(lines, _)| lines.iter().any(|l| !l.words.is_empty()));
        let yt_captions_has_word_tags = yt_captions.as_ref().is_some_and(|lines| {
            let word_lines = lines.iter().filter(|l| !l.words.is_empty()).count();
            word_lines >= 3 && word_lines * 2 >= lines.len()
        });
        let ytm_has_timed = ytm_bundle
            .as_ref()
            .is_some_and(|(timed, _, _)| timed.len() >= 3);

        // Conditional Unison fallback ONLY when Stage 2 found NO word-synced source!
        let has_stage2_word_sync = better_ttml.is_some()
            || binimum_word
            || simpmusic_word
            || lrc_has_word_tags
            || yt_captions_has_word_tags;
        let unison_hit = if has_stage2_word_sync {
            None
        } else {
            Box::pin(self.fetch_unison_lyrics(track)).await
        };
        let unison_word = unison_hit.as_ref().is_some_and(|(_, ws, _)| *ws);

        let join_lines = |lines: &[LyricLine]| -> Option<String> {
            Some(
                lines
                    .iter()
                    .map(|l| l.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };

        let mut result = if let Some(ttml_lines) = better_ttml {
            // 3A. Better Lyrics Word-Synced TTML
            let plain = ytm_bundle
                .as_ref()
                .and_then(|b| b.1.clone())
                .or(lrc_plain_fallback)
                .or_else(|| join_lines(&ttml_lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: ttml_lines,
                plain,
                source: "Word-Synced (Better Lyrics)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if binimum_word
            && let Some((lines, _)) = binimum_hit
        {
            // 3B. Binimum / lrc.red Word-Synced TTML
            let plain = ytm_bundle
                .as_ref()
                .and_then(|b| b.1.clone())
                .or(lrc_plain_fallback)
                .or_else(|| join_lines(&lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: lines,
                plain,
                source: "Word-Synced (Binimum)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if simpmusic_word
            && let Some((lines, _)) = simpmusic_hit
        {
            // 3C. SimpMusic richSyncLyrics (exact videoId word-sync)
            let plain = ytm_bundle
                .as_ref()
                .and_then(|b| b.1.clone())
                .or(lrc_plain_fallback)
                .or_else(|| join_lines(&lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: lines,
                plain,
                source: "Word-Synced (SimpMusic)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if lrc_has_word_tags
            && let Some((synced, lrc_plain)) = lrc_synced_hit
        {
            // 3D. LRCLIB Enhanced LRC `<mm:ss.xx>`
            let plain = lrc_plain.or_else(|| ytm_bundle.as_ref().and_then(|b| b.1.clone()));
            LyricsData {
                track_id: track.id.clone(),
                synced,
                plain,
                source: "Word-Synced (LRCLIB)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if yt_captions_has_word_tags
            && let Some(cap_lines) = yt_captions
        {
            // 3E. Human-authored non-ASR YouTube `json3` captions with genuine `tOffsetMs` word timings
            let plain = ytm_bundle
                .as_ref()
                .and_then(|b| b.1.clone())
                .or(lrc_plain_fallback)
                .or_else(|| join_lines(&cap_lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: cap_lines,
                plain,
                source: "Word-Synced (YouTube Captions)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if unison_word
            && let Some((lines, _, source)) = unison_hit
        {
            // 3F. Unison community Word-Synced fallback
            let plain = ytm_bundle
                .as_ref()
                .and_then(|b| b.1.clone())
                .or(lrc_plain_fallback)
                .or_else(|| join_lines(&lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: lines,
                plain,
                source,
                estimated: false,
                intro_offset_applied: false,
            }
        } else if ytm_has_timed
            && let Some((timed_lines, plain_opt, footer)) = ytm_bundle
        {
            // 4A. Official YouTube Music `ANDROID_MUSIC` `timedLyricsData`
            let provider = clean_ytm_lyrics_source_label(&footer);
            let src = if provider.is_empty() {
                "Synced Lyrics (YouTube Music)".to_string()
            } else {
                format!("Synced Lyrics ({provider})")
            };
            LyricsData {
                track_id: track.id.clone(),
                synced: timed_lines,
                plain: plain_opt,
                source: src,
                estimated: false,
                intro_offset_applied: false,
            }
        } else if let Some((lines, _)) = simpmusic_hit {
            // 4B. SimpMusic line-synced `syncedLyrics` (exact videoId)
            let plain = ytm_bundle
                .as_ref()
                .and_then(|b| b.1.clone())
                .or(lrc_plain_fallback)
                .or_else(|| join_lines(&lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: lines,
                plain,
                source: "Synced Lyrics (SimpMusic)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if let Some((lines, _)) = binimum_hit {
            // 4C. Binimum / lrc.red line-synced TTML (exact begin + end per line)
            let plain = ytm_bundle
                .as_ref()
                .and_then(|b| b.1.clone())
                .or(lrc_plain_fallback)
                .or_else(|| join_lines(&lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: lines,
                plain,
                source: "Synced Lyrics (Binimum)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if let Some((lines, _, source)) = unison_hit {
            // 4D. Unison community line-synced fallback
            let plain = ytm_bundle
                .as_ref()
                .and_then(|b| b.1.clone())
                .or(lrc_plain_fallback)
                .or_else(|| join_lines(&lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: lines,
                plain,
                source,
                estimated: false,
                intro_offset_applied: false,
            }
        } else if let Some((synced, lrc_plain)) = lrc_synced_hit {
            // 4E. LRCLIB line-synced match (Stage 1)
            let plain = lrc_plain.or_else(|| ytm_bundle.as_ref().and_then(|b| b.1.clone()));
            LyricsData {
                track_id: track.id.clone(),
                synced,
                plain,
                source: "Synced Lyrics (LRCLIB)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if let Some((_, Some(body), footer)) = ytm_bundle {
            // 4F. Stage 2C: Romanized Cyrillic & lyric-verified LRCLIB recovery against official YTM body
            if let Some((recovered, _)) =
                Box::pin(self.recover_lrclib_synced_from_body(track, &body)).await
            {
                let rec_word_synced = recovered.iter().any(|l| !l.words.is_empty());
                LyricsData {
                    track_id: track.id.clone(),
                    synced: recovered,
                    plain: Some(body),
                    source: if rec_word_synced {
                        "Word-Synced (LRCLIB)".to_string()
                    } else {
                        "Synced Lyrics (LRCLIB)".to_string()
                    },
                    estimated: false,
                    intro_offset_applied: false,
                }
            } else if let Some(cap_lines) = yt_captions {
                // 4G. Human-authored non-ASR YouTube Timed Captions (`json3`, line-only)
                LyricsData {
                    track_id: track.id.clone(),
                    synced: cap_lines,
                    plain: Some(body),
                    source: "Synced Lyrics (YouTube Captions)".to_string(),
                    estimated: false,
                    intro_offset_applied: false,
                }
            } else {
                // 5. Phonetic + vocal-segment-aware Auto-Timed (Estimated) fallback
                let segs = self.cache.load_cached_segments(&track.id);
                let rms_map = self.cache.load_rms_map(&track.id);
                let estimated_lines = synthesize_estimated_synced_lyrics(
                    &body,
                    track.duration_secs,
                    segs.as_ref(),
                    rms_map.as_deref(),
                );
                let provider = clean_ytm_lyrics_source_label(&footer);
                let clean_src = if provider.is_empty() {
                    "YouTube Music".to_string()
                } else {
                    provider
                };
                if estimated_lines.is_empty() {
                    LyricsData {
                        track_id: track.id.clone(),
                        synced: Vec::new(),
                        plain: Some(body),
                        source: clean_src,
                        estimated: false,
                        intro_offset_applied: false,
                    }
                } else {
                    LyricsData {
                        track_id: track.id.clone(),
                        synced: estimated_lines,
                        plain: Some(body),
                        source: format!("{clean_src} · Auto-Timed"),
                        estimated: true,
                        intro_offset_applied: false,
                    }
                }
            }
        } else if let Some(cap_lines) = yt_captions {
            let plain_joined = lrc_plain_fallback.or_else(|| join_lines(&cap_lines));
            LyricsData {
                track_id: track.id.clone(),
                synced: cap_lines,
                plain: plain_joined,
                source: "Synced Lyrics (YouTube Captions)".to_string(),
                estimated: false,
                intro_offset_applied: false,
            }
        } else if let Some(lrc_plain) = lrc_plain_fallback {
            let segs = self.cache.load_cached_segments(&track.id);
            let rms_map = self.cache.load_rms_map(&track.id);
            let estimated_lines = synthesize_estimated_synced_lyrics(
                &lrc_plain,
                track.duration_secs,
                segs.as_ref(),
                rms_map.as_deref(),
            );
            if estimated_lines.is_empty() {
                LyricsData {
                    track_id: track.id.clone(),
                    synced: Vec::new(),
                    plain: Some(lrc_plain),
                    source: "LRCLIB".to_string(),
                    estimated: false,
                    intro_offset_applied: false,
                }
            } else {
                LyricsData {
                    track_id: track.id.clone(),
                    synced: estimated_lines,
                    plain: Some(lrc_plain),
                    source: "LRCLIB · Auto-Timed".to_string(),
                    estimated: true,
                    intro_offset_applied: false,
                }
            }
        } else {
            LyricsData {
                track_id: track.id.clone(),
                synced: Vec::new(),
                plain: None,
                source: String::new(),
                estimated: false,
                intro_offset_applied: false,
            }
        };

        // Save UNSHIFTED studio version in canonical cross-track cache BEFORE applying any per-video intro offset!
        if let Some(ref ck) = canon_key
            && !result.estimated
            && !result.synced.is_empty()
        {
            self.cache
                .save_canonical_lyrics(ck, track.duration_secs, &result);
        }

        // Apply idempotent SponsorBlock `music_offtopic` intro shift for music videos when studio-sourced
        Box::pin(self.maybe_apply_sponsorblock_intro_offset(track, &mut result)).await;

        if !result.synced.is_empty() || result.plain.is_some() {
            self.cache.save_lyrics(&track.id, &result);
        }
        result
    }

    /// Syncs a Like / Unlike action directly to the user's Google YouTube Music account.
    /// When signed in, commits local SQLite cache ONLY AFTER InnerTube confirms success so
    /// failed network requests never leave local likes out of sync with the account!
    pub async fn set_like_status(&self, track_id: &str, liked: bool) -> anyhow::Result<bool> {
        if !self.is_signed_in() {
            self.cache.set_liked_track(track_id, liked);
            return Ok(liked);
        }

        let endpoint = if liked { "like/like" } else { "like/removelike" };
        let body = json!({
            "context": innertube_web_remix_context(),
            "target": { "videoId": track_id }
        });
        self.innertube_post(endpoint, &body).await?;
        self.cache.set_liked_track(track_id, liked);
        Ok(liked)
    }

    /// Direct InnerTube `serde_json` Page-1 playlist loader for `LR...`, `RD...`, `OLAK...`,
    /// `VL...`, `PL...`, and `LM` playlists. Returns Page 1 immediately (< 1s) with an optional
    /// `next_continuation` token for lazy background loading, uses 100% iterative stack traversal
    /// (impossible to stack overflow), enforces a strict 10-second timeout, and falls back to
    /// `/next` for dynamic mixes.
    async fn fetch_innertube_playlist_page1(
        &self,
        clean_id: &str,
        browse_id: &str,
        liked: &HashSet<String>,
    ) -> anyhow::Result<CollectionDetail> {
        let body = json!({
            "context": innertube_web_remix_context(),
            "browseId": browse_id
        });
        let data = tokio::time::timeout(
            PLAYLIST_REQUEST_TIMEOUT,
            self.innertube_post("browse", &body),
        )
        .await
        .map_err(|_| anyhow!("InnerTube browse timed out after 10s for {clean_id}"))??;

        let (mut title, mut subtitle, description, mut artwork_url, is_owned) =
            extract_playlist_header_meta(&data);
        let mut tracks: Vec<Track> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut next_token: Option<String> = None;

        // STRICT playlist shelf extraction: reads ONLY `musicPlaylistShelfRenderer` /
        // `playlistVideoListRenderer` so YouTube's `"Suggestions"` / `"Recommended songs"`
        // `musicShelfRenderer` and outer `sectionListRenderer` continuations are NEVER pulled in!
        collect_playlist_shelf_strict(&data, liked, &mut tracks, &mut seen_ids, &mut next_token, false);

        // Dynamic Radio/Mix fallback (`RD...` / `LR...`): try `/youtubei/v1/next` with `playlistId`.
        if tracks.is_empty() && !is_owned {
            let next_body = json!({
                "context": innertube_web_remix_context(),
                "playlistId": clean_id,
                "enablePersistentPlaylistPanel": true,
                "isAudioOnly": true
            });
            if let Ok(Ok(next_data)) = tokio::time::timeout(
                PLAYLIST_REQUEST_TIMEOUT,
                self.innertube_post("next", &next_body),
            )
            .await
            {
                let mut ignored_tok = None;
                collect_playlist_json(
                    &next_data,
                    liked,
                    &mut tracks,
                    &mut seen_ids,
                    &mut ignored_tok,
                );
                if title.is_empty() {
                    let (nt, ns, _, na, _) = extract_playlist_header_meta(&next_data);
                    if !nt.is_empty() {
                        title = nt;
                    }
                    if subtitle.is_empty() && !ns.is_empty() {
                        subtitle = ns;
                    }
                    if artwork_url.is_empty() && !na.is_empty() {
                        artwork_url = na;
                    }
                }
            }
        }

        if title.is_empty() {
            title = if clean_id == "LM" {
                "Liked Music".to_string()
            } else {
                "Playlist".to_string()
            };
        }
        if artwork_url.is_empty()
            && let Some(first) = tracks.first()
        {
            artwork_url = first.artwork_url.clone();
        }
        artwork_url = upgrade_artwork_url(&artwork_url, 1000);
        if subtitle.is_empty() {
            subtitle = format!("{} songs", tracks.len());
        }

        Ok(CollectionDetail {
            id: clean_id.to_string(),
            kind: "playlist".to_string(),
            title,
            subtitle,
            description,
            artwork_url,
            tracks,
            albums: Vec::new(),
            playlists: Vec::new(),
            related_artists: Vec::new(),
            tracks_playlist_id: None,
            radio_id: None,
            next_continuation: next_token,
            is_owned,
        })
    }

    /// Fetches official YouTube Music lyrics via InnerTube `next` -> `browse`, querying
    /// `/youtubei/v1/browse` with the mobile `ANDROID_MUSIC` context FIRST so genuine
    /// Musixmatch / LyricFind `timedLyricsData` timestamps are returned whenever available!
    /// Falls back cleanly to `WEB_REMIX` / RustyPipe plain lyrics when timed lines are absent.
    pub async fn fetch_ytm_official_lyrics_bundle(
        &self,
        track_id: &str,
    ) -> Option<(Vec<LyricLine>, Option<String>, String)> {
        // 1. Locate the Lyrics tab `browseId` (`MPLYt_...`) via `/next` (`ANDROID_MUSIC` first,
        //    falling back to `WEB_REMIX`).
        let mut lyrics_browse_id: Option<String> = None;

        let android_next_body = json!({
            "context": innertube_android_music_context(),
            "videoId": track_id,
            "isAudioOnly": true
        });
        if let Ok(Ok(next_json)) = tokio::time::timeout(
            Duration::from_secs(5),
            self.innertube_android_music_post("next", &android_next_body),
        )
        .await
        {
            lyrics_browse_id = extract_lyrics_browse_id(&next_json);
        }

        if lyrics_browse_id.is_none() {
            let web_next_body = json!({
                "context": innertube_web_remix_context(),
                "videoId": track_id,
                "isAudioOnly": true
            });
            if let Ok(Ok(next_json)) = tokio::time::timeout(
                Duration::from_secs(5),
                self.innertube_post("next", &web_next_body),
            )
            .await
            {
                lyrics_browse_id = extract_lyrics_browse_id(&next_json);
            }
        }

        if let Some(browse_id) = lyrics_browse_id {
            // 2. Query `/youtubei/v1/browse` using `ANDROID_MUSIC` FIRST to unlock real
            //    Musixmatch/LyricFind `timedLyricsData` (`WEB_REMIX` only serves static text!).
            let mut plain_fallback: Option<(String, String)> = None;
            let android_browse_body = json!({
                "context": innertube_android_music_context(),
                "browseId": browse_id
            });
            if let Ok(Ok(browse_json)) = tokio::time::timeout(
                Duration::from_secs(5),
                self.innertube_android_music_post("browse", &android_browse_body),
            )
            .await
            {
                let (timed, timed_footer) = parse_ytm_timed_lyrics(&browse_json);
                let (plain_opt, plain_footer) = extract_ytm_plain_lyrics_from_browse(&browse_json);
                let footer = if !timed_footer.is_empty() {
                    timed_footer
                } else {
                    plain_footer
                };
                if timed.len() >= 3 {
                    let plain = plain_opt.or_else(|| {
                        Some(
                            timed
                                .iter()
                                .map(|l| l.text.as_str())
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    });
                    return Some((timed, plain, footer));
                }
                if let Some(plain_body) = plain_opt
                    && !plain_body.trim().is_empty()
                {
                    plain_fallback = Some((plain_body, footer));
                }
            }

            if let Some((plain_body, footer)) = plain_fallback {
                return Some((Vec::new(), Some(plain_body), footer));
            }

            // 3. Fallback to `WEB_REMIX` `/browse` for plain lyrics if `ANDROID_MUSIC` returned none.
            let web_browse_body = json!({
                "context": innertube_web_remix_context(),
                "browseId": browse_id
            });
            if let Ok(Ok(browse_json)) = tokio::time::timeout(
                Duration::from_secs(5),
                self.innertube_post("browse", &web_browse_body),
            )
            .await
            {
                let (timed, timed_footer) = parse_ytm_timed_lyrics(&browse_json);
                let (plain_opt, plain_footer) = extract_ytm_plain_lyrics_from_browse(&browse_json);
                let footer = if !timed_footer.is_empty() {
                    timed_footer
                } else {
                    plain_footer
                };
                if timed.len() >= 3 {
                    let plain = plain_opt.or_else(|| {
                        Some(
                            timed
                                .iter()
                                .map(|l| l.text.as_str())
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    });
                    return Some((timed, plain, footer));
                }
                if let Some(plain_body) = plain_opt
                    && !plain_body.trim().is_empty()
                {
                    return Some((Vec::new(), Some(plain_body), footer));
                }
            }
        }

        // 4. Final fallback to RustyPipe's official YTM plain lyrics query
        let (body, footer) = self.fetch_ytm_official_lyrics(track_id).await?;
        Some((Vec::new(), Some(body), footer))
    }

    async fn fetch_ytm_official_lyrics(&self, track_id: &str) -> Option<(String, String)> {
        let details = tokio::time::timeout(
            Duration::from_secs(6),
            self.rp.query().music_details(track_id),
        )
        .await
        .ok()?
        .ok()?;
        let lyrics_id = details.lyrics_id?;
        let lyrics = tokio::time::timeout(
            Duration::from_secs(6),
            self.rp.query().music_lyrics(lyrics_id),
        )
        .await
        .ok()?
        .ok()?;
        if lyrics.body.trim().is_empty() {
            return None;
        }
        Some((lyrics.body, lyrics.footer))
    }

    /// Fetches real timestamped lyrics from human-authored (non-ASR) YouTube Video Timed
    /// Captions (`captionTracks` -> `fmt=json3`). Auto-generated ASR captions are skipped.
    async fn fetch_yt_caption_timed_lyrics(&self, track_id: &str) -> Option<Vec<LyricLine>> {
        let player_body = json!({
            "context": innertube_web_remix_context(),
            "videoId": track_id
        });
        let player_json = tokio::time::timeout(
            Duration::from_secs(4),
            self.innertube_post("player", &player_body),
        )
        .await
        .ok()?
        .ok()?;

        let human_urls = select_human_yt_caption_urls(&player_json);
        if human_urls.is_empty() {
            return None;
        }

        for url in human_urls.into_iter().take(2) {
            if let Ok(resp) = self
                .http()
                .get(&url)
                .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
                .timeout(Duration::from_secs(4))
                .send()
                .await
                && resp.status().is_success()
                && let Ok(val) = resp.json::<Value>().await
            {
                let lines = parse_yt_caption_json3(&val);
                if lines.len() >= 4 {
                    return Some(lines);
                }
            }
        }
        None
    }

    /// Publishes user-synced `.lrc` lyrics directly to LRCLIB using LRCLIB's SHA-256
    /// Proof-of-Work challenge (`/api/request-challenge` -> `spawn_blocking` PoW -> `/api/publish`).
    pub async fn publish_lrc_to_lrclib(&self, track: &Track, synced_lrc: &str) -> Result<(), String> {
        let trimmed_lrc = synced_lrc.trim();
        let parsed = parse_lrc(trimmed_lrc);
        if parsed.len() < 3 {
            return Err("Need at least 3 timestamped lines to publish to LRCLIB.".to_string());
        }
        let plain_lyrics = parsed
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        let (clean_title, artists, _) = extract_query_title_and_artists(&track.title, &track.artist);
        let track_name = if clean_title.is_empty() {
            track.title.trim().to_string()
        } else {
            clean_title
        };
        let artist_name = artists
            .first()
            .cloned()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| track.artist.trim().to_string());
        if track_name.is_empty() || artist_name.is_empty() {
            return Err("Missing track title or artist name for LRCLIB publish.".to_string());
        }
        let album_name = track.album.clone().unwrap_or_default();
        let duration = f64::from(track.duration_secs);
        if duration < 5.0 {
            return Err("Track duration is unavailable for LRCLIB publish.".to_string());
        }

        // Step 1: Request Proof-of-Work challenge from LRCLIB
        let challenge_resp = self
            .http()
            .post("https://lrclib.net/api/request-challenge")
            .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| format!("LRCLIB challenge request failed: {e}"))?;
        if !challenge_resp.status().is_success() {
            return Err(format!(
                "LRCLIB challenge failed (HTTP {})",
                challenge_resp.status().as_u16()
            ));
        }
        let challenge_json: Value = challenge_resp
            .json()
            .await
            .map_err(|e| format!("Invalid LRCLIB challenge response: {e}"))?;
        let prefix = challenge_json
            .get("prefix")
            .and_then(Value::as_str)
            .ok_or_else(|| "LRCLIB challenge missing prefix".to_string())?
            .to_string();
        let target = challenge_json
            .get("target")
            .and_then(Value::as_str)
            .ok_or_else(|| "LRCLIB challenge missing target".to_string())?
            .to_string();

        // Step 2: Solve SHA-256 Proof-of-Work off the async runtime
        let pow_prefix = prefix.clone();
        let pow_target = target.clone();
        let nonce = tokio::task::spawn_blocking(move || solve_lrclib_pow(&pow_prefix, &pow_target))
            .await
            .map_err(|e| format!("LRCLIB PoW worker failed: {e}"))??;

        // Step 3: Publish synced lyrics with X-Publish-Token
        let publish_token = format!("{prefix}:{nonce}");
        let payload = json!({
            "trackName": track_name,
            "artistName": artist_name,
            "albumName": album_name,
            "duration": duration,
            "plainLyrics": plain_lyrics,
            "syncedLyrics": trimmed_lrc,
        });
        let pub_resp = self
            .http()
            .post("https://lrclib.net/api/publish")
            .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
            .header("X-Publish-Token", publish_token)
            .json(&payload)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| format!("LRCLIB publish request failed: {e}"))?;
        if pub_resp.status().is_success() {
            Ok(())
        } else {
            let status = pub_resp.status().as_u16();
            let detail = pub_resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| {
                    v.get("message")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .unwrap_or_default();
            if detail.is_empty() {
                Err(format!("LRCLIB publish rejected (HTTP {status})"))
            } else {
                Err(format!("LRCLIB publish rejected (HTTP {status}): {detail}"))
            }
        }
    }

    /// Fetches real word- and syllable-synced Apple Music-style TTML lyrics from the official
    /// Better Lyrics production domain (`api.betterlyrics.org/getLyrics`, 3.0s timeout), falling
    /// back to legacy mirror `lyrics-api.boidu.dev/getLyrics` (2.5s timeout) ONLY on network,
    /// HTTP 5xx, or HTTP 429 failures (never on 401/404 miss).
    async fn fetch_better_lyrics_ttml(&self, track: &Track) -> Option<Vec<LyricLine>> {
        let (clean_title, artists, speed_modified) =
            extract_query_title_and_artists(&track.title, &track.artist);
        let primary_artist = artists
            .first()
            .cloned()
            .unwrap_or_else(|| clean_lyric_artist(&track.artist));
        if clean_title.is_empty() || primary_artist.is_empty() {
            return None;
        }
        let mut params: Vec<(&str, String)> = vec![
            ("s", clean_title),
            ("a", primary_artist),
        ];
        if track.duration_secs > 0 && !speed_modified {
            params.push(("d", track.duration_secs.to_string()));
        }

        let primary_res = self
            .http()
            .get("https://api.betterlyrics.org/getLyrics")
            .header(USER_AGENT, "ytm-desktop/1.0")
            .query(&params)
            .timeout(Duration::from_millis(3000))
            .send()
            .await;

        let resp = match primary_res {
            Ok(r) if r.status().is_success() => r,
            Ok(r)
                if r.status().is_server_error()
                    || r.status() == reqwest::StatusCode::TOO_MANY_REQUESTS =>
            {
                let fallback = self
                    .http()
                    .get("https://lyrics-api.boidu.dev/getLyrics")
                    .header(USER_AGENT, "ytm-desktop/1.0")
                    .query(&params)
                    .timeout(Duration::from_millis(2500))
                    .send()
                    .await
                    .ok()?;
                if !fallback.status().is_success() {
                    return None;
                }
                fallback
            }
            Ok(_) => return None, // 401/404 or other 4xx miss: do not hit legacy mirror
            Err(_) => {
                let fallback = self
                    .http()
                    .get("https://lyrics-api.boidu.dev/getLyrics")
                    .header(USER_AGENT, "ytm-desktop/1.0")
                    .query(&params)
                    .timeout(Duration::from_millis(2500))
                    .send()
                    .await
                    .ok()?;
                if !fallback.status().is_success() {
                    return None;
                }
                fallback
            }
        };

        let json: Value = resp.json().await.ok()?;
        let ttml = json.get("ttml").and_then(Value::as_str)?;
        let check_dur = if speed_modified {
            0
        } else {
            track.duration_secs
        };
        parse_ttml_lyrics(ttml, check_dur)
    }

    /// Fetches exact-`videoId` word-synced (`richSyncLyrics`) or line-synced (`syncedLyrics`)
    /// lyrics from SimpMusic (`api-lyrics.simpmusic.org/v1/{videoId}`, 3.0s timeout).
    async fn fetch_simpmusic_lyrics(&self, track: &Track) -> Option<(Vec<LyricLine>, bool)> {
        let vid = track.id.trim();
        if vid.is_empty()
            || vid
                .chars()
                .any(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        {
            return None;
        }
        let url = format!("https://api-lyrics.simpmusic.org/v1/{vid}");
        let resp = self
            .http()
            .get(&url)
            .header(USER_AGENT, "SimpMusicLyrics/1.0")
            .header("Accept", "application/json")
            .timeout(Duration::from_millis(3000))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let json: Value = resp.json().await.ok()?;
        parse_simpmusic_response(&json, track.duration_secs)
    }

    /// Fetches word- or line-synced TTML lyrics via Binimum / `lrc.red` (`lyrics-api.binimum.org/v2/lyrics/get`).
    async fn fetch_binimum_ttml_lyrics(&self, track: &Track) -> Option<(Vec<LyricLine>, bool)> {
        let (clean_title, artists, speed_modified) =
            extract_query_title_and_artists(&track.title, &track.artist);
        let primary_artist = artists
            .first()
            .cloned()
            .unwrap_or_else(|| clean_lyric_artist(&track.artist));
        if clean_title.is_empty() || primary_artist.is_empty() {
            return None;
        }
        let params = [
            ("title", clean_title.as_str()),
            ("artist", primary_artist.as_str()),
        ];
        let resp = self
            .http()
            .get("https://lyrics-api.binimum.org/v2/lyrics/get")
            .header(USER_AGENT, "ytm-desktop/1.0")
            .query(&params)
            .timeout(Duration::from_millis(2800))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let json: Value = resp.json().await.ok()?;
        let target_dur = if speed_modified {
            0.0
        } else {
            f64::from(track.duration_secs)
        };
        let lyrics_url = pick_best_binimum_candidate(&json, &clean_title, &artists, target_dur)?;
        let ttml_resp = self
            .http()
            .get(&lyrics_url)
            .header(USER_AGENT, "ytm-desktop/1.0")
            .timeout(Duration::from_millis(2800))
            .send()
            .await
            .ok()?;
        if !ttml_resp.status().is_success() {
            return None;
        }
        let ttml = ttml_resp.text().await.ok()?;
        let check_dur = if speed_modified {
            0
        } else {
            track.duration_secs
        };
        parse_ttml_lyrics_ex(&ttml, check_dur, true)
    }

    /// Lightweight community fallback (`unison.betterlyrics.org/lyrics?v=<videoId>`, 2.5s timeout),
    /// called ONLY after Stage 2 when no word-synced provider matched.
    async fn fetch_unison_lyrics(&self, track: &Track) -> Option<(Vec<LyricLine>, bool, String)> {
        let vid = track.id.trim();
        if vid.is_empty() {
            return None;
        }
        let resp = self
            .http()
            .get("https://unison.betterlyrics.org/lyrics")
            .header(USER_AGENT, "ytm-desktop/1.0")
            .query(&[("v", vid)])
            .timeout(Duration::from_millis(2500))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let json: Value = resp.json().await.ok()?;
        let speed_modified = is_speed_modified_title(&track.title);
        let check_dur = if speed_modified {
            0
        } else {
            track.duration_secs
        };
        parse_unison_response(&json, check_dur)
    }

    /// Multi-Stage Synced Lyrics Resolver (LRCLIB exact `/api/get` -> structured `/api/search`
    /// -> multi-artist, bare-title & camel-case split `?q=` search -> scored best synced LRC match).
    /// Also returns a matched `plainLyrics` fallback if LRCLIB only holds plain text.
    async fn fetch_lrclib_synced(
        &self,
        track: &Track,
    ) -> (Option<(Vec<LyricLine>, Option<String>)>, Option<String>) {
        let (clean_title, artists, speed_modified) =
            extract_query_title_and_artists(&track.title, &track.artist);
        let full_artist = sanitize_artist_name(&track.artist);
        let primary_artist = artists
            .first()
            .cloned()
            .unwrap_or_else(|| clean_lyric_artist(&track.artist));
        let camel_artist = split_camel_case(&primary_artist);
        let bare_title = strip_all_brackets(&clean_title);

        if clean_title.is_empty() {
            return (None, None);
        }
        let target_dur = if speed_modified {
            0.0
        } else {
            f64::from(track.duration_secs)
        };

        // Stage 1: Exact `/api/get` (accept ONLY when non-empty syncedLyrics exist!)
        let mut stage1_artists: Vec<&str> = Vec::new();
        for cand in [primary_artist.as_str(), camel_artist.as_str(), full_artist.as_str()] {
            if !cand.is_empty() && !stage1_artists.iter().any(|e| e.eq_ignore_ascii_case(cand)) {
                stage1_artists.push(cand);
            }
        }
        for artist_try in stage1_artists {
            let mut params = vec![
                ("track_name", clean_title.as_str().to_string()),
                ("artist_name", artist_try.to_string()),
            ];
            if track.duration_secs > 0 && !speed_modified {
                params.push(("duration", track.duration_secs.to_string()));
            }
            if let Ok(resp) = self
                .http()
                .get("https://lrclib.net/api/get")
                .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
                .query(&params)
                .timeout(Duration::from_secs(4))
                .send()
                .await
                && resp.status().is_success()
                && let Ok(json) = resp.json::<Value>().await
                && let Some(synced_raw) = json.get("syncedLyrics").and_then(Value::as_str)
            {
                let item_dur = json.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
                let lines = parse_lrc(synced_raw);
                if lines.len() >= 3 && lrclib_duration_within_bounds(item_dur, target_dur) {
                    let plain = json
                        .get("plainLyrics")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    return (Some((lines, plain)), None);
                }
            }
        }

        // Stage 2A: Structured `/api/search?track_name=<cleanTitle>&artist_name=<artist>`
        let mut all_candidates: Vec<Value> = Vec::new();
        let search_artist = if !camel_artist.is_empty() {
            camel_artist.as_str()
        } else {
            primary_artist.as_str()
        };
        if !search_artist.is_empty()
            && let Some(items) = self
                .lrclib_search_query(&[
                    ("track_name", clean_title.as_str()),
                    ("artist_name", search_artist),
                ])
                .await
        {
            all_candidates.extend(items);
        }

        if let Some(best) = pick_best_lrclib_synced(&all_candidates, &clean_title, &artists, target_dur) {
            return (Some(best), None);
        }

        // Stage 2B (Multi-artist, glued camelCase artist, & bare-title fallback without brackets):
        let q1 = if search_artist.is_empty() {
            clean_title.clone()
        } else {
            format!("{clean_title} {search_artist}")
        };
        let q2 = if let Some(a2) = artists.get(1) {
            format!("{clean_title} {a2}")
        } else if !bare_title.is_empty() && !bare_title.eq_ignore_ascii_case(&clean_title) {
            if search_artist.is_empty() {
                bare_title.clone()
            } else {
                format!("{bare_title} {search_artist}")
            }
        } else {
            String::new()
        };
        let track_name_q = if !bare_title.is_empty() && !bare_title.eq_ignore_ascii_case(&clean_title) {
            bare_title.as_str()
        } else {
            clean_title.as_str()
        };
        let q4 = if !bare_title.is_empty()
            && !bare_title.eq_ignore_ascii_case(&clean_title)
            && artists.get(1).is_some()
        {
            if search_artist.is_empty() {
                bare_title.clone()
            } else {
                format!("{bare_title} {search_artist}")
            }
        } else {
            String::new()
        };

        let p1 = [("q", q1.as_str())];
        let p2 = [("q", q2.as_str())];
        let p3 = [("track_name", track_name_q)];
        let p4 = [("q", q4.as_str())];

        let (r1, r2, r3, r4) = tokio::join!(
            Box::pin(self.lrclib_search_query(&p1)),
            Box::pin(async {
                if q2.is_empty() {
                    None
                } else {
                    self.lrclib_search_query(&p2).await
                }
            }),
            Box::pin(self.lrclib_search_query(&p3)),
            Box::pin(async {
                if q4.is_empty() {
                    None
                } else {
                    self.lrclib_search_query(&p4).await
                }
            }),
        );

        for batch in [r1, r2, r3, r4].into_iter().flatten() {
            all_candidates.extend(batch);
        }

        if let Some(best) = pick_best_lrclib_synced(&all_candidates, &clean_title, &artists, target_dur) {
            return (Some(best), None);
        }
        if !bare_title.is_empty()
            && !bare_title.eq_ignore_ascii_case(&clean_title)
            && let Some(best) =
                pick_best_lrclib_synced(&all_candidates, &bare_title, &artists, target_dur)
        {
            return (Some(best), None);
        }

        let plain_fb = pick_best_lrclib_plain(&all_candidates, &clean_title, &artists, target_dur)
            .or_else(|| {
                (!bare_title.is_empty() && !bare_title.eq_ignore_ascii_case(&clean_title))
                    .then(|| pick_best_lrclib_plain(&all_candidates, &bare_title, &artists, target_dur))
                    .flatten()
            });
        (None, plain_fb)
    }

    /// Stage 2C: When Stage 1–2B miss AND official YTM plain lyrics exist, attempt ONE fast
    /// parallel LRCLIB recovery pass via:
    /// 1. Latin -> Cyrillic title transliteration (e.g., `"ONA - ONO"` -> `"ОНА - ОНО"`), AND
    /// 2. Distinctive opening lyric-line search (`len >= 18` chars).
    ///
    /// Accepts ONLY candidates with genuine synced LRC (>= 3 lines) AND word-token overlap >= 0.35!
    async fn recover_lrclib_synced_from_body(
        &self,
        track: &Track,
        ytm_body: &str,
    ) -> Option<(Vec<LyricLine>, Option<String>)> {
        let (clean_title, artists, speed_modified) =
            extract_query_title_and_artists(&track.title, &track.artist);
        let primary_artist = artists
            .first()
            .cloned()
            .unwrap_or_else(|| clean_lyric_artist(&track.artist));
        let search_artist = split_camel_case(&primary_artist);
        let target_dur = if speed_modified {
            0.0
        } else {
            f64::from(track.duration_secs)
        };

        // 1. Transliterate Romanized Cyrillic title when body contains Cyrillic text.
        let mut cyr_query_with_artist = String::new();
        let mut cyr_query_only = String::new();
        if contains_cyrillic(ytm_body) {
            let title_src = if is_mostly_latin_ascii(&clean_title) && !clean_title.is_empty() {
                clean_title.as_str()
            } else if is_mostly_latin_ascii(&track.title) {
                track.title.as_str()
            } else {
                ""
            };
            if !title_src.is_empty() {
                let cyr_title = transliterate_latin_to_cyrillic(title_src);
                if !cyr_title.is_empty() {
                    cyr_query_only = cyr_title.clone();
                    if !search_artist.is_empty() {
                        let cyr_artist = if is_mostly_latin_ascii(&search_artist) {
                            transliterate_latin_to_cyrillic(&search_artist)
                        } else {
                            search_artist.clone()
                        };
                        cyr_query_with_artist = format!("{cyr_title} {cyr_artist}");
                    }
                }
            }
        }

        // 2. Pick first distinctive lyric line (>= 18 chars, not a `[Verse]` section header).
        let snippet = extract_distinctive_lyric_line(ytm_body).unwrap_or_default();
        let snippet_with_artist = if !snippet.is_empty() && !search_artist.is_empty() {
            format!("{search_artist} {snippet}")
        } else {
            snippet.clone()
        };

        let p_cyr_a = [("q", cyr_query_with_artist.as_str())];
        let p_cyr_t = [("q", cyr_query_only.as_str())];
        let p_snip = [("q", snippet_with_artist.as_str())];
        let p_art = [("artist_name", search_artist.as_str())];

        let (r1, r2, r3, r4) = tokio::join!(
            Box::pin(async {
                if cyr_query_with_artist.is_empty() {
                    None
                } else {
                    self.lrclib_search_query(&p_cyr_a).await
                }
            }),
            Box::pin(async {
                if cyr_query_only.is_empty() {
                    None
                } else {
                    self.lrclib_search_query(&p_cyr_t).await
                }
            }),
            Box::pin(async {
                if snippet_with_artist.is_empty() {
                    None
                } else {
                    self.lrclib_search_query(&p_snip).await
                }
            }),
            Box::pin(async {
                if search_artist.is_empty() {
                    None
                } else {
                    self.lrclib_search_query(&p_art).await
                }
            }),
        );

        let mut candidates: Vec<Value> = Vec::new();
        for batch in [r1, r2, r3, r4].into_iter().flatten() {
            candidates.extend(batch);
        }
        pick_best_lrclib_by_lyric_overlap(&candidates, ytm_body, target_dur)
    }

    async fn lrclib_search_query(&self, params: &[(&str, &str)]) -> Option<Vec<Value>> {
        let resp = self
            .http()
            .get("https://lrclib.net/api/search")
            .header(USER_AGENT, "YouTubeMusicDesktop/1.0 (Rust Native Player)")
            .query(params)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json::<Vec<Value>>().await.ok()
    }

    async fn fetch_account_profile(
        &self,
        cookie_header: &str,
        sapisid: &str,
    ) -> anyhow::Result<(Option<String>, Option<String>, Option<String>, Option<String>)> {
        let headers = build_innertube_headers(Some((cookie_header, sapisid, "0", None)))?;
        let body = json!({ "context": innertube_web_remix_context() });
        let resp = self
            .http()
            .post("https://music.youtube.com/youtubei/v1/account/account_menu?prettyPrint=false")
            .headers(headers)
            .json(&body)
            .send()
            .await?;

        let data: Value = resp.json().await?;
        let header = data.pointer(
            "/actions/0/openPopupAction/popup/multiPageMenuRenderer/header/activeAccountHeaderRenderer",
        );
        let name = header
            .and_then(|h| extract_text(h.get("accountName")))
            .filter(|s| !s.is_empty());
        let handle = header
            .and_then(|h| {
                extract_text(h.get("channelHandle")).or_else(|| extract_text(h.get("email")))
            })
            .filter(|s| !s.is_empty());
        let avatar = header
            .and_then(|h| h.pointer("/accountPhoto/thumbnails"))
            .and_then(best_json_thumbnail);
        Ok((name, handle, avatar, None))
    }

    async fn fetch_innertube_home(&self, liked: &HashSet<String>) -> anyhow::Result<HomeFeed> {
        let body = json!({
            "context": innertube_web_remix_context(),
            "browseId": "FEmusic_home"
        });
        let data = self.innertube_post("browse", &body).await?;
        let sections = data
            .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("Missing FEmusic_home sectionListRenderer"))?;

        let mut carousels = Vec::new();
        let mut expanded_sparse_shelves = 0usize;

        for sec in sections {
            if let Some(carousel) = sec.get("musicCarouselShelfRenderer") {
                let title = carousel
                    .pointer("/header/musicCarouselShelfBasicHeaderRenderer/title")
                    .and_then(|v| extract_text(Some(v)))
                    .unwrap_or_else(|| "Recommended".to_string());
                let more_browse_ep = carousel.pointer(
                    "/header/musicCarouselShelfBasicHeaderRenderer/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint",
                );
                let more_browse_id = more_browse_ep
                    .and_then(|ep| ep.get("browseId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let more_browse_params = more_browse_ep
                    .and_then(|ep| ep.get("params"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);

                let Some(items) = carousel.get("contents").and_then(Value::as_array) else {
                    continue;
                };

                let mut tracks = Vec::new();
                let mut albums = Vec::new();
                let mut playlists = Vec::new();
                let mut artists = Vec::new();

                for item in items {
                    if let Some(mrlir) = item.get("musicResponsiveListItemRenderer")
                        && let Some(t) = parse_mrlir_track(mrlir, liked)
                    {
                        tracks.push(t);
                    } else if let Some(mtrir) = item.get("musicTwoRowItemRenderer") {
                        parse_mtrir(mtrir, liked, &mut tracks, &mut albums, &mut playlists, &mut artists);
                    }
                }

                if !tracks.is_empty() {
                    tracks = deduplicate_tracks_prefer_official(tracks);

                    // If a track carousel (e.g. `Forgotten favorites`) returned < 12 tracks and
                    // exposes a `moreContentButton` browse endpoint, fetch the expanded shelf page
                    // with a tight 2.5s timeout so Home stays responsive while filling all columns.
                    if tracks.len() < 12
                        && expanded_sparse_shelves < 2
                        && let Some(ref bid) = more_browse_id
                    {
                        expanded_sparse_shelves += 1;
                        if let Ok(Ok(extra)) = tokio::time::timeout(
                            Duration::from_millis(2500),
                            self.fetch_shelf_more_tracks(bid, more_browse_params.as_deref(), liked),
                        )
                        .await
                        {
                            for cand in extra {
                                if tracks.len() >= 16 {
                                    break;
                                }
                                if !tracks.iter().any(|t| tracks_are_canonical_duplicates(t, &cand)) {
                                    tracks.push(cand);
                                }
                            }
                        }
                    }
                }

                if !tracks.is_empty() {
                    carousels.push(HomeShelf {
                        title,
                        kind: "tracks".to_string(),
                        tracks,
                        albums,
                        playlists,
                        artists,
                    });
                } else if !playlists.is_empty() {
                    carousels.push(HomeShelf {
                        title,
                        kind: "playlists".to_string(),
                        tracks,
                        albums,
                        playlists,
                        artists,
                    });
                } else if !albums.is_empty() {
                    carousels.push(HomeShelf {
                        title,
                        kind: "albums".to_string(),
                        tracks,
                        albums,
                        playlists,
                        artists,
                    });
                } else if !artists.is_empty() {
                    carousels.push(HomeShelf {
                        title,
                        kind: "artists".to_string(),
                        tracks,
                        albums,
                        playlists,
                        artists,
                    });
                }
            }
        }

        let (quick_picks, shelves) = partition_home_carousels(carousels);

        Ok(HomeFeed {
            quick_picks,
            daily_mixes: Vec::new(),
            shelves,
            from_cache: false,
        })
    }

    async fn fetch_shelf_more_tracks(
        &self,
        browse_id: &str,
        params: Option<&str>,
        liked: &HashSet<String>,
    ) -> anyhow::Result<Vec<Track>> {
        let mut body = json!({
            "context": innertube_web_remix_context(),
            "browseId": browse_id,
        });
        if let Some(p) = params
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("params".to_string(), Value::String(p.to_string()));
        }
        let data = self.innertube_post("browse", &body).await?;
        let mut tracks = Vec::new();
        let mut albums = Vec::new();
        let mut playlists = Vec::new();
        let mut artists = Vec::new();

        let mut stack: Vec<&Value> = vec![&data];
        while let Some(node) = stack.pop() {
            match node {
                Value::Object(map) => {
                    if let Some(mrlir) = map.get("musicResponsiveListItemRenderer")
                        && let Some(t) = parse_mrlir_track(mrlir, liked)
                    {
                        tracks.push(t);
                        continue;
                    }
                    if let Some(mtrir) = map.get("musicTwoRowItemRenderer") {
                        parse_mtrir(mtrir, liked, &mut tracks, &mut albums, &mut playlists, &mut artists);
                        continue;
                    }
                    for v in map.values() {
                        if matches!(v, Value::Object(_) | Value::Array(_)) {
                            stack.push(v);
                        }
                    }
                }
                Value::Array(arr) => {
                    for v in arr.iter().rev() {
                        if matches!(v, Value::Object(_) | Value::Array(_)) {
                            stack.push(v);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(deduplicate_tracks_prefer_official(tracks))
    }

    /// Reports user-initiated playback / watchtime to Google YouTube Music Cloud History
    /// via authenticated InnerTube `player` (`playbackTracking.videostatsPlaybackUrl` &
    /// `videostatsWatchtimeUrl`) so plays sync cleanly across iPhone/PC/TV History, Quick Picks & Recap.
    pub async fn report_cloud_playback(
        &self,
        video_id: &str,
        duration_secs: f64,
        watched_secs: f64,
        watchtime_only: bool,
    ) {
        let vid = video_id.trim();
        if vid.is_empty() {
            return;
        }
        let auth_tuple = {
            let g = self.session.read().unwrap_or_else(|e| e.into_inner());
            match (&g.cookie, &g.sapisid) {
                (Some(c), Some(s)) if !c.is_empty() && !s.is_empty() => Some((
                    c.clone(),
                    s.clone(),
                    g.auth_user.clone(),
                    g.page_id.clone(),
                )),
                _ => None,
            }
        };
        let Some((cookie, sapisid, auth_user, page_id)) = auth_tuple else {
            return;
        };

        let body = json!({
            "context": innertube_web_remix_context(),
            "videoId": vid,
            "racyCheckOk": true,
            "contentCheckOk": true,
        });
        let player_res = tokio::time::timeout(
            Duration::from_secs(6),
            self.innertube_post("player", &body),
        )
        .await;
        let data = match player_res {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                warn!(video_id = %vid, err = ?e, "Cloud playback tracking player lookup failed");
                return;
            }
            Err(_) => {
                warn!(video_id = %vid, "Cloud playback tracking player lookup timed out");
                return;
            }
        };

        let playback_base = data
            .pointer("/playbackTracking/videostatsPlaybackUrl/baseUrl")
            .and_then(Value::as_str);
        let watchtime_base = data
            .pointer("/playbackTracking/videostatsWatchtimeUrl/baseUrl")
            .and_then(Value::as_str);

        if playback_base.is_none() && watchtime_base.is_none() {
            debug!(video_id = %vid, "No playbackTracking URLs returned by InnerTube player");
            return;
        }

        let headers = match build_innertube_headers(Some((
            cookie.as_str(),
            sapisid.as_str(),
            auth_user.as_str(),
            page_id.as_deref(),
        ))) {
            Ok(mut h) => {
                h.remove(CONTENT_TYPE);
                h
            }
            Err(e) => {
                warn!(video_id = %vid, err = ?e, "Failed building cloud tracking headers");
                return;
            }
        };

        let cpn = generate_cpn();
        let safe_dur = if duration_secs.is_finite() && duration_secs > 0.0 {
            duration_secs
        } else {
            0.0
        };
        let safe_watched = if watched_secs.is_finite() && watched_secs > 0.0 {
            if safe_dur > 0.0 {
                watched_secs.min(safe_dur)
            } else {
                watched_secs
            }
        } else {
            8.0
        };

        let mut reported_any = false;
        if !watchtime_only
            && let Some(base) = playback_base
            && let Some(url) = build_tracking_url(base, &cpn, safe_dur, safe_watched, false)
        {
            match self
                .http()
                .get(&url)
                .headers(headers.clone())
                .timeout(Duration::from_secs(6))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    reported_any = true;
                    debug!(video_id = %vid, status = %resp.status(), "Reported videostatsPlaybackUrl ping");
                }
                Ok(resp) => {
                    warn!(video_id = %vid, status = %resp.status(), "videostatsPlaybackUrl ping returned non-2xx");
                }
                Err(e) => {
                    warn!(video_id = %vid, err = ?e, "videostatsPlaybackUrl ping failed");
                }
            }
        }

        if let Some(base) = watchtime_base
            && let Some(url) = build_tracking_url(base, &cpn, safe_dur, safe_watched, true)
        {
            match self
                .http()
                .get(&url)
                .headers(headers)
                .timeout(Duration::from_secs(6))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    reported_any = true;
                    debug!(
                        video_id = %vid,
                        watched_secs = safe_watched,
                        watchtime_only,
                        status = %resp.status(),
                        "Reported videostatsWatchtimeUrl ping"
                    );
                }
                Ok(resp) => {
                    warn!(video_id = %vid, status = %resp.status(), "videostatsWatchtimeUrl ping returned non-2xx");
                }
                Err(e) => {
                    warn!(video_id = %vid, err = ?e, "videostatsWatchtimeUrl ping failed");
                }
            }
        }

        if reported_any {
            let mut cache_g = self
                .cloud_history_cache
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *cache_g = None;
        }
    }

    /// Fetches live Google Cloud YouTube Music watch history (`FEmusic_history`)
    /// in newest-first recency order (deduplicated by video id) with a 4s timeout and short 45s TTL cache.
    pub async fn fetch_cloud_history(&self, limit: usize) -> anyhow::Result<Vec<Track>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let account_id = {
            let g = self.session.read().unwrap_or_else(|e| e.into_inner());
            if g.cookie.as_deref().unwrap_or("").is_empty()
                || g.sapisid.as_deref().unwrap_or("").is_empty()
            {
                return Ok(Vec::new());
            }
            g.account_id.clone()
        };

        {
            let cache_g = self
                .cloud_history_cache
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((fetched_at, cached_acct, cached_tracks)) = cache_g.as_ref()
                && fetched_at.elapsed() < Duration::from_secs(45)
                && cached_acct == &account_id
            {
                return Ok(cached_tracks.iter().take(limit).cloned().collect());
            }
        }

        let body = json!({
            "context": innertube_web_remix_context(),
            "browseId": "FEmusic_history"
        });
        let data = tokio::time::timeout(
            Duration::from_secs(4),
            self.innertube_post("browse", &body),
        )
        .await
        .map_err(|_| anyhow!("InnerTube FEmusic_history timed out"))??;

        let liked = self.cache.liked_track_set();
        let mut tracks = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        // Primary forward traversal over `sectionListRenderer.contents` -> `musicShelfRenderer.contents`
        // preserves exact Google Cloud newest-first recency order.
        if let Some(sections) = data
            .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
            .and_then(Value::as_array)
        {
            for sec in sections {
                if let Some(items) = sec
                    .pointer("/musicShelfRenderer/contents")
                    .and_then(Value::as_array)
                {
                    for item in items {
                        if let Some(mrlir) = item.get("musicResponsiveListItemRenderer")
                            && let Some(t) = parse_mrlir_track(mrlir, &liked)
                            && !t.id.is_empty()
                            && seen_ids.insert(t.id.clone())
                        {
                            tracks.push(t);
                            if tracks.len() >= 80 {
                                break;
                            }
                        }
                    }
                }
                if tracks.len() >= 80 {
                    break;
                }
            }
        }

        // Fallback iterative stack walk if Google changes the outer tab wrapper shape.
        if tracks.is_empty() {
            let mut stack: Vec<&Value> = vec![&data];
            while let Some(node) = stack.pop() {
                match node {
                    Value::Object(map) => {
                        if let Some(mrlir) = map.get("musicResponsiveListItemRenderer")
                            && let Some(t) = parse_mrlir_track(mrlir, &liked)
                            && !t.id.is_empty()
                            && seen_ids.insert(t.id.clone())
                        {
                            tracks.push(t);
                            if tracks.len() >= 80 {
                                break;
                            }
                            continue;
                        }
                        for v in map.values() {
                            if matches!(v, Value::Object(_) | Value::Array(_)) {
                                stack.push(v);
                            }
                        }
                    }
                    Value::Array(arr) => {
                        for v in arr.iter().rev() {
                            if matches!(v, Value::Object(_) | Value::Array(_)) {
                                stack.push(v);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        {
            let mut cache_g = self
                .cloud_history_cache
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *cache_g = Some((Instant::now(), account_id, tracks.clone()));
        }

        debug!(count = tracks.len(), "Fetched Android TV Google Cloud History (FEmusic_history)");
        Ok(tracks.into_iter().take(limit).collect())
    }

    async fn innertube_post(&self, endpoint: &str, body: &Value) -> anyhow::Result<Value> {
        let auth_tuple = {
            let g = self.session.read().unwrap_or_else(|e| e.into_inner());
            match (&g.cookie, &g.sapisid) {
                (Some(c), Some(s)) => Some((
                    c.clone(),
                    s.clone(),
                    g.auth_user.clone(),
                    g.page_id.clone(),
                )),
                _ => None,
            }
        };

        let headers = match &auth_tuple {
            Some((c, s, au, pid)) => {
                build_innertube_headers(Some((c.as_str(), s.as_str(), au.as_str(), pid.as_deref())))?
            }
            None => build_innertube_headers(None)?,
        };

        let url = format!("https://music.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false");
        let resp = self
            .http()
            .post(&url)
            .headers(headers)
            .timeout(PLAYLIST_REQUEST_TIMEOUT)
            .json(body)
            .send()
            .await
            .with_context(|| format!("InnerTube POST {endpoint} failed"))?;

        if !resp.status().is_success() {
            return Err(anyhow!(
                "InnerTube {endpoint} returned HTTP {}",
                resp.status()
            ));
        }
        Ok(resp.json().await?)
    }

    /// Sends an InnerTube POST using the mobile `ANDROID_MUSIC` client identity & User-Agent
    /// so YouTube Music returns genuine Musixmatch / LyricFind `timedLyricsData`.
    async fn innertube_android_music_post(
        &self,
        endpoint: &str,
        body: &Value,
    ) -> anyhow::Result<Value> {
        let headers = build_android_music_headers();
        let url = format!("https://music.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false");
        let resp = self
            .http()
            .post(&url)
            .headers(headers)
            .timeout(PLAYLIST_REQUEST_TIMEOUT)
            .json(body)
            .send()
            .await
            .with_context(|| format!("InnerTube ANDROID_MUSIC POST {endpoint} failed"))?;

        if !resp.status().is_success() {
            return Err(anyhow!(
                "InnerTube ANDROID_MUSIC {endpoint} returned HTTP {}",
                resp.status()
            ));
        }
        Ok(resp.json().await?)
    }

    async fn fetch_ios_visitor_data(
        &self,
        hl: &str,
        gl: &str,
        force_refresh: bool,
    ) -> anyhow::Result<String> {
        let now = Instant::now();
        if !force_refresh
            && let Ok(guard) = self.ios_visitor_data.read()
            && let Some((expires_at, vd)) = guard.as_ref()
            && now < *expires_at
            && !vd.is_empty()
        {
            return Ok(vd.clone());
        }

        let body = json!({
            "context": {
                "client": {
                    "clientName": "IOS",
                    "clientVersion": IOS_AUDIO_CLIENT_VERSION,
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "osName": "iPhone",
                    "osVersion": "18.3.2.22D82",
                    "hl": hl,
                    "gl": gl
                }
            }
        });

        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(IOS_AUDIO_USER_AGENT));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        let resp = self
            .http()
            .post("https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false")
            .headers(headers)
            .timeout(DIRECT_AUDIO_TIMEOUT)
            .json(&body)
            .send()
            .await
            .context("InnerTube IOS /visitor_id request failed")?;

        if !resp.status().is_success() {
            return Err(anyhow!(
                "InnerTube IOS /visitor_id returned HTTP {}",
                resp.status()
            ));
        }

        let payload: Value = resp
            .json()
            .await
            .context("Failed parsing IOS /visitor_id JSON")?;
        let vd = payload
            .pointer("/responseContext/visitorData")
            .or_else(|| payload.get("visitorData"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("Missing visitorData in IOS /visitor_id response"))?
            .to_string();

        if let Ok(mut guard) = self.ios_visitor_data.write() {
            *guard = Some((Instant::now() + IOS_VISITOR_DATA_TTL, vd.clone()));
        }
        Ok(vd)
    }

    async fn fetch_direct_audio_ios(
        &self,
        vid: &str,
        hl: &str,
        gl: &str,
        visitor_data: &str,
    ) -> anyhow::Result<DirectAudioStream> {
        let body = json!({
            "videoId": vid,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": {
                "client": {
                    "clientName": "IOS",
                    "clientVersion": IOS_AUDIO_CLIENT_VERSION,
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "osName": "iPhone",
                    "osVersion": "18.3.2.22D82",
                    "visitorData": visitor_data,
                    "hl": hl,
                    "gl": gl
                }
            }
        });

        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(IOS_AUDIO_USER_AGENT));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Ok(hv) = HeaderValue::from_str(visitor_data) {
            headers.insert("X-Goog-Visitor-Id", hv);
        }

        let resp = self
            .http()
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .headers(headers)
            .timeout(DIRECT_AUDIO_TIMEOUT)
            .json(&body)
            .send()
            .await
            .context("InnerTube IOS /player request failed")?;

        if !resp.status().is_success() {
            return Err(anyhow!(
                "InnerTube IOS /player returned HTTP {}",
                resp.status()
            ));
        }

        let payload: Value = resp
            .json()
            .await
            .context("Failed parsing IOS /player JSON")?;
        parse_direct_audio_stream_from_player_json(&payload, IOS_AUDIO_USER_AGENT)
    }

    async fn fetch_direct_audio_android_vr(
        &self,
        vid: &str,
        hl: &str,
        gl: &str,
        visitor_data: Option<&str>,
    ) -> anyhow::Result<DirectAudioStream> {
        let mut client = json!({
            "clientName": "ANDROID_VR",
            "clientVersion": ANDROID_VR_CLIENT_VERSION,
            "deviceMake": "Oculus",
            "deviceModel": "Quest 3",
            "osName": "Android",
            "osVersion": "12L",
            "androidSdkVersion": 32,
            "hl": hl,
            "gl": gl
        });
        if let Some(vd) = visitor_data.filter(|s| !s.is_empty())
            && let Some(obj) = client.as_object_mut()
        {
            obj.insert("visitorData".to_string(), json!(vd));
        }
        let body = json!({
            "videoId": vid,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": {
                "client": client
            }
        });

        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(ANDROID_VR_USER_AGENT));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert("X-YouTube-Client-Name", HeaderValue::from_static("28"));
        headers.insert(
            "X-YouTube-Client-Version",
            HeaderValue::from_static(ANDROID_VR_CLIENT_VERSION),
        );
        if let Some(vd) = visitor_data.filter(|s| !s.is_empty())
            && let Ok(hv) = HeaderValue::from_str(vd)
        {
            headers.insert("X-Goog-Visitor-Id", hv);
        }

        let resp = self
            .http()
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .headers(headers)
            .timeout(DIRECT_AUDIO_TIMEOUT)
            .json(&body)
            .send()
            .await
            .context("InnerTube ANDROID_VR /player request failed")?;

        if !resp.status().is_success() {
            return Err(anyhow!(
                "InnerTube ANDROID_VR /player returned HTTP {}",
                resp.status()
            ));
        }

        let payload: Value = resp
            .json()
            .await
            .context("Failed parsing ANDROID_VR /player JSON")?;
        parse_direct_audio_stream_from_player_json(&payload, ANDROID_VR_USER_AGENT)
    }

    /// Resolves a direct audio-only adaptive stream (`audio/mp4` itag=140 AAC preferred,
    /// falling back to `audio/webm` itag=251 Opus) for native zero-video Android TV `MediaPlayer`
    /// playback:
    /// 1. Primary: `IOS 20.10.4` + cached `visitorData` (works cleanly on official VEVO/UMG tracks)
    /// 2. Retry: refresh `visitorData` once and retry `IOS 20.10.4`
    /// 3. Fallback before IFrame: `ANDROID_VR` with `visitorData`
    ///
    /// Cached up to 2 hours respecting `expire=` query parameter (15-minute safety margin).
    pub async fn resolve_direct_audio_stream(
        &self,
        video_id: &str,
    ) -> anyhow::Result<DirectAudioStream> {
        let vid = video_id.trim();
        if vid.is_empty() {
            return Err(anyhow!("Empty video_id"));
        }

        let now = Instant::now();
        if let Ok(guard) = self.direct_audio_cache.read()
            && let Some((expires_at, cached)) = guard.get(vid)
            && now < *expires_at
        {
            return Ok(cached.clone());
        }

        let (hl, gl) = resolve_innertube_locale();
        let mut last_err: Option<anyhow::Error> = None;
        let mut active_vd: Option<String> = None;

        // Attempt 1 (Primary): IOS 20.10.4 + cached visitorData
        let mut resolved: Option<DirectAudioStream> = None;
        match self.fetch_ios_visitor_data(&hl, &gl, false).await {
            Ok(vd) => {
                active_vd = Some(vd.clone());
                match self.fetch_direct_audio_ios(vid, &hl, &gl, &vd).await {
                    Ok(stream) => resolved = Some(stream),
                    Err(err) => {
                        last_err = Some(err);
                    }
                }
            }
            Err(err) => {
                last_err = Some(err);
            }
        }

        // Attempt 2: refresh visitorData once and retry IOS 20.10.4
        if resolved.is_none() {
            match self.fetch_ios_visitor_data(&hl, &gl, true).await {
                Ok(fresh_vd) => {
                    active_vd = Some(fresh_vd.clone());
                    match self.fetch_direct_audio_ios(vid, &hl, &gl, &fresh_vd).await {
                        Ok(stream) => resolved = Some(stream),
                        Err(err) => {
                            last_err = Some(err);
                        }
                    }
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }

        // Attempt 3: ANDROID_VR fallback with visitorData before letting JS fall back to IFrame
        if resolved.is_none() {
            match self
                .fetch_direct_audio_android_vr(vid, &hl, &gl, active_vd.as_deref())
                .await
            {
                Ok(stream) => resolved = Some(stream),
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }

        let stream = resolved.ok_or_else(|| {
            last_err.unwrap_or_else(|| anyhow!("Direct audio stream unavailable"))
        })?;

        let ttl = compute_direct_audio_cache_ttl(&stream.url);
        if ttl >= Duration::from_secs(30)
            && let Ok(mut guard) = self.direct_audio_cache.write()
        {
            if guard.len() >= 64 {
                guard.retain(|_, (exp, _)| now < *exp);
                if guard.len() >= 64
                    && let Some(oldest_key) = guard
                        .iter()
                        .min_by_key(|(_, (exp, _))| *exp)
                        .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                }
            }
            guard.insert(vid.to_string(), (now + ttl, stream.clone()));
        }
        Ok(stream)
    }
}

fn parse_locale_hl_gl(raw: &str) -> (String, String) {
    let stripped = raw
        .trim()
        .split('.')
        .next()
        .unwrap_or("")
        .split('@')
        .next()
        .unwrap_or("");
    let parts: Vec<&str> = stripped
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .collect();
    let hl = parts
        .first()
        .copied()
        .filter(|s| (2..=3).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphabetic()))
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "en".to_string());
    let gl = parts
        .iter()
        .skip(1)
        .copied()
        .find(|s| s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic()))
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| "US".to_string());
    (hl, gl)
}

#[cfg(target_os = "windows")]
fn detect_os_locale() -> &'static (String, String) {
    static LOCALE: OnceLock<(String, String)> = OnceLock::new();
    LOCALE.get_or_init(|| {
        use windows::Win32::Globalization::GetUserDefaultLocaleName;
        let mut buf = [0u16; 85];
        let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
        if len > 1 {
            let s = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
            return parse_locale_hl_gl(&s);
        }
        ("en".to_string(), "US".to_string())
    })
}

#[cfg(not(target_os = "windows"))]
fn detect_os_locale() -> &'static (String, String) {
    static LOCALE: OnceLock<(String, String)> = OnceLock::new();
    LOCALE.get_or_init(|| {
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var)
                && !val.trim().is_empty()
                && !val.eq_ignore_ascii_case("C")
                && !val.eq_ignore_ascii_case("POSIX")
            {
                return parse_locale_hl_gl(&val);
            }
        }
        ("en".to_string(), "US".to_string())
    })
}

static ACTIVE_UI_LANG: RwLock<Option<String>> = RwLock::new(None);

/// Overrides the active YouTube Music InnerTube `hl`/`gl` locale (`"uk"` or `"en"`) so shelf
/// headings and recommendations stay 100% synchronized with the app's UI Language Switcher.
pub fn set_innertube_hl(lang: &str) {
    let clean = crate::models::sanitize_ui_lang(lang);
    if let Ok(mut g) = ACTIVE_UI_LANG.write() {
        *g = Some(clean);
    }
}

fn resolve_innertube_locale() -> (String, String) {
    let active_override = ACTIVE_UI_LANG.read().ok().and_then(|g| g.clone());
    match active_override.as_deref() {
        Some("uk") => ("uk".to_string(), "UA".to_string()),
        Some("en") => ("en".to_string(), "US".to_string()),
        _ => {
            let (d_hl, d_gl) = detect_os_locale();
            (d_hl.clone(), d_gl.clone())
        }
    }
}

fn generate_cpn() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut raw = [0u8; 16];
    if getrandom::getrandom(&mut raw).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for (i, b) in raw.iter_mut().enumerate() {
            *b = ((nanos >> ((i % 8) * 8)) ^ (i as u128 * 37)) as u8;
        }
    }
    raw.iter()
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect()
}

fn build_tracking_url(
    base_url: &str,
    cpn: &str,
    duration_secs: f64,
    watched_secs: f64,
    is_watchtime: bool,
) -> Option<String> {
    let mut parsed = url::Url::parse(base_url).ok()?;
    let existing_keys: HashSet<String> = parsed.query_pairs().map(|(k, _)| k.into_owned()).collect();
    let watched_str = format!("{watched_secs:.3}");
    let len_str = (duration_secs > 0.0).then(|| format!("{duration_secs:.3}"));

    {
        let mut qp = parsed.query_pairs_mut();
        if !existing_keys.contains("ver") {
            qp.append_pair("ver", "2");
        }
        if !existing_keys.contains("c") {
            qp.append_pair("c", "WEB_REMIX");
        }
        if !existing_keys.contains("cver") {
            qp.append_pair("cver", WEB_REMIX_CLIENT_VERSION);
        }
        if !existing_keys.contains("cpn") {
            qp.append_pair("cpn", cpn);
        }
        if !existing_keys.contains("el") {
            qp.append_pair("el", "detailpage");
        }
        if let Some(ref len) = len_str
            && !existing_keys.contains("len")
        {
            qp.append_pair("len", len);
        }
        if !existing_keys.contains("cmt") {
            qp.append_pair("cmt", &watched_str);
        }
        if !existing_keys.contains("st") {
            qp.append_pair("st", "0.000");
        }
        if !existing_keys.contains("et") {
            qp.append_pair("et", &watched_str);
        }
        if is_watchtime && !existing_keys.contains("state") {
            qp.append_pair("state", "playing");
        }
    }

    Some(parsed.to_string())
}

pub fn innertube_web_remix_context() -> Value {
    let (hl, gl) = resolve_innertube_locale();
    json!({
        "client": {
            "clientName": "WEB_REMIX",
            "clientVersion": WEB_REMIX_CLIENT_VERSION,
            "hl": hl,
            "gl": gl
        }
    })
}

pub fn innertube_android_music_context() -> Value {
    let (hl, gl) = resolve_innertube_locale();
    json!({
        "client": {
            "clientName": "ANDROID_MUSIC",
            "clientVersion": ANDROID_MUSIC_CLIENT_VERSION,
            "androidSdkVersion": 34,
            "hl": hl,
            "gl": gl
        }
    })
}

fn build_android_music_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(ANDROID_MUSIC_USER_AGENT));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("X-YouTube-Client-Name", HeaderValue::from_static("21"));
    headers.insert(
        "X-YouTube-Client-Version",
        HeaderValue::from_static(ANDROID_MUSIC_CLIENT_VERSION),
    );
    headers
}

fn compute_direct_audio_cache_ttl(stream_url: &str) -> Duration {
    const MAX_TTL_SECS: u64 = 2 * 3600;
    const SAFETY_MARGIN_SECS: u64 = 15 * 60;

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let expire_unix = stream_url
        .split_once('?')
        .map(|(_, q)| q)
        .and_then(|q| {
            q.split('&').find_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                if k == "expire" {
                    v.parse::<u64>().ok()
                } else {
                    None
                }
            })
        });

    if let Some(exp) = expire_unix
        && now_unix > 0
    {
        let remaining = exp.saturating_sub(now_unix);
        let safe = remaining.saturating_sub(SAFETY_MARGIN_SECS);
        return Duration::from_secs(safe.min(MAX_TTL_SECS));
    }
    Duration::from_secs(MAX_TTL_SECS)
}

fn parse_direct_audio_stream_from_player_json(
    payload: &Value,
    user_agent: &str,
) -> anyhow::Result<DirectAudioStream> {
    let status = payload
        .pointer("/playabilityStatus/status")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");
    if status != "OK" {
        let reason = payload
            .pointer("/playabilityStatus/reason")
            .and_then(Value::as_str)
            .unwrap_or("Stream unavailable");
        return Err(anyhow!("Playability status {status}: {reason}"));
    }

    let formats = payload
        .pointer("/streamingData/adaptiveFormats")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("Missing streamingData.adaptiveFormats"))?;

    let mut best_rank: (u8, u64) = (0, 0);
    let mut best_fmt: Option<(String, String, u64, f64)> = None;

    for fmt in formats {
        let Some(url) = fmt
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| !u.is_empty())
        else {
            continue;
        };
        let mime = fmt
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !mime.to_ascii_lowercase().starts_with("audio/") {
            continue;
        }
        let itag = fmt.get("itag").and_then(Value::as_u64).unwrap_or(0);
        let bitrate = fmt
            .get("averageBitrate")
            .or_else(|| fmt.get("bitrate"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        // Priority: itag=140 (MP4/AAC — universal Android TV HW codec + rock-solid seeking)
        // > other MP4 audio (141/139) > itag=251 (WebM/Opus 160k) > other Opus/audio.
        let tier: u8 = match itag {
            140 => 5,
            141 => 4,
            251 => 3,
            139 | 250 | 249 => 2,
            _ if mime.to_ascii_lowercase().starts_with("audio/mp4") => 4,
            _ if mime.to_ascii_lowercase().starts_with("audio/webm") => 2,
            _ => 1,
        };
        let rank = (tier, bitrate);
        if rank > best_rank {
            let content_len = fmt
                .get("contentLength")
                .and_then(|v| {
                    v.as_str()
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .or_else(|| v.as_u64())
                })
                .unwrap_or(0);
            let dur_ms = fmt
                .get("approxDurationMs")
                .and_then(|v| {
                    v.as_str()
                        .and_then(|s| s.parse::<f64>().ok())
                        .or_else(|| v.as_f64())
                })
                .unwrap_or(0.0);
            best_rank = rank;
            best_fmt = Some((
                url.to_string(),
                mime.to_string(),
                content_len,
                dur_ms / 1000.0,
            ));
        }
    }

    let (url, mime_type, content_length, fmt_dur) =
        best_fmt.ok_or_else(|| anyhow!("No direct audio-only adaptive format available"))?;

    let details_dur = payload
        .pointer("/videoDetails/lengthSeconds")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| v.as_f64())
        })
        .unwrap_or(0.0);
    let duration_secs = if details_dur > 0.0 {
        details_dur
    } else {
        fmt_dur
    };

    let loudness_db = payload
        .pointer("/playerConfig/audioConfig/loudnessDb")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v as f32);

    Ok(DirectAudioStream {
        url,
        mime_type,
        user_agent: user_agent.to_string(),
        content_length,
        duration_secs,
        loudness_db,
    })
}

fn build_innertube_headers(
    auth: Option<(&str, &str, &str, Option<&str>)>,
) -> anyhow::Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(WEB_USER_AGENT));
    headers.insert(ORIGIN, HeaderValue::from_static(YTM_ORIGIN));
    headers.insert(REFERER, HeaderValue::from_static("https://music.youtube.com/"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("X-YouTube-Client-Name", HeaderValue::from_static("67"));
    headers.insert(
        "X-YouTube-Client-Version",
        HeaderValue::from_static(WEB_REMIX_CLIENT_VERSION),
    );

    if let Some((cookie, sapisid, auth_user, page_id)) = auth {
        let auth_val = compute_sapisidhash(sapisid, YTM_ORIGIN);
        headers.insert(COOKIE, HeaderValue::from_str(cookie)?);
        headers.insert(AUTHORIZATION, HeaderValue::from_str(&auth_val)?);
        headers.insert("X-Goog-AuthUser", HeaderValue::from_str(auth_user)?);
        if let Some(pid) = page_id {
            headers.insert("X-Goog-PageId", HeaderValue::from_str(pid)?);
        }
    }
    Ok(headers)
}

pub fn compute_sapisidhash(sapisid: &str, origin: &str) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut hasher = Sha1::new();
    hasher.update(format!("{ts} {sapisid} {origin}").as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("SAPISIDHASH {ts}_{hex}")
}

pub fn extract_cookie_value(cookie_header: &str, name: &str) -> Option<String> {
    cookie_header.split(';').find_map(|pair| {
        let (k, v) = pair.trim().split_once('=')?;
        if k.trim() == name && !v.trim().is_empty() {
            Some(v.trim().to_string())
        } else {
            None
        }
    })
}

/// Parses standard, multi-timestamp (`[00:12.50][01:02.00] Chorus`), and enhanced word-by-word
/// LRC synced lyrics (`[00:12.50]<00:12.50>Hello <00:13.10>world`).
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let parse_ts = |ts: &str| -> Option<f64> {
        let (min_s, sec_s) = ts.split_once(':')?;
        let min = min_s.trim().parse::<f64>().ok()?;
        let sec = sec_s.trim().parse::<f64>().ok()?;
        (min.is_finite() && sec.is_finite() && min >= 0.0 && sec >= 0.0).then_some(min * 60.0 + sec)
    };

    let mut out = Vec::new();
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        let mut timestamps: Vec<f64> = Vec::new();

        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else {
                break;
            };
            let ts = &stripped[..end];
            rest = stripped[end + 1..].trim_start();
            if let Some(secs) = parse_ts(ts) {
                timestamps.push(secs);
            }
        }

        let body = rest.trim();
        if body.is_empty() || timestamps.is_empty() {
            continue;
        }

        // Parse optional enhanced-LRC inline `<mm:ss.xx>` word timestamps cleanly.
        let mut words: Vec<LyricWord> = Vec::new();
        let mut clean_parts: Vec<String> = Vec::new();
        if body.contains('<') && body.contains('>') {
            let mut cursor = body;
            let mut parsed_any_word_ts = false;
            while let Some(open) = cursor.find('<') {
                let prefix = &cursor[..open];
                if !prefix.is_empty() && !parsed_any_word_ts {
                    let trimmed = prefix.trim();
                    if !trimmed.is_empty() {
                        words.push(LyricWord {
                            time_secs: timestamps[0],
                            end_secs: None,
                            text: trimmed.to_string(),
                            space_after: true,
                        });
                        clean_parts.push(trimmed.to_string());
                    }
                }
                let after_open = &cursor[open + 1..];
                let Some(close) = after_open.find('>') else {
                    break;
                };
                let tag = &after_open[..close];
                let remainder = &after_open[close + 1..];
                let next_open = remainder.find('<').unwrap_or(remainder.len());
                let seg_text = remainder[..next_open].trim();
                if let Some(w_secs) = parse_ts(tag) {
                    parsed_any_word_ts = true;
                    if !seg_text.is_empty() {
                        words.push(LyricWord {
                            time_secs: w_secs,
                            end_secs: None,
                            text: seg_text.to_string(),
                            space_after: true,
                        });
                        clean_parts.push(seg_text.to_string());
                    }
                } else {
                    let literal = format!("<{tag}>{}", &remainder[..next_open]);
                    if !literal.trim().is_empty() {
                        clean_parts.push(literal.trim().to_string());
                    }
                }
                cursor = &remainder[next_open..];
            }
            if !parsed_any_word_ts {
                words.clear();
                clean_parts.clear();
            }
        }

        let clean_text = if !clean_parts.is_empty() {
            clean_parts.join(" ")
        } else {
            body.to_string()
        };
        if clean_text.is_empty() {
            continue;
        }

        for (idx, time_secs) in timestamps.iter().copied().enumerate() {
            let line_words = if idx == 0 {
                words.clone()
            } else {
                // Shift inline word timestamps by the line offset for multi-timestamp choruses.
                let delta = time_secs - timestamps[0];
                words
                    .iter()
                    .map(|w| LyricWord {
                        time_secs: (w.time_secs + delta).max(0.0),
                        end_secs: w.end_secs.map(|e| (e + delta).max(0.0)),
                        text: w.text.clone(),
                        space_after: w.space_after,
                    })
                    .collect()
            };
            out.push(LyricLine {
                time_secs,
                end_secs: None,
                text: clean_text.clone(),
                words: line_words,
            });
        }
    }
    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    out
}

/// Returns true for localized YouTube Music media-type prefixes/labels across Ukrainian,
/// English, Russian, Polish, German, French, and Spanish.
fn is_media_type_label(token: &str) -> bool {
    let lower = token.trim().to_lowercase();
    matches!(
        lower.as_str(),
        "song"
            | "video"
            | "single"
            | "album"
            | "ep"
            | "podcast"
            | "episode"
            | "playlist"
            | "track"
            | "artist"
            | "music video"
            // Ukrainian
            | "пісня"
            | "відео"
            | "сингл"
            | "альбом"
            | "подкаст"
            | "епізод"
            | "плейлист"
            | "трек"
            | "виконавець"
            | "музичне відео"
            | "кліп"
            // Russian
            | "песня"
            | "видео"
            | "эпизод"
            | "исполнитель"
            | "клип"
            // Polish
            | "utwór"
            | "piosenka"
            | "wideo"
            | "singiel"
            | "odcinek"
            | "playlista"
            | "wykonawca"
            | "teledysk"
            // German
            | "titel"
            | "lied"
            | "musikvideo"
            | "folge"
            | "künstler"
            // French
            | "chanson"
            | "titre"
            | "vidéo"
            | "épisode"
            | "artiste"
            | "clip"
            // Spanish
            | "canción"
            | "vídeo"
            | "sencillo"
            | "álbum"
            | "episodio"
            | "lista"
            | "artista"
            | "pista"
    )
}

/// Returns true for YouTube Music Recap playlist IDs (`LRYR...`).
pub fn is_recap_playlist_id(id: &str) -> bool {
    let trimmed = id.trim();
    trimmed.starts_with("LRYR") || trimmed.starts_with("VLLRYR")
}

/// Returns true if a shelf title, card title, or subtitle refers to YouTube Music Recap
/// across English, Ukrainian, and Russian locales.
pub fn is_recap_text(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    ["recap", "підсумки", "рікап", "рекап", "итоги"]
        .iter()
        .any(|kw| lower.contains(kw))
}

/// Identifies `Quick picks` shelves across English, Ukrainian, and Russian localized titles.
pub fn is_quick_picks_shelf(title: &str) -> bool {
    let lower = title.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    [
        "quick picks",
        "швидкі підбірки",
        "швидкий вибір",
        "быстрые подборки",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Identifies `"Covers and remixes"` spam shelves (slowed/sped-up/nightcore) across locales.
pub fn is_covers_and_remixes_shelf(title: &str) -> bool {
    let lower = title.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    [
        "covers and remixes",
        "cover and remix",
        "кавери та ремікси",
        "кавери й ремікси",
        "каверы и ремиксы",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Partitions raw InnerTube Home carousels into `(quick_picks, shelves)`:
/// - Assigns the genuine `Quick picks` carousel to `quick_picks` (NEVER also pushing it to `shelves`).
/// - Filters out Recap and `"Covers and remixes"` shelves.
/// - Only falls back to removing the first track carousel that is NOT `Forgotten favorites` and
///   NOT `Covers and remixes` if no explicit `Quick picks` shelf was returned (zero duplicates!).
pub fn partition_home_carousels(carousels: Vec<HomeShelf>) -> (Vec<Track>, Vec<HomeShelf>) {
    let mut quick_picks = Vec::new();
    let mut raw_shelves = Vec::with_capacity(carousels.len());

    for shelf in carousels {
        if is_quick_picks_shelf(&shelf.title) {
            if quick_picks.is_empty() && !shelf.tracks.is_empty() {
                quick_picks = shelf.tracks;
            }
            continue;
        }
        raw_shelves.push(shelf);
    }

    let mut shelves = filter_home_recap_shelves(raw_shelves);
    if quick_picks.is_empty()
        && let Some(idx) = shelves.iter().position(|s| {
            s.kind == "tracks"
                && !s.tracks.is_empty()
                && !is_forgotten_favorites_shelf(&s.title)
                && !is_covers_and_remixes_shelf(&s.title)
        })
    {
        quick_picks = shelves.remove(idx).tracks;
    }
    (quick_picks, shelves)
}

/// Removes Recap and `"Covers and remixes"` shelves (plus Recap playlist cards) from the Home
/// feed while keeping all non-Recap shelves and Daily Mixes untouched.
pub fn filter_home_recap_shelves(shelves: Vec<HomeShelf>) -> Vec<HomeShelf> {
    let mut out = Vec::with_capacity(shelves.len());
    for mut shelf in shelves {
        if is_recap_text(&shelf.title) || is_covers_and_remixes_shelf(&shelf.title) {
            continue;
        }
        if !shelf.playlists.is_empty() {
            shelf.playlists.retain(|p| {
                !is_recap_playlist_id(&p.id)
                    && !is_recap_text(&p.title)
                    && !is_recap_text(&p.subtitle)
            });
        }
        let has_items = !shelf.tracks.is_empty()
            || !shelf.albums.is_empty()
            || !shelf.playlists.is_empty()
            || !shelf.artists.is_empty();
        if has_items {
            out.push(shelf);
        }
    }
    out
}

/// Strips leading localized media-type labels (`"Song • "`, `"Пісня, "`, `"Відео • "`,
/// `"Песня, "`, `"Video - "`, etc.) or standalone media labels (`"Video"`, `"Відео"`, `"Song"`,
/// `"Пісня"`) using full Unicode `.to_lowercase()` via safe separator splitting, trailing
/// `" - Topic"`, and play/view counts so artist labels are always clean everywhere!
pub fn sanitize_artist_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();

    // 1. Repeatedly strip any leading localized media label before the earliest separator.
    loop {
        let earliest = [" • ", " · ", ", ", " - ", " – ", " — "]
            .into_iter()
            .filter_map(|sep| s.find(sep).map(|idx| (idx, sep)))
            .min_by_key(|&(idx, _)| idx);

        let Some((_, sep)) = earliest else {
            break;
        };
        if let Some((left, right)) = s.split_once(sep) {
            let right_trimmed = right.trim();
            if !right_trimmed.is_empty() && is_media_type_label(left) {
                s = right_trimmed.to_string();
                continue;
            }
        }
        break;
    }

    // 2. Strip bullet-separated metadata tokens (e.g., "Artist • 12M plays", "Пісня • TLC • 3:42").
    for sep in [" • ", " · "] {
        let parts: Vec<&str> = s.split(sep).map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.len() > 1 {
            let kept: Vec<&str> = parts
                .into_iter()
                .filter(|p| !is_media_or_meta_run(p) && parse_duration_str(p).is_none())
                .collect();
            s = kept.join(", ");
        }
    }

    // 3. Also drop any stray comma-separated media label, view/play counter, or duration token
    //    (e.g., "TLC, Пісня", "Tune Town ♡, 5.6M views", "Artist, 12 млн переглядів").
    if s.contains(", ") {
        let parts: Vec<&str> = s.split(", ").map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.len() > 1
            && parts
                .iter()
                .any(|p| is_media_or_meta_run(p) || parse_duration_str(p).is_some())
        {
            let kept: Vec<&str> = parts
                .into_iter()
                .filter(|p| !is_media_or_meta_run(p) && parse_duration_str(p).is_none())
                .collect();
            s = kept.join(", ");
        }
    }

    if let Some(stripped) = s.strip_suffix(" - Topic") {
        s = stripped.trim().to_string();
    }
    s = strip_decorative_symbols(&s);
    let normalized = s.split_whitespace().collect::<Vec<_>>().join(" ");
    // Never let a standalone media-type label ("Video", "Відео", "Song", "Пісня") survive as an artist!
    if normalized.is_empty()
        || is_media_or_meta_run(&normalized)
        || parse_duration_str(&normalized).is_some()
    {
        return String::new();
    }
    normalized
}

const DECORATIVE_SYMBOLS: &[char] = &[
    '♡', '♥', '★', '☆', '✦', '✧', '♪', '♫', '♬', '❀', '✿', '❖', '◆', '◇',
];

fn has_decorative_symbol(s: &str) -> bool {
    s.chars().any(|c| DECORATIVE_SYMBOLS.contains(&c))
}

fn strip_decorative_symbols(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if DECORATIVE_SYMBOLS.contains(&ch) {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Detects slowed / sped-up / nightcore upload tags so BPM lookups can defer to live WASAPI
/// tempo estimation instead of applying original studio-speed BPM!
pub fn is_speed_modified_title(title: &str) -> bool {
    let lower = title.to_lowercase();
    for phrase in [
        "slowed + reverb",
        "slowed & reverb",
        "slowed and reverb",
        "slowed down",
        "sped up",
        "speed up",
        "nightcore",
        "daycore",
    ] {
        if lower.contains(phrase) {
            return true;
        }
    }
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "slowed")
}

fn is_placeholder_artist(artist: &str) -> bool {
    let lower = artist.trim().to_lowercase();
    lower.is_empty()
        || is_media_type_label(&lower)
        || matches!(
            lower.as_str(),
            "unknown" | "unknown artist" | "youtube music" | "various artists"
        )
}

/// Normalizes `(title, artist)` on parsed YouTube Music tracks:
/// strips localized media labels (`"Video"`, `"Відео"`, `"Пісня, ..."`) and, when the artist
/// is missing/placeholder and the title follows `"<Artist> - <Song>"`, extracts the real artist
/// and clean song title so queue dedup, lyrics, and BPM/Key lookups all succeed!
pub fn normalize_track_title_artist(raw_title: &str, raw_artist: &str) -> (String, String) {
    let mut title = raw_title.trim().to_string();
    let mut artist = sanitize_artist_name(raw_artist);

    if is_placeholder_artist(&artist) {
        let earliest = [" - ", " – ", " — "]
            .into_iter()
            .filter_map(|sep| title.find(sep).map(|idx| (idx, sep)))
            .min_by_key(|&(idx, _)| idx);
        if let Some((_, sep)) = earliest
            && let Some((left, right)) = title.split_once(sep)
        {
            let cand_artist = sanitize_artist_name(left);
            let cand_title = right.trim();
            if !cand_artist.is_empty() && !cand_title.is_empty() && !is_media_or_meta_run(&cand_artist) {
                artist = cand_artist;
                title = cand_title.to_string();
            }
        }
    }

    if artist.is_empty() {
        artist = "YouTube Music".to_string();
    }
    (title, artist)
}

/// Returns true for non-artist metadata tokens YouTube Music mixes into track subtitle runs
/// across localized UI languages (e.g., `"Song"`, `"Пісня"`, `"12M plays"`, `"1,2 млн переглядів"`, `"2020"`).
fn is_media_or_meta_run(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    if is_media_type_label(t) {
        return true;
    }
    let lower = t.to_lowercase();
    if matches!(lower.as_str(), "•" | "·" | "&" | "," | "-" | "–" | "—" | "|") {
        return true;
    }
    if lower.ends_with(" plays")
        || lower.ends_with(" views")
        || lower.ends_with(" view")
        || lower.ends_with(" play")
        || lower.ends_with(" subscribers")
        || lower.ends_with(" listeners")
    {
        return true;
    }
    // Localized numeric view/play/subscriber counters (e.g. "12 млн переглядів", "500 тис. прослуховувань").
    if lower.chars().next().is_some_and(|c| c.is_ascii_digit())
        && [
            "перегляд",
            "прослух",
            "відтвор",
            "просм",
            "прослуш",
            "підпис",
            "подпис",
            "wyświetle",
            "odtworze",
            "aufruf",
            "wiedergab",
            "vues",
            "lecture",
            "vistas",
            "reproduccion",
        ]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return true;
    }
    // 4-digit release year token (1900..=2099)
    if t.len() == 4
        && let Ok(y) = t.parse::<u16>()
        && (1900..=2099).contains(&y)
    {
        return true;
    }
    false
}

/// Returns `true` if a playlist entry is YouTube Music's built-in system "Liked Music" /
/// "Liked Videos" auto-playlist so it never duplicates the dedicated pinned `#pin-liked` button.
pub fn is_system_liked_playlist(id: &str, title: &str) -> bool {
    let norm_id = id.trim().to_ascii_uppercase();
    if matches!(norm_id.as_str(), "LM" | "VLLM" | "VL_LM" | "LL") {
        return true;
    }
    let norm_title = title.trim().to_lowercase();
    matches!(
        norm_title.as_str(),
        "liked music"
            | "вподобана музика"
            | "понравившиеся"
            | "понравившаяся музыка"
            | "liked videos"
            | "liked songs"
    )
}

/// Removes ALL remaining `(...)` and `[...]` parenthetical/bracketed suffixes to form a clean
/// bare-title fallback for LRCLIB queries (e.g. `"Sky Is Over (Fawk Yeah Remix)"` -> `"Sky Is Over"`).
pub fn strip_all_brackets(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut paren_depth = 0u32;
    let mut bracket_depth = 0u32;
    for ch in raw.chars() {
        match ch {
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' if paren_depth > 0 => paren_depth -= 1,
            '[' => bracket_depth = bracket_depth.saturating_add(1),
            ']' if bracket_depth > 0 => bracket_depth -= 1,
            _ if paren_depth == 0 && bracket_depth == 0 => out.push(ch),
            _ => {}
        }
    }
    let clean = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        raw.trim().to_string()
    } else {
        clean
    }
}

fn compact_alnum(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Splits glued CamelCase names like `"PostMalone"` -> `"Post Malone"` while leaving normal
/// all-caps or spaced names (`"2WEI"`, `"STARSET"`, `"Post Malone"`) untouched.
fn split_camel_case(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(' ') {
        return trimmed.to_string();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut out = String::with_capacity(trimmed.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 && c.is_uppercase() && chars[i - 1].is_lowercase() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Strips noisy YouTube suffixes like `(Official HD Video)`, `(Official 4K Video)`, `(HD Video)`,
/// `(Official Music Video)`, `(Visualizer)`, `[Official Video]`, `(Explicit)`, `(Clean)`,
/// `(2015 - Remaster)`, `(prod. ...)`, `Remake`, `Remix`, `(feat. X)` for high LRCLIB / Deezer / deduplication match rates.
pub fn clean_lyric_title(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '(' || ch == '[' {
            let close = if ch == '(' { ')' } else { ']' };
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == close) {
                let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                let lower = inner.to_lowercase();
                let words: Vec<&str> = lower
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .collect();
                let noisy_phrase = [
                    "official hd video",
                    "official 4k video",
                    "hd video",
                    "4k video",
                    "official music video",
                    "music video",
                    "official video",
                    "official audio",
                    "lyric video",
                    "visualizer",
                    "official",
                    "video",
                    "audio",
                    "lyric",
                    "remaster",
                    "remake",
                    "remix",
                    "radio edit",
                    "extended mix",
                    "extended version",
                    "unplugged",
                    "acoustic",
                    "prod.",
                    "prod ",
                    "produced by",
                    "slowed",
                    "reverb",
                    "sped up",
                    "speed up",
                    "nightcore",
                    "daycore",
                    "best part",
                    "tik tok",
                    "tiktok",
                    "bass boosted",
                    "1 hour",
                    "loop",
                    "feat.",
                    "feat ",
                    "featuring",
                    "ft.",
                    "ft ",
                    "за участю",
                    "при участии",
                    "explicit",
                    "clean",
                    "version",
                    "live",
                    "from the",
                    "soundtrack",
                    "season ",
                    "cinematic",
                    "league of legends",
                    "офіційн",
                    "кліп",
                    "відео",
                    "видео",
                    "клип",
                    "аудіо",
                    "аудио",
                    "ремастер",
                ]
                .iter()
                .any(|kw| lower.contains(kw));
                let noisy_word = words.iter().any(|&w| {
                    matches!(
                        w,
                        "hd" | "4k"
                            | "hq"
                            | "mv"
                            | "ost"
                            | "feat"
                            | "ft"
                            | "prod"
                            | "remake"
                            | "remix"
                            | "unplugged"
                            | "acoustic"
                            | "nr"
                            | "slowed"
                            | "reverb"
                            | "nightcore"
                            | "daycore"
                            | "edit"
                            | "8d"
                            | "lyrics"
                    )
                });
                if noisy_phrase || noisy_word {
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        out.push(ch);
        i += 1;
    }

    // Strip decorative symbols & trailing " | ..." or " - Official / Remaster / Lyric / Video / Audio / Edit ..."
    let out_clean = strip_decorative_symbols(&out);
    let mut trimmed = out_clean.as_str().trim();
    if let Some((left, _)) = trimmed.split_once(" | ")
        && !left.trim().is_empty()
    {
        trimmed = left.trim();
    }
    let cleaned = if let Some((left, right)) = trimmed.rsplit_once(" - ") {
        let rl = right.to_lowercase();
        if rl.contains("official")
            || rl.contains("lyric")
            || rl.contains("audio")
            || rl.contains("video")
            || rl.contains("visualizer")
            || rl.contains("remaster")
            || rl.contains("remake")
            || rl.contains("remix")
            || rl.contains("radio edit")
            || rl.contains("extended")
            || rl.contains("unplugged")
            || rl.contains("acoustic")
            || rl.contains("prod.")
            || rl.contains("cinematic")
            || rl.contains("explicit")
            || rl.contains("clean")
            || rl.contains("slowed")
            || rl.contains("reverb")
            || rl.contains("sped up")
            || rl.contains("nightcore")
            || rl.contains("best part")
            || rl.contains("edit")
            || rl.contains("кліп")
            || rl.contains("відео")
        {
            left.trim()
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    // Strip bare trailing featuring or producer tags (" ft. Ozzy", " prod. HighPrixx", " за участю ...").
    let mut final_str = cleaned.to_string();
    let lower_final = final_str.to_lowercase();
    let earliest_feat = [
        " ft. ",
        " ft ",
        " feat. ",
        " feat ",
        " featuring ",
        " prod. ",
        " prod.",
        " prod ",
        " produced by ",
        " за участю ",
        " при участии ",
    ]
    .into_iter()
    .filter_map(|tag| lower_final.find(tag))
    .min();
    if let Some(byte_idx) = earliest_feat {
        let prefix_chars = lower_final[..byte_idx].chars().count();
        let cut: String = final_str.chars().take(prefix_chars).collect();
        if !cut.trim().is_empty() {
            final_str = cut.trim().to_string();
        }
    }

    // Strip unbracketed trailing upload/remix suffixes ("Best Part", "Slowed + Reverb", "Remake", "Remix", "Lyrics", "HD", "4K", "Edit").
    loop {
        let norm = final_str.split_whitespace().collect::<Vec<_>>().join(" ");
        let lower = norm.to_lowercase();
        let mut stripped_any = false;
        for suffix in [
            " best part",
            " slowed + reverb",
            " slowed & reverb",
            " slowed and reverb",
            " slowed down",
            " slowed",
            " sped up",
            " speed up",
            " nightcore",
            " official audio",
            " official video",
            " lyric video",
            " radio edit",
            " extended mix",
            " unplugged",
            " acoustic",
            " remake",
            " remix",
            " lyrics",
            " 4k",
            " hd",
            " edit",
        ] {
            if lower.ends_with(suffix) && norm.chars().count() > suffix.chars().count() + 1 {
                let keep_chars = norm.chars().count() - suffix.chars().count();
                let cand: String = norm.chars().take(keep_chars).collect();
                let cand_trimmed = cand
                    .trim_end_matches([' ', '-', '/', '|', '+', '&'])
                    .trim();
                if !cand_trimmed.is_empty() {
                    final_str = cand_trimmed.to_string();
                    stripped_any = true;
                    break;
                }
            }
        }
        if !stripped_any {
            final_str = norm;
            break;
        }
    }

    final_str.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extracts clean `(query_title, clean_artists, is_speed_modified)` for Deezer / MusicBrainz / LRCLIB
/// lookups, recovering `<Artist>` and `<Title>` from dirty reuploads such as:
/// `title = "Rammstein - Sonne [SLOWED] Best Part"`, `artist = "Tune Town ♡, 5.6M views"`
/// -> `("Sonne", ["Rammstein"], true)`, and
/// `title = "PostMalone - Better Now Remake (prod.HighPrixx)"`, `artist = "HighPrixx"`
/// -> `("Better Now", ["PostMalone"], false)`.
pub fn extract_query_title_and_artists(
    raw_title: &str,
    raw_artist: &str,
) -> (String, Vec<String>, bool) {
    let speed_modified = is_speed_modified_title(raw_title);
    let raw_artist_low = raw_artist.to_lowercase();
    let raw_title_low = raw_title.to_lowercase();
    let artist_looks_unofficial = is_placeholder_artist(raw_artist)
        || has_decorative_symbol(raw_artist)
        || raw_artist_low.contains("views")
        || raw_artist_low.contains("plays")
        || raw_artist_low.contains("перегляд")
        || raw_artist_low.contains(" - topic");
    let title_looks_reupload = raw_title_low.contains("remake")
        || raw_title_low.contains("remix")
        || raw_title_low.contains("prod.")
        || raw_title_low.contains("prod ")
        || raw_title_low.contains("official")
        || raw_title_low.contains("lyric")
        || raw_title_low.contains("slowed")
        || raw_title_low.contains("reverb")
        || raw_title_low.contains("sped up")
        || raw_title_low.contains("nightcore")
        || raw_title_low.contains("[nr]");

    let mut artists = extract_clean_artists(raw_artist);

    // Check if the raw title embeds "<Artist> - <Song>" (common on reuploads, remakes & lyric videos).
    let earliest_dash = [" - ", " – ", " — "]
        .into_iter()
        .filter_map(|sep| raw_title.find(sep).map(|idx| (idx, sep)))
        .min_by_key(|&(idx, _)| idx);

    if let Some((_, sep)) = earliest_dash
        && let Some((left, right)) = raw_title.split_once(sep)
    {
        let left_artists = extract_clean_artists(left);
        let right_title = clean_lyric_title(right);
        let left_clean = left.trim();
        let right_is_noise = {
            let rl = right.to_lowercase();
            rl.starts_with("official")
                || rl.starts_with("remaster")
                || rl.starts_with("lyric")
                || rl.starts_with("audio")
                || rl.starts_with("video")
        };
        if !right_is_noise
            && !left_artists.is_empty()
            && !right_title.is_empty()
            && left_clean.chars().count() <= 48
        {
            let left_norm = normalize_alnum_text(&left_artists[0]);
            let left_compact = compact_alnum(&left_artists[0]);
            let artist_matches_left = artists.iter().any(|a| {
                let na = normalize_alnum_text(a);
                let ca = compact_alnum(a);
                (!na.is_empty() && (na == left_norm || na.contains(&left_norm) || left_norm.contains(&na)))
                    || (!ca.is_empty() && !left_compact.is_empty() && ca == left_compact)
            });
            let right_compact = compact_alnum(right);
            let artist_is_producer_in_right = artists.iter().any(|a| {
                let ca = compact_alnum(a);
                ca.len() >= 3 && right_compact.contains(&ca)
            });
            if artist_looks_unofficial
                || artist_matches_left
                || artist_is_producer_in_right
                || title_looks_reupload
                || artists.is_empty()
            {
                let mut combined = left_artists;
                if !artist_looks_unofficial && !artist_is_producer_in_right {
                    for a in artists {
                        if !combined
                            .iter()
                            .any(|e| e.eq_ignore_ascii_case(&a) || compact_alnum(e) == compact_alnum(&a))
                        {
                            combined.push(a);
                        }
                    }
                }
                return (right_title, combined, speed_modified);
            }
        }
    }

    let clean_title = clean_lyric_title(raw_title);
    if artists.is_empty() {
        let fb = sanitize_artist_name(raw_artist);
        if !fb.is_empty() {
            artists.push(fb);
        }
    }
    (clean_title, artists, speed_modified)
}

/// Extracts all clean individual artist names from a raw YTM artist string
/// (e.g., `"Song • League of Legends, 2WEI & Edda Hayes"` -> `["League of Legends", "2WEI", "Edda Hayes"]`).
pub fn extract_clean_artists(raw: &str) -> Vec<String> {
    let cleaned = sanitize_artist_name(raw);
    let mut normalized = cleaned;
    for sep in [" feat. ", " ft. ", " Feat. ", " Ft. ", " featuring ", " & ", " x ", " / ", "; "] {
        normalized = normalized.replace(sep, ",");
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for part in normalized.split(',') {
        let mut p = strip_decorative_symbols(part.trim());
        if let Some(stripped) = p.strip_suffix(" - Topic") {
            p = stripped.trim().to_string();
        }
        if let Some(stripped) = p.strip_suffix("VEVO")
            && stripped.len() >= 3
        {
            p = stripped.trim().to_string();
        }
        if !p.is_empty() && !is_media_or_meta_run(&p) && parse_duration_str(&p).is_none() {
            let key = p.to_lowercase();
            if seen.insert(key) {
                out.push(p);
            }
        }
    }
    out
}

/// Extracts the primary artist name cleanly (stripping `"Song • "`, `" - Topic"`, `VEVO`, and collaborators).
pub fn clean_lyric_artist(raw: &str) -> String {
    extract_clean_artists(raw)
        .into_iter()
        .next()
        .unwrap_or_else(|| sanitize_artist_name(raw))
}

/// Normalizes alphanumeric text for canonical track & artist matching:
/// - Folds Cyrillic `ё -> е`, `ґ -> г`, `є -> е`
/// - Strips apostrophes and Slavic soft/hard signs (`'`, `` ` ``, `’`, `ʼ`, `ь`, `ъ`) without
///   splitting words so `"К чёрту любовь"` == `"к черту любовь"` and `"el'ka"` == `"elka"`.
fn normalize_alnum_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if matches!(ch, '\'' | '’' | '‘' | '`' | 'ʼ' | 'ь' | 'Ь' | 'ъ' | 'Ъ') {
            continue;
        }
        let c = match ch {
            '–' | '—' => ' ',
            'ё' | 'Ё' | 'є' | 'Є' => 'е',
            'ґ' | 'Ґ' => 'г',
            other => other,
        };
        if c.is_alphanumeric() {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Transliterates Cyrillic text to normalized ASCII Latin (folding `ё -> e`, `ґ -> g`,
/// `є -> e`, stripping `ь`/`ъ`/apostrophes) so `"Ёлка"` matches `"el'ka"` / `"elka"`.
pub fn romanize_cyrillic(raw: &str) -> String {
    let norm = normalize_alnum_text(raw);
    let mut out = String::with_capacity(norm.len() * 2);
    for ch in norm.chars() {
        match ch {
            'а' => out.push('a'),
            'б' => out.push('b'),
            'в' => out.push('v'),
            'г' => out.push('g'),
            'д' => out.push('d'),
            'е' | 'э' => out.push('e'),
            'ж' => out.push_str("zh"),
            'з' => out.push('z'),
            'и' | 'і' | 'ї' | 'й' => out.push('i'),
            'к' => out.push('k'),
            'л' => out.push('l'),
            'м' => out.push('m'),
            'н' => out.push('n'),
            'о' => out.push('o'),
            'п' => out.push('p'),
            'р' => out.push('r'),
            'с' => out.push('s'),
            'т' => out.push('t'),
            'у' => out.push('u'),
            'ф' => out.push('f'),
            'х' => out.push_str("kh"),
            'ц' => out.push_str("ts"),
            'ч' => out.push_str("ch"),
            'ш' => out.push_str("sh"),
            'щ' => out.push_str("shch"),
            'ы' => out.push('y'),
            'ю' => out.push_str("yu"),
            'я' => out.push_str("ya"),
            other => out.push(other),
        }
    }
    out
}

fn texts_match_fuzzy(a: &str, b: &str) -> bool {
    let na = normalize_alnum_text(a);
    let nb = normalize_alnum_text(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb || (na.len() >= 2 && nb.len() >= 2 && (na.contains(&nb) || nb.contains(&na))) {
        return true;
    }
    let ra = romanize_cyrillic(&na);
    let rb = romanize_cyrillic(&nb);
    !ra.is_empty()
        && !rb.is_empty()
        && (ra == rb || (ra.len() >= 3 && rb.len() >= 3 && (ra.contains(&rb) || rb.contains(&ra))))
}

/// Identifies genuinely distinct musical versions (`Live`, `Acoustic`, `Remix`, `Slowed`,
/// `Instrumental`, `Cover`) so canonical deduplication NEVER collapses them into the studio track.
fn distinct_version_tag(raw: &str) -> Option<&'static str> {
    let lower = raw.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.iter().any(|&w| matches!(w, "instrumental" | "karaoke"))
        || lower.contains("off vocal")
    {
        return Some("instrumental");
    }
    if words.iter().any(|&w| matches!(w, "cover" | "tribute")) {
        return Some("cover");
    }
    if words
        .iter()
        .any(|&w| matches!(w, "remix" | "bootleg" | "mashup" | "flip"))
        || lower.contains("vip mix")
        || lower.contains("club mix")
    {
        return Some("remix");
    }
    if words
        .iter()
        .any(|&w| matches!(w, "slowed" | "nightcore" | "daycore"))
        || lower.contains("sped up")
        || lower.contains("speed up")
    {
        return Some("slowed");
    }
    if words.iter().any(|&w| matches!(w, "acoustic" | "unplugged")) {
        return Some("acoustic");
    }
    if words.contains(&"live") {
        // Avoid false-positives on song titles that contain "Live" as a normal verb/noun
        // unless it appears in parentheses/brackets or after " - " / "live at" / "live from".
        let in_tag = lower.contains("(live")
            || lower.contains("[live")
            || lower.contains("live)")
            || lower.contains("live]")
            || lower.contains(" - live")
            || lower.contains("live at ")
            || lower.contains("live from ")
            || lower.contains("live session")
            || lower.contains("live performance");
        if in_tag {
            return Some("live");
        }
    }
    None
}

/// Strips non-distinct release/edition/format/feature suffixes from a track title for canonical
/// deduplication while preserving distinct musical versions (`Live`, `Acoustic`, `Remix`,
/// `Slowed`, `Instrumental`, `Cover`).
fn strip_edition_tags_for_dedup(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '(' || ch == '[' {
            let close = if ch == '(' { ')' } else { ']' };
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == close) {
                let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                let lower = inner.to_lowercase();
                let is_distinct_ver = distinct_version_tag(&format!("({inner})")).is_some();
                if !is_distinct_ver {
                    let words: Vec<&str> = lower
                        .split(|c: char| !c.is_alphanumeric())
                        .filter(|w| !w.is_empty())
                        .collect();
                    let edition_phrase = [
                        "remaster",
                        "deluxe",
                        "expanded",
                        "anniversary",
                        "official",
                        "audio",
                        "video",
                        "lyric",
                        "visual",
                        "radio edit",
                        "single version",
                        "album version",
                        "soundtrack",
                        "from the",
                        "bonus",
                        "explicit",
                        "clean",
                        "mono",
                        "stereo",
                        "feat.",
                        "feat ",
                        "ft.",
                        "ft ",
                        "featuring",
                        "with ",
                        "за участю",
                        "при участии",
                        "офіційн",
                        "кліп",
                        "відео",
                        "видео",
                        "клип",
                        "аудіо",
                        "аудио",
                        "ремастер",
                    ]
                    .iter()
                    .any(|kw| lower.contains(kw));
                    let edition_word = words.iter().any(|&w| {
                        matches!(
                            w,
                            "hd" | "4k"
                                | "hq"
                                | "mv"
                                | "ost"
                                | "feat"
                                | "ft"
                                | "explicit"
                                | "clean"
                                | "mono"
                                | "stereo"
                                | "bonus"
                                | "deluxe"
                                | "expanded"
                                | "anniversary"
                                | "remastered"
                                | "remaster"
                        )
                    });
                    if edition_phrase || edition_word {
                        i += rel_end + 2;
                        continue;
                    }
                }
            }
        }
        out.push(ch);
        i += 1;
    }

    let cleaned = strip_decorative_symbols(&out).replace(['–', '—'], "-");
    let mut trimmed = cleaned.trim();
    if let Some((left, _)) = trimmed.split_once(" | ")
        && !left.trim().is_empty()
    {
        trimmed = left.trim();
    }
    // Strip trailing " - <edition tag>" suffixes (e.g. " - Remastered 2026", " - Radio Edit", " - Deluxe")
    if let Some((left, right)) = trimmed.rsplit_once(" - ") {
        let rl = right.to_lowercase();
        let is_distinct = distinct_version_tag(&format!("({right})")).is_some();
        let is_edition_suffix = !is_distinct
            && [
                "remaster",
                "deluxe",
                "expanded",
                "anniversary",
                "official",
                "audio",
                "video",
                "lyric",
                "visual",
                "radio edit",
                "single version",
                "album version",
                "soundtrack",
                "from the",
                "bonus",
                "explicit",
                "clean",
                "mono",
                "stereo",
                "hd",
                "4k",
            ]
            .iter()
            .any(|kw| rl.contains(kw));
        if is_edition_suffix && !left.trim().is_empty() {
            trimmed = left.trim();
        }
    }
    // Strip bare trailing " feat. ..." / " ft. ..." / " featuring ..."
    let low_t = trimmed.to_lowercase();
    for sep in [" feat. ", " feat ", " ft. ", " ft ", " featuring "] {
        if let Some(pos) = low_t.find(sep)
            && pos >= 2
        {
            trimmed = trimmed[..pos].trim();
            break;
        }
    }
    trimmed.to_string()
}

/// Computes normalized `(canonical_title, primary_artist)` key for duplicate detection across
/// official Audio Tracks, Music Videos, Remasters, Deluxe/Soundtrack editions, and user reuploads
/// while keeping distinct musical versions (`Live`, `Acoustic`, `Remix`, `Slowed`, `Instrumental`, `Cover`) separate!
pub fn canonical_track_key(title: &str, artist: &str) -> (String, String) {
    let mut primary_artist_raw = clean_lyric_artist(artist);
    let mut title_str = strip_edition_tags_for_dedup(title);

    if is_placeholder_artist(&primary_artist_raw)
        && let Some((left, right)) = title_str.split_once(" - ")
    {
        let cand_a = clean_lyric_artist(left);
        let cand_t = strip_edition_tags_for_dedup(right);
        if !cand_a.is_empty() && !cand_t.is_empty() {
            primary_artist_raw = cand_a;
            title_str = cand_t;
        }
    }

    let primary_artist = normalize_alnum_text(&primary_artist_raw);

    // Strip repeated artist name on either side of " - " (e.g. "STARSET - My Demons" or "In the Air Tonight - Matt Macleod")
    if !primary_artist.is_empty()
        && let Some((left, right)) = title_str.split_once(" - ")
    {
        let left_norm = normalize_alnum_text(left);
        let right_norm = normalize_alnum_text(right);
        if left_norm == primary_artist || left_norm.contains(&primary_artist) {
            title_str = strip_edition_tags_for_dedup(right);
        } else if right_norm == primary_artist || right_norm.contains(&primary_artist) {
            title_str = strip_edition_tags_for_dedup(left);
        }
    }

    let canon_title = normalize_alnum_text(&title_str);
    (canon_title, primary_artist)
}

/// Returns true if two tracks represent the same song (including Official Audio vs Music Video,
/// Remastered/Deluxe/Soundtrack/Radio Edit/Explicit/Feat editions, or third-party reuploads)
/// while NEVER collapsing genuinely distinct versions (`Live`, `Acoustic`, `Remix`, `Slowed`,
/// `Instrumental`, `Cover`) into the studio track!
pub fn tracks_are_canonical_duplicates(a: &Track, b: &Track) -> bool {
    if a.id == b.id {
        return true;
    }
    // Preserve genuinely distinct musical versions!
    if distinct_version_tag(&a.title) != distinct_version_tag(&b.title) {
        return false;
    }
    let (ta, aa) = canonical_track_key(&a.title, &a.artist);
    let (tb, ab) = canonical_track_key(&b.title, &b.artist);
    if ta.is_empty() || tb.is_empty() {
        return false;
    }

    let same_artist = !aa.is_empty() && !ab.is_empty() && texts_match_fuzzy(&aa, &ab);

    if same_artist {
        let ra_t = romanize_cyrillic(&ta);
        let rb_t = romanize_cyrillic(&tb);
        if ta == tb || (!ra_t.is_empty() && ra_t == rb_t) {
            return true;
        }
        // Catch one title extending the other with extra suffix words ("my demons" vs "my demons official")
        if (ta.len() >= 4 && tb.starts_with(&format!("{ta} ")))
            || (tb.len() >= 4 && ta.starts_with(&format!("{tb} ")))
            || (ra_t.len() >= 4 && rb_t.starts_with(&format!("{ra_t} ")))
            || (rb_t.len() >= 4 && ra_t.starts_with(&format!("{rb_t} ")))
        {
            return true;
        }
    }

    // Catch third-party reupload where uploader channel differs, e.g.:
    // A: title="My Demons", artist="STARSET"
    // B: title="STARSET - My Demons (Lyrics)", artist="Random Lyrics Channel"
    let raw_a = normalize_alnum_text(&a.title);
    let raw_b = normalize_alnum_text(&b.title);
    let r_raw_a = romanize_cyrillic(&raw_a);
    let r_raw_b = romanize_cyrillic(&raw_b);
    let r_ta = romanize_cyrillic(&ta);
    let r_tb = romanize_cyrillic(&tb);
    let r_aa = romanize_cyrillic(&aa);
    let r_ab = romanize_cyrillic(&ab);

    if !aa.is_empty()
        && ta.len() >= 4
        && ((raw_b.contains(&ta) && raw_b.contains(&aa))
            || (!r_ta.is_empty() && !r_aa.is_empty() && r_raw_b.contains(&r_ta) && r_raw_b.contains(&r_aa)))
    {
        return true;
    }
    if !ab.is_empty()
        && tb.len() >= 4
        && ((raw_a.contains(&tb) && raw_a.contains(&ab))
            || (!r_tb.is_empty() && !r_ab.is_empty() && r_raw_a.contains(&r_tb) && r_raw_a.contains(&r_ab)))
    {
        return true;
    }

    // Also catch "Title - Artist" vs "Title" when the suffix after " - " matches the other's artist
    if let Some((b_left, b_right)) = b.title.split_once(" - ") {
        let bl = normalize_alnum_text(&strip_edition_tags_for_dedup(b_left));
        let br = normalize_alnum_text(b_right);
        if !aa.is_empty()
            && ((bl == ta && texts_match_fuzzy(&br, &aa))
                || (br == ta && texts_match_fuzzy(&bl, &aa)))
        {
            return true;
        }
    }
    if let Some((a_left, a_right)) = a.title.split_once(" - ") {
        let al = normalize_alnum_text(&strip_edition_tags_for_dedup(a_left));
        let ar = normalize_alnum_text(a_right);
        if !ab.is_empty()
            && ((al == tb && texts_match_fuzzy(&ar, &ab))
                || (ar == tb && texts_match_fuzzy(&al, &ab)))
        {
            return true;
        }
    }

    false
}

/// Strictly validates whether `cand` is a true alternate version (Studio Audio <-> Official Video)
/// of `track`, NEVER accepting a different song!
pub fn is_valid_alternate_track_candidate(track: &Track, cand: &Track, is_video: bool) -> bool {
    if cand.id.trim().is_empty() || cand.id == track.id {
        return false;
    }
    if distinct_version_tag(&track.title) != distinct_version_tag(&cand.title) {
        return false;
    }
    let matches_kind = if is_video {
        !track_looks_like_video(cand)
    } else {
        track_looks_like_video(cand) || cand.id != track.id
    };
    if !matches_kind {
        return false;
    }
    if track.duration_secs > 0
        && cand.duration_secs > 0
        && track.duration_secs.abs_diff(cand.duration_secs) > 40
    {
        return false;
    }
    if tracks_are_canonical_duplicates(track, cand) {
        return true;
    }

    // Strict fallback verification: BOTH artist AND closely matching title MUST align!
    let (mut want_title, mut want_artist) = canonical_track_key(&track.title, &track.artist);
    let (cand_title, cand_artist) = canonical_track_key(&cand.title, &cand.artist);
    if let Some((left, right)) = track.title.split_once(" - ") {
        let l_art = normalize_alnum_text(&clean_lyric_artist(left));
        let r_tit = normalize_alnum_text(&strip_edition_tags_for_dedup(right));
        if !l_art.is_empty()
            && !r_tit.is_empty()
            && !cand_artist.is_empty()
            && texts_match_fuzzy(&l_art, &cand_artist)
        {
            want_artist = l_art;
            want_title = r_tit;
        }
    }
    if want_title.is_empty() || cand_title.is_empty() {
        return false;
    }

    let raw_track_title = normalize_alnum_text(&track.title);
    let r_raw_track_title = romanize_cyrillic(&raw_track_title);
    let raw_cand_title = normalize_alnum_text(&cand.title);
    let r_raw_cand_title = romanize_cyrillic(&raw_cand_title);
    let r_cand_artist = romanize_cyrillic(&cand_artist);
    let r_want_artist = romanize_cyrillic(&want_artist);

    let artist_ok = texts_match_fuzzy(&want_artist, &cand_artist)
        || (cand_artist.len() >= 3 && raw_track_title.contains(&cand_artist))
        || (r_cand_artist.len() >= 3 && r_raw_track_title.contains(&r_cand_artist))
        || (want_artist.len() >= 3 && raw_cand_title.contains(&want_artist))
        || (r_want_artist.len() >= 3 && r_raw_cand_title.contains(&r_want_artist));
    if !artist_ok {
        return false;
    }

    let r_wt = romanize_cyrillic(&want_title);
    let r_ct = romanize_cyrillic(&cand_title);
    if cand_title == want_title || (!r_wt.is_empty() && r_ct == r_wt) {
        true
    } else if cand_title.contains(&want_title) || want_title.contains(&cand_title) {
        let min_len = cand_title.chars().count().min(want_title.chars().count()) as f64;
        let max_len = cand_title.chars().count().max(want_title.chars().count()).max(1) as f64;
        (min_len / max_len) >= 0.72
    } else if !r_wt.is_empty() && !r_ct.is_empty() && (r_ct.contains(&r_wt) || r_wt.contains(&r_ct))
    {
        let min_len = r_ct.len().min(r_wt.len()) as f64;
        let max_len = r_ct.len().max(r_wt.len()).max(1) as f64;
        (min_len / max_len) >= 0.72
    } else {
        false
    }
}

/// Demotes recently played songs (last ~3 hours) toward the tail, applies a time-seeded tiered
/// weighted shuffle (preserving genre/vibe relevance near the top while varying order every run!),
/// and enforces artist spacing so the same artist never repeats back-to-back or within 2 consecutive
/// tracks whenever other artists exist in the pool.
pub fn diversify_radio_candidates(
    tracks: Vec<Track>,
    recent_ids: &HashSet<String>,
    recent_canonical: &HashSet<(String, String)>,
    seed: u64,
) -> Vec<Track> {
    if tracks.len() <= 1 {
        return tracks;
    }

    let mut fresh: Vec<Track> = Vec::with_capacity(tracks.len());
    let mut recent: Vec<Track> = Vec::new();
    for t in tracks {
        let key = canonical_track_key(&t.title, &t.artist);
        let is_recent = recent_ids.contains(&t.id)
            || (!key.0.is_empty() && recent_canonical.contains(&key));
        if is_recent {
            recent.push(t);
        } else {
            fresh.push(t);
        }
    }

    // Deterministic SplitMix64 seeded per launch for tiered shuffling.
    let mut rng_state = seed ^ 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || -> u64 {
        rng_state = rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = rng_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };

    // Tiered weighted shuffle: shuffle inside relevance bands (0..8, 8..20, 20..) so top vibe
    // stays strong while EVERY launch produces a fresh, non-repetitive order!
    let mut shuffle_tiered = |list: &mut Vec<Track>| {
        let n = list.len();
        if n <= 1 {
            return;
        }
        let bands: [(usize, usize); 3] = [(0, 8.min(n)), (8.min(n), 20.min(n)), (20.min(n), n)];
        for (start, end) in bands {
            if end > start + 1 {
                for i in (start + 1..end).rev() {
                    let j = start + (next_u64() as usize % (i - start + 1));
                    list.swap(i, j);
                }
            }
        }
    };

    shuffle_tiered(&mut fresh);
    shuffle_tiered(&mut recent);

    // Greedy artist-spacing pass: avoid repeating the same primary artist within the last 2 tracks
    // whenever any other artist is available in the remaining pool.
    let space_artists = |mut pool: Vec<Track>, last_two: &mut Vec<String>| -> Vec<Track> {
        let mut out = Vec::with_capacity(pool.len());
        while !pool.is_empty() {
            let pick_idx = pool
                .iter()
                .position(|t| {
                    let a = canonical_track_key(&t.title, &t.artist).1;
                    a.is_empty() || !last_two.iter().any(|prev| prev == &a)
                })
                .or_else(|| {
                    // Fallback: at least avoid immediate back-to-back repeat
                    let last = last_two.last();
                    pool.iter().position(|t| {
                        let a = canonical_track_key(&t.title, &t.artist).1;
                        last.is_none_or(|p| p != &a)
                    })
                })
                .unwrap_or(0);
            let chosen = pool.remove(pick_idx);
            let a = canonical_track_key(&chosen.title, &chosen.artist).1;
            if !a.is_empty() {
                last_two.push(a);
                if last_two.len() > 2 {
                    last_two.remove(0);
                }
            }
            out.push(chosen);
        }
        out
    };

    let mut recent_artists: Vec<String> = Vec::with_capacity(3);
    let mut result = space_artists(fresh, &mut recent_artists);
    let mut demoted = space_artists(recent, &mut recent_artists);
    result.append(&mut demoted);
    result
}

/// Scores how strongly a track looks like an official YouTube Music Audio Track (square Google CDN
/// artwork, clean title, official album & artist links) vs a 16:9 music video or user reupload.
pub fn score_official_audio(t: &Track) -> i32 {
    let mut score = 0i32;
    let art_low = t.artwork_url.to_ascii_lowercase();
    if art_low.contains(".googleusercontent.com/") || art_low.contains("yt3.ggpht.com/") {
        score += 45;
    } else if art_low.contains("ytimg.com/vi") {
        score -= 25;
    }
    if t.album.as_ref().is_some_and(|a| !a.trim().is_empty()) {
        score += 25;
    }
    if t.artist_id.is_some() {
        score += 15;
    }

    let title_low = t.title.to_lowercase();
    if t.title.trim() == clean_lyric_title(&t.title) {
        score += 12;
    }
    for noisy in [
        "official hd video",
        "official 4k video",
        "hd video",
        "4k video",
        "official music video",
        "official video",
        "music video",
        "lyric video",
        "visualizer",
        "lyrics",
        "(audio)",
        "[audio]",
        "official audio",
        "(hd)",
        "[hd]",
        "(4k)",
        "[4k]",
        "live",
        "reupload",
        "nightcore",
        "sped up",
        "slowed",
        "офіційне відео",
        "кліп",
    ] {
        if title_low.contains(noisy) {
            score -= 22;
        }
    }
    let primary_artist = normalize_alnum_text(&clean_lyric_artist(&t.artist));
    if !primary_artist.is_empty()
        && title_low.contains(" - ")
        && normalize_alnum_text(&t.title).contains(&primary_artist)
    {
        score -= 18;
    }
    score
}

/// Deduplicates a list of tracks by both `videoId` and canonical `(title, primary_artist)`,
/// keeping first-seen queue order while upgrading to the highest-scored official Audio Track
/// and ensuring sanitized artist labels!
/// Returns `true` for obvious 16:9 music-video-only entries (`[Official Music Video]`,
/// `(Official Music Video)`, `Official Video`, etc.) so they never pollute an artist's `Top Songs`.
fn is_explicit_music_video_track(t: &Track) -> bool {
    let tl = t.title.to_lowercase();
    if tl.contains("official music video")
        || tl.contains("official video")
        || tl.contains("music video")
        || tl.contains("[mv]")
        || tl.contains("(mv)")
        || tl.contains("official clip")
        || tl.contains("офіційний кліп")
        || tl.contains("музичне відео")
        || tl.contains("прем'єра кліпу")
    {
        return true;
    }
    let art = t.artwork_url.to_lowercase();
    let is_ytimg = art.contains("ytimg.com/vi/") || art.contains("youtube.com/vi/");
    is_ytimg && t.album.is_none() && track_looks_like_video(t)
}

/// Cleans an artist's `Top Songs` list:
/// 1. Deduplicates canonical duplicates preferring official studio Audio (`deduplicate_tracks_prefer_official`).
/// 2. Drops explicit `[Official Music Video]` / 16:9 clip entries whenever official studio songs exist.
pub fn clean_artist_top_songs(tracks: Vec<Track>) -> Vec<Track> {
    let deduped = deduplicate_tracks_prefer_official(tracks);
    let studio_only: Vec<Track> = deduped
        .iter()
        .filter(|t| !is_explicit_music_video_track(t))
        .cloned()
        .collect();
    if !studio_only.is_empty() {
        studio_only
    } else {
        deduped
    }
}

pub fn deduplicate_tracks_prefer_official(tracks: Vec<Track>) -> Vec<Track> {
    let mut out: Vec<Track> = Vec::with_capacity(tracks.len());
    for mut candidate in tracks {
        let clean_art = sanitize_artist_name(&candidate.artist);
        if !clean_art.is_empty() {
            candidate.artist = clean_art;
        }
        if let Some(existing) = out
            .iter_mut()
            .find(|e| tracks_are_canonical_duplicates(e, &candidate))
        {
            if score_official_audio(&candidate) > score_official_audio(existing) {
                *existing = candidate;
            }
        } else {
            out.push(candidate);
        }
    }
    out
}

/// Strict LRCLIB synced-duration compatibility guard: rejects any synced LRC candidate whose
/// duration differs from `target_dur` by `> 10s` OR `> 12%` (preventing radio edits or music
/// videos with long intros from attaching out-of-sync timestamps!).
pub fn lrclib_duration_within_bounds(item_dur: f64, target_dur: f64) -> bool {
    if target_dur <= 0.0 || item_dur <= 0.0 {
        return true;
    }
    let diff = (item_dur - target_dur).abs();
    diff <= 10.0 && diff <= target_dur * 0.12
}

/// Scores LRCLIB search candidates requiring non-empty synced LRC (>= 3 lines), matching title +
/// ANY artist token (comparing both space-normalized and compact space-stripped alnum so glued
/// names like `"PostMalone"` match `"Post Malone"`), inspecting ALL candidates sorted by
/// `|cand.duration - target_dur|`, strongly preferring `±4s` and rejecting `> 10s` or `> 12%`!
pub fn pick_best_lrclib_synced(
    candidates: &[Value],
    clean_title: &str,
    artists: &[String],
    target_dur: f64,
) -> Option<(Vec<LyricLine>, Option<String>)> {
    let want_title = normalize_alnum_text(clean_title);
    let want_title_compact = compact_alnum(clean_title);
    if want_title.is_empty() {
        return None;
    }
    let want_artists: Vec<(String, String)> = artists
        .iter()
        .map(|a| (normalize_alnum_text(a), compact_alnum(a)))
        .filter(|(n, _)| !n.is_empty())
        .collect();

    // Sort candidate indices by duration closeness (`|item_dur - target_dur|`) first so ties
    // always pick the closest-duration synced LRC!
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    if target_dur > 0.0 {
        order.sort_by(|&ia, &ib| {
            let da = candidates[ia]
                .get("duration")
                .and_then(Value::as_f64)
                .filter(|&d| d > 0.0)
                .map(|d| (d - target_dur).abs())
                .unwrap_or(f64::INFINITY);
            let db = candidates[ib]
                .get("duration")
                .and_then(Value::as_f64)
                .filter(|&d| d > 0.0)
                .map(|d| (d - target_dur).abs())
                .unwrap_or(f64::INFINITY);
            da.total_cmp(&db)
        });
    }

    let mut best: Option<(f64, Vec<LyricLine>, Option<String>)> = None;

    for idx in order {
        let item = &candidates[idx];
        let Some(synced_raw) = item.get("syncedLyrics").and_then(Value::as_str) else {
            continue;
        };
        let lines = parse_lrc(synced_raw);
        if lines.len() < 3 {
            continue;
        }

        let item_dur = item.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        if !lrclib_duration_within_bounds(item_dur, target_dur) {
            continue;
        }

        let raw_item_title = item
            .get("trackName")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw_item_artist = item.get("artistName").and_then(Value::as_str).unwrap_or("");
        let item_title = normalize_alnum_text(raw_item_title);
        let item_title_compact = compact_alnum(raw_item_title);
        let item_artist = normalize_alnum_text(raw_item_artist);
        let item_artist_compact = compact_alnum(raw_item_artist);

        let title_exact = item_title == want_title
            || (!item_title_compact.is_empty() && item_title_compact == want_title_compact);
        let title_score = if title_exact {
            100.0
        } else if !item_title.is_empty()
            && (item_title.contains(&want_title)
                || want_title.contains(&item_title)
                || (!item_title_compact.is_empty()
                    && !want_title_compact.is_empty()
                    && (item_title_compact.contains(&want_title_compact)
                        || want_title_compact.contains(&item_title_compact))))
        {
            65.0
        } else {
            continue; // Title doesn't match
        };

        let artist_score = if want_artists.is_empty() {
            20.0
        } else {
            let mut matched = 0.0f64;
            for (wa, wa_compact) in &want_artists {
                if item_artist == *wa
                    || (!item_artist_compact.is_empty() && item_artist_compact == *wa_compact)
                {
                    matched = matched.max(80.0);
                } else if !item_artist.is_empty()
                    && (item_artist.contains(wa)
                        || wa.contains(&item_artist)
                        || (!item_artist_compact.is_empty()
                            && !wa_compact.is_empty()
                            && (item_artist_compact.contains(wa_compact)
                                || wa_compact.contains(&item_artist_compact))))
                {
                    matched = matched.max(60.0);
                }
            }
            if matched <= 0.0 {
                continue; // Reject completely unrelated artist cover/homonym!
            }
            matched
        };

        let dur_score = if target_dur > 0.0 && item_dur > 0.0 {
            let diff = (item_dur - target_dur).abs();
            if diff <= 2.5 {
                80.0 - diff * 4.0
            } else if diff <= 4.0 {
                65.0 - diff * 5.0
            } else {
                (24.0 - (diff - 4.0) * 3.0).max(0.0)
            }
        } else {
            10.0
        };

        let total = title_score + artist_score + dur_score;
        if best.as_ref().is_none_or(|b| total > b.0) {
            let plain = item
                .get("plainLyrics")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            best = Some((total, lines, plain));
        }
    }

    best.map(|(_, lines, plain)| (lines, plain))
}

fn pick_best_lrclib_plain(
    candidates: &[Value],
    clean_title: &str,
    artists: &[String],
    target_dur: f64,
) -> Option<String> {
    let want_title = normalize_alnum_text(clean_title);
    let want_title_compact = compact_alnum(clean_title);
    if want_title.is_empty() {
        return None;
    }
    let want_artists: Vec<(String, String)> = artists
        .iter()
        .map(|a| (normalize_alnum_text(a), compact_alnum(a)))
        .filter(|(n, _)| !n.is_empty())
        .collect();

    let mut best: Option<(f64, String)> = None;
    for item in candidates {
        let Some(plain_raw) = item
            .get("plainLyrics")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.len() >= 40)
        else {
            continue;
        };
        let raw_item_title = item
            .get("trackName")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw_item_artist = item.get("artistName").and_then(Value::as_str).unwrap_or("");
        let item_title = normalize_alnum_text(raw_item_title);
        let item_title_compact = compact_alnum(raw_item_title);
        let item_artist = normalize_alnum_text(raw_item_artist);
        let item_artist_compact = compact_alnum(raw_item_artist);

        let title_exact = item_title == want_title
            || (!item_title_compact.is_empty() && item_title_compact == want_title_compact);
        let title_score = if title_exact {
            100.0
        } else if !item_title.is_empty()
            && (item_title.contains(&want_title) || want_title.contains(&item_title))
        {
            60.0
        } else {
            continue;
        };

        let artist_score = if want_artists.is_empty() {
            20.0
        } else {
            let mut matched = 0.0f64;
            for (wa, wa_compact) in &want_artists {
                if item_artist == *wa
                    || (!item_artist_compact.is_empty() && item_artist_compact == *wa_compact)
                {
                    matched = matched.max(80.0);
                } else if !item_artist.is_empty()
                    && (item_artist.contains(wa)
                        || wa.contains(&item_artist)
                        || (!item_artist_compact.is_empty()
                            && !wa_compact.is_empty()
                            && (item_artist_compact.contains(wa_compact)
                                || wa_compact.contains(&item_artist_compact))))
                {
                    matched = matched.max(60.0);
                }
            }
            if matched <= 0.0 {
                continue;
            }
            matched
        };

        let item_dur = item.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        if target_dur > 0.0 && item_dur > 0.0 && (item_dur - target_dur).abs() > 45.0 {
            continue;
        }
        let total = title_score + artist_score;
        if best.as_ref().is_none_or(|b| total > b.0) {
            best = Some((total, plain_raw.to_string()));
        }
    }
    best.map(|(_, p)| p)
}

fn contains_cyrillic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

fn is_mostly_latin_ascii(s: &str) -> bool {
    let mut latin = 0usize;
    let mut cyr = 0usize;
    for c in s.chars() {
        if c.is_ascii_alphabetic() {
            latin += 1;
        } else if ('\u{0400}'..='\u{04FF}').contains(&c) {
            cyr += 1;
        }
    }
    latin >= 2 && cyr == 0
}

/// Transliterates Romanized Slavic/Cyrillic titles (e.g. `"ONA - ONO"` -> `"ОНА - ОНО"`) into
/// Cyrillic so Stage 2C LRCLIB recovery finds genuine synced lyrics for romanized YouTube uploads.
pub fn transliterate_latin_to_cyrillic(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len() * 2);
    let mut i = 0usize;
    while i < chars.len() {
        let rem = chars.len() - i;
        let ch = chars[i];
        let is_upper = ch.is_ascii_uppercase();

        let push_mapped = |buf: &mut String, lower_cyr: &str, upper: bool| {
            if upper {
                buf.push_str(&lower_cyr.to_uppercase());
            } else {
                buf.push_str(lower_cyr);
            }
        };

        if rem >= 4 {
            let s4: String = chars[i..i + 4].iter().collect::<String>().to_ascii_lowercase();
            if s4 == "shch" {
                push_mapped(&mut out, "щ", is_upper);
                i += 4;
                continue;
            }
        }
        if rem >= 3 {
            let s3: String = chars[i..i + 3].iter().collect::<String>().to_ascii_lowercase();
            if s3 == "sch" {
                push_mapped(&mut out, "щ", is_upper);
                i += 3;
                continue;
            }
        }
        if rem >= 2 {
            let s2: String = chars[i..i + 2].iter().collect::<String>().to_ascii_lowercase();
            let digraph = match s2.as_str() {
                "zh" => Some("ж"),
                "ch" => Some("ч"),
                "sh" => Some("ш"),
                "ts" => Some("ц"),
                "yu" | "ju" => Some("ю"),
                "ya" | "ja" => Some("я"),
                "yo" | "jo" => Some("ё"),
                "ye" | "je" => Some("е"),
                "kh" => Some("х"),
                _ => None,
            };
            if let Some(cyr) = digraph {
                push_mapped(&mut out, cyr, is_upper);
                i += 2;
                continue;
            }
        }

        let mapped = match ch.to_ascii_lowercase() {
            'a' => Some("а"),
            'b' => Some("б"),
            'v' | 'w' => Some("в"),
            'g' => Some("г"),
            'd' => Some("д"),
            'e' => Some("е"),
            'z' => Some("з"),
            'i' => Some("и"),
            'y' => Some("й"),
            'k' => Some("к"),
            'l' => Some("л"),
            'm' => Some("м"),
            'n' => Some("н"),
            'o' => Some("о"),
            'p' => Some("п"),
            'r' => Some("р"),
            's' => Some("с"),
            't' => Some("т"),
            'u' => Some("у"),
            'f' => Some("ф"),
            'h' => Some("х"),
            'c' => Some("ц"),
            'x' => Some("кс"),
            'j' => Some("й"),
            _ => None,
        };
        if let Some(cyr) = mapped {
            push_mapped(&mut out, cyr, is_upper);
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn is_pure_repeat_marker(inner: &str) -> bool {
    let compact: String = inner
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if compact.len() < 2 || compact.len() > 6 {
        return false;
    }
    let bytes: Vec<char> = compact.chars().collect();
    let is_x = |c: char| matches!(c, 'x' | '×' | 'х'); // Latin x, multiply sign, Cyrillic х
    if is_x(bytes[0]) && bytes[1..].iter().all(|c| c.is_ascii_digit()) {
        return true;
    }
    if is_x(*bytes.last().unwrap_or(&' '))
        && bytes[..bytes.len() - 1].iter().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    false
}

/// Detects structural section headers & non-sung metadata lines (`[Verse 1]`, `[Chorus]`,
/// `[Куплет 1]`, `[Приспів]`, `[Приспів x2]`, `[Брідж]`, `[Тарас Тополя:]`, `(x2)`, `(x3)`).
/// These receive strictly `0.0s` vocal singing weight and act only as natural stanza breaks!
pub fn is_lyric_section_header(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    // Any line fully enclosed in `[...]` (without an earlier closing `]`) is a structural/speaker tag.
    if t.starts_with('[')
        && t.ends_with(']')
        && t.chars().count() >= 3
        && !t[1..t.len() - 1].contains(']')
    {
        return true;
    }
    if t.starts_with('(')
        && t.ends_with(')')
        && t.chars().count() >= 3
        && !t[1..t.len() - 1].contains(')')
    {
        let inner = t[1..t.len() - 1].trim();
        if is_pure_repeat_marker(inner) {
            return true;
        }
        let lower = inner.to_lowercase();
        let header_words = [
            "verse",
            "chorus",
            "bridge",
            "intro",
            "outro",
            "pre-chorus",
            "post-chorus",
            "hook",
            "refrain",
            "instrumental",
            "solo",
            "interlude",
            "куплет",
            "приспів",
            "припев",
            "брідж",
            "бридж",
            "інтро",
            "интро",
            "аутро",
            "вступ",
            "програш",
        ];
        return header_words.iter().any(|w| lower.contains(w));
    }
    false
}

/// Strips inline `[...]` tags and `(x2)` / `(x3)` repeat markers from a sung lyric line
/// purely for phonetic duration weighting (display text stays untouched).
fn strip_inline_lyric_tags_for_weight(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '['
            && let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            i += rel_end + 2;
            out.push(' ');
            continue;
        }
        if ch == '('
            && let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == ')')
        {
            let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
            if is_pure_repeat_marker(&inner) {
                i += rel_end + 2;
                out.push(' ');
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn extract_distinctive_lyric_line(body: &str) -> Option<String> {
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.chars().count() < 18 || is_lyric_section_header(line) {
            continue;
        }
        let cleaned = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.chars().count() >= 18 {
            return Some(cleaned.chars().take(64).collect());
        }
    }
    None
}

/// Computes word-token overlap ratio (`0.0..=1.0`) between two lyric bodies, requiring at least
/// 4 shared word tokens (len >= 2) to prevent false matches on trivial filler words.
pub fn lyric_word_token_overlap(a: &str, b: &str) -> f64 {
    let tokenize = |s: &str| -> HashSet<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .map(|w| w.to_lowercase())
            .filter(|w| w.chars().count() >= 2)
            .collect()
    };
    let set_a = tokenize(a);
    let set_b = tokenize(b);
    let denom = set_a.len().min(set_b.len());
    if denom == 0 {
        return 0.0;
    }
    let common = set_a.intersection(&set_b).count();
    if common < 4 && denom >= 8 {
        return 0.0;
    }
    (common as f64) / (denom as f64)
}

/// Verifies Stage 2C LRCLIB candidates against the official YTM plain lyrics body, accepting ONLY
/// candidates with genuine synced LRC (`>= 3` lines) AND word-token overlap `>= 0.35`.
pub fn pick_best_lrclib_by_lyric_overlap(
    candidates: &[Value],
    ytm_body: &str,
    target_dur: f64,
) -> Option<(Vec<LyricLine>, Option<String>)> {
    let mut best: Option<(f64, Vec<LyricLine>, Option<String>)> = None;
    for item in candidates {
        let Some(synced_raw) = item.get("syncedLyrics").and_then(Value::as_str) else {
            continue;
        };
        let lines = parse_lrc(synced_raw);
        if lines.len() < 3 {
            continue;
        }
        let item_dur = item.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        if !lrclib_duration_within_bounds(item_dur, target_dur) {
            continue;
        }
        let cand_text = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let overlap = lyric_word_token_overlap(&cand_text, ytm_body);
        if overlap < 0.35 {
            continue;
        }
        let dur_bonus = if target_dur > 0.0 && item_dur > 0.0 {
            let diff = (item_dur - target_dur).abs();
            (1.0 - (diff / 60.0)).max(0.0) * 0.15
        } else {
            0.0
        };
        let score = overlap + dur_bonus;
        if best.as_ref().is_none_or(|b| score > b.0) {
            let plain = item
                .get("plainLyrics")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            best = Some((score, lines, plain));
        }
    }
    best.map(|(_, lines, plain)| (lines, plain))
}

/// Extracts the Lyrics tab `browseId` (typically `MPLYt_...`) from an InnerTube `/next` response
/// (works for both `ANDROID_MUSIC` and `WEB_REMIX` payload shapes).
fn extract_lyrics_browse_id(next_json: &Value) -> Option<String> {
    if let Some(tabs) = next_json
        .pointer("/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs")
        .and_then(Value::as_array)
    {
        for tab in tabs {
            let Some(bid) = tab
                .pointer("/tabRenderer/endpoint/browseEndpoint/browseId")
                .and_then(Value::as_str)
            else {
                continue;
            };
            if bid.starts_with("MPLY") {
                return Some(bid.to_string());
            }
            let title_low = tab
                .pointer("/tabRenderer/title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            if title_low.contains("lyric") || title_low.contains("текст") {
                return Some(bid.to_string());
            }
        }
    }

    // Iterative fallback walk for mobile/alternate `ANDROID_MUSIC` `/next` structures
    let mut stack: Vec<&Value> = vec![next_json];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if let Some(bid) = map
                    .get("browseEndpoint")
                    .and_then(|be| be.get("browseId"))
                    .and_then(Value::as_str)
                    && bid.starts_with("MPLY")
                {
                    return Some(bid.to_string());
                }
                for v in map.values() {
                    if matches!(v, Value::Object(_) | Value::Array(_)) {
                        stack.push(v);
                    }
                }
            }
            Value::Array(arr) => {
                for v in arr.iter().rev() {
                    if matches!(v, Value::Object(_) | Value::Array(_)) {
                        stack.push(v);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Normalizes provider strings like `"Source: Musixmatch"` or `"Джерело: LyricFind"` to `"Musixmatch"` / `"LyricFind"`.
pub fn clean_ytm_lyrics_source_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    for prefix in ["Source:", "source:", "Джерело:", "джерело:"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim().to_string();
        }
    }
    trimmed.to_string()
}

/// Parses YouTube Music InnerTube official `timedLyricsData` (`musicTimedLyricsRenderer`,
/// `elementRenderer`, and `timedLyricsModel.lyricsData.timedLyricsData`) into exact `LyricLine`
/// entries + `sourceMessage` provider string (e.g. `"Source: Musixmatch"` / `"Source: LyricFind"`).
pub fn parse_ytm_timed_lyrics(browse_json: &Value) -> (Vec<LyricLine>, String) {
    let mut out: Vec<LyricLine> = Vec::new();
    let mut local_footer = String::new();
    let mut global_source_msg = String::new();
    let mut stack: Vec<&Value> = vec![browse_json];

    let extract_src_field = |map: &serde_json::Map<String, Value>| -> Option<String> {
        if let Some(s) = map.get("sourceMessage").and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
        if let Some(s) = extract_text(map.get("sourceMessage"))
            && !s.trim().is_empty()
        {
            return Some(s.trim().to_string());
        }
        if let Some(s) = extract_text(map.get("footer"))
            && !s.trim().is_empty()
        {
            return Some(s.trim().to_string());
        }
        None
    };

    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if global_source_msg.is_empty()
                    && let Some(src) = map
                        .get("sourceMessage")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .or_else(|| {
                            extract_text(map.get("sourceMessage"))
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                        })
                {
                    global_source_msg = src;
                }

                if out.is_empty()
                    && let Some(arr) = map.get("timedLyricsData").and_then(Value::as_array)
                {
                    if let Some(src) = extract_src_field(map) {
                        local_footer = src;
                    }
                    for item in arr {
                        let text_owned = item
                            .get("lyricLine")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_string())
                            .or_else(|| {
                                extract_text(item.get("lyricLine")).map(|s| s.trim().to_string())
                            })
                            .unwrap_or_default();
                        if text_owned.is_empty() || text_owned == "♪" {
                            continue;
                        }
                        let start_ms = item
                            .pointer("/cueRange/startTimeMilliseconds")
                            .or_else(|| item.get("startTimeMilliseconds"))
                            .and_then(|v| {
                                v.as_u64()
                                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                            });
                        let Some(ms) = start_ms else {
                            continue;
                        };
                        let t_secs = ((ms as f64) / 1000.0 * 1000.0).round() / 1000.0;
                        let end_ms = item
                            .pointer("/cueRange/endTimeMilliseconds")
                            .or_else(|| item.get("endTimeMilliseconds"))
                            .and_then(|v| {
                                v.as_u64()
                                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                            });
                        let end_secs = end_ms
                            .map(|e| ((e as f64) / 1000.0 * 1000.0).round() / 1000.0)
                            .filter(|&e| e > t_secs);
                        out.push(LyricLine {
                            time_secs: t_secs,
                            end_secs,
                            text: text_owned,
                            words: Vec::new(),
                        });
                    }
                }

                for v in map.values() {
                    if matches!(v, Value::Object(_) | Value::Array(_)) {
                        stack.push(v);
                    }
                }
            }
            Value::Array(arr) => {
                for v in arr.iter().rev() {
                    if matches!(v, Value::Object(_) | Value::Array(_)) {
                        stack.push(v);
                    }
                }
            }
            _ => {}
        }
    }

    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    let footer = if !local_footer.is_empty() {
        local_footer
    } else {
        global_source_msg
    };
    (out, footer)
}

fn extract_ytm_plain_lyrics_from_browse(browse_json: &Value) -> (Option<String>, String) {
    let mut stack: Vec<&Value> = vec![browse_json];
    let mut fallback_plain: Option<(String, String)> = None;
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if let Some(shelf) = map.get("musicDescriptionShelfRenderer") {
                    let body = extract_text(shelf.get("description")).filter(|s| !s.trim().is_empty());
                    let footer = extract_text(shelf.get("footer")).unwrap_or_default();
                    if body.is_some() {
                        return (body, footer);
                    }
                }
                if fallback_plain.is_none()
                    && let Some(lyrics_str) = map.get("lyrics").and_then(Value::as_str)
                    && lyrics_str.trim().lines().count() >= 3
                {
                    let src = map
                        .get("sourceMessage")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    fallback_plain = Some((lyrics_str.trim().to_string(), src));
                }
                for v in map.values() {
                    if matches!(v, Value::Object(_) | Value::Array(_)) {
                        stack.push(v);
                    }
                }
            }
            Value::Array(arr) => {
                for v in arr.iter().rev() {
                    if matches!(v, Value::Object(_) | Value::Array(_)) {
                        stack.push(v);
                    }
                }
            }
            _ => {}
        }
    }
    if let Some((body, src)) = fallback_plain {
        return (Some(body), src);
    }
    (None, String::new())
}

fn is_non_lyric_caption_cue(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    let stripped: String = t
        .chars()
        .filter(|c| !matches!(c, '♪' | '♫' | '♬' | '♩' | ' ' | '\t'))
        .collect();
    if stripped.is_empty() {
        return true;
    }
    let low = stripped.to_lowercase();
    (low.starts_with('[') && low.ends_with(']'))
        || (low.starts_with('(')
            && low.ends_with(')')
            && (low.contains("music")
                || low.contains("applause")
                || low.contains("laughter")
                || low.contains("instrumental")
                || low.contains("музика")))
}

/// Selects ONLY human-authored (non-ASR) YouTube `captionTracks` URLs upgraded to `fmt=json3`.
/// Strictly skips any caption track where `kind == "asr"` (auto-generated speech recognition).
pub fn select_human_yt_caption_urls(player_json: &Value) -> Vec<String> {
    let Some(tracks) = player_json
        .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut human_urls: Vec<String> = Vec::new();
    for cap in tracks {
        let Some(base_url) = cap.get("baseUrl").and_then(Value::as_str) else {
            continue;
        };
        if base_url.trim().is_empty() {
            continue;
        }
        let is_asr = cap
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.eq_ignore_ascii_case("asr"));
        if is_asr {
            continue;
        }
        let json3_url = if base_url.contains("fmt=") {
            base_url.to_string()
        } else if base_url.contains('?') {
            format!("{base_url}&fmt=json3")
        } else {
            format!("{base_url}?fmt=json3")
        };
        human_urls.push(json3_url);
    }
    human_urls
}

/// Solves LRCLIB's SHA-256 Proof-of-Work challenge: finds the lowest `nonce: u64` such that
/// `SHA256("{prefix}:{nonce}") <= target_bytes` (big-endian unsigned byte comparison).
pub fn solve_lrclib_pow(prefix: &str, target_hex: &str) -> Result<u64, String> {
    use sha2::{Digest, Sha256};

    let clean_hex = target_hex.trim();
    if clean_hex.len() != 64 {
        return Err("Invalid LRCLIB PoW target length".to_string());
    }
    let mut target = [0u8; 32];
    for (idx, chunk) in clean_hex.as_bytes().chunks_exact(2).enumerate() {
        let s = std::str::from_utf8(chunk).map_err(|_| "Invalid UTF-8 in PoW target".to_string())?;
        target[idx] = u8::from_str_radix(s, 16)
            .map_err(|_| "Invalid hex byte in LRCLIB PoW target".to_string())?;
    }

    let mut base_hasher = Sha256::new();
    base_hasher.update(prefix.as_bytes());
    base_hasher.update(b":");

    let mut digits = [0u8; 24];
    for nonce in 0..u64::MAX {
        // Zero-allocation decimal encoding of `nonce` into stack buffer
        let mut n = nonce;
        let mut pos = digits.len();
        if n == 0 {
            pos -= 1;
            digits[pos] = b'0';
        } else {
            while n > 0 {
                pos -= 1;
                digits[pos] = b'0' + (n % 10) as u8;
                n /= 10;
            }
        }
        let mut hasher = base_hasher.clone();
        hasher.update(&digits[pos..]);
        let digest = hasher.finalize();
        if digest.as_slice() <= target.as_slice() {
            return Ok(nonce);
        }
    }
    Err("Exhausted PoW nonce search space".to_string())
}

/// Parses YouTube Timed Captions `fmt=json3` (`events[].tStartMs`, `dDurationMs`, and
/// `segs[].tOffsetMs`) into `Vec<LyricLine>`, attaching per-word `LyricWord` entries ONLY when
/// `segs` contain genuine distinct `tOffsetMs > 0` offsets.
pub fn parse_yt_caption_json3(json3: &Value) -> Vec<LyricLine> {
    parse_yt_json3_captions(json3)
}

/// Parses YouTube Timed Captions `fmt=json3` (`events[].tStartMs` + `segs[].tOffsetMs`) into
/// `Vec<LyricLine>` preserving exact `end_secs` and per-word `LyricWord` timestamps ONLY when
/// genuine distinct `tOffsetMs > 0` offsets exist.
pub fn parse_yt_json3_captions(json3: &Value) -> Vec<LyricLine> {
    let Some(events) = json3.get("events").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<LyricLine> = Vec::new();

    for ev in events {
        let Some(start_ms) = ev.get("tStartMs").and_then(Value::as_u64) else {
            continue;
        };
        let Some(segs) = ev.get("segs").and_then(Value::as_array) else {
            continue;
        };
        let base_secs = start_ms as f64 / 1000.0;
        let time_secs = (base_secs * 1000.0).round() / 1000.0;
        let line_end_secs = ev
            .get("dDurationMs")
            .and_then(Value::as_u64)
            .filter(|&d| d > 0)
            .map(|d| (((start_ms.saturating_add(d)) as f64) / 1000.0 * 1000.0).round() / 1000.0)
            .filter(|&e| e > time_secs);
        let mut raw_text = String::new();
        let mut word_timings: Vec<LyricWord> = Vec::new();
        let mut has_nonzero_word_offset = false;
        let mut distinct_offsets: HashSet<u64> = HashSet::new();

        for seg in segs {
            let chunk = seg.get("utf8").and_then(Value::as_str).unwrap_or("");
            if chunk.is_empty() {
                continue;
            }
            let offset_ms = seg.get("tOffsetMs").and_then(Value::as_u64).unwrap_or(0);
            if offset_ms > 0 {
                has_nonzero_word_offset = true;
            }
            let seg_secs = ((base_secs + offset_ms as f64 / 1000.0) * 1000.0).round() / 1000.0;
            raw_text.push_str(chunk);

            let clean_chunk = chunk.replace('\n', " ");
            for tok in clean_chunk.split_whitespace() {
                let trimmed = tok.trim_matches(|c| matches!(c, '♪' | '♫' | '♬' | '♩'));
                if !trimmed.is_empty() {
                    distinct_offsets.insert(offset_ms);
                    word_timings.push(LyricWord {
                        time_secs: seg_secs,
                        end_secs: None,
                        text: trimmed.to_string(),
                        space_after: true,
                    });
                }
            }
        }

        let cleaned_line = raw_text
            .replace('\n', " ")
            .replace(['♪', '♫', '♬', '♩'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if is_non_lyric_caption_cue(&cleaned_line) {
            continue;
        }
        let words =
            if has_nonzero_word_offset && word_timings.len() >= 2 && distinct_offsets.len() >= 2 {
                let len = word_timings.len();
                for i in 0..len {
                    let next_t = word_timings.get(i + 1).map(|w| w.time_secs);
                    let cur_t = word_timings[i].time_secs;
                    word_timings[i].end_secs = next_t
                        .filter(|&t| t > cur_t)
                        .or_else(|| line_end_secs.filter(|&e| e > cur_t));
                    if i + 1 == len {
                        word_timings[i].space_after = false;
                    }
                }
                word_timings
            } else {
                Vec::new()
            };
        if let Some(prev) = out.last()
            && (prev.time_secs - time_secs).abs() < 0.05
            && prev.text.eq_ignore_ascii_case(&cleaned_line)
        {
            continue;
        }
        out.push(LyricLine {
            time_secs,
            end_secs: line_end_secs,
            text: cleaned_line,
            words,
        });
    }

    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    out
}

fn parse_ttml_timestamp(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(ms_str) = s.strip_suffix("ms") {
        let ms: f64 = ms_str.trim().parse().ok()?;
        return (ms.is_finite() && ms >= 0.0).then_some((ms / 1000.0 * 1000.0).round() / 1000.0);
    }
    let trimmed = s.strip_suffix('s').unwrap_or(s).trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    let secs = match parts.len() {
        1 => parts[0].parse::<f64>().ok()?,
        2 => {
            let m: f64 = parts[0].parse().ok()?;
            let sec: f64 = parts[1].parse().ok()?;
            m * 60.0 + sec
        }
        3 => {
            let h: f64 = parts[0].parse().ok()?;
            let m: f64 = parts[1].parse().ok()?;
            let sec: f64 = parts[2].parse().ok()?;
            h * 3600.0 + m * 60.0 + sec
        }
        _ => return None,
    };
    (secs.is_finite() && secs >= 0.0).then_some((secs * 1000.0).round() / 1000.0)
}

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi <= 12
        {
            let ent = &after[..semi];
            let decoded_char = match ent {
                "amp" => Some('&'),
                "apos" => Some('\''),
                "quot" => Some('"'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => {
                    ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded_char {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn extract_xml_attr(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let name_bytes = name.as_bytes();
    let mut i = 0;
    while i + name_bytes.len() < bytes.len() {
        // Must be at start of attribute section or preceded by whitespace
        let boundary_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if boundary_ok && bytes[i..].starts_with(name_bytes) {
            let mut j = i + name_bytes.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    let val_start = j + 1;
                    if let Some(rel_end) = bytes[val_start..].iter().position(|&b| b == quote) {
                        return Some(decode_xml_entities(&attrs[val_start..val_start + rel_end]));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn strip_inline_xml_tags(s: &str) -> String {
    if !s.contains('<') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after = &rest[lt + 1..];
        let Some(gt) = after.find('>') else {
            break;
        };
        rest = &after[gt + 1..];
    }
    out.push_str(rest);
    out
}

/// Iterative zero-dependency Apple Music / Better Lyrics TTML parser (`<body dur="...">`,
/// `<p begin="..." end="...">`, `<span begin="..." end="...">`).
/// Skips background-vocal/translation/romanization spans (`ttm:role="x-bg"` / `x-translation` / `x-roman`),
/// preserves exact XML whitespace (`space_after`) so adjacent syllables (`<span>bu</span><span>gging</span>`)
/// render seamlessly without false spaces, and validates duration against `track_duration_secs`.
/// Parses TTML synced lyrics (`<p begin="..." end="...">`, `<span begin="..." end="...">`).
/// Returns `(lines, is_word_synced)`. When `allow_line_only` is `false`, rejects payloads where
/// fewer than 50% of lines contain word/syllable timing spans.
pub fn parse_ttml_lyrics_ex(
    ttml: &str,
    track_duration_secs: u32,
    allow_line_only: bool,
) -> Option<(Vec<LyricLine>, bool)> {
    if ttml.trim().is_empty() {
        return None;
    }

    // 1. Optional `<body dur="...">` extraction
    let mut body_dur: Option<f64> = None;
    let mut scan_region = ttml;
    if let Some(body_start) = ttml.find("<body")
        && let Some(body_gt_rel) = ttml[body_start..].find('>')
    {
        let body_attrs = &ttml[body_start + 5..body_start + body_gt_rel];
        body_dur = extract_xml_attr(body_attrs, "dur").and_then(|s| parse_ttml_timestamp(&s));
        let inner_start = body_start + body_gt_rel + 1;
        let inner_end = ttml[inner_start..]
            .find("</body>")
            .map(|r| inner_start + r)
            .unwrap_or(ttml.len());
        scan_region = &ttml[inner_start..inner_end];
    }

    // 2. Scan `<p begin="..." end="...">...</p>` blocks iteratively
    let mut lines: Vec<LyricLine> = Vec::new();
    let mut cursor = 0usize;
    while cursor < scan_region.len() {
        let Some(rel_lt) = scan_region[cursor..].find('<') else {
            break;
        };
        let tag_start = cursor + rel_lt;
        let after_lt = &scan_region[tag_start + 1..];
        if after_lt.starts_with("!--") {
            cursor = after_lt
                .find("-->")
                .map(|r| tag_start + 1 + r + 3)
                .unwrap_or(scan_region.len());
            continue;
        }
        let Some(rel_gt) = after_lt.find('>') else {
            break;
        };
        let tag_content = after_lt[..rel_gt].trim();
        let after_tag = tag_start + 1 + rel_gt + 1;

        // Match `<p ...>` (exact tag name `p`, not `</p>` or `<param>`)
        let is_p_open = !tag_content.starts_with('/')
            && !tag_content.ends_with('/')
            && (tag_content == "p"
                || tag_content
                    .strip_prefix('p')
                    .is_some_and(|r| r.starts_with(char::is_whitespace)));
        if !is_p_open {
            cursor = after_tag;
            continue;
        }

        let p_attrs = &tag_content[1..];
        let p_begin = extract_xml_attr(p_attrs, "begin").and_then(|s| parse_ttml_timestamp(&s));
        let p_end = extract_xml_attr(p_attrs, "end").and_then(|s| parse_ttml_timestamp(&s));

        let Some(p_close_rel) = scan_region[after_tag..].find("</p>") else {
            break;
        };
        let inner_p = &scan_region[after_tag..after_tag + p_close_rel];
        cursor = after_tag + p_close_rel + 4;

        // Parse child `<span begin="..." end="...">` elements inside `<p>`, skipping `x-bg`
        let mut words: Vec<LyricWord> = Vec::new();
        let mut plain_fallback = String::new();
        let mut bg_depth: usize = 0;
        let mut p_pos: usize = 0;

        while p_pos < inner_p.len() {
            let next_lt = inner_p[p_pos..]
                .find('<')
                .map(|r| p_pos + r)
                .unwrap_or(inner_p.len());
            let between = &inner_p[p_pos..next_lt];
            if bg_depth == 0 && !between.is_empty() {
                if between.chars().any(char::is_whitespace)
                    && let Some(last_w) = words.last_mut()
                {
                    last_w.space_after = true;
                }
                plain_fallback.push_str(&decode_xml_entities(between));
            }
            if next_lt >= inner_p.len() {
                break;
            }
            let after_inner_lt = &inner_p[next_lt + 1..];
            if after_inner_lt.starts_with("!--") {
                p_pos = after_inner_lt
                    .find("-->")
                    .map(|r| next_lt + 1 + r + 3)
                    .unwrap_or(inner_p.len());
                continue;
            }
            let Some(inner_gt_rel) = after_inner_lt.find('>') else {
                break;
            };
            let raw_tag = after_inner_lt[..inner_gt_rel].trim();
            p_pos = next_lt + 1 + inner_gt_rel + 1;

            let is_close = raw_tag.starts_with('/');
            let is_self_close = raw_tag.ends_with('/');
            let stripped = raw_tag
                .trim_start_matches('/')
                .trim_end_matches('/')
                .trim();
            let name_end = stripped
                .find(|c: char| c.is_whitespace())
                .unwrap_or(stripped.len());
            let tag_name = &stripped[..name_end];
            let attrs = &stripped[name_end..];

            if tag_name.eq_ignore_ascii_case("span") {
                if is_close {
                    bg_depth = bg_depth.saturating_sub(1);
                } else if bg_depth > 0 {
                    if !is_self_close {
                        bg_depth += 1;
                    }
                } else {
                    let role = extract_xml_attr(attrs, "ttm:role");
                    if matches!(
                        role.as_deref(),
                        Some("x-bg" | "x-translation" | "x-roman")
                    ) {
                        if !is_self_close {
                            bg_depth = 1;
                        }
                        continue;
                    }
                    if is_self_close {
                        continue;
                    }
                    let w_begin =
                        extract_xml_attr(attrs, "begin").and_then(|s| parse_ttml_timestamp(&s));
                    let w_end =
                        extract_xml_attr(attrs, "end").and_then(|s| parse_ttml_timestamp(&s));
                    if let Some(ws) = w_begin
                        && let Some(close_span_rel) = inner_p[p_pos..].find("</span>")
                    {
                        let span_inner = &inner_p[p_pos..p_pos + close_span_rel];
                        // If this span wraps nested child `<span>` syllables, descend into them!
                        if span_inner.contains("<span") {
                            continue;
                        }
                        p_pos += close_span_rel + "</span>".len();
                        let decoded = decode_xml_entities(&strip_inline_xml_tags(span_inner));
                        let leading_ws = decoded.chars().next().is_some_and(char::is_whitespace);
                        let trailing_ws = decoded.chars().last().is_some_and(char::is_whitespace);
                        let cleaned = decoded.trim();
                        if cleaned.is_empty() {
                            if (leading_ws || trailing_ws)
                                && let Some(last_w) = words.last_mut()
                            {
                                last_w.space_after = true;
                            }
                        } else {
                            if leading_ws
                                && let Some(last_w) = words.last_mut()
                            {
                                last_w.space_after = true;
                            }
                            let word_end = w_end.filter(|&e| e > ws);
                            words.push(LyricWord {
                                time_secs: ws,
                                end_secs: word_end,
                                text: cleaned.to_string(),
                                space_after: trailing_ws,
                            });
                        }
                    }
                }
            } else if tag_name.eq_ignore_ascii_case("br") && bg_depth == 0 {
                if let Some(last_w) = words.last_mut() {
                    last_w.space_after = true;
                }
                plain_fallback.push(' ');
            }
        }

        let line_text = if !words.is_empty() {
            if let Some(last_w) = words.last_mut() {
                last_w.space_after = false;
            }
            let mut s = String::new();
            for (idx, w) in words.iter().enumerate() {
                s.push_str(&w.text);
                if idx + 1 < words.len() && w.space_after {
                    s.push(' ');
                }
            }
            s
        } else {
            plain_fallback
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };

        let trimmed_line = line_text.trim();
        if trimmed_line.is_empty() || trimmed_line == "♪" {
            continue;
        }
        let Some(time_secs) = p_begin.or_else(|| words.first().map(|w| w.time_secs)) else {
            continue;
        };
        let end_secs = p_end
            .or_else(|| words.last().and_then(|w| w.end_secs))
            .filter(|&e| e > time_secs);
        lines.push(LyricLine {
            time_secs,
            end_secs,
            text: trimmed_line.to_string(),
            words,
        });
    }

    if lines.len() < 3 {
        return None;
    }
    lines.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));

    // Validate TTML duration against track duration:
    // - When `<body dur="...">` is present, enforce `|body_dur - track_dur| <= 14.0s`.
    // - When `<body dur>` is absent, allow instrumental outros cleanly while rejecting overruns (`> track_dur + 14.0s`).
    if track_duration_secs > 15 {
        let target = f64::from(track_duration_secs);
        if let Some(dur) = body_dur {
            if (dur - target).abs() > 14.0 {
                return None;
            }
        } else if let Some(last_end) = lines
            .last()
            .and_then(|l| l.end_secs.or(Some(l.time_secs)))
            && last_end > target + 14.0
        {
            return None;
        }
    }

    let word_synced_lines = lines.iter().filter(|l| !l.words.is_empty()).count();
    let is_word_synced = word_synced_lines * 2 >= lines.len();
    if !is_word_synced {
        if !allow_line_only {
            return None;
        }
        for line in &mut lines {
            line.words.clear();
        }
    }

    Some((lines, is_word_synced))
}

/// Backward-compatible wrapper accepting strictly word/syllable-synced TTML payloads.
pub fn parse_ttml_lyrics(ttml: &str, track_duration_secs: u32) -> Option<Vec<LyricLine>> {
    parse_ttml_lyrics_ex(ttml, track_duration_secs, false).map(|(lines, _)| lines)
}

/// Computes the normalized cross-track canonical lyrics key (`artist::title`) for a studio track.
/// Returns `None` for remixes, slowed/sped-up edits, live recordings, covers, acoustics, or short/empty metadata.
pub fn canonical_lyrics_key_for_track(track: &Track) -> Option<String> {
    if track.duration_secs <= 15 || track_has_unique_non_studio_edit(&track.title) {
        return None;
    }
    let (canon_title, canon_artist) = canonical_track_key(&track.title, &track.artist);
    if canon_title.is_empty() || canon_artist.is_empty() {
        return None;
    }
    Some(format!("{canon_artist}::{canon_title}"))
}

/// Returns `true` ONLY for studio/metadata-matched lyric providers whose timestamps reflect
/// the studio master rather than a specific YouTube video's intro offset.
pub fn is_studio_metadata_lyrics_source(source: &str) -> bool {
    let low = source.to_ascii_lowercase();
    (low.contains("better lyrics") || low.contains("binimum") || low.contains("lrclib"))
        && !low.contains("unison")
        && !low.contains("simpmusic")
        && !low.contains("youtube")
        && !low.contains("custom")
}

/// Applies an idempotent SponsorBlock `music_offtopic` leading intro shift (`+intro_shift`)
/// to studio-sourced synced lyrics when all safety guards hold.
pub fn apply_sponsorblock_intro_offset(
    lyrics: &mut LyricsData,
    segs: &TrackSegments,
    track_duration_secs: u32,
) -> bool {
    if lyrics.intro_offset_applied
        || lyrics.estimated
        || lyrics.synced.is_empty()
        || track_duration_secs <= 15
        || !is_studio_metadata_lyrics_source(&lyrics.source)
    {
        return false;
    }
    if !(segs.intro_start_secs >= 0.0
        && segs.intro_start_secs <= 2.0
        && segs.intro_end_secs >= 4.0
        && segs.intro_end_secs <= 90.0)
    {
        return false;
    }
    let intro_shift = segs.intro_end_secs - segs.intro_start_secs;
    if intro_shift < 2.0 {
        return false;
    }
    let first_start = lyrics.synced[0].time_secs;
    if first_start >= segs.intro_end_secs - 1.5 {
        return false;
    }
    let last_time = lyrics
        .synced
        .last()
        .map(|l| l.end_secs.unwrap_or(l.time_secs))
        .unwrap_or(0.0);
    if last_time + intro_shift > f64::from(track_duration_secs) + 6.0 {
        return false;
    }

    for line in &mut lyrics.synced {
        line.time_secs += intro_shift;
        if let Some(ref mut e) = line.end_secs {
            *e += intro_shift;
        }
        for w in &mut line.words {
            w.time_secs += intro_shift;
            if let Some(ref mut we) = w.end_secs {
                *we += intro_shift;
            }
        }
    }
    lyrics.intro_offset_applied = true;
    true
}

/// Parses SimpMusic `/v1/{videoId}` response (`{"type": "success", "data": [...]}`),
/// strongly preferring `richSyncLyrics` (Enhanced LRC word-synced) over `syncedLyrics`
/// and enforcing duration alignment against `track_duration_secs`.
pub fn parse_simpmusic_response(
    json: &Value,
    track_duration_secs: u32,
) -> Option<(Vec<LyricLine>, bool)> {
    let items = json.get("data").and_then(Value::as_array)?;
    let target_dur = f64::from(track_duration_secs);
    let mut best: Option<(f64, Vec<LyricLine>, bool)> = None;

    for item in items {
        let item_dur = item
            .get("durationSeconds")
            .or_else(|| item.get("duration"))
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_i64().map(|n| n as f64))
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            })
            .unwrap_or(0.0);

        let dur_diff = if track_duration_secs > 15 && item_dur > 0.0 {
            let diff = (item_dur - target_dur).abs();
            if diff > 20.0 {
                continue;
            }
            diff
        } else {
            0.0
        };

        let mut parsed: Option<(Vec<LyricLine>, bool)> = None;
        if let Some(rich) = item
            .get("richSyncLyrics")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let lines = parse_lrc(rich);
            let word_lines = lines.iter().filter(|l| !l.words.is_empty()).count();
            if lines.len() >= 3 && word_lines * 2 >= lines.len() {
                parsed = Some((lines, true));
            }
        }
        if parsed.is_none()
            && let Some(synced) = item
                .get("syncedLyrics")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let lines = parse_lrc(synced);
            if lines.len() >= 3 {
                let word_lines = lines.iter().filter(|l| !l.words.is_empty()).count();
                let is_ws = word_lines * 2 >= lines.len();
                parsed = Some((lines, is_ws));
            }
        }

        let Some((lines, is_word_synced)) = parsed else {
            continue;
        };

        let mut score = if is_word_synced { 1000.0 } else { 100.0 };
        if track_duration_secs > 15 && item_dur > 0.0 {
            if dur_diff <= 12.0 {
                score += 100.0 - dur_diff * 3.0;
            } else {
                score -= dur_diff * 2.0;
            }
        }
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, lines, is_word_synced));
        }
    }

    best.map(|(_, lines, ws)| (lines, ws))
}

fn normalized_text_variants(raw: &str) -> (String, String, String, String) {
    let norm = normalize_alnum_text(raw);
    let compact = compact_alnum(raw);
    let rom = romanize_cyrillic(raw);
    let rom_compact = compact_alnum(&rom);
    (norm, compact, rom, rom_compact)
}

fn text_matches_strict(
    cand: &(String, String, String, String),
    want: &(String, String, String, String),
) -> Option<f64> {
    if (!cand.0.is_empty() && cand.0 == want.0)
        || (!cand.1.is_empty() && cand.1 == want.1)
        || (!cand.2.is_empty() && cand.2 == want.2)
        || (!cand.3.is_empty() && cand.3 == want.3)
    {
        return Some(100.0);
    }
    let contains_pair = |a: &str, b: &str| !a.is_empty() && !b.is_empty() && (a.contains(b) || b.contains(a));
    if contains_pair(&cand.0, &want.0)
        || contains_pair(&cand.1, &want.1)
        || contains_pair(&cand.2, &want.2)
        || contains_pair(&cand.3, &want.3)
    {
        return Some(65.0);
    }
    None
}

/// Scores Binimum `/v2/lyrics/get` JSON `results` array strictly by title, artist (supporting
/// Cyrillic/Latin transliteration), duration (`<= 12s`), and `timing_type == "word"` preference.
pub fn pick_best_binimum_candidate(
    json: &Value,
    clean_title: &str,
    artists: &[String],
    target_dur: f64,
) -> Option<String> {
    let results = json.get("results").and_then(Value::as_array)?;
    let want_title = normalized_text_variants(clean_title);
    if want_title.0.is_empty() {
        return None;
    }
    let want_artists: Vec<(String, String, String, String)> = artists
        .iter()
        .map(|a| normalized_text_variants(a))
        .filter(|v| !v.0.is_empty())
        .collect();

    let mut best: Option<(f64, String)> = None;
    for item in results {
        let Some(url) = item
            .get("lyricsUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| {
                u.starts_with("https://")
                    && !u.chars().any(|c| c.is_whitespace() || c.is_control())
            })
        else {
            continue;
        };

        let raw_title = item.get("track_name").and_then(Value::as_str).unwrap_or("");
        let raw_artist = item.get("artist_name").and_then(Value::as_str).unwrap_or("");
        let cand_title = normalized_text_variants(raw_title);
        let Some(title_score) = text_matches_strict(&cand_title, &want_title) else {
            continue;
        };

        let cand_artist = normalized_text_variants(raw_artist);
        let artist_score = if want_artists.is_empty() {
            20.0
        } else {
            let mut matched = 0.0f64;
            for wa in &want_artists {
                if let Some(s) = text_matches_strict(&cand_artist, wa) {
                    matched = matched.max(s);
                }
            }
            if matched <= 0.0 {
                continue;
            }
            matched
        };

        let item_dur = item
            .get("duration")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_i64().map(|n| n as f64))
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            })
            .unwrap_or(0.0);
        let dur_score = if target_dur > 15.0 && item_dur > 0.0 {
            let diff = (item_dur - target_dur).abs();
            if diff > 12.0 {
                continue;
            }
            (80.0 - diff * 5.0).max(0.0)
        } else {
            10.0
        };

        let timing_type = item.get("timing_type").and_then(Value::as_str).unwrap_or("");
        let timing_bonus = if timing_type.eq_ignore_ascii_case("word") {
            250.0
        } else {
            0.0
        };

        let total = title_score + artist_score + dur_score + timing_bonus;
        if best.as_ref().is_none_or(|b| total > b.0) {
            best = Some((total, url.to_string()));
        }
    }

    best.map(|(_, url)| url)
}

/// Parses Unison (`unison.betterlyrics.org/lyrics`) JSON response (`ttml` or `lrc`)
/// and constructs the attribution source label (`"Word-Synced (Unison · <name>)"` or `"Synced Lyrics (Unison · <name>)"`).
pub fn parse_unison_response(
    json: &Value,
    track_duration_secs: u32,
) -> Option<(Vec<LyricLine>, bool, String)> {
    if json.get("success").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let data = json.get("data")?;
    let raw_lyrics = data
        .get("lyrics")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let format = data.get("format").and_then(Value::as_str).unwrap_or("");

    let (lines, is_word_synced) = if format.eq_ignore_ascii_case("ttml")
        || raw_lyrics.starts_with('<')
    {
        parse_ttml_lyrics_ex(raw_lyrics, track_duration_secs, true)?
    } else {
        let lines = parse_lrc(raw_lyrics);
        if lines.len() < 3 {
            return None;
        }
        let word_lines = lines.iter().filter(|l| !l.words.is_empty()).count();
        let is_ws = word_lines * 2 >= lines.len();
        (lines, is_ws)
    };

    let display_name: String = data
        .get("submitter")
        .and_then(|s| s.get("displayName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(40)
        .collect();
    let attr = if display_name.is_empty() {
        "Unison".to_string()
    } else {
        format!("Unison · {display_name}")
    };
    let source = if is_word_synced {
        format!("Word-Synced ({attr})")
    } else {
        format!("Synced Lyrics ({attr})")
    };
    Some((lines, is_word_synced, source))
}

/// Computes phonetic vocal duration weight for a word (Latin + Ukrainian/Cyrillic):
/// vowels × 1.5, consonants × 0.5, trailing punctuation pauses (`,;—-` +1.2, `.!?…` +1.8).
pub fn phonetic_word_weight(word: &str) -> f64 {
    let trimmed = word.trim();
    if trimmed.is_empty() {
        return 0.8;
    }
    let mut weight = 0.0f64;
    for ch in trimmed.chars().flat_map(char::to_lowercase) {
        if matches!(
            ch,
            'a' | 'e'
                | 'i'
                | 'o'
                | 'u'
                | 'y'
                | 'а'
                | 'е'
                | 'є'
                | 'и'
                | 'і'
                | 'ї'
                | 'о'
                | 'у'
                | 'ю'
                | 'я'
                | 'ы'
                | 'э'
                | 'ё'
        ) {
            weight += 1.5;
        } else if ch.is_alphanumeric() {
            weight += 0.5;
        }
    }
    if let Some(last) = trimmed.chars().last() {
        if matches!(last, '.' | '!' | '?' | '…') {
            weight += 1.8;
        } else if matches!(last, ',' | ';' | ':' | '—' | '–' | '-') {
            weight += 1.2;
        }
    }
    weight.max(0.8)
}

/// Computes phonetic vocal duration weight for a whole lyric line so short ad-libs
/// (e.g. `"Йов йов йов"`, `"Мазафака"`) allocate ~0.9–1.3s instead of stealing 3–4s,
/// while structural section headers (`[Куплет 1]`, `[Chorus]`, `(x2)`) receive strictly `0.0`!
pub fn phonetic_line_weight(line: &str) -> f64 {
    if is_lyric_section_header(line) {
        return 0.0;
    }
    let cleaned = strip_inline_lyric_tags_for_weight(line);
    let words_sum: f64 = cleaned.split_whitespace().map(phonetic_word_weight).sum();
    if words_sum <= 0.0 {
        return 0.0;
    }
    (words_sum + 0.35).max(1.0)
}

/// Extracts active vocal time intervals `[(start_s, end_s), ...]` from a compact 1-byte/0.5s
/// RMS + Vocal-Center map, intersecting with SponsorBlock intro/outro markers when present.
/// Returns `None` if the map is too short or active vocal duration is `< 25%` of track duration.
fn extract_vocal_segments_from_rms_map(
    bins: &[u8],
    dur: f64,
    segments: Option<&TrackSegments>,
) -> Option<Vec<(f64, f64)>> {
    if bins.len() < 16 || dur <= 0.0 {
        return None;
    }
    let bin_secs = crate::audio::analyzer::RMS_MAP_BIN_SECS;
    let mut energy = Vec::with_capacity(bins.len());
    let mut non_zero = Vec::with_capacity(bins.len());
    for &b in bins {
        let (rms, vocal) = crate::audio::analyzer::unpack_rms_vocal_bin(b);
        let e = f64::from(rms) * (0.55 + 0.45 * (f64::from(vocal) / 15.0));
        energy.push(e);
        if rms > 0 && e > 0.0 {
            non_zero.push(e);
        }
    }
    if non_zero.len() < 8 {
        return None;
    }
    non_zero.sort_by(|a, b| a.total_cmp(b));
    let p25 = non_zero[non_zero.len() / 4];
    let p75 = non_zero[(non_zero.len() * 3) / 4];
    let quiet_thresh = (p25 * 1.08).min(p75 * 0.65).max(1.2);

    let mut is_quiet: Vec<bool> = energy.iter().map(|&e| e <= quiet_thresh).collect();

    // Merge tiny `< 1.0s` (1-bin = 0.5s) active spikes inside silence so transient clicks/hi-hats
    // do not split contiguous intros, instrumental solos, or outros.
    for i in 0..is_quiet.len() {
        if !is_quiet[i] {
            let left_q = i == 0 || is_quiet[i - 1];
            let right_q = i + 1 == is_quiet.len() || is_quiet[i + 1];
            if left_q && right_q {
                is_quiet[i] = true;
            }
        }
    }

    // Only contiguous quiet runs of `>= 2.0s` (`>= 4` bins) are marked as non-vocal regions;
    // shorter pauses remain active vocal space (normal breath gaps between lines).
    let mut non_vocal = vec![false; is_quiet.len()];
    let mut idx = 0usize;
    while idx < is_quiet.len() {
        if is_quiet[idx] {
            let start = idx;
            while idx < is_quiet.len() && is_quiet[idx] {
                idx += 1;
            }
            if idx - start >= 4 {
                for slot in &mut non_vocal[start..idx] {
                    *slot = true;
                }
            }
        } else {
            idx += 1;
        }
    }

    let intro_clip = segments
        .filter(|s| s.intro_end_secs > 2.0 && s.intro_end_secs < dur * 0.35)
        .map(|s| s.intro_end_secs)
        .unwrap_or(0.0);
    let outro_clip = segments
        .and_then(|s| s.outro_start_secs)
        .filter(|&o| o > 20.0 && o <= dur)
        .unwrap_or(dur);

    let mut vocal_segs = Vec::new();
    let mut i = 0usize;
    while i < non_vocal.len() {
        if !non_vocal[i] {
            let start = i;
            while i < non_vocal.len() && !non_vocal[i] {
                i += 1;
            }
            let s_secs = (start as f64 * bin_secs).max(intro_clip);
            let e_secs = (i as f64 * bin_secs).min(outro_clip).min(dur);
            if e_secs - s_secs >= 0.5 {
                vocal_segs.push((s_secs, e_secs));
            }
        } else {
            i += 1;
        }
    }

    let total_vocal_secs: f64 = vocal_segs.iter().map(|(s, e)| e - s).sum();
    if vocal_segs.is_empty() || total_vocal_secs < dur * 0.25 {
        return None;
    }
    Some(vocal_segs)
}

/// Maps cumulative vocal time `u` (`0.0..=total_vocal_secs`) onto `(timestamp_secs, seg_idx)`
/// strictly within one of the active vocal segments.
fn map_cumulative_vocal_time(u: f64, vocal_segs: &[(f64, f64)]) -> (f64, usize) {
    let mut rem = u.max(0.0);
    for (idx, &(s, e)) in vocal_segs.iter().enumerate() {
        let len = (e - s).max(0.0);
        if rem < len || idx + 1 == vocal_segs.len() {
            let clamped = (s + rem).min((e - 0.05).max(s));
            return (clamped, idx);
        }
        rem -= len;
    }
    (0.0, 0)
}

/// Synthesizes smooth, phonetic stanza-aware Auto-Timed timestamps from plain lyrics so tracks
/// lacking published LRC / `timedLyricsData` / captions still pace naturally with the vocals.
/// When `rms_map` (`rms_map_v1:<track_id>`) is available on 2nd+ playthroughs, lyric lines are
/// distributed strictly across detected active vocal segments (skipping quiet intros, mid-track
/// instrumental solos, and outros) with realistic `end_secs` capped at each vocal segment's end!
pub fn synthesize_estimated_synced_lyrics(
    plain: &str,
    duration_secs: u32,
    segments: Option<&TrackSegments>,
    rms_map: Option<&[u8]>,
) -> Vec<LyricLine> {
    let mut parsed: Vec<(String, bool)> = Vec::new();
    let mut pending_break = false;
    for raw_line in plain.replace('\r', "").split('\n') {
        let line = raw_line.trim();
        if line.is_empty() || is_lyric_section_header(line) {
            if !parsed.is_empty() {
                pending_break = true;
            }
            continue;
        }
        parsed.push((line.to_string(), pending_break));
        pending_break = false;
    }
    if parsed.is_empty() {
        return Vec::new();
    }

    let dur = if duration_secs > 0 {
        f64::from(duration_secs)
    } else {
        (parsed.len() as f64 * 3.1).max(90.0)
    };

    // Weight each line purely by phonetic syllable/vowel + consonant + punctuation weight
    // (plus clean musical stanza breath pauses) so verses & choruses don't drift early!
    let mut pre_weights: Vec<f64> = Vec::with_capacity(parsed.len());
    let mut line_weights: Vec<f64> = Vec::with_capacity(parsed.len());
    let mut total_weight = 0.0f64;
    for (idx, (text, had_break)) in parsed.iter().enumerate() {
        if idx > 0 && *had_break {
            total_weight += 5.5;
        }
        pre_weights.push(total_weight);
        let w = phonetic_line_weight(text);
        line_weights.push(w);
        total_weight += w;
    }
    let denom = total_weight.max(1.0);

    // 2nd+ Play: vocal-segment-aware placement using captured Mid/Side RMS + Vocal-Center map.
    if let Some(bins) = rms_map
        && let Some(vocal_segs) = extract_vocal_segments_from_rms_map(bins, dur, segments)
    {
        let total_vocal_secs: f64 = vocal_segs.iter().map(|(s, e)| e - s).sum();
        let mut placements: Vec<(f64, f64, f64, String)> = Vec::with_capacity(parsed.len());
        let mut prev_t = -1.0f64;

        for (((text, _), pre_w), line_w) in parsed
            .into_iter()
            .zip(pre_weights)
            .zip(line_weights)
        {
            let u_start = (pre_w / denom) * total_vocal_secs;
            let (raw_t, seg_idx) = map_cumulative_vocal_time(u_start, &vocal_segs);
            let mut seg_end = vocal_segs[seg_idx].1;
            let mut t = (raw_t * 100.0).round() / 100.0;
            if prev_t >= 0.0 && t <= prev_t {
                let bumped = ((prev_t + 0.05) * 100.0).round() / 100.0;
                if bumped < seg_end {
                    t = bumped;
                } else if seg_idx + 1 < vocal_segs.len() {
                    t = (vocal_segs[seg_idx + 1].0 * 100.0).round() / 100.0;
                    seg_end = vocal_segs[seg_idx + 1].1;
                } else {
                    t = bumped.min((seg_end - 0.02).max(vocal_segs[seg_idx].0));
                }
            }
            prev_t = t;
            let phonetic_cap = (line_w.max(0.5) * 0.42).clamp(1.1, 7.5);
            let est_dur = ((line_w.max(0.5) / denom) * total_vocal_secs)
                .min(phonetic_cap)
                .max(0.35);
            placements.push((t, seg_end, est_dur, text));
        }

        let len = placements.len();
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let (t, seg_end, est_dur, ref text) = placements[i];
            let next_start = placements.get(i + 1).map(|p| p.0).unwrap_or(seg_end);
            let max_end = seg_end.min(next_start);
            let raw_end = (t + est_dur).min(max_end);
            let end_s = if raw_end > t + 0.10 {
                (raw_end * 100.0).round() / 100.0
            } else {
                (max_end.max(t + 0.10).min(seg_end) * 100.0).round() / 100.0
            };
            out.push(LyricLine {
                time_secs: t,
                end_secs: Some(end_s),
                text: text.clone(),
                words: Vec::new(),
            });
        }
        return out;
    }

    // 1st Play (`rms_map == None` or fallback): SponsorBlock + phonetic syllable-weighted span.
    let first_line = &parsed[0].0;
    let first_is_short_intro =
        first_line.chars().count() <= 16 || first_line.split_whitespace().count() <= 3;
    let default_start = if first_is_short_intro {
        (dur * 0.055).clamp(4.5, 12.0)
    } else {
        (dur * 0.075).clamp(6.5, 15.0)
    };
    let start_s = match segments {
        Some(seg) if seg.intro_end_secs > 2.0 && seg.intro_end_secs < dur * 0.35 => {
            seg.intro_end_secs
        }
        _ => default_start,
    };

    let default_end = (dur - (dur * 0.065).clamp(5.0, 18.0)).max(start_s + 12.0);
    let end_s = match segments.and_then(|s| s.outro_start_secs) {
        Some(outro) if outro > start_s + 20.0 && outro <= dur => outro,
        _ => default_end,
    };
    let span = (end_s - start_s).max(8.0);

    let mut placements: Vec<(f64, f64, String)> = Vec::with_capacity(parsed.len());
    let mut prev_t = -1.0f64;
    for (((text, _), pre_w), line_w) in parsed
        .into_iter()
        .zip(pre_weights)
        .zip(line_weights)
    {
        let raw_t = start_s + (pre_w / denom) * span;
        let mut t = (raw_t * 100.0).round() / 100.0;
        if prev_t >= 0.0 && t <= prev_t {
            t = ((prev_t + 0.05) * 100.0).round() / 100.0;
        }
        prev_t = t;
        let phonetic_cap = (line_w.max(0.5) * 0.42).clamp(1.1, 7.5);
        let est_dur = ((line_w.max(0.5) / denom) * span)
            .min(phonetic_cap)
            .max(0.35);
        placements.push((t, est_dur, text));
    }

    let len = placements.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let (t, est_dur, ref text) = placements[i];
        let next_start = placements.get(i + 1).map(|p| p.0).unwrap_or(end_s);
        let max_end = end_s.min((next_start - 0.10).max(t + 0.15));
        let raw_end = (t + est_dur).min(max_end);
        let computed_end = if raw_end > t + 0.10 {
            (raw_end * 100.0).round() / 100.0
        } else {
            (max_end.max(t + 0.10).min(end_s) * 100.0).round() / 100.0
        };
        out.push(LyricLine {
            time_secs: t,
            end_secs: Some(computed_end),
            text: text.clone(),
            words: Vec::new(),
        });
    }
    out
}

/// Returns `true` when a track looks like a third-party/label uploader video (`"Artist - Title"`,
/// e.g. `StarPro` uploading `"Нюша - Чудо"` or `el'ka` uploading `"Ёлка - На большом воздушном шаре"`).
pub fn track_looks_like_uploader_channel(track: &Track) -> bool {
    if track.album.is_some() {
        return false;
    }
    if let Some((left, right)) = track.title.split_once(" - ") {
        let l = normalize_alnum_text(left);
        let r = normalize_alnum_text(right);
        let a = normalize_alnum_text(&track.artist);
        if !l.is_empty() && !r.is_empty() && !a.is_empty() {
            return !texts_match_fuzzy(&l, &a)
                || track.artist.contains('\'')
                || track.artist.chars().all(|c| !c.is_uppercase());
        }
    }
    false
}

/// Returns `true` when a track looks like a YouTube Music Video rather than a square Studio Audio track.
pub fn track_looks_like_video(track: &Track) -> bool {
    let art_low = track.artwork_url.to_ascii_lowercase();
    if art_low.contains("ytimg.com/vi") {
        return true;
    }
    let t_low = track.title.to_lowercase();
    [
        "official video",
        "official music video",
        "official hd video",
        "official 4k video",
        "music video",
        "lyric video",
        "(video)",
        "[video]",
        "офіційне відео",
        "кліп",
    ]
    .iter()
    .any(|kw| t_low.contains(kw))
}

/// Returns `true` when a track title denotes a unique non-studio performance/edit (remix, live,
/// slowed/reverb, acoustic, cover, mashup, remake, etc.) that MUST NOT be auto-replaced with the
/// studio album master!
pub fn track_has_unique_non_studio_edit(title: &str) -> bool {
    if is_speed_modified_title(title) {
        return true;
    }
    let lower = title.to_lowercase();
    const PHRASES: &[&str] = &[
        "bass boosted",
        "radio edit",
        "extended mix",
        "fan made",
        "fan-made",
        "bootleg",
        "concert",
    ];
    if PHRASES.iter().any(|p| lower.contains(p)) {
        return true;
    }
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| {
            matches!(
                w,
                "remix"
                    | "live"
                    | "acoustic"
                    | "unplugged"
                    | "cover"
                    | "mashup"
                    | "remake"
                    | "reverb"
                    | "instrumental"
                    | "karaoke"
                    | "8d"
                    | "ремікс"
                    | "ремикс"
                    | "кавер"
                    | "акустика"
                    | "лайв"
            )
        })
}

/// Decides whether a playing/queued YouTube video track should automatically upgrade to its
/// canonical Studio Audio counterpart when `prefer_audio_version` is active.
/// Converts the most recently played local SQLite `play_history` entries into `Track`s
/// (hydrating liked state and cached BPM/Camelot/loudness features) for Quick Picks blending.
pub fn recent_history_tracks_for_quick_picks(cache: &AppCache, limit: u32) -> Vec<Track> {
    let liked = cache.liked_track_set();
    cache
        .get_play_history(limit, None)
        .into_iter()
        .filter(|h| !h.track_id.trim().is_empty())
        .map(|h| {
            let feat = cache.load_cached_audio_features(&h.track_id);
            let bpm = feat
                .as_ref()
                .and_then(|f| (f.bpm >= 45.0).then_some(f.bpm))
                .or_else(|| (h.bpm >= 45.0).then_some(h.bpm));
            Track {
                id: h.track_id.clone(),
                title: h.title,
                artist: h.artist,
                artist_id: None,
                album: (!h.album.trim().is_empty()).then_some(h.album),
                album_id: None,
                duration_secs: h.duration_secs,
                artwork_url: h.artwork_url,
                is_liked: liked.contains(&h.track_id),
                ambient_rgb: [36, 36, 46],
                ambient_palette: crate::models::default_ambient_palette(),
                set_video_id: None,
                bpm,
                camelot_key: feat.as_ref().and_then(|f| f.camelot_key.clone()),
                gain_db: feat.as_ref().and_then(|f| f.gain_db),
            }
        })
        .collect()
}

/// Blends up to `max_recent` unique most-recently-played tracks (preferring official studio audio
/// over music video duplicates) into the front of `live_picks`, deduplicated via
/// `tracks_are_canonical_duplicates` and capped at `total_cap` tracks.
pub fn blend_quick_picks_with_history(
    live_picks: Vec<Track>,
    history_tracks: Vec<Track>,
    max_recent: usize,
    total_cap: usize,
) -> Vec<Track> {
    let mut recent_unique: Vec<Track> = Vec::with_capacity(max_recent);
    for h in history_tracks {
        if h.id.trim().is_empty() {
            continue;
        }
        if let Some(existing) = recent_unique
            .iter_mut()
            .find(|e| tracks_are_canonical_duplicates(e, &h))
        {
            // Upgrade an earlier video entry in-place if a studio audio duplicate is also in history.
            if track_looks_like_video(existing) && !track_looks_like_video(&h) {
                *existing = h;
            }
            continue;
        }
        recent_unique.push(h);
        if recent_unique.len() >= max_recent {
            break;
        }
    }

    let mut out = recent_unique;
    for live in live_picks {
        if out.len() >= total_cap {
            break;
        }
        if out.iter().any(|e| tracks_are_canonical_duplicates(e, &live)) {
            // If history had the MV and live Quick Picks has official studio audio, upgrade in-place.
            if !track_looks_like_video(&live)
                && let Some(slot) = out
                    .iter_mut()
                    .find(|e| tracks_are_canonical_duplicates(e, &live) && track_looks_like_video(e))
            {
                *slot = live;
            }
            continue;
        }
        out.push(live);
    }
    out.truncate(total_cap);
    out
}

/// Identifies `Forgotten favorites` shelves across English, Ukrainian, and Russian localized titles.
pub fn is_forgotten_favorites_shelf(title: &str) -> bool {
    let lower = title.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    [
        "forgotten favorite",
        "forgotten favourite",
        "забуте вибране",
        "забуті улюблені",
        "забуті",
        "забытое избранное",
        "забытые",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Ensures Home `shelves` has:
/// - ZERO remaining `Quick picks` duplicate shelves, AND
/// - A `Forgotten favorites` shelf placed at index `0` (right below `Daily Mixes for you`):
///   - If YTM returned one, filters out `quick_picks` duplicates, enriches to 12–16 unique tracks,
///     and moves it to index `0`.
///   - If YTM omitted/rotated it out, synthesizes `"Forgotten favorites"` (`kind: "tracks"`) from
///     cached Liked Music (`LM` + `library.liked_tracks`) and older `play_history` (targeting
///     12–16 tracks, unplayed > 7 days first) and inserts it at index `0` whenever `>= 4` exist.
pub fn ensure_forgotten_favorites_shelf(
    shelves: &mut Vec<HomeShelf>,
    quick_picks: &[Track],
    cached_liked_tracks: &[Track],
    history_entries: &[PlayHistoryEntry],
    liked_ids: &HashSet<String>,
    now_unix: i64,
) {
    shelves.retain(|s| !is_quick_picks_shelf(&s.title));

    if let Some(pos) = shelves.iter().position(|s| is_forgotten_favorites_shelf(&s.title)) {
        let mut shelf = shelves.remove(pos);
        // Deduplicate & exclude Quick Picks overlaps before enrichment.
        let mut clean_existing: Vec<Track> = Vec::with_capacity(shelf.tracks.len());
        for t in std::mem::take(&mut shelf.tracks) {
            if quick_picks
                .iter()
                .any(|qp| tracks_are_canonical_duplicates(qp, &t))
                || clean_existing
                    .iter()
                    .any(|e| tracks_are_canonical_duplicates(e, &t))
            {
                continue;
            }
            clean_existing.push(t);
        }
        let mut tracks = enrich_forgotten_favorites_tracks(
            clean_existing,
            quick_picks,
            cached_liked_tracks,
            history_entries,
            liked_ids,
            now_unix,
            16,
        );
        tracks.truncate(16);
        if !tracks.is_empty() {
            shelf.kind = "tracks".to_string();
            shelf.tracks = tracks;
            shelves.insert(0, shelf);
        }
    } else {
        let tracks = enrich_forgotten_favorites_tracks(
            Vec::new(),
            quick_picks,
            cached_liked_tracks,
            history_entries,
            liked_ids,
            now_unix,
            16,
        );
        if tracks.len() >= 4 {
            shelves.insert(
                0,
                HomeShelf {
                    title: "Forgotten favorites".to_string(),
                    kind: "tracks".to_string(),
                    tracks,
                    albums: Vec::new(),
                    playlists: Vec::new(),
                    artists: Vec::new(),
                },
            );
        }
    }
}

/// Sync cache wrapper for `ensure_forgotten_favorites_shelf` so `fetch_home` keeps zero large
/// Vec buffers across `.await` points (strictly preserving < 16 KB Windows Future stack safety).
fn finalize_home_shelves_from_cache(
    cache: &AppCache,
    quick_picks: &[Track],
    shelves: &mut Vec<HomeShelf>,
    liked_ids: &HashSet<String>,
) {
    let mut cached_liked_tracks = cache
        .load_cached_playlist("LM")
        .map(|d| d.tracks)
        .unwrap_or_default();
    if let Some(lib) = cache.load_cached_library() {
        cached_liked_tracks.extend(lib.liked_tracks);
    }
    let history_entries = cache.get_play_history(500, None);
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    ensure_forgotten_favorites_shelf(
        shelves,
        quick_picks,
        &cached_liked_tracks,
        &history_entries,
        liked_ids,
        now_unix,
    );
}

/// Enriches a sparse `Forgotten favorites` shelf (`< 12` tracks) up to `target_max` (12–16) unique
/// tracks using older favorites from cached `Liked Music` and `play_history`, preferring tracks
/// NOT played in the last 7 days and deduplicating strictly via `tracks_are_canonical_duplicates`
/// against both existing shelf items and `Quick picks`.
pub fn enrich_forgotten_favorites_tracks(
    existing: Vec<Track>,
    quick_picks: &[Track],
    liked_tracks: &[Track],
    history_entries: &[PlayHistoryEntry],
    liked_ids: &HashSet<String>,
    now_unix: i64,
    target_max: usize,
) -> Vec<Track> {
    if existing.len() >= 12 || target_max <= existing.len() {
        return existing;
    }

    let cutoff_7d = now_unix.saturating_sub(7 * 86_400);
    let mut last_played_by_id: HashMap<&str, i64> = HashMap::new();
    let mut last_played_by_key: HashMap<(String, String), i64> = HashMap::new();
    for h in history_entries {
        if h.track_id.trim().is_empty() {
            continue;
        }
        last_played_by_id
            .entry(h.track_id.as_str())
            .and_modify(|ts| *ts = (*ts).max(h.played_at))
            .or_insert(h.played_at);
        let key = canonical_track_key(&h.title, &h.artist);
        last_played_by_key
            .entry(key)
            .and_modify(|ts| *ts = (*ts).max(h.played_at))
            .or_insert(h.played_at);
    }

    let was_played_within_7d = |t: &Track| -> bool {
        if let Some(&ts) = last_played_by_id.get(t.id.as_str())
            && ts >= cutoff_7d
        {
            return true;
        }
        let key = canonical_track_key(&t.title, &t.artist);
        last_played_by_key
            .get(&key)
            .is_some_and(|&ts| ts >= cutoff_7d)
    };

    let mut out = existing;
    let try_push = |out: &mut Vec<Track>, cand: Track| -> bool {
        if out.len() >= target_max || cand.id.trim().is_empty() || cand.title.trim().is_empty() {
            return false;
        }
        if out.iter().any(|e| tracks_are_canonical_duplicates(e, &cand))
            || quick_picks
                .iter()
                .any(|qp| tracks_are_canonical_duplicates(qp, &cand))
        {
            return false;
        }
        out.push(cand);
        true
    };

    let history_to_track = |h: &PlayHistoryEntry| Track {
        id: h.track_id.clone(),
        title: h.title.clone(),
        artist: h.artist.clone(),
        artist_id: None,
        album: (!h.album.trim().is_empty()).then(|| h.album.clone()),
        album_id: None,
        duration_secs: h.duration_secs,
        artwork_url: h.artwork_url.clone(),
        is_liked: liked_ids.contains(&h.track_id),
        ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
        set_video_id: None,
        bpm: (h.bpm >= 45.0).then_some(h.bpm),
        camelot_key: None,
        gain_db: None,
    };

    // Tier 1: Older cached Liked Music tracks NOT played in the last 7 days (oldest likes first)
    for t in liked_tracks.iter().rev() {
        if out.len() >= target_max {
            break;
        }
        if !was_played_within_7d(t) {
            let mut cand = t.clone();
            cand.is_liked = true;
            try_push(&mut out, cand);
        }
    }

    // Tier 2: Older play_history entries last played > 7 days ago (oldest first, liked first)
    if out.len() < target_max {
        let mut old_hist: Vec<&PlayHistoryEntry> = history_entries
            .iter()
            .filter(|h| !h.track_id.trim().is_empty() && h.played_at < cutoff_7d)
            .collect();
        old_hist.sort_by(|a, b| {
            let a_liked = liked_ids.contains(&a.track_id);
            let b_liked = liked_ids.contains(&b.track_id);
            b_liked.cmp(&a_liked).then_with(|| a.played_at.cmp(&b.played_at))
        });
        for h in old_hist {
            if out.len() >= target_max {
                break;
            }
            let cand = history_to_track(h);
            if !was_played_within_7d(&cand) {
                try_push(&mut out, cand);
            }
        }
    }

    // Tier 3: Fallback to remaining Liked Music / older history only if still < 12 tracks
    if out.len() < 12 {
        for t in liked_tracks.iter().rev() {
            if out.len() >= 12 {
                break;
            }
            let mut cand = t.clone();
            cand.is_liked = true;
            try_push(&mut out, cand);
        }
    }
    if out.len() < 12 {
        for h in history_entries.iter().rev() {
            if out.len() >= 12 {
                break;
            }
            try_push(&mut out, history_to_track(h));
        }
    }

    out
}

pub fn should_auto_upgrade_video_to_audio(
    track: &Track,
    prefer_audio_version: bool,
    manual_video_lock_id: Option<&str>,
) -> bool {
    if !prefer_audio_version {
        return false;
    }
    if manual_video_lock_id == Some(track.id.as_str()) {
        return false;
    }
    if !track_looks_like_video(track) {
        return false;
    }
    !track_has_unique_non_studio_edit(&track.title)
}

/// Groups duplicate tracks (both exact `videoId` and canonical Audio/Video counterparts via
/// `tracks_are_canonical_duplicates`), choosing the highest-scored official audio track as `keep`.
pub fn detect_playlist_duplicates(tracks: &[Track]) -> Vec<DuplicateTrackGroup> {
    let mut visited = vec![false; tracks.len()];
    let mut groups: Vec<DuplicateTrackGroup> = Vec::new();
    for i in 0..tracks.len() {
        if visited[i] {
            continue;
        }
        let mut indices = vec![i];
        visited[i] = true;
        for j in (i + 1)..tracks.len() {
            if !visited[j] && tracks_are_canonical_duplicates(&tracks[i], &tracks[j]) {
                visited[j] = true;
                indices.push(j);
            }
        }
        if indices.len() >= 2 {
            let mut best_pos = 0usize;
            let mut best_score = score_official_audio(&tracks[indices[0]]);
            for (k, &idx) in indices.iter().enumerate().skip(1) {
                let sc = score_official_audio(&tracks[idx]);
                if sc > best_score {
                    best_score = sc;
                    best_pos = k;
                }
            }
            let keep = tracks[indices[best_pos]].clone();
            let duplicates: Vec<Track> = indices
                .iter()
                .enumerate()
                .filter(|&(k, _)| k != best_pos)
                .map(|(_, &idx)| tracks[idx].clone())
                .collect();
            let canonical_label = format!("{} — {}", clean_lyric_title(&keep.title), keep.artist);
            groups.push(DuplicateTrackGroup {
                canonical_label,
                keep,
                duplicates,
            });
        }
    }
    groups
}

pub fn sanitize_export_filename(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "playlist".to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

fn csv_escape_field(raw: &str) -> String {
    if raw.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", raw.replace('"', "\"\""))
    } else {
        raw.to_string()
    }
}

/// Formats playlist tracks into clean JSON, RFC4180 CSV, or standard M3U8 text.
pub fn format_playlist_export(
    title: &str,
    tracks: &[Track],
    format: &str,
) -> anyhow::Result<(String, &'static str)> {
    match format.trim().to_ascii_lowercase().as_str() {
        "json" => {
            let payload = json!({
                "title": title,
                "exported_at": SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                "track_count": tracks.len(),
                "tracks": tracks.iter().map(|t| json!({
                    "id": t.id,
                    "title": t.title,
                    "artist": t.artist,
                    "album": t.album,
                    "duration_secs": t.duration_secs,
                    "url": format!("https://music.youtube.com/watch?v={}", t.id),
                })).collect::<Vec<_>>(),
            });
            Ok((serde_json::to_string_pretty(&payload)?, "json"))
        }
        "csv" => {
            let mut buf = String::from("title,artist,album,duration_secs,video_id,url\n");
            for t in tracks {
                buf.push_str(&format!(
                    "{},{},{},{},{},https://music.youtube.com/watch?v={}\n",
                    csv_escape_field(&t.title),
                    csv_escape_field(&t.artist),
                    csv_escape_field(t.album.as_deref().unwrap_or("")),
                    t.duration_secs,
                    csv_escape_field(&t.id),
                    t.id,
                ));
            }
            Ok((buf, "csv"))
        }
        "m3u8" | "m3u" => {
            let mut buf = format!("#EXTM3U\n#PLAYLIST:{}\n", title.replace(['\r', '\n'], " "));
            for t in tracks {
                let dur = if t.duration_secs > 0 {
                    i64::from(t.duration_secs)
                } else {
                    -1
                };
                buf.push_str(&format!(
                    "#EXTINF:{dur},{} - {}\nhttps://music.youtube.com/watch?v={}\n",
                    t.artist.replace(['\r', '\n'], " "),
                    t.title.replace(['\r', '\n'], " "),
                    t.id
                ));
            }
            Ok((buf, "m3u8"))
        }
        other => Err(anyhow!("Unsupported export format: {other}")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedImportEntry {
    pub video_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub duration_secs: u32,
}

fn is_valid_yt_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn extract_yt_video_id_from_str(raw: &str) -> Option<String> {
    let s = raw.trim();
    if is_valid_yt_video_id(s) {
        return Some(s.to_string());
    }
    if let Some(idx) = s.find("v=") {
        let rest = &s[idx + 2..];
        let cand: String = rest
            .chars()
            .take_while(|&c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            .collect();
        if is_valid_yt_video_id(&cand) {
            return Some(cand);
        }
    }
    if let Some(idx) = s.find("youtu.be/") {
        let rest = &s[idx + 9..];
        let cand: String = rest
            .chars()
            .take_while(|&c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            .collect();
        if is_valid_yt_video_id(&cand) {
            return Some(cand);
        }
    }
    None
}

fn parse_csv_rows(content: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = content.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {}
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    if row.iter().any(|c| !c.trim().is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                other => field.push(other),
            }
        }
        i += 1;
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if row.iter().any(|c| !c.trim().is_empty()) {
            rows.push(row);
        }
    }
    rows
}

/// Parses imported `.json`, `.csv`, or `.m3u8`/`.m3u` playlist text into normalized track entries.
pub fn parse_import_playlist_entries(format: &str, content: &str) -> Vec<ParsedImportEntry> {
    let fmt = format.trim().to_ascii_lowercase();
    let mut out = Vec::new();

    if fmt == "json" {
        if let Ok(val) = serde_json::from_str::<Value>(content) {
            let items = val
                .get("tracks")
                .and_then(Value::as_array)
                .or_else(|| val.as_array());
            if let Some(arr) = items {
                for item in arr {
                    let vid = item
                        .get("id")
                        .or_else(|| item.get("video_id"))
                        .or_else(|| item.get("videoId"))
                        .and_then(Value::as_str)
                        .and_then(extract_yt_video_id_from_str)
                        .or_else(|| {
                            item.get("url")
                                .and_then(Value::as_str)
                                .and_then(extract_yt_video_id_from_str)
                        });
                    let title = item
                        .get("title")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let artist = item
                        .get("artist")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let dur = item
                        .get("duration_secs")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32;
                    if vid.is_some() || !title.is_empty() {
                        out.push(ParsedImportEntry {
                            video_id: vid,
                            title,
                            artist,
                            duration_secs: dur,
                        });
                    }
                }
            }
        }
        return out;
    }

    if fmt == "csv" {
        let rows = parse_csv_rows(content);
        if rows.is_empty() {
            return out;
        }
        let first_low: Vec<String> = rows[0].iter().map(|c| c.trim().to_lowercase()).collect();
        let has_header = first_low
            .iter()
            .any(|c| matches!(c.as_str(), "title" | "track" | "song" | "artist" | "video_id" | "url"));
        let mut idx_title = 0usize;
        let mut idx_artist = 1usize;
        let mut idx_dur: Option<usize> = None;
        let mut idx_vid: Option<usize> = None;
        let mut idx_url: Option<usize> = None;
        if has_header {
            for (i, col) in first_low.iter().enumerate() {
                match col.as_str() {
                    "title" | "track" | "song" | "track name" => idx_title = i,
                    "artist" | "artist name" | "artists" => idx_artist = i,
                    "duration_secs" | "duration" => idx_dur = Some(i),
                    "video_id" | "videoid" | "id" => idx_vid = Some(i),
                    "url" | "link" => idx_url = Some(i),
                    _ => {}
                }
            }
        }
        let start = usize::from(has_header);
        for row in rows.into_iter().skip(start) {
            let title = row.get(idx_title).map(|s| s.trim()).unwrap_or("").to_string();
            let artist = row.get(idx_artist).map(|s| s.trim()).unwrap_or("").to_string();
            let dur = idx_dur
                .and_then(|i| row.get(i))
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(0);
            let vid = idx_vid
                .and_then(|i| row.get(i))
                .and_then(|s| extract_yt_video_id_from_str(s))
                .or_else(|| {
                    idx_url
                        .and_then(|i| row.get(i))
                        .and_then(|s| extract_yt_video_id_from_str(s))
                });
            if vid.is_some() || !title.is_empty() {
                out.push(ParsedImportEntry {
                    video_id: vid,
                    title,
                    artist,
                    duration_secs: dur,
                });
            }
        }
        return out;
    }

    // M3U / M3U8 / Plain line parser
    let mut pending_meta: Option<(String, String, u32)> = None;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let (dur_part, label_part) = rest.split_once(',').unwrap_or((rest, ""));
            let dur = dur_part.trim().parse::<i64>().unwrap_or(0).max(0) as u32;
            let (artist, title) = if let Some((a, t)) = label_part.split_once(" - ") {
                (a.trim().to_string(), t.trim().to_string())
            } else {
                (String::new(), label_part.trim().to_string())
            };
            pending_meta = Some((artist, title, dur));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let vid = extract_yt_video_id_from_str(line);
        if let Some((artist, title, dur)) = pending_meta.take() {
            out.push(ParsedImportEntry {
                video_id: vid,
                title,
                artist,
                duration_secs: dur,
            });
        } else if let Some(v) = vid {
            out.push(ParsedImportEntry {
                video_id: Some(v),
                title: String::new(),
                artist: String::new(),
                duration_secs: 0,
            });
        } else if let Some((a, t)) = line.split_once(" - ") {
            out.push(ParsedImportEntry {
                video_id: None,
                title: t.trim().to_string(),
                artist: a.trim().to_string(),
                duration_secs: 0,
            });
        } else {
            out.push(ParsedImportEntry {
                video_id: None,
                title: line.to_string(),
                artist: String::new(),
                duration_secs: 0,
            });
        }
    }
    if let Some((artist, title, dur)) = pending_meta
        && !title.is_empty()
    {
        out.push(ParsedImportEntry {
            video_id: None,
            title,
            artist,
            duration_secs: dur,
        });
    }
    out
}

fn find_matching_lyric_excerpt(plain: &str, q_low: &str, q_words: &[&str]) -> String {
    let lines: Vec<&str> = plain
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !is_lyric_section_header(l))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    for (i, line) in lines.iter().enumerate() {
        if line.to_lowercase().contains(q_low) {
            return lines
                .get(i..=(i + 1).min(lines.len() - 1))
                .map(|sl| sl.join(" / "))
                .unwrap_or_else(|| (*line).to_string());
        }
    }
    let best = lines
        .iter()
        .enumerate()
        .max_by_key(|(_, l)| {
            let ll = l.to_lowercase();
            q_words.iter().filter(|w| ll.contains(**w)).count()
        });
    if let Some((idx, _)) = best {
        return lines
            .get(idx..=(idx + 1).min(lines.len() - 1))
            .map(|sl| sl.join(" / "))
            .unwrap_or_default();
    }
    lines[0].to_string()
}

/// Picks the best Deezer track ID from `/search` results matching title, artist, and duration.
pub fn pick_best_deezer_track_id(
    search_json: &Value,
    clean_title: &str,
    artists: &[String],
    target_dur_secs: u32,
) -> Option<u64> {
    let items = search_json.get("data").and_then(Value::as_array)?;
    let want_title = normalize_alnum_text(clean_title);
    let want_artists: Vec<String> = artists
        .iter()
        .map(|a| normalize_alnum_text(a))
        .filter(|a| !a.is_empty())
        .collect();

    let mut best: Option<(f64, u64)> = None;
    for item in items {
        let Some(id) = item.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let it_title = normalize_alnum_text(
            item.get("title_short")
                .or_else(|| item.get("title"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let it_artist = normalize_alnum_text(
            item.pointer("/artist/name").and_then(Value::as_str).unwrap_or(""),
        );

        let title_score = if it_title == want_title {
            80.0
        } else if !it_title.is_empty()
            && (it_title.contains(&want_title) || want_title.contains(&it_title))
        {
            50.0
        } else {
            continue;
        };

        let artist_score = if want_artists.is_empty() {
            15.0
        } else {
            let mut m = 0.0f64;
            for wa in &want_artists {
                if it_artist == *wa {
                    m = m.max(60.0);
                } else if !it_artist.is_empty() && (it_artist.contains(wa) || wa.contains(&it_artist)) {
                    m = m.max(45.0);
                }
            }
            if m <= 0.0 {
                continue;
            }
            m
        };

        let it_dur = item.get("duration").and_then(Value::as_u64).unwrap_or(0) as f64;
        let dur_score = if target_dur_secs > 0 && it_dur > 0.0 {
            let diff = (it_dur - f64::from(target_dur_secs)).abs();
            if diff > 30.0 {
                continue;
            }
            25.0 - diff * 0.8
        } else {
            5.0
        };

        let score = title_score + artist_score + dur_score;
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, id));
        }
    }
    best.map(|(_, id)| id)
}

pub fn parse_deezer_track_features(video_id: &str, detail_json: &Value) -> TrackAudioFeatures {
    let raw_bpm = detail_json
        .get("bpm")
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let bpm = if raw_bpm.is_finite() && (45.0..=240.0).contains(&raw_bpm) {
        raw_bpm
    } else {
        0.0
    };
    let gain_db = detail_json
        .get("gain")
        .and_then(Value::as_f64)
        .filter(|g| g.is_finite() && (-30.0..=15.0).contains(g))
        .map(|g| g as f32);

    TrackAudioFeatures {
        video_id: video_id.to_string(),
        bpm,
        gain_db,
        camelot_key: None,
        ..Default::default()
    }
}

/// Converts standard musical pitch + scale (`"C#"`, `"minor"` -> `"12A"`, `"C"`, `"major"` -> `"8B"`)
/// into Camelot Wheel DJ notation (`1A..12A` minor, `1B..12B` major).
pub fn key_scale_to_camelot(key: &str, scale: &str) -> Option<String> {
    let norm_key = key.trim().to_ascii_uppercase().replace('♭', "B").replace('♯', "#");
    let pitch: u8 = match norm_key.as_str() {
        "C" => 0,
        "C#" | "DB" => 1,
        "D" => 2,
        "D#" | "EB" => 3,
        "E" | "FB" => 4,
        "F" | "E#" => 5,
        "F#" | "GB" => 6,
        "G" => 7,
        "G#" | "AB" => 8,
        "A" => 9,
        "A#" | "BB" => 10,
        "B" | "CB" => 11,
        _ => return None,
    };
    let is_minor = match scale.trim().to_ascii_lowercase().as_str() {
        "minor" | "min" | "m" | "a" => true,
        "major" | "maj" | "b" => false,
        _ => return None,
    };
    const MINOR_CAMELOT: [&str; 12] = [
        "5A", "12A", "7A", "2A", "9A", "4A", "11A", "6A", "1A", "8A", "3A", "10A",
    ];
    const MAJOR_CAMELOT: [&str; 12] = [
        "8B", "3B", "10B", "5B", "12B", "7B", "2B", "9B", "4B", "11B", "6B", "1B",
    ];
    let code = if is_minor {
        MINOR_CAMELOT[pitch as usize]
    } else {
        MAJOR_CAMELOT[pitch as usize]
    };
    Some(code.to_string())
}

fn parse_camelot_parts(code: &str) -> Option<(u8, char)> {
    let trimmed = code.trim().to_ascii_uppercase();
    let ring = trimmed.chars().last()?;
    if ring != 'A' && ring != 'B' {
        return None;
    }
    let num: u8 = trimmed[..trimmed.len() - 1].parse().ok()?;
    if !(1..=12).contains(&num) {
        return None;
    }
    Some((num, ring))
}

/// Evaluates Camelot Wheel harmonic compatibility between two musical keys.
/// Returns `(label, penalty_score)` where lower penalty means a cleaner harmonic mix:
/// - Exact same key (`12A -> 12A`): `("exact", -0.05)`
/// - Adjacent wheel step (`12A -> 11A / 1A`): `("adjacent", -0.035)`
/// - Relative major/minor (`12A -> 12B`): `("relative", -0.03)`
/// - Energy boost (+2 steps on same ring): `("energy", 0.01)`
/// - Non-adjacent clash: `("none", 0.045)`
pub fn camelot_compatibility(key_a: Option<&str>, key_b: Option<&str>) -> (&'static str, f32) {
    let (Some(a), Some(b)) = (
        key_a.and_then(parse_camelot_parts),
        key_b.and_then(parse_camelot_parts),
    ) else {
        return ("", 0.0);
    };
    if a.0 == b.0 && a.1 == b.1 {
        return ("exact", -0.05);
    }
    if a.0 == b.0 && a.1 != b.1 {
        return ("relative", -0.03);
    }
    let diff = a.0.abs_diff(b.0);
    let wheel_dist = diff.min(12 - diff);
    if a.1 == b.1 && wheel_dist == 1 {
        return ("adjacent", -0.035);
    }
    if a.1 == b.1 && wheel_dist == 2 {
        return ("energy", 0.01);
    }
    ("none", 0.045)
}

/// Parses AcousticBrainz `/api/v1/low-level?recording_ids=...` batch JSON to extract
/// `(camelot_key, fallback_bpm)`.
pub fn parse_acousticbrainz_low_level(root: &Value) -> (Option<String>, Option<f32>) {
    let Some(map) = root.as_object() else {
        return (None, None);
    };
    let mut best_key: Option<String> = None;
    let mut best_bpm: Option<f32> = None;

    for rec_entry in map.values() {
        let Some(rec_obj) = rec_entry.as_object() else {
            continue;
        };
        let Some(first_sub) = rec_obj.get("0").or_else(|| rec_obj.values().next()) else {
            continue;
        };
        if best_key.is_none()
            && let Some(k) = first_sub.pointer("/tonal/key_key").and_then(Value::as_str)
            && let Some(sc) = first_sub.pointer("/tonal/key_scale").and_then(Value::as_str)
        {
            best_key = key_scale_to_camelot(k, sc);
        }
        if best_bpm.is_none()
            && let Some(b) = first_sub.pointer("/rhythm/bpm").and_then(Value::as_f64)
            && b.is_finite()
            && (45.0..=240.0).contains(&b)
        {
            best_bpm = Some(b as f32);
        }
        if best_key.is_some() && best_bpm.is_some() {
            break;
        }
    }
    (best_key, best_bpm)
}

/// Computes today's UTC civil date string (`YYYY-MM-DD`) with zero external crates.
pub fn today_date_key() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

struct DailyCluster {
    slug: &'static str,
    title: String,
    accent_hex: &'static str,
    tracks: Vec<Track>,
}

struct GenreBucketSpec {
    slug: &'static str,
    label: &'static str,
    accent_hex: &'static str,
    keywords: &'static [&'static str],
}

const GENRE_BUCKETS: &[GenreBucketSpec] = &[
    GenreBucketSpec {
        slug: "alt_rock",
        label: "Alternative Rock",
        accent_hex: "#e11d48",
        keywords: &[
            "linkin park", "starset", "breaking benjamin", "three days grace", "skillet",
            "thousand foot krutch", "red", "ashes remain", "bring me the horizon", "bad omens",
            "falling in reverse", "muse", "imagine dragons", "twenty one pilots", "arctic monkeys",
            "the neighbourhood", "cage the elephant", "foo fighters", "paramore", "evanescence",
            "my chemical romance", "panic! at the disco", "fall out boy", "green day", "nirvana",
            "radiohead", "deftones", "system of a down", "korn", "disturbed", "slipknot",
            "paparoach", "papa coach", "papa roach", "seether", "shinedown", "five finger death punch",
            "Hollywood undead", "hollywood undead", "set it off", "royal blood", "nothing but thieves",
            "alt-j", "glass animals", "chase atlantic", "palaye royale", "grandson", "score",
        ],
    },
    GenreBucketSpec {
        slug: "rock",
        label: "Rock",
        accent_hex: "#f97316",
        keywords: &[
            "ac/dc", "queen", "bon jovi", "guns n' roses", "aerosmith", "nirvana",
            "red hot chili peppers", "metallica", "iron maiden", "black sabbath", "ozzy osbourne",
            "led zeppelin", "pink floyd", "rolling stones", "scorpions", "nickelback",
            "bonfire", "kiss", "deep purple", "queen", "u2", "coldplay", "the killers",
            "kings of leon", "oasis", "blur", "cranberries", "manowar", "rammstein",
            "sabaton", "powerwolf", "ghost", "avenged sevenfold", "bullet for my valentine",
            "океан ельзи", "the hardkiss", "бумбокс", "антитіла", "скак", "без обмежень",
            "кино", "кіно", "рок", "rock",
        ],
    },
    GenreBucketSpec {
        slug: "metal_cinematic",
        label: "Metal & Cinematic",
        accent_hex: "#a855f7",
        keywords: &[
            "2wei", "league of legends", "edda hayes", "hans zimmer", "two steps from hell",
            "audiomachine", "epic", "cinematic", "arcane", "mick gordon", "doom",
            "pentakill", "k/da", "sawano", "hiroyuki sawano", "attack on titan", "ost",
            "soundtrack", "nightwish", "within temptation", "epica", "sabaton", "apocalyptica",
            "lindsey stirling", "woodkid", "hidden citizens", "tommee profitt", "nf",
            "metal", "symphonic", "orchestral",
        ],
    },
    GenreBucketSpec {
        slug: "hiphop_rap",
        label: "Hip-Hop & Rap",
        accent_hex: "#eab308",
        keywords: &[
            "post malone", "eminem", "drake", "kendrick lamar", "travis scott", "kanye west",
            "ye", "2pac", "tupac", "biggie", "notorious", "snoop dogg", "dr. dre", "50 cent",
            "j. cole", "metro boomin", "21 savage", "future", "lil uzi", "playboi carti",
            "juice wrld", "xxxtentacion", "lil peep", "suicideboys", "$uicideboy$", "ghostemane",
            "central cee", "tyler, the creator", "asap rocky", "a$ap rocky", "kid cudi",
            "mac miller", "nf", "logic", "joyner lucas", "ice cube", "wu-tang", "outkast",
            "alyona alyona", "skofka", "kalush", "rap", "hip-hop", "phonk",
        ],
    },
    GenreBucketSpec {
        slug: "electronic_synth",
        label: "Electronic & Synth",
        accent_hex: "#06b6d4",
        keywords: &[
            "daft punk", "avicii", "calvin harris", "david guetta", "martin garrix",
            "alan walker", "marshmello", "skrillex", "deadmau5", "flume", "odesza",
            "porter robinson", "madeon", "kavinsky", "carpenter brut", "pertubator",
            "the midnight", "gunship", "synthwave", "retrowave", "cyberpunk", "kygo",
            "tiësto", "tiesto", "armin van buuren", "illenium", "pendulum", "prodigy",
            "the prodigy", "chemical brothers", "justice", "gesaffelstein", "kordhell",
            "dvrst", "interworld", "electronic", "edm", "house", "techno", "drum & bass", "dnb",
        ],
    },
    GenreBucketSpec {
        slug: "pop_rnb",
        label: "Pop & R&B",
        accent_hex: "#ec4899",
        keywords: &[
            "tlc", "the weeknd", "weeknd", "dua lipa", "billie eilish", "taylor swift",
            "ariana grande", "rihanna", "beyoncé", "beyonce", "bruno mars", "adele",
            "lady gaga", "katy perry", "justin timberlake", "michael jackson", "madonna",
            "sza", "frank ocean", "doja cat", "olivia rodrigo", "lana del rey", "halsey",
            "sia", "shawn mendes", "harry styles", "ed sheeran", "charlie puth", "maroon 5",
            "onerepublic", "dorofeeva", "monatik", "klavdia petrivna", "artem pivovarov",
            "jerry heil", "kazyna", "pop", "r&b", "soul",
        ],
    },
    GenreBucketSpec {
        slug: "classics_indie",
        label: "Classics & Indie",
        accent_hex: "#10b981",
        keywords: &[
            "phil collins", "matt macleod", "ricky montgomery", "fleetwood mac", "eagles",
            "elton john", "billy joel", "david bowie", "depeche mode", "the cure",
            "tears for fears", "a-ha", "toto", "journey", "dire straits", "sting",
            "the police", "bryan adams", "bruce springsteen", "tame impala", "mac demarco",
            "cigarettes after sex", "hozier", "vance joy", "lord huron", "bon iver",
            "mitski", "clairo", "laufey", "the smiths", "joy division", "new order",
            "classic", "indie", "acoustic", "80s", "90s", "retro",
        ],
    },
];

fn classify_track_genre_idx(track: &Track) -> Option<usize> {
    let hay = format!(
        "{} {} {}",
        track.artist.to_lowercase(),
        track.title.to_lowercase(),
        track.album.as_deref().unwrap_or("").to_lowercase()
    );
    for (idx, spec) in GENRE_BUCKETS.iter().enumerate() {
        if spec.keywords.iter().any(|kw| hay.contains(kw)) {
            return Some(idx);
        }
    }
    None
}

fn daily_deterministic_rotate<T>(items: &mut [T], seed_str: &str) {
    if items.len() <= 2 {
        return;
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in seed_str.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // Gentle Fisher-Yates seeded by date + bucket so mixes refresh cleanly once per day!
    for i in (1..items.len()).rev() {
        h ^= h >> 12;
        h ^= h << 25;
        h ^= h >> 27;
        let r = h.wrapping_mul(0x2545_f491_4f6c_dd1d);
        let j = (r as usize) % (i + 1);
        items.swap(i, j);
    }
}

/// Clusters a user's deduplicated Liked Songs + Listening History into 3–5 tailored
/// genre/vibe Daily Mixes (adapting dynamically to their actual top artists & genres).
fn build_taste_daily_clusters(seeds: &[Track], date_key: &str) -> Vec<DailyCluster> {
    if seeds.is_empty() {
        return Vec::new();
    }

    let mut bucket_tracks: Vec<Vec<Track>> = vec![Vec::new(); GENRE_BUCKETS.len()];
    let mut unclassified: Vec<Track> = Vec::new();

    for t in seeds {
        if let Some(idx) = classify_track_genre_idx(t) {
            bucket_tracks[idx].push(t.clone());
        } else {
            unclassified.push(t.clone());
        }
    }

    // Rank matched genre buckets by track count (strongest user tastes first!).
    let mut ranked_indices: Vec<(usize, usize)> = bucket_tracks
        .iter()
        .enumerate()
        .filter(|(_, list)| list.len() >= 2)
        .map(|(i, list)| (i, list.len()))
        .collect();
    ranked_indices.sort_by_key(|b| std::cmp::Reverse(b.1));

    let mut clusters: Vec<DailyCluster> = Vec::new();
    for (b_idx, _) in ranked_indices.into_iter().take(4) {
        let spec = &GENRE_BUCKETS[b_idx];
        let mut tracks = std::mem::take(&mut bucket_tracks[b_idx]);
        daily_deterministic_rotate(&mut tracks, &format!("{date_key}:{}", spec.slug));
        tracks.truncate(24);
        clusters.push(DailyCluster {
            slug: spec.slug,
            title: format!("Daily Mix · {}", spec.label),
            accent_hex: spec.accent_hex,
            tracks,
        });
    }

    // If user has lots of favorite artists outside preset buckets (or < 3 genre clusters),
    // group remaining tracks dynamically by top artists into custom Vibe / Favorites Daily Mixes!
    let mut leftover = unclassified;
    for list in bucket_tracks {
        leftover.extend(list);
    }

    const EXTRA_ACCENTS: [&str; 4] = ["#3b82f6", "#14b8a6", "#f43f5e", "#8b5cf6"];
    if !leftover.is_empty() && clusters.len() < 4 {
        // Count artist frequency in leftover tracks to anchor cohesive artist-led mixes.
        let mut counts: HashMap<String, (String, usize)> = HashMap::new();
        for t in &leftover {
            let primary = clean_lyric_artist(&t.artist);
            if !primary.is_empty() {
                let key = primary.to_lowercase();
                let entry = counts.entry(key).or_insert((primary, 0));
                entry.1 += 1;
            }
        }
        let mut top_artists: Vec<(String, String, usize)> = counts
            .into_iter()
            .map(|(k, (disp, c))| (k, disp, c))
            .collect();
        top_artists.sort_by_key(|b| std::cmp::Reverse(b.2));

        daily_deterministic_rotate(&mut leftover, &format!("{date_key}:personal_vibe"));
        let needed = (4usize.saturating_sub(clusters.len())).min(3);
        let chunk_size = (leftover.len() / needed.max(1)).clamp(4, 20);

        for (ci, chunk) in leftover.chunks(chunk_size).take(needed).enumerate() {
            if chunk.is_empty() {
                continue;
            }
            let lead_artist = top_artists
                .get(ci)
                .map(|(_, disp, _)| disp.clone())
                .or_else(|| {
                    chunk
                        .first()
                        .map(|t| clean_lyric_artist(&t.artist))
                        .filter(|s| !s.is_empty())
                });
            let title = match lead_artist {
                Some(a) if ci == 0 => format!("Daily Mix · {a} & More"),
                Some(a) => format!("Daily Mix · {a} Vibes"),
                None => format!("Daily Mix · Personal Picks {}", ci + 1),
            };
            clusters.push(DailyCluster {
                slug: match ci {
                    0 => "taste_a",
                    1 => "taste_b",
                    _ => "taste_c",
                },
                title,
                accent_hex: EXTRA_ACCENTS[(clusters.len() + ci) % EXTRA_ACCENTS.len()],
                tracks: chunk.to_vec(),
            });
        }
    }

    // Ensure at least 3 Daily Mixes if user has >= 9 tracks overall (adding a blended All-Time Replay mix).
    if clusters.len() < 3 && seeds.len() >= 6 {
        let mut replay = seeds.to_vec();
        daily_deterministic_rotate(&mut replay, &format!("{date_key}:daily_replay"));
        replay.truncate(24);
        clusters.push(DailyCluster {
            slug: "daily_replay",
            title: "Daily Mix · On Repeat".to_string(),
            accent_hex: "#ff1744",
            tracks: replay,
        });
    }

    clusters.truncate(5);
    clusters
}

/// Extracts YouTube Music's real personalized mixes already present in `FEmusic_home`
/// (`My Mix 1..7`, `My Supermix`, `Replay Mix`, `Discover Mix`, localized Ukrainian mixes).
fn extract_ytm_personalized_mixes(shelves: &[HomeShelf]) -> Vec<DailyMix> {
    const MIX_ACCENTS: [&str; 6] = [
        "#2563eb", "#9333ea", "#0d9488", "#db2777", "#d97706", "#4f46e5",
    ];
    let mut out: Vec<DailyMix> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for shelf in shelves {
        for pl in &shelf.playlists {
            let t_low = pl.title.to_lowercase();
            let id_up = pl.id.to_ascii_uppercase();
            let is_ytm_mix = id_up.starts_with("RDTMAK")
                || id_up.starts_with("RDEM")
                || id_up.starts_with("RDAO")
                || t_low.contains("my mix")
                || t_low.contains("supermix")
                || t_low.contains("replay mix")
                || t_low.contains("discover mix")
                || t_low.contains("new release mix")
                || t_low.contains("chill mix")
                || t_low.contains("energy mix")
                || t_low.contains("мій мікс")
                || t_low.contains("супермікс")
                || t_low.contains("мікс повторів")
                || t_low.contains("мікс відкриттів")
                || t_low.starts_with("мікс ");
            if is_ytm_mix && seen.insert(pl.id.clone()) {
                let idx = out.len();
                out.push(DailyMix {
                    id: pl.id.clone(),
                    title: pl.title.clone(),
                    subtitle: if pl.subtitle.trim().is_empty() {
                        "Made for you by YouTube Music".to_string()
                    } else {
                        pl.subtitle.clone()
                    },
                    badge: "YTM Mix".to_string(),
                    accent_hex: MIX_ACCENTS[idx % MIX_ACCENTS.len()].to_string(),
                    artwork_url: upgrade_artwork_url(&pl.artwork_url, 600),
                    is_local_mix: false,
                    track_count: pl.track_count.unwrap_or(0) as usize,
                });
            }
        }
    }
    out
}

fn summarize_featured_artists(tracks: &[Track], max_artists: usize) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let mut names: Vec<String> = Vec::new();
    for t in tracks {
        let primary = clean_lyric_artist(&t.artist);
        if !primary.is_empty()
            && !primary.eq_ignore_ascii_case("YouTube Music")
            && !primary.eq_ignore_ascii_case("Unknown Artist")
            && seen.insert(primary.to_lowercase())
        {
            names.push(primary);
            if names.len() >= max_artists {
                break;
            }
        }
    }
    names.join(", ")
}

/// Returns true for YouTube Music Recap (`LR...`) and Mix/Radio (`RD...`) playlist IDs
/// that should bypass `rustypipe` and use the fast direct InnerTube `browse` path immediately.
pub fn is_recap_or_mix_playlist_id(clean_id: &str) -> bool {
    clean_id.starts_with("LR") || clean_id.starts_with("RD")
}

/// Picks the best top Artist match when the user searches an artist name (or near match).
pub fn pick_top_artist_match(
    query: &str,
    main_artist: Option<ArtistSummary>,
    artists: &[ArtistSummary],
) -> Option<ArtistSummary> {
    let q_norm = query.trim().to_ascii_lowercase();
    if q_norm.is_empty() {
        return main_artist;
    }
    if let Some(ma) = main_artist {
        return Some(ma);
    }
    let first = artists.first()?;
    let a_norm = first.name.trim().to_ascii_lowercase();
    if a_norm == q_norm || a_norm.starts_with(&q_norm) || q_norm.starts_with(&a_norm) || a_norm.contains(&q_norm) {
        return Some(first.clone());
    }
    None
}

/// Normalizes YouTube Music playlist IDs (`PL...`, `LR...`, `RD...`, `OLAK...`, `VL...`, `LM`)
/// into `(clean_playlist_id, browse_id)`.
pub fn normalize_playlist_ids(raw_id: &str) -> (String, String) {
    let trimmed = raw_id.trim();
    let clean = trimmed.strip_prefix("VL").unwrap_or(trimmed).to_string();
    let browse = if clean.starts_with("FEmusic_") {
        clean.clone()
    } else {
        format!("VL{clean}")
    };
    (clean, browse)
}

fn parse_duration_str(s: &str) -> Option<u32> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let nums: Option<Vec<u32>> = parts.iter().map(|p| p.parse::<u32>().ok()).collect();
    let nums = nums?;
    match nums.as_slice() {
        [m, sec] if *sec < 60 => Some(m * 60 + sec),
        [h, m, sec] if *m < 60 && *sec < 60 => Some(h * 3600 + m * 60 + sec),
        _ => None,
    }
}

fn map_video_item(v: VideoItem, liked: &HashSet<String>) -> Track {
    let is_liked = liked.contains(&v.id);
    let raw_artist = v
        .channel
        .as_ref()
        .map(|c| c.name.as_str())
        .unwrap_or("YouTube Music");
    let artist = sanitize_artist_name(raw_artist);
    let artist = if artist.is_empty() {
        "YouTube Music".to_string()
    } else {
        artist
    };
    let artist_id = v.channel.map(|c| c.id);
    Track {
        id: v.id,
        title: v.name,
        artist,
        artist_id,
        album: None,
        album_id: None,
        duration_secs: v.duration.unwrap_or(0),
        artwork_url: best_thumbnail(&v.thumbnail),
        is_liked,
        ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
        set_video_id: None,
        bpm: None,
        camelot_key: None,
        gain_db: None,
    }
}

/// 100% iterative stack-based playlist header extractor (impossible to stack overflow on
/// deeply nested YouTube InnerTube JSON payloads). Returns `(title, subtitle, desc, artwork, is_owned)`.
fn extract_playlist_header_meta(root: &Value) -> (String, String, Option<String>, String, bool) {
    let mut title = String::new();
    let mut subtitle = String::new();
    let mut description = None;
    let mut artwork = String::new();
    let mut is_owned = false;

    let mut stack: Vec<&Value> = Vec::with_capacity(64);
    stack.push(root);

    while let Some(val) = stack.pop() {
        match val {
            Value::Object(map) => {
                if map.contains_key("musicEditablePlaylistDetailHeaderRenderer") {
                    is_owned = true;
                }
                for key in [
                    "musicResponsiveHeaderRenderer",
                    "musicDetailHeaderRenderer",
                    "musicEditablePlaylistDetailHeaderRenderer",
                    "playlistHeaderRenderer",
                ] {
                    if let Some(hdr) = map.get(key) {
                        if title.is_empty()
                            && let Some(t) = extract_text(hdr.get("title"))
                        {
                            title = t;
                        }
                        if subtitle.is_empty()
                            && let Some(s) = extract_text(hdr.get("subtitle"))
                                .or_else(|| extract_text(hdr.get("straplineTextOne")))
                                .or_else(|| extract_text(hdr.get("secondSubtitle")))
                        {
                            subtitle = s;
                        }
                        if description.is_none() {
                            description = extract_text(
                                hdr.pointer("/description/musicDescriptionShelfRenderer/description")
                                    .or_else(|| hdr.get("description")),
                            );
                        }
                        if artwork.is_empty()
                            && let Some(art) = hdr
                                .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
                                .or_else(|| {
                                    hdr.pointer(
                                        "/thumbnail/croppedSquareThumbnailRenderer/thumbnail/thumbnails",
                                    )
                                })
                                .or_else(|| {
                                    hdr.pointer(
                                        "/playlistHeaderBanner/heroPlaylistThumbnailRenderer/thumbnail/thumbnails",
                                    )
                                })
                                .and_then(best_json_thumbnail)
                        {
                            artwork = art;
                        }
                    }
                }
                if !title.is_empty()
                    && !subtitle.is_empty()
                    && description.is_some()
                    && !artwork.is_empty()
                    && is_owned
                {
                    break;
                }
                for child in map.values() {
                    if child.is_object() || child.is_array() {
                        stack.push(child);
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr.iter().rev() {
                    if item.is_object() || item.is_array() {
                        stack.push(item);
                    }
                }
            }
            _ => {}
        }
    }

    (title, subtitle, description, artwork, is_owned)
}

/// STRICT playlist shelf collector for user & editorial playlists (`browse` & continuations):
/// Reads tracks & continuation tokens ONLY from `musicPlaylistShelfRenderer` /
/// `musicPlaylistShelfContinuation` / `playlistVideoListRenderer` (and direct playlist
/// `appendContinuationItemsAction` items), completely ignoring sibling `musicShelfRenderer`
/// sections such as `"Suggestions"`, `"Recommended songs"`, `"Related playlists"`, items with
/// suggestion `"Add to playlist"` buttons, and outer `sectionListRenderer` continuation tokens!
pub fn collect_playlist_shelf_strict(
    val: &Value,
    liked: &HashSet<String>,
    tracks: &mut Vec<Track>,
    seen_ids: &mut HashSet<String>,
    next_token: &mut Option<String>,
    is_continuation: bool,
) {
    let mut stack: Vec<&Value> = Vec::with_capacity(128);
    stack.push(val);

    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                // Skip unrelated shelves completely (Suggestions, Recommended songs, Related playlists).
                if map.contains_key("musicShelfRenderer")
                    || map.contains_key("musicCarouselShelfRenderer")
                {
                    continue;
                }

                // Official YouTube Music playlist shelf (Page 1 & Continuation).
                for shelf_key in [
                    "musicPlaylistShelfRenderer",
                    "musicPlaylistShelfContinuation",
                    "playlistVideoListRenderer",
                    "playlistVideoListContinuation",
                ] {
                    if let Some(shelf) = map.get(shelf_key) {
                        extract_tracks_from_playlist_shelf(
                            shelf, liked, tracks, seen_ids, next_token,
                        );
                        continue;
                    }
                }

                // Tauri/InnerTube continuation response (`onResponseReceivedActions -> appendContinuationItemsAction`).
                if is_continuation
                    && let Some(action) = map.get("appendContinuationItemsAction")
                    && let Some(items) = action.get("continuationItems").and_then(Value::as_array)
                {
                    extract_playlist_items_array(items, liked, tracks, seen_ids, next_token);
                    continue;
                }

                for (k, child) in map {
                    if matches!(
                        k.as_str(),
                        "musicPlaylistShelfRenderer"
                            | "musicPlaylistShelfContinuation"
                            | "playlistVideoListRenderer"
                            | "playlistVideoListContinuation"
                            | "musicShelfRenderer"
                            | "musicCarouselShelfRenderer"
                    ) {
                        continue;
                    }
                    if child.is_object() || child.is_array() {
                        stack.push(child);
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr.iter().rev() {
                    if item.is_object() || item.is_array() {
                        stack.push(item);
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_suggestion_add_item(mrlir: &Value) -> bool {
    // YouTube Music suggestion items carry an explicit inline "Add" button (`buttonRenderer` /
    // `musicPlaylistAddToPlaylistButtonRenderer`) instead of being a member of the playlist!
    if let Some(fixed) = mrlir.get("fixedColumns").and_then(Value::as_array) {
        for col in fixed {
            if col.pointer("/musicResponsiveListItemFixedColumnRenderer/text").is_none()
                && (col.pointer("/musicResponsiveListItemFixedColumnRenderer/button").is_some()
                    || col.get("buttonRenderer").is_some())
            {
                return true;
            }
        }
    }
    if let Some(btn) = mrlir.get("customIndexColumn")
        && btn.to_string().contains("ACTION_ADD_VIDEO")
    {
        return true;
    }
    if let Some(btn) = mrlir.get("multiSelectCheckbox") {
        let _ = btn; // real playlist items may have checkboxes
    }
    false
}

fn extract_tracks_from_playlist_shelf(
    shelf: &Value,
    liked: &HashSet<String>,
    tracks: &mut Vec<Track>,
    seen_ids: &mut HashSet<String>,
    next_token: &mut Option<String>,
) {
    if let Some(contents) = shelf.get("contents").and_then(Value::as_array) {
        extract_playlist_items_array(contents, liked, tracks, seen_ids, next_token);
    }
    if next_token.is_none()
        && let Some(conts) = shelf.get("continuations").and_then(Value::as_array)
    {
        for c in conts {
            if let Some(tok) = c
                .pointer("/nextContinuationData/continuation")
                .or_else(|| c.pointer("/nextRadioContinuationData/continuation"))
                .and_then(Value::as_str)
            {
                *next_token = Some(tok.to_string());
                break;
            }
        }
    }
}

fn extract_playlist_items_array(
    items: &[Value],
    liked: &HashSet<String>,
    tracks: &mut Vec<Track>,
    seen_ids: &mut HashSet<String>,
    next_token: &mut Option<String>,
) {
    for item in items {
        // Never descend into nested suggestion shelves inside continuationItems!
        if item.get("musicShelfRenderer").is_some()
            || item.get("musicCarouselShelfRenderer").is_some()
        {
            continue;
        }
        if let Some(mrlir) = item.get("musicResponsiveListItemRenderer") {
            if is_suggestion_add_item(mrlir) {
                continue;
            }
            if let Some(t) = parse_mrlir_track(mrlir, liked)
                && seen_ids.insert(t.id.clone())
            {
                tracks.push(t);
            }
            continue;
        }
        if let Some(pvr) = item.get("playlistVideoRenderer")
            && let Some(t) = parse_playlist_video_renderer(pvr, liked)
            && seen_ids.insert(t.id.clone())
        {
            tracks.push(t);
            continue;
        }
        if next_token.is_none()
            && let Some(cont) = item.get("continuationItemRenderer")
            && let Some(tok) = cont
                .pointer("/continuationEndpoint/continuationCommand/token")
                .or_else(|| cont.pointer("/continuationEndpoint/nextContinuationData/continuation"))
                .and_then(Value::as_str)
        {
            *next_token = Some(tok.to_string());
        }
    }
}

/// 100% iterative stack-based playlist JSON collector (used for `/youtubei/v1/next` radio
/// responses where tracks live inside `playlistPanelRenderer` / `playlistPanelVideoRenderer`).
pub fn collect_playlist_json(
    val: &Value,
    liked: &HashSet<String>,
    tracks: &mut Vec<Track>,
    seen_ids: &mut HashSet<String>,
    next_token: &mut Option<String>,
) {
    let mut stack: Vec<&Value> = Vec::with_capacity(128);
    stack.push(val);

    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if let Some(mrlir) = map.get("musicResponsiveListItemRenderer")
                    && let Some(t) = parse_mrlir_track(mrlir, liked)
                {
                    if seen_ids.insert(t.id.clone()) {
                        tracks.push(t);
                    }
                    continue;
                }
                if let Some(pvr) = map.get("playlistVideoRenderer")
                    && let Some(t) = parse_playlist_video_renderer(pvr, liked)
                {
                    if seen_ids.insert(t.id.clone()) {
                        tracks.push(t);
                    }
                    continue;
                }
                if let Some(ppvr) = map.get("playlistPanelVideoRenderer")
                    && let Some(t) = parse_playlist_panel_video_renderer(ppvr, liked)
                {
                    if seen_ids.insert(t.id.clone()) {
                        tracks.push(t);
                    }
                    continue;
                }
                if next_token.is_none() {
                    if let Some(tok) = map
                        .get("continuationCommand")
                        .and_then(|c| c.get("token"))
                        .and_then(Value::as_str)
                    {
                        *next_token = Some(tok.to_string());
                    } else if let Some(tok) = map
                        .get("nextRadioContinuationData")
                        .and_then(|c| c.get("continuation"))
                        .and_then(Value::as_str)
                    {
                        *next_token = Some(tok.to_string());
                    } else if let Some(tok) = map
                        .get("nextContinuationData")
                        .and_then(|c| c.get("continuation"))
                        .and_then(Value::as_str)
                    {
                        *next_token = Some(tok.to_string());
                    }
                }
                for child in map.values() {
                    if child.is_object() || child.is_array() {
                        stack.push(child);
                    }
                }
            }
            Value::Array(arr) => {
                // Reverse-push so pop() visits array items in exact document order!
                for item in arr.iter().rev() {
                    if item.is_object() || item.is_array() {
                        stack.push(item);
                    }
                }
            }
            _ => {}
        }
    }
}

/// 100% iterative zero-unwrap Artist Page JSON fallback parser (used if `rustypipe::music_artist`
/// ever fails on an unusual artist channel layout).
fn extract_artist_page_from_json(
    artist_id: &str,
    root: &Value,
    liked: &HashSet<String>,
) -> CollectionDetail {
    let mut title = String::new();
    let mut subtitle = String::new();
    let mut description = None;
    let mut artwork_url = String::new();
    let mut tracks: Vec<Track> = Vec::new();
    let mut albums: Vec<AlbumSummary> = Vec::new();
    let mut playlists: Vec<PlaylistSummary> = Vec::new();
    let mut related_artists: Vec<ArtistSummary> = Vec::new();
    let mut seen_tracks: HashSet<String> = HashSet::new();
    let mut seen_albums: HashSet<String> = HashSet::new();
    let mut seen_artists: HashSet<String> = HashSet::new();
    seen_artists.insert(artist_id.to_string());

    let mut stack: Vec<&Value> = Vec::with_capacity(128);
    stack.push(root);

    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if let Some(hdr) = map.get("musicImmersiveHeaderRenderer").or_else(|| map.get("musicVisualHeaderRenderer")) {
                    if title.is_empty()
                        && let Some(t) = extract_text(hdr.get("title"))
                    {
                        title = t;
                    }
                    if description.is_none() {
                        description = extract_text(hdr.get("description"));
                    }
                    if subtitle.is_empty()
                        && let Some(sub) = extract_text(
                            hdr.pointer("/subscriptionButton/subscribeButtonRenderer/subscriberCountText")
                                .or_else(|| hdr.pointer("/subscriptionButton/subscribeButtonRenderer/longSubscriberCountText")),
                        )
                    {
                        subtitle = sub;
                    }
                    if artwork_url.is_empty()
                        && let Some(art) = hdr
                            .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
                            .or_else(|| hdr.pointer("/foregroundThumbnail/musicThumbnailRenderer/thumbnail/thumbnails"))
                            .and_then(best_json_thumbnail)
                    {
                        artwork_url = art;
                    }
                }
                // Never mix an artist's separate "Videos" shelf into `Top Songs` (`tracks`)!
                if let Some(shelf) = map
                    .get("musicShelfRenderer")
                    .or_else(|| map.get("musicCarouselShelfRenderer"))
                {
                    let shelf_title = extract_text(shelf.get("title"))
                        .or_else(|| {
                            extract_text(
                                shelf.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title"),
                            )
                        })
                        .unwrap_or_default()
                        .trim()
                        .to_lowercase();
                    if matches!(
                        shelf_title.as_str(),
                        "videos" | "music videos" | "відео" | "музичні відео" | "видео" | "клипы"
                    ) {
                        continue;
                    }
                }
                if let Some(mrlir) = map.get("musicResponsiveListItemRenderer")
                    && let Some(t) = parse_mrlir_track(mrlir, liked)
                {
                    if seen_tracks.insert(t.id.clone()) {
                        tracks.push(t);
                    }
                    continue;
                }
                if let Some(mtrir) = map.get("musicTwoRowItemRenderer") {
                    let mut tmp_tracks = Vec::new();
                    let mut tmp_albums = Vec::new();
                    let mut tmp_playlists = Vec::new();
                    let mut tmp_artists = Vec::new();
                    parse_mtrir(
                        mtrir,
                        liked,
                        &mut tmp_tracks,
                        &mut tmp_albums,
                        &mut tmp_playlists,
                        &mut tmp_artists,
                    );
                    for a in tmp_albums {
                        if seen_albums.insert(a.id.clone()) {
                            albums.push(a);
                        }
                    }
                    for a in tmp_artists {
                        if seen_artists.insert(a.id.clone()) {
                            related_artists.push(a);
                        }
                    }
                    playlists.extend(tmp_playlists);
                    continue;
                }
                for child in map.values() {
                    if child.is_object() || child.is_array() {
                        stack.push(child);
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr.iter().rev() {
                    if item.is_object() || item.is_array() {
                        stack.push(item);
                    }
                }
            }
            _ => {}
        }
    }

    if subtitle.is_empty() {
        subtitle = "Artist".to_string();
    }

    let tracks = clean_artist_top_songs(tracks);

    CollectionDetail {
        id: artist_id.to_string(),
        kind: "artist".to_string(),
        title,
        subtitle,
        description,
        artwork_url: upgrade_artwork_url(&artwork_url, 1000),
        tracks,
        albums,
        playlists,
        related_artists,
        tracks_playlist_id: None,
        radio_id: None,
        next_continuation: None,
        is_owned: false,
    }
}

fn parse_playlist_video_renderer(pvr: &Value, liked: &HashSet<String>) -> Option<Track> {
    let video_id = pvr.get("videoId").and_then(Value::as_str)?.to_string();
    let raw_title = extract_text(pvr.get("title"))?;
    let raw_artist = extract_text(pvr.get("shortBylineText")).unwrap_or_default();
    let (title, artist) = normalize_track_title_artist(&raw_title, &raw_artist);
    let artist_id = pvr
        .pointer("/shortBylineText/runs/0/navigationEndpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let duration_secs = pvr
        .get("lengthSeconds")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| extract_text(pvr.get("lengthText")).and_then(|s| parse_duration_str(&s)))
        .unwrap_or(0);
    let artwork_url = pvr
        .pointer("/thumbnail/thumbnails")
        .and_then(best_json_thumbnail)
        .unwrap_or_default();
    let set_video_id = pvr
        .get("setVideoId")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    Some(Track {
        is_liked: liked.contains(&video_id),
        id: video_id,
        title,
        artist,
        artist_id,
        album: None,
        album_id: None,
        duration_secs,
        artwork_url,
        ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
        set_video_id,
        bpm: None,
        camelot_key: None,
        gain_db: None,
    })
}

fn parse_playlist_panel_video_renderer(ppvr: &Value, liked: &HashSet<String>) -> Option<Track> {
    let video_id = ppvr.get("videoId").and_then(Value::as_str)?.to_string();
    let title = extract_text(ppvr.get("title"))?;
    let mut artist = String::new();
    let mut artist_id = None;
    let mut album = None;
    let mut album_id = None;

    if let Some(runs) = ppvr.pointer("/longBylineText/runs").and_then(Value::as_array) {
        for run in runs {
            let text = run.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if text.is_empty() || is_media_or_meta_run(text) {
                continue;
            }
            if parse_duration_str(text).is_some() {
                continue;
            }
            let page_type = run
                .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                .and_then(Value::as_str)
                .unwrap_or("");
            let browse_id = run
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            if page_type == "MUSIC_PAGE_TYPE_ALBUM" {
                album = Some(text.to_string());
                album_id = browse_id;
            } else if page_type == "MUSIC_PAGE_TYPE_ARTIST" || artist.is_empty() {
                if !artist.is_empty() {
                    artist.push_str(", ");
                }
                artist.push_str(text);
                if artist_id.is_none() {
                    artist_id = browse_id;
                }
            }
        }
    }
    if artist.is_empty() {
        artist = extract_text(ppvr.get("shortBylineText")).unwrap_or_default();
    }
    let (title, artist) = normalize_track_title_artist(&title, &artist);

    let duration_secs = extract_text(ppvr.get("lengthText"))
        .and_then(|s| parse_duration_str(&s))
        .unwrap_or(0);
    let artwork_url = ppvr
        .pointer("/thumbnail/thumbnails")
        .and_then(best_json_thumbnail)
        .unwrap_or_default();

    Some(Track {
        is_liked: liked.contains(&video_id),
        id: video_id,
        title,
        artist,
        artist_id,
        album,
        album_id,
        duration_secs,
        artwork_url,
        ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
        set_video_id: None,
        bpm: None,
        camelot_key: None,
        gain_db: None,
    })
}

fn map_track(t: TrackItem, liked: &HashSet<String>) -> Track {
    let is_liked = liked.contains(&t.id);
    let raw_artist = join_artists(&t.artists);
    let (title, artist) = normalize_track_title_artist(&t.name, &raw_artist);
    Track {
        id: t.id,
        title,
        artist,
        artist_id: t.artist_id.or_else(|| t.artists.first().and_then(|a| a.id.clone())),
        album: t.album.as_ref().map(|a| a.name.clone()),
        album_id: t.album.as_ref().map(|a| a.id.clone()),
        duration_secs: t.duration.unwrap_or(0),
        artwork_url: best_thumbnail(&t.cover),
        is_liked,
        ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
        set_video_id: None,
        bpm: None,
        camelot_key: None,
        gain_db: None,
    }
}

fn map_album(a: AlbumItem) -> AlbumSummary {
    AlbumSummary {
        id: a.id,
        title: a.name,
        artist: join_artists(&a.artists),
        year: a.year,
        artwork_url: best_thumbnail(&a.cover),
    }
}

fn map_artist(a: ArtistItem) -> ArtistSummary {
    ArtistSummary {
        id: a.id,
        name: a.name,
        subscribers: a.subscriber_count.map(format_subscribers),
        avatar_url: best_thumbnail(&a.avatar),
    }
}

fn map_playlist(p: MusicPlaylistItem) -> PlaylistSummary {
    let subtitle = p
        .channel
        .map(|c| c.name)
        .or_else(|| p.track_count.map(|c| format!("{c} songs")))
        .unwrap_or_else(|| "YouTube Music".to_string());
    PlaylistSummary {
        id: p.id,
        title: p.name,
        subtitle,
        track_count: p.track_count,
        artwork_url: best_thumbnail(&p.thumbnail),
        is_owned: false,
    }
}

fn join_artists(artists: &[rustypipe::model::ArtistId]) -> String {
    let joined = artists
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if joined.is_empty() {
        "Unknown Artist".to_string()
    } else {
        joined
    }
}

/// Unified high-resolution artwork URL upgrader (eliminates blurry 60x60 / 120x120 / hqdefault art):
/// - Google CDN (`lh*.googleusercontent.com`, `yt3.ggpht.com`, `yt3.googleusercontent.com`):
///   rewrites any trailing `=w\d+-h\d+...` or `=s\d+...` parameter to `=w{size}-h{size}-l90-rj`.
/// - YouTube video thumbnails (`i.ytimg.com/vi/<id>/...`, `img.youtube.com/vi/<id>/...`):
///   upgrades `default`/`mqdefault`/`hqdefault`/`sddefault`/`hq720` to `maxresdefault.jpg`
///   (frontend automatically cascades `maxresdefault.jpg` -> `sddefault.jpg` -> `hqdefault.jpg`).
pub fn upgrade_artwork_url(raw_url: &str, size: u32) -> String {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else {
        trimmed.to_string()
    };
    let lower = normalized.to_ascii_lowercase();

    // 1. Google Photos / YouTube Music CDN (`lh3.googleusercontent.com`, `yt3.ggpht.com`, etc.)
    let is_google_cdn = lower.contains(".googleusercontent.com/")
        || lower.contains("yt3.ggpht.com/")
        || lower.contains("lh3.ggpht.com/");
    if is_google_cdn {
        if let Some(slash_idx) = normalized.rfind('/') {
            let tail = &normalized[slash_idx + 1..];
            if let Some(eq_rel) = tail.rfind('=') {
                let params = &tail[eq_rel + 1..];
                let bytes = params.as_bytes();
                let is_size_param = bytes.len() >= 2
                    && matches!(bytes[0], b'w' | b's' | b'h')
                    && bytes[1].is_ascii_digit();
                if is_size_param {
                    let prefix = &normalized[..slash_idx + 1 + eq_rel];
                    return format!("{prefix}=w{size}-h{size}-l90-rj");
                }
            }
        }
        return normalized;
    }

    // 2. YouTube video thumbnails (`i.ytimg.com/vi/<id>/hqdefault.jpg?sqp=...`)
    if let Some(vi_pos) = lower
        .find("ytimg.com/vi/")
        .or_else(|| lower.find("ytimg.com/vi_webp/"))
        .or_else(|| lower.find("youtube.com/vi/"))
    {
        let after_host = &normalized[vi_pos..];
        let seg_start = if after_host.to_ascii_lowercase().contains("/vi_webp/") {
            after_host.find("/vi_webp/").map(|i| i + "/vi_webp/".len())
        } else {
            after_host.find("/vi/").map(|i| i + "/vi/".len())
        };
        if let Some(start) = seg_start {
            let rest = &after_host[start..];
            if let Some((video_id, file_and_q)) = rest.split_once('/')
                && !video_id.is_empty()
            {
                let file = file_and_q
                    .split('?')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(
                    file.as_str(),
                    "default.jpg"
                        | "mqdefault.jpg"
                        | "hqdefault.jpg"
                        | "sddefault.jpg"
                        | "hq720.jpg"
                        | "default.webp"
                        | "mqdefault.webp"
                        | "hqdefault.webp"
                        | "sddefault.webp"
                        | "hq720.webp"
                ) {
                    return format!("https://i.ytimg.com/vi/{video_id}/maxresdefault.jpg");
                }
            }
        }
    }

    normalized
}

/// Compact ~120px URL used solely for ultra-fast ambient RGB extraction (< 10 KB download).
pub fn compact_artwork_url_for_color(raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains(".googleusercontent.com/")
        || lower.contains("yt3.ggpht.com/")
        || lower.contains("lh3.ggpht.com/")
    {
        return upgrade_artwork_url(trimmed, 120);
    }
    if lower.contains("ytimg.com/vi/") && (lower.contains("maxresdefault") || lower.contains("sddefault")) {
        return trimmed
            .replace("maxresdefault.jpg", "hqdefault.jpg")
            .replace("sddefault.jpg", "hqdefault.jpg");
    }
    trimmed.to_string()
}

/// Parses SponsorBlock `/api/skipSegments?category=music_offtopic` JSON payload into clean
/// `TrackSegments { intro_end_secs, outro_start_secs }` for Smart Automix melody-aware blending.
pub fn parse_sponsorblock_segments(
    video_id: &str,
    body: &Value,
    fallback_duration_secs: f64,
) -> TrackSegments {
    let mut intro_start_secs = 0.0f64;
    let mut intro_end_secs = 0.0f64;
    let mut outro_start_secs: Option<f64> = None;

    let Some(items) = body.as_array() else {
        return TrackSegments {
            video_id: video_id.to_string(),
            intro_start_secs: 0.0,
            intro_end_secs: 0.0,
            outro_start_secs: None,
        };
    };

    for item in items {
        let Some(seg) = item.get("segment").and_then(Value::as_array) else {
            continue;
        };
        if seg.len() < 2 {
            continue;
        }
        let Some(start) = seg[0].as_f64().filter(|v| v.is_finite() && *v >= 0.0) else {
            continue;
        };
        let Some(end) = seg[1].as_f64().filter(|v| v.is_finite() && *v > start) else {
            continue;
        };
        let dur = item
            .get("videoDuration")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 10.0)
            .unwrap_or(fallback_duration_secs);

        // Non-music intro: starts near 0s (<= 3.0s) and ends within first 45% (max 90s safety cap).
        if start <= 3.0 && (1.0..=90.0).contains(&end) && (dur <= 0.0 || end < dur * 0.45) {
            if end > intro_end_secs {
                intro_start_secs = start;
                intro_end_secs = end;
            }
        }
        // Non-music outro: starts in second half (>= 55% of duration) and extends near the end.
        else if dur > 25.0
            && start >= dur * 0.55
            && start < dur - 2.0
            && end >= dur - 6.0
        {
            outro_start_secs = Some(match outro_start_secs {
                Some(prev) => prev.min(start),
                None => start,
            });
        }
    }

    TrackSegments {
        video_id: video_id.to_string(),
        intro_start_secs,
        intro_end_secs,
        outro_start_secs,
    }
}

fn best_thumbnail(thumbs: &[Thumbnail]) -> String {
    let raw = thumbs
        .iter()
        .max_by_key(|t| t.width.saturating_mul(t.height))
        .map(|t| t.url.as_str())
        .unwrap_or("");
    upgrade_artwork_url(raw, 600)
}

fn format_subscribers(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M subscribers", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K subscribers", n as f64 / 1_000.0)
    } else {
        format!("{n} subscribers")
    }
}

fn extract_text(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return Some(s.to_string());
    }
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let s: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(Value::as_str))
            .collect();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

fn best_json_thumbnail(v: &Value) -> Option<String> {
    let raw = v
        .as_array()?
        .iter()
        .max_by_key(|t| {
            t.get("width").and_then(Value::as_u64).unwrap_or(0)
                * t.get("height").and_then(Value::as_u64).unwrap_or(0)
        })
        .and_then(|t| t.get("url").and_then(Value::as_str))?;
    let upgraded = upgrade_artwork_url(raw, 600);
    (!upgraded.is_empty()).then_some(upgraded)
}

fn parse_mrlir_track(mrlir: &Value, liked: &HashSet<String>) -> Option<Track> {
    let video_id = mrlir
        .pointer("/playlistItemData/videoId")
        .or_else(|| {
            mrlir.pointer(
                "/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId",
            )
        })
        .or_else(|| {
            mrlir.pointer(
                "/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId",
            )
        })
        .or_else(|| mrlir.pointer("/navigationEndpoint/watchEndpoint/videoId"))
        .or_else(|| {
            mrlir
                .pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs")
                .and_then(Value::as_array)
                .and_then(|runs| {
                    runs.iter()
                        .find_map(|r| r.pointer("/navigationEndpoint/watchEndpoint/videoId"))
                })
        })
        .and_then(Value::as_str)?
        .to_string();

    let cols = mrlir.get("flexColumns")?.as_array()?;
    let title = extract_text(
        cols.first()
            .and_then(|c| c.pointer("/musicResponsiveListItemFlexColumnRenderer/text")),
    )?;
    let subtitle_runs = cols
        .get(1)
        .and_then(|c| c.pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs"))
        .and_then(Value::as_array);

    let mut artist = String::new();
    let mut artist_id = None;
    let mut album = None;
    let mut album_id = None;
    let mut duration_secs = 0u32;

    if let Some(runs) = subtitle_runs {
        for run in runs {
            let text = run.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if text.is_empty() || is_media_or_meta_run(text) {
                continue;
            }
            if let Some(d) = parse_duration_str(text) {
                duration_secs = d;
                continue;
            }
            let page_type = run
                .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                .and_then(Value::as_str)
                .unwrap_or("");
            let browse_id = run
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str)
                .map(ToString::to_string);

            if page_type == "MUSIC_PAGE_TYPE_ALBUM" {
                album = Some(text.to_string());
                album_id = browse_id;
            } else if page_type == "MUSIC_PAGE_TYPE_ARTIST" || artist.is_empty() {
                if !artist.is_empty() {
                    artist.push_str(", ");
                }
                artist.push_str(text);
                if artist_id.is_none() {
                    artist_id = browse_id;
                }
            }
        }
    }

    // Playlist rows put album in flexColumns[2] and duration in fixedColumns[0].
    if album.is_none()
        && let Some(col2) = cols.get(2)
        && let Some(runs) = col2
            .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
            .and_then(Value::as_array)
        && let Some(first) = runs.first()
        && let Some(text) = first.get("text").and_then(Value::as_str)
    {
        let t = text.trim();
        if !t.is_empty() && parse_duration_str(t).is_none() {
            album = Some(t.to_string());
            album_id = first
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str)
                .map(ToString::to_string);
        }
    }

    if duration_secs == 0
        && let Some(fixed) = mrlir.get("fixedColumns").and_then(Value::as_array)
    {
        for col in fixed {
            if let Some(txt) =
                extract_text(col.pointer("/musicResponsiveListItemFixedColumnRenderer/text"))
                && let Some(d) = parse_duration_str(&txt)
            {
                duration_secs = d;
                break;
            }
        }
    }

    let (title, artist) = normalize_track_title_artist(&title, &artist);

    let artwork_url = mrlir
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .and_then(best_json_thumbnail)
        .unwrap_or_default();

    let set_video_id = mrlir
        .pointer("/playlistItemData/playlistSetVideoId")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or_else(|| {
            mrlir
                .pointer("/menu/menuRenderer/items")
                .and_then(Value::as_array)
                .and_then(|items| {
                    items.iter().find_map(|item| {
                        let actions = item
                            .pointer("/menuServiceItemRenderer/serviceEndpoint/playlistEditEndpoint/actions")
                            .and_then(Value::as_array)?;
                        actions.iter().find_map(|act| {
                            if act.get("action").and_then(Value::as_str) == Some("ACTION_REMOVE_VIDEO") {
                                act.get("setVideoId").and_then(Value::as_str).map(ToString::to_string)
                            } else {
                                None
                            }
                        })
                    })
                })
        });

    Some(Track {
        is_liked: liked.contains(&video_id),
        id: video_id,
        title,
        artist,
        artist_id,
        album,
        album_id,
        duration_secs,
        artwork_url,
        ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
        set_video_id,
        bpm: None,
        camelot_key: None,
        gain_db: None,
    })
}

fn parse_mtrir(
    mtrir: &Value,
    liked: &HashSet<String>,
    tracks: &mut Vec<Track>,
    albums: &mut Vec<AlbumSummary>,
    playlists: &mut Vec<PlaylistSummary>,
    artists: &mut Vec<ArtistSummary>,
) {
    let Some(title) = extract_text(mtrir.get("title")) else {
        return;
    };
    let subtitle = extract_text(mtrir.get("subtitle")).unwrap_or_default();
    let artwork_url = mtrir
        .pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails")
        .and_then(best_json_thumbnail)
        .unwrap_or_default();

    let has_browse_nav = mtrir
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)
        .is_some();
    let direct_watch_id = mtrir
        .pointer("/navigationEndpoint/watchEndpoint/videoId")
        .or_else(|| mtrir.pointer("/title/runs/0/navigationEndpoint/watchEndpoint/videoId"))
        .or_else(|| {
            if !has_browse_nav {
                mtrir.pointer(
                    "/thumbnailOverlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId",
                )
            } else {
                None
            }
        })
        .and_then(Value::as_str);

    if let Some(vid) = direct_watch_id {
        let mut parsed_artist = String::new();
        let mut artist_id = None;
        let mut album = None;
        let mut album_id = None;
        if let Some(runs) = mtrir.pointer("/subtitle/runs").and_then(Value::as_array) {
            for run in runs {
                let text = run.get("text").and_then(Value::as_str).unwrap_or("").trim();
                if text.is_empty() || is_media_or_meta_run(text) || parse_duration_str(text).is_some() {
                    continue;
                }
                let pt = run
                    .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let bid = run
                    .pointer("/navigationEndpoint/browseEndpoint/browseId")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                if pt == "MUSIC_PAGE_TYPE_ALBUM" {
                    album = Some(text.to_string());
                    album_id = bid;
                } else if pt == "MUSIC_PAGE_TYPE_ARTIST" || parsed_artist.is_empty() {
                    if !parsed_artist.is_empty() {
                        parsed_artist.push_str(", ");
                    }
                    parsed_artist.push_str(text);
                    if artist_id.is_none() {
                        artist_id = bid;
                    }
                }
            }
        }
        let raw_artist = if parsed_artist.is_empty() {
            subtitle.as_str()
        } else {
            parsed_artist.as_str()
        };
        let (clean_title, clean_artist) = normalize_track_title_artist(&title, raw_artist);
        tracks.push(Track {
            is_liked: liked.contains(vid),
            id: vid.to_string(),
            title: clean_title,
            artist: clean_artist,
            artist_id,
            album,
            album_id,
            duration_secs: 0,
            artwork_url,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        });
        return;
    }

    let Some(browse_id) = mtrir
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)
    else {
        return;
    };
    let page_type = mtrir
        .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
        .and_then(Value::as_str)
        .unwrap_or("");

    if page_type == "MUSIC_PAGE_TYPE_ALBUM" || browse_id.starts_with("MPREb_") {
        albums.push(AlbumSummary {
            id: browse_id.to_string(),
            title,
            artist: subtitle,
            year: None,
            artwork_url,
        });
    } else if page_type == "MUSIC_PAGE_TYPE_ARTIST" || browse_id.starts_with("UC") {
        artists.push(ArtistSummary {
            id: browse_id.to_string(),
            name: title,
            subscribers: (!subtitle.is_empty()).then_some(subtitle),
            avatar_url: artwork_url,
        });
    } else {
        let pl_id = browse_id.strip_prefix("VL").unwrap_or(browse_id).to_string();
        playlists.push(PlaylistSummary {
            id: pl_id,
            title,
            subtitle,
            track_count: None,
            artwork_url,
            is_owned: false,
        });
    }
}

/// Scores an alternate candidate track for Error 101/150 embeddable playback fallback using
/// canonical title & artist similarity, duration closeness (`±30s`), and studio-audio preference.
/// Returns `< 45` for unrelated candidates so mismatched songs are never substituted.
pub fn score_embeddable_candidate(orig: &Track, cand: &Track) -> i32 {
    if cand.id.trim().is_empty() || cand.id == orig.id {
        return -1000;
    }

    let (orig_title_raw, orig_artists, _) =
        extract_query_title_and_artists(&orig.title, &orig.artist);
    let (cand_title_raw, cand_artists, _) =
        extract_query_title_and_artists(&cand.title, &cand.artist);

    let orig_title = normalize_alnum_text(&orig_title_raw);
    let cand_title = normalize_alnum_text(&cand_title_raw);
    if orig_title.is_empty() || cand_title.is_empty() {
        return -1000;
    }

    let mut score: i32 = 0;

    if tracks_are_canonical_duplicates(orig, cand) {
        score += 75;
    } else if cand_title == orig_title {
        score += 55;
    } else if cand_title.contains(&orig_title) || orig_title.contains(&cand_title) {
        score += 38;
    } else {
        // Token overlap fallback for minor punctuation/subtitle variations
        let orig_toks: HashSet<&str> = orig_title_raw
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 2)
            .collect();
        let cand_low = cand_title_raw.to_lowercase();
        if orig_toks.is_empty() {
            return -500;
        }
        let hits = orig_toks
            .iter()
            .filter(|w| cand_low.contains(&w.to_lowercase()))
            .count();
        let ratio = (hits as f32) / (orig_toks.len() as f32);
        if ratio < 0.6 {
            return -200;
        }
        score += (ratio * 42.0).round() as i32;
    }

    // Artist match check
    let orig_a = orig_artists
        .first()
        .map(|s| normalize_alnum_text(s))
        .unwrap_or_default();
    let cand_a_all = normalize_alnum_text(&format!(
        "{} {}",
        cand_artists.join(" "),
        cand.title
    ));
    if !orig_a.is_empty() {
        if cand_a_all.contains(&orig_a) {
            score += 28;
        } else {
            score -= 35;
        }
    }

    // Duration closeness (`±30s` strongly preferred)
    if orig.duration_secs > 15 && cand.duration_secs > 15 {
        let diff = orig.duration_secs.abs_diff(cand.duration_secs);
        if diff <= 6 {
            score += 22;
        } else if diff <= 15 {
            score += 14;
        } else if diff <= 30 {
            score += 6;
        } else if diff <= 60 {
            score -= 22;
        } else {
            score -= 55;
        }
    }

    // Mild preference for official studio audio when original is not a unique edit
    if !track_looks_like_video(cand) {
        score += 8;
    }
    if !track_has_unique_non_studio_edit(&orig.title)
        && track_has_unique_non_studio_edit(&cand.title)
    {
        score -= 25;
    }

    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synced_lrc_timestamps() {
        let lrc = "[00:12.50][01:30.00] Repeated chorus\n[01:05.25] Second line\n[invalid] skip\n[00:02.00] Intro";
        let parsed = parse_lrc(lrc);
        assert_eq!(parsed.len(), 4);
        assert!((parsed[0].time_secs - 2.0).abs() < 0.01);
        assert_eq!(parsed[0].text, "Intro");
        assert!((parsed[1].time_secs - 12.5).abs() < 0.01);
        assert_eq!(parsed[1].text, "Repeated chorus");
        assert!((parsed[2].time_secs - 65.25).abs() < 0.01);
        assert!((parsed[3].time_secs - 90.0).abs() < 0.01);
        assert_eq!(parsed[3].text, "Repeated chorus");

        assert_eq!(
            clean_lyric_title("Line Without a Hook (Official Audio) [Lyrics]"),
            "Line Without a Hook"
        );
        assert_eq!(
            clean_lyric_artist("Ricky Montgomery - Topic"),
            "Ricky Montgomery"
        );
        assert_eq!(
            clean_lyric_artist("Daft Punk, Pharrell Williams"),
            "Daft Punk"
        );
    }

    #[test]
    fn iterative_json_parser_handles_deep_nesting_and_recap_fast_path() {
        assert!(is_recap_or_mix_playlist_id("LRYR4O4MnCnRn7uGZccXbTaaZMrDT3j5gIYWr"));
        assert!(is_recap_or_mix_playlist_id("RDCLAK5uy_kmPRjHDECIcuVwnKsx2Ng7fyNgFKWNJFs"));
        assert!(!is_recap_or_mix_playlist_id("PL1234567890"));
        assert!(!is_recap_or_mix_playlist_id("LM"));

        // Build a 500-level deeply nested JSON payload (well beyond serde_json's 128-level wire cap;
        // naive recursive walkers overflow Windows' 1 MB debug thread stack here!).
        let mut deep = json!({
            "musicResponsiveListItemRenderer": {
                "playlistItemData": { "videoId": "deepVid12345" },
                "flexColumns": [
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Deep Recap Track" }] } } },
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Recap Artist" }] } } }
                ]
            }
        });
        for _ in 0..500 {
            deep = json!({ "nested": [deep] });
        }

        let liked = HashSet::new();
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let mut cont = None;
        collect_playlist_json(&deep, &liked, &mut tracks, &mut seen, &mut cont);

        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "deepVid12345");
        assert_eq!(tracks[0].title, "Deep Recap Track");

        let (title, _, _, _, is_owned) = extract_playlist_header_meta(&deep);
        assert!(title.is_empty());
        assert!(!is_owned);

        // Teardown synthetic 500-level test Value iteratively (serde_json::Value::drop is recursive).
        let mut cur = deep;
        while let Value::Object(mut map) = cur {
            if let Some(Value::Array(mut arr)) = map.remove("nested")
                && let Some(child) = arr.pop()
            {
                cur = child;
            } else {
                break;
            }
        }
    }

    #[test]
    fn extracts_sapisid_and_computes_hash() {
        let cookie = "SID=abc; SAPISID=my_secret_value/xyz; HSID=123";
        assert_eq!(
            extract_cookie_value(cookie, "SAPISID").as_deref(),
            Some("my_secret_value/xyz")
        );
        let auth = compute_sapisidhash("my_secret_value/xyz", YTM_ORIGIN);
        assert!(auth.starts_with("SAPISIDHASH "));
        let parts: Vec<&str> = auth.split_whitespace().collect();
        assert_eq!(parts.len(), 2);
        let (_ts, hex) = parts[1].split_once('_').unwrap();
        assert_eq!(hex.len(), 40);
    }

    #[test]
    fn normalizes_playlist_ids_and_parses_mixed_album_json_with_continuation() {
        assert_eq!(
            normalize_playlist_ids("VLLRYR4O4MnCnRn7uGZccXbTaaZMrDT3j5gIYWr"),
            (
                "LRYR4O4MnCnRn7uGZccXbTaaZMrDT3j5gIYWr".to_string(),
                "VLLRYR4O4MnCnRn7uGZccXbTaaZMrDT3j5gIYWr".to_string()
            )
        );
        assert_eq!(
            normalize_playlist_ids("LRYR4O4MnCnRn7uGZccXbTaaZMrDT3j5gIYWr"),
            (
                "LRYR4O4MnCnRn7uGZccXbTaaZMrDT3j5gIYWr".to_string(),
                "VLLRYR4O4MnCnRn7uGZccXbTaaZMrDT3j5gIYWr".to_string()
            )
        );
        assert_eq!(
            normalize_playlist_ids("LM"),
            ("LM".to_string(), "VLLM".to_string())
        );

        let sample = json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "secondaryContents": {
                        "sectionListRenderer": {
                            "contents": [{
                                "musicPlaylistShelfRenderer": {
                                    "contents": [
                                        {
                                            "musicResponsiveListItemRenderer": {
                                                "playlistItemData": { "videoId": "vidA1111111" },
                                                "flexColumns": [
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Song One" }] } } },
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist Alpha" }] } } },
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Album One" }] } } }
                                                ],
                                                "fixedColumns": [
                                                    { "musicResponsiveListItemFixedColumnRenderer": { "text": { "runs": [{ "text": "3:42" }] } } }
                                                ]
                                            }
                                        },
                                        {
                                            "musicResponsiveListItemRenderer": {
                                                "playlistItemData": { "videoId": "vidB2222222" },
                                                "flexColumns": [
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Song Two" }] } } },
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist Beta" }] } } },
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Different Album" }] } } }
                                                ],
                                                "fixedColumns": [
                                                    { "musicResponsiveListItemFixedColumnRenderer": { "text": { "runs": [{ "text": "4:05" }] } } }
                                                ]
                                            }
                                        },
                                        {
                                            "continuationItemRenderer": {
                                                "continuationEndpoint": {
                                                    "continuationCommand": { "token": "NEXT_PAGE_TOK_123" }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }]
                        }
                    }
                }
            }
        });

        let liked = HashSet::new();
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let mut cont = None;
        collect_playlist_json(&sample, &liked, &mut tracks, &mut seen, &mut cont);

        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, "Song One");
        assert_eq!(tracks[0].artist, "Artist Alpha");
        assert_eq!(tracks[0].album.as_deref(), Some("Album One"));
        assert_eq!(tracks[0].duration_secs, 222);
        assert_eq!(tracks[1].album.as_deref(), Some("Different Album"));
        assert_eq!(tracks[1].duration_secs, 245);
        assert_eq!(cont.as_deref(), Some("NEXT_PAGE_TOK_123"));
    }

    #[test]
    fn upgrades_google_cdn_and_ytimg_artwork_urls() {
        assert_eq!(
            upgrade_artwork_url(
                "https://lh3.googleusercontent.com/abcXYZ123=w60-h60-l90-rj",
                1000
            ),
            "https://lh3.googleusercontent.com/abcXYZ123=w1000-h1000-l90-rj"
        );
        assert_eq!(
            upgrade_artwork_url(
                "https://lh3.googleusercontent.com/abcXYZ123=w120-h120-s-l90-rj",
                360
            ),
            "https://lh3.googleusercontent.com/abcXYZ123=w360-h360-l90-rj"
        );
        assert_eq!(
            upgrade_artwork_url(
                "https://yt3.ggpht.com/artistAvatar=s88-c-k-c0x00ffffff-no-rj",
                1000
            ),
            "https://yt3.ggpht.com/artistAvatar=w1000-h1000-l90-rj"
        );
        assert_eq!(
            upgrade_artwork_url(
                "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg?sqp=-oaymwEbCKgBEF5IVfKriqkDDggBFQAAiEIYAXABwAEG&rs=AOn4CL",
                1000
            ),
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg"
        );
        assert_eq!(
            compact_artwork_url_for_color(
                "https://lh3.googleusercontent.com/abcXYZ123=w1000-h1000-l90-rj"
            ),
            "https://lh3.googleusercontent.com/abcXYZ123=w120-h120-l90-rj"
        );
        assert_eq!(
            compact_artwork_url_for_color(
                "https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg"
            ),
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg"
        );
    }

    #[test]
    fn parses_sponsorblock_music_offtopic_intro_and_outro() {
        let payload = json!([
            { "segment": [0.0, 14.8], "videoDuration": 215.0, "category": "music_offtopic" },
            { "segment": [196.4, 215.0], "videoDuration": 215.0, "category": "music_offtopic" }
        ]);
        let seg = parse_sponsorblock_segments("testVid1234", &payload, 215.0);
        assert!((seg.intro_end_secs - 14.8).abs() < 0.01);
        assert!((seg.outro_start_secs.unwrap() - 196.4).abs() < 0.01);

        // Mid-song non-music or bogus full-video segments must NOT produce false intro/outro.
        let mid_only = json!([
            { "segment": [60.0, 75.0], "videoDuration": 200.0, "category": "music_offtopic" }
        ]);
        let seg2 = parse_sponsorblock_segments("testVid5678", &mid_only, 200.0);
        assert_eq!(seg2.intro_end_secs, 0.0);
        assert!(seg2.outro_start_secs.is_none());
    }

    #[test]
    fn extracts_set_video_id_and_radio_continuation_token() {
        let radio_json = json!({
            "contents": {
                "singleColumnMusicWatchNextResultsRenderer": {
                    "tabbedRenderer": {
                        "watchNextTabbedResultsRenderer": {
                            "tabs": [{
                                "tabRenderer": {
                                    "content": {
                                        "musicQueueRenderer": {
                                            "content": {
                                                "playlistPanelRenderer": {
                                                    "contents": [{
                                                        "playlistPanelVideoRenderer": {
                                                            "videoId": "radVid11111",
                                                            "title": { "runs": [{ "text": "Radio Song" }] },
                                                            "shortBylineText": { "runs": [{ "text": "Radio Artist" }] },
                                                            "lengthText": { "runs": [{ "text": "3:15" }] }
                                                        }
                                                    }],
                                                    "continuations": [{
                                                        "nextRadioContinuationData": {
                                                            "continuation": "RADIO_CONT_TOKEN_999"
                                                        }
                                                    }]
                                                }
                                            }
                                        }
                                    }
                                }
                            }]
                        }
                    }
                }
            }
        });

        let liked = HashSet::new();
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let mut cont = None;
        collect_playlist_json(&radio_json, &liked, &mut tracks, &mut seen, &mut cont);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "radVid11111");
        assert_eq!(cont.as_deref(), Some("RADIO_CONT_TOKEN_999"));

        let owned_pl = json!({
            "header": {
                "musicEditablePlaylistDetailHeaderRenderer": {
                    "header": {
                        "musicResponsiveHeaderRenderer": {
                            "title": { "runs": [{ "text": "My Custom Mix" }] }
                        }
                    }
                }
            },
            "musicResponsiveListItemRenderer": {
                "playlistItemData": {
                    "videoId": "ownVid22222",
                    "playlistSetVideoId": "SET_VID_ABC123"
                },
                "flexColumns": [
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Custom Song" }] } } },
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist" }] } } }
                ]
            }
        });
        let (title, _, _, _, is_owned) = extract_playlist_header_meta(&owned_pl);
        assert_eq!(title, "My Custom Mix");
        assert!(is_owned);

        let mut own_tracks = Vec::new();
        let mut own_seen = HashSet::new();
        let mut own_cont = None;
        collect_playlist_json(&owned_pl, &liked, &mut own_tracks, &mut own_seen, &mut own_cont);
        assert_eq!(own_tracks.len(), 1);
        assert_eq!(own_tracks[0].set_video_id.as_deref(), Some("SET_VID_ABC123"));
    }

    #[test]
    fn strict_playlist_shelf_ignores_suggestions_shelf_and_outer_continuations() {
        // Mimics a newly created 1-track user playlist where YouTube appends an 8-track
        // "Suggestions" musicShelfRenderer + an outer sectionListRenderer continuation token!
        let browse = json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "secondaryContents": {
                        "sectionListRenderer": {
                            "contents": [
                                {
                                    "musicPlaylistShelfRenderer": {
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "playlistItemData": {
                                                    "videoId": "realTrack001",
                                                    "playlistSetVideoId": "SET_REAL_1"
                                                },
                                                "flexColumns": [
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Only Real Song" }] } } },
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Real Artist" }] } } }
                                                ]
                                            }
                                        }]
                                    }
                                },
                                {
                                    "musicShelfRenderer": {
                                        "title": { "runs": [{ "text": "Suggestions" }] },
                                        "contents": [
                                            {
                                                "musicResponsiveListItemRenderer": {
                                                    "playlistItemData": { "videoId": "sugTrack001" },
                                                    "flexColumns": [
                                                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Suggested One" }] } } },
                                                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Suggested Artist" }] } } }
                                                    ]
                                                }
                                            },
                                            {
                                                "musicResponsiveListItemRenderer": {
                                                    "playlistItemData": { "videoId": "sugTrack002" },
                                                    "flexColumns": [
                                                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Suggested Two" }] } } },
                                                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Suggested Artist" }] } } }
                                                    ]
                                                }
                                            }
                                        ]
                                    }
                                },
                                {
                                    "continuationItemRenderer": {
                                        "continuationEndpoint": {
                                            "continuationCommand": { "token": "SUGGESTIONS_SHELF_TOKEN_DO_NOT_FETCH" }
                                        }
                                    }
                                }
                            ]
                        }
                    }
                }
            }
        });

        let liked = HashSet::new();
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let mut next_tok = None;
        collect_playlist_shelf_strict(&browse, &liked, &mut tracks, &mut seen, &mut next_tok, false);

        assert_eq!(tracks.len(), 1, "Must keep EXACTLY 1 playlist track and 0 suggestions");
        assert_eq!(tracks[0].id, "realTrack001");
        assert!(
            next_tok.is_none(),
            "Outer sectionListRenderer suggestions continuation token must be ignored!"
        );
    }

    #[test]
    fn sanitizes_media_prefix_and_deduplicates_radio_preferring_official_square_art() {
        assert_eq!(
            sanitize_artist_name("Song • League of Legends, 2WEI & Edda Hayes"),
            "League of Legends, 2WEI & Edda Hayes"
        );
        assert_eq!(
            extract_clean_artists("Song • League of Legends, 2WEI & Edda Hayes"),
            vec![
                "League of Legends".to_string(),
                "2WEI".to_string(),
                "Edda Hayes".to_string()
            ]
        );

        let video_reupload = Track {
            id: "vidMyDemons1".to_string(),
            title: "My Demons - STARSET (Official Lyric Video)".to_string(),
            artist: "STARSET".to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 237,
            artwork_url: "https://i.ytimg.com/vi/vidMyDemons1/maxresdefault.jpg".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let official_audio = Track {
            id: "audMyDemons2".to_string(),
            title: "My Demons".to_string(),
            artist: "STARSET".to_string(),
            artist_id: Some("UC123".to_string()),
            album: Some("Transmissions".to_string()),
            album_id: Some("MPREb_123".to_string()),
            duration_secs: 288,
            artwork_url: "https://lh3.googleusercontent.com/squareArt=w600-h600-l90-rj".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let air_official = Track {
            id: "audAir1".to_string(),
            title: "In the Air Tonight".to_string(),
            artist: "Matt Macleod".to_string(),
            artist_id: Some("UC456".to_string()),
            album: Some("Covers".to_string()),
            album_id: None,
            duration_secs: 263,
            artwork_url: "https://lh3.googleusercontent.com/airArt=w600-h600-l90-rj".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let air_dup = Track {
            id: "vidAir2".to_string(),
            title: "In the Air Tonight - Matt Macleod".to_string(),
            artist: "Matt Macleod".to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 261,
            artwork_url: "https://i.ytimg.com/vi/vidAir2/maxresdefault.jpg".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
        ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        let deduped = deduplicate_tracks_prefer_official(vec![
            video_reupload,
            official_audio.clone(),
            air_official.clone(),
            air_dup,
        ]);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].id, official_audio.id, "Must upgrade video reupload to official square-art audio");
        assert_eq!(deduped[1].id, air_official.id);
    }

    #[test]
    fn scores_multi_artist_lrclib_and_deezer_features() {
        let candidates = vec![
            json!({
                "trackName": "Warriors",
                "artistName": "Imagine Dragons",
                "duration": 170.0,
                "syncedLyrics": "[00:10.00] Line 1\n[00:20.00] Line 2\n[00:30.00] Line 3"
            }),
            json!({
                "trackName": "Warriors",
                "artistName": "2WEI & Edda Hayes",
                "duration": 212.0,
                "syncedLyrics": "[00:12.00] As a child\n[00:24.00] You would wait\n[00:36.00] Here we are"
            }),
        ];
        let artists = extract_clean_artists("Song • League of Legends, 2WEI & Edda Hayes");
        let (lines, _) = pick_best_lrclib_synced(&candidates, "Warriors", &artists, 214.0)
            .expect("Must match 2WEI & Edda Hayes synced lyrics");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "As a child");

        let deezer_search = json!({
            "data": [
                { "id": 111, "title_short": "Warriors", "duration": 213, "artist": { "name": "2WEI" } },
                { "id": 222, "title_short": "Warriors", "duration": 170, "artist": { "name": "Other" } }
            ]
        });
        assert_eq!(
            pick_best_deezer_track_id(&deezer_search, "Warriors", &artists, 214),
            Some(111)
        );
        let feat = parse_deezer_track_features("vid123", &json!({ "bpm": 124.0, "gain": -8.4 }));
        assert!((feat.bpm - 124.0).abs() < 0.01);
        assert!((feat.gain_db.unwrap() - (-8.4)).abs() < 0.01);
    }

    #[test]
    fn parses_os_locale_into_hl_gl_cleanly() {
        assert_eq!(parse_locale_hl_gl("en-US"), ("en".into(), "US".into()));
        assert_eq!(parse_locale_hl_gl("uk-UA"), ("uk".into(), "UA".into()));
        assert_eq!(parse_locale_hl_gl("en_GB.UTF-8"), ("en".into(), "GB".into()));
        assert_eq!(parse_locale_hl_gl("de_DE.UTF-8@euro"), ("de".into(), "DE".into()));
        assert_eq!(parse_locale_hl_gl("zh-Hant-TW"), ("zh".into(), "TW".into()));
        assert_eq!(parse_locale_hl_gl(""), ("en".into(), "US".into()));
    }

    #[test]
    fn strips_ukrainian_localized_media_prefixes_and_deduplicates_official_hd_video() {
        // Core regression test: Ukrainian locale returns "Пісня, TLC" + "No Scrubs (Official HD Video)"
        assert_eq!(sanitize_artist_name("Пісня, TLC"), "TLC");
        assert_eq!(sanitize_artist_name("Відео • TLC • 3:34"), "TLC");
        assert_eq!(sanitize_artist_name("Песня, Кино"), "Кино");
        assert_eq!(sanitize_artist_name("Utwór • Dawid Podsiadło"), "Dawid Podsiadło");
        assert_eq!(sanitize_artist_name("Chanson - Daft Punk"), "Daft Punk");
        assert_eq!(sanitize_artist_name("Canción, Shakira"), "Shakira");
        assert_eq!(sanitize_artist_name("Трек • Океан Ельзи • 1,2 млн переглядів"), "Океан Ельзи");

        assert_eq!(clean_lyric_title("No Scrubs (Official HD Video)"), "No Scrubs");
        assert_eq!(clean_lyric_title("No Scrubs (Official 4K Video) [Explicit]"), "No Scrubs");
        assert_eq!(clean_lyric_title("No Scrubs (HD Video) (Clean)"), "No Scrubs");
        assert_eq!(clean_lyric_title("No Scrubs (Visualizer) [Official Video]"), "No Scrubs");
        // Ensure legitimate words containing "hd" substring (like Birthday) are NOT stripped!
        assert_eq!(clean_lyric_title("Song (Birthday)"), "Song (Birthday)");

        let official_audio = Track {
            id: "audNoScrubs1".to_string(),
            title: "No Scrubs".to_string(),
            artist: "Пісня, TLC".to_string(),
            artist_id: Some("UC_TLC".to_string()),
            album: Some("FanMail".to_string()),
            album_id: Some("MPREb_TLC".to_string()),
            duration_secs: 214,
            artwork_url: "https://lh3.googleusercontent.com/tlcFanMail=w600-h600-l90-rj".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let music_video = Track {
            id: "vidNoScrubs2".to_string(),
            title: "No Scrubs (Official HD Video)".to_string(),
            artist: "TLC".to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 274,
            artwork_url: "https://i.ytimg.com/vi/vidNoScrubs2/maxresdefault.jpg".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        assert!(
            tracks_are_canonical_duplicates(&official_audio, &music_video),
            "No Scrubs (Пісня, TLC) and No Scrubs (Official HD Video) (TLC) must deduplicate"
        );
        let deduped = deduplicate_tracks_prefer_official(vec![music_video, official_audio.clone()]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].id, official_audio.id);
        assert_eq!(deduped[0].artist, "TLC");
        assert_eq!(deduped[0].title, "No Scrubs");
    }

    #[test]
    fn converts_musical_keys_to_camelot_and_evaluates_harmonic_compatibility() {
        assert_eq!(key_scale_to_camelot("C#", "minor").as_deref(), Some("12A"));
        assert_eq!(key_scale_to_camelot("Db", "minor").as_deref(), Some("12A"));
        assert_eq!(key_scale_to_camelot("C", "major").as_deref(), Some("8B"));
        assert_eq!(key_scale_to_camelot("A", "minor").as_deref(), Some("8A"));
        assert_eq!(key_scale_to_camelot("E", "major").as_deref(), Some("12B"));

        assert_eq!(camelot_compatibility(Some("12A"), Some("12A")).0, "exact");
        assert_eq!(camelot_compatibility(Some("12A"), Some("11A")).0, "adjacent");
        assert_eq!(camelot_compatibility(Some("12A"), Some("1A")).0, "adjacent");
        assert_eq!(camelot_compatibility(Some("12A"), Some("12B")).0, "relative");
        assert_eq!(camelot_compatibility(Some("12A"), Some("6B")).0, "none");

        let ab_sample = json!({
            "54a3c21c-5395-44a2-b90b-b7fab8095c20": {
                "0": {
                    "tonal": { "key_key": "C#", "key_scale": "minor" },
                    "rhythm": { "bpm": 134.994 }
                }
            }
        });
        let (k, b) = parse_acousticbrainz_low_level(&ab_sample);
        assert_eq!(k.as_deref(), Some("12A"));
        assert!((b.unwrap() - 134.994).abs() < 0.01);
    }

    #[test]
    fn clusters_liked_songs_and_history_into_tailored_daily_genre_mixes() {
        let mk = |id: &str, title: &str, artist: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 200,
            artwork_url: "https://lh3.googleusercontent.com/art=w600-h600-l90-rj".to_string(),
            is_liked: true,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let seeds = vec![
            mk("r1", "Faint", "Linkin Park"),
            mk("r2", "My Demons", "STARSET"),
            mk("r3", "Diary of Jane", "Breaking Benjamin"),
            mk("m1", "Warriors", "2WEI & Edda Hayes"),
            mk("m2", "Time", "Hans Zimmer"),
            mk("e1", "Instant Crush", "Daft Punk"),
            mk("e2", "Nightcall", "Kavinsky"),
            mk("h1", "Take What You Want", "Post Malone"),
            mk("h2", "Lose Yourself", "Eminem"),
        ];
        let clusters = build_taste_daily_clusters(&seeds, "2026-11-24");
        assert!(
            (3..=5).contains(&clusters.len()),
            "Expected 3-5 tailored Daily Mixes, got {}",
            clusters.len()
        );
        assert!(clusters.iter().any(|c| c.title.contains("Alternative Rock")));
        assert!(clusters.iter().any(|c| c.title.contains("Metal & Cinematic")));
        assert!(clusters.iter().any(|c| c.title.contains("Electronic & Synth")));
    }

    #[test]
    fn sanitizes_video_artist_splits_dash_title_and_deduplicates_audio_video() {
        assert_eq!(sanitize_artist_name("Video"), "");
        assert_eq!(sanitize_artist_name("Відео"), "");
        assert_eq!(sanitize_artist_name("Song"), "");
        assert_eq!(sanitize_artist_name("Пісня"), "");
        assert_eq!(sanitize_artist_name("Video · Post Malone"), "Post Malone");

        let (t1, a1) = normalize_track_title_artist(
            "Post Malone - Take What You Want (Audio) ft. Ozzy Osbourne, Travis Scott",
            "Video",
        );
        assert_eq!(a1, "Post Malone");
        assert!(t1.starts_with("Take What You Want"));

        assert_eq!(
            clean_lyric_title("Take What You Want (Audio) ft. Ozzy Osbourne"),
            "Take What You Want"
        );
        assert_eq!(
            clean_lyric_title("Take What You Want (за участю Ozzy Osbourne)"),
            "Take What You Want"
        );

        let official = Track {
            id: "off_twyw".to_string(),
            title: "Take What You Want".to_string(),
            artist: "Post Malone".to_string(),
            artist_id: Some("UCpost".to_string()),
            album: Some("Hollywood's Bleeding".to_string()),
            album_id: Some("MPREb_hb".to_string()),
            duration_secs: 229,
            artwork_url: "https://lh3.googleusercontent.com/sq=w600-h600-l90-rj".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let leaked_video = Track {
            id: "vid_twyw".to_string(),
            title: "Post Malone - Take What You Want (Audio) ft. Ozzy Osbourne, Travis Scott"
                .to_string(),
            artist: "Video".to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 230,
            artwork_url: "https://i.ytimg.com/vi/vid_twyw/hqdefault.jpg".to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        assert!(tracks_are_canonical_duplicates(&official, &leaked_video));
        let deduped = deduplicate_tracks_prefer_official(vec![leaked_video, official]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].id, "off_twyw");
    }

    #[test]
    fn cleans_dirty_reupload_titles_and_channels_for_bpm_and_key_lookups() {
        assert_eq!(sanitize_artist_name("Tune Town ♡, 5.6M views"), "Tune Town");
        assert_eq!(sanitize_artist_name("Night Vibes ★ • 1.2M views"), "Night Vibes");
        assert_eq!(sanitize_artist_name("Rammstein, 12 млн переглядів"), "Rammstein");

        let (title, artists, speed_mod) = extract_query_title_and_artists(
            "Rammstein - Sonne [SLOWED] Best Part",
            "Tune Town ♡, 5.6M views",
        );
        assert_eq!(title, "Sonne");
        assert_eq!(artists, vec!["Rammstein".to_string()]);
        assert!(speed_mod);

        let (t2, a2, speed_mod2) = extract_query_title_and_artists(
            "Linkin Park - Faint (Official HD Video)",
            "Linkin Park - Topic",
        );
        assert_eq!(t2, "Faint");
        assert_eq!(a2, vec!["Linkin Park".to_string()]);
        assert!(!speed_mod2);

        let (t3, a3, speed_mod3) = extract_query_title_and_artists(
            "Post Malone - Take What You Want (Slowed + Reverb) 4K",
            "Aesthetic Edits ♪, 940K views",
        );
        assert_eq!(t3, "Take What You Want");
        assert_eq!(a3, vec!["Post Malone".to_string()]);
        assert!(speed_mod3);
    }

    #[test]
    fn filters_home_recap_shelves_and_cards_while_keeping_normal_shelves() {
        assert!(is_recap_playlist_id("LRYR4O4MnCnRn7uGZccXbTaaZMrDT3j5gIYWr"));
        assert!(is_recap_text("Your 2025 Recap"));
        assert!(is_recap_text("Ваші підсумки осені"));
        assert!(is_recap_text("Підсумки року"));
        assert!(!is_recap_text("Daily Mix 1"));
        assert!(!is_recap_text("My Supermix"));

        let mk_pl = |id: &str, title: &str, sub: &str| PlaylistSummary {
            id: id.to_string(),
            title: title.to_string(),
            subtitle: sub.to_string(),
            track_count: Some(40),
            artwork_url: String::new(),
            is_owned: false,
        };

        let shelves = vec![
            HomeShelf {
                title: "Your Recap".to_string(),
                kind: "playlists".to_string(),
                tracks: vec![],
                albums: vec![],
                playlists: vec![mk_pl("LRYR_autumn", "Autumn Recap", "Your top songs")],
                artists: vec![],
            },
            HomeShelf {
                title: "Ваші підсумки".to_string(),
                kind: "playlists".to_string(),
                tracks: vec![],
                albums: vec![],
                playlists: vec![mk_pl("PL_recap_ua", "Підсумки 2025", "YouTube Music")],
                artists: vec![],
            },
            HomeShelf {
                title: "Mixed for you".to_string(),
                kind: "playlists".to_string(),
                tracks: vec![],
                albums: vec![],
                playlists: vec![
                    mk_pl("LRYR_sneaky", "2025 Recap", "Recap playlist"),
                    mk_pl("RDTMAK5uy_mix1", "My Mix 1", "Linkin Park, STARSET"),
                ],
                artists: vec![],
            },
        ];

        let filtered = filter_home_recap_shelves(shelves);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Mixed for you");
        assert_eq!(filtered[0].playlists.len(), 1);
        assert_eq!(filtered[0].playlists[0].id, "RDTMAK5uy_mix1");
    }

    #[test]
    fn filters_system_liked_music_playlists_across_ids_and_locales() {
        assert!(is_system_liked_playlist("LM", "Liked Music"));
        assert!(is_system_liked_playlist("VLLM", "Anything"));
        assert!(is_system_liked_playlist("VL_LM", "Anything"));
        assert!(is_system_liked_playlist("LL", "Liked Videos"));
        assert!(is_system_liked_playlist("PL_custom", "Вподобана музика"));
        assert!(is_system_liked_playlist("PL_custom", "Понравившиеся"));
        assert!(!is_system_liked_playlist("PL_12345", "Late Night Drive"));
        assert!(!is_system_liked_playlist("LRYR_2025", "2025 Recap"));
    }

    #[test]
    fn resolves_remake_remix_glued_artists_romanized_cyrillic_and_auto_sync() {
        // 1. Glued artist + Remake + prod. tag
        let (t1, a1, sm1) = extract_query_title_and_artists(
            "PostMalone - Better Now Remake (prod.HighPrixx)",
            "HighPrixx",
        );
        assert_eq!(t1, "Better Now");
        assert_eq!(a1, vec!["PostMalone".to_string()]);
        assert!(!sm1);

        // compact_alnum matches "PostMalone" against LRCLIB's "Post Malone" within tight ±4s match!
        let pm_cands = vec![json!({
            "trackName": "Better Now",
            "artistName": "Post Malone",
            "duration": 231.0,
            "syncedLyrics": "[00:08.00] You probably think that you are better now\n[00:13.00] Better now\n[00:18.00] You only say that 'cause I'm not around"
        })];
        let (pm_lines, _) = pick_best_lrclib_synced(&pm_cands, &t1, &a1, 234.0)
            .expect("Must match PostMalone -> Post Malone within tight ±4s duration tolerance");
        assert_eq!(pm_lines.len(), 3);
        // Reject out-of-sync 38s MV intro diff (> 10s / > 12%)!
        assert!(pick_best_lrclib_synced(&pm_cands, &t1, &a1, 269.0).is_none());

        // 2. Remix & bare-title bracket stripping
        assert_eq!(
            clean_lyric_title("Sky Is Over (Fawk Yeah Remix)"),
            "Sky Is Over"
        );
        assert_eq!(
            strip_all_brackets("Sky Is Over (Custom Fan Edition) [2024]"),
            "Sky Is Over"
        );

        // 3. Romanized Latin -> Cyrillic transliteration ("ONA - ONO" -> "ОНА - ОНО")
        assert_eq!(transliterate_latin_to_cyrillic("ONA - ONO"), "ОНА - ОНО");

        // Stage 2C lyric-verified overlap match
        let cyr_body = "Она смотрит на меня в темноте\nНочь укрывает город тишиной\nМы остаёмся здесь вдвоём";
        let stage2c_cands = vec![json!({
            "trackName": "ОНА - ОНО",
            "artistName": "Artist",
            "duration": 188.0,
            "syncedLyrics": "[00:10.00] Она смотрит на меня в темноте\n[00:18.00] Ночь укрывает город тишиной\n[00:26.00] Мы остаёмся здесь вдвоём"
        })];
        let (rec_lines, _) = pick_best_lrclib_by_lyric_overlap(&stage2c_cands, cyr_body, 190.0)
            .expect("Stage 2C must verify matching Cyrillic lyrics by token overlap");
        assert_eq!(rec_lines.len(), 3);

        // 4. Auto-Synced monotonic synthesis with stanza pauses & SponsorBlock span
        let plain = "[Verse 1]\nFirst line of verse one\nSecond line of verse one\n\n[Chorus]\nBig chorus line right here\nAnother chorus line here";
        let seg = TrackSegments {
            video_id: "vidAuto".to_string(),
            intro_start_secs: 0.0,
            intro_end_secs: 12.0,
            outro_start_secs: Some(180.0),
        };
        let est = synthesize_estimated_synced_lyrics(plain, 200, Some(&seg), None);
        assert_eq!(est.len(), 4);
        assert!((est[0].time_secs - 12.0).abs() < 0.01);
        for pair in est.windows(2) {
            assert!(
                pair[1].time_secs > pair[0].time_secs,
                "Timestamps must be strictly monotonic"
            );
        }
        // Gap across blank-line stanza break (line 1 -> line 2) must exceed intra-stanza gap (line 0 -> line 1)!
        let intra_gap = est[1].time_secs - est[0].time_secs;
        let stanza_gap = est[2].time_secs - est[1].time_secs;
        assert!(
            stanza_gap > intra_gap,
            "Stanza pause ({stanza_gap:.2}s) must exceed intra-stanza gap ({intra_gap:.2}s)"
        );
        assert!(est.last().unwrap().time_secs < 180.0);

        // Without SponsorBlock intro, default start uses realistic clamp(dur * 0.075, 6.5, 15.0)
        // for normal verses and clamp(dur * 0.055, 4.5, 12.0) when line 0 is a short ad-lib.
        let est_default = synthesize_estimated_synced_lyrics(plain, 200, None, None);
        assert!((est_default[0].time_secs - 15.0).abs() < 0.01);
        let est_short = synthesize_estimated_synced_lyrics(plain, 60, None, None);
        assert!((est_short[0].time_secs - 6.5).abs() < 0.01);
        let adlib_plain = "Йов йов йов\nЦе довгий реп рядок з багатьма голосними і складами на весь такт";
        let est_adlib = synthesize_estimated_synced_lyrics(adlib_plain, 200, None, None);
        assert!((est_adlib[0].time_secs - 11.0).abs() < 0.01);
    }

    #[test]
    fn parses_ytm_timed_lyrics_data_and_json3_word_captions() {
        // 1. Official YouTube Music InnerTube `timedLyricsData`
        let browse = json!({
            "contents": {
                "elementRenderer": {
                    "newElement": {
                        "type": {
                            "componentType": {
                                "model": {
                                    "timedLyricsModel": {
                                        "lyricsData": {
                                            "sourceMessage": "Source: Musixmatch",
                                            "timedLyricsData": [
                                                { "lyricLine": "♪", "cueRange": { "startTimeMilliseconds": "1000" } },
                                                { "lyricLine": "First official synced line", "cueRange": { "startTimeMilliseconds": "12450", "endTimeMilliseconds": "16000" } },
                                                { "lyricLine": "Second official synced line", "cueRange": { "startTimeMilliseconds": "16200", "endTimeMilliseconds": "20100" } },
                                                { "lyricLine": "Third official synced line", "cueRange": { "startTimeMilliseconds": "20400", "endTimeMilliseconds": "24000" } }
                                            ]
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
        let (timed, footer) = parse_ytm_timed_lyrics(&browse);
        assert_eq!(timed.len(), 3, "Music note-only cue must be skipped");
        assert!((timed[0].time_secs - 12.45).abs() < 0.001);
        assert_eq!(timed[0].text, "First official synced line");
        assert_eq!(footer, "Source: Musixmatch");

        // 2. YouTube Timed Captions `fmt=json3` with per-word `tOffsetMs`
        let json3 = json!({
            "events": [
                { "tStartMs": 500, "segs": [{ "utf8": "[Music]" }] },
                {
                    "tStartMs": 14000,
                    "dDurationMs": 3200,
                    "segs": [
                        { "utf8": "Hello" },
                        { "utf8": " darkness", "tOffsetMs": 600 },
                        { "utf8": " my", "tOffsetMs": 1400 },
                        { "utf8": " friend", "tOffsetMs": 1900 }
                    ]
                },
                {
                    "tStartMs": 18000,
                    "dDurationMs": 2800,
                    "segs": [
                        { "utf8": "♪ Second line here ♪" }
                    ]
                }
            ]
        });
        let cap_lines = parse_yt_json3_captions(&json3);
        assert_eq!(cap_lines.len(), 2, "[Music] cue must be filtered out");
        assert_eq!(cap_lines[0].text, "Hello darkness my friend");
        assert_eq!(cap_lines[0].words.len(), 4);
        assert!((cap_lines[0].words[0].time_secs - 14.0).abs() < 0.001);
        assert!((cap_lines[0].words[1].time_secs - 14.6).abs() < 0.001);
        assert!((cap_lines[0].words[3].time_secs - 15.9).abs() < 0.001);
        assert_eq!(cap_lines[1].text, "Second line here");
        assert!(cap_lines[1].words.is_empty(), "Single-segment line has no word offsets");
    }

    #[test]
    fn phonetic_word_weighting_and_auto_timed_short_adlib_pacing() {
        // Vowels (Latin & Cyrillic/Ukrainian) weigh 1.5x, consonants 0.5x, punctuation adds pause!
        let w_vowel_heavy = phonetic_word_weight("beautiful"); // 5 vowels * 1.5 + 4 cons * 0.5 = 9.5
        let w_short = phonetic_word_weight("it"); // 1 vowel * 1.5 + 1 cons * 0.5 = 2.0
        assert!((w_vowel_heavy - 9.5).abs() < 0.01);
        assert!((w_short - 2.0).abs() < 0.01);
        assert!(phonetic_word_weight("stop.") > phonetic_word_weight("stop,"));
        assert!(phonetic_word_weight("stop,") > phonetic_word_weight("stop"));

        // Ukrainian/Cyrillic vowel counting (`ї`, `є`, `і`, `а`, `о`, `у`)
        assert!(phonetic_word_weight("Україна") > phonetic_word_weight("кіт"));

        // Short ad-lib ("Йов" / "Мазафака") must allocate much less time than a long lyrical bar!
        let rap = "Йов\nМазафака\nЦе довгий і швидкий рядок з купою слів та голосних щоб перевірити реальний темп вокалу\nЩе один повний рядок тексту для завершення";
        let est = synthesize_estimated_synced_lyrics(rap, 120, None, None);
        assert_eq!(est.len(), 4);
        let dur_adlib = est[1].time_secs - est[0].time_secs;
        let dur_long_bar = est[3].time_secs - est[2].time_secs;
        assert!(
            dur_long_bar > dur_adlib * 3.0,
            "Long lyrical bar ({dur_long_bar:.2}s) must take >3x longer than 1-word ad-lib ({dur_adlib:.2}s)"
        );

        // Structural section headers & repeat markers MUST receive strictly 0.0 vocal weight!
        for tag in [
            "[Verse 1]",
            "[Chorus]",
            "[Pre-Chorus]",
            "[Куплет 1]",
            "[Приспів]",
            "[Приспів x2]",
            "[Брідж]",
            "[Тарас Тополя:]",
            "(x2)",
            "(x3)",
        ] {
            assert!(is_lyric_section_header(tag), "{tag} must be detected as a section header");
            assert_eq!(
                phonetic_line_weight(tag),
                0.0,
                "{tag} must receive strictly 0.0 vocal singing weight"
            );
        }
        // Inline `(x2)` / `[tag]` inside a sung line must NOT inflate its phonetic weight!
        assert!(
            (phonetic_line_weight("Співай зі мною (x2)") - phonetic_line_weight("Співай зі мною"))
                .abs()
                < 0.001
        );
        // `synthesize_estimated_synced_lyrics` must skip section headers cleanly (0s vocal allocation)
        let tagged_song = "[Інтро]\n[Тарас Тополя:]\nПерший рядок пісні тут\n(x2)\n[Приспів x2]\nДругий рядок приспіву тут";
        let est_tagged = synthesize_estimated_synced_lyrics(tagged_song, 150, None, None);
        assert_eq!(est_tagged.len(), 2, "Only the 2 sung lines should enter the timed lyric list");
        assert_eq!(est_tagged[0].text, "Перший рядок пісні тут");
        assert_eq!(est_tagged[1].text, "Другий рядок приспіву тут");
    }

    #[test]
    fn parses_enhanced_lrc_word_tags_duplicates_and_export_import_formats() {
        // 1. Enhanced LRC inline `<mm:ss.xx>` word-by-word parsing
        let elrc = "[00:12.50]<00:12.50>Summer <00:13.05>after <00:13.45>high <00:13.90>school\n[00:16.00]Standard line";
        let lines = parse_lrc(elrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Summer after high school");
        assert_eq!(lines[0].words.len(), 4);
        assert_eq!(lines[0].words[0].text, "Summer");
        assert!((lines[0].words[1].time_secs - 13.05).abs() < 0.01);
        assert_eq!(lines[0].words[3].text, "school");
        assert!(lines[1].words.is_empty());

        // 2. Duplicate detector groups exact videoId AND canonical Audio + Official Video pairs
        let mk = |id: &str, title: &str, artist: &str, art: &str, svid: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: Some("UC1".to_string()),
            album: (!art.contains("ytimg")).then(|| "Album".to_string()),
            album_id: None,
            duration_secs: 220,
            artwork_url: art.to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: Some(svid.to_string()),
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let off = mk(
            "dQw4w9WgXcQ",
            "The One That Got Away",
            "Katy Perry",
            "https://lh3.googleusercontent.com/sq=w600-h600-l90-rj",
            "S1",
        );
        let mv = mk(
            "Ahha3Cqe_fk",
            "The One That Got Away (Official Music Video)",
            "Katy Perry",
            "https://i.ytimg.com/vi/Ahha3Cqe_fk/maxresdefault.jpg",
            "S2",
        );
        let uniq_t = mk(
            "abc12345678",
            "Unrelated Song",
            "Other Artist",
            "https://lh3.googleusercontent.com/other=w600-h600-l90-rj",
            "S3",
        );
        let dups = detect_playlist_duplicates(&[mv.clone(), off.clone(), uniq_t.clone()]);
        assert_eq!(dups.len(), 1);
        assert_eq!(dups[0].keep.id, off.id);
        assert_eq!(dups[0].duplicates.len(), 1);
        assert_eq!(dups[0].duplicates[0].id, mv.id);
        assert_eq!(dups[0].duplicates[0].set_video_id.as_deref(), Some("S2"));

        // 3. Export & Import round-trip across JSON, CSV (with commas/quotes), and M3U8
        let mut comma_t = uniq_t.clone();
        comma_t.title = "Hello, \"World\"".to_string();
        let sample_tracks = vec![off.clone(), comma_t];

        let (json_str, ext_j) = format_playlist_export("My Mix", &sample_tracks, "json").unwrap();
        assert_eq!(ext_j, "json");
        let parsed_j = parse_import_playlist_entries("json", &json_str);
        assert_eq!(parsed_j.len(), 2);
        assert_eq!(parsed_j[0].video_id.as_deref(), Some("dQw4w9WgXcQ"));

        let (csv_str, ext_c) = format_playlist_export("My Mix", &sample_tracks, "csv").unwrap();
        assert_eq!(ext_c, "csv");
        let parsed_c = parse_import_playlist_entries("csv", &csv_str);
        assert_eq!(parsed_c.len(), 2);
        assert_eq!(parsed_c[1].title, "Hello, \"World\"");
        assert_eq!(parsed_c[0].video_id.as_deref(), Some("dQw4w9WgXcQ"));

        let (m3u_str, ext_m) = format_playlist_export("My Mix", &sample_tracks, "m3u8").unwrap();
        assert_eq!(ext_m, "m3u8");
        assert!(m3u_str.starts_with("#EXTM3U"));
        let parsed_m = parse_import_playlist_entries("m3u8", &m3u_str);
        assert_eq!(parsed_m.len(), 2);
        assert_eq!(parsed_m[0].artist, "Katy Perry");
        assert_eq!(parsed_m[0].video_id.as_deref(), Some("dQw4w9WgXcQ"));
    }

    #[test]
    fn parses_android_music_nested_timed_lyrics_model_and_source_message() {
        // Verify ANDROID_MUSIC client context payload fields
        set_innertube_hl("en");
        let am_ctx = innertube_android_music_context();
        assert_eq!(am_ctx["client"]["clientName"], "ANDROID_MUSIC");
        assert_eq!(am_ctx["client"]["clientVersion"], "7.27.52");
        assert_eq!(am_ctx["client"]["androidSdkVersion"], 34);
        assert_eq!(am_ctx["client"]["hl"], "en");
        assert_eq!(am_ctx["client"]["gl"], "US");

        // Verify recursive parsing of `elementRenderer -> timedLyricsModel -> lyricsData -> timedLyricsData`
        // with `sourceMessage` sitting on the sibling `timedLyricsModel` wrapper!
        let element_payload = json!({
            "contents": {
                "elementRenderer": {
                    "newElement": {
                        "type": {
                            "componentType": {
                                "model": {
                                    "timedLyricsModel": {
                                        "sourceMessage": "Source: Musixmatch",
                                        "lyricsData": {
                                            "timedLyricsData": [
                                                {
                                                    "lyricLine": "First official synced line",
                                                    "cueRange": { "startTimeMilliseconds": "12450", "endTimeMilliseconds": "16200" }
                                                },
                                                {
                                                    "lyricLine": "♪",
                                                    "cueRange": { "startTimeMilliseconds": "16200", "endTimeMilliseconds": "18000" }
                                                },
                                                {
                                                    "lyricLine": "Second official synced line",
                                                    "cueRange": { "startTimeMilliseconds": 18500, "endTimeMilliseconds": 22100 }
                                                },
                                                {
                                                    "lyricLine": "Third official synced line",
                                                    "cueRange": { "startTimeMilliseconds": "23000", "endTimeMilliseconds": "27500" }
                                                }
                                            ]
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
        let (lines, src) = parse_ytm_timed_lyrics(&element_payload);
        assert_eq!(lines.len(), 3, "Musical note filler must be skipped, keeping 3 real timed lines");
        assert!((lines[0].time_secs - 12.45).abs() < 0.001);
        assert_eq!(lines[0].end_secs, Some(16.2));
        assert_eq!(lines[0].text, "First official synced line");
        assert!((lines[1].time_secs - 18.5).abs() < 0.001);
        assert_eq!(lines[1].end_secs, Some(22.1));
        assert!((lines[2].time_secs - 23.0).abs() < 0.001);
        assert_eq!(lines[2].end_secs, Some(27.5));
        assert_eq!(src, "Source: Musixmatch");
        assert_eq!(clean_ytm_lyrics_source_label(&src), "Musixmatch");

        // Verify `musicTimedLyricsRenderer` with `Source: LyricFind`
        let classic_payload = json!({
            "musicTimedLyricsRenderer": {
                "sourceMessage": "Source: LyricFind",
                "timedLyricsData": [
                    { "lyricLine": "Line A", "cueRange": { "startTimeMilliseconds": "5000" } },
                    { "lyricLine": "Line B", "cueRange": { "startTimeMilliseconds": "9500" } },
                    { "lyricLine": "Line C", "cueRange": { "startTimeMilliseconds": "14200" } }
                ]
            }
        });
        let (c_lines, c_src) = parse_ytm_timed_lyrics(&classic_payload);
        assert_eq!(c_lines.len(), 3);
        assert_eq!(c_lines[0].end_secs, None);
        assert_eq!(clean_ytm_lyrics_source_label(&c_src), "LyricFind");
    }

    #[test]
    fn parses_ttml_word_and_syllable_lyrics_skips_xbg_and_checks_duration() {
        let sample_ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
  <body dur="03:20.000">
    <div>
      <p begin="00:10.000" end="00:13.200">
        <span begin="00:10.000" end="00:10.450">Stop</span> <span begin="00:10.500" end="00:10.750">bu</span><span begin="00:10.750" end="00:11.200">gging</span> <span begin="00:11.250" end="00:11.800">me</span> <span ttm:role="x-bg">(<span begin="00:11.900" end="00:12.800">yeah</span> <span begin="00:12.800" end="00:13.100">ooh</span>)</span>
      </p>
      <p begin="00:18.500" end="00:21.400">
        <span begin="18.500" end="19.100">Rock &amp;</span> <span begin="19.200" end="20.100">Roll&#39;s</span> <span begin="20.200" end="21.400">alive</span>
      </p>
      <p begin="00:22.000" end="00:25.000">
        <span begin="0:22.000" end="0:23.000">Third </span><span begin="0:23.100" end="0:25.000">line</span>
      </p>
    </div>
  </body>
</tt>"#;

        let parsed = parse_ttml_lyrics(sample_ttml, 200).expect("Valid TTML must parse");
        assert_eq!(parsed.len(), 3);

        // Line 0: adjacent syllables `bu` + `gging` must have space_after=false, x-bg skipped!
        assert!((parsed[0].time_secs - 10.0).abs() < 0.001);
        assert_eq!(parsed[0].end_secs, Some(13.2));
        assert_eq!(parsed[0].text, "Stop bugging me");
        assert_eq!(parsed[0].words.len(), 4);
        assert_eq!(parsed[0].words[0].text, "Stop");
        assert!(parsed[0].words[0].space_after);
        assert_eq!(parsed[0].words[1].text, "bu");
        assert!(!parsed[0].words[1].space_after, "Adjacent syllables must NOT inject a space");
        assert_eq!(parsed[0].words[1].end_secs, Some(10.75));
        assert_eq!(parsed[0].words[2].text, "gging");
        assert!(parsed[0].words[2].space_after);
        assert_eq!(parsed[0].words[3].text, "me");
        assert!(!parsed[0].words[3].space_after);

        // Line 1: XML entity decoding (`&amp;`, `&#39;`) + SS.mmm timestamps
        assert_eq!(parsed[1].text, "Rock & Roll's alive");
        assert_eq!(parsed[1].end_secs, Some(21.4));

        // Line 2: Trailing space inside span preserves word separation
        assert_eq!(parsed[2].text, "Third line");
        assert_eq!(parsed[2].words.len(), 2);
        assert!(parsed[2].words[0].space_after);

        // Duration mismatch (>14s) MUST be rejected!
        assert!(
            parse_ttml_lyrics(sample_ttml, 240).is_none(),
            "TTML differing by >14s from track duration must be rejected"
        );
    }

    #[test]
    fn solve_lrclib_pow_finds_valid_sha256_nonce_below_target() {
        use sha2::{Digest, Sha256};

        let prefix = "ytm-test-prefix";
        // Easy target (~1/256 chance per nonce -> solves in microseconds!)
        let target_hex = "00ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        let nonce = solve_lrclib_pow(prefix, target_hex).expect("PoW must find valid nonce");

        let digest = Sha256::digest(format!("{prefix}:{nonce}").as_bytes());
        assert_eq!(digest[0], 0x00, "SHA256(prefix:nonce) must be <= target");
        assert!(
            solve_lrclib_pow(prefix, "bad_hex").is_err(),
            "Malformed target hex must error cleanly"
        );
    }

    #[test]
    fn parse_yt_caption_json3_preserves_end_secs_word_offsets_and_rejects_asr() {
        let player_payload = json!({
            "captions": {
                "playerCaptionsTracklistRenderer": {
                    "captionTracks": [
                        {
                            "baseUrl": "https://www.youtube.com/api/timedtext?v=abc&kind=asr",
                            "kind": "asr"
                        },
                        {
                            "baseUrl": "https://www.youtube.com/api/timedtext?v=abc&lang=en"
                        }
                    ]
                }
            }
        });
        let urls = select_human_yt_caption_urls(&player_payload);
        assert_eq!(urls.len(), 1, "ASR track MUST be rejected");
        assert!(urls[0].ends_with("&fmt=json3"));

        let json3 = json!({
            "events": [
                {
                    "tStartMs": 12000,
                    "dDurationMs": 3400,
                    "segs": [
                        { "utf8": "Hello ", "tOffsetMs": 0 },
                        { "utf8": "neon ", "tOffsetMs": 800 },
                        { "utf8": "world", "tOffsetMs": 1900 }
                    ]
                },
                {
                    "tStartMs": 16000,
                    "dDurationMs": 2500,
                    "segs": [
                        { "utf8": "Line without distinct offsets", "tOffsetMs": 0 }
                    ]
                }
            ]
        });
        let parsed = parse_yt_caption_json3(&json3);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].time_secs, 12.0);
        assert_eq!(parsed[0].end_secs, Some(15.4));
        assert_eq!(parsed[0].words.len(), 3);
        assert_eq!(parsed[0].words[0].text, "Hello");
        assert_eq!(parsed[0].words[0].end_secs, Some(12.8));
        assert_eq!(parsed[0].words[2].text, "world");
        assert_eq!(parsed[0].words[2].end_secs, Some(15.4));
        assert!(!parsed[0].words[2].space_after);

        // Line without distinct `tOffsetMs > 0` MUST keep `words` empty while preserving `end_secs`
        assert_eq!(parsed[1].end_secs, Some(18.5));
        assert!(parsed[1].words.is_empty());
    }

    #[test]
    fn cyrillic_yo_ye_romanized_artist_dedup_and_strict_alternate_matching() {
        let mk = |id: &str, title: &str, artist: &str, art: &str, dur: u32, album: Option<&str>| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: album.map(ToString::to_string),
            album_id: None,
            duration_secs: dur,
            artwork_url: art.to_string(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        // 1. `ё`/`е` folding: "К чёрту любовь" == "к черту любовь"
        let loboda_a = mk(
            "VID_LOBODA_1",
            "К чёрту любовь",
            "LOBODA",
            "https://lh3.googleusercontent.com/sq=w600-h600-l90-rj",
            212,
            Some("H2LO"),
        );
        let loboda_b = mk(
            "VID_LOBODA_2",
            "к черту любовь (Official Video)",
            "LOBODA",
            "https://i.ytimg.com/vi/VID_LOBODA_2/hqdefault.jpg",
            225,
            None,
        );
        assert!(tracks_are_canonical_duplicates(&loboda_a, &loboda_b));

        // 2. Romanized Cyrillic + apostrophe stripping: "Ёлка" == "el'ka"
        assert_eq!(romanize_cyrillic("Ёлка"), "elka");
        assert_eq!(normalize_alnum_text("el'ka"), "elka");
        let elka_studio = mk(
            "VID_ELKA_1",
            "Прованс",
            "Ёлка",
            "https://lh3.googleusercontent.com/sq=w600-h600-l90-rj",
            205,
            Some("Точки расставлены"),
        );
        let elka_video = mk(
            "VID_ELKA_2",
            "Прованс",
            "el'ka",
            "https://i.ytimg.com/vi/VID_ELKA_2/hqdefault.jpg",
            215,
            None,
        );
        assert!(tracks_are_canonical_duplicates(&elka_studio, &elka_video));

        // 3. Strict alternate matching: accepts uploader-channel `"StarPro" / "Нюша - Чудо"` -> studio `"Чудо" / "Нюша"`
        let nyusha_vid = mk(
            "VID_NYUSHA_1",
            "Нюша - Чудо",
            "StarPro",
            "https://i.ytimg.com/vi/VID_NYUSHA_1/hqdefault.jpg",
            236,
            None,
        );
        let nyusha_studio = mk(
            "AUD_NYUSHA_1",
            "Чудо",
            "Нюша",
            "https://lh3.googleusercontent.com/sq=w600-h600-l90-rj",
            228,
            Some("Выбирать чудо"),
        );
        assert!(is_valid_alternate_track_candidate(&nyusha_vid, &nyusha_studio, true));

        // 4. Strict alternate matching: REJECTS wrong song by different artist OR duration mismatch (>40s)
        let wrong_song = mk(
            "AUD_WRONG_1",
            "Чудо",
            "Completely Different Artist",
            "https://lh3.googleusercontent.com/sq=w600-h600-l90-rj",
            225,
            Some("Other Album"),
        );
        assert!(!is_valid_alternate_track_candidate(&nyusha_vid, &wrong_song, true));

        let wrong_dur = mk(
            "AUD_LONG_1",
            "Чудо",
            "Нюша",
            "https://lh3.googleusercontent.com/sq=w600-h600-l90-rj",
            420,
            Some("Mega Mix"),
        );
        assert!(!is_valid_alternate_track_candidate(&nyusha_vid, &wrong_dur, true));
    }

    #[test]
    fn async_future_sizes_stay_safe_for_windows_1mb_stack() {
        const MAX_SAFE_FUTURE_BYTES: usize = 16_384;

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-fut-size-test-{uniq}"));
        let cache = Arc::new(AppCache::open(&dir).expect("open cache"));
        let svc = YtmService::new(cache).expect("init YtmService");
        let sample_track = Track {
            id: "J7p4bzqLvCw".to_string(),
            title: "Blinding Lights".to_string(),
            artist: "The Weeknd".to_string(),
            artist_id: None,
            album: Some("After Hours".to_string()),
            album_id: None,
            duration_secs: 200,
            artwork_url: String::new(),
            is_liked: false,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        let sz_home = {
            let fut = svc.fetch_home();
            std::mem::size_of_val(&fut)
        };
        let sz_radio = {
            let fut = svc.fetch_song_radio("J7p4bzqLvCw", None);
            std::mem::size_of_val(&fut)
        };
        let sz_lyrics = {
            let fut = svc.fetch_lyrics(&sample_track);
            std::mem::size_of_val(&fut)
        };
        let sz_library = {
            let fut = svc.fetch_library();
            std::mem::size_of_val(&fut)
        };
        let sz_search = {
            let fut = svc.search("blinding lights");
            std::mem::size_of_val(&fut)
        };

        println!(
            "Async future stack sizes: fetch_home={sz_home}B, fetch_song_radio={sz_radio}B, fetch_lyrics={sz_lyrics}B, fetch_library={sz_library}B, search={sz_search}B"
        );

        for (name, sz) in [
            ("YtmService::fetch_home", sz_home),
            ("YtmService::fetch_song_radio", sz_radio),
            ("YtmService::fetch_lyrics", sz_lyrics),
            ("YtmService::fetch_library", sz_library),
            ("YtmService::search", sz_search),
        ] {
            assert!(
                sz < MAX_SAFE_FUTURE_BYTES,
                "{name} future size ({sz} bytes) must stay strictly < {MAX_SAFE_FUTURE_BYTES} bytes for Windows 1 MB main thread stack"
            );
        }

        drop(svc);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    #[ignore]
    async fn live_android_music_timed_lyrics_fetch() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-live-am-lyrics-{uniq}"));
        let cache = Arc::new(AppCache::open(&dir).expect("open cache"));
        let svc = YtmService::new(cache).expect("init YtmService");

        // Test 3 popular real YouTube Music track IDs (The Weeknd - Blinding Lights,
        // Daft Punk - Get Lucky, Adele - Hello)
        let test_tracks = [
            ("J7p4bzqLvCw", "Blinding Lights"),
            ("4NRXx6U8ABQ", "Blinding Lights (Official)"),
            ("fHI8X4OXluQ", "Blinding Lights (Audio)"),
            ("kJQP7kiw5Fk", "Despacito"),
            ("YQHsXMglC9A", "Hello"),
        ];
        let mut timed_hits = 0usize;
        for (vid, label) in test_tracks {
            let bundle = svc.fetch_ytm_official_lyrics_bundle(vid).await;
            match bundle {
                Some((timed, plain, footer)) => {
                    println!(
                        "[LIVE ANDROID_MUSIC] {vid} ({label}): timed={} plain_len={} source={:?}",
                        timed.len(),
                        plain.as_deref().map(str::len).unwrap_or(0),
                        footer
                    );
                    if let Some(first) = timed.first() {
                        println!("   first line: [{:.2}s] {}", first.time_secs, first.text);
                    }
                    if timed.len() >= 3 {
                        timed_hits += 1;
                    }
                }
                None => println!("[LIVE ANDROID_MUSIC] {vid} ({label}): None"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            timed_hits >= 1,
            "Expected ANDROID_MUSIC timedLyricsData on at least 1 real track"
        );
    }

    #[test]
    fn innertube_context_reflects_ui_lang_override() {
        set_innertube_hl("uk");
        let ctx_uk = innertube_web_remix_context();
        assert_eq!(ctx_uk["client"]["hl"], "uk");
        assert_eq!(ctx_uk["client"]["gl"], "UA");

        set_innertube_hl("en");
        let ctx_en = innertube_web_remix_context();
        assert_eq!(ctx_en["client"]["hl"], "en");
        assert_eq!(ctx_en["client"]["gl"], "US");
    }

    #[test]
    fn prefer_audio_version_upgrades_videos_but_preserves_unique_edits_and_manual_lock() {
        let mk = |id: &str, title: &str, art: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: "Linkin Park".to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 210,
            artwork_url: art.to_string(),
            is_liked: true,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        let mv = mk(
            "vid_faint",
            "Faint (Official Music Video)",
            "https://i.ytimg.com/vi/vid_faint/maxresdefault.jpg",
        );
        let studio = mk(
            "aud_faint",
            "Faint",
            "https://lh3.googleusercontent.com/studio=w600-h600-l90-rj",
        );
        let slowed = mk(
            "vid_slow",
            "Faint [Slowed + Reverb]",
            "https://i.ytimg.com/vi/vid_slow/hqdefault.jpg",
        );
        let live = mk(
            "vid_live",
            "Faint (Live in Texas)",
            "https://i.ytimg.com/vi/vid_live/hqdefault.jpg",
        );
        let alive_mv = mk(
            "vid_alive",
            "Stay Alive (Official Video)",
            "https://i.ytimg.com/vi/vid_alive/hqdefault.jpg",
        );

        // Official MV upgrades when preference is ON and not manually locked.
        assert!(should_auto_upgrade_video_to_audio(&mv, true, None));
        // "Alive" must NOT falsely trigger the "live" edit guard!
        assert!(should_auto_upgrade_video_to_audio(&alive_mv, true, None));
        // Respects OFF toggle, manual Video lock, already-studio audio, and unique edits.
        assert!(!should_auto_upgrade_video_to_audio(&mv, false, None));
        assert!(!should_auto_upgrade_video_to_audio(&mv, true, Some("vid_faint")));
        assert!(!should_auto_upgrade_video_to_audio(&studio, true, None));
        assert!(!should_auto_upgrade_video_to_audio(&slowed, true, None));
        assert!(!should_auto_upgrade_video_to_audio(&live, true, None));
    }

    #[test]
    fn quick_picks_blends_play_history_without_canonical_duplicates() {
        let mk = |id: &str, title: &str, artist: &str, art: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: Some("Test Album".to_string()),
            album_id: None,
            duration_secs: 200,
            artwork_url: art.to_string(),
            is_liked: false,
            ambient_rgb: [36, 36, 46],
            ambient_palette: crate::models::default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        let hist = vec![
            mk("h1_mv", "Blinding Lights (Official Video)", "The Weeknd", "https://i.ytimg.com/vi/h1_mv/hqdefault.jpg"),
            mk("h1_au", "Blinding Lights", "The Weeknd", "https://lh3.googleusercontent.com/h1=w544-h544"),
            mk("h2", "Midnight City", "M83", "https://lh3.googleusercontent.com/h2=w544-h544"),
            mk("h2", "Midnight City", "M83", "https://lh3.googleusercontent.com/h2=w544-h544"),
            mk("h3", "Starboy", "The Weeknd", "https://lh3.googleusercontent.com/h3=w544-h544"),
        ];
        let live = vec![
            mk("l_dup", "Blinding Lights", "The Weeknd", "https://lh3.googleusercontent.com/l_dup=w544-h544"),
            mk("l1", "Save Your Tears", "The Weeknd", "https://lh3.googleusercontent.com/l1=w544-h544"),
            mk("l2", "Instant Crush", "Daft Punk", "https://lh3.googleusercontent.com/l2=w544-h544"),
        ];

        let blended = blend_quick_picks_with_history(live, hist, 8, 20);
        assert_eq!(blended.len(), 5, "Expected 3 unique history + 2 unique live tracks");
        // Must prefer official studio audio (`h1_au`) over video duplicate (`h1_mv`) and keep recency order!
        assert_eq!(blended[0].id, "h1_au");
        assert_eq!(blended[1].id, "h2");
        assert_eq!(blended[2].id, "h3");
        assert_eq!(blended[3].id, "l1");
        assert_eq!(blended[4].id, "l2");
    }

    #[test]
    fn artist_top_songs_removes_duplicates_and_official_music_videos() {
        let mk = |id: &str, title: &str, artist: &str, album: Option<&str>, art: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: album.map(|s| s.to_string()),
            album_id: None,
            duration_secs: 185,
            artwork_url: art.to_string(),
            is_liked: false,
            ambient_rgb: [36, 36, 46],
            ambient_palette: crate::models::default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        let raw = vec![
            mk("t1", "ТЦК", "Clonnex", Some("ТЦК"), "https://lh3.googleusercontent.com/t1=w544-h544"),
            mk("t2", "Y2K [Official Music Video]", "Clonnex", None, "https://i.ytimg.com/vi/t2/hqdefault.jpg"),
            mk("t3", "DYM (Official Music Video)", "Clonnex", None, "https://i.ytimg.com/vi/t3/hqdefault.jpg"),
            mk("t1_dup", "ТЦК", "Clonnex", None, "https://i.ytimg.com/vi/t1_dup/hqdefault.jpg"),
            mk("t4", "Mova Kokhannya [Official Music Video]", "Clonnex", None, "https://i.ytimg.com/vi/t4/hqdefault.jpg"),
            mk("t5", "Y2K", "Clonnex", Some("Y2K"), "https://lh3.googleusercontent.com/t5=w544-h544"),
        ];

        let cleaned = clean_artist_top_songs(raw);
        let ids: Vec<&str> = cleaned.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["t1", "t5"], "Expected deduplicated studio songs only, got {:?}", ids);
    }

    #[test]
    fn score_embeddable_candidate_prefers_matching_audio_within_duration_and_rejects_mismatches() {
        let mk = |id: &str, title: &str, artist: &str, dur: u32, art: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: dur,
            artwork_url: art.to_string(),
            is_liked: false,
            ambient_rgb: [36, 36, 46],
            ambient_palette: crate::models::default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        let orig = mk(
            "ORIG_MV",
            "Blinding Lights (Official Video)",
            "The Weeknd",
            200,
            "https://i.ytimg.com/vi/ORIG_MV/hqdefault.jpg",
        );
        let good_audio = mk(
            "ALT_AUDIO",
            "Blinding Lights",
            "The Weeknd",
            202,
            "https://lh3.googleusercontent.com/bl=w544-h544",
        );
        let slow_remix = mk(
            "ALT_SLOWED",
            "Blinding Lights (Slowed + Reverb)",
            "The Weeknd",
            245,
            "https://i.ytimg.com/vi/ALT_SLOWED/hqdefault.jpg",
        );
        let wrong_song = mk(
            "WRONG_ID",
            "Save Your Tears",
            "The Weeknd",
            215,
            "https://lh3.googleusercontent.com/syt=w544-h544",
        );

        let sc_self = score_embeddable_candidate(&orig, &orig);
        let sc_good = score_embeddable_candidate(&orig, &good_audio);
        let sc_slow = score_embeddable_candidate(&orig, &slow_remix);
        let sc_wrong = score_embeddable_candidate(&orig, &wrong_song);

        assert!(sc_self < 0);
        assert!(sc_good >= 90, "Expected high score for exact audio match, got {sc_good}");
        assert!(sc_good > sc_slow + 30, "Studio audio must outrank slowed remix ({sc_good} vs {sc_slow})");
        assert!(sc_wrong < 45, "Unrelated song must be rejected (< 45), got {sc_wrong}");
    }

    #[test]
    fn canonical_dedup_strips_editions_and_preserves_distinct_versions() {
        let mk = |id: &str, title: &str, artist: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 210,
            artwork_url: String::new(),
            is_liked: false,
            set_video_id: None,
            ambient_rgb: [32, 32, 40],
            ambient_palette: [[32, 32, 40]; 3],
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        // Edition / soundtrack / remaster / deluxe / explicit / feat suffixes MUST match studio track!
        let decode_studio = mk("dec1", "Decode", "Paramore");
        let decode_ost = mk("dec2", "Decode (Twilight Soundtrack Version)", "Paramore");
        assert!(tracks_are_canonical_duplicates(&decode_studio, &decode_ost));

        let sac_studio = mk("sac1", "My Sacrifice", "Creed");
        let sac_remaster = mk("sac2", "My Sacrifice (Remastered 2026)", "Creed");
        let sac_dash_remaster = mk("sac3", "My Sacrifice - Remastered 2026", "Creed");
        let sac_artist_prefix = mk("sac4", "Creed - My Sacrifice [Official 4K Video]", "Creed");
        assert!(tracks_are_canonical_duplicates(&sac_studio, &sac_remaster));
        assert!(tracks_are_canonical_duplicates(&sac_studio, &sac_dash_remaster));
        assert!(tracks_are_canonical_duplicates(&sac_studio, &sac_artist_prefix));

        let deluxe = mk("dlx1", "Starboy (Deluxe Edition) [Explicit] (feat. Daft Punk)", "The Weeknd");
        let base = mk("dlx2", "Starboy", "The Weeknd");
        assert!(tracks_are_canonical_duplicates(&deluxe, &base));

        // Genuinely distinct musical versions MUST NOT be collapsed into the studio track!
        let live = mk("v_live", "My Sacrifice (Live at Madison Square Garden)", "Creed");
        let acoustic = mk("v_aco", "My Sacrifice (Acoustic)", "Creed");
        let remix = mk("v_rmx", "My Sacrifice (Tiesto Remix)", "Creed");
        let slowed = mk("v_slw", "My Sacrifice (Slowed + Reverb)", "Creed");
        let instr = mk("v_ins", "My Sacrifice (Instrumental)", "Creed");
        let cover = mk("v_cov", "My Sacrifice (Piano Cover)", "Creed");
        assert!(!tracks_are_canonical_duplicates(&sac_studio, &live));
        assert!(!tracks_are_canonical_duplicates(&sac_studio, &acoustic));
        assert!(!tracks_are_canonical_duplicates(&sac_studio, &remix));
        assert!(!tracks_are_canonical_duplicates(&sac_studio, &slowed));
        assert!(!tracks_are_canonical_duplicates(&sac_studio, &instr));
        assert!(!tracks_are_canonical_duplicates(&sac_studio, &cover));
    }

    #[test]
    fn radio_diversifier_demotes_recent_varies_order_and_spaces_artists() {
        let mk = |id: &str, title: &str, artist: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 200,
            artwork_url: String::new(),
            is_liked: false,
            set_video_id: None,
            ambient_rgb: [32, 32, 40],
            ambient_palette: [[32, 32, 40]; 3],
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        let pool = vec![
            mk("r1", "Old Song 1", "Alpha"),
            mk("r2", "Old Song 2", "Beta"),
            mk("f1", "Fresh A1", "Alpha"),
            mk("f2", "Fresh A2", "Alpha"),
            mk("f3", "Fresh A3", "Alpha"),
            mk("f4", "Fresh B1", "Beta"),
            mk("f5", "Fresh B2", "Beta"),
            mk("f6", "Fresh C1", "Gamma"),
            mk("f7", "Fresh D1", "Delta"),
            mk("f8", "Fresh E1", "Epsilon"),
            mk("f9", "Fresh F1", "Zeta"),
            mk("f10", "Fresh G1", "Eta"),
        ];

        let mut recent_ids = HashSet::new();
        recent_ids.insert("r1".to_string());
        let mut recent_canon = HashSet::new();
        recent_canon.insert(canonical_track_key("Old Song 2", "Beta"));

        let run1 = diversify_radio_candidates(pool.clone(), &recent_ids, &recent_canon, 111);
        let run2 = diversify_radio_candidates(pool, &recent_ids, &recent_canon, 999999);

        assert_eq!(run1.len(), 12);
        // Recently played tracks MUST be demoted to the very tail (indices 10 and 11)!
        let tail_ids: HashSet<&str> = run1[10..].iter().map(|t| t.id.as_str()).collect();
        assert!(tail_ids.contains("r1") && tail_ids.contains("r2"));

        // Different seeds must vary the fresh order!
        let ids1: Vec<&str> = run1[..10].iter().map(|t| t.id.as_str()).collect();
        let ids2: Vec<&str> = run2[..10].iter().map(|t| t.id.as_str()).collect();
        assert_ne!(ids1, ids2, "Different radio seeds should produce varied track orders");

        // Artist spacing: no same artist back-to-back or within 2 consecutive slots among the fresh pool!
        for win in run1[..10].windows(3) {
            assert_ne!(win[0].artist, win[1].artist, "Back-to-back artist repeat in {win:?}");
            assert_ne!(win[1].artist, win[2].artist, "Back-to-back artist repeat in {win:?}");
            assert_ne!(win[0].artist, win[2].artist, "Artist repeated within 2 tracks in {win:?}");
        }
    }

    #[test]
    fn lrclib_rejects_duration_mismatch_and_picks_closest_match() {
        let artists = vec!["Paramore".to_string()];

        // 1. 3:10 radio edit (190s) MUST be rejected for a 6:02 album track (362s)!
        let radio_only = vec![json!({
            "trackName": "Decode",
            "artistName": "Paramore",
            "duration": 190.0,
            "syncedLyrics": "[00:10.00] How can I decide what's right\n[00:15.00] When you're clouding up my mind\n[00:20.00] I can't win your losing fight"
        })];
        assert!(
            pick_best_lrclib_synced(&radio_only, "Decode", &artists, 362.0).is_none(),
            "Radio edit differing by >10s / >12% must be rejected"
        );

        // 2. When multiple candidates exist, inspect ALL sorted by duration closeness and pick the ±4s match!
        let multi = vec![
            json!({
                "trackName": "Decode",
                "artistName": "Paramore",
                "duration": 269.0, // 8s diff (within 10s fallback)
                "syncedLyrics": "[00:12.00] Farther line one\n[00:18.00] Farther line two\n[00:24.00] Farther line three"
            }),
            json!({
                "trackName": "Decode",
                "artistName": "Paramore",
                "duration": 262.0, // 1s diff (exact ±4s sweet spot!)
                "syncedLyrics": "[00:09.00] Exact line one\n[00:14.00] Exact line two\n[00:19.00] Exact line three"
            }),
        ];
        let (picked, _) = pick_best_lrclib_synced(&multi, "Decode", &artists, 261.0)
            .expect("Must select the ±1s duration match");
        assert_eq!(picked[0].text, "Exact line one");
    }

    #[test]
    fn forgotten_favorites_enrichment_fills_sparse_shelf_without_duplicating_quick_picks() {
        assert!(is_forgotten_favorites_shelf("Forgotten favorites"));
        assert!(is_forgotten_favorites_shelf("Забуті улюблені"));
        assert!(!is_forgotten_favorites_shelf("Trending Songs"));

        let now = 1_760_000_000i64;
        let eight_days_ago = now - 8 * 86_400;
        let one_day_ago = now - 86_400;

        let mk = |id: &str, title: &str, artist: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 210,
            artwork_url: "https://example.com/art.jpg".to_string(),
            is_liked: true,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        // Sparse 5-track shelf returned from InnerTube
        let existing: Vec<Track> = (1..=5)
            .map(|i| mk(&format!("ex_{i}"), &format!("Existing Song {i}"), &format!("Artist {i}")))
            .collect();

        // Quick picks contains one track that also appears in Liked Music (canonical duplicate!)
        let quick_picks = vec![mk("qp_1", "Overlap Hit", "Band Alpha")];

        // Liked music pool: 1 duplicate of existing, 1 duplicate of Quick Picks (remaster),
        // 1 recently played track (1 day ago), and 12 truly forgotten older likes!
        let mut liked_tracks = vec![
            mk("ex_1_dup", "Existing Song 1 (2015 Remaster)", "Artist 1"),
            mk("qp_1_dup", "Overlap Hit (Deluxe Edition)", "Band Alpha"),
            mk("recent_1", "Played Yesterday", "Recent Artist"),
        ];
        for i in 1..=12 {
            liked_tracks.push(mk(
                &format!("old_like_{i}"),
                &format!("Old Favorite {i}"),
                &format!("Classic Artist {i}"),
            ));
        }

        let history = vec![
            PlayHistoryEntry {
                id: 1,
                track_id: "recent_1".to_string(),
                title: "Played Yesterday".to_string(),
                artist: "Recent Artist".to_string(),
                album: String::new(),
                artwork_url: String::new(),
                duration_secs: 200,
                played_at: one_day_ago,
                listen_secs: 180,
                bpm: 0.0,
            },
            PlayHistoryEntry {
                id: 2,
                track_id: "old_hist_1".to_string(),
                title: "Dusty Gem".to_string(),
                artist: "Nostalgia Band".to_string(),
                album: String::new(),
                artwork_url: String::new(),
                duration_secs: 220,
                played_at: eight_days_ago,
                listen_secs: 200,
                bpm: 0.0,
            },
        ];

        let liked_ids: HashSet<String> = liked_tracks.iter().map(|t| t.id.clone()).collect();
        let enriched = enrich_forgotten_favorites_tracks(
            existing,
            &quick_picks,
            &liked_tracks,
            &history,
            &liked_ids,
            now,
            16,
        );

        assert_eq!(enriched.len(), 16, "Must fill sparse shelf cleanly to 16 tracks");
        // Must NOT contain canonical duplicates of existing shelf items or Quick Picks
        assert!(!enriched.iter().any(|t| t.id == "ex_1_dup"));
        assert!(!enriched.iter().any(|t| t.id == "qp_1_dup"));
        // Must prioritize >7d unplayed favorites ahead of track played yesterday
        assert!(
            !enriched[..15].iter().any(|t| t.id == "recent_1"),
            "Tracks played in the last 7 days must not beat forgotten (>7d) favorites"
        );
    }

    #[test]
    fn home_feed_eliminates_duplicate_quick_picks_filters_covers_and_synthesizes_forgotten_favorites() {
        let mk = |id: &str, title: &str, artist: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 205,
            artwork_url: "https://example.com/art.jpg".to_string(),
            is_liked: true,
            ambient_rgb: default_ambient_rgb(),
            ambient_palette: default_ambient_palette(),
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };
        let mk_shelf = |title: &str, tracks: Vec<Track>| HomeShelf {
            title: title.to_string(),
            kind: "tracks".to_string(),
            tracks,
            albums: Vec::new(),
            playlists: Vec::new(),
            artists: Vec::new(),
        };

        // 1. Predicate matching across locales
        assert!(is_quick_picks_shelf("Quick picks"));
        assert!(is_quick_picks_shelf("Швидкі підбірки"));
        assert!(is_quick_picks_shelf("Швидкий вибір"));
        assert!(is_quick_picks_shelf("Быстрые подборки"));
        assert!(!is_quick_picks_shelf("Trending Songs"));

        assert!(is_covers_and_remixes_shelf("Covers and remixes"));
        assert!(is_covers_and_remixes_shelf("Кавери та ремікси"));
        assert!(is_covers_and_remixes_shelf("Кавери й ремікси"));
        assert!(is_covers_and_remixes_shelf("Каверы и ремиксы"));
        assert!(!is_covers_and_remixes_shelf("Listen again"));

        assert!(is_forgotten_favorites_shelf("Forgotten favorites"));
        assert!(is_forgotten_favorites_shelf("Забуте вибране"));
        assert!(is_forgotten_favorites_shelf("Забуті улюблені"));
        assert!(is_forgotten_favorites_shelf("Забытое избранное"));

        // 2. Partitioning carousels:
        //    - Another track carousel ("Listen again") arrives BEFORE "Quick picks" -> MUST NOT
        //      steal "Listen again" into quick_picks and leave a duplicate "Quick picks" in shelves!
        //    - A second "Швидкі підбірки" duplicate is dropped cleanly.
        //    - "Covers and remixes" & "Кавери та ремікси" are filtered out completely.
        let carousels = vec![
            mk_shelf("Listen again", vec![mk("la_1", "Song LA", "Band LA")]),
            mk_shelf("Quick picks", vec![mk("qp_1", "Real Quick Pick", "QP Band")]),
            mk_shelf("Швидкі підбірки", vec![mk("qp_dup", "Dup QP", "QP Band 2")]),
            mk_shelf("Covers and remixes", vec![mk("cov_1", "Song (Slowed)", "Nightcore")]),
            mk_shelf("Кавери та ремікси", vec![mk("cov_2", "Song (Sped Up)", "Remix")]),
            mk_shelf("Recommended songs", vec![mk("rec_1", "Rec Song", "Rec Band")]),
        ];

        let (quick_picks, mut shelves) = partition_home_carousels(carousels);
        assert_eq!(quick_picks.len(), 1);
        assert_eq!(quick_picks[0].id, "qp_1", "Genuine Quick picks must populate quick_picks");
        assert!(
            !shelves.iter().any(|s| is_quick_picks_shelf(&s.title)),
            "No Quick picks shelf may remain inside shelves"
        );
        assert!(
            !shelves.iter().any(|s| is_covers_and_remixes_shelf(&s.title)),
            "Covers and remixes shelves must be filtered out"
        );
        assert_eq!(shelves.len(), 2);
        assert_eq!(shelves[0].title, "Listen again");
        assert_eq!(shelves[1].title, "Recommended songs");

        // 3. Fallback when YTM omits explicit Quick picks: never steal Forgotten favorites!
        let no_qp_carousels = vec![
            mk_shelf("Забуте вибране", vec![mk("ff_1", "Old Song", "Old Band")]),
            mk_shelf("Covers and remixes", vec![mk("cov_3", "Nightcore", "NC")]),
            mk_shelf("Fresh Picks", vec![mk("fp_1", "Fresh Song", "Fresh Band")]),
        ];
        let (fb_qp, fb_shelves) = partition_home_carousels(no_qp_carousels);
        assert_eq!(fb_qp.len(), 1);
        assert_eq!(fb_qp[0].id, "fp_1", "Fallback must pick non-Forgotten-Favorites track carousel");
        assert_eq!(fb_shelves.len(), 1);
        assert_eq!(fb_shelves[0].title, "Забуте вибране");

        // 4. When YTM omits Forgotten favorites, synthesize it from cached Liked Music + older history
        //    and place it at index 0 of shelves (right below Daily Mixes)!
        let now = 1_760_000_000i64;
        let liked_pool: Vec<Track> = (1..=10)
            .map(|i| mk(&format!("like_{i}"), &format!("Liked Gem {i}"), &format!("Artist {i}")))
            .collect();
        let history = vec![PlayHistoryEntry {
            id: 1,
            track_id: "hist_old_1".to_string(),
            title: "Older History Track".to_string(),
            artist: "Vintage Band".to_string(),
            album: String::new(),
            artwork_url: String::new(),
            duration_secs: 215,
            played_at: now - 14 * 86_400,
            listen_secs: 200,
            bpm: 0.0,
        }];
        let liked_ids: HashSet<String> = liked_pool.iter().map(|t| t.id.clone()).collect();
        // Inject a sneaky Quick picks shelf to ensure `ensure_forgotten_favorites_shelf` strips it too!
        shelves.push(mk_shelf("Quick picks", vec![mk("sneaky_qp", "Dup", "Dup")]));

        ensure_forgotten_favorites_shelf(
            &mut shelves,
            &quick_picks,
            &liked_pool,
            &history,
            &liked_ids,
            now,
        );
        assert!(
            !shelves.iter().any(|s| is_quick_picks_shelf(&s.title)),
            "ensure_forgotten_favorites_shelf must strip any remaining Quick picks shelf"
        );
        assert_eq!(
            shelves[0].title, "Forgotten favorites",
            "Synthesized Forgotten favorites must be placed at index 0"
        );
        assert_eq!(shelves[0].kind, "tracks");
        assert!(
            shelves[0].tracks.len() >= 11,
            "Expected synthesized Forgotten favorites from liked+history, got {}",
            shelves[0].tracks.len()
        );
    }

    #[test]
    fn rms_guided_auto_timed_lyrics_skips_quiet_intro_solo_and_outro() {
        // Synthetic 120-second track (240 bins at 0.5s/bin):
        // - 0..16s   (bins   0..32): quiet intro (rms=1, vocal=1)
        // - 16..56s  (bins  32..112): active vocals (rms=12, vocal=12)
        // - 56..68s  (bins 112..136): 12-second mid-track instrumental solo (rms=3, vocal=1)
        // - 68..110s (bins 136..220): active vocals (rms=12, vocal=12)
        // - 110..120s(bins 220..240): 10-second quiet outro (rms=1, vocal=1)
        let mut rms_map = Vec::with_capacity(240);
        for bin in 0..240usize {
            let (rms, vocal): (u8, u8) = if bin < 32 {
                (1, 1) // 16s quiet intro
            } else if bin < 112 {
                (12, 12) // verse + chorus 1
            } else if bin < 136 {
                (3, 1) // 12s instrumental guitar solo
            } else if bin < 220 {
                (12, 12) // verse 2 + final chorus
            } else {
                (1, 1) // 10s quiet outro
            };
            rms_map.push((rms << 4) | vocal);
        }

        let plain = "\
[Verse 1]
Walking down the empty midnight street tonight
Shadows dancing underneath the neon light
Every whisper echoes through the pouring rain
Calling out your name again and again

[Chorus]
Hold onto the fire burning in the dark
Lighting up the skyline from a single spark
Nothing left to fear when we are standing tall
Hear the distant thunder answering the call

[Verse 2]
Memories are fading like the morning mist
Counting every heartbeat that we almost missed
Running toward the sunrise on the open road
Carrying the rhythm like a heavy load

[Chorus]
Hold onto the fire burning in the dark
Lighting up the skyline from a single spark
Nothing left to fear when we are standing tall
Hear the distant thunder answering the call";

        let lines = synthesize_estimated_synced_lyrics(plain, 120, None, Some(&rms_map));
        assert_eq!(lines.len(), 16);

        // 1. Line 0 must skip the 16-second quiet intro (`>= 15.5s`)!
        assert!(
            lines[0].time_secs >= 15.5 && lines[0].time_secs <= 16.5,
            "Line 0 must start right after 16s intro (>= 15.5s), got {:.2}s",
            lines[0].time_secs
        );

        // 2. NO line may be placed inside the 12-second mid-track solo gap (`56.0..68.0s`)
        //    or inside the 10-second quiet outro (`>= 110.0s`)!
        for (idx, line) in lines.iter().enumerate() {
            assert!(
                !(line.time_secs >= 56.0 && line.time_secs < 68.0),
                "Line {idx} ({}) landed inside the 12s instrumental solo at {:.2}s!",
                line.text,
                line.time_secs
            );
            assert!(
                line.time_secs < 110.0,
                "Line {idx} landed inside the 10s quiet outro at {:.2}s!",
                line.time_secs
            );
            let end_s = line
                .end_secs
                .expect("RMS-guided Auto-Timed lines must populate realistic end_secs");
            assert!(
                end_s > line.time_secs,
                "Line {idx} end_secs ({end_s:.2}s) must exceed start ({:.2}s)",
                line.time_secs
            );
            if line.time_secs < 56.0 {
                assert!(
                    end_s <= 56.01,
                    "Pre-solo line {idx} end_secs ({end_s:.2}s) must be capped at vocal segment end (56.0s)"
                );
            }
            assert!(
                end_s <= 110.01,
                "Line {idx} end_secs ({end_s:.2}s) must be capped at outro start (110.0s)"
            );
        }

        // 3. Verify timestamps are strictly monotonic and span both vocal segments cleanly!
        for pair in lines.windows(2) {
            assert!(pair[1].time_secs > pair[0].time_secs);
        }
        assert!(lines.iter().any(|l| l.time_secs < 56.0));
        assert!(lines.iter().any(|l| l.time_secs >= 68.0));
    }

    #[test]
    fn parses_ttml_ex_word_and_line_only_modes() {
        let word_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" itunes:timing="Word"><body dur="03:20.000"><div>
            <p begin="00:10.000" end="00:14.000"><span begin="00:10.000" end="00:11.500">Hello</span> <span begin="00:11.500" end="00:14.000">world</span></p>
            <p begin="00:15.000" end="00:19.000"><span begin="00:15.000" end="00:16.800">Second</span> <span begin="00:16.800" end="00:19.000">line</span></p>
            <p begin="00:20.000" end="00:24.000"><span begin="00:20.000" end="00:22.000">Third</span> <span begin="00:22.000" end="00:24.000">line</span></p>
        </div></body></tt>"#;
        let (w_lines, is_word) =
            parse_ttml_lyrics_ex(word_ttml, 200, false).expect("word TTML must parse");
        assert!(is_word);
        assert_eq!(w_lines.len(), 3);
        assert_eq!(w_lines[0].words.len(), 2);
        assert!(parse_ttml_lyrics(word_ttml, 200).is_some());

        let line_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" itunes:timing="Line"><body dur="03:20.000"><div>
            <p begin="00:10.000" end="00:14.500">First line only</p>
            <p begin="00:15.000" end="00:19.200">Second line only</p>
            <p begin="00:20.000" end="00:24.800">Third line only</p>
        </div></body></tt>"#;
        assert!(
            parse_ttml_lyrics(line_ttml, 200).is_none(),
            "Strict parse_ttml_lyrics must still reject line-only TTML"
        );
        let (l_lines, is_word_2) =
            parse_ttml_lyrics_ex(line_ttml, 200, true).expect("line-only TTML must parse with allow_line_only=true");
        assert!(!is_word_2);
        assert_eq!(l_lines.len(), 3);
        assert!(l_lines[0].words.is_empty());
        assert_eq!(l_lines[0].end_secs, Some(14.5));
        assert_eq!(l_lines[2].end_secs, Some(24.8));
    }

    #[test]
    fn parses_simpmusic_rich_and_line_synced_with_duration_filter() {
        let payload = json!({
            "type": "success",
            "data": [
                {
                    "durationSeconds": 260,
                    "richSyncLyrics": "[00:10.00] <00:10.00>Wrong <00:11.00>duration\n[00:15.00] <00:15.00>Too <00:16.00>long\n[00:20.00] <00:20.00>Skip <00:21.00>me"
                },
                {
                    "durationSeconds": 200,
                    "syncedLyrics": "[00:10.00] Line only one\n[00:15.00] Line only two\n[00:20.00] Line only three"
                },
                {
                    "durationSeconds": 202,
                    "richSyncLyrics": "[00:10.00] <00:10.00>Right <00:11.00>word\n[00:15.00] <00:15.00>Synced <00:16.00>line\n[00:20.00] <00:20.00>Third <00:21.00>line"
                }
            ]
        });
        let (lines, word_synced) =
            parse_simpmusic_response(&payload, 200).expect("must pick matching richSyncLyrics");
        assert!(word_synced);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "Right word");

        // Fallback to line-synced when richSyncLyrics is absent
        let line_only_payload = json!({
            "type": "success",
            "data": [{
                "durationSeconds": 198,
                "syncedLyrics": "[00:10.00] First line\n[00:15.00] Second line\n[00:20.00] Third line"
            }]
        });
        let (l_lines, l_ws) =
            parse_simpmusic_response(&line_only_payload, 200).expect("must fallback to syncedLyrics");
        assert!(!l_ws);
        assert_eq!(l_lines.len(), 3);

        // Reject wild >20s duration mismatch
        assert!(parse_simpmusic_response(&line_only_payload, 140).is_none());
    }

    #[test]
    fn picks_best_binimum_candidate_and_parses_unison_with_attribution() {
        let binimum = json!({
            "results": [
                {
                    "track_name": "Обійми",
                    "artist_name": "Океан Ельзи",
                    "duration": 225,
                    "timing_type": "line",
                    "lyricsUrl": "https://lrc.red/s/LINE123.ttml"
                },
                {
                    "track_name": "Обійми",
                    "artist_name": "Океан Ельзи",
                    "duration": 224,
                    "timing_type": "word",
                    "lyricsUrl": "https://lrc.red/s/WORD456.ttml"
                },
                {
                    "track_name": "Обійми",
                    "artist_name": "Океан Ельзи",
                    "duration": 260,
                    "timing_type": "word",
                    "lyricsUrl": "https://lrc.red/s/WRONGDUR.ttml"
                }
            ]
        });
        let picked = pick_best_binimum_candidate(
            &binimum,
            "Обійми",
            &["Океан Ельзи".to_string()],
            224.0,
        );
        assert_eq!(picked.as_deref(), Some("https://lrc.red/s/WORD456.ttml"));

        // Unison TTML response + submitter attribution
        let unison_json = json!({
            "success": true,
            "data": {
                "format": "ttml",
                "syncType": "word",
                "submitter": { "displayName": "Oleg" },
                "lyrics": "<tt><body><div><p begin=\"00:10.000\" end=\"00:13.000\"><span begin=\"00:10.000\" end=\"00:11.500\">First</span> <span begin=\"00:11.500\" end=\"00:13.000\">word</span></p><p begin=\"00:14.000\" end=\"00:17.000\"><span begin=\"00:14.000\" end=\"00:15.500\">Second</span> <span begin=\"00:15.500\" end=\"00:17.000\">word</span></p><p begin=\"00:18.000\" end=\"00:21.000\"><span begin=\"00:18.000\" end=\"00:19.500\">Third</span> <span begin=\"00:19.500\" end=\"00:21.000\">word</span></p></div></body></tt>"
            }
        });
        let (u_lines, u_ws, u_src) =
            parse_unison_response(&unison_json, 180).expect("must parse Unison TTML");
        assert!(u_ws);
        assert_eq!(u_lines.len(), 3);
        assert_eq!(u_src, "Word-Synced (Unison · Oleg)");
    }

    #[test]
    fn applies_sponsorblock_intro_offset_safely_and_idempotently() {
        let mut studio = LyricsData {
            track_id: "mv_vid_1".to_string(),
            synced: vec![
                LyricLine {
                    time_secs: 8.0,
                    end_secs: Some(12.0),
                    text: "Opening line".to_string(),
                    words: vec![LyricWord {
                        time_secs: 8.0,
                        end_secs: Some(10.0),
                        text: "Opening".to_string(),
                        space_after: true,
                    }],
                },
                LyricLine {
                    time_secs: 180.0,
                    end_secs: Some(184.0),
                    text: "Closing line".to_string(),
                    words: Vec::new(),
                },
            ],
            plain: None,
            source: "Word-Synced (Better Lyrics)".to_string(),
            estimated: false,
            intro_offset_applied: false,
        };
        let intro_seg = TrackSegments {
            video_id: "mv_vid_1".to_string(),
            intro_start_secs: 0.5,
            intro_end_secs: 20.5, // +20.0s intro shift
            outro_start_secs: None,
        };

        // 1. Shifts studio lyrics cleanly when first line starts inside the cinematic intro
        assert!(apply_sponsorblock_intro_offset(&mut studio, &intro_seg, 210));
        assert!(studio.intro_offset_applied);
        assert!((studio.synced[0].time_secs - 28.0).abs() < 0.01);
        assert!((studio.synced[0].end_secs.unwrap() - 32.0).abs() < 0.01);
        assert!((studio.synced[0].words[0].time_secs - 28.0).abs() < 0.01);
        assert!((studio.synced[0].words[0].end_secs.unwrap() - 30.0).abs() < 0.01);
        assert!((studio.synced[1].time_secs - 200.0).abs() < 0.01);

        // 2. Idempotent: MUST NOT double-shift!
        assert!(!apply_sponsorblock_intro_offset(&mut studio, &intro_seg, 210));
        assert!((studio.synced[0].time_secs - 28.0).abs() < 0.01);

        // 3. VideoId-matched sources (SimpMusic, Unison, YouTube Captions, YouTube Music, Custom .lrc) MUST NOT shift!
        for src in [
            "Word-Synced (SimpMusic)",
            "Word-Synced (Unison · Alex)",
            "Synced Lyrics (YouTube Music)",
            "Word-Synced (YouTube Captions)",
            "Custom .lrc",
        ] {
            let mut vid_lyrics = LyricsData {
                source: src.to_string(),
                intro_offset_applied: false,
                ..studio.clone()
            };
            vid_lyrics.synced[0].time_secs = 8.0;
            vid_lyrics.synced[1].time_secs = 180.0;
            assert!(
                !apply_sponsorblock_intro_offset(&mut vid_lyrics, &intro_seg, 210),
                "videoId-matched source {src} must NEVER be shifted"
            );
        }

        // 4. Skip if first lyric line ALREADY starts after the intro!
        let mut already_aligned = LyricsData {
            source: "Synced Lyrics (LRCLIB)".to_string(),
            intro_offset_applied: false,
            ..studio.clone()
        };
        already_aligned.synced[0].time_secs = 22.0; // >= 20.5 - 1.5
        already_aligned.synced[1].time_secs = 180.0;
        assert!(!apply_sponsorblock_intro_offset(&mut already_aligned, &intro_seg, 210));

        // 5. Skip if shifting would push final line past duration + 6.0s!
        let mut overflow = LyricsData {
            source: "Synced Lyrics (Binimum)".to_string(),
            intro_offset_applied: false,
            ..studio.clone()
        };
        overflow.synced[0].time_secs = 8.0;
        overflow.synced[1].time_secs = 195.0;
        overflow.synced[1].end_secs = Some(200.0); // 200 + 20 = 220 > 210 + 6
        assert!(!apply_sponsorblock_intro_offset(&mut overflow, &intro_seg, 210));
    }

    #[test]
    fn parses_android_vr_direct_audio_stream_prefers_itag_140_and_respects_expire_margin() {
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let exp_45m = now_unix + 45 * 60;
        let payload = json!({
            "playabilityStatus": { "status": "OK" },
            "videoDetails": { "lengthSeconds": "214" },
            "playerConfig": { "audioConfig": { "loudnessDb": -1.8 } },
            "streamingData": {
                "adaptiveFormats": [
                    { "itag": 18, "mimeType": "video/mp4; codecs=\"avc1\"", "url": "https://rr1.googlevideo.com/vid", "bitrate": 500000 },
                    { "itag": 251, "mimeType": "audio/webm; codecs=\"opus\"", "url": "https://rr1.googlevideo.com/opus", "averageBitrate": 160000 },
                    { "itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "url": format!("https://rr1.googlevideo.com/aac?expire={exp_45m}&itag=140"), "averageBitrate": 129000, "contentLength": "3456789" }
                ]
            }
        });
        let stream =
            parse_direct_audio_stream_from_player_json(&payload, IOS_AUDIO_USER_AGENT)
                .expect("stream");
        assert!(stream.url.contains("itag=140"));
        assert!(stream.mime_type.starts_with("audio/mp4"));
        assert_eq!(stream.content_length, 3_456_789);
        assert_eq!(stream.duration_secs, 214.0);
        assert_eq!(stream.loudness_db, Some(-1.8));
        assert!(stream.user_agent.contains("com.google.ios.youtube/20.10.4"));

        let ttl = compute_direct_audio_cache_ttl(&stream.url);
        // 45m expire - 15m safety margin ~= 30m (1800s)
        assert!(ttl.as_secs() >= 1700 && ttl.as_secs() <= 1805);

        // Falls back cleanly to Opus itag=251 when itag=140 is absent
        let opus_only = json!({
            "playabilityStatus": { "status": "OK" },
            "streamingData": {
                "adaptiveFormats": [
                    { "itag": 251, "mimeType": "audio/webm; codecs=\"opus\"", "url": "https://rr1.googlevideo.com/opus", "averageBitrate": 160000, "approxDurationMs": "185000" }
                ]
            }
        });
        let opus = parse_direct_audio_stream_from_player_json(&opus_only, ANDROID_VR_USER_AGENT)
            .expect("opus");
        assert_eq!(opus.url, "https://rr1.googlevideo.com/opus");
        assert_eq!(opus.duration_secs, 185.0);
        assert!(opus.user_agent.contains("youtube.vr.oculus"));

        // Rejects non-OK playability status (e.g. LOGIN_REQUIRED / UNPLAYABLE)
        let blocked = json!({
            "playabilityStatus": { "status": "LOGIN_REQUIRED", "reason": "Sign in to confirm your age" }
        });
        assert!(parse_direct_audio_stream_from_player_json(&blocked, IOS_AUDIO_USER_AGENT).is_err());
    }

}
