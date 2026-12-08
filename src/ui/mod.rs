//! Root GPUI application state, background sync engine, and Twir Beta navigation shell.

mod auth_view;
pub mod components;
mod discord_view;
mod hotkeys_view;
mod lyrics_view;
mod player_view;
mod playlist_view;
mod sr_settings_view;
pub mod theme;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputState;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tokio::sync::mpsc;
use uuid::Uuid;

use self::components::{icon_btn, lucide};
use self::lyrics_view::LyricsLoadState;

use crate::config::{AppConfig, AppStore, CachedUserProfile, PresenceSource, StoredTokens};
use crate::discord_rpc::{DiscordRpcService, DiscordRpcStatus, PresenceTrack};
use crate::hotkeys::{HotkeyAction, HotkeyConfig, HotkeyService, HotkeysStatus, validate_config};
use crate::lyrics::{self, LyricsTrack};
use crate::oauth;
use crate::overlay_server::{OverlayMetadata, OverlayServerHandle};
use crate::player::{
    COOKIES_SOURCE_FILE, NativeAudioPlayer, PlaybackFailureKind, PlaybackStatus, PlayerEvent,
    PlayerSnapshot, download_managed_ytdlp, list_output_devices,
};
use crate::twir_api::{
    FallbackPlaylistSearchItem, FallbackPlaylistSettings, FallbackPlaylistView, NowPlayingTrack,
    PlaybackLease, PlaybackOutput, PlaybackState, QueueItem, SongRequestMode, SongRequestsSettings,
    TwirClient,
};
use crate::updater::{self, APP_VERSION, UpdateStatus};

const SYNC_INTERVAL: Duration = Duration::from_secs(2);
const UI_TICK_IDLE: Duration = Duration::from_millis(250);
const UI_TICK_LYRICS: Duration = Duration::from_millis(100);
const UI_TICK_VIDEO: Duration = Duration::from_millis(40);
const UI_TICK_ANIM: Duration = Duration::from_millis(16);
pub(crate) const LYRICS_ANIM_DURATION: Duration = Duration::from_millis(380);
pub(crate) const QUEUE_DRAWER_ANIM_DURATION: Duration = Duration::from_millis(260);
const POSITION_SYNC_EVERY_TICKS: u32 = 3;
const HOTKEY_VOLUME_STEP: u8 = 5;
const DEFAULT_RESTORE_VOLUME: u8 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    SongRequests,
    Hotkeys,
    DiscordRpc,
    AppSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SongRequestsSubTab {
    Playback,
    Playlist,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrSettingsSection {
    General,
    Users,
    Songs,
    Translations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyListKind {
    Users,
    Words,
    Songs,
    Channels,
    Artists,
}

/// Messages pushed from background Tokio tasks into the GPUI view.
#[derive(Debug)]
enum BgEvent {
    SignedIn(StoredTokens),
    SignInFailed(String),
    SignedOut,
    ProfileLoaded(Option<CachedUserProfile>),
    AvatarLoaded {
        url: String,
        image: Arc<Image>,
    },
    TrackThumbLoaded {
        video_id: String,
        image: Arc<Image>,
        ambient: Option<Hsla>,
    },
    LyricsLoaded {
        video_id: String,
        query: String,
        result: Result<Option<LyricsTrack>, String>,
    },
    SyncSnapshot {
        queue: Vec<QueueItem>,
        current: Option<PlaybackState>,
        now_playing: Option<NowPlayingTrack>,
        playback_lease: Option<PlaybackLease>,
        lease_supported: bool,
        error: Option<String>,
    },
    PlaybackLeaseUpdated {
        lease: Option<PlaybackLease>,
        supported: bool,
    },
    SrSettingsLoaded(Box<SongRequestsSettings>),
    SrSettingsSaved(Result<(), String>),
    FallbackPlaylistLoaded(Box<FallbackPlaylistView>),
    FallbackPlaylistUnsupported,
    FallbackPlaylistSettingsSaved(Result<FallbackPlaylistSettings, String>),
    FallbackPlaylistMutated {
        info: Option<String>,
        error: Option<String>,
    },
    FallbackPlaylistSearchLoaded(Result<Vec<FallbackPlaylistSearchItem>, String>),
    ChannelResolved {
        channel_id: Uuid,
        label: String,
    },
    YtdlpInstalled(Result<String, String>),
    UpdateStatus(UpdateStatus),
    RequestImmediateSync,
    TrackFailed {
        video_id: String,
        kind: PlaybackFailureKind,
        reason: String,
    },
    ActionError(String),
}

pub struct TwirDesktopApp {
    pub(crate) store: AppStore,
    pub(crate) rt: Arc<tokio::runtime::Runtime>,
    pub(crate) config: AppConfig,
    pub(crate) api: TwirClient,
    pub(crate) audio: NativeAudioPlayer,
    pub(crate) overlay: OverlayServerHandle,
    pub(crate) discord: DiscordRpcService,
    pub(crate) hotkeys: HotkeyService,
    bg_tx: mpsc::UnboundedSender<BgEvent>,

    pub(crate) active_tab: NavTab,
    pub(crate) sr_sub_tab: SongRequestsSubTab,
    pub(crate) signed_in: bool,
    pub(crate) auth_busy: bool,
    pub(crate) auth_show_advanced: bool,
    pub(crate) auth_error: Option<String>,

    pub(crate) profile: Option<CachedUserProfile>,
    pub(crate) avatar_url_loaded: Option<String>,
    pub(crate) avatar_image: Option<Arc<Image>>,
    pub(crate) logo_image: Arc<Image>,

    pub(crate) thumb_video_id: Option<String>,
    pub(crate) thumb_image: Option<Arc<Image>>,
    pub(crate) thumb_ambient_color: Option<Hsla>,
    pub(crate) video_frame: Option<Arc<RenderImage>>,
    retired_video_frames: Vec<Arc<RenderImage>>,
    pub(crate) lyrics_cinema_open: bool,
    pub(crate) lyrics_show_video: bool,
    pub(crate) lyrics_search_open: bool,
    pub(crate) lyrics_queue_open: bool,
    pub(crate) lyrics_queue_anim_started_at: Instant,
    pub(crate) lyrics_offset_secs: f64,
    pub(crate) lyrics_state: LyricsLoadState,
    pub(crate) lyrics_anim_from_idx: Option<usize>,
    pub(crate) lyrics_anim_to_idx: Option<usize>,
    pub(crate) lyrics_anim_started_at: Instant,
    lyrics_cache: HashMap<String, Option<LyricsTrack>>,
    pub(crate) output_devices: Vec<String>,
    pub(crate) device_dropdown_open: bool,
    pub(crate) seek_dragging_ratio: Option<f32>,
    last_seek_slider_val: i32,
    ignore_seek_events: bool,
    last_nonzero_volume: u8,
    volume_slider_dirty: bool,
    ignore_volume_events: bool,
    pub(crate) hotkey_validation_errors: HashMap<HotkeyAction, String>,

    pub(crate) queue: Vec<QueueItem>,
    pub(crate) remote_playback: Option<PlaybackState>,
    pub(crate) remote_playback_synced_at: Option<Instant>,
    pub(crate) playback_instance_id: Uuid,
    pub(crate) playback_lease: Option<PlaybackLease>,
    pub(crate) lease_supported: bool,
    pub(crate) now_playing: Option<NowPlayingTrack>,
    pub(crate) sr_settings: Option<SongRequestsSettings>,
    pub(crate) sr_settings_section: SrSettingsSection,
    pub(crate) sr_settings_saving: bool,
    pub(crate) sr_settings_dirty: bool,
    pub(crate) fallback_playlist: Option<FallbackPlaylistView>,
    pub(crate) fallback_playlist_loading: bool,
    pub(crate) fallback_playlist_busy: bool,
    pub(crate) fallback_playlist_supported: bool,
    pub(crate) fallback_playlist_page: usize,
    pub(crate) fallback_playlist_search_results: Vec<FallbackPlaylistSearchItem>,
    pub(crate) fallback_playlist_searching: bool,
    pub(crate) audio_snapshot: PlayerSnapshot,
    pub(crate) discord_status: DiscordRpcStatus,
    pub(crate) update_status: UpdateStatus,
    pub(crate) ytdlp_installing: bool,
    pub(crate) cookies_help_open: bool,

    pub(crate) banner_info: Option<String>,
    pub(crate) banner_error: Option<String>,
    pub(crate) last_synced_video_id: Option<String>,
    pub(crate) last_synced_playing: bool,
    auto_start_attempted: Option<String>,
    consecutive_playback_failures: u32,
    last_failed_video_id: Option<String>,
    position_sync_counter: u32,

    // Reusable GPUI component states
    pub(crate) origin_input: Entity<InputState>,
    pub(crate) client_id_input: Entity<InputState>,
    pub(crate) channel_id_input: Entity<InputState>,
    pub(crate) platform_id_input: Entity<InputState>,
    pub(crate) ytdlp_path_input: Entity<InputState>,
    pub(crate) volume_slider: Entity<SliderState>,
    pub(crate) seek_slider: Entity<SliderState>,
    hotkey_inputs: [Entity<InputState>; 6],

    // SR settings numeric inputs
    pub(crate) sr_max_requests_input: Entity<InputState>,
    pub(crate) sr_skip_votes_input: Entity<InputState>,
    pub(crate) sr_user_max_input: Entity<InputState>,
    pub(crate) sr_user_watch_input: Entity<InputState>,
    pub(crate) sr_user_messages_input: Entity<InputState>,
    pub(crate) sr_user_follow_input: Entity<InputState>,
    pub(crate) sr_song_min_len_input: Entity<InputState>,
    pub(crate) sr_song_max_len_input: Entity<InputState>,
    pub(crate) sr_song_min_views_input: Entity<InputState>,

    // SR deny-list quick-add inputs
    pub(crate) deny_users_input: Entity<InputState>,
    pub(crate) deny_words_input: Entity<InputState>,
    pub(crate) deny_songs_input: Entity<InputState>,
    pub(crate) deny_channels_input: Entity<InputState>,
    pub(crate) deny_artists_input: Entity<InputState>,

    // Fallback playlist inputs
    pub(crate) fallback_add_input: Entity<InputState>,
    pub(crate) fallback_filter_input: Entity<InputState>,
    pub(crate) lyrics_search_input: Entity<InputState>,

    // SR chat message translation inputs
    pub(crate) tr_now_playing_input: Entity<InputState>,
    pub(crate) tr_not_enabled_input: Entity<InputState>,
    pub(crate) tr_no_text_input: Entity<InputState>,
    pub(crate) tr_online_only_input: Entity<InputState>,
    pub(crate) tr_requested_input: Entity<InputState>,
    pub(crate) tr_not_found_input: Entity<InputState>,
    pub(crate) tr_already_queued_input: Entity<InputState>,
    pub(crate) tr_max_len_input: Entity<InputState>,
    pub(crate) tr_min_len_input: Entity<InputState>,
    pub(crate) tr_min_views_input: Entity<InputState>,
    pub(crate) tr_user_max_input: Entity<InputState>,
    pub(crate) tr_user_denied_input: Entity<InputState>,

    _subscriptions: Vec<Subscription>,
}

impl TwirDesktopApp {
    pub fn new(
        store: AppStore,
        rt: Arc<tokio::runtime::Runtime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = store.load_config();
        let tokens = store.load_tokens();
        let signed_in = tokens.is_some();
        let cached_profile = if signed_in {
            config.cached_profile.clone()
        } else {
            None
        };

        let api = TwirClient::new(
            store.clone(),
            config.normalized_origin(),
            config.oauth_client_id.clone(),
            config.channel_id,
            tokens,
        );
        let (audio, mut player_events) = NativeAudioPlayer::spawn(
            rt.handle(),
            store.bin_dir(),
            store.media_cache_dir(),
            store.youtube_cookies_path(),
            config.volume,
            config.video_enabled,
            config.audio_output_device.clone(),
            config.ytdlp_path.clone(),
            config.youtube_cookies_browser.clone(),
        );
        let overlay = OverlayServerHandle::spawn(rt.handle(), audio.clone());
        let output_devices = list_output_devices();
        let discord =
            DiscordRpcService::spawn(config.discord_rpc_enabled, config.resolved_discord_app_id());
        let (hotkeys, mut hotkey_rx) = HotkeyService::start(&config.hotkeys);

        let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<BgEvent>();

        let event_api = api.clone();
        let event_bg_tx = bg_tx.clone();
        rt.spawn(async move {
            while let Some(ev) = player_events.recv().await {
                match ev {
                    PlayerEvent::TrackFinished { video_id } => {
                        tracing::info!(video_id = %video_id, "local track finished; advancing Twir queue");
                        skip_and_advance_queue(
                            event_api.clone(),
                            event_bg_tx.clone(),
                            Some(video_id),
                        )
                        .await;
                    }
                    PlayerEvent::TrackFailed {
                        video_id,
                        kind,
                        reason,
                    } => {
                        tracing::warn!(video_id = %video_id, ?kind, error = %reason, "local playback failed");
                        let _ = event_bg_tx.send(BgEvent::TrackFailed {
                            video_id,
                            kind,
                            reason,
                        });
                    }
                }
            }
        });

        let origin_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://twir.app")
                .default_value(config.twir_origin.clone())
        });
        let client_id_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Public OAuth Client ID from Twir -> Applications")
                .default_value(config.oauth_client_id.clone())
        });
        let channel_id_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional Twir Channel UUID (auto-filled when userinfo is available)")
                .default_value(
                    config
                        .channel_id
                        .map(|id| id.to_string())
                        .unwrap_or_default(),
                )
        });
        let platform_id_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Twitch numeric user ID (to resolve UUID)")
        });
        let ytdlp_path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Leave empty to auto-detect yt-dlp")
                .default_value(config.ytdlp_path.clone())
        });

        let volume_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(f32::from(config.volume))
        });
        let seek_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1000.0)
                .step(1.0)
                .default_value(0.0)
        });
        let hotkey_inputs = HotkeyAction::ALL.map(|action| {
            let value = config.hotkeys.binding(action).to_owned();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(action.placeholder())
                    .default_value(value)
            })
        });

        let sr_max_requests_input = cx.new(|cx| InputState::new(window, cx).default_value("100"));
        let sr_skip_votes_input = cx.new(|cx| InputState::new(window, cx).default_value("3"));
        let sr_user_max_input = cx.new(|cx| InputState::new(window, cx).default_value("5"));
        let sr_user_watch_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let sr_user_messages_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let sr_user_follow_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let sr_song_min_len_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let sr_song_max_len_input = cx.new(|cx| InputState::new(window, cx).default_value("600"));
        let sr_song_min_views_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));

        let deny_users_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add username or ID..."));
        let deny_words_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add blocked word..."));
        let deny_songs_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add YouTube video ID..."));
        let deny_channels_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add YouTube channel ID..."));
        let deny_artists_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add artist name..."));

        let fallback_add_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search YouTube or paste video / playlist URLs...")
        });
        let fallback_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter playlist tracks..."));
        let lyrics_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Artist - Song title"));

        let tr_now_playing_input = cx.new(|cx| InputState::new(window, cx));
        let tr_not_enabled_input = cx.new(|cx| InputState::new(window, cx));
        let tr_no_text_input = cx.new(|cx| InputState::new(window, cx));
        let tr_online_only_input = cx.new(|cx| InputState::new(window, cx));
        let tr_requested_input = cx.new(|cx| InputState::new(window, cx));
        let tr_not_found_input = cx.new(|cx| InputState::new(window, cx));
        let tr_already_queued_input = cx.new(|cx| InputState::new(window, cx));
        let tr_max_len_input = cx.new(|cx| InputState::new(window, cx));
        let tr_min_len_input = cx.new(|cx| InputState::new(window, cx));
        let tr_min_views_input = cx.new(|cx| InputState::new(window, cx));
        let tr_user_max_input = cx.new(|cx| InputState::new(window, cx));
        let tr_user_denied_input = cx.new(|cx| InputState::new(window, cx));

        let volume_sub = cx.subscribe(&volume_slider, |this, _, event: &SliderEvent, cx| {
            if this.ignore_volume_events {
                return;
            }
            if let SliderEvent::Change(val) = event {
                let vol = val.start().round().clamp(0.0, 100.0) as u8;
                this.on_volume_changed(vol, cx);
            }
        });
        let seek_sub = cx.subscribe(&seek_slider, |this, _, event: &SliderEvent, cx| {
            if this.ignore_seek_events {
                return;
            }
            match event {
                SliderEvent::Change(val) => {
                    this.seek_dragging_ratio = Some((val.start() / 1000.0).clamp(0.0, 1.0));
                    cx.notify();
                }
                SliderEvent::Release(val) => {
                    let ratio = (val.start() / 1000.0).clamp(0.0, 1.0);
                    this.seek_dragging_ratio = None;
                    let duration = this.current_track_duration_secs();
                    if duration > 0 {
                        let target = f64::from(ratio) * (duration as f64);
                        this.seek_to(target, cx);
                    }
                }
            }
        });

        cx.spawn(async move |this, cx| {
            let mut sync_elapsed = Duration::from_secs(10);
            let mut tick = UI_TICK_IDLE;
            loop {
                cx.background_executor().timer(tick).await;
                sync_elapsed += tick;

                let mut drained = Vec::new();
                while let Ok(ev) = bg_rx.try_recv() {
                    drained.push(ev);
                }

                let should_sync = sync_elapsed >= SYNC_INTERVAL;
                if should_sync {
                    sync_elapsed = Duration::ZERO;
                }

                let mut next_tick = UI_TICK_IDLE;
                let alive = this.update(cx, |app, cx| {
                    for ev in drained {
                        app.handle_bg_event(ev, cx);
                    }
                    app.audio_snapshot = app.audio.snapshot();
                    if app.audio_snapshot.status == PlaybackStatus::Playing {
                        app.consecutive_playback_failures = 0;
                        app.last_failed_video_id = None;
                    }
                    app.discord_status = app.discord.status();
                    app.poll_video_frame();
                    app.update_lyrics_animation();
                    app.sync_overlay_state();
                    let playing = app.audio_snapshot.status == PlaybackStatus::Playing
                        || app.remote_playback.as_ref().is_some_and(|p| p.is_playing);
                    let lyrics_animating = app.lyrics_cinema_open
                        && (app.lyrics_anim_started_at.elapsed()
                            < LYRICS_ANIM_DURATION + Duration::from_millis(32)
                            || app.lyrics_queue_anim_started_at.elapsed()
                                < QUEUE_DRAWER_ANIM_DURATION + Duration::from_millis(32));
                    let video_active =
                        (app.config.video_enabled || app.overlay.viewer_count() > 0) && playing;
                    next_tick = if lyrics_animating {
                        UI_TICK_ANIM
                    } else if video_active {
                        UI_TICK_VIDEO
                    } else if app.lyrics_cinema_open && playing {
                        UI_TICK_LYRICS
                    } else {
                        UI_TICK_IDLE
                    };
                    if should_sync {
                        app.trigger_background_sync();
                    }
                    cx.notify();
                });
                tick = next_tick;
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            while let Some(action) = hotkey_rx.recv().await {
                if this
                    .update(cx, |app, cx| {
                        app.handle_hotkey_action(action, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let audio_snapshot = audio.snapshot();
        let discord_status = discord.status();
        let last_nonzero_volume = if config.volume > 0 {
            config.volume
        } else {
            DEFAULT_RESTORE_VOLUME
        };
        let auth_show_advanced = config.oauth_client_id.trim().is_empty();
        let logo_image = Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            theme::TWIR_LOGO_SVG.to_vec(),
        ));

        let mut app = Self {
            store,
            rt,
            config,
            api,
            audio,
            overlay,
            discord,
            hotkeys,
            bg_tx,
            active_tab: NavTab::SongRequests,
            sr_sub_tab: SongRequestsSubTab::Playback,
            signed_in,
            auth_busy: false,
            auth_show_advanced,
            auth_error: None,
            profile: cached_profile,
            avatar_url_loaded: None,
            avatar_image: None,
            logo_image,
            thumb_video_id: None,
            thumb_image: None,
            thumb_ambient_color: None,
            video_frame: None,
            retired_video_frames: Vec::new(),
            lyrics_cinema_open: false,
            lyrics_show_video: true,
            lyrics_search_open: false,
            lyrics_queue_open: false,
            lyrics_queue_anim_started_at: Instant::now() - QUEUE_DRAWER_ANIM_DURATION,
            lyrics_offset_secs: 0.0,
            lyrics_state: LyricsLoadState::Idle,
            lyrics_anim_from_idx: None,
            lyrics_anim_to_idx: None,
            lyrics_anim_started_at: Instant::now() - LYRICS_ANIM_DURATION,
            lyrics_cache: HashMap::new(),
            output_devices,
            device_dropdown_open: false,
            seek_dragging_ratio: None,
            last_seek_slider_val: 0,
            ignore_seek_events: false,
            last_nonzero_volume,
            volume_slider_dirty: false,
            ignore_volume_events: false,
            hotkey_validation_errors: HashMap::new(),
            queue: Vec::new(),
            remote_playback: None,
            remote_playback_synced_at: None,
            playback_instance_id: Uuid::new_v4(),
            playback_lease: None,
            lease_supported: true,
            now_playing: None,
            sr_settings: None,
            sr_settings_section: SrSettingsSection::General,
            sr_settings_saving: false,
            sr_settings_dirty: false,
            fallback_playlist: None,
            fallback_playlist_loading: false,
            fallback_playlist_busy: false,
            fallback_playlist_supported: true,
            fallback_playlist_page: 0,
            fallback_playlist_search_results: Vec::new(),
            fallback_playlist_searching: false,
            audio_snapshot,
            discord_status,
            update_status: UpdateStatus::Idle,
            ytdlp_installing: false,
            cookies_help_open: false,
            banner_info: None,
            banner_error: None,
            last_synced_video_id: None,
            last_synced_playing: false,
            auto_start_attempted: None,
            consecutive_playback_failures: 0,
            last_failed_video_id: None,
            position_sync_counter: 0,
            origin_input,
            client_id_input,
            channel_id_input,
            platform_id_input,
            ytdlp_path_input,
            volume_slider,
            seek_slider,
            hotkey_inputs,
            sr_max_requests_input,
            sr_skip_votes_input,
            sr_user_max_input,
            sr_user_watch_input,
            sr_user_messages_input,
            sr_user_follow_input,
            sr_song_min_len_input,
            sr_song_max_len_input,
            sr_song_min_views_input,
            deny_users_input,
            deny_words_input,
            deny_songs_input,
            deny_channels_input,
            deny_artists_input,
            fallback_add_input,
            fallback_filter_input,
            lyrics_search_input,
            tr_now_playing_input,
            tr_not_enabled_input,
            tr_no_text_input,
            tr_online_only_input,
            tr_requested_input,
            tr_not_found_input,
            tr_already_queued_input,
            tr_max_len_input,
            tr_min_len_input,
            tr_min_views_input,
            tr_user_max_input,
            tr_user_denied_input,
            _subscriptions: vec![volume_sub, seek_sub],
        };

        if let Some(url) = app.profile.as_ref().and_then(|p| p.avatar.clone()) {
            app.request_avatar_load(url);
        }
        if app.signed_in {
            app.fetch_user_profile();
            app.fetch_sr_settings();
            app.trigger_background_sync();
        }
        app
    }

    fn handle_bg_event(&mut self, event: BgEvent, _cx: &mut Context<Self>) {
        match event {
            BgEvent::SignedIn(tokens) => {
                self.auth_busy = false;
                self.auth_error = None;
                self.signed_in = true;
                self.banner_error = None;
                self.banner_info = Some("Signed in to Twir.".to_owned());
                if let Err(err) = self.store.save_tokens(&tokens) {
                    self.banner_error = Some(format!("Failed to save tokens: {err}"));
                }
                let api = self.api.clone();
                self.rt.spawn(async move {
                    api.set_tokens(Some(tokens)).await;
                });
                self.fetch_user_profile();
                self.fetch_sr_settings();
                self.trigger_background_sync();
            }
            BgEvent::SignInFailed(msg) => {
                self.auth_busy = false;
                self.auth_error = Some(msg);
            }
            BgEvent::SignedOut => {
                self.signed_in = false;
                self.profile = None;
                self.avatar_image = None;
                self.avatar_url_loaded = None;
                self.config.cached_profile = None;
                let _ = self.store.save_config(&self.config);
                self.queue.clear();
                self.remote_playback = None;
                self.playback_lease = None;
                self.sr_settings = None;
                self.fallback_playlist = None;
                self.fallback_playlist_search_results.clear();
                self.lyrics_cinema_open = false;
                self.lyrics_state = LyricsLoadState::Idle;
                self.lyrics_cache.clear();
                self.thumb_ambient_color = None;
                self.audio.stop();
                self.discord.set_track(None);
                self.banner_info = Some("Signed out of Twir.".to_owned());
            }
            BgEvent::ProfileLoaded(profile) => {
                if let Some(prof) = profile {
                    if let Some(cid) = prof.channel_id
                        && self.config.channel_id.is_none()
                    {
                        self.config.channel_id = Some(cid);
                        let api = self.api.clone();
                        let origin = self.config.normalized_origin();
                        let client_id = self.config.oauth_client_id.clone();
                        self.rt.spawn(async move {
                            api.update_connection(origin, client_id, Some(cid)).await;
                        });
                    }
                    if let Some(avatar_url) = prof.avatar.clone()
                        && self.avatar_url_loaded.as_deref() != Some(avatar_url.as_str())
                    {
                        self.request_avatar_load(avatar_url);
                    }
                    self.config.cached_profile = Some(prof.clone());
                    let _ = self.store.save_config(&self.config);
                    self.profile = Some(prof);
                }
            }
            BgEvent::AvatarLoaded { url, image } => {
                self.avatar_url_loaded = Some(url);
                self.avatar_image = Some(image);
            }
            BgEvent::TrackThumbLoaded {
                video_id,
                image,
                ambient,
            } => {
                if self
                    .remote_playback
                    .as_ref()
                    .is_some_and(|p| p.video_id == video_id)
                {
                    self.thumb_video_id = Some(video_id);
                    self.thumb_image = Some(image);
                    self.thumb_ambient_color = ambient;
                }
            }
            BgEvent::LyricsLoaded {
                video_id,
                query,
                result,
            } => {
                if let Ok(ref track_opt) = result {
                    self.lyrics_cache
                        .insert(video_id.clone(), track_opt.clone());
                }
                let is_still_current = self
                    .remote_playback
                    .as_ref()
                    .is_some_and(|p| p.video_id == video_id);
                if is_still_current {
                    self.lyrics_state = match result {
                        Ok(Some(track)) => LyricsLoadState::Loaded { video_id, track },
                        Ok(None) => LyricsLoadState::NotFound { video_id, query },
                        Err(message) => LyricsLoadState::Error { video_id, message },
                    };
                    self.reconcile_discord_presence();
                }
            }
            BgEvent::SyncSnapshot {
                queue,
                current,
                now_playing,
                playback_lease,
                lease_supported,
                error,
            } => {
                self.queue = queue;
                self.remote_playback = current;
                self.remote_playback_synced_at =
                    self.remote_playback.as_ref().map(|_| Instant::now());
                self.now_playing = now_playing;
                self.lease_supported = lease_supported;
                if lease_supported {
                    self.playback_lease = playback_lease;
                } else {
                    self.playback_lease = None;
                }
                if let Some(err) = error {
                    self.banner_error = Some(err);
                } else {
                    self.banner_error = None;
                }
                self.ensure_current_thumbnail();
                self.ensure_current_lyrics();
                self.reconcile_local_audio();
                self.prefetch_upcoming_track();
                self.reconcile_discord_presence();
                self.sync_overlay_state();
            }
            BgEvent::PlaybackLeaseUpdated { lease, supported } => {
                self.lease_supported = supported;
                self.playback_lease = if supported { lease } else { None };
                self.reconcile_local_audio();
                self.sync_overlay_state();
            }
            BgEvent::SrSettingsLoaded(settings) => {
                self.sr_settings = Some(*settings);
                self.sr_settings_dirty = true;
            }
            BgEvent::SrSettingsSaved(res) => {
                self.sr_settings_saving = false;
                match res {
                    Ok(()) => {
                        self.banner_error = None;
                        self.banner_info = Some("Song Requests settings saved.".to_owned());
                    }
                    Err(err) => {
                        self.banner_error = Some(format!("Failed to save SR settings: {err}"));
                    }
                }
            }
            BgEvent::FallbackPlaylistLoaded(view) => {
                self.fallback_playlist_loading = false;
                self.fallback_playlist_busy = false;
                self.fallback_playlist_supported = true;
                self.fallback_playlist = Some(*view);
            }
            BgEvent::FallbackPlaylistUnsupported => {
                self.fallback_playlist_loading = false;
                self.fallback_playlist_busy = false;
                self.fallback_playlist_supported = false;
            }
            BgEvent::FallbackPlaylistSettingsSaved(res) => {
                self.fallback_playlist_busy = false;
                match res {
                    Ok(settings) => {
                        if let Some(view) = self.fallback_playlist.as_mut() {
                            view.settings = settings;
                        }
                        self.banner_error = None;
                        self.banner_info = Some("Fallback playlist settings updated.".to_owned());
                    }
                    Err(err) => {
                        self.banner_error = Some(format!(
                            "Failed to update fallback playlist settings: {err}"
                        ));
                    }
                }
            }
            BgEvent::FallbackPlaylistMutated { info, error } => {
                self.fallback_playlist_busy = false;
                if let Some(err) = error {
                    self.banner_error = Some(err);
                } else {
                    self.banner_error = None;
                    if let Some(msg) = info {
                        self.banner_info = Some(msg);
                    }
                }
                self.fetch_fallback_playlist_page(self.fallback_playlist_page, None);
            }
            BgEvent::FallbackPlaylistSearchLoaded(res) => {
                self.fallback_playlist_searching = false;
                match res {
                    Ok(items) => {
                        self.fallback_playlist_search_results = items;
                    }
                    Err(err) => {
                        self.banner_error = Some(format!("YouTube search failed: {err}"));
                    }
                }
            }
            BgEvent::ChannelResolved { channel_id, label } => {
                self.config.channel_id = Some(channel_id);
                self.config.channel_label = Some(label.clone());
                let _ = self.store.save_config(&self.config);
                let api = self.api.clone();
                let origin = self.config.normalized_origin();
                let client_id = self.config.oauth_client_id.clone();
                self.rt.spawn(async move {
                    api.update_connection(origin, client_id, Some(channel_id))
                        .await;
                });
                self.banner_info = Some(format!("Resolved channel {label} -> {channel_id}"));
            }
            BgEvent::YtdlpInstalled(res) => {
                self.ytdlp_installing = false;
                match res {
                    Ok(path) => {
                        self.audio.refresh_ytdlp();
                        self.banner_error = None;
                        self.banner_info = Some(format!("Installed yt-dlp at {path}"));
                    }
                    Err(err) => {
                        self.banner_error = Some(format!("Failed to install yt-dlp: {err}"));
                    }
                }
            }
            BgEvent::UpdateStatus(status) => {
                self.update_status = status;
            }
            BgEvent::RequestImmediateSync => {
                self.trigger_background_sync();
            }
            BgEvent::TrackFailed {
                video_id,
                kind,
                reason,
            } => {
                self.handle_track_failed(video_id, kind, reason);
            }
            BgEvent::ActionError(err) => {
                self.banner_error = Some(err);
            }
        }
    }

    fn request_avatar_load(&mut self, url: String) {
        self.avatar_url_loaded = Some(url.clone());
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            if let Some(image) = api.fetch_gpui_image(&url).await {
                let _ = tx.send(BgEvent::AvatarLoaded { url, image });
            }
        });
    }

    fn poll_video_frame(&mut self) {
        let next = self.audio.latest_video_frame();
        let changed = match (&self.video_frame, &next) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            if let Some(old) = self.video_frame.take() {
                self.retired_video_frames.push(old);
            }
            self.video_frame = next;
        }
    }

    fn prefetch_upcoming_track(&self) {
        if !self.config.local_audio_enabled || !self.has_desktop_playback_lease() {
            return;
        }
        let current_vid = self
            .remote_playback
            .as_ref()
            .map(|p| p.video_id.as_str())
            .filter(|s| !s.is_empty());
        let local_vid = self.audio_snapshot.video_id.as_deref();
        if let Some(next_item) = self.queue.iter().find(|item| {
            Some(item.id.as_str()) != current_vid && Some(item.id.as_str()) != local_vid
        }) {
            self.audio.prefetch(next_item.id.clone());
        }
    }

    pub(crate) fn current_track_duration_secs(&self) -> i64 {
        let Some(current) = self.remote_playback.as_ref() else {
            return 0;
        };
        self.queue
            .iter()
            .find(|item| item.id == current.video_id)
            .map(|q| q.duration_seconds)
            .unwrap_or(0)
    }

    pub(crate) fn seek_to(&mut self, position_secs: f64, cx: &mut Context<Self>) {
        let clamped = position_secs.max(0.0);
        if let Some(remote) = self.remote_playback.as_mut() {
            remote.position = clamped;
        }
        if self.config.local_audio_enabled && self.has_desktop_playback_lease() {
            self.audio.seek(clamped);
        }
        if self.signed_in {
            let api = self.api.clone();
            self.rt.spawn(async move {
                let _ = api.song_requests_update_position(clamped).await;
            });
        }
        cx.notify();
    }

    fn sync_volume_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.volume_slider_dirty {
            return;
        }
        self.volume_slider_dirty = false;
        let vol = f32::from(self.config.volume);
        self.ignore_volume_events = true;
        self.volume_slider.update(cx, |slider, cx| {
            slider.set_value(vol, window, cx);
        });
        self.ignore_volume_events = false;
    }

    fn sync_seek_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.seek_dragging_ratio.is_some() {
            return;
        }
        let duration = self.current_track_duration_secs();
        let pos = self.live_playback_position_secs();
        let target_permille = if duration > 0 {
            ((pos / duration as f64).clamp(0.0, 1.0) * 1000.0).round() as i32
        } else {
            0
        };
        if (target_permille - self.last_seek_slider_val).abs() >= 2 {
            self.last_seek_slider_val = target_permille;
            self.ignore_seek_events = true;
            self.seek_slider.update(cx, |slider, cx| {
                slider.set_value(target_permille as f32, window, cx);
            });
            self.ignore_seek_events = false;
        }
    }

    pub(crate) fn toggle_video_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.video_enabled = enabled;
        let _ = self.store.save_config(&self.config);
        self.audio.set_video_enabled(enabled);
        if !enabled && let Some(old) = self.video_frame.take() {
            self.retired_video_frames.push(old);
        }
        if let Some(remote) = &self.remote_playback
            && remote.is_playing
            && self.config.local_audio_enabled
        {
            self.audio.play(
                remote.video_id.clone(),
                self.audio_snapshot.position_secs.max(remote.position),
            );
        }
        cx.notify();
    }

    pub(crate) fn toggle_device_dropdown(&mut self, cx: &mut Context<Self>) {
        self.device_dropdown_open = !self.device_dropdown_open;
        if self.device_dropdown_open {
            self.output_devices = list_output_devices();
        }
        cx.notify();
    }

    pub(crate) fn select_output_device(&mut self, device: Option<String>, cx: &mut Context<Self>) {
        self.device_dropdown_open = false;
        if self.config.audio_output_device == device {
            cx.notify();
            return;
        }
        self.config.audio_output_device = device.clone();
        let _ = self.store.save_config(&self.config);
        self.audio.set_output_device(device);
        // Restart active stream at current position so the new output device applies immediately.
        if let Some(remote) = &self.remote_playback
            && remote.is_playing
            && self.config.local_audio_enabled
            && self.has_desktop_playback_lease()
        {
            let pos = self.audio_snapshot.position_secs.max(remote.position);
            self.audio.stop();
            self.audio.play(remote.video_id.clone(), pos);
        }
        cx.notify();
    }

    pub(crate) fn select_youtube_cookies_browser(&mut self, browser: &str, cx: &mut Context<Self>) {
        let normalized = browser.trim().to_owned();
        if self.config.youtube_cookies_browser == normalized {
            return;
        }
        self.config.youtube_cookies_browser = normalized.clone();
        let _ = self.store.save_config(&self.config);
        self.audio.set_cookies_browser(normalized.clone());
        self.consecutive_playback_failures = 0;
        self.last_failed_video_id = None;
        self.banner_error = None;
        self.banner_info = Some(if normalized.is_empty() {
            "Disabled yt-dlp browser cookies.".to_owned()
        } else if normalized == COOKIES_SOURCE_FILE {
            "Using saved cookies.txt for YouTube playback.".to_owned()
        } else {
            format!("Using {normalized} cookies for YouTube playback.")
        });
        if let Some(remote) = &self.remote_playback
            && remote.is_playing
            && self.config.local_audio_enabled
            && self.has_desktop_playback_lease()
            && matches!(self.audio_snapshot.status, PlaybackStatus::Error(_))
        {
            self.audio.play(remote.video_id.clone(), remote.position);
        }
        cx.notify();
    }

    pub(crate) fn paste_youtube_cookies_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(raw) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|text| !text.trim().is_empty())
        else {
            self.banner_error = Some(
                "Clipboard is empty — copy your YouTube cookies.txt or Cookie header first."
                    .to_owned(),
            );
            cx.notify();
            return;
        };

        match self.store.save_youtube_cookies(&raw) {
            Ok(count) => {
                self.config.youtube_cookies_browser = COOKIES_SOURCE_FILE.to_owned();
                let _ = self.store.save_config(&self.config);
                self.audio
                    .set_cookies_browser(COOKIES_SOURCE_FILE.to_owned());
                self.consecutive_playback_failures = 0;
                self.last_failed_video_id = None;
                self.banner_error = None;
                self.banner_info = Some(format!(
                    "Saved {count} YouTube cookies — active for yt-dlp playback."
                ));
                if let Some(remote) = &self.remote_playback
                    && remote.is_playing
                    && self.config.local_audio_enabled
                    && self.has_desktop_playback_lease()
                    && matches!(self.audio_snapshot.status, PlaybackStatus::Error(_))
                {
                    self.audio.play(remote.video_id.clone(), remote.position);
                }
            }
            Err(err) => {
                self.banner_error = Some(format!("Could not import cookies: {err}"));
            }
        }
        cx.notify();
    }

    pub(crate) fn clear_youtube_cookies(&mut self, cx: &mut Context<Self>) {
        let _ = self.store.clear_youtube_cookies();
        if self.config.youtube_cookies_browser == COOKIES_SOURCE_FILE {
            self.config.youtube_cookies_browser.clear();
            let _ = self.store.save_config(&self.config);
            self.audio.set_cookies_browser(String::new());
        }
        self.banner_info = Some("Cleared saved YouTube cookies.".to_owned());
        cx.notify();
    }

    fn handle_track_failed(&mut self, video_id: String, kind: PlaybackFailureKind, reason: String) {
        if self.last_failed_video_id.as_deref() == Some(video_id.as_str()) {
            return;
        }
        let is_current = self
            .remote_playback
            .as_ref()
            .is_some_and(|p| p.video_id == video_id);
        if !is_current {
            return;
        }

        self.last_failed_video_id = Some(video_id.clone());
        self.consecutive_playback_failures = self.consecutive_playback_failures.saturating_add(1);

        let track_title = self
            .remote_playback
            .as_ref()
            .filter(|p| p.video_id == video_id && !p.title.trim().is_empty())
            .map(|p| p.title.clone())
            .unwrap_or_else(|| video_id.clone());

        let stop_loop = match kind {
            PlaybackFailureKind::YouTubeBotCheck => self.consecutive_playback_failures >= 2,
            PlaybackFailureKind::VideoUnavailable | PlaybackFailureKind::Other => {
                self.consecutive_playback_failures >= 3
            }
        };

        if stop_loop {
            self.audio.stop();
            let api = self.api.clone();
            let tx = self.bg_tx.clone();
            self.rt.spawn(async move {
                let _ = api.song_requests_pause().await;
                let _ = tx.send(BgEvent::RequestImmediateSync);
            });
            self.banner_info = None;
            self.banner_error = Some(match kind {
                PlaybackFailureKind::YouTubeBotCheck => {
                    "YouTube blocked playback (bot check: sign-in required). Open Settings -> Native Media Engine -> YouTube Cookies and pick your browser, or switch output to OBS / Web.".to_owned()
                }
                PlaybackFailureKind::VideoUnavailable | PlaybackFailureKind::Other => {
                    format!("Playback paused after repeated failures ({reason}). Check Settings or skip manually.")
                }
            });
            return;
        }

        self.banner_info = None;
        self.banner_error = Some(match kind {
            PlaybackFailureKind::YouTubeBotCheck => format!(
                "YouTube bot check blocked \"{track_title}\" — skipping to next track. Pick a browser in Settings -> YouTube Cookies to fix."
            ),
            PlaybackFailureKind::VideoUnavailable | PlaybackFailureKind::Other => {
                format!("Skipped unplayable track \"{track_title}\": {reason}")
            }
        });

        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            skip_unplayable_and_advance_queue(api, tx, video_id).await;
        });
    }

    pub(crate) fn refresh_output_devices(&mut self, cx: &mut Context<Self>) {
        self.output_devices = list_output_devices();
        cx.notify();
    }

    fn ensure_current_thumbnail(&mut self) {
        let Some(video_id) = self
            .remote_playback
            .as_ref()
            .map(|p| p.video_id.clone())
            .filter(|id| !id.is_empty())
        else {
            self.thumb_video_id = None;
            self.thumb_image = None;
            return;
        };

        if self.thumb_video_id.as_deref() == Some(video_id.as_str()) {
            return;
        }
        self.thumb_video_id = Some(video_id.clone());
        self.thumb_image = None;
        self.thumb_ambient_color = None;

        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            if let Some((image, ambient)) =
                api.fetch_youtube_thumbnail_with_ambient(&video_id).await
            {
                let _ = tx.send(BgEvent::TrackThumbLoaded {
                    video_id,
                    image,
                    ambient,
                });
            }
        });
    }

    fn update_lyrics_animation(&mut self) {
        let next_idx = match &self.lyrics_state {
            LyricsLoadState::Loaded { track, .. } if track.has_synced() => {
                let pos = self.live_playback_position_secs() + self.lyrics_offset_secs;
                lyrics::active_line_index(&track.synced, pos)
            }
            _ => None,
        };
        if next_idx != self.lyrics_anim_to_idx {
            self.lyrics_anim_from_idx = self.lyrics_anim_to_idx;
            self.lyrics_anim_to_idx = next_idx;
            self.lyrics_anim_started_at = Instant::now();
        }
    }

    fn ensure_current_lyrics(&mut self) {
        let Some(remote) = &self.remote_playback else {
            self.lyrics_state = LyricsLoadState::Idle;
            self.lyrics_offset_secs = 0.0;
            return;
        };
        if remote.video_id.is_empty() {
            self.lyrics_state = LyricsLoadState::Idle;
            return;
        }

        let already_matches = match &self.lyrics_state {
            LyricsLoadState::Loading { video_id }
            | LyricsLoadState::Loaded { video_id, .. }
            | LyricsLoadState::NotFound { video_id, .. }
            | LyricsLoadState::Error { video_id, .. } => video_id == &remote.video_id,
            LyricsLoadState::Idle => false,
        };
        if already_matches {
            return;
        }

        let video_id = remote.video_id.clone();
        self.lyrics_offset_secs = 0.0;

        if let Some(cached) = self.lyrics_cache.get(&video_id) {
            self.lyrics_state = match cached.clone() {
                Some(track) => LyricsLoadState::Loaded { video_id, track },
                None => LyricsLoadState::NotFound {
                    video_id,
                    query: remote.title.clone(),
                },
            };
            return;
        }

        let query = remote.title.clone();
        if query.trim().is_empty() {
            return;
        }
        let duration_secs = self
            .queue
            .iter()
            .find(|item| item.id == video_id)
            .map(|item| item.duration_seconds)
            .filter(|&d| d > 0);

        self.lyrics_state = LyricsLoadState::Loading {
            video_id: video_id.clone(),
        };
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let result = lyrics::fetch_lyrics(&query, duration_secs).await;
            let _ = tx.send(BgEvent::LyricsLoaded {
                video_id,
                query,
                result,
            });
        });
    }

    pub(crate) fn search_lyrics_manually(&mut self, cx: &mut Context<Self>) {
        let query = self.lyrics_search_input.read(cx).value().trim().to_owned();
        if query.is_empty() {
            return;
        }
        let Some(video_id) = self
            .remote_playback
            .as_ref()
            .map(|p| p.video_id.clone())
            .filter(|id| !id.is_empty())
        else {
            return;
        };

        self.lyrics_offset_secs = 0.0;
        self.lyrics_search_open = false;
        self.lyrics_state = LyricsLoadState::Loading {
            video_id: video_id.clone(),
        };
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let result = lyrics::fetch_lyrics(&query, None).await;
            let _ = tx.send(BgEvent::LyricsLoaded {
                video_id,
                query,
                result,
            });
        });
        cx.notify();
    }

    pub(crate) fn toggle_lyrics_cinema(&mut self, cx: &mut Context<Self>) {
        self.lyrics_cinema_open = !self.lyrics_cinema_open;
        if self.lyrics_cinema_open {
            self.ensure_current_lyrics();
        }
        cx.notify();
    }

    pub(crate) fn toggle_cinema_queue(&mut self, cx: &mut Context<Self>) {
        if self.lyrics_cinema_open {
            self.lyrics_queue_open = !self.lyrics_queue_open;
            self.lyrics_queue_anim_started_at = Instant::now();
        } else {
            self.active_tab = NavTab::SongRequests;
            self.sr_sub_tab = SongRequestsSubTab::Playback;
        }
        cx.notify();
    }

    pub(crate) fn copy_lyrics_overlay_url(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = self.overlay.lyrics_only_url() {
            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
            self.banner_error = None;
            self.banner_info = Some(format!(
                "Copied OBS Lyrics Overlay URL ({url}) — transparent synced lyrics for OBS."
            ));
        } else {
            self.banner_error = Some("OBS overlay server is still starting...".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn fetch_user_profile(&self) {
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            if let Ok(profile) = api.fetch_user_profile().await {
                let _ = tx.send(BgEvent::ProfileLoaded(profile));
            }
        });
    }

    pub(crate) fn trigger_background_sync(&self) {
        let signed_in = self.signed_in;
        let channel_id = self.config.channel_id;
        let source = self.config.presence_source;
        let local_audio_enabled = self.config.local_audio_enabled;
        let instance_id = self.playback_instance_id;
        let lease_supported = self.lease_supported;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();

        if !signed_in && channel_id.is_none() {
            return;
        }

        self.rt.spawn(async move {
            let mut error = None;
            let mut next_lease_supported = lease_supported;
            let (queue, current, playback_lease) = if signed_in {
                let q = match api.song_requests_queue().await {
                    Ok(items) => items,
                    Err(err) => {
                        error = Some(err.to_string());
                        Vec::new()
                    }
                };
                let c = match api.song_requests_current().await {
                    Ok(state) => state,
                    Err(err) => {
                        if error.is_none() {
                            error = Some(err.to_string());
                        }
                        None
                    }
                };
                let lease = if next_lease_supported {
                    if local_audio_enabled {
                        match api
                            .song_requests_playback_lease(
                                PlaybackOutput::Desktop,
                                instance_id,
                                false,
                            )
                            .await
                        {
                            Ok(lease) => Some(lease),
                            Err(err) if err.is_unsupported_endpoint() => {
                                next_lease_supported = false;
                                None
                            }
                            Err(_) => None,
                        }
                    } else {
                        match api.song_requests_playback_output().await {
                            Ok(output) => Some(PlaybackLease {
                                output,
                                granted: false,
                            }),
                            Err(err) if err.is_unsupported_endpoint() => {
                                next_lease_supported = false;
                                None
                            }
                            Err(_) => None,
                        }
                    }
                } else {
                    None
                };
                (q, c, lease)
            } else {
                (Vec::new(), None, None)
            };

            let should_fetch_np = channel_id.is_some()
                && matches!(source, PresenceSource::Auto | PresenceSource::NowPlaying);
            let now_playing = if should_fetch_np && let Some(cid) = channel_id {
                api.now_playing(cid).await.ok().flatten()
            } else {
                None
            };

            let _ = tx.send(BgEvent::SyncSnapshot {
                queue,
                current,
                now_playing,
                playback_lease,
                lease_supported: next_lease_supported,
                error,
            });
        });
    }

    pub(crate) fn has_desktop_playback_lease(&self) -> bool {
        if !self.lease_supported {
            return true;
        }
        self.playback_lease
            .is_some_and(|lease| lease.output == PlaybackOutput::Desktop && lease.granted)
    }

    pub(crate) fn playback_lease_hint(&self) -> Option<(String, Hsla)> {
        if !self.signed_in || !self.lease_supported {
            return None;
        }
        let lease = self.playback_lease?;
        if !self.config.local_audio_enabled {
            return Some((
                format!("Twir output: {}", lease.output.label()),
                theme::ink_muted(),
            ));
        }
        match (lease.output, lease.granted) {
            (PlaybackOutput::Desktop, true) => Some((
                "Exclusive Desktop lease active".to_owned(),
                theme::status_success_text(),
            )),
            (PlaybackOutput::Desktop, false) => Some((
                "Waiting for previous player to stop...".to_owned(),
                theme::status_warning_text(),
            )),
            (other, _) => Some((
                format!("Active output: {} (muted here)", other.label()),
                theme::status_warning_text(),
            )),
        }
    }

    fn reconcile_local_audio(&mut self) {
        let is_youtube_mode = self
            .sr_settings
            .as_ref()
            .is_none_or(|s| s.mode == SongRequestMode::Youtube);

        if !self.config.local_audio_enabled
            || !is_youtube_mode
            || !self.has_desktop_playback_lease()
        {
            if self.audio_snapshot.status != PlaybackStatus::Idle {
                self.audio.stop();
            }
            self.last_synced_video_id = None;
            self.last_synced_playing = false;
            return;
        }

        let Some(remote) = &self.remote_playback else {
            if self.last_synced_video_id.is_some() {
                self.audio.stop();
                self.last_synced_video_id = None;
                self.last_synced_playing = false;
            }
            // Active desktop player automatically starts the next queued track when idle
            // (e.g. after skip, track finish, chat `!skip`, or first viewer `!sr`).
            if let Some(next) = self.queue.first() {
                if self.auto_start_attempted.as_deref() != Some(next.id.as_str()) {
                    let next_id = next.id.clone();
                    self.auto_start_attempted = Some(next_id.clone());
                    self.play_video(next_id);
                }
            } else {
                self.auto_start_attempted = None;
            }
            return;
        };

        self.auto_start_attempted = None;

        let same_video = self.last_synced_video_id.as_deref() == Some(remote.video_id.as_str());
        if remote.is_playing {
            if !same_video {
                self.audio.play(remote.video_id.clone(), remote.position);
            } else if !self.last_synced_playing {
                match self.audio_snapshot.status {
                    PlaybackStatus::Paused => self.audio.resume(),
                    PlaybackStatus::Idle | PlaybackStatus::Error(_) => {
                        self.audio.play(remote.video_id.clone(), remote.position);
                    }
                    PlaybackStatus::Playing | PlaybackStatus::Loading(_) => {}
                }
            } else if self.audio_snapshot.status == PlaybackStatus::Playing {
                let drift = (remote.position - self.audio_snapshot.position_secs).abs();
                if drift > 6.0 && remote.position > 0.0 {
                    self.audio.seek(remote.position);
                } else {
                    self.position_sync_counter += 1;
                    if self.position_sync_counter >= POSITION_SYNC_EVERY_TICKS {
                        self.position_sync_counter = 0;
                        let pos = self.audio_snapshot.position_secs;
                        let api = self.api.clone();
                        self.rt.spawn(async move {
                            let _ = api.song_requests_update_position(pos).await;
                        });
                    }
                }
            }
        } else if same_video && self.last_synced_playing {
            self.audio.pause();
        }

        self.last_synced_video_id = Some(remote.video_id.clone());
        self.last_synced_playing = remote.is_playing;
    }

    fn reconcile_discord_presence(&self) {
        if !self.config.discord_rpc_enabled {
            self.discord.set_track(None);
            return;
        }

        let sr_track = self.build_sr_presence_track();
        let np_track = self.build_now_playing_presence_track();

        let selected = match self.config.presence_source {
            PresenceSource::Auto => sr_track.or(np_track),
            PresenceSource::SongRequests => sr_track,
            PresenceSource::NowPlaying => np_track,
        };
        self.discord.set_track(selected);
    }

    fn build_sr_presence_track(&self) -> Option<PresenceTrack> {
        let state = self.remote_playback.as_ref()?;
        if !state.is_playing || state.video_id.is_empty() {
            return None;
        }
        let queued = self.queue.iter().find(|item| item.id == state.video_id);
        let fallback_item = self
            .fallback_playlist
            .as_ref()
            .and_then(|pl| pl.items.iter().find(|item| item.video_id == state.video_id));
        let subtitle = queued
            .map(|q| {
                let name = if q.ordered_by_display_name.is_empty() {
                    &q.ordered_by_name
                } else {
                    &q.ordered_by_display_name
                };
                format!("Requested by {name}")
            })
            .or_else(|| {
                fallback_item
                    .filter(|item| !item.author.trim().is_empty())
                    .map(|item| item.author.clone())
            })
            .unwrap_or_else(|| "Twir Song Requests".to_owned());

        let pos_secs = self.live_playback_position_secs();
        let duration_ms = queued
            .map(|q| q.duration_seconds * 1000)
            .filter(|&d| d > 0)
            .or_else(|| {
                fallback_item
                    .map(|item| item.duration_seconds * 1000)
                    .filter(|&d| d > 0)
            })
            .or_else(|| match &self.lyrics_state {
                LyricsLoadState::Loaded { video_id, track } if video_id == &state.video_id => track
                    .duration_secs
                    .map(|s| (s * 1000.0).round() as i64)
                    .filter(|&d| d > 0),
                _ => None,
            });

        let cover_tooltip = match self.playback_lease {
            Some(lease) if lease.output != PlaybackOutput::Desktop => {
                format!("Twir Song Requests · {}", lease.output.label())
            }
            _ => "Twir Song Requests".to_owned(),
        };

        Some(PresenceTrack {
            title: state.title.clone(),
            subtitle,
            cover_url: Some(format!(
                "https://i.ytimg.com/vi/{}/hqdefault.jpg",
                state.video_id
            )),
            cover_tooltip,
            track_url: Some(format!("https://youtu.be/{}", state.video_id)),
            position_ms: Some((pos_secs.max(0.0) * 1000.0) as i64),
            duration_ms,
        })
    }

    fn build_now_playing_presence_track(&self) -> Option<PresenceTrack> {
        let track = self.now_playing.as_ref()?;
        if track.title.trim().is_empty() {
            return None;
        }
        Some(PresenceTrack {
            title: track.title.clone(),
            subtitle: if track.artist.trim().is_empty() {
                "Twir Now Playing".to_owned()
            } else {
                track.artist.clone()
            },
            cover_url: track.image_url.clone(),
            cover_tooltip: "Twir Now Playing".to_owned(),
            track_url: track.url.clone(),
            position_ms: track.progress_ms,
            duration_ms: track.duration_ms,
        })
    }

    pub(crate) fn start_oauth_sign_in(&mut self, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        let origin = self.origin_input.read(cx).value().to_string();
        let client_id = self.client_id_input.read(cx).value().to_string();
        self.config.twir_origin = if origin.trim().is_empty() {
            crate::config::DEFAULT_TWIR_ORIGIN.to_owned()
        } else {
            origin.trim().to_owned()
        };
        if !client_id.trim().is_empty() {
            self.config.oauth_client_id = client_id.trim().to_owned();
        }
        self.config.apply_compiled_defaults();
        let _ = self.store.save_config(&self.config);

        let normalized_origin = self.config.normalized_origin();
        let cid = self.config.oauth_client_id.clone();
        let api = self.api.clone();
        let http = api.http().clone();
        let tx = self.bg_tx.clone();
        let channel_id = self.config.channel_id;

        self.auth_busy = true;
        self.auth_error = None;
        cx.notify();

        self.rt.spawn(async move {
            api.update_connection(normalized_origin.clone(), cid.clone(), channel_id)
                .await;
            match oauth::sign_in_interactive(&http, &normalized_origin, &cid).await {
                Ok(tokens) => {
                    let _ = tx.send(BgEvent::SignedIn(tokens));
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::SignInFailed(err.to_string()));
                }
            }
        });
    }

    pub(crate) fn sign_out(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        let instance_id = self.playback_instance_id;
        let should_release = self.signed_in && self.lease_supported;
        self.rt.spawn(async move {
            if should_release {
                let _ = api
                    .song_requests_playback_lease(PlaybackOutput::Desktop, instance_id, true)
                    .await;
            }
            let _ = api.sign_out().await;
            let _ = tx.send(BgEvent::SignedOut);
        });
        cx.notify();
    }

    pub(crate) fn fetch_sr_settings(&self) {
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            match api.song_requests_settings().await {
                Ok(settings) => {
                    let _ = tx.send(BgEvent::SrSettingsLoaded(Box::new(settings)));
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::ActionError(format!(
                        "Could not load Song Requests settings: {err}"
                    )));
                }
            }
        });
    }

    pub(crate) fn fetch_fallback_playlist(&mut self, cx: &mut Context<Self>) {
        let filter = self
            .fallback_filter_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let search = (!filter.is_empty()).then_some(filter);
        self.fallback_playlist_loading = true;
        self.fetch_fallback_playlist_page(self.fallback_playlist_page, search);
        cx.notify();
    }

    pub(crate) fn fetch_fallback_playlist_page(&self, page: usize, search: Option<String>) {
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            match api
                .song_requests_playlist(page, 20, search.as_deref())
                .await
            {
                Ok(view) => {
                    let _ = tx.send(BgEvent::FallbackPlaylistLoaded(Box::new(view)));
                }
                Err(err) if err.is_unsupported_endpoint() => {
                    let _ = tx.send(BgEvent::FallbackPlaylistUnsupported);
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::ActionError(format!(
                        "Could not load fallback playlist: {err}"
                    )));
                }
            }
        });
    }

    pub(crate) fn set_fallback_playlist_page(&mut self, page: usize, cx: &mut Context<Self>) {
        self.fallback_playlist_page = page;
        self.fetch_fallback_playlist(cx);
    }

    pub(crate) fn update_fallback_playlist_settings(
        &mut self,
        enabled: bool,
        shuffle: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.fallback_playlist.as_mut() {
            view.settings.enabled = enabled;
            view.settings.shuffle = shuffle;
        }
        self.fallback_playlist_busy = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();
        self.rt.spawn(async move {
            let res = api
                .update_song_requests_playlist_settings(FallbackPlaylistSettings {
                    enabled,
                    shuffle,
                })
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::FallbackPlaylistSettingsSaved(res));
        });
    }

    pub(crate) fn submit_fallback_playlist_add(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self.fallback_add_input.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            return;
        }
        let queries: Vec<String> = raw
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if queries.is_empty() {
            return;
        }
        self.fallback_add_input.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        self.fallback_playlist_search_results.clear();
        self.fallback_playlist_busy = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();
        self.rt.spawn(async move {
            match api.song_requests_playlist_add(&queries, &[]).await {
                Ok(res) => {
                    let msg = if res.failed_queries.is_empty() {
                        format!(
                            "Added {} track(s) to fallback playlist{}.",
                            res.added.len(),
                            if res.skipped_duplicates > 0 {
                                format!(" ({} duplicate skipped)", res.skipped_duplicates)
                            } else {
                                String::new()
                            }
                        )
                    } else {
                        format!(
                            "Added {} track(s), {} failed.",
                            res.added.len(),
                            res.failed_queries.len()
                        )
                    };
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: Some(msg),
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: None,
                        error: Some(format!("Failed to add tracks: {err}")),
                    });
                }
            }
        });
    }

    pub(crate) fn search_fallback_playlist_youtube(&mut self, cx: &mut Context<Self>) {
        let raw = self.fallback_add_input.read(cx).value().trim().to_owned();
        if raw.len() < 2 {
            self.fallback_playlist_search_results.clear();
            cx.notify();
            return;
        }
        self.fallback_playlist_searching = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();
        self.rt.spawn(async move {
            let res = api
                .song_requests_playlist_search(&raw)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::FallbackPlaylistSearchLoaded(res));
        });
    }

    pub(crate) fn add_fallback_playlist_search_item(
        &mut self,
        track: FallbackPlaylistSearchItem,
        cx: &mut Context<Self>,
    ) {
        self.fallback_playlist_busy = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();
        self.rt.spawn(async move {
            let title = track.title.clone();
            match api.song_requests_playlist_add(&[], &[track]).await {
                Ok(res) => {
                    let msg = if res.added.is_empty() {
                        format!("Already in fallback playlist: {title}")
                    } else {
                        format!("Added to fallback playlist: {title}")
                    };
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: Some(msg),
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: None,
                        error: Some(format!("Failed to add track: {err}")),
                    });
                }
            }
        });
    }

    pub(crate) fn delete_fallback_playlist_item(&mut self, item_id: Uuid, cx: &mut Context<Self>) {
        self.fallback_playlist_busy = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();
        self.rt.spawn(async move {
            match api.song_requests_playlist_delete_item(item_id).await {
                Ok(()) => {
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: None,
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: None,
                        error: Some(format!("Failed to delete item: {err}")),
                    });
                }
            }
        });
    }

    pub(crate) fn clear_fallback_playlist(&mut self, cx: &mut Context<Self>) {
        self.fallback_playlist_busy = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();
        self.rt.spawn(async move {
            match api.song_requests_playlist_clear().await {
                Ok(()) => {
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: Some("Cleared fallback playlist.".to_owned()),
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: None,
                        error: Some(format!("Failed to clear fallback playlist: {err}")),
                    });
                }
            }
        });
    }

    pub(crate) fn play_fallback_playlist_item(&mut self, item_id: Uuid, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();
        self.rt.spawn(async move {
            if let Err(err) = api.song_requests_playlist_play_item(item_id).await {
                let _ = tx.send(BgEvent::ActionError(format!(
                    "Failed to play fallback track: {err}"
                )));
            }
            let _ = tx.send(BgEvent::RequestImmediateSync);
        });
    }

    pub(crate) fn toggle_accept_requests(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(mut settings) = self.sr_settings.clone() else {
            return;
        };
        settings.enabled = enabled;
        self.sr_settings = Some(settings.clone());
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();
        self.rt.spawn(async move {
            let res = api
                .update_song_requests_settings(&settings)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::SrSettingsSaved(res));
        });
    }

    pub(crate) fn on_volume_changed(&mut self, volume: u8, cx: &mut Context<Self>) {
        if self.config.volume == volume {
            return;
        }
        if volume > 0 {
            self.last_nonzero_volume = volume;
        }
        self.config.volume = volume;
        self.audio.set_volume(volume);
        let _ = self.store.save_config(&self.config);
        if self.signed_in {
            let api = self.api.clone();
            self.rt.spawn(async move {
                let _ = api.song_requests_set_volume(i64::from(volume)).await;
            });
        }
        cx.notify();
    }

    pub(crate) fn handle_hotkey_action(&mut self, action: HotkeyAction, cx: &mut Context<Self>) {
        match action {
            HotkeyAction::PlayPause => {
                if !self.signed_in {
                    return;
                }
                let is_playing = self.remote_playback.as_ref().is_some_and(|p| p.is_playing);
                if is_playing {
                    if let Some(remote) = self.remote_playback.as_mut() {
                        remote.is_playing = false;
                    }
                    self.pause_playback();
                    cx.notify();
                } else if let Some(vid) = self
                    .remote_playback
                    .as_ref()
                    .map(|p| p.video_id.clone())
                    .filter(|id| !id.is_empty())
                    .or_else(|| self.queue.first().map(|q| q.id.clone()))
                {
                    if let Some(remote) = self.remote_playback.as_mut()
                        && remote.video_id == vid
                    {
                        remote.is_playing = true;
                    }
                    self.play_video(vid);
                    cx.notify();
                }
            }
            HotkeyAction::Skip => {
                if !self.signed_in {
                    return;
                }
                self.skip_track();
                cx.notify();
            }
            HotkeyAction::VolumeUp => {
                let next = self
                    .config
                    .volume
                    .saturating_add(HOTKEY_VOLUME_STEP)
                    .min(100);
                self.volume_slider_dirty = true;
                self.on_volume_changed(next, cx);
            }
            HotkeyAction::VolumeDown => {
                let next = self.config.volume.saturating_sub(HOTKEY_VOLUME_STEP);
                self.volume_slider_dirty = true;
                self.on_volume_changed(next, cx);
            }
            HotkeyAction::MuteToggle => {
                let next = if self.config.volume > 0 {
                    self.last_nonzero_volume = self.config.volume;
                    0
                } else {
                    self.last_nonzero_volume.clamp(1, 100)
                };
                self.volume_slider_dirty = true;
                self.on_volume_changed(next, cx);
            }
            HotkeyAction::ToggleRequests => {
                if !self.signed_in {
                    return;
                }
                if let Some(settings) = &self.sr_settings {
                    let next_enabled = !settings.enabled;
                    self.toggle_accept_requests(next_enabled, cx);
                } else {
                    self.fetch_sr_settings();
                }
            }
        }
    }

    pub(crate) fn hotkey_input(&self, action: HotkeyAction) -> &Entity<InputState> {
        &self.hotkey_inputs[action.index()]
    }

    pub(crate) fn toggle_hotkeys_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.hotkeys.enabled = enabled;
        self.hotkey_validation_errors.clear();
        if let Err(err) = self.store.save_config(&self.config) {
            self.banner_error = Some(format!("Failed to save config: {err}"));
            cx.notify();
            return;
        }
        let status = self.hotkeys.apply_config(&self.config.hotkeys);
        self.banner_error = None;
        self.banner_info = Some(format!("Global hotkeys: {}", status.label()));
        cx.notify();
    }

    pub(crate) fn clear_hotkey_input(
        &mut self,
        action: HotkeyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hotkey_inputs[action.index()].update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
        self.hotkey_validation_errors.remove(&action);
        cx.notify();
    }

    pub(crate) fn reset_hotkeys_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = HotkeyConfig {
            enabled: self.config.hotkeys.enabled,
            ..HotkeyConfig::default()
        };
        for action in HotkeyAction::ALL {
            let value = defaults.binding(action).to_owned();
            self.hotkey_inputs[action.index()].update(cx, |state, cx| {
                state.set_value(value, window, cx);
            });
        }
        self.hotkey_validation_errors.clear();
        self.config.hotkeys = defaults;
        if let Err(err) = self.store.save_config(&self.config) {
            self.banner_error = Some(format!("Failed to save config: {err}"));
            cx.notify();
            return;
        }
        let status = self.hotkeys.apply_config(&self.config.hotkeys);
        self.banner_error = None;
        self.banner_info = Some(format!("Reset hotkeys to defaults ({}).", status.label()));
        cx.notify();
    }

    pub(crate) fn save_hotkeys(&mut self, cx: &mut Context<Self>) {
        let mut next = HotkeyConfig {
            enabled: self.config.hotkeys.enabled,
            ..HotkeyConfig::default()
        };
        for action in HotkeyAction::ALL {
            let raw = self.hotkey_inputs[action.index()]
                .read(cx)
                .value()
                .trim()
                .to_owned();
            next.set_binding(action, raw);
        }

        if let Err(errors) = validate_config(&next) {
            let count = errors.len();
            self.hotkey_validation_errors = errors;
            self.banner_info = None;
            self.banner_error = Some(format!(
                "Could not save hotkeys: fix {count} invalid or duplicate shortcut(s) below."
            ));
            cx.notify();
            return;
        }

        self.hotkey_validation_errors.clear();
        self.config.hotkeys = next;
        if let Err(err) = self.store.save_config(&self.config) {
            self.banner_error = Some(format!("Failed to save config: {err}"));
            cx.notify();
            return;
        }

        let status = self.hotkeys.apply_config(&self.config.hotkeys);
        let reg_errors = self.hotkeys.binding_errors().len();
        if reg_errors > 0 {
            self.banner_info = None;
            self.banner_error = Some(format!(
                "Hotkeys saved, but {reg_errors} binding(s) could not be registered by the OS."
            ));
        } else {
            self.banner_error = None;
            self.banner_info = Some(match &status {
                HotkeysStatus::Disabled => "Hotkeys saved (currently disabled).".to_owned(),
                HotkeysStatus::Active(n) => format!("Hotkeys saved — {n} shortcut(s) active."),
                HotkeysStatus::Unavailable(reason) => {
                    format!("Hotkeys saved, but unavailable in this session: {reason}")
                }
            });
        }
        cx.notify();
    }

    pub(crate) fn claim_desktop_playback_output(&mut self, cx: &mut Context<Self>) {
        if !self.signed_in {
            return;
        }
        self.config.local_audio_enabled = true;
        let _ = self.store.save_config(&self.config);
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        let instance_id = self.playback_instance_id;
        self.rt.spawn(async move {
            match api
                .song_requests_set_playback_output(PlaybackOutput::Desktop)
                .await
            {
                Ok(_) => {
                    let lease = api
                        .song_requests_playback_lease(PlaybackOutput::Desktop, instance_id, false)
                        .await
                        .ok();
                    let _ = tx.send(BgEvent::PlaybackLeaseUpdated {
                        lease,
                        supported: true,
                    });
                }
                Err(err) if err.is_unsupported_endpoint() => {
                    let _ = tx.send(BgEvent::PlaybackLeaseUpdated {
                        lease: None,
                        supported: false,
                    });
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::ActionError(format!(
                        "Could not switch playback output to Desktop: {err}"
                    )));
                }
            }
        });
        cx.notify();
    }

    pub(crate) fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let next = if self.config.volume == 0 {
            self.last_nonzero_volume.max(10)
        } else {
            self.last_nonzero_volume = self.config.volume;
            0
        };
        self.on_volume_changed(next, cx);
        self.volume_slider_dirty = true;
        cx.notify();
    }

    pub(crate) fn toggle_local_audio(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.local_audio_enabled = enabled;
        let _ = self.store.save_config(&self.config);
        if !enabled {
            self.audio.stop();
            self.last_synced_video_id = None;
            self.last_synced_playing = false;
            if self.signed_in && self.lease_supported {
                let api = self.api.clone();
                let tx = self.bg_tx.clone();
                let instance_id = self.playback_instance_id;
                self.rt.spawn(async move {
                    if let Ok(lease) = api
                        .song_requests_playback_lease(PlaybackOutput::Desktop, instance_id, true)
                        .await
                    {
                        let _ = tx.send(BgEvent::PlaybackLeaseUpdated {
                            lease: Some(lease),
                            supported: true,
                        });
                    }
                });
            }
        } else if self.signed_in && self.lease_supported {
            self.claim_desktop_playback_output(cx);
        } else {
            self.reconcile_local_audio();
        }
        cx.notify();
    }

    pub(crate) fn play_video(&self, video_id: String) {
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            match api.song_requests_play(&video_id).await {
                Ok(()) => {
                    let _ = tx.send(BgEvent::RequestImmediateSync);
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::ActionError(format!("Play failed: {err}")));
                }
            }
        });
    }

    pub(crate) fn pause_playback(&self) {
        self.audio.pause();
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            match api.song_requests_pause().await {
                Ok(()) => {
                    let _ = tx.send(BgEvent::RequestImmediateSync);
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::ActionError(format!("Pause failed: {err}")));
                }
            }
        });
    }

    pub(crate) fn skip_track(&self) {
        let skipped_id = self
            .remote_playback
            .as_ref()
            .map(|p| p.video_id.clone())
            .filter(|id| !id.is_empty());
        self.audio.stop();
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            skip_and_advance_queue(api, tx, skipped_id).await;
        });
    }

    pub(crate) fn copy_overlay_url(&mut self, video_only: bool, cx: &mut Context<Self>) {
        let url = if video_only {
            self.overlay.video_only_url()
        } else {
            self.overlay.overlay_url()
        };
        if let Some(url) = url {
            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
            self.banner_error = None;
            self.banner_info = Some(format!(
                "Copied OBS Browser Source URL ({url}) — paste in OBS (muted video synced to desktop audio)."
            ));
        } else {
            self.banner_error = Some("OBS overlay server is still starting...".to_owned());
        }
        cx.notify();
    }

    fn sync_overlay_state(&self) {
        let current = self.remote_playback.as_ref();
        let current_item =
            current.and_then(|p| self.queue.iter().find(|item| item.id == p.video_id));
        let position_seconds = self.live_playback_position_secs();
        let is_playing = if self.has_desktop_playback_lease() && self.config.local_audio_enabled {
            self.audio_snapshot.status == PlaybackStatus::Playing
        } else {
            current.is_some_and(|p| p.is_playing)
        };
        let has_video = self.audio_snapshot.ffmpeg_path.is_some()
            && (self.video_frame.is_some() || self.overlay.viewer_count() > 0);
        let video_id = current
            .map(|p| p.video_id.clone())
            .filter(|id| !id.is_empty());
        let thumbnail_url = video_id
            .as_deref()
            .map(|id| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
        let requester = current_item
            .map(|item| {
                if item.ordered_by_display_name.is_empty() {
                    item.ordered_by_name.clone()
                } else {
                    item.ordered_by_display_name.clone()
                }
            })
            .unwrap_or_default();

        let (active_lyric, next_lyric) = self.current_synced_lyric_pair();

        self.overlay.update_state(OverlayMetadata {
            video_id,
            title: current.map(|p| p.title.clone()).unwrap_or_default(),
            requester,
            duration_seconds: current_item.map(|q| q.duration_seconds).unwrap_or(0),
            position_seconds,
            is_playing,
            has_video,
            thumbnail_url,
            active_lyric,
            next_lyric,
            updated_at_ms: chrono::Utc::now().timestamp_millis(),
        });
    }

    pub(crate) fn delete_queue_item(&self, video_id: String) {
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            if let Err(err) = api.song_requests_delete(&video_id).await {
                let _ = tx.send(BgEvent::ActionError(format!("Delete failed: {err}")));
            }
        });
    }

    pub(crate) fn clear_queue(&self) {
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            if let Err(err) = api.song_requests_clear_queue().await {
                let _ = tx.send(BgEvent::ActionError(format!("Clear queue failed: {err}")));
            }
        });
    }

    pub(crate) fn save_discord_and_app_settings(&mut self, cx: &mut Context<Self>) {
        let raw_channel = self.channel_id_input.read(cx).value().trim().to_owned();
        let ytdlp_path = self.ytdlp_path_input.read(cx).value().trim().to_owned();

        let channel_id = if raw_channel.is_empty() {
            None
        } else {
            match Uuid::parse_str(&raw_channel) {
                Ok(id) => Some(id),
                Err(_) => {
                    self.banner_error = Some("Invalid Channel UUID format".to_owned());
                    cx.notify();
                    return;
                }
            }
        };

        self.config.channel_id = channel_id;
        self.config.ytdlp_path = ytdlp_path.clone();
        self.config.apply_compiled_defaults();

        if let Err(err) = self.store.save_config(&self.config) {
            self.banner_error = Some(format!("Failed to save config: {err}"));
            cx.notify();
            return;
        }

        self.discord.configure(
            self.config.discord_rpc_enabled,
            self.config.resolved_discord_app_id(),
        );
        self.audio.set_ytdlp_override(ytdlp_path);

        let api = self.api.clone();
        let origin = self.config.normalized_origin();
        let client_id = self.config.oauth_client_id.clone();
        self.rt.spawn(async move {
            api.update_connection(origin, client_id, channel_id).await;
        });

        self.banner_error = None;
        self.banner_info = Some("Settings saved.".to_owned());
        self.reconcile_discord_presence();
        cx.notify();
    }

    pub(crate) fn resolve_twitch_channel(&mut self, cx: &mut Context<Self>) {
        let platform_id = self.platform_id_input.read(cx).value().trim().to_owned();
        if platform_id.is_empty() {
            self.banner_error = Some("Enter a Twitch numeric user ID first.".to_owned());
            cx.notify();
            return;
        }
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            match api
                .resolve_channel_by_platform("twitch", &platform_id)
                .await
            {
                Ok(channel_id) => {
                    let _ = tx.send(BgEvent::ChannelResolved {
                        channel_id,
                        label: format!("twitch:{platform_id}"),
                    });
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::ActionError(format!(
                        "Could not resolve channel: {err}"
                    )));
                }
            }
        });
    }

    pub(crate) fn install_managed_ytdlp(&mut self, cx: &mut Context<Self>) {
        if self.ytdlp_installing {
            return;
        }
        self.ytdlp_installing = true;
        let http = self.api.http().clone();
        let bin_dir = self.store.bin_dir();
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn(async move {
            let result = download_managed_ytdlp(&http, &bin_dir)
                .await
                .map(|p| p.display().to_string())
                .map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::YtdlpInstalled(result));
        });
    }

    pub(crate) fn check_velopack_updates(&mut self, cx: &mut Context<Self>) {
        let url = self.config.resolved_update_feed_url();
        if url.is_empty() {
            self.update_status = UpdateStatus::Error(
                "Auto-update feed URL is not configured in this build.".to_owned(),
            );
            cx.notify();
            return;
        }
        self.update_status = UpdateStatus::Checking;
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn_blocking(move || {
            let status = updater::check_for_updates(&url);
            let _ = tx.send(BgEvent::UpdateStatus(status));
        });
    }

    pub(crate) fn apply_velopack_update(&mut self, cx: &mut Context<Self>) {
        let url = self.config.resolved_update_feed_url();
        if url.is_empty() {
            self.update_status = UpdateStatus::Error(
                "Auto-update feed URL is not configured in this build.".to_owned(),
            );
            cx.notify();
            return;
        }
        self.update_status = UpdateStatus::Downloading;
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn_blocking(move || {
            if let Err(err) = updater::download_and_apply(&url) {
                let _ = tx.send(BgEvent::UpdateStatus(UpdateStatus::Error(err)));
            }
        });
    }

    pub(crate) fn set_playback_output(&mut self, output: PlaybackOutput, cx: &mut Context<Self>) {
        if !self.signed_in {
            return;
        }
        if output == PlaybackOutput::Desktop {
            self.claim_desktop_playback_output(cx);
            return;
        }
        self.audio.stop();
        self.last_synced_video_id = None;
        self.last_synced_playing = false;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        let instance_id = self.playback_instance_id;
        self.rt.spawn(async move {
            let _ = api
                .song_requests_playback_lease(PlaybackOutput::Desktop, instance_id, true)
                .await;
            match api.song_requests_set_playback_output(output).await {
                Ok(saved) => {
                    let _ = tx.send(BgEvent::PlaybackLeaseUpdated {
                        lease: Some(PlaybackLease {
                            output: saved,
                            granted: false,
                        }),
                        supported: true,
                    });
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::ActionError(format!(
                        "Could not switch playback output: {err}"
                    )));
                }
            }
        });
        cx.notify();
    }

    pub(crate) fn add_deny_item(
        &mut self,
        kind: DenyListKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = match kind {
            DenyListKind::Users => &self.deny_users_input,
            DenyListKind::Words => &self.deny_words_input,
            DenyListKind::Songs => &self.deny_songs_input,
            DenyListKind::Channels => &self.deny_channels_input,
            DenyListKind::Artists => &self.deny_artists_input,
        };
        let raw = input.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            return;
        }
        if let Some(settings) = self.sr_settings.as_mut() {
            let list = match kind {
                DenyListKind::Users => &mut settings.deny_list.users,
                DenyListKind::Words => &mut settings.deny_list.words,
                DenyListKind::Songs => &mut settings.deny_list.songs,
                DenyListKind::Channels => &mut settings.deny_list.channels,
                DenyListKind::Artists => &mut settings.deny_list.artists_names,
            };
            if !list
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&raw))
            {
                list.push(raw);
            }
        }
        input.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
        cx.notify();
    }

    pub(crate) fn remove_deny_item(
        &mut self,
        kind: DenyListKind,
        idx: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(settings) = self.sr_settings.as_mut() {
            let list = match kind {
                DenyListKind::Users => &mut settings.deny_list.users,
                DenyListKind::Words => &mut settings.deny_list.words,
                DenyListKind::Songs => &mut settings.deny_list.songs,
                DenyListKind::Channels => &mut settings.deny_list.channels,
                DenyListKind::Artists => &mut settings.deny_list.artists_names,
            };
            if idx < list.len() {
                list.remove(idx);
            }
        }
        cx.notify();
    }

    pub(crate) fn save_sr_settings(&mut self, cx: &mut Context<Self>) {
        let Some(mut settings) = self.sr_settings.clone() else {
            return;
        };

        let parse_i64 = |input: &Entity<InputState>, fallback: i64| -> i64 {
            input
                .read(cx)
                .value()
                .trim()
                .parse::<i64>()
                .unwrap_or(fallback)
                .max(0)
        };
        let read_str =
            |input: &Entity<InputState>| -> String { input.read(cx).value().trim().to_owned() };

        settings.max_requests = parse_i64(&self.sr_max_requests_input, settings.max_requests);
        settings.needed_votes_for_skip =
            parse_i64(&self.sr_skip_votes_input, settings.needed_votes_for_skip);
        settings.user.max_requests = parse_i64(&self.sr_user_max_input, settings.user.max_requests);
        settings.user.min_watch_time =
            parse_i64(&self.sr_user_watch_input, settings.user.min_watch_time);
        settings.user.min_messages =
            parse_i64(&self.sr_user_messages_input, settings.user.min_messages);
        settings.user.min_follow_time =
            parse_i64(&self.sr_user_follow_input, settings.user.min_follow_time);
        settings.song.min_length = parse_i64(&self.sr_song_min_len_input, settings.song.min_length);
        settings.song.max_length = parse_i64(&self.sr_song_max_len_input, settings.song.max_length);
        settings.song.min_views = parse_i64(&self.sr_song_min_views_input, settings.song.min_views);
        settings.volume = i64::from(self.config.volume);

        settings.translations.now_playing = read_str(&self.tr_now_playing_input);
        settings.translations.not_enabled = read_str(&self.tr_not_enabled_input);
        settings.translations.no_text = read_str(&self.tr_no_text_input);
        settings.translations.accept_only_when_online = read_str(&self.tr_online_only_input);
        settings.translations.song.requested_message = read_str(&self.tr_requested_input);
        settings.translations.song.not_found = read_str(&self.tr_not_found_input);
        settings.translations.song.already_in_queue = read_str(&self.tr_already_queued_input);
        settings.translations.song.max_length = read_str(&self.tr_max_len_input);
        settings.translations.song.min_length = read_str(&self.tr_min_len_input);
        settings.translations.song.min_views = read_str(&self.tr_min_views_input);
        settings.translations.user.max_requests = read_str(&self.tr_user_max_input);
        settings.translations.user.denied = read_str(&self.tr_user_denied_input);

        self.sr_settings = Some(settings.clone());
        self.sr_settings_saving = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn(async move {
            let res = api
                .update_song_requests_settings(&settings)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::SrSettingsSaved(res));
        });
    }

    fn sync_sr_inputs_if_dirty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sr_settings_dirty {
            return;
        }
        self.sr_settings_dirty = false;
        let Some(s) = self.sr_settings.clone() else {
            return;
        };

        let mut set_val = |entity: &Entity<InputState>, val: String| {
            entity.update(cx, |state, cx| {
                state.set_value(val, window, cx);
            });
        };
        set_val(&self.sr_max_requests_input, s.max_requests.to_string());
        set_val(
            &self.sr_skip_votes_input,
            s.needed_votes_for_skip.to_string(),
        );
        set_val(&self.sr_user_max_input, s.user.max_requests.to_string());
        set_val(&self.sr_user_watch_input, s.user.min_watch_time.to_string());
        set_val(
            &self.sr_user_messages_input,
            s.user.min_messages.to_string(),
        );
        set_val(
            &self.sr_user_follow_input,
            s.user.min_follow_time.to_string(),
        );
        set_val(&self.sr_song_min_len_input, s.song.min_length.to_string());
        set_val(&self.sr_song_max_len_input, s.song.max_length.to_string());
        set_val(&self.sr_song_min_views_input, s.song.min_views.to_string());

        set_val(&self.tr_now_playing_input, s.translations.now_playing);
        set_val(&self.tr_not_enabled_input, s.translations.not_enabled);
        set_val(&self.tr_no_text_input, s.translations.no_text);
        set_val(
            &self.tr_online_only_input,
            s.translations.accept_only_when_online,
        );
        set_val(
            &self.tr_requested_input,
            s.translations.song.requested_message,
        );
        set_val(&self.tr_not_found_input, s.translations.song.not_found);
        set_val(
            &self.tr_already_queued_input,
            s.translations.song.already_in_queue,
        );
        set_val(&self.tr_max_len_input, s.translations.song.max_length);
        set_val(&self.tr_min_len_input, s.translations.song.min_length);
        set_val(&self.tr_min_views_input, s.translations.song.min_views);
        set_val(&self.tr_user_max_input, s.translations.user.max_requests);
        set_val(&self.tr_user_denied_input, s.translations.user.denied);
    }

    fn render_sidebar(&self, viewport_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let icon_only = viewport_width < 760.0;
        let sidebar_width = if icon_only {
            px(64.)
        } else if viewport_width < 980.0 {
            px(200.)
        } else {
            px(240.)
        };

        let profile_card = self.render_profile_card(icon_only, cx);
        let nav_item = |id: &'static str,
                        icon_name: &'static str,
                        label: &'static str,
                        tab: NavTab| {
            let active = self.active_tab == tab;
            let tip: SharedString = label.into();
            div()
                .id(id)
                .w_full()
                .h(px(34.))
                .px(if icon_only { px(0.) } else { px(10.) })
                .rounded(theme::RADIUS_SM)
                .flex()
                .items_center()
                .justify_center()
                .when(!icon_only, |el| el.justify_start().gap_2())
                .cursor_pointer()
                .bg(if active {
                    theme::bg_muted()
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(move |s| if active { s } else { s.bg(theme::bg_hover()) })
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active {
                    theme::ink_primary()
                } else {
                    theme::ink_secondary()
                })
                .when(icon_only, |el| {
                    el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_tab = tab;
                    if tab == NavTab::SongRequests && this.signed_in && this.sr_settings.is_none() {
                        this.fetch_sr_settings();
                    }
                    cx.notify();
                }))
                .child(lucide(
                    icon_name,
                    if icon_only { 17. } else { 15. },
                    if active {
                        theme::ink_primary()
                    } else {
                        theme::ink_muted()
                    },
                ))
                .children((!icon_only).then_some(label))
        };

        let discord_ok = matches!(self.discord_status, DiscordRpcStatus::Connected { .. });
        let hotkeys_status = self.hotkeys.status();
        let hotkeys_ok = hotkeys_status.is_active();
        let ytdlp_ok = self.audio_snapshot.ytdlp_path.is_some();
        let ffmpeg_ok = self.audio_snapshot.ffmpeg_path.is_some();

        div()
            .w(sidebar_width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .bg(theme::bg_rail())
            .border_r_1()
            .border_color(theme::border_hairline())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px(if icon_only { px(10.) } else { px(12.) })
                    .pt_2p5()
                    .pb_2()
                    // Brand header (exact BetaSidebar h-9 px-1 gap-2)
                    .child(
                        div()
                            .h(px(36.))
                            .px_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!icon_only, |el| el.justify_start().gap_2())
                            .child(
                                img(Arc::clone(&self.logo_image))
                                    .size(px(24.))
                                    .rounded_full(),
                            )
                            .children((!icon_only).then(|| {
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::ink_primary())
                                    .child("Twir")
                            })),
                    )
                    // Navigation items
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(nav_item(
                                "nav-sr",
                                "list-music",
                                "Song Requests",
                                NavTab::SongRequests,
                            ))
                            .child(nav_item(
                                "nav-hotkeys",
                                "keyboard",
                                "Hotkeys",
                                NavTab::Hotkeys,
                            ))
                            .child(nav_item(
                                "nav-discord",
                                "radio",
                                "Discord RPC",
                                NavTab::DiscordRpc,
                            ))
                            .child(nav_item(
                                "nav-app",
                                "settings",
                                "Settings",
                                NavTab::AppSettings,
                            )),
                    ),
            )
            // Sidebar Footer (exact BetaSidebarFooter px-3 pt-2.5 pb-3 border-t)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .px(if icon_only { px(8.) } else { px(12.) })
                    .pt_2p5()
                    .pb_3()
                    .border_t_1()
                    .border_color(theme::border_hairline())
                    .children((!icon_only).then(|| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .px_1()
                            .child(sidebar_status_row(
                                "Discord",
                                if discord_ok {
                                    "Connected"
                                } else if self.config.discord_rpc_enabled {
                                    "Waiting"
                                } else {
                                    "Off"
                                },
                                discord_ok,
                            ))
                            .child(sidebar_status_row(
                                "Hotkeys",
                                &hotkeys_status.short_label(),
                                hotkeys_ok,
                            ))
                            .child(sidebar_status_row(
                                "Engine",
                                match (ytdlp_ok, ffmpeg_ok) {
                                    (true, true) => "Video + Audio",
                                    (true, false) => "Audio",
                                    (false, _) => "Missing",
                                },
                                ytdlp_ok,
                            ))
                    }))
                    .children(icon_only.then(|| {
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .child(div().size(px(6.)).rounded_full().bg(if discord_ok {
                                theme::status_success()
                            } else {
                                theme::status_warning()
                            }))
                            .child(div().size(px(6.)).rounded_full().bg(if hotkeys_ok {
                                theme::status_success()
                            } else {
                                theme::status_warning()
                            }))
                            .child(div().size(px(6.)).rounded_full().bg(if ytdlp_ok {
                                theme::status_success()
                            } else {
                                theme::status_warning()
                            }))
                    }))
                    .child(profile_card)
                    .children((!icon_only).then(|| {
                        div()
                            .px_1()
                            .font_family(theme::mono_font())
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .child(format!("v{APP_VERSION}"))
                    })),
            )
    }

    fn render_profile_card(&self, icon_only: bool, cx: &mut Context<Self>) -> Div {
        if !self.signed_in {
            if icon_only {
                return div()
                    .w_full()
                    .py_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(30.))
                            .rounded_full()
                            .bg(theme::bg_muted())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(lucide("shield-check", 14., theme::ink_muted())),
                    );
            }
            return div()
                .w_full()
                .px_2p5()
                .py_2()
                .rounded(theme::RADIUS_SM)
                .bg(theme::bg_muted())
                .flex()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .size(px(28.))
                        .rounded_full()
                        .bg(theme::bg_elevated())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(lucide("shield-check", 14., theme::ink_muted())),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ink_primary())
                                .child("Not signed in"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::ink_muted())
                                .child("Connect Twir"),
                        ),
                );
        }

        let display_name = self
            .profile
            .as_ref()
            .map(|p| p.display_name.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| self.config.channel_label.clone())
            .unwrap_or_else(|| "Twir Account".to_owned());

        let subtitle = match &self.profile {
            Some(p) if !p.login.is_empty() => format!("@{}", p.login),
            Some(p) => p.platform.clone(),
            None => "Connected".to_owned(),
        };

        let is_live = self.profile.as_ref().is_some_and(|p| p.is_live);
        let initial = display_name
            .chars()
            .next()
            .unwrap_or('T')
            .to_uppercase()
            .to_string();

        let avatar_el: AnyElement = if let Some(image) = &self.avatar_image {
            img(Arc::clone(image))
                .size(px(28.))
                .rounded_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else {
            div()
                .size(px(28.))
                .rounded_full()
                .bg(theme::primary())
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(theme::ink_primary())
                .child(initial)
                .into_any_element()
        };

        let avatar_with_live = div()
            .relative()
            .size(px(28.))
            .flex_shrink_0()
            .child(avatar_el)
            .children(is_live.then(|| {
                div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .size(px(8.))
                    .rounded_full()
                    .bg(theme::status_live())
                    .border_1()
                    .border_color(theme::bg_muted())
            }));

        if icon_only {
            return div()
                .w_full()
                .py_1()
                .flex()
                .items_center()
                .justify_center()
                .child(avatar_with_live);
        }

        div()
            .w_full()
            .px_2p5()
            .py_2()
            .rounded(theme::RADIUS_SM)
            .bg(theme::bg_muted())
            .flex()
            .items_center()
            .gap_2p5()
            .child(avatar_with_live)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::ink_primary())
                            .truncate()
                            .child(display_name),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(icon_btn(
                "sidebar-profile-refresh",
                "refresh-cw",
                26.,
                13.,
                false,
                cx.listener(|this, _, _, _| {
                    this.fetch_user_profile();
                }),
            ))
    }

    pub(crate) fn render_page_header(
        &self,
        title: &'static str,
        subtitle: &'static str,
        right_action: Option<AnyElement>,
    ) -> Div {
        self.render_page_header_with_tabs(title, subtitle, right_action, None)
    }

    /// Exact Twir Beta page header (`BetaPageHeader.vue` + `song-requests-beta.vue`):
    /// full-width `border-b border-border bg-background`, `px-6`, `pt-4 pb-0` with underline tabs
    /// or `pt-5 pb-3` without tabs.
    pub(crate) fn render_page_header_with_tabs(
        &self,
        title: &'static str,
        subtitle: &'static str,
        right_action: Option<AnyElement>,
        tabs_bar: Option<AnyElement>,
    ) -> Div {
        let has_tabs = tabs_bar.is_some();
        div()
            .w_full()
            .bg(theme::bg_canvas())
            .border_b_1()
            .border_color(theme::border_hairline())
            .px_6()
            .pt(if has_tabs { px(16.) } else { px(20.) })
            .pb(if has_tabs { px(0.) } else { px(12.) })
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::ink_primary())
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .truncate()
                                    .child(subtitle),
                            ),
                    )
                    .children(right_action.map(|el| div().flex_shrink_0().child(el))),
            )
            .children(tabs_bar)
    }

    fn render_banner(&self) -> Option<Div> {
        if let Some(err) = &self.banner_error {
            return Some(
                div()
                    .w_full()
                    .px_3p5()
                    .py_2p5()
                    .rounded(theme::RADIUS_MD)
                    .bg(theme::status_danger_bg())
                    .text_xs()
                    .text_color(theme::status_danger_text())
                    .child(err.clone()),
            );
        }
        if let Some(info) = &self.banner_info {
            return Some(
                div()
                    .w_full()
                    .px_3p5()
                    .py_2p5()
                    .rounded(theme::RADIUS_MD)
                    .bg(theme::primary_soft_bg())
                    .text_xs()
                    .text_color(theme::primary_soft_text())
                    .child(info.clone()),
            );
        }
        None
    }
}

/// Skips an unplayable track via `/v1/song-requests/skip-unplayable` (falling back to regular
/// skip) and immediately advances to the next queued or fallback playlist track.
async fn skip_unplayable_and_advance_queue(
    api: TwirClient,
    tx: mpsc::UnboundedSender<BgEvent>,
    video_id: String,
) {
    if let Err(err) = api.song_requests_skip_unplayable(&video_id).await {
        tracing::debug!(video_id = %video_id, error = %err, "skip-unplayable failed; falling back to skip");
        if let Err(skip_err) = api.song_requests_skip().await {
            let _ = tx.send(BgEvent::ActionError(format!(
                "Could not skip unplayable track: {skip_err}"
            )));
            return;
        }
    }

    advance_to_next_track(api, tx, Some(video_id)).await;
}

/// Skips the current track on Twir, then immediately starts the next queued song or enabled
/// fallback playlist track via `/v1/song-requests/play-next` (falling back to queue-only play
/// on older servers).
async fn skip_and_advance_queue(
    api: TwirClient,
    tx: mpsc::UnboundedSender<BgEvent>,
    skipped_video_id: Option<String>,
) {
    if let Err(err) = api.song_requests_skip().await {
        let _ = tx.send(BgEvent::ActionError(format!("Skip failed: {err}")));
        return;
    }

    advance_to_next_track(api, tx, skipped_video_id).await;
}

async fn advance_to_next_track(
    api: TwirClient,
    tx: mpsc::UnboundedSender<BgEvent>,
    skipped_video_id: Option<String>,
) {
    match api.song_requests_play_next().await {
        Ok(_) => {}
        Err(err) if err.is_unsupported_endpoint() => {
            if let Ok(queue) = api.song_requests_queue().await {
                let next = queue
                    .iter()
                    .find(|item| Some(item.id.as_str()) != skipped_video_id.as_deref())
                    .or_else(|| queue.first());
                if let Some(next_item) = next
                    && let Err(play_err) = api.song_requests_play(&next_item.id).await
                {
                    let _ = tx.send(BgEvent::ActionError(format!(
                        "Could not auto-start next track: {play_err}"
                    )));
                }
            }
        }
        Err(err) => {
            let _ = tx.send(BgEvent::ActionError(format!(
                "Could not auto-start next track: {err}"
            )));
        }
    }

    let _ = tx.send(BgEvent::RequestImmediateSync);
}

fn sidebar_status_row(name: &str, value: &str, ok: bool) -> Div {
    let dot_color = if ok {
        theme::status_success()
    } else {
        theme::status_warning()
    };
    div()
        .flex()
        .items_center()
        .justify_between()
        .text_xs()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().size(px(6.)).rounded_full().bg(dot_color))
                .child(div().text_color(theme::ink_muted()).child(name.to_owned())),
        )
        .child(
            div()
                .text_color(theme::ink_secondary())
                .child(value.to_owned()),
        )
}

impl Render for TwirDesktopApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.retired_video_frames.drain(..) {
            let _ = window.drop_image(old);
        }
        self.sync_sr_inputs_if_dirty(window, cx);
        self.sync_volume_slider(window, cx);
        self.sync_seek_slider(window, cx);

        let viewport_width = f32::from(window.viewport_size().width);

        if !self.signed_in && self.active_tab == NavTab::SongRequests {
            return div()
                .size_full()
                .font_family(theme::ui_font())
                .flex()
                .bg(theme::bg_canvas())
                .text_color(theme::ink_primary())
                .child(self.render_sidebar(viewport_width, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .p_6()
                        .gap_4()
                        .children(self.render_banner())
                        .child(self.render_auth_view(cx)),
                );
        }

        if self.signed_in && self.lyrics_cinema_open {
            return div()
                .size_full()
                .font_family(theme::ui_font())
                .flex()
                .flex_col()
                .bg(theme::bg_canvas())
                .text_color(theme::ink_primary())
                .overflow_hidden()
                .child(self.render_cinema_lyrics_view(viewport_width, cx))
                .child(self.render_player_dock(viewport_width, cx));
        }

        let page: AnyElement = match self.active_tab {
            NavTab::SongRequests => self.render_song_requests_page(cx).into_any_element(),
            NavTab::Hotkeys => self.render_hotkeys_view(cx).into_any_element(),
            NavTab::DiscordRpc => self.render_discord_view(cx).into_any_element(),
            NavTab::AppSettings => self.render_app_settings_view(cx).into_any_element(),
        };

        div()
            .size_full()
            .font_family(theme::ui_font())
            .flex()
            .flex_col()
            .bg(theme::bg_canvas())
            .text_color(theme::ink_primary())
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(self.render_sidebar(viewport_width, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(page),
                    ),
            )
            .children(
                self.signed_in
                    .then(|| self.render_player_dock(viewport_width, cx)),
            )
    }
}
