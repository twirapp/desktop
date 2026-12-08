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

The now-playing stage, viewer queue, global controls, and the persistent player dock — all native.

[![Song Requests playback](.github/assets/screenshots/player.png)](.github/assets/screenshots/player.png)

### Cinema Lyrics

Synced lyrics from [LRCLIB](https://lrclib.net/) over ambient artwork, with a slide-out **Up Next** drawer and offset controls.

[![Cinema Lyrics](.github/assets/screenshots/cinema.png)](.github/assets/screenshots/cinema.png)

### Fallback playlist

A native queue that keeps the stream alive when viewer requests run dry. Add YouTube videos, playlists, or search results right from the app.

[![Fallback playlist](.github/assets/screenshots/playlist.png)](.github/assets/screenshots/playlist.png)

### Song Requests settings

The full Twir Song Requests settings — limits, permissions, deny lists, chat messages, and OBS overlay — synced through `GET/PUT /api/v1/song-requests/settings`.

[![Song Requests settings](.github/assets/screenshots/settings.png)](.github/assets/screenshots/settings.png)

### Global hotkeys

Control playback from anywhere. Bind media keys or any `Ctrl`/`Shift`/`Alt`/`Super` combination per action.

[![Global hotkeys](.github/assets/screenshots/hotkeys.png)](.github/assets/screenshots/hotkeys.png)

## Features

| Feature | What it does |
| --- | --- |
| 🎵 **Native Song Requests player** | Plays YouTube requests and the fallback playlist through `yt-dlp` → `FFmpeg` → `rodio`/`Symphonia`. No iframe, no browser engine, no echo. |
| 🎤 **Cinema Lyrics** | Live synced lyrics from LRCLIB with ambient artwork, offset nudging, a fullscreen cinema mode, and a slide-out queue drawer. |
| 🖥️ **OBS overlays** | Three transparent Browser Source modes served from `127.0.0.1:47291`: video + track card, frameless video, and synced lyrics. Audio always stays in the desktop app, so OBS never echoes. |
| ⌨️ **Global hotkeys** | Play/pause, skip, volume, mute, and toggle requests from any app — media keys or custom chords. |
| 🟣 **Discord Rich Presence** | Local Discord IPC with `Listening` activity, cover art, live progress, and a track link. Works with desktop playback, the web dashboard, the OBS overlay, and Twir Now Playing (Spotify, Last.fm, VK, Trula). |
| 📥 **Fallback playlist** | An automatic YouTube queue with shuffle, search, import, and per-track controls when the viewer queue is empty. |
| ⚙️ **Full Song Requests editor** | Every switch, limit, deny list, and chat translation from the Twir dashboard, synced in both directions. |
| 🔐 **Twir OAuth 2.0 (PKCE S256)** | Public native client sign-in through the system browser and a loopback `127.0.0.1` callback, with atomic refresh-token rotation. |
| 🍪 **YouTube cookies support** | Import a `cookies.txt`, paste a `Cookie:` header, or use cookies from your browser to fix bot-check and age-restricted playback errors. |
| 🚀 **Velopack auto-updates** | Delta updates pulled straight from GitHub Releases — Windows, macOS, and Linux. |

### Why native?

Twir Desktop is built with [GPUI](https://www.gpui.rs/), the GPU-accelerated Rust UI framework behind Zed. The entire interface is drawn directly by the GPU: there is no Chromium, no Electron, and no WebView anywhere in the stack. Playback, lyrics, overlays, hotkeys, and Discord presence are all native Rust.

## Development

### Prerequisites

- **Rust 1.100.1** — pinned by [`rust-toolchain.toml`](rust-toolchain.toml)
- **Runtime media tools** — `yt-dlp` and `ffmpeg` in `PATH` for local playback
  (release builds bundle both; the Settings screen can also install/update `yt-dlp` for dev builds)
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
  YT["YouTube · yt-dlp + FFmpeg"]
  LRCLIB["LRCLIB lyrics"]
  DISCORD["Discord"]
  OBS["OBS Browser Source"]

  UI <--> API
  API <-->|"OAuth 2.0 PKCE"| TWIR
  UI --> PLAYER
  PLAYER -->|"audio + video"| YT
  UI -->|"synced lyrics"| LRCLIB
  UI --> OVERLAY
  OVERLAY -->|"HTTP · 127.0.0.1:47291"| OBS
  UI --> RPC
  RPC -->|"local IPC"| DISCORD
  UI --> HOTKEYS
```

| Module | Responsibility |
| --- | --- |
| `src/ui` | GPUI screens, components, and the 1:1 Twir Dashboard Beta design tokens |
| `src/twir_api.rs` | Typed REST client for `/api/v1/*` with serialized token refresh |
| `src/oauth.rs` | OAuth 2.0 PKCE (S256), loopback callback, refresh-token rotation |
| `src/player.rs` | `yt-dlp` process streaming, FFmpeg video, buffered PCM audio, prefetch cache, output devices |
| `src/overlay_server.rs` | Loopback MJPEG stream, overlay HTML, `state.json`, and SSE updates |
| `src/lyrics.rs` | LRCLIB search, synced-line parsing, and caching |
| `src/discord_rpc.rs` | Discord Rich Presence over local IPC |
| `src/hotkeys.rs` | Global hotkey registration and validation |
| `src/updater.rs` | Velopack bootstrap, update checks, and delta updates |
| `src/config.rs` | Atomic config and OAuth token storage |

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

Built with [GPUI](https://www.gpui.rs/). Playback by [yt-dlp](https://github.com/yt-dlp/yt-dlp), [FFmpeg](https://ffmpeg.org/), and [rodio](https://github.com/RustAudio/rodio). Lyrics from [LRCLIB](https://lrclib.net/). Updates by [Velopack](https://velopack.io/).

<p align="center">
  <sub>Made for the <a href="https://twir.app">Twir</a> community · <a href="https://github.com/twirapp/desktop">github.com/twirapp/desktop</a></sub>
</p>
