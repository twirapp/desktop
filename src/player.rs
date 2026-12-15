//! Native 100% in-process Rust YouTube audio + video player — zero `yt-dlp`, zero `ffmpeg`,
//! zero WebView, zero child processes.
//!
//! - Resolves YouTube streams directly via InnerTube (`src/innertube.rs`) + embedded QuickJS EJS
//!   solver (`src/ejs.rs`) + native Zen/Firefox/`cookies.txt` loader (`src/cookies.rs`).
//! - Decodes Opus (`itag 251`, via `rusty-opus`) and AAC/MP4/MP3/Vorbis/FLAC (via `symphonia`)
//!   over bounded-memory HTTP range requests (`src/stream.rs`), applying YouTube `loudnessDb`
//!   normalization and real-time mic auto-ducking inside a non-blocking `rodio` PCM source.
//! - Decodes H.264 fragmented-MP4 video frames on the CPU via `openh264` (`src/video.rs`) only
//!   when in-app video or an OBS Browser Source overlay is active, paced to the master audio clock.

use std::collections::HashMap;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use gpui_kit::RenderImage;
use rodio::cpal::traits::{DeviceTrait as _, HostTrait as _};
use rodio::{DeviceSinkBuilder, Player, Source};
use rusty_opus::OpusDecoder;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, CODEC_TYPE_OPUS, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;
use tokio::sync::{broadcast, mpsc, watch};

use crate::cookies;
use crate::ducking::DuckingState;
use crate::innertube::{
    AudioFormatKind, InnerTubeRefusal, InnerTubeResolver, ResolvedAudio, ResolvedTrack,
    loudness_normalization_gain,
};
use crate::stream::HttpRangeReader;
use crate::video;

pub use crate::cookies::{COOKIES_SOURCE_FILE, YOUTUBE_COOKIE_BROWSERS};

const PCM_CHUNK_SAMPLES: usize = 4_096;
/// Pre-decoded PCM chunks buffered ahead of the audio callback (~2.7 seconds at 48 kHz stereo).
const PCM_QUEUE_CAPACITY: usize = 64;
const AUDIO_POLL_INTERVAL: Duration = Duration::from_millis(120);

pub const VIDEO_WIDTH: u32 = 640;
pub const VIDEO_HEIGHT: u32 = 360;
const MAX_VIDEO_HEIGHT: u32 = 480;

const PREFETCH_CACHE_TTL: Duration = Duration::from_secs(20 * 60);
const PREFETCH_VIDEO_COOLDOWN: Duration = Duration::from_secs(15 * 60);
const PREFETCH_GLOBAL_COOLDOWN: Duration = Duration::from_secs(15 * 60);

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
    /// Human-readable source label for the active/last track (e.g. "InnerTube WebMusic").
    pub engine_source: Option<String>,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            video_id: None,
            status: PlaybackStatus::Idle,
            position_secs: 0.0,
            volume: 50,
            engine_source: None,
        }
    }
}

/// High-level cause of a media playback failure so the UI can decide how to recover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackFailureKind {
    /// YouTube refused anonymous extraction ("Sign in to confirm you're not a bot").
    YouTubeBotCheck,
    /// YouTube rate-limited the current IP/session (HTTP 429 / "rate-limited by YouTube").
    YouTubeRateLimited,
    /// Video is unavailable, private, geo-blocked, or age-restricted.
    VideoUnavailable,
    /// Any other network, decoder, or audio-device failure.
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

impl From<anyhow::Error> for PipelineError {
    fn from(err: anyhow::Error) -> Self {
        if let Some(refusal) = err.downcast_ref::<InnerTubeRefusal>() {
            let text = format!("{}: {}", refusal.status, refusal.reason);
            let (kind, message) = classify_playback_failure(&text, "", &text);
            return Self { kind, message };
        }
        let msg = format!("{err:#}");
        let (kind, message) = classify_playback_failure(&msg, "", &msg);
        Self { kind, message }
    }
}

/// Returns `true` when error text indicates a YouTube session/IP rate-limit or VPN IP block.
pub(crate) fn is_rate_limit_error(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("rate-limited")
        || lower.contains("rate limited")
        || lower.contains("too many requests")
        || lower.contains("http error 429")
        || lower.contains("429 too many")
        || lower.contains("automated queries")
        || lower.contains("we're sorry")
        || (lower.contains("403 forbidden") && lower.contains("youtubei/v1/player"))
}

/// Returns `true` when a prefetch error affects all YouTube requests (rate-limit or bot check)
/// and should pause background prefetching globally rather than only for one video.
fn is_global_prefetch_backoff_error(text: &str) -> bool {
    if is_rate_limit_error(text) {
        return true;
    }
    matches!(
        classify_playback_failure(text, "", "").0,
        PlaybackFailureKind::YouTubeBotCheck | PlaybackFailureKind::YouTubeRateLimited
    )
}

/// Classifies InnerTube / HTTP / decoder error text into a structured failure kind and message.
pub(crate) fn classify_playback_failure(
    primary: &str,
    secondary: &str,
    fallback: &str,
) -> (PlaybackFailureKind, String) {
    let combined = format!("{primary}\n{fallback}").to_lowercase();
    if is_rate_limit_error(&combined) {
        return (
            PlaybackFailureKind::YouTubeRateLimited,
            "YouTube rate-limited this session — wait a bit or switch cookies/network".to_owned(),
        );
    }
    if (combined.contains("confirm you") && combined.contains("not a bot"))
        || combined.contains("login_required")
        || combined.contains("sign in to confirm")
    {
        return (
            PlaybackFailureKind::YouTubeBotCheck,
            "YouTube requested sign-in (bot check)".to_owned(),
        );
    }
    if combined.contains("video unavailable")
        || combined.contains("private video")
        || combined.contains("has been removed")
        || combined.contains("members-only")
        || combined.contains("confirm your age")
        || combined.contains("not made this video available in your country")
        || combined.contains("this video is not available")
        || combined.contains("unplayable")
    {
        let line = first_error_line(primary).unwrap_or("Video is unavailable on YouTube");
        return (PlaybackFailureKind::VideoUnavailable, line.to_owned());
    }
    let detail = first_error_line(primary)
        .or_else(|| first_error_line(secondary))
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

fn first_error_line(text: &str) -> Option<&str> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.strip_prefix("ERROR:").map(str::trim).unwrap_or(line))
}

/// Shared sample-accurate audio clock used to pace OpenH264 video frames in lockstep with audio.
pub(crate) struct PlaybackClock {
    base_ms: AtomicU64,
    played_frames: AtomicU64,
    sample_rate: AtomicU64,
    started: AtomicBool,
    finished_cleanly: AtomicBool,
    pub(crate) paused: AtomicBool,
    pub(crate) cancelled: Arc<AtomicBool>,
}

impl PlaybackClock {
    fn new(start_position_secs: f64) -> Self {
        Self {
            base_ms: AtomicU64::new((start_position_secs.max(0.0) * 1000.0) as u64),
            played_frames: AtomicU64::new(0),
            sample_rate: AtomicU64::new(48_000),
            started: AtomicBool::new(false),
            finished_cleanly: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn set_sample_rate(&self, sample_rate: u32) {
        if sample_rate > 0 {
            self.sample_rate
                .store(u64::from(sample_rate), Ordering::Relaxed);
        }
    }

    pub(crate) fn position_secs(&self) -> f64 {
        let base = self.base_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let rate = self.sample_rate.load(Ordering::Relaxed).max(1) as f64;
        let played = self.played_frames.load(Ordering::Relaxed) as f64 / rate;
        base + played
    }

    fn is_started(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }

    fn mark_finished_cleanly(&self) {
        self.finished_cleanly.store(true, Ordering::Release);
    }

    fn is_finished_cleanly(&self) -> bool {
        self.finished_cleanly.load(Ordering::Acquire)
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Non-blocking PCM source fed by the background Rust audio decoder.
struct BufferedPcmSource {
    rx: std_mpsc::Receiver<Vec<f32>>,
    current: Vec<f32>,
    cursor: usize,
    sample_rate: u32,
    channels: u16,
    channel_phase: u16,
    clock: Arc<PlaybackClock>,
    ducking: Arc<DuckingState>,
    finished: bool,
}

impl BufferedPcmSource {
    fn new(
        rx: std_mpsc::Receiver<Vec<f32>>,
        sample_rate: u32,
        channels: u16,
        clock: Arc<PlaybackClock>,
        ducking: Arc<DuckingState>,
    ) -> Self {
        clock.set_sample_rate(sample_rate);
        Self {
            rx,
            current: Vec::new(),
            cursor: 0,
            sample_rate,
            channels: channels.max(1),
            channel_phase: 0,
            clock,
            ducking,
            finished: false,
        }
    }
}

impl Iterator for BufferedPcmSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        while self.cursor >= self.current.len() {
            match self.rx.try_recv() {
                Ok(chunk) if chunk.is_empty() => continue,
                Ok(chunk) => {
                    self.clock.started.store(true, Ordering::Relaxed);
                    self.current = chunk;
                    self.cursor = 0;
                    break;
                }
                Err(std_mpsc::TryRecvError::Empty) => {
                    // Never block the real-time OS audio callback: emit silence on jitter.
                    return Some(0.0);
                }
                Err(std_mpsc::TryRecvError::Disconnected) => {
                    self.finished = true;
                    return None;
                }
            }
        }
        let sample = self.current[self.cursor];
        self.cursor += 1;
        self.channel_phase += 1;
        if self.channel_phase >= self.channels {
            self.channel_phase = 0;
            self.clock.played_frames.fetch_add(1, Ordering::Relaxed);
        }
        let duck_gain = self.ducking.gain();
        Some(sample * duck_gain)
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
    SetCookiesBrowser(String),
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
    Stop {
        clear_snapshot: bool,
    },
    SetVolume(f32),
    SetOutputDevice(Option<String>),
}

/// Handle to the native in-process media engine (audio + OpenH264 video + OBS overlay feed).
#[derive(Clone)]
pub struct NativeAudioPlayer {
    ctrl_tx: mpsc::UnboundedSender<ControlCmd>,
    snapshot_rx: watch::Receiver<PlayerSnapshot>,
    video_frame_rx: watch::Receiver<Option<Arc<RenderImage>>>,
    overlay_frame_tx: broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_rx: watch::Receiver<Option<Arc<Vec<u8>>>>,
}

impl NativeAudioPlayer {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        cache_dir: PathBuf,
        cookies_file: PathBuf,
        ducking: Arc<DuckingState>,
        initial_volume: u8,
        initial_video_enabled: bool,
        initial_normalize: bool,
        preferred_device: Option<String>,
        initial_cookies_browser: String,
    ) -> (Self, mpsc::UnboundedReceiver<PlayerEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let initial_snapshot = PlayerSnapshot {
            volume: initial_volume.min(100),
            ..Default::default()
        };
        let (snapshot_tx, snapshot_rx) = watch::channel(initial_snapshot);
        let (video_frame_tx, video_frame_rx) = watch::channel(None);
        let (overlay_frame_tx, _) = broadcast::channel(8);
        let (latest_jpeg_tx, latest_jpeg_rx) = watch::channel(None);
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let (audio_tx, audio_rx) = std_mpsc::channel();

        let audio_snap_tx = snapshot_tx.clone();
        let audio_event_tx = event_tx.clone();
        let audio_frame_tx = video_frame_tx.clone();
        let _ = std::thread::Builder::new()
            .name("twir-audio-engine".to_owned())
            .spawn(move || {
                run_audio_thread(
                    audio_rx,
                    audio_snap_tx,
                    audio_event_tx,
                    audio_frame_tx,
                    ducking,
                    preferred_device,
                );
            });

        let overlay_tx_for_loop = overlay_frame_tx.clone();
        rt.spawn(run_control_loop(
            ctrl_rx,
            audio_tx,
            snapshot_tx,
            video_frame_tx,
            overlay_tx_for_loop,
            latest_jpeg_tx,
            event_tx,
            cache_dir,
            cookies_file,
            initial_volume.min(100),
            initial_video_enabled,
            initial_normalize,
            initial_cookies_browser,
        ));

        (
            Self {
                ctrl_tx,
                snapshot_rx,
                video_frame_rx,
                overlay_frame_tx,
                latest_jpeg_rx,
            },
            event_rx,
        )
    }

    pub fn play(&self, video_id: String, start_position_secs: f64) {
        let _ = self.ctrl_tx.send(ControlCmd::Play {
            video_id,
            start_position_secs,
        });
    }

    pub fn prefetch(&self, video_id: String) {
        let _ = self.ctrl_tx.send(ControlCmd::Prefetch { video_id });
    }

    pub fn pause(&self) {
        let _ = self.ctrl_tx.send(ControlCmd::Pause);
    }

    pub fn resume(&self) {
        let _ = self.ctrl_tx.send(ControlCmd::Resume);
    }

    pub fn stop(&self) {
        let _ = self.ctrl_tx.send(ControlCmd::Stop);
    }

    pub fn set_volume(&self, volume: u8) {
        let _ = self.ctrl_tx.send(ControlCmd::SetVolume(volume.min(100)));
    }

    pub fn seek(&self, position_secs: f64) {
        let _ = self.ctrl_tx.send(ControlCmd::Seek(position_secs.max(0.0)));
    }

    pub fn set_video_enabled(&self, enabled: bool) {
        let _ = self.ctrl_tx.send(ControlCmd::SetVideoEnabled(enabled));
    }

    pub fn set_normalize(&self, enabled: bool) {
        let _ = self.ctrl_tx.send(ControlCmd::SetNormalize(enabled));
    }

    pub fn set_output_device(&self, device_name: Option<String>) {
        let _ = self.ctrl_tx.send(ControlCmd::SetOutputDevice(device_name));
    }

    pub fn set_cookies_browser(&self, browser: String) {
        let _ = self.ctrl_tx.send(ControlCmd::SetCookiesBrowser(browser));
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        self.snapshot_rx.borrow().clone()
    }

    pub fn latest_video_frame(&self) -> Option<Arc<RenderImage>> {
        self.video_frame_rx.borrow().clone()
    }

    pub fn subscribe_overlay_frames(&self) -> broadcast::Receiver<Arc<Vec<u8>>> {
        self.overlay_frame_tx.subscribe()
    }

    pub fn latest_overlay_jpeg(&self) -> Option<Arc<Vec<u8>>> {
        self.latest_jpeg_rx.borrow().clone()
    }

    pub fn overlay_viewer_count(&self) -> usize {
        self.overlay_frame_tx.receiver_count()
    }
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

type PrefetchCache = Arc<Mutex<HashMap<String, (ResolvedTrack, Instant)>>>;
type VideoTaskSlot = Arc<Mutex<Option<(Arc<AtomicBool>, tokio::task::JoinHandle<()>)>>>;
type ActiveResolvedSlot = Arc<Mutex<Option<(String, ResolvedTrack)>>>;

fn stop_video_slot(
    slot: &VideoTaskSlot,
    frame_tx: &watch::Sender<Option<Arc<RenderImage>>>,
    jpeg_tx: &watch::Sender<Option<Arc<Vec<u8>>>>,
    clear_overlay_jpeg: bool,
) {
    if let Ok(mut guard) = slot.lock()
        && let Some((v_cancel, handle)) = guard.take()
    {
        v_cancel.store(true, Ordering::Release);
        handle.abort();
    }
    let _ = frame_tx.send(None);
    if clear_overlay_jpeg {
        let _ = jpeg_tx.send(None);
    }
}

fn is_video_slot_running(slot: &VideoTaskSlot) -> bool {
    slot.lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|(_, h)| !h.is_finished()))
        .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
fn spawn_video_into_slot(
    slot: &VideoTaskSlot,
    http: reqwest::Client,
    video_id: String,
    vid_stream: crate::innertube::ResolvedVideo,
    start_position_secs: f64,
    clock: Arc<PlaybackClock>,
    render_ui_video: Arc<AtomicBool>,
    video_frame_tx: watch::Sender<Option<Arc<RenderImage>>>,
    overlay_frame_tx: broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
) {
    stop_video_slot(slot, &video_frame_tx, &latest_jpeg_tx, false);
    let v_cancel = Arc::new(AtomicBool::new(false));
    let v_cancel_task = Arc::clone(&v_cancel);
    let handle = tokio::spawn(async move {
        if let Err(err) = video::run_h264_video_pipeline(
            http,
            vid_stream,
            start_position_secs,
            clock,
            v_cancel_task,
            render_ui_video,
            video_frame_tx,
            overlay_frame_tx,
            latest_jpeg_tx,
        )
        .await
        {
            tracing::debug!(video_id = %video_id, error = %err, "OpenH264 video pipeline stopped");
        }
    });
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((v_cancel, handle));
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
    cache_dir: PathBuf,
    cookies_file: PathBuf,
    mut volume: u8,
    mut video_enabled: bool,
    mut normalize: bool,
    mut cookies_browser: String,
) {
    let resolver = InnerTubeResolver::new(&cache_dir);
    let mut active_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut active_clock: Option<Arc<PlaybackClock>> = None;
    let mut active_video_id: Option<String> = None;
    let active_resolved: ActiveResolvedSlot = Arc::new(Mutex::new(None));
    let video_slot: VideoTaskSlot = Arc::new(Mutex::new(None));
    let render_ui_video_flag = Arc::new(AtomicBool::new(video_enabled));
    let mut prefetch_in_flight: Option<(String, tokio::task::JoinHandle<()>)> = None;
    let prefetch_backoff = Arc::new(Mutex::new(PrefetchBackoff::default()));
    let prefetched_tracks: PrefetchCache = Arc::new(Mutex::new(HashMap::new()));

    let cancel_active = |task: &mut Option<tokio::task::JoinHandle<()>>,
                         clock: &mut Option<Arc<PlaybackClock>>,
                         vslot: &VideoTaskSlot,
                         frame_tx: &watch::Sender<Option<Arc<RenderImage>>>,
                         jpeg_tx: &watch::Sender<Option<Arc<Vec<u8>>>>| {
        if let Some(c) = clock.take() {
            c.cancelled.store(true, Ordering::Release);
        }
        if let Some(handle) = task.take() {
            handle.abort();
        }
        stop_video_slot(vslot, frame_tx, jpeg_tx, true);
    };

    while let Some(cmd) = ctrl_rx.recv().await {
        match cmd {
            ControlCmd::Prefetch { video_id } => {
                if video_id.trim().is_empty() {
                    continue;
                }
                if let Ok(mut map) = prefetched_tracks.lock() {
                    map.retain(|_, (_, ts)| ts.elapsed() < PREFETCH_CACHE_TTL);
                    if map.contains_key(&video_id) {
                        continue;
                    }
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
                let resolver_c = Arc::clone(&resolver);
                let vid = video_id.clone();
                let cookies = cookies_browser.clone();
                let cfile = cookies_file.clone();
                let need_video = video_enabled || overlay_frame_tx.receiver_count() > 0;
                let backoff = Arc::clone(&prefetch_backoff);
                let cache = Arc::clone(&prefetched_tracks);
                let handle = tokio::spawn(async move {
                    match resolver_c
                        .resolve(&vid, need_video, MAX_VIDEO_HEIGHT, &cookies, &cfile)
                        .await
                    {
                        Ok(track) => {
                            if let Ok(mut map) = cache.lock() {
                                map.insert(vid.clone(), (track, Instant::now()));
                            }
                            tracing::debug!(video_id = %vid, "prefetched upcoming track metadata");
                        }
                        Err(err) => {
                            let msg = format!("{err:#}");
                            let global = is_global_prefetch_backoff_error(&msg);
                            if let Ok(mut guard) = backoff.lock() {
                                guard.record_failure(vid.clone(), global, Instant::now());
                            }
                            tracing::warn!(
                                video_id = %vid,
                                global_backoff = global,
                                error = %msg,
                                "background prefetch failed; cooling down"
                            );
                        }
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
                    &video_slot,
                    &video_frame_tx,
                    &latest_jpeg_tx,
                );
                let _ = audio_tx.send(AudioThreadCmd::Stop {
                    clear_snapshot: false,
                });

                snapshot_tx.send_modify(|snap| {
                    snap.video_id = Some(video_id.clone());
                    snap.status = PlaybackStatus::Loading(video_id.clone());
                    snap.position_secs = start_position_secs.max(0.0);
                });

                let clock = Arc::new(PlaybackClock::new(start_position_secs));
                active_clock = Some(Arc::clone(&clock));
                active_video_id = Some(video_id.clone());
                if let Ok(mut guard) = active_resolved.lock() {
                    *guard = None;
                }

                let pre_resolved = prefetched_tracks
                    .lock()
                    .ok()
                    .and_then(|mut map| map.remove(&video_id))
                    .and_then(|(track, ts)| (ts.elapsed() < PREFETCH_CACHE_TTL).then_some(track));

                let vol_f32 = volume_to_linear(volume);
                let resolver_c = Arc::clone(&resolver);
                let audio_tx_c = audio_tx.clone();
                let snap_tx_c = snapshot_tx.clone();
                let frame_tx_c = video_frame_tx.clone();
                let overlay_tx_c = overlay_frame_tx.clone();
                let latest_jpeg_c = latest_jpeg_tx.clone();
                let ev_tx_c = event_tx.clone();
                let backoff_c = Arc::clone(&prefetch_backoff);
                let cache_c = Arc::clone(&prefetched_tracks);
                let active_resolved_c = Arc::clone(&active_resolved);
                let video_slot_c = Arc::clone(&video_slot);
                let render_ui_video_c = Arc::clone(&render_ui_video_flag);
                let cookies_c = cookies_browser.clone();
                let cfile_c = cookies_file.clone();
                let need_video = video_enabled || overlay_frame_tx.receiver_count() > 0;
                let normalize_now = normalize;

                active_task = Some(tokio::spawn(async move {
                    let resolved = match pre_resolved {
                        Some(track) if !need_video || track.video.is_some() => Ok(track),
                        _ => {
                            resolver_c
                                .resolve(
                                    &video_id,
                                    need_video,
                                    MAX_VIDEO_HEIGHT,
                                    &cookies_c,
                                    &cfile_c,
                                )
                                .await
                        }
                    };

                    let track = match resolved {
                        Ok(track) => {
                            // Keep resolved URL cached briefly for instant seek and video toggle.
                            if let Ok(mut map) = cache_c.lock() {
                                map.insert(video_id.clone(), (track.clone(), Instant::now()));
                            }
                            if !clock.is_cancelled()
                                && let Ok(mut guard) = active_resolved_c.lock()
                            {
                                *guard = Some((video_id.clone(), track.clone()));
                            }
                            snap_tx_c.send_modify(|snap| {
                                snap.engine_source = Some(track.source.to_owned());
                            });
                            track
                        }
                        Err(err) => {
                            clock.cancelled.store(true, Ordering::Release);
                            let p_err = PipelineError::from(err);
                            record_pipeline_failure(
                                &backoff_c, &snap_tx_c, &ev_tx_c, video_id, p_err,
                            );
                            return;
                        }
                    };

                    let track_source = track.source;
                    if let Err(err) = run_in_process_media_pipeline(
                        resolver_c.http().clone(),
                        &video_id,
                        track,
                        start_position_secs,
                        vol_f32,
                        normalize_now,
                        Arc::clone(&render_ui_video_c),
                        Arc::clone(&clock),
                        Arc::clone(&video_slot_c),
                        audio_tx_c.clone(),
                        frame_tx_c.clone(),
                        overlay_tx_c.clone(),
                        latest_jpeg_c.clone(),
                    )
                    .await
                    {
                        // If a VISIONOS (or cached) stream hits HTTP 403 mid-track, recover once
                        // via TVHTML5 from the live playback position instead of skipping the song.
                        if !clock.is_cancelled()
                            && err.message.contains("HTTP 403")
                            && track_source == "InnerTube visionOS"
                        {
                            let resume_pos = clock.position_secs().max(start_position_secs);
                            tracing::warn!(
                                video_id = %video_id,
                                resume_pos = resume_pos,
                                error = %err.message,
                                "mid-track HTTP 403 on VISIONOS; recovering via TVHTML5"
                            );
                            if let Ok(mut map) = cache_c.lock() {
                                map.remove(&video_id);
                            }
                            match resolver_c
                                .resolve_without_visionos(
                                    &video_id,
                                    need_video,
                                    MAX_VIDEO_HEIGHT,
                                    &cookies_c,
                                    &cfile_c,
                                )
                                .await
                            {
                                Ok(fallback_track) => {
                                    if !clock.is_cancelled() {
                                        if let Ok(mut map) = cache_c.lock() {
                                            map.insert(
                                                video_id.clone(),
                                                (fallback_track.clone(), Instant::now()),
                                            );
                                        }
                                        if let Ok(mut guard) = active_resolved_c.lock() {
                                            *guard =
                                                Some((video_id.clone(), fallback_track.clone()));
                                        }
                                        snap_tx_c.send_modify(|snap| {
                                            snap.engine_source =
                                                Some(fallback_track.source.to_owned());
                                        });
                                        if let Err(err2) = run_in_process_media_pipeline(
                                            resolver_c.http().clone(),
                                            &video_id,
                                            fallback_track,
                                            resume_pos,
                                            vol_f32,
                                            normalize_now,
                                            render_ui_video_c,
                                            clock,
                                            video_slot_c,
                                            audio_tx_c,
                                            frame_tx_c,
                                            overlay_tx_c,
                                            latest_jpeg_c,
                                        )
                                        .await
                                        {
                                            record_pipeline_failure(
                                                &backoff_c, &snap_tx_c, &ev_tx_c, video_id, err2,
                                            );
                                        }
                                    }
                                    return;
                                }
                                Err(fallback_err) => {
                                    tracing::warn!(
                                        video_id = %video_id,
                                        error = %fallback_err,
                                        "TVHTML5 mid-track 403 recovery failed"
                                    );
                                }
                            }
                        }
                        record_pipeline_failure(&backoff_c, &snap_tx_c, &ev_tx_c, video_id, err);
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
                    &video_slot,
                    &video_frame_tx,
                    &latest_jpeg_tx,
                );
                active_video_id = None;
                if let Ok(mut guard) = active_resolved.lock() {
                    *guard = None;
                }
                let _ = audio_tx.send(AudioThreadCmd::Stop {
                    clear_snapshot: true,
                });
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
                    let _ = audio_tx.send(AudioThreadCmd::Stop {
                        clear_snapshot: false,
                    });
                    cancel_active(
                        &mut active_task,
                        &mut active_clock,
                        &video_slot,
                        &video_frame_tx,
                        &latest_jpeg_tx,
                    );
                    let clock = Arc::new(PlaybackClock::new(secs));
                    active_clock = Some(Arc::clone(&clock));
                    let cached_track = active_resolved
                        .lock()
                        .ok()
                        .and_then(|guard| {
                            guard
                                .as_ref()
                                .filter(|(id, _)| id == &vid)
                                .map(|(_, t)| t.clone())
                        })
                        .or_else(|| {
                            prefetched_tracks
                                .lock()
                                .ok()
                                .and_then(|map| map.get(&vid).cloned())
                                .and_then(|(t, ts)| {
                                    (ts.elapsed() < PREFETCH_CACHE_TTL).then_some(t)
                                })
                        });

                    let vol_f32 = volume_to_linear(volume);
                    let resolver_c = Arc::clone(&resolver);
                    let audio_tx_c = audio_tx.clone();
                    let snap_tx_c = snapshot_tx.clone();
                    let frame_tx_c = video_frame_tx.clone();
                    let overlay_tx_c = overlay_frame_tx.clone();
                    let latest_jpeg_c = latest_jpeg_tx.clone();
                    let ev_tx_c = event_tx.clone();
                    let backoff_c = Arc::clone(&prefetch_backoff);
                    let active_resolved_c = Arc::clone(&active_resolved);
                    let video_slot_c = Arc::clone(&video_slot);
                    let render_ui_video_c = Arc::clone(&render_ui_video_flag);
                    let cookies_c = cookies_browser.clone();
                    let cfile_c = cookies_file.clone();
                    let need_video = video_enabled || overlay_frame_tx.receiver_count() > 0;
                    let normalize_now = normalize;

                    snapshot_tx.send_modify(|snap| {
                        snap.video_id = Some(vid.clone());
                        snap.status = PlaybackStatus::Loading(vid.clone());
                        snap.position_secs = secs.max(0.0);
                    });

                    active_task = Some(tokio::spawn(async move {
                        let track = match cached_track {
                            Some(t) if !need_video || t.video.is_some() => t,
                            _ => match resolver_c
                                .resolve(&vid, need_video, MAX_VIDEO_HEIGHT, &cookies_c, &cfile_c)
                                .await
                            {
                                Ok(t) => {
                                    if !clock.is_cancelled()
                                        && let Ok(mut guard) = active_resolved_c.lock()
                                    {
                                        *guard = Some((vid.clone(), t.clone()));
                                    }
                                    t
                                }
                                Err(err) => {
                                    clock.cancelled.store(true, Ordering::Release);
                                    record_pipeline_failure(
                                        &backoff_c,
                                        &snap_tx_c,
                                        &ev_tx_c,
                                        vid,
                                        PipelineError::from(err),
                                    );
                                    return;
                                }
                            },
                        };

                        if let Err(err) = run_in_process_media_pipeline(
                            resolver_c.http().clone(),
                            &vid,
                            track,
                            secs,
                            vol_f32,
                            normalize_now,
                            render_ui_video_c,
                            clock,
                            video_slot_c,
                            audio_tx_c,
                            frame_tx_c,
                            overlay_tx_c,
                            latest_jpeg_c,
                        )
                        .await
                        {
                            record_pipeline_failure(&backoff_c, &snap_tx_c, &ev_tx_c, vid, err);
                        }
                    }));
                }
            }
            ControlCmd::SetVideoEnabled(enabled) => {
                video_enabled = enabled;
                render_ui_video_flag.store(enabled, Ordering::Relaxed);
                if !enabled {
                    let _ = video_frame_tx.send(None);
                    // Only abort the OpenH264 decoder when no OBS overlay needs frames; audio
                    // stays completely untouched with zero rewind or pause.
                    if overlay_frame_tx.receiver_count() == 0 {
                        stop_video_slot(&video_slot, &video_frame_tx, &latest_jpeg_tx, false);
                    }
                } else if let (Some(vid), Some(clock)) = (&active_video_id, &active_clock)
                    && !clock.is_cancelled()
                    && !is_video_slot_running(&video_slot)
                {
                    let vid = vid.clone();
                    let clock = Arc::clone(clock);
                    let cached_video = active_resolved.lock().ok().and_then(|guard| {
                        guard
                            .as_ref()
                            .filter(|(id, _)| id == &vid)
                            .and_then(|(_, t)| t.video.clone())
                    });

                    if let Some(vid_stream) = cached_video {
                        spawn_video_into_slot(
                            &video_slot,
                            resolver.http().clone(),
                            vid,
                            vid_stream,
                            clock.position_secs(),
                            clock,
                            Arc::clone(&render_ui_video_flag),
                            video_frame_tx.clone(),
                            overlay_frame_tx.clone(),
                            latest_jpeg_tx.clone(),
                        );
                    } else {
                        // Track started while video was disabled: resolve the H.264 stream lazily
                        // in the background and attach it to the live audio clock without touching
                        // the audio pipeline.
                        let resolver_c = Arc::clone(&resolver);
                        let active_resolved_c = Arc::clone(&active_resolved);
                        let video_slot_c = Arc::clone(&video_slot);
                        let render_ui_video_c = Arc::clone(&render_ui_video_flag);
                        let frame_tx_c = video_frame_tx.clone();
                        let overlay_tx_c = overlay_frame_tx.clone();
                        let latest_jpeg_c = latest_jpeg_tx.clone();
                        let cookies_c = cookies_browser.clone();
                        let cfile_c = cookies_file.clone();
                        let v_cancel = Arc::new(AtomicBool::new(false));
                        let v_cancel_task = Arc::clone(&v_cancel);
                        let handle = tokio::spawn(async move {
                            match resolver_c
                                .resolve(&vid, true, MAX_VIDEO_HEIGHT, &cookies_c, &cfile_c)
                                .await
                            {
                                Ok(resolved) => {
                                    if clock.is_cancelled() || v_cancel_task.load(Ordering::Relaxed)
                                    {
                                        return;
                                    }
                                    if let Ok(mut guard) = active_resolved_c.lock() {
                                        *guard = Some((vid.clone(), resolved.clone()));
                                    }
                                    if let Some(ready_at) = resolved.available_at {
                                        wait_until_stream_ready(
                                            ready_at,
                                            &clock,
                                            Some(&v_cancel_task),
                                        )
                                        .await;
                                        if clock.is_cancelled()
                                            || v_cancel_task.load(Ordering::Relaxed)
                                        {
                                            return;
                                        }
                                    }
                                    if let Some(vid_stream) = resolved.video {
                                        let pos = clock.position_secs();
                                        if let Err(err) = video::run_h264_video_pipeline(
                                            resolver_c.http().clone(),
                                            vid_stream,
                                            pos,
                                            clock,
                                            v_cancel_task,
                                            render_ui_video_c,
                                            frame_tx_c,
                                            overlay_tx_c,
                                            latest_jpeg_c,
                                        )
                                        .await
                                        {
                                            tracing::debug!(
                                                video_id = %vid,
                                                error = %err,
                                                "lazy OpenH264 video pipeline stopped"
                                            );
                                        }
                                    }
                                }
                                Err(err) => {
                                    tracing::debug!(
                                        video_id = %vid,
                                        error = %err,
                                        "could not resolve video stream on toggle"
                                    );
                                }
                            }
                        });
                        if let Ok(mut guard) = video_slot_c.lock() {
                            *guard = Some((v_cancel, handle));
                        }
                    }
                }
            }
            ControlCmd::SetNormalize(enabled) => {
                normalize = enabled;
            }
            ControlCmd::SetOutputDevice(device_name) => {
                let _ = audio_tx.send(AudioThreadCmd::SetOutputDevice(device_name));
            }
            ControlCmd::SetCookiesBrowser(browser) => {
                cookies_browser = browser.trim().to_owned();
                if let Ok(mut guard) = prefetch_backoff.lock() {
                    guard.clear();
                }
                if let Ok(mut map) = prefetched_tracks.lock() {
                    map.clear();
                }
            }
        }
    }
}

fn record_pipeline_failure(
    backoff: &Arc<Mutex<PrefetchBackoff>>,
    snap_tx: &watch::Sender<PlayerSnapshot>,
    ev_tx: &mpsc::UnboundedSender<PlayerEvent>,
    video_id: String,
    err: PipelineError,
) {
    let global = matches!(
        err.kind,
        PlaybackFailureKind::YouTubeRateLimited | PlaybackFailureKind::YouTubeBotCheck
    );
    if let Ok(mut guard) = backoff.lock() {
        guard.record_failure(video_id.clone(), global, Instant::now());
    }
    tracing::warn!(video_id = %video_id, kind = ?err.kind, error = %err.message, "native media pipeline failed");
    snap_tx.send_modify(|snap| {
        snap.status = PlaybackStatus::Error(err.message.clone());
    });
    let _ = ev_tx.send(PlayerEvent::TrackFailed {
        video_id,
        kind: err.kind,
        reason: err.message,
    });
}

async fn wait_until_stream_ready(
    ready_at: Instant,
    clock: &PlaybackClock,
    video_cancelled: Option<&AtomicBool>,
) {
    let remaining = ready_at.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return;
    }
    tracing::debug!(
        wait_ms = remaining.as_millis() as u64,
        "waiting for YouTube TVHTML5 pre-roll ad lock to clear"
    );
    while Instant::now() < ready_at {
        if clock.is_cancelled() || video_cancelled.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return;
        }
        let step = ready_at
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        if step.is_zero() {
            break;
        }
        tokio::time::sleep(step).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_in_process_media_pipeline(
    http: reqwest::Client,
    video_id: &str,
    track: ResolvedTrack,
    start_position_secs: f64,
    volume: f32,
    normalize: bool,
    render_ui_video: Arc<AtomicBool>,
    clock: Arc<PlaybackClock>,
    video_slot: VideoTaskSlot,
    audio_tx: std_mpsc::Sender<AudioThreadCmd>,
    video_frame_tx: watch::Sender<Option<Arc<RenderImage>>>,
    overlay_frame_tx: broadcast::Sender<Arc<Vec<u8>>>,
    latest_jpeg_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
) -> std::result::Result<(), PipelineError> {
    if let Some(ready_at) = track.available_at {
        wait_until_stream_ready(ready_at, &clock, None).await;
        if clock.is_cancelled() {
            return Ok(());
        }
    }

    let want_video =
        render_ui_video.load(Ordering::Relaxed) || overlay_frame_tx.receiver_count() > 0;
    if want_video
        && !clock.is_cancelled()
        && let Some(vid_stream) = track.video
    {
        spawn_video_into_slot(
            &video_slot,
            http.clone(),
            video_id.to_owned(),
            vid_stream,
            start_position_secs,
            Arc::clone(&clock),
            render_ui_video,
            video_frame_tx.clone(),
            overlay_frame_tx,
            latest_jpeg_tx.clone(),
        );
    }

    let rt = tokio::runtime::Handle::current();
    let vid_owned = video_id.to_owned();
    let audio = track.audio;
    let norm_gain = if normalize {
        loudness_normalization_gain(audio.loudness_db)
    } else {
        1.0
    };
    let clock_a = Arc::clone(&clock);

    let audio_res = tokio::task::spawn_blocking(move || -> Result<()> {
        decode_audio_stream_to_pcm(
            rt,
            http,
            &vid_owned,
            audio,
            start_position_secs,
            volume,
            norm_gain,
            clock_a,
            audio_tx,
        )
    })
    .await
    .context("audio decoder thread panicked")
    .and_then(|inner| inner);

    if audio_res.is_err() || clock.is_cancelled() {
        clock.cancelled.store(true, Ordering::Release);
        stop_video_slot(&video_slot, &video_frame_tx, &latest_jpeg_tx, true);
    }

    audio_res.map_err(PipelineError::from)
}

#[allow(clippy::too_many_arguments)]
fn decode_audio_stream_to_pcm(
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    video_id: &str,
    audio: ResolvedAudio,
    start_position_secs: f64,
    volume: f32,
    norm_gain: f32,
    clock: Arc<PlaybackClock>,
    audio_tx: std_mpsc::Sender<AudioThreadCmd>,
) -> Result<()> {
    let reader = HttpRangeReader::open(
        rt,
        http,
        audio.url,
        audio.content_length,
        audio.user_agent,
        audio.cookie_header,
        Arc::clone(&clock.cancelled),
    )
    .context("open YouTube audio stream")?;

    let mut hint = Hint::new();
    match audio.kind {
        AudioFormatKind::OpusWebm => {
            hint.with_extension("webm");
        }
        AudioFormatKind::AacMp4 => {
            hint.with_extension("mp4");
        }
        AudioFormatKind::Other => {}
    }

    let mss = MediaSourceStream::new(Box::new(reader), Default::default());
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .context("probe audio container")?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .context("no supported audio track found")?
        .clone();
    let track_id = track.id;
    let codec_params = track.codec_params;

    if start_position_secs > 1.0 {
        let _ = format.seek(
            SeekMode::Coarse,
            SeekTo::Time {
                time: Time::from(start_position_secs),
                track_id: Some(track_id),
            },
        );
    }

    let sample_rate = codec_params.sample_rate.unwrap_or(48_000);
    let channels = codec_params
        .channels
        .map(|c| c.count().clamp(1, 2) as u16)
        .unwrap_or(2);

    let (pcm_tx, pcm_rx) = std_mpsc::sync_channel::<Vec<f32>>(PCM_QUEUE_CAPACITY);
    let _ = audio_tx.send(AudioThreadCmd::StartBuffered {
        video_id: video_id.to_owned(),
        rx: pcm_rx,
        sample_rate,
        channels,
        clock: Arc::clone(&clock),
        volume,
    });

    let decode_res = if codec_params.codec == CODEC_TYPE_OPUS {
        decode_opus_packets(
            format.as_mut(),
            track_id,
            sample_rate,
            channels,
            norm_gain,
            &clock,
            &pcm_tx,
        )
    } else {
        decode_symphonia_packets(
            format.as_mut(),
            track_id,
            &codec_params,
            norm_gain,
            &clock,
            &pcm_tx,
        )
    };

    match decode_res {
        Ok(()) => {
            if !clock.is_cancelled() {
                clock.mark_finished_cleanly();
            }
            Ok(())
        }
        Err(err) => {
            // Mark cancelled BEFORE dropping `pcm_tx` so `run_audio_thread` never mistakes a
            // mid-stream I/O or decode failure for a natural track end (`TrackFinished`).
            clock.cancelled.store(true, Ordering::Release);
            Err(err)
        }
    }
}

fn decode_opus_packets(
    format: &mut dyn symphonia::core::formats::FormatReader,
    track_id: u32,
    sample_rate: u32,
    channels: u16,
    norm_gain: f32,
    clock: &PlaybackClock,
    pcm_tx: &std_mpsc::SyncSender<Vec<f32>>,
) -> Result<()> {
    let ch = usize::from(channels.clamp(1, 2));
    let rate = match sample_rate {
        8_000 | 12_000 | 16_000 | 24_000 | 48_000 => sample_rate as i32,
        _ => 48_000,
    };
    let mut decoder = OpusDecoder::new(rate, ch)
        .map_err(|e| anyhow::anyhow!("initialize pure-Rust Opus decoder: {e:?}"))?;
    // Max Opus packet is 120 ms = 5760 samples/channel at 48 kHz.
    let mut frame_buf = vec![0.0f32; 5760 * ch];
    let mut chunk = Vec::with_capacity(PCM_CHUNK_SAMPLES);

    loop {
        if clock.is_cancelled() {
            break;
        }
        let packet = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::IoError(err)) if err.kind() == std::io::ErrorKind::Interrupted => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => continue,
            Err(err) => return Err(err).context("read Opus packet"),
        };
        if packet.track_id() != track_id || packet.buf().is_empty() {
            continue;
        }
        let samples_per_ch = match decoder.decode(packet.buf(), 5760, &mut frame_buf) {
            Ok(n) => n,
            Err(err) => {
                tracing::trace!(error = ?err, "skipping malformed Opus packet");
                continue;
            }
        };
        let total = samples_per_ch * ch;
        for &s in &frame_buf[..total] {
            chunk.push((s * norm_gain).clamp(-1.0, 1.0));
            if chunk.len() >= PCM_CHUNK_SAMPLES {
                let to_send = std::mem::replace(&mut chunk, Vec::with_capacity(PCM_CHUNK_SAMPLES));
                if pcm_tx.send(to_send).is_err() {
                    return Ok(());
                }
            }
        }
    }

    if !chunk.is_empty() && !clock.is_cancelled() {
        let _ = pcm_tx.send(chunk);
    }
    Ok(())
}

fn decode_symphonia_packets(
    format: &mut dyn symphonia::core::formats::FormatReader,
    track_id: u32,
    codec_params: &symphonia::core::codecs::CodecParameters,
    norm_gain: f32,
    clock: &PlaybackClock,
    pcm_tx: &std_mpsc::SyncSender<Vec<f32>>,
) -> Result<()> {
    let mut decoder = symphonia::default::get_codecs()
        .make(codec_params, &DecoderOptions::default())
        .context("initialize Symphonia audio decoder")?;

    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut chunk = Vec::with_capacity(PCM_CHUNK_SAMPLES);

    loop {
        if clock.is_cancelled() {
            break;
        }
        let packet = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::IoError(err)) if err.kind() == std::io::ErrorKind::Interrupted => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(err).context("read audio packet"),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(msg)) => {
                tracing::trace!(error = msg, "skipping corrupt audio frame");
                continue;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(err).context("decode audio packet"),
        };

        let spec = *decoded.spec();
        let buf = sample_buf
            .get_or_insert_with(|| SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        buf.copy_interleaved_ref(decoded);
        for &s in buf.samples() {
            chunk.push((s * norm_gain).clamp(-1.0, 1.0));
            if chunk.len() >= PCM_CHUNK_SAMPLES {
                let to_send = std::mem::replace(&mut chunk, Vec::with_capacity(PCM_CHUNK_SAMPLES));
                if pcm_tx.send(to_send).is_err() {
                    return Ok(());
                }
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
    let mut output_sink: Option<rodio::MixerDeviceSink> = None;
    let mut player: Option<Player> = None;
    let mut active_video_id: Option<String> = None;
    let mut active_clock: Option<Arc<PlaybackClock>> = None;
    let mut paused = false;
    let mut last_volume: f32 = 0.25;

    let close_audio = |player: &mut Option<Player>,
                       sink: &mut Option<rodio::MixerDeviceSink>,
                       clock: &mut Option<Arc<PlaybackClock>>| {
        if let Some(p) = player.take() {
            p.stop();
        }
        *sink = None;
        *clock = None;
    };

    loop {
        match rx.recv_timeout(AUDIO_POLL_INTERVAL) {
            Ok(AudioThreadCmd::StartBuffered {
                video_id,
                rx: pcm_rx,
                sample_rate,
                channels,
                clock,
                volume,
            }) => {
                close_audio(&mut player, &mut output_sink, &mut active_clock);
                last_volume = volume;
                match open_audio_sink(preferred_device.as_deref()) {
                    Ok(sink) => {
                        let new_player = Player::connect_new(sink.mixer());
                        new_player.set_volume(volume);
                        new_player.append(BufferedPcmSource::new(
                            pcm_rx,
                            sample_rate,
                            channels,
                            Arc::clone(&clock),
                            Arc::clone(&ducking),
                        ));
                        new_player.play();
                        output_sink = Some(sink);
                        player = Some(new_player);
                        active_video_id = Some(video_id.clone());
                        active_clock = Some(clock);
                        paused = false;
                        snapshot_tx.send_modify(|snap| {
                            snap.video_id = Some(video_id);
                            snap.status = PlaybackStatus::Playing;
                        });
                    }
                    Err(err) => {
                        let msg = format!("Failed to open audio output device: {err}");
                        tracing::error!(error = %msg, "audio sink open failed");
                        snapshot_tx.send_modify(|snap| {
                            snap.status = PlaybackStatus::Error(msg.clone());
                        });
                        let _ = event_tx.send(PlayerEvent::TrackFailed {
                            video_id,
                            kind: PlaybackFailureKind::Other,
                            reason: msg,
                        });
                    }
                }
            }
            Ok(AudioThreadCmd::Pause) => {
                paused = true;
                if let Some(p) = &player {
                    p.pause();
                }
                snapshot_tx.send_modify(|snap| {
                    if snap.status == PlaybackStatus::Playing {
                        snap.status = PlaybackStatus::Paused;
                    }
                });
            }
            Ok(AudioThreadCmd::Resume) => {
                paused = false;
                if let Some(p) = &player {
                    p.play();
                }
                snapshot_tx.send_modify(|snap| {
                    if snap.status == PlaybackStatus::Paused {
                        snap.status = PlaybackStatus::Playing;
                    }
                });
            }
            Ok(AudioThreadCmd::Stop { clear_snapshot }) => {
                close_audio(&mut player, &mut output_sink, &mut active_clock);
                active_video_id = None;
                paused = false;
                if clear_snapshot {
                    let _ = video_frame_tx.send(None);
                    snapshot_tx.send_modify(|snap| {
                        snap.video_id = None;
                        snap.status = PlaybackStatus::Idle;
                        snap.position_secs = 0.0;
                    });
                }
            }
            Ok(AudioThreadCmd::SetVolume(vol)) => {
                last_volume = vol;
                if let Some(p) = &player {
                    p.set_volume(vol);
                }
            }
            Ok(AudioThreadCmd::SetOutputDevice(device_name)) => {
                preferred_device = device_name;
                if output_sink.is_some()
                    && let Ok(new_sink) = open_audio_sink(preferred_device.as_deref())
                {
                    let new_player = Player::connect_new(new_sink.mixer());
                    new_player.set_volume(last_volume);
                    output_sink = Some(new_sink);
                    player = Some(new_player);
                }
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {
                if let (Some(p), Some(vid), Some(clock)) =
                    (&player, &active_video_id, &active_clock)
                {
                    if p.empty() {
                        let finished_id = vid.clone();
                        let started = clock.is_started();
                        let cancelled = clock.is_cancelled();
                        let finished_cleanly = clock.is_finished_cleanly();
                        close_audio(&mut player, &mut output_sink, &mut active_clock);
                        active_video_id = None;
                        let _ = video_frame_tx.send(None);
                        snapshot_tx.send_modify(|snap| {
                            snap.status = PlaybackStatus::Idle;
                        });
                        if started && !cancelled && finished_cleanly {
                            let _ = event_tx.send(PlayerEvent::TrackFinished {
                                video_id: finished_id,
                            });
                        } else if started && !cancelled {
                            tracing::warn!(
                                video_id = %finished_id,
                                "audio buffer drained without clean EOF; suppressing premature TrackFinished"
                            );
                        }
                    } else if !paused {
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

/// Lists available OS audio output device names for the Settings device picker.
pub fn list_output_devices() -> Vec<String> {
    let host = rodio::cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut names: Vec<String> = devices
        .filter_map(|d| d.description().ok().map(|desc| desc.name().to_owned()))
        .collect();
    names.sort();
    names.dedup();
    names
}

fn open_audio_sink(preferred_device: Option<&str>) -> Result<rodio::MixerDeviceSink> {
    if let Some(wanted) = preferred_device.map(str::trim).filter(|s| !s.is_empty()) {
        let host = rodio::cpal::default_host();
        if let Ok(devices) = host.output_devices() {
            for dev in devices {
                if let Ok(desc) = dev.description()
                    && desc.name() == wanted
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

/// Result of probing local browsers (Zen, Firefox) and saved `cookies.txt` via native InnerTube.
#[derive(Debug, Clone)]
pub struct CookieProbeReport {
    pub working_source: Option<String>,
    pub summary: String,
}

/// Tests saved `cookies.txt` (if present), Zen, and Firefox directly via InnerTube + QuickJS
/// (zero `yt-dlp`), preferring authenticated profiles with `SAPISID`.
pub async fn probe_youtube_cookies(
    cache_dir: &Path,
    cookies_file: &Path,
) -> Result<CookieProbeReport> {
    let resolver = InnerTubeResolver::new(cache_dir);
    let sources = cookies::discover_native_cookie_sources(cookies_file);

    let mut notes = Vec::new();
    for (source_id, jar) in sources {
        match resolver.probe_native_jar(&jar).await {
            Ok(()) => {
                return Ok(CookieProbeReport {
                    working_source: Some(source_id),
                    summary: format!(
                        "Found working YouTube cookies from {} — activated.",
                        jar.source_label
                    ),
                });
            }
            Err(err) => {
                let short = first_error_line(&format!("{err:#}"))
                    .unwrap_or("failed")
                    .to_owned();
                notes.push(format!("{}: {short}", jar.source_label));
            }
        }
    }

    if notes.is_empty() {
        return Ok(CookieProbeReport {
            working_source: None,
            summary: "No browser YouTube cookies found. Sign in on youtube.com or use 'Paste cookies from Clipboard'.".to_owned(),
        });
    }

    let detail = notes.into_iter().take(3).collect::<Vec<_>>().join(" · ");
    Ok(CookieProbeReport {
        working_source: None,
        summary: format!(
            "No native browser cookies worked ({detail}). Use 'Paste cookies from Clipboard' instead."
        ),
    })
}

/// Converts a 0..=100 UI percentage to a perceptually smooth amplitude gain.
pub fn volume_to_linear(percent: u8) -> f32 {
    let normalized = f32::from(percent.min(100)) / 100.0;
    normalized * normalized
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
            48_000,
            2,
            Arc::clone(&clock),
            Arc::new(DuckingState::new()),
        );

        assert_eq!(src.next(), Some(0.0));
        assert!(tx.send(vec![0.5, -0.5]).is_ok());
        assert_eq!(src.next(), Some(0.5));
        assert_eq!(src.next(), Some(-0.5));
        assert_eq!(clock.played_frames.load(Ordering::Relaxed), 1);

        drop(tx);
        assert_eq!(src.next(), None);
    }

    #[test]
    fn playback_clock_requires_explicit_clean_eof_before_track_finished() {
        let clock = PlaybackClock::new(12.5);
        assert!(!clock.is_started());
        assert!(!clock.is_cancelled());
        assert!(!clock.is_finished_cleanly());

        clock.mark_finished_cleanly();
        assert!(clock.is_finished_cleanly());
        assert!(!clock.is_cancelled());
    }

    #[test]
    fn classifies_youtube_bot_check_rate_limit_and_unavailable_errors() {
        let (kind, msg) = classify_playback_failure(
            "LOGIN_REQUIRED: Sign in to confirm you’re not a bot",
            "",
            "",
        );
        assert_eq!(kind, PlaybackFailureKind::YouTubeBotCheck);
        assert!(msg.to_lowercase().contains("bot check"));

        let (kind, _) = classify_playback_failure(
            "UNPLAYABLE: Video unavailable. This video is private",
            "",
            "",
        );
        assert_eq!(kind, PlaybackFailureKind::VideoUnavailable);

        let (kind, msg) = classify_playback_failure(
            "The current session has been rate-limited by YouTube for up to an hour.",
            "",
            "",
        );
        assert_eq!(kind, PlaybackFailureKind::YouTubeRateLimited);
        assert!(msg.to_lowercase().contains("rate-limited"));

        let (kind, msg) = classify_playback_failure(
            "InnerTube WEB_REMIX HTTP status: HTTP status client error (403 Forbidden) for url (https://music.youtube.com/youtubei/v1/player?prettyPrint=false)",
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
            "The current session has been rate-limited by YouTube for up to an hour."
        ));
        assert!(is_global_prefetch_backoff_error(
            "LOGIN_REQUIRED: Sign in to confirm you’re not a bot"
        ));
        assert!(!is_global_prefetch_backoff_error(
            "UNPLAYABLE: Private video"
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires live network and YouTube access (or Zen/Firefox cookies)"]
    async fn resolves_and_decodes_linkin_park_audio_and_h264_video_natively() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let resolver = InnerTubeResolver::new(tmp.path());
        let cookies_file = tmp.path().join("cookies.txt");

        // Try Zen cookies if available on this machine, otherwise anonymous visionOS.
        let source = if cookies::load_native_cookie_candidates("zen", &cookies_file)
            .iter()
            .any(cookies::YouTubeCookies::is_authenticated)
        {
            "zen"
        } else {
            ""
        };

        let t0 = Instant::now();
        let track = resolver
            .resolve("eVTXPUF4Oz4", true, 480, source, &cookies_file)
            .await?;
        eprintln!(
            "Resolved eVTXPUF4Oz4 via {} in {} ms (audio={:?}, has_video={}, loudness={:?})",
            track.source,
            t0.elapsed().as_millis(),
            track.audio.kind,
            track.video.is_some(),
            track.audio.loudness_db,
        );

        let clock = Arc::new(PlaybackClock::new(0.0));
        let (audio_tx, audio_rx) = std_mpsc::channel();
        let (frame_tx, frame_rx) = watch::channel(None);
        let (overlay_tx, _) = broadcast::channel(4);
        let (latest_jpeg_tx, _) = watch::channel(None);

        let http = resolver.http().clone();
        let clock_clone = Arc::clone(&clock);
        let video_stream = track.video.clone();
        let video_slot: VideoTaskSlot = Arc::new(Mutex::new(None));
        let task = tokio::spawn(async move {
            if let Err(err) = run_in_process_media_pipeline(
                http,
                "eVTXPUF4Oz4",
                track,
                0.0,
                0.5,
                true,
                Arc::new(AtomicBool::new(true)),
                clock_clone,
                video_slot,
                audio_tx,
                frame_tx,
                overlay_tx,
                latest_jpeg_tx,
            )
            .await
            {
                eprintln!("Pipeline error: {:?}", err);
            }
        });

        // Pull decoded PCM chunks and advance the playback clock just like BufferedPcmSource does,
        // checking for an OpenH264 video frame as the clock progresses.
        let mut total_samples = 0usize;
        let mut got_frame = false;
        if let Ok(AudioThreadCmd::StartBuffered { rx, channels, .. }) =
            audio_rx.recv_timeout(Duration::from_secs(10))
        {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(12) {
                if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(200)) {
                    total_samples += chunk.len();
                    let frames = (chunk.len() / usize::from(channels.max(1))) as u64;
                    clock.played_frames.fetch_add(frames, Ordering::Relaxed);
                }
                if frame_rx.borrow().is_some() {
                    got_frame = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            eprintln!(
                "Decoded audio PCM samples: {total_samples} (clock={:.2}s, got_frame={got_frame})",
                clock.position_secs()
            );
        }

        if !got_frame && let Some(v) = video_stream {
            let never = AtomicBool::new(false);
            let header = crate::stream::fetch_exact_range(
                resolver.http(),
                &v.url,
                0,
                v.init_end.max(v.index_range.1),
                &v.user_agent,
                v.cookie_header.as_deref(),
                &never,
            )
            .await;
            eprintln!(
                "Video header fetch ok={} init_end={} index={:?}",
                header.is_ok(),
                v.init_end,
                v.index_range
            );
            if let Ok(hb) = header {
                let init = video::parse_mp4_init(&hb[..=(v.init_end as usize)]);
                let sidx = video::parse_sidx(
                    &hb[(v.index_range.0 as usize)..=(v.index_range.1 as usize)],
                    v.index_range.1 + 1,
                );
                eprintln!(
                    "init={:?} sidx_len={:?}",
                    init.as_ref()
                        .map(|i| (i.timescale, i.nal_len_size, i.sps_pps_annex_b.len())),
                    sidx.as_ref().map(Vec::len)
                );
            }
        }

        clock.cancelled.store(true, Ordering::Relaxed);
        task.abort();

        assert!(total_samples > 0, "expected decoded in-process PCM audio");
        assert!(
            got_frame,
            "expected at least one decoded OpenH264 BGRA video frame"
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "live test on r6L-GUOAhGo (MAPHRA Doomed): verifies 35s+ streaming and seamless video toggle"]
    async fn live_maphra_doomed_streams_past_35s_and_toggles_video_without_audio_glitch()
    -> Result<()> {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("twir_desktop=debug")
            .with_test_writer()
            .try_init();
        let store = crate::config::AppStore::open_default()?;
        let cfg = store.load_config();
        eprintln!("[live] cookies_browser={:?}", cfg.youtube_cookies_browser);
        let cache_dir = store.media_cache_dir();
        let cookies_file = store.youtube_cookies_path();

        let rt = tokio::runtime::Handle::current();
        let (player, mut events) = NativeAudioPlayer::spawn(
            &rt,
            cache_dir,
            cookies_file,
            Arc::new(DuckingState::new()),
            0, // muted so test does not blast speakers
            true,
            true,
            None,
            cfg.youtube_cookies_browser.clone(),
        );

        player.play("r6L-GUOAhGo".to_owned(), 0.0);

        let start = Instant::now();
        let mut first_frame_at = None;
        let mut last_logged_status = String::new();
        while start.elapsed() < Duration::from_secs(35) {
            if let Ok(ev) = events.try_recv() {
                anyhow::bail!("unexpected player event during startup: {ev:?}");
            }
            let snap = player.snapshot();
            let status_str = format!(
                "{:?} src={:?} pos={:.2} frame={}",
                snap.status,
                snap.engine_source,
                snap.position_secs,
                player.latest_video_frame().is_some()
            );
            if status_str != last_logged_status {
                eprintln!(
                    "[live startup +{:.1}s] {status_str}",
                    start.elapsed().as_secs_f64()
                );
                last_logged_status = status_str;
            }
            if snap.status == PlaybackStatus::Playing && player.latest_video_frame().is_some() {
                first_frame_at = Some(snap.position_secs);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let pos_initial = first_frame_at.context("timed out waiting for Playing + video frame")?;
        eprintln!("[live] started playing MAPHRA Doomed with video at pos={pos_initial:.2}s");

        tokio::time::sleep(Duration::from_secs(2)).await;
        let pos_before_off = player.snapshot().position_secs;
        player.set_video_enabled(false);
        tokio::time::sleep(Duration::from_millis(600)).await;
        let snap_after_off = player.snapshot();
        eprintln!(
            "[live] after Video OFF: status={:?} pos={:.2}s (was {:.2}s) has_frame={}",
            snap_after_off.status,
            snap_after_off.position_secs,
            pos_before_off,
            player.latest_video_frame().is_some()
        );
        assert_eq!(snap_after_off.status, PlaybackStatus::Playing);
        assert!(
            snap_after_off.position_secs >= pos_before_off + 0.3,
            "audio rewound or paused on Video OFF: before={pos_before_off:.2}s after={:.2}s",
            snap_after_off.position_secs
        );
        assert!(
            player.latest_video_frame().is_none(),
            "video frame should clear on Video OFF"
        );

        let pos_before_on = player.snapshot().position_secs;
        player.set_video_enabled(true);
        let toggle_on_start = Instant::now();
        let mut resumed_frame = false;
        let mut min_pos_seen = pos_before_on;
        let mut saw_non_playing = false;
        while toggle_on_start.elapsed() < Duration::from_secs(10) {
            if let Ok(ev) = events.try_recv() {
                anyhow::bail!("unexpected player event during Video ON: {ev:?}");
            }
            let snap = player.snapshot();
            if snap.status != PlaybackStatus::Playing {
                saw_non_playing = true;
            }
            if snap.position_secs < min_pos_seen {
                min_pos_seen = snap.position_secs;
            }
            if player.latest_video_frame().is_some() {
                resumed_frame = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let snap_after_on = player.snapshot();
        eprintln!(
            "[live] after Video ON ({:.0}ms): status={:?} pos={:.2}s (before={:.2}s, min={:.2}s) resumed_frame={}",
            toggle_on_start.elapsed().as_secs_f64() * 1000.0,
            snap_after_on.status,
            snap_after_on.position_secs,
            pos_before_on,
            min_pos_seen,
            resumed_frame
        );
        assert!(!saw_non_playing, "audio left Playing state on Video ON!");
        assert!(
            min_pos_seen >= pos_before_on - 0.05,
            "audio rewound on Video ON: before={pos_before_on:.2}s min={min_pos_seen:.2}s"
        );
        assert!(resumed_frame, "video frames did not resume after Video ON");

        let sustain_start = Instant::now();
        let mut last_pos = snap_after_on.position_secs;
        while player.snapshot().position_secs < 33.0
            && sustain_start.elapsed() < Duration::from_secs(38)
        {
            if let Ok(ev) = events.try_recv() {
                anyhow::bail!("premature player event at pos={last_pos:.2}s: {ev:?}");
            }
            let snap = player.snapshot();
            assert_eq!(
                snap.status,
                PlaybackStatus::Playing,
                "unexpected status {:?} at pos={:.2}s",
                snap.status,
                snap.position_secs
            );
            assert!(
                snap.position_secs >= last_pos - 0.05,
                "clock went backwards: {last_pos:.2}s -> {:.2}s",
                snap.position_secs
            );
            last_pos = snap.position_secs;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        eprintln!("[live] sustained playback reached pos={last_pos:.2}s cleanly with zero errors!");
        assert!(
            last_pos >= 32.5,
            "expected sustained playback past 32.5s, only reached {last_pos:.2}s"
        );

        player.stop();
        Ok(())
    }
}
