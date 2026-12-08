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

/// Category for a release note item (mirrors TwirChat's categorized changelog UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReleaseNoteKind {
    New,
    Improved,
    Fixed,
    Removed,
    Docs,
    Other,
}

impl ReleaseNoteKind {
    pub const ORDER: [Self; 6] = [
        Self::New,
        Self::Improved,
        Self::Fixed,
        Self::Removed,
        Self::Docs,
        Self::Other,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::New => "New",
            Self::Improved => "Improved",
            Self::Fixed => "Fixed",
            Self::Removed => "Removed",
            Self::Docs => "Documentation",
            Self::Other => "Other",
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::New => "sparkles",
            Self::Improved => "zap",
            Self::Fixed => "wrench",
            Self::Removed => "trash",
            Self::Docs => "book-open",
            Self::Other => "layers",
        }
    }
}

/// One cleaned changelog bullet item (with optional Conventional Commit scope badge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogItem {
    pub scope: Option<String>,
    pub summary: String,
}

/// Grouped changelog items under a single category heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNotesSection {
    pub kind: ReleaseNoteKind,
    pub items: Vec<ChangelogItem>,
}

/// A single published GitHub Release formatted for the in-app multi-version What's New dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNotesEntry {
    pub version: String,
    pub tag_name: String,
    pub title: String,
    pub published_at: String,
    pub sections: Vec<ReleaseNotesSection>,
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
            let sections = parse_release_notes(item.body.as_deref().unwrap_or(""));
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
                    sections,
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

/// Parses a GitHub Release body (generated by `git-cliff` or GitHub `--generate-notes`)
/// into categorized, boilerplate-free changelog sections.
pub fn parse_release_notes(raw: &str) -> Vec<ReleaseNotesSection> {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return fallback_release_sections();
    }

    // Skip download table & release header before the first markdown heading (## / ###).
    let start_idx = lines
        .iter()
        .position(|line| is_markdown_heading(line))
        .unwrap_or(0);

    let mut buckets: [Vec<ChangelogItem>; 6] = Default::default();
    let mut section_kind: Option<ReleaseNoteKind> = None;
    let mut skip_section = false;

    for &line in &lines[start_idx..] {
        if line.starts_with("<!--")
            || line.chars().all(|c| c == '-' || c == '*')
            || line.starts_with('|')
        {
            continue;
        }

        if let Some(heading) = parse_heading_text(line) {
            let lower = heading.to_ascii_lowercase();
            if lower.contains("new contributors") {
                skip_section = true;
                continue;
            }
            skip_section = false;
            section_kind = classify_heading(&lower);
            continue;
        }

        if skip_section {
            continue;
        }

        let item_raw = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| strip_numbered_prefix(line))
            .unwrap_or(line);

        if is_boilerplate_or_metadata(item_raw) {
            continue;
        }

        let cleaned = clean_changelog_text(item_raw);
        if cleaned.is_empty() || is_boilerplate_or_metadata(&cleaned) {
            continue;
        }

        let (explicit_kind, scope, summary) = parse_commit_item(&cleaned);
        let kind = explicit_kind
            .or(section_kind)
            .unwrap_or_else(|| classify_by_leading_verb(&summary));

        if !summary.is_empty() {
            buckets[kind_index(kind)].push(ChangelogItem {
                scope,
                summary: capitalize_first(&summary),
            });
        }
    }

    let sections: Vec<ReleaseNotesSection> = ReleaseNoteKind::ORDER
        .into_iter()
        .filter_map(|kind| {
            let items = std::mem::take(&mut buckets[kind_index(kind)]);
            (!items.is_empty()).then_some(ReleaseNotesSection { kind, items })
        })
        .collect();

    if sections.is_empty() {
        fallback_release_sections()
    } else {
        sections
    }
}

fn fallback_release_sections() -> Vec<ReleaseNotesSection> {
    vec![ReleaseNotesSection {
        kind: ReleaseNoteKind::Other,
        items: vec![ChangelogItem {
            scope: None,
            summary: "Performance improvements and bug fixes.".to_owned(),
        }],
    }]
}

const fn kind_index(kind: ReleaseNoteKind) -> usize {
    match kind {
        ReleaseNoteKind::New => 0,
        ReleaseNoteKind::Improved => 1,
        ReleaseNoteKind::Fixed => 2,
        ReleaseNoteKind::Removed => 3,
        ReleaseNoteKind::Docs => 4,
        ReleaseNoteKind::Other => 5,
    }
}

fn is_markdown_heading(line: &str) -> bool {
    line.starts_with("## ") || line.starts_with("### ")
}

fn parse_heading_text(line: &str) -> Option<&str> {
    line.strip_prefix("### ")
        .or_else(|| line.strip_prefix("## "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn strip_numbered_prefix(line: &str) -> Option<&str> {
    let dot_idx = line.find(". ")?;
    if dot_idx > 0 && line[..dot_idx].chars().all(|c| c.is_ascii_digit()) {
        Some(line[dot_idx + 2..].trim())
    } else {
        None
    }
}

fn classify_heading(lower: &str) -> Option<ReleaseNoteKind> {
    if lower.contains("feature") || lower.contains("added") || lower == "new" {
        Some(ReleaseNoteKind::New)
    } else if lower.contains("bug") || lower.contains("fix") || lower.contains("security") {
        Some(ReleaseNoteKind::Fixed)
    } else if lower.contains("perf")
        || lower.contains("refactor")
        || lower.contains("improv")
        || lower.contains("styling")
    {
        Some(ReleaseNoteKind::Improved)
    } else if lower.contains("doc") {
        Some(ReleaseNoteKind::Docs)
    } else if lower.contains("revert") || lower.contains("remov") {
        Some(ReleaseNoteKind::Removed)
    } else if lower.contains("what's changed") || lower.contains("unreleased") {
        None
    } else {
        Some(ReleaseNoteKind::Other)
    }
}

fn is_boilerplate_or_metadata(text: &str) -> bool {
    let lower = text
        .trim()
        .trim_start_matches('*')
        .trim()
        .to_ascii_lowercase();
    lower.starts_with("download twir desktop")
        || lower.starts_with("native gpui desktop companion")
        || lower.starts_with("source:")
        || lower.starts_with("backend image:")
        || lower.starts_with("full changelog:")
        || lower.starts_with("unsigned macos builds")
        || lower.starts_with("use the installer for your platform")
        || lower.starts_with("platform:")
        || lower.starts_with("version:")
        || lower.starts_with("signing:")
}

/// Strips markdown links, inline formatting, GitHub PR attribution (`by @user in https://...`),
/// and trailing short commit/PR links `([abc1234](...))` or `([#12](...))`.
fn clean_changelog_text(input: &str) -> String {
    let mut s = strip_markdown_links(input);
    // Strip GitHub auto-notes attribution: " by @author in https://..."
    if let Some(idx) = s.find(" by @") {
        s.truncate(idx);
    }
    // Strip trailing short commit/PR parentheticals like "(abc1234)" or "(#12)"
    loop {
        let trimmed = s.trim_end();
        if let Some(open) = trimmed.rfind(" (")
            && trimmed.ends_with(')')
        {
            let inner = &trimmed[open + 2..trimmed.len() - 1];
            let is_hash =
                (6..=10).contains(&inner.len()) && inner.chars().all(|c| c.is_ascii_hexdigit());
            let is_pr = inner
                .strip_prefix('#')
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
            if is_hash || is_pr {
                s.truncate(open);
                continue;
            }
        }
        break;
    }
    s.replace("**", "")
        .replace("__", "")
        .replace('`', "")
        .trim()
        .to_owned()
}

fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open_bracket) = rest.find('[') {
        out.push_str(&rest[..open_bracket]);
        let after_bracket = &rest[open_bracket + 1..];
        if let Some(mid) = after_bracket.find("](")
            && let Some(close_paren) = after_bracket[mid + 2..].find(')')
        {
            let label = &after_bracket[..mid];
            out.push_str(label);
            rest = &after_bracket[mid + 2 + close_paren + 1..];
            continue;
        }
        out.push('[');
        rest = after_bracket;
    }
    out.push_str(rest);
    out
}

/// Parses either Conventional Commit (`feat(ui): add ...`) or git-cliff scoped (`ui: add ...`) lines.
fn parse_commit_item(text: &str) -> (Option<ReleaseNoteKind>, Option<String>, String) {
    if let Some(colon) = text.find(':') {
        let prefix = text[..colon].trim();
        let rest = text[colon + 1..].trim();
        if !rest.is_empty() && !prefix.is_empty() && prefix.len() <= 36 {
            let prefix_no_bang = prefix.trim_end_matches('!');
            // Case 1: Conventional commit `type(scope): summary` or `type: summary`
            let (ty, scope) = if let Some(lp) = prefix_no_bang.find('(')
                && prefix_no_bang.ends_with(')')
            {
                (
                    &prefix_no_bang[..lp],
                    Some(prefix_no_bang[lp + 1..prefix_no_bang.len() - 1].to_owned()),
                )
            } else {
                (prefix_no_bang, None)
            };

            let kind = match ty.to_ascii_lowercase().as_str() {
                "feat" | "feature" => Some(ReleaseNoteKind::New),
                "fix" => Some(ReleaseNoteKind::Fixed),
                "perf" | "refactor" | "style" | "improvement" => Some(ReleaseNoteKind::Improved),
                "docs" | "doc" => Some(ReleaseNoteKind::Docs),
                "revert" | "remove" => Some(ReleaseNoteKind::Removed),
                "chore" | "ci" | "build" | "test" => Some(ReleaseNoteKind::Other),
                _ => None,
            };
            if kind.is_some() {
                return (kind, scope.filter(|s| !s.is_empty()), rest.to_owned());
            }

            // Case 2: git-cliff scoped line `scope: Message` (no spaces in scope)
            if !prefix.contains(' ')
                && prefix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '/')
            {
                return (None, Some(prefix.to_owned()), rest.to_owned());
            }
        }
    }
    (None, None, text.to_owned())
}

fn classify_by_leading_verb(summary: &str) -> ReleaseNoteKind {
    let first = summary
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match first.as_str() {
        "add" | "added" | "implement" | "implemented" | "introduce" | "introduced" | "support"
        | "enable" | "new" => ReleaseNoteKind::New,
        "fix" | "fixed" | "resolve" | "resolved" | "prevent" | "repair" | "harden"
        | "disambiguate" => ReleaseNoteKind::Fixed,
        "improve" | "improved" | "optimize" | "optimized" | "refactor" | "simplify" | "update"
        | "make" | "speed" => ReleaseNoteKind::Improved,
        "remove" | "removed" | "drop" | "dropped" | "delete" | "revert" => ReleaseNoteKind::Removed,
        "doc" | "docs" | "document" | "redesign" => ReleaseNoteKind::Docs,
        _ => ReleaseNoteKind::Other,
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = first.to_uppercase().to_string();
    out.push_str(chars.as_str());
    out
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
        assert_eq!(missed[2].sections.len(), 1);
        assert_eq!(missed[2].sections[0].kind, ReleaseNoteKind::New);
        assert_eq!(
            missed[2].sections[0].items[0].summary,
            "Added YouTube cookies support"
        );
    }

    #[test]
    fn parses_git_cliff_and_github_release_notes_into_categorized_sections() {
        let cliff_body = "\
**Download Twir Desktop**

| Platform | Download |
| --- | --- |
| Linux (x64) | [AppImage](https://example.com) |

Source: `deadbeef`

## What's Changed in v0.2.0

### 🚀 Features
- **ui**: Add floating mini-player ([c49ea60](https://github.com/twirapp/desktop/commit/c49ea60))
- Add OBS WebSocket v5 bridge ([c49ea60](https://github.com/twirapp/desktop/commit/c49ea60))

### 🐛 Bug Fixes
- **windows**: Disambiguate SMTC HWND lookup ([#12](https://github.com/twirapp/desktop/pull/12)) ([7dfde35](https://github.com/twirapp/desktop/commit/7dfde35))

**Full Changelog**: https://github.com/twirapp/desktop/compare/v0.1.2...v0.2.0
";
        let sections = parse_release_notes(cliff_body);
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].kind, ReleaseNoteKind::New);
        assert_eq!(sections[0].items.len(), 2);
        assert_eq!(sections[0].items[0].scope.as_deref(), Some("ui"));
        assert_eq!(sections[0].items[0].summary, "Add floating mini-player");
        assert_eq!(sections[0].items[1].scope, None);
        assert_eq!(sections[0].items[1].summary, "Add OBS WebSocket v5 bridge");

        assert_eq!(sections[1].kind, ReleaseNoteKind::Fixed);
        assert_eq!(sections[1].items[0].scope.as_deref(), Some("windows"));
        assert_eq!(
            sections[1].items[0].summary,
            "Disambiguate SMTC HWND lookup"
        );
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
