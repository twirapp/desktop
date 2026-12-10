//! Native cross-platform YouTube audio + video player without WebView.
//!
//! - Uses a non-blocking [`BufferedPcmSource`] so the real-time audio callback never stalls
//!   on network/disk I/O (eliminating ALSA/PipeWire/WASAPI buffer underruns) and closes the
//!   audio output sink cleanly while idle.
//! - When `ffmpeg` is available and video is enabled, streams `yt-dlp` into `ffmpeg` to decode
//!   48 kHz stereo PCM audio + 480×270 24fps BGRA GPU frames synced to the audio sample clock.
//! - Falls back gracefully to audio-only `yt-dlp` + Symphonia decoding when `ffmpeg` is absent.

use std::collections::HashMap;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use gpui_kit::RenderImage;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, Frame, RgbaImage};
use rodio::cpal::traits::{DeviceTrait as _, HostTrait as _};
use rodio::{Decoder, DeviceSinkBuilder, Player, Source};
use smallvec::SmallVec;
use stream_download::process::{ProcessStream, ProcessStreamParams, YtDlpCommand};
use stream_download::storage::temp::TempStorageProvider;
use stream_download::{Settings as StreamSettings, StreamDownload};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, watch};

use crate::ducking::DuckingState;

const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u16 = 2;
/// Stereo f32 samples per buffered chunk (2048 stereo frames ≈ 42.6 ms).
const PCM_CHUNK_SAMPLES: usize = 4_096;
/// Pre-decoded PCM chunks buffered ahead of the audio callback (~2.7 seconds).
const PCM_QUEUE_CAPACITY: usize = 64;
const AUDIO_POLL_INTERVAL: Duration = Duration::from_millis(120);

pub const VIDEO_WIDTH: u32 = 640;
pub const VIDEO_HEIGHT: u32 = 360;
const VIDEO_FPS: f64 = 24.0;
const VIDEO_FRAME_BYTES: usize = (VIDEO_WIDTH as usize) * (VIDEO_HEIGHT as usize) * 4;
const OVERLAY_JPEG_QUALITY: u8 = 82;
const MAX_CACHED_TRACKS: usize = 15;
const PREFETCH_VIDEO_COOLDOWN: Duration = Duration::from_secs(15 * 60);
const PREFETCH_GLOBAL_COOLDOWN: Duration = Duration::from_secs(15 * 60);
const PREFETCH_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackStatus {
    Idle,
    Loading(String),
    Playing,
    Paused,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct PlayerSnapshot {
    pub video_id: Option<String>,
    pub status: PlaybackStatus,
    pub position_secs: f64,
    pub volume: u8,
    pub ytdlp_path: Option<PathBuf>,
    pub ffmpeg_path: Option<PathBuf>,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            video_id: None,
            status: PlaybackStatus::Idle,
            position_secs: 0.0,
            volume: 50,
            ytdlp_path: None,
            ffmpeg_path: None,
        }
    }
}

/// Sentinel value for `youtube_cookies_browser` indicating the user pasted/saved `cookies.txt`.
pub const COOKIES_SOURCE_FILE: &str = "file";

/// Supported browser options for `yt-dlp --cookies-from-browser`.
pub const YOUTUBE_COOKIE_BROWSERS: &[(&str, &str)] = &[
    ("", "Off"),
    ("chrome", "Chrome"),
    ("firefox", "Firefox"),
    ("brave", "Brave"),
    ("edge", "Edge"),
    ("chromium", "Chromium"),
    ("vivaldi", "Vivaldi"),
    ("opera", "Opera"),
    ("safari", "Safari"),
];

/// High-level cause of a media playback failure so the UI can decide how to recover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackFailureKind {
    /// YouTube refused anonymous extraction ("Sign in to confirm you're not a bot").
    YouTubeBotCheck,
    /// YouTube rate-limited the current IP/session (HTTP 429 / "rate-limited by YouTube").
    YouTubeRateLimited,
    /// Video is unavailable, private, geo-blocked, or age-restricted.
    VideoUnavailable,
    /// Any other yt-dlp, ffmpeg, network, or audio-device failure.
    Other,
}

/// Asynchronous events emitted by the native media engine.
#[derive(Debug, Clone)]
pub enum PlayerEvent {
    TrackFinished {
        video_id: String,
    },
    TrackFailed {
        video_id: String,
        kind: PlaybackFailureKind,
        reason: String,
    },
}

#[derive(Debug)]
struct PipelineError {
    kind: PlaybackFailureKind,
    message: String,
}

impl PipelineError {
    fn other(message: impl Into<String>) -> Self {
        Self {
            kind: PlaybackFailureKind::Other,
            message: message.into(),
        }
    }
}

impl From<anyhow::Error> for PipelineError {
    fn from(err: anyhow::Error) -> Self {
        let (kind, message) = classify_playback_failure("", "", &err.to_string());
        Self { kind, message }
    }
}

impl From<std::io::Error> for PipelineError {
    fn from(err: std::io::Error) -> Self {
        Self::other(err.to_string())
    }
}

/// Returns `true` when `yt-dlp` output indicates a YouTube session/IP rate-limit.
pub(crate) fn is_rate_limit_error(stderr: &str) -> bool {
    let lower = stderr.to_lowercase();
    lower.contains("rate-limited")
        || lower.contains("rate limited")
        || lower.contains("too many requests")
        || lower.contains("http error 429")
}

/// Returns `true` when a prefetch error affects all YouTube requests (rate-limit or bot/cookie
/// failure) and should pause background prefetching globally rather than only for one video.
fn is_global_prefetch_backoff_error(stderr: &str) -> bool {
    if is_rate_limit_error(stderr) {
        return true;
    }
    matches!(
        classify_playback_failure(stderr, "", "").0,
        PlaybackFailureKind::YouTubeBotCheck | PlaybackFailureKind::YouTubeRateLimited
    )
}

/// Classifies `yt-dlp` / `ffmpeg` error text into a structured failure kind and concise message.
pub(crate) fn classify_playback_failure(
    ytdlp_stderr: &str,
    ffmpeg_stderr: &str,
    fallback: &str,
) -> (PlaybackFailureKind, String) {
    let combined = format!("{ytdlp_stderr}\n{fallback}").to_lowercase();
    if is_rate_limit_error(&combined) {
        return (
            PlaybackFailureKind::YouTubeRateLimited,
            "YouTube rate-limited this session — wait a bit or change cookies/network".to_owned(),
        );
    }
    if combined.contains("confirm you") && combined.contains("not a bot") {
        return (
            PlaybackFailureKind::YouTubeBotCheck,
            "YouTube requested sign-in (bot check)".to_owned(),
        );
    }
    if combined.contains("could not copy") && combined.contains("cookie")
        || combined.contains("failed to decrypt") && combined.contains("cookie")
        || combined.contains("could not find") && combined.contains("cookies database")
    {
        let line = first_error_line(ytdlp_stderr).unwrap_or("Could not read browser cookies");
        return (PlaybackFailureKind::YouTubeBotCheck, line.to_owned());
    }
    if combined.contains("video unavailable")
        || combined.contains("private video")
        || combined.contains("has been removed")
        || combined.contains("members-only")
        || combined.contains("confirm your age")
        || combined.contains("not made this video available in your country")
        || combined.contains("this video is not available")
    {
        let line = first_error_line(ytdlp_stderr).unwrap_or("Video is unavailable on YouTube");
        return (PlaybackFailureKind::VideoUnavailable, line.to_owned());
    }
    let detail = first_error_line(ytdlp_stderr)
        .or_else(|| first_error_line(ffmpeg_stderr))
        .unwrap_or_else(|| {
            let trimmed = fallback.trim();
            if trimmed.is_empty() {
                "Media stream failed"
            } else {
                trimmed
            }
        });
    (PlaybackFailureKind::Other, detail.to_owned())
}

fn first_error_line(stderr: &str) -> Option<&str> {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.strip_prefix("ERROR:").map(str::trim).unwrap_or(line))
}

/// Shared sample-accurate audio clock used to pace video frames in lockstep with audio.
struct PlaybackClock {
    base_ms: AtomicU64,
    played_frames: AtomicU64,
    started: AtomicBool,
    paused: AtomicBool,
    cancelled: AtomicBool,
}

impl PlaybackClock {
    fn new(start_position_secs: f64) -> Self {
        Self {
            base_ms: AtomicU64::new((start_position_secs.max(0.0) * 1000.0) as u64),
            played_frames: AtomicU64::new(0),
            started: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }

    fn position_secs(&self) -> f64 {
        let base = self.base_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let played =
            self.played_frames.load(Ordering::Relaxed) as f64 / f64::from(AUDIO_SAMPLE_RATE);
        base + played
    }

    fn is_started(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// Non-blocking PCM `Source` fed by a background decoder thread.
///
/// Never blocks inside the real-time OS audio callback: outputs silence while buffering
/// and ends cleanly once the producer closes the channel.
struct BufferedPcmSource {
    rx: std_mpsc::Receiver<Vec<f32>>,
    current: Vec<f32>,
    index: usize,
    sample_rate: u32,
    channels: u16,
    clock: Arc<PlaybackClock>,
    ducking: Arc<DuckingState>,
    frame_sample_counter: u16,
}

impl BufferedPcmSource {
    fn new(
        rx: std_mpsc::Receiver<Vec<f32>>,
        sample_rate: u32,
        channels: u16,
        clock: Arc<PlaybackClock>,
        ducking: Arc<DuckingState>,
    ) -> Self {
        Self {
            rx,
            current: Vec::new(),
            index: 0,
            sample_rate,
            channels,
            clock,
            ducking,
            frame_sample_counter: 0,
        }
    }
}

impl Iterator for BufferedPcmSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.clock.is_cancelled() {
            return None;
        }
        if self.index >= self.current.len() {
            match self.rx.try_recv() {
                Ok(chunk) if !chunk.is_empty() => {
                    self.current = chunk;
                    self.index = 0;
                }
                Ok(_) => return Some(0.0),
                Err(std_mpsc::TryRecvError::Empty) => return Some(0.0),
                Err(std_mpsc::TryRecvError::Disconnected) => return None,
            }
        }
        let sample = self.current[self.index] * self.ducking.gain();
        self.index += 1;
        self.frame_sample_counter += 1;
        if self.frame_sample_counter >= self.channels {
            self.frame_sample_counter = 0;
            self.clock.played_frames.fetch_add(1, Ordering::Relaxed);
        }
        Some(sample)
    }
}

impl Source for BufferedPcmSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> NonZero<u16> {
        NonZero::new(self.channels).unwrap_or(NonZero::<u16>::MIN)
    }

    fn sample_rate(&self) -> NonZero<u32> {
        NonZero::new(self.sample_rate).unwrap_or(NonZero::<u32>::MIN)
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

enum AudioThreadCmd {
    StartBuffered {
        video_id: String,
        rx: std_mpsc::Receiver<Vec<f32>>,
        sample_rate: u32,
        channels: u16,
        clock: Arc<PlaybackClock>,
        volume: f32,
    },
    Pause,
    Resume,
    Stop,
    SetVolume(f32),
    SetOutputDevice(Option<String>),
}

enum ControlCmd {
    Play {
        video_id: String,
        start_position_secs: f64,
    },
    Prefetch {
        video_id: String,
    },
    Pause,
    Resume,
    Stop,
    SetVolume(u8),
    Seek(f64),
    SetVideoEnabled(bool),
    SetNormalize(bool),
    SetOutputDevice(Option<String>),
    SetYtdlpOverride(String),
    SetCookiesBrowser(String),
    RefreshTools,
}

/// Handle to the background native YouTube audio + video engine.
#[derive(Clone)]
pub struct NativeAudioPlayer {
    tx: mpsc::UnboundedSender<ControlCmd>,
    snapshot_rx: watch::Receiver<PlayerSnapshot>,
    video_frame_rx: watch::Receiver<Option<Arc<RenderImage>>>,
    overlay_frame_tx: broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_rx: watch::Receiver<Option<Arc<Vec<u8>>>>,
}

impl NativeAudioPlayer {
    /// Spawns the audio thread and async media pipelines on `rt`.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        bin_dir: PathBuf,
        cache_dir: PathBuf,
        cookies_file: PathBuf,
        ducking: Arc<DuckingState>,
        initial_volume: u8,
        initial_video_enabled: bool,
        initial_normalize: bool,
        initial_output_device: Option<String>,
        initial_ytdlp_override: String,
        initial_cookies_browser: String,
    ) -> (Self, mpsc::UnboundedReceiver<PlayerEvent>) {
        let initial_ytdlp = locate_ytdlp(&initial_ytdlp_override, &bin_dir);
        let initial_ffmpeg = locate_ffmpeg(&bin_dir);
        let initial_snapshot = PlayerSnapshot {
            volume: initial_volume.min(100),
            ytdlp_path: initial_ytdlp,
            ffmpeg_path: initial_ffmpeg,
            ..PlayerSnapshot::default()
        };

        let (snapshot_tx, snapshot_rx) = watch::channel(initial_snapshot);
        let (video_frame_tx, video_frame_rx) = watch::channel::<Option<Arc<RenderImage>>>(None);
        let (overlay_frame_tx, _) = broadcast::channel::<Arc<Vec<u8>>>(4);
        let (latest_jpeg_tx, latest_jpeg_rx) = watch::channel::<Option<Arc<Vec<u8>>>>(None);
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let (audio_tx, audio_rx) = std_mpsc::channel::<AudioThreadCmd>();

        // Dedicated OS thread for rodio's MixerDeviceSink (which is !Send on some OSes).
        let audio_snapshot_tx = snapshot_tx.clone();
        let audio_event_tx = event_tx.clone();
        let audio_frame_tx = video_frame_tx.clone();
        let _ = std::thread::Builder::new()
            .name("twir-audio".to_owned())
            .spawn(move || {
                run_audio_thread(
                    audio_rx,
                    audio_snapshot_tx,
                    audio_event_tx,
                    audio_frame_tx,
                    ducking,
                    initial_output_device,
                );
            });

        rt.spawn(run_control_loop(
            ctrl_rx,
            audio_tx,
            snapshot_tx,
            video_frame_tx,
            overlay_frame_tx.clone(),
            latest_jpeg_tx,
            event_tx,
            bin_dir,
            cache_dir,
            cookies_file,
            initial_volume.min(100),
            initial_video_enabled,
            initial_normalize,
            initial_ytdlp_override,
            initial_cookies_browser,
        ));

        (
            Self {
                tx: ctrl_tx,
                snapshot_rx,
                video_frame_rx,
                overlay_frame_tx,
                latest_jpeg_rx,
            },
            event_rx,
        )
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        self.snapshot_rx.borrow().clone()
    }

    /// Returns the latest decoded GPU video frame if one arrived since the last read.
    pub fn latest_video_frame(&self) -> Option<Arc<RenderImage>> {
        self.video_frame_rx.borrow().clone()
    }

    /// Subscribes to live audio-clock-paced JPEG video frames for local OBS browser sources.
    pub fn subscribe_overlay_frames(&self) -> broadcast::Receiver<Arc<Vec<u8>>> {
        self.overlay_frame_tx.subscribe()
    }

    /// Returns the most recent JPEG frame encoded for OBS, if any.
    pub fn latest_overlay_jpeg(&self) -> Option<Arc<Vec<u8>>> {
        self.latest_jpeg_rx.borrow().clone()
    }

    /// Number of currently connected OBS browser-source video stream clients.
    pub fn overlay_viewer_count(&self) -> usize {
        self.overlay_frame_tx.receiver_count()
    }

    pub fn play(&self, video_id: String, start_position_secs: f64) {
        let _ = self.tx.send(ControlCmd::Play {
            video_id,
            start_position_secs,
        });
    }

    pub fn prefetch(&self, video_id: String) {
        let _ = self.tx.send(ControlCmd::Prefetch { video_id });
    }

    pub fn pause(&self) {
        let _ = self.tx.send(ControlCmd::Pause);
    }

    pub fn resume(&self) {
        let _ = self.tx.send(ControlCmd::Resume);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(ControlCmd::Stop);
    }

    pub fn set_volume(&self, volume: u8) {
        let _ = self.tx.send(ControlCmd::SetVolume(volume.min(100)));
    }

    pub fn seek(&self, position_secs: f64) {
        let _ = self.tx.send(ControlCmd::Seek(position_secs.max(0.0)));
    }

    pub fn set_video_enabled(&self, enabled: bool) {
        let _ = self.tx.send(ControlCmd::SetVideoEnabled(enabled));
    }

    pub fn set_normalize(&self, enabled: bool) {
        let _ = self.tx.send(ControlCmd::SetNormalize(enabled));
    }

    pub fn set_output_device(&self, device_name: Option<String>) {
        let _ = self.tx.send(ControlCmd::SetOutputDevice(device_name));
    }

    pub fn set_ytdlp_override(&self, path: String) {
        let _ = self.tx.send(ControlCmd::SetYtdlpOverride(path));
    }

    pub fn set_cookies_browser(&self, browser: String) {
        let _ = self.tx.send(ControlCmd::SetCookiesBrowser(browser));
    }

    pub fn refresh_ytdlp(&self) {
        let _ = self.tx.send(ControlCmd::RefreshTools);
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_control_loop(
    mut ctrl_rx: mpsc::UnboundedReceiver<ControlCmd>,
    audio_tx: std_mpsc::Sender<AudioThreadCmd>,
    snapshot_tx: watch::Sender<PlayerSnapshot>,
    video_frame_tx: watch::Sender<Option<Arc<RenderImage>>>,
    overlay_frame_tx: broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
    event_tx: mpsc::UnboundedSender<PlayerEvent>,
    bin_dir: PathBuf,
    cache_dir: PathBuf,
    cookies_file: PathBuf,
    mut volume: u8,
    mut video_enabled: bool,
    mut normalize: bool,
    mut ytdlp_override: String,
    mut cookies_browser: String,
) {
    let mut active_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut active_clock: Option<Arc<PlaybackClock>> = None;
    let mut active_video_id: Option<String> = None;
    let mut prefetch_in_flight: Option<(String, tokio::task::JoinHandle<()>)> = None;
    let prefetch_backoff = Arc::new(Mutex::new(PrefetchBackoff::default()));

    let cancel_active = |task: &mut Option<tokio::task::JoinHandle<()>>,
                         clock: &mut Option<Arc<PlaybackClock>>,
                         frame_tx: &watch::Sender<Option<Arc<RenderImage>>>,
                         jpeg_tx: &watch::Sender<Option<Arc<Vec<u8>>>>| {
        if let Some(c) = clock.take() {
            c.cancelled.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = task.take() {
            handle.abort();
        }
        let _ = frame_tx.send(None);
        let _ = jpeg_tx.send(None);
    };

    while let Some(cmd) = ctrl_rx.recv().await {
        match cmd {
            ControlCmd::Prefetch { video_id } => {
                if video_id.trim().is_empty() || cached_media_path(&cache_dir, &video_id).is_file()
                {
                    continue;
                }
                if prefetch_in_flight
                    .as_ref()
                    .is_some_and(|(_, h)| !h.is_finished())
                {
                    continue;
                }
                if let Ok(mut guard) = prefetch_backoff.lock()
                    && guard.should_skip(&video_id, Instant::now())
                {
                    continue;
                }
                let Some(ytdlp) = locate_ytdlp(&ytdlp_override, &bin_dir) else {
                    continue;
                };
                let cache = cache_dir.clone();
                let vid = video_id.clone();
                let cookies = cookies_browser.clone();
                let cfile = cookies_file.clone();
                let backoff = Arc::clone(&prefetch_backoff);
                let handle = tokio::spawn(async move {
                    if let Err(err) =
                        prefetch_to_cache(&ytdlp, &cache, &vid, &cookies, &cfile).await
                    {
                        if let Ok(mut guard) = backoff.lock() {
                            guard.record_failure(vid.clone(), err.global_backoff, Instant::now());
                        }
                        tracing::warn!(
                            video_id = %vid,
                            global_backoff = err.global_backoff,
                            error = %err.message,
                            "background prefetch failed; cooling down"
                        );
                    }
                });
                prefetch_in_flight = Some((video_id, handle));
            }
            ControlCmd::Play {
                video_id,
                start_position_secs,
            } => {
                cancel_active(
                    &mut active_task,
                    &mut active_clock,
                    &video_frame_tx,
                    &latest_jpeg_tx,
                );
                let _ = audio_tx.send(AudioThreadCmd::Stop);

                let Some(ytdlp) = locate_ytdlp(&ytdlp_override, &bin_dir) else {
                    let msg =
                        "yt-dlp not found — install yt-dlp or click 'Install yt-dlp' in Settings"
                            .to_owned();
                    snapshot_tx.send_modify(|snap| {
                        snap.video_id = Some(video_id.clone());
                        snap.status = PlaybackStatus::Error(msg);
                        snap.ytdlp_path = None;
                    });
                    continue;
                };

                let ffmpeg = locate_ffmpeg(&bin_dir);
                snapshot_tx.send_modify(|snap| {
                    snap.video_id = Some(video_id.clone());
                    snap.status = PlaybackStatus::Loading(video_id.clone());
                    snap.position_secs = start_position_secs.max(0.0);
                    snap.ytdlp_path = Some(ytdlp.clone());
                    snap.ffmpeg_path = ffmpeg.clone();
                });

                let clock = Arc::new(PlaybackClock::new(start_position_secs));
                active_clock = Some(Arc::clone(&clock));
                active_video_id = Some(video_id.clone());

                let vol_f32 = volume_to_linear(volume);
                let audio_tx_clone = audio_tx.clone();
                let snap_tx_clone = snapshot_tx.clone();
                let frame_tx_clone = video_frame_tx.clone();
                let overlay_tx_clone = overlay_frame_tx.clone();
                let latest_jpeg_clone = latest_jpeg_tx.clone();
                let ev_tx_clone = event_tx.clone();
                let use_video = video_enabled || normalize || overlay_frame_tx.receiver_count() > 0;
                let cached = cached_media_path(&cache_dir, &video_id);
                let cached_file = cached.is_file().then_some(cached);
                let cache_dir_clone = cache_dir.clone();
                let cookies_clone = cookies_browser.clone();
                let cookies_file_clone = cookies_file.clone();
                let normalize_now = normalize;
                let backoff_clone = Arc::clone(&prefetch_backoff);

                active_task = Some(tokio::spawn(async move {
                    let res = if use_video && let Some(ffmpeg_path) = ffmpeg {
                        run_ffmpeg_av_pipeline(
                            &ytdlp,
                            &ffmpeg_path,
                            &video_id,
                            cached_file.as_deref(),
                            &cache_dir_clone,
                            &cookies_clone,
                            &cookies_file_clone,
                            normalize_now,
                            start_position_secs,
                            vol_f32,
                            clock,
                            audio_tx_clone,
                            frame_tx_clone,
                            overlay_tx_clone,
                            latest_jpeg_clone,
                        )
                        .await
                    } else {
                        run_audio_only_pipeline(
                            &ytdlp,
                            &video_id,
                            cached_file.as_deref(),
                            &cookies_clone,
                            &cookies_file_clone,
                            start_position_secs,
                            vol_f32,
                            clock,
                            audio_tx_clone,
                        )
                        .await
                    };

                    if let Err(err) = res {
                        let global = matches!(
                            err.kind,
                            PlaybackFailureKind::YouTubeRateLimited
                                | PlaybackFailureKind::YouTubeBotCheck
                        );
                        if let Ok(mut guard) = backoff_clone.lock() {
                            guard.record_failure(video_id.clone(), global, Instant::now());
                        }
                        tracing::warn!(video_id = %video_id, kind = ?err.kind, error = %err.message, "media pipeline failed");
                        snap_tx_clone.send_modify(|snap| {
                            snap.status = PlaybackStatus::Error(err.message.clone());
                        });
                        let _ = ev_tx_clone.send(PlayerEvent::TrackFailed {
                            video_id,
                            kind: err.kind,
                            reason: err.message,
                        });
                    }
                }));
            }
            ControlCmd::Pause => {
                if let Some(c) = &active_clock {
                    c.paused.store(true, Ordering::Relaxed);
                }
                let _ = audio_tx.send(AudioThreadCmd::Pause);
            }
            ControlCmd::Resume => {
                if let Some(c) = &active_clock {
                    c.paused.store(false, Ordering::Relaxed);
                }
                let _ = audio_tx.send(AudioThreadCmd::Resume);
            }
            ControlCmd::Stop => {
                cancel_active(
                    &mut active_task,
                    &mut active_clock,
                    &video_frame_tx,
                    &latest_jpeg_tx,
                );
                active_video_id = None;
                let _ = audio_tx.send(AudioThreadCmd::Stop);
            }
            ControlCmd::SetVolume(vol) => {
                volume = vol.min(100);
                snapshot_tx.send_modify(|snap| {
                    snap.volume = volume;
                });
                let _ = audio_tx.send(AudioThreadCmd::SetVolume(volume_to_linear(volume)));
            }
            ControlCmd::Seek(secs) => {
                if let Some(vid) = active_video_id.clone() {
                    let _ = audio_tx.send(AudioThreadCmd::Stop);
                    cancel_active(
                        &mut active_task,
                        &mut active_clock,
                        &video_frame_tx,
                        &latest_jpeg_tx,
                    );
                    // Re-start pipeline at the new seek offset for accurate A/V sync.
                    let Some(ytdlp) = locate_ytdlp(&ytdlp_override, &bin_dir) else {
                        continue;
                    };
                    let ffmpeg = locate_ffmpeg(&bin_dir);
                    let clock = Arc::new(PlaybackClock::new(secs));
                    active_clock = Some(Arc::clone(&clock));
                    let vol_f32 = volume_to_linear(volume);
                    let audio_tx_clone = audio_tx.clone();
                    let snap_tx_clone = snapshot_tx.clone();
                    let frame_tx_clone = video_frame_tx.clone();
                    let overlay_tx_clone = overlay_frame_tx.clone();
                    let latest_jpeg_clone = latest_jpeg_tx.clone();
                    let ev_tx_clone = event_tx.clone();
                    let use_video =
                        video_enabled || normalize || overlay_frame_tx.receiver_count() > 0;
                    let cached = cached_media_path(&cache_dir, &vid);
                    let cached_file = cached.is_file().then_some(cached);
                    let cache_dir_clone = cache_dir.clone();
                    let cookies_clone = cookies_browser.clone();
                    let cookies_file_clone = cookies_file.clone();
                    let normalize_now = normalize;
                    snapshot_tx.send_modify(|snap| {
                        snap.video_id = Some(vid.clone());
                        snap.status = PlaybackStatus::Loading(vid.clone());
                        snap.position_secs = secs.max(0.0);
                    });
                    active_task = Some(tokio::spawn(async move {
                        let res = if use_video && let Some(ffmpeg_path) = ffmpeg {
                            run_ffmpeg_av_pipeline(
                                &ytdlp,
                                &ffmpeg_path,
                                &vid,
                                cached_file.as_deref(),
                                &cache_dir_clone,
                                &cookies_clone,
                                &cookies_file_clone,
                                normalize_now,
                                secs,
                                vol_f32,
                                clock,
                                audio_tx_clone,
                                frame_tx_clone,
                                overlay_tx_clone,
                                latest_jpeg_clone,
                            )
                            .await
                        } else {
                            run_audio_only_pipeline(
                                &ytdlp,
                                &vid,
                                cached_file.as_deref(),
                                &cookies_clone,
                                &cookies_file_clone,
                                secs,
                                vol_f32,
                                clock,
                                audio_tx_clone,
                            )
                            .await
                        };
                        if let Err(err) = res {
                            snap_tx_clone.send_modify(|snap| {
                                snap.status = PlaybackStatus::Error(err.message.clone());
                            });
                            let _ = ev_tx_clone.send(PlayerEvent::TrackFailed {
                                video_id: vid,
                                kind: err.kind,
                                reason: err.message,
                            });
                        }
                    }));
                }
            }
            ControlCmd::SetVideoEnabled(enabled) => {
                video_enabled = enabled;
                if !enabled {
                    let _ = video_frame_tx.send(None);
                }
            }
            ControlCmd::SetNormalize(enabled) => {
                normalize = enabled;
            }
            ControlCmd::SetOutputDevice(device_name) => {
                let _ = audio_tx.send(AudioThreadCmd::SetOutputDevice(device_name));
            }
            ControlCmd::SetYtdlpOverride(path) => {
                ytdlp_override = path;
                if let Ok(mut guard) = prefetch_backoff.lock() {
                    guard.clear();
                }
                let found = locate_ytdlp(&ytdlp_override, &bin_dir);
                snapshot_tx.send_modify(|snap| {
                    snap.ytdlp_path = found;
                });
            }
            ControlCmd::SetCookiesBrowser(browser) => {
                cookies_browser = browser.trim().to_owned();
                if let Ok(mut guard) = prefetch_backoff.lock() {
                    guard.clear();
                }
            }
            ControlCmd::RefreshTools => {
                if let Ok(mut guard) = prefetch_backoff.lock() {
                    guard.clear();
                }
                let ytdlp = locate_ytdlp(&ytdlp_override, &bin_dir);
                let ffmpeg = locate_ffmpeg(&bin_dir);
                snapshot_tx.send_modify(|snap| {
                    snap.ytdlp_path = ytdlp;
                    snap.ffmpeg_path = ffmpeg;
                });
            }
        }
    }
}

/// Streams `yt-dlp` → `ffmpeg` (or reads directly from a prefetched cache file for instant start),
/// outputting buffered 48 kHz stereo PCM audio over loopback TCP and 480×270 24fps BGRA video
/// frames over stdout, paced by the master audio clock.
///
/// When streaming an uncached full track (`start_position_secs <= 1.0`), bytes are simultaneously
/// teed into `cache_dir/{video_id}.mp4` so all subsequent seeks and replays start in <30 ms.
fn apply_ytdlp_cookies_args(cmd: &mut Command, cookies_browser: &str, cookies_file: &Path) {
    let source = cookies_browser.trim();
    if source.eq_ignore_ascii_case(COOKIES_SOURCE_FILE) {
        if cookies_file.is_file() {
            cmd.arg("--cookies").arg(cookies_file);
        }
    } else if !source.is_empty() {
        cmd.args(["--cookies-from-browser", source]);
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_ffmpeg_av_pipeline(
    ytdlp_path: &Path,
    ffmpeg_path: &Path,
    video_id: &str,
    cached_file: Option<&Path>,
    cache_dir: &Path,
    cookies_browser: &str,
    cookies_file: &Path,
    normalize: bool,
    start_position_secs: f64,
    volume: f32,
    clock: Arc<PlaybackClock>,
    audio_tx: std_mpsc::Sender<AudioThreadCmd>,
    video_frame_tx: watch::Sender<Option<Arc<RenderImage>>>,
    overlay_frame_tx: broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
) -> std::result::Result<(), PipelineError> {
    let audio_listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("bind local audio loopback")?;
    let audio_port = audio_listener.local_addr()?.port();

    let scale_filter = format!(
        "scale={VIDEO_WIDTH}:{VIDEO_HEIGHT}:force_original_aspect_ratio=decrease,\
         pad={VIDEO_WIDTH}:{VIDEO_HEIGHT}:(ow-iw)/2:(oh-ih)/2:color=0x111111,fps={VIDEO_FPS}"
    );
    let audio_endpoint = format!("tcp://127.0.0.1:{audio_port}");

    let mut ff_cmd = Command::new(ffmpeg_path);
    ff_cmd.args(["-hide_banner", "-loglevel", "error"]);

    let seek_arg = (start_position_secs > 1.0).then(|| format!("{start_position_secs:.2}"));
    let mut yt_child_opt: Option<tokio::process::Child> = None;

    if let Some(file_path) = cached_file {
        // Fast keyframe input seek when reading from a local cached file (<30 ms).
        if let Some(ss) = &seek_arg {
            ff_cmd.args(["-ss", ss]);
        }
        ff_cmd.arg("-i").arg(file_path);
    } else {
        let youtube_url = format!("https://www.youtube.com/watch?v={video_id}");
        let mut yt_cmd = Command::new(ytdlp_path);
        yt_cmd.args([
            "--no-playlist",
            "--quiet",
            "--no-warnings",
            "--no-part",
            "--no-continue",
            "-f",
            "18/best[height<=480][acodec!=none]/best[acodec!=none]/bestaudio",
        ]);
        apply_ytdlp_cookies_args(&mut yt_cmd, cookies_browser, cookies_file);
        // Fast HTTP-range mid-track start: avoids downloading/decoding 0..start_position.
        if start_position_secs > 1.0 {
            yt_cmd.args([
                "--download-sections",
                &format!("*{:.0}-inf", start_position_secs.floor()),
                "--ffmpeg-location",
            ]);
            yt_cmd.arg(ffmpeg_path);
        }
        if let Some(deno) = locate_bundled_deno() {
            yt_cmd.args(["--js-runtimes", &format!("deno:{}", deno.display())]);
        }
        yt_cmd
            .args(["-o", "-", &youtube_url])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            yt_cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let yt_child = yt_cmd.spawn().context("spawn yt-dlp")?;
        yt_child_opt = Some(yt_child);
        ff_cmd.args(["-i", "pipe:0"]).stdin(Stdio::piped());
    }

    // Output 1: 48 kHz stereo f32le PCM audio over local TCP loopback.
    ff_cmd.args(["-map", "0:a:0"]);
    if normalize {
        // Dynamic loudness normalizer smooths loud/quiet YouTube song requests in real time.
        ff_cmd.args(["-af", "dynaudnorm=f=150:g=15:p=0.90:m=10.0"]);
    }
    ff_cmd.args([
        "-f",
        "f32le",
        "-ar",
        &AUDIO_SAMPLE_RATE.to_string(),
        "-ac",
        &AUDIO_CHANNELS.to_string(),
        &audio_endpoint,
    ]);

    // Output 2: 480x270 24fps BGRA video frames over stdout.
    ff_cmd
        .args([
            "-map",
            "0:v:0?",
            "-vf",
            &scale_filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        ff_cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut ff_child = ff_cmd.spawn().context("spawn ffmpeg")?;
    let mut ff_stdout = ff_child.stdout.take().context("missing ffmpeg stdout")?;

    // Signals `audio_listener.accept()` immediately if yt-dlp or ffmpeg exits before connecting.
    let (startup_abort_tx, mut startup_abort_rx) = watch::channel(false);

    // If streaming from yt-dlp, pump yt-dlp stdout -> ffmpeg stdin (and tee full tracks to disk cache).
    let mut yt_stderr_task: Option<tokio::task::JoinHandle<String>> = None;
    let tee_task = if let Some(mut yt_child) = yt_child_opt {
        let mut yt_stdout = yt_child.stdout.take().context("missing yt-dlp stdout")?;
        let mut yt_stderr = yt_child.stderr.take();
        let mut ff_stdin = ff_child.stdin.take().context("missing ffmpeg stdin")?;
        let vid_log = video_id.to_owned();
        let should_cache = start_position_secs <= 1.0;
        let cache_dir_owned = cache_dir.to_path_buf();
        let tee_clock = Arc::clone(&clock);
        let tee_abort_tx = startup_abort_tx.clone();

        if let Some(mut err_pipe) = yt_stderr.take() {
            let vid_err = video_id.to_owned();
            yt_stderr_task = Some(tokio::spawn(async move {
                let mut err_buf = String::new();
                let _ = err_pipe.read_to_string(&mut err_buf).await;
                let trimmed = err_buf.trim().to_owned();
                if !trimmed.is_empty() {
                    tracing::warn!(video_id = %vid_err, yt_dlp_stderr = %trimmed, "yt-dlp diagnostic");
                }
                trimmed
            }));
        }

        Some(tokio::spawn(async move {
            let mut cache_file: Option<(PathBuf, tokio::fs::File)> = if should_cache {
                let _ = std::fs::create_dir_all(&cache_dir_owned);
                let tmp = cache_dir_owned.join(format!(
                    ".{}.{}.tee.mp4",
                    sanitize_video_id(&vid_log),
                    uuid::Uuid::new_v4()
                ));
                tokio::fs::File::create(&tmp).await.ok().map(|f| (tmp, f))
            } else {
                None
            };

            let mut buf = vec![0u8; 64 * 1024];
            let mut total_bytes: usize = 0;
            let mut completed_cleanly = false;

            loop {
                if tee_clock.is_cancelled() {
                    break;
                }
                match yt_stdout.read(&mut buf).await {
                    Ok(0) => {
                        completed_cleanly = true;
                        break;
                    }
                    Ok(n) => {
                        total_bytes += n;
                        if let Some((_, file)) = cache_file.as_mut() {
                            let _ = file.write_all(&buf[..n]).await;
                        }
                        if ff_stdin.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = ff_stdin.shutdown().await;
            let yt_ok = yt_child.wait().await.is_ok_and(|s| s.success());
            if total_bytes == 0 || (!yt_ok && !tee_clock.is_started()) {
                let _ = tee_abort_tx.send(true);
            }

            if let Some((tmp_path, mut file)) = cache_file {
                if completed_cleanly && yt_ok && total_bytes > 32 * 1024 {
                    let _ = file.flush().await;
                    drop(file);
                    let final_path = cached_media_path(&cache_dir_owned, &vid_log);
                    if !final_path.exists() && std::fs::rename(&tmp_path, &final_path).is_ok() {
                        prune_media_cache(&cache_dir_owned);
                        tracing::info!(video_id = %vid_log, bytes = total_bytes, "cached played track for instant seek/replay");
                    } else {
                        let _ = std::fs::remove_file(&tmp_path);
                    }
                } else {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp_path);
                }
            }
        }))
    } else {
        None
    };

    let ff_stderr_task = ff_child.stderr.take().map(|mut ff_stderr| {
        let vid_log = video_id.to_owned();
        tokio::spawn(async move {
            let mut err_buf = String::new();
            let _ = ff_stderr.read_to_string(&mut err_buf).await;
            let trimmed = err_buf.trim().to_owned();
            if !trimmed.is_empty() {
                tracing::warn!(video_id = %vid_log, ffmpeg_stderr = %trimmed, "ffmpeg diagnostic");
            }
            trimmed
        })
    });

    let (pcm_tx, pcm_rx) = std_mpsc::sync_channel::<Vec<f32>>(PCM_QUEUE_CAPACITY);
    let vid_owned = video_id.to_owned();
    let audio_clock = Arc::clone(&clock);
    let audio_task = tokio::spawn(async move {
        let mut stream = tokio::select! {
            accepted = audio_listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(err) => return Err(anyhow::anyhow!("audio loopback accept failed: {err}")),
            },
            _ = startup_abort_rx.wait_for(|aborted| *aborted) => {
                return Err(anyhow::anyhow!("media stream ended before audio started"));
            }
            () = tokio::time::sleep(Duration::from_secs(25)) => {
                return Err(anyhow::anyhow!("timed out waiting for YouTube stream to start"));
            }
        };
        let mut started = false;
        let mut raw_buf = vec![0u8; PCM_CHUNK_SAMPLES * 4];
        let mut leftover = Vec::<u8>::new();

        loop {
            if audio_clock.is_cancelled() {
                break;
            }
            let n = stream.read(&mut raw_buf).await?;
            if n == 0 {
                break;
            }

            let bytes = if leftover.is_empty() {
                &raw_buf[..n]
            } else {
                leftover.extend_from_slice(&raw_buf[..n]);
                &leftover[..]
            };

            let (chunks, rest) = bytes.as_chunks::<4>();
            let mut samples = Vec::with_capacity(chunks.len());
            for &chunk in chunks {
                samples.push(f32::from_le_bytes(chunk));
            }

            leftover = rest.to_vec();

            if !samples.is_empty() && !started {
                started = true;
                audio_clock.started.store(true, Ordering::Relaxed);
                let _ = audio_tx.send(AudioThreadCmd::StartBuffered {
                    video_id: vid_owned.clone(),
                    rx: pcm_rx,
                    sample_rate: AUDIO_SAMPLE_RATE,
                    channels: AUDIO_CHANNELS,
                    clock: Arc::clone(&audio_clock),
                    volume,
                });
                if pcm_tx.send(samples).is_err() {
                    break;
                }
                break_if_cancelled(&audio_clock);
                return stream_remaining_pcm(stream, leftover, pcm_tx, audio_clock).await;
            }
        }
        if !started {
            bail!("ffmpeg produced no audio samples");
        }
        Ok(())
    });

    // Video frame reader task synced to the master audio clock.
    let video_clock = Arc::clone(&clock);
    let video_abort_tx = startup_abort_tx.clone();
    let video_task = tokio::spawn(async move {
        let mut frame_index: u64 = 0;
        let mut frame_buf = vec![0u8; VIDEO_FRAME_BYTES];
        let mut rgb_buf = vec![0u8; (VIDEO_WIDTH as usize) * (VIDEO_HEIGHT as usize) * 3];

        loop {
            if video_clock.is_cancelled() {
                break;
            }
            if ff_stdout.read_exact(&mut frame_buf).await.is_err() {
                if !video_clock.is_started() {
                    let _ = video_abort_tx.send(true);
                }
                break;
            }
            let frame_pts = start_position_secs + (frame_index as f64 / VIDEO_FPS);
            frame_index += 1;

            // Never stall ffmpeg's stdout pipe before audio has started (prevents dual-pipe
            // deadlocks when seeking or muxing). Once audio starts, pace frames to audio clock.
            if !video_clock.is_started() {
                if let Some(rgba) =
                    RgbaImage::from_raw(VIDEO_WIDTH, VIDEO_HEIGHT, frame_buf.clone())
                {
                    let render_img =
                        Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(rgba), 1)));
                    let _ = video_frame_tx.send(Some(render_img));
                }
                broadcast_overlay_jpeg(
                    &frame_buf,
                    &mut rgb_buf,
                    &overlay_frame_tx,
                    &latest_jpeg_tx,
                );
                continue;
            }

            // Wait while paused or while video is ahead of the audio clock.
            loop {
                if video_clock.is_cancelled() {
                    return;
                }
                if video_clock.is_paused() {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    continue;
                }
                let audio_pos = video_clock.position_secs();
                let ahead = frame_pts - audio_pos;
                if ahead > 0.015 {
                    let wait_ms = ((ahead * 1000.0) as u64).min(40);
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                } else {
                    break;
                }
            }

            // Drop stale frames if video fell noticeably behind audio.
            let behind = video_clock.position_secs() - frame_pts;
            if behind > 0.15 {
                continue;
            }

            if let Some(rgba) = RgbaImage::from_raw(VIDEO_WIDTH, VIDEO_HEIGHT, frame_buf.clone()) {
                let render_img =
                    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(rgba), 1)));
                let _ = video_frame_tx.send(Some(render_img));
            }
            broadcast_overlay_jpeg(&frame_buf, &mut rgb_buf, &overlay_frame_tx, &latest_jpeg_tx);
        }
    });

    let audio_res = audio_task.await.context("audio task panicked")?;
    let _ = video_task.await;
    if let Some(tee) = tee_task {
        let _ = tee.await;
    }
    let status = ff_child.wait().await;
    let yt_stderr = match yt_stderr_task {
        Some(handle) => tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .ok()
            .and_then(|res| res.ok())
            .unwrap_or_default(),
        None => String::new(),
    };
    let ff_stderr = match ff_stderr_task {
        Some(handle) => tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .ok()
            .and_then(|res| res.ok())
            .unwrap_or_default(),
        None => String::new(),
    };
    if let Err(err) = audio_res {
        let (kind, message) = classify_playback_failure(&yt_stderr, &ff_stderr, &err.to_string());
        return Err(PipelineError { kind, message });
    }
    if let Ok(exit) = status
        && !exit.success()
        && !clock.is_cancelled()
    {
        tracing::debug!(?exit, "ffmpeg exited non-zero after playback");
    }
    Ok(())
}

/// Encodes a BGRA frame into JPEG and broadcasts it only when at least one OBS Browser Source
/// client is connected (`receiver_count() > 0`), avoiding CPU work when unused.
fn broadcast_overlay_jpeg(
    bgra: &[u8],
    rgb_buf: &mut [u8],
    overlay_tx: &broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_tx: &watch::Sender<Option<Arc<Vec<u8>>>>,
) {
    if overlay_tx.receiver_count() == 0 {
        return;
    }
    let (dst_chunks, _) = rgb_buf.as_chunks_mut::<3>();
    let (src_chunks, _) = bgra.as_chunks::<4>();
    for (dst, src) in dst_chunks.iter_mut().zip(src_chunks.iter()) {
        dst[0] = src[2]; // R
        dst[1] = src[1]; // G
        dst[2] = src[0]; // B
    }
    let mut jpeg = Vec::with_capacity(48 * 1024);
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, OVERLAY_JPEG_QUALITY);
    if encoder
        .encode(rgb_buf, VIDEO_WIDTH, VIDEO_HEIGHT, ExtendedColorType::Rgb8)
        .is_ok()
    {
        let arc = Arc::new(jpeg);
        let _ = latest_jpeg_tx.send(Some(Arc::clone(&arc)));
        let _ = overlay_tx.send(arc);
    }
}

fn break_if_cancelled(clock: &PlaybackClock) -> bool {
    clock.is_cancelled()
}

async fn stream_remaining_pcm(
    mut stream: tokio::net::TcpStream,
    mut leftover: Vec<u8>,
    pcm_tx: std_mpsc::SyncSender<Vec<f32>>,
    clock: Arc<PlaybackClock>,
) -> Result<()> {
    let mut raw_buf = vec![0u8; PCM_CHUNK_SAMPLES * 4];
    loop {
        if clock.is_cancelled() {
            break;
        }
        let n = stream.read(&mut raw_buf).await?;
        if n == 0 {
            break;
        }
        let bytes = if leftover.is_empty() {
            &raw_buf[..n]
        } else {
            leftover.extend_from_slice(&raw_buf[..n]);
            &leftover[..]
        };
        let (chunks, rest) = bytes.as_chunks::<4>();
        let mut samples = Vec::with_capacity(chunks.len());
        for &chunk in chunks {
            samples.push(f32::from_le_bytes(chunk));
        }
        leftover = rest.to_vec();
        if !samples.is_empty() {
            // Send with backpressure on a blocking thread so tokio workers stay responsive.
            let tx_clone = pcm_tx.clone();
            let sent = tokio::task::spawn_blocking(move || tx_clone.send(samples)).await;
            if !matches!(sent, Ok(Ok(()))) {
                break;
            }
        }
    }
    Ok(())
}

/// Audio-only fallback pipeline using a cached file or `yt-dlp` → `StreamDownload<ProcessStream>`
/// → background `rodio::Decoder` → [`BufferedPcmSource`].
#[allow(clippy::too_many_arguments)]
async fn run_audio_only_pipeline(
    ytdlp_path: &Path,
    video_id: &str,
    cached_file: Option<&Path>,
    cookies_browser: &str,
    cookies_file: &Path,
    start_position_secs: f64,
    volume: f32,
    clock: Arc<PlaybackClock>,
    audio_tx: std_mpsc::Sender<AudioThreadCmd>,
) -> std::result::Result<(), PipelineError> {
    let vid_owned = video_id.to_owned();
    if let Some(file_path) = cached_file.map(Path::to_path_buf) {
        return tokio::task::spawn_blocking(move || -> Result<()> {
            let file = std::fs::File::open(&file_path).context("open cached media")?;
            let mut decoder =
                Decoder::try_from(std::io::BufReader::new(file)).context("audio decode failed")?;
            if start_position_secs > 1.0 {
                let _ = decoder.try_seek(Duration::from_secs_f64(start_position_secs));
            }
            pump_decoder_to_audio(decoder, vid_owned, volume, clock, audio_tx)
        })
        .await
        .context("audio decoder thread panicked")?
        .map_err(PipelineError::from);
    }

    let youtube_url = format!("https://www.youtube.com/watch?v={video_id}");
    let mut cmd = YtDlpCommand::new(youtube_url)
        .yt_dlp_path(ytdlp_path.as_os_str())
        .format("bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio[ext=mp3]/bestaudio")
        .into_command()
        .args(["--no-playlist", "--no-warnings"]);
    let source = cookies_browser.trim();
    if source.eq_ignore_ascii_case(COOKIES_SOURCE_FILE) {
        if cookies_file.is_file() {
            cmd = cmd.args(["--cookies", &cookies_file.to_string_lossy()]);
        }
    } else if !source.is_empty() {
        cmd = cmd.args(["--cookies-from-browser", source]);
    }

    let params = ProcessStreamParams::new(cmd).context("failed to spawn yt-dlp")?;
    let stream = StreamDownload::new::<ProcessStream>(
        params,
        TempStorageProvider::default(),
        StreamSettings::default().cancel_on_drop(false),
    )
    .await
    .map_err(|err| {
        let (kind, message) = classify_playback_failure("", "", &err.to_string());
        PipelineError { kind, message }
    })?;

    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut decoder =
            Decoder::try_from(std::io::BufReader::new(stream)).context("audio decode failed")?;
        if start_position_secs > 1.0 {
            let _ = decoder.try_seek(Duration::from_secs_f64(start_position_secs));
        }
        pump_decoder_to_audio(decoder, vid_owned, volume, clock, audio_tx)
    })
    .await
    .context("audio decoder thread panicked")?
    .map_err(PipelineError::from)
}

fn pump_decoder_to_audio<R>(
    decoder: Decoder<R>,
    video_id: String,
    volume: f32,
    clock: Arc<PlaybackClock>,
    audio_tx: std_mpsc::Sender<AudioThreadCmd>,
) -> Result<()>
where
    R: std::io::Read + std::io::Seek + Send + Sync + 'static,
{
    let sample_rate = decoder.sample_rate().get();
    let channels = decoder.channels().get();
    let (pcm_tx, pcm_rx) = std_mpsc::sync_channel::<Vec<f32>>(PCM_QUEUE_CAPACITY);

    let _ = audio_tx.send(AudioThreadCmd::StartBuffered {
        video_id,
        rx: pcm_rx,
        sample_rate,
        channels,
        clock: Arc::clone(&clock),
        volume,
    });

    let mut chunk = Vec::with_capacity(PCM_CHUNK_SAMPLES);
    for sample in decoder {
        if clock.is_cancelled() {
            break;
        }
        chunk.push(sample);
        if chunk.len() >= PCM_CHUNK_SAMPLES {
            let to_send = std::mem::replace(&mut chunk, Vec::with_capacity(PCM_CHUNK_SAMPLES));
            if pcm_tx.send(to_send).is_err() {
                break;
            }
        }
    }
    if !chunk.is_empty() && !clock.is_cancelled() {
        let _ = pcm_tx.send(chunk);
    }
    Ok(())
}

fn run_audio_thread(
    rx: std_mpsc::Receiver<AudioThreadCmd>,
    snapshot_tx: watch::Sender<PlayerSnapshot>,
    event_tx: mpsc::UnboundedSender<PlayerEvent>,
    video_frame_tx: watch::Sender<Option<Arc<RenderImage>>>,
    ducking: Arc<DuckingState>,
    mut preferred_device: Option<String>,
) {
    // Only open the OS audio device while actively playing to avoid idle xruns/underruns.
    let mut device_sink: Option<rodio::MixerDeviceSink> = None;
    let mut player: Option<Player> = None;
    let mut active_video_id: Option<String> = None;
    let mut active_clock: Option<Arc<PlaybackClock>> = None;

    loop {
        match rx.recv_timeout(AUDIO_POLL_INTERVAL) {
            Ok(cmd) => match cmd {
                AudioThreadCmd::StartBuffered {
                    video_id,
                    rx: pcm_rx,
                    sample_rate,
                    channels,
                    clock,
                    volume,
                } => {
                    if let Some(p) = player.take() {
                        p.stop();
                    }
                    let sink = match device_sink.take() {
                        Some(existing) => existing,
                        None => match open_output_sink(preferred_device.as_deref()) {
                            Ok(mut s) => {
                                s.log_on_drop(false);
                                s
                            }
                            Err(err) => {
                                let msg = format!("audio device unavailable: {err}");
                                snapshot_tx.send_modify(|snap| {
                                    snap.status = PlaybackStatus::Error(msg.clone());
                                });
                                let _ = event_tx.send(PlayerEvent::TrackFailed {
                                    video_id,
                                    kind: PlaybackFailureKind::Other,
                                    reason: msg,
                                });
                                continue;
                            }
                        },
                    };

                    let new_player = Player::connect_new(sink.mixer());
                    new_player.set_volume(volume);
                    let source = BufferedPcmSource::new(
                        pcm_rx,
                        sample_rate,
                        channels,
                        Arc::clone(&clock),
                        Arc::clone(&ducking),
                    );
                    new_player.append(source);
                    new_player.play();

                    device_sink = Some(sink);
                    player = Some(new_player);
                    active_video_id = Some(video_id.clone());
                    let pos = clock.position_secs();
                    active_clock = Some(clock);

                    snapshot_tx.send_modify(|snap| {
                        snap.video_id = Some(video_id);
                        snap.status = PlaybackStatus::Playing;
                        snap.position_secs = pos;
                    });
                }
                AudioThreadCmd::Pause => {
                    if let Some(p) = &player {
                        p.pause();
                        let pos = active_clock
                            .as_ref()
                            .map(|c| c.position_secs())
                            .unwrap_or(0.0);
                        snapshot_tx.send_modify(|snap| {
                            snap.status = PlaybackStatus::Paused;
                            snap.position_secs = pos;
                        });
                    }
                }
                AudioThreadCmd::Resume => {
                    if let Some(p) = &player {
                        p.play();
                        snapshot_tx.send_modify(|snap| {
                            snap.status = PlaybackStatus::Playing;
                        });
                    }
                }
                AudioThreadCmd::Stop => {
                    if let Some(p) = player.take() {
                        p.stop();
                    }
                    device_sink = None;
                    active_video_id = None;
                    active_clock = None;
                    let _ = video_frame_tx.send(None);
                    snapshot_tx.send_modify(|snap| {
                        snap.video_id = None;
                        snap.status = PlaybackStatus::Idle;
                        snap.position_secs = 0.0;
                    });
                }
                AudioThreadCmd::SetVolume(vol) => {
                    if let Some(p) = &player {
                        p.set_volume(vol);
                    }
                }
                AudioThreadCmd::SetOutputDevice(device_name) => {
                    preferred_device = device_name;
                    // Drop the sink so the next track/seek opens the newly chosen device.
                    if player.is_none() {
                        device_sink = None;
                    }
                }
            },
            Err(std_mpsc::RecvTimeoutError::Timeout) => {
                if let (Some(p), Some(vid)) = (&player, active_video_id.as_ref()) {
                    if p.empty() {
                        let finished_id = vid.clone();
                        player = None;
                        device_sink = None;
                        active_video_id = None;
                        active_clock = None;
                        let _ = video_frame_tx.send(None);
                        snapshot_tx.send_modify(|snap| {
                            snap.video_id = None;
                            snap.status = PlaybackStatus::Idle;
                            snap.position_secs = 0.0;
                        });
                        let _ = event_tx.send(PlayerEvent::TrackFinished {
                            video_id: finished_id,
                        });
                    } else if let Some(clock) = &active_clock
                        && !clock.is_paused()
                    {
                        let pos = clock.position_secs();
                        snapshot_tx.send_modify(|snap| {
                            snap.position_secs = pos;
                        });
                    }
                }
            }
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Lists available OS audio output device names for the Player device selector.
pub fn list_output_devices() -> Vec<String> {
    let host = rodio::cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for dev in devices {
        if let Ok(desc) = dev.description() {
            let name = desc.name().to_owned();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

fn open_output_sink(preferred_name: Option<&str>) -> Result<rodio::MixerDeviceSink> {
    if let Some(wanted) = preferred_name.map(str::trim).filter(|s| !s.is_empty()) {
        let host = rodio::cpal::default_host();
        if let Ok(devices) = host.output_devices() {
            for dev in devices {
                if dev.description().is_ok_and(|desc| desc.name() == wanted)
                    && let Ok(builder) = DeviceSinkBuilder::from_device(dev)
                    && let Ok(sink) = builder.open_sink_or_fallback()
                {
                    return Ok(sink);
                }
            }
        }
        tracing::warn!(device = %wanted, "preferred audio device not found; falling back to default");
    }
    DeviceSinkBuilder::open_default_sink().map_err(|err| anyhow::anyhow!("{err}"))
}

/// Result of probing local browsers and saved `cookies.txt` against `yt-dlp`.
#[derive(Debug, Clone)]
pub struct CookieProbeReport {
    pub working_source: Option<String>,
    pub summary: String,
}

/// Tests saved `cookies.txt` (if present) and installed browsers in order to find a working
/// cookie source for `yt-dlp`, returning the first one that passes a YouTube simulation probe.
pub async fn probe_youtube_cookies(
    ytdlp_override: &str,
    bin_dir: &Path,
    cookies_file: &Path,
) -> Result<CookieProbeReport> {
    let ytdlp = locate_ytdlp(ytdlp_override, bin_dir)
        .context("yt-dlp is not installed — click 'Install / Update yt-dlp' first")?;

    let mut candidates: Vec<&'static str> = Vec::new();
    if cookies_file.is_file() {
        candidates.push(COOKIES_SOURCE_FILE);
    }
    #[cfg(target_os = "macos")]
    candidates.extend(["firefox", "chrome", "brave", "safari", "edge", "chromium"]);
    #[cfg(target_os = "windows")]
    candidates.extend(["firefox", "edge", "chrome", "brave", "opera", "vivaldi"]);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    candidates.extend(["firefox", "chrome", "chromium", "brave", "vivaldi", "opera"]);

    let mut notes = Vec::new();
    for source in candidates {
        let mut cmd = Command::new(&ytdlp);
        cmd.args([
            "--simulate",
            "--no-playlist",
            "--no-warnings",
            "--quiet",
            "--socket-timeout",
            "8",
        ]);
        apply_ytdlp_cookies_args(&mut cmd, source, cookies_file);
        if let Some(deno) = locate_bundled_deno() {
            cmd.args(["--js-runtimes", &format!("deno:{}", deno.display())]);
        }
        cmd.arg("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let res = tokio::time::timeout(Duration::from_secs(12), cmd.output()).await;
        match res {
            Ok(Ok(out)) if out.status.success() => {
                let label = if source == COOKIES_SOURCE_FILE {
                    "cookies.txt"
                } else {
                    source
                };
                return Ok(CookieProbeReport {
                    working_source: Some(source.to_owned()),
                    summary: format!("Found working YouTube cookies from {label} — activated."),
                });
            }
            Ok(Ok(out)) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let short = first_error_line(&stderr).unwrap_or("failed");
                notes.push(format!("{source}: {short}"));
            }
            Ok(Err(err)) => {
                notes.push(format!("{source}: {err}"));
            }
            Err(_) => {
                notes.push(format!("{source}: timed out"));
            }
        }
    }

    let detail = notes.into_iter().take(3).collect::<Vec<_>>().join(" · ");
    Ok(CookieProbeReport {
        working_source: None,
        summary: format!(
            "No browser cookies worked automatically ({detail}). Use 'Paste cookies from Clipboard' instead."
        ),
    })
}

fn sanitize_video_id(video_id: &str) -> String {
    video_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

fn cached_media_path(cache_dir: &Path, video_id: &str) -> PathBuf {
    cache_dir.join(format!("{}.mp4", sanitize_video_id(video_id)))
}

#[derive(Default)]
struct PrefetchBackoff {
    per_video_until: HashMap<String, Instant>,
    global_until: Option<Instant>,
}

impl PrefetchBackoff {
    fn should_skip(&mut self, video_id: &str, now: Instant) -> bool {
        if let Some(until) = self.global_until {
            if now < until {
                return true;
            }
            self.global_until = None;
        }
        self.per_video_until.retain(|_, until| *until > now);
        self.per_video_until
            .get(video_id)
            .is_some_and(|until| now < *until)
    }

    fn record_failure(&mut self, video_id: String, global_backoff: bool, now: Instant) {
        self.per_video_until
            .insert(video_id, now + PREFETCH_VIDEO_COOLDOWN);
        if global_backoff {
            self.global_until = Some(now + PREFETCH_GLOBAL_COOLDOWN);
        }
    }

    fn clear(&mut self) {
        self.per_video_until.clear();
        self.global_until = None;
    }
}

struct PrefetchError {
    message: String,
    global_backoff: bool,
}

async fn prefetch_to_cache(
    ytdlp_path: &Path,
    cache_dir: &Path,
    video_id: &str,
    cookies_browser: &str,
    cookies_file: &Path,
) -> std::result::Result<(), PrefetchError> {
    std::fs::create_dir_all(cache_dir).map_err(|err| PrefetchError {
        message: format!("create media cache dir: {err}"),
        global_backoff: false,
    })?;
    let target = cached_media_path(cache_dir, video_id);
    if target.is_file() {
        return Ok(());
    }
    let tmp = cache_dir.join(format!(
        ".{}.{}.part.mp4",
        sanitize_video_id(video_id),
        uuid::Uuid::new_v4()
    ));

    let youtube_url = format!("https://www.youtube.com/watch?v={video_id}");
    let mut cmd = Command::new(ytdlp_path);
    cmd.args([
        "--no-playlist",
        "--quiet",
        "--no-warnings",
        "--no-part",
        "-f",
        "18/best[height<=480][acodec!=none]/best[acodec!=none]/bestaudio",
    ]);
    apply_ytdlp_cookies_args(&mut cmd, cookies_browser, cookies_file);
    cmd.arg("-o").arg(&tmp);
    if let Some(deno) = locate_bundled_deno() {
        cmd.args(["--js-runtimes", &format!("deno:{}", deno.display())]);
    }
    cmd.arg(&youtube_url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = match tokio::time::timeout(PREFETCH_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(PrefetchError {
                message: format!("run yt-dlp prefetch: {err}"),
                global_backoff: false,
            });
        }
        Err(_) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(PrefetchError {
                message: "yt-dlp prefetch timed out".to_owned(),
                global_backoff: false,
            });
        }
    };

    if !output.status.success() || !tmp.is_file() {
        let _ = std::fs::remove_file(&tmp);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let global_backoff = is_global_prefetch_backoff_error(&stderr);
        let message = first_error_line(&stderr)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("yt-dlp prefetch exited with {}", output.status));
        return Err(PrefetchError {
            message,
            global_backoff,
        });
    }
    std::fs::rename(&tmp, &target).map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        PrefetchError {
            message: format!("commit prefetched track to cache: {err}"),
            global_backoff: false,
        }
    })?;
    prune_media_cache(cache_dir);
    tracing::info!(video_id = %video_id, "prefetched upcoming track into local cache");
    Ok(())
}

fn prune_media_cache(cache_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("mp4") {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    if files.len() <= MAX_CACHED_TRACKS {
        return;
    }
    files.sort_by_key(|(modified, _)| *modified);
    let to_remove = files.len().saturating_sub(MAX_CACHED_TRACKS);
    for (_, path) in files.into_iter().take(to_remove) {
        let _ = std::fs::remove_file(path);
    }
}

/// Converts a 0..=100 UI percentage to a perceptually smooth amplitude gain.
pub fn volume_to_linear(percent: u8) -> f32 {
    let normalized = f32::from(percent.min(100)) / 100.0;
    normalized * normalized
}

/// Finds `yt-dlp` from an explicit override, the app's managed `bin/` dir, or system `PATH`.
pub fn locate_ytdlp(override_path: &str, bin_dir: &Path) -> Option<PathBuf> {
    let trimmed = override_path.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_file() {
            return Some(p);
        }
    }
    locate_binary("yt-dlp", bin_dir)
}

/// Finds `ffmpeg` from the app's managed `bin/` dir or system `PATH`.
pub fn locate_ffmpeg(bin_dir: &Path) -> Option<PathBuf> {
    locate_binary("ffmpeg", bin_dir)
}

fn locate_binary(base_name: &str, bin_dir: &Path) -> Option<PathBuf> {
    let binary_name = if cfg!(target_os = "windows") {
        format!("{base_name}.exe")
    } else {
        base_name.to_owned()
    };

    // 1. Bundled sidecar next to the executable (Velopack package layout).
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        let bundled = exe_dir.join(&binary_name);
        if bundled.is_file() {
            return Some(bundled);
        }
        let bundled_sub = exe_dir.join("bin").join(&binary_name);
        if bundled_sub.is_file() {
            return Some(bundled_sub);
        }
    }

    // 2. Managed per-user bin directory.
    let managed = bin_dir.join(&binary_name);
    if managed.is_file() {
        return Some(managed);
    }

    // 3. System PATH.
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(&binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn locate_bundled_deno() -> Option<PathBuf> {
    let binary_name = if cfg!(target_os = "windows") {
        "deno.exe"
    } else {
        "deno"
    };
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    [
        exe_dir.join(binary_name),
        exe_dir.join("bin").join(binary_name),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

/// Downloads the official standalone `yt-dlp` release binary into `bin_dir`.
pub async fn download_managed_ytdlp(http: &reqwest::Client, bin_dir: &Path) -> Result<PathBuf> {
    let (asset, target_name) = if cfg!(target_os = "windows") {
        ("yt-dlp.exe", "yt-dlp.exe")
    } else if cfg!(target_os = "macos") {
        ("yt-dlp_macos", "yt-dlp")
    } else {
        ("yt-dlp_linux", "yt-dlp")
    };

    let url = format!("https://github.com/yt-dlp/yt-dlp/releases/latest/download/{asset}");
    let response = http
        .get(&url)
        .send()
        .await
        .context("failed to download yt-dlp")?;
    if !response.status().is_success() {
        bail!("yt-dlp download failed with HTTP {}", response.status());
    }
    let bytes = response.bytes().await.context("read yt-dlp binary")?;

    std::fs::create_dir_all(bin_dir)?;
    let target = bin_dir.join(target_name);
    std::fs::write(&target, &bytes)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&target)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&target, perms)?;
    }

    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_curve_is_monotonic_and_bounded() {
        assert_eq!(volume_to_linear(0), 0.0);
        assert!((volume_to_linear(50) - 0.25).abs() < f32::EPSILON);
        assert_eq!(volume_to_linear(100), 1.0);
        assert_eq!(volume_to_linear(150), 1.0);
    }

    #[test]
    fn buffered_pcm_source_outputs_silence_on_empty_and_ends_on_close() {
        let (tx, rx) = std_mpsc::sync_channel(4);
        let clock = Arc::new(PlaybackClock::new(0.0));
        let mut src = BufferedPcmSource::new(
            rx,
            AUDIO_SAMPLE_RATE,
            AUDIO_CHANNELS,
            Arc::clone(&clock),
            Arc::new(DuckingState::new()),
        );

        // Empty channel yields silence without blocking.
        assert_eq!(src.next(), Some(0.0));
        assert!(tx.send(vec![0.5, -0.5]).is_ok());
        assert_eq!(src.next(), Some(0.5));
        assert_eq!(src.next(), Some(-0.5));
        assert_eq!(clock.played_frames.load(Ordering::Relaxed), 1);

        drop(tx);
        assert_eq!(src.next(), None);
    }

    #[test]
    fn classifies_youtube_bot_check_and_unavailable_errors() {
        let (kind, msg) = classify_playback_failure(
            "ERROR: [youtube] SRXH9AbT280: Sign in to confirm you’re not a bot. Use --cookies-from-browser",
            "Error opening input file pipe:0.",
            "media stream ended before audio started",
        );
        assert_eq!(kind, PlaybackFailureKind::YouTubeBotCheck);
        assert!(msg.to_lowercase().contains("bot check"));

        let (kind, _) = classify_playback_failure(
            "ERROR: [youtube] abc123: Video unavailable. This video is private",
            "",
            "",
        );
        assert_eq!(kind, PlaybackFailureKind::VideoUnavailable);

        let (kind, msg) = classify_playback_failure(
            "ERROR: [youtube] _VC6EDQ8pL8: Video unavailable. This content isn't available, try again later.\nThe current session has been rate-limited by YouTube for up to an hour.",
            "",
            "",
        );
        assert_eq!(kind, PlaybackFailureKind::YouTubeRateLimited);
        assert!(msg.to_lowercase().contains("rate-limited"));

        let (kind, msg) = classify_playback_failure("", "Connection reset by peer", "fallback");
        assert_eq!(kind, PlaybackFailureKind::Other);
        assert_eq!(msg, "Connection reset by peer");
    }

    #[test]
    fn prefetch_backoff_respects_per_video_global_and_clear() {
        let mut backoff = PrefetchBackoff::default();
        let t0 = Instant::now();

        assert!(!backoff.should_skip("vidA", t0));
        backoff.record_failure("vidA".to_owned(), false, t0);
        assert!(backoff.should_skip("vidA", t0 + Duration::from_secs(60)));
        assert!(!backoff.should_skip("vidB", t0 + Duration::from_secs(60)));
        assert!(!backoff.should_skip(
            "vidA",
            t0 + PREFETCH_VIDEO_COOLDOWN + Duration::from_secs(1)
        ));

        backoff.record_failure("vidB".to_owned(), true, t0);
        assert!(backoff.should_skip("vidC", t0 + Duration::from_secs(60)));
        assert!(!backoff.should_skip(
            "vidC",
            t0 + PREFETCH_GLOBAL_COOLDOWN + Duration::from_secs(1)
        ));

        backoff.record_failure("vidD".to_owned(), true, t0);
        backoff.clear();
        assert!(!backoff.should_skip("vidD", t0 + Duration::from_secs(1)));
        assert!(!backoff.should_skip("vidE", t0 + Duration::from_secs(1)));
    }

    #[test]
    fn detects_rate_limit_and_bot_check_as_global_prefetch_backoff() {
        assert!(is_global_prefetch_backoff_error(
            "ERROR: [youtube] _VC6EDQ8pL8: Video unavailable.\nThe current session has been rate-limited by YouTube for up to an hour."
        ));
        assert!(is_global_prefetch_backoff_error(
            "ERROR: [youtube] abc: Sign in to confirm you’re not a bot"
        ));
        assert!(!is_global_prefetch_backoff_error(
            "ERROR: [youtube] abc: Private video. Sign in if you've been granted access"
        ));
    }

    #[tokio::test]
    #[ignore = "requires network, yt-dlp, and ffmpeg"]
    async fn streams_video_and_audio_from_youtube() -> Result<()> {
        let ytdlp = locate_ytdlp("", Path::new("/nonexistent")).context("yt-dlp not in PATH")?;
        let ffmpeg = locate_ffmpeg(Path::new("/nonexistent")).context("ffmpeg not in PATH")?;
        let clock = Arc::new(PlaybackClock::new(104.0));
        let (audio_tx, audio_rx) = std_mpsc::channel();
        let (frame_tx, mut frame_rx) = watch::channel(None);
        let (overlay_tx, _) = broadcast::channel(4);
        let (latest_jpeg_tx, _) = watch::channel(None);

        let clock_clone = Arc::clone(&clock);
        let task = tokio::spawn(async move {
            let _ = run_ffmpeg_av_pipeline(
                &ytdlp,
                &ffmpeg,
                "r6L-GUOAhGo",
                None,
                Path::new("/tmp/twir-desktop-test-cache"),
                "",
                Path::new("/nonexistent"),
                false,
                104.0,
                0.5,
                clock_clone,
                audio_tx,
                frame_tx,
                overlay_tx,
                latest_jpeg_tx,
            )
            .await;
        });

        let got_frame = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                frame_rx.changed().await.ok()?;
                if frame_rx.borrow().is_some() {
                    return Some(());
                }
            }
        })
        .await
        .ok()
        .flatten();

        clock.cancelled.store(true, Ordering::Relaxed);
        task.abort();

        assert!(
            got_frame.is_some(),
            "expected at least one decoded BGRA video frame"
        );
        assert!(
            audio_rx.try_recv().is_ok(),
            "expected StartBuffered audio command"
        );
        Ok(())
    }
}
