//! Unified Settings Modal (`Ctrl+,`) with category rail, instant live search,
//! and universal autosave across YouTube/Cookies, Audio/Ducking, Quick Actions,
//! Hotkeys, OBS/Discord, and App/Updates.

use gpui_kit::*;

use crate::config::PresenceSource;
use crate::discord_rpc::DiscordRpcStatus;
use crate::hotkeys::{HotkeyAction, HotkeysStatus, is_linux_wayland_session};
use crate::obs_ws::ObsConnectionStatus;
use crate::player::{COOKIES_SOURCE_FILE, YOUTUBE_COOKIE_BROWSERS};
use crate::updater::UpdateStatus;

use super::components::{
    BadgeTone, BtnVariant, action_btn_sm, beta_input, icon_btn, inline_feedback_banner,
    keycap_preview, lucide, pill_badge, segment_btn, segmented_track, toggle_switch,
};
use super::discord_view::{overlay_url_row, render_youtube_cookies_guide};
use super::theme::{self, RADIUS_LG, RADIUS_MD, RADIUS_SM};
use super::{DeviceDropdownHost, NavTab, TwirDesktopApp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsCategory {
    YouTubeCookies,
    AudioDucking,
    QuickActions,
    Hotkeys,
    ObsDiscord,
    AppUpdates,
}

impl SettingsCategory {
    pub const ALL: [Self; 6] = [
        Self::YouTubeCookies,
        Self::AudioDucking,
        Self::QuickActions,
        Self::Hotkeys,
        Self::ObsDiscord,
        Self::AppUpdates,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::YouTubeCookies => "YouTube & Cookies",
            Self::AudioDucking => "Audio & Ducking",
            Self::QuickActions => "Quick Actions",
            Self::Hotkeys => "Hotkeys",
            Self::ObsDiscord => "OBS & Discord",
            Self::AppUpdates => "App & Updates",
        }
    }

    pub const fn group(self) -> &'static str {
        match self {
            Self::YouTubeCookies | Self::AudioDucking => "Playback",
            Self::QuickActions | Self::Hotkeys | Self::ObsDiscord => "Integrations",
            Self::AppUpdates => "General",
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::YouTubeCookies => "cookie",
            Self::AudioDucking => "volume-2",
            Self::QuickActions => "layout-grid",
            Self::Hotkeys => "keyboard",
            Self::ObsDiscord => "radio",
            Self::AppUpdates => "settings",
        }
    }

    pub const fn keywords(self) -> &'static str {
        match self {
            Self::YouTubeCookies => {
                "youtube cookies browser helium chrome firefox zen brave edge video decoder native rust"
            }
            Self::AudioDucking => {
                "audio output device loudness normalize lufs ducking microphone mic preset volume game chat"
            }
            Self::QuickActions => {
                "quick actions controls customize popup deck mini lyrics hide show adaptive tint cover"
            }
            Self::Hotkeys => {
                "hotkeys shortcuts keybindings play pause skip volume mute global listener"
            }
            Self::ObsDiscord => {
                "obs websocket scene overlay browser source discord rpc rich presence system media mpris smtc"
            }
            Self::AppUpdates => {
                "app updates startup launch login tray mini player pinned account oauth channel uuid sign out whats new"
            }
        }
    }
}

struct SearchEntry {
    title: &'static str,
    subtitle: &'static str,
    category: SettingsCategory,
}

const SEARCH_ENTRIES: &[SearchEntry] = &[
    SearchEntry {
        title: "YouTube Browser Cookies",
        subtitle: "Helium, Chrome, Firefox, Zen, Brave, Edge, cookies.txt",
        category: SettingsCategory::YouTubeCookies,
    },
    SearchEntry {
        title: "In-App Video Decoder",
        subtitle: "Toggle local OpenH264 video decoding",
        category: SettingsCategory::YouTubeCookies,
    },
    SearchEntry {
        title: "Audio Output Device",
        subtitle: "Route music to a dedicated output or virtual cable",
        category: SettingsCategory::AudioDucking,
    },
    SearchEntry {
        title: "Loudness Normalization (-14 LUFS)",
        subtitle: "Balance quiet and loud YouTube tracks evenly",
        category: SettingsCategory::AudioDucking,
    },
    SearchEntry {
        title: "Microphone Auto-Ducking",
        subtitle: "Lower music while speaking into your microphone",
        category: SettingsCategory::AudioDucking,
    },
    SearchEntry {
        title: "Volume Presets (Game / Chat)",
        subtitle: "Configure one-click volume levels",
        category: SettingsCategory::AudioDucking,
    },
    SearchEntry {
        title: "Pause External Player on Play",
        subtitle: "Auto-pause Spotify, Yandex Music, or browsers when Twir starts playing",
        category: SettingsCategory::AudioDucking,
    },
    SearchEntry {
        title: "Resume External Player on Pause",
        subtitle: "Auto-resume the player Twir paused when playback pauses or ends",
        category: SettingsCategory::AudioDucking,
    },
    SearchEntry {
        title: "Customize Quick Actions & Adaptive Popup",
        subtitle: "Choose actions, reorder tiles, or pop out standalone deck",
        category: SettingsCategory::QuickActions,
    },
    SearchEntry {
        title: "Show / Hide Inline Mini-Lyrics",
        subtitle: "Toggle synchronized 3-line lyrics block on Broadcast Stage",
        category: SettingsCategory::QuickActions,
    },
    SearchEntry {
        title: "Adaptive Cover Tint",
        subtitle: "Subtle ambient gradient derived from current track cover",
        category: SettingsCategory::QuickActions,
    },
    SearchEntry {
        title: "Global Hotkeys",
        subtitle: "OS-wide playback, skip, mute, and volume shortcuts",
        category: SettingsCategory::Hotkeys,
    },
    SearchEntry {
        title: "OBS WebSocket v5 & Browser Overlay",
        subtitle: "Direct OBS scene bridge and local overlay URLs",
        category: SettingsCategory::ObsDiscord,
    },
    SearchEntry {
        title: "Discord Rich Presence & System Media",
        subtitle: "Listening status, track source, MPRIS / SMTC listener",
        category: SettingsCategory::ObsDiscord,
    },
    SearchEntry {
        title: "Launch at Login & Minimize to Tray",
        subtitle: "Startup and background tray behavior",
        category: SettingsCategory::AppUpdates,
    },
    SearchEntry {
        title: "Updates, What's New & Twir Account",
        subtitle: "Auto-updates, channel UUID, and OAuth session",
        category: SettingsCategory::AppUpdates,
    },
];

fn setting_row(
    title: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    control: AnyElement,
    is_last: bool,
) -> Div {
    let mut row = div()
        .w_full()
        .py_3()
        .flex()
        .items_center()
        .justify_between()
        .gap_4();

    if !is_last {
        row = row.border_b_1().border_color(theme::border_hairline());
    }

    row.child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::ink_primary())
                    .child(title.into()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::ink_muted())
                    .child(desc.into()),
            ),
    )
    .child(control)
}

fn section_heading(title: &'static str, subtitle: &'static str) -> Div {
    div()
        .w_full()
        .pb_3()
        .mb_1()
        .border_b_1()
        .border_color(theme::border_hairline())
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::ink_primary())
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme::ink_muted())
                .child(subtitle),
        )
}

impl TwirDesktopApp {
    pub(crate) fn render_settings_modal(
        &self,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let query = self
            .settings_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let compact = viewport_width < 760.0;
        let nav_width = if compact { px(188.) } else { px(210.) };

        let autosave_indicator = if self.autosave_pending {
            div()
                .text_xs()
                .text_color(theme::ink_secondary())
                .child("Saving…")
        } else {
            div()
                .text_xs()
                .text_color(theme::ink_muted())
                .child("Saved automatically")
        };

        let header = div()
            .w_full()
            .h(px(50.))
            .px_4()
            .flex_shrink_0()
            .bg(theme::bg_rail())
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
                    .gap_2p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink_primary())
                            .child("Settings"),
                    )
                    .child(autosave_indicator),
            )
            .child(
                div()
                    .flex_1()
                    .max_w(px(260.))
                    .child(beta_input(&self.settings_search_input)),
            )
            .child(icon_btn(
                "settings-modal-close",
                "x",
                28.,
                15.,
                false,
                cx.listener(|this, _, _, cx| {
                    this.close_settings_modal(cx);
                }),
            ));

        // Category rail
        let mut nav = div()
            .w(nav_width)
            .min_w(nav_width)
            .flex_shrink_0()
            .h_full()
            .bg(theme::bg_rail())
            .border_r_1()
            .border_color(theme::border_hairline())
            .p_2()
            .flex()
            .flex_col()
            .gap_0p5();

        let mut last_group = "";
        for cat in SettingsCategory::ALL {
            if !query.is_empty()
                && !cat.label().to_lowercase().contains(&query)
                && !cat.keywords().contains(&query)
            {
                continue;
            }
            if cat.group() != last_group {
                last_group = cat.group();
                nav = nav.child(
                    div()
                        .px_2p5()
                        .pt_2()
                        .pb_1()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::ink_muted())
                        .child(last_group),
                );
            }
            let active = self.settings_category == cat && query.is_empty();
            let has_dot = match cat {
                SettingsCategory::YouTubeCookies => !self.config.youtube_cookies_browser.is_empty(),
                SettingsCategory::AppUpdates => {
                    matches!(self.update_status, UpdateStatus::Available { .. })
                }
                _ => false,
            };
            let dot_color = if cat == SettingsCategory::AppUpdates {
                theme::primary()
            } else {
                rgb(0x3ddc84).into()
            };

            nav = nav.child(
                div()
                    .id(("settings-cat", cat as usize))
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .bg(if active {
                        theme::bg_elevated()
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(move |s| if active { s } else { s.bg(theme::bg_muted()) })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings_category = cat;
                        this.settings_search_input.update(cx, |state, cx| {
                            state.set_value(String::new(), window, cx);
                        });
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(lucide(
                                cat.icon(),
                                14.,
                                if active {
                                    theme::ink_primary()
                                } else {
                                    theme::ink_muted()
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .font_weight(if active {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active {
                                        theme::ink_primary()
                                    } else {
                                        theme::ink_secondary()
                                    })
                                    .truncate()
                                    .child(cat.label()),
                            ),
                    )
                    .children(has_dot.then(|| div().size(px(6.)).rounded_full().bg(dot_color))),
            );
        }

        let content_pane: AnyElement = if !query.is_empty() {
            self.render_settings_search_results(&query, cx)
                .into_any_element()
        } else {
            match self.settings_category {
                SettingsCategory::YouTubeCookies => {
                    self.render_settings_youtube(cx).into_any_element()
                }
                SettingsCategory::AudioDucking => self.render_settings_audio(cx).into_any_element(),
                SettingsCategory::QuickActions => {
                    self.render_settings_quick_actions(cx).into_any_element()
                }
                SettingsCategory::Hotkeys => self.render_settings_hotkeys(cx).into_any_element(),
                SettingsCategory::ObsDiscord => {
                    self.render_settings_obs_discord(cx).into_any_element()
                }
                SettingsCategory::AppUpdates => self.render_settings_app(cx).into_any_element(),
            }
        };

        div()
            .id("settings-modal-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(Hsla::from(rgb(0x000000)).opacity(0.68))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_settings_modal(cx);
            }))
            .child(
                div()
                    .id("settings-modal-shell")
                    .w_full()
                    .max_w(px(820.))
                    .h_full()
                    .max_h(px(600.))
                    .rounded(RADIUS_LG)
                    .bg(theme::bg_canvas())
                    .border_1()
                    .border_color(theme::border_control())
                    .shadow(theme::media_shadow())
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(header)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .overflow_hidden()
                            .child(nav)
                            .child(
                                div()
                                    .id("settings-modal-scroll")
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .px_5()
                                    .py_4()
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(content_pane),
                            ),
                    ),
            )
    }

    fn render_settings_search_results(&self, query: &str, cx: &mut Context<Self>) -> Div {
        let matches: Vec<&SearchEntry> = SEARCH_ENTRIES
            .iter()
            .filter(|e| {
                e.title.to_lowercase().contains(query)
                    || e.subtitle.to_lowercase().contains(query)
                    || e.category.keywords().contains(query)
            })
            .collect();

        let mut list = div().flex().flex_col().gap_2().child(section_heading(
            "Search Results",
            "Select any setting to jump directly to its section.",
        ));

        if matches.is_empty() {
            return list.child(
                div()
                    .py_6()
                    .text_xs()
                    .text_color(theme::ink_muted())
                    .child("No matching settings found."),
            );
        }

        for (idx, entry) in matches.into_iter().enumerate() {
            let cat = entry.category;
            list = list.child(
                div()
                    .id(("settings-search-hit", idx))
                    .px_3()
                    .py_2p5()
                    .rounded(RADIUS_MD)
                    .bg(theme::bg_card())
                    .border_1()
                    .border_color(theme::border_hairline())
                    .hover(|s| {
                        s.bg(theme::bg_muted())
                            .border_color(theme::border_control())
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings_category = cat;
                        this.settings_search_input.update(cx, |state, cx| {
                            state.set_value(String::new(), window, cx);
                        });
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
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
                                    .child(entry.title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child(entry.subtitle),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::ink_secondary())
                            .child(cat.label()),
                    ),
            );
        }

        list
    }

    fn render_settings_youtube(&self, cx: &mut Context<Self>) -> Div {
        let saved_cookies_count = self.store.count_saved_youtube_cookies();
        let video_on = self.config.video_enabled;
        let local_audio_on = self.config.local_audio_enabled;

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading(
                "YouTube & Cookies",
                "Playback runs natively in Rust with zero external yt-dlp or ffmpeg binaries.",
            ))
            .child(
                div()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .border_b_1()
                    .border_color(theme::border_hairline())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2p5()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(160.))
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme::ink_primary())
                                            .child("Browser cookie source"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::ink_muted())
                                            .child("Reads your signed-in YouTube session locally via OS keyring."),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .child(action_btn_sm(
                                        "modal-probe-yt-cookies",
                                        BtnVariant::Primary,
                                        Some("wand-sparkles"),
                                        if self.cookies_probing {
                                            "Testing…"
                                        } else {
                                            "Auto-detect"
                                        },
                                        cx.listener(|this, _, _, cx| {
                                            this.probe_youtube_cookies_action(cx);
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1p5()
                            .children(YOUTUBE_COOKIE_BROWSERS.iter().map(|(id, label)| {
                                let selected = self.config.youtube_cookies_browser == *id;
                                let browser_id = *id;
                                segment_btn(
                                    SharedString::from(format!("modal-yt-cookie-{id}")),
                                    None,
                                    label,
                                    selected,
                                    cx.listener(move |this, _, _, cx| {
                                        this.select_youtube_cookies_browser(browser_id, cx);
                                    }),
                                )
                            }))
                            .children((saved_cookies_count > 0).then(|| {
                                segment_btn(
                                    "modal-yt-cookie-file",
                                    None,
                                    "cookies.txt",
                                    self.config.youtube_cookies_browser == COOKIES_SOURCE_FILE,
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
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(action_btn_sm(
                                "modal-paste-cookies",
                                BtnVariant::Secondary,
                                Some("clipboard-paste"),
                                "Paste cookies.txt",
                                cx.listener(|this, _, _, cx| {
                                    this.paste_youtube_cookies_from_clipboard(cx);
                                }),
                            ))
                            .children((saved_cookies_count > 0).then(|| {
                                action_btn_sm(
                                    "modal-clear-cookies",
                                    BtnVariant::Ghost,
                                    Some("trash"),
                                    "Clear saved",
                                    cx.listener(|this, _, _, cx| {
                                        this.clear_youtube_cookies(cx);
                                    }),
                                )
                            }))
                            .child(action_btn_sm(
                                "modal-cookies-help",
                                BtnVariant::Ghost,
                                Some(if self.cookies_help_open {
                                    "chevron-up"
                                } else {
                                    "chevron-down"
                                }),
                                "How to export cookies?",
                                cx.listener(|this, _, _, cx| {
                                    this.cookies_help_open = !this.cookies_help_open;
                                    cx.notify();
                                }),
                            )),
                    )
                    .children(self.cookies_feedback.as_ref().map(inline_feedback_banner))
                    .children(
                        self.cookies_help_open
                            .then(|| render_youtube_cookies_guide(cx)),
                    ),
            )
            .child(setting_row(
                "Desktop audio playback",
                "Play Song Requests audio locally inside Twir Desktop.",
                toggle_switch(
                    "modal-local-audio",
                    local_audio_on,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_local_audio(!local_audio_on, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Video playback",
                "Decode live H.264 video frames locally for Stage and OBS overlay.",
                toggle_switch(
                    "modal-video-enabled",
                    video_on,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_video_enabled(!video_on, cx);
                    }),
                )
                .into_any_element(),
                true,
            ))
    }

    fn render_settings_audio(&self, cx: &mut Context<Self>) -> Div {
        let normalize_on = self.config.audio_normalize;
        let ducking_on = self.config.auto_ducking_enabled;
        let duck_level = self.config.auto_ducking_level;
        let ducking_active = self.ducking.state().is_ducking();
        let mic_rms = self.ducking.state().mic_level();
        let vu_ratio = (mic_rms / 0.25).clamp(0.0, 1.0);
        let thresh_ratio = (self.config.auto_ducking_threshold / 0.25).clamp(0.04, 0.96);
        let output_label = self
            .config
            .audio_output_device
            .clone()
            .unwrap_or_else(|| "System Default".to_owned());
        let preset_game = self.config.volume_preset_game;
        let preset_chat = self.config.volume_preset_chat;
        let pause_ext_on_play = self.config.pause_external_media_on_play;
        let resume_ext_on_pause = self.config.resume_external_media_on_pause;

        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_heading(
                "Audio & Auto-Ducking",
                "Output routing, loudness leveling, microphone ducking, and volume presets.",
            ))
            .child(setting_row(
                "Output device",
                "Route music separately from game or browser audio.",
                self.render_device_dropdown(DeviceDropdownHost::SettingsModal, output_label, cx)
                    .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Loudness normalization (-14 LUFS)",
                "Matches quiet and loud tracks automatically using YouTube loudness metadata.",
                toggle_switch(
                    "modal-audio-normalize",
                    normalize_on,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_audio_normalize(!normalize_on, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Microphone auto-ducking",
                "Smoothly lowers music while you speak into your default microphone.",
                toggle_switch(
                    "modal-auto-ducking",
                    ducking_on,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_auto_ducking(!ducking_on, cx);
                    }),
                )
                .into_any_element(),
                !ducking_on,
            ))
            .children(ducking_on.then(|| {
                div()
                    .p_3()
                    .mb_2()
                    .rounded(RADIUS_MD)
                    .bg(theme::bg_card())
                    .border_1()
                    .border_color(theme::border_hairline())
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_secondary())
                                    .child("Target music level while speaking"),
                            )
                            .child(
                                div().flex().items_center().gap_1().children(
                                    [(20u8, "20%"), (35, "35%"), (50, "50%"), (65, "65%")]
                                        .into_iter()
                                        .map(|(lvl, label)| {
                                            segment_btn(
                                                ("modal-duck-lvl", usize::from(lvl)),
                                                None,
                                                label,
                                                duck_level == lvl,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.set_auto_ducking_level(lvl, cx);
                                                }),
                                            )
                                        }),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_xs()
                                    .child(
                                        div()
                                            .text_color(theme::ink_secondary())
                                            .child("Live microphone level"),
                                    )
                                    .child(
                                        div()
                                            .text_color(if ducking_active {
                                                theme::ink_primary()
                                            } else {
                                                theme::ink_muted()
                                            })
                                            .child(if ducking_active {
                                                "Speaking · Ducked"
                                            } else {
                                                "Idle"
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(6.))
                                    .rounded_full()
                                    .bg(theme::bg_muted())
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(vu_ratio)).rounded_full().bg(
                                        if ducking_active {
                                            theme::ink_primary()
                                        } else {
                                            theme::ink_secondary()
                                        },
                                    ))
                                    .child(
                                        div()
                                            .absolute()
                                            .left(relative(thresh_ratio))
                                            .top_0()
                                            .bottom_0()
                                            .w(px(2.))
                                            .bg(theme::primary()),
                                    ),
                            ),
                    )
            }))
            .child(setting_row(
                "Volume presets",
                format!("Game: {preset_game}% · Just Chatting: {preset_chat}%"),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action_btn_sm(
                        "modal-preset-game",
                        BtnVariant::Secondary,
                        None,
                        format!("Game ({preset_game}%)"),
                        cx.listener(|this, _, _, cx| {
                            this.apply_volume_preset(true, cx);
                        }),
                    ))
                    .child(action_btn_sm(
                        "modal-preset-chat",
                        BtnVariant::Secondary,
                        None,
                        format!("Chat ({preset_chat}%)"),
                        cx.listener(|this, _, _, cx| {
                            this.apply_volume_preset(false, cx);
                        }),
                    ))
                    .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Pause external player on play",
                "Automatically pause Spotify, Yandex Music, browsers, or other OS players when Twir playback starts or resumes.",
                toggle_switch(
                    "modal-ext-media-pause-on-play",
                    pause_ext_on_play,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_pause_external_media_on_play(!pause_ext_on_play, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Resume external player on pause",
                "Automatically resume the external player Twir paused when you pause or finish the queue.",
                toggle_switch(
                    "modal-ext-media-resume-on-pause",
                    resume_ext_on_pause,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_resume_external_media_on_pause(!resume_ext_on_pause, cx);
                    }),
                )
                .into_any_element(),
                true,
            ))
            .children(
                self.audio_processing_feedback
                    .as_ref()
                    .map(inline_feedback_banner),
            )
    }

    fn render_settings_quick_actions(&self, cx: &mut Context<Self>) -> Div {
        let show_lyrics = self.config.show_mini_lyrics;
        let adaptive_tint = self.config.adaptive_stage_tint;
        let popup_pinned = self.config.quick_actions_popup_pinned;
        let popup_open = self.quick_actions_popup_window.is_some();

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading(
                "Quick Actions & Stage Layout",
                "Customize your one-click deck tiles, pop-out window, and inline mini-lyrics.",
            ))
            .child(setting_row(
                "Show inline Mini-Lyrics",
                "Display 3-line synchronized lyrics directly on the Broadcast Stage.",
                toggle_switch(
                    "modal-show-mini-lyrics",
                    show_lyrics,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_show_mini_lyrics(!show_lyrics, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Adaptive cover tint",
                "Blend a subtle ambient gradient from the current track artwork behind the Stage.",
                toggle_switch(
                    "modal-adaptive-tint",
                    adaptive_tint,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_adaptive_stage_tint(!adaptive_tint, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Adaptive Quick Actions popup",
                "Open a standalone resizable window that adapts columns automatically to its width.",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action_btn_sm(
                        "modal-toggle-qa-popup",
                        if popup_open {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Secondary
                        },
                        Some("external-link"),
                        if popup_open {
                            "Close Popup"
                        } else {
                            "Open Popup"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.toggle_quick_actions_popup(cx);
                        }),
                    ))
                    .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Pin Quick Actions popup always on top",
                "Keep the floating Quick Actions deck visible above OBS and games.",
                toggle_switch(
                    "modal-qa-popup-pinned",
                    popup_pinned,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_quick_actions_popup_pin(None, None, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(
                div()
                    .pt_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::ink_primary())
                                    .child("Enabled Quick Actions"),
                            )
                            .child(action_btn_sm(
                                "modal-reset-qa",
                                BtnVariant::Ghost,
                                Some("rotate-ccw"),
                                "Reset defaults",
                                cx.listener(|this, _, _, cx| {
                                    this.reset_quick_actions_defaults(cx);
                                }),
                            )),
                    )
                    .child(self.render_quick_actions_limit_row("modal-qa-limit", cx))
                    .child(self.render_quick_actions_customizer("modal-qa", cx)),
            )
    }

    fn render_settings_hotkeys(&self, cx: &mut Context<Self>) -> Div {
        let enabled = self.config.hotkeys.enabled;
        let status = self.hotkeys.status();
        let status_tone = match status {
            HotkeysStatus::Active(n) if *n > 0 => BadgeTone::Success,
            HotkeysStatus::Active(_) | HotkeysStatus::Disabled => BadgeTone::Neutral,
            HotkeysStatus::Unavailable(_) => BadgeTone::Warning,
        };

        let mut rows = div().flex().flex_col();
        for (idx, action) in HotkeyAction::ALL.into_iter().enumerate() {
            let is_last = idx + 1 == HotkeyAction::ALL.len();
            let current_combo = self.hotkey_input(action).read(cx).value().to_string();
            let err_msg = self
                .hotkey_validation_errors
                .get(&action)
                .map(String::as_str)
                .or_else(|| self.hotkeys.binding_error(action))
                .map(ToOwned::to_owned);

            let mut row = div()
                .w_full()
                .py_2p5()
                .flex()
                .items_center()
                .justify_between()
                .gap_3();
            if !is_last {
                row = row.border_b_1().border_color(theme::border_hairline());
            }

            rows = rows.child(
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::ink_primary())
                                        .child(action.label()),
                                )
                                .child(keycap_preview(&current_combo)),
                        )
                        .children(err_msg.map(|e| {
                            div()
                                .text_xs()
                                .text_color(theme::status_danger_text())
                                .child(e)
                        })),
                )
                .child(
                    div()
                        .w(px(196.))
                        .flex_shrink_0()
                        .child(beta_input(self.hotkey_input(action))),
                ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading(
                "Global Hotkeys",
                "Changes apply and save automatically as you edit.",
            ))
            .child(setting_row(
                "Enable global hotkeys",
                if is_linux_wayland_session() {
                    "Wayland via XWayland: captures shortcuts from XWayland windows."
                } else {
                    "Control playback and volume from anywhere on your desktop."
                },
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pill_badge(status.label(), status_tone, true))
                    .child(toggle_switch(
                        "modal-hotkeys-enabled",
                        enabled,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_hotkeys_enabled(!enabled, cx);
                        }),
                    ))
                    .into_any_element(),
                false,
            ))
            .child(div().flex().justify_end().child(action_btn_sm(
                "modal-reset-hotkeys",
                BtnVariant::Ghost,
                Some("rotate-ccw"),
                "Reset defaults",
                cx.listener(|this, _, window, cx| {
                    this.reset_hotkeys_defaults(window, cx);
                }),
            )))
            .child(rows)
    }

    fn render_settings_obs_discord(&self, cx: &mut Context<Self>) -> Div {
        let obs_enabled = self.config.obs_ws_enabled;
        let obs_tone = match &self.obs_snapshot.status {
            ObsConnectionStatus::Connected { .. } => BadgeTone::Success,
            ObsConnectionStatus::Connecting => BadgeTone::Warning,
            ObsConnectionStatus::Error(_) => BadgeTone::Danger,
            ObsConnectionStatus::Disabled => BadgeTone::Neutral,
        };
        let obs_label = match &self.obs_snapshot.status {
            ObsConnectionStatus::Connected { version } => format!("Connected v{version}"),
            ObsConnectionStatus::Connecting => "Connecting…".to_owned(),
            ObsConnectionStatus::Error(_) => "Error".to_owned(),
            ObsConnectionStatus::Disabled => "Off".to_owned(),
        };

        let rpc_enabled = self.config.discord_rpc_enabled;
        let rpc_tone = match &self.discord_status {
            DiscordRpcStatus::Connected { .. } => BadgeTone::Success,
            DiscordRpcStatus::Disabled => BadgeTone::Neutral,
            _ => BadgeTone::Warning,
        };
        let source = self.config.presence_source;
        let sys_media = self.config.system_now_playing_enabled;

        let overlay_url = self
            .overlay
            .overlay_url()
            .unwrap_or_else(|| "Starting local overlay server…".to_owned());
        let video_only_url = self
            .overlay
            .video_only_url()
            .unwrap_or_else(|| "Starting local overlay server…".to_owned());
        let lyrics_only_url = self
            .overlay
            .lyrics_only_url()
            .unwrap_or_else(|| "Starting local overlay server…".to_owned());

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading(
                "OBS & Discord",
                "Local OBS WebSocket v5 bridge, browser source overlays, and Discord Rich Presence.",
            ))
            .child(setting_row(
                "OBS WebSocket v5 Bridge",
                "Direct local connection for instant scene switching and status.",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pill_badge(obs_label, obs_tone, obs_enabled))
                    .child(toggle_switch(
                        "modal-obs-enabled",
                        obs_enabled,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_obs_ws_enabled(!obs_enabled, cx);
                        }),
                    ))
                    .into_any_element(),
                false,
            ))
            .child(
                div()
                    .py_2()
                    .border_b_1()
                    .border_color(theme::border_hairline())
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child("WebSocket URL (auto-saved)"),
                            )
                            .child(beta_input(&self.obs_url_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child("Password (optional, auto-saved)"),
                            )
                            .child(beta_input(&self.obs_password_input)),
                    ),
            )
            .child(
                div()
                    .py_2()
                    .border_b_1()
                    .border_color(theme::border_hairline())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::ink_primary())
                            .child("OBS Browser Overlays"),
                    )
                    .child(overlay_url_row(
                        "modal-copy-obs-full",
                        "Video + Track Card",
                        &overlay_url,
                        cx.listener(|this, _, _, cx| {
                            this.copy_overlay_url(false, cx);
                        }),
                    ))
                    .child(overlay_url_row(
                        "modal-copy-obs-video",
                        "Video Only",
                        &video_only_url,
                        cx.listener(|this, _, _, cx| {
                            this.copy_overlay_url(true, cx);
                        }),
                    ))
                    .child(overlay_url_row(
                        "modal-copy-obs-lyrics",
                        "Synced Lyrics",
                        &lyrics_only_url,
                        cx.listener(|this, _, _, cx| {
                            this.copy_lyrics_overlay_url(cx);
                        }),
                    ))
                    .children(self.overlay_feedback.as_ref().map(inline_feedback_banner)),
            )
            .child(setting_row(
                "Discord Rich Presence",
                "Show your current track in Discord status over local IPC.",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pill_badge(self.discord_status.label(), rpc_tone, true))
                    .child(toggle_switch(
                        "modal-discord-enabled",
                        rpc_enabled,
                        cx.listener(move |this, _, _, cx| {
                            let next = !rpc_enabled;
                            this.config.discord_rpc_enabled = next;
                            let _ = this.store.save_config(&this.config);
                            this.discord
                                .configure(next, this.config.resolved_discord_app_id());
                            this.reconcile_discord_presence();
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Discord track source",
                "Choose which music feed drives your Discord activity.",
                segmented_track()
                    .child(segment_btn(
                        "modal-src-auto",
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
                        "modal-src-sr",
                        None,
                        "SR",
                        source == PresenceSource::SongRequests,
                        cx.listener(|this, _, _, cx| {
                            this.config.presence_source = PresenceSource::SongRequests;
                            let _ = this.store.save_config(&this.config);
                            this.reconcile_discord_presence();
                            cx.notify();
                        }),
                    ))
                    .child(segment_btn(
                        "modal-src-sys",
                        None,
                        "OS Media",
                        source == PresenceSource::SystemMedia,
                        cx.listener(|this, _, _, cx| {
                            this.config.presence_source = PresenceSource::SystemMedia;
                            let _ = this.store.save_config(&this.config);
                            this.reconcile_discord_presence();
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
                false,
            ))
            .child(setting_row(
                "System media listener",
                "Read local OS media sessions (MPRIS / SMTC / MediaRemote) when queue is idle.",
                toggle_switch(
                    "modal-sys-media",
                    sys_media,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_system_now_playing(!sys_media, cx);
                    }),
                )
                .into_any_element(),
                true,
            ))
    }

    fn render_settings_app(&self, cx: &mut Context<Self>) -> Div {
        let autostart_on = self.config.launch_at_login;
        let tray_on = self.config.minimize_to_tray;
        let mini_pinned = self.config.mini_player_pinned;
        let auto_check = self.config.auto_check_updates;
        let update_available = matches!(self.update_status, UpdateStatus::Available { .. });

        let account_desc = if let Some(prof) = &self.profile {
            format!(
                "{} (@{}) · {}",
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
            .flex()
            .flex_col()
            .gap_1()
            .child(section_heading(
                "App & Updates",
                "Startup, tray behavior, updates, and Twir account session.",
            ))
            .child(setting_row(
                "Launch at login",
                "Start Twir Desktop automatically when signing in to your OS.",
                toggle_switch(
                    "modal-launch-login",
                    autostart_on,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_launch_at_login(!autostart_on, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Close to system tray",
                "Hide to the system tray instead of quitting when closing the main window. Turn off to quit immediately.",
                toggle_switch(
                    "modal-minimize-tray",
                    tray_on,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_minimize_to_tray(!tray_on, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Mini-Player always on top",
                "Keep the floating Mini-Player pinned above other windows.",
                toggle_switch(
                    "modal-mini-pinned",
                    mini_pinned,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_mini_player_pin(None, None, cx);
                    }),
                )
                .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Check for updates on startup",
                self.update_status.label(),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action_btn_sm(
                        "modal-whats-new",
                        BtnVariant::Ghost,
                        Some("sparkles"),
                        "What's New",
                        cx.listener(|this, _, _, cx| {
                            this.close_settings_modal(cx);
                            this.open_whats_new_modal(cx);
                        }),
                    ))
                    .child(action_btn_sm(
                        "modal-check-updates",
                        BtnVariant::Secondary,
                        Some("refresh-cw"),
                        "Check",
                        cx.listener(|this, _, _, cx| {
                            this.check_velopack_updates(cx);
                        }),
                    ))
                    .children(update_available.then(|| {
                        action_btn_sm(
                            "modal-apply-update",
                            BtnVariant::Primary,
                            Some("download"),
                            "Install",
                            cx.listener(|this, _, _, cx| {
                                this.apply_velopack_update(cx);
                            }),
                        )
                    }))
                    .child(toggle_switch(
                        "modal-auto-updates",
                        auto_check,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_auto_check_updates(!auto_check, cx);
                        }),
                    ))
                    .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Twir Channel UUID",
                "Optional channel override (auto-saved).",
                div()
                    .w(px(230.))
                    .child(beta_input(&self.channel_id_input))
                    .into_any_element(),
                false,
            ))
            .child(setting_row(
                "Twir Account",
                account_desc,
                if self.signed_in {
                    action_btn_sm(
                        "modal-sign-out",
                        BtnVariant::Danger,
                        Some("log-out"),
                        "Sign Out",
                        cx.listener(|this, _, _, cx| {
                            this.close_settings_modal(cx);
                            this.sign_out(cx);
                        }),
                    )
                    .into_any_element()
                } else {
                    action_btn_sm(
                        "modal-sign-in",
                        BtnVariant::Primary,
                        None,
                        "Sign In",
                        cx.listener(|this, _, _, cx| {
                            this.close_settings_modal(cx);
                            this.active_tab = NavTab::SongRequests;
                            cx.notify();
                        }),
                    )
                    .into_any_element()
                },
                true,
            ))
            .children(
                self.desktop_behavior_feedback
                    .as_ref()
                    .map(inline_feedback_banner),
            )
    }
}
