//! Twir Dashboard Beta Discord Rich Presence & App Settings screens.

use gpui_kit::*;

use crate::config::PresenceSource;
use crate::discord_rpc::DiscordRpcStatus;
use crate::player::{COOKIES_SOURCE_FILE, YOUTUBE_COOKIE_BROWSERS};
use crate::updater::UpdateStatus;

use super::components::{
    BadgeTone, BtnVariant, action_btn, action_btn_sm, beta_input, inline_feedback_banner, lucide,
    pill_badge, section_panel, segment_btn, segmented_track, toggle_switch,
};
use super::theme::{self, RADIUS_MD, RADIUS_SM};
use super::{NavTab, TwirDesktopApp};

impl TwirDesktopApp {
    pub(crate) fn render_discord_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_page_header(
            "Discord Presence",
            "Broadcast live Listening status and progress bar directly over local Discord IPC.",
            Some(
                action_btn(
                    "save-discord-settings",
                    BtnVariant::Primary,
                    Some("check"),
                    "Save Settings",
                    cx.listener(|this, _, _, cx| {
                        this.save_discord_and_app_settings(cx);
                    }),
                )
                .into_any_element(),
            ),
        );

        let rpc_enabled = self.config.discord_rpc_enabled;
        let rpc_tone = match &self.discord_status {
            DiscordRpcStatus::Connected { .. } => BadgeTone::Success,
            DiscordRpcStatus::Disabled => BadgeTone::Neutral,
            _ => BadgeTone::Warning,
        };

        let source = self.config.presence_source;

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .children(
                self.render_banner()
                    .map(|banner| div().px_6().pt_3().flex_shrink_0().child(banner)),
            )
            .child(
                div()
                    .id("discord-rpc-scroll")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px_6()
                    .pt_5()
                    .pb_6()
                    .overflow_y_scroll()
                    .child(
                        section_panel(
                            "Listening Status",
                            Some("Uses the bundled Twir Discord application over local IPC."),
                            Some(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(pill_badge(self.discord_status.label(), rpc_tone, true))
                                    .child(toggle_switch(
                                        "discord-rpc-enabled",
                                        rpc_enabled,
                                        cx.listener(move |this, _, _, cx| {
                                            let next = !rpc_enabled;
                                            this.config.discord_rpc_enabled = next;
                                            let _ = this.store.save_config(&this.config);
                                            this.discord.configure(
                                                next,
                                                this.config.resolved_discord_app_id(),
                                            );
                                            this.reconcile_discord_presence();
                                            cx.notify();
                                        }),
                                    ))
                                    .into_any_element(),
                            ),
                        )
                        .child(
                            div()
                                .p_4()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_4()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme::ink_primary())
                                                .child("Track Source"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::ink_muted())
                                                .child("Choose which music feed drives your Discord activity."),
                                        ),
                                )
                                .child(
                                    segmented_track()
                                        .child(segment_btn(
                                            "src-auto",
                                            None,
                                            "Auto",
                                            source == PresenceSource::Auto,
                                            cx.listener(|this, _, _, cx| {
                                                this.config.presence_source = PresenceSource::Auto;
                                                let _ = this.store.save_config(&this.config);
                                                this.reconcile_discord_presence();
                                                cx.notify();
                                            }),
                                        ))
                                        .child(segment_btn(
                                            "src-sr",
                                            None,
                                            "Song Requests",
                                            source == PresenceSource::SongRequests,
                                            cx.listener(|this, _, _, cx| {
                                                this.config.presence_source =
                                                    PresenceSource::SongRequests;
                                                let _ = this.store.save_config(&this.config);
                                                this.reconcile_discord_presence();
                                                cx.notify();
                                            }),
                                        ))
                                        .child(segment_btn(
                                            "src-sys",
                                            None,
                                            "System Media",
                                            source == PresenceSource::SystemMedia,
                                            cx.listener(|this, _, _, cx| {
                                                this.config.presence_source =
                                                    PresenceSource::SystemMedia;
                                                let _ = this.store.save_config(&this.config);
                                                this.reconcile_discord_presence();
                                                cx.notify();
                                            }),
                                        ))
                                        .child(segment_btn(
                                            "src-np",
                                            None,
                                            "Now Playing",
                                            source == PresenceSource::NowPlaying,
                                            cx.listener(|this, _, _, cx| {
                                                this.config.presence_source =
                                                    PresenceSource::NowPlaying;
                                                let _ = this.store.save_config(&this.config);
                                                this.reconcile_discord_presence();
                                                cx.notify();
                                            }),
                                        )),
                                ),
                        ),
                    )
                    .child({
                        let sys_enabled = self.config.system_now_playing_enabled;
                        let sys_desc = match &self.system_media_track {
                            Some(track) if track.is_playing => {
                                if track.artist.is_empty() {
                                    format!("Detected: {} ({})", track.title, track.source_app)
                                } else {
                                    format!(
                                        "Detected: {} — {} ({})",
                                        track.artist, track.title, track.source_app
                                    )
                                }
                            }
                            _ if sys_enabled => {
                                "Listening for external players (Spotify, Yandex Music, Apple Music, browsers)…".to_owned()
                            }
                            _ => "Disabled — enable to mirror external OS media players to Discord RPC & OBS overlay.".to_owned(),
                        };
                        let sys_active = self
                            .system_media_track
                            .as_ref()
                            .is_some_and(|t| t.is_playing);
                        section_panel(
                            "System Now Playing Bridge",
                            Some("Reads external OS media sessions (Windows SMTC, macOS, Linux MPRIS) while ignoring Twir Desktop."),
                            Some(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(pill_badge(
                                        if sys_active {
                                            "Playing"
                                        } else if sys_enabled {
                                            "Idle"
                                        } else {
                                            "Off"
                                        },
                                        if sys_active {
                                            BadgeTone::Success
                                        } else {
                                            BadgeTone::Neutral
                                        },
                                        sys_active,
                                    ))
                                    .child(toggle_switch(
                                        "system-np-enabled",
                                        sys_enabled,
                                        cx.listener(move |this, _, _, cx| {
                                            this.toggle_system_now_playing(!sys_enabled, cx);
                                        }),
                                    ))
                                    .into_any_element(),
                            ),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .text_xs()
                                .text_color(theme::ink_secondary())
                                .child(sys_desc),
                        )
                    })
                    .child(
                        section_panel(
                            "Twir Now Playing Channel",
                            Some("Used for Spotify, Last.fm, VK, and Trula track fallback."),
                            None,
                        )
                        .child(
                            div()
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(beta_input(&self.channel_id_input))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child(beta_input(&self.platform_id_input)),
                                        )
                                        .child(action_btn(
                                            "resolve-twitch-channel",
                                            BtnVariant::Secondary,
                                            Some("external-link"),
                                            "Resolve Twitch ID",
                                            cx.listener(|this, _, _, cx| {
                                                this.resolve_twitch_channel(cx);
                                            }),
                                        )),
                                ),
                        ),
                    ),
            )
    }

    pub(crate) fn render_app_settings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ytdlp_ok = self.audio_snapshot.ytdlp_path.is_some();
        let ffmpeg_ok = self.audio_snapshot.ffmpeg_path.is_some();

        let ytdlp_label = match &self.audio_snapshot.ytdlp_path {
            Some(path) => path.display().to_string(),
            None => "Not installed — click Install / Update yt-dlp above".to_owned(),
        };
        let ffmpeg_label = match &self.audio_snapshot.ffmpeg_path {
            Some(path) => path.display().to_string(),
            None => "Not found (bundled automatically in release builds)".to_owned(),
        };

        let saved_cookies_count = self.store.count_saved_youtube_cookies();
        let update_available = matches!(self.update_status, UpdateStatus::Available { .. });
        let overlay_url = self
            .overlay
            .overlay_url()
            .unwrap_or_else(|| "Starting local overlay server...".to_owned());
        let video_only_url = self
            .overlay
            .video_only_url()
            .unwrap_or_else(|| "Starting local overlay server...".to_owned());
        let lyrics_only_url = self
            .overlay
            .lyrics_only_url()
            .unwrap_or_else(|| "Starting local overlay server...".to_owned());
        let overlay_viewers = self.overlay.viewer_count();
        let (overlay_badge_label, overlay_badge_tone) = if overlay_viewers > 0 {
            (
                format!("{overlay_viewers} connected in OBS"),
                BadgeTone::Success,
            )
        } else if self.overlay.overlay_url().is_some() {
            ("Ready for OBS".to_owned(), BadgeTone::Accent)
        } else {
            ("Starting...".to_owned(), BadgeTone::Neutral)
        };

        let header = self.render_page_header(
            "Settings",
            "Account session, OBS video overlay, native media engine, and updates.",
            Some(
                action_btn(
                    "save-app-settings",
                    BtnVariant::Primary,
                    Some("check"),
                    "Save Settings",
                    cx.listener(|this, _, _, cx| {
                        this.save_discord_and_app_settings(cx);
                    }),
                )
                .into_any_element(),
            ),
        );

        let account_desc = if let Some(prof) = &self.profile {
            format!(
                "Signed in as {} (@{}) · {}",
                prof.display_name,
                prof.login,
                self.config.normalized_origin()
            )
        } else if self.signed_in {
            format!("Connected to {}", self.config.normalized_origin())
        } else {
            "Not signed in".to_owned()
        };

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .children(
                self.render_banner()
                    .map(|banner| div().px_6().pt_3().flex_shrink_0().child(banner)),
            )
            .child(
                div()
                    .id("app-settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px_6()
                    .pt_5()
                    .pb_6()
                    .overflow_y_scroll()
                    .child(
                        section_panel(
                            "Twir OAuth Session",
                            Some("Authenticated via public PKCE loopback flow."),
                            Some(if self.signed_in {
                                action_btn_sm(
                                    "sign-out-btn",
                                    BtnVariant::Danger,
                                    Some("log-out"),
                                    "Sign Out",
                                    cx.listener(|this, _, _, cx| {
                                        this.sign_out(cx);
                                    }),
                                )
                                .into_any_element()
                            } else {
                                action_btn_sm(
                                    "go-login-btn",
                                    BtnVariant::Primary,
                                    None,
                                    "Sign In",
                                    cx.listener(|this, _, _, cx| {
                                        this.active_tab = NavTab::SongRequests;
                                        cx.notify();
                                    }),
                                )
                                .into_any_element()
                            }),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .text_xs()
                                .text_color(theme::ink_secondary())
                                .child(account_desc),
                        ),
                    )
                    .child(
                        section_panel(
                            "OBS Video Overlay",
                            Some("Add as a Browser Source in OBS to display muted video synced with desktop audio."),
                            Some(
                                pill_badge(overlay_badge_label, overlay_badge_tone, true)
                                    .into_any_element(),
                            ),
                        )
                        .child(
                            div()
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(overlay_url_row(
                                    "copy-obs-full-url",
                                    "Video + Track Card",
                                    &overlay_url,
                                    cx.listener(|this, _, _, cx| {
                                        this.copy_overlay_url(false, cx);
                                    }),
                                ))
                                .child(overlay_url_row(
                                    "copy-obs-video-url",
                                    "Video Only (Frameless)",
                                    &video_only_url,
                                    cx.listener(|this, _, _, cx| {
                                        this.copy_overlay_url(true, cx);
                                    }),
                                ))
                                .child(overlay_url_row(
                                    "copy-obs-lyrics-url",
                                    "Synced Lyrics Only (Transparent)",
                                    &lyrics_only_url,
                                    cx.listener(|this, _, _, cx| {
                                        this.copy_lyrics_overlay_url(cx);
                                    }),
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::ink_muted())
                                        .child(
                                            "Tip: Set Browser Source to 640×360 (16:9). Audio stays in Twir Desktop so OBS never echoes.",
                                        ),
                                )
                                .children(self.overlay_feedback.as_ref().map(inline_feedback_banner)),
                        ),
                    )
                    .child(
                        section_panel(
                            "Native Media Engine",
                            Some("Streams YouTube audio & video directly through yt-dlp, ffmpeg, and Rodio."),
                            Some(
                                action_btn_sm(
                                    "install-ytdlp-btn",
                                    BtnVariant::Secondary,
                                    Some("download"),
                                    if self.ytdlp_installing {
                                        "Downloading..."
                                    } else {
                                        "Install / Update yt-dlp"
                                    },
                                    cx.listener(|this, _, _, cx| {
                                        this.install_managed_ytdlp(cx);
                                    }),
                                )
                                .into_any_element(),
                            ),
                        )
                        .child(
                            div()
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(binary_status_row("yt-dlp", &ytdlp_label, ytdlp_ok))
                                .child(binary_status_row("ffmpeg", &ffmpeg_label, ffmpeg_ok))
                                .children(self.ytdlp_feedback.as_ref().map(inline_feedback_banner))
                                .child(
                                    div()
                                        .pt_1()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::ink_muted())
                                                        .child("YouTube Cookies (fixes bot-check sign-in errors)"),
                                                )
                                                .children((saved_cookies_count > 0).then(|| {
                                                    pill_badge(
                                                        format!(
                                                            "cookies.txt · {saved_cookies_count}"
                                                        ),
                                                        if self.config.youtube_cookies_browser
                                                            == COOKIES_SOURCE_FILE
                                                        {
                                                            BadgeTone::Success
                                                        } else {
                                                            BadgeTone::Neutral
                                                        },
                                                        self.config.youtube_cookies_browser
                                                            == COOKIES_SOURCE_FILE,
                                                    )
                                                })),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap_1p5()
                                                .children(YOUTUBE_COOKIE_BROWSERS.iter().map(
                                                    |(id, label)| {
                                                        let selected =
                                                            self.config.youtube_cookies_browser == *id;
                                                        let browser_id = *id;
                                                        segment_btn(
                                                            SharedString::from(format!(
                                                                "yt-cookie-{id}"
                                                            )),
                                                            None,
                                                            label,
                                                            selected,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.select_youtube_cookies_browser(
                                                                    browser_id, cx,
                                                                );
                                                            }),
                                                        )
                                                    },
                                                ))
                                                .children((saved_cookies_count > 0).then(|| {
                                                    segment_btn(
                                                        "yt-cookie-file",
                                                        None,
                                                        "cookies.txt",
                                                        self.config.youtube_cookies_browser
                                                            == COOKIES_SOURCE_FILE,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.select_youtube_cookies_browser(
                                                                COOKIES_SOURCE_FILE,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                })),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .flex_wrap()
                                                .gap_2()
                                                .child(action_btn_sm(
                                                    "probe-yt-cookies-btn",
                                                    BtnVariant::Primary,
                                                    Some("wand-sparkles"),
                                                    if self.cookies_probing {
                                                        "Testing…"
                                                    } else {
                                                        "Auto-detect & Test"
                                                    },
                                                    cx.listener(|this, _, _, cx| {
                                                        this.probe_youtube_cookies_action(cx);
                                                    }),
                                                ))
                                                .child(action_btn_sm(
                                                    "paste-yt-cookies-btn",
                                                    BtnVariant::Secondary,
                                                    Some("clipboard-paste"),
                                                    "Paste cookies from Clipboard",
                                                    cx.listener(|this, _, _, cx| {
                                                        this.paste_youtube_cookies_from_clipboard(
                                                            cx,
                                                        );
                                                    }),
                                                ))
                                                .children((saved_cookies_count > 0).then(|| {
                                                    action_btn_sm(
                                                        "clear-yt-cookies-btn",
                                                        BtnVariant::Ghost,
                                                        Some("trash"),
                                                        "Clear saved",
                                                        cx.listener(|this, _, _, cx| {
                                                            this.clear_youtube_cookies(cx);
                                                        }),
                                                    )
                                                }))
                                                .child(action_btn_sm(
                                                    "toggle-yt-cookies-help-btn",
                                                    BtnVariant::Ghost,
                                                    Some(if self.cookies_help_open {
                                                        "chevron-up"
                                                    } else {
                                                        "chevron-down"
                                                    }),
                                                    "How to get cookies?",
                                                    cx.listener(|this, _, _, cx| {
                                                        this.cookies_help_open =
                                                            !this.cookies_help_open;
                                                        cx.notify();
                                                    }),
                                                )),
                                        )
                                        .children(
                                            self.cookies_feedback
                                                .as_ref()
                                                .map(inline_feedback_banner),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::ink_muted())
                                                .child(
                                                    "Cookies stay local on your PC (private 0600 file, never uploaded) and are passed only to local yt-dlp.",
                                                ),
                                        )
                                        .children(
                                            self.cookies_help_open
                                                .then(|| render_youtube_cookies_guide(cx)),
                                        ),
                                )
                                .child(
                                    div()
                                        .pt_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme::ink_muted())
                                                .child("Custom yt-dlp path (optional)"),
                                        )
                                        .child(beta_input(&self.ytdlp_path_input)),
                                ),
                        ),
                    )
                    .child({
                        let normalize_on = self.config.audio_normalize;
                        let ducking_on = self.config.auto_ducking_enabled;
                        let duck_level = self.config.auto_ducking_level;
                        let ducking_active = self.ducking.state().is_ducking();
                        let mic_rms = self.ducking.state().mic_level();
                        let mic_pct = (mic_rms * 300.0).clamp(0.0, 100.0) as u8;
                        section_panel(
                            "Audio Processing",
                            Some("Dynamic loudness leveling and automatic microphone voice ducking."),
                            Some(
                                pill_badge(
                                    if ducking_active {
                                        "Ducking Active"
                                    } else if ducking_on {
                                        "Mic Monitoring"
                                    } else {
                                        "Standard"
                                    },
                                    if ducking_active {
                                        BadgeTone::Warning
                                    } else if ducking_on {
                                        BadgeTone::Success
                                    } else {
                                        BadgeTone::Neutral
                                    },
                                    ducking_on,
                                )
                                .into_any_element(),
                            ),
                        )
                        .child(
                            div()
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3p5()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::ink_primary())
                                                        .child("Loudness Normalization"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme::ink_muted())
                                                        .child("Levels loud and quiet YouTube videos evenly via ffmpeg dynaudnorm."),
                                                ),
                                        )
                                        .child(toggle_switch(
                                            "audio-normalize-toggle",
                                            normalize_on,
                                            cx.listener(move |this, _, _, cx| {
                                                this.toggle_audio_normalize(!normalize_on, cx);
                                            }),
                                        )),
                                )
                                .child(
                                    div()
                                        .pt_3()
                                        .border_t_1()
                                        .border_color(theme::border_hairline())
                                        .flex()
                                        .flex_col()
                                        .gap_2p5()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_4()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_0p5()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(theme::ink_primary())
                                                                .child("Mic Auto-Ducking"),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme::ink_muted())
                                                                .child("Smoothly lowers Song Requests volume while you speak into your default mic."),
                                                        ),
                                                )
                                                .child(toggle_switch(
                                                    "audio-ducking-toggle",
                                                    ducking_on,
                                                    cx.listener(move |this, _, _, cx| {
                                                        this.toggle_auto_ducking(!ducking_on, cx);
                                                    }),
                                                )),
                                        )
                                        .children(ducking_on.then(|| {
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .justify_between()
                                                .gap_3()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme::ink_muted())
                                                                .child("Music level while talking:"),
                                                        )
                                                        .children([(20u8, "20%"), (35, "35%"), (50, "50%"), (65, "65%")].into_iter().map(
                                                            |(lvl, label)| {
                                                                segment_btn(
                                                                    ("duck-lvl", usize::from(lvl)),
                                                                    None,
                                                                    label,
                                                                    duck_level == lvl,
                                                                    cx.listener(move |this, _, _, cx| {
                                                                        this.set_auto_ducking_level(lvl, cx);
                                                                    }),
                                                                )
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(lucide("mic", 13., theme::ink_muted()))
                                                        .child(
                                                            div()
                                                                .w(px(80.))
                                                                .h(px(6.))
                                                                .rounded_full()
                                                                .bg(theme::bg_muted())
                                                                .overflow_hidden()
                                                                .child(
                                                                    div()
                                                                        .h_full()
                                                                        .w(relative(
                                                                            f32::from(mic_pct) / 100.0,
                                                                        ))
                                                                        .bg(if ducking_active {
                                                                            theme::status_warning()
                                                                        } else {
                                                                            theme::status_success()
                                                                        }),
                                                                ),
                                                        ),
                                                )
                                        })),
                                )
                                .children(
                                    self.audio_processing_feedback
                                        .as_ref()
                                        .map(inline_feedback_banner),
                                ),
                        )
                    })
                    .child({
                        let autostart_on = self.config.launch_at_login;
                        let tray_on = self.config.minimize_to_tray;
                        section_panel(
                            "Desktop Behavior",
                            Some("System tray integration and automatic startup with your OS."),
                            None,
                        )
                        .child(
                            div()
                                .p_4()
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
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::ink_primary())
                                                        .child("Launch at Login"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme::ink_muted())
                                                        .child("Start Twir Desktop automatically when you sign in to your computer."),
                                                ),
                                        )
                                        .child(toggle_switch(
                                            "launch-at-login-toggle",
                                            autostart_on,
                                            cx.listener(move |this, _, _, cx| {
                                                this.toggle_launch_at_login(!autostart_on, cx);
                                            }),
                                        )),
                                )
                                .child(
                                    div()
                                        .pt_3()
                                        .border_t_1()
                                        .border_color(theme::border_hairline())
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::ink_primary())
                                                        .child("Minimize to Tray on Close"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme::ink_muted())
                                                        .child("Keep music, hotkeys, and OBS bridge alive when closing the main window. Use Tray -> Quit to exit."),
                                                ),
                                        )
                                        .child(toggle_switch(
                                            "minimize-to-tray-toggle",
                                            tray_on,
                                            cx.listener(move |this, _, _, cx| {
                                                this.toggle_minimize_to_tray(!tray_on, cx);
                                            }),
                                        )),
                                )
                                .children(
                                    self.desktop_behavior_feedback
                                        .as_ref()
                                        .map(inline_feedback_banner),
                                ),
                        )
                    })
                    .child({
                        let auto_check = self.config.auto_check_updates;
                        section_panel(
                            "App Updates",
                            Some("Automatic delta updates via GitHub Releases & Velopack."),
                            Some(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(action_btn_sm(
                                        "open-whats-new-btn",
                                        BtnVariant::Ghost,
                                        Some("sparkles"),
                                        "What's New",
                                        cx.listener(|this, _, _, cx| {
                                            this.open_whats_new_modal(cx);
                                        }),
                                    ))
                                    .child(action_btn_sm(
                                        "open-changelog-btn",
                                        BtnVariant::Ghost,
                                        Some("external-link"),
                                        "GitHub",
                                        cx.listener(|this, _, _, _| {
                                            let url = this.update_status.changelog_url();
                                            let _ = open::that(&url);
                                        }),
                                    ))
                                    .child(action_btn_sm(
                                        "check-updates-btn",
                                        BtnVariant::Secondary,
                                        Some("refresh-cw"),
                                        "Check for Updates",
                                        cx.listener(|this, _, _, cx| {
                                            this.check_velopack_updates(cx);
                                        }),
                                    ))
                                    .children(update_available.then(|| {
                                        action_btn_sm(
                                            "apply-update-btn",
                                            BtnVariant::Primary,
                                            Some("download"),
                                            "Download & Restart",
                                            cx.listener(|this, _, _, cx| {
                                                this.apply_velopack_update(cx);
                                            }),
                                        )
                                    }))
                                    .into_any_element(),
                            ),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_4()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::ink_secondary())
                                        .child(self.update_status.label()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::ink_muted())
                                                .child("Check on startup"),
                                        )
                                        .child(toggle_switch(
                                            "auto-check-updates-toggle",
                                            auto_check,
                                            cx.listener(move |this, _, _, cx| {
                                                this.toggle_auto_check_updates(!auto_check, cx);
                                            }),
                                        )),
                                ),
                        )
                    }),
            )
    }
}

fn render_youtube_cookies_guide(cx: &mut Context<TwirDesktopApp>) -> Div {
    let step = |num: &'static str, title: &'static str, body: &'static str| {
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(RADIUS_SM)
                            .bg(theme::bg_elevated())
                            .font_family(theme::mono_font())
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink_primary())
                            .child(num),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink_primary())
                            .child(title),
                    ),
            )
            .child(
                div()
                    .pl_6()
                    .text_xs()
                    .text_color(theme::ink_secondary())
                    .child(body),
            )
    };

    div()
        .w_full()
        .p_3()
        .rounded(RADIUS_MD)
        .bg(theme::bg_muted())
        .flex()
        .flex_col()
        .gap_3()
        .child(step(
            "1",
            "From Browser (easiest, 1 click)",
            "Make sure you are signed in to youtube.com in your browser, then select it above. On Windows, Chrome/Edge/Brave lock their cookie database while running — Firefox works while open, or use Option 2/3 below.",
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(step(
                    "2",
                    "Browser Extension — cookies.txt (best for Chrome / Edge / Brave)",
                    "Install \"Get cookies.txt LOCALLY\", open youtube.com while signed in, click the extension -> Copy (or Export & copy file contents), then click \"Paste cookies from Clipboard\" above.",
                ))
                .child(
                    div()
                        .pl_6()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_1p5()
                        .child(action_btn_sm(
                            "cookies-ext-chrome",
                            BtnVariant::Secondary,
                            Some("external-link"),
                            "Chrome / Edge / Brave Extension",
                            cx.listener(|_, _, _, _| {
                                let _ = open::that(
                                    "https://chromewebstore.google.com/detail/get-cookiestxt-locally/cclelndahbckbenkjhflpdbgdldlbecc",
                                );
                            }),
                        ))
                        .child(action_btn_sm(
                            "cookies-ext-firefox",
                            BtnVariant::Secondary,
                            Some("external-link"),
                            "Firefox Add-on",
                            cx.listener(|_, _, _, _| {
                                let _ = open::that(
                                    "https://addons.mozilla.org/en-US/firefox/addon/get-cookies-txt-locally/",
                                );
                            }),
                        )),
                ),
        )
        .child(step(
            "3",
            "No Extension — DevTools Cookie Header",
            "Open youtube.com -> press F12 -> Network tab -> reload (F5) -> click the first www.youtube.com request -> Headers -> Request Headers -> copy the \"Cookie:\" value -> click \"Paste cookies from Clipboard\" above. Twir Desktop converts it automatically.",
        ))
        .child(
            div()
                .pt_1()
                .border_t_1()
                .border_color(theme::border_hairline())
                .text_xs()
                .text_color(theme::ink_muted())
                .child(
                    "Tip: For longest-lived cookies, export from a fresh Private/Incognito window signed in to YouTube, then close that window without signing out.",
                ),
        )
}

fn overlay_url_row(
    id: &'static str,
    label: &'static str,
    url: &str,
    on_copy: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::ink_primary())
                .child(label),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(28.))
                        .px_2p5()
                        .rounded(RADIUS_SM)
                        .bg(theme::bg_muted())
                        .flex()
                        .items_center()
                        .font_family(theme::mono_font())
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .truncate()
                        .child(url.to_owned()),
                )
                .child(action_btn_sm(
                    id,
                    BtnVariant::Secondary,
                    Some("copy"),
                    "Copy",
                    on_copy,
                )),
        )
}

fn binary_status_row(name: &str, path_label: &str, ok: bool) -> Div {
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(RADIUS_SM)
        .bg(theme::bg_muted())
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(lucide(
                    if ok { "check" } else { "x" },
                    13.,
                    if ok {
                        theme::status_success_text()
                    } else {
                        theme::status_warning_text()
                    },
                ))
                .child(
                    div()
                        .font_family(theme::mono_font())
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::ink_primary())
                        .child(name.to_owned()),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .font_family(theme::mono_font())
                .text_xs()
                .text_color(theme::ink_muted())
                .truncate()
                .child(path_label.to_owned()),
        )
}
