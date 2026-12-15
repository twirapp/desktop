//! Native YouTube cookie loading for InnerTube requests across Gecko browsers (Zen, Firefox),
//! Chromium-based browsers (Helium, Chrome, Chromium, Brave, Edge, Vivaldi, Opera), and saved
//! `cookies.txt` — 100% safe Rust, zero `yt-dlp`, minimal binary footprint.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aes::Aes128;
use anyhow::{Context as _, Result, bail};
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut as _, KeyIvInit as _};
use hmac::Hmac;
use sha1::{Digest as _, Sha1};
use sha2::Sha256;

/// Sentinel value for `youtube_cookies_browser` indicating saved `cookies.txt`.
pub const COOKIES_SOURCE_FILE: &str = "file";

/// Browser options supported natively in Settings -> YouTube Cookies.
pub const YOUTUBE_COOKIE_BROWSERS: &[(&str, &str)] = &[
    ("", "Off"),
    ("zen", "Zen"),
    ("firefox", "Firefox"),
    ("helium", "Helium"),
    ("chrome", "Chrome"),
    ("chromium", "Chromium"),
    ("brave", "Brave"),
    ("edge", "Edge"),
    ("vivaldi", "Vivaldi"),
    ("opera", "Opera"),
];

const CHROMIUM_BROWSERS: &[&str] = &[
    "helium", "chrome", "chromium", "brave", "edge", "vivaldi", "opera",
];

/// YouTube cookies loaded into memory for direct InnerTube HTTP requests.
#[derive(Debug, Clone)]
pub struct YouTubeCookies {
    pub cookies: HashMap<String, String>,
    pub source_label: String,
}

impl YouTubeCookies {
    /// Returns `true` when the cookie jar contains an authenticated Google/YouTube session.
    pub fn is_authenticated(&self) -> bool {
        self.sapisid().is_some()
    }

    /// Returns the SAPISID token used to sign `Authorization: SAPISIDHASH ...` headers.
    pub fn sapisid(&self) -> Option<&str> {
        self.cookies
            .get("SAPISID")
            .or_else(|| self.cookies.get("__Secure-3PAPISID"))
            .or_else(|| self.cookies.get("__Secure-1PAPISID"))
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Formats all cookies as an HTTP `Cookie` request header.
    pub fn cookie_header(&self) -> String {
        let mut pairs: Vec<(&String, &String)> = self.cookies.iter().collect();
        pairs.sort_by(|a, b| a.0.cmp(b.0));
        pairs
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Computes YouTube's `SAPISIDHASH` / `SAPISID1PHASH` / `SAPISID3PHASH` authorization header
    /// for `origin` (matching what `www.youtube.com` and `music.youtube.com` expect).
    pub fn sapisidhash(&self, origin: &str) -> Option<String> {
        self.sapisidhash_with_session(origin, None)
    }

    /// Computes YouTube's `SAPISIDHASH` / `SAPISID1PHASH` / `SAPISID3PHASH` authorization header
    /// for `origin`, optionally binding `user_session_id` (`_u` suffix, matching `yt-dlp`).
    pub fn sapisidhash_with_session(
        &self,
        origin: &str,
        user_session_id: Option<&str>,
    ) -> Option<String> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.sapisidhash_at(origin, user_session_id, ts)
    }

    fn sapisidhash_at(
        &self,
        origin: &str,
        user_session_id: Option<&str>,
        ts: u64,
    ) -> Option<String> {
        let usid = user_session_id.map(str::trim).filter(|s| !s.is_empty());
        let compute = |secret: &str| -> String {
            let input = match usid {
                Some(u) => format!("{u} {ts} {secret} {origin}"),
                None => format!("{ts} {secret} {origin}"),
            };
            let mut hasher = Sha1::new();
            hasher.update(input.as_bytes());
            let digest = hasher.finalize();
            match usid {
                Some(_) => format!("{ts}_{}_u", encode_hex(&digest)),
                None => format!("{ts}_{}", encode_hex(&digest)),
            }
        };

        let mut parts = Vec::with_capacity(3);
        if let Some(s) = self.sapisid() {
            parts.push(format!("SAPISIDHASH {}", compute(s)));
        }
        if let Some(s) = self
            .cookies
            .get("__Secure-1PAPISID")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("SAPISID1PHASH {}", compute(s)));
        }
        if let Some(s) = self
            .cookies
            .get("__Secure-3PAPISID")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("SAPISID3PHASH {}", compute(s)));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

/// Loads all matching YouTube cookie jars natively for `source` (`file`, `zen`, `firefox`,
/// `helium`, `chrome`, `chromium`, `brave`, `edge`, `vivaldi`, `opera`), returning authenticated
/// profiles first (newest modified first) so expired profiles never shadow active sessions.
pub fn load_native_cookie_candidates(source: &str, cookies_file: &Path) -> Vec<YouTubeCookies> {
    let trimmed = source.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed == COOKIES_SOURCE_FILE {
        if !cookies_file.is_file() {
            return Vec::new();
        }
        return load_from_netscape_file(cookies_file).into_iter().collect();
    }
    if trimmed == "zen" {
        return load_all_from_gecko_browser("zen", &zen_profile_roots());
    }
    if trimmed == "firefox" {
        return load_all_from_gecko_browser("firefox", &firefox_profile_roots());
    }
    if CHROMIUM_BROWSERS.contains(&trimmed.as_str()) {
        return load_all_from_chromium_browser(&trimmed);
    }
    Vec::new()
}

/// Lists all native cookie sources available on this machine (saved `cookies.txt`, Zen, Firefox,
/// and all Chromium-based browsers) in priority order — authenticated profiles first.
pub fn discover_native_cookie_sources(cookies_file: &Path) -> Vec<(String, YouTubeCookies)> {
    let mut found = Vec::new();
    if cookies_file.is_file()
        && let Ok(jar) = load_from_netscape_file(cookies_file)
    {
        found.push((COOKIES_SOURCE_FILE.to_owned(), jar));
    }
    for jar in load_all_from_gecko_browser("zen", &zen_profile_roots()) {
        found.push(("zen".to_owned(), jar));
    }
    for jar in load_all_from_gecko_browser("firefox", &firefox_profile_roots()) {
        found.push(("firefox".to_owned(), jar));
    }
    for &browser in CHROMIUM_BROWSERS {
        for jar in load_all_from_chromium_browser(browser) {
            found.push((browser.to_owned(), jar));
        }
    }
    // Prefer authenticated jars (with SAPISID) over anonymous visitor cookie jars.
    found.sort_by_key(|(_, jar)| !jar.is_authenticated());
    found
}

/// Parses a Netscape `cookies.txt` file into a [`YouTubeCookies`] jar.
pub fn load_from_netscape_file(path: &Path) -> Result<YouTubeCookies> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("read cookies file {}", path.display()))?;
    let mut cookies = HashMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || (trimmed.starts_with('#') && !trimmed.starts_with("#HttpOnly_")) {
            continue;
        }
        let cleaned = trimmed.strip_prefix("#HttpOnly_").unwrap_or(trimmed);
        let cols: Vec<&str> = cleaned.split('\t').collect();
        if cols.len() >= 7 {
            let domain = cols[0].to_ascii_lowercase();
            if domain.contains("youtube.com") || domain.contains("google.com") {
                let name = cols[5].trim();
                let value = cols[6].trim();
                if !name.is_empty() {
                    cookies.insert(name.to_owned(), value.to_owned());
                }
            }
        }
    }
    if cookies.is_empty() {
        bail!("no YouTube cookies found in {}", path.display());
    }
    Ok(YouTubeCookies {
        cookies,
        source_label: "cookies.txt".to_owned(),
    })
}

// ---------------------------------------------------------------------------
// Gecko browsers (Zen, Firefox)
// ---------------------------------------------------------------------------

fn load_all_from_gecko_browser(label: &str, roots: &[PathBuf]) -> Vec<YouTubeCookies> {
    let mut db_paths: Vec<(SystemTime, PathBuf)> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let db = entry.path().join("cookies.sqlite");
            if db.is_file() {
                let mtime = db
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH);
                db_paths.push((mtime, db));
            }
        }
    }
    db_paths.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut jars = Vec::new();
    for (_, db_path) in db_paths {
        let Ok(cookies) = read_gecko_cookies_sqlite(&db_path) else {
            continue;
        };
        if cookies.is_empty() {
            continue;
        }
        let profile_name = db_path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("default");
        jars.push(YouTubeCookies {
            cookies,
            source_label: format!("{label} ({profile_name})"),
        });
    }
    jars.sort_by_key(|jar| !jar.is_authenticated());
    jars
}

fn read_gecko_cookies_sqlite(db_path: &Path) -> Result<HashMap<String, String>> {
    with_copied_sqlite(db_path, |conn| {
        let mut stmt =
            conn.prepare("SELECT name, value FROM moz_cookies WHERE host LIKE '%youtube.com'")?;
        let mut map = HashMap::new();
        let rows = stmt.query_map([], |row| {
            let name: String = row.get(0)?;
            let value: String = row.get(1)?;
            Ok((name, value))
        })?;
        for row in rows.flatten() {
            if !row.0.is_empty() {
                map.insert(row.0, row.1);
            }
        }
        Ok(map)
    })
}

// ---------------------------------------------------------------------------
// Chromium browsers (Helium, Chrome, Chromium, Brave, Edge, Vivaldi, Opera)
// ---------------------------------------------------------------------------

fn load_all_from_chromium_browser(browser: &str) -> Vec<YouTubeCookies> {
    let user_data_dirs = chromium_user_data_dirs(browser);
    let mut dbs: Vec<(SystemTime, PathBuf, PathBuf, String)> = Vec::new();

    for root in user_data_dirs {
        if !root.is_dir() {
            continue;
        }
        // Check root-level Cookies (Opera) and profile subdirectories (`Default`, `Profile *`).
        let mut candidates: Vec<(PathBuf, String)> = Vec::new();
        for rel in ["Cookies", "Network/Cookies"] {
            let p = root.join(rel);
            if p.is_file() {
                candidates.push((p, "Default".to_owned()));
            }
        }
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name == "Default" || name.starts_with("Profile ") {
                    for rel in ["Network/Cookies", "Cookies"] {
                        let db = path.join(rel);
                        if db.is_file() {
                            candidates.push((db, name.to_owned()));
                            break;
                        }
                    }
                }
            }
        }

        for (db, profile_name) in candidates {
            let mtime = db
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            dbs.push((mtime, root.clone(), db, profile_name));
        }
    }

    if dbs.is_empty() {
        return Vec::new();
    }
    dbs.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut jars = Vec::new();
    for (_, root, db_path, profile_name) in dbs {
        match read_chromium_cookies_sqlite(browser, &root, &db_path) {
            Ok(cookies) if !cookies.is_empty() => {
                jars.push(YouTubeCookies {
                    cookies,
                    source_label: format!("{browser} ({profile_name})"),
                });
            }
            Ok(_) => {}
            Err(err) => {
                tracing::debug!(
                    browser = %browser,
                    profile = %profile_name,
                    error = %err,
                    "failed to read Chromium cookies"
                );
            }
        }
    }
    jars.sort_by_key(|jar| !jar.is_authenticated());
    jars
}

fn read_chromium_cookies_sqlite(
    browser: &str,
    user_data_dir: &Path,
    db_path: &Path,
) -> Result<HashMap<String, String>> {
    let raw_rows: Vec<(String, String, String, Vec<u8>)> = with_copied_sqlite(db_path, |conn| {
        let mut stmt = conn.prepare(
            "SELECT host_key, name, value, encrypted_value FROM cookies WHERE host_key LIKE '%youtube.com'",
        )?;
        let rows = stmt.query_map([], |row| {
            let host_key: String = row.get(0)?;
            let name: String = row.get(1)?;
            let value: String = row.get(2)?;
            let enc: Vec<u8> = row.get(3)?;
            Ok((host_key, name, value, enc))
        })?;
        Ok(rows.flatten().collect())
    })?;

    if raw_rows.is_empty() {
        return Ok(HashMap::new());
    }

    let decryptor = ChromiumDecryptor::load(browser, user_data_dir);
    let mut map = HashMap::new();
    for (host_key, name, value, enc) in raw_rows {
        if name.is_empty() {
            continue;
        }
        if !value.is_empty() {
            map.insert(name, value);
            continue;
        }
        if let Some(decrypted) = decryptor.decrypt(&host_key, &enc)
            && !decrypted.is_empty()
        {
            map.insert(name, decrypted);
        }
    }
    Ok(map)
}

#[allow(dead_code)]
struct ChromiumDecryptor {
    #[cfg(target_os = "linux")]
    v10_key: [u8; 16],
    #[cfg(target_os = "linux")]
    v11_keys: Vec<[u8; 16]>,
    #[cfg(target_os = "macos")]
    v10_keys: Vec<[u8; 16]>,
    #[cfg(target_os = "windows")]
    aes_gcm_key: Option<[u8; 32]>,
}

impl ChromiumDecryptor {
    fn load(browser: &str, user_data_dir: &Path) -> Self {
        let _ = (browser, user_data_dir);

        #[cfg(target_os = "linux")]
        {
            let v10_key = derive_chromium_cbc_key(b"peanuts", 1);
            let mut v11_keys = Vec::new();
            for secret in lookup_linux_secret_service_passwords(browser) {
                v11_keys.push(derive_chromium_cbc_key(&secret, 1));
            }
            // Fallback to `peanuts` for `--password-store=basic` setups.
            v11_keys.push(v10_key);
            Self { v10_key, v11_keys }
        }

        #[cfg(target_os = "macos")]
        {
            let mut v10_keys = Vec::new();
            for secret in lookup_macos_keychain_passwords(browser) {
                v10_keys.push(derive_chromium_cbc_key(&secret, 1003));
            }
            v10_keys.push(derive_chromium_cbc_key(b"peanuts", 1003));
            Self { v10_keys }
        }

        #[cfg(target_os = "windows")]
        {
            let aes_gcm_key = load_windows_chromium_master_key(user_data_dir);
            Self { aes_gcm_key }
        }
    }

    fn decrypt(&self, host_key: &str, encrypted: &[u8]) -> Option<String> {
        if encrypted.len() < 4 {
            return None;
        }
        let prefix = &encrypted[..3];
        let payload = &encrypted[3..];

        #[cfg(target_os = "linux")]
        {
            if prefix == b"v10" {
                return decrypt_cbc_and_decode(host_key, &self.v10_key, payload);
            }
            if prefix == b"v11" {
                for key in &self.v11_keys {
                    if let Some(val) = decrypt_cbc_and_decode(host_key, key, payload) {
                        return Some(val);
                    }
                }
            }
            None
        }

        #[cfg(target_os = "macos")]
        {
            if prefix == b"v10" {
                for key in &self.v10_keys {
                    if let Some(val) = decrypt_cbc_and_decode(host_key, key, payload) {
                        return Some(val);
                    }
                }
            }
            None
        }

        #[cfg(target_os = "windows")]
        {
            if (prefix == b"v10" || prefix == b"v11")
                && let Some(key) = &self.aes_gcm_key
                && payload.len() > 12
            {
                return decrypt_windows_aes_gcm(host_key, key, payload);
            }
            None
        }
    }
}

#[allow(dead_code)]
fn derive_chromium_cbc_key(password: &[u8], iterations: u32) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2::<Hmac<Sha1>>(password, b"saltysalt", iterations, &mut key).unwrap_or_default();
    key
}

#[allow(dead_code)]
fn decrypt_cbc_and_decode(host_key: &str, key: &[u8; 16], ciphertext: &[u8]) -> Option<String> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return None;
    }
    let iv = [b' '; 16];
    let mut buf = ciphertext.to_vec();
    let plain = cbc::Decryptor::<Aes128>::new(key.into(), &iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .ok()?;
    strip_chromium_domain_hash(host_key, plain)
}

/// Chromium 130+ prepends `SHA-256(host_key)` (32 bytes) to decrypted cookie values.
/// Strips that prefix deterministically when it matches, then validates UTF-8 cookie bytes.
fn strip_chromium_domain_hash(host_key: &str, plain: &[u8]) -> Option<String> {
    let body = if plain.len() >= 32 {
        let mut hasher = Sha256::new();
        hasher.update(host_key.as_bytes());
        let expected = hasher.finalize();
        if plain[..32] == expected[..] {
            &plain[32..]
        } else {
            plain
        }
    } else {
        plain
    };
    let text = std::str::from_utf8(body).ok()?;
    // Reject garbage decryption from a wrong key (HTTP cookie values are printable ASCII).
    if text
        .bytes()
        .all(|b| (0x20..=0x7E).contains(&b) && b != b'\r' && b != b'\n')
    {
        Some(text.to_owned())
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn lookup_linux_secret_service_passwords(browser: &str) -> Vec<Vec<u8>> {
    let browser = browser.to_owned();
    // `zbus::blocking` starts its own internal Tokio runtime, which panics if invoked directly
    // on a Tokio worker thread. Run it on a fresh OS thread so callers can be sync or async.
    std::thread::Builder::new()
        .name("twir-keyring".to_owned())
        .spawn(move || lookup_linux_secret_service_passwords_inner(&browser))
        .ok()
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn lookup_linux_secret_service_passwords_inner(browser: &str) -> Vec<Vec<u8>> {
    let app_names: &[&str] = match browser {
        "helium" => &["helium", "chromium"],
        "chrome" => &["chrome"],
        "chromium" => &["chromium"],
        "brave" => &["brave"],
        "edge" => &["microsoft-edge", "chromium"],
        "vivaldi" => &["vivaldi", "chrome", "chromium"],
        "opera" => &["opera", "chromium"],
        _ => &["chromium", "chrome"],
    };

    let Ok(conn) = zbus::blocking::Connection::session() else {
        return Vec::new();
    };
    let Ok(proxy) = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    ) else {
        return Vec::new();
    };

    let session_res: std::result::Result<
        (zbus::zvariant::OwnedValue, zbus::zvariant::OwnedObjectPath),
        _,
    > = proxy.call("OpenSession", &("plain", zbus::zvariant::Value::from("")));
    let Ok((_, session_path)) = session_res else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for &app in app_names {
        let mut attrs = HashMap::new();
        attrs.insert("application", app);
        let search_res: std::result::Result<
            (
                Vec<zbus::zvariant::OwnedObjectPath>,
                Vec<zbus::zvariant::OwnedObjectPath>,
            ),
            _,
        > = proxy.call("SearchItems", &(attrs));
        let Ok((unlocked, locked)) = search_res else {
            continue;
        };

        let mut items = unlocked;
        if items.is_empty() && !locked.is_empty() {
            let unlock_res: std::result::Result<
                (
                    Vec<zbus::zvariant::OwnedObjectPath>,
                    zbus::zvariant::OwnedObjectPath,
                ),
                _,
            > = proxy.call("Unlock", &(locked));
            if let Ok((now_unlocked, _)) = unlock_res {
                items = now_unlocked;
            }
        }
        if items.is_empty() {
            continue;
        }

        type SecretStruct = (zbus::zvariant::OwnedObjectPath, Vec<u8>, Vec<u8>, String);
        let secrets_res: std::result::Result<
            HashMap<zbus::zvariant::OwnedObjectPath, SecretStruct>,
            _,
        > = proxy.call("GetSecrets", &(items, &session_path));
        if let Ok(secrets_map) = secrets_res {
            for (_, (_, _, secret_bytes, _)) in secrets_map {
                if !secret_bytes.is_empty() && !out.contains(&secret_bytes) {
                    out.push(secret_bytes);
                }
            }
        }
    }

    // Close the transient Secret Service session cleanly.
    if let Ok(sess_proxy) = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        session_path.as_ref(),
        "org.freedesktop.Secret.Session",
    ) {
        let _: std::result::Result<(), _> = sess_proxy.call("Close", &());
    }

    out
}

#[cfg(target_os = "macos")]
fn lookup_macos_keychain_passwords(browser: &str) -> Vec<Vec<u8>> {
    let services: &[&str] = match browser {
        "helium" => &["Helium Safe Storage", "Chromium Safe Storage"],
        "chrome" => &["Chrome Safe Storage"],
        "chromium" => &["Chromium Safe Storage"],
        "brave" => &["Brave Safe Storage"],
        "edge" => &["Microsoft Edge Safe Storage"],
        "vivaldi" => &["Vivaldi Safe Storage"],
        "opera" => &["Opera Safe Storage"],
        _ => &["Chrome Safe Storage", "Chromium Safe Storage"],
    };
    let mut out = Vec::new();
    for &service in services {
        if let Ok(output) = std::process::Command::new("security")
            .args(["find-generic-password", "-w", "-s", service])
            .output()
            && output.status.success()
        {
            let pw = String::from_utf8_lossy(&output.stdout)
                .trim()
                .as_bytes()
                .to_vec();
            if !pw.is_empty() && !out.contains(&pw) {
                out.push(pw);
            }
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn load_windows_chromium_master_key(user_data_dir: &Path) -> Option<[u8; 32]> {
    use base64::Engine as _;
    use std::os::windows::process::CommandExt as _;

    let local_state = std::fs::read_to_string(user_data_dir.join("Local State")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&local_state).ok()?;
    let b64 = json["os_crypt"]["encrypted_key"].as_str()?;
    let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let dpapi_blob = raw.strip_prefix(b"DPAPI")?;
    let blob_b64 = base64::engine::general_purpose::STANDARD.encode(dpapi_blob);

    // Decrypt the 32-byte Chromium master key via built-in .NET DPAPI (100% safe Rust).
    let ps_cmd = format!(
        "Add-Type -AssemblyName System.Security; \
         $b=[Convert]::FromBase64String('{blob_b64}'); \
         $p=[System.Security.Cryptography.ProtectedData]::Unprotect($b,$null,[System.Security.Cryptography.DataProtectionScope]::CurrentUser); \
         [Convert]::ToBase64String($p)"
    );
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let key_b64 = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let key_bytes = base64::engine::general_purpose::STANDARD
        .decode(key_b64)
        .ok()?;
    key_bytes.try_into().ok()
}

#[cfg(target_os = "windows")]
fn decrypt_windows_aes_gcm(host_key: &str, key: &[u8; 32], payload: &[u8]) -> Option<String> {
    use aes_gcm::aead::{Aead as _, KeyInit as _};
    use aes_gcm::{Aes256Gcm, Nonce};

    let nonce = Nonce::from_slice(&payload[..12]);
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let plain = cipher.decrypt(nonce, &payload[12..]).ok()?;
    strip_chromium_domain_hash(host_key, &plain)
}

// ---------------------------------------------------------------------------
// Shared SQLite safe-copy helper & platform browser paths
// ---------------------------------------------------------------------------

fn with_copied_sqlite<T>(
    db_path: &Path,
    f: impl FnOnce(&rusqlite::Connection) -> Result<T>,
) -> Result<T> {
    let temp_dir = std::env::temp_dir().join(format!("twir-cookies-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir)?;
    let result = (|| -> Result<T> {
        let tmp_db = temp_dir.join("cookies.sqlite");
        std::fs::copy(db_path, &tmp_db)?;
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = db_path.as_os_str().to_os_string();
            sidecar.push(suffix);
            let sidecar_path = PathBuf::from(sidecar);
            if sidecar_path.is_file() {
                let mut dst = tmp_db.as_os_str().to_os_string();
                dst.push(suffix);
                let _ = std::fs::copy(&sidecar_path, PathBuf::from(dst));
            }
        }
        let conn = rusqlite::Connection::open_with_flags(
            &tmp_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        f(&conn)
    })();
    let _ = std::fs::remove_dir_all(&temp_dir);
    result
}

fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf())
}

fn zen_profile_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(home) = home_dir() {
        roots.push(home.join(".config/zen"));
        roots.push(home.join(".zen"));
        roots.push(home.join(".var/app/app.zen_browser.zen/.zen"));
        roots.push(home.join(".var/app/io.github.zen_browser.zen/.zen"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = home_dir() {
        roots.push(home.join("Library/Application Support/zen/Profiles"));
    }
    #[cfg(target_os = "windows")]
    if let Some(base) = directories::BaseDirs::new() {
        roots.push(base.data_dir().join("zen").join("Profiles"));
    }
    roots
}

fn firefox_profile_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(home) = home_dir() {
        roots.push(home.join(".mozilla/firefox"));
        roots.push(home.join(".config/mozilla/firefox"));
        roots.push(home.join(".var/app/org.mozilla.firefox/.mozilla/firefox"));
        roots.push(home.join("snap/firefox/common/.mozilla/firefox"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = home_dir() {
        roots.push(home.join("Library/Application Support/Firefox/Profiles"));
    }
    #[cfg(target_os = "windows")]
    if let Some(base) = directories::BaseDirs::new() {
        roots.push(
            base.data_dir()
                .join("Mozilla")
                .join("Firefox")
                .join("Profiles"),
        );
    }
    roots
}

fn chromium_user_data_dirs(browser: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(home) = home_dir() {
        let rels: &[&str] = match browser {
            "helium" => &[".config/net.imput.helium", ".config/helium"],
            "chrome" => &[
                ".config/google-chrome",
                ".config/google-chrome-beta",
                ".var/app/com.google.Chrome/config/google-chrome",
            ],
            "chromium" => &[
                ".config/chromium",
                ".var/app/org.chromium.Chromium/config/chromium",
                "snap/chromium/common/chromium",
            ],
            "brave" => &[
                ".config/BraveSoftware/Brave-Browser",
                ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser",
            ],
            "edge" => &[
                ".config/microsoft-edge",
                ".var/app/com.microsoft.Edge/config/microsoft-edge",
            ],
            "vivaldi" => &[".config/vivaldi"],
            "opera" => &[".config/opera"],
            _ => &[],
        };
        for rel in rels {
            dirs.push(home.join(rel));
        }
    }

    #[cfg(target_os = "macos")]
    if let Some(home) = home_dir() {
        let rels: &[&str] = match browser {
            "helium" => &["Library/Application Support/net.imput.helium"],
            "chrome" => &["Library/Application Support/Google/Chrome"],
            "chromium" => &["Library/Application Support/Chromium"],
            "brave" => &["Library/Application Support/BraveSoftware/Brave-Browser"],
            "edge" => &["Library/Application Support/Microsoft Edge"],
            "vivaldi" => &["Library/Application Support/Vivaldi"],
            "opera" => &["Library/Application Support/com.operasoftware.Opera"],
            _ => &[],
        };
        for rel in rels {
            dirs.push(home.join(rel));
        }
    }

    #[cfg(target_os = "windows")]
    if let Some(base) = directories::BaseDirs::new() {
        let local = base.data_local_dir();
        let roaming = base.data_dir();
        match browser {
            "helium" => dirs.push(local.join("imput").join("Helium").join("User Data")),
            "chrome" => dirs.push(local.join("Google").join("Chrome").join("User Data")),
            "chromium" => dirs.push(local.join("Chromium").join("User Data")),
            "brave" => dirs.push(
                local
                    .join("BraveSoftware")
                    .join("Brave-Browser")
                    .join("User Data"),
            ),
            "edge" => dirs.push(local.join("Microsoft").join("Edge").join("User Data")),
            "vivaldi" => dirs.push(local.join("Vivaldi").join("User Data")),
            "opera" => dirs.push(roaming.join("Opera Software").join("Opera Stable")),
            _ => {}
        }
    }

    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::BlockEncryptMut as _;

    #[test]
    fn parses_netscape_cookies_and_builds_sapisidhash() -> Result<()> {
        let tmp = tempfile::NamedTempFile::new()?;
        std::fs::write(
            tmp.path(),
            "# Netscape HTTP Cookie File\n\
             .youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tabc123xyz\n\
             #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tsecret_sid\n\
             .example.com\tTRUE\t/\tFALSE\t0\tOTHER\tignored\n",
        )?;

        let jar = load_from_netscape_file(tmp.path())?;
        assert!(jar.is_authenticated());
        assert_eq!(jar.sapisid(), Some("abc123xyz"));
        assert_eq!(jar.cookies.len(), 2);
        assert_eq!(jar.cookie_header(), "SAPISID=abc123xyz; SID=secret_sid");

        let auth = jar
            .sapisidhash("https://music.youtube.com")
            .context("expected SAPISIDHASH")?;
        assert!(auth.starts_with("SAPISIDHASH "));
        let parts: Vec<&str> = auth.trim_start_matches("SAPISIDHASH ").split('_').collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1].len(), 40);

        let auth_u = jar
            .sapisidhash_at(
                "https://www.youtube.com",
                Some("user_sess_42"),
                1_700_000_000,
            )
            .context("expected SAPISIDHASH with user session")?;
        let parts_u: Vec<&str> = auth_u
            .trim_start_matches("SAPISIDHASH ")
            .split('_')
            .collect();
        assert_eq!(parts_u.len(), 3);
        assert_eq!(parts_u[0], "1700000000");
        assert_eq!(parts_u[1].len(), 40);
        assert_eq!(parts_u[2], "u");
        Ok(())
    }

    #[test]
    fn unauthenticated_jar_reports_not_authenticated() {
        let jar = YouTubeCookies {
            cookies: HashMap::from([("VISITOR_INFO1_LIVE".to_owned(), "guest".to_owned())]),
            source_label: "firefox".to_owned(),
        };
        assert!(!jar.is_authenticated());
        assert!(jar.sapisidhash("https://www.youtube.com").is_none());
    }

    #[test]
    fn decrypts_chromium_cbc_cookie_with_and_without_chrome130_domain_hash() {
        let key = derive_chromium_cbc_key(b"test-secret", 1);
        let iv = [b' '; 16];

        // Legacy Chromium (<130): raw cookie plaintext.
        let mut buf = [0u8; 32];
        let legacy_ct = cbc::Encryptor::<Aes128>::new(&key.into(), &iv.into())
            .encrypt_padded_b2b_mut::<Pkcs7>(b"my_sapisid_val", &mut buf)
            .ok();
        assert!(legacy_ct.is_some());
        if let Some(ct) = legacy_ct {
            assert_eq!(
                decrypt_cbc_and_decode(".youtube.com", &key, ct).as_deref(),
                Some("my_sapisid_val")
            );
        }

        // Chromium 130+: SHA-256(host_key) prepended before cookie plaintext.
        let mut hasher = Sha256::new();
        hasher.update(b".youtube.com");
        let mut payload = hasher.finalize().to_vec();
        payload.extend_from_slice(b"modern_cookie_130");
        let mut buf2 = [0u8; 64];
        let modern_ct = cbc::Encryptor::<Aes128>::new(&key.into(), &iv.into())
            .encrypt_padded_b2b_mut::<Pkcs7>(&payload, &mut buf2)
            .ok();
        assert!(modern_ct.is_some());
        if let Some(ct) = modern_ct {
            assert_eq!(
                decrypt_cbc_and_decode(".youtube.com", &key, ct).as_deref(),
                Some("modern_cookie_130")
            );
        }
    }

    #[test]
    #[ignore = "reads live Helium browser cookies from local Linux keyring"]
    fn live_decrypts_local_helium_youtube_cookies() {
        let jars = load_all_from_chromium_browser("helium");
        assert!(!jars.is_empty(), "expected Helium profile on this machine");
        let auth = jars.iter().find(|j| j.is_authenticated());
        assert!(
            auth.is_some(),
            "expected decrypted authenticated YouTube cookies from Helium (found {} jars, total cookies={:?})",
            jars.len(),
            jars.iter()
                .map(|j| (&j.source_label, j.cookies.len()))
                .collect::<Vec<_>>()
        );
        if let Some(jar) = auth {
            eprintln!(
                "Successfully decrypted {} YouTube cookies from {} (authenticated=true)",
                jar.cookies.len(),
                jar.source_label
            );
        }
    }
}
