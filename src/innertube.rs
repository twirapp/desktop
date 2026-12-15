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
pub const TV_DOWNGRADED_UA: &str = "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version";
pub const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
    (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

const VISITOR_DATA_TTL: Duration = Duration::from_secs(24 * 3600);
const SESSION_CONTEXT_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_AD_WAIT_SECS: u64 = 25;
const PO_TOKEN_PROBE_OFFSET: u64 = 660_000;
const PO_TOKEN_DEEP_PROBE_OFFSET: u64 = 1_200_000;
const TV_CLIENT_VERSION: &str = "5.20260707";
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
    pub content_length: Option<u64>,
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
    /// Earliest wall-clock instant when YouTube's server-side pre-roll ad lock lifts (used by
    /// `TVHTML5` on non-Premium accounts). Prefetched tracks count down invisibly in the
    /// background before playback starts.
    pub available_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy)]
enum TvClientVariant {
    Samsung,
    Downgraded,
}

impl TvClientVariant {
    fn user_agent(self) -> &'static str {
        match self {
            Self::Samsung => TV_SAMSUNG_UA,
            Self::Downgraded => TV_DOWNGRADED_UA,
        }
    }

    fn client_context(self, visitor_data: &str) -> Value {
        let mut ctx = match self {
            Self::Samsung => json!({
                "clientName": "TVHTML5",
                "clientVersion": TV_CLIENT_VERSION,
                "deviceMake": "Samsung",
                "deviceModel": "UKS9800",
                "userAgent": TV_SAMSUNG_UA,
                "osName": "Tizen",
                "osVersion": "2.4.0",
                "hl": "en",
                "gl": "US",
            }),
            Self::Downgraded => json!({
                "clientName": "TVHTML5",
                "clientVersion": TV_CLIENT_VERSION,
                "userAgent": TV_DOWNGRADED_UA,
                "hl": "en",
                "gl": "US",
            }),
        };
        if !visitor_data.is_empty()
            && let Some(obj) = ctx.as_object_mut()
        {
            obj.insert("visitorData".to_owned(), json!(visitor_data));
        }
        ctx
    }
}

#[derive(Debug, Clone)]
struct SignedInSession {
    visitor_data: String,
    delegated_session_id: Option<String>,
    user_session_id: Option<String>,
    session_index: String,
    logged_in: bool,
    fetched_at: Instant,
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
    session_cache: AsyncMutex<HashMap<String, SignedInSession>>,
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
            session_cache: AsyncMutex::new(HashMap::new()),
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
        self.resolve_inner(
            video_id,
            need_video,
            max_video_height,
            cookies_browser,
            cookies_file,
            true,
        )
        .await
    }

    /// Resolves via `TVHTML5` (skipping anonymous `VISIONOS`), used for mid-track HTTP 403
    /// recovery if YouTube flips a `VISIONOS` stream behind a PO-token wall mid-playback.
    pub async fn resolve_without_visionos(
        &self,
        video_id: &str,
        need_video: bool,
        max_video_height: u32,
        cookies_browser: &str,
        cookies_file: &Path,
    ) -> Result<ResolvedTrack> {
        self.resolve_inner(
            video_id,
            need_video,
            max_video_height,
            cookies_browser,
            cookies_file,
            false,
        )
        .await
    }

    async fn resolve_inner(
        &self,
        video_id: &str,
        need_video: bool,
        max_video_height: u32,
        cookies_browser: &str,
        cookies_file: &Path,
        allow_visionos: bool,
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

        // 1. Fast anonymous VISIONOS path (~250 ms, zero JS solving, zero pre-roll ad wait).
        //    Probe past the ~655 KB / 1.2 MB GVS PO-token wall (~100 ms) before accepting it,
        //    because YouTube selectively returns HTTP 403 past 655 KB on VISIONOS for some tracks.
        let mut visionos_bot_checked = false;
        let mut last_err = if allow_visionos {
            match self
                .resolve_visionos(video_id, need_video, max_video_height)
                .await
            {
                Ok(track) => {
                    if self.probe_past_po_token_wall(&track).await {
                        return Ok(track);
                    }
                    tracing::debug!(
                        video_id = %video_id,
                        "VISIONOS blocked past 655 KB (PO-token wall); falling back to TVHTML5"
                    );
                    anyhow::anyhow!("VISIONOS stream blocked past 655 KB (HTTP 403)")
                }
                Err(err) => {
                    tracing::debug!(video_id = %video_id, error = %err, "VISIONOS resolve failed");
                    visionos_bot_checked = err
                        .downcast_ref::<InnerTubeRefusal>()
                        .is_some_and(|r| r.status == "LOGIN_REQUIRED");
                    err
                }
            }
        } else {
            anyhow::anyhow!("skipping VISIONOS for TVHTML5 recovery")
        };

        // 2. Signed-in TVHTML5 (`tv_samsung`, then `tv_downgraded`): works on VPN/bot-checked IPs
        //    and does NOT enforce GVS PO tokens on free or Premium accounts, preventing the ~30s
        //    (655 KB) HTTP 403 cutoff on both audio and H.264 video.
        for jar in &cookie_candidates {
            for variant in [TvClientVariant::Samsung, TvClientVariant::Downgraded] {
                match self
                    .resolve_tv_client(video_id, need_video, max_video_height, variant, Some(jar))
                    .await
                {
                    Ok(track) => {
                        *self.preferred_cookie_profile.lock().await =
                            Some(jar.source_label.clone());
                        return Ok(track);
                    }
                    Err(err) => {
                        tracing::debug!(
                            video_id = %video_id,
                            profile = %jar.source_label,
                            variant = ?variant,
                            error = %format!("{err:#}"),
                            "TVHTML5 signed-in resolve failed"
                        );
                        last_err = err;
                    }
                }
            }
        }

        // 3. Anonymous TVHTML5 fallback (matches yt-dlp `_DEFAULT_CLIENTS` when no cookies are
        //    configured or signed-in TVHTML5 refused the track).
        if !visionos_bot_checked {
            match self
                .resolve_tv_client(
                    video_id,
                    need_video,
                    max_video_height,
                    TvClientVariant::Samsung,
                    None,
                )
                .await
            {
                Ok(track) => return Ok(track),
                Err(err) => {
                    tracing::debug!(
                        video_id = %video_id,
                        error = %format!("{err:#}"),
                        "TVHTML5 anonymous resolve failed"
                    );
                    last_err = err;
                }
            }
            // Made-for-Kids videos refuse VISIONOS and TVHTML5; try IOS_PRODUCER once.
            if let Ok(track) = self.resolve_ios_producer(video_id).await
                && self.probe_past_po_token_wall(&track).await
            {
                return Ok(track);
            }
        }

        // 4. Last-resort signed-in WEB_REMIX fallback (works for YouTube Premium accounts when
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
            .resolve_tv_client(
                "dQw4w9WgXcQ",
                false,
                360,
                TvClientVariant::Samsung,
                Some(jar),
            )
            .await
        {
            Ok(track) => track,
            Err(_) => match self
                .resolve_tv_client(
                    "dQw4w9WgXcQ",
                    false,
                    360,
                    TvClientVariant::Downgraded,
                    Some(jar),
                )
                .await
            {
                Ok(track) => track,
                Err(_) => {
                    self.resolve_web_remix("dQw4w9WgXcQ", false, 360, jar)
                        .await?
                }
            },
        };
        if let Some(ready_at) = track.available_at {
            let wait = ready_at.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                tokio::time::sleep(wait.min(Duration::from_secs(12))).await;
            }
        }
        // Verify the resolved URL accepts a byte range past the ~640 KB GVS PO-token wall.
        if !self.probe_past_po_token_wall(&track).await {
            bail!("YouTube stream returned HTTP 403 past 655 KB");
        }
        Ok(())
    }

    async fn probe_past_po_token_wall(&self, track: &ResolvedTrack) -> bool {
        let probe_stream = |url: String,
                            content_length: Option<u64>,
                            ua: String,
                            cookie: Option<String>| async move {
            let probe_start = match content_length {
                Some(len) if len > PO_TOKEN_DEEP_PROBE_OFFSET + 40_000 => {
                    PO_TOKEN_DEEP_PROBE_OFFSET
                }
                Some(len) if len > PO_TOKEN_PROBE_OFFSET + 40_000 => PO_TOKEN_PROBE_OFFSET,
                _ => 0,
            };
            let probe_end = probe_start + 1023;
            let probe_url = append_range_param(&url, probe_start, probe_end);
            let mut req = self
                .http
                .get(&probe_url)
                .header("User-Agent", &ua)
                .timeout(Duration::from_secs(6));
            if let Some(c) = &cookie {
                req = req.header("Cookie", c);
            }
            req.send()
                .await
                .is_ok_and(|resp| resp.status().is_success())
        };

        let audio_fut = probe_stream(
            track.audio.url.clone(),
            track.audio.content_length,
            track.audio.user_agent.clone(),
            track.audio.cookie_header.clone(),
        );
        if let Some(vid) = &track.video {
            let video_fut = probe_stream(
                vid.url.clone(),
                vid.content_length,
                vid.user_agent.clone(),
                vid.cookie_header.clone(),
            );
            let (audio_ok, video_ok) = tokio::join!(audio_fut, video_fut);
            audio_ok && video_ok
        } else {
            audio_fut.await
        }
    }

    async fn signed_in_session(&self, jar: &YouTubeCookies) -> SignedInSession {
        {
            let guard = self.session_cache.lock().await;
            if let Some(cached) = guard.get(&jar.source_label)
                && cached.fetched_at.elapsed() < SESSION_CONTEXT_TTL
            {
                return cached.clone();
            }
        }

        let cookie_hdr = jar.cookie_header();
        let html = self
            .http
            .get("https://www.youtube.com/")
            .header("User-Agent", WEB_UA)
            .header("Cookie", &cookie_hdr)
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .ok()
            .and_then(|r| r.error_for_status().ok());
        let html = match html {
            Some(resp) => resp.text().await.unwrap_or_default(),
            None => String::new(),
        };

        let visitor_data = match extract_visitor_data(&html) {
            Some(vd) => vd,
            None => self.visitor_data().await,
        };
        let (delegated_session_id, user_session_id) = extract_session_ids(&html);
        let session_index =
            extract_ytcfg_string(&html, "SESSION_INDEX").unwrap_or_else(|| "0".to_owned());
        let logged_in = html.contains("\"LOGGED_IN\":true") || user_session_id.is_some();

        let session = SignedInSession {
            visitor_data,
            delegated_session_id,
            user_session_id,
            session_index,
            logged_in,
            fetched_at: Instant::now(),
        };
        self.session_cache
            .lock()
            .await
            .insert(jar.source_label.clone(), session.clone());
        session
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
            available_at: None,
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
            available_at: None,
        })
    }

    /// Resolves via `TVHTML5` (`tv_samsung` / `tv_downgraded`, client 7), optionally signed in
    /// with browser cookies. Does not require GVS PO tokens for free or Premium accounts,
    /// preventing mid-track 403 drops past ~30 seconds (~655 KB) on both audio and video.
    async fn resolve_tv_client(
        &self,
        video_id: &str,
        need_video: bool,
        max_video_height: u32,
        variant: TvClientVariant,
        jar: Option<&YouTubeCookies>,
    ) -> Result<ResolvedTrack> {
        let origin = "https://www.youtube.com";
        let ua = variant.user_agent();
        let (vd, cookie_header, auth, session) = match jar {
            Some(j) => {
                let sess = self.signed_in_session(j).await;
                let auth = j
                    .sapisidhash_with_session(origin, sess.user_session_id.as_deref())
                    .context("cookies missing SAPISID for signed-in TVHTML5")?;
                (
                    sess.visitor_data.clone(),
                    Some(j.cookie_header()),
                    Some(auth),
                    Some(sess),
                )
            }
            None => (self.visitor_data().await, None, None, None),
        };
        let player = self.ejs.prepared_player().await?;
        let client_ctx = variant.client_context(&vd);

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
            .header("User-Agent", ua)
            .header("X-YouTube-Client-Name", "7")
            .header("X-YouTube-Client-Version", TV_CLIENT_VERSION)
            .header("Origin", origin)
            .header("X-Origin", origin)
            .header("Referer", "https://www.youtube.com/tv")
            .timeout(Duration::from_secs(10))
            .json(&body);
        if !vd.is_empty() {
            req = req.header("X-Goog-Visitor-Id", &vd);
        }
        if let (Some(cookie), Some(auth_val), Some(sess)) = (&cookie_header, &auth, &session) {
            req = req
                .header("X-Goog-AuthUser", &sess.session_index)
                .header("Cookie", cookie)
                .header("Authorization", auth_val);
            if sess.logged_in {
                req = req.header("X-Youtube-Bootstrap-Logged-In", "true");
            }
            if let Some(dsid) = &sess.delegated_session_id {
                req = req.header("X-Goog-PageId", dsid);
            }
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
        let resolved_at = Instant::now();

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
            user_agent: ua.to_owned(),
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
                        content_length: parse_u64_field(&vfmt["contentLength"]),
                        init_end: meta.init_end,
                        index_range: meta.index_range,
                        user_agent: ua.to_owned(),
                        cookie_header,
                    })
                } else {
                    None
                }
            }
            _ => None,
        };

        let ad_wait_secs = extract_ad_wait_secs(&resp);
        let available_at =
            (ad_wait_secs > 0).then(|| resolved_at + Duration::from_secs(ad_wait_secs));

        let source = if jar.is_some() {
            "InnerTube TV (signed-in)"
        } else {
            "InnerTube TV"
        };
        tracing::info!(
            video_id = %video_id,
            source = source,
            variant = ?variant,
            cookies = jar.map(|j| j.source_label.as_str()).unwrap_or("none"),
            audio_kind = ?audio.kind,
            has_video = video.is_some(),
            ad_wait_secs = ad_wait_secs,
            "resolved YouTube track natively via TVHTML5"
        );
        Ok(ResolvedTrack {
            audio,
            video,
            source,
            available_at,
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
                        content_length: parse_u64_field(&vfmt["contentLength"]),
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
            available_at: None,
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
        content_length: parse_u64_field(&fmt["contentLength"]),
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
    extract_ytcfg_string(html, "VISITOR_DATA")
}

fn extract_ytcfg_string(html: &str, key: &str) -> Option<String> {
    let marker = format!("\"{key}\":\"");
    let start = html.find(&marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    let val = &rest[..end];
    (!val.is_empty()).then(|| val.to_owned())
}

/// Extracts `(delegated_session_id, user_session_id)` from YouTube's logged-in `ytcfg` JSON.
/// `DATASYNC_ID` is `"delegated_session_id||user_session_id"` for brand/secondary accounts
/// and `"user_session_id||"` for primary channels.
fn extract_session_ids(html: &str) -> (Option<String>, Option<String>) {
    let direct_delegated = extract_ytcfg_string(html, "DELEGATED_SESSION_ID");
    let direct_user = extract_ytcfg_string(html, "USER_SESSION_ID");
    let (ds_delegated, ds_user) = match extract_ytcfg_string(html, "DATASYNC_ID") {
        Some(ds) => match ds.split_once("||") {
            Some((first, second)) if !second.is_empty() => (
                (!first.is_empty()).then(|| first.to_owned()),
                Some(second.to_owned()),
            ),
            Some((first, _)) => (None, (!first.is_empty()).then(|| first.to_owned())),
            None => (None, Some(ds)),
        },
        None => (None, None),
    };
    (direct_delegated.or(ds_delegated), direct_user.or(ds_user))
}

/// Computes the server-side pre-roll ad wait duration (in seconds, including a 1-second safety
/// margin when non-zero) from `adPlacements` and `adSlots` in a `/youtubei/v1/player` response.
///
/// YouTube's `TVHTML5` client rejects `googlevideo.com` media requests with HTTP 403 until this
/// pre-roll ad window has elapsed on non-Premium accounts.
fn extract_ad_wait_secs(resp: &Value) -> u64 {
    let mut renderers: Vec<&Value> = Vec::new();

    if let Some(placements) = resp["adPlacements"].as_array() {
        for placement in placements {
            let apr = &placement["adPlacementRenderer"];
            if apr["config"]["adPlacementConfig"]["kind"].as_str()
                == Some("AD_PLACEMENT_KIND_START")
                && let Some(instream) = apr["renderer"]["instreamVideoAdRenderer"].as_object()
                && !instream.is_empty()
            {
                renderers.push(&apr["renderer"]["instreamVideoAdRenderer"]);
            }
        }
    }

    if let Some(slots) = resp["adSlots"].as_array() {
        for slot in slots {
            let asr = &slot["adSlotRenderer"];
            if asr["adSlotMetadata"]["triggerEvent"].as_str()
                != Some("SLOT_TRIGGER_EVENT_BEFORE_CONTENT")
            {
                continue;
            }
            let rc = &asr["fulfillmentContent"]["fulfilledLayout"]["playerBytesAdLayoutRenderer"]["renderingContent"];
            if rc["instreamVideoAdRenderer"].is_object() {
                renderers.push(&rc["instreamVideoAdRenderer"]);
            }
            if let Some(seq) =
                rc["playerBytesSequentialLayoutRenderer"]["sequentialLayouts"].as_array()
            {
                for item in seq {
                    let inner = &item["playerBytesAdLayoutRenderer"]["renderingContent"]["instreamVideoAdRenderer"];
                    if inner.is_object() {
                        renderers.push(inner);
                    }
                }
            }
        }
    }

    let mut total_secs: u64 = 0;
    for renderer in renderers {
        let skip_secs =
            parse_u64_field(&renderer["skipOffsetMilliseconds"]).map(|ms| ms.div_ceil(1000));
        let duration_secs = skip_secs.or_else(|| {
            let vars = renderer["playerVars"].as_str()?;
            let parsed = Url::parse(&format!("https://placeholder.invalid/?{vars}")).ok()?;
            parsed
                .query_pairs()
                .filter(|(k, _)| k == "length_seconds")
                .last()
                .and_then(|(_, v)| v.parse::<u64>().ok())
        });
        if let Some(secs) = duration_secs {
            total_secs = total_secs.saturating_add(secs);
        }
    }

    if total_secs == 0 {
        0
    } else {
        total_secs.saturating_add(1).min(MAX_AD_WAIT_SECS)
    }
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

    #[test]
    fn extracts_preroll_ad_wait_from_placements_and_slots() {
        assert_eq!(extract_ad_wait_secs(&json!({})), 0);

        let placement_resp = json!({
            "adPlacements": [{
                "adPlacementRenderer": {
                    "config": {
                        "adPlacementConfig": { "kind": "AD_PLACEMENT_KIND_START" }
                    },
                    "renderer": {
                        "instreamVideoAdRenderer": {
                            "playerVars": "foo=1&length_seconds=6"
                        }
                    }
                }
            }]
        });
        assert_eq!(extract_ad_wait_secs(&placement_resp), 7);

        let skippable_slot_resp = json!({
            "adSlots": [{
                "adSlotRenderer": {
                    "adSlotMetadata": { "triggerEvent": "SLOT_TRIGGER_EVENT_BEFORE_CONTENT" },
                    "fulfillmentContent": {
                        "fulfilledLayout": {
                            "playerBytesAdLayoutRenderer": {
                                "renderingContent": {
                                    "playerBytesSequentialLayoutRenderer": {
                                        "sequentialLayouts": [{
                                            "playerBytesAdLayoutRenderer": {
                                                "renderingContent": {
                                                    "instreamVideoAdRenderer": {
                                                        "skipOffsetMilliseconds": 5000,
                                                        "playerVars": "length_seconds=30"
                                                    }
                                                }
                                            }
                                        }]
                                    }
                                }
                            }
                        }
                    }
                }
            }]
        });
        assert_eq!(extract_ad_wait_secs(&skippable_slot_resp), 6);
    }

    #[test]
    fn extracts_primary_and_delegated_session_ids() {
        let primary = r#"{"DATASYNC_ID":"user123||","VISITOR_DATA":"vd1"}"#;
        assert_eq!(
            extract_session_ids(primary),
            (None, Some("user123".to_owned()))
        );
        let brand = r#"{"DATASYNC_ID":"page999||user123"}"#;
        assert_eq!(
            extract_session_ids(brand),
            (Some("page999".to_owned()), Some("user123".to_owned()))
        );
    }

    #[tokio::test]
    #[ignore = "live network check verifying audio + H.264 video stream past 655 KB PO-token wall"]
    async fn live_resolve_streams_audio_and_video_past_655kb() -> Result<()> {
        let store = crate::config::AppStore::open_default()?;
        let resolver = InnerTubeResolver::new(&store.media_cache_dir());
        for (mode, browser, allow_visionos) in [
            ("default signed-in", "zen", true),
            ("tv-fallback signed-in", "zen", false),
            ("tv-fallback anonymous", "", false),
        ] {
            let track = resolver
                .resolve_inner(
                    "r6L-GUOAhGo",
                    true,
                    360,
                    browser,
                    &store.youtube_cookies_path(),
                    allow_visionos,
                )
                .await?;
            let wait_secs = track
                .available_at
                .map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32())
                .unwrap_or(0.0);
            eprintln!(
                "[{mode}] resolved src={} audio={:?} has_video={} ad_wait={wait_secs:.1}s",
                track.source,
                track.audio.kind,
                track.video.is_some()
            );
            if let Some(ready_at) = track.available_at {
                let wait = ready_at.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            for (start, end) in [
                (0u64, 131_071u64),
                (655_360, 1_179_647),
                (2_000_000, 2_131_071),
            ] {
                let url = append_range_param(&track.audio.url, start, end);
                let mut req = resolver
                    .http()
                    .get(&url)
                    .header("User-Agent", &track.audio.user_agent);
                if let Some(c) = &track.audio.cookie_header {
                    req = req.header("Cookie", c);
                }
                let resp = req.send().await?;
                assert!(
                    resp.status().is_success(),
                    "[{mode}] audio {start}-{end} failed with HTTP {}",
                    resp.status()
                );
            }
            let vid = track
                .video
                .as_ref()
                .context("expected H.264 video stream")?;
            for (start, end) in [(0u64, vid.init_end), (655_360, 1_179_647)] {
                let url = append_range_param(&vid.url, start, end);
                let mut req = resolver
                    .http()
                    .get(&url)
                    .header("User-Agent", &vid.user_agent);
                if let Some(c) = &vid.cookie_header {
                    req = req.header("Cookie", c);
                }
                let resp = req.send().await?;
                assert!(
                    resp.status().is_success(),
                    "[{mode}] video {start}-{end} failed with HTTP {}",
                    resp.status()
                );
            }
        }
        Ok(())
    }
}
