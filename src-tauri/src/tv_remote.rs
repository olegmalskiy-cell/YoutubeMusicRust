//! Built-in iPhone / Mobile Browser Wi-Fi Remote & Sign-In Server for Android TV.
//!
//! Binds a lightweight local LAN HTTP server (`0.0.0.0:8765`) using `tokio::net::TcpListener`
//! (zero extra web-framework crates!) ONLY on Android TV. Desktop builds keep zero LAN ports open
//! and return `None` from `remote_url()`.

use crate::audio::AudioEngine;
use crate::auth::AuthManager;
use crate::cache::AppCache;
use crate::models::Track;
use crate::windows::MAIN_WINDOW_LABEL;
use crate::ytm::YtmService;
use rustypipe::client::OauthDeviceCode;
use serde::Deserialize;
use serde_json::json;
use std::net::{IpAddr, UdpSocket};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(target_os = "android")]
use tokio::net::TcpListener;
use tokio::net::TcpStream;
#[cfg(target_os = "android")]
use tracing::{info, warn};

pub const TV_REMOTE_PORT: u16 = 8765;
const MAX_HTTP_BODY_BYTES: usize = 256 * 1024;

static REMOTE_URL: OnceLock<RwLock<Option<String>>> = OnceLock::new();

fn remote_url_cell() -> &'static RwLock<Option<String>> {
    REMOTE_URL.get_or_init(|| RwLock::new(None))
}

/// Returns the TV's reachable local Wi-Fi remote URL (e.g. `http://192.168.1.42:8765`) on Android,
/// or `None` on desktop platforms.
pub fn remote_url() -> Option<String> {
    if !cfg!(target_os = "android") {
        return None;
    }
    if let Ok(g) = remote_url_cell().read()
        && g.is_some()
    {
        return g.clone();
    }
    detect_local_ipv4().map(|ip| format!("http://{ip}:{TV_REMOTE_PORT}"))
}

/// Detects the device's active local Wi-Fi / LAN IPv4 address using a non-connecting UDP socket
/// (zero packets sent on the wire).
pub fn detect_local_ipv4() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4.to_string()),
        _ => None,
    }
}

/// Percent-decodes URL query parameter values (`+` -> space, `%XX` -> raw UTF-8 byte).
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extracts a named query parameter from a raw HTTP request target (e.g. `/api/search?q=muse`).
pub fn extract_query_param(target: &str, key: &str) -> Option<String> {
    let query = target.split_once('?')?.1.split('#').next().unwrap_or("");
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(percent_decode(v));
        }
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParsedHttpRequest {
    pub method: String,
    pub path: String,
    pub target: String,
    pub body: Vec<u8>,
}

/// Splits raw HTTP/1.1 bytes into request line metadata + body once headers are complete.
pub fn parse_http_headers(buf: &[u8]) -> Option<(String, String, String, usize, usize)> {
    let header_end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head_str = std::str::from_utf8(&buf[..header_end]).ok()?;
    let mut lines = head_str.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_ascii_uppercase();
    let target = parts.next()?.to_string();
    let path = target.split(['?', '#']).next().unwrap_or("/").to_string();

    let mut content_len: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
            && let Ok(n) = v.trim().parse::<usize>()
        {
            content_len = n.min(MAX_HTTP_BODY_BYTES);
        }
    }
    Some((method, path, target, header_end + 4, content_len))
}

pub fn build_http_response(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn json_response(status: &str, value: &serde_json::Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    build_http_response(status, "application/json; charset=utf-8", &bytes)
}

#[derive(Clone)]
struct RemoteServices {
    app: AppHandle,
    engine: Arc<AudioEngine>,
    ytm: Arc<YtmService>,
    auth: Arc<AuthManager>,
    cache: Arc<AppCache>,
    oauth_pending: Arc<Mutex<Option<OauthDeviceCode>>>,
}

/// Starts the Android TV Wi-Fi Remote server on `0.0.0.0:8765` in the background.
/// On desktop targets this is a strict no-op (zero open sockets).
#[cfg(target_os = "android")]
pub fn start_server(
    app: AppHandle,
    engine: Arc<AudioEngine>,
    ytm: Arc<YtmService>,
    auth: Arc<AuthManager>,
    cache: Arc<AppCache>,
) {
    let svc = RemoteServices {
        app,
        engine,
        ytm,
        auth,
        cache,
        oauth_pending: Arc::new(Mutex::new(None)),
    };
    tauri::async_runtime::spawn(async move {
        let listener = match TcpListener::bind(("0.0.0.0", TV_REMOTE_PORT)).await {
            Ok(l) => l,
            Err(err) => {
                warn!(?err, port = TV_REMOTE_PORT, "Failed binding TV Wi-Fi Remote port 8765; trying ephemeral port");
                match TcpListener::bind(("0.0.0.0", 0)).await {
                    Ok(l) => l,
                    Err(e2) => {
                        warn!(?e2, "TV Wi-Fi Remote server unavailable");
                        return;
                    }
                }
            }
        };
        let actual_port = listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(TV_REMOTE_PORT);
        let ip = detect_local_ipv4().unwrap_or_else(|| "127.0.0.1".to_string());
        let url = format!("http://{ip}:{actual_port}");
        if let Ok(mut g) = remote_url_cell().write() {
            *g = Some(url.clone());
        }
        info!(%url, "Android TV Wi-Fi Remote server listening");
        let _ = svc.app.emit_to(MAIN_WINDOW_LABEL, "tv-remote-url", &url);

        loop {
            match listener.accept().await {
                Ok((stream, _peer)) => {
                    let s = svc.clone();
                    tokio::spawn(async move {
                        handle_connection(stream, s).await;
                    });
                }
                Err(err) => {
                    warn!(?err, "TV Wi-Fi Remote accept error");
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            }
        }
    });
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
pub fn start_server(
    _app: AppHandle,
    _engine: Arc<AudioEngine>,
    _ytm: Arc<YtmService>,
    _auth: Arc<AuthManager>,
    _cache: Arc<AppCache>,
) {
}

#[allow(dead_code)]
async fn handle_connection(mut stream: TcpStream, svc: RemoteServices) {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut parsed_head: Option<(String, String, String, usize, usize)> = None;

    let read_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
    loop {
        if let Some((_, _, _, body_start, content_len)) = parsed_head
            && buf.len() >= body_start + content_len
        {
            break;
        }
        if buf.len() > MAX_HTTP_BODY_BYTES + 8192 {
            let _ = stream
                .write_all(&build_http_response(
                    "413 Payload Too Large",
                    "text/plain; charset=utf-8",
                    b"Payload too large",
                ))
                .await;
            return;
        }
        let now = tokio::time::Instant::now();
        if now >= read_deadline {
            break;
        }
        match tokio::time::timeout(read_deadline - now, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                buf.extend_from_slice(&chunk[..n]);
                if parsed_head.is_none() {
                    parsed_head = parse_http_headers(&buf);
                }
            }
            _ => return,
        }
    }

    let Some((method, path, target, body_start, content_len)) = parsed_head else {
        return;
    };
    let body_end = (body_start + content_len).min(buf.len());
    let req = ParsedHttpRequest {
        method,
        path,
        target,
        body: buf[body_start..body_end].to_vec(),
    };

    let resp = route_request(req, &svc).await;
    let _ = stream.write_all(&resp).await;
    let _ = stream.flush().await;
}

#[derive(Deserialize)]
struct SeekBody {
    position_secs: f64,
}

#[derive(Deserialize)]
struct VolumeBody {
    volume: f32,
}

#[derive(Deserialize)]
struct JumpBody {
    index: usize,
}

#[derive(Deserialize)]
struct TrackBody {
    track: Track,
}

#[derive(Deserialize)]
struct PlayQueueBody {
    tracks: Vec<Track>,
    #[serde(default)]
    start_index: usize,
}

#[derive(Deserialize)]
struct OpenTvLoginBody {
    #[serde(default)]
    select_account: bool,
}

#[derive(Deserialize)]
struct CookiesBody {
    cookies: String,
}

#[derive(Deserialize)]
struct ConnectConfigBody {
    #[serde(default)]
    relay_url: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
}

#[allow(dead_code)]
async fn route_request(req: ParsedHttpRequest, svc: &RemoteServices) -> Vec<u8> {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => {
            build_http_response("200 OK", "text/html; charset=utf-8", REMOTE_HTML.as_bytes())
        }
        ("GET", "/api/state") => {
            let player = svc.engine.snapshot();
            let auth = svc.auth.enrich_auth_status(svc.ytm.auth_status());
            let settings = svc.cache.load_settings();
            let relay_status = svc
                .app
                .try_state::<Arc<crate::connect::ConnectService>>()
                .map(|c| c.state_snapshot().relay_status)
                .unwrap_or_else(|| "disabled".to_string());
            json_response(
                "200 OK",
                &json!({
                    "player": player,
                    "auth": auth,
                    "connect": {
                        "relay_url": settings.connect_relay_url,
                        "device_name": settings.connect_device_name,
                        "relay_status": relay_status,
                    }
                }),
            )
        }
        ("GET", "/api/home") => {
            if let Some(cached) = svc.cache.load_cached_home()
                && (!cached.quick_picks.is_empty() || !cached.shelves.is_empty())
            {
                return json_response("200 OK", &json!({ "ok": true, "home": cached }));
            }
            match Box::pin(svc.ytm.fetch_home()).await {
                Ok(home) => json_response("200 OK", &json!({ "ok": true, "home": home })),
                Err(err) => json_response(
                    "500 Internal Server Error",
                    &json!({ "ok": false, "error": err.to_string() }),
                ),
            }
        }
        ("GET", "/api/library") => {
            if let Some(mut cached) = svc.cache.load_cached_library() {
                svc.ytm.hydrate_playlist_counts(&mut cached.playlists);
                return json_response("200 OK", &json!({ "ok": true, "library": cached }));
            }
            match Box::pin(svc.ytm.fetch_library()).await {
                Ok(lib) => json_response("200 OK", &json!({ "ok": true, "library": lib })),
                Err(err) => json_response(
                    "500 Internal Server Error",
                    &json!({ "ok": false, "error": err.to_string() }),
                ),
            }
        }
        ("GET", "/api/playlist") => {
            let id = extract_query_param(&req.target, "id").unwrap_or_default();
            let clean_id = id.trim();
            if clean_id.is_empty() {
                return json_response("400 Bad Request", &json!({ "error": "Missing id" }));
            }
            if let Some(cached) = svc.ytm.load_cached_playlist(clean_id)
                && !cached.tracks.is_empty()
            {
                return json_response("200 OK", &json!({ "ok": true, "playlist": cached }));
            }
            match Box::pin(svc.ytm.fetch_playlist(clean_id)).await {
                Ok(detail) => json_response("200 OK", &json!({ "ok": true, "playlist": detail })),
                Err(err) => json_response(
                    "500 Internal Server Error",
                    &json!({ "ok": false, "error": err.to_string() }),
                ),
            }
        }
        ("POST", "/api/play-pause") => {
            svc.engine.toggle_play_pause();
            json_response("200 OK", &json!({ "ok": true }))
        }
        ("POST", "/api/next") => {
            svc.engine.next_track();
            json_response("200 OK", &json!({ "ok": true }))
        }
        ("POST", "/api/prev") => {
            svc.engine.previous_track();
            json_response("200 OK", &json!({ "ok": true }))
        }
        ("POST", "/api/seek") => match serde_json::from_slice::<SeekBody>(&req.body) {
            Ok(b) if b.position_secs.is_finite() => {
                svc.engine.seek(b.position_secs.max(0.0));
                json_response("200 OK", &json!({ "ok": true }))
            }
            _ => json_response("400 Bad Request", &json!({ "error": "Invalid position_secs" })),
        },
        ("POST", "/api/volume") => match serde_json::from_slice::<VolumeBody>(&req.body) {
            Ok(b) if b.volume.is_finite() => {
                let vol = b.volume.clamp(0.0, 1.0);
                svc.engine.set_volume(vol);
                svc.cache.update_settings(|s| s.volume = vol);
                json_response("200 OK", &json!({ "ok": true, "volume": vol }))
            }
            _ => json_response("400 Bad Request", &json!({ "error": "Invalid volume" })),
        },
        ("POST", "/api/cinema-toggle") => {
            let _ = svc.app.emit_to(MAIN_WINDOW_LABEL, "tv-toggle-cinema", true);
            json_response("200 OK", &json!({ "ok": true }))
        }
        ("POST", "/api/shuffle") => {
            let shuffle = svc.engine.toggle_shuffle();
            json_response("200 OK", &json!({ "ok": true, "shuffle": shuffle }))
        }
        ("POST", "/api/repeat") => {
            let repeat = svc.engine.cycle_repeat();
            json_response("200 OK", &json!({ "ok": true, "repeat": repeat }))
        }
        ("POST", "/api/like") => {
            let snap = svc.engine.snapshot();
            let Some(cur) = snap.current_track else {
                return json_response("400 Bad Request", &json!({ "ok": false, "error": "No active track" }));
            };
            let next_liked = !cur.is_liked;
            match Box::pin(svc.ytm.set_like_status(&cur.id, next_liked)).await {
                Ok(res) => {
                    svc.engine.update_track_liked_flag(&cur.id, res);
                    json_response("200 OK", &json!({ "ok": true, "liked": res }))
                }
                Err(err) => json_response(
                    "400 Bad Request",
                    &json!({ "ok": false, "error": err.to_string() }),
                ),
            }
        }
        ("GET", "/api/recent-searches") => {
            let queries = svc.cache.get_recent_searches();
            json_response("200 OK", &json!(queries))
        }
        ("GET", "/api/suggest") => {
            let q = extract_query_param(&req.target, "q").unwrap_or_default();
            let trimmed = q.trim();
            if trimmed.is_empty() {
                return json_response(
                    "200 OK",
                    &json!({ "suggestions": [], "tracks": [], "artists": [] }),
                );
            }
            let (sugs_raw, instant_res) = tokio::join!(
                Box::pin(svc.ytm.search_suggestions(trimmed)),
                Box::pin(svc.ytm.instant_search(trimmed)),
            );
            let mut suggestions: Vec<String> = Vec::new();
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            for s in sugs_raw.into_iter().chain(instant_res.suggestions) {
                let clean = s.trim().to_string();
                if !clean.is_empty() && seen.insert(clean.to_lowercase()) {
                    suggestions.push(clean);
                    if suggestions.len() >= 6 {
                        break;
                    }
                }
            }
            let artists: Vec<_> = instant_res.top_artist.into_iter().collect();
            json_response(
                "200 OK",
                &json!({
                    "suggestions": suggestions,
                    "tracks": instant_res.songs,
                    "artists": artists,
                }),
            )
        }
        ("GET", "/api/search") => {
            let q = extract_query_param(&req.target, "q").unwrap_or_default();
            let trimmed = q.trim();
            if trimmed.is_empty() {
                return json_response(
                    "200 OK",
                    &json!({ "tracks": [], "playlists": [], "albums": [], "artists": [] }),
                );
            }
            let _ = svc.cache.add_recent_search(trimmed);
            match Box::pin(svc.ytm.search(trimmed)).await {
                Ok(res) => json_response(
                    "200 OK",
                    &json!({
                        "tracks": res.tracks,
                        "playlists": res.playlists,
                        "albums": res.albums,
                        "artists": res.artists,
                    }),
                ),
                Err(err) => json_response(
                    "500 Internal Server Error",
                    &json!({ "error": err.to_string(), "tracks": [], "playlists": [] }),
                ),
            }
        }
        ("POST", "/api/play-now") => match serde_json::from_slice::<TrackBody>(&req.body) {
            Ok(b) => {
                svc.engine.play_queue(vec![b.track], 0);
                let _ = svc.app.emit_to(MAIN_WINDOW_LABEL, "tv-auto-cinema", true);
                json_response("200 OK", &json!({ "ok": true }))
            }
            Err(e) => json_response("400 Bad Request", &json!({ "error": e.to_string() })),
        },
        ("POST", "/api/play-queue") => match serde_json::from_slice::<PlayQueueBody>(&req.body) {
            Ok(b) if !b.tracks.is_empty() => {
                let idx = b.start_index.min(b.tracks.len().saturating_sub(1));
                svc.engine.play_queue(b.tracks, idx);
                let _ = svc.app.emit_to(MAIN_WINDOW_LABEL, "tv-auto-cinema", true);
                json_response("200 OK", &json!({ "ok": true }))
            }
            Ok(_) => json_response("400 Bad Request", &json!({ "error": "Empty track list" })),
            Err(e) => json_response("400 Bad Request", &json!({ "error": e.to_string() })),
        },
        ("POST", "/api/play-next") => match serde_json::from_slice::<TrackBody>(&req.body) {
            Ok(b) => {
                svc.engine.play_next(b.track);
                json_response("200 OK", &json!({ "ok": true }))
            }
            Err(e) => json_response("400 Bad Request", &json!({ "error": e.to_string() })),
        },
        ("POST", "/api/queue/jump") => match serde_json::from_slice::<JumpBody>(&req.body) {
            Ok(b) => {
                svc.engine.play_queue_index(b.index);
                json_response("200 OK", &json!({ "ok": true }))
            }
            Err(e) => json_response("400 Bad Request", &json!({ "error": e.to_string() })),
        },
        ("POST", "/api/auth/open-tv-login") => {
            let select = serde_json::from_slice::<OpenTvLoginBody>(&req.body)
                .map(|b| b.select_account)
                .unwrap_or(false);
            let _ = svc
                .app
                .emit_to(MAIN_WINDOW_LABEL, "android-open-google-login", select);
            json_response("200 OK", &json!({ "ok": true }))
        }
        ("POST", "/api/auth/device-start") => match Box::pin(svc.ytm.start_oauth_device_login()).await
        {
            Ok(code) => {
                let resp_val = json!({
                    "ok": true,
                    "verification_url": code.verification_url,
                    "user_code": code.user_code,
                    "expires_in": code.expires_in,
                    "interval": code.interval,
                });
                if let Ok(mut g) = svc.oauth_pending.lock() {
                    *g = Some(code);
                }
                json_response("200 OK", &resp_val)
            }
            Err(err) => json_response(
                "500 Internal Server Error",
                &json!({ "ok": false, "error": err.to_string() }),
            ),
        },
        ("GET", "/api/auth/device-poll") => {
            let pending = svc
                .oauth_pending
                .lock()
                .ok()
                .and_then(|g| g.clone());
            let Some(code) = pending else {
                return json_response(
                    "400 Bad Request",
                    &json!({ "ok": false, "error": "No pending device sign-in code" }),
                );
            };
            match Box::pin(svc.ytm.poll_oauth_device_login(&code)).await {
                Ok(true) => {
                    if let Ok(mut g) = svc.oauth_pending.lock() {
                        *g = None;
                    }
                    let status = svc.auth.enrich_auth_status(svc.ytm.auth_status());
                    let _ = svc.app.emit_to(MAIN_WINDOW_LABEL, "auth:changed", &status);
                    if let Some(c) = svc.app.try_state::<Arc<crate::connect::ConnectService>>() {
                        c.notify_config_or_auth_changed();
                    }
                    json_response("200 OK", &json!({ "ok": true, "signed_in": true }))
                }
                Ok(false) => json_response("200 OK", &json!({ "ok": true, "signed_in": false })),
                Err(err) => {
                    if let Ok(mut g) = svc.oauth_pending.lock() {
                        *g = None;
                    }
                    json_response(
                        "400 Bad Request",
                        &json!({ "ok": false, "error": err.to_string() }),
                    )
                }
            }
        }
        ("POST", "/api/auth/cookies") => match serde_json::from_slice::<CookiesBody>(&req.body) {
            Ok(b) => match Box::pin(svc.auth.sign_in_with_pasted_cookies(
                &svc.app,
                &svc.ytm,
                &b.cookies,
            ))
            .await
            {
                Ok(status) => json_response("200 OK", &json!({ "ok": true, "auth": status })),
                Err(err) => json_response(
                    "400 Bad Request",
                    &json!({ "ok": false, "error": err.to_string() }),
                ),
            },
            Err(e) => json_response("400 Bad Request", &json!({ "error": e.to_string() })),
        },
        ("POST", "/api/connect-config") => match serde_json::from_slice::<ConnectConfigBody>(&req.body) {
            Ok(b) => {
                let updated = svc.cache.update_settings(|s| {
                    if let Some(ref url) = b.relay_url {
                        s.connect_relay_url = crate::connect::sanitize_relay_url_input(url);
                    }
                    if let Some(ref name) = b.device_name {
                        s.connect_device_name = name.trim().chars().take(48).collect();
                    }
                });
                if let Some(c) = svc.app.try_state::<Arc<crate::connect::ConnectService>>() {
                    c.notify_config_or_auth_changed();
                }
                let _ = svc
                    .app
                    .emit_to(MAIN_WINDOW_LABEL, "settings-updated", &updated);
                json_response(
                    "200 OK",
                    &json!({
                        "ok": true,
                        "relay_url": updated.connect_relay_url,
                        "device_name": updated.connect_device_name
                    }),
                )
            }
            Err(e) => json_response("400 Bad Request", &json!({ "ok": false, "error": e.to_string() })),
        },
        _ => json_response("404 Not Found", &json!({ "error": "Not found" })),
    }
}

/// Self-contained 4-tab Apple Music iOS-inspired mobile Safari / Chrome remote UI served directly from the TV over Wi-Fi.
pub const REMOTE_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,viewport-fit=cover" />
<meta name="apple-mobile-web-app-capable" content="yes" />
<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent" />
<meta name="referrer" content="no-referrer" />
<meta name="theme-color" content="#07070c" />
<title>YouTube Music TV Remote</title>
<style>
  :root{
    --bg:#07070c;--glass:rgba(24,25,36,.72);--glass-hi:rgba(255,255,255,.09);
    --accent:#ff375f;--text:#f8f9fc;--muted:rgba(248,249,252,.58);--border:rgba(255,255,255,.10);
    --r:225;--g:48;--b:92;--r2:78;--g2:96;--b2:220;
    --ease:cubic-bezier(.22,1,.36,1);
  }
  *{box-sizing:border-box;-webkit-tap-highlight-color:transparent}
  html,body{margin:0;padding:0;min-height:100%;background:var(--bg);color:var(--text);font-family:-apple-system,BlinkMacSystemFont,"SF Pro Display","SF Pro Text","Inter","Segoe UI",Roboto,sans-serif;-webkit-font-smoothing:antialiased}
  body{padding:calc(12px + env(safe-area-inset-top)) 16px calc(92px + env(safe-area-inset-bottom));max-width:540px;margin-inline:auto;position:relative;overflow-x:hidden}

  /* Dynamic Cover-Colored Ambient Backdrop (900ms smooth color morph!) */
  .amb-bg{
    position:fixed;inset:-15%;z-index:-1;pointer-events:none;
    background:
      radial-gradient(ellipse 75% 58% at 22% 10%, rgba(var(--r),var(--g),var(--b),.34) 0%, rgba(var(--r),var(--g),var(--b),.11) 46%, transparent 74%),
      radial-gradient(ellipse 68% 58% at 84% 82%, rgba(var(--r2),var(--g2),var(--b2),.24) 0%, transparent 70%),
      #07070c;
    transition:background 900ms ease;
  }

  header{display:flex;align-items:center;justify-content:space-between;margin-bottom:14px;gap:10px}
  .brand{display:flex;align-items:center;gap:8px;font-weight:700;font-size:16px;letter-spacing:-.02em}
  .brand-badge{width:24px;height:24px;border-radius:7px;background:linear-gradient(135deg,#ff2d55,#ff6b81);display:inline-flex;align-items:center;justify-content:center;box-shadow:0 4px 12px rgba(255,45,85,.42)}
  .pill{font-size:11.5px;font-weight:600;color:rgba(255,255,255,.82);background:rgba(255,255,255,.09);border:1px solid var(--border);padding:5px 11px;border-radius:999px;max-width:170px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;backdrop-filter:blur(12px);-webkit-backdrop-filter:blur(12px)}

  .tab-pane{animation:tabFade .28s var(--ease)}
  @keyframes tabFade{from{opacity:0;transform:translateY(6px)}to{opacity:1;transform:none}}

  .glass-card{background:var(--glass);border:1px solid var(--border);border-radius:20px;padding:14px;margin-bottom:14px;backdrop-filter:blur(20px) saturate(140%);-webkit-backdrop-filter:blur(20px) saturate(140%);box-shadow:0 12px 32px rgba(0,0,0,.32)}
  .sec-head{display:flex;align-items:center;justify-content:space-between;margin:2px 2px 10px}
  .sec-title{font-size:12px;font-weight:700;color:rgba(255,255,255,.68);text-transform:uppercase;letter-spacing:.07em;margin:0}

  /* Now Playing Apple Music iOS Stage */
  .np-hero{display:flex;flex-direction:column;align-items:center;padding:6px 4px 14px}
  .np-art-wrap{width:min(278px,72vw);aspect-ratio:1;border-radius:16px;overflow:hidden;background:rgba(255,255,255,.06);box-shadow:0 24px 56px rgba(0,0,0,.62),0 0 0 1px rgba(255,255,255,.08);transition:transform 420ms var(--ease),box-shadow 420ms var(--ease);transform:scale(.92)}
  .np-art-wrap.playing{transform:scale(1);box-shadow:0 28px 64px rgba(0,0,0,.68),0 0 0 1px rgba(255,255,255,.11)}
  .np-art-wrap img{width:100%;height:100%;object-fit:cover;display:block}
  .np-meta-bar{width:100%;display:flex;align-items:center;justify-content:space-between;gap:12px;margin-top:18px;padding:0 2px}
  .np-meta{min-width:0;flex:1}
  .np-title{font-size:19px;font-weight:700;letter-spacing:-.02em;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;color:#fff}
  .np-artist{font-size:14px;font-weight:500;color:var(--muted);margin-top:3px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}

  .icon-circle{width:38px;height:38px;border-radius:50%;border:none;background:rgba(255,255,255,.10);color:rgba(255,255,255,.88);display:inline-flex;align-items:center;justify-content:center;cursor:pointer;position:relative;flex-shrink:0;transition:transform 180ms var(--ease),background 200ms ease,color 200ms ease}
  .icon-circle:active{transform:scale(.92)}
  .icon-circle.active{background:rgba(255,55,95,.24);color:#ff4d6d}
  .icon-circle.active svg.heart-svg{fill:#ff4d6d;stroke:#ff4d6d}
  .icon-circle.rep-one::after{content:"1";position:absolute;top:-2px;right:-2px;width:14px;height:14px;border-radius:50%;background:#fff;color:#07070c;font-size:9px;font-weight:800;display:flex;align-items:center;justify-content:center}

  .prog-wrap{width:100%;margin-top:16px}
  .prog-times{display:flex;justify-content:space-between;font-size:11px;font-weight:600;color:var(--muted);margin-top:5px;font-variant-numeric:tabular-nums;font-family:ui-monospace,SFMono-Regular,Menlo,monospace}
  input[type=range]{-webkit-appearance:none;appearance:none;width:100%;height:4px;border-radius:999px;background:rgba(255,255,255,.20);outline:none;margin:6px 0}
  input[type=range]::-webkit-slider-thumb{-webkit-appearance:none;width:14px;height:14px;border-radius:50%;background:#fff;box-shadow:0 2px 8px rgba(0,0,0,.45);cursor:pointer}

  .transport{width:100%;display:flex;align-items:center;justify-content:space-between;gap:8px;margin-top:16px;padding:0 4px}
  .play-fab{width:58px;height:58px;border-radius:50%;border:none;background:#fff;color:#08090e;display:inline-flex;align-items:center;justify-content:center;cursor:pointer;box-shadow:0 12px 28px rgba(0,0,0,.46);transition:transform 180ms var(--ease)}
  .play-fab:active{transform:scale(.93)}
  .transport-btn{width:44px;height:44px;border-radius:50%;border:none;background:transparent;color:#fff;display:inline-flex;align-items:center;justify-content:center;cursor:pointer;transition:transform 180ms var(--ease),opacity 180ms ease}
  .transport-btn:active{transform:scale(.90);opacity:.75}

  .vol-cinema-row{width:100%;display:flex;align-items:center;gap:10px;margin-top:16px;padding-top:12px;border-top:1px solid rgba(255,255,255,.08)}
  .vol-icon{color:var(--muted);flex-shrink:0;display:inline-flex}
  .cinema-chip{height:30px;padding:0 11px;border-radius:999px;border:1px solid var(--border);background:rgba(255,255,255,.09);color:#fff;font-size:11.5px;font-weight:600;display:inline-flex;align-items:center;gap:5px;cursor:pointer;flex-shrink:0;transition:transform 160ms var(--ease),background 180ms ease}
  .cinema-chip:active{transform:scale(.95)}

  /* Collapsible Queue */
  details.queue-card summary{list-style:none;cursor:pointer;display:flex;align-items:center;justify-content:space-between;font-size:12.5px;font-weight:700;letter-spacing:.06em;text-transform:uppercase;color:rgba(255,255,255,.78);padding:2px 2px}
  details.queue-card summary::-webkit-details-marker{display:none}
  details.queue-card[open] summary{margin-bottom:10px}
  .q-badge{font-size:11px;font-weight:700;padding:2px 8px;border-radius:999px;background:rgba(255,255,255,.10);color:rgba(255,255,255,.82);letter-spacing:0;text-transform:none}

  /* Buttons & Inputs */
  .pill-btn{height:30px;padding:0 12px;border-radius:999px;border:1px solid var(--border);background:rgba(255,255,255,.09);color:#fff;font-size:12px;font-weight:600;cursor:pointer;transition:transform 160ms var(--ease),background 180ms ease}
  .pill-btn.primary{background:var(--accent);border-color:transparent;color:#fff}
  .pill-btn:active{transform:scale(.95)}
  .full-btn{width:100%;height:42px;border-radius:12px;border:1px solid var(--border);background:rgba(255,255,255,.10);color:#fff;font-size:14px;font-weight:600;cursor:pointer;transition:transform 160ms var(--ease)}
  .full-btn.primary{background:var(--accent);border-color:transparent;color:#fff}
  .full-btn:active{transform:scale(.98)}

  .search-wrap{display:flex;align-items:center;gap:8px;background:rgba(255,255,255,.09);border:1px solid var(--border);border-radius:14px;padding:4px 6px 4px 12px;transition:border-color 200ms ease,background 200ms ease}
  .search-wrap:focus-within{border-color:rgba(255,255,255,.35);background:rgba(255,255,255,.12)}
  .search-wrap input{flex:1;min-width:0;height:36px;border:none;background:transparent;color:#fff;font-size:15px;outline:none}
  .search-wrap input::placeholder{color:var(--muted)}
  .clear-btn{width:28px;height:28px;border-radius:50%;border:none;background:rgba(255,255,255,.14);color:#fff;display:inline-flex;align-items:center;justify-content:center;cursor:pointer;flex-shrink:0}
  textarea{width:100%;background:rgba(0,0,0,.28);border:1px solid var(--border);border-radius:12px;color:#fff;padding:10px 12px;font-size:13.5px;outline:none;font-family:ui-monospace,Menlo,monospace}

  /* Suggestion & Recent Chips */
  .chip-row{display:flex;gap:7px;overflow-x:auto;padding:10px 2px 4px;scrollbar-width:none}
  .chip-row::-webkit-scrollbar{display:none}
  .s-chip{flex:0 0 auto;height:30px;padding:0 12px;border-radius:999px;border:1px solid rgba(255,255,255,.12);background:rgba(255,255,255,.08);color:rgba(255,255,255,.90);font-size:12.5px;font-weight:600;display:inline-flex;align-items:center;gap:6px;cursor:pointer;white-space:nowrap}
  .s-chip:active{background:rgba(255,255,255,.20)}

  /* Clean Tappable Track Rows (+ Subtle Circular `+` Play Next Icon) */
  .list{display:flex;flex-direction:column;gap:4px}
  .scroll-list{max-height:330px;overflow-y:auto}
  .row{display:flex;align-items:center;gap:11px;padding:7px 8px;border-radius:12px;background:transparent;cursor:pointer;transition:background 160ms ease}
  .row:active{background:rgba(255,255,255,.10)}
  .row.playing{background:rgba(255,55,95,.16)}
  .row img{width:46px;height:46px;border-radius:9px;object-fit:cover;background:rgba(255,255,255,.08);flex-shrink:0}
  .row img.round{border-radius:50%}
  .row-meta{min-width:0;flex:1}
  .row-t{font-size:14.5px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;color:#fff}
  .row.playing .row-t{color:#ff5c7c}
  .row-a{font-size:12.5px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;margin-top:2px}
  .add-next-btn{width:30px;height:30px;border-radius:50%;border:none;background:rgba(255,255,255,.09);color:rgba(255,255,255,.84);display:inline-flex;align-items:center;justify-content:center;cursor:pointer;flex-shrink:0;transition:transform 150ms var(--ease),background 150ms ease}
  .add-next-btn:active{transform:scale(.90);background:rgba(255,255,255,.22)}

  /* Horizontal Square-Art Cover Carousels */
  .cover-strip{display:flex;gap:12px;overflow-x:auto;padding:2px 2px 6px;scrollbar-width:none}
  .cover-strip::-webkit-scrollbar{display:none}
  .cover-card{flex:0 0 132px;width:132px;cursor:pointer}
  .cover-card img{width:132px;height:132px;border-radius:12px;object-fit:cover;background:rgba(255,255,255,.08);display:block;box-shadow:0 8px 20px rgba(0,0,0,.42)}
  .cover-card img.round{border-radius:50%}
  .cover-t{font-size:13px;font-weight:600;margin-top:7px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;color:#fff}
  .cover-s{font-size:11.5px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;margin-top:1px}

  .hint{font-size:12.5px;color:var(--muted);line-height:1.45;margin:4px 0 8px}
  .status{font-size:12.5px;margin-top:8px;min-height:16px;color:var(--muted)}
  .ok{color:#4ade80}.err{color:#ff6b81}
  .code-box{background:rgba(0,0,0,.32);border:1px solid rgba(255,55,95,.42);border-radius:14px;padding:12px;margin-top:10px;text-align:center}
  .code-val{font-size:24px;font-weight:800;letter-spacing:.14em;color:#fff;font-family:ui-monospace,Menlo,monospace;margin:6px 0}
  .code-link{color:#ff6b81;font-weight:700;text-decoration:underline;word-break:break-all}
  details.adv-auth summary{cursor:pointer;color:var(--muted);font-size:12.5px;font-weight:600;padding:8px 0 4px}

  /* Floating Frosted Apple iOS Bottom Navigation Dock */
  .bottom-nav{
    position:fixed;left:12px;right:12px;bottom:calc(10px + env(safe-area-inset-bottom));
    max-width:516px;margin-inline:auto;z-index:30;
    background:rgba(22,23,32,.80);border:1px solid rgba(255,255,255,.13);
    border-radius:22px;padding:5px;display:grid;grid-template-columns:repeat(4,1fr);gap:4px;
    backdrop-filter:blur(24px) saturate(160%);-webkit-backdrop-filter:blur(24px) saturate(160%);
    box-shadow:0 14px 36px rgba(0,0,0,.55);
  }
  .nav-btn{
    display:flex;flex-direction:column;align-items:center;justify-content:center;gap:3px;
    padding:7px 4px;border:none;border-radius:16px;background:transparent;
    color:rgba(255,255,255,.58);font-size:10.5px;font-weight:600;cursor:pointer;
    transition:background 220ms var(--ease),color 200ms ease,transform 160ms var(--ease);
  }
  .nav-btn:active{transform:scale(.95)}
  .nav-btn.active{background:rgba(255,55,95,.20);color:#fff}
  .nav-btn.active svg{color:#ff4d6d}
  .hidden{display:none!important}
</style>
</head>
<body>
<div class="amb-bg" id="amb-bg"></div>

<header>
  <div class="brand">
    <span class="brand-badge">
      <svg width="13" height="13" viewBox="0 0 24 24" fill="#fff"><path d="M8 5v14l11-7z"/></svg>
    </span>
    <span>YT Music TV</span>
  </div>
  <div class="pill" id="auth-pill">Connecting...</div>
</header>

<!-- TAB 1: NOW PLAYING & COLLAPSIBLE QUEUE -->
<div id="tab-np" class="tab-pane">
  <section class="glass-card">
    <div class="np-hero">
      <div class="np-art-wrap" id="np-art-wrap">
        <img id="np-art" src="" referrerpolicy="no-referrer" onerror="artFb(this)" alt="" />
      </div>
      <div class="np-meta-bar">
        <div class="np-meta">
          <div class="np-title" id="np-title">Nothing playing</div>
          <div class="np-artist" id="np-artist">Pick a song from Home or Search</div>
        </div>
        <button class="icon-circle" id="btn-like" aria-label="Like" onclick="cmd('/api/like')">
          <svg class="heart-svg" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20.84 4.61a5.5 5.5 0 0 0-7.78 0L12 5.67l-1.06-1.06a5.5 5.5 0 0 0-7.78 7.78l1.06 1.06L12 21.23l7.78-7.78 1.06-1.06a5.5 5.5 0 0 0 0-7.78z"/></svg>
        </button>
      </div>

      <div class="prog-wrap">
        <input type="range" id="seek" min="0" max="100" value="0" />
        <div class="prog-times">
          <span id="t-cur">0:00</span>
          <span id="t-dur">-0:00</span>
        </div>
      </div>

      <div class="transport">
        <button class="icon-circle" id="btn-shuf" aria-label="Shuffle" onclick="cmd('/api/shuffle')">
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="16 3 21 3 21 8"/><line x1="4" y1="20" x2="21" y2="3"/><polyline points="21 16 21 21 16 21"/><line x1="15" y1="15" x2="21" y2="21"/><line x1="4" y1="4" x2="9" y2="9"/></svg>
        </button>
        <button class="transport-btn" aria-label="Previous" onclick="cmd('/api/prev')">
          <svg width="26" height="26" viewBox="0 0 24 24" fill="currentColor"><path d="M6 6h2v12H6zm3.5 6l8.5 6V6z"/></svg>
        </button>
        <button class="play-fab" id="btn-play" aria-label="Play or Pause" onclick="cmd('/api/play-pause')">
          <svg id="ic-play" width="26" height="26" viewBox="0 0 24 24" fill="currentColor"><path d="M8 5v14l11-7z"/></svg>
          <svg id="ic-pause" class="hidden" width="26" height="26" viewBox="0 0 24 24" fill="currentColor"><path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z"/></svg>
        </button>
        <button class="transport-btn" aria-label="Next" onclick="cmd('/api/next')">
          <svg width="26" height="26" viewBox="0 0 24 24" fill="currentColor"><path d="M6 18l8.5-6L6 6v12zM16 6v12h2V6h-2z"/></svg>
        </button>
        <button class="icon-circle" id="btn-rep" aria-label="Repeat" onclick="cmd('/api/repeat')">
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="17 1 21 5 17 9"/><path d="M3 11V9a4 4 0 0 1 4-4h14"/><polyline points="7 23 3 19 7 15"/><path d="M21 13v2a4 4 0 0 1-4 4H3"/></svg>
        </button>
      </div>

      <div class="vol-cinema-row">
        <span class="vol-icon">
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/></svg>
        </span>
        <input type="range" id="vol" min="0" max="100" value="85" />
        <button class="cinema-chip" onclick="cmd('/api/cinema-toggle')">
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="14" rx="2"/><line x1="8" y1="21" x2="16" y2="21"/></svg>
          <span>TV Cinema</span>
        </button>
      </div>
    </div>
  </section>

  <details class="glass-card queue-card" id="queue-details" open>
    <summary>
      <span>Up Next</span>
      <span class="q-badge" id="q-count">0</span>
    </summary>
    <div class="list scroll-list" id="queue-list"><div class="hint">Queue is empty.</div></div>
  </details>
</div>

<!-- TAB 2: HOME PICKS & DAILY MIXES -->
<div id="tab-home" class="tab-pane hidden">
  <section class="glass-card hidden" id="home-mixes-card">
    <div class="sec-head">
      <div class="sec-title">Daily Mixes &amp; Playlists</div>
    </div>
    <div class="cover-strip" id="home-mixes"></div>
  </section>
  <section class="glass-card">
    <div class="sec-head">
      <div class="sec-title">Quick Picks</div>
      <button class="pill-btn" onclick="loadHome(true)">Refresh</button>
    </div>
    <div class="status" id="home-status"></div>
    <div class="list" id="home-picks"></div>
  </section>
</div>

<!-- TAB 3: LIVE SEARCH (RECENT + AUTOCOMPLETE + INSTANT MATCHES + FULL RESULTS) -->
<div id="tab-search" class="tab-pane hidden">
  <section class="glass-card">
    <form class="search-wrap" onsubmit="doSearch(event)">
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="rgba(255,255,255,.58)" stroke-width="2.2" stroke-linecap="round"><circle cx="11" cy="11" r="7.5"/><path d="M20 20l-4.2-4.2"/></svg>
      <input type="text" id="q" placeholder="Songs, artists, playlists..." autocomplete="off" spellcheck="false" />
      <button type="button" id="q-clear" class="clear-btn hidden" aria-label="Clear" onclick="clearSearchInput()">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M18 6L6 18M6 6l12 12"/></svg>
      </button>
      <button class="pill-btn primary" type="submit">Go</button>
    </form>

    <div id="search-chips-wrap" class="hidden">
      <div class="chip-row" id="search-chips"></div>
    </div>

    <div class="status" id="search-status"></div>
    <div id="search-instant-wrap" class="hidden" style="margin-top:4px">
      <div class="sec-head"><div class="sec-title">Top Matches</div></div>
      <div class="list" id="search-instant-list"></div>
    </div>

    <div id="search-results-wrap" class="hidden" style="margin-top:6px">
      <div class="sec-head"><div class="sec-title">Songs</div></div>
      <div class="list" id="search-list"></div>
    </div>

    <div id="search-pl-wrap" class="hidden" style="margin-top:14px">
      <div class="sec-head"><div class="sec-title">Playlists</div></div>
      <div class="cover-strip" id="search-pl-list"></div>
    </div>
  </section>
</div>

<!-- TAB 4: LIBRARY & GOOGLE SIGN-IN -->
<div id="tab-library" class="tab-pane hidden">
  <section class="glass-card">
    <div class="sec-head">
      <div class="sec-title">Your Library</div>
      <button class="pill-btn" onclick="loadLibrary(true)">Sync</button>
    </div>
    <div id="lib-list" class="cover-strip"><div class="hint">Tap Sync or Sign in below to browse your playlists.</div></div>
  </section>

  <section class="glass-card hidden" id="pl-detail-card">
    <div class="sec-head">
      <div class="sec-title" id="pl-detail-title">Playlist</div>
      <button class="pill-btn primary" onclick="playCurrentPlaylist(0)">Play All</button>
    </div>
    <div id="pl-detail-tracks" class="list scroll-list"></div>
  </section>

  <section class="glass-card">
    <div class="sec-head"><div class="sec-title">Google Account</div></div>
    <div class="hint" id="auth-summary">Sign in to sync your YouTube Music Library, Liked Songs, and playlists.</div>
    <button class="full-btn primary" style="margin-bottom:8px" onclick="openTvGoogleLogin()">Sign in with Google on TV</button>
    <button class="full-btn" onclick="startDeviceLogin()">Sign in on Phone (Device Code)</button>
    <div id="device-code-box" class="code-box hidden">
      <div class="hint" style="margin:0">Open <a id="device-url" class="code-link" href="https://www.google.com/device" target="_blank" rel="noopener">google.com/device</a> and enter:</div>
      <div class="code-val" id="device-code">---- ----</div>
      <div class="hint" id="device-poll-msg" style="margin:0">Waiting for approval...</div>
    </div>
    <div class="status" id="auth-status"></div>
    <details class="adv-auth">
      <summary>Advanced: Manual Cookie Sign-In</summary>
      <div class="hint">Paste a YouTube Music <code>Cookie</code> header containing <code>SAPISID</code> or <code>__Secure-3PAPISID</code>.</div>
      <textarea id="cookies" rows="3" placeholder="SID=...; SAPISID=...; __Secure-3PAPISID=..."></textarea>
      <button class="full-btn primary" style="margin-top:8px" onclick="submitCookies()">Save Cookie Session</button>
    </details>
  </section>

  <section class="glass-card">
    <div class="sec-head">
      <div class="sec-title">Cross-Device Connect</div>
      <span class="q-badge" id="connect-relay-badge">LAN Only</span>
    </div>
    <div class="hint">Paste your Cloudflare Worker Relay URL to connect this TV with your laptop across any Wi-Fi or router.</div>
    <div class="search-wrap" style="margin-bottom:8px">
      <input id="connect-device-name" type="text" placeholder="TV Device Name (e.g. Living Room TV)" autocomplete="off" />
    </div>
    <div class="search-wrap" style="margin-bottom:10px">
      <input id="connect-relay-url" type="url" placeholder="https://ytm-connect-relay.<user>.workers.dev" autocomplete="off" />
    </div>
    <button class="full-btn primary" onclick="saveConnectConfig()">Save Connect Settings</button>
    <div class="status" id="connect-status"></div>
  </section>
</div>

<nav class="bottom-nav">
  <button class="nav-btn active" id="nav-np" onclick="showTab('np')">
    <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><polygon points="10 8 16 12 10 16 10 8" fill="currentColor" stroke="none"/></svg>
    <span>Playing</span>
  </button>
  <button class="nav-btn" id="nav-home" onclick="showTab('home')">
    <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 10.5L12 3l9 7.5"/><path d="M5 9.5V20a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9.5"/></svg>
    <span>Home</span>
  </button>
  <button class="nav-btn" id="nav-search" onclick="showTab('search')">
    <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"><circle cx="11" cy="11" r="7.5"/><path d="M20 20l-4.2-4.2"/></svg>
    <span>Search</span>
  </button>
  <button class="nav-btn" id="nav-library" onclick="showTab('library')">
    <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20"/><path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z"/></svg>
    <span>Library</span>
  </button>
</nav>

<script>
let seeking = false;
let volDragging = false;
let searchResults = [];
let instantTracks = [];
let recentQueries = [];
let homePicks = [];
let homeMixes = [];
let activePlaylistTracks = [];
let devicePollTimer = 0;
let suggestTimer = 0;
let suggestReqId = 0;

let lastQueueSignature = "";
let lastQueueIndex = -1;
let lastTrackId = "";
let lastArtUrl = "";
let lastTitle = "";
let lastArtist = "";
let lastAuthPill = "";
let lastAuthSummary = "";
let lastAmbientSig = "";
let lastIsPlaying = false;
let localPosSecs = 0;
let localDurSecs = 0;
let lastPollAtMs = Date.now();
let pollInFlight = false;
let connectFieldsHydrated = false;

const PLUS_SVG = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>';

function fmt(s){ s = Math.max(0, Math.floor(Number(s)||0)); return Math.floor(s/60) + ":" + String(s%60).padStart(2,"0"); }
function esc(s){ return String(s||"").replace(/[&<>"']/g, c => ({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c])); }
function artUrl(u, size){
  if (!u) return "";
  let s = String(u).trim();
  if (!s) return "";
  if (s.startsWith("//")) s = "https:" + s;
  const sz = size || 160;
  if (/(?:googleusercontent\.com|ggpht\.com)\//i.test(s)) {
    s = s.replace(/=[wsh]\d+(?:-[wsh]\d+)?[^/?#]*$/i, "=w" + sz + "-h" + sz + "-l90-rj");
  }
  return s;
}
function artFb(img){
  if (!img) return;
  const src = img.getAttribute("src") || "";
  if (src.includes("/maxresdefault.jpg") && img.dataset.fb !== "hq") {
    img.dataset.fb = "hq";
    img.src = src.replace("/maxresdefault.jpg", "/hqdefault.jpg");
    return;
  }
  if (src.includes("/sddefault.jpg") && img.dataset.fb !== "hq") {
    img.dataset.fb = "hq";
    img.src = src.replace("/sddefault.jpg", "/hqdefault.jpg");
    return;
  }
  img.style.visibility = "hidden";
}
function showTab(name){
  ["np","home","search","library"].forEach(t => {
    document.getElementById("tab-"+t).classList.toggle("hidden", t!==name);
    document.getElementById("nav-"+t).classList.toggle("active", t===name);
  });
  if (name === "home" && !homePicks.length) loadHome(false);
  if (name === "search") loadRecentSearches();
  if (name === "library") loadLibrary(false);
}
async function cmd(url, body){
  await fetch(url, { method:"POST", headers:{"Content-Type":"application/json"}, body: body ? JSON.stringify(body) : "{}" });
  setTimeout(pollState, 140);
}
function applyAmbient(p){
  const rgb = (p && Array.isArray(p.ambient_rgb) && p.ambient_rgb.length === 3) ? p.ambient_rgb : [225, 48, 92];
  const pal = (p && Array.isArray(p.ambient_palette) && p.ambient_palette.length >= 2 && Array.isArray(p.ambient_palette[1])) ? p.ambient_palette[1] : [78, 96, 220];
  const sig = rgb.join(",") + "|" + pal.join(",");
  if (sig === lastAmbientSig) return;
  lastAmbientSig = sig;
  const root = document.documentElement.style;
  root.setProperty("--r", rgb[0]); root.setProperty("--g", rgb[1]); root.setProperty("--b", rgb[2]);
  root.setProperty("--r2", pal[0]); root.setProperty("--g2", pal[1]); root.setProperty("--b2", pal[2]);
}
function syncProgressUi(pos, dur){
  const curEl = document.getElementById("t-cur");
  const durEl = document.getElementById("t-dur");
  const curText = fmt(pos);
  const remText = "-" + fmt(Math.max(0, dur - pos));
  if (curEl.textContent !== curText) curEl.textContent = curText;
  if (durEl.textContent !== remText) durEl.textContent = remText;
  if (!seeking) {
    const sk = document.getElementById("seek");
    const maxVal = Math.max(1, Math.floor(dur));
    if (Number(sk.max) !== maxVal) sk.max = maxVal;
    const nextVal = Math.min(maxVal, Math.floor(pos));
    if (Number(sk.value) !== nextVal) sk.value = nextVal;
  }
}
async function pollState(){
  if (pollInFlight) return;
  pollInFlight = true;
  try {
    const r = await fetch("/api/state");
    const d = await r.json();
    const p = d.player || {};
    const a = d.auth || {};
    applyAmbient(p);

    const authPillText = a.signed_in ? (a.account_name || "Signed In") : "Guest";
    if (authPillText !== lastAuthPill) {
      lastAuthPill = authPillText;
      document.getElementById("auth-pill").textContent = authPillText;
    }
    const authSummaryText = a.signed_in
      ? ("Signed in as " + (a.account_name || "Google Account"))
      : "Sign in on TV or via Google Device Code to sync your Library & Liked Songs.";
    if (authSummaryText !== lastAuthSummary) {
      lastAuthSummary = authSummaryText;
      document.getElementById("auth-summary").textContent = authSummaryText;
    }
    const t = p.current_track || null;
    const trackId = t ? String(t.id || "") : "";
    const titleText = t ? (t.title || "Unknown") : "Nothing playing";
    const artistText = t ? (t.artist || "") : "Pick a song from Home or Search";
    if (trackId !== lastTrackId || titleText !== lastTitle) {
      lastTitle = titleText;
      document.getElementById("np-title").textContent = titleText;
    }
    if (trackId !== lastTrackId || artistText !== lastArtist) {
      lastArtist = artistText;
      document.getElementById("np-artist").textContent = artistText;
    }
    lastTrackId = trackId;

    const npArt = (t && t.artwork_url) ? artUrl(t.artwork_url, 600) : "";
    if (npArt !== lastArtUrl) {
      lastArtUrl = npArt;
      const artEl = document.getElementById("np-art");
      artEl.dataset.fb = "";
      artEl.style.visibility = npArt ? "visible" : "hidden";
      if (npArt) artEl.src = npArt;
      else artEl.removeAttribute("src");
    }

    lastIsPlaying = Boolean(p.is_playing);
    document.getElementById("np-art-wrap").classList.toggle("playing", lastIsPlaying);
    document.getElementById("ic-play").classList.toggle("hidden", lastIsPlaying);
    document.getElementById("ic-pause").classList.toggle("hidden", !lastIsPlaying);
    document.getElementById("btn-like").classList.toggle("active", Boolean(t && t.is_liked));
    document.getElementById("btn-shuf").classList.toggle("active", Boolean(p.shuffle));
    const repBtn = document.getElementById("btn-rep");
    const repMode = String(p.repeat || "off").toLowerCase();
    repBtn.classList.toggle("active", repMode !== "off");
    repBtn.classList.toggle("rep-one", repMode === "one");

    localDurSecs = Math.max(0, Number(p.duration_secs) || (t ? Number(t.duration_secs) : 0) || 0);
    localPosSecs = Math.max(0, Number(p.position_secs) || 0);
    lastPollAtMs = Date.now();
    syncProgressUi(localPosSecs, localDurSecs);

    if (!volDragging) {
      const volPct = Math.round((Number(p.volume) || 0) * 100);
      const vlEl = document.getElementById("vol");
      if (Number(vlEl.value) !== volPct) vlEl.value = volPct;
    }
    const c = d.connect || null;
    if (c) {
      const badge = document.getElementById("connect-relay-badge");
      if (badge) {
        const st = String(c.relay_status || "disabled");
        badge.textContent = st === "connected" ? "Cloud Connected" : st === "connecting" ? "Connecting..." : st === "error" ? "Relay Error" : "LAN Only";
      }
      if (!connectFieldsHydrated) {
        connectFieldsHydrated = true;
        const nameEl = document.getElementById("connect-device-name");
        const urlEl = document.getElementById("connect-relay-url");
        if (nameEl && !nameEl.value) nameEl.value = c.device_name || "";
        if (urlEl && !urlEl.value) urlEl.value = c.relay_url || "";
      }
    }
    renderQueue(p.queue || [], typeof p.queue_index === "number" ? p.queue_index : -1, p.queue_version);
  } catch {} finally {
    pollInFlight = false;
  }
}
function renderQueue(q, idx, queueVersion){
  const el = document.getElementById("queue-list");
  const cnt = document.getElementById("q-count");
  if (cnt && cnt.textContent !== String(q.length)) cnt.textContent = String(q.length);
  const sig = String(queueVersion == null ? "" : queueVersion) + ":" + q.length + ":" + (q[0] ? (q[0].id || "") : "") + ":" + (q[q.length - 1] ? (q[q.length - 1].id || "") : "");
  if (sig !== lastQueueSignature) {
    lastQueueSignature = sig;
    lastQueueIndex = idx;
    if (!q.length) {
      el.innerHTML = '<div class="hint">Queue is empty.</div>';
      return;
    }
    el.innerHTML = q.slice(0, 60).map((t, i) => `
      <div class="row ${i===idx ? 'playing' : ''}" data-qrow="${i}" onclick="cmd('/api/queue/jump',{index:${i}})">
        <img src="${esc(artUrl(t.artwork_url,160))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" />
        <div class="row-meta"><div class="row-t">${esc(t.title)}</div><div class="row-a">${esc(t.artist)}</div></div>
      </div>`).join("");
    return;
  }
  if (idx !== lastQueueIndex) {
    lastQueueIndex = idx;
    const rows = el.querySelectorAll(".row");
    for (let i = 0; i < rows.length; i++) {
      rows[i].classList.toggle("playing", i === idx);
    }
  }
}
async function loadHome(force){
  const st = document.getElementById("home-status");
  if (!force && homePicks.length) return;
  st.textContent = "Loading Home...";
  try {
    const r = await fetch("/api/home");
    const d = await r.json();
    const h = d.home || {};
    homePicks = (h.quick_picks || []).slice(0, 20);
    st.textContent = homePicks.length ? "" : "No Home picks yet.";
    document.getElementById("home-picks").innerHTML = homePicks.map((t, i) => `
      <div class="row" onclick="playHomePick(${i})">
        <img src="${esc(artUrl(t.artwork_url,160))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" />
        <div class="row-meta"><div class="row-t">${esc(t.title)}</div><div class="row-a">${esc(t.artist)}</div></div>
        <button class="add-next-btn" aria-label="Play Next" onclick="event.stopPropagation();nextHomePick(${i})">${PLUS_SVG}</button>
      </div>`).join("");
    homeMixes = [];
    (h.daily_mixes || []).forEach(m => { if (m.tracks && m.tracks.length) homeMixes.push({ title: m.title, sub: m.subtitle || "Daily Mix", art: m.artwork_url || (m.tracks[0] && m.tracks[0].artwork_url) || "", tracks: m.tracks }); });
    (h.shelves || []).forEach(s => { (s.playlists || []).slice(0, 4).forEach(pl => homeMixes.push({ id: pl.id, title: pl.title, sub: pl.subtitle || s.title, art: pl.artwork_url || "" })); });
    const card = document.getElementById("home-mixes-card");
    if (homeMixes.length) {
      card.classList.remove("hidden");
      document.getElementById("home-mixes").innerHTML = homeMixes.slice(0, 12).map((m, i) => `
        <div class="cover-card" onclick="openHomeMix(${i})">
          <img src="${esc(artUrl(m.art,280))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" />
          <div class="cover-t">${esc(m.title)}</div>
          <div class="cover-s">${esc(m.sub)}</div>
        </div>`).join("");
    }
  } catch (e) { st.textContent = "Home error: " + e; }
}
function playHomePick(i){ if(homePicks.length) { cmd("/api/play-queue", {tracks: homePicks, start_index: i}); showTab("np"); } }
function nextHomePick(i){ if(homePicks[i]) cmd("/api/play-next", {track: homePicks[i]}); }
function openHomeMix(i){
  const m = homeMixes[i];
  if (!m) return;
  if (m.tracks && m.tracks.length) { cmd("/api/play-queue", {tracks: m.tracks, start_index: 0}); showTab("np"); }
  else if (m.id) { showTab("library"); openPlaylist(m.id, m.title); }
}
function renderSearchChips(items, isSug){
  const wrap = document.getElementById("search-chips-wrap");
  const row = document.getElementById("search-chips");
  const list = Array.isArray(items) ? items.filter(Boolean).slice(0, 6) : [];
  if (!list.length) { wrap.classList.add("hidden"); row.innerHTML = ""; return; }
  const ic = isSug
    ? '<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><circle cx="11" cy="11" r="7.5"/><path d="M20 20l-4.2-4.2"/></svg>'
    : '<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"><circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15.5 14"/></svg>';
  row.innerHTML = list.map(term => `<button type="button" class="s-chip" onclick="pickSearchChip('${esc(term).replace(/'/g,"&#39;")}')">${ic}<span>${esc(term)}</span></button>`).join("");
  wrap.classList.remove("hidden");
}
async function loadRecentSearches(){
  try {
    const r = await fetch("/api/recent-searches");
    const list = await r.json();
    recentQueries = Array.isArray(list) ? list : [];
    const inp = document.getElementById("q");
    if (!inp.value.trim()) renderSearchChips(recentQueries, false);
  } catch {}
}
function pickSearchChip(term){
  const inp = document.getElementById("q");
  inp.value = term;
  document.getElementById("q-clear").classList.toggle("hidden", !term);
  runFullSearch(term);
}
function clearSearchInput(){
  const inp = document.getElementById("q");
  inp.value = "";
  document.getElementById("q-clear").classList.add("hidden");
  document.getElementById("search-status").textContent = "";
  document.getElementById("search-instant-wrap").classList.add("hidden");
  document.getElementById("search-results-wrap").classList.add("hidden");
  document.getElementById("search-pl-wrap").classList.add("hidden");
  renderSearchChips(recentQueries, false);
  inp.focus();
}
async function doSearch(ev){
  ev.preventDefault();
  const q = document.getElementById("q").value.trim();
  if (q) runFullSearch(q);
}
async function runFullSearch(q){
  clearTimeout(suggestTimer);
  suggestReqId++;
  const st = document.getElementById("search-status");
  st.textContent = "Searching...";
  document.getElementById("search-instant-wrap").classList.add("hidden");
  try {
    const r = await fetch("/api/search?q=" + encodeURIComponent(q));
    const d = await r.json();
    searchResults = d.tracks || [];
    const pls = d.playlists || [];
    st.textContent = searchResults.length ? "" : "No tracks found.";
    const resWrap = document.getElementById("search-results-wrap");
    if (searchResults.length) {
      resWrap.classList.remove("hidden");
      document.getElementById("search-list").innerHTML = searchResults.slice(0, 25).map((t, i) => `
        <div class="row" onclick="playSearch(${i})">
          <img src="${esc(artUrl(t.artwork_url,160))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" />
          <div class="row-meta"><div class="row-t">${esc(t.title)}</div><div class="row-a">${esc(t.artist)}</div></div>
          <button class="add-next-btn" aria-label="Play Next" onclick="event.stopPropagation();nextSearch(${i})">${PLUS_SVG}</button>
        </div>`).join("");
    } else { resWrap.classList.add("hidden"); }
    const plWrap = document.getElementById("search-pl-wrap");
    if (pls.length) {
      plWrap.classList.remove("hidden");
      document.getElementById("search-pl-list").innerHTML = pls.slice(0, 10).map(pl => `
        <div class="cover-card" onclick="showTab('library');openPlaylist('${esc(pl.id)}','${esc(pl.title)}')">
          <img src="${esc(artUrl(pl.artwork_url,280))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" />
          <div class="cover-t">${esc(pl.title)}</div>
          <div class="cover-s">${esc(pl.subtitle||'Playlist')}</div>
        </div>`).join("");
    } else { plWrap.classList.add("hidden"); }
    loadRecentSearches();
  } catch (e) { st.textContent = "Search failed: " + e; }
}
function playSearch(i){ if(searchResults[i]) { cmd("/api/play-now", {track: searchResults[i]}); showTab("np"); } }
function nextSearch(i){ if(searchResults[i]) cmd("/api/play-next", {track: searchResults[i]}); }
function playInstant(i){ if(instantTracks[i]) { cmd("/api/play-now", {track: instantTracks[i]}); showTab("np"); } }
function nextInstant(i){ if(instantTracks[i]) cmd("/api/play-next", {track: instantTracks[i]}); }

const qInput = document.getElementById("q");
qInput.addEventListener("input", () => {
  const val = qInput.value.trim();
  document.getElementById("q-clear").classList.toggle("hidden", !val);
  clearTimeout(suggestTimer);
  if (!val) {
    suggestReqId++;
    document.getElementById("search-instant-wrap").classList.add("hidden");
    renderSearchChips(recentQueries, false);
    return;
  }
  const reqId = ++suggestReqId;
  suggestTimer = setTimeout(async () => {
    try {
      const r = await fetch("/api/suggest?q=" + encodeURIComponent(val));
      const d = await r.json();
      if (reqId !== suggestReqId || qInput.value.trim() !== val) return;
      renderSearchChips(d.suggestions || [], true);
      instantTracks = (d.tracks || []).slice(0, 8);
      const wrap = document.getElementById("search-instant-wrap");
      if (instantTracks.length) {
        wrap.classList.remove("hidden");
        document.getElementById("search-results-wrap").classList.add("hidden");
        document.getElementById("search-pl-wrap").classList.add("hidden");
        document.getElementById("search-status").textContent = "";
        document.getElementById("search-instant-list").innerHTML = instantTracks.map((t, i) => `
          <div class="row" onclick="playInstant(${i})">
            <img src="${esc(artUrl(t.artwork_url,160))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" />
            <div class="row-meta"><div class="row-t">${esc(t.title)}</div><div class="row-a">${esc(t.artist)}</div></div>
            <button class="add-next-btn" aria-label="Play Next" onclick="event.stopPropagation();nextInstant(${i})">${PLUS_SVG}</button>
          </div>`).join("");
      } else {
        wrap.classList.add("hidden");
      }
    } catch {}
  }, 220);
});

async function loadLibrary(){
  const list = document.getElementById("lib-list");
  try {
    const r = await fetch("/api/library");
    const d = await r.json();
    const lib = d.library || {};
    const cards = [];
    if (lib.liked_tracks && lib.liked_tracks.length) {
      const firstArt = (lib.liked_tracks[0] && lib.liked_tracks[0].artwork_url) || "";
      cards.push(`<div class="cover-card" onclick="openPlaylist('LM','Liked Music')"><img src="${esc(artUrl(firstArt,280))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" /><div class="cover-t">Liked Music</div><div class="cover-s">${lib.liked_tracks.length} songs</div></div>`);
    }
    (lib.playlists || []).slice(0, 30).forEach(pl => {
      cards.push(`<div class="cover-card" onclick="openPlaylist('${esc(pl.id)}','${esc(pl.title)}')"><img src="${esc(artUrl(pl.artwork_url,280))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" /><div class="cover-t">${esc(pl.title)}</div><div class="cover-s">${esc(pl.subtitle || (pl.track_count ? pl.track_count + ' tracks' : 'Playlist'))}</div></div>`);
    });
    list.innerHTML = cards.length ? cards.join("") : '<div class="hint">No playlists yet. Sign in with Google below!</div>';
  } catch {}
}
async function openPlaylist(id, title){
  const card = document.getElementById("pl-detail-card");
  card.classList.remove("hidden");
  document.getElementById("pl-detail-title").textContent = title || "Playlist";
  document.getElementById("pl-detail-tracks").innerHTML = '<div class="hint">Loading tracks...</div>';
  try {
    const r = await fetch("/api/playlist?id=" + encodeURIComponent(id));
    const d = await r.json();
    activePlaylistTracks = (d.playlist && d.playlist.tracks) ? d.playlist.tracks : [];
    if (d.playlist && d.playlist.title) document.getElementById("pl-detail-title").textContent = d.playlist.title;
    document.getElementById("pl-detail-tracks").innerHTML = activePlaylistTracks.length
      ? activePlaylistTracks.slice(0, 60).map((t, i) => `
        <div class="row" onclick="playCurrentPlaylist(${i})">
          <img src="${esc(artUrl(t.artwork_url,160))}" referrerpolicy="no-referrer" onerror="artFb(this)" loading="lazy" alt="" />
          <div class="row-meta"><div class="row-t">${esc(t.title)}</div><div class="row-a">${esc(t.artist)}</div></div>
          <button class="add-next-btn" aria-label="Play Next" onclick="event.stopPropagation();nextPlaylistTrack(${i})">${PLUS_SVG}</button>
        </div>`).join("")
      : '<div class="hint">No tracks in this playlist.</div>';
  } catch (e) { document.getElementById("pl-detail-tracks").innerHTML = '<div class="hint err">Failed: ' + esc(e) + '</div>'; }
}
function playCurrentPlaylist(idx){
  if (!activePlaylistTracks.length) return;
  cmd("/api/play-queue", { tracks: activePlaylistTracks.slice(0, 100), start_index: idx || 0 });
  showTab("np");
}
function nextPlaylistTrack(idx){
  if (activePlaylistTracks[idx]) cmd("/api/play-next", { track: activePlaylistTracks[idx] });
}
async function openTvGoogleLogin(){
  const st = document.getElementById("auth-status");
  await cmd("/api/auth/open-tv-login", { select_account: false });
  st.textContent = "Opened Google Sign-In screen on your TV!";
  st.className = "status ok";
}
async function startDeviceLogin(){
  const st = document.getElementById("auth-status");
  const box = document.getElementById("device-code-box");
  st.textContent = "Requesting Google device code...";
  st.className = "status";
  try {
    const r = await fetch("/api/auth/device-start", { method: "POST" });
    const d = await r.json();
    if (!d.ok) { st.textContent = d.error || "Could not start device sign-in"; st.className = "status err"; return; }
    st.textContent = "";
    box.classList.remove("hidden");
    const link = document.getElementById("device-url");
    link.href = d.verification_url || "https://www.google.com/device";
    link.textContent = d.verification_url || "https://www.google.com/device";
    document.getElementById("device-code").textContent = d.user_code || "";
    document.getElementById("device-poll-msg").textContent = "Waiting for Google approval...";
    clearInterval(devicePollTimer);
    devicePollTimer = setInterval(async () => {
      try {
        const pr = await fetch("/api/auth/device-poll");
        const pd = await pr.json();
        if (pd.ok && pd.signed_in) {
          clearInterval(devicePollTimer);
          document.getElementById("device-poll-msg").textContent = "Signed in!";
          st.textContent = "Google Device Sign-In complete!";
          st.className = "status ok";
          pollState();
          loadLibrary(true);
        } else if (!pd.ok) {
          clearInterval(devicePollTimer);
          document.getElementById("device-poll-msg").textContent = pd.error || "Expired";
        }
      } catch {}
    }, Math.max(3, Number(d.interval) || 5) * 1000);
  } catch (e) { st.textContent = "Error: " + e; st.className = "status err"; }
}
async function submitCookies(){
  const raw = document.getElementById("cookies").value.trim();
  const st = document.getElementById("auth-status");
  if (!raw) { st.textContent = "Paste your Cookie header first."; st.className = "status err"; return; }
  st.textContent = "Signing in...";
  st.className = "status";
  try {
    const r = await fetch("/api/auth/cookies", { method:"POST", headers:{"Content-Type":"application/json"}, body: JSON.stringify({cookies: raw}) });
    const d = await r.json();
    if (d.ok) {
      st.textContent = "Signed in as " + (d.auth && d.auth.account_name ? d.auth.account_name : "YouTube Music user") + "!";
      st.className = "status ok";
      document.getElementById("cookies").value = "";
      pollState();
      loadLibrary(true);
    } else { st.textContent = d.error || "Sign-in failed."; st.className = "status err"; }
  } catch (e) { st.textContent = "Error: " + e; st.className = "status err"; }
}
async function saveConnectConfig(){
  const nameVal = (document.getElementById("connect-device-name").value || "").trim();
  const urlVal = (document.getElementById("connect-relay-url").value || "").trim();
  const st = document.getElementById("connect-status");
  st.textContent = "Saving...";
  st.className = "status";
  try {
    const r = await fetch("/api/connect-config", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ device_name: nameVal, relay_url: urlVal })
    });
    const d = await r.json();
    if (d.ok) {
      st.textContent = "Saved! Connect settings applied on TV.";
      st.className = "status ok";
      setTimeout(pollState, 350);
    } else {
      st.textContent = d.error || "Failed to save Connect settings.";
      st.className = "status err";
    }
  } catch (e) { st.textContent = "Error: " + e; st.className = "status err"; }
}
const sk = document.getElementById("seek");
sk.addEventListener("input", () => { seeking = true; document.getElementById("t-cur").textContent = fmt(sk.value); });
sk.addEventListener("change", () => {
  seeking = false;
  localPosSecs = Number(sk.value);
  lastPollAtMs = Date.now();
  cmd("/api/seek", {position_secs: localPosSecs});
});
const vl = document.getElementById("vol");
vl.addEventListener("input", () => { volDragging = true; });
vl.addEventListener("change", () => { volDragging = false; cmd("/api/volume", {volume: Number(vl.value)/100}); });

pollState();
setInterval(pollState, 1600);
setInterval(() => {
  if (!lastIsPlaying || seeking || localDurSecs <= 0) return;
  const elapsed = (Date.now() - lastPollAtMs) / 1000;
  const est = Math.min(localDurSecs, localPosSecs + elapsed);
  syncProgressUi(est, localDurSecs);
}, 1000);
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decodes_and_extracts_search_query_params() {
        assert_eq!(
            extract_query_param("/api/search?q=Linkin+Park+%26+Jay-Z&limit=10", "q").as_deref(),
            Some("Linkin Park & Jay-Z")
        );
        assert_eq!(
            extract_query_param("/api/search?q=%D0%9E%D0%BA%D0%B5%D0%B0%D0%BD+%D0%95%D0%BB%D1%8C%D0%B7%D0%B8", "q").as_deref(),
            Some("Океан Ельзи")
        );
        assert!(extract_query_param("/api/state", "q").is_none());
    }

    #[test]
    fn parses_http_headers_and_builds_valid_mobile_remote_response() {
        let raw = b"POST /api/auth/cookies HTTP/1.1\r\nHost: 192.168.1.5:8765\r\nContent-Length: 18\r\n\r\n{\"cookies\":\"a=1\"}!";
        let (method, path, target, body_start, content_len) =
            parse_http_headers(raw).expect("valid HTTP request");
        assert_eq!(method, "POST");
        assert_eq!(path, "/api/auth/cookies");
        assert_eq!(target, "/api/auth/cookies");
        assert_eq!(content_len, 18);
        assert_eq!(&raw[body_start..body_start + 17], b"{\"cookies\":\"a=1\"}");

        let resp = build_http_response("200 OK", "text/html; charset=utf-8", REMOTE_HTML.as_bytes());
        let text = String::from_utf8(resp).unwrap();
        assert!(text.starts_with("HTTP/1.1 200 OK"));
        assert!(text.contains("/api/auth/open-tv-login"));
        assert!(text.contains("/api/auth/device-start"));
        assert!(text.contains("/api/home"));
        assert!(text.contains("/api/play-queue"));
    }

    #[test]
    fn desktop_remote_url_is_none() {
        #[cfg(not(target_os = "android"))]
        assert!(remote_url().is_none());
    }
}
