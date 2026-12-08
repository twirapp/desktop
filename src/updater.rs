//! Velopack.io cross-platform auto-updater (GitHub Releases by default; compatible with any HTTP/S3 feed override).

use semver::Version;
use serde::Deserialize;
use velopack::{UpdateCheck, UpdateManager, VelopackApp, sources};

/// Current application version baked from `Cargo.toml`.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Canonical GitHub repository hosting official Twir Desktop releases and update feeds.
pub const RELEASE_REPOSITORY: &str = "twirapp/desktop";

/// Default Velopack release source URL (GitHub Releases).
pub const DEFAULT_RELEASE_REPOSITORY_URL: &str = "https://github.com/twirapp/desktop";

/// Returns the public GitHub Releases page for the latest release.
pub fn latest_release_page_url() -> String {
    format!("{DEFAULT_RELEASE_REPOSITORY_URL}/releases/latest")
}

/// Returns the public GitHub Release page for a specific version (e.g. `0.1.0` -> `.../releases/tag/v0.1.0`).
pub fn release_page_url(version: &str) -> String {
    let tag = version.trim().trim_start_matches('v');
    format!("{DEFAULT_RELEASE_REPOSITORY_URL}/releases/tag/v{tag}")
}

/// Returns the GitHub REST API endpoint for a specific version's release notes/changelog.
#[allow(dead_code)]
pub fn release_notes_api_url(version: &str) -> String {
    let tag = version.trim().trim_start_matches('v');
    format!("https://api.github.com/repos/{RELEASE_REPOSITORY}/releases/tags/v{tag}")
}

/// Must be invoked as the very first call in `main()` so Velopack hooks execute cleanly.
pub fn init_velopack() {
    VelopackApp::build().run();
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    NotConfigured,
    Checking,
    NotInstalled,
    UpToDate,
    Available {
        target_version: String,
        #[allow(dead_code)]
        release_notes: Option<String>,
    },
    Downloading,
    Error(String),
}

impl UpdateStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Idle => format!("v{APP_VERSION}"),
            Self::NotConfigured => format!("v{APP_VERSION} — update feed URL not configured"),
            Self::Checking => "Checking for updates...".to_owned(),
            Self::NotInstalled => {
                format!(
                    "v{APP_VERSION} (dev / portable build — updates activate in Velopack install)"
                )
            }
            Self::UpToDate => format!("v{APP_VERSION} — Up to date"),
            Self::Available { target_version, .. } => {
                format!("Update available: v{target_version}")
            }
            Self::Downloading => "Downloading update and restarting...".to_owned(),
            Self::Error(msg) => format!("Update check failed: {msg}"),
        }
    }

    pub fn changelog_url(&self) -> String {
        match self {
            Self::Available { target_version, .. } => release_page_url(target_version),
            _ => latest_release_page_url(),
        }
    }
}

fn build_update_source(feed_url: &str) -> Result<sources::AutoSource, String> {
    let trimmed = feed_url.trim();
    if trimmed.is_empty() {
        return Err("Update feed URL is empty".to_owned());
    }
    if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && let Err(err) = url::Url::parse(trimmed)
    {
        return Err(format!("Invalid update feed URL: {err}"));
    }
    Ok(sources::AutoSource::new(trimmed))
}

/// Checks the configured Velopack source (GitHub Releases by default) for a newer release.
pub fn check_for_updates(feed_url: &str) -> UpdateStatus {
    let feed_url = feed_url.trim();
    if feed_url.is_empty() {
        return UpdateStatus::NotConfigured;
    }

    let source = match build_update_source(feed_url) {
        Ok(source) => source,
        Err(err) => return UpdateStatus::Error(err),
    };
    let manager = match UpdateManager::new(source, None, None) {
        Ok(um) => um,
        Err(err) => {
            let msg = err.to_string();
            if msg.to_lowercase().contains("not installed")
                || msg.to_lowercase().contains("locator")
            {
                return UpdateStatus::NotInstalled;
            }
            return UpdateStatus::Error(msg);
        }
    };

    match manager.check_for_updates() {
        Ok(UpdateCheck::UpdateAvailable(info)) => {
            let notes = info.TargetFullRelease.NotesMarkdown.trim();
            UpdateStatus::Available {
                target_version: info.TargetFullRelease.Version.clone(),
                release_notes: (!notes.is_empty()).then(|| notes.to_owned()),
            }
        }
        Ok(UpdateCheck::NoUpdateAvailable) | Ok(UpdateCheck::RemoteIsEmpty) => {
            UpdateStatus::UpToDate
        }
        Err(err) => UpdateStatus::Error(err.to_string()),
    }
}

/// A single published GitHub Release formatted for the in-app multi-version What's New dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNotesEntry {
    pub version: String,
    pub tag_name: String,
    pub title: String,
    pub published_at: String,
    pub notes: String,
    pub html_url: String,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseApiItem {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
}

/// Fetches GitHub Releases for `twirapp/desktop` and returns ALL non-draft releases
/// strictly newer than `since_version` (or the latest 5 releases if `since_version` is empty).
///
/// When `max_version` is provided, releases newer than `max_version` are excluded (e.g.
/// when showing post-update "What's New" notes up to the running `APP_VERSION`).
pub async fn fetch_missed_release_notes(
    since_version: &str,
    max_version: Option<&str>,
) -> Result<Vec<ReleaseNotesEntry>, String> {
    let url = format!("https://api.github.com/repos/{RELEASE_REPOSITORY}/releases?per_page=25");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .user_agent(format!("twir-desktop/{APP_VERSION}"))
        .build()
        .map_err(|err| err.to_string())?;
    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub Releases API returned HTTP {}",
            resp.status()
        ));
    }
    let items: Vec<GithubReleaseApiItem> = resp.json().await.map_err(|err| err.to_string())?;
    Ok(filter_missed_releases(items, since_version, max_version))
}

fn parse_semver(raw: &str) -> Option<Version> {
    Version::parse(raw.trim().trim_start_matches('v')).ok()
}

fn filter_missed_releases(
    items: Vec<GithubReleaseApiItem>,
    since_version: &str,
    max_version: Option<&str>,
) -> Vec<ReleaseNotesEntry> {
    let since = parse_semver(since_version);
    let max = max_version.and_then(parse_semver);

    let mut parsed: Vec<(Version, ReleaseNotesEntry)> = items
        .into_iter()
        .filter(|item| !item.draft && !item.prerelease)
        .filter_map(|item| {
            let ver = parse_semver(&item.tag_name)?;
            if let Some(ref floor) = since
                && ver <= *floor
            {
                return None;
            }
            if let Some(ref ceiling) = max
                && ver > *ceiling
            {
                return None;
            }
            let title = item
                .name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| item.tag_name.clone());
            let notes = clean_release_body(item.body.as_deref().unwrap_or(""));
            let html_url = item
                .html_url
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| release_page_url(&ver.to_string()));
            let published_at = item
                .published_at
                .as_deref()
                .and_then(|s| s.split('T').next())
                .unwrap_or("")
                .to_owned();
            Some((
                ver.clone(),
                ReleaseNotesEntry {
                    version: ver.to_string(),
                    tag_name: item.tag_name,
                    title,
                    published_at,
                    notes,
                    html_url,
                },
            ))
        })
        .collect();

    parsed.sort_by(|(a, _), (b, _)| b.cmp(a));
    if since.is_none() {
        parsed.truncate(8);
    }
    parsed.into_iter().map(|(_, entry)| entry).collect()
}

/// Strips the boilerplate installer download table from GitHub Release bodies so the
/// in-app What's New dialog highlights actual user-facing changes.
fn clean_release_body(raw: &str) -> String {
    let mut out = Vec::new();
    let mut skip_table = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("**Download Twir Desktop**") {
            skip_table = true;
            continue;
        }
        if skip_table {
            if trimmed.starts_with('|')
                || trimmed.is_empty()
                || trimmed.starts_with("Native GPUI desktop companion")
                || trimmed.starts_with("Source:")
                || trimmed.starts_with("Unsigned macOS builds")
                || trimmed.starts_with("Use the installer for your platform")
            {
                continue;
            }
            skip_table = false;
        }
        out.push(line);
    }
    let cleaned = out.join("\n").trim().to_owned();
    if cleaned.is_empty() {
        "Performance improvements and bug fixes.".to_owned()
    } else {
        cleaned
    }
}

/// Downloads the latest release from `feed_url` and restarts into it via Velopack.
pub fn download_and_apply(feed_url: &str) -> Result<(), String> {
    let source = build_update_source(feed_url)?;
    let manager = UpdateManager::new(source, None, None).map_err(|err| err.to_string())?;
    let info = match manager.check_for_updates().map_err(|err| err.to_string())? {
        UpdateCheck::UpdateAvailable(info) => info,
        UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty => {
            return Err("No update available".to_owned());
        }
    };

    manager
        .download_updates(&info, None)
        .map_err(|err| err.to_string())?;
    manager
        .apply_updates_and_restart(&info.TargetFullRelease)
        .map_err(|err| err.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_urls_format_cleanly() {
        assert_eq!(
            latest_release_page_url(),
            "https://github.com/twirapp/desktop/releases/latest"
        );
        assert_eq!(
            release_page_url("0.2.0"),
            "https://github.com/twirapp/desktop/releases/tag/v0.2.0"
        );
        assert_eq!(
            release_page_url("v0.2.0"),
            "https://github.com/twirapp/desktop/releases/tag/v0.2.0"
        );
        assert_eq!(
            release_notes_api_url("0.2.0"),
            "https://api.github.com/repos/twirapp/desktop/releases/tags/v0.2.0"
        );
    }

    #[test]
    fn filters_all_missed_releases_in_descending_semver_order() {
        let sample = vec![
            GithubReleaseApiItem {
                tag_name: "v0.1.0".to_owned(),
                name: Some("Twir Desktop v0.1.0".to_owned()),
                body: Some("Initial release".to_owned()),
                draft: false,
                prerelease: false,
                published_at: Some("2026-12-08T10:00:00Z".to_owned()),
                html_url: None,
            },
            GithubReleaseApiItem {
                tag_name: "v0.1.1".to_owned(),
                name: Some("Twir Desktop v0.1.1".to_owned()),
                body: Some(
                    "**Download Twir Desktop**\n\n| Platform | Download |\n| --- | --- |\n\n## What's Changed\n* Added YouTube cookies support".to_owned(),
                ),
                draft: false,
                prerelease: false,
                published_at: Some("2026-12-08T11:00:00Z".to_owned()),
                html_url: None,
            },
            GithubReleaseApiItem {
                tag_name: "v0.1.3".to_owned(),
                name: Some("Twir Desktop v0.1.3".to_owned()),
                body: Some("## What's Changed\n* Added cookies guide".to_owned()),
                draft: false,
                prerelease: false,
                published_at: Some("2026-12-08T13:00:00Z".to_owned()),
                html_url: None,
            },
            GithubReleaseApiItem {
                tag_name: "v0.1.2".to_owned(),
                name: Some("Twir Desktop v0.1.2".to_owned()),
                body: Some("## What's Changed\n* Responsive dock".to_owned()),
                draft: false,
                prerelease: false,
                published_at: Some("2026-12-08T12:00:00Z".to_owned()),
                html_url: None,
            },
            GithubReleaseApiItem {
                tag_name: "v0.2.0-rc.1".to_owned(),
                name: None,
                body: Some("Pre-release".to_owned()),
                draft: false,
                prerelease: true,
                published_at: None,
                html_url: None,
            },
        ];

        let missed = filter_missed_releases(sample, "0.1.0", Some("0.1.3"));
        let versions: Vec<&str> = missed.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(versions, vec!["0.1.3", "0.1.2", "0.1.1"]);
        assert!(missed[2].notes.contains("Added YouTube cookies support"));
        assert!(!missed[2].notes.contains("Download Twir Desktop"));
    }

    #[test]
    fn changelog_url_targets_available_version() {
        assert_eq!(
            UpdateStatus::Idle.changelog_url(),
            "https://github.com/twirapp/desktop/releases/latest"
        );
        assert_eq!(
            UpdateStatus::Available {
                target_version: "0.3.1".to_owned(),
                release_notes: None,
            }
            .changelog_url(),
            "https://github.com/twirapp/desktop/releases/tag/v0.3.1"
        );
    }
}
