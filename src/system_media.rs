//! OS Media Controls integration (Windows SMTC / Linux MPRIS2 / macOS NowPlaying via `souvlaki`)
//! plus local System Media Reader (reads external OS players like Yandex Music, Apple Music,
//! Spotify, YouTube Music, VLC, browsers -> drives Discord RPC & Now Playing).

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

/// External track detected from the OS system media session (MPRIS / SMTC / MediaRemote).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemNowPlayingTrack {
    pub title: String,
    pub artist: String,
    pub source_app: String,
    pub is_playing: bool,
    pub cover_url: Option<String>,
}

/// Background poller that reads whatever external music player is playing on the OS
/// (Yandex Music, Apple Music, Spotify, YouTube Music, VLC, browsers, etc.),
/// automatically ignoring Twir Desktop's own media session.
#[derive(Clone)]
pub struct SystemNowPlayingService {
    enabled_tx: watch::Sender<bool>,
    track_rx: watch::Receiver<Option<SystemNowPlayingTrack>>,
}

impl SystemNowPlayingService {
    pub fn spawn(rt: &tokio::runtime::Handle, initial_enabled: bool) -> Self {
        let (enabled_tx, mut enabled_rx) = watch::channel(initial_enabled);
        let (track_tx, track_rx) = watch::channel(None);

        rt.spawn(async move {
            loop {
                if !*enabled_rx.borrow() {
                    let _ = track_tx.send(None);
                    if enabled_rx.changed().await.is_err() {
                        return;
                    }
                    continue;
                }
                let detected = poll_system_media().await;
                if *track_tx.borrow() != detected {
                    let _ = track_tx.send(detected);
                }
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(3)) => {}
                    res = enabled_rx.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                }
            }
        });

        Self {
            enabled_tx,
            track_rx,
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        let _ = self.enabled_tx.send(enabled);
    }

    pub fn current(&self) -> Option<SystemNowPlayingTrack> {
        self.track_rx.borrow().clone()
    }
}

#[cfg(target_os = "linux")]
async fn poll_system_media() -> Option<SystemNowPlayingTrack> {
    // Prefer `playerctl` when available (standard MPRIS2 CLI on most Linux desktops).
    let out = tokio::process::Command::new("playerctl")
        .args([
            "--ignore-player=twir_desktop,Twir Desktop",
            "metadata",
            "--format",
            "{{status}}\t{{playerName}}\t{{title}}\t{{artist}}\t{{mpris:artUrl}}",
        ])
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    parse_tab_media_line(line.trim())
}

#[cfg(target_os = "macos")]
async fn poll_system_media() -> Option<SystemNowPlayingTrack> {
    let script = r#"
if application "Spotify" is running then
  tell application "Spotify"
    if player state is playing then
      return "Playing" & tab & "Spotify" & tab & (name of current track) & tab & (artist of current track) & tab & (artwork url of current track)
    end if
  end tell
end if
if application "Music" is running then
  tell application "Music"
    if player state is playing then
      return "Playing" & tab & "Apple Music" & tab & (name of current track) & tab & (artist of current track) & tab & ""
    end if
  end tell
end if
return ""
"#;
    let out = tokio::process::Command::new("osascript")
        .args(["-e", script])
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    parse_tab_media_line(line.trim())
}

#[cfg(target_os = "windows")]
async fn poll_system_media() -> Option<SystemNowPlayingTrack> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
$session = $mgr.GetCurrentSession()
if ($null -eq $session) { exit 0 }
$appId = $session.SourceAppUserModelId
if ($appId -match 'twir') { exit 0 }
$pb = $session.GetPlaybackInfo()
if ($pb.PlaybackStatus -ne 'Playing') { exit 0 }
$props = Await ($session.TryGetMediaPropertiesAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties])
if ([string]::IsNullOrWhiteSpace($props.Title)) { exit 0 }
Write-Output ("Playing`t{0}`t{1}`t{2}`t" -f $appId, $props.Title, $props.Artist)
"#;
    let mut cmd = tokio::process::Command::new("powershell");
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", ps_script]);
    let out = tokio::time::timeout(Duration::from_secs(4), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    parse_tab_media_line(line.trim())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
async fn poll_system_media() -> Option<SystemNowPlayingTrack> {
    None
}

fn parse_tab_media_line(line: &str) -> Option<SystemNowPlayingTrack> {
    if line.is_empty() {
        return None;
    }
    let mut parts = line.split('\t');
    let status = parts.next()?.trim();
    let app = parts.next().unwrap_or("System Media").trim();
    let title = parts.next().unwrap_or("").trim();
    let artist = parts.next().unwrap_or("").trim();
    let cover = parts.next().unwrap_or("").trim();

    if title.is_empty() || app.to_lowercase().contains("twir") {
        return None;
    }
    let is_playing = status.eq_ignore_ascii_case("playing");
    if !is_playing {
        return None;
    }
    let cover_url = (!cover.is_empty()
        && (cover.starts_with("https://") || cover.starts_with("http://")))
    .then(|| cover.to_owned());

    Some(SystemNowPlayingTrack {
        title: title.to_owned(),
        artist: artist.to_owned(),
        source_app: app.to_owned(),
        is_playing,
        cover_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_system_media_output_and_ignores_twir() {
        let parsed = parse_tab_media_line(
            "Playing\tspotify\tShadow Moses\tBring Me The Horizon\thttps://i.scdn.co/image/123",
        );
        assert_eq!(
            parsed,
            Some(SystemNowPlayingTrack {
                title: "Shadow Moses".to_owned(),
                artist: "Bring Me The Horizon".to_owned(),
                source_app: "spotify".to_owned(),
                is_playing: true,
                cover_url: Some("https://i.scdn.co/image/123".to_owned()),
            })
        );
        assert!(parse_tab_media_line("Playing\ttwir_desktop\tTrack\tArtist\t").is_none());
        assert!(parse_tab_media_line("Paused\tspotify\tTrack\tArtist\t").is_none());
    }
}
