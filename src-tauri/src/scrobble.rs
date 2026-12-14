//! Last.fm & ListenBrainz Scrobbling Service with Encrypted Credential Storage & Offline SQLite Retry Queue.

use crate::cache::AppCache;
use crate::models::{ScrobbleSettings, ScrobbleStatus, Track};
use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{debug, warn};

const SCROBBLE_FILE: &str = "scrobble.enc";

pub struct ScrobbleService {
    cache: Arc<AppCache>,
    creds_path: PathBuf,
    settings: RwLock<ScrobbleSettings>,
    runtime: tokio::runtime::Handle,
}

impl ScrobbleService {
    pub fn new(cache: Arc<AppCache>, base_dir: PathBuf, runtime: tokio::runtime::Handle) -> Arc<Self> {
        let creds_path = base_dir.join(SCROBBLE_FILE);
        let loaded = load_encrypted_settings(&creds_path).unwrap_or_default();
        let svc = Arc::new(Self {
            cache,
            creds_path,
            settings: RwLock::new(loaded),
            runtime,
        });

        // Background offline retry flusher (every 90s; 0 network calls when queue is empty!).
        let bg = Arc::clone(&svc);
        svc.runtime.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(90));
            interval.tick().await;
            loop {
                interval.tick().await;
                bg.flush_queue().await;
            }
        });

        svc
    }

    pub fn status(&self) -> ScrobbleStatus {
        let g = self.settings.read().unwrap_or_else(|e| e.into_inner());
        ScrobbleStatus {
            listenbrainz_enabled: g.listenbrainz_enabled,
            listenbrainz_configured: !g.listenbrainz_token.trim().is_empty(),
            lastfm_enabled: g.lastfm_enabled,
            lastfm_configured: !g.lastfm_api_key.trim().is_empty()
                && !g.lastfm_api_secret.trim().is_empty()
                && !g.lastfm_session_key.trim().is_empty(),
            queued_count: self.cache.scrobble_queue_len(),
        }
    }

    pub fn update_settings(&self, patch: ScrobbleSettings) -> anyhow::Result<ScrobbleStatus> {
        let next = {
            let mut g = self.settings.write().unwrap_or_else(|e| e.into_inner());
            g.listenbrainz_enabled = patch.listenbrainz_enabled;
            if !patch.listenbrainz_token.trim().is_empty() {
                g.listenbrainz_token = patch.listenbrainz_token.trim().to_string();
            }
            g.lastfm_enabled = patch.lastfm_enabled;
            if !patch.lastfm_api_key.trim().is_empty() {
                g.lastfm_api_key = patch.lastfm_api_key.trim().to_string();
            }
            if !patch.lastfm_api_secret.trim().is_empty() {
                g.lastfm_api_secret = patch.lastfm_api_secret.trim().to_string();
            }
            if !patch.lastfm_session_key.trim().is_empty() {
                g.lastfm_session_key = patch.lastfm_session_key.trim().to_string();
            }
            g.clone()
        };
        save_encrypted_settings(&self.creds_path, &next)?;
        Ok(self.status())
    }

    pub fn clear_credentials(&self, target: &str) -> anyhow::Result<ScrobbleStatus> {
        let next = {
            let mut g = self.settings.write().unwrap_or_else(|e| e.into_inner());
            match target {
                "listenbrainz" => {
                    g.listenbrainz_enabled = false;
                    g.listenbrainz_token.clear();
                }
                "lastfm" => {
                    g.lastfm_enabled = false;
                    g.lastfm_api_key.clear();
                    g.lastfm_api_secret.clear();
                    g.lastfm_session_key.clear();
                }
                _ => {
                    *g = ScrobbleSettings::default();
                }
            }
            g.clone()
        };
        save_encrypted_settings(&self.creds_path, &next)?;
        Ok(self.status())
    }

    pub fn notify_now_playing(self: &Arc<Self>, track: &Track) {
        let cfg = self.settings.read().unwrap_or_else(|e| e.into_inner()).clone();
        let lb_on = cfg.listenbrainz_enabled && !cfg.listenbrainz_token.trim().is_empty();
        let lfm_on = cfg.lastfm_enabled
            && !cfg.lastfm_api_key.trim().is_empty()
            && !cfg.lastfm_api_secret.trim().is_empty()
            && !cfg.lastfm_session_key.trim().is_empty();
        if !lb_on && !lfm_on {
            return;
        }
        let track_c = track.clone();
        let http = self.cache.http_client();
        self.runtime.spawn(async move {
            if lb_on {
                let body = build_listenbrainz_payload(&track_c, None);
                let _ = http
                    .post("https://api.listenbrainz.org/1/submit-listens")
                    .header("Authorization", format!("Token {}", cfg.listenbrainz_token.trim()))
                    .json(&body)
                    .timeout(Duration::from_secs(6))
                    .send()
                    .await;
            }
            if lfm_on {
                let form = build_lastfm_signed_params(
                    "track.updateNowPlaying",
                    &track_c,
                    None,
                    &cfg.lastfm_api_key,
                    &cfg.lastfm_api_secret,
                    &cfg.lastfm_session_key,
                );
                let _ = http
                    .post("https://ws.audioscrobbler.com/2.0/")
                    .form(&form)
                    .timeout(Duration::from_secs(6))
                    .send()
                    .await;
            }
        });
    }

    pub fn enqueue_scrobble(self: &Arc<Self>, track: &Track) {
        let cfg = self.settings.read().unwrap_or_else(|e| e.into_inner()).clone();
        let now = unix_now();
        let mut queued_any = false;
        if cfg.listenbrainz_enabled && !cfg.listenbrainz_token.trim().is_empty() {
            self.cache.enqueue_scrobble_row(track, now, "listenbrainz");
            queued_any = true;
        }
        if cfg.lastfm_enabled
            && !cfg.lastfm_api_key.trim().is_empty()
            && !cfg.lastfm_api_secret.trim().is_empty()
            && !cfg.lastfm_session_key.trim().is_empty()
        {
            self.cache.enqueue_scrobble_row(track, now, "lastfm");
            queued_any = true;
        }
        if queued_any {
            let svc = Arc::clone(self);
            self.runtime.spawn(async move {
                svc.flush_queue().await;
            });
        }
    }

    pub async fn flush_queue(&self) {
        let rows = self.cache.load_due_scrobbles(25);
        if rows.is_empty() {
            return;
        }
        let cfg = self.settings.read().unwrap_or_else(|e| e.into_inner()).clone();
        let http = self.cache.http_client();
        for (id, track, played_at, target, attempts) in rows {
            let ok = match target.as_str() {
                "listenbrainz" => {
                    if !cfg.listenbrainz_enabled || cfg.listenbrainz_token.trim().is_empty() {
                        continue;
                    }
                    let body = build_listenbrainz_payload(&track, Some(played_at));
                    matches!(
                        http.post("https://api.listenbrainz.org/1/submit-listens")
                            .header(
                                "Authorization",
                                format!("Token {}", cfg.listenbrainz_token.trim()),
                            )
                            .json(&body)
                            .timeout(Duration::from_secs(8))
                            .send()
                            .await,
                        Ok(resp) if resp.status().is_success()
                    )
                }
                "lastfm" => {
                    if !cfg.lastfm_enabled
                        || cfg.lastfm_api_key.trim().is_empty()
                        || cfg.lastfm_api_secret.trim().is_empty()
                        || cfg.lastfm_session_key.trim().is_empty()
                    {
                        continue;
                    }
                    let form = build_lastfm_signed_params(
                        "track.scrobble",
                        &track,
                        Some(played_at),
                        &cfg.lastfm_api_key,
                        &cfg.lastfm_api_secret,
                        &cfg.lastfm_session_key,
                    );
                    matches!(
                        http.post("https://ws.audioscrobbler.com/2.0/")
                            .form(&form)
                            .timeout(Duration::from_secs(8))
                            .send()
                            .await,
                        Ok(resp) if resp.status().is_success()
                    )
                }
                _ => true,
            };

            if ok {
                self.cache.delete_scrobble_row(id);
            } else {
                let next_attempts = attempts.saturating_add(1);
                if next_attempts >= 10 {
                    debug!(id, target, "Dropping scrobble after 10 failed retries");
                    self.cache.delete_scrobble_row(id);
                } else {
                    let backoff = (30i64 * (1i64 << next_attempts.min(6))).min(1800);
                    self.cache
                        .mark_scrobble_retry(id, next_attempts, unix_now() + backoff);
                }
            }
        }
    }

    pub async fn test_connection(&self, target: &str) -> Result<String, String> {
        let cfg = self.settings.read().unwrap_or_else(|e| e.into_inner()).clone();
        let http = self.cache.http_client();
        match target {
            "listenbrainz" => {
                if cfg.listenbrainz_token.trim().is_empty() {
                    return Err("ListenBrainz token is empty".to_string());
                }
                let resp = http
                    .get("https://api.listenbrainz.org/1/validate-token")
                    .header("Authorization", format!("Token {}", cfg.listenbrainz_token.trim()))
                    .timeout(Duration::from_secs(6))
                    .send()
                    .await
                    .map_err(|e| format!("Network error: {e}"))?;
                let val: Value = resp
                    .json()
                    .await
                    .map_err(|e| format!("Invalid ListenBrainz response: {e}"))?;
                if val.get("valid").and_then(Value::as_bool) == Some(true) {
                    let user = val
                        .get("user_name")
                        .and_then(Value::as_str)
                        .unwrap_or("Connected");
                    Ok(format!("ListenBrainz OK ({user})"))
                } else {
                    Err("Invalid ListenBrainz user token".to_string())
                }
            }
            "lastfm" => {
                if cfg.lastfm_api_key.trim().is_empty()
                    || cfg.lastfm_api_secret.trim().is_empty()
                    || cfg.lastfm_session_key.trim().is_empty()
                {
                    return Err("Enter Last.fm API Key, Secret, and Session Key".to_string());
                }
                let mut params = BTreeMap::new();
                params.insert("api_key".to_string(), cfg.lastfm_api_key.trim().to_string());
                params.insert("method".to_string(), "user.getInfo".to_string());
                params.insert("sk".to_string(), cfg.lastfm_session_key.trim().to_string());
                let sig = compute_lastfm_signature(&params, cfg.lastfm_api_secret.trim());
                params.insert("api_sig".to_string(), sig);
                params.insert("format".to_string(), "json".to_string());
                let resp = http
                    .get("https://ws.audioscrobbler.com/2.0/")
                    .query(&params)
                    .timeout(Duration::from_secs(6))
                    .send()
                    .await
                    .map_err(|e| format!("Network error: {e}"))?;
                let val: Value = resp
                    .json()
                    .await
                    .map_err(|e| format!("Invalid Last.fm response: {e}"))?;
                if let Some(name) = val.pointer("/user/name").and_then(Value::as_str) {
                    Ok(format!("Last.fm OK ({name})"))
                } else if let Some(msg) = val.get("message").and_then(Value::as_str) {
                    Err(format!("Last.fm: {msg}"))
                } else {
                    Err("Last.fm authentication failed".to_string())
                }
            }
            _ => Err("Unknown scrobble target".to_string()),
        }
    }
}

pub fn build_listenbrainz_payload(track: &Track, listened_at: Option<i64>) -> Value {
    let mut meta = json!({
        "artist_name": track.artist,
        "track_name": track.title,
        "additional_info": {
            "media_player": "YouTube Music Desktop",
            "submission_client": "YouTube Music Desktop",
            "duration": track.duration_secs,
        }
    });
    if let Some(ref album) = track.album
        && !album.trim().is_empty()
    {
        meta["release_name"] = json!(album);
    }
    if let Some(ts) = listened_at {
        json!({
            "listen_type": "single",
            "payload": [{
                "listened_at": ts,
                "track_metadata": meta
            }]
        })
    } else {
        json!({
            "listen_type": "playing_now",
            "payload": [{
                "track_metadata": meta
            }]
        })
    }
}

pub fn compute_lastfm_signature(params: &BTreeMap<String, String>, api_secret: &str) -> String {
    let mut raw = String::new();
    for (k, v) in params {
        if k == "format" || k == "callback" {
            continue;
        }
        raw.push_str(k);
        raw.push_str(v);
    }
    raw.push_str(api_secret);
    let mut hasher = Md5::new();
    hasher.update(raw.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn build_lastfm_signed_params(
    method: &str,
    track: &Track,
    played_at: Option<i64>,
    api_key: &str,
    api_secret: &str,
    session_key: &str,
) -> Vec<(String, String)> {
    let mut params = BTreeMap::new();
    params.insert("api_key".to_string(), api_key.trim().to_string());
    params.insert("artist".to_string(), track.artist.clone());
    params.insert("method".to_string(), method.to_string());
    params.insert("sk".to_string(), session_key.trim().to_string());
    params.insert("track".to_string(), track.title.clone());
    if let Some(ref album) = track.album
        && !album.trim().is_empty()
    {
        params.insert("album".to_string(), album.clone());
    }
    if track.duration_secs > 0 {
        params.insert("duration".to_string(), track.duration_secs.to_string());
    }
    if let Some(ts) = played_at {
        params.insert("timestamp".to_string(), ts.to_string());
    }
    let sig = compute_lastfm_signature(&params, api_secret.trim());
    params.insert("api_sig".to_string(), sig);
    params.insert("format".to_string(), "json".to_string());
    params.into_iter().collect()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(target_os = "windows")]
fn protect_bytes(plain: &[u8]) -> anyhow::Result<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(output.pbData.cast())));
        Ok(slice)
    }
}

#[cfg(target_os = "windows")]
fn unprotect_bytes(cipher: &[u8]) -> anyhow::Result<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(output.pbData.cast())));
        Ok(slice)
    }
}

#[cfg(not(target_os = "windows"))]
fn protect_bytes(plain: &[u8]) -> anyhow::Result<Vec<u8>> {
    Ok(plain.to_vec())
}

#[cfg(not(target_os = "windows"))]
fn unprotect_bytes(cipher: &[u8]) -> anyhow::Result<Vec<u8>> {
    Ok(cipher.to_vec())
}

fn save_encrypted_settings(path: &Path, settings: &ScrobbleSettings) -> anyhow::Result<()> {
    let raw = serde_json::to_vec(settings)?;
    let enc = protect_bytes(&raw)?;
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, enc)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn load_encrypted_settings(path: &Path) -> Option<ScrobbleSettings> {
    let enc = fs::read(path).ok()?;
    let plain = match unprotect_bytes(&enc) {
        Ok(b) => b,
        Err(err) => {
            warn!(?err, "Could not decrypt saved scrobble settings");
            return None;
        }
    };
    serde_json::from_slice(&plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{default_ambient_palette, default_ambient_rgb};

    fn sample_track() -> Track {
        Track {
            id: "vidScrob123".to_string(),
            title: "Starlight".to_string(),
            artist: "Muse".to_string(),
            artist_id: None,
            album: Some("Black Holes and Revelations".to_string()),
            album_id: None,
            duration_secs: 240,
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

    #[test]
    fn builds_listenbrainz_and_lastfm_signed_scrobble_payloads_and_persists_queue() {
        let track = sample_track();
        let np = build_listenbrainz_payload(&track, None);
        assert_eq!(np["listen_type"], "playing_now");
        assert_eq!(np["payload"][0]["track_metadata"]["track_name"], "Starlight");
        assert_eq!(np["payload"][0]["track_metadata"]["release_name"], "Black Holes and Revelations");

        let scrob = build_listenbrainz_payload(&track, Some(1_700_000_000));
        assert_eq!(scrob["listen_type"], "single");
        assert_eq!(scrob["payload"][0]["listened_at"], 1_700_000_000);

        let form = build_lastfm_signed_params(
            "track.scrobble",
            &track,
            Some(1_700_000_000),
            "myapikey",
            "mysecret",
            "mysess",
        );
        let sig = form
            .iter()
            .find(|(k, _)| k == "api_sig")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert_eq!(sig.len(), 32);
        assert!(sig.chars().all(|c| c.is_ascii_hexdigit()));

        // Verify SQLite offline retry queue roundtrip.
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-scrob-test-{uniq}"));
        let cache = AppCache::open(&dir).unwrap();
        assert_eq!(cache.scrobble_queue_len(), 0);
        cache.enqueue_scrobble_row(&track, 1_700_000_000, "listenbrainz");
        assert_eq!(cache.scrobble_queue_len(), 1);
        let due = cache.load_due_scrobbles(10);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1.title, "Starlight");
        assert_eq!(due[0].3, "listenbrainz");
        cache.delete_scrobble_row(due[0].0);
        assert_eq!(cache.scrobble_queue_len(), 0);
        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }
}
