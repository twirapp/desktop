//! Native YouTube cookie loading for InnerTube requests (Zen, Firefox, and saved `cookies.txt`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use sha1::{Digest as _, Sha1};

/// Sentinel value for `youtube_cookies_browser` indicating saved `cookies.txt`.
pub const COOKIES_SOURCE_FILE: &str = "file";

/// Browser options supported natively (SQLite cookie jar) in Settings -> YouTube Cookies.
/// Users on Chromium-based browsers (Chrome, Helium, Brave, Edge, etc.) can paste `cookies.txt`
/// or a `Cookie:` header via "Paste cookies from Clipboard".
pub const YOUTUBE_COOKIE_BROWSERS: &[(&str, &str)] =
    &[("", "Off"), ("zen", "Zen"), ("firefox", "Firefox")];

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

    /// Computes YouTube's `SAPISIDHASH <unix_ts>_<sha1>` authorization header for `origin`.
    pub fn sapisidhash(&self, origin: &str) -> Option<String> {
        let sapisid = self.sapisid()?;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let input = format!("{ts} {sapisid} {origin}");
        let mut hasher = Sha1::new();
        hasher.update(input.as_bytes());
        let digest = hasher.finalize();
        let hex = encode_hex(&digest);
        Some(format!("SAPISIDHASH {ts}_{hex}"))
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

/// Loads all matching YouTube cookie jars natively for `source` (`file`, `zen`, `firefox`),
/// returning authenticated profiles first (newest modified first) so expired secondary profiles
/// don't shadow a valid logged-in profile.
pub fn load_native_cookie_candidates(source: &str, cookies_file: &Path) -> Vec<YouTubeCookies> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.eq_ignore_ascii_case(COOKIES_SOURCE_FILE) {
        if !cookies_file.is_file() {
            return Vec::new();
        }
        return load_from_netscape_file(cookies_file).into_iter().collect();
    }
    if trimmed.eq_ignore_ascii_case("zen") {
        return load_all_from_gecko_browser("zen", &zen_profile_roots());
    }
    if trimmed.eq_ignore_ascii_case("firefox") {
        return load_all_from_gecko_browser("firefox", &firefox_profile_roots());
    }
    Vec::new()
}

/// Lists all native cookie sources available on this machine (saved `cookies.txt`, every Zen
/// profile, and every Firefox profile) in priority order — authenticated profiles first.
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
    // Newest profiles first.
    db_paths.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut jars = Vec::new();
    for (_, db_path) in db_paths {
        let Ok(cookies) = read_gecko_cookies_sqlite(&db_path) else {
            continue;
        };
        if cookies.is_empty() {
            continue;
        }
        let profile_dir = db_path.parent().map(Path::to_path_buf);
        let profile_name = profile_dir
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("default");
        jars.push(YouTubeCookies {
            cookies,
            source_label: format!("{label} ({profile_name})"),
        });
    }
    // Authenticated profiles first, preserving newest-first within each group.
    jars.sort_by_key(|jar| !jar.is_authenticated());
    jars
}

/// Copies a Gecko `cookies.sqlite` (plus `-wal`/`-shm` sidecars) to a temporary directory and
/// reads all `.youtube.com` cookies without locking a running browser.
fn read_gecko_cookies_sqlite(db_path: &Path) -> Result<HashMap<String, String>> {
    let temp_dir = std::env::temp_dir().join(format!("twir-cookies-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir)?;
    let result = (|| -> Result<HashMap<String, String>> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
