//! Typed REST client for Twir's `/api/v1/*` endpoints with automatic OAuth token refresh.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::config::{AppStore, CachedUserProfile, StoredTokens};
use crate::oauth::{self, OAuthError};

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("not signed in to Twir")]
    Unauthenticated,
    #[error("OAuth refresh failed: {0}")]
    OAuth(#[from] OAuthError),
    #[error("HTTP transport error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Twir API error ({status}): {message}")]
    Status { status: u16, message: String },
    #[error("failed to save refreshed tokens: {0}")]
    TokenStore(String),
}

#[derive(Debug, Deserialize)]
struct DataEnvelope<T> {
    data: T,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum PlaybackOutput {
    Obs,
    Dashboard,
    Desktop,
}

impl PlaybackOutput {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Obs => "OBS overlay",
            Self::Dashboard => "Web Dashboard",
            Self::Desktop => "Desktop app",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct PlaybackLease {
    pub output: PlaybackOutput,
    pub granted: bool,
}

#[derive(Debug, Deserialize)]
struct PlaybackOutputResponse {
    output: PlaybackOutput,
}

impl ApiError {
    /// Returns `true` when the server does not yet expose the endpoint (HTTP 404/405).
    pub const fn is_unsupported_endpoint(&self) -> bool {
        matches!(
            self,
            Self::Status {
                status: 404 | 405,
                ..
            }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SongRequestMode {
    Youtube,
    Spotify,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct QueueItem {
    pub id: String,
    pub title: String,
    pub song_link: String,
    pub duration_seconds: i64,
    pub ordered_by_name: String,
    pub ordered_by_display_name: String,
    pub queue_position: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PlaybackState {
    pub video_id: String,
    pub title: String,
    pub position: f64,
    pub is_playing: bool,
    pub volume: i64,
    pub updated_at: i64,
}

#[derive(Debug, Deserialize)]
struct CurrentSongResponse {
    current: Option<PlaybackState>,
}

#[derive(Debug, Deserialize)]
struct PlayNextResponse {
    started: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackPlaylistSettings {
    pub enabled: bool,
    pub shuffle: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FallbackPlaylistItem {
    pub id: Uuid,
    pub video_id: String,
    pub title: String,
    pub author: String,
    pub duration_seconds: i64,
    pub thumbnail_url: String,
    pub position: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FallbackPlaylistView {
    pub settings: FallbackPlaylistSettings,
    pub items: Vec<FallbackPlaylistItem>,
    pub total: u64,
    pub total_items: u64,
    pub total_duration_seconds: u64,
    pub video_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackPlaylistSearchItem {
    pub video_id: String,
    pub title: String,
    pub author: String,
    pub duration_seconds: i64,
    pub thumbnail_url: String,
}

#[derive(Debug, Deserialize)]
struct FallbackPlaylistSearchResponse {
    items: Vec<FallbackPlaylistSearchItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FallbackPlaylistAddResult {
    pub added: Vec<FallbackPlaylistItem>,
    pub skipped_duplicates: usize,
    pub failed_queries: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongRequestsUserSettings {
    pub max_requests: i64,
    pub min_watch_time: i64,
    pub min_messages: i64,
    pub min_follow_time: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongRequestsSongSettings {
    pub min_length: i64,
    pub max_length: i64,
    pub min_views: i64,
    pub accepted_categories: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongRequestsDenyList {
    pub users: Vec<String>,
    pub songs: Vec<String>,
    pub channels: Vec<String>,
    pub artists_names: Vec<String>,
    pub words: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongRequestsUserTranslations {
    pub denied: String,
    pub max_requests: String,
    pub min_messages: String,
    pub min_watched: String,
    pub min_follow: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongRequestsSongTranslations {
    pub denied: String,
    pub not_found: String,
    pub already_in_queue: String,
    pub age_restrictions: String,
    pub cannot_get_information: String,
    pub live: String,
    pub max_length: String,
    pub min_length: String,
    pub requested_message: String,
    pub maximum_ordered: String,
    pub min_views: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongRequestsChannelTranslations {
    pub denied: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongRequestsTranslations {
    pub now_playing: String,
    pub not_enabled: String,
    pub no_text: String,
    pub accept_only_when_online: String,
    pub user: SongRequestsUserTranslations,
    pub song: SongRequestsSongTranslations,
    pub channel: SongRequestsChannelTranslations,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongRequestsSettings {
    pub mode: SongRequestMode,
    pub enabled: bool,
    pub accept_only_when_online: bool,
    pub max_requests: i64,
    pub channel_points_reward_id: Option<String>,
    pub kick_channel_points_reward_id: Option<String>,
    #[serde(default)]
    pub prioritize_channel_points_requests: bool,
    pub announce_play: bool,
    pub needed_votes_for_skip: i64,
    pub user: SongRequestsUserSettings,
    pub song: SongRequestsSongSettings,
    pub deny_list: SongRequestsDenyList,
    pub translations: SongRequestsTranslations,
    pub take_song_from_donation_messages: bool,
    pub player_no_cookie_mode: bool,
    pub volume: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlayingTrack {
    pub artist: String,
    pub title: String,
    pub image_url: Option<String>,
    pub canvas_url: Option<String>,
    pub url: Option<String>,
    pub progress_ms: Option<i64>,
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct NowPlayingResponse {
    data: Option<NowPlayingTrack>,
}

#[derive(Debug, Deserialize)]
struct ResolveChannelResponse {
    channel_id: Uuid,
}

#[derive(Debug, Deserialize)]
struct OAuthUserInfoDto {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    channel_id: Option<Uuid>,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    login: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    avatar: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CurrentStreamDto {
    #[serde(rename = "ChannelID", default)]
    channel_id: String,
    #[serde(rename = "UserLogin", default)]
    user_login: String,
    #[serde(rename = "UserName", default)]
    user_name: String,
    #[serde(rename = "Platform", default)]
    platform: String,
}

#[derive(Debug)]
struct AuthState {
    origin: String,
    client_id: String,
    channel_id: Option<Uuid>,
    tokens: Option<StoredTokens>,
}

/// Cloneable Twir REST client with serialized token refresh to honor refresh-token rotation.
#[derive(Clone)]
pub struct TwirClient {
    http: reqwest::Client,
    store: AppStore,
    auth: Arc<Mutex<AuthState>>,
}

impl TwirClient {
    pub fn new(
        store: AppStore,
        origin: String,
        client_id: String,
        channel_id: Option<Uuid>,
        tokens: Option<StoredTokens>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .user_agent(concat!("twir-desktop/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            store,
            auth: Arc::new(Mutex::new(AuthState {
                origin,
                client_id,
                channel_id,
                tokens,
            })),
        }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub async fn update_connection(
        &self,
        origin: String,
        client_id: String,
        channel_id: Option<Uuid>,
    ) {
        let mut guard = self.auth.lock().await;
        guard.origin = origin;
        guard.client_id = client_id;
        guard.channel_id = channel_id;
    }

    pub async fn set_tokens(&self, tokens: Option<StoredTokens>) {
        let mut guard = self.auth.lock().await;
        guard.tokens = tokens;
    }

    pub async fn sign_out(&self) -> Result<(), ApiError> {
        let (origin, client_id, token) = {
            let mut guard = self.auth.lock().await;
            let token = guard.tokens.take().map(|t| t.refresh_token);
            (guard.origin.clone(), guard.client_id.clone(), token)
        };
        let _ = self.store.clear_tokens();
        if let Some(refresh_token) = token
            && !client_id.is_empty()
        {
            let _ = oauth::revoke_token(&self.http, &origin, &client_id, &refresh_token).await;
        }
        Ok(())
    }

    /// Returns a valid access token, atomically rotating and persisting if close to expiry.
    async fn valid_auth(&self) -> Result<(String, String, Option<Uuid>), ApiError> {
        let mut guard = self.auth.lock().await;
        let origin = guard.origin.trim().trim_end_matches('/').to_owned();
        let client_id = guard.client_id.clone();
        let channel_id = guard.channel_id;
        let Some(tokens) = guard.tokens.as_ref() else {
            return Err(ApiError::Unauthenticated);
        };

        if !tokens.needs_refresh() {
            return Ok((origin, tokens.access_token.clone(), channel_id));
        }

        let refreshed =
            oauth::refresh_tokens(&self.http, &origin, &client_id, &tokens.refresh_token).await;
        match refreshed {
            Ok(fresh) => {
                self.store
                    .save_tokens(&fresh)
                    .map_err(|err| ApiError::TokenStore(err.to_string()))?;
                let access = fresh.access_token.clone();
                guard.tokens = Some(fresh);
                Ok((origin, access, channel_id))
            }
            Err(err) => {
                if matches!(
                    err,
                    OAuthError::TokenRejected {
                        status: 400 | 401,
                        ..
                    }
                ) {
                    guard.tokens = None;
                    let _ = self.store.clear_tokens();
                }
                Err(ApiError::OAuth(err))
            }
        }
    }

    async fn authed_request<B, R>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<R, ApiError>
    where
        B: Serialize + ?Sized,
        R: for<'de> Deserialize<'de>,
    {
        let (origin, token, channel_id) = self.valid_auth().await?;
        let url = format!("{origin}/api{path}");

        let mut req = self.http.request(method, &url).bearer_auth(&token);
        if let Some(id) = channel_id {
            req = req.header("X-Channel-ID", id.to_string());
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }

        let response = req.send().await?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Err(ApiError::Status {
                status: 401,
                message: "Unauthorized — please sign in again or check OAuth scopes".to_owned(),
            });
        }
        if !status.is_success() {
            let raw = response.text().await.unwrap_or_default();
            return Err(ApiError::Status {
                status: status.as_u16(),
                message: format_api_error_body(&raw),
            });
        }
        Ok(response.json().await?)
    }

    pub async fn song_requests_queue(&self) -> Result<Vec<QueueItem>, ApiError> {
        let env: DataEnvelope<Vec<QueueItem>> = self
            .authed_request(Method::GET, "/v1/song-requests/queue", None::<&()>)
            .await?;
        Ok(env.data)
    }

    pub async fn song_requests_current(&self) -> Result<Option<PlaybackState>, ApiError> {
        let resp: CurrentSongResponse = self
            .authed_request(Method::GET, "/v1/song-requests/current", None::<&()>)
            .await?;
        Ok(resp.current)
    }

    pub async fn song_requests_play(&self, video_id: &str) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            video_id: &'a str,
        }
        let _: serde_json::Value = self
            .authed_request(
                Method::POST,
                "/v1/song-requests/play",
                Some(&Body { video_id }),
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_pause(&self) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(Method::POST, "/v1/song-requests/pause", None::<&()>)
            .await?;
        Ok(())
    }

    pub async fn song_requests_skip(&self) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(Method::POST, "/v1/song-requests/skip", None::<&()>)
            .await?;
        Ok(())
    }

    pub async fn song_requests_skip_unplayable(&self, video_id: &str) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            video_id: &'a str,
        }
        let _: serde_json::Value = self
            .authed_request(
                Method::POST,
                "/v1/song-requests/skip-unplayable",
                Some(&Body { video_id }),
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_set_volume(&self, volume: i64) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body {
            volume: i64,
        }
        let _: serde_json::Value = self
            .authed_request(
                Method::POST,
                "/v1/song-requests/volume",
                Some(&Body {
                    volume: volume.clamp(0, 100),
                }),
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_update_position(&self, position: f64) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body {
            position: f64,
        }
        let _: serde_json::Value = self
            .authed_request(
                Method::POST,
                "/v1/song-requests/position",
                Some(&Body { position }),
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_delete(&self, video_id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(
                Method::DELETE,
                &format!("/v1/song-requests/queue/{video_id}"),
                None::<&()>,
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_clear_queue(&self) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(Method::DELETE, "/v1/song-requests/queue", None::<&()>)
            .await?;
        Ok(())
    }

    pub async fn song_requests_reorder(&self, video_ids: &[String]) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            video_ids: &'a [String],
        }
        let _: serde_json::Value = self
            .authed_request(
                Method::POST,
                "/v1/song-requests/reorder",
                Some(&Body { video_ids }),
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_settings(&self) -> Result<SongRequestsSettings, ApiError> {
        let env: DataEnvelope<SongRequestsSettings> = self
            .authed_request(Method::GET, "/v1/song-requests/settings", None::<&()>)
            .await?;
        Ok(env.data)
    }

    pub async fn update_song_requests_settings(
        &self,
        settings: &SongRequestsSettings,
    ) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(Method::PUT, "/v1/song-requests/settings", Some(settings))
            .await?;
        Ok(())
    }

    pub async fn song_requests_playback_output(&self) -> Result<PlaybackOutput, ApiError> {
        let res: PlaybackOutputResponse = self
            .authed_request(
                Method::GET,
                "/v1/song-requests/playback-output",
                None::<&()>,
            )
            .await?;
        Ok(res.output)
    }

    pub async fn song_requests_set_playback_output(
        &self,
        output: PlaybackOutput,
    ) -> Result<PlaybackOutput, ApiError> {
        #[derive(Serialize)]
        struct Body {
            output: PlaybackOutput,
        }
        let res: PlaybackOutputResponse = self
            .authed_request(
                Method::PUT,
                "/v1/song-requests/playback-output",
                Some(&Body { output }),
            )
            .await?;
        Ok(res.output)
    }

    pub async fn song_requests_playback_lease(
        &self,
        output: PlaybackOutput,
        instance_id: Uuid,
        release: bool,
    ) -> Result<PlaybackLease, ApiError> {
        #[derive(Serialize)]
        struct Body {
            output: PlaybackOutput,
            instance_id: Uuid,
            release: bool,
        }
        self.authed_request(
            Method::POST,
            "/v1/song-requests/playback-lease",
            Some(&Body {
                output,
                instance_id,
                release,
            }),
        )
        .await
    }

    /// Starts the next viewer queue track or falls back to the enabled fallback playlist.
    pub async fn song_requests_play_next(&self) -> Result<bool, ApiError> {
        let res: PlayNextResponse = self
            .authed_request(Method::POST, "/v1/song-requests/play-next", None::<&()>)
            .await?;
        Ok(res.started)
    }

    pub async fn song_requests_playlist(
        &self,
        page: usize,
        per_page: usize,
        search: Option<&str>,
    ) -> Result<FallbackPlaylistView, ApiError> {
        let mut path = format!("/v1/song-requests/playlist?page={page}&per_page={per_page}");
        if let Some(q) = search.map(str::trim).filter(|s| !s.is_empty()) {
            let encoded = url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>();
            path.push_str("&search=");
            path.push_str(&encoded);
        }
        self.authed_request(Method::GET, &path, None::<&()>).await
    }

    pub async fn update_song_requests_playlist_settings(
        &self,
        settings: FallbackPlaylistSettings,
    ) -> Result<FallbackPlaylistSettings, ApiError> {
        self.authed_request(
            Method::PUT,
            "/v1/song-requests/playlist/settings",
            Some(&settings),
        )
        .await
    }

    pub async fn song_requests_playlist_add(
        &self,
        queries: &[String],
        tracks: &[FallbackPlaylistSearchItem],
    ) -> Result<FallbackPlaylistAddResult, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            queries: &'a [String],
            tracks: &'a [FallbackPlaylistSearchItem],
        }
        self.authed_request(
            Method::POST,
            "/v1/song-requests/playlist/items",
            Some(&Body { queries, tracks }),
        )
        .await
    }

    pub async fn song_requests_playlist_delete_item(&self, item_id: Uuid) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(
                Method::DELETE,
                &format!("/v1/song-requests/playlist/items/{item_id}"),
                None::<&()>,
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_playlist_clear(&self) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(
                Method::DELETE,
                "/v1/song-requests/playlist/items",
                None::<&()>,
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_playlist_play_item(&self, item_id: Uuid) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(
                Method::POST,
                &format!("/v1/song-requests/playlist/items/{item_id}/play"),
                None::<&()>,
            )
            .await?;
        Ok(())
    }

    pub async fn song_requests_playlist_reorder(&self, item_ids: &[Uuid]) -> Result<(), ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            item_ids: &'a [Uuid],
        }
        let _: serde_json::Value = self
            .authed_request(
                Method::POST,
                "/v1/song-requests/playlist/reorder",
                Some(&Body { item_ids }),
            )
            .await?;
        Ok(())
    }

    /// Starts the channel's Be Right Back overlay timer (requires `overlays:edit` scope).
    pub async fn overlays_brb_start(
        &self,
        minutes: i32,
        text: Option<String>,
    ) -> Result<(), ApiError> {
        let body = BrbStartRequestBody::new(minutes, text);
        let _: serde_json::Value = self
            .authed_request(Method::PUT, "/v1/channels/overlays/brb/start", Some(&body))
            .await?;
        Ok(())
    }

    /// Stops the channel's Be Right Back overlay timer (requires `overlays:edit` scope).
    pub async fn overlays_brb_stop(&self) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .authed_request(Method::PUT, "/v1/channels/overlays/brb/stop", None::<&()>)
            .await?;
        Ok(())
    }

    pub async fn song_requests_playlist_search(
        &self,
        query: &str,
    ) -> Result<Vec<FallbackPlaylistSearchItem>, ApiError> {
        let encoded =
            url::form_urlencoded::byte_serialize(query.trim().as_bytes()).collect::<String>();
        let res: FallbackPlaylistSearchResponse = self
            .authed_request(
                Method::GET,
                &format!("/v1/song-requests/playlist/search?q={encoded}"),
                None::<&()>,
            )
            .await?;
        Ok(res.items)
    }

    /// Public Now Playing lookup across Spotify, Last.fm, VK, and Trula for `channel_id`.
    pub async fn now_playing(&self, channel_id: Uuid) -> Result<Option<NowPlayingTrack>, ApiError> {
        let origin = self
            .auth
            .lock()
            .await
            .origin
            .trim()
            .trim_end_matches('/')
            .to_owned();
        let url = format!("{origin}/api/v1/channels/{channel_id}/now-playing");
        let response = self.http.get(&url).send().await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let raw = response.text().await.unwrap_or_default();
            return Err(ApiError::Status {
                status,
                message: format_api_error_body(&raw),
            });
        }
        let body: NowPlayingResponse = response.json().await?;
        Ok(body.data)
    }

    /// Resolves a Twitch/Kick platform ID into an internal Twir channel UUID.
    pub async fn resolve_channel_by_platform(
        &self,
        platform: &str,
        platform_id: &str,
    ) -> Result<Uuid, ApiError> {
        let origin = self
            .auth
            .lock()
            .await
            .origin
            .trim()
            .trim_end_matches('/')
            .to_owned();
        let url = format!("{origin}/api/v1/channels/by-platform/{platform}/{platform_id}");
        let response = self.http.get(&url).send().await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let raw = response.text().await.unwrap_or_default();
            return Err(ApiError::Status {
                status,
                message: format_api_error_body(&raw),
            });
        }
        let body: ResolveChannelResponse = response.json().await?;
        Ok(body.channel_id)
    }

    /// Loads the signed-in user's profile.
    ///
    /// Queries `/api/oauth/userinfo` when supported by the Twir backend and falls back to
    /// `/api/v1/channels/streams/current` (returns the channel identity while live).
    pub async fn fetch_user_profile(&self) -> Result<Option<CachedUserProfile>, ApiError> {
        let (origin, token, channel_id) = self.valid_auth().await?;

        // 1. Primary: OAuth userinfo endpoint (returns full profile + avatar offline or live).
        let userinfo_url = format!("{origin}/api/oauth/userinfo");
        if let Ok(resp) = self
            .http
            .get(&userinfo_url)
            .bearer_auth(&token)
            .send()
            .await
            && resp.status().is_success()
            && let Ok(dto) = resp.json::<OAuthUserInfoDto>().await
        {
            let login = dto.login.trim().to_owned();
            let display_name = if dto.display_name.trim().is_empty() {
                login.clone()
            } else {
                dto.display_name.trim().to_owned()
            };
            if !display_name.is_empty() || !login.is_empty() {
                let mut profile = CachedUserProfile {
                    id: dto.id,
                    channel_id: dto.channel_id.or(channel_id),
                    platform: if dto.platform.trim().is_empty() {
                        "twitch".to_owned()
                    } else {
                        dto.platform
                    },
                    login,
                    display_name,
                    avatar: dto.avatar.filter(|s| !s.trim().is_empty()),
                    is_live: false,
                };
                if let Ok(stream) = self
                    .authed_request::<(), DataEnvelope<CurrentStreamDto>>(
                        Method::GET,
                        "/v1/channels/streams/current",
                        None,
                    )
                    .await
                {
                    profile.is_live = !stream.data.user_login.is_empty();
                    if profile.channel_id.is_none() {
                        profile.channel_id = stream.data.channel_id.parse::<Uuid>().ok();
                    }
                }
                return Ok(Some(profile));
            }
        }

        // 2. Fallback: live stream endpoint (works on existing Twir servers while streaming).
        if let Ok(env) = self
            .authed_request::<(), DataEnvelope<CurrentStreamDto>>(
                Method::GET,
                "/v1/channels/streams/current",
                None,
            )
            .await
        {
            let s = env.data;
            if !s.user_login.is_empty() || !s.user_name.is_empty() {
                let display_name = if s.user_name.is_empty() {
                    s.user_login.clone()
                } else {
                    s.user_name
                };
                return Ok(Some(CachedUserProfile {
                    id: None,
                    channel_id: s.channel_id.parse::<Uuid>().ok().or(channel_id),
                    platform: if s.platform.is_empty() {
                        "twitch".to_owned()
                    } else {
                        s.platform.to_lowercase()
                    },
                    login: s.user_login,
                    display_name,
                    avatar: None,
                    is_live: true,
                }));
            }
        }

        Ok(None)
    }

    /// Downloads a YouTube video's highest clean thumbnail (`maxresdefault.jpg` first, falling
    /// back to `hqdefault.jpg` cropped to remove YouTube's 4:3 black letterbox bars) plus its
    /// extracted dark ambient tint.
    pub async fn fetch_youtube_thumbnail_with_ambient(
        &self,
        video_id: &str,
    ) -> Option<(Arc<gpui_kit::Image>, Option<gpui_kit::Hsla>)> {
        let maxres = format!("https://i.ytimg.com/vi/{video_id}/maxresdefault.jpg");
        if let Some(res) = self.fetch_gpui_image_with_ambient(&maxres, false).await {
            return Some(res);
        }
        let hq = format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg");
        self.fetch_gpui_image_with_ambient(&hq, true).await
    }

    /// Downloads a remote PNG/JPEG/WebP image into a GPUI `Image` for native rendering.
    pub async fn fetch_gpui_image(&self, url: &str) -> Option<Arc<gpui_kit::Image>> {
        self.fetch_gpui_image_with_ambient(url, false)
            .await
            .map(|(img, _)| img)
    }

    /// Downloads a remote image and extracts a soft dark ambient tint from its center region.
    /// When `crop_letterbox` is true, strips top/bottom 12.5% black bars from YouTube 4:3 thumbnails.
    pub async fn fetch_gpui_image_with_ambient(
        &self,
        url: &str,
        crop_letterbox: bool,
    ) -> Option<(Arc<gpui_kit::Image>, Option<gpui_kit::Hsla>)> {
        let resp = self.http.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_lowercase();
        let bytes = resp.bytes().await.ok()?.to_vec();
        let format = detect_image_format(&content_type, &bytes)?;
        let ambient = extract_ambient_tint(&bytes);
        let final_bytes = if crop_letterbox && format == gpui_kit::ImageFormat::Jpeg {
            crop_youtube_letterbox_jpeg(&bytes).unwrap_or(bytes)
        } else {
            bytes
        };
        Some((
            Arc::new(gpui_kit::Image::from_bytes(format, final_bytes)),
            ambient,
        ))
    }
}

/// Crops the 45px top & bottom black letterbox bars from YouTube's 480×360 `hqdefault.jpg`.
fn crop_youtube_letterbox_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || (w * 3 != h * 4) {
        return None;
    }
    let bar = h / 8;
    let cropped = img.crop_imm(0, bar, w, h.saturating_sub(bar * 2));
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88);
    encoder.encode_image(&cropped).ok()?;
    Some(out)
}

/// Samples the center region of a JPEG thumbnail and computes a muted dark Cinema backdrop tint.
fn extract_ambient_tint(bytes: &[u8]) -> Option<gpui_kit::Hsla> {
    let img = image::load_from_memory(bytes).ok()?.to_rgb8();
    let (w, h) = img.dimensions();
    if w < 8 || h < 8 {
        return None;
    }

    let x0 = w / 6;
    let x1 = w - w / 6;
    let y0 = h / 5;
    let y1 = h - h / 5;
    let step_x = ((x1 - x0) / 24).max(1);
    let step_y = ((y1 - y0) / 24).max(1);

    let (mut r_sum, mut g_sum, mut b_sum, mut weight_sum) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let p = img.get_pixel(x, y);
            let r = f64::from(p[0]);
            let g = f64::from(p[1]);
            let b = f64::from(p[2]);
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let chroma = (max_c - min_c) / 255.0;
            // Weight colorful pixels slightly higher while ignoring near-black pixels.
            if max_c > 18.0 {
                let weight = 0.35 + chroma * 1.65;
                r_sum += r * weight;
                g_sum += g * weight;
                b_sum += b * weight;
                weight_sum += weight;
            }
            x += step_x;
        }
        y += step_y;
    }

    if weight_sum <= 0.0 {
        return None;
    }

    let r = (r_sum / weight_sum).clamp(0.0, 255.0) as u8;
    let g = (g_sum / weight_sum).clamp(0.0, 255.0) as u8;
    let b = (b_sum / weight_sum).clamp(0.0, 255.0) as u8;
    let rgb_u32 = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
    let mut hsla: gpui_kit::Hsla = gpui_kit::rgb(rgb_u32).into();
    // Clamp into a refined dark ambient backdrop range so white lyrics stay effortlessly legible.
    hsla.s = hsla.s.clamp(0.08, 0.34);
    hsla.l = hsla.l.clamp(0.15, 0.22);
    hsla.a = 1.0;
    Some(hsla)
}

fn detect_image_format(content_type: &str, bytes: &[u8]) -> Option<gpui_kit::ImageFormat> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) || content_type.contains("png") {
        Some(gpui_kit::ImageFormat::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || content_type.contains("jpeg")
        || content_type.contains("jpg")
    {
        Some(gpui_kit::ImageFormat::Jpeg)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
        || content_type.contains("webp")
    {
        Some(gpui_kit::ImageFormat::Webp)
    } else {
        None
    }
}

#[derive(Debug, Serialize)]
struct BrbStartRequestBody {
    time: i32,
    text: Option<String>,
}

impl BrbStartRequestBody {
    fn new(minutes: i32, text: Option<String>) -> Self {
        Self {
            time: minutes.clamp(1, 720),
            text: text.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        }
    }
}

/// Parses Twir / RFC 9457 Problem JSON error bodies into a concise human-readable message.
fn format_api_error_body(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Request failed".to_owned();
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        let detail = val["detail"]
            .as_str()
            .or_else(|| val["message"].as_str())
            .or_else(|| val["error"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let first_err = val["errors"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|e| e["message"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let title = val["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let base = match (detail, first_err) {
            (Some(d), Some(e)) => format!("{d}: {e}"),
            (Some(d), None) => d.to_owned(),
            (None, Some(e)) => e.to_owned(),
            (None, None) => title.unwrap_or(trimmed).to_owned(),
        };

        if base
            .to_ascii_lowercase()
            .contains("insufficient oauth scope")
        {
            return format!(
                "{base} — sign out and sign in again in Settings to update permissions"
            );
        }
        return base;
    }
    trimmed.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_twir_problem_json_cleanly() {
        let raw = r#"{"$schema":"https://twir.app/api/schemas/ErrorModel.json","title":"Forbidden","status":403,"detail":"insufficient OAuth scope"}"#;
        let msg = format_api_error_body(raw);
        assert!(msg.contains("insufficient OAuth scope"));
        assert!(msg.contains("sign out and sign in again"));
        assert!(!msg.contains("$schema"));

        let validation = r#"{"title":"Unprocessable Entity","status":422,"detail":"validation failed","errors":[{"message":"expected required property text"}]}"#;
        assert_eq!(
            format_api_error_body(validation),
            "validation failed: expected required property text"
        );
    }

    #[test]
    fn brb_start_request_body_always_includes_required_text_field() -> Result<(), serde_json::Error>
    {
        let empty = serde_json::to_value(BrbStartRequestBody::new(5, None))?;
        assert_eq!(empty, serde_json::json!({ "time": 5, "text": null }));

        let blank = serde_json::to_value(BrbStartRequestBody::new(5, Some("   ".to_owned())))?;
        assert_eq!(blank, serde_json::json!({ "time": 5, "text": null }));

        let with_text = serde_json::to_value(BrbStartRequestBody::new(
            10,
            Some("  Grabbing coffee  ".to_owned()),
        ))?;
        assert_eq!(
            with_text,
            serde_json::json!({ "time": 10, "text": "Grabbing coffee" })
        );
        Ok(())
    }
}
