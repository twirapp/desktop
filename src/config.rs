//! Persistent application configuration and OAuth token storage.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::hotkeys::HotkeyConfig;
use crate::updater::DEFAULT_RELEASE_REPOSITORY_URL;

/// Default Twir base URL. Can be overridden via `.env` / `TWIR_ORIGIN` or in Settings.
pub const DEFAULT_TWIR_ORIGIN: &str = "https://twir.app";

/// Default Twir origin baked at build time (via `.env` or `TWIR_ORIGIN`).
pub const COMPILED_TWIR_ORIGIN: Option<&str> = option_env!("TWIR_ORIGIN");

/// Default Twir OAuth client ID baked at build time (via `.env` or `TWIR_OAUTH_CLIENT_ID`).
pub const COMPILED_OAUTH_CLIENT_ID: Option<&str> = option_env!("TWIR_OAUTH_CLIENT_ID");

/// Default Discord Application ID baked at build time (via `.env` or `TWIR_DISCORD_APP_ID`).
pub const COMPILED_DISCORD_APP_ID: Option<&str> = option_env!("TWIR_DISCORD_APP_ID");

/// Optional Velopack update feed override baked at build time (via `.env` or `TWIR_UPDATE_URL`).
/// Defaults to GitHub Releases (`https://github.com/twirapp/desktop`).
pub const COMPILED_UPDATE_URL: Option<&str> = option_env!("TWIR_UPDATE_URL");

fn env_or_compiled(key: &str, compiled: Option<&str>) -> Option<String> {
    std::env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            compiled
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(ToOwned::to_owned)
        })
}

/// Which music source drives Discord Rich Presence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceSource {
    /// Prefer active Song Requests playback; fall back to Twir Now Playing (Spotify/Last.fm/VK/Trula).
    #[default]
    Auto,
    /// Only show active YouTube Song Requests playback.
    SongRequests,
    /// Only show Twir Now Playing overlay sources (Spotify, Last.fm, VK, Trula).
    NowPlaying,
    /// Prefer local OS System Media (Windows SMTC / Linux MPRIS / macOS MediaRemote).
    SystemMedia,
}

/// Configurable one-click actions shown in the Broadcast Stage Quick Controls
/// and in the standalone adaptive Quick Actions popup window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickActionKind {
    AcceptRequests,
    AutoDucking,
    VolumePreset,
    BrbTimer,
    ToggleVideo,
    ToggleMute,
    SkipTrack,
    ObsOverlay,
    MiniPlayer,
    LyricsCinema,
}

impl QuickActionKind {
    pub const ALL: [Self; 10] = [
        Self::AcceptRequests,
        Self::AutoDucking,
        Self::VolumePreset,
        Self::BrbTimer,
        Self::ToggleVideo,
        Self::ToggleMute,
        Self::SkipTrack,
        Self::ObsOverlay,
        Self::MiniPlayer,
        Self::LyricsCinema,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::AcceptRequests => "Requests",
            Self::AutoDucking => "Auto-Duck",
            Self::VolumePreset => "Volume",
            Self::BrbTimer => "BRB Timer",
            Self::ToggleVideo => "Video",
            Self::ToggleMute => "Mute",
            Self::SkipTrack => "Skip Track",
            Self::ObsOverlay => "OBS Overlay",
            Self::MiniPlayer => "Mini-Player",
            Self::LyricsCinema => "Full Lyrics",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::AcceptRequests => "Open or pause viewer !sr requests in chat",
            Self::AutoDucking => "Lower music automatically while speaking",
            Self::VolumePreset => "Switch between Chat and Game volume presets",
            Self::BrbTimer => "Start Be Right Back countdown on Twir overlay",
            Self::ToggleVideo => "Enable or pause in-app video decoding",
            Self::ToggleMute => "Mute or restore music volume immediately",
            Self::SkipTrack => "Skip the currently playing track",
            Self::ObsOverlay => "Copy the local OBS Browser Source URL",
            Self::MiniPlayer => "Open or close the floating Mini-Player window",
            Self::LyricsCinema => "Open synchronized full-screen Lyrics view",
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::AcceptRequests => "list-music",
            Self::AutoDucking => "mic",
            Self::VolumePreset => "sliders-horizontal",
            Self::BrbTimer => "clock",
            Self::ToggleVideo => "video",
            Self::ToggleMute => "volume-x",
            Self::SkipTrack => "skip-forward",
            Self::ObsOverlay => "tv",
            Self::MiniPlayer => "picture-in-picture-2",
            Self::LyricsCinema => "mic-vocal",
        }
    }
}

pub fn default_quick_actions() -> Vec<QuickActionKind> {
    vec![
        QuickActionKind::AcceptRequests,
        QuickActionKind::AutoDucking,
        QuickActionKind::VolumePreset,
        QuickActionKind::BrbTimer,
    ]
}

fn default_quick_actions_visible_count() -> Option<usize> {
    Some(4)
}

/// Cached profile metadata for the signed-in Twir user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedUserProfile {
    pub id: Option<String>,
    pub channel_id: Option<Uuid>,
    pub platform: String,
    pub login: String,
    pub display_name: String,
    pub avatar: Option<String>,
    #[serde(default)]
    pub is_live: bool,
}

/// User-editable application configuration persisted in the OS config directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Twir origin (e.g. `https://twir.app`).
    pub twir_origin: String,
    /// Public OAuth client ID registered in Twir Dashboard -> Applications.
    pub oauth_client_id: String,
    /// Optional Twir channel UUID (used for `X-Channel-ID` and Now Playing polling).
    pub channel_id: Option<Uuid>,
    /// Optional channel display label (e.g. resolved Twitch login).
    pub channel_label: Option<String>,
    /// Last fetched profile of the signed-in user (shown immediately on launch).
    pub cached_profile: Option<CachedUserProfile>,
    /// Whether this desktop app outputs Song Requests YouTube audio locally.
    pub local_audio_enabled: bool,
    /// Whether native GPU video frames are rendered inside the Player card (decoded in-process via OpenH264).
    pub video_enabled: bool,
    /// Optional OS audio output device name (`None` = system default).
    pub audio_output_device: Option<String>,
    /// Local volume multiplier (0..=100), kept in sync with Twir SR volume.
    pub volume: u8,
    /// Optional cookie source for signed-in YouTube InnerTube playback (`""`, `"zen"`, `"firefox"`, or `"file"`).
    #[serde(default)]
    pub youtube_cookies_browser: String,
    /// Enable loudness normalization using YouTube's `-14 LUFS` `loudnessDb` metadata.
    #[serde(default)]
    pub audio_normalize: bool,
    /// Automatically lower Song Requests volume while the streamer speaks into the microphone.
    #[serde(default)]
    pub auto_ducking_enabled: bool,
    /// Target music volume percentage while speaking (`10..=90`, default `35`).
    #[serde(default = "default_auto_ducking_level")]
    pub auto_ducking_level: u8,
    /// Microphone RMS speech detection threshold (`0.01..=0.5`, default `0.05`).
    #[serde(default = "default_auto_ducking_threshold")]
    pub auto_ducking_threshold: f32,
    /// Automatically check GitHub Releases on startup and surface What's New changelog.
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    /// Last app version whose What's New changelog the user acknowledged.
    #[serde(default)]
    pub last_seen_version: String,
    /// Start Twir Desktop automatically when logging into the OS.
    #[serde(default)]
    pub launch_at_login: bool,
    /// Keep running in the system tray when closing the main window.
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    /// Keep the floating Mini-Player pinned always-on-top (`WindowKind::PopUp` vs `Normal`).
    #[serde(default = "default_true")]
    pub mini_player_pinned: bool,
    /// Last saved top-left screen coordinates `(x, y)` of the floating Mini-Player window.
    #[serde(default)]
    pub mini_player_position: Option<(f32, f32)>,
    /// Enable local OBS WebSocket v5 direct bridge.
    #[serde(default)]
    pub obs_ws_enabled: bool,
    /// OBS WebSocket v5 URL (default `ws://127.0.0.1:4455`).
    #[serde(default = "default_obs_ws_url")]
    pub obs_ws_url: String,
    /// Optional OBS WebSocket v5 authentication password.
    #[serde(default)]
    pub obs_ws_password: String,
    /// Read local OS media sessions (MPRIS / SMTC / MediaRemote) for Discord RPC & overlay.
    #[serde(default = "default_true")]
    pub system_now_playing_enabled: bool,
    /// Automatically pause active external OS media players (Spotify, Yandex Music, browsers)
    /// when Twir Song Requests starts or resumes playback.
    #[serde(default)]
    pub pause_external_media_on_play: bool,
    /// Automatically resume external OS media players paused by Twir when playback is paused
    /// or the Song Requests queue finishes.
    #[serde(default)]
    pub resume_external_media_on_pause: bool,
    /// Quick volume preset for gaming (`0..=100`).
    #[serde(default = "default_volume_preset_game")]
    pub volume_preset_game: u8,
    /// Quick volume preset for Just Chatting (`0..=100`).
    #[serde(default = "default_volume_preset_chat")]
    pub volume_preset_chat: u8,
    /// Default BRB timer duration in minutes for Quick Stream Controls.
    #[serde(default = "default_brb_minutes")]
    pub brb_default_minutes: i32,
    /// Discord Rich Presence enabled toggle.
    pub discord_rpc_enabled: bool,
    /// Discord Application ID used for Rich Presence IPC.
    pub discord_app_id: String,
    /// Source selection for Discord Rich Presence.
    pub presence_source: PresenceSource,
    /// Optional Velopack HTTP/S3 update feed URL.
    pub update_feed_url: String,
    /// Global desktop hotkeys configuration.
    #[serde(default)]
    pub hotkeys: HotkeyConfig,
    /// Ordered list of enabled quick actions displayed in the Stage deck and popup.
    #[serde(default = "default_quick_actions")]
    pub quick_actions: Vec<QuickActionKind>,
    /// Maximum quick actions displayed inline on the main screen (`Some(4)` by default, `None` = show all).
    #[serde(default = "default_quick_actions_visible_count")]
    pub quick_actions_visible_count: Option<usize>,
    /// Show the inline 3-line synchronized Lyrics block on the Broadcast Stage.
    #[serde(default = "default_true")]
    pub show_mini_lyrics: bool,
    /// Blend a subtle cover-derived ambient tint behind the Broadcast Stage.
    #[serde(default = "default_true")]
    pub adaptive_stage_tint: bool,
    /// Keep the standalone Quick Actions popup window pinned always-on-top.
    #[serde(default = "default_true")]
    pub quick_actions_popup_pinned: bool,
    /// Last saved top-left screen coordinates `(x, y)` of the Quick Actions popup window.
    #[serde(default)]
    pub quick_actions_popup_position: Option<(f32, f32)>,
    /// Last saved `(width, height)` of the resizable Quick Actions popup window.
    #[serde(default)]
    pub quick_actions_popup_size: Option<(f32, f32)>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            twir_origin: env_or_compiled("TWIR_ORIGIN", COMPILED_TWIR_ORIGIN)
                .unwrap_or_else(|| DEFAULT_TWIR_ORIGIN.to_owned()),
            oauth_client_id: env_or_compiled("TWIR_OAUTH_CLIENT_ID", COMPILED_OAUTH_CLIENT_ID)
                .unwrap_or_default(),
            channel_id: None,
            channel_label: None,
            cached_profile: None,
            local_audio_enabled: true,
            video_enabled: true,
            audio_output_device: None,
            volume: 50,
            youtube_cookies_browser: String::new(),
            audio_normalize: false,
            auto_ducking_enabled: false,
            auto_ducking_level: default_auto_ducking_level(),
            auto_ducking_threshold: default_auto_ducking_threshold(),
            auto_check_updates: true,
            last_seen_version: String::new(),
            launch_at_login: false,
            minimize_to_tray: true,
            mini_player_pinned: true,
            mini_player_position: None,
            obs_ws_enabled: false,
            obs_ws_url: default_obs_ws_url(),
            obs_ws_password: String::new(),
            system_now_playing_enabled: true,
            pause_external_media_on_play: false,
            resume_external_media_on_pause: false,
            volume_preset_game: default_volume_preset_game(),
            volume_preset_chat: default_volume_preset_chat(),
            brb_default_minutes: default_brb_minutes(),
            discord_rpc_enabled: true,
            discord_app_id: env_or_compiled("TWIR_DISCORD_APP_ID", COMPILED_DISCORD_APP_ID)
                .unwrap_or_default(),
            presence_source: PresenceSource::Auto,
            update_feed_url: env_or_compiled("TWIR_UPDATE_URL", COMPILED_UPDATE_URL)
                .unwrap_or_else(|| DEFAULT_RELEASE_REPOSITORY_URL.to_owned()),
            hotkeys: HotkeyConfig::default(),
            quick_actions: default_quick_actions(),
            quick_actions_visible_count: default_quick_actions_visible_count(),
            show_mini_lyrics: true,
            adaptive_stage_tint: true,
            quick_actions_popup_pinned: true,
            quick_actions_popup_position: None,
            quick_actions_popup_size: None,
        }
    }
}

impl AppConfig {
    /// Returns `true` when any feature requires monitoring external OS media players.
    pub const fn needs_system_media_listener(&self) -> bool {
        self.system_now_playing_enabled
            || self.pause_external_media_on_play
            || self.resume_external_media_on_pause
    }

    /// Returns the build-time or runtime-env Discord Application ID (not user-editable).
    pub fn resolved_discord_app_id(&self) -> String {
        env_or_compiled("TWIR_DISCORD_APP_ID", COMPILED_DISCORD_APP_ID).unwrap_or_default()
    }

    /// Returns the Velopack update source URL (env / build-time override or GitHub Releases).
    pub fn resolved_update_feed_url(&self) -> String {
        env_or_compiled("TWIR_UPDATE_URL", COMPILED_UPDATE_URL)
            .unwrap_or_else(|| DEFAULT_RELEASE_REPOSITORY_URL.to_owned())
    }

    /// Fills any empty connection/app IDs from runtime env or build-time `.env` defaults.
    pub fn apply_compiled_defaults(&mut self) {
        if self.twir_origin.trim().is_empty() {
            self.twir_origin = env_or_compiled("TWIR_ORIGIN", COMPILED_TWIR_ORIGIN)
                .unwrap_or_else(|| DEFAULT_TWIR_ORIGIN.to_owned());
        }
        if self.oauth_client_id.trim().is_empty()
            && let Some(id) = env_or_compiled("TWIR_OAUTH_CLIENT_ID", COMPILED_OAUTH_CLIENT_ID)
        {
            self.oauth_client_id = id;
        }
        self.discord_app_id = self.resolved_discord_app_id();
        self.update_feed_url = self.resolved_update_feed_url();
    }
    /// Returns the quick actions visible inline on the main Broadcast Stage,
    /// honoring [`Self::quick_actions_visible_count`] (`None` = unlimited / all enabled).
    pub fn visible_stage_quick_actions(&self) -> &[QuickActionKind] {
        match self.quick_actions_visible_count {
            Some(limit) => {
                let capped = limit.min(self.quick_actions.len());
                &self.quick_actions[..capped]
            }
            None => &self.quick_actions,
        }
    }

    /// Returns the normalized Twir origin without a trailing slash.
    pub fn normalized_origin(&self) -> String {
        let trimmed = self.twir_origin.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            DEFAULT_TWIR_ORIGIN.to_owned()
        } else {
            trimmed.to_owned()
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_auto_ducking_level() -> u8 {
    35
}

fn default_auto_ducking_threshold() -> f32 {
    0.05
}

fn default_obs_ws_url() -> String {
    "ws://127.0.0.1:4455".to_owned()
}

fn default_volume_preset_game() -> u8 {
    25
}

fn default_volume_preset_chat() -> u8 {
    55
}

fn default_brb_minutes() -> i32 {
    5
}

/// Stored OAuth tokens (redacted in `Debug` output).
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub scope: String,
    pub expires_at: DateTime<Utc>,
}

impl std::fmt::Debug for StoredTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTokens")
            .field("scope", &self.scope)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl StoredTokens {
    /// Returns `true` when the access token is expired or will expire within 60 seconds.
    pub fn needs_refresh(&self) -> bool {
        Utc::now() + chrono::Duration::seconds(60) >= self.expires_at
    }
}

/// File-backed store for [`AppConfig`] and [`StoredTokens`].
#[derive(Debug, Clone)]
pub struct AppStore {
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl AppStore {
    /// Opens the default platform config/data directories for `twir-desktop`.
    pub fn open_default() -> Result<Self> {
        let dirs = ProjectDirs::from("app", "twir", "twir-desktop")
            .context("could not determine platform configuration directory")?;
        Self::from_dirs(
            dirs.config_dir().to_path_buf(),
            dirs.data_local_dir().to_path_buf(),
        )
    }

    /// Creates a store rooted at explicit directories (used in tests).
    pub fn from_dirs(config_dir: PathBuf, data_dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&config_dir)
            .with_context(|| format!("create config dir {}", config_dir.display()))?;
        fs::create_dir_all(&data_dir)
            .with_context(|| format!("create data dir {}", data_dir.display()))?;
        Ok(Self {
            config_dir,
            data_dir,
        })
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn tokens_path(&self) -> PathBuf {
        self.data_dir.join("tokens.json")
    }

    pub fn media_cache_dir(&self) -> PathBuf {
        self.data_dir.join("media_cache")
    }

    pub fn youtube_cookies_path(&self) -> PathBuf {
        self.data_dir.join("youtube-cookies.txt")
    }

    pub fn history_path(&self) -> PathBuf {
        self.data_dir.join("history.json")
    }

    pub fn count_saved_youtube_cookies(&self) -> usize {
        let Ok(raw) = fs::read_to_string(self.youtube_cookies_path()) else {
            return 0;
        };
        raw.lines()
            .filter(|line| {
                let t = line.trim();
                !t.is_empty() && !t.starts_with('#') && t.split('\t').count() >= 7
            })
            .count()
    }

    /// Validates and saves either a Netscape `cookies.txt` export or a raw `Cookie:` header
    /// string (from browser DevTools) into `youtube-cookies.txt` with private `0600` permissions.
    pub fn save_youtube_cookies(&self, raw: &str) -> Result<usize> {
        let (normalized, count) = normalize_youtube_cookies(raw)?;
        write_atomic(&self.youtube_cookies_path(), normalized.as_bytes(), true)?;
        Ok(count)
    }

    pub fn clear_youtube_cookies(&self) -> Result<()> {
        let path = self.youtube_cookies_path();
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("remove cookies file {}", path.display()))?;
        }
        Ok(())
    }

    pub fn load_config(&self) -> AppConfig {
        let path = self.config_path();
        let mut cfg = match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(cfg) => cfg,
                Err(err) => {
                    tracing::warn!(error = %err, path = %path.display(), "invalid config.json, using defaults");
                    AppConfig::default()
                }
            },
            Err(_) => AppConfig::default(),
        };
        cfg.apply_compiled_defaults();
        cfg
    }

    pub fn save_config(&self, config: &AppConfig) -> Result<()> {
        let json = serde_json::to_string_pretty(config).context("serialize config")?;
        write_atomic(&self.config_path(), json.as_bytes(), false)
    }

    pub fn load_tokens(&self) -> Option<StoredTokens> {
        let path = self.tokens_path();
        let raw = fs::read_to_string(&path).ok()?;
        match serde_json::from_str(&raw) {
            Ok(tokens) => Some(tokens),
            Err(err) => {
                tracing::warn!(error = %err, path = %path.display(), "invalid tokens.json, ignoring");
                None
            }
        }
    }

    /// Atomically replaces the stored token pair (required by Twir refresh-token rotation).
    pub fn save_tokens(&self, tokens: &StoredTokens) -> Result<()> {
        let json = serde_json::to_string_pretty(tokens).context("serialize tokens")?;
        write_atomic(&self.tokens_path(), json.as_bytes(), true)
    }

    pub fn clear_tokens(&self) -> Result<()> {
        let path = self.tokens_path();
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("remove token file {}", path.display()))?;
        }
        Ok(())
    }
}

fn normalize_youtube_cookies(raw: &str) -> Result<(String, usize)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Clipboard is empty");
    }

    // Case 1: Netscape cookies.txt (7 tab-separated columns per cookie line).
    let mut netscape_lines = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#HttpOnly_") {
            if rest.split('\t').count() >= 7 {
                netscape_lines.push(line.to_owned());
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if line.split('\t').count() >= 7 {
            netscape_lines.push(line.to_owned());
        }
    }
    if !netscape_lines.is_empty() {
        let count = netscape_lines.len();
        let mut out = String::from("# Netscape HTTP Cookie File\n");
        for line in netscape_lines {
            out.push_str(&line);
            out.push('\n');
        }
        return Ok((out, count));
    }

    // Case 2: Raw HTTP `Cookie:` header copied from browser DevTools (e.g. `SID=...; SAPISID=...`).
    let header_body = trimmed
        .strip_prefix("cookie:")
        .or_else(|| trimmed.strip_prefix("Cookie:"))
        .unwrap_or(trimmed)
        .trim();
    let mut converted = Vec::new();
    for pair in header_body.split(';') {
        let pair = pair.trim();
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty()
            || value.is_empty()
            || name.contains(char::is_whitespace)
            || value.contains('\n')
            || value.contains('\r')
            || value.contains('\t')
        {
            continue;
        }
        converted.push(format!(".youtube.com\tTRUE\t/\tTRUE\t0\t{name}\t{value}"));
    }
    if !converted.is_empty() {
        let count = converted.len();
        let mut out = String::from("# Netscape HTTP Cookie File\n");
        for line in converted {
            out.push_str(&line);
            out.push('\n');
        }
        return Ok((out, count));
    }

    anyhow::bail!(
        "Unrecognized cookie format — paste a Netscape cookies.txt file or a YouTube Cookie header"
    );
}

fn write_atomic(path: &Path, bytes: &[u8], secret: bool) -> Result<()> {
    let parent = path
        .parent()
        .context("target path has no parent directory")?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
        Uuid::new_v4()
    ));

    write_file_with_perms(&tmp, bytes, secret)?;
    fs::rename(&tmp, path).with_context(|| format!("atomically replace {}", path.display()))?;
    Ok(())
}

#[cfg(unix)]
fn write_file_with_perms(path: &Path, bytes: &[u8], secret: bool) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let mode = if secret { 0o600 } else { 0o644 };
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn write_file_with_perms(path: &Path, bytes: &[u8], _secret: bool) -> Result<()> {
    use std::io::Write as _;

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn config_and_tokens_roundtrip() -> Result<()> {
        let dir = tempdir()?;
        let store = AppStore::from_dirs(dir.path().join("cfg"), dir.path().join("data"))?;

        let cfg = AppConfig {
            oauth_client_id: "client-123".to_owned(),
            discord_app_id: "1234567890".to_owned(),
            volume: 75,
            hotkeys: HotkeyConfig {
                play_pause: "MediaPlayPause".to_owned(),
                ..HotkeyConfig::default()
            },
            ..AppConfig::default()
        };
        store.save_config(&cfg)?;
        let loaded = store.load_config();
        assert_eq!(loaded.oauth_client_id, "client-123");
        // Discord App ID and Update Feed URL always come from build-time / env configuration.
        assert_eq!(loaded.discord_app_id, loaded.resolved_discord_app_id());
        assert_eq!(loaded.update_feed_url, loaded.resolved_update_feed_url());
        assert_eq!(loaded.volume, 75);
        assert_eq!(loaded.hotkeys.play_pause, "MediaPlayPause");
        assert!(loaded.hotkeys.enabled);

        let tokens = StoredTokens {
            access_token: "at_secret".to_owned(),
            refresh_token: "rt_secret".to_owned(),
            scope: "song_requests:edit".to_owned(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        store.save_tokens(&tokens)?;
        let loaded_tokens = store.load_tokens().context("expected stored tokens")?;
        assert_eq!(loaded_tokens.access_token, "at_secret");
        assert!(!loaded_tokens.needs_refresh());

        store.clear_tokens()?;
        assert!(store.load_tokens().is_none());

        let count = store.save_youtube_cookies("Cookie: SID=abc123; SAPISID=xyz789")?;
        assert_eq!(count, 2);
        assert_eq!(store.count_saved_youtube_cookies(), 2);

        let netscape = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t1999999999\tLOGIN_INFO\tabc\n";
        let count2 = store.save_youtube_cookies(netscape)?;
        assert_eq!(count2, 1);
        assert_eq!(store.count_saved_youtube_cookies(), 1);

        store.clear_youtube_cookies()?;
        assert_eq!(store.count_saved_youtube_cookies(), 0);
        Ok(())
    }

    #[test]
    fn mini_player_config_defaults_and_roundtrip() -> Result<()> {
        // Older config files without mini-player fields deserialize cleanly with defaults.
        let legacy: AppConfig = serde_json::from_str("{}")?;
        assert!(legacy.mini_player_pinned);
        assert_eq!(legacy.mini_player_position, None);

        let dir = tempdir()?;
        let store = AppStore::from_dirs(dir.path().join("cfg"), dir.path().join("data"))?;
        let cfg = AppConfig {
            mini_player_pinned: false,
            mini_player_position: Some((1480.5, 912.0)),
            ..AppConfig::default()
        };
        store.save_config(&cfg)?;

        let loaded = store.load_config();
        assert!(!loaded.mini_player_pinned);
        assert_eq!(loaded.mini_player_position, Some((1480.5, 912.0)));
        Ok(())
    }

    #[test]
    fn broadcast_deck_config_defaults_and_roundtrip() -> Result<()> {
        let legacy: AppConfig = serde_json::from_str("{}")?;
        assert!(legacy.show_mini_lyrics);
        assert!(legacy.adaptive_stage_tint);
        assert!(legacy.quick_actions_popup_pinned);
        assert_eq!(legacy.quick_actions, default_quick_actions());
        assert_eq!(legacy.quick_actions_visible_count, Some(4));
        assert_eq!(legacy.visible_stage_quick_actions().len(), 4);
        assert_eq!(legacy.quick_actions_popup_position, None);
        assert_eq!(legacy.quick_actions_popup_size, None);

        let dir = tempdir()?;
        let store = AppStore::from_dirs(dir.path().join("cfg"), dir.path().join("data"))?;
        let cfg = AppConfig {
            show_mini_lyrics: false,
            adaptive_stage_tint: false,
            quick_actions: vec![
                QuickActionKind::SkipTrack,
                QuickActionKind::ToggleMute,
                QuickActionKind::ToggleVideo,
            ],
            quick_actions_visible_count: Some(2),
            quick_actions_popup_pinned: false,
            quick_actions_popup_position: Some((120.0, 240.0)),
            quick_actions_popup_size: Some((540.0, 260.0)),
            ..AppConfig::default()
        };
        assert_eq!(cfg.visible_stage_quick_actions().len(), 2);
        store.save_config(&cfg)?;

        let mut loaded = store.load_config();
        assert!(!loaded.show_mini_lyrics);
        assert!(!loaded.adaptive_stage_tint);
        assert_eq!(loaded.quick_actions_visible_count, Some(2));
        assert_eq!(loaded.visible_stage_quick_actions().len(), 2);
        loaded.quick_actions_visible_count = None;
        assert_eq!(loaded.visible_stage_quick_actions().len(), 3);
        assert!(!loaded.quick_actions_popup_pinned);
        assert_eq!(loaded.quick_actions_popup_position, Some((120.0, 240.0)));
        assert_eq!(loaded.quick_actions_popup_size, Some((540.0, 260.0)));
        Ok(())
    }
}
