//! Twir Dashboard Beta-parity Song Requests settings (`General`, `Users`, `Songs`, `Chat Messages`).

use gpui_kit::component::input::InputState;
use gpui_kit::*;

use crate::twir_api::{PlaybackOutput, SongRequestMode, SongRequestsSettings};

use super::components::{
    BadgeTone, BtnVariant, action_btn, action_btn_sm, beta_input, beta_switch_card, lucide,
    pill_badge, segment_btn, segmented_track,
};
use super::theme::{self, RADIUS_LG, RADIUS_SM};
use super::{DenyListKind, SrSettingsSection, TwirDesktopApp};

impl TwirDesktopApp {
    pub(crate) fn render_sr_settings_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = &self.sr_settings else {
            return div()
                .flex_1()
                .rounded(RADIUS_LG)
                .bg(theme::bg_card())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::ink_muted())
                        .child("Loading Song Requests settings from Twir..."),
                )
                .child(action_btn_sm(
                    "reload-sr-settings",
                    BtnVariant::Secondary,
                    Some("refresh-cw"),
                    "Reload",
                    cx.listener(|this, _, _, _| {
                        this.fetch_sr_settings();
                    }),
                ))
                .into_any_element();
        };

        let section = self.sr_settings_section;
        let (sec_title, sec_desc) = match section {
            SrSettingsSection::General => (
                "General",
                "Enable requests and choose how viewers can add songs.",
            ),
            SrSettingsSection::Users => (
                "Users",
                "Set who can request songs and how many they can add.",
            ),
            SrSettingsSection::Songs => {
                ("Songs", "Set queue limits, track rules, and denied lists.")
            }
            SrSettingsSection::Translations => (
                "Chat Messages",
                "Edit the messages the bot sends in chat. Keep {{variables}} unchanged.",
            ),
        };

        let section_body: AnyElement = match section {
            SrSettingsSection::General => self
                .render_sr_general_section(settings, cx)
                .into_any_element(),
            SrSettingsSection::Users => self
                .render_sr_users_section(settings, cx)
                .into_any_element(),
            SrSettingsSection::Songs => self
                .render_sr_songs_section(settings, cx)
                .into_any_element(),
            SrSettingsSection::Translations => {
                self.render_sr_translations_section().into_any_element()
            }
        };

        let section_nav_item = |id: &'static str,
                                icon_name: &'static str,
                                label: &'static str,
                                target: SrSettingsSection| {
            let active = section == target;
            div()
                .id(id)
                .w_full()
                .h(px(32.))
                .px_2p5()
                .rounded(RADIUS_SM)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_2()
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sr_settings_section = target;
                    cx.notify();
                }))
                .child(lucide(
                    icon_name,
                    15.,
                    if active {
                        theme::ink_primary()
                    } else {
                        theme::ink_muted()
                    },
                ))
                .child(label)
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap_5()
            .overflow_hidden()
            // Left section navigation (exact `song-requests-settings-beta.vue` 200px rail)
            .child(
                div()
                    .w(px(200.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(section_nav_item(
                        "sr-sec-general",
                        "settings",
                        "General",
                        SrSettingsSection::General,
                    ))
                    .child(section_nav_item(
                        "sr-sec-users",
                        "users",
                        "Users",
                        SrSettingsSection::Users,
                    ))
                    .child(section_nav_item(
                        "sr-sec-songs",
                        "music",
                        "Songs",
                        SrSettingsSection::Songs,
                    ))
                    .child(section_nav_item(
                        "sr-sec-translations",
                        "message-square-text",
                        "Chat Messages",
                        SrSettingsSection::Translations,
                    )),
            )
            // Right section content
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .overflow_hidden()
                    // Section header + Save button
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::ink_primary())
                                            .child(sec_title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::ink_muted())
                                            .truncate()
                                            .child(sec_desc),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(if self.sr_settings_saving {
                                                theme::ink_secondary()
                                            } else {
                                                theme::ink_muted()
                                            })
                                            .child(if self.sr_settings_saving {
                                                "Saving…"
                                            } else {
                                                "Saved automatically"
                                            }),
                                    )
                                    .child(action_btn_sm(
                                        "sr-settings-reload",
                                        BtnVariant::Ghost,
                                        Some("refresh-cw"),
                                        "Reload",
                                        cx.listener(|this, _, _, _| {
                                            this.fetch_sr_settings();
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("sr-settings-scroll")
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .overflow_y_scroll()
                            .child(section_body),
                    ),
            )
            .into_any_element()
    }

    fn render_sr_general_section(
        &self,
        settings: &SongRequestsSettings,
        cx: &mut Context<Self>,
    ) -> Div {
        let mode = settings.mode;
        let enabled = settings.enabled;
        let online_only = settings.accept_only_when_online;
        let announce = settings.announce_play;
        let prioritize_cp = settings.prioritize_channel_points_requests;
        let no_cookie = settings.player_no_cookie_mode;
        let donations = settings.take_song_from_donation_messages;

        let active_output =
            self.playback_lease
                .map(|l| l.output)
                .unwrap_or(if self.config.local_audio_enabled {
                    PlaybackOutput::Desktop
                } else {
                    PlaybackOutput::Obs
                });

        let denied_rules_count = settings.deny_list.users.len()
            + settings.deny_list.songs.len()
            + settings.deny_list.channels.len()
            + settings.deny_list.words.len()
            + settings.deny_list.artists_names.len();

        let summary_tile =
            |id: &'static str, label: &'static str, value: String, target: SrSettingsSection| {
                div()
                    .id(id)
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .hover(|s| s.opacity(0.8))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sr_settings_section = target;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .truncate()
                            .child(label),
                    )
                    .child(
                        div()
                            .font_family(theme::mono_font())
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink_primary())
                            .truncate()
                            .child(value),
                    )
            };

        let overlay_url = self
            .overlay
            .overlay_url()
            .unwrap_or_else(|| "Starting...".to_owned());
        let overlay_viewers = self.overlay.viewer_count();

        div()
            .flex()
            .flex_col()
            .gap_3p5()
            // 1. Standalone Enable Song Requests switch card
            .child(beta_switch_card(
                "sr-enabled",
                "Enable Song Requests",
                "Accept music requests from chat commands and channel points.",
                enabled,
                cx.listener(move |this, _, _, cx| {
                    if let Some(s) = this.sr_settings.as_mut() {
                        s.enabled = !enabled;
                        this.save_sr_settings(cx);
                    }
                }),
            ))
            // 2. Playback Source + Playback Output card (mirrors Beta Playback Settings Bar)
            .child(
                div()
                    .w_full()
                    .p_4()
                    .rounded(RADIUS_LG)
                    .bg(theme::bg_card())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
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
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::ink_primary())
                                            .child("Playback source"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::ink_muted())
                                            .child("YouTube player or connected Spotify device"),
                                    ),
                            )
                            .child(
                                segmented_track()
                                    .child(segment_btn(
                                        "mode-yt",
                                        None,
                                        "YouTube",
                                        mode == SongRequestMode::Youtube,
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(s) = this.sr_settings.as_mut() {
                                                s.mode = SongRequestMode::Youtube;
                                                this.save_sr_settings(cx);
                                            }
                                        }),
                                    ))
                                    .child(segment_btn(
                                        "mode-sp",
                                        None,
                                        "Spotify",
                                        mode == SongRequestMode::Spotify,
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(s) = this.sr_settings.as_mut() {
                                                s.mode = SongRequestMode::Spotify;
                                                this.save_sr_settings(cx);
                                            }
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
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
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::ink_primary())
                                            .child("Playback output"),
                                    )
                                    .child(
                                        div().text_xs().text_color(theme::ink_muted()).child(
                                            match active_output {
                                                PlaybackOutput::Desktop => {
                                                    "Audio plays in Twir Desktop. OBS can show muted video."
                                                }
                                                PlaybackOutput::Dashboard => {
                                                    "Keep the web dashboard open to play audio."
                                                }
                                                PlaybackOutput::Obs => {
                                                    "Keep the OBS browser source open to play audio."
                                                }
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                segmented_track()
                                    .child(segment_btn(
                                        "out-obs",
                                        Some("tv"),
                                        "OBS overlay",
                                        active_output == PlaybackOutput::Obs,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_playback_output(PlaybackOutput::Obs, cx);
                                        }),
                                    ))
                                    .child(segment_btn(
                                        "out-dash",
                                        Some("monitor"),
                                        "Dashboard",
                                        active_output == PlaybackOutput::Dashboard,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_playback_output(PlaybackOutput::Dashboard, cx);
                                        }),
                                    ))
                                    .child(segment_btn(
                                        "out-desktop",
                                        Some("laptop"),
                                        "Desktop app",
                                        active_output == PlaybackOutput::Desktop,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_playback_output(PlaybackOutput::Desktop, cx);
                                        }),
                                    )),
                            ),
                    ),
            )
            // 3. OBS Video Overlay Links card (exact `song-requests-settings-beta.vue` Dock & Overlay Links)
            .child(
                div()
                    .w_full()
                    .p_4()
                    .rounded(RADIUS_LG)
                    .bg(theme::bg_card())
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::ink_primary())
                                    .child("Desktop Video Overlay for OBS"),
                            )
                            .child(pill_badge(
                                if overlay_viewers > 0 {
                                    format!("{overlay_viewers} connected")
                                } else {
                                    "Muted · synced".to_owned()
                                },
                                if overlay_viewers > 0 {
                                    BadgeTone::Success
                                } else {
                                    BadgeTone::Neutral
                                },
                                true,
                            )),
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
                                    .child(overlay_url),
                            )
                            .child(action_btn_sm(
                                "sr-gen-copy-overlay",
                                BtnVariant::Secondary,
                                Some("copy"),
                                "Copy",
                                cx.listener(|this, _, _, cx| {
                                    this.copy_overlay_url(false, cx);
                                }),
                            ))
                            .child(action_btn_sm(
                                "sr-gen-copy-video-only",
                                BtnVariant::Secondary,
                                Some("video"),
                                "Video Only",
                                cx.listener(|this, _, _, cx| {
                                    this.copy_overlay_url(true, cx);
                                }),
                            )),
                    ),
            )
            // 4. General behavior toggle cards (mirrors Beta GeneralToggles)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(beta_switch_card(
                        "sr-online-only",
                        "Only allow requests while live",
                        "Viewers can request songs only while the stream is live.",
                        online_only,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this.sr_settings.as_mut() {
                                s.accept_only_when_online = !online_only;
                                this.save_sr_settings(cx);
                            }
                        }),
                    ))
                    .child(beta_switch_card(
                        "sr-announce",
                        "Announce now playing song",
                        "Post track title and requester in chat when playback starts.",
                        announce,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this.sr_settings.as_mut() {
                                s.announce_play = !announce;
                                this.save_sr_settings(cx);
                            }
                        }),
                    ))
                    .child(beta_switch_card(
                        "sr-prioritize-cp",
                        "Prioritize Channel Points requests",
                        "Queue Channel Points redemptions ahead of regular !sr commands.",
                        prioritize_cp,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this.sr_settings.as_mut() {
                                s.prioritize_channel_points_requests = !prioritize_cp;
                                this.save_sr_settings(cx);
                            }
                        }),
                    ))
                    .child(beta_switch_card(
                        "sr-no-cookie",
                        "Player no-cookie mode",
                        "Play YouTube videos in web embeds without cookies or viewing history.",
                        no_cookie,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this.sr_settings.as_mut() {
                                s.player_no_cookie_mode = !no_cookie;
                                this.save_sr_settings(cx);
                            }
                        }),
                    ))
                    .child(beta_switch_card(
                        "sr-donations",
                        "Take songs from donation messages",
                        "Extract YouTube links from incoming donation alerts automatically.",
                        donations,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this.sr_settings.as_mut() {
                                s.take_song_from_donation_messages = !donations;
                                this.save_sr_settings(cx);
                            }
                        }),
                    )),
            )
            // 5. Skip Votes card
            .child(
                div()
                    .w_full()
                    .px_4()
                    .py_3p5()
                    .rounded(RADIUS_LG)
                    .bg(theme::bg_card())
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
                                    .child("Votes needed to skip (%)"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child("Percentage of active viewers required to skip a song."),
                            ),
                    )
                    .child(div().w(px(120.)).child(beta_input(&self.sr_skip_votes_input))),
            )
            // 6. Limits Summary clickable 5-tile strip
            .child(
                div()
                    .w_full()
                    .px_4()
                    .py_3()
                    .rounded(RADIUS_LG)
                    .bg(theme::bg_card())
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(summary_tile(
                        "sum-user-max",
                        "Max per user",
                        settings.user.max_requests.to_string(),
                        SrSettingsSection::Users,
                    ))
                    .child(summary_tile(
                        "sum-queue-max",
                        "Queue limit",
                        settings.max_requests.to_string(),
                        SrSettingsSection::Songs,
                    ))
                    .child(summary_tile(
                        "sum-duration",
                        "Duration",
                        format!("{}–{}s", settings.song.min_length, settings.song.max_length),
                        SrSettingsSection::Songs,
                    ))
                    .child(summary_tile(
                        "sum-views",
                        "Min views",
                        settings.song.min_views.to_string(),
                        SrSettingsSection::Songs,
                    ))
                    .child(summary_tile(
                        "sum-denied",
                        "Denied lists",
                        format!("{denied_rules_count} rules"),
                        SrSettingsSection::Songs,
                    )),
            )
    }

    fn render_sr_users_section(
        &self,
        settings: &SongRequestsSettings,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .w_full()
                    .p_4()
                    .rounded(RADIUS_LG)
                    .bg(theme::bg_card())
                    .flex()
                    .flex_col()
                    .gap_3p5()
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .child(labeled_input(
                                "Max requests per user",
                                &self.sr_user_max_input,
                            ))
                            .child(labeled_input(
                                "Min watch time (minutes)",
                                &self.sr_user_watch_input,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .child(labeled_input(
                                "Min chat messages",
                                &self.sr_user_messages_input,
                            ))
                            .child(labeled_input(
                                "Min follow time (minutes)",
                                &self.sr_user_follow_input,
                            )),
                    ),
            )
            .child(self.render_deny_list_card(
                "Denied Users",
                "Viewers blocked from requesting songs.",
                DenyListKind::Users,
                &settings.deny_list.users,
                &self.deny_users_input,
                cx,
            ))
    }

    fn render_sr_songs_section(
        &self,
        settings: &SongRequestsSettings,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .w_full()
                    .p_4()
                    .rounded(RADIUS_LG)
                    .bg(theme::bg_card())
                    .flex()
                    .flex_col()
                    .gap_3p5()
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .child(labeled_input("Max queue size", &self.sr_max_requests_input))
                            .child(labeled_input(
                                "Min YouTube views",
                                &self.sr_song_min_views_input,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .child(labeled_input(
                                "Min length (seconds)",
                                &self.sr_song_min_len_input,
                            ))
                            .child(labeled_input(
                                "Max length (seconds)",
                                &self.sr_song_max_len_input,
                            )),
                    ),
            )
            .child(self.render_deny_list_card(
                "Denied Words",
                "Block songs whose title contains any of these words.",
                DenyListKind::Words,
                &settings.deny_list.words,
                &self.deny_words_input,
                cx,
            ))
            .child(self.render_deny_list_card(
                "Denied Songs",
                "Blocked YouTube video IDs.",
                DenyListKind::Songs,
                &settings.deny_list.songs,
                &self.deny_songs_input,
                cx,
            ))
            .child(self.render_deny_list_card(
                "Denied Channels",
                "Blocked YouTube channel IDs.",
                DenyListKind::Channels,
                &settings.deny_list.channels,
                &self.deny_channels_input,
                cx,
            ))
            .child(self.render_deny_list_card(
                "Denied Artists",
                "Blocked artist names.",
                DenyListKind::Artists,
                &settings.deny_list.artists_names,
                &self.deny_artists_input,
                cx,
            ))
    }

    fn render_sr_translations_section(&self) -> Div {
        div()
            .w_full()
            .p_4()
            .rounded(RADIUS_LG)
            .bg(theme::bg_card())
            .flex()
            .flex_col()
            .gap_3p5()
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(labeled_input("Now playing", &self.tr_now_playing_input))
                    .child(labeled_input("Not enabled", &self.tr_not_enabled_input)),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(labeled_input("No text provided", &self.tr_no_text_input))
                    .child(labeled_input(
                        "Only when stream online",
                        &self.tr_online_only_input,
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(labeled_input("Song requested", &self.tr_requested_input))
                    .child(labeled_input("Song not found", &self.tr_not_found_input)),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(labeled_input(
                        "Already in queue",
                        &self.tr_already_queued_input,
                    ))
                    .child(labeled_input("Max length exceeded", &self.tr_max_len_input)),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(labeled_input("Min length not met", &self.tr_min_len_input))
                    .child(labeled_input("Min views not met", &self.tr_min_views_input)),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(labeled_input(
                        "User max requests reached",
                        &self.tr_user_max_input,
                    ))
                    .child(labeled_input("User denied", &self.tr_user_denied_input)),
            )
    }

    fn render_deny_list_card(
        &self,
        title: &'static str,
        description: &'static str,
        kind: DenyListKind,
        items: &[String],
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut chips = div().flex().flex_wrap().items_center().gap_1p5();
        for (idx, val) in items.iter().enumerate() {
            chips = chips.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded(RADIUS_SM)
                    .bg(theme::bg_muted())
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::ink_primary())
                            .child(val.clone()),
                    )
                    .child(
                        div()
                            .id(("rm-deny", (kind as usize) * 10_000 + idx))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_deny_item(kind, idx, cx);
                            }))
                            .child(lucide("x", 11., theme::ink_muted())),
                    ),
            );
        }

        div()
            .w_full()
            .p_4()
            .rounded(RADIUS_LG)
            .bg(theme::bg_card())
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::ink_primary())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child(description),
                            ),
                    )
                    .child(pill_badge(
                        format!("{}", items.len()),
                        BadgeTone::Neutral,
                        false,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(beta_input(input)))
                    .child(action_btn(
                        ("add-deny", kind as usize),
                        BtnVariant::Secondary,
                        Some("plus"),
                        "Add",
                        cx.listener(move |this, _, window, cx| {
                            this.add_deny_item(kind, window, cx);
                        }),
                    )),
            )
            .children((!items.is_empty()).then_some(chips))
    }
}

fn labeled_input(label: &str, state: &Entity<InputState>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::ink_muted())
                .child(label.to_owned()),
        )
        .child(beta_input(state))
}
