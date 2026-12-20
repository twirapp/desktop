//! Root GPUI application state, background sync engine, and Twir Beta navigation shell.

mod auth_view;
pub mod components;
mod discord_view;
mod hotkeys_view;
mod lyrics_view;
mod mini_player;
mod player_view;
mod playlist_view;
mod quick_actions_popup;
mod settings_modal;
mod sr_settings_view;
mod stream_view;
pub mod theme;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use tokio::sync::mpsc;
use uuid::Uuid;

use self::components::{
    BadgeTone, BtnVariant, InlineFeedback, action_btn, action_btn_sm, icon_btn, lucide, pill_badge,
};
use self::lyrics_view::LyricsLoadState;
use self::mini_player::{
    MINI_PLAYER_HEIGHT, MINI_PLAYER_WIDTH, MiniPlayerSnapshot, MiniPlayerView,
    resolve_mini_player_bounds,
};
use self::quick_actions_popup::{
    QUICK_POPUP_MIN_HEIGHT, QUICK_POPUP_MIN_WIDTH, QuickActionsPopupView, QuickActionsSnapshot,
    resolve_quick_actions_bounds,
};
use self::settings_modal::SettingsCategory;

use crate::autostart;
use crate::config::{
    AppConfig, AppStore, CachedUserProfile, PresenceSource, QuickActionKind, StoredTokens,
    default_quick_actions,
};
use crate::discord_rpc::{DiscordRpcService, DiscordRpcStatus, PresenceTrack};
use crate::ducking::{DuckingConfig, MicDuckingService};
use crate::history::TrackHistoryStore;
use crate::hotkeys::{HotkeyAction, HotkeyConfig, HotkeyService, validate_config};
use crate::lyrics::{self, LyricsTrack};
use crate::oauth;
use crate::obs_ws::{ObsBridgeService, ObsConfig, ObsSnapshot};
use crate::overlay_server::{OverlayMetadata, OverlayServerHandle};
use crate::player::{
    COOKIES_SOURCE_FILE, CookieProbeReport, NativeAudioPlayer, PlaybackFailureKind, PlaybackStatus,
    PlayerEvent, PlayerSnapshot, list_output_devices, probe_youtube_cookies,
};
use crate::system_media::{
    OsMediaCommand, OsMediaControlsService, PublishedOsMedia, SystemNowPlayingService,
    SystemNowPlayingTrack,
};
use crate::tray::{TrayAction, TrayService};
use crate::twir_api::{
    FallbackPlaylistSearchItem, FallbackPlaylistSettings, FallbackPlaylistView, NowPlayingTrack,
    PlaybackLease, PlaybackOutput, PlaybackState, QueueItem, SongRequestMode, SongRequestsSettings,
    TwirClient,
};
use crate::updater::{self, APP_VERSION, ReleaseNoteKind, ReleaseNotesEntry, UpdateStatus};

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
    StreamControls,
    Hotkeys,
    DiscordRpc,
    AppSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SongRequestsSubTab {
    Playback,
    Playlist,
    History,
    Settings,
}

#[derive(Debug, Default, Clone)]
pub struct LaunchOptions {
    pub initial_tab: Option<NavTab>,
    pub initial_sr_sub_tab: Option<SongRequestsSubTab>,
    pub open_mini_player: bool,
    pub open_whats_new: bool,
    pub window_size: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceDropdownHost {
    Stage,
    SettingsModal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastTone {
    Info,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastKind {
    General,
    SyncError,
    PlaybackError,
}

#[derive(Debug, Clone)]
pub(crate) struct ToastItem {
    pub id: u64,
    pub tone: ToastTone,
    pub kind: ToastKind,
    pub message: String,
    pub created_at: Instant,
    pub duration: Duration,
}

const MAX_VISIBLE_TOASTS: usize = 3;
const TOAST_INFO_DURATION: Duration = Duration::from_millis(4_500);
const TOAST_ERROR_DURATION: Duration = Duration::from_secs(10);
const TOAST_PLAYBACK_ERROR_DURATION: Duration = Duration::from_secs(12);
const SIDEBAR_RAIL_WIDTH: f32 = 54.0;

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
    CookiesProbed(Result<CookieProbeReport, String>),
    ReleaseNotesLoaded {
        title: String,
        entries: Vec<ReleaseNotesEntry>,
        open_modal: bool,
    },
    BrbActionFinished(Result<String, String>),
    ReorderResult(Result<(), String>),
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
    pub(crate) ducking: MicDuckingService,
    pub(crate) obs: ObsBridgeService,
    pub(crate) obs_snapshot: ObsSnapshot,
    pub(crate) system_now_playing: SystemNowPlayingService,
    pub(crate) system_media_track: Option<SystemNowPlayingTrack>,
    external_media_was_playing: bool,
    external_media_resume_after: Option<Instant>,
    os_media: OsMediaControlsService,
    _tray: TrayService,
    minimize_to_tray_flag: Arc<AtomicBool>,
    pub(crate) history: TrackHistoryStore,
    main_window: Option<AnyWindowHandle>,
    main_window_size: (f32, f32),
    main_window_display_id: Option<DisplayId>,
    pub(crate) mini_player_window: Option<WindowHandle<MiniPlayerView>>,
    mini_player_tx: tokio::sync::watch::Sender<MiniPlayerSnapshot>,
    pub(crate) quick_actions_popup_window: Option<WindowHandle<QuickActionsPopupView>>,
    quick_actions_tx: tokio::sync::watch::Sender<QuickActionsSnapshot>,
    pub(crate) quick_actions_customize_open: bool,
    pub(crate) settings_modal_open: bool,
    pub(crate) settings_category: SettingsCategory,
    pub(crate) settings_search_input: Entity<InputState>,
    pub(crate) autosave_pending: bool,
    autosave_sr_gen: u64,
    autosave_app_gen: u64,
    autosave_obs_gen: u64,
    autosave_hotkeys_gen: u64,
    ignore_sr_input_events: bool,
    ignore_hotkey_input_events: bool,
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
    pub(crate) open_device_dropdown: Option<DeviceDropdownHost>,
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
    pub(crate) fallback_playlist_scroll: ScrollHandle,
    pub(crate) fallback_playlist_search_results: Vec<FallbackPlaylistSearchItem>,
    pub(crate) fallback_playlist_searching: bool,
    pub(crate) audio_snapshot: PlayerSnapshot,
    pub(crate) discord_status: DiscordRpcStatus,
    pub(crate) update_status: UpdateStatus,
    pub(crate) cookies_help_open: bool,
    pub(crate) cookies_probing: bool,
    pub(crate) cookies_probe_report: Option<CookieProbeReport>,
    pub(crate) overlay_feedback: Option<InlineFeedback>,
    pub(crate) cookies_feedback: Option<InlineFeedback>,
    pub(crate) audio_processing_feedback: Option<InlineFeedback>,
    pub(crate) desktop_behavior_feedback: Option<InlineFeedback>,
    pub(crate) brb_busy: bool,
    pub(crate) whats_new_open: bool,
    pub(crate) whats_new_title: String,
    pub(crate) whats_new_entries: Vec<ReleaseNotesEntry>,
    pub(crate) whats_new_loading: bool,

    pub(crate) toasts: Vec<ToastItem>,
    next_toast_id: u64,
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
    pub(crate) obs_url_input: Entity<InputState>,
    pub(crate) obs_password_input: Entity<InputState>,
    pub(crate) brb_text_input: Entity<InputState>,
    pub(crate) volume_slider: Entity<SliderState>,
    pub(crate) seek_slider: Entity<SliderState>,
    hotkey_inputs: [Entity<InputState>; HotkeyAction::ALL.len()],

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
    window_subscriptions: Vec<Subscription>,
}

/// Builds standard [`WindowOptions`] for the main Twir Desktop window (initial launch & reopen from tray).
pub fn main_window_options(size_pair: (f32, f32), cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(size_pair.0), px(size_pair.1)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(560.), px(480.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Twir Desktop".into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn register_main_window_close_handler(
    window: &mut Window,
    minimize_to_tray_flag: &Arc<AtomicBool>,
    cx: &mut Context<TwirDesktopApp>,
) {
    let close_tray_flag = Arc::clone(minimize_to_tray_flag);
    let weak_app = cx.weak_entity();
    window.on_window_should_close(cx, move |window, cx| {
        let b = window.bounds();
        let size_pair = (
            f32::from(b.size.width).clamp(560., 3840.),
            f32::from(b.size.height).clamp(480., 2160.),
        );
        if close_tray_flag.load(Ordering::Relaxed) {
            // Allow the OS/WM to actually close the window (works cleanly on tiling Wayland
            // compositors like Hyprland/Sway and hides the taskbar entry on Windows) while the
            // app stays alive in the system tray via `QuitMode::Explicit`.
            let _ = weak_app.update(cx, |app, _| {
                app.main_window = None;
                app.main_window_size = size_pair;
                app.window_subscriptions.clear();
                app.retired_video_frames.clear();
            });
            true
        } else {
            cx.quit();
            true
        }
    });
}

impl TwirDesktopApp {
    pub fn new(
        store: AppStore,
        rt: Arc<tokio::runtime::Runtime>,
        launch: LaunchOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut config = store.load_config();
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
        let ducking = MicDuckingService::spawn(DuckingConfig {
            enabled: config.auto_ducking_enabled,
            threshold: config.auto_ducking_threshold,
            duck_percent: config.auto_ducking_level,
        });
        let (audio, mut player_events) = NativeAudioPlayer::spawn(
            rt.handle(),
            store.media_cache_dir(),
            store.youtube_cookies_path(),
            ducking.state(),
            config.volume,
            config.video_enabled,
            config.audio_normalize,
            config.audio_output_device.clone(),
            config.youtube_cookies_browser.clone(),
        );
        let obs = ObsBridgeService::spawn(
            rt.handle(),
            ObsConfig {
                enabled: config.obs_ws_enabled,
                url: config.obs_ws_url.clone(),
                password: config.obs_ws_password.clone(),
            },
        );
        let obs_snapshot = obs.snapshot();
        let system_now_playing =
            SystemNowPlayingService::spawn(rt.handle(), config.needs_system_media_listener());
        let system_media_track = system_now_playing.current();
        let (os_media, mut os_media_rx) =
            OsMediaControlsService::start(extract_platform_hwnd(window));
        let (tray, mut tray_rx) = TrayService::start(rt.handle());
        let minimize_to_tray_flag = Arc::new(AtomicBool::new(config.minimize_to_tray));
        let history = TrackHistoryStore::load(store.history_path());

        register_main_window_close_handler(window, &minimize_to_tray_flag, cx);
        let main_window_handle = window.window_handle();
        let main_window_size = launch.window_size.unwrap_or((1180., 760.));
        let main_window_display_id = window.display(cx).map(|d| d.id());
        let main_bounds_sub = cx.observe_window_bounds(window, |this, window, cx| {
            this.main_window_display_id = window.display(cx).map(|d| d.id());
        });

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
        let obs_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("ws://127.0.0.1:4455")
                .default_value(config.obs_ws_url.clone())
        });
        let obs_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("OBS WebSocket password (optional)")
                .masked(true)
                .default_value(config.obs_ws_password.clone())
        });
        let brb_text_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional BRB overlay text (e.g. Grabbing coffee)")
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
        let settings_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search settings…"));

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

        let subscriptions = vec![volume_sub, seek_sub];
        let mut window_subscriptions = vec![main_bounds_sub];
        window_subscriptions.push(cx.subscribe(
            &settings_search_input,
            |_this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));
        window_subscriptions.push(cx.subscribe(
            &channel_id_input,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => this.schedule_app_autosave(cx),
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    this.save_discord_and_app_settings_silent(cx);
                }
                InputEvent::Focus => {}
            },
        ));
        for obs_in in [&obs_url_input, &obs_password_input] {
            window_subscriptions.push(cx.subscribe(obs_in, |this, _, event: &InputEvent, cx| {
                match event {
                    InputEvent::Change => this.schedule_obs_autosave(cx),
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        this.autosave_obs_ws_settings(cx);
                    }
                    InputEvent::Focus => {}
                }
            }));
        }
        for hk_in in &hotkey_inputs {
            window_subscriptions.push(cx.subscribe(hk_in, |this, _, event: &InputEvent, cx| {
                if this.ignore_hotkey_input_events {
                    return;
                }
                match event {
                    InputEvent::Change => this.schedule_hotkeys_autosave(cx),
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        this.save_hotkeys_silent(cx);
                    }
                    InputEvent::Focus => {}
                }
            }));
        }
        for sr_in in [
            &sr_max_requests_input,
            &sr_skip_votes_input,
            &sr_user_max_input,
            &sr_user_watch_input,
            &sr_user_messages_input,
            &sr_user_follow_input,
            &sr_song_min_len_input,
            &sr_song_max_len_input,
            &sr_song_min_views_input,
            &tr_now_playing_input,
            &tr_not_enabled_input,
            &tr_no_text_input,
            &tr_online_only_input,
            &tr_requested_input,
            &tr_not_found_input,
            &tr_already_queued_input,
            &tr_max_len_input,
            &tr_min_len_input,
            &tr_min_views_input,
            &tr_user_max_input,
            &tr_user_denied_input,
        ] {
            window_subscriptions.push(cx.subscribe(sr_in, |this, _, event: &InputEvent, cx| {
                if this.ignore_sr_input_events {
                    return;
                }
                match event {
                    InputEvent::Change => this.schedule_sr_autosave(cx),
                    InputEvent::Blur => this.save_sr_settings(cx),
                    InputEvent::Focus | InputEvent::PressEnter { .. } => {}
                }
            }));
        }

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
                        app.clear_toasts_of_kind(ToastKind::PlaybackError);
                    }
                    app.prune_expired_toasts(Instant::now());
                    app.discord_status = app.discord.status();
                    app.obs_snapshot = app.obs.snapshot();
                    let next_sys_track = app.system_now_playing.current();
                    if next_sys_track != app.system_media_track {
                        app.system_media_track = next_sys_track;
                        app.reconcile_discord_presence();
                    }
                    app.reconcile_external_media_handoff();
                    app.sync_os_media_controls();
                    app.sync_mini_player_state();
                    app.sync_quick_actions_popup_state();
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

        cx.spawn(async move |this, cx| {
            while let Some(cmd) = os_media_rx.recv().await {
                match cmd {
                    OsMediaCommand::Raise => {
                        if this
                            .update(cx, |app, cx| app.show_or_reopen_main_window(cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                    OsMediaCommand::Quit => {
                        cx.update(|cx| cx.quit());
                        break;
                    }
                    other => {
                        if this
                            .update(cx, |app, cx| {
                                app.handle_os_media_command(other, cx);
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            while let Some(action) = tray_rx.recv().await {
                match action {
                    TrayAction::ShowWindow => {
                        if this
                            .update(cx, |app, cx| app.show_or_reopen_main_window(cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                    TrayAction::ToggleMiniPlayer => {
                        if this
                            .update(cx, |app, cx| app.toggle_mini_player(cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                    TrayAction::TogglePlayPause => {
                        if this
                            .update(cx, |app, cx| app.toggle_play_pause(cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                    TrayAction::Skip => {
                        if this
                            .update(cx, |app, cx| {
                                app.skip_track();
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    TrayAction::ToggleMute => {
                        if this.update(cx, |app, cx| app.toggle_mute(cx)).is_err() {
                            break;
                        }
                    }
                    TrayAction::Quit => {
                        cx.update(|cx| cx.quit());
                        break;
                    }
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

        let prev_seen_version = config.last_seen_version.trim().to_owned();
        if prev_seen_version.is_empty() {
            config.last_seen_version = APP_VERSION.to_owned();
            let _ = store.save_config(&config);
        }

        let (initial_tab, settings_modal_open, settings_category) = match launch.initial_tab {
            Some(NavTab::Hotkeys) => (NavTab::SongRequests, true, SettingsCategory::Hotkeys),
            Some(NavTab::DiscordRpc) => (NavTab::SongRequests, true, SettingsCategory::ObsDiscord),
            Some(NavTab::AppSettings) => {
                (NavTab::SongRequests, true, SettingsCategory::YouTubeCookies)
            }
            Some(other) => (other, false, SettingsCategory::YouTubeCookies),
            None => (
                NavTab::SongRequests,
                false,
                SettingsCategory::YouTubeCookies,
            ),
        };

        let mut app = Self {
            store,
            rt,
            config,
            api,
            audio,
            ducking,
            obs,
            obs_snapshot,
            system_now_playing,
            system_media_track,
            external_media_was_playing: false,
            external_media_resume_after: None,
            os_media,
            _tray: tray,
            minimize_to_tray_flag,
            history,
            main_window: Some(main_window_handle),
            main_window_size,
            main_window_display_id,
            mini_player_window: None,
            mini_player_tx: tokio::sync::watch::channel(MiniPlayerSnapshot::default()).0,
            quick_actions_popup_window: None,
            quick_actions_tx: tokio::sync::watch::channel(QuickActionsSnapshot::default()).0,
            quick_actions_customize_open: false,
            settings_modal_open,
            settings_category,
            settings_search_input,
            autosave_pending: false,
            autosave_sr_gen: 0,
            autosave_app_gen: 0,
            autosave_obs_gen: 0,
            autosave_hotkeys_gen: 0,
            ignore_sr_input_events: false,
            ignore_hotkey_input_events: false,
            overlay,
            discord,
            hotkeys,
            bg_tx,
            active_tab: initial_tab,
            sr_sub_tab: launch
                .initial_sr_sub_tab
                .unwrap_or(SongRequestsSubTab::Playback),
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
            open_device_dropdown: None,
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
            fallback_playlist_scroll: ScrollHandle::new(),
            fallback_playlist_search_results: Vec::new(),
            fallback_playlist_searching: false,
            audio_snapshot,
            discord_status,
            update_status: UpdateStatus::Idle,
            cookies_help_open: false,
            cookies_probing: false,
            cookies_probe_report: None,
            overlay_feedback: None,
            cookies_feedback: None,
            audio_processing_feedback: None,
            desktop_behavior_feedback: None,
            brb_busy: false,
            whats_new_open: false,
            whats_new_title: String::new(),
            whats_new_entries: Vec::new(),
            whats_new_loading: false,
            toasts: Vec::new(),
            next_toast_id: 1,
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
            obs_url_input,
            obs_password_input,
            brb_text_input,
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
            _subscriptions: subscriptions,
            window_subscriptions,
        };

        if let Some(url) = app.profile.as_ref().and_then(|p| p.avatar.clone()) {
            app.request_avatar_load(url);
        }
        if app.signed_in {
            app.fetch_user_profile();
            app.fetch_sr_settings();
            if app.sr_sub_tab == SongRequestsSubTab::Playlist {
                app.fetch_fallback_playlist(cx);
            }
            app.trigger_background_sync();
        }
        if app.config.auto_check_updates {
            app.check_velopack_updates(cx);
        }
        if launch.open_whats_new {
            app.open_whats_new_modal(cx);
        } else if !prev_seen_version.is_empty() && prev_seen_version != APP_VERSION {
            app.fetch_release_notes_range(
                prev_seen_version,
                Some(APP_VERSION.to_owned()),
                format!("What's New in v{APP_VERSION}"),
                true,
            );
        }
        if launch.open_mini_player {
            app.sync_mini_player_state();
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.toggle_mini_player(cx);
                });
            })
            .detach();
        }
        app
    }

    fn handle_bg_event(&mut self, event: BgEvent, _cx: &mut Context<Self>) {
        match event {
            BgEvent::SignedIn(tokens) => {
                self.auth_busy = false;
                self.auth_error = None;
                self.signed_in = true;
                self.clear_toasts_of_kind(ToastKind::SyncError);
                self.push_toast(ToastTone::Success, ToastKind::General, "Signed in to Twir.");
                if let Err(err) = self.store.save_tokens(&tokens) {
                    self.push_toast(
                        ToastTone::Danger,
                        ToastKind::General,
                        format!("Failed to save tokens: {err}"),
                    );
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
                self.push_toast(ToastTone::Info, ToastKind::General, "Signed out of Twir.");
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
                    self.lyrics_anim_from_idx = None;
                    self.lyrics_anim_to_idx = None;
                    self.update_lyrics_animation();
                    self.reconcile_discord_presence();
                    self.sync_overlay_state();
                    self.sync_mini_player_state();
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
                    self.push_toast(ToastTone::Danger, ToastKind::SyncError, err);
                } else {
                    self.clear_toasts_of_kind(ToastKind::SyncError);
                }
                self.ensure_current_thumbnail();
                self.ensure_current_lyrics();
                self.record_current_track_in_history();
                self.reconcile_local_audio();
                self.prefetch_upcoming_track();
                self.reconcile_discord_presence();
                self.sync_os_media_controls();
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
                        self.push_toast(
                            ToastTone::Success,
                            ToastKind::General,
                            "Song Requests settings saved.",
                        );
                    }
                    Err(err) => {
                        self.push_toast(
                            ToastTone::Danger,
                            ToastKind::General,
                            format!("Failed to save SR settings: {err}"),
                        );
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
                        self.push_toast(
                            ToastTone::Success,
                            ToastKind::General,
                            "Fallback playlist settings updated.",
                        );
                    }
                    Err(err) => {
                        self.push_toast(
                            ToastTone::Danger,
                            ToastKind::General,
                            format!("Failed to update fallback playlist settings: {err}"),
                        );
                    }
                }
            }
            BgEvent::FallbackPlaylistMutated { info, error } => {
                self.fallback_playlist_busy = false;
                if let Some(err) = error {
                    self.push_toast(ToastTone::Danger, ToastKind::General, err);
                } else if let Some(msg) = info {
                    self.push_toast(ToastTone::Success, ToastKind::General, msg);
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
                        self.push_toast(
                            ToastTone::Danger,
                            ToastKind::General,
                            format!("YouTube search failed: {err}"),
                        );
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
                self.push_toast(
                    ToastTone::Success,
                    ToastKind::General,
                    format!("Resolved channel {label} -> {channel_id}"),
                );
            }
            BgEvent::CookiesProbed(res) => {
                self.cookies_probing = false;
                match res {
                    Ok(report) => {
                        if let Some(source) = report.working_source.clone() {
                            self.config.youtube_cookies_browser = source.clone();
                            let _ = self.store.save_config(&self.config);
                            self.audio.set_cookies_browser(source);
                            self.cookies_feedback =
                                Some(InlineFeedback::success(report.summary.clone()));
                        } else {
                            self.cookies_feedback =
                                Some(InlineFeedback::danger(report.summary.clone()));
                        }
                        self.cookies_probe_report = Some(report);
                    }
                    Err(err) => {
                        self.cookies_feedback = Some(InlineFeedback::danger(format!(
                            "YouTube cookies probe failed: {err}"
                        )));
                    }
                }
            }
            BgEvent::ReleaseNotesLoaded {
                title,
                entries,
                open_modal,
            } => {
                self.whats_new_loading = false;
                self.whats_new_title = title;
                self.whats_new_entries = entries;
                if open_modal && !self.whats_new_entries.is_empty() {
                    self.whats_new_open = true;
                }
            }
            BgEvent::BrbActionFinished(res) => {
                self.brb_busy = false;
                match res {
                    Ok(msg) => {
                        self.push_toast(ToastTone::Success, ToastKind::General, msg);
                    }
                    Err(err) => {
                        self.push_toast(ToastTone::Danger, ToastKind::General, err);
                    }
                }
            }
            BgEvent::ReorderResult(res) => {
                if let Err(err) = res {
                    self.push_toast(
                        ToastTone::Danger,
                        ToastKind::General,
                        format!("Reorder failed: {err}"),
                    );
                }
                self.trigger_background_sync();
            }
            BgEvent::UpdateStatus(status) => {
                if let UpdateStatus::Available {
                    ref target_version, ..
                } = status
                {
                    self.fetch_release_notes_range(
                        APP_VERSION.to_owned(),
                        Some(target_version.clone()),
                        format!("What's New (v{APP_VERSION} -> v{target_version})"),
                        false,
                    );
                }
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
                self.push_toast(ToastTone::Danger, ToastKind::General, err);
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
            if let Some(old) = self.video_frame.take()
                && self.main_window.is_some()
            {
                self.retired_video_frames.push(old);
            }
            self.video_frame = next;
        }
    }

    fn prefetch_upcoming_track(&self) {
        let is_youtube_mode = self
            .sr_settings
            .as_ref()
            .is_none_or(|s| s.mode == SongRequestMode::Youtube);
        if !self.config.local_audio_enabled
            || !is_youtube_mode
            || !self.has_desktop_playback_lease()
        {
            return;
        }
        // Only prefetch while playback is actively running; never resolve upcoming tracks
        // while idle or paused.
        let Some(remote) = self
            .remote_playback
            .as_ref()
            .filter(|p| p.is_playing && !p.video_id.is_empty())
        else {
            return;
        };
        let current_vid = remote.video_id.as_str();
        let local_vid = self.audio_snapshot.video_id.as_deref();
        if let Some(next_item) = self
            .queue
            .iter()
            .find(|item| item.id.as_str() != current_vid && Some(item.id.as_str()) != local_vid)
        {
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
        self.sync_mini_player_state();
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
        if !enabled
            && let Some(old) = self.video_frame.take()
            && self.main_window.is_some()
        {
            self.retired_video_frames.push(old);
        }
        cx.notify();
    }

    pub(crate) fn toggle_device_dropdown(
        &mut self,
        host: DeviceDropdownHost,
        cx: &mut Context<Self>,
    ) {
        if self.open_device_dropdown == Some(host) {
            self.open_device_dropdown = None;
        } else {
            self.open_device_dropdown = Some(host);
            self.output_devices = list_output_devices();
        }
        cx.notify();
    }

    pub(crate) fn select_output_device(&mut self, device: Option<String>, cx: &mut Context<Self>) {
        self.open_device_dropdown = None;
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
        self.cookies_feedback = Some(if normalized.is_empty() {
            InlineFeedback::neutral("Disabled YouTube browser cookies.")
        } else if normalized == COOKIES_SOURCE_FILE {
            InlineFeedback::success("Using saved cookies.txt for YouTube playback.")
        } else {
            InlineFeedback::success(format!("Using {normalized} cookies for YouTube playback."))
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
            self.cookies_feedback = Some(InlineFeedback::danger(
                "Clipboard is empty — copy your YouTube cookies.txt or Cookie header first.",
            ));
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
                self.cookies_feedback = Some(InlineFeedback::success(format!(
                    "Saved {count} YouTube cookies — active for native playback."
                )));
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
                self.cookies_feedback = Some(InlineFeedback::danger(format!(
                    "Could not import cookies: {err}"
                )));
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
        self.cookies_feedback = Some(InlineFeedback::neutral("Cleared saved YouTube cookies."));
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
            PlaybackFailureKind::YouTubeRateLimited => true,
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
            let msg = match kind {
                PlaybackFailureKind::YouTubeRateLimited => {
                    "YouTube rate-limited this session. Playback paused to avoid skipping your queue — wait a bit, switch cookies in Settings -> YouTube & Cookies, or use OBS / Web output.".to_owned()
                }
                PlaybackFailureKind::YouTubeBotCheck => {
                    "YouTube blocked playback (bot check: sign-in required). Open Settings -> YouTube & Cookies and pick your browser, or switch output to OBS / Web.".to_owned()
                }
                PlaybackFailureKind::VideoUnavailable | PlaybackFailureKind::Other => {
                    format!("Playback paused after repeated failures ({reason}). Check Settings or skip manually.")
                }
            };
            self.push_toast(ToastTone::Danger, ToastKind::PlaybackError, msg);
            return;
        }

        let msg = match kind {
            PlaybackFailureKind::YouTubeRateLimited => reason,
            PlaybackFailureKind::YouTubeBotCheck => format!(
                "YouTube bot check blocked \"{track_title}\" — skipping to next track. Pick a browser in Settings -> YouTube Cookies to fix."
            ),
            PlaybackFailureKind::VideoUnavailable | PlaybackFailureKind::Other => {
                format!("Skipped unplayable track \"{track_title}\": {reason}")
            }
        };
        self.push_toast(ToastTone::Warning, ToastKind::PlaybackError, msg);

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
        let next_idx = self
            .active_lyrics_track()
            .filter(|track| track.has_synced())
            .and_then(|track| {
                let pos = self.live_playback_position_secs() + self.lyrics_offset_secs;
                lyrics::active_line_index(&track.synced, pos)
            });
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
            self.lyrics_anim_from_idx = None;
            self.lyrics_anim_to_idx = None;
            return;
        };
        if remote.video_id.is_empty() {
            self.lyrics_state = LyricsLoadState::Idle;
            self.lyrics_offset_secs = 0.0;
            self.lyrics_anim_from_idx = None;
            self.lyrics_anim_to_idx = None;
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
        self.lyrics_anim_from_idx = None;
        self.lyrics_anim_to_idx = None;

        if let Some(cached) = self.lyrics_cache.get(&video_id) {
            self.lyrics_state = match cached.clone() {
                Some(track) => LyricsLoadState::Loaded { video_id, track },
                None => LyricsLoadState::NotFound {
                    video_id,
                    query: remote.title.clone(),
                },
            };
            self.update_lyrics_animation();
            return;
        }

        let query = remote.title.clone();
        if query.trim().is_empty() {
            self.lyrics_state = LyricsLoadState::Idle;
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
            let msg = format!(
                "Copied OBS Lyrics Overlay URL ({url}) — transparent synced lyrics for OBS."
            );
            if self.active_tab == NavTab::AppSettings {
                self.overlay_feedback = Some(InlineFeedback::success(msg));
            } else {
                self.push_toast(ToastTone::Success, ToastKind::General, msg);
            }
        } else {
            let msg = "OBS overlay server is still starting...".to_owned();
            if self.active_tab == NavTab::AppSettings {
                self.overlay_feedback = Some(InlineFeedback::danger(msg));
            } else {
                self.push_toast(ToastTone::Danger, ToastKind::General, msg);
            }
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
        let sys_track = self.build_system_media_presence_track();
        let np_track = self.build_now_playing_presence_track();

        let selected = match self.config.presence_source {
            PresenceSource::Auto => sr_track.or(sys_track).or(np_track),
            PresenceSource::SongRequests => sr_track,
            PresenceSource::SystemMedia => sys_track,
            PresenceSource::NowPlaying => np_track,
        };
        self.discord.set_track(selected);
    }

    fn build_system_media_presence_track(&self) -> Option<PresenceTrack> {
        if !self.config.system_now_playing_enabled {
            return None;
        }
        let track = self.system_media_track.as_ref()?;
        if !track.is_playing || track.title.trim().is_empty() {
            return None;
        }
        let subtitle = if track.artist.trim().is_empty() {
            track.source_app.clone()
        } else {
            format!("{} · {}", track.artist, track.source_app)
        };
        Some(PresenceTrack {
            title: track.title.clone(),
            subtitle,
            cover_url: track.cover_url.clone(),
            cover_tooltip: format!("Playing in {}", track.source_app),
            track_url: None,
            position_ms: None,
            duration_ms: None,
        })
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
        self.fallback_playlist_scroll
            .set_offset(point(px(0.), px(0.)));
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
        self.sync_mini_player_state();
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
            HotkeyAction::BrbStart => {
                self.start_brb_timer(self.config.brb_default_minutes, cx);
            }
            HotkeyAction::BrbStop => {
                self.stop_brb_timer(cx);
            }
            HotkeyAction::VolumePresetGame => {
                self.apply_volume_preset(true, cx);
            }
            HotkeyAction::VolumePresetChat => {
                self.apply_volume_preset(false, cx);
            }
            HotkeyAction::ToggleMiniPlayer => {
                self.toggle_mini_player(cx);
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
            self.push_toast(
                ToastTone::Danger,
                ToastKind::General,
                format!("Failed to save config: {err}"),
            );
            cx.notify();
            return;
        }
        let status = self.hotkeys.apply_config(&self.config.hotkeys);
        self.push_toast(
            ToastTone::Info,
            ToastKind::General,
            format!("Global hotkeys: {}", status.label()),
        );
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
        self.ignore_hotkey_input_events = true;
        for action in HotkeyAction::ALL {
            let value = defaults.binding(action).to_owned();
            self.hotkey_inputs[action.index()].update(cx, |state, cx| {
                state.set_value(value, window, cx);
            });
        }
        self.ignore_hotkey_input_events = false;
        self.hotkey_validation_errors.clear();
        self.config.hotkeys = defaults;
        if let Err(err) = self.store.save_config(&self.config) {
            self.push_toast(
                ToastTone::Danger,
                ToastKind::General,
                format!("Failed to save config: {err}"),
            );
            cx.notify();
            return;
        }
        let status = self.hotkeys.apply_config(&self.config.hotkeys);
        self.push_toast(
            ToastTone::Success,
            ToastKind::General,
            format!("Reset hotkeys to defaults ({}).", status.label()),
        );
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
            let msg = format!(
                "Copied OBS Browser Source URL ({url}) — paste in OBS (muted video synced to desktop audio)."
            );
            if self.active_tab == NavTab::AppSettings {
                self.overlay_feedback = Some(InlineFeedback::success(msg));
            } else {
                self.push_toast(ToastTone::Success, ToastKind::General, msg);
            }
        } else {
            let msg = "OBS overlay server is still starting...".to_owned();
            if self.active_tab == NavTab::AppSettings {
                self.overlay_feedback = Some(InlineFeedback::danger(msg));
            } else {
                self.push_toast(ToastTone::Danger, ToastKind::General, msg);
            }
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
        let has_video = self.video_frame.is_some() || self.overlay.viewer_count() > 0;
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

        if current.is_none()
            && self.config.system_now_playing_enabled
            && let Some(sys) = self.system_media_track.as_ref().filter(|t| t.is_playing)
        {
            self.overlay.update_state(OverlayMetadata {
                video_id: None,
                title: sys.title.clone(),
                requester: if sys.artist.is_empty() {
                    sys.source_app.clone()
                } else {
                    format!("{} · {}", sys.artist, sys.source_app)
                },
                duration_seconds: 0,
                position_seconds: 0.0,
                is_playing: true,
                has_video: false,
                thumbnail_url: sys.cover_url.clone(),
                active_lyric: None,
                next_lyric: None,
                updated_at_ms: chrono::Utc::now().timestamp_millis(),
            });
            return;
        }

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

    pub(crate) fn resolve_twitch_channel(&mut self, cx: &mut Context<Self>) {
        let platform_id = self.platform_id_input.read(cx).value().trim().to_owned();
        if platform_id.is_empty() {
            self.push_toast(
                ToastTone::Warning,
                ToastKind::General,
                "Enter a Twitch numeric user ID first.",
            );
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
        self.save_sr_settings(cx);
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
        self.save_sr_settings(cx);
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

        self.ignore_sr_input_events = true;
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
        self.ignore_sr_input_events = false;
    }

    /// Sleek 54px icon rail: Twir brand mark, Song Requests, Stream & OBS,
    /// Quick Actions Popup, Mini-Player, and bottom Settings + Account avatar.
    fn render_sidebar(&self, _viewport_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
        let rail_btn = |id: &'static str,
                        icon_name: &'static str,
                        tip_label: &'static str,
                        active: bool,
                        badge_dot: bool,
                        on_click: ClickHandler| {
            let tip: SharedString = tip_label.into();
            div()
                .id(id)
                .relative()
                .size(px(36.))
                .rounded(theme::RADIUS_MD)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(if active {
                    theme::bg_elevated()
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(move |s| if active { s } else { s.bg(theme::bg_muted()) })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(move |ev, window, cx| on_click(ev, window, cx))
                .child(lucide(
                    icon_name,
                    17.,
                    if active {
                        theme::ink_primary()
                    } else {
                        theme::ink_muted()
                    },
                ))
                .children(badge_dot.then(|| {
                    div()
                        .absolute()
                        .top(px(6.))
                        .right(px(6.))
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme::primary())
                }))
        };

        let has_update = matches!(self.update_status, UpdateStatus::Available { .. });
        let qa_popup_open = self.quick_actions_popup_window.is_some();
        let mini_open = self.mini_player_window.is_some();
        let sr_active = self.active_tab == NavTab::SongRequests && !self.settings_modal_open;
        let stream_active = self.active_tab == NavTab::StreamControls && !self.settings_modal_open;

        let avatar_badge = {
            let initials = self
                .profile
                .as_ref()
                .map(|p| {
                    let s = if p.display_name.is_empty() {
                        &p.login
                    } else {
                        &p.display_name
                    };
                    s.chars().take(2).collect::<String>().to_uppercase()
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "TW".to_owned());
            let tip: SharedString = self
                .profile
                .as_ref()
                .map(|p| format!("{} (@{}) · Account & Settings", p.display_name, p.login))
                .unwrap_or_else(|| "Account & Settings".to_owned())
                .into();

            div()
                .id("rail-profile-avatar")
                .relative()
                .size(px(30.))
                .rounded_full()
                .bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_control())
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_settings_modal(SettingsCategory::AppUpdates, cx);
                }))
                .child(if let Some(av) = &self.avatar_image {
                    img(Arc::clone(av))
                        .size_full()
                        .rounded_full()
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                } else {
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::ink_secondary())
                        .child(initials)
                        .into_any_element()
                })
                .children(self.signed_in.then(|| {
                    let is_live = self.profile.as_ref().is_some_and(|p| p.is_live);
                    div()
                        .absolute()
                        .bottom(px(-1.))
                        .right(px(-1.))
                        .size(px(8.))
                        .rounded_full()
                        .bg(if is_live {
                            theme::status_live()
                        } else {
                            rgb(0x3ddc84).into()
                        })
                        .border_2()
                        .border_color(theme::bg_rail())
                }))
        };

        div()
            .w(px(54.))
            .h_full()
            .flex_shrink_0()
            .py_3()
            .bg(theme::bg_rail())
            .border_r_1()
            .border_color(theme::border_hairline())
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("rail-brand-logo")
                            .mb_1p5()
                            .size(px(28.))
                            .rounded_full()
                            .cursor_pointer()
                            .tooltip(|w, cx| {
                                Tooltip::new(format!("Twir Desktop v{APP_VERSION} — What's New"))
                                    .build(w, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_whats_new_modal(cx);
                            }))
                            .child(img(Arc::clone(&self.logo_image)).size_full().rounded_full()),
                    )
                    .child(rail_btn(
                        "nav-sr",
                        "music",
                        "Song Requests",
                        sr_active,
                        false,
                        Box::new(cx.listener(|this, _, _, cx| {
                            this.settings_modal_open = false;
                            this.active_tab = NavTab::SongRequests;
                            if this.signed_in && this.sr_settings.is_none() {
                                this.fetch_sr_settings();
                            }
                            cx.notify();
                        })),
                    ))
                    .child(rail_btn(
                        "nav-stream",
                        "tv",
                        "Stream & OBS",
                        stream_active,
                        false,
                        Box::new(cx.listener(|this, _, _, cx| {
                            this.settings_modal_open = false;
                            this.active_tab = NavTab::StreamControls;
                            cx.notify();
                        })),
                    ))
                    .child(rail_btn(
                        "nav-qa-popup",
                        "layout-grid",
                        if qa_popup_open {
                            "Close Quick Actions Popup"
                        } else {
                            "Pop out Quick Actions"
                        },
                        qa_popup_open,
                        false,
                        Box::new(cx.listener(|this, _, _, cx| {
                            this.toggle_quick_actions_popup(cx);
                        })),
                    ))
                    .child(rail_btn(
                        "nav-mini-player",
                        "picture-in-picture-2",
                        if mini_open {
                            "Close Mini-Player"
                        } else {
                            "Open Mini-Player"
                        },
                        mini_open,
                        false,
                        Box::new(cx.listener(|this, _, _, cx| {
                            this.toggle_mini_player(cx);
                        })),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(rail_btn(
                        "nav-app",
                        "settings",
                        "Settings (Ctrl+,)",
                        self.settings_modal_open,
                        has_update,
                        Box::new(cx.listener(|this, _, _, cx| {
                            if this.settings_modal_open {
                                this.close_settings_modal(cx);
                            } else {
                                this.open_settings_modal(this.settings_category, cx);
                            }
                        })),
                    ))
                    .child(avatar_badge),
            )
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

    pub(crate) fn push_toast(
        &mut self,
        tone: ToastTone,
        kind: ToastKind,
        message: impl Into<String>,
    ) {
        let message = message.into();
        let now = Instant::now();
        let duration = match (kind, tone) {
            (ToastKind::PlaybackError, _) => TOAST_PLAYBACK_ERROR_DURATION,
            (_, ToastTone::Danger) => TOAST_ERROR_DURATION,
            (_, ToastTone::Warning) => Duration::from_secs(7),
            (_, ToastTone::Info | ToastTone::Success) => TOAST_INFO_DURATION,
        };

        // Replace prior toast of a singleton category (`SyncError` / `PlaybackError`) or refresh
        // an identical active toast instead of stacking duplicates.
        if kind != ToastKind::General {
            if let Some(existing) = self.toasts.iter_mut().find(|t| t.kind == kind) {
                existing.tone = tone;
                existing.message = message;
                existing.created_at = now;
                existing.duration = duration;
                return;
            }
        } else if let Some(existing) = self
            .toasts
            .iter_mut()
            .find(|t| t.kind == ToastKind::General && t.message == message)
        {
            existing.tone = tone;
            existing.created_at = now;
            existing.duration = duration;
            return;
        }

        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1).max(1);
        self.toasts.push(ToastItem {
            id,
            tone,
            kind,
            message,
            created_at: now,
            duration,
        });
        while self.toasts.len() > MAX_VISIBLE_TOASTS {
            if let Some(idx) = self.toasts.iter().position(|t| t.tone != ToastTone::Danger) {
                self.toasts.remove(idx);
            } else {
                self.toasts.remove(0);
            }
        }
    }

    pub(crate) fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.retain(|t| t.id != id);
        cx.notify();
    }

    pub(crate) fn clear_toasts_of_kind(&mut self, kind: ToastKind) {
        self.toasts.retain(|t| t.kind != kind);
    }

    pub(crate) fn prune_expired_toasts(&mut self, now: Instant) {
        self.toasts
            .retain(|t| now.saturating_duration_since(t.created_at) < t.duration);
    }

    fn render_toast_stack(
        &self,
        viewport_width: f32,
        has_dock: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.toasts.is_empty() {
            return None;
        }

        let bottom_px = if has_dock { 84.0 } else { 16.0 };
        let stack_width = (viewport_width - 32.0).clamp(240.0, 380.0);

        let mut stack = div()
            .absolute()
            .right_4()
            .bottom(px(bottom_px))
            .w(px(stack_width))
            .flex()
            .flex_col()
            .gap_2();

        for toast in &self.toasts {
            let (icon_name, accent, border, surface_bg) = match toast.tone {
                ToastTone::Success => (
                    "circle-check",
                    theme::status_success_text(),
                    theme::status_success_text().opacity(0.32),
                    rgb(0x161c18),
                ),
                ToastTone::Info => (
                    "info",
                    theme::primary_soft_text(),
                    theme::primary().opacity(0.35),
                    rgb(0x161922),
                ),
                ToastTone::Warning => (
                    "triangle-alert",
                    theme::status_warning_text(),
                    theme::status_warning_text().opacity(0.35),
                    rgb(0x1f1b14),
                ),
                ToastTone::Danger => (
                    "circle-alert",
                    theme::status_danger_text(),
                    theme::status_danger_text().opacity(0.38),
                    rgb(0x211517),
                ),
            };
            let toast_id = toast.id;
            let card = div()
                .id(("toast-card", toast_id as usize))
                .w_full()
                .px_3()
                .py_2p5()
                .rounded(theme::RADIUS_MD)
                .bg(surface_bg)
                .border_1()
                .border_color(border)
                .shadow_lg()
                .flex()
                .items_start()
                .gap_2p5()
                .child(div().pt(px(1.)).child(lucide(icon_name, 14., accent)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .line_height(px(17.))
                        .text_color(theme::ink_primary())
                        .child(toast.message.clone()),
                )
                .child(
                    div()
                        .id(("dismiss-toast", toast_id as usize))
                        .size(px(20.))
                        .rounded(theme::RADIUS_SM)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|s| s.bg(Hsla::from(rgb(0xffffff)).opacity(0.08)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dismiss_toast(toast_id, cx);
                        }))
                        .child(lucide("x", 12., theme::ink_muted())),
                );
            stack = stack.child(card);
        }

        Some(stack)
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
                .relative()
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
                        .child(self.render_auth_view(cx)),
                )
                .children(self.render_toast_stack(viewport_width, false, cx))
                .children(
                    self.settings_modal_open
                        .then(|| self.render_settings_modal(viewport_width, cx)),
                );
        }

        if self.signed_in && self.lyrics_cinema_open {
            return div()
                .relative()
                .size_full()
                .font_family(theme::ui_font())
                .flex()
                .flex_col()
                .bg(theme::bg_canvas())
                .text_color(theme::ink_primary())
                .overflow_hidden()
                .child(self.render_cinema_lyrics_view(viewport_width, cx))
                .child(self.render_player_dock(viewport_width, cx))
                .children(self.render_toast_stack(viewport_width, true, cx));
        }

        let page: AnyElement = match self.active_tab {
            NavTab::SongRequests => self
                .render_song_requests_page(viewport_width, cx)
                .into_any_element(),
            NavTab::StreamControls => self.render_stream_view(cx).into_any_element(),
            NavTab::Hotkeys => self.render_hotkeys_view(cx).into_any_element(),
            NavTab::DiscordRpc => self.render_discord_view(cx).into_any_element(),
            NavTab::AppSettings => self.render_app_settings_view(cx).into_any_element(),
        };
        let content_width = (viewport_width - SIDEBAR_RAIL_WIDTH).max(320.0);

        div()
            .relative()
            .size_full()
            .font_family(theme::ui_font())
            .flex()
            .bg(theme::bg_canvas())
            .text_color(theme::ink_primary())
            .overflow_hidden()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let k = event.keystroke.key.as_str();
                if k == ","
                    && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
                {
                    if this.settings_modal_open {
                        this.close_settings_modal(cx);
                    } else {
                        this.open_settings_modal(this.settings_category, cx);
                    }
                } else if k == "escape" {
                    if this.open_device_dropdown.is_some() {
                        this.open_device_dropdown = None;
                        cx.notify();
                    } else if this.settings_modal_open {
                        this.close_settings_modal(cx);
                    } else if this.whats_new_open {
                        this.dismiss_whats_new_modal(cx);
                    }
                }
            }))
            .child(self.render_sidebar(viewport_width, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(page),
                    )
                    .children(
                        self.signed_in
                            .then(|| self.render_player_dock(content_width, cx)),
                    ),
            )
            .children(self.render_toast_stack(viewport_width, self.signed_in, cx))
            .children(
                self.settings_modal_open
                    .then(|| self.render_settings_modal(viewport_width, cx)),
            )
            .children(self.whats_new_open.then(|| self.render_whats_new_modal(cx)))
    }
}

impl TwirDesktopApp {
    pub(crate) fn current_title(&self) -> Option<String> {
        self.remote_playback
            .as_ref()
            .map(|p| p.title.clone())
            .filter(|t| !t.trim().is_empty())
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.remote_playback.as_ref().is_some_and(|p| p.is_playing)
    }

    pub(crate) fn effective_volume(&self) -> u8 {
        self.config.volume
    }

    pub(crate) fn current_duration_secs(&self) -> Option<i64> {
        let secs = self.current_track_duration_secs();
        (secs > 0).then_some(secs)
    }

    pub(crate) fn toggle_play_pause(&mut self, cx: &mut Context<Self>) {
        if !self.signed_in {
            return;
        }
        let is_playing = self.remote_playback.as_ref().is_some_and(|p| p.is_playing);
        if is_playing {
            if let Some(remote) = self.remote_playback.as_mut() {
                remote.is_playing = false;
            }
            self.pause_playback();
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
            self.consecutive_playback_failures = 0;
            self.last_failed_video_id = None;
            self.play_video(vid);
        }
        self.sync_mini_player_state();
        cx.notify();
    }

    pub(crate) fn adjust_volume_by(&mut self, delta: i16, cx: &mut Context<Self>) {
        let next = (i16::from(self.config.volume) + delta).clamp(0, 100) as u8;
        self.volume_slider_dirty = true;
        self.on_volume_changed(next, cx);
    }

    fn handle_os_media_command(&mut self, cmd: OsMediaCommand, cx: &mut Context<Self>) {
        if !self.signed_in {
            return;
        }
        match cmd {
            OsMediaCommand::Toggle => self.toggle_play_pause(cx),
            OsMediaCommand::Play => {
                if !self.is_playing() {
                    self.toggle_play_pause(cx);
                }
            }
            OsMediaCommand::Pause | OsMediaCommand::Stop => {
                if self.is_playing() {
                    self.toggle_play_pause(cx);
                }
            }
            OsMediaCommand::Next => {
                self.skip_track();
                cx.notify();
            }
            OsMediaCommand::Raise | OsMediaCommand::Quit => {}
        }
    }

    fn sync_os_media_controls(&mut self) {
        let published = self
            .remote_playback
            .as_ref()
            .filter(|p| !p.video_id.is_empty() && !p.title.trim().is_empty())
            .map(|p| {
                let queued = self.queue.iter().find(|item| item.id == p.video_id);
                let artist = queued
                    .map(|q| {
                        if q.ordered_by_display_name.is_empty() {
                            format!("Requested by {}", q.ordered_by_name)
                        } else {
                            format!("Requested by {}", q.ordered_by_display_name)
                        }
                    })
                    .unwrap_or_else(|| "Twir Song Requests".to_owned());
                let duration_secs = queued
                    .map(|q| q.duration_seconds)
                    .filter(|&d| d > 0)
                    .map(|d| d as u64);
                PublishedOsMedia {
                    title: p.title.clone(),
                    artist,
                    cover_url: Some(format!(
                        "https://i.ytimg.com/vi/{}/hqdefault.jpg",
                        p.video_id
                    )),
                    duration_secs,
                    is_playing: p.is_playing,
                }
            });
        self.os_media.update(published);
    }

    fn record_current_track_in_history(&mut self) {
        let Some(remote) = self.remote_playback.as_ref() else {
            return;
        };
        if !remote.is_playing || remote.video_id.is_empty() || remote.title.trim().is_empty() {
            return;
        }
        let queued = self.queue.iter().find(|item| item.id == remote.video_id);
        let requester = queued
            .map(|q| {
                if q.ordered_by_display_name.is_empty() {
                    q.ordered_by_name.clone()
                } else {
                    q.ordered_by_display_name.clone()
                }
            })
            .unwrap_or_else(|| "Fallback playlist".to_owned());
        let duration_seconds = queued.map(|q| q.duration_seconds).unwrap_or(0);
        self.history.record(
            remote.video_id.clone(),
            remote.title.clone(),
            requester,
            duration_seconds,
        );
    }

    fn sync_mini_player_state(&self) {
        let has_track = self
            .remote_playback
            .as_ref()
            .is_some_and(|p| !p.video_id.is_empty());
        let title = self
            .current_title()
            .unwrap_or_else(|| "Nothing playing".to_owned());
        let pos = self.live_playback_position_secs();
        let dur = self.current_duration_secs();
        let progress_ratio = dur
            .filter(|&d| d > 0)
            .map(|d| (pos / d as f64).clamp(0.0, 1.0) as f32)
            .unwrap_or(0.0);
        let time_label = match dur {
            Some(d) if d > 0 => format!(
                "{} / {}",
                format_duration(pos.round().max(0.0) as i64),
                format_duration(d)
            ),
            _ => String::new(),
        };
        let lyric_line = self
            .active_lyrics_track()
            .filter(|track| track.has_synced())
            .and_then(|track| {
                crate::lyrics::active_line_index(&track.synced, pos + self.lyrics_offset_secs)
                    .and_then(|idx| track.synced.get(idx))
                    .map(|line| line.text.clone())
                    .filter(|s| !s.trim().is_empty())
            });
        let lyrics_artist = self
            .active_lyrics_track()
            .filter(|track| !track.artist_name.trim().is_empty())
            .map(|track| track.artist_name.clone());
        let subtitle = self
            .remote_playback
            .as_ref()
            .filter(|p| !p.video_id.is_empty())
            .map(|p| {
                self.queue
                    .iter()
                    .find(|q| q.id == p.video_id)
                    .map(|q| {
                        if q.ordered_by_display_name.is_empty() {
                            format!("Requested by {}", q.ordered_by_name)
                        } else {
                            format!("Requested by {}", q.ordered_by_display_name)
                        }
                    })
                    .or_else(|| lyrics_artist.clone())
                    .unwrap_or_else(|| "Fallback playlist".to_owned())
            })
            .unwrap_or_else(|| {
                if self.queue.is_empty() {
                    "Ready for requests".to_owned()
                } else {
                    format!("{} track(s) in queue", self.queue.len())
                }
            });

        let _ = self.mini_player_tx.send(MiniPlayerSnapshot {
            title,
            subtitle,
            is_playing: self.is_playing(),
            has_track,
            volume: self.effective_volume(),
            thumb_image: self.thumb_image.clone(),
            ambient_color: self.thumb_ambient_color,
            progress_ratio,
            duration_secs: dur,
            time_label,
            lyric_line,
            ducking_active: self.ducking.state().is_ducking(),
            is_pinned: self.config.mini_player_pinned,
        });
    }

    pub(crate) fn persist_mini_player_position(&mut self, pos: (f32, f32)) {
        if !pos.0.is_finite() || !pos.1.is_finite() {
            return;
        }
        self.config.mini_player_position = Some(pos);
        let _ = self.store.save_config(&self.config);
    }

    pub(crate) fn toggle_show_mini_lyrics(&mut self, show: bool, cx: &mut Context<Self>) {
        self.config.show_mini_lyrics = show;
        let _ = self.store.save_config(&self.config);
        cx.notify();
    }

    pub(crate) fn toggle_adaptive_stage_tint(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.adaptive_stage_tint = enabled;
        let _ = self.store.save_config(&self.config);
        self.sync_quick_actions_popup_state();
        cx.notify();
    }

    pub(crate) fn set_quick_actions_visible_count(
        &mut self,
        limit: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.config.quick_actions_visible_count = limit.map(|n| n.max(1));
        let _ = self.store.save_config(&self.config);
        cx.notify();
    }

    pub(crate) fn toggle_quick_action(&mut self, action: QuickActionKind, cx: &mut Context<Self>) {
        if let Some(pos) = self.config.quick_actions.iter().position(|&a| a == action) {
            self.config.quick_actions.remove(pos);
        } else {
            self.config.quick_actions.push(action);
        }
        let _ = self.store.save_config(&self.config);
        self.sync_quick_actions_popup_state();
        cx.notify();
    }

    pub(crate) fn move_quick_action(
        &mut self,
        action: QuickActionKind,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.config.quick_actions.iter().position(|&a| a == action) else {
            return;
        };
        let target = idx as isize + delta;
        if target < 0 || (target as usize) >= self.config.quick_actions.len() {
            return;
        }
        self.config.quick_actions.swap(idx, target as usize);
        let _ = self.store.save_config(&self.config);
        self.sync_quick_actions_popup_state();
        cx.notify();
    }

    pub(crate) fn reset_quick_actions_defaults(&mut self, cx: &mut Context<Self>) {
        self.config.quick_actions = default_quick_actions();
        let _ = self.store.save_config(&self.config);
        self.sync_quick_actions_popup_state();
        cx.notify();
    }

    pub(crate) fn trigger_quick_action(&mut self, action: QuickActionKind, cx: &mut Context<Self>) {
        match action {
            QuickActionKind::AcceptRequests => {
                let enabled = self.sr_settings.as_ref().is_some_and(|s| s.enabled);
                self.toggle_accept_requests(!enabled, cx);
            }
            QuickActionKind::AutoDucking => {
                let enabled = self.config.auto_ducking_enabled;
                self.toggle_auto_ducking(!enabled, cx);
            }
            QuickActionKind::VolumePreset => {
                let is_game =
                    self.effective_volume() <= self.config.volume_preset_game.saturating_add(4);
                self.apply_volume_preset(!is_game, cx);
            }
            QuickActionKind::BrbTimer => {
                let mins = self.config.brb_default_minutes;
                self.start_brb_timer(mins, cx);
            }
            QuickActionKind::ToggleVideo => {
                let enabled = self.config.video_enabled;
                self.toggle_video_enabled(!enabled, cx);
            }
            QuickActionKind::ToggleMute => {
                self.toggle_mute(cx);
            }
            QuickActionKind::SkipTrack => {
                self.skip_track();
            }
            QuickActionKind::ObsOverlay => {
                self.copy_overlay_url(false, cx);
            }
            QuickActionKind::MiniPlayer => {
                self.toggle_mini_player(cx);
            }
            QuickActionKind::LyricsCinema => {
                self.toggle_lyrics_cinema(cx);
            }
        }
        self.sync_quick_actions_popup_state();
    }

    pub(crate) fn build_quick_actions_snapshot(&self) -> QuickActionsSnapshot {
        QuickActionsSnapshot {
            actions: self.config.quick_actions.clone(),
            sr_enabled: self.sr_settings.as_ref().is_some_and(|s| s.enabled),
            queue_len: self.queue.len(),
            auto_ducking_enabled: self.config.auto_ducking_enabled,
            ducking_active: self.ducking.state().is_ducking(),
            ducking_level: self.config.auto_ducking_level,
            mic_rms: self.ducking.state().mic_level(),
            mic_threshold: self.config.auto_ducking_threshold,
            volume: self.effective_volume(),
            preset_game: self.config.volume_preset_game,
            preset_chat: self.config.volume_preset_chat,
            brb_minutes: self.config.brb_default_minutes,
            brb_busy: self.brb_busy,
            video_enabled: self.config.video_enabled,
            mini_player_open: self.mini_player_window.is_some(),
            lyrics_open: self.lyrics_cinema_open,
            is_pinned: self.config.quick_actions_popup_pinned,
            ambient_color: self.thumb_ambient_color,
            adaptive_tint: self.config.adaptive_stage_tint,
        }
    }

    fn sync_quick_actions_popup_state(&self) {
        if self.quick_actions_popup_window.is_none() {
            return;
        }
        let _ = self
            .quick_actions_tx
            .send(self.build_quick_actions_snapshot());
    }

    pub(crate) fn persist_quick_actions_popup_geometry(
        &mut self,
        pos: Option<(f32, f32)>,
        size_pair: Option<(f32, f32)>,
    ) {
        let mut changed = false;
        if let Some(p) = pos
            && p.0.is_finite()
            && p.1.is_finite()
        {
            self.config.quick_actions_popup_position = Some(p);
            changed = true;
        }
        if let Some(s) = size_pair
            && s.0.is_finite()
            && s.1.is_finite()
            && s.0 >= QUICK_POPUP_MIN_WIDTH
            && s.1 >= QUICK_POPUP_MIN_HEIGHT
        {
            self.config.quick_actions_popup_size = Some(s);
            changed = true;
        }
        if changed {
            let _ = self.store.save_config(&self.config);
        }
    }

    pub(crate) fn toggle_quick_actions_popup(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.quick_actions_popup_window.take()
            && let Ok((pos, size_pair)) = handle.update(cx, |view, window, _| {
                let geom = view.current_geometry(window);
                window.remove_window();
                geom
            })
        {
            self.persist_quick_actions_popup_geometry(pos, Some(size_pair));
            cx.notify();
            return;
        }

        self.open_quick_actions_popup_window(None, None, cx);
    }

    pub(crate) fn toggle_quick_actions_popup_pin(
        &mut self,
        reopen_origin: Option<(f32, f32)>,
        reopen_size: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        self.config.quick_actions_popup_pinned = !self.config.quick_actions_popup_pinned;
        if let Some(pos) = reopen_origin {
            self.config.quick_actions_popup_position = Some(pos);
        }
        if let Some(sz) = reopen_size {
            self.config.quick_actions_popup_size = Some(sz);
        }
        let _ = self.store.save_config(&self.config);

        let old_handle = self.quick_actions_popup_window.take();
        if old_handle.is_none() {
            cx.notify();
            return;
        }
        let weak_app = cx.weak_entity();
        cx.notify();
        cx.defer(move |cx| {
            if let Some(handle) = old_handle {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }
            let _ = weak_app.update(cx, |this, cx| {
                this.open_quick_actions_popup_window(reopen_origin, reopen_size, cx);
            });
        });
    }

    fn open_quick_actions_popup_window(
        &mut self,
        override_origin: Option<(f32, f32)>,
        override_size: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        let _ = self
            .quick_actions_tx
            .send(self.build_quick_actions_snapshot());

        let displays = cx.displays();
        let all_visible_bounds: Vec<Bounds<Pixels>> =
            displays.iter().map(|d| d.visible_bounds()).collect();
        let preferred_display = self
            .main_window_display_id
            .and_then(|id| displays.iter().find(|d| d.id() == id).cloned())
            .or_else(|| cx.primary_display())
            .or_else(|| displays.first().cloned());
        let preferred_visible_bounds = preferred_display.as_ref().map(|d| d.visible_bounds());

        let bounds = resolve_quick_actions_bounds(
            override_origin.or(self.config.quick_actions_popup_position),
            override_size.or(self.config.quick_actions_popup_size),
            &all_visible_bounds,
            preferred_visible_bounds,
        );
        let target_display_id = preferred_display.as_ref().map(|d| d.id());
        let app_entity = cx.entity();
        let rx = self.quick_actions_tx.subscribe();
        let kind = if self.config.quick_actions_popup_pinned {
            WindowKind::PopUp
        } else {
            WindowKind::Normal
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(QUICK_POPUP_MIN_WIDTH), px(QUICK_POPUP_MIN_HEIGHT))),
            titlebar: None,
            kind,
            is_movable: true,
            is_resizable: true,
            is_minimizable: false,
            display_id: target_display_id,
            window_background: WindowBackgroundAppearance::Transparent,
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        };
        match cx.open_window(options, move |window, cx| {
            cx.new(|cx| QuickActionsPopupView::new(app_entity.clone(), rx.clone(), window, cx))
        }) {
            Ok(handle) => {
                self.quick_actions_popup_window = Some(handle);
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Danger,
                    ToastKind::General,
                    format!("Could not open Quick Actions popup: {err}"),
                );
            }
        }
        cx.notify();
    }

    pub(crate) fn open_settings_modal(
        &mut self,
        category: SettingsCategory,
        cx: &mut Context<Self>,
    ) {
        self.open_device_dropdown = None;
        self.settings_category = category;
        self.settings_modal_open = true;
        cx.notify();
    }

    pub(crate) fn close_settings_modal(&mut self, cx: &mut Context<Self>) {
        self.open_device_dropdown = None;
        self.settings_modal_open = false;
        cx.notify();
    }

    fn schedule_sr_autosave(&mut self, cx: &mut Context<Self>) {
        if !self.signed_in || self.sr_settings.is_none() {
            return;
        }
        self.autosave_sr_gen = self.autosave_sr_gen.wrapping_add(1);
        let seq = self.autosave_sr_gen;
        self.autosave_pending = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(450))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.autosave_sr_gen == seq {
                    app.autosave_pending = false;
                    app.save_sr_settings(cx);
                }
            });
        })
        .detach();
    }

    fn schedule_app_autosave(&mut self, cx: &mut Context<Self>) {
        self.autosave_app_gen = self.autosave_app_gen.wrapping_add(1);
        let seq = self.autosave_app_gen;
        self.autosave_pending = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(450))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.autosave_app_gen == seq {
                    app.autosave_pending = false;
                    app.save_discord_and_app_settings_silent(cx);
                }
            });
        })
        .detach();
    }

    fn save_discord_and_app_settings_silent(&mut self, cx: &mut Context<Self>) {
        let raw_channel = self.channel_id_input.read(cx).value().trim().to_owned();
        let channel_id = if raw_channel.is_empty() {
            None
        } else {
            match Uuid::parse_str(&raw_channel) {
                Ok(id) => Some(id),
                Err(_) => {
                    // Wait until the user finishes typing a valid UUID before persisting.
                    return;
                }
            }
        };
        if self.config.channel_id == channel_id {
            return;
        }
        self.config.channel_id = channel_id;
        self.config.apply_compiled_defaults();
        let _ = self.store.save_config(&self.config);
        let api = self.api.clone();
        let origin = self.config.normalized_origin();
        let client_id = self.config.oauth_client_id.clone();
        self.rt.spawn(async move {
            api.update_connection(origin, client_id, channel_id).await;
        });
        cx.notify();
    }

    fn schedule_obs_autosave(&mut self, cx: &mut Context<Self>) {
        self.autosave_obs_gen = self.autosave_obs_gen.wrapping_add(1);
        let seq = self.autosave_obs_gen;
        self.autosave_pending = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.autosave_obs_gen == seq {
                    app.autosave_pending = false;
                    app.autosave_obs_ws_settings(cx);
                }
            });
        })
        .detach();
    }

    fn autosave_obs_ws_settings(&mut self, cx: &mut Context<Self>) {
        let url = self.obs_url_input.read(cx).value().trim().to_owned();
        let password = self.obs_password_input.read(cx).value().to_string();
        let normalized_url = if url.is_empty() {
            "ws://127.0.0.1:4455".to_owned()
        } else {
            url
        };
        if self.config.obs_ws_url == normalized_url && self.config.obs_ws_password == password {
            return;
        }
        self.config.obs_ws_url = normalized_url;
        self.config.obs_ws_password = password;
        let _ = self.store.save_config(&self.config);
        self.obs.configure(ObsConfig {
            enabled: self.config.obs_ws_enabled,
            url: self.config.obs_ws_url.clone(),
            password: self.config.obs_ws_password.clone(),
        });
        cx.notify();
    }

    fn schedule_hotkeys_autosave(&mut self, cx: &mut Context<Self>) {
        self.autosave_hotkeys_gen = self.autosave_hotkeys_gen.wrapping_add(1);
        let seq = self.autosave_hotkeys_gen;
        self.autosave_pending = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(450))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.autosave_hotkeys_gen == seq {
                    app.autosave_pending = false;
                    app.save_hotkeys_silent(cx);
                }
            });
        })
        .detach();
    }

    fn save_hotkeys_silent(&mut self, cx: &mut Context<Self>) {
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
            self.hotkey_validation_errors = errors;
            cx.notify();
            return;
        }
        self.hotkey_validation_errors.clear();
        if self.config.hotkeys == next {
            cx.notify();
            return;
        }
        self.config.hotkeys = next;
        let _ = self.store.save_config(&self.config);
        let _ = self.hotkeys.apply_config(&self.config.hotkeys);
        cx.notify();
    }

    pub(crate) fn expand_from_mini_player(
        &mut self,
        persist_pos: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(pos) = persist_pos {
            self.persist_mini_player_position(pos);
        }
        let mini_handle = self.mini_player_window.take();
        self.show_or_reopen_main_window(cx);
        cx.notify();
        cx.defer(move |cx| {
            if let Some(handle) = mini_handle {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }
        });
    }

    /// Brings the main window to the foreground, or re-opens it if it was closed to the system tray.
    pub(crate) fn show_or_reopen_main_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.main_window {
            let activated = handle.update(cx, |_, window, cx| {
                window.activate_window();
                cx.activate(true);
            });
            if activated.is_ok() {
                return;
            }
            self.main_window = None;
        }

        let app_entity = cx.entity();
        let size_pair = self.main_window_size;
        cx.defer(move |cx| {
            let options = main_window_options(size_pair, cx);
            let app_for_build = app_entity.clone();
            match gpui_kit::open_window(options, cx, move |window, cx| {
                app_for_build.update(cx, |app, cx| {
                    app.attach_main_window(window, cx);
                });
                app_for_build
            }) {
                Ok((handle, _)) => {
                    let _ = handle.update(cx, |_, window, cx| {
                        window.activate_window();
                        cx.activate(true);
                    });
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to reopen main window from tray");
                }
            }
        });
    }

    /// Re-binds window-scoped inputs, bounds observer, and close handler when reopening from tray.
    fn attach_main_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        register_main_window_close_handler(window, &self.minimize_to_tray_flag, cx);
        self.main_window = Some(window.window_handle());
        self.main_window_display_id = window.display(cx).map(|d| d.id());
        self.retired_video_frames.clear();

        let read_val = |input: &Entity<InputState>, cx: &Context<Self>| -> String {
            input.read(cx).value().to_string()
        };

        let origin_val = read_val(&self.origin_input, cx);
        let client_id_val = read_val(&self.client_id_input, cx);
        let channel_id_val = read_val(&self.channel_id_input, cx);
        let platform_id_val = read_val(&self.platform_id_input, cx);
        let obs_url_val = read_val(&self.obs_url_input, cx);
        let obs_password_val = read_val(&self.obs_password_input, cx);
        let brb_text_val = read_val(&self.brb_text_input, cx);
        let fallback_add_val = read_val(&self.fallback_add_input, cx);
        let fallback_filter_val = read_val(&self.fallback_filter_input, cx);
        let lyrics_search_val = read_val(&self.lyrics_search_input, cx);
        let settings_search_val = read_val(&self.settings_search_input, cx);
        let hotkey_vals: [String; HotkeyAction::ALL.len()] =
            std::array::from_fn(|i| read_val(&self.hotkey_inputs[i], cx));

        self.origin_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://twir.app")
                .default_value(origin_val)
        });
        self.client_id_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Public OAuth Client ID from Twir -> Applications")
                .default_value(client_id_val)
        });
        self.channel_id_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional Twir Channel UUID (auto-filled when userinfo is available)")
                .default_value(channel_id_val)
        });
        self.platform_id_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Twitch numeric user ID (to resolve UUID)")
                .default_value(platform_id_val)
        });
        self.obs_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("ws://127.0.0.1:4455")
                .default_value(obs_url_val)
        });
        self.obs_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("OBS WebSocket password (optional)")
                .masked(true)
                .default_value(obs_password_val)
        });
        self.brb_text_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional BRB overlay text (e.g. Grabbing coffee)")
                .default_value(brb_text_val)
        });
        self.hotkey_inputs = std::array::from_fn(|i| {
            let action = HotkeyAction::ALL[i];
            let val = hotkey_vals[i].clone();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(action.placeholder())
                    .default_value(val)
            })
        });

        self.sr_max_requests_input = cx.new(|cx| InputState::new(window, cx).default_value("100"));
        self.sr_skip_votes_input = cx.new(|cx| InputState::new(window, cx).default_value("3"));
        self.sr_user_max_input = cx.new(|cx| InputState::new(window, cx).default_value("5"));
        self.sr_user_watch_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        self.sr_user_messages_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        self.sr_user_follow_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        self.sr_song_min_len_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        self.sr_song_max_len_input = cx.new(|cx| InputState::new(window, cx).default_value("600"));
        self.sr_song_min_views_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));

        self.deny_users_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add username or ID..."));
        self.deny_words_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add blocked word..."));
        self.deny_songs_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add YouTube video ID..."));
        self.deny_channels_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add YouTube channel ID..."));
        self.deny_artists_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add artist name..."));

        self.fallback_add_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search YouTube or paste video / playlist URLs...")
                .default_value(fallback_add_val)
        });
        self.fallback_filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter playlist tracks...")
                .default_value(fallback_filter_val)
        });
        self.lyrics_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Artist - Song title")
                .default_value(lyrics_search_val)
        });
        self.settings_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search settings…")
                .default_value(settings_search_val)
        });

        self.tr_now_playing_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_not_enabled_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_no_text_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_online_only_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_requested_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_not_found_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_already_queued_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_max_len_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_min_len_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_min_views_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_user_max_input = cx.new(|cx| InputState::new(window, cx));
        self.tr_user_denied_input = cx.new(|cx| InputState::new(window, cx));

        let mut subs = vec![cx.observe_window_bounds(window, |this, window, cx| {
            this.main_window_display_id = window.display(cx).map(|d| d.id());
        })];
        subs.push(cx.subscribe(
            &self.settings_search_input,
            |_this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));
        subs.push(cx.subscribe(
            &self.channel_id_input,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => this.schedule_app_autosave(cx),
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    this.save_discord_and_app_settings_silent(cx);
                }
                InputEvent::Focus => {}
            },
        ));
        for obs_in in [&self.obs_url_input, &self.obs_password_input] {
            subs.push(
                cx.subscribe(obs_in, |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => this.schedule_obs_autosave(cx),
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        this.autosave_obs_ws_settings(cx);
                    }
                    InputEvent::Focus => {}
                }),
            );
        }
        for hk_in in &self.hotkey_inputs {
            subs.push(cx.subscribe(hk_in, |this, _, event: &InputEvent, cx| {
                if this.ignore_hotkey_input_events {
                    return;
                }
                match event {
                    InputEvent::Change => this.schedule_hotkeys_autosave(cx),
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        this.save_hotkeys_silent(cx);
                    }
                    InputEvent::Focus => {}
                }
            }));
        }
        for sr_in in [
            &self.sr_max_requests_input,
            &self.sr_skip_votes_input,
            &self.sr_user_max_input,
            &self.sr_user_watch_input,
            &self.sr_user_messages_input,
            &self.sr_user_follow_input,
            &self.sr_song_min_len_input,
            &self.sr_song_max_len_input,
            &self.sr_song_min_views_input,
            &self.tr_now_playing_input,
            &self.tr_not_enabled_input,
            &self.tr_no_text_input,
            &self.tr_online_only_input,
            &self.tr_requested_input,
            &self.tr_not_found_input,
            &self.tr_already_queued_input,
            &self.tr_max_len_input,
            &self.tr_min_len_input,
            &self.tr_min_views_input,
            &self.tr_user_max_input,
            &self.tr_user_denied_input,
        ] {
            subs.push(cx.subscribe(sr_in, |this, _, event: &InputEvent, cx| {
                if this.ignore_sr_input_events {
                    return;
                }
                match event {
                    InputEvent::Change => this.schedule_sr_autosave(cx),
                    InputEvent::Blur => this.save_sr_settings(cx),
                    InputEvent::Focus | InputEvent::PressEnter { .. } => {}
                }
            }));
        }

        self.window_subscriptions = subs;
        self.sr_settings_dirty = self.sr_settings.is_some();
        self.volume_slider_dirty = true;
        self.last_seek_slider_val = -1;
        cx.notify();
    }

    pub(crate) fn toggle_mini_player_pin(
        &mut self,
        persist_pos: Option<(f32, f32)>,
        reopen_origin: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        self.config.mini_player_pinned = !self.config.mini_player_pinned;
        if let Some(pos) = persist_pos {
            self.config.mini_player_position = Some(pos);
        }
        let _ = self.store.save_config(&self.config);
        self.sync_mini_player_state();

        let old_handle = self.mini_player_window.take();
        let weak_app = cx.weak_entity();
        cx.notify();
        cx.defer(move |cx| {
            if let Some(handle) = old_handle {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }
            let _ = weak_app.update(cx, |this, cx| {
                this.open_mini_player_window(reopen_origin, cx);
            });
        });
    }

    fn open_mini_player_window(
        &mut self,
        override_origin: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        self.sync_mini_player_state();

        let displays = cx.displays();
        let all_visible_bounds: Vec<Bounds<Pixels>> =
            displays.iter().map(|d| d.visible_bounds()).collect();
        let preferred_display = self
            .main_window_display_id
            .and_then(|id| displays.iter().find(|d| d.id() == id).cloned())
            .or_else(|| cx.primary_display())
            .or_else(|| displays.first().cloned());
        let preferred_visible_bounds = preferred_display.as_ref().map(|d| d.visible_bounds());

        let desired_pos = override_origin.or(self.config.mini_player_position);
        let bounds =
            resolve_mini_player_bounds(desired_pos, &all_visible_bounds, preferred_visible_bounds);

        let target_display_id = displays
            .iter()
            .find(|d| {
                let b = d.visible_bounds();
                let cx_pt = f32::from(bounds.origin.x) + MINI_PLAYER_WIDTH * 0.5;
                let cy_pt = f32::from(bounds.origin.y) + MINI_PLAYER_HEIGHT * 0.5;
                let left = f32::from(b.origin.x);
                let top = f32::from(b.origin.y);
                cx_pt >= left
                    && cx_pt <= left + f32::from(b.size.width)
                    && cy_pt >= top
                    && cy_pt <= top + f32::from(b.size.height)
            })
            .or(preferred_display.as_ref())
            .map(|d| d.id());

        let app_entity = cx.entity();
        let snapshot_rx = self.mini_player_tx.subscribe();
        let kind = if self.config.mini_player_pinned {
            WindowKind::PopUp
        } else {
            WindowKind::Normal
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(MINI_PLAYER_WIDTH), px(MINI_PLAYER_HEIGHT))),
            titlebar: None,
            kind,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            display_id: target_display_id,
            window_background: WindowBackgroundAppearance::Transparent,
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        };
        match cx.open_window(options, move |window, cx| {
            cx.new(|cx| MiniPlayerView::new(app_entity.clone(), snapshot_rx.clone(), window, cx))
        }) {
            Ok(handle) => {
                self.mini_player_window = Some(handle);
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Danger,
                    ToastKind::General,
                    format!("Could not open Mini-Player: {err}"),
                );
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_mini_player(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.mini_player_window.take()
            && let Ok(persist_pos) = handle.update(cx, |view, window, _| {
                let pos = view.current_persistable_position(window);
                window.remove_window();
                pos
            })
        {
            if let Some(pos) = persist_pos {
                self.persist_mini_player_position(pos);
            }
            cx.notify();
            return;
        }

        self.open_mini_player_window(None, cx);
    }

    pub(crate) fn toggle_audio_normalize(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.audio_normalize = enabled;
        let _ = self.store.save_config(&self.config);
        self.audio.set_normalize(enabled);
        self.audio_processing_feedback = Some(if enabled {
            InlineFeedback::success(
                "Loudness normalization enabled (applies from the next track or seek).",
            )
        } else {
            InlineFeedback::neutral("Loudness normalization disabled.")
        });
        cx.notify();
    }

    pub(crate) fn toggle_auto_ducking(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.auto_ducking_enabled = enabled;
        let _ = self.store.save_config(&self.config);
        self.ducking.configure(DuckingConfig {
            enabled,
            threshold: self.config.auto_ducking_threshold,
            duck_percent: self.config.auto_ducking_level,
        });
        cx.notify();
    }

    pub(crate) fn set_auto_ducking_level(&mut self, level: u8, cx: &mut Context<Self>) {
        self.config.auto_ducking_level = level.clamp(10, 90);
        let _ = self.store.save_config(&self.config);
        self.ducking.configure(DuckingConfig {
            enabled: self.config.auto_ducking_enabled,
            threshold: self.config.auto_ducking_threshold,
            duck_percent: self.config.auto_ducking_level,
        });
        cx.notify();
    }

    pub(crate) fn toggle_launch_at_login(&mut self, enabled: bool, cx: &mut Context<Self>) {
        match autostart::set_launch_at_login(enabled) {
            Ok(()) => {
                self.config.launch_at_login = enabled;
                let _ = self.store.save_config(&self.config);
                self.desktop_behavior_feedback = Some(if enabled {
                    InlineFeedback::success("Twir Desktop will now launch at login.")
                } else {
                    InlineFeedback::neutral("Launch at login disabled.")
                });
            }
            Err(err) => {
                self.desktop_behavior_feedback = Some(InlineFeedback::danger(format!(
                    "Could not update Launch at Login: {err}"
                )));
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_minimize_to_tray(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.minimize_to_tray = enabled;
        self.minimize_to_tray_flag.store(enabled, Ordering::Relaxed);
        let _ = self.store.save_config(&self.config);
        cx.notify();
    }

    pub(crate) fn toggle_auto_check_updates(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.auto_check_updates = enabled;
        let _ = self.store.save_config(&self.config);
        cx.notify();
    }

    pub(crate) fn toggle_system_now_playing(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.system_now_playing_enabled = enabled;
        let _ = self.store.save_config(&self.config);
        let listener_needed = self.config.needs_system_media_listener();
        self.system_now_playing.set_enabled(listener_needed);
        if !listener_needed {
            self.system_media_track = None;
        }
        self.reconcile_discord_presence();
        cx.notify();
    }

    pub(crate) fn toggle_pause_external_media_on_play(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.config.pause_external_media_on_play = enabled;
        let _ = self.store.save_config(&self.config);
        let listener_needed = self.config.needs_system_media_listener();
        self.system_now_playing.set_enabled(listener_needed);
        if !listener_needed {
            self.system_media_track = None;
        }
        if !enabled {
            self.external_media_resume_after = None;
            self.system_now_playing.clear_tracked_paused();
        } else if self.external_media_was_playing {
            self.system_now_playing.pause_active_external();
        }
        cx.notify();
    }

    pub(crate) fn toggle_resume_external_media_on_pause(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.config.resume_external_media_on_pause = enabled;
        let _ = self.store.save_config(&self.config);
        let listener_needed = self.config.needs_system_media_listener();
        self.system_now_playing.set_enabled(listener_needed);
        if !listener_needed {
            self.system_media_track = None;
        }
        if !enabled {
            self.external_media_resume_after = None;
        }
        cx.notify();
    }

    pub(crate) fn toggle_external_media_player(
        &mut self,
        player_id: String,
        currently_playing: bool,
        cx: &mut Context<Self>,
    ) {
        self.external_media_resume_after = None;
        self.system_now_playing
            .toggle_player(player_id, currently_playing);
        cx.notify();
    }

    /// Coordinates automatic pause-on-play and resume-on-pause with external OS media players
    /// while debouncing brief track-to-track transitions so external audio never blips between songs.
    fn reconcile_external_media_handoff(&mut self) {
        let holds_desktop =
            self.signed_in && self.config.local_audio_enabled && self.has_desktop_playback_lease();
        let is_playing = holds_desktop
            && (self.audio_snapshot.status == PlaybackStatus::Playing
                || self.remote_playback.as_ref().is_some_and(|r| r.is_playing));
        let is_loading =
            holds_desktop && matches!(self.audio_snapshot.status, PlaybackStatus::Loading(_));
        let explicitly_paused = holds_desktop
            && (self.audio_snapshot.status == PlaybackStatus::Paused
                || self.remote_playback.as_ref().is_some_and(|r| !r.is_playing));

        if is_playing || is_loading {
            self.external_media_resume_after = None;
            if !self.external_media_was_playing {
                self.external_media_was_playing = true;
                if self.config.pause_external_media_on_play {
                    self.system_now_playing.pause_active_external();
                }
            }
            return;
        }

        if self.external_media_was_playing {
            self.external_media_was_playing = false;
            if self.config.resume_external_media_on_pause {
                if explicitly_paused {
                    self.external_media_resume_after = None;
                    self.system_now_playing.resume_twir_paused();
                } else {
                    // Track finished / went idle: wait briefly in case the next queued song starts
                    // loading right away, preventing a 1-second blip from Spotify between requests.
                    self.external_media_resume_after =
                        Some(Instant::now() + Duration::from_millis(1_500));
                }
            }
        }

        if let Some(deadline) = self.external_media_resume_after
            && Instant::now() >= deadline
        {
            self.external_media_resume_after = None;
            if self.config.resume_external_media_on_pause {
                self.system_now_playing.resume_twir_paused();
            }
        }
    }

    pub(crate) fn probe_youtube_cookies_action(&mut self, cx: &mut Context<Self>) {
        if self.cookies_probing {
            return;
        }
        self.cookies_probing = true;
        self.cookies_feedback = Some(InlineFeedback::info(
            "Testing saved cookies.txt and installed browsers via native InnerTube…",
        ));
        let cache_dir = self.store.media_cache_dir();
        let cookies_file = self.store.youtube_cookies_path();
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn(async move {
            let res = probe_youtube_cookies(&cache_dir, &cookies_file)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(BgEvent::CookiesProbed(res));
        });
    }

    pub(crate) fn toggle_obs_ws_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.config.obs_ws_enabled = enabled;
        let _ = self.store.save_config(&self.config);
        self.obs.configure(ObsConfig {
            enabled,
            url: self.config.obs_ws_url.clone(),
            password: self.config.obs_ws_password.clone(),
        });
        cx.notify();
    }

    pub(crate) fn save_obs_ws_settings(&mut self, cx: &mut Context<Self>) {
        let url = self.obs_url_input.read(cx).value().trim().to_owned();
        let password = self.obs_password_input.read(cx).value().to_string();
        self.config.obs_ws_url = if url.is_empty() {
            "ws://127.0.0.1:4455".to_owned()
        } else {
            url
        };
        self.config.obs_ws_password = password;
        self.config.obs_ws_enabled = true;
        let _ = self.store.save_config(&self.config);
        self.obs.configure(ObsConfig {
            enabled: true,
            url: self.config.obs_ws_url.clone(),
            password: self.config.obs_ws_password.clone(),
        });
        self.push_toast(
            ToastTone::Info,
            ToastKind::General,
            format!("Connecting to OBS WebSocket at {}…", self.config.obs_ws_url),
        );
        cx.notify();
    }

    pub(crate) fn obs_switch_scene(&mut self, scene: String, cx: &mut Context<Self>) {
        self.obs.set_scene(scene);
        cx.notify();
    }

    pub(crate) fn obs_toggle_input_mute(&mut self, input_name: String, cx: &mut Context<Self>) {
        self.obs.toggle_input_mute(input_name);
        cx.notify();
    }

    pub(crate) fn apply_volume_preset(&mut self, is_game: bool, cx: &mut Context<Self>) {
        let target = if is_game {
            self.config.volume_preset_game
        } else {
            self.config.volume_preset_chat
        };
        self.volume_slider_dirty = true;
        self.on_volume_changed(target.min(100), cx);
    }

    pub(crate) fn nudge_volume_preset(
        &mut self,
        is_game: bool,
        delta: i16,
        cx: &mut Context<Self>,
    ) {
        let field = if is_game {
            &mut self.config.volume_preset_game
        } else {
            &mut self.config.volume_preset_chat
        };
        *field = (i16::from(*field) + delta).clamp(0, 100) as u8;
        let _ = self.store.save_config(&self.config);
        cx.notify();
    }

    pub(crate) fn set_brb_default_minutes(&mut self, minutes: i32, cx: &mut Context<Self>) {
        self.config.brb_default_minutes = minutes.clamp(1, 720);
        let _ = self.store.save_config(&self.config);
        cx.notify();
    }

    pub(crate) fn start_brb_timer(&mut self, minutes: i32, cx: &mut Context<Self>) {
        if !self.signed_in || self.brb_busy {
            return;
        }
        let text = self.brb_text_input.read(cx).value().trim().to_owned();
        let text_opt = (!text.is_empty()).then_some(text);
        self.brb_busy = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn(async move {
            let res = api
                .overlays_brb_start(minutes, text_opt)
                .await
                .map(|()| format!("Started {minutes}m Be Right Back overlay timer."))
                .map_err(|err| format!("Failed to start BRB timer: {err}"));
            let _ = tx.send(BgEvent::BrbActionFinished(res));
        });
    }

    pub(crate) fn stop_brb_timer(&mut self, cx: &mut Context<Self>) {
        if !self.signed_in || self.brb_busy {
            return;
        }
        self.brb_busy = true;
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn(async move {
            let res = api
                .overlays_brb_stop()
                .await
                .map(|()| "Stopped Be Right Back overlay timer.".to_owned())
                .map_err(|err| format!("Failed to stop BRB timer: {err}"));
            let _ = tx.send(BgEvent::BrbActionFinished(res));
        });
    }

    pub(crate) fn reorder_queue_item(
        &mut self,
        from_idx: usize,
        to_idx: usize,
        cx: &mut Context<Self>,
    ) {
        if from_idx == to_idx || from_idx >= self.queue.len() || to_idx >= self.queue.len() {
            return;
        }
        let item = self.queue.remove(from_idx);
        self.queue.insert(to_idx, item);
        let video_ids: Vec<String> = self.queue.iter().map(|q| q.id.clone()).collect();
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn(async move {
            let res = api
                .song_requests_reorder(&video_ids)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(BgEvent::ReorderResult(res));
        });
    }

    pub(crate) fn reorder_fallback_playlist_item(
        &mut self,
        from_idx: usize,
        to_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.fallback_playlist.as_mut() else {
            return;
        };
        if from_idx == to_idx || from_idx >= view.items.len() || to_idx >= view.items.len() {
            return;
        }
        let item = view.items.remove(from_idx);
        view.items.insert(to_idx, item);
        let item_ids: Vec<Uuid> = view.items.iter().map(|i| i.id).collect();
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        cx.notify();

        self.rt.spawn(async move {
            let res = api
                .song_requests_playlist_reorder(&item_ids)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                info: None,
                error: res
                    .err()
                    .map(|e| format!("Failed to reorder playlist: {e}")),
            });
        });
    }

    pub(crate) fn add_history_track_to_playlist(
        &mut self,
        video_id: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        if !self.signed_in {
            return;
        }
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let queries = vec![format!("https://youtu.be/{video_id}")];
            match api.song_requests_playlist_add(&queries, &[]).await {
                Ok(_) => {
                    let _ = tx.send(BgEvent::FallbackPlaylistMutated {
                        info: Some(format!("Added \"{title}\" to fallback playlist.")),
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = tx.send(BgEvent::ActionError(format!(
                        "Could not add track to fallback playlist: {err}"
                    )));
                }
            }
        });
        cx.notify();
    }

    pub(crate) fn ban_history_track(
        &mut self,
        video_id: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let Some(mut settings) = self.sr_settings.clone() else {
            self.push_toast(
                ToastTone::Warning,
                ToastKind::General,
                "Song Requests settings are still loading.",
            );
            self.fetch_sr_settings();
            cx.notify();
            return;
        };
        if !settings
            .deny_list
            .songs
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&video_id))
        {
            settings.deny_list.songs.push(video_id);
        }
        self.sr_settings = Some(settings.clone());
        let api = self.api.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let res = api
                .update_song_requests_settings(&settings)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgEvent::SrSettingsSaved(res));
        });
        self.push_toast(
            ToastTone::Success,
            ToastKind::General,
            format!("Banned \"{title}\" in Song Requests deny list."),
        );
        cx.notify();
    }

    pub(crate) fn clear_track_history(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = self.history.clear() {
            self.push_toast(
                ToastTone::Danger,
                ToastKind::General,
                format!("Failed to clear history: {err}"),
            );
        } else {
            self.push_toast(
                ToastTone::Success,
                ToastKind::General,
                "Cleared local track history.",
            );
        }
        cx.notify();
    }

    pub(crate) fn open_whats_new_modal(&mut self, cx: &mut Context<Self>) {
        self.whats_new_open = true;
        if self.whats_new_entries.is_empty() && !self.whats_new_loading {
            let (since, max, title) = match &self.update_status {
                UpdateStatus::Available { target_version, .. } => (
                    APP_VERSION.to_owned(),
                    Some(target_version.clone()),
                    format!("What's New (v{APP_VERSION} -> v{target_version})"),
                ),
                _ => (
                    "0.0.0".to_owned(),
                    Some(APP_VERSION.to_owned()),
                    format!("Release History (up to v{APP_VERSION})"),
                ),
            };
            self.fetch_release_notes_range(since, max, title, true);
        }
        cx.notify();
    }

    pub(crate) fn dismiss_whats_new_modal(&mut self, cx: &mut Context<Self>) {
        self.whats_new_open = false;
        if self.config.last_seen_version != APP_VERSION {
            self.config.last_seen_version = APP_VERSION.to_owned();
            let _ = self.store.save_config(&self.config);
        }
        cx.notify();
    }

    fn fetch_release_notes_range(
        &mut self,
        since_version: String,
        max_version: Option<String>,
        title: String,
        open_modal: bool,
    ) {
        self.whats_new_loading = true;
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let entries =
                updater::fetch_missed_release_notes(&since_version, max_version.as_deref())
                    .await
                    .unwrap_or_default();
            let _ = tx.send(BgEvent::ReleaseNotesLoaded {
                title,
                entries,
                open_modal,
            });
        });
    }

    fn render_whats_new_modal(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let update_available = matches!(self.update_status, UpdateStatus::Available { .. });
        let modal_title = if self.whats_new_title.is_empty() {
            format!("What's New in Twir Desktop v{APP_VERSION}")
        } else {
            self.whats_new_title.clone()
        };

        let body: AnyElement = if self.whats_new_loading {
            div()
                .py_8()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme::ink_muted())
                .child("Loading release notes from GitHub…")
                .into_any_element()
        } else if self.whats_new_entries.is_empty() {
            div()
                .py_8()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(theme::ink_muted())
                .child("No release notes found for this version range.")
                .into_any_element()
        } else {
            let mut list = div().flex().flex_col().gap_4();
            for entry in &self.whats_new_entries {
                let open_url = entry.html_url.clone();
                let mut sections_col = div().flex().flex_col().gap_3();
                for section in &entry.sections {
                    let (icon_color, badge_bg, badge_fg) = match section.kind {
                        ReleaseNoteKind::New => (
                            rgb(0x86efac).into(),
                            Hsla::from(rgb(0x22c55e)).opacity(0.16),
                            rgb(0x86efac).into(),
                        ),
                        ReleaseNoteKind::Improved => (
                            rgb(0x93c5fd).into(),
                            Hsla::from(rgb(0x3b82f6)).opacity(0.16),
                            rgb(0x93c5fd).into(),
                        ),
                        ReleaseNoteKind::Fixed => (
                            rgb(0xfcd34d).into(),
                            Hsla::from(rgb(0xf59e0b)).opacity(0.16),
                            rgb(0xfcd34d).into(),
                        ),
                        ReleaseNoteKind::Removed => (
                            rgb(0xfca5a5).into(),
                            Hsla::from(rgb(0xef4444)).opacity(0.16),
                            rgb(0xfca5a5).into(),
                        ),
                        ReleaseNoteKind::Docs => (
                            rgb(0xc4b5fd).into(),
                            Hsla::from(rgb(0xa78bfa)).opacity(0.16),
                            rgb(0xc4b5fd).into(),
                        ),
                        ReleaseNoteKind::Other => (
                            theme::ink_muted(),
                            theme::bg_elevated(),
                            theme::ink_secondary(),
                        ),
                    };

                    let mut items_col = div().flex().flex_col().gap_1p5();
                    for item in &section.items {
                        items_col = items_col.child(
                            div()
                                .w_full()
                                .px_3()
                                .py_2()
                                .rounded(theme::RADIUS_SM)
                                .bg(theme::bg_canvas())
                                .flex()
                                .items_start()
                                .gap_2()
                                .children(item.scope.as_ref().map(|scope| {
                                    div()
                                        .flex_shrink_0()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(theme::RADIUS_SM)
                                        .bg(badge_bg)
                                        .font_family(theme::mono_font())
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(badge_fg)
                                        .child(scope.clone())
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(theme::ink_primary())
                                        .child(item.summary.clone()),
                                ),
                        );
                    }

                    sections_col = sections_col.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(lucide(section.kind.icon(), 13., icon_color))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(icon_color)
                                            .child(section.kind.label().to_ascii_uppercase()),
                                    ),
                            )
                            .child(items_col),
                    );
                }

                list = list.child(
                    div()
                        .w_full()
                        .p_3p5()
                        .rounded(theme::RADIUS_MD)
                        .bg(theme::bg_muted())
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(pill_badge(
                                            format!("v{}", entry.version),
                                            BadgeTone::Accent,
                                            false,
                                        ))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::ink_primary())
                                                .child(entry.title.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .children((!entry.published_at.is_empty()).then(|| {
                                            div()
                                                .font_family(theme::mono_font())
                                                .text_xs()
                                                .text_color(theme::ink_muted())
                                                .child(entry.published_at.clone())
                                        }))
                                        .child(action_btn_sm(
                                            SharedString::from(format!(
                                                "whats-new-open-{}",
                                                entry.tag_name
                                            )),
                                            BtnVariant::Ghost,
                                            Some("external-link"),
                                            "GitHub",
                                            cx.listener(move |_, _, _, _| {
                                                let _ = open::that(&open_url);
                                            }),
                                        )),
                                ),
                        )
                        .child(sections_col),
                );
            }
            list.into_any_element()
        };

        div()
            .id("whats-new-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(Hsla::from(rgb(0x000000)).opacity(0.68))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .on_click(cx.listener(|this, _, _, cx| {
                this.dismiss_whats_new_modal(cx);
            }))
            .child(
                div()
                    .id("whats-new-dialog")
                    .w(px(620.))
                    .max_w_full()
                    .max_h(px(560.))
                    .rounded(theme::RADIUS_LG)
                    .bg(theme::bg_rail())
                    .border_1()
                    .border_color(theme::border_popover())
                    .shadow(theme::media_shadow())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px_5()
                            .py_4()
                            .border_b_1()
                            .border_color(theme::border_hairline())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(lucide("sparkles", 18., theme::primary_soft_text()))
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::ink_primary())
                                            .child(modal_title),
                                    ),
                            )
                            .child(icon_btn(
                                "whats-new-close-x",
                                "x",
                                28.,
                                15.,
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.dismiss_whats_new_modal(cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .id("whats-new-scroll")
                            .flex_1()
                            .min_h_0()
                            .p_5()
                            .overflow_y_scroll()
                            .child(body),
                    )
                    .child(
                        div()
                            .px_5()
                            .py_3p5()
                            .border_t_1()
                            .border_color(theme::border_hairline())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child(format!(
                                        "{} release(s) included",
                                        self.whats_new_entries.len()
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .children(update_available.then(|| {
                                        action_btn(
                                            "whats-new-download-update",
                                            BtnVariant::Primary,
                                            Some("download"),
                                            "Download & Restart",
                                            cx.listener(|this, _, _, cx| {
                                                this.whats_new_open = false;
                                                this.apply_velopack_update(cx);
                                            }),
                                        )
                                    }))
                                    .child(action_btn(
                                        "whats-new-got-it",
                                        if update_available {
                                            BtnVariant::Secondary
                                        } else {
                                            BtnVariant::Primary
                                        },
                                        Some("check"),
                                        "Got it",
                                        cx.listener(|this, _, _, cx| {
                                            this.dismiss_whats_new_modal(cx);
                                        }),
                                    )),
                            ),
                    ),
            )
    }
}

pub(crate) fn format_duration(secs: i64) -> String {
    let s = secs.max(0);
    let hours = s / 3600;
    let mins = (s % 3600) / 60;
    let rem = s % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{rem:02}")
    } else {
        format!("{mins}:{rem:02}")
    }
}

fn extract_platform_hwnd(_window: &Window) -> Option<*mut std::ffi::c_void> {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = HasWindowHandle::window_handle(_window)
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            return Some(win32.hwnd.get() as *mut std::ffi::c_void);
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}
