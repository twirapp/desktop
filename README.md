<p align="center">
  <img src=".github/assets/hero.png" alt="Twir Desktop — native song requests, synced lyrics, and rich presence" width="100%" />
</p>

<p align="center">
  <a href="https://github.com/twirapp/desktop/releases/latest"><img src="https://img.shields.io/github/v/release/twirapp/desktop?style=flat-square&color=2f6feb&label=release" alt="Latest release" /></a>
  <a href="https://github.com/twirapp/desktop/actions/workflows/ci.yml"><img src="https://github.com/twirapp/desktop/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI" /></a>
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-2f6feb?style=flat-square" alt="Platforms" />
  <img src="https://img.shields.io/badge/rust-1.100.1-dea584?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.100.1" />
  <img src="https://img.shields.io/badge/UI-GPUI-844bff?style=flat-square" alt="GPUI" />
</p>

<p align="center">
  <b>Native GPUI desktop companion for <a href="https://twir.app">Twir</a></b><br/>
  Song Requests player, synced Cinema Lyrics, OBS overlays, global hotkeys, and Discord Rich Presence.<br/>
  <sub>No Chromium. No WebView. Just Rust, GPUI, and the GPU.</sub>
</p>

<p align="center">
  <a href="#download">Download</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#features">Features</a> ·
  <a href="#development">Development</a> ·
  <a href="#architecture">Architecture</a>
</p>

## Download

Latest release, notes, and checksums: **[GitHub Releases](https://github.com/twirapp/desktop/releases/latest)**.

| Platform | Package | Direct download (always latest) |
| --- | --- | --- |
| **Windows (x64)** | Installer | [TwirDesktop-win-x64-Setup.exe](https://github.com/twirapp/desktop/releases/latest/download/TwirDesktop-win-x64-Setup.exe) |
| **macOS (Apple Silicon)** | Installer | [TwirDesktop-osx-arm64-Setup.pkg](https://github.com/twirapp/desktop/releases/latest/download/TwirDesktop-osx-arm64-Setup.pkg) |
| **Linux (x64)** | AppImage | [TwirDesktop-linux-x64.AppImage](https://github.com/twirapp/desktop/releases/latest/download/TwirDesktop-linux-x64.AppImage) |

Verify every download against [`SHA256SUMS`](https://github.com/twirapp/desktop/releases/latest/download/SHA256SUMS). Updates are delivered automatically through the built-in [Velopack](https://velopack.io/) updater with delta patches.

## Screenshots

### Song Requests playback

The pinned Broadcast Stage with 16:9 artwork/video, adaptive cover tint, synced mini-lyrics, customizable Quick Controls, viewer queue with drag-and-drop reorder, and the persistent player dock — all native.

[![Song Requests playback](.github/assets/screenshots/player.png)](.github/assets/screenshots/player.png)

### Cinema Lyrics

Synced lyrics from [LRCLIB](https://lrclib.net/) over ambient artwork, with a slide-out **Up Next** drawer and offset controls.

[![Cinema Lyrics](.github/assets/screenshots/cinema.png)](.github/assets/screenshots/cinema.png)

### Fallback playlist

A native queue that keeps the stream alive when viewer requests run dry. Add YouTube videos, playlists, or search results right from the app.

[![Fallback playlist](.github/assets/screenshots/playlist.png)](.github/assets/screenshots/playlist.png)

### Song Requests rules

The full Twir Song Requests rules — limits, permissions, deny lists, chat messages, and OBS overlay — autosaved through `GET/PUT /api/v1/song-requests/settings`.

[![Song Requests rules](.github/assets/screenshots/settings.png)](.github/assets/screenshots/settings.png)

### Unified settings & global hotkeys

Searchable settings modal with instant autosave across YouTube cookies, audio & microphone auto-ducking, Quick Actions, global hotkeys, OBS/Discord, and updates.

[![Global hotkeys](.github/assets/screenshots/hotkeys.png)](.github/assets/screenshots/hotkeys.png)

### Stream & OBS controls

One-click stream toggles, volume presets, Be Right Back (BRB) overlay countdown, floating Mini-Player, and a direct OBS WebSocket v5 bridge.

[![Stream & OBS controls](.github/assets/screenshots/stream.png)](.github/assets/screenshots/stream.png)

## Features

| Feature | What it does |
| --- | --- |
| 🎵 **Native Song Requests player** | Plays YouTube requests and the fallback playlist natively in Rust (InnerTube + QuickJS signature solver → Symphonia/Opus/rodio + OpenH264). Zero `yt-dlp`, zero `FFmpeg`, no iframe, no browser engine, no echo. |
| 🎤 **Cinema Lyrics & mini-lyrics** | Live synced lyrics from LRCLIB with ambient artwork, inline 3-line mini-lyrics, offset nudging, fullscreen cinema mode, and a slide-out queue drawer. |
| 🎙️ **Audio routing, loudness & auto-ducking** | Pick any audio output device or virtual cable, normalize tracks to `-14 LUFS`, smoothly duck music while speaking into your microphone, and auto-pause/resume external media players (Spotify, browsers, etc.). |
| 🖥️ **OBS overlays & WebSocket v5** | Three transparent Browser Source modes served from `127.0.0.1:47291` (video + card, frameless video, synced lyrics) plus direct OBS WebSocket v5 scene & audio controls. Audio always stays in the desktop app, so OBS never echoes. |
| ⌨️ **Global hotkeys & Quick Controls** | Play/pause, skip, volume, mute, and toggle requests from any app — media keys or custom chords — alongside customizable Quick Controls and a pop-out Mini-Player. |
| 🟣 **Discord Rich Presence** | Local Discord IPC with `Listening` activity, cover art, live progress, and a track link. Works with desktop playback, system media (MPRIS / SMTC), and Twir Now Playing. |
| 📥 **Fallback playlist** | An automatic YouTube queue with shuffle, search, import, drag-and-drop reorder, and per-track controls when the viewer queue is empty. |
| ⚙️ **Full Song Requests editor** | Every switch, limit, deny list, and chat translation from the Twir dashboard, autosaved in both directions. |
| 🔐 **Twir OAuth 2.0 (PKCE S256)** | Public native client sign-in through the system browser and a loopback `127.0.0.1` callback, with atomic refresh-token rotation. |
| 🍪 **Native browser cookies support** | Reads signed-in YouTube cookies directly from Firefox, Zen, Chrome, Brave, Edge, or Helium via OS keyring, or from an imported `cookies.txt` / `Cookie:` header. |
| 🚀 **Velopack auto-updates** | Delta updates pulled straight from GitHub Releases — Windows, macOS, and Linux — with multi-version "What's New" notes and system tray support. |

### Why native?

Twir Desktop is built with [GPUI](https://www.gpui.rs/), the GPU-accelerated Rust UI framework behind Zed. The entire interface is drawn directly by the GPU: there is no Chromium, no Electron, and no WebView anywhere in the stack. Playback, lyrics, overlays, hotkeys, and Discord presence are all native Rust.

## Development

### Prerequisites

- **Rust 1.100.1** — pinned by [`rust-toolchain.toml`](rust-toolchain.toml)
- **Zero external runtime media binaries** — audio, H.264 video, and YouTube resolution run natively in Rust
- **Linux build libraries**:

  ```bash
  sudo apt-get install -y --no-install-recommends \
    pkg-config libasound2-dev libwayland-dev libx11-dev libx11-xcb-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libxcb-render0-dev \
    libxcb-shape0-dev libxcb-xfixes0-dev libfontconfig1-dev libssl-dev
  ```

### 1. Create a Twir Public OAuth application

1. Open **Twir Dashboard → Applications** at <https://twir.app/dashboard/applications>.
2. Create a **Public** OAuth application (no client secret).
3. Add the redirect URI:

   ```
   http://127.0.0.1/callback
   ```

   Twir allows any ephemeral loopback port for a registered `127.0.0.1` callback.
4. Copy the **Client ID** — you will paste it into the sign-in screen or set `TWIR_OAUTH_CLIENT_ID`.

### 2. Create a Discord application (optional)

1. Open the [Discord Developer Portal](https://discord.com/developers/applications) and create an app named **Twir** (or your preferred display name).
2. Copy the **Application ID** and set `TWIR_DISCORD_APP_ID`.

### 3. Configure `.env`

`build.rs` bakes these values into the binary at compile time, so official builds ship pre-configured:

```bash
cp .env.example .env
```

| Variable | Description |
| --- | --- |
| `TWIR_ORIGIN` | Twir origin, default `https://twir.app` |
| `TWIR_OAUTH_CLIENT_ID` | Public OAuth Client ID |
| `TWIR_DISCORD_APP_ID` | Discord Application ID for Rich Presence |
| `TWIR_UPDATE_URL` | Optional Velopack update feed override (defaults to GitHub Releases) |

### 4. Run

```bash
cargo run
```

Useful for debugging:

```bash
RUST_LOG=twir_desktop=debug cargo run
```

### Checks

The same checks run in CI:

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Architecture

```mermaid
flowchart LR
  subgraph Desktop["Twir Desktop · Rust + GPUI"]
    UI["GPUI interface"]
    API["Twir REST client"]
    PLAYER["Native media engine"]
    OVERLAY["OBS overlay server"]
    RPC["Discord IPC"]
    HOTKEYS["Global hotkeys"]
  end

  TWIR["Twir API · twir.app"]
  YT["YouTube · Native InnerTube"]
  LRCLIB["LRCLIB lyrics"]
  DISCORD["Discord"]
  OBS["OBS Studio (Overlay + WS v5)"]

  UI <--> API
  API <-->|"OAuth 2.0 PKCE"| TWIR
  UI --> PLAYER
  PLAYER -->|"audio + H.264 video"| YT
  UI -->|"synced lyrics"| LRCLIB
  UI --> OVERLAY
  OVERLAY -->|"HTTP · 127.0.0.1:47291"| OBS
  UI --> RPC
  RPC -->|"local IPC"| DISCORD
  UI --> HOTKEYS
```

| Module | Responsibility |
| --- | --- |
| `src/ui` | GPUI screens, Broadcast Stage, Mini-Player, Quick Actions popup, and unified Settings Modal |
| `src/twir_api.rs` | Typed REST client for `/api/v1/*` with serialized token refresh |
| `src/oauth.rs` | OAuth 2.0 PKCE (S256), loopback callback, refresh-token rotation |
| `src/player.rs` | Native audio/video player, buffered PCM audio, loudness normalization, prefetch cache, output devices |
| `src/innertube.rs`, `src/ejs.rs`, `src/stream.rs`, `src/video.rs` | Native YouTube InnerTube resolver, QuickJS signature cipher solver, HTTP range reader, OpenH264 decoder |
| `src/cookies.rs` | Native browser cookie extraction (Firefox/Zen SQLite + Chromium OS keyring) and `cookies.txt` import |
| `src/ducking.rs`, `src/system_media.rs` | Microphone auto-ducking and OS media controls / external player auto-pause (MPRIS / SMTC) |
| `src/obs_ws.rs`, `src/overlay_server.rs` | OBS WebSocket v5 bridge and loopback MJPEG/SSE overlay server |
| `src/lyrics.rs` | LRCLIB search, synced-line parsing, and caching |
| `src/discord_rpc.rs` | Discord Rich Presence over local IPC |
| `src/hotkeys.rs`, `src/tray.rs` | Global hotkey registration and cross-platform system tray |
| `src/updater.rs` | Velopack bootstrap, update checks, and delta updates |
| `src/config.rs`, `src/history.rs` | Atomic config, OAuth token, and track history storage |

### OBS overlay URLs

The local overlay server listens on `127.0.0.1:47291` by default:

| Mode | URL |
| --- | --- |
| Video + track card | `http://127.0.0.1:47291/overlay` |
| Frameless video | `http://127.0.0.1:47291/overlay?mode=video` |
| Synced lyrics only | `http://127.0.0.1:47291/overlay?mode=lyrics` |

Add the URL as an **OBS Browser Source** (640×360 for the 16:9 card). Audio stays in Twir Desktop, so OBS never echoes.

### Default hotkeys

| Action | Default binding |
| --- | --- |
| Play / pause | `Ctrl+Shift+Space` |
| Skip track | `Ctrl+Shift+Right` |
| Volume up / down | `Ctrl+Shift+Up` / `Ctrl+Shift+Down` |
| Mute / unmute | `Ctrl+Shift+M` |
| Toggle Song Requests | `Ctrl+Shift+R` |

> [!NOTE]
> On Linux, global hotkey grabs require an X11 or XWayland session. Native Wayland windows depend on compositor keybind forwarding.

## Packaging & Releasing

Releases are built and published automatically by [`.github/workflows/release.yml`](.github/workflows/release.yml) on `vX.Y.Z` tag pushes, with per-architecture Velopack feeds, delta patches, `SHA256SUMS`, and generated release notes.

To package locally for the current OS:

```bash
dotnet tool install --global vpk --version 1.3.39-g8d2844f
./scripts/pack-velopack.sh
```

## Credits

Built with [GPUI](https://www.gpui.rs/). Native media playback by [Symphonia](https://github.com/pdeljanov/Symphonia), [rodio](https://github.com/RustAudio/rodio), and [OpenH264](https://www.openh264.org/). Lyrics from [LRCLIB](https://lrclib.net/). Updates by [Velopack](https://velopack.io/).

<p align="center">
  <sub>Made for the <a href="https://twir.app">Twir</a> community · <a href="https://github.com/twirapp/desktop">github.com/twirapp/desktop</a></sub>
</p>
