//! Stream Controls (BRB Timer, Volume Presets, Mini-Player) and Direct OBS WebSocket v5 Bridge.

use gpui_kit::*;

use crate::obs_ws::ObsConnectionStatus;

use super::TwirDesktopApp;
use super::components::{
    BadgeTone, BtnVariant, action_btn, action_btn_sm, beta_empty_state, beta_input, lucide,
    pill_badge, section_panel, toggle_switch,
};
use super::theme::{self, RADIUS_MD, RADIUS_SM};

impl TwirDesktopApp {
    pub(crate) fn render_stream_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mini_open = self.mini_player_window.is_some();
        let header_actions = action_btn(
            "stream-toggle-mini-player",
            if mini_open {
                BtnVariant::Primary
            } else {
                BtnVariant::Secondary
            },
            Some("picture-in-picture-2"),
            if mini_open {
                "Close Mini-Player"
            } else {
                "Open Mini-Player"
            },
            cx.listener(|this, _, _, cx| {
                this.toggle_mini_player(cx);
            }),
        )
        .into_any_element();

        let header = self.render_page_header(
            "Stream & OBS",
            "Quick stream controls, Be Right Back countdown, volume presets, and direct OBS WebSocket v5.",
            Some(header_actions),
        );

        let sr_enabled = self.sr_settings.as_ref().is_some_and(|s| s.enabled);
        let queue_len = self.queue.len();
        let vol_now = self.effective_volume();
        let preset_game = self.config.volume_preset_game;
        let preset_chat = self.config.volume_preset_chat;
        let brb_minutes = self.config.brb_default_minutes;
        let brb_busy = self.brb_busy;

        // OBS snapshot
        let obs_enabled = self.config.obs_ws_enabled;
        let obs = &self.obs_snapshot;
        let (obs_badge_label, obs_badge_tone) = match &obs.status {
            ObsConnectionStatus::Disabled => ("Disabled".to_owned(), BadgeTone::Neutral),
            ObsConnectionStatus::Connecting => ("Connecting…".to_owned(), BadgeTone::Warning),
            ObsConnectionStatus::Connected { version } => {
                (format!("Connected v{version}"), BadgeTone::Success)
            }
            ObsConnectionStatus::Error(err) => {
                let short = if err.len() > 42 {
                    format!("{}…", &err[..42])
                } else {
                    err.clone()
                };
                (short, BadgeTone::Danger)
            }
        };
        let obs_connected = matches!(obs.status, ObsConnectionStatus::Connected { .. });

        let quick_controls_card = section_panel(
            "Quick Stream Controls",
            Some("Instant one-click actions during live streams — also bindable in Global Hotkeys."),
            Some(
                pill_badge(
                    format!("Volume {vol_now}%"),
                    if vol_now == 0 {
                        BadgeTone::Warning
                    } else {
                        BadgeTone::Accent
                    },
                    false,
                )
                .into_any_element(),
            ),
        )
        .child(
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_4()
                // Row 1: Accept Requests + Volume Presets
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .p_3()
                        .rounded(RADIUS_MD)
                        .bg(theme::bg_muted())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(lucide("list-music", 16., theme::primary_soft_text()))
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
                                                .child("Accept Song Requests"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::ink_muted())
                                                .child(format!("{queue_len} track(s) in queue")),
                                        ),
                                ),
                        )
                        .child(toggle_switch(
                            "stream-accept-sr-toggle",
                            sr_enabled,
                            cx.listener(move |this, _, _, cx| {
                                this.toggle_accept_requests(!sr_enabled, cx);
                            }),
                        )),
                )
                // Row 2: Volume Presets (Game / Just Chatting)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ink_secondary())
                                .child("Volume Presets"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(self.render_volume_preset_pill(
                                    "preset-game",
                                    "Game",
                                    preset_game,
                                    vol_now == preset_game,
                                    true,
                                    cx,
                                ))
                                .child(self.render_volume_preset_pill(
                                    "preset-chat",
                                    "Just Chatting",
                                    preset_chat,
                                    vol_now == preset_chat,
                                    false,
                                    cx,
                                )),
                        ),
                )
                // Row 3: Be Right Back (BRB) Timer
                .child(
                    div()
                        .pt_2()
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
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(lucide("clock", 15., theme::ink_secondary()))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme::ink_primary())
                                                .child("Be Right Back (BRB) Overlay Timer"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .children([3i32, 5, 10, 15].into_iter().map(|mins| {
                                            let active = brb_minutes == mins;
                                            action_btn_sm(
                                                ("brb-mins", mins as usize),
                                                if active {
                                                    BtnVariant::Primary
                                                } else {
                                                    BtnVariant::Secondary
                                                },
                                                None,
                                                format!("{mins}m"),
                                                cx.listener(move |this, _, _, cx| {
                                                    this.set_brb_default_minutes(mins, cx);
                                                }),
                                            )
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(200.))
                                        .child(beta_input(&self.brb_text_input)),
                                )
                                .child(action_btn(
                                    "brb-start-btn",
                                    BtnVariant::Primary,
                                    Some("play"),
                                    if brb_busy {
                                        "Starting…".to_owned()
                                    } else {
                                        format!("Start {brb_minutes}m BRB")
                                    },
                                    cx.listener(move |this, _, _, cx| {
                                        this.start_brb_timer(brb_minutes, cx);
                                    }),
                                ))
                                .child(action_btn(
                                    "brb-stop-btn",
                                    BtnVariant::Danger,
                                    Some("circle-stop"),
                                    "Stop BRB",
                                    cx.listener(|this, _, _, cx| {
                                        this.stop_brb_timer(cx);
                                    }),
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::ink_muted())
                                .child("Controls your Twir Be Right Back overlay. If you get a 403 scope error, sign out and sign in once to grant overlays:edit."),
                        ),
                ),
        );

        let mut obs_card = section_panel(
            "OBS WebSocket v5 Bridge",
            Some(
                "Connect directly to OBS Studio (Tools -> WebSocket Server Settings, default ws://127.0.0.1:4455).",
            ),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pill_badge(obs_badge_label, obs_badge_tone, true))
                    .child(toggle_switch(
                        "obs-ws-enabled-toggle",
                        obs_enabled,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_obs_ws_enabled(!obs_enabled, cx);
                        }),
                    ))
                    .into_any_element(),
            ),
        );

        let mut obs_body = div().p_4().flex().flex_col().gap_4();

        // Connection form
        obs_body = obs_body.child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(210.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ink_muted())
                                .child("WebSocket URL"),
                        )
                        .child(beta_input(&self.obs_url_input)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(180.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ink_muted())
                                .child("Server Password (optional)"),
                        )
                        .child(beta_input(&self.obs_password_input)),
                )
                .child(action_btn(
                    "obs-save-connect",
                    BtnVariant::Secondary,
                    Some("refresh-cw"),
                    "Reconnect",
                    cx.listener(|this, _, _, cx| {
                        this.save_obs_ws_settings(cx);
                    }),
                )),
        );

        if obs_connected {
            // Live / Record status strip
            obs_body = obs_body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(pill_badge(
                        if obs.is_streaming {
                            "LIVE"
                        } else {
                            "Stream Offline"
                        },
                        if obs.is_streaming {
                            BadgeTone::Danger
                        } else {
                            BadgeTone::Neutral
                        },
                        true,
                    ))
                    .child(pill_badge(
                        if obs.is_recording {
                            "Recording"
                        } else {
                            "Not Recording"
                        },
                        if obs.is_recording {
                            BadgeTone::Warning
                        } else {
                            BadgeTone::Neutral
                        },
                        true,
                    ))
                    .child(action_btn_sm(
                        "obs-refresh-btn",
                        BtnVariant::Ghost,
                        Some("refresh-cw"),
                        "Refresh",
                        cx.listener(|this, _, _, _| {
                            this.obs.refresh();
                        }),
                    ))
                    .children(obs.current_scene.as_ref().map(|scene| {
                        pill_badge(format!("Scene: {scene}"), BadgeTone::Accent, false)
                    })),
            );

            // Scenes
            obs_body = obs_body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(lucide("layers", 14., theme::ink_secondary()))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::ink_secondary())
                                    .child(format!("Scenes ({})", obs.scenes.len())),
                            ),
                    )
                    .child(if obs.scenes.is_empty() {
                        div()
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .child("No scenes reported by OBS.")
                    } else {
                        div().flex().flex_wrap().gap_2().children(
                            obs.scenes.iter().enumerate().map(|(idx, scene)| {
                                let is_active =
                                    obs.current_scene.as_deref() == Some(scene.as_str());
                                let scene_name = scene.clone();
                                action_btn_sm(
                                    ("obs-scene", idx),
                                    if is_active {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    None,
                                    scene.clone(),
                                    cx.listener(move |this, _, _, cx| {
                                        this.obs_switch_scene(scene_name.clone(), cx);
                                    }),
                                )
                            }),
                        )
                    }),
            );

            // Audio inputs
            obs_body = obs_body.child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::border_hairline())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(lucide("sliders-horizontal", 14., theme::ink_secondary()))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::ink_secondary())
                                    .child(format!("Audio Sources ({})", obs.audio_inputs.len())),
                            ),
                    )
                    .child(if obs.audio_inputs.is_empty() {
                        div()
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .child("No audio inputs discovered in OBS.")
                    } else {
                        div().flex().flex_wrap().gap_2().children(
                            obs.audio_inputs.iter().enumerate().map(|(idx, input)| {
                                let name = input.name.clone();
                                let muted = input.muted;
                                action_btn_sm(
                                    ("obs-audio", idx),
                                    if muted {
                                        BtnVariant::Danger
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    Some(if muted { "volume-x" } else { "volume-2" }),
                                    if muted {
                                        format!("{} (Muted)", input.name)
                                    } else {
                                        input.name.clone()
                                    },
                                    cx.listener(move |this, _, _, cx| {
                                        this.obs_toggle_input_mute(name.clone(), cx);
                                    }),
                                )
                            }),
                        )
                    }),
            );
        } else if !obs_enabled {
            obs_body = obs_body.child(beta_empty_state(
                "tv",
                "OBS Bridge is disabled",
                "Toggle the switch above to connect directly to OBS Studio WebSocket v5 for instant scene switching and audio mute controls.",
            ));
        }

        obs_card = obs_card.child(obs_body);

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .id("stream-scroll")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px_6()
                    .pt_5()
                    .pb_6()
                    .overflow_y_scroll()
                    .children(self.render_banner(cx))
                    .child(quick_controls_card)
                    .child(obs_card),
            )
    }

    fn render_volume_preset_pill(
        &self,
        id_prefix: &'static str,
        label: &'static str,
        value: u8,
        active: bool,
        is_game: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(RADIUS_MD)
            .bg(if active {
                theme::primary_soft_bg()
            } else {
                theme::bg_muted()
            })
            .child(action_btn_sm(
                (id_prefix, 0usize),
                if active {
                    BtnVariant::Primary
                } else {
                    BtnVariant::Ghost
                },
                Some("volume-2"),
                format!("{label} · {value}%"),
                cx.listener(move |this, _, _, cx| {
                    this.apply_volume_preset(is_game, cx);
                }),
            ))
            .child(
                div()
                    .id((id_prefix, 1usize))
                    .size(px(24.))
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_elevated()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(theme::ink_muted())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.nudge_volume_preset(is_game, -5, cx);
                    }))
                    .child("-"),
            )
            .child(
                div()
                    .id((id_prefix, 2usize))
                    .size(px(24.))
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_elevated()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(theme::ink_muted())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.nudge_volume_preset(is_game, 5, cx);
                    }))
                    .child("+"),
            )
    }
}
