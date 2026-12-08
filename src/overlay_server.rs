//! Local loopback HTTP server for OBS Browser Source video overlay.
//!
//! Serves a muted, audio-clock-synced MJPEG video stream straight from [`NativeAudioPlayer`]
//! so streamers can display YouTube Song Requests video in OBS while audio plays exclusively
//! through Twir Desktop (zero echo, zero YouTube iframe embed restrictions).

use std::net::SocketAddr;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};

use crate::player::NativeAudioPlayer;

/// Preferred fixed loopback port so OBS Browser Source URLs stay stable across restarts.
pub const DEFAULT_OVERLAY_PORT: u16 = 47_291;

const MAX_REQUEST_BYTES: usize = 4 * 1024;
const STREAM_BOUNDARY: &str = "twirframe";

/// Track & playback snapshot exposed at `GET /state.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct OverlayMetadata {
    pub video_id: Option<String>,
    pub title: String,
    pub requester: String,
    pub duration_seconds: i64,
    pub position_seconds: f64,
    pub is_playing: bool,
    pub has_video: bool,
    pub thumbnail_url: Option<String>,
    pub active_lyric: Option<String>,
    pub next_lyric: Option<String>,
    pub updated_at_ms: i64,
}

/// Handle to the local OBS overlay HTTP server.
#[derive(Clone)]
pub struct OverlayServerHandle {
    addr_rx: watch::Receiver<Option<SocketAddr>>,
    state_tx: watch::Sender<OverlayMetadata>,
    player: NativeAudioPlayer,
}

impl OverlayServerHandle {
    /// Starts the local loopback HTTP server on `127.0.0.1:47291` (falling back to an ephemeral
    /// loopback port if the preferred port is occupied).
    pub fn spawn(rt: &tokio::runtime::Handle, player: NativeAudioPlayer) -> Self {
        let (addr_tx, addr_rx) = watch::channel(None);
        let (state_tx, state_rx) = watch::channel(OverlayMetadata::default());
        let server_player = player.clone();

        rt.spawn(async move {
            let listener = match TcpListener::bind(("127.0.0.1", DEFAULT_OVERLAY_PORT)).await {
                Ok(l) => l,
                Err(_) => match TcpListener::bind(("127.0.0.1", 0)).await {
                    Ok(l) => l,
                    Err(err) => {
                        tracing::error!(error = %err, "failed to bind local OBS overlay server");
                        return;
                    }
                },
            };

            let Ok(addr) = listener.local_addr() else {
                return;
            };
            tracing::info!(%addr, "local OBS video overlay server listening");
            let _ = addr_tx.send(Some(addr));

            loop {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        let player_clone = server_player.clone();
                        let state_clone = state_rx.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(stream, player_clone, state_clone).await;
                        });
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "overlay server accept failed");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        });

        Self {
            addr_rx,
            state_tx,
            player,
        }
    }

    /// Updates the live track metadata served by `/state.json`.
    pub fn update_state(&self, next: OverlayMetadata) {
        self.state_tx.send_if_modified(|current| {
            if *current == next {
                false
            } else {
                *current = next;
                true
            }
        });
    }

    /// Full overlay URL (`video + track info card`) for OBS Browser Source.
    pub fn overlay_url(&self) -> Option<String> {
        self.addr_rx
            .borrow()
            .map(|addr| format!("http://{addr}/overlay"))
    }

    /// Clean frameless video-only URL (`?mode=video`) for OBS Browser Source.
    pub fn video_only_url(&self) -> Option<String> {
        self.addr_rx
            .borrow()
            .map(|addr| format!("http://{addr}/overlay?mode=video"))
    }

    /// Transparent synced-lyrics-only URL (`?mode=lyrics`) for OBS Browser Source.
    pub fn lyrics_only_url(&self) -> Option<String> {
        self.addr_rx
            .borrow()
            .map(|addr| format!("http://{addr}/overlay?mode=lyrics"))
    }

    /// Number of currently connected OBS video stream subscribers.
    pub fn viewer_count(&self) -> usize {
        self.player.overlay_viewer_count()
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    player: NativeAudioPlayer,
    state_rx: watch::Receiver<OverlayMetadata>,
) -> std::io::Result<()> {
    let mut buf = vec![0u8; MAX_REQUEST_BYTES];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "request read timeout"))??;
    if n == 0 {
        return Ok(());
    }

    let head = String::from_utf8_lossy(&buf[..n]);
    let request_line = head.lines().next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/");

    if method == "OPTIONS" {
        return write_response(
            &mut stream,
            "204 No Content",
            "text/plain; charset=utf-8",
            b"",
        )
        .await;
    }

    if method != "GET" && method != "HEAD" {
        return write_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"Method Not Allowed",
        )
        .await;
    }

    match path {
        "/" | "/overlay" => {
            write_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                if method == "HEAD" {
                    b""
                } else {
                    OVERLAY_HTML.as_bytes()
                },
            )
            .await
        }
        "/state.json" => {
            let state = state_rx.borrow().clone();
            let body = serde_json::to_vec(&state).unwrap_or_else(|_| b"{}".to_vec());
            write_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                if method == "HEAD" { &[] } else { &body },
            )
            .await
        }
        "/health" => {
            write_response(
                &mut stream,
                "200 OK",
                "text/plain; charset=utf-8",
                if method == "HEAD" { b"" } else { b"ok" },
            )
            .await
        }
        "/stream.mjpg" => stream_mjpeg(&mut stream, player).await,
        _ => {
            write_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not Found",
            )
            .await
        }
    }
}

async fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store, no-cache, must-revalidate\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

async fn stream_mjpeg(stream: &mut TcpStream, player: NativeAudioPlayer) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: multipart/x-mixed-replace; boundary={STREAM_BOUNDARY}\r\n\
         Cache-Control: no-store, no-cache, must-revalidate\r\n\
         Pragma: no-cache\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Connection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes()).await?;
    stream.flush().await?;

    let mut rx = player.subscribe_overlay_frames();

    if let Some(frame) = player.latest_overlay_jpeg() {
        write_mjpeg_frame(stream, &frame).await?;
    }

    loop {
        match rx.recv().await {
            Ok(frame) => {
                write_mjpeg_frame(stream, &frame).await?;
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
    Ok(())
}

async fn write_mjpeg_frame(stream: &mut TcpStream, jpeg: &[u8]) -> std::io::Result<()> {
    let part_header = format!(
        "--{STREAM_BOUNDARY}\r\n\
         Content-Type: image/jpeg\r\n\
         Content-Length: {}\r\n\r\n",
        jpeg.len()
    );
    stream.write_all(part_header.as_bytes()).await?;
    stream.write_all(jpeg).await?;
    stream.write_all(b"\r\n").await?;
    stream.flush().await
}

const OVERLAY_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>Twir Desktop — OBS Video Overlay</title>
<style>
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html, body {
    width: 100%;
    height: 100%;
    overflow: hidden;
    background: transparent;
    font-family: Inter, "Adwaita Sans", "Segoe UI", -apple-system, BlinkMacSystemFont, sans-serif;
    color: #f4f6fa;
    -webkit-font-smoothing: antialiased;
  }
  .stage {
    position: relative;
    width: 100vw;
    height: 100vh;
    border-radius: 14px;
    overflow: hidden;
    background: #0a0c10;
    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.55);
    opacity: 0;
    transform: translateY(8px) scale(0.985);
    transition: opacity 280ms ease, transform 280ms ease;
  }
  .stage.visible {
    opacity: 1;
    transform: translateY(0) scale(1);
  }
  body.mode-video .stage {
    border-radius: 0;
    box-shadow: none;
  }
  .media {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
  #video {
    object-fit: contain;
    background: #000;
    opacity: 0;
    transition: opacity 220ms ease;
  }
  #video.ready { opacity: 1; }
  .scrim {
    position: absolute;
    inset: 0;
    background: linear-gradient(
      180deg,
      rgba(10, 12, 16, 0.0) 42%,
      rgba(10, 12, 16, 0.72) 78%,
      rgba(10, 12, 16, 0.94) 100%
    );
    pointer-events: none;
  }
  .hud {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    padding: 18px 20px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  body.mode-video .scrim,
  body.mode-video .hud {
    display: none;
  }
  .meta {
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    gap: 14px;
  }
  .titles {
    min-width: 0;
    flex: 1;
  }
  .title {
    font-size: 18px;
    font-weight: 650;
    line-height: 1.25;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    text-shadow: 0 2px 10px rgba(0, 0, 0, 0.7);
  }
  .requester {
    margin-top: 3px;
    font-size: 13px;
    color: rgba(244, 246, 250, 0.76);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .time {
    font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, monospace;
    font-size: 12px;
    color: rgba(244, 246, 250, 0.78);
    flex-shrink: 0;
  }
  .bar {
    width: 100%;
    height: 4px;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.18);
    overflow: hidden;
  }
  .bar-fill {
    height: 100%;
    width: 0%;
    border-radius: 999px;
    background: linear-gradient(90deg, #1f84fc, #844bff);
    transition: width 120ms linear;
  }
  .mode-lyrics .stage { display: none; }
  .lyrics-stage {
    display: none;
    width: 100vw;
    height: 100vh;
    padding: 24px 36px;
    flex-direction: column;
    justify-content: center;
    gap: 12px;
    opacity: 0;
    transition: opacity 0.25s ease;
  }
  .mode-lyrics .lyrics-stage { display: flex; }
  .lyrics-stage.visible { opacity: 1; }
  .lyric-active {
    font-size: 38px;
    font-weight: 800;
    line-height: 1.22;
    color: #ffffff;
    text-shadow: 0 3px 18px rgba(0, 0, 0, 0.85), 0 1px 3px rgba(0, 0, 0, 0.9);
    transition: opacity 0.32s cubic-bezier(0.22, 1, 0.36, 1), transform 0.36s cubic-bezier(0.22, 1, 0.36, 1);
  }
  .lyric-active.entering {
    opacity: 0;
    transform: translateY(14px);
  }
  .lyric-next {
    font-size: 24px;
    font-weight: 600;
    line-height: 1.3;
    color: rgba(255, 255, 255, 0.45);
    text-shadow: 0 2px 12px rgba(0, 0, 0, 0.75);
    transition: opacity 0.32s ease, transform 0.36s cubic-bezier(0.22, 1, 0.36, 1);
  }
</style>
</head>
<body>
  <div id="lyricsStage" class="lyrics-stage">
    <div id="lyricActive" class="lyric-active"></div>
    <div id="lyricNext" class="lyric-next"></div>
  </div>
  <div id="stage" class="stage">
    <img id="thumb" class="media" alt="" />
    <img id="video" class="media" alt="" />
    <div class="scrim"></div>
    <div class="hud">
      <div class="meta">
        <div class="titles">
          <div id="title" class="title"></div>
          <div id="requester" class="requester"></div>
        </div>
        <div id="time" class="time"></div>
      </div>
      <div class="bar"><div id="barFill" class="bar-fill"></div></div>
    </div>
  </div>
<script>
  const params = new URLSearchParams(location.search);
  const mode = params.get('mode') || 'full';
  if (mode === 'video') {
    document.body.classList.add('mode-video');
  } else if (mode === 'lyrics') {
    document.body.classList.add('mode-lyrics');
  }
  const hidePaused = params.get('hide_paused') !== '0';

  const stage = document.getElementById('stage');
  const lyricsStage = document.getElementById('lyricsStage');
  const lyricActiveEl = document.getElementById('lyricActive');
  const lyricNextEl = document.getElementById('lyricNext');
  const thumb = document.getElementById('thumb');
  const video = document.getElementById('video');
  const titleEl = document.getElementById('title');
  const reqEl = document.getElementById('requester');
  const timeEl = document.getElementById('time');
  const barFill = document.getElementById('barFill');

  let state = null;
  let lastSyncMs = performance.now();
  let streamConnected = false;

  function fmt(sec) {
    const s = Math.max(0, Math.floor(sec || 0));
    const m = Math.floor(s / 60);
    const r = s % 60;
    return `${m}:${String(r).padStart(2, '0')}`;
  }

  function connectStream() {
    if (mode === 'lyrics' || streamConnected) return;
    streamConnected = true;
    video.src = `/stream.mjpg?ts=${Date.now()}`;
  }

  video.addEventListener('load', () => {
    video.classList.add('ready');
  });
  video.addEventListener('error', () => {
    video.classList.remove('ready');
    streamConnected = false;
    setTimeout(connectStream, 1500);
  });

  async function poll() {
    try {
      const res = await fetch('/state.json', { cache: 'no-store' });
      if (res.ok) {
        const next = await res.json();
        const prevVid = state?.video_id;
        state = next;
        lastSyncMs = performance.now();
        if (next.video_id) {
          if (next.thumbnail_url && thumb.src !== next.thumbnail_url) {
            thumb.src = next.thumbnail_url;
          }
          titleEl.textContent = next.title || '';
          reqEl.textContent = next.requester ? `Requested by ${next.requester}` : '';
          const nextActiveText = next.active_lyric || '';
          if (lyricActiveEl.textContent !== nextActiveText) {
            lyricActiveEl.classList.add('entering');
            lyricActiveEl.textContent = nextActiveText;
            void lyricActiveEl.offsetWidth;
            requestAnimationFrame(() => lyricActiveEl.classList.remove('entering'));
          }
          lyricNextEl.textContent = next.next_lyric || '';
          if (mode !== 'lyrics') {
            if (next.has_video) {
              if (!streamConnected || prevVid !== next.video_id) {
                streamConnected = false;
                connectStream();
              }
            } else {
              video.classList.remove('ready');
            }
          }
          const show = hidePaused ? next.is_playing : true;
          stage.classList.toggle('visible', show);
          lyricsStage.classList.toggle('visible', show && Boolean(next.active_lyric || next.next_lyric));
        } else {
          stage.classList.remove('visible');
          lyricsStage.classList.remove('visible');
          video.classList.remove('ready');
        }
      }
    } catch (_) {}
    setTimeout(poll, mode === 'lyrics' ? 250 : 500);
  }

  function tick() {
    if (state && state.video_id) {
      const elapsed = state.is_playing ? (performance.now() - lastSyncMs) / 1000 : 0;
      const dur = state.duration_seconds || 0;
      const pos = dur > 0 ? Math.min(dur, (state.position_seconds || 0) + elapsed) : (state.position_seconds || 0) + elapsed;
      timeEl.textContent = dur > 0 ? `${fmt(pos)} / ${fmt(dur)}` : fmt(pos);
      barFill.style.width = dur > 0 ? `${Math.min(100, (pos / dur) * 100).toFixed(2)}%` : '0%';
    }
    requestAnimationFrame(tick);
  }

  connectStream();
  poll();
  requestAnimationFrame(tick);
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn overlay_server_serves_html_and_live_state_json() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let (player, _events) = NativeAudioPlayer::spawn(
            &tokio::runtime::Handle::current(),
            dir.path().join("bin"),
            dir.path().join("cache"),
            dir.path().join("youtube-cookies.txt"),
            std::sync::Arc::new(crate::ducking::DuckingState::new()),
            50,
            false,
            false,
            None,
            String::new(),
            String::new(),
        );

        let handle = OverlayServerHandle::spawn(&tokio::runtime::Handle::current(), player);
        let url = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(url) = handle.overlay_url() {
                    return url;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;

        handle.update_state(OverlayMetadata {
            video_id: Some("dQw4w9WgXcQ".to_owned()),
            title: "Test Track".to_owned(),
            requester: "Tester".to_owned(),
            duration_seconds: 212,
            position_seconds: 15.5,
            is_playing: true,
            has_video: true,
            thumbnail_url: Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg".to_owned()),
            active_lyric: Some("Never gonna give you up".to_owned()),
            next_lyric: Some("Never gonna let you down".to_owned()),
            updated_at_ms: 1_700_000_000_000,
        });

        let client = reqwest::Client::new();
        let html = client.get(&url).send().await?.text().await?;
        assert!(html.contains("/stream.mjpg"));
        assert!(html.contains("/state.json"));
        assert!(html.contains("mode-lyrics"));

        let state_url = url.replace("/overlay", "/state.json");
        let state: serde_json::Value = client.get(&state_url).send().await?.json().await?;
        assert_eq!(state["video_id"], "dQw4w9WgXcQ");
        assert_eq!(state["title"], "Test Track");
        assert_eq!(state["requester"], "Tester");
        assert_eq!(state["is_playing"], true);
        assert_eq!(state["active_lyric"], "Never gonna give you up");
        assert_eq!(state["next_lyric"], "Never gonna let you down");
        Ok(())
    }
}
