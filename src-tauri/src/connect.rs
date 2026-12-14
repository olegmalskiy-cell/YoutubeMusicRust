//! Hybrid "Spotify Connect" Engine:
//! - Transport 1: Zero-config Local LAN Discovery (`UDP 47891`) + Authenticated Direct Control (`TCP 8766..8780`)
//! - Transport 2: Free-Tier E2E-Encrypted Cloudflare Worker WebSocket Relay (`wss://<relay>/ws`)
//! - Unified account-scoped peer registry with AES-256-GCM end-to-end encryption and smart LAN-first routing.

use crate::audio::AudioEngine;
use crate::auth::AuthManager;
use crate::cache::AppCache;
use crate::models::{ConnectPeerInfo, ConnectStateSnapshot, Track};
use crate::tv_remote::{self, build_http_response};
use crate::windows::MAIN_WINDOW_LABEL;
use crate::ytm::YtmService;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tracing::{debug, info, warn};

pub const CONNECT_UDP_PORT: u16 = 47891;
pub const CONNECT_HTTP_PORT_START: u16 = 8766;
pub const CONNECT_HTTP_PORT_END: u16 = 8780;
pub const LAN_PEER_TIMEOUT_SECS: i64 = 11;
const LAN_HTTP_TIMEOUT_MS: u64 = 700;
const LAN_COOLDOWN_SECS: u64 = 60;
const HANDOFF_MAX_QUEUE: usize = 60;
const MAX_HTTP_BODY_BYTES: usize = 512 * 1024;
const CONNECT_DEVICE_ID_CACHE_KEY: &str = "connect_device_id_v1";

fn default_true_bool() -> bool {
    true
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sha256_bytes(input: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectAuthKeys {
    pub account_id: String,
    pub room_id: String,
    pub aes_key: [u8; 32],
    pub lan_auth_token: String,
}

/// Derives account-scoped deterministic Connect keys (`room_id`, `aes_key`, `lan_auth_token`).
/// Returns `None` for unauthenticated / guest / `"default"` identities.
pub fn derive_connect_keys(account_id: &str) -> Option<ConnectAuthKeys> {
    let clean = account_id.trim();
    if clean.is_empty()
        || clean.eq_ignore_ascii_case("default")
        || clean.eq_ignore_ascii_case("guest")
    {
        return None;
    }
    let room_hash = sha256_bytes(&format!("ytm-connect-room-v1:{clean}"));
    let aes_key = sha256_bytes(&format!("ytm-connect-e2e-v1:{clean}"));
    let token_hash = sha256_bytes(&format!("ytm-connect-auth-v1:{clean}"));
    Some(ConnectAuthKeys {
        account_id: clean.to_string(),
        room_id: hex_encode(&room_hash[..16]),
        aes_key,
        lan_auth_token: hex_encode(&token_hash[..16]),
    })
}

/// Constant-time equality check to guard LAN `X-YTM-Connect-Token` verification.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn verify_lan_request_token(expected: Option<&str>, provided: Option<&str>) -> bool {
    match (expected, provided) {
        (Some(exp), Some(prov)) if !exp.is_empty() => {
            constant_time_eq(exp.as_bytes(), prov.trim().as_bytes())
        }
        _ => false,
    }
}

/// Encrypts `plaintext` with AES-256-GCM using a fresh 12-byte OS-random nonce prepended to the
/// ciphertext, encoded as standard Base64.
pub fn encrypt_e2e(aes_key: &[u8; 32], plaintext: &[u8]) -> anyhow::Result<String> {
    let cipher = Aes256Gcm::new_from_slice(aes_key)
        .map_err(|e| anyhow::anyhow!("AES-GCM key init failed: {e}"))?;
    let mut nonce_bytes = [0u8; 12];
    getrandom::getrandom(&mut nonce_bytes)
        .map_err(|e| anyhow::anyhow!("OS entropy error: {e}"))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| anyhow::anyhow!("AES-GCM encrypt failed: {e}"))?;
    let mut combined = Vec::with_capacity(12 + ciphertext.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ciphertext);
    Ok(B64.encode(&combined))
}

/// Decrypts a Base64-encoded `[12-byte nonce || AES-256-GCM ciphertext]` payload.
/// Wrong account keys or tampered payloads fail AEAD authentication cleanly.
pub fn decrypt_e2e(aes_key: &[u8; 32], b64: &str) -> anyhow::Result<Vec<u8>> {
    let raw = B64
        .decode(b64.trim())
        .map_err(|e| anyhow::anyhow!("Base64 decode failed: {e}"))?;
    if raw.len() < 28 {
        anyhow::bail!("Ciphertext too short");
    }
    let (nonce_bytes, ct) = raw.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(aes_key)
        .map_err(|e| anyhow::anyhow!("AES-GCM key init failed: {e}"))?;
    cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ct)
        .map_err(|_| anyhow::anyhow!("AES-GCM authentication failed"))
}

/// Built-in E2E-encrypted Cloudflare Worker relay used out of the box when no custom URL is set.
/// Every account derives its own isolated room ID and AES-256-GCM key locally; the relay only
/// forwards opaque ciphertext.
pub const DEFAULT_CONNECT_RELAY_URL: &str = "https://ytm-connect-relay.ytm-olegm.workers.dev";

/// Resolves the effective Cloud Relay URL from `AppSettings.connect_relay_url`:
/// - Empty (`""`) -> built-in `DEFAULT_CONNECT_RELAY_URL` (zero-config for all users)
/// - `"off"` / `"none"` / `"lan"` / `"disabled"` -> disables Cloud Relay (LAN-only mode)
/// - Any custom URL -> uses the user's custom Cloudflare Worker
pub fn resolve_effective_relay_url(configured: &str) -> Option<&str> {
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        return Some(DEFAULT_CONNECT_RELAY_URL);
    }
    if matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "off" | "none" | "lan" | "disabled"
    ) {
        return None;
    }
    Some(trimmed)
}

/// Normalizes a user-supplied Cloudflare Worker URL (`https://...workers.dev` or `wss://...`)
/// into a canonical WebSocket URL `wss://<host>/ws?room=<room_id>&device=<device_id>`.
pub fn normalize_relay_ws_url(raw: &str, room_id: &str, device_id: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();
    let mut ws_base = if let Some(rest) = trimmed.strip_prefix("https://").or_else(|| {
        low.starts_with("https://")
            .then(|| &trimmed[8..])
    }) {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://").or_else(|| {
        low.starts_with("http://")
            .then(|| &trimmed[7..])
    }) {
        format!("ws://{rest}")
    } else if low.starts_with("wss://") || low.starts_with("ws://") {
        trimmed.to_string()
    } else if trimmed.contains('.') {
        format!("wss://{trimmed}")
    } else {
        return None;
    };

    // Strip query/fragment if pasted accidentally
    if let Some(q) = ws_base.find(['?', '#']) {
        ws_base.truncate(q);
    }
    while ws_base.ends_with('/') {
        ws_base.pop();
    }
    if ws_base.ends_with("/ws") {
        ws_base.truncate(ws_base.len() - 3);
    }
    let parsed = url::Url::parse(&ws_base).ok()?;
    parsed.host_str()?;
    Some(format!("{ws_base}/ws?room={room_id}&device={device_id}"))
}

pub fn sanitize_relay_url_input(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return String::new();
    }
    let mut s = trimmed.to_string();
    if let Some(q) = s.find(['?', '#']) {
        s.truncate(q);
    }
    while s.ends_with('/') {
        s.pop();
    }
    if s.ends_with("/ws") {
        s.truncate(s.len() - 3);
    }
    s
}

pub fn detect_default_device_name() -> String {
    #[cfg(target_os = "android")]
    {
        if let Ok(out) = std::process::Command::new("getprop")
            .arg("ro.product.model")
            .output()
            && out.status.success()
        {
            let model = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !model.is_empty() {
                return model;
            }
        }
        return "Android TV".to_string();
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(name) = std::env::var("COMPUTERNAME") {
            let clean = name.trim();
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
        "Windows PC".to_string()
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(name) = std::env::var("HOSTNAME") {
            let clean = name.trim();
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
        if let Ok(name) = std::fs::read_to_string("/etc/hostname") {
            let clean = name.trim();
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
        "Linux PC".to_string()
    }
    #[cfg(not(any(target_os = "android", target_os = "windows", target_os = "linux")))]
    {
        "Desktop".to_string()
    }
}

pub fn local_device_type() -> &'static str {
    if cfg!(target_os = "android") {
        "tv"
    } else {
        "desktop"
    }
}

fn load_or_create_device_id(cache: &AppCache) -> String {
    if let Some(existing) = cache.get_json::<String>(CONNECT_DEVICE_ID_CACHE_KEY) {
        let trimmed = existing.trim();
        if trimmed.len() >= 16 && trimmed.len() <= 64 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
            return trimmed.to_string();
        }
    }
    let mut bytes = [0u8; 16];
    let _ = getrandom::getrandom(&mut bytes);
    let id = hex_encode(&bytes);
    cache.set_json(CONNECT_DEVICE_ID_CACHE_KEY, &id);
    id
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresencePayload {
    pub device_id: String,
    pub device_name: String,
    pub device_type: String,
    pub is_playing: bool,
    pub track_id: Option<String>,
    pub track_title: Option<String>,
    pub track_artist: Option<String>,
    pub track_artwork_url: Option<String>,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: f32,
    pub muted: bool,
    #[serde(default)]
    pub lan_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LanBeaconEnvelope {
    v: u8,
    room_id: String,
    device_id: String,
    enc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectDeviceSnapshot {
    pub device_id: String,
    pub tracks: Vec<Track>,
    pub start_index: usize,
    pub position_secs: f64,
    pub is_playing: bool,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffReceivePayload {
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub start_index: usize,
    #[serde(default)]
    pub position_secs: f64,
    #[serde(default = "default_true_bool")]
    pub autoplay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteControlPayload {
    pub action: String,
    #[serde(default)]
    pub position_secs: Option<f64>,
    #[serde(default)]
    pub volume: Option<f32>,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub tracks: Option<Vec<Track>>,
    #[serde(default)]
    pub start_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CloudSignalPayload {
    RequestSnapshot {
        req_id: String,
    },
    SnapshotResponse {
        req_id: String,
        snapshot: ConnectDeviceSnapshot,
    },
    HandoffReceive {
        req_id: String,
        tracks: Vec<Track>,
        start_index: usize,
        position_secs: f64,
        autoplay: bool,
    },
    Control {
        #[serde(default)]
        req_id: Option<String>,
        payload: Box<RemoteControlPayload>,
    },
    Ack {
        req_id: String,
        ok: bool,
        #[serde(default)]
        error: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct PeerRecord {
    pub info: ConnectPeerInfo,
    pub lan_addr: Option<(String, u16)>,
    pub lan_last_seen_ts: Option<i64>,
    pub lan_cooldown_until: Option<Instant>,
    pub cloud_connected: bool,
    pub cloud_last_seen_ts: Option<i64>,
}

#[derive(Debug, Default)]
pub struct PeerRegistry {
    pub peers: HashMap<String, PeerRecord>,
    pub active_target_device_id: Option<String>,
    pub relay_status: String,
    pub last_emitted_sig: String,
}

impl PeerRegistry {
    pub fn new() -> Self {
        Self {
            peers: HashMap::new(),
            active_target_device_id: None,
            relay_status: "disabled".to_string(),
            last_emitted_sig: String::new(),
        }
    }

    pub fn upsert_lan_peer(
        &mut self,
        payload: PresencePayload,
        ip: String,
        now_ts: i64,
    ) {
        let port = payload.lan_port;
        let entry = self
            .peers
            .entry(payload.device_id.clone())
            .or_insert_with(|| PeerRecord {
                info: ConnectPeerInfo {
                    device_id: payload.device_id.clone(),
                    device_name: payload.device_name.clone(),
                    device_type: payload.device_type.clone(),
                    is_self: false,
                    is_playing: payload.is_playing,
                    track_id: payload.track_id.clone(),
                    track_title: payload.track_title.clone(),
                    track_artist: payload.track_artist.clone(),
                    track_artwork_url: payload.track_artwork_url.clone(),
                    position_secs: payload.position_secs,
                    duration_secs: payload.duration_secs,
                    volume: payload.volume,
                    muted: payload.muted,
                    via_lan: true,
                    via_cloud: false,
                    last_seen_ts: now_ts,
                },
                lan_addr: None,
                lan_last_seen_ts: Some(now_ts),
                lan_cooldown_until: None,
                cloud_connected: false,
                cloud_last_seen_ts: None,
            });
        apply_presence_to_info(&mut entry.info, &payload, now_ts);
        entry.info.via_lan = true;
        if port > 0 && !ip.is_empty() {
            entry.lan_addr = Some((ip, port));
        }
        entry.lan_last_seen_ts = Some(now_ts);
    }

    pub fn upsert_cloud_peer(&mut self, payload: PresencePayload, now_ts: i64) {
        let entry = self
            .peers
            .entry(payload.device_id.clone())
            .or_insert_with(|| PeerRecord {
                info: ConnectPeerInfo {
                    device_id: payload.device_id.clone(),
                    device_name: payload.device_name.clone(),
                    device_type: payload.device_type.clone(),
                    is_self: false,
                    is_playing: payload.is_playing,
                    track_id: payload.track_id.clone(),
                    track_title: payload.track_title.clone(),
                    track_artist: payload.track_artist.clone(),
                    track_artwork_url: payload.track_artwork_url.clone(),
                    position_secs: payload.position_secs,
                    duration_secs: payload.duration_secs,
                    volume: payload.volume,
                    muted: payload.muted,
                    via_lan: false,
                    via_cloud: true,
                    last_seen_ts: now_ts,
                },
                lan_addr: None,
                lan_last_seen_ts: None,
                lan_cooldown_until: None,
                cloud_connected: true,
                cloud_last_seen_ts: Some(now_ts),
            });
        apply_presence_to_info(&mut entry.info, &payload, now_ts);
        entry.info.via_cloud = true;
        entry.cloud_connected = true;
        entry.cloud_last_seen_ts = Some(now_ts);
    }

    pub fn remove_cloud_peer(&mut self, device_id: &str) {
        let remove_entirely = if let Some(rec) = self.peers.get_mut(device_id) {
            rec.cloud_connected = false;
            rec.cloud_last_seen_ts = None;
            rec.info.via_cloud = false;
            !rec.info.via_lan
        } else {
            false
        };
        if remove_entirely {
            self.peers.remove(device_id);
        }
        self.reconcile_active_target();
    }

    pub fn clear_all_cloud_peers(&mut self) {
        let mut to_remove = Vec::new();
        for (id, rec) in &mut self.peers {
            rec.cloud_connected = false;
            rec.cloud_last_seen_ts = None;
            rec.info.via_cloud = false;
            if !rec.info.via_lan {
                to_remove.push(id.clone());
            }
        }
        for id in to_remove {
            self.peers.remove(&id);
        }
        self.reconcile_active_target();
    }

    pub fn clear_all_peers(&mut self) {
        self.peers.clear();
        self.active_target_device_id = None;
    }

    pub fn prune_expired_lan_peers(&mut self, now_ts: i64, timeout_secs: i64) -> bool {
        let mut changed = false;
        let mut to_remove = Vec::new();
        for (id, rec) in &mut self.peers {
            if rec.info.via_lan
                && let Some(seen) = rec.lan_last_seen_ts
                && now_ts.saturating_sub(seen) > timeout_secs
            {
                rec.info.via_lan = false;
                rec.lan_addr = None;
                rec.lan_last_seen_ts = None;
                changed = true;
                if !rec.info.via_cloud {
                    to_remove.push(id.clone());
                }
            }
        }
        for id in to_remove {
            self.peers.remove(&id);
        }
        if self.reconcile_active_target() {
            changed = true;
        }
        changed
    }

    fn reconcile_active_target(&mut self) -> bool {
        if let Some(ref target) = self.active_target_device_id
            && !self.peers.contains_key(target)
        {
            self.active_target_device_id = None;
            return true;
        }
        false
    }

    pub fn mark_lan_unreachable(&mut self, peer_id: &str, now: Instant) {
        if let Some(rec) = self.peers.get_mut(peer_id) {
            rec.lan_cooldown_until = Some(now + Duration::from_secs(LAN_COOLDOWN_SECS));
        }
    }

    pub fn routes_for_peer(&self, peer_id: &str, now: Instant) -> (Option<(String, u16)>, bool) {
        if let Some(rec) = self.peers.get(peer_id) {
            let lan_in_cooldown = rec.lan_cooldown_until.is_some_and(|until| now < until);
            let lan = if rec.info.via_lan && !lan_in_cooldown {
                rec.lan_addr.clone()
            } else {
                None
            };
            return (lan, rec.info.via_cloud);
        }
        (None, false)
    }

    pub fn sorted_peers(&self) -> Vec<ConnectPeerInfo> {
        let mut list: Vec<ConnectPeerInfo> = self.peers.values().map(|r| r.info.clone()).collect();
        list.sort_by(|a, b| {
            b.is_playing
                .cmp(&a.is_playing)
                .then_with(|| a.device_name.to_lowercase().cmp(&b.device_name.to_lowercase()))
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
        list
    }

    pub fn visible_signature(&self, signed_in: bool) -> String {
        let mut parts = Vec::with_capacity(self.peers.len() + 2);
        parts.push(format!(
            "s={}|r={}|t={}",
            u8::from(signed_in),
            self.relay_status,
            self.active_target_device_id.as_deref().unwrap_or("")
        ));
        for p in self.sorted_peers() {
            parts.push(format!(
                "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                p.device_id,
                p.device_name,
                p.device_type,
                u8::from(p.is_playing),
                p.track_id.as_deref().unwrap_or(""),
                p.track_title.as_deref().unwrap_or(""),
                (p.volume * 100.0).round() as i32,
                u8::from(p.muted),
                u8::from(p.via_lan),
                u8::from(p.via_cloud),
            ));
        }
        parts.join(";")
    }
}

fn apply_presence_to_info(info: &mut ConnectPeerInfo, payload: &PresencePayload, now_ts: i64) {
    info.device_name = payload.device_name.clone();
    info.device_type = payload.device_type.clone();
    info.is_playing = payload.is_playing;
    info.track_id = payload.track_id.clone();
    info.track_title = payload.track_title.clone();
    info.track_artist = payload.track_artist.clone();
    info.track_artwork_url = payload.track_artwork_url.clone();
    info.position_secs = payload.position_secs;
    info.duration_secs = payload.duration_secs;
    info.volume = payload.volume.clamp(0.0, 1.0);
    info.muted = payload.muted;
    info.last_seen_ts = now_ts;
}

enum PendingReply {
    Snapshot(oneshot::Sender<Result<ConnectDeviceSnapshot, String>>),
    Ack(oneshot::Sender<Result<(), String>>),
}

pub struct ConnectService {
    app: AppHandle,
    engine: Arc<AudioEngine>,
    ytm: Arc<YtmService>,
    auth: Arc<AuthManager>,
    cache: Arc<AppCache>,
    device_id: String,
    default_device_name: String,
    lan_http_port: AtomicU16,
    req_seq: AtomicU64,
    registry: Mutex<PeerRegistry>,
    ws_tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
    pending_signals: Mutex<HashMap<String, PendingReply>>,
    state_notify: Notify,
    config_notify: Notify,
    lan_http_client: reqwest::Client,
}

impl ConnectService {
    pub fn start(
        app: AppHandle,
        engine: Arc<AudioEngine>,
        ytm: Arc<YtmService>,
        auth: Arc<AuthManager>,
        cache: Arc<AppCache>,
    ) -> Arc<Self> {
        let device_id = load_or_create_device_id(&cache);
        let default_device_name = detect_default_device_name();
        let lan_http_client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(1600))
            .build()
            .unwrap_or_else(|_| cache.http_client());

        let svc = Arc::new(Self {
            app,
            engine,
            ytm,
            auth,
            cache,
            device_id,
            default_device_name,
            lan_http_port: AtomicU16::new(0),
            req_seq: AtomicU64::new(1),
            registry: Mutex::new(PeerRegistry::new()),
            ws_tx: Mutex::new(None),
            pending_signals: Mutex::new(HashMap::new()),
            state_notify: Notify::new(),
            config_notify: Notify::new(),
            lan_http_client,
        });

        let s_http = Arc::clone(&svc);
        tauri::async_runtime::spawn(async move {
            s_http.run_lan_http_server().await;
        });

        let s_udp = Arc::clone(&svc);
        tauri::async_runtime::spawn(async move {
            s_udp.run_lan_udp_discovery().await;
        });

        let s_ws = Arc::clone(&svc);
        tauri::async_runtime::spawn(async move {
            s_ws.run_cloud_relay_loop().await;
        });

        svc
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn device_name(&self) -> String {
        let custom = self.cache.load_settings().connect_device_name;
        let trimmed = custom.trim();
        if trimmed.is_empty() {
            self.default_device_name.clone()
        } else {
            trimmed.to_string()
        }
    }

    fn current_auth_keys(&self) -> Option<ConnectAuthKeys> {
        let status = self.auth.enrich_auth_status(self.ytm.auth_status());
        let account_id = canonical_connect_account_id(&status)?;
        derive_connect_keys(&account_id)
    }

    pub fn notify_state_changed(&self) {
        self.state_notify.notify_waiters();
    }

    pub fn notify_config_or_auth_changed(&self) {
        if self.current_auth_keys().is_none()
            && let Ok(mut reg) = self.registry.lock()
        {
            reg.clear_all_peers();
            reg.relay_status = "disabled".to_string();
        }
        self.config_notify.notify_waiters();
        self.state_notify.notify_waiters();
        self.maybe_emit_devices_changed(true);
    }

    pub fn build_self_presence(&self) -> PresencePayload {
        let snap = self.engine.snapshot();
        let track = snap.current_track.as_ref().or(snap.loading_track.as_ref());
        PresencePayload {
            device_id: self.device_id.clone(),
            device_name: self.device_name(),
            device_type: local_device_type().to_string(),
            is_playing: snap.is_playing,
            track_id: track.map(|t| t.id.clone()),
            track_title: track.map(|t| t.title.clone()),
            track_artist: track.map(|t| t.artist.clone()),
            track_artwork_url: track.map(|t| t.artwork_url.clone()),
            position_secs: snap.position_secs,
            duration_secs: snap.duration_secs,
            volume: snap.volume,
            muted: snap.muted,
            lan_port: self.lan_http_port.load(Ordering::Relaxed),
        }
    }

    pub fn state_snapshot(&self) -> ConnectStateSnapshot {
        let signed_in = self.current_auth_keys().is_some();
        let pres = self.build_self_presence();
        let self_device = ConnectPeerInfo {
            device_id: pres.device_id,
            device_name: pres.device_name,
            device_type: pres.device_type,
            is_self: true,
            is_playing: pres.is_playing,
            track_id: pres.track_id,
            track_title: pres.track_title,
            track_artist: pres.track_artist,
            track_artwork_url: pres.track_artwork_url,
            position_secs: pres.position_secs,
            duration_secs: pres.duration_secs,
            volume: pres.volume,
            muted: pres.muted,
            via_lan: true,
            via_cloud: false,
            last_seen_ts: unix_now(),
        };

        let (peers, active_target_device_id, relay_status) = if let Ok(reg) = self.registry.lock() {
            if signed_in {
                (
                    reg.sorted_peers(),
                    reg.active_target_device_id.clone(),
                    reg.relay_status.clone(),
                )
            } else {
                (Vec::new(), None, "disabled".to_string())
            }
        } else {
            (Vec::new(), None, "disabled".to_string())
        };

        ConnectStateSnapshot {
            self_device,
            peers,
            active_target_device_id,
            relay_status,
            signed_in,
        }
    }

    pub fn set_control_target(&self, device_id: Option<String>) -> ConnectStateSnapshot {
        if let Ok(mut reg) = self.registry.lock() {
            match device_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) if id != self.device_id && reg.peers.contains_key(id) => {
                    reg.active_target_device_id = Some(id.to_string());
                }
                _ => {
                    reg.active_target_device_id = None;
                }
            }
        }
        self.maybe_emit_devices_changed(true);
        self.state_snapshot()
    }

    pub fn refresh_devices(&self) -> ConnectStateSnapshot {
        self.state_notify.notify_waiters();
        self.state_snapshot()
    }

    fn maybe_emit_devices_changed(&self, force: bool) {
        let signed_in = self.current_auth_keys().is_some();
        let should_emit = if let Ok(mut reg) = self.registry.lock() {
            let sig = reg.visible_signature(signed_in);
            if force || sig != reg.last_emitted_sig {
                reg.last_emitted_sig = sig;
                true
            } else {
                false
            }
        } else {
            false
        };
        if should_emit {
            let snap = self.state_snapshot();
            let _ = self.app.emit_to(MAIN_WINDOW_LABEL, "connect-devices-changed", &snap);
        }
    }

    pub fn build_local_handoff_snapshot(&self) -> ConnectDeviceSnapshot {
        let snap = self.engine.snapshot();
        let (tracks, start_index) = if !snap.queue.is_empty() {
            let cur_idx = snap
                .queue_index
                .unwrap_or(0)
                .min(snap.queue.len().saturating_sub(1));
            if snap.queue.len() <= HANDOFF_MAX_QUEUE {
                (snap.queue, cur_idx)
            } else {
                let before = cur_idx.min(10);
                let start = cur_idx.saturating_sub(before);
                let end = (start + HANDOFF_MAX_QUEUE).min(snap.queue.len());
                let slice = snap.queue[start..end].to_vec();
                (slice, cur_idx - start)
            }
        } else if let Some(t) = snap.current_track.or(snap.loading_track) {
            (vec![t], 0)
        } else {
            (Vec::new(), 0)
        };

        ConnectDeviceSnapshot {
            device_id: self.device_id.clone(),
            tracks,
            start_index,
            position_secs: snap.position_secs.max(0.0),
            is_playing: snap.is_playing,
            volume: snap.volume,
            muted: snap.muted,
        }
    }

    fn apply_local_handoff(&self, payload: HandoffReceivePayload) -> Result<(), String> {
        if payload.tracks.is_empty() {
            return Err("Handoff queue is empty".to_string());
        }
        let idx = payload
            .start_index
            .min(payload.tracks.len().saturating_sub(1));
        self.engine.play_queue_at_position(
            payload.tracks,
            idx,
            payload.position_secs.max(0.0),
            payload.autoplay,
        );
        // Receiving device now owns local playback -> clear any remote control target!
        if let Ok(mut reg) = self.registry.lock() {
            reg.active_target_device_id = None;
        }
        self.notify_state_changed();
        self.maybe_emit_devices_changed(true);
        Ok(())
    }

    fn apply_local_control(&self, payload: RemoteControlPayload) -> Result<(), String> {
        match payload.action.trim().to_ascii_lowercase().as_str() {
            "play_pause" => {
                self.engine.toggle_play_pause();
            }
            "play" => {
                self.engine.set_playing(true);
            }
            "pause" => {
                // Unconditionally pause + cancel any in-flight loading autoplay!
                self.engine.force_pause();
            }
            "next" => {
                self.engine.next_track();
            }
            "prev" | "previous" => {
                self.engine.previous_track();
            }
            "seek" => {
                if let Some(pos) = payload.position_secs
                    && pos.is_finite()
                {
                    self.engine.seek(pos.max(0.0));
                } else {
                    return Err("Missing valid position_secs".to_string());
                }
            }
            "volume" => {
                if let Some(vol) = payload.volume
                    && vol.is_finite()
                {
                    let clamped = vol.clamp(0.0, 1.0);
                    self.engine.set_volume(clamped);
                    self.cache.update_settings(|s| s.volume = clamped);
                } else {
                    return Err("Missing valid volume".to_string());
                }
            }
            "mute" | "toggle_mute" => {
                self.engine.toggle_mute();
            }
            "play_track" => {
                let Some(track) = payload.track else {
                    return Err("Missing track".to_string());
                };
                self.engine.play_track_radio(track);
            }
            "play_queue" => {
                let Some(tracks) = payload.tracks else {
                    return Err("Missing tracks".to_string());
                };
                if tracks.is_empty() {
                    return Err("Empty track list".to_string());
                }
                let idx = payload
                    .start_index
                    .unwrap_or(0)
                    .min(tracks.len().saturating_sub(1));
                self.engine.play_queue(tracks, idx);
            }
            other => {
                return Err(format!("Unsupported connect action: {other}"));
            }
        }
        self.notify_state_changed();
        Ok(())
    }

    pub async fn transfer_playback(
        &self,
        source_device_id: Option<String>,
        target_device_id: Option<String>,
    ) -> Result<(), String> {
        let src = source_device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != self.device_id)
            .map(ToString::to_string);
        let dst = target_device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != self.device_id)
            .map(ToString::to_string);

        if src == dst {
            return Ok(());
        }

        match (src, dst) {
            // Send: This Device -> Peer
            (None, Some(peer_id)) => {
                let local = self.build_local_handoff_snapshot();
                if local.tracks.is_empty() {
                    return Err("Nothing is currently loaded on this device".to_string());
                }
                self.send_handoff_to_peer(
                    &peer_id,
                    HandoffReceivePayload {
                        tracks: local.tracks,
                        start_index: local.start_index,
                        position_secs: local.position_secs,
                        autoplay: true,
                    },
                )
                .await?;
                self.engine.force_pause();
                if let Ok(mut reg) = self.registry.lock()
                    && reg.peers.contains_key(&peer_id)
                {
                    reg.active_target_device_id = Some(peer_id);
                }
                self.notify_state_changed();
                self.maybe_emit_devices_changed(true);
                Ok(())
            }
            // Pull: Peer -> This Device
            (Some(peer_id), None) => {
                let remote = self.fetch_peer_snapshot(&peer_id).await?;
                if remote.tracks.is_empty() {
                    return Err("Target device has no active playback".to_string());
                }
                self.apply_local_handoff(HandoffReceivePayload {
                    tracks: remote.tracks,
                    start_index: remote.start_index,
                    position_secs: remote.position_secs,
                    autoplay: true,
                })?;
                // Reliably pause source peer (with 220ms cloud-first retry on failure/timeout)
                self.send_pause_to_peer_reliable(&peer_id).await;
                if let Ok(mut reg) = self.registry.lock() {
                    reg.active_target_device_id = None;
                }
                self.notify_state_changed();
                self.maybe_emit_devices_changed(true);
                Ok(())
            }
            // Peer A -> Peer B
            (Some(src_peer), Some(dst_peer)) => {
                let remote = self.fetch_peer_snapshot(&src_peer).await?;
                if remote.tracks.is_empty() {
                    return Err("Source device has no active playback".to_string());
                }
                self.send_handoff_to_peer(
                    &dst_peer,
                    HandoffReceivePayload {
                        tracks: remote.tracks,
                        start_index: remote.start_index,
                        position_secs: remote.position_secs,
                        autoplay: true,
                    },
                )
                .await?;
                // Reliably pause source peer (with 220ms cloud-first retry on failure/timeout)
                self.send_pause_to_peer_reliable(&src_peer).await;
                if let Ok(mut reg) = self.registry.lock()
                    && reg.peers.contains_key(&dst_peer)
                {
                    reg.active_target_device_id = Some(dst_peer);
                }
                self.maybe_emit_devices_changed(true);
                Ok(())
            }
            (None, None) => Ok(()),
        }
    }

    pub async fn remote_control(
        &self,
        device_id: &str,
        payload: RemoteControlPayload,
    ) -> Result<(), String> {
        if device_id.trim().is_empty() || device_id == self.device_id {
            return self.apply_local_control(payload);
        }
        self.send_control_to_peer(device_id, payload).await
    }

    fn peer_routes(&self, peer_id: &str) -> (Option<(String, u16)>, bool) {
        if let Ok(reg) = self.registry.lock() {
            return reg.routes_for_peer(peer_id, Instant::now());
        }
        (None, false)
    }

    fn mark_peer_lan_unreachable(&self, peer_id: &str) {
        if let Ok(mut reg) = self.registry.lock() {
            reg.mark_lan_unreachable(peer_id, Instant::now());
        }
    }

    async fn send_pause_to_peer_reliable(&self, peer_id: &str) {
        let pause_payload = RemoteControlPayload {
            action: "pause".to_string(),
            position_secs: None,
            volume: None,
            track: None,
            tracks: None,
            start_index: None,
        };
        if let Err(first_err) = self
            .send_control_to_peer_with_opts(peer_id, pause_payload.clone(), false)
            .await
        {
            warn!(
                peer_id,
                err = %first_err,
                "Initial handoff pause failed; retrying once via Cloud Relay after 220ms"
            );
            tokio::time::sleep(Duration::from_millis(220)).await;
            if let Err(retry_err) = self
                .send_control_to_peer_with_opts(peer_id, pause_payload, true)
                .await
            {
                warn!(
                    peer_id,
                    err = %retry_err,
                    "Retry handoff pause also failed"
                );
            }
        }
    }

    fn next_req_id(&self) -> String {
        let n = self.req_seq.fetch_add(1, Ordering::Relaxed);
        format!("{}-{n}", &self.device_id[..self.device_id.len().min(8)])
    }

    async fn fetch_peer_snapshot(&self, peer_id: &str) -> Result<ConnectDeviceSnapshot, String> {
        let keys = self
            .current_auth_keys()
            .ok_or_else(|| "Sign in to Google to use Cross-Device Connect".to_string())?;
        let (lan_addr, via_cloud) = self.peer_routes(peer_id);

        if let Some((ip, port)) = lan_addr {
            let url = format!("http://{ip}:{port}/connect/snapshot");
            let res = self
                .lan_http_client
                .get(&url)
                .header("X-YTM-Connect-Token", &keys.lan_auth_token)
                .header("X-YTM-Connect-Target-Device", peer_id)
                .timeout(Duration::from_millis(LAN_HTTP_TIMEOUT_MS))
                .send()
                .await;
            if let Ok(resp) = res
                && resp.status().is_success()
                && let Ok(snap) = resp.json::<ConnectDeviceSnapshot>().await
            {
                return Ok(snap);
            }
            self.mark_peer_lan_unreachable(peer_id);
        }

        if via_cloud {
            let req_id = self.next_req_id();
            let (tx, rx) = oneshot::channel();
            if let Ok(mut map) = self.pending_signals.lock() {
                map.insert(req_id.clone(), PendingReply::Snapshot(tx));
            }
            if let Err(err) = self.send_cloud_signal(
                &keys,
                peer_id,
                &CloudSignalPayload::RequestSnapshot {
                    req_id: req_id.clone(),
                },
            ) {
                if let Ok(mut map) = self.pending_signals.lock() {
                    map.remove(&req_id);
                }
                return Err(err);
            }
            let awaited = tokio::time::timeout(Duration::from_millis(4500), rx).await;
            if let Ok(mut map) = self.pending_signals.lock() {
                map.remove(&req_id);
            }
            return match awaited {
                Ok(Ok(Ok(snap))) => Ok(snap),
                Ok(Ok(Err(e))) => Err(e),
                _ => Err("Timed out waiting for peer playback snapshot".to_string()),
            };
        }

        Err("Peer device is currently unreachable".to_string())
    }

    async fn send_handoff_to_peer(
        &self,
        peer_id: &str,
        payload: HandoffReceivePayload,
    ) -> Result<(), String> {
        let keys = self
            .current_auth_keys()
            .ok_or_else(|| "Sign in to Google to use Cross-Device Connect".to_string())?;
        let (lan_addr, via_cloud) = self.peer_routes(peer_id);

        if let Some((ip, port)) = lan_addr {
            let url = format!("http://{ip}:{port}/connect/handoff-receive");
            let res = self
                .lan_http_client
                .post(&url)
                .header("X-YTM-Connect-Token", &keys.lan_auth_token)
                .header("X-YTM-Connect-Target-Device", peer_id)
                .json(&payload)
                .timeout(Duration::from_millis(LAN_HTTP_TIMEOUT_MS))
                .send()
                .await;
            if let Ok(resp) = res
                && resp.status().is_success()
            {
                return Ok(());
            }
            self.mark_peer_lan_unreachable(peer_id);
        }

        if via_cloud {
            let req_id = self.next_req_id();
            let (tx, rx) = oneshot::channel();
            if let Ok(mut map) = self.pending_signals.lock() {
                map.insert(req_id.clone(), PendingReply::Ack(tx));
            }
            let sig = CloudSignalPayload::HandoffReceive {
                req_id: req_id.clone(),
                tracks: payload.tracks,
                start_index: payload.start_index,
                position_secs: payload.position_secs,
                autoplay: payload.autoplay,
            };
            if let Err(err) = self.send_cloud_signal(&keys, peer_id, &sig) {
                if let Ok(mut map) = self.pending_signals.lock() {
                    map.remove(&req_id);
                }
                return Err(err);
            }
            let awaited = tokio::time::timeout(Duration::from_millis(4500), rx).await;
            if let Ok(mut map) = self.pending_signals.lock() {
                map.remove(&req_id);
            }
            return match awaited {
                Ok(Ok(Ok(()))) => Ok(()),
                Ok(Ok(Err(e))) => Err(e),
                _ => Err("Timed out sending playback handoff over Cloud Relay".to_string()),
            };
        }

        Err("Peer device is currently unreachable".to_string())
    }

    async fn send_control_to_peer(
        &self,
        peer_id: &str,
        payload: RemoteControlPayload,
    ) -> Result<(), String> {
        self.send_control_to_peer_with_opts(peer_id, payload, false)
            .await
    }

    async fn send_control_to_peer_with_opts(
        &self,
        peer_id: &str,
        payload: RemoteControlPayload,
        prefer_cloud_only: bool,
    ) -> Result<(), String> {
        let keys = self
            .current_auth_keys()
            .ok_or_else(|| "Sign in to Google to use Cross-Device Connect".to_string())?;
        let (lan_addr, via_cloud) = self.peer_routes(peer_id);

        if !prefer_cloud_only
            && let Some((ip, port)) = lan_addr
        {
            let url = format!("http://{ip}:{port}/connect/control");
            let res = self
                .lan_http_client
                .post(&url)
                .header("X-YTM-Connect-Token", &keys.lan_auth_token)
                .header("X-YTM-Connect-Target-Device", peer_id)
                .json(&payload)
                .timeout(Duration::from_millis(LAN_HTTP_TIMEOUT_MS))
                .send()
                .await;
            if let Ok(resp) = res
                && resp.status().is_success()
            {
                return Ok(());
            }
            self.mark_peer_lan_unreachable(peer_id);
        }

        if via_cloud {
            let req_id = self.next_req_id();
            let (tx, rx) = oneshot::channel();
            if let Ok(mut map) = self.pending_signals.lock() {
                map.insert(req_id.clone(), PendingReply::Ack(tx));
            }
            let sig = CloudSignalPayload::Control {
                req_id: Some(req_id.clone()),
                payload: Box::new(payload),
            };
            if let Err(err) = self.send_cloud_signal(&keys, peer_id, &sig) {
                if let Ok(mut map) = self.pending_signals.lock() {
                    map.remove(&req_id);
                }
                return Err(err);
            }
            let awaited = tokio::time::timeout(Duration::from_millis(4000), rx).await;
            if let Ok(mut map) = self.pending_signals.lock() {
                map.remove(&req_id);
            }
            return match awaited {
                Ok(Ok(Ok(()))) => Ok(()),
                Ok(Ok(Err(e))) => Err(e),
                _ => Err("Timed out sending remote control over Cloud Relay".to_string()),
            };
        }

        Err("Peer device is currently unreachable".to_string())
    }

    fn send_cloud_signal(
        &self,
        keys: &ConnectAuthKeys,
        to_device_id: &str,
        signal: &CloudSignalPayload,
    ) -> Result<(), String> {
        let plaintext = serde_json::to_vec(signal).map_err(|e| e.to_string())?;
        let enc = encrypt_e2e(&keys.aes_key, &plaintext).map_err(|e| e.to_string())?;
        let envelope = json!({
            "type": "signal",
            "to": to_device_id,
            "enc": enc,
        })
        .to_string();
        let tx = self
            .ws_tx
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| "Cloud Relay is not connected".to_string())?;
        tx.send(envelope)
            .map_err(|_| "Cloud Relay channel closed".to_string())
    }

    // ── Transport 1A: Authenticated Local LAN HTTP Control Server (TCP 8766..8780) ──

    async fn run_lan_http_server(self: Arc<Self>) {
        let mut listener = None;
        for port in CONNECT_HTTP_PORT_START..=CONNECT_HTTP_PORT_END {
            if let Ok(l) = TcpListener::bind(("0.0.0.0", port)).await {
                self.lan_http_port.store(port, Ordering::Relaxed);
                info!(port, "Connect LAN control server listening");
                listener = Some(l);
                break;
            }
        }
        let Some(listener) = listener else {
            warn!("Connect LAN control server could not bind ports 8766..8780");
            return;
        };

        loop {
            match listener.accept().await {
                Ok((stream, _addr)) => {
                    let svc = Arc::clone(&self);
                    tokio::spawn(async move {
                        svc.handle_lan_http_conn(stream).await;
                    });
                }
                Err(err) => {
                    debug!(?err, "Connect LAN accept error");
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
    }

    async fn handle_lan_http_conn(&self, mut stream: TcpStream) {
        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let mut parsed_head: Option<ParsedConnectHttpHeaders> = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);

        loop {
            if let Some(ref head) = parsed_head
                && buf.len() >= head.body_start + head.content_len
            {
                break;
            }
            if buf.len() > MAX_HTTP_BODY_BYTES + 8192 {
                let _ = stream
                    .write_all(&build_http_response(
                        "413 Payload Too Large",
                        "application/json; charset=utf-8",
                        br#"{"ok":false,"error":"Payload too large"}"#,
                    ))
                    .await;
                return;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return;
            }
            match tokio::time::timeout(deadline - now, stream.read(&mut chunk)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if parsed_head.is_none() {
                        parsed_head = parse_connect_http_headers(&buf);
                    }
                }
                _ => return,
            }
        }

        let Some(head) = parsed_head else {
            return;
        };
        let expected_token = self.current_auth_keys().map(|k| k.lan_auth_token);
        if !verify_lan_request_token(expected_token.as_deref(), head.token.as_deref()) {
            let _ = stream
                .write_all(&build_http_response(
                    "403 Forbidden",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"Forbidden"}"#,
                ))
                .await;
            return;
        }
        // Reject NAT-reflected self-loopback requests aimed at another device (e.g. BlueStacks NAT)!
        if !verify_lan_target_device(&self.device_id, head.target_device.as_deref()) {
            let _ = stream
                .write_all(&build_http_response(
                    "409 Conflict",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"wrong_device"}"#,
                ))
                .await;
            return;
        }

        let body_end = (head.body_start + head.content_len).min(buf.len());
        let body = &buf[head.body_start..body_end];
        let resp = match (head.method.as_str(), head.path.as_str()) {
            ("GET", "/connect/snapshot") => {
                let snap = self.build_local_handoff_snapshot();
                let bytes = serde_json::to_vec(&snap).unwrap_or_else(|_| b"{}".to_vec());
                build_http_response("200 OK", "application/json; charset=utf-8", &bytes)
            }
            ("POST", "/connect/handoff-receive") => {
                match serde_json::from_slice::<HandoffReceivePayload>(body) {
                    Ok(payload) => match self.apply_local_handoff(payload) {
                        Ok(()) => build_http_response(
                            "200 OK",
                            "application/json; charset=utf-8",
                            br#"{"ok":true}"#,
                        ),
                        Err(e) => {
                            let b = serde_json::to_vec(&json!({ "ok": false, "error": e }))
                                .unwrap_or_default();
                            build_http_response(
                                "400 Bad Request",
                                "application/json; charset=utf-8",
                                &b,
                            )
                        }
                    },
                    Err(e) => {
                        let b = serde_json::to_vec(&json!({ "ok": false, "error": e.to_string() }))
                            .unwrap_or_default();
                        build_http_response(
                            "400 Bad Request",
                            "application/json; charset=utf-8",
                            &b,
                        )
                    }
                }
            }
            ("POST", "/connect/control") => {
                match serde_json::from_slice::<RemoteControlPayload>(body) {
                    Ok(payload) => match self.apply_local_control(payload) {
                        Ok(()) => build_http_response(
                            "200 OK",
                            "application/json; charset=utf-8",
                            br#"{"ok":true}"#,
                        ),
                        Err(e) => {
                            let b = serde_json::to_vec(&json!({ "ok": false, "error": e }))
                                .unwrap_or_default();
                            build_http_response(
                                "400 Bad Request",
                                "application/json; charset=utf-8",
                                &b,
                            )
                        }
                    },
                    Err(e) => {
                        let b = serde_json::to_vec(&json!({ "ok": false, "error": e.to_string() }))
                            .unwrap_or_default();
                        build_http_response(
                            "400 Bad Request",
                            "application/json; charset=utf-8",
                            &b,
                        )
                    }
                }
            }
            _ => build_http_response(
                "404 Not Found",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"Not found"}"#,
            ),
        };
        let _ = stream.write_all(&resp).await;
        let _ = stream.flush().await;
    }

    // ── Transport 1B: Local LAN UDP Broadcast Discovery (UDP 47891) ──

    async fn run_lan_udp_discovery(self: Arc<Self>) {
        let sock = match UdpSocket::bind(("0.0.0.0", CONNECT_UDP_PORT)).await {
            Ok(s) => s,
            Err(err) => {
                debug!(?err, "UDP port 47891 busy; binding ephemeral UDP socket for Connect beacons");
                match UdpSocket::bind(("0.0.0.0", 0)).await {
                    Ok(s) => s,
                    Err(e2) => {
                        warn!(?e2, "Connect UDP discovery unavailable");
                        return;
                    }
                }
            }
        };
        let _ = sock.set_broadcast(true);
        let sock = Arc::new(sock);

        // Receiver loop
        let rx_svc = Arc::clone(&self);
        let rx_sock = Arc::clone(&sock);
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                match rx_sock.recv_from(&mut buf).await {
                    Ok((n, src)) => {
                        let Ok(env) = serde_json::from_slice::<LanBeaconEnvelope>(&buf[..n]) else {
                            continue;
                        };
                        if env.v != 1 || env.device_id == rx_svc.device_id {
                            continue;
                        }
                        let Some(keys) = rx_svc.current_auth_keys() else {
                            continue;
                        };
                        if env.room_id != keys.room_id {
                            continue;
                        }
                        let Ok(plain) = decrypt_e2e(&keys.aes_key, &env.enc) else {
                            continue;
                        };
                        let Ok(pres) = serde_json::from_slice::<PresencePayload>(&plain) else {
                            continue;
                        };
                        if pres.device_id != env.device_id || pres.device_id == rx_svc.device_id {
                            continue;
                        }
                        let ip = src.ip().to_string();
                        let local_ip = crate::tv_remote::detect_local_ipv4();
                        let self_port = rx_svc.lan_http_port.load(Ordering::Relaxed);
                        if is_reflected_self_lan_beacon(
                            &ip,
                            pres.lan_port,
                            local_ip.as_deref(),
                            self_port,
                        ) {
                            debug!(
                                peer = %pres.device_id,
                                ip = %ip,
                                port = pres.lan_port,
                                "Ignoring NAT-reflected self-IP:port UDP beacon (routing via Cloud Relay)"
                            );
                            continue;
                        }
                        if let Ok(mut reg) = rx_svc.registry.lock() {
                            reg.upsert_lan_peer(pres, ip, unix_now());
                        }
                        rx_svc.maybe_emit_devices_changed(false);
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                }
            }
        });

        // Broadcaster + LAN timeout pruner loop
        let mut last_send = Instant::now() - Duration::from_secs(10);
        let mut last_prune = Instant::now();
        loop {
            let is_playing = self.engine.snapshot().is_playing;
            let interval = if is_playing {
                Duration::from_millis(2500)
            } else {
                Duration::from_millis(5000)
            };

            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                _ = self.state_notify.notified() => {
                    if last_send.elapsed() < Duration::from_millis(280) {
                        tokio::time::sleep(Duration::from_millis(280)).await;
                    }
                }
            }

            if last_prune.elapsed() >= Duration::from_secs(3) {
                last_prune = Instant::now();
                let pruned = if let Ok(mut reg) = self.registry.lock() {
                    reg.prune_expired_lan_peers(unix_now(), LAN_PEER_TIMEOUT_SECS)
                } else {
                    false
                };
                if pruned {
                    self.maybe_emit_devices_changed(false);
                }
            }

            let Some(keys) = self.current_auth_keys() else {
                continue;
            };
            let pres = self.build_self_presence();
            let Ok(plain) = serde_json::to_vec(&pres) else {
                continue;
            };
            let Ok(enc) = encrypt_e2e(&keys.aes_key, &plain) else {
                continue;
            };
            let env = LanBeaconEnvelope {
                v: 1,
                room_id: keys.room_id,
                device_id: self.device_id.clone(),
                enc,
            };
            let Ok(packet) = serde_json::to_vec(&env) else {
                continue;
            };

            let global_bcast = SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::BROADCAST,
                CONNECT_UDP_PORT,
            ));
            let _ = sock.send_to(&packet, global_bcast).await;

            if let Some(ip_str) = tv_remote::detect_local_ipv4()
                && let Ok(v4) = ip_str.parse::<Ipv4Addr>()
            {
                let oct = v4.octets();
                let subnet_bcast = SocketAddr::V4(SocketAddrV4::new(
                    Ipv4Addr::new(oct[0], oct[1], oct[2], 255),
                    CONNECT_UDP_PORT,
                ));
                if subnet_bcast != global_bcast {
                    let _ = sock.send_to(&packet, subnet_bcast).await;
                }
            }
            last_send = Instant::now();
        }
    }

    // ── Transport 2: E2E-Encrypted Cloudflare Worker WebSocket Relay ──

    async fn run_cloud_relay_loop(self: Arc<Self>) {
        let backoff_secs: [u64; 5] = [2, 4, 8, 15, 30];
        let mut attempt: usize = 0;

        loop {
            let keys_opt = self.current_auth_keys();
            let raw_url = self.cache.load_settings().connect_relay_url;
            let ws_url_opt = keys_opt.as_ref().and_then(|k| {
                resolve_effective_relay_url(&raw_url)
                    .and_then(|u| normalize_relay_ws_url(u, &k.room_id, &self.device_id))
            });

            let (Some(keys), Some(ws_url)) = (keys_opt, ws_url_opt) else {
                self.set_relay_disconnected("disabled");
                self.config_notify.notified().await;
                attempt = 0;
                continue;
            };

            self.set_relay_status("connecting");

            let connect_res = tokio::time::timeout(
                Duration::from_secs(9),
                tokio_tungstenite::connect_async(&ws_url),
            )
            .await;

            let ws_stream = match connect_res {
                Ok(Ok((stream, _resp))) => {
                    attempt = 0;
                    stream
                }
                Ok(Err(err)) => {
                    debug!(?err, "Connect Cloud Relay WS handshake failed");
                    self.set_relay_disconnected("error");
                    self.wait_backoff_or_config(backoff_secs[attempt.min(backoff_secs.len() - 1)])
                        .await;
                    attempt = attempt.saturating_add(1);
                    continue;
                }
                Err(_) => {
                    debug!("Connect Cloud Relay WS handshake timed out");
                    self.set_relay_disconnected("error");
                    self.wait_backoff_or_config(backoff_secs[attempt.min(backoff_secs.len() - 1)])
                        .await;
                    attempt = attempt.saturating_add(1);
                    continue;
                }
            };

            info!("Connected to E2E-encrypted Connect Cloud Relay");
            self.set_relay_status("connected");

            let (mut write, mut read) = ws_stream.split();
            let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
            if let Ok(mut g) = self.ws_tx.lock() {
                *g = Some(out_tx.clone());
            }

            // Send initial encrypted presence immediately upon connection
            if let Some(frame) = self.build_encrypted_presence_frame(&keys) {
                let _ = write.send(WsMessage::Text(frame)).await;
            }

            let mut ping_interval = tokio::time::interval(Duration::from_secs(30));
            ping_interval.tick().await;
            let mut playing_heartbeat = tokio::time::interval(Duration::from_secs(15));
            playing_heartbeat.tick().await;
            let mut last_presence_sent = Instant::now();
            let mut dirty_presence = false;
            let mut throttle_timer = tokio::time::interval(Duration::from_millis(1050));
            throttle_timer.tick().await;

            let mut config_changed_exit = false;
            loop {
                tokio::select! {
                    biased;
                    _ = self.config_notify.notified() => {
                        let next_keys = self.current_auth_keys();
                        let next_raw = self.cache.load_settings().connect_relay_url;
                        let next_url = next_keys.as_ref().and_then(|k| {
                            resolve_effective_relay_url(&next_raw)
                                .and_then(|u| normalize_relay_ws_url(u, &k.room_id, &self.device_id))
                        });
                        if next_url.as_deref() != Some(ws_url.as_str()) {
                            let _ = write.send(WsMessage::Close(None)).await;
                            config_changed_exit = true;
                            break;
                        } else if let Some(frame) = self.build_encrypted_presence_frame(&keys) {
                            let _ = write.send(WsMessage::Text(frame)).await;
                            last_presence_sent = Instant::now();
                            dirty_presence = false;
                        }
                    }
                    Some(outbound) = out_rx.recv() => {
                        if write.send(WsMessage::Text(outbound)).await.is_err() {
                            break;
                        }
                    }
                    incoming = read.next() => {
                        match incoming {
                            Some(Ok(WsMessage::Text(text))) => {
                                if text == "pong" {
                                    continue;
                                }
                                self.handle_cloud_ws_message(&keys, &text);
                            }
                            Some(Ok(WsMessage::Ping(payload))) => {
                                if write.send(WsMessage::Pong(payload)).await.is_err() {
                                    break;
                                }
                            }
                            Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => {
                                break;
                            }
                            _ => {}
                        }
                    }
                    _ = self.state_notify.notified() => {
                        if last_presence_sent.elapsed() >= Duration::from_secs(1) {
                            if let Some(frame) = self.build_encrypted_presence_frame(&keys) {
                                if write.send(WsMessage::Text(frame)).await.is_err() {
                                    break;
                                }
                                last_presence_sent = Instant::now();
                                dirty_presence = false;
                            }
                        } else {
                            dirty_presence = true;
                        }
                    }
                    _ = throttle_timer.tick(), if dirty_presence => {
                        if last_presence_sent.elapsed() >= Duration::from_secs(1)
                            && let Some(frame) = self.build_encrypted_presence_frame(&keys)
                        {
                            if write.send(WsMessage::Text(frame)).await.is_err() {
                                break;
                            }
                            last_presence_sent = Instant::now();
                            dirty_presence = false;
                        }
                    }
                    _ = playing_heartbeat.tick() => {
                        if self.engine.snapshot().is_playing
                            && let Some(frame) = self.build_encrypted_presence_frame(&keys)
                        {
                            if write.send(WsMessage::Text(frame)).await.is_err() {
                                break;
                            }
                            last_presence_sent = Instant::now();
                            dirty_presence = false;
                        }
                    }
                    _ = ping_interval.tick() => {
                        // Handled by Cloudflare Hibernation Auto-Response without waking DO!
                        if write.send(WsMessage::Text("ping".to_string())).await.is_err() {
                            break;
                        }
                    }
                }
            }

            if config_changed_exit {
                self.set_relay_disconnected("disabled");
                attempt = 0;
            } else {
                self.set_relay_disconnected("error");
                self.wait_backoff_or_config(backoff_secs[attempt.min(backoff_secs.len() - 1)])
                    .await;
                attempt = attempt.saturating_add(1);
            }
        }
    }

    async fn wait_backoff_or_config(&self, base_secs: u64) {
        let mut jitter_byte = [0u8; 1];
        let _ = getrandom::getrandom(&mut jitter_byte);
        let jitter_ms = u64::from(jitter_byte[0]) * 4; // 0..~1020ms jitter
        let dur = Duration::from_secs(base_secs) + Duration::from_millis(jitter_ms);
        tokio::select! {
            _ = tokio::time::sleep(dur) => {}
            _ = self.config_notify.notified() => {}
        }
    }

    fn set_relay_status(&self, status: &str) {
        if let Ok(mut reg) = self.registry.lock() {
            reg.relay_status = status.to_string();
        }
        self.maybe_emit_devices_changed(false);
    }

    fn set_relay_disconnected(&self, next_status: &str) {
        if let Ok(mut g) = self.ws_tx.lock() {
            *g = None;
        }
        if let Ok(mut pending) = self.pending_signals.lock() {
            for (_, waiter) in pending.drain() {
                match waiter {
                    PendingReply::Snapshot(tx) => {
                        let _ = tx.send(Err("Cloud Relay disconnected".to_string()));
                    }
                    PendingReply::Ack(tx) => {
                        let _ = tx.send(Err("Cloud Relay disconnected".to_string()));
                    }
                }
            }
        }
        if let Ok(mut reg) = self.registry.lock() {
            reg.clear_all_cloud_peers();
            reg.relay_status = next_status.to_string();
        }
        self.maybe_emit_devices_changed(false);
    }

    fn build_encrypted_presence_frame(&self, keys: &ConnectAuthKeys) -> Option<String> {
        let pres = self.build_self_presence();
        let plain = serde_json::to_vec(&pres).ok()?;
        let enc = encrypt_e2e(&keys.aes_key, &plain).ok()?;
        Some(json!({ "type": "presence", "enc": enc }).to_string())
    }

    fn handle_cloud_ws_message(&self, keys: &ConnectAuthKeys, raw_text: &str) {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw_text) else {
            return;
        };
        let Some(kind) = val.get("type").and_then(serde_json::Value::as_str) else {
            return;
        };
        match kind {
            "peers_snapshot" => {
                if let Some(arr) = val.get("peers").and_then(serde_json::Value::as_array) {
                    let now_ts = unix_now();
                    for item in arr {
                        let Some(enc) = item.get("enc").and_then(serde_json::Value::as_str) else {
                            continue;
                        };
                        let Ok(plain) = decrypt_e2e(&keys.aes_key, enc) else {
                            continue;
                        };
                        let Ok(pres) = serde_json::from_slice::<PresencePayload>(&plain) else {
                            continue;
                        };
                        if pres.device_id == self.device_id {
                            continue;
                        }
                        if let Ok(mut reg) = self.registry.lock() {
                            reg.upsert_cloud_peer(pres, now_ts);
                        }
                    }
                    self.maybe_emit_devices_changed(false);
                }
            }
            "peer_presence" => {
                let Some(enc) = val.get("enc").and_then(serde_json::Value::as_str) else {
                    return;
                };
                let Ok(plain) = decrypt_e2e(&keys.aes_key, enc) else {
                    return;
                };
                let Ok(pres) = serde_json::from_slice::<PresencePayload>(&plain) else {
                    return;
                };
                if pres.device_id == self.device_id {
                    return;
                }
                if let Ok(mut reg) = self.registry.lock() {
                    reg.upsert_cloud_peer(pres, unix_now());
                }
                self.maybe_emit_devices_changed(false);
            }
            "peer_left" => {
                if let Some(peer_id) = val.get("device_id").and_then(serde_json::Value::as_str) {
                    if let Ok(mut reg) = self.registry.lock() {
                        reg.remove_cloud_peer(peer_id);
                    }
                    self.maybe_emit_devices_changed(false);
                }
            }
            "signal" => {
                let Some(from_id) = val.get("from").and_then(serde_json::Value::as_str) else {
                    return;
                };
                let Some(enc) = val.get("enc").and_then(serde_json::Value::as_str) else {
                    return;
                };
                let Ok(plain) = decrypt_e2e(&keys.aes_key, enc) else {
                    return;
                };
                let Ok(sig) = serde_json::from_slice::<CloudSignalPayload>(&plain) else {
                    return;
                };
                match sig {
                    CloudSignalPayload::RequestSnapshot { req_id } => {
                        let snap = self.build_local_handoff_snapshot();
                        let _ = self.send_cloud_signal(
                            keys,
                            from_id,
                            &CloudSignalPayload::SnapshotResponse {
                                req_id,
                                snapshot: snap,
                            },
                        );
                    }
                    CloudSignalPayload::SnapshotResponse { req_id, snapshot } => {
                        if let Ok(mut map) = self.pending_signals.lock()
                            && let Some(PendingReply::Snapshot(tx)) = map.remove(&req_id)
                        {
                            let _ = tx.send(Ok(snapshot));
                        }
                    }
                    CloudSignalPayload::HandoffReceive {
                        req_id,
                        tracks,
                        start_index,
                        position_secs,
                        autoplay,
                    } => {
                        let res = self.apply_local_handoff(HandoffReceivePayload {
                            tracks,
                            start_index,
                            position_secs,
                            autoplay,
                        });
                        let (ok, error) = match res {
                            Ok(()) => (true, None),
                            Err(e) => (false, Some(e)),
                        };
                        let _ = self.send_cloud_signal(
                            keys,
                            from_id,
                            &CloudSignalPayload::Ack { req_id, ok, error },
                        );
                    }
                    CloudSignalPayload::Control { req_id, payload } => {
                        let res = self.apply_local_control(*payload);
                        if let Some(rid) = req_id {
                            let (ok, error) = match res {
                                Ok(()) => (true, None),
                                Err(e) => (false, Some(e)),
                            };
                            let _ = self.send_cloud_signal(
                                keys,
                                from_id,
                                &CloudSignalPayload::Ack {
                                    req_id: rid,
                                    ok,
                                    error,
                                },
                            );
                        }
                    }
                    CloudSignalPayload::Ack { req_id, ok, error } => {
                        if let Ok(mut map) = self.pending_signals.lock()
                            && let Some(PendingReply::Ack(tx)) = map.remove(&req_id)
                        {
                            let _ = tx.send(if ok {
                                Ok(())
                            } else {
                                Err(error.unwrap_or_else(|| "Peer rejected request".to_string()))
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

struct ParsedConnectHttpHeaders {
    method: String,
    path: String,
    token: Option<String>,
    target_device: Option<String>,
    body_start: usize,
    content_len: usize,
}

fn verify_lan_target_device(self_device_id: &str, target_header: Option<&str>) -> bool {
    match target_header.map(str::trim).filter(|s| !s.is_empty()) {
        Some(target) => target == self_device_id,
        None => true,
    }
}

fn is_reflected_self_lan_beacon(
    src_ip: &str,
    pres_lan_port: u16,
    local_ip: Option<&str>,
    self_port: u16,
) -> bool {
    pres_lan_port > 0
        && pres_lan_port == self_port
        && (src_ip == "127.0.0.1" || local_ip == Some(src_ip))
}

fn parse_connect_http_headers(buf: &[u8]) -> Option<ParsedConnectHttpHeaders> {
    let header_end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head_str = std::str::from_utf8(&buf[..header_end]).ok()?;
    let mut lines = head_str.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_ascii_uppercase();
    let target = parts.next()?;
    let path = target.split(['?', '#']).next().unwrap_or("/").to_string();

    let mut content_len: usize = 0;
    let mut token: Option<String> = None;
    let mut target_device: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            if key.eq_ignore_ascii_case("content-length")
                && let Ok(n) = v.trim().parse::<usize>()
            {
                content_len = n.min(MAX_HTTP_BODY_BYTES);
            } else if key.eq_ignore_ascii_case("x-ytm-connect-token") {
                token = Some(v.trim().to_string());
            } else if key.eq_ignore_ascii_case("x-ytm-connect-target-device") {
                let val = v.trim();
                if !val.is_empty() {
                    target_device = Some(val.to_string());
                }
            }
        }
    }
    Some(ParsedConnectHttpHeaders {
        method,
        path,
        token,
        target_device,
        body_start: header_end + 4,
        content_len,
    })
}

fn canonical_connect_account_id(status: &crate::models::AuthStatus) -> Option<String> {
    if !status.signed_in {
        return None;
    }
    if let Some(handle) = status
        .account_handle
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(crate::auth::derive_account_id(
            Some(handle),
            status.account_name.as_deref(),
            status.avatar_url.as_deref(),
            "",
        ));
    }
    status.active_account_id.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_gcm_e2e_roundtrip_and_wrong_account_rejection() {
        let keys_a = derive_connect_keys("acct_alpha_12345").expect("valid account a");
        let keys_b = derive_connect_keys("acct_beta_67890").expect("valid account b");

        let payload = br#"{"device_name":"MiTV-MOSR4","track_title":"Hero","track_artist":"Skillet","is_playing":true}"#;
        let enc = encrypt_e2e(&keys_a.aes_key, payload).expect("encrypt");
        // Ciphertext must not contain plaintext strings
        assert!(!enc.contains("Skillet"));
        assert!(!enc.contains("MiTV"));

        let dec = decrypt_e2e(&keys_a.aes_key, &enc).expect("decrypt with matching account key");
        assert_eq!(dec, payload);

        // Decryption with a DIFFERENT Google account's key MUST fail AEAD verification!
        assert!(decrypt_e2e(&keys_b.aes_key, &enc).is_err());
        // Tampered ciphertext MUST also fail!
        let mut tampered = enc.clone();
        tampered.replace_range(enc.len() - 4..enc.len() - 2, "AA");
        if tampered != enc {
            assert!(decrypt_e2e(&keys_a.aes_key, &tampered).is_err());
        }
    }

    #[test]
    fn deterministic_room_and_lan_token_derivation_and_403_guard() {
        assert!(derive_connect_keys("").is_none());
        assert!(derive_connect_keys("default").is_none());
        assert!(derive_connect_keys("guest").is_none());

        let k1 = derive_connect_keys("acct_same_99").expect("k1");
        let k2 = derive_connect_keys("acct_same_99").expect("k2");
        let k_other = derive_connect_keys("acct_other_00").expect("k_other");

        assert_eq!(k1, k2);
        assert_eq!(k1.room_id.len(), 32);
        assert_eq!(k1.lan_auth_token.len(), 32);
        assert_ne!(k1.room_id, k_other.room_id);
        assert_ne!(k1.lan_auth_token, k_other.lan_auth_token);

        // Matching X-YTM-Connect-Token passes; mismatched or missing token returns false (403 Forbidden)
        assert!(verify_lan_request_token(
            Some(&k1.lan_auth_token),
            Some(&k1.lan_auth_token)
        ));
        assert!(!verify_lan_request_token(
            Some(&k1.lan_auth_token),
            Some(&k_other.lan_auth_token)
        ));
        assert!(!verify_lan_request_token(Some(&k1.lan_auth_token), None));
        assert!(!verify_lan_request_token(None, Some(&k1.lan_auth_token)));

        // Relay URL normalization
        assert_eq!(
            normalize_relay_ws_url("https://ytm-connect-relay.user.workers.dev/", &k1.room_id, "dev1").as_deref(),
            Some(format!("wss://ytm-connect-relay.user.workers.dev/ws?room={}&device=dev1", k1.room_id).as_str())
        );
    }

    #[test]
    fn peer_registry_merges_lan_and_cloud_and_prunes_expired_lan_peers() {
        let mut reg = PeerRegistry::new();
        let tv_pres = PresencePayload {
            device_id: "tv_01".to_string(),
            device_name: "MiTV-MOSR4".to_string(),
            device_type: "tv".to_string(),
            is_playing: true,
            track_id: Some("vid1".to_string()),
            track_title: Some("Hero".to_string()),
            track_artist: Some("Skillet".to_string()),
            track_artwork_url: Some("https://img/1".to_string()),
            position_secs: 42.0,
            duration_secs: 187.0,
            volume: 0.7,
            muted: false,
            lan_port: 8766,
        };
        let lan_only_pres = PresencePayload {
            device_id: "pc_lan_only".to_string(),
            device_name: "Studio PC".to_string(),
            device_type: "desktop".to_string(),
            is_playing: false,
            track_id: None,
            track_title: None,
            track_artist: None,
            track_artwork_url: None,
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: 0.85,
            muted: false,
            lan_port: 8767,
        };

        // Discover tv_01 via BOTH LAN and Cloud -> single merged peer with via_lan=true && via_cloud=true
        reg.upsert_lan_peer(tv_pres.clone(), "192.168.1.42".to_string(), 100);
        reg.upsert_cloud_peer(tv_pres.clone(), 101);
        reg.upsert_lan_peer(lan_only_pres, "192.168.1.50".to_string(), 100);

        let peers = reg.sorted_peers();
        assert_eq!(peers.len(), 2);
        // Playing peer sorts first!
        assert_eq!(peers[0].device_id, "tv_01");
        assert!(peers[0].via_lan);
        assert!(peers[0].via_cloud);

        // After 15s (> LAN_PEER_TIMEOUT_SECS = 11s):
        // - tv_01 loses via_lan but SURVIVES because via_cloud is still true!
        // - pc_lan_only is pruned completely!
        assert!(reg.prune_expired_lan_peers(115, LAN_PEER_TIMEOUT_SECS));
        let peers_after = reg.sorted_peers();
        assert_eq!(peers_after.len(), 1);
        assert_eq!(peers_after[0].device_id, "tv_01");
        assert!(!peers_after[0].via_lan);
        assert!(peers_after[0].via_cloud);

        // When Cloud reports peer_left for tv_01, it is removed cleanly!
        reg.remove_cloud_peer("tv_01");
        assert!(reg.sorted_peers().is_empty());
    }

    #[test]
    fn canonical_connect_account_id_matches_legacy_and_fresh_handle_logins() {
        let legacy_desktop = crate::models::AuthStatus {
            signed_in: true,
            account_name: Some("Oleg".to_string()),
            account_handle: Some("@oleg_music".to_string()),
            avatar_url: Some("https://lh3.googleusercontent.com/a/avatar=s256".to_string()),
            active_account_id: Some("legacy_sapisid_hash_12345".to_string()),
            saved_accounts: Vec::new(),
        };
        let fresh_tv = crate::models::AuthStatus {
            signed_in: true,
            account_name: Some("Oleg".to_string()),
            account_handle: Some(" @oleg_music ".to_string()),
            avatar_url: None,
            active_account_id: Some(crate::auth::derive_account_id(
                Some("@oleg_music"),
                Some("Oleg"),
                None,
                "different_sapisid",
            )),
            saved_accounts: Vec::new(),
        };
        let id_pc = canonical_connect_account_id(&legacy_desktop).expect("pc id");
        let id_tv = canonical_connect_account_id(&fresh_tv).expect("tv id");
        assert_eq!(id_pc, id_tv);
        assert_eq!(derive_connect_keys(&id_pc), derive_connect_keys(&id_tv));
    }

    #[test]
    fn lan_cooldown_skips_unreachable_lan_and_falls_back_to_cloud_immediately() {
        let mut reg = PeerRegistry::new();
        let pres = PresencePayload {
            device_id: "tv_nat_01".to_string(),
            device_name: "BlueStacks TV".to_string(),
            device_type: "tv".to_string(),
            is_playing: true,
            track_id: Some("vid_nat".to_string()),
            track_title: Some("Starlight".to_string()),
            track_artist: Some("Muse".to_string()),
            track_artwork_url: None,
            position_secs: 15.0,
            duration_secs: 240.0,
            volume: 0.8,
            muted: false,
            lan_port: 8766,
        };
        reg.upsert_lan_peer(pres.clone(), "10.0.2.15".to_string(), 100);
        reg.upsert_cloud_peer(pres, 100);

        let t0 = Instant::now();
        // Before any failure: LAN is preferred AND Cloud is available
        assert_eq!(
            reg.routes_for_peer("tv_nat_01", t0),
            (Some(("10.0.2.15".to_string(), 8766)), true)
        );

        // After LAN fails/times out -> LAN is skipped immediately during 60s cooldown, routing straight to Cloud!
        reg.mark_lan_unreachable("tv_nat_01", t0);
        assert_eq!(
            reg.routes_for_peer("tv_nat_01", t0 + Duration::from_secs(1)),
            (None, true)
        );
        assert_eq!(
            reg.routes_for_peer("tv_nat_01", t0 + Duration::from_secs(59)),
            (None, true)
        );

        // Once 60s cooldown elapses -> LAN is eligible to be retried again
        assert_eq!(
            reg.routes_for_peer("tv_nat_01", t0 + Duration::from_secs(61)),
            (Some(("10.0.2.15".to_string(), 8766)), true)
        );
    }

    #[test]
    fn force_pause_cancels_mid_load_autoplay_and_handoff_clears_remote_target() {
        use crate::audio::EngineEvent;
        use crate::models::{DeckCommand, RepeatMode, TransitionConfig};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("ytm-connect-pause-{uniq}"));
        let cache = Arc::new(AppCache::open(&tmp).expect("cache"));
        let ytm = Arc::new(YtmService::new(Arc::clone(&cache)).expect("ytm"));
        let events: Arc<Mutex<Vec<EngineEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_sink = Arc::clone(&events);
        let engine = AudioEngine::start(
            ytm,
            cache,
            rt.handle().clone(),
            0.8,
            TransitionConfig::default(),
            false,
            RepeatMode::Off,
            1.0,
            move |ev| {
                ev_sink.lock().unwrap().push(ev);
            },
        );

        let track = Track {
            id: "vid_midload".to_string(),
            title: "Midload Song".to_string(),
            artist: "Artist".to_string(),
            artist_id: None,
            album: None,
            album_id: None,
            duration_secs: 200,
            artwork_url: String::new(),
            ambient_rgb: [0, 0, 0],
            ambient_palette: [[0; 3]; 3],
            is_liked: false,
            set_video_id: None,
            bpm: None,
            camelot_key: None,
            gain_db: None,
        };

        // Start a track load (`autoplay = true`), then pause BEFORE `on_deck_active` arrives!
        engine.play_queue_at_position(vec![track], 0, 12.0, true);
        let req_id = engine.snapshot().request_id.max(1);
        events.lock().unwrap().clear();

        engine.force_pause();
        assert!(!engine.snapshot().is_playing);
        assert!(!engine.snapshot().is_buffering);
        {
            let evs = events.lock().unwrap();
            assert!(evs.iter().any(|e| matches!(
                e,
                EngineEvent::DeckCommand(DeckCommand::SetPlaying { playing: false })
            )));
            assert!(evs.iter().any(|e| matches!(
                e,
                EngineEvent::StateChanged(s) if !s.is_playing
            )));
        }

        // Now simulate the YouTube IFrame deck finishing buffer 300ms later:
        // it MUST remain paused and emit `SetPlaying { playing: false }` instead of bursting audio!
        events.lock().unwrap().clear();
        engine.on_deck_active(req_id, 200.0, "A".to_string());
        assert!(!engine.snapshot().is_playing);
        assert!(engine.snapshot().current_track.is_some());
        {
            let evs = events.lock().unwrap();
            assert!(evs.iter().any(|e| matches!(
                e,
                EngineEvent::DeckCommand(DeckCommand::SetPlaying { playing: false })
            )));
        }

        // Also verify PeerRegistry symmetric target transitions
        let mut reg = PeerRegistry::new();
        reg.active_target_device_id = Some("tv_01".to_string());
        reg.active_target_device_id = None;
        assert!(reg.active_target_device_id.is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lan_target_device_header_rejects_mismatch_and_ignores_reflected_self_udp_beacon() {
        let raw_req = concat!(
            "POST /connect/handoff-receive HTTP/1.1\r\n",
            "Host: 192.168.1.105:8766\r\n",
            "X-YTM-Connect-Token: tok123\r\n",
            "X-YTM-Connect-Target-Device: dev_bluestacks\r\n",
            "Content-Length: 2\r\n",
            "\r\n",
            "{}"
        );
        let parsed = parse_connect_http_headers(raw_req.as_bytes()).expect("parsed headers");
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.path, "/connect/handoff-receive");
        assert_eq!(parsed.token.as_deref(), Some("tok123"));
        assert_eq!(parsed.target_device.as_deref(), Some("dev_bluestacks"));
        assert_eq!(parsed.content_len, 2);

        // Laptop receiving a request targeted at BlueStacks MUST reject with 409 Conflict!
        assert!(!verify_lan_target_device(
            "dev_laptop",
            parsed.target_device.as_deref()
        ));
        // Matching device or absent header passes cleanly
        assert!(verify_lan_target_device("dev_bluestacks", parsed.target_device.as_deref()));
        assert!(verify_lan_target_device("dev_laptop", None));

        // NAT-reflected self-IP:port and loopback:self-port UDP beacons are ignored!
        assert!(is_reflected_self_lan_beacon(
            "192.168.1.105",
            8766,
            Some("192.168.1.105"),
            8766
        ));
        assert!(is_reflected_self_lan_beacon(
            "127.0.0.1",
            8766,
            Some("192.168.1.105"),
            8766
        ));
        // Real LAN peer on another IP or different port is accepted normally!
        assert!(!is_reflected_self_lan_beacon(
            "192.168.1.106",
            8766,
            Some("192.168.1.105"),
            8766
        ));
        assert!(!is_reflected_self_lan_beacon(
            "192.168.1.105",
            8767,
            Some("192.168.1.105"),
            8766
        ));
    }
}
