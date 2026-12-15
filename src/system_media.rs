//! OS Media Controls integration (Windows SMTC / Linux MPRIS2 / macOS NowPlaying via `souvlaki`)
//! plus local System Media Bridge:
//! - reads external OS players (Spotify, Yandex Music, Apple Music, VLC, browsers, etc.)
//! - drives Discord Rich Presence & live Broadcast Stage status card
//! - automatically pauses active external players when Twir Song Requests starts/resumes and
//!   resumes only the players Twir paused when playback pauses or the queue ends.

use std::ffi::c_void;
use std::time::Duration;

use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, PlatformConfig};
use tokio::sync::{mpsc, watch};

/// Commands sent from the OS media widget / headset buttons / Stream Deck into Twir Desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsMediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Stop,
    Raise,
    Quit,
}

/// Metadata published by Twir Desktop to the OS media transport widget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedOsMedia {
    pub title: String,
    pub artist: String,
    pub cover_url: Option<String>,
    pub duration_secs: Option<u64>,
    pub is_playing: bool,
}

/// Wrapper around `souvlaki::MediaControls` owned on the UI thread (safe across Windows/macOS/Linux).
pub struct OsMediaControlsService {
    controls: Option<MediaControls>,
    last_published: Option<PublishedOsMedia>,
}

impl OsMediaControlsService {
    /// Initializes native OS media controls. Pass the Win32 `HWND` on Windows (via
    /// `raw_window_handle::HasWindowHandle`) and `None` on Linux/macOS.
    pub fn start(hwnd: Option<*mut c_void>) -> (Self, mpsc::UnboundedReceiver<OsMediaCommand>) {
        let (tx, rx) = mpsc::unbounded_channel();
        #[cfg(target_os = "windows")]
        if hwnd.is_none() {
            tracing::warn!("Windows HWND unavailable; skipping SMTC media controls init");
            return (
                Self {
                    controls: None,
                    last_published: None,
                },
                rx,
            );
        }

        let config = PlatformConfig {
            dbus_name: "twir_desktop",
            display_name: "Twir Desktop",
            hwnd,
        };
        let controls = match MediaControls::new(config) {
            Ok(mut mc) => {
                if let Err(err) = mc.attach(move |event| {
                    let mapped = match event {
                        MediaControlEvent::Play => Some(OsMediaCommand::Play),
                        MediaControlEvent::Pause => Some(OsMediaCommand::Pause),
                        MediaControlEvent::Toggle => Some(OsMediaCommand::Toggle),
                        MediaControlEvent::Next => Some(OsMediaCommand::Next),
                        MediaControlEvent::Stop => Some(OsMediaCommand::Stop),
                        MediaControlEvent::Raise => Some(OsMediaCommand::Raise),
                        MediaControlEvent::Quit => Some(OsMediaCommand::Quit),
                        _ => None,
                    };
                    if let Some(cmd) = mapped {
                        let _ = tx.send(cmd);
                    }
                }) {
                    tracing::warn!(error = ?err, "failed to attach OS media controls handler");
                    None
                } else {
                    tracing::info!("registered OS media controls (SMTC / MPRIS / NowPlaying)");
                    Some(mc)
                }
            }
            Err(err) => {
                tracing::warn!(error = ?err, "OS media controls unavailable");
                None
            }
        };

        (
            Self {
                controls,
                last_published: None,
            },
            rx,
        )
    }

    /// Updates OS media metadata & playback state (deduplicated so IPC isn't spammed).
    pub fn update(&mut self, next: Option<PublishedOsMedia>) {
        if self.last_published == next {
            return;
        }
        let Some(controls) = self.controls.as_mut() else {
            self.last_published = next;
            return;
        };
        match &next {
            Some(info) => {
                let meta = MediaMetadata {
                    title: Some(&info.title),
                    artist: (!info.artist.is_empty()).then_some(info.artist.as_str()),
                    album: Some("Twir Song Requests"),
                    cover_url: info.cover_url.as_deref(),
                    duration: info.duration_secs.map(Duration::from_secs),
                };
                let _ = controls.set_metadata(meta);
                let playback = if info.is_playing {
                    MediaPlayback::Playing { progress: None }
                } else {
                    MediaPlayback::Paused { progress: None }
                };
                let _ = controls.set_playback(playback);
            }
            None => {
                let _ = controls.set_playback(MediaPlayback::Stopped);
            }
        }
        self.last_published = next;
    }
}

/// External track detected from the OS system media session (MPRIS / SMTC / AppleScript).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemNowPlayingTrack {
    /// Platform player identifier (MPRIS D-Bus bus name, Windows AUMID, or macOS app name).
    pub player_id: String,
    pub title: String,
    pub artist: String,
    pub source_app: String,
    pub is_playing: bool,
    pub cover_url: Option<String>,
    pub position_secs: Option<u64>,
    pub duration_secs: Option<u64>,
    /// `true` when Twir Desktop automatically paused this player on playback start.
    pub paused_by_twir: bool,
}

#[derive(Debug)]
enum ExternalMediaCmd {
    PauseActive,
    ResumeTwirPaused,
    TogglePlayer {
        player_id: String,
        currently_playing: bool,
    },
    ClearTrackedPaused,
}

/// Background service that monitors external OS media players and coordinates automatic
/// pause-on-play / resume-on-pause with Twir Song Requests playback.
#[derive(Clone)]
pub struct SystemNowPlayingService {
    enabled_tx: watch::Sender<bool>,
    cmd_tx: mpsc::UnboundedSender<ExternalMediaCmd>,
    track_rx: watch::Receiver<Option<SystemNowPlayingTrack>>,
}

impl SystemNowPlayingService {
    pub fn spawn(rt: &tokio::runtime::Handle, initial_enabled: bool) -> Self {
        let (enabled_tx, mut enabled_rx) = watch::channel(initial_enabled);
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ExternalMediaCmd>();
        let (track_tx, track_rx) = watch::channel(None);

        rt.spawn(async move {
            let mut paused_by_twir: Vec<String> = Vec::new();
            #[cfg(target_os = "linux")]
            let mut dbus_conn: Option<zbus::Connection> = zbus::Connection::session().await.ok();

            loop {
                let enabled = *enabled_rx.borrow();
                if !enabled {
                    paused_by_twir.clear();
                    if track_tx.borrow().is_some() {
                        let _ = track_tx.send(None);
                    }
                    tokio::select! {
                        res = enabled_rx.changed() => {
                            if res.is_err() {
                                return;
                            }
                        }
                        cmd = cmd_rx.recv() => {
                            if cmd.is_none() {
                                return;
                            }
                        }
                    }
                    continue;
                }

                let sessions = poll_external_sessions(
                    #[cfg(target_os = "linux")]
                    &mut dbus_conn,
                )
                .await;
                // Drop tracked IDs if the user manually resumed or closed the player.
                prune_tracked_paused(&mut paused_by_twir, &sessions);
                let detected = select_display_session(sessions, &paused_by_twir);
                if *track_tx.borrow() != detected {
                    let _ = track_tx.send(detected);
                }

                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(2)) => {}
                    res = enabled_rx.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else {
                            return;
                        };
                        match cmd {
                            ExternalMediaCmd::PauseActive => {
                                let newly_paused = pause_playing_external_players(
                                    #[cfg(target_os = "linux")]
                                    &mut dbus_conn,
                                )
                                .await;
                                for id in newly_paused {
                                    if !paused_by_twir.iter().any(|existing| existing == &id) {
                                        paused_by_twir.push(id);
                                    }
                                }
                                if !paused_by_twir.is_empty() {
                                    tracing::info!(
                                        players = ?paused_by_twir,
                                        "auto-paused external media player(s) for Twir playback"
                                    );
                                }
                            }
                            ExternalMediaCmd::ResumeTwirPaused => {
                                let to_resume = std::mem::take(&mut paused_by_twir);
                                if !to_resume.is_empty() {
                                    tracing::info!(
                                        players = ?to_resume,
                                        "auto-resuming external media player(s) paused by Twir"
                                    );
                                    resume_external_players(
                                        &to_resume,
                                        #[cfg(target_os = "linux")]
                                        &mut dbus_conn,
                                    )
                                    .await;
                                }
                            }
                            ExternalMediaCmd::TogglePlayer {
                                player_id,
                                currently_playing,
                            } => {
                                paused_by_twir.retain(|id| id != &player_id);
                                set_single_external_player_playing(
                                    &player_id,
                                    !currently_playing,
                                    #[cfg(target_os = "linux")]
                                    &mut dbus_conn,
                                )
                                .await;
                            }
                            ExternalMediaCmd::ClearTrackedPaused => {
                                paused_by_twir.clear();
                            }
                        }
                    }
                }
            }
        });

        Self {
            enabled_tx,
            cmd_tx,
            track_rx,
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        let _ = self.enabled_tx.send(enabled);
    }

    pub fn current(&self) -> Option<SystemNowPlayingTrack> {
        self.track_rx.borrow().clone()
    }

    /// Pauses any currently playing external OS media players and remembers them for later resume.
    pub fn pause_active_external(&self) {
        let _ = self.cmd_tx.send(ExternalMediaCmd::PauseActive);
    }

    /// Resumes only the external OS media players that Twir Desktop previously auto-paused.
    pub fn resume_twir_paused(&self) {
        let _ = self.cmd_tx.send(ExternalMediaCmd::ResumeTwirPaused);
    }

    /// Manually pauses or resumes a specific external media player from the UI card.
    pub fn toggle_player(&self, player_id: String, currently_playing: bool) {
        let _ = self.cmd_tx.send(ExternalMediaCmd::TogglePlayer {
            player_id,
            currently_playing,
        });
    }

    /// Clears remembered auto-paused players without resuming them.
    pub fn clear_tracked_paused(&self) {
        let _ = self.cmd_tx.send(ExternalMediaCmd::ClearTrackedPaused);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawMediaSession {
    player_id: String,
    source_app: String,
    title: String,
    artist: String,
    is_playing: bool,
    cover_url: Option<String>,
    position_secs: Option<u64>,
    duration_secs: Option<u64>,
}

fn is_ignored_player(id: &str, app: &str) -> bool {
    let id_l = id.to_ascii_lowercase();
    let app_l = app.to_ascii_lowercase();
    id_l.contains("twir")
        || app_l.contains("twir")
        || id_l == "org.mpris.mediaplayer2.playerctld"
        || id_l.starts_with("org.mpris.mediaplayer2.playerctld.")
        || app_l == "playerctld"
}

/// Converts raw OS media player identifiers (D-Bus names, Windows AUMIDs) into crisp labels.
pub fn friendly_app_name(raw_id: &str, identity: Option<&str>) -> String {
    if let Some(id_name) = identity.map(str::trim).filter(|s| !s.is_empty()) {
        return id_name.to_owned();
    }
    let lower = raw_id.to_ascii_lowercase();
    if lower.contains("spotify") {
        return "Spotify".to_owned();
    }
    if lower.contains("yandex") {
        return "Yandex Music".to_owned();
    }
    if lower.contains("applemusic") || lower == "music" || lower.contains("apple music") {
        return "Apple Music".to_owned();
    }
    if lower.contains("ytmusic") || lower.contains("youtube music") {
        return "YouTube Music".to_owned();
    }
    if lower.contains("zen") {
        return "Zen Browser".to_owned();
    }
    if lower.contains("firefox") {
        return "Firefox".to_owned();
    }
    if lower.contains("helium") {
        return "Helium".to_owned();
    }
    if lower.contains("chrome") {
        return "Chrome".to_owned();
    }
    if lower.contains("chromium") {
        return "Chromium".to_owned();
    }
    if lower.contains("brave") {
        return "Brave".to_owned();
    }
    if lower.contains("msedge") || lower.contains("edge") {
        return "Edge".to_owned();
    }
    if lower.contains("vlc") {
        return "VLC".to_owned();
    }
    if lower.contains("mpv") {
        return "mpv".to_owned();
    }
    if lower.contains("foobar") {
        return "foobar2000".to_owned();
    }
    if lower.contains("tidal") {
        return "TIDAL".to_owned();
    }
    if lower.contains("soundcloud") {
        return "SoundCloud".to_owned();
    }

    // Strip `org.mpris.MediaPlayer2.` prefix and `.instance*` suffix on Linux.
    let stripped = raw_id
        .strip_prefix("org.mpris.MediaPlayer2.")
        .unwrap_or(raw_id);
    let base = stripped
        .split(".instance")
        .next()
        .unwrap_or(stripped)
        .rsplit('!')
        .next()
        .unwrap_or(stripped)
        .trim_end_matches(".exe")
        .trim();
    if base.is_empty() {
        "External Player".to_owned()
    } else {
        let mut chars = base.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => "External Player".to_owned(),
        }
    }
}

fn is_dedicated_music_app(app: &str) -> bool {
    let lower = app.to_ascii_lowercase();
    lower.contains("spotify")
        || lower.contains("yandex")
        || lower.contains("apple music")
        || lower.contains("youtube music")
        || lower.contains("tidal")
        || lower.contains("cider")
        || lower.contains("foobar")
        || lower.contains("amberol")
        || lower.contains("rhythmbox")
        || lower.contains("elisa")
}

fn prune_tracked_paused(tracked: &mut Vec<String>, sessions: &[RawMediaSession]) {
    tracked.retain(|id| sessions.iter().any(|s| s.player_id == *id && !s.is_playing));
}

fn select_display_session(
    sessions: Vec<RawMediaSession>,
    tracked_paused: &[String],
) -> Option<SystemNowPlayingTrack> {
    let external: Vec<RawMediaSession> = sessions
        .into_iter()
        .filter(|s| !is_ignored_player(&s.player_id, &s.source_app) && !s.title.trim().is_empty())
        .collect();

    // 1. Prefer any actively playing external player (music apps ahead of generic browsers).
    if let Some(best_playing) = external.iter().filter(|s| s.is_playing).max_by_key(|s| {
        (
            is_dedicated_music_app(&s.source_app),
            !s.artist.trim().is_empty(),
            s.duration_secs.is_some(),
        )
    }) {
        return Some(SystemNowPlayingTrack {
            player_id: best_playing.player_id.clone(),
            title: best_playing.title.clone(),
            artist: best_playing.artist.clone(),
            source_app: best_playing.source_app.clone(),
            is_playing: true,
            cover_url: best_playing.cover_url.clone(),
            position_secs: best_playing.position_secs,
            duration_secs: best_playing.duration_secs,
            paused_by_twir: false,
        });
    }

    // 2. Otherwise surface the external player that Twir Desktop auto-paused so the user sees it
    //    is queued to resume when Twir pauses or finishes.
    for tracked_id in tracked_paused {
        if let Some(paused) = external
            .iter()
            .find(|s| s.player_id == *tracked_id && !s.is_playing)
        {
            return Some(SystemNowPlayingTrack {
                player_id: paused.player_id.clone(),
                title: paused.title.clone(),
                artist: paused.artist.clone(),
                source_app: paused.source_app.clone(),
                is_playing: false,
                cover_url: paused.cover_url.clone(),
                position_secs: paused.position_secs,
                duration_secs: paused.duration_secs,
                paused_by_twir: true,
            });
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Linux: native MPRIS2 over D-Bus (`zbus`) — zero subprocess overhead
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
async fn ensure_dbus_connection(conn: &mut Option<zbus::Connection>) -> Option<zbus::Connection> {
    if let Some(existing) = conn.as_ref() {
        return Some(existing.clone());
    }
    match zbus::Connection::session().await {
        Ok(c) => {
            *conn = Some(c.clone());
            Some(c)
        }
        Err(err) => {
            tracing::debug!(error = %err, "D-Bus session bus unavailable for MPRIS2");
            None
        }
    }
}

#[cfg(target_os = "linux")]
async fn list_mpris_bus_names(conn: &zbus::Connection) -> Vec<String> {
    let Ok(proxy) = zbus::fdo::DBusProxy::new(conn).await else {
        return Vec::new();
    };
    let Ok(names) = proxy.list_names().await else {
        return Vec::new();
    };
    names
        .into_iter()
        .map(|n| n.as_str().to_owned())
        .filter(|name| {
            name.starts_with("org.mpris.MediaPlayer2.") && !is_ignored_player(name, name)
        })
        .collect()
}

#[cfg(target_os = "linux")]
async fn read_mpris_session(conn: &zbus::Connection, bus_name: &str) -> Option<RawMediaSession> {
    let player_proxy = zbus::Proxy::new(
        conn,
        bus_name,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    )
    .await
    .ok()?;

    let status: String = player_proxy.get_property("PlaybackStatus").await.ok()?;
    let is_playing = if status.eq_ignore_ascii_case("playing") {
        true
    } else if status.eq_ignore_ascii_case("paused") {
        false
    } else {
        return None;
    };

    let identity: Option<String> = match zbus::Proxy::new(
        conn,
        bus_name,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2",
    )
    .await
    {
        Ok(root_proxy) => root_proxy.get_property("Identity").await.ok(),
        Err(_) => None,
    };

    let metadata: std::collections::HashMap<String, zbus::zvariant::OwnedValue> = player_proxy
        .get_property("Metadata")
        .await
        .unwrap_or_default();

    let title = metadata
        .get("xesam:title")
        .and_then(|v| <&str>::try_from(v).ok())
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    if title.is_empty() {
        return None;
    }

    let artist = metadata
        .get("xesam:artist")
        .and_then(|v| {
            if let Ok(list) = Vec::<String>::try_from(v.clone()) {
                let joined = list
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                (!joined.is_empty()).then_some(joined)
            } else {
                <&str>::try_from(v)
                    .ok()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            }
        })
        .unwrap_or_default();

    let cover_url = metadata
        .get("mpris:artUrl")
        .and_then(|v| <&str>::try_from(v).ok())
        .map(str::trim)
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(str::to_owned);

    let duration_secs = metadata.get("mpris:length").and_then(|v| {
        i64::try_from(v)
            .ok()
            .filter(|&us| us > 0)
            .map(|us| (us as u64) / 1_000_000)
            .or_else(|| {
                u64::try_from(v)
                    .ok()
                    .filter(|&us| us > 0)
                    .map(|us| us / 1_000_000)
            })
    });

    let position_secs = player_proxy
        .get_property::<i64>("Position")
        .await
        .ok()
        .filter(|&us| us >= 0)
        .map(|us| (us as u64) / 1_000_000);

    let source_app = friendly_app_name(bus_name, identity.as_deref());
    if is_ignored_player(bus_name, &source_app) {
        return None;
    }

    Some(RawMediaSession {
        player_id: bus_name.to_owned(),
        source_app,
        title,
        artist,
        is_playing,
        cover_url,
        position_secs,
        duration_secs,
    })
}

#[cfg(target_os = "linux")]
async fn poll_external_sessions(conn: &mut Option<zbus::Connection>) -> Vec<RawMediaSession> {
    let Some(c) = ensure_dbus_connection(conn).await else {
        return Vec::new();
    };
    let names = list_mpris_bus_names(&c).await;
    let mut out = Vec::new();
    for bus_name in names {
        if let Some(session) = read_mpris_session(&c, &bus_name).await {
            out.push(session);
        }
    }
    out
}

#[cfg(target_os = "linux")]
async fn pause_playing_external_players(conn: &mut Option<zbus::Connection>) -> Vec<String> {
    let Some(c) = ensure_dbus_connection(conn).await else {
        return Vec::new();
    };
    let names = list_mpris_bus_names(&c).await;
    let mut paused = Vec::new();
    for bus_name in names {
        let Ok(proxy) = zbus::Proxy::new(
            &c,
            bus_name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await
        else {
            continue;
        };
        let Ok(status) = proxy.get_property::<String>("PlaybackStatus").await else {
            continue;
        };
        if !status.eq_ignore_ascii_case("playing") {
            continue;
        }
        if proxy.call_method("Pause", &()).await.is_ok() {
            paused.push(bus_name);
        }
    }
    paused
}

#[cfg(target_os = "linux")]
async fn resume_external_players(player_ids: &[String], conn: &mut Option<zbus::Connection>) {
    let Some(c) = ensure_dbus_connection(conn).await else {
        return;
    };
    for bus_name in player_ids {
        let Ok(proxy) = zbus::Proxy::new(
            &c,
            bus_name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await
        else {
            continue;
        };
        let Ok(status) = proxy.get_property::<String>("PlaybackStatus").await else {
            continue;
        };
        if status.eq_ignore_ascii_case("paused") {
            let _ = proxy.call_method("Play", &()).await;
        }
    }
}

#[cfg(target_os = "linux")]
async fn set_single_external_player_playing(
    player_id: &str,
    play: bool,
    conn: &mut Option<zbus::Connection>,
) {
    let Some(c) = ensure_dbus_connection(conn).await else {
        return;
    };
    let Ok(proxy) = zbus::Proxy::new(
        &c,
        player_id,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    )
    .await
    else {
        return;
    };
    let method = if play { "Play" } else { "Pause" };
    let _ = proxy.call_method(method, &()).await;
}

// ---------------------------------------------------------------------------
// macOS: AppleScript for Spotify & Apple Music
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
async fn poll_external_sessions() -> Vec<RawMediaSession> {
    let script = r#"
set outLines to ""
if application "Spotify" is running then
  tell application "Spotify"
    set st to player state as string
    if st is "playing" or st is "paused" then
      set dur to round ((duration of current track) / 1000)
      set pos to round (player position)
      set outLines to outLines & st & tab & "Spotify" & tab & "Spotify" & tab & (name of current track) & tab & (artist of current track) & tab & (artwork url of current track) & tab & pos & tab & dur & linefeed
    end if
  end tell
end if
if application "Music" is running then
  tell application "Music"
    set st to player state as string
    if st is "playing" or st is "paused" then
      set dur to round (duration of current track)
      set pos to round (player position)
      set outLines to outLines & st & tab & "Music" & tab & "Apple Music" & tab & (name of current track) & tab & (artist of current track) & tab & "" & tab & pos & tab & dur & linefeed
    end if
  end tell
end if
return outLines
"#;
    let Ok(out) = tokio::process::Command::new("osascript")
        .args(["-e", script])
        .output()
        .await
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(parse_tab_session_line)
        .collect()
}

#[cfg(target_os = "macos")]
async fn pause_playing_external_players() -> Vec<String> {
    let script = r#"
set pausedApps to ""
if application "Spotify" is running then
  tell application "Spotify"
    if player state is playing then
      pause
      set pausedApps to pausedApps & "Spotify" & linefeed
    end if
  end tell
end if
if application "Music" is running then
  tell application "Music"
    if player state is playing then
      pause
      set pausedApps to pausedApps & "Music" & linefeed
    end if
  end tell
end if
return pausedApps
"#;
    let Ok(out) = tokio::process::Command::new("osascript")
        .args(["-e", script])
        .output()
        .await
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(target_os = "macos")]
async fn resume_external_players(player_ids: &[String]) {
    for app in player_ids {
        set_single_external_player_playing(app, true).await;
    }
}

#[cfg(target_os = "macos")]
async fn set_single_external_player_playing(player_id: &str, play: bool) {
    let target = match player_id {
        "Spotify" => "Spotify",
        "Music" => "Music",
        _ => return,
    };
    let action = if play { "play" } else { "pause" };
    let expected = if play { "paused" } else { "playing" };
    let script = format!(
        r#"if application "{target}" is running then
  tell application "{target}"
    if player state is {expected} then {action}
  end tell
end if"#
    );
    let _ = tokio::process::Command::new("osascript")
        .args(["-e", &script])
        .output()
        .await;
}

// ---------------------------------------------------------------------------
// Windows: WinRT SMTC (`GlobalSystemMediaTransportControlsSessionManager`)
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
async fn run_hidden_powershell(ps_script: &str, env_vars: &[(&str, &str)]) -> Option<String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = tokio::process::Command::new("powershell");
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", ps_script]);
    for &(k, v) in env_vars {
        cmd.env(k, v);
    }
    let out = tokio::time::timeout(Duration::from_secs(4), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "windows")]
async fn poll_external_sessions() -> Vec<RawMediaSession> {
    let ps_script = r#"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
Function Await($WinRtTask, $ResultType) {
  $netTask = $asTask.MakeGenericMethod($ResultType).Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}
$mgr = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager,Windows.Media.Control,ContentType=WindowsRuntime]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
foreach ($s in $mgr.GetSessions()) {
  $appId = $s.SourceAppUserModelId
  if ([string]::IsNullOrWhiteSpace($appId) -or $appId -match 'twir') { continue }
  $pb = $s.GetPlaybackInfo()
  $st = [string]$pb.PlaybackStatus
  if ($st -ne 'Playing' -and $st -ne 'Paused') { continue }
  try {
    $props = Await ($s.TryGetMediaPropertiesAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties])
  } catch { continue }
  if ([string]::IsNullOrWhiteSpace($props.Title)) { continue }
  $pos = ''
  $dur = ''
  try {
    $tl = $s.GetTimelineProperties()
    if ($tl.EndTime.TotalSeconds -gt 0) {
      $pos = [int][Math]::Max(0, [Math]::Floor($tl.Position.TotalSeconds))
      $dur = [int][Math]::Floor($tl.EndTime.TotalSeconds)
    }
  } catch {}
  $title = ($props.Title -replace "[\t\r\n]", ' ')
  $artist = ($props.Artist -replace "[\t\r\n]", ' ')
  Write-Output ("{0}`t{1}`t{1}`t{2}`t{3}`t`t{4}`t{5}" -f $st, $appId, $title, $artist, $pos, $dur)
}
"#;
    let Some(stdout) = run_hidden_powershell(ps_script, &[]).await else {
        return Vec::new();
    };
    stdout.lines().filter_map(parse_tab_session_line).collect()
}

#[cfg(target_os = "windows")]
async fn pause_playing_external_players() -> Vec<String> {
    let ps_script = r#"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
Function Await($WinRtTask, $ResultType) {
  $netTask = $asTask.MakeGenericMethod($ResultType).Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}
$mgr = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager,Windows.Media.Control,ContentType=WindowsRuntime]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
foreach ($s in $mgr.GetSessions()) {
  $appId = $s.SourceAppUserModelId
  if ([string]::IsNullOrWhiteSpace($appId) -or $appId -match 'twir') { continue }
  $pb = $s.GetPlaybackInfo()
  if ([string]$pb.PlaybackStatus -eq 'Playing') {
    try {
      $ok = Await ($s.TryPauseAsync()) ([bool])
      if ($ok) { Write-Output $appId }
    } catch {}
  }
}
"#;
    let Some(stdout) = run_hidden_powershell(ps_script, &[]).await else {
        return Vec::new();
    };
    stdout
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(target_os = "windows")]
async fn resume_external_players(player_ids: &[String]) {
    if player_ids.is_empty() {
        return;
    }
    let joined = player_ids.join("\n");
    let ps_script = r#"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
Function Await($WinRtTask, $ResultType) {
  $netTask = $asTask.MakeGenericMethod($ResultType).Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}
$targets = @($env:TWIR_TARGET_APPS -split "`n" | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
$mgr = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager,Windows.Media.Control,ContentType=WindowsRuntime]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
foreach ($s in $mgr.GetSessions()) {
  $appId = $s.SourceAppUserModelId
  if ($targets -contains $appId) {
    $pb = $s.GetPlaybackInfo()
    if ([string]$pb.PlaybackStatus -eq 'Paused') {
      try { Await ($s.TryPlayAsync()) ([bool]) | Out-Null } catch {}
    }
  }
}
"#;
    let _ = run_hidden_powershell(ps_script, &[("TWIR_TARGET_APPS", &joined)]).await;
}

#[cfg(target_os = "windows")]
async fn set_single_external_player_playing(player_id: &str, play: bool) {
    let method = if play {
        "TryPlayAsync"
    } else {
        "TryPauseAsync"
    };
    let ps_script = format!(
        r#"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]
Function Await($WinRtTask, $ResultType) {{
  $netTask = $asTask.MakeGenericMethod($ResultType).Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}}
$mgr = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager,Windows.Media.Control,ContentType=WindowsRuntime]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
foreach ($s in $mgr.GetSessions()) {{
  if ($s.SourceAppUserModelId -eq $env:TWIR_TARGET_APP) {{
    try {{ Await ($s.{method}()) ([bool]) | Out-Null }} catch {{}}
  }}
}}
"#
    );
    let _ = run_hidden_powershell(&ps_script, &[("TWIR_TARGET_APP", player_id)]).await;
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
async fn poll_external_sessions() -> Vec<RawMediaSession> {
    Vec::new()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
async fn pause_playing_external_players() -> Vec<String> {
    Vec::new()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
async fn resume_external_players(_player_ids: &[String]) {}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
async fn set_single_external_player_playing(_player_id: &str, _play: bool) {}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn parse_tab_session_line(line: &str) -> Option<RawMediaSession> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('\t');
    let status = parts.next()?.trim();
    let player_id = parts.next()?.trim();
    let app_raw = parts.next().unwrap_or(player_id).trim();
    let title = parts.next().unwrap_or("").trim();
    let artist = parts.next().unwrap_or("").trim();
    let cover = parts.next().unwrap_or("").trim();
    let pos_secs = parts.next().and_then(|s| s.trim().parse::<u64>().ok());
    let dur_secs = parts
        .next()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&d| d > 0);

    if title.is_empty() || is_ignored_player(player_id, app_raw) {
        return None;
    }
    let is_playing = if status.eq_ignore_ascii_case("playing") {
        true
    } else if status.eq_ignore_ascii_case("paused") {
        false
    } else {
        return None;
    };
    let cover_url = (!cover.is_empty()
        && (cover.starts_with("https://") || cover.starts_with("http://")))
    .then(|| cover.to_owned());

    Some(RawMediaSession {
        player_id: player_id.to_owned(),
        source_app: friendly_app_name(
            player_id,
            (!app_raw.is_empty() && app_raw != player_id).then_some(app_raw),
        ),
        title: title.to_owned(),
        artist: artist.to_owned(),
        is_playing,
        cover_url,
        position_secs: pos_secs,
        duration_secs: dur_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_system_media_output_and_ignores_twir() {
        let parsed = parse_tab_session_line(
            "Playing\torg.mpris.MediaPlayer2.spotify\tSpotify\tShadow Moses\tBring Me The Horizon\thttps://i.scdn.co/image/123\t41\t191",
        );
        assert_eq!(
            parsed,
            Some(RawMediaSession {
                player_id: "org.mpris.MediaPlayer2.spotify".to_owned(),
                source_app: "Spotify".to_owned(),
                title: "Shadow Moses".to_owned(),
                artist: "Bring Me The Horizon".to_owned(),
                is_playing: true,
                cover_url: Some("https://i.scdn.co/image/123".to_owned()),
                position_secs: Some(41),
                duration_secs: Some(191),
            })
        );
        assert!(
            parse_tab_session_line("Playing\ttwir_desktop\tTwir Desktop\tTrack\tArtist\t")
                .is_none()
        );
        assert!(
            parse_tab_session_line(
                "Playing\torg.mpris.MediaPlayer2.playerctld\tplayerctld\tTrack\tArtist\t"
            )
            .is_none()
        );
        assert!(parse_tab_session_line("Stopped\tspotify\tSpotify\tTrack\tArtist\t").is_none());
    }

    #[test]
    fn selects_playing_over_paused_and_surfaces_twir_auto_paused_session() {
        let paused_spotify = RawMediaSession {
            player_id: "org.mpris.MediaPlayer2.spotify".to_owned(),
            source_app: "Spotify".to_owned(),
            title: "новогодний вайб".to_owned(),
            artist: "Venza1ka".to_owned(),
            is_playing: false,
            cover_url: None,
            position_secs: Some(41),
            duration_secs: Some(191),
        };

        // Paused session NOT paused by Twir stays hidden.
        assert!(select_display_session(vec![paused_spotify.clone()], &[]).is_none());

        // Paused session paused by Twir is surfaced with `paused_by_twir: true`.
        let tracked = vec!["org.mpris.MediaPlayer2.spotify".to_owned()];
        let shown = select_display_session(vec![paused_spotify.clone()], &tracked);
        assert!(
            shown
                .as_ref()
                .is_some_and(|t| t.paused_by_twir && !t.is_playing)
        );

        // If another player is actively playing, it takes priority.
        let playing_browser = RawMediaSession {
            player_id: "org.mpris.MediaPlayer2.zen".to_owned(),
            source_app: "Zen Browser".to_owned(),
            title: "Stream Lo-Fi".to_owned(),
            artist: "Channel".to_owned(),
            is_playing: true,
            cover_url: None,
            position_secs: None,
            duration_secs: None,
        };
        let active = select_display_session(vec![paused_spotify, playing_browser], &tracked);
        assert_eq!(
            active.as_ref().map(|t| t.source_app.as_str()),
            Some("Zen Browser")
        );
        assert!(
            active
                .as_ref()
                .is_some_and(|t| t.is_playing && !t.paused_by_twir)
        );
    }

    #[test]
    fn friendly_app_names_normalize_mpris_and_windows_aumids() {
        assert_eq!(
            friendly_app_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", None),
            "Spotify"
        );
        assert_eq!(
            friendly_app_name("org.mpris.MediaPlayer2.firefox.instance_1_42", None),
            "Firefox"
        );
        assert_eq!(
            friendly_app_name("Yandex.Music_12345!App", None),
            "Yandex Music"
        );
        assert_eq!(
            friendly_app_name("org.mpris.MediaPlayer2.custom", Some("Cider")),
            "Cider"
        );
    }
}
