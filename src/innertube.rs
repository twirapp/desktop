//! Native YouTube InnerTube `/youtubei/v1/player` stream resolver (100% pure Rust, zero `yt-dlp`).
//!
//! Resolves direct audio (Opus/WebM, AAC/MP4) and H.264 fragmented-MP4 video streams in ~250–650 ms:
//! - **Signed-in path (`WEB_REMIX` + `SAPISIDHASH` + embedded QuickJS EJS):** works reliably even
//!   on VPN / bot-checked IPs using native Zen/Firefox/`cookies.txt` cookies.
//! - **Anonymous path (`VISIONOS`, fallback `IOS_PRODUCER`):** plain unciphered stream URLs on
//!   clean residential IPs, with zero cookies and zero JS solving.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use url::Url;

use crate::cookies::{self, YouTubeCookies};
use crate::ejs::EjsSolver;

pub const VISIONOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 \
    (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
pub const IOS_PRODUCER_UA: &str =
    "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
pub const TV_SAMSUNG_UA: &str = "Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebKit/538.1 \
    (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1";
pub const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
    (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

const VISITOR_DATA_TTL: Duration = Duration::from_secs(24 * 3600);
const TV_SAMSUNG_VERSION: &str = "5.20260707";
const WEB_REMIX_VERSION: &str = "1.20260707.12.00";
const VISIONOS_VERSION: &str = "1.02";
const IOS_PRODUCER_VERSION: &str = "0.147.945";

/// Audio container / codec of a resolved YouTube stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormatKind {
    OpusWebm,
    AacMp4,
    Other,
}

/// Resolved direct HTTP audio stream ready for in-process decoding.
#[derive(Debug, Clone)]
pub struct ResolvedAudio {
    pub url: String,
    pub content_length: Option<u64>,
    /// Track loudness in dB relative to YouTube's -14 LUFS target (positive = louder).
    pub loudness_db: Option<f32>,
    pub kind: AudioFormatKind,
    pub user_agent: String,
    pub cookie_header: Option<String>,
}

/// Resolved H.264 fragmented-MP4 video stream ready for in-process OpenH264 decoding.
#[derive(Debug, Clone)]
pub struct ResolvedVideo {
    pub url: String,
    pub init_end: u64,
    pub index_range: (u64, u64),
    pub user_agent: String,
    pub cookie_header: Option<String>,
}

/// Complete resolved media streams for a single YouTube video.
#[derive(Debug, Clone)]
pub struct ResolvedTrack {
    pub audio: ResolvedAudio,
    pub video: Option<ResolvedVideo>,
    pub source: &'static str,
}

/// Structured playability refusal returned by YouTube InnerTube `/player`.
#[derive(Debug, Clone)]
pub struct InnerTubeRefusal {
    pub status: String,
    pub reason: String,
}

impl std::fmt::Display for InnerTubeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.reason.is_empty() {
            write!(f, "YouTube playability status: {}", self.status)
        } else {
            write!(f, "{}: {}", self.status, self.reason)
        }
    }
}

impl std::error::Error for InnerTubeRefusal {}

struct CachedVisitor {
    value: String,
    fetched_at: Instant,
}

/// Shared InnerTube + QuickJS EJS resolver reused across playback and prefetch tasks.
pub struct InnerTubeResolver {
    http: reqwest::Client,
    ejs: Arc<EjsSolver>,
    visitor_cache: AsyncMutex<Option<CachedVisitor>>,
    preferred_cookie_profile: AsyncMutex<Option<String>>,
}

impl InnerTubeResolver {
    pub fn new(cache_dir: &Path) -> Arc<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let ejs = EjsSolver::new(cache_dir.to_path_buf(), http.clone());
        Arc::new(Self {
            http,
            ejs,
            visitor_cache: AsyncMutex::new(None),
            preferred_cookie_profile: AsyncMutex::new(None),
        })
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Resolves audio (and optionally H.264 video up to `max_video_height`) for `video_id`.
    pub async fn resolve(
        &self,
        video_id: &str,
        need_video: bool,
        max_video_height: u32,
        cookies_browser: &str,
        cookies_file: &Path,
    ) -> Result<ResolvedTrack> {
        let mut cookie_candidates: Vec<YouTubeCookies> =
            cookies::load_native_cookie_candidates(cookies_browser, cookies_file)
                .into_iter()
                .filter(YouTubeCookies::is_authenticated)
                .collect();

        // Try the last known working profile first so expired multi-profile browser sessions
        // (e.g. a logged-out Zen Default profile next to an active Work profile) don't add latency.
        if let Some(preferred) = self.preferred_cookie_profile.lock().await.clone()
            && let Some(pos) = cookie_candidates
                .iter()
                .position(|j| j.source_label == preferred)
            && pos > 0
        {
            let fav = cookie_candidates.remove(pos);
            cookie_candidates.insert(0, fav);
        }

        // 1. Fast anonymous VISIONOS path (~250 ms, zero JS solving, no GVS PO-token 30s cutoff).
        let mut last_err = match self
            .resolve_visionos(video_id, need_video, max_video_height)
            .await
        {
            Ok(track) => return Ok(track),
            Err(err) => {
                tracing::debug!(video_id = %video_id, error = %err, "VISIONOS resolve failed");
                let is_bot_check = err
                    .downcast_ref::<InnerTubeRefusal>()
                    .is_some_and(|r| r.status == "LOGIN_REQUIRED");
                if !is_bot_check {
                    // Anonymous TVHTML5 fallback (matches yt-dlp `_DEFAULT_CLIENTS`).
                    if let Ok(track) = self
                        .resolve_tv_samsung(video_id, need_video, max_video_height, None)
                        .await
                    {
                        return Ok(track);
                    }
                    // Made-for-Kids videos refuse VISIONOS; try IOS_PRODUCER once.
                    if let Ok(track) = self.resolve_ios_producer(video_id).await {
                        return Ok(track);
                    }
                }
                err
            }
        };

        // 2. Signed-in TVHTML5: supports cookies on VPN/bot-checked IPs and does NOT enforce GVS
        //    PO tokens on non-Premium accounts (avoids the 30s / ~655 KB HTTP 403 cutoff).
        for jar in &cookie_candidates {
            match self
                .resolve_tv_samsung(video_id, need_video, max_video_height, Some(jar))
                .await
            {
                Ok(track) => {
                    *self.preferred_cookie_profile.lock().await = Some(jar.source_label.clone());
                    return Ok(track);
                }
                Err(err) => {
                    tracing::debug!(
                        video_id = %video_id,
                        profile = %jar.source_label,
                        error = %format!("{err:#}"),
                        "TVHTML5 signed-in resolve failed"
                    );
                    last_err = err;
                }
            }
        }

        // 3. Last-resort signed-in WEB_REMIX fallback (works for YouTube Premium accounts when
        //    VISIONOS and TVHTML5 refuse a track).
        for jar in &cookie_candidates {
            match self
                .resolve_web_remix(video_id, need_video, max_video_height, jar)
                .await
            {
                Ok(track) => {
                    *self.preferred_cookie_profile.lock().await = Some(jar.source_label.clone());
                    return Ok(track);
                }
                Err(err) => {
                    tracing::debug!(
                        video_id = %video_id,
                        profile = %jar.source_label,
                        error = %format!("{err:#}"),
                        "WEB_REMIX resolve failed"
                    );
                    last_err = err;
                }
            }
        }

        Err(last_err)
    }

    /// Probes whether a specific native cookie jar can resolve a YouTube video via `TVHTML5`.
    pub async fn probe_native_jar(&self, jar: &YouTubeCookies) -> Result<()> {
        if !jar.is_authenticated() {
            bail!(
                "{} has no logged-in YouTube session (missing SAPISID)",
                jar.source_label
            );
        }
        let track = match self
            .resolve_tv_samsung("dQw4w9WgXcQ", false, 360, Some(jar))
            .await
        {
            Ok(track) => track,
            Err(_) => {
                self.resolve_web_remix("dQw4w9WgXcQ", false, 360, jar)
                    .await?
            }
        };
        // Verify the resolved URL accepts a byte range past the ~640 KB GVS PO-token wall
        // (catches stale, rate-limited, or non-Premium WEB_REMIX cookies immediately).
        let probe_start = track
            .audio
            .content_length
            .filter(|&len| len > 700_000)
            .map_or(0, |_| 660_000);
        let probe_end = probe_start + 1023;
        let probe_url = append_range_param(&track.audio.url, probe_start, probe_end);
        let mut req = self
            .http
            .get(&probe_url)
            .header("User-Agent", &track.audio.user_agent)
            .timeout(Duration::from_secs(8));
        if let Some(cookie) = &track.audio.cookie_header {
            req = req.header("Cookie", cookie);
        }
        let resp = req.send().await.context("verify stream access")?;
        if !resp.status().is_success() {
            bail!("YouTube stream returned HTTP {}", resp.status());
        }
        Ok(())
    }

    async fn visitor_data(&self) -> String {
        {
            let guard = self.visitor_cache.lock().await;
            if let Some(cached) = guard.as_ref()
                && cached.fetched_at.elapsed() < VISITOR_DATA_TTL
            {
                return cached.value.clone();
            }
        }

        let fetched = self
            .http
            .get("https://www.youtube.com/")
            .header("User-Agent", WEB_UA)
            .header("Cookie", "SOCS=CAISAiAD")
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .ok()
            .and_then(|r| r.error_for_status().ok());

        let html = match fetched {
            Some(resp) => resp.text().await.unwrap_or_default(),
            None => String::new(),
        };
        if let Some(vd) = extract_visitor_data(&html) {
            let mut guard = self.visitor_cache.lock().await;
            *guard = Some(CachedVisitor {
                value: vd.clone(),
                fetched_at: Instant::now(),
            });
            return vd;
        }
        String::new()
    }

    async fn resolve_visionos(
        &self,
        video_id: &str,
        need_video: bool,
        max_video_height: u32,
    ) -> Result<ResolvedTrack> {
        let vd = self.visitor_data().await;
        let body = json!({
            "context": {
                "client": {
                    "clientName": "VISIONOS",
                    "clientVersion": VISIONOS_VERSION,
                    "deviceMake": "Apple",
                    "deviceModel": "RealityDevice17,1",
                    "userAgent": VISIONOS_UA,
                    "osName": "visionOS",
                    "osVersion": "26.5.23O471",
                    "hl": "en",
                    "gl": "US",
                    "visitorData": vd,
                }
            },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });

        let mut req = self
            .http
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header("User-Agent", VISIONOS_UA)
            .header("X-YouTube-Client-Name", "101")
            .header("X-YouTube-Client-Version", VISIONOS_VERSION)
            .header("Origin", "https://www.youtube.com")
            .timeout(Duration::from_secs(10))
            .json(&body);
        if !vd.is_empty() {
            req = req.header("X-Goog-Visitor-Id", &vd);
        }

        let resp: Value = req
            .send()
            .await
            .context("InnerTube VISIONOS request")?
            .error_for_status()
            .context("InnerTube VISIONOS HTTP status")?
            .json()
            .await
            .context("parse InnerTube VISIONOS JSON")?;

        check_playability(&resp)?;

        let audio = pick_plain_audio(&resp, VISIONOS_UA, None)
            .context("no direct audio stream in VISIONOS response")?;
        let video = if need_video {
            pick_plain_video(&resp, max_video_height, VISIONOS_UA, None)
        } else {
            None
        };

        tracing::info!(
            video_id = %video_id,
            source = "InnerTube visionOS",
            audio_kind = ?audio.kind,
            has_video = video.is_some(),
            "resolved YouTube track natively"
        );
        Ok(ResolvedTrack {
            audio,
            video,
            source: "InnerTube visionOS",
        })
    }

    async fn resolve_ios_producer(&self, video_id: &str) -> Result<ResolvedTrack> {
        let vd = self.visitor_data().await;
        let body = json!({
            "context": {
                "client": {
                    "clientName": "IOS_PRODUCER",
                    "clientVersion": IOS_PRODUCER_VERSION,
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "userAgent": IOS_PRODUCER_UA,
                    "osName": "iPhone",
                    "osVersion": "18.3.2.22D82",
                    "hl": "en",
                    "gl": "US",
                    "visitorData": vd,
                }
            },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });

        let mut req = self
            .http
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header("User-Agent", IOS_PRODUCER_UA)
            .header("X-YouTube-Client-Name", "92")
            .header("X-YouTube-Client-Version", IOS_PRODUCER_VERSION)
            .header("Origin", "https://www.youtube.com")
            .timeout(Duration::from_secs(10))
            .json(&body);
        if !vd.is_empty() {
            req = req.header("X-Goog-Visitor-Id", &vd);
        }

        let resp: Value = req
            .send()
            .await
            .context("InnerTube IOS_PRODUCER request")?
            .error_for_status()?
            .json()
            .await?;

        check_playability(&resp)?;
        let audio = pick_plain_audio(&resp, IOS_PRODUCER_UA, None)
            .context("no audio stream in IOS_PRODUCER response")?;
        Ok(ResolvedTrack {
            audio,
            video: None,
            source: "InnerTube iOS Producer",
        })
    }

    /// Resolves via `TVHTML5` (`tv_samsung`, client 7), optionally signed in with browser cookies.
    /// Does not require GVS PO tokens for free or Premium accounts, preventing mid-track 403 drops
    /// past ~30 seconds (~655 KB).
    async fn resolve_tv_samsung(
        &self,
        video_id: &str,
        need_video: bool,
        max_video_height: u32,
        jar: Option<&YouTubeCookies>,
    ) -> Result<ResolvedTrack> {
        let origin = "https://www.youtube.com";
        let (cookie_header, auth) = match jar {
            Some(j) => {
                let auth = j
                    .sapisidhash(origin)
                    .context("cookies missing SAPISID for signed-in TVHTML5")?;
                (Some(j.cookie_header()), Some(auth))
            }
            None => (None, None),
        };
        let player = self.ejs.prepared_player().await?;
        let vd = if jar.is_none() {
            self.visitor_data().await
        } else {
            String::new()
        };

        let mut client_ctx = json!({
            "clientName": "TVHTML5",
            "clientVersion": TV_SAMSUNG_VERSION,
            "deviceMake": "Samsung",
            "deviceModel": "UKS9800",
            "userAgent": TV_SAMSUNG_UA,
            "osName": "Tizen",
            "osVersion": "2.4.0",
            "hl": "en",
            "gl": "US",
        });
        if !vd.is_empty()
            && let Some(obj) = client_ctx.as_object_mut()
        {
            obj.insert("visitorData".to_owned(), json!(vd));
        }

        let body = json!({
            "context": {
                "client": client_ctx,
            },
            "videoId": video_id,
            "playbackContext": {
                "contentPlaybackContext": {
                    "signatureTimestamp": player.sts,
                }
            },
            "contentCheckOk": true,
            "racyCheckOk": true,
        });

        let mut req = self
            .http
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header("User-Agent", TV_SAMSUNG_UA)
            .header("X-YouTube-Client-Name", "7")
            .header("X-YouTube-Client-Version", TV_SAMSUNG_VERSION)
            .header("Origin", origin)
            .header("X-Origin", origin)
            .header("Referer", "https://www.youtube.com/tv")
            .timeout(Duration::from_secs(10))
            .json(&body);
        if !vd.is_empty() {
            req = req.header("X-Goog-Visitor-Id", &vd);
        }
        if let (Some(cookie), Some(auth_val)) = (&cookie_header, &auth) {
            req = req
                .header("X-Goog-AuthUser", "0")
                .header("Cookie", cookie)
                .header("Authorization", auth_val);
        }

        let resp: Value = req
            .send()
            .await
            .context("InnerTube TVHTML5 request")?
            .error_for_status()
            .context("InnerTube TVHTML5 HTTP status")?
            .json()
            .await
            .context("parse InnerTube TVHTML5 JSON")?;

        check_playability(&resp)?;

        let adaptive = resp["streamingData"]["adaptiveFormats"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let muxed = resp["streamingData"]["formats"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();

        let audio_fmt = select_best_audio_format(adaptive, muxed)
            .context("no audio stream in TVHTML5 response")?;
        let video_fmt = if need_video {
            select_best_h264_video_format(adaptive, max_video_height)
        } else {
            None
        };

        let audio_raw = extract_raw_format_url(audio_fmt)?;
        let video_raw = video_fmt.and_then(|f| extract_raw_format_url(f).ok());

        let mut n_set = HashSet::new();
        let mut sig_set = HashSet::new();
        for raw in std::iter::once(&audio_raw).chain(video_raw.iter()) {
            if let Some(n) = extract_query_param(&raw.base_url, "n") {
                n_set.insert(n);
            }
            if let Some((sig, _)) = &raw.cipher {
                sig_set.insert(sig.clone());
            }
        }

        let solved = if n_set.is_empty() && sig_set.is_empty() {
            Default::default()
        } else {
            self.ejs
                .solve(
                    &player,
                    n_set.into_iter().collect(),
                    sig_set.into_iter().collect(),
                )
                .await?
        };

        let audio_url = apply_solved_challenges(&audio_raw, &solved.n, &solved.sig)?;
        let audio = ResolvedAudio {
            url: audio_url,
            content_length: parse_u64_field(&audio_fmt["contentLength"]),
            loudness_db: extract_loudness_db(&resp, audio_fmt),
            kind: classify_audio_format(audio_fmt),
            user_agent: TV_SAMSUNG_UA.to_owned(),
            cookie_header: cookie_header.clone(),
        };

        let video = match (video_fmt, video_raw) {
            (Some(vfmt), Some(vraw)) => {
                if let (Ok(vurl), Some(meta)) = (
                    apply_solved_challenges(&vraw, &solved.n, &solved.sig),
                    extract_video_metadata(vfmt),
                ) {
                    Some(ResolvedVideo {
                        url: vurl,
                        init_end: meta.init_end,
                        index_range: meta.index_range,
                        user_agent: TV_SAMSUNG_UA.to_owned(),
                        cookie_header,
                    })
                } else {
                    None
                }
            }
            _ => None,
        };

        let source = if jar.is_some() {
            "InnerTube TV (signed-in)"
        } else {
            "InnerTube TV"
        };
        tracing::info!(
            video_id = %video_id,
            source = source,
            cookies = jar.map(|j| j.source_label.as_str()).unwrap_or("none"),
            audio_kind = ?audio.kind,
            has_video = video.is_some(),
            "resolved YouTube track natively via TVHTML5"
        );
        Ok(ResolvedTrack {
            audio,
            video,
            source,
        })
    }

    async fn resolve_web_remix(
        &self,
        video_id: &str,
        need_video: bool,
        max_video_height: u32,
        jar: &YouTubeCookies,
    ) -> Result<ResolvedTrack> {
        let origin = "https://music.youtube.com";
        let auth = jar
            .sapisidhash(origin)
            .context("cookies missing SAPISID for signed-in WEB_REMIX")?;
        let cookie_header = jar.cookie_header();
        let player = self.ejs.prepared_player().await?;

        let body = json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": WEB_REMIX_VERSION,
                    "hl": "en",
                    "gl": "US",
                }
            },
            "videoId": video_id,
            "playbackContext": {
                "contentPlaybackContext": {
                    "signatureTimestamp": player.sts,
                }
            },
            "contentCheckOk": true,
            "racyCheckOk": true,
        });

        let resp: Value = self
            .http
            .post("https://music.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header("User-Agent", WEB_UA)
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", WEB_REMIX_VERSION)
            .header("Origin", origin)
            .header("X-Origin", origin)
            .header("Referer", "https://music.youtube.com/")
            .header("X-Goog-AuthUser", "0")
            .header("Cookie", &cookie_header)
            .header("Authorization", auth)
            .timeout(Duration::from_secs(10))
            .json(&body)
            .send()
            .await
            .context("InnerTube WEB_REMIX request")?
            .error_for_status()
            .context("InnerTube WEB_REMIX HTTP status")?
            .json()
            .await
            .context("parse InnerTube WEB_REMIX JSON")?;

        check_playability(&resp)?;

        let adaptive = resp["streamingData"]["adaptiveFormats"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let muxed = resp["streamingData"]["formats"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();

        let audio_fmt = select_best_audio_format(adaptive, muxed)
            .context("no audio stream in WEB_REMIX response")?;
        let video_fmt = if need_video {
            select_best_h264_video_format(adaptive, max_video_height)
        } else {
            None
        };

        let audio_raw = extract_raw_format_url(audio_fmt)?;
        let video_raw = video_fmt.and_then(|f| extract_raw_format_url(f).ok());

        // Batch-solve all unique `n` and `sig` challenges in one QuickJS round-trip.
        let mut n_set = HashSet::new();
        let mut sig_set = HashSet::new();
        for raw in std::iter::once(&audio_raw).chain(video_raw.iter()) {
            if let Some(n) = extract_query_param(&raw.base_url, "n") {
                n_set.insert(n);
            }
            if let Some((sig, _)) = &raw.cipher {
                sig_set.insert(sig.clone());
            }
        }

        let solved = self
            .ejs
            .solve(
                &player,
                n_set.into_iter().collect(),
                sig_set.into_iter().collect(),
            )
            .await?;

        let audio_url = apply_solved_challenges(&audio_raw, &solved.n, &solved.sig)?;
        let audio = ResolvedAudio {
            url: audio_url,
            content_length: parse_u64_field(&audio_fmt["contentLength"]),
            loudness_db: extract_loudness_db(&resp, audio_fmt),
            kind: classify_audio_format(audio_fmt),
            user_agent: WEB_UA.to_owned(),
            cookie_header: Some(cookie_header.clone()),
        };

        let video = match (video_fmt, video_raw) {
            (Some(vfmt), Some(vraw)) => {
                if let (Ok(vurl), Some(meta)) = (
                    apply_solved_challenges(&vraw, &solved.n, &solved.sig),
                    extract_video_metadata(vfmt),
                ) {
                    Some(ResolvedVideo {
                        url: vurl,
                        init_end: meta.init_end,
                        index_range: meta.index_range,
                        user_agent: WEB_UA.to_owned(),
                        cookie_header: Some(cookie_header),
                    })
                } else {
                    None
                }
            }
            _ => None,
        };

        tracing::info!(
            video_id = %video_id,
            source = "InnerTube WebMusic",
            cookies = %jar.source_label,
            audio_kind = ?audio.kind,
            has_video = video.is_some(),
            "resolved signed-in YouTube track natively"
        );
        Ok(ResolvedTrack {
            audio,
            video,
            source: "InnerTube WebMusic",
        })
    }
}

struct RawFormatUrl {
    base_url: String,
    cipher: Option<(String, String)>,
}

fn extract_raw_format_url(fmt: &Value) -> Result<RawFormatUrl> {
    if let Some(url) = fmt["url"].as_str().filter(|s| !s.is_empty()) {
        return Ok(RawFormatUrl {
            base_url: url.to_owned(),
            cipher: None,
        });
    }
    let cipher = fmt["signatureCipher"]
        .as_str()
        .or_else(|| fmt["cipher"].as_str())
        .context("format has neither url nor signatureCipher")?;
    let parsed = Url::parse(&format!("https://placeholder.invalid/?{cipher}"))
        .context("parse signatureCipher query string")?;
    let mut url_val = None;
    let mut s_val = None;
    let mut sp_val = "signature".to_owned();
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "url" => url_val = Some(v.into_owned()),
            "s" => s_val = Some(v.into_owned()),
            "sp" => sp_val = v.into_owned(),
            _ => {}
        }
    }
    let base_url = url_val.context("signatureCipher missing url")?;
    let s = s_val.context("signatureCipher missing s")?;
    Ok(RawFormatUrl {
        base_url,
        cipher: Some((s, sp_val)),
    })
}

fn extract_query_param(url_str: &str, key: &str) -> Option<String> {
    let parsed = Url::parse(url_str).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn apply_solved_challenges(
    raw: &RawFormatUrl,
    solved_n: &HashMap<String, String>,
    solved_sig: &HashMap<String, String>,
) -> Result<String> {
    let mut parsed = Url::parse(&raw.base_url).context("parse base stream URL")?;
    let mut pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
    for (k, v) in &mut pairs {
        if k == "n"
            && let Some(new_n) = solved_n.get(v.as_str())
        {
            *v = new_n.clone();
        }
    }
    if let Some((s, sp)) = &raw.cipher {
        let solved = solved_sig
            .get(s.as_str())
            .context("missing solved signature from EJS")?;
        pairs.push((sp.clone(), solved.clone()));
    }
    parsed.query_pairs_mut().clear().extend_pairs(pairs);
    Ok(parsed.into())
}

fn check_playability(resp: &Value) -> Result<()> {
    let ps = &resp["playabilityStatus"];
    let status = ps["status"].as_str().unwrap_or("UNPLAYABLE");
    if status == "OK" {
        return Ok(());
    }
    let reason = ps["reason"]
        .as_str()
        .or_else(|| ps["messages"][0].as_str())
        .unwrap_or("")
        .to_owned();
    Err(InnerTubeRefusal {
        status: status.to_owned(),
        reason,
    }
    .into())
}

fn pick_plain_audio(
    resp: &Value,
    user_agent: &str,
    cookie_header: Option<String>,
) -> Option<ResolvedAudio> {
    let adaptive = resp["streamingData"]["adaptiveFormats"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let muxed = resp["streamingData"]["formats"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();

    let fmt = select_best_audio_format(adaptive, muxed)?;
    let url = fmt["url"].as_str()?.to_owned();
    Some(ResolvedAudio {
        url,
        content_length: parse_u64_field(&fmt["contentLength"]),
        loudness_db: extract_loudness_db(resp, fmt),
        kind: classify_audio_format(fmt),
        user_agent: user_agent.to_owned(),
        cookie_header,
    })
}

struct VideoMeta {
    init_end: u64,
    index_range: (u64, u64),
}

fn extract_video_metadata(fmt: &Value) -> Option<VideoMeta> {
    let init_end = parse_u64_field(&fmt["initRange"]["end"])?;
    let idx_start = parse_u64_field(&fmt["indexRange"]["start"])?;
    let idx_end = parse_u64_field(&fmt["indexRange"]["end"])?;
    Some(VideoMeta {
        init_end,
        index_range: (idx_start, idx_end),
    })
}

fn pick_plain_video(
    resp: &Value,
    max_height: u32,
    user_agent: &str,
    cookie_header: Option<String>,
) -> Option<ResolvedVideo> {
    let adaptive = resp["streamingData"]["adaptiveFormats"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let fmt = select_best_h264_video_format(adaptive, max_height)?;
    let url = fmt["url"].as_str()?.to_owned();
    let meta = extract_video_metadata(fmt)?;
    Some(ResolvedVideo {
        url,
        init_end: meta.init_end,
        index_range: meta.index_range,
        user_agent: user_agent.to_owned(),
        cookie_header,
    })
}

/// Prefers Opus (itag 251) -> AAC-LC (itag 140) -> HE-AAC (itag 139) -> muxed MP4 (itag 18),
/// selecting the original language track on dubbed videos.
fn select_best_audio_format<'a>(adaptive: &'a [Value], muxed: &'a [Value]) -> Option<&'a Value> {
    for itag in [251u64, 140, 139] {
        if let Some(fmt) = pick_original_audio_by_itag(adaptive, itag) {
            return Some(fmt);
        }
    }
    muxed
        .iter()
        .find(|f| f["itag"].as_u64() == Some(18))
        .or_else(|| {
            adaptive.iter().find(|f| {
                f["mimeType"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("audio/"))
            })
        })
}

fn pick_original_audio_by_itag(formats: &[Value], itag: u64) -> Option<&Value> {
    let matching: Vec<&Value> = formats
        .iter()
        .filter(|f| {
            f["itag"].as_u64() == Some(itag)
                && (f["url"].as_str().is_some()
                    || f["signatureCipher"].as_str().is_some()
                    || f["cipher"].as_str().is_some())
        })
        .collect();
    if matching.is_empty() {
        return None;
    }
    matching
        .iter()
        .copied()
        .find(|f| f["xtags"].as_str().is_some_and(is_original_audio_xtags))
        .or_else(|| {
            matching
                .iter()
                .copied()
                .find(|f| f["audioTrack"]["audioIsDefault"].as_bool() == Some(true))
        })
        .or_else(|| matching.first().copied())
}

fn is_original_audio_xtags(xtags: &str) -> bool {
    const MARKER: &[u8] = b"\x05acont\x12\x08original";
    let trimmed = xtags.trim_end_matches('=');
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(trimmed)
        .is_ok_and(|bytes| bytes.windows(MARKER.len()).any(|w| w == MARKER))
}

/// Picks the tallest H.264 (`avc1`) fragmented MP4 format with `height <= max_height`,
/// preferring 30fps over 60fps at the same resolution to keep CPU decode lightweight.
fn select_best_h264_video_format(adaptive: &[Value], max_height: u32) -> Option<&Value> {
    let max_h = u64::from(max_height);
    adaptive
        .iter()
        .filter(|f| {
            f["mimeType"]
                .as_str()
                .is_some_and(|m| m.starts_with("video/mp4") && m.contains("avc1"))
                && f["height"].as_u64().is_some_and(|h| h <= max_h)
                && extract_video_metadata(f).is_some()
                && (f["url"].as_str().is_some()
                    || f["signatureCipher"].as_str().is_some()
                    || f["cipher"].as_str().is_some())
        })
        .max_by_key(|f| {
            let h = f["height"].as_u64().unwrap_or(0);
            let fps = f["fps"].as_u64().unwrap_or(30);
            (h, std::cmp::Reverse(fps))
        })
}

fn classify_audio_format(fmt: &Value) -> AudioFormatKind {
    let itag = fmt["itag"].as_u64().unwrap_or(0);
    let mime = fmt["mimeType"].as_str().unwrap_or("");
    if itag == 251 || itag == 250 || itag == 249 || mime.contains("opus") {
        AudioFormatKind::OpusWebm
    } else if itag == 140 || itag == 139 || itag == 18 || mime.contains("mp4") {
        AudioFormatKind::AacMp4
    } else {
        AudioFormatKind::Other
    }
}

fn extract_loudness_db(resp: &Value, fmt: &Value) -> Option<f32> {
    if let Some(v) = fmt["loudnessDb"].as_f64() {
        return Some(v as f32);
    }
    let audio_cfg = &resp["playerConfig"]["audioConfig"];
    if let Some(v) = audio_cfg["loudnessDb"].as_f64() {
        return Some(v as f32);
    }
    let track = audio_cfg["trackAbsoluteLoudnessLkfs"]
        .as_f64()
        .or_else(|| audio_cfg["perceptualLoudnessDb"].as_f64())?;
    let target = audio_cfg["loudnessTargetLkfs"].as_f64().unwrap_or(-14.0);
    Some((track - target) as f32)
}

fn parse_u64_field(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn extract_visitor_data(html: &str) -> Option<String> {
    let marker = "\"VISITOR_DATA\":\"";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    let val = &rest[..end];
    (!val.is_empty()).then(|| val.to_owned())
}

pub fn append_range_param(url: &str, start: u64, end: u64) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}range={start}-{end}")
}

/// Computes linear playback amplitude multiplier from YouTube's `loudnessDb` (relative to -14 LUFS).
/// Positive `loudness_db` reduces overly loud masters; quiet tracks receive a gentle capped boost.
pub fn loudness_normalization_gain(loudness_db: Option<f32>) -> f32 {
    let Some(db) = loudness_db else {
        return 1.0;
    };
    if !db.is_finite() {
        return 1.0;
    }
    // Attenuate loud tracks fully; cap boost on quiet tracks to +6 dB to prevent clipping.
    let adjustment_db = (-db).clamp(-18.0, 6.0);
    10.0_f32.powf(adjustment_db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_original_audio_and_tallest_low_fps_h264_video() {
        let adaptive = vec![
            json!({
                "itag": 251,
                "mimeType": "audio/webm; codecs=\"opus\"",
                "url": "https://a/dub",
                "xtags": "Cg8KBWFjb250EgZkdWJiZWQ",
                "audioTrack": {"audioIsDefault": true},
            }),
            json!({
                "itag": 251,
                "mimeType": "audio/webm; codecs=\"opus\"",
                "url": "https://a/orig",
                "xtags": "ChEKBWFjb250EghvcmlnaW5hbA",
                "audioTrack": {"audioIsDefault": false},
            }),
            json!({
                "itag": 135,
                "mimeType": "video/mp4; codecs=\"avc1.4D401E\"",
                "width": 854,
                "height": 480,
                "fps": 30,
                "url": "https://v/480p30",
                "initRange": {"start": "0", "end": "740"},
                "indexRange": {"start": "741", "end": "2000"},
            }),
            json!({
                "itag": 298,
                "mimeType": "video/mp4; codecs=\"avc1.4D401F\"",
                "width": 1280,
                "height": 720,
                "fps": 60,
                "url": "https://v/720p60",
                "initRange": {"start": "0", "end": "740"},
                "indexRange": {"start": "741", "end": "2000"},
            }),
        ];

        let audio = select_best_audio_format(&adaptive, &[]);
        assert_eq!(
            audio.and_then(|f| f["url"].as_str()),
            Some("https://a/orig")
        );

        let vid = select_best_h264_video_format(&adaptive, 480);
        assert_eq!(
            vid.and_then(|f| f["url"].as_str()),
            Some("https://v/480p30")
        );
    }

    #[test]
    fn loudness_normalization_attenuates_loud_and_caps_boost() {
        let loud = loudness_normalization_gain(Some(6.0));
        assert!((loud - 0.501_187).abs() < 0.01);
        let neutral = loudness_normalization_gain(Some(0.0));
        assert!((neutral - 1.0).abs() < f32::EPSILON);
        let very_quiet = loudness_normalization_gain(Some(-20.0));
        // Capped at +6 dB (~2.0x) so quiet tracks don't clip.
        assert!((very_quiet - 1.995_262).abs() < 0.01);
    }

    #[test]
    fn solves_and_rewrites_signature_cipher_urls() -> Result<()> {
        let fmt = json!({
            "signatureCipher": "s=enc_sig&sp=sig&url=https%3A%2F%2Frr1.googlevideo.com%2Fvideoplayback%3Fexpire%3D1%26n%3Dold_n"
        });
        let raw = extract_raw_format_url(&fmt)?;
        let n_map = HashMap::from([("old_n".to_owned(), "new_n".to_owned())]);
        let sig_map = HashMap::from([("enc_sig".to_owned(), "dec_sig".to_owned())]);
        let out = apply_solved_challenges(&raw, &n_map, &sig_map)?;
        assert!(out.contains("n=new_n"));
        assert!(out.contains("sig=dec_sig"));
        assert!(!out.contains("old_n"));
        Ok(())
    }
}
