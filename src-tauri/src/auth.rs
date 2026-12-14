use crate::models::{AuthStatus, SavedAccountSummary};
use crate::windows::MAIN_WINDOW_LABEL;
use crate::ytm::{YtmService, extract_cookie_value};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, anyhow};
#[cfg(not(target_os = "android"))]
use base64::Engine as _;
#[cfg(not(target_os = "android"))]
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
#[cfg(not(target_os = "android"))]
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(not(target_os = "android"))]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(not(target_os = "android"))]
use tauri::webview::PageLoadEvent;
#[cfg(not(target_os = "android"))]
use tauri::{WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri::{AppHandle, Emitter, Manager};
#[cfg(not(target_os = "android"))]
use tokio::sync::Notify;
#[cfg(not(target_os = "android"))]
use tracing::{debug, error};
use tracing::{info, warn};
#[cfg(not(target_os = "android"))]
use url::Url;

#[cfg(not(target_os = "android"))]
const KEYRING_SERVICE: &str = "com.ytmdesktop.app";
/// Stores ONLY a tiny 44-byte base64 32-byte AES-256 master key (well below Windows
/// Credential Manager's hard 2,560-byte blob limit!).
#[cfg(not(target_os = "android"))]
const KEYRING_MASTER_KEY_USER: &str = "session_master_key_v1";
/// Legacy keyring entry (deleted cleanly on migration or sign-out).
#[cfg(not(target_os = "android"))]
const KEYRING_LEGACY_COOKIE_USER: &str = "google_ytm_session_cookie";

const SESSION_FILE_NAME: &str = "auth_session.enc";
#[cfg(target_os = "windows")]
const DPAPI_KEY_FILE_NAME: &str = "auth_key.dpapi";
#[cfg(unix)]
const UNIX_KEY_FILE_NAME: &str = "auth_key.bin";
const SESSION_MAGIC: &[u8; 4] = b"YTM1";
const NONCE_LEN: usize = 12;
const VAULT_VERSION: u8 = 2;

pub const LOGIN_WINDOW_LABEL: &str = "google-auth";

#[cfg(not(target_os = "android"))]
const GOOGLE_SIGNIN_URL: &str =
    "https://accounts.google.com/ServiceLogin?service=youtube&uilel=3&passive=true&continue=https%3A%2F%2Fmusic.youtube.com%2F";
#[cfg(not(target_os = "android"))]
const GOOGLE_ADD_ACCOUNT_URL: &str =
    "https://accounts.google.com/AccountChooser?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F&prompt=select_account";

/// Legacy single-account session payload (kept for 100% seamless zero-logout migration).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedAuthSession {
    pub cookie_header: String,
    pub sapisid: String,
    pub account_name: Option<String>,
    pub avatar_url: Option<String>,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedAuthAccount {
    pub id: String,
    pub cookie_header: String,
    pub sapisid: String,
    pub account_name: Option<String>,
    #[serde(default)]
    pub account_handle: Option<String>,
    pub avatar_url: Option<String>,
    pub updated_at: u64,
}

impl PersistedAuthAccount {
    pub fn to_legacy_session(&self) -> PersistedAuthSession {
        PersistedAuthSession {
            cookie_header: self.cookie_header.clone(),
            sapisid: self.sapisid.clone(),
            account_name: self.account_name.clone(),
            avatar_url: self.avatar_url.clone(),
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedAuthVault {
    pub version: u8,
    pub active_account_id: Option<String>,
    pub accounts: Vec<PersistedAuthAccount>,
}

impl Default for PersistedAuthVault {
    fn default() -> Self {
        Self {
            version: VAULT_VERSION,
            active_account_id: None,
            accounts: Vec::new(),
        }
    }
}

impl PersistedAuthVault {
    pub fn active_account(&self) -> Option<&PersistedAuthAccount> {
        if let Some(ref active_id) = self.active_account_id
            && let Some(found) = self.accounts.iter().find(|a| &a.id == active_id)
        {
            return Some(found);
        }
        self.accounts.first()
    }

    pub fn summaries(&self) -> Vec<SavedAccountSummary> {
        let active_id = self.active_account().map(|a| a.id.as_str());
        self.accounts
            .iter()
            .map(|a| SavedAccountSummary {
                id: a.id.clone(),
                account_name: a
                    .account_name
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Google Account".to_string()),
                account_handle: a.account_handle.clone(),
                avatar_url: a.avatar_url.clone(),
                is_active: active_id == Some(a.id.as_str()),
            })
            .collect()
    }

    pub fn upsert_and_activate(&mut self, account: PersistedAuthAccount) {
        self.version = VAULT_VERSION;
        let target_id = account.id.clone();
        if let Some(existing) = self.accounts.iter_mut().find(|a| a.id == target_id) {
            *existing = account;
        } else {
            self.accounts.push(account);
        }
        self.active_account_id = Some(target_id);
    }

    pub fn switch_active(&mut self, account_id: &str) -> anyhow::Result<PersistedAuthAccount> {
        let found = self
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
            .ok_or_else(|| anyhow!("Saved account '{account_id}' not found"))?;
        self.active_account_id = Some(found.id.clone());
        Ok(found)
    }

    pub fn remove(&mut self, account_id: &str) -> Option<PersistedAuthAccount> {
        let idx = self.accounts.iter().position(|a| a.id == account_id)?;
        self.accounts.remove(idx);
        if self.active_account_id.as_deref() == Some(account_id) {
            self.active_account_id = self.accounts.first().map(|a| a.id.clone());
        }
        self.active_account().cloned()
    }
}

/// Derives a stable, deterministic account ID (16-char SHA-1 hex) from normalized handle/name +
/// avatar fingerprint (falling back to SAPISID hash) so re-signing into an existing Google account
/// updates its tokens cleanly without creating duplicate entries!
pub fn derive_account_id(
    account_handle: Option<&str>,
    account_name: Option<&str>,
    avatar_url: Option<&str>,
    sapisid: &str,
) -> String {
    let mut hasher = Sha1::new();
    let handle = account_handle.map(str::trim).filter(|s| !s.is_empty());
    let name = account_name.map(str::trim).filter(|s| !s.is_empty());
    let avatar_base = avatar_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| u.split('=').next().unwrap_or(u));

    if let Some(h) = handle {
        hasher.update(b"handle:");
        hasher.update(h.to_lowercase().as_bytes());
    } else if let Some(n) = name {
        hasher.update(b"name:");
        hasher.update(n.to_lowercase().as_bytes());
        if let Some(av) = avatar_base {
            hasher.update(b"|av:");
            hasher.update(av.to_ascii_lowercase().as_bytes());
        }
    } else {
        hasher.update(b"sapisid:");
        hasher.update(sapisid.trim().as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub struct AuthManager {
    base_dir: PathBuf,
    vault_lock: Mutex<()>,
    login_open: AtomicBool,
    active_cancel: Mutex<Option<Arc<AtomicBool>>>,
}

impl AuthManager {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            vault_lock: Mutex::new(()),
            login_open: AtomicBool::new(false),
            active_cancel: Mutex::new(None),
        }
    }

    pub fn session_file_path(&self) -> PathBuf {
        self.base_dir.join(SESSION_FILE_NAME)
    }

    #[cfg(target_os = "windows")]
    fn dpapi_key_file_path(&self) -> PathBuf {
        self.base_dir.join(DPAPI_KEY_FILE_NAME)
    }

    #[cfg(unix)]
    fn unix_key_file_path(&self) -> PathBuf {
        self.base_dir.join(UNIX_KEY_FILE_NAME)
    }

    pub fn is_login_window_active(&self) -> bool {
        self.login_open.load(Ordering::Relaxed)
    }

    /// Cancels any active login watcher cleanly (called on user cancel or app exit).
    pub fn cancel_login_watcher(&self) {
        self.login_open.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.active_cancel.lock()
            && let Some(flag) = guard.take()
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Loads and decrypts the multi-account vault from `auth_session.enc`, seamlessly migrating
    /// legacy single-account `PersistedAuthSession` files (and legacy keyring entries) without
    /// ever logging out existing users.
    pub fn load_vault(&self) -> PersistedAuthVault {
        let _guard = self.vault_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.load_vault_locked()
    }

    fn load_vault_locked(&self) -> PersistedAuthVault {
        let session_path = self.session_file_path();
        if session_path.exists() {
            match self.load_existing_master_key() {
                Ok(Some(key)) => match read_and_decrypt_vault_file(&session_path, &key) {
                    Ok((vault, migrated)) => {
                        if migrated && !vault.accounts.is_empty() {
                            if let Err(err) = write_and_verify_vault_file(&session_path, &key, &vault) {
                                warn!(?err, "Vault migration re-save failed (keeping in-memory migrated vault)");
                            } else {
                                info!(accounts = vault.accounts.len(), "Migrated legacy auth_session.enc to multi-account vault");
                            }
                        }
                        return vault;
                    }
                    Err(err) => {
                        warn!(?err, path = ?session_path, "Failed decrypting saved auth vault");
                    }
                },
                Ok(None) => {
                    warn!(path = ?session_path, "Encrypted auth session exists but master key was not found");
                }
                Err(err) => {
                    warn!(?err, "Failed reading auth master key from credential vault");
                }
            }
        }

        // One-time seamless migration if a legacy raw cookie still exists in OS keyring.
        #[cfg(not(target_os = "android"))]
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_LEGACY_COOKIE_USER)
            && let Ok(legacy_cookie) = entry.get_password()
            && !legacy_cookie.trim().is_empty()
            && let Some(sapisid) = extract_cookie_value(&legacy_cookie, "SAPISID")
                .or_else(|| extract_cookie_value(&legacy_cookie, "__Secure-3PAPISID"))
        {
            let id = derive_account_id(None, None, None, &sapisid);
            let acc = PersistedAuthAccount {
                id: id.clone(),
                cookie_header: legacy_cookie,
                sapisid,
                account_name: None,
                account_handle: None,
                avatar_url: None,
                updated_at: unix_now_secs(),
            };
            let vault = PersistedAuthVault {
                version: VAULT_VERSION,
                active_account_id: Some(id),
                accounts: vec![acc],
            };
            if let Ok(key) = self.get_or_create_master_key()
                && write_and_verify_vault_file(&session_path, &key, &vault).is_ok()
            {
                let _ = entry.delete_credential();
            }
            return vault;
        }

        PersistedAuthVault::default()
    }

    pub fn save_vault(&self, vault: &PersistedAuthVault) -> anyhow::Result<()> {
        let _guard = self.vault_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.save_vault_locked(vault)
    }

    fn save_vault_locked(&self, vault: &PersistedAuthVault) -> anyhow::Result<()> {
        if vault.accounts.is_empty() {
            return self.clear_saved_session();
        }
        fs::create_dir_all(&self.base_dir).with_context(|| {
            format!("Failed creating app local data dir {:?}", self.base_dir)
        })?;
        let key = self.get_or_create_master_key()?;
        let session_path = self.session_file_path();
        write_and_verify_vault_file(&session_path, &key, vault)?;
        info!(
            path = ?session_path,
            accounts = vault.accounts.len(),
            active = ?vault.active_account_id,
            "Saved and verified AES-256-GCM encrypted multi-account vault"
        );
        Ok(())
    }

    pub fn list_saved_accounts(&self) -> Vec<SavedAccountSummary> {
        self.load_vault().summaries()
    }

    pub fn active_account(&self) -> Option<PersistedAuthAccount> {
        self.load_vault().active_account().cloned()
    }

    /// Loads the active account as a legacy `PersistedAuthSession` (kept for backward compatibility).
    pub fn load_saved_session(&self) -> Option<PersistedAuthSession> {
        self.active_account().map(|a| a.to_legacy_session())
    }

    pub fn upsert_account_and_activate(
        &self,
        account: PersistedAuthAccount,
    ) -> anyhow::Result<PersistedAuthVault> {
        if account.cookie_header.trim().is_empty() {
            return Err(anyhow!("Refusing to persist empty Google cookie header"));
        }
        let _guard = self.vault_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut vault = self.load_vault_locked();
        vault.upsert_and_activate(account);
        self.save_vault_locked(&vault)?;
        Ok(vault)
    }

    pub fn switch_active_account(
        &self,
        account_id: &str,
    ) -> anyhow::Result<(PersistedAuthAccount, PersistedAuthVault)> {
        let _guard = self.vault_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut vault = self.load_vault_locked();
        let active = vault.switch_active(account_id)?;
        self.save_vault_locked(&vault)?;
        Ok((active, vault))
    }

    pub fn remove_account(
        &self,
        account_id: &str,
    ) -> anyhow::Result<(Option<PersistedAuthAccount>, PersistedAuthVault)> {
        let _guard = self.vault_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut vault = self.load_vault_locked();
        let next_active = vault.remove(account_id);
        self.save_vault_locked(&vault)?;
        Ok((next_active, vault))
    }

    pub fn update_account_metadata(
        &self,
        account_id: &str,
        account_name: Option<String>,
        account_handle: Option<String>,
        avatar_url: Option<String>,
    ) -> anyhow::Result<PersistedAuthVault> {
        let _guard = self.vault_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut vault = self.load_vault_locked();
        if let Some(acc) = vault.accounts.iter_mut().find(|a| a.id == account_id) {
            if account_name.is_some() {
                acc.account_name = account_name;
            }
            if account_handle.is_some() {
                acc.account_handle = account_handle;
            }
            if avatar_url.is_some() {
                acc.avatar_url = avatar_url;
            }
            acc.updated_at = unix_now_secs();
            self.save_vault_locked(&vault)?;
        }
        Ok(vault)
    }

    /// Populates `active_account_id` and frontend-safe `saved_accounts` on `AuthStatus`
    /// (NEVER exposes raw cookies or SAPISID to JS).
    pub fn enrich_auth_status(&self, mut status: AuthStatus) -> AuthStatus {
        let vault = self.load_vault();
        if status.active_account_id.is_none() && status.signed_in {
            status.active_account_id = vault.active_account().map(|a| a.id.clone());
        }
        status.saved_accounts = vault.summaries();
        status
    }

    /// Backward-compatible single-session writer (upserts cleanly into the multi-account vault).
    pub fn save_session(&self, session: &PersistedAuthSession) -> anyhow::Result<()> {
        let id = derive_account_id(
            None,
            session.account_name.as_deref(),
            session.avatar_url.as_deref(),
            &session.sapisid,
        );
        let acc = PersistedAuthAccount {
            id,
            cookie_header: session.cookie_header.clone(),
            sapisid: session.sapisid.clone(),
            account_name: session.account_name.clone(),
            account_handle: None,
            avatar_url: session.avatar_url.clone(),
            updated_at: session.updated_at,
        };
        let _ = self.upsert_account_and_activate(acc)?;
        Ok(())
    }

    /// Removes the encrypted session file (and any legacy keyring cookie) on explicit Sign Out.
    pub fn clear_saved_session(&self) -> anyhow::Result<()> {
        let session_path = self.session_file_path();
        if session_path.exists() {
            fs::remove_file(&session_path)
                .with_context(|| format!("Failed removing {:?}", session_path))?;
        }
        let tmp_path = session_path.with_extension("enc.tmp");
        if tmp_path.exists() {
            let _ = fs::remove_file(&tmp_path);
        }
        #[cfg(not(target_os = "android"))]
        if let Ok(legacy) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_LEGACY_COOKIE_USER) {
            let _ = legacy.delete_credential();
        }
        Ok(())
    }

    fn load_existing_master_key(&self) -> anyhow::Result<Option<[u8; 32]>> {
        // 1. Try OS Credential Vault (Windows Credential Manager / macOS Keychain / Secret Service).
        #[cfg(not(target_os = "android"))]
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_MASTER_KEY_USER) {
            match entry.get_password() {
                Ok(b64) => {
                    if let Ok(raw) = BASE64.decode(b64.trim())
                        && raw.len() == 32
                    {
                        let mut key = [0u8; 32];
                        key.copy_from_slice(&raw);
                        return Ok(Some(key));
                    }
                }
                Err(keyring::Error::NoEntry) => {}
                Err(err) => {
                    debug!(?err, "Keyring master key lookup fell back to DPAPI check");
                }
            }
        }

        // 2. Fallback: Windows DPAPI user-bound key file (if Credential Manager was unavailable).
        #[cfg(target_os = "windows")]
        {
            let dpapi_path = self.dpapi_key_file_path();
            if dpapi_path.exists() {
                let protected = fs::read(&dpapi_path)
                    .with_context(|| format!("Failed reading {:?}", dpapi_path))?;
                let raw = windows_dpapi_unprotect(&protected)?;
                if raw.len() == 32 {
                    let mut key = [0u8; 32];
                    key.copy_from_slice(&raw);
                    return Ok(Some(key));
                }
            }
        }

        // 2b. Fallback on Linux/Unix & Primary on Android: owner-only (0600) local key file in app-private dir.
        #[cfg(unix)]
        {
            let key_path = self.unix_key_file_path();
            if key_path.exists() {
                let raw =
                    fs::read(&key_path).with_context(|| format!("Failed reading {:?}", key_path))?;
                if raw.len() == 32 {
                    let mut key = [0u8; 32];
                    key.copy_from_slice(&raw);
                    return Ok(Some(key));
                }
            }
        }

        Ok(None)
    }

    fn get_or_create_master_key(&self) -> anyhow::Result<[u8; 32]> {
        if let Some(existing) = self.load_existing_master_key()? {
            return Ok(existing);
        }

        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key)
            .map_err(|e| anyhow!("OS CSPRNG failed generating session key: {e}"))?;

        #[cfg(target_os = "android")]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::create_dir_all(&self.base_dir)?;
            let key_path = self.unix_key_file_path();
            fs::write(&key_path, key)
                .with_context(|| format!("Failed writing Android app-private key {:?}", key_path))?;
            fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))
                .with_context(|| format!("Failed setting 0600 permissions on {:?}", key_path))?;
            let verify = fs::read(&key_path)?;
            if verify.as_slice() != key {
                return Err(anyhow!("Android app-private master key verification mismatch"));
            }
            return Ok(key);
        }

        #[cfg(not(target_os = "android"))]
        {
            let b64 = BASE64.encode(key);

            // Primary: store tiny 44-byte base64 key in OS Credential Vault (Windows Credential Manager / GNOME Keyring).
            let keyring_err = match keyring::Entry::new(KEYRING_SERVICE, KEYRING_MASTER_KEY_USER) {
                Ok(entry) => match entry.set_password(&b64) {
                    Ok(()) => match entry.get_password() {
                        Ok(read_back) if read_back.trim() == b64 => {
                            return Ok(key);
                        }
                        Ok(_) => anyhow!("OS Credential Vault read-back mismatch"),
                        Err(e) => anyhow!("OS Credential Vault read-back failed: {e}"),
                    },
                    Err(e) => anyhow!("OS Credential Vault write failed: {e}"),
                },
                Err(e) => anyhow!("OS Credential Vault init failed: {e}"),
            };

            // Automatic Windows DPAPI fallback if Credential Manager is unavailable or locked down.
            #[cfg(target_os = "windows")]
            {
                warn!(
                    err = %keyring_err,
                    "Falling back to Windows DPAPI for 32-byte auth master key"
                );
                fs::create_dir_all(&self.base_dir)?;
                let protected = windows_dpapi_protect(&key)?;
                let dpapi_path = self.dpapi_key_file_path();
                fs::write(&dpapi_path, &protected)
                    .with_context(|| format!("Failed writing DPAPI key {:?}", dpapi_path))?;
                let verify = windows_dpapi_unprotect(&fs::read(&dpapi_path)?)?;
                if verify.as_slice() != key {
                    return Err(anyhow!("DPAPI master key verification mismatch"));
                }
                Ok(key)
            }

            // Automatic Linux/Unix fallback: chmod 0600 owner-only key file if GNOME Keyring / Secret Service is locked.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                warn!(
                    err = %keyring_err,
                    "OS Secret Service unavailable/locked; falling back to chmod 0600 key file"
                );
                fs::create_dir_all(&self.base_dir)?;
                let key_path = self.unix_key_file_path();
                fs::write(&key_path, key)
                    .with_context(|| format!("Failed writing local key {:?}", key_path))?;
                fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))
                    .with_context(|| format!("Failed setting 0600 permissions on {:?}", key_path))?;
                let verify = fs::read(&key_path)?;
                if verify.as_slice() != key {
                    return Err(anyhow!("Local Unix master key verification mismatch"));
                }
                Ok(key)
            }

            #[cfg(not(any(target_os = "windows", unix)))]
            Err(keyring_err)
        }
    }

    /// Authenticates directly from a YouTube Music `Cookie:` header string (used by the built-in
    /// Android TV Phone Wi-Fi Remote 1-click sign-in), saves into the encrypted multi-account
    /// vault, and notifies the main window cleanly!
    pub async fn sign_in_with_pasted_cookies(
        &self,
        app: &AppHandle,
        ytm: &YtmService,
        raw_cookie_header: &str,
    ) -> anyhow::Result<AuthStatus> {
        let cookie_header = raw_cookie_header
            .trim()
            .strip_prefix("Cookie:")
            .or_else(|| raw_cookie_header.trim().strip_prefix("cookie:"))
            .unwrap_or(raw_cookie_header.trim())
            .trim()
            .to_string();
        if cookie_header.is_empty() {
            return Err(anyhow!("Cookie header is empty"));
        }
        let sapisid = extract_cookie_value(&cookie_header, "SAPISID")
            .or_else(|| extract_cookie_value(&cookie_header, "__Secure-3PAPISID"))
            .ok_or_else(|| {
                anyhow!("Missing SAPISID / __Secure-3PAPISID cookie — please copy the full Cookie header from music.youtube.com")
            })?;

        let mut status = ytm.sign_in_with_cookie(&cookie_header).await?;
        let acc_id = derive_account_id(
            status.account_handle.as_deref(),
            status.account_name.as_deref(),
            status.avatar_url.as_deref(),
            &sapisid,
        );
        ytm.set_active_account_id(Some(&acc_id));
        status.active_account_id = Some(acc_id.clone());

        let persisted_acc = PersistedAuthAccount {
            id: acc_id,
            cookie_header,
            sapisid,
            account_name: status.account_name.clone(),
            account_handle: status.account_handle.clone(),
            avatar_url: status.avatar_url.clone(),
            updated_at: unix_now_secs(),
        };
        let vault = self.upsert_account_and_activate(persisted_acc)?;
        status.saved_accounts = vault.summaries();
        let _ = app.emit_to(MAIN_WINDOW_LABEL, "auth:changed", &status);
        if let Some(c) = app.try_state::<Arc<crate::connect::ConnectService>>() {
            c.notify_config_or_auth_changed();
        }
        info!(?status, "Signed in via pasted YouTube Music cookies and saved encrypted vault");
        Ok(status)
    }

    /// Opens a standard decorated, closable, non-modal Google Sign-In window (`google-auth`)
    /// using a fresh ephemeral `%TEMP%\ytm-desktop-login-*` WebView2 profile so adding another
    /// Google account (`select_account == true`) preserves all previously saved accounts cleanly!
    #[cfg(not(target_os = "android"))]
    pub fn open_google_login_popup(
        &self,
        app: &AppHandle,
        ytm: Arc<YtmService>,
        select_account: bool,
    ) -> anyhow::Result<()> {
        if let Some(existing) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
            let _ = existing.show();
            let _ = existing.unminimize();
            let _ = existing.set_focus();
            return Ok(());
        }

        self.cancel_login_watcher();

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        // Ephemeral profile strictly in OS %TEMP% (never inside workspace or main WebView2 dir).
        let temp_profile = std::env::temp_dir().join(format!("ytm-desktop-login-{ts}"));
        let _ = fs::create_dir_all(&temp_profile);

        let url = Url::parse(if select_account {
            GOOGLE_ADD_ACCOUNT_URL
        } else {
            GOOGLE_SIGNIN_URL
        })?;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let page_notify = Arc::new(Notify::new());
        if let Ok(mut g) = self.active_cancel.lock() {
            *g = Some(Arc::clone(&cancel_flag));
        }
        self.login_open.store(true, Ordering::SeqCst);

        let notify_load = Arc::clone(&page_notify);

        // CRITICAL: `on_page_load` executes synchronously inside WebView2's `NavigationCompleted`
        // COM callback on the Windows UI thread! NEVER call `cookies_for_url()` or `destroy()`
        // synchronously here (that deadlocks WebView2's STA thread!). Simply poke `Notify`!
        let title = if select_account {
            "Add Google Account — YouTube Music"
        } else {
            "Sign in with Google — YouTube Music"
        };
        let build_res =
            WebviewWindowBuilder::new(app, LOGIN_WINDOW_LABEL, WebviewUrl::External(url))
                .title(title)
                .decorations(true)
                .closable(true)
                .minimizable(true)
                .resizable(true)
                .inner_size(500.0, 680.0)
                .min_inner_size(420.0, 560.0)
                .center()
                .data_directory(temp_profile.clone())
                .on_page_load(move |_window, payload| {
                    if payload.event() == PageLoadEvent::Finished {
                        notify_load.notify_one();
                    }
                })
                .build();

        let login_win = match build_res {
            Ok(w) => w,
            Err(err) => {
                self.cancel_login_watcher();
                let _ = fs::remove_dir_all(&temp_profile);
                return Err(err.into());
            }
        };

        // CRITICAL: NEVER call `api.prevent_close()` on `google-auth`!
        // Clicking `X` MUST immediately close the login popup and abort the async watcher.
        let app_close = app.clone();
        let cancel_close = Arc::clone(&cancel_flag);
        let notify_close = Arc::clone(&page_notify);
        let temp_close = temp_profile.clone();
        login_win.on_window_event(move |event| match event {
            WindowEvent::CloseRequested { .. } => {
                cancel_close.store(true, Ordering::SeqCst);
                notify_close.notify_one();
                if let Some(auth_mgr) = app_close.try_state::<Arc<AuthManager>>() {
                    auth_mgr.login_open.store(false, Ordering::SeqCst);
                }
                info!("Google Sign-In window closed by user; auth watcher cancelled");
            }
            WindowEvent::Destroyed => {
                cancel_close.store(true, Ordering::SeqCst);
                notify_close.notify_one();
                if let Some(auth_mgr) = app_close.try_state::<Arc<AuthManager>>() {
                    auth_mgr.login_open.store(false, Ordering::SeqCst);
                }
                let cleanup_path = temp_close.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(900));
                    let _ = fs::remove_dir_all(&cleanup_path);
                });
            }
            _ => {}
        });

        let _ = login_win.show();
        let _ = login_win.set_focus();

        // Lightweight non-blocking async cookie watcher (wakes on PageLoadEvent::Finished
        // AND every 500ms until authenticated cookies appear or the window is closed/cancelled).
        let app_watch = app.clone();
        let cancel_watch = Arc::clone(&cancel_flag);
        let notify_watch = Arc::clone(&page_notify);
        let temp_watch = temp_profile;

        tauri::async_runtime::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                tokio::select! {
                    _ = ticker.tick() => {}
                    _ = notify_watch.notified() => {}
                }

                if cancel_watch.load(Ordering::SeqCst) {
                    debug!("Google Sign-In watcher exited cleanly (cancelled)");
                    break;
                }

                let Some(win) = app_watch.get_webview_window(LOGIN_WINDOW_LABEL) else {
                    debug!("Google Sign-In watcher exited (window closed)");
                    break;
                };

                let win_probe = win.clone();
                let probe_res =
                    tokio::task::spawn_blocking(move || extract_ytm_auth_cookies(&win_probe)).await;

                let cookie_header = match probe_res {
                    Ok(Some(header)) => header,
                    Ok(None) => continue,
                    Err(_) => continue,
                };

                if cancel_watch.swap(true, Ordering::SeqCst) {
                    break;
                }

                info!("Detected authenticated YouTube Music HttpOnly cookies; destroying login popup immediately");

                // 1. Immediately destroy the login popup window (NEVER leave music.youtube.com open!).
                let win_destroy = win.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = win_destroy.destroy();
                })
                .await;

                if let Some(auth_mgr) = app_watch.try_state::<Arc<AuthManager>>() {
                    auth_mgr.login_open.store(false, Ordering::SeqCst);
                }

                // 2. Authenticate Rust YouTube Music client & upsert into multi-account AES-256-GCM vault.
                match ytm.sign_in_with_cookie(&cookie_header).await {
                    Ok(mut status) => {
                        let sapisid = extract_cookie_value(&cookie_header, "SAPISID")
                            .or_else(|| extract_cookie_value(&cookie_header, "__Secure-3PAPISID"))
                            .unwrap_or_default();
                        let acc_id = derive_account_id(
                            status.account_handle.as_deref(),
                            status.account_name.as_deref(),
                            status.avatar_url.as_deref(),
                            &sapisid,
                        );
                        ytm.set_active_account_id(Some(&acc_id));
                        status.active_account_id = Some(acc_id.clone());

                        let persisted_acc = PersistedAuthAccount {
                            id: acc_id,
                            cookie_header: cookie_header.clone(),
                            sapisid,
                            account_name: status.account_name.clone(),
                            account_handle: status.account_handle.clone(),
                            avatar_url: status.avatar_url.clone(),
                            updated_at: unix_now_secs(),
                        };

                        if let Some(auth_mgr) = app_watch.try_state::<Arc<AuthManager>>() {
                            match auth_mgr.upsert_account_and_activate(persisted_acc) {
                                Ok(vault) => {
                                    status.saved_accounts = vault.summaries();
                                }
                                Err(err) => {
                                    error!(
                                        ?err,
                                        "CRITICAL: Failed persisting encrypted Google account vault"
                                    );
                                    let _ = app_watch.emit_to(
                                        MAIN_WINDOW_LABEL,
                                        "auth-error",
                                        format!(
                                            "Signed in, but could not save account to disk: {err}"
                                        ),
                                    );
                                }
                            }
                        }

                        let _ = app_watch.emit_to(MAIN_WINDOW_LABEL, "auth:changed", &status);
                        if let Some(c) = app_watch.try_state::<Arc<crate::connect::ConnectService>>() {
                            c.notify_config_or_auth_changed();
                        }
                        if let Some(main) = app_watch.get_webview_window(MAIN_WINDOW_LABEL) {
                            let _ = main.show();
                            let _ = main.set_focus();
                        }
                        info!(?status, "Google Sign-In complete, saved to multi-account vault");
                    }
                    Err(err) => {
                        warn!(?err, "Captured cookies failed YouTube Music verification");
                        let _ = app_watch.emit_to(
                            MAIN_WINDOW_LABEL,
                            "auth-error",
                            format!("Sign-in verification failed: {err}"),
                        );
                    }
                }

                // 3. Delete temporary login WebView2 profile folder cleanly.
                tokio::time::sleep(Duration::from_millis(900)).await;
                let _ = fs::remove_dir_all(&temp_watch);
                break;
            }

            if let Some(auth_mgr) = app_watch.try_state::<Arc<AuthManager>>() {
                auth_mgr.login_open.store(false, Ordering::SeqCst);
            }
        });

        Ok(())
    }

    #[cfg(target_os = "android")]
    pub fn open_google_login_popup(
        &self,
        app: &AppHandle,
        _ytm: Arc<YtmService>,
        select_account: bool,
    ) -> anyhow::Result<()> {
        let _ = app.emit_to(MAIN_WINDOW_LABEL, "android-open-google-login", select_account);
        Ok(())
    }

    /// Switches immediately to another saved Google account in 1 click, isolating per-account
    /// SQLite caches and hydrating RustyPipe + InnerTube cookies cleanly!
    pub async fn switch_account(
        &self,
        app: &AppHandle,
        ytm: &YtmService,
        account_id: &str,
    ) -> anyhow::Result<AuthStatus> {
        let (target, vault) = self.switch_active_account(account_id)?;
        let mut status = ytm.activate_persisted_account(&target).await;
        status.active_account_id = Some(target.id.clone());
        status.saved_accounts = vault.summaries();
        let _ = app.emit_to(MAIN_WINDOW_LABEL, "auth:changed", &status);
        if let Some(c) = app.try_state::<Arc<crate::connect::ConnectService>>() {
            c.notify_config_or_auth_changed();
        }
        info!(account_id = %target.id, name = ?status.account_name, "Switched active Google account");
        Ok(status)
    }

    /// Removes a specific saved account from the encrypted vault and deletes its isolated cache.
    /// If the removed account was active, seamlessly switches to the next saved account or guest.
    pub async fn remove_saved_account(
        &self,
        app: &AppHandle,
        ytm: &YtmService,
        account_id: &str,
    ) -> anyhow::Result<AuthStatus> {
        let was_active = self
            .active_account()
            .is_some_and(|a| a.id == account_id);
        let (next_active, vault) = self.remove_account(account_id)?;
        ytm.clear_account_cache(account_id);

        let status = if was_active {
            if let Some(next_acc) = next_active {
                let mut st = ytm.activate_persisted_account(&next_acc).await;
                st.active_account_id = Some(next_acc.id.clone());
                st.saved_accounts = vault.summaries();
                st
            } else {
                ytm.sign_out().await;
                AuthStatus {
                    saved_accounts: vault.summaries(),
                    ..Default::default()
                }
            }
        } else {
            let mut st = ytm.auth_status();
            st.saved_accounts = vault.summaries();
            st
        };

        let _ = app.emit_to(MAIN_WINDOW_LABEL, "auth:changed", &status);
        if let Some(c) = app.try_state::<Arc<crate::connect::ConnectService>>() {
            c.notify_config_or_auth_changed();
        }
        Ok(status)
    }

    /// Signs out the currently active account (clearing its private cache and falling back to
    /// another saved account if one remains, or clean guest mode otherwise).
    pub async fn sign_out(&self, app: &AppHandle, ytm: &YtmService) -> anyhow::Result<AuthStatus> {
        if let Some(active) = self.active_account() {
            return self.remove_saved_account(app, ytm, &active.id).await;
        }
        self.clear_saved_session()?;
        ytm.sign_out().await;
        let status = AuthStatus::default();
        let _ = app.emit_to(MAIN_WINDOW_LABEL, "auth:changed", &status);
        if let Some(c) = app.try_state::<Arc<crate::connect::ConnectService>>() {
            c.notify_config_or_auth_changed();
        }
        Ok(status)
    }
}

/// Encrypts any JSON-serializable auth payload with AES-256-GCM: `YTM1 || nonce[12] || ciphertext+tag`.
fn encrypt_json_bytes<T: Serialize>(key: &[u8; 32], value: &T) -> anyhow::Result<Vec<u8>> {
    let plaintext = serde_json::to_vec(value).context("Failed serializing auth payload")?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| anyhow!("AES key init error: {e}"))?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    getrandom::getrandom(&mut nonce_bytes)
        .map_err(|e| anyhow!("OS CSPRNG failed generating GCM nonce: {e}"))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_ref())
        .map_err(|e| anyhow!("AES-256-GCM encryption failed: {e}"))?;

    let mut out = Vec::with_capacity(SESSION_MAGIC.len() + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(SESSION_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn decrypt_raw_plaintext(key: &[u8; 32], blob: &[u8]) -> anyhow::Result<Vec<u8>> {
    let header_len = SESSION_MAGIC.len() + NONCE_LEN;
    if blob.len() <= header_len || &blob[..4] != SESSION_MAGIC {
        return Err(anyhow!("Invalid encrypted auth session header"));
    }
    let nonce = Nonce::from_slice(&blob[4..header_len]);
    let ciphertext = &blob[header_len..];
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| anyhow!("AES key init error: {e}"))?;
    cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| anyhow!("AES-256-GCM decryption failed (wrong key or tampered file): {e}"))
}

/// Encrypts `PersistedAuthSession` JSON with AES-256-GCM: `YTM1 || nonce[12] || ciphertext+tag`.
pub fn encrypt_session_bytes(
    key: &[u8; 32],
    session: &PersistedAuthSession,
) -> anyhow::Result<Vec<u8>> {
    encrypt_json_bytes(key, session)
}

/// Decrypts `YTM1 || nonce[12] || ciphertext+tag` back into `PersistedAuthSession`.
pub fn decrypt_session_bytes(
    key: &[u8; 32],
    blob: &[u8],
) -> anyhow::Result<PersistedAuthSession> {
    let plaintext = decrypt_raw_plaintext(key, blob)?;
    let session: PersistedAuthSession =
        serde_json::from_slice(&plaintext).context("Failed parsing decrypted auth session JSON")?;
    Ok(session)
}

pub fn encrypt_vault_bytes(
    key: &[u8; 32],
    vault: &PersistedAuthVault,
) -> anyhow::Result<Vec<u8>> {
    encrypt_json_bytes(key, vault)
}

/// Decrypts `PersistedAuthVault` (v2) OR seamlessly migrates a legacy single-account
/// `PersistedAuthSession` blob into a 1-account `PersistedAuthVault` (`migrated = true`).
pub fn decrypt_vault_or_legacy_bytes(
    key: &[u8; 32],
    blob: &[u8],
) -> anyhow::Result<(PersistedAuthVault, bool)> {
    let plaintext = decrypt_raw_plaintext(key, blob)?;
    if let Ok(mut vault) = serde_json::from_slice::<PersistedAuthVault>(&plaintext)
        && vault.version >= VAULT_VERSION
    {
        vault.accounts.retain(|a| !a.cookie_header.trim().is_empty());
        if let Some(ref active) = vault.active_account_id
            && !vault.accounts.iter().any(|a| &a.id == active)
        {
            vault.active_account_id = vault.accounts.first().map(|a| a.id.clone());
        }
        return Ok((vault, false));
    }

    let legacy: PersistedAuthSession =
        serde_json::from_slice(&plaintext).context("Failed parsing decrypted auth vault/session JSON")?;
    if legacy.cookie_header.trim().is_empty() {
        return Ok((PersistedAuthVault::default(), true));
    }
    let id = derive_account_id(
        None,
        legacy.account_name.as_deref(),
        legacy.avatar_url.as_deref(),
        &legacy.sapisid,
    );
    let acc = PersistedAuthAccount {
        id: id.clone(),
        cookie_header: legacy.cookie_header,
        sapisid: legacy.sapisid,
        account_name: legacy.account_name,
        account_handle: None,
        avatar_url: legacy.avatar_url,
        updated_at: legacy.updated_at,
    };
    let vault = PersistedAuthVault {
        version: VAULT_VERSION,
        active_account_id: Some(id),
        accounts: vec![acc],
    };
    Ok((vault, true))
}

pub fn write_and_verify_vault_file(
    path: &Path,
    key: &[u8; 32],
    vault: &PersistedAuthVault,
) -> anyhow::Result<()> {
    let blob = encrypt_vault_bytes(key, vault)?;
    let tmp_path = path.with_extension("enc.tmp");
    fs::write(&tmp_path, &blob)
        .with_context(|| format!("Failed writing temp vault file {:?}", tmp_path))?;
    if let Err(rename_err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(path);
        fs::rename(&tmp_path, path).with_context(|| {
            format!("Failed atomically moving {:?} -> {:?}: {rename_err}", tmp_path, path)
        })?;
    }
    let (verified, _) = read_and_decrypt_vault_file(path, key)
        .context("Post-save encrypted vault read-back verification failed")?;
    if verified != *vault {
        return Err(anyhow!("Post-save encrypted vault verification content mismatch"));
    }
    Ok(())
}

pub fn read_and_decrypt_vault_file(
    path: &Path,
    key: &[u8; 32],
) -> anyhow::Result<(PersistedAuthVault, bool)> {
    let blob = fs::read(path).with_context(|| format!("Failed reading {:?}", path))?;
    decrypt_vault_or_legacy_bytes(key, &blob)
}

pub fn write_and_verify_session_file(
    path: &Path,
    key: &[u8; 32],
    session: &PersistedAuthSession,
) -> anyhow::Result<()> {
    let blob = encrypt_session_bytes(key, session)?;
    let tmp_path = path.with_extension("enc.tmp");
    fs::write(&tmp_path, &blob)
        .with_context(|| format!("Failed writing temp session file {:?}", tmp_path))?;
    if let Err(rename_err) = fs::rename(&tmp_path, path) {
        // Fallback if an antivirus scanner momentarily locked the destination file on Windows.
        let _ = fs::remove_file(path);
        fs::rename(&tmp_path, path).with_context(|| {
            format!("Failed atomically moving {:?} -> {:?}: {rename_err}", tmp_path, path)
        })?;
    }

    // Immediate read-back & decrypt verification (NEVER assume write succeeded silently!).
    let verified = read_and_decrypt_session_file(path, key)
        .context("Post-save encrypted session read-back verification failed")?;
    if verified.cookie_header != session.cookie_header || verified.sapisid != session.sapisid {
        return Err(anyhow!(
            "Post-save encrypted session verification content mismatch"
        ));
    }
    Ok(())
}

pub fn read_and_decrypt_session_file(
    path: &Path,
    key: &[u8; 32],
) -> anyhow::Result<PersistedAuthSession> {
    let blob = fs::read(path).with_context(|| format!("Failed reading {:?}", path))?;
    decrypt_session_bytes(key, &blob)
}

#[cfg(target_os = "windows")]
fn windows_dpapi_protect(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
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
        )
        .map_err(|e| anyhow!("Windows CryptProtectData failed: {e}"))?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

#[cfg(target_os = "windows")]
fn windows_dpapi_unprotect(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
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
        )
        .map_err(|e| anyhow!("Windows CryptUnprotectData failed: {e}"))?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Checks if the login WebView has landed on authenticated `https://music.youtube.com` and
/// extracts ALL native cookies (including `HttpOnly` cookies like `SAPISID`, `__Secure-3PAPISID`,
/// `SID`, `__Secure-3PSID`, `HSID`, `SSID`, `LOGIN_INFO`) from both `music.youtube.com` and
/// `youtube.com` using Tauri v2's native Rust `cookies_for_url` API.
#[cfg(not(target_os = "android"))]
fn extract_ytm_auth_cookies(win: &WebviewWindow) -> Option<String> {
    let cur_url = win.url().ok()?;
    let host = cur_url.host_str().unwrap_or("").to_ascii_lowercase();

    if host != "music.youtube.com" {
        return None;
    }

    let mut merged: HashMap<String, String> = HashMap::new();

    if let Ok(yt_origin) = Url::parse("https://www.youtube.com/")
        && let Ok(cookies) = win.cookies_for_url(yt_origin)
    {
        for c in cookies {
            if !c.value().is_empty() {
                merged.insert(c.name().to_string(), c.value().to_string());
            }
        }
    }

    if let Ok(ytm_origin) = Url::parse("https://music.youtube.com/")
        && let Ok(cookies) = win.cookies_for_url(ytm_origin)
    {
        for c in cookies {
            if !c.value().is_empty() {
                merged.insert(c.name().to_string(), c.value().to_string());
            }
        }
    }

    let has_sapisid = merged.contains_key("SAPISID") || merged.contains_key("__Secure-3PAPISID");
    let has_sid = merged.contains_key("SID") || merged.contains_key("__Secure-3PSID");

    if !has_sapisid || !has_sid {
        return None;
    }

    let mut pairs: Vec<String> = merged
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    pairs.sort();
    Some(pairs.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_gcm_persists_large_8kb_google_cookie_session_cleanly() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-auth-test-{uniq}"));
        fs::create_dir_all(&dir).expect("create temp auth dir");
        let path = dir.join(SESSION_FILE_NAME);

        // Simulate realistic 8 KB Google cookie string (3x larger than Windows Credential Manager's 2560-byte cap!)
        let mut big_cookie = String::from(
            "SID=g.a000testSID; __Secure-3PSID=g.a000test3PSID; SAPISID=sapisid_test_123/AbCdEf; __Secure-3PAPISID=sapisid_test_123/AbCdEf",
        );
        for i in 0..80 {
            big_cookie.push_str(&format!(
                "; COOKIE_{i:02}={}",
                "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8S9t0U1v2W3x4Y5z6".repeat(2)
            ));
        }
        assert!(
            big_cookie.len() > 8000,
            "Expected >8KB realistic Google cookie payload, got {}",
            big_cookie.len()
        );

        let session = PersistedAuthSession {
            cookie_header: big_cookie,
            sapisid: "sapisid_test_123/AbCdEf".to_string(),
            account_name: Some("Test Listener".to_string()),
            avatar_url: Some("https://lh3.googleusercontent.com/a/example".to_string()),
            updated_at: unix_now_secs(),
        };

        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).expect("generate test key");

        write_and_verify_session_file(&path, &key, &session)
            .expect("write & verify 8KB AES-256-GCM session file");

        // Confirm plaintext cookie does NOT appear unencrypted on disk!
        let raw_on_disk = fs::read(&path).expect("read encrypted file");
        assert!(raw_on_disk.starts_with(SESSION_MAGIC));
        assert!(
            !String::from_utf8_lossy(&raw_on_disk).contains("sapisid_test_123"),
            "Session file must be encrypted on disk"
        );

        // Confirm reading back with correct key restores the exact 8 KB session
        let loaded = read_and_decrypt_session_file(&path, &key).expect("decrypt saved session");
        assert_eq!(loaded, session);

        // Confirm wrong key fails decryption cleanly
        let mut wrong_key = key;
        wrong_key[0] ^= 0xFF;
        assert!(read_and_decrypt_session_file(&path, &wrong_key).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_dpapi_roundtrip_protects_32_byte_key() {
        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).expect("generate key");
        let protected = windows_dpapi_protect(&key).expect("dpapi protect");
        assert_ne!(protected.as_slice(), key);
        let unprotected = windows_dpapi_unprotect(&protected).expect("dpapi unprotect");
        assert_eq!(unprotected.as_slice(), key);
    }

    #[test]
    fn multi_account_vault_migrates_legacy_upserts_switches_and_removes() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytm-vault-test-{uniq}"));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(SESSION_FILE_NAME);

        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).expect("key");

        // 1. Write a legacy single-account PersistedAuthSession file
        let legacy = PersistedAuthSession {
            cookie_header: "SID=s1; SAPISID=sap1".to_string(),
            sapisid: "sap1".to_string(),
            account_name: Some("Primary Listener".to_string()),
            avatar_url: Some("https://lh3.googleusercontent.com/a/primary=s96".to_string()),
            updated_at: 100,
        };
        write_and_verify_session_file(&path, &key, &legacy).expect("write legacy");

        // 2. Decrypt via vault loader -> seamlessly migrates to 1-account v2 vault!
        let (mut vault, migrated) = read_and_decrypt_vault_file(&path, &key).expect("migrate");
        assert!(migrated);
        assert_eq!(vault.version, VAULT_VERSION);
        assert_eq!(vault.accounts.len(), 1);
        let id1 = vault.active_account_id.clone().expect("active id");
        assert_eq!(
            vault.active_account().unwrap().account_name.as_deref(),
            Some("Primary Listener")
        );

        // 3. Re-signing into the SAME account deduplicates cleanly (no duplicate entry!)
        let id1_again = derive_account_id(
            None,
            Some("Primary Listener"),
            Some("https://lh3.googleusercontent.com/a/primary=s512"),
            "sap1_refreshed",
        );
        assert_eq!(id1, id1_again);
        vault.upsert_and_activate(PersistedAuthAccount {
            id: id1_again,
            cookie_header: "SID=s1_new; SAPISID=sap1_refreshed".to_string(),
            sapisid: "sap1_refreshed".to_string(),
            account_name: Some("Primary Listener".to_string()),
            account_handle: None,
            avatar_url: Some("https://lh3.googleusercontent.com/a/primary=s512".to_string()),
            updated_at: 200,
        });
        assert_eq!(vault.accounts.len(), 1);

        // 4. Add a second Google account & persist encrypted vault
        let id2 = derive_account_id(Some("@workmusic"), Some("Work Account"), None, "sap2");
        assert_ne!(id1, id2);
        vault.upsert_and_activate(PersistedAuthAccount {
            id: id2.clone(),
            cookie_header: "SID=s2; SAPISID=sap2".to_string(),
            sapisid: "sap2".to_string(),
            account_name: Some("Work Account".to_string()),
            account_handle: Some("@workmusic".to_string()),
            avatar_url: None,
            updated_at: 300,
        });
        assert_eq!(vault.accounts.len(), 2);
        assert_eq!(vault.active_account_id.as_deref(), Some(id2.as_str()));

        write_and_verify_vault_file(&path, &key, &vault).expect("write v2 vault");
        let (mut reloaded, migrated2) = read_and_decrypt_vault_file(&path, &key).expect("reload");
        assert!(!migrated2);
        assert_eq!(reloaded.accounts.len(), 2);

        // 5. Switch back to account 1
        let switched = reloaded.switch_active(&id1).expect("switch to id1");
        assert_eq!(switched.id, id1);
        assert_eq!(reloaded.active_account_id.as_deref(), Some(id1.as_str()));

        // 6. Remove active account 1 -> falls back cleanly to account 2
        let next = reloaded.remove(&id1).expect("fallback to id2");
        assert_eq!(next.id, id2);
        assert_eq!(reloaded.accounts.len(), 1);
        assert_eq!(reloaded.active_account_id.as_deref(), Some(id2.as_str()));

        // 7. Remove last account -> empty vault
        assert!(reloaded.remove(&id2).is_none());
        assert!(reloaded.accounts.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
