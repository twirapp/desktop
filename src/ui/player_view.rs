//! Song Requests screen (Dashboard Beta underline tabs: Playback | Playlist | Settings)
//! and persistent bottom Player Dock.

use std::sync::Arc;

use gpui_kit::component::slider::Slider;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

use crate::player::PlaybackStatus;
use crate::twir_api::{PlaybackOutput, QueueItem};

use super::components::{
    BadgeTone, BtnVariant, action_btn_sm, beta_empty_state, icon_btn, icon_btn_tip, lucide,
    pill_badge,
};
use super::lyrics_view::LyricsLoadState;
use super::quick_actions_popup::render_quick_action_tile;
use super::theme::{self, RADIUS_LG, RADIUS_MD, RADIUS_SM};
use super::{DeviceDropdownHost, SongRequestsSubTab, TwirDesktopApp};
use crate::config::QuickActionKind;

#[derive(Clone)]
struct QueueDragPayload {
    index: usize,
    title: String,
}

struct DragGhostView {
    title: String,
}

impl Render for DragGhostView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1p5()
            .rounded(RADIUS_MD)
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::primary())
            .shadow(theme::media_shadow())
            .flex()
            .items_center()
            .gap_2()
            .child(lucide("grip-vertical", 13., theme::primary_soft_text()))
            .child(
                div()
                    .max_w(px(260.))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::ink_primary())
                    .truncate()
                    .child(self.title.clone()),
            )
    }
}

impl TwirDesktopApp {
    pub(crate) fn render_song_requests_page(
        &self,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let narrow = viewport_width < 780.0;
        let stage_width = if viewport_width < 980.0 { 296.0 } else { 344.0 };

        let right_column = self.render_right_column(cx);

        if narrow {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(self.render_narrow_stage_header(cx))
                .child(right_column)
                .child(self.render_narrow_quick_controls_bar(cx));
        }

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .overflow_hidden()
            .child(self.render_broadcast_stage_column(stage_width, cx))
            .child(right_column)
    }

    fn render_right_column(&self, cx: &mut Context<Self>) -> Div {
        let queue_count = self.queue.len();
        let fallback_count = self
            .fallback_playlist
            .as_ref()
            .map(|p| p.total as usize)
            .unwrap_or(0);

        let underline_tab = |id: &'static str,
                             label: &'static str,
                             count: Option<usize>,
                             tab: SongRequestsSubTab| {
            let active = self.sr_sub_tab == tab;
            div()
                .id(id)
                .relative()
                .h_full()
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_1p5()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active {
                    theme::ink_primary()
                } else {
                    theme::ink_muted()
                })
                .hover(move |s| {
                    if active {
                        s
                    } else {
                        s.text_color(theme::ink_secondary())
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sr_sub_tab = tab;
                    match tab {
                        SongRequestsSubTab::Settings => this.fetch_sr_settings(),
                        SongRequestsSubTab::Playlist => this.fetch_fallback_playlist(cx),
                        SongRequestsSubTab::Playback | SongRequestsSubTab::History => {}
                    }
                    cx.notify();
                }))
                .child(label)
                .children(count.filter(|&n| n > 0).map(|n| {
                    div()
                        .font_family(theme::mono_font())
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .child(n.to_string())
                }))
                .children(active.then(|| {
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.))
                        .rounded_t(px(2.))
                        .bg(theme::ink_primary())
                }))
        };

        let right_actions: Option<AnyElement> = match self.sr_sub_tab {
            SongRequestsSubTab::Playback => Some(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(icon_btn_tip(
                        "sr-refresh",
                        "refresh-cw",
                        28.,
                        14.,
                        false,
                        "Refresh queue",
                        cx.listener(|this, _, _, _| {
                            this.trigger_background_sync();
                        }),
                    ))
                    .child(action_btn_sm(
                        "sr-clear-queue",
                        BtnVariant::Secondary,
                        Some("trash"),
                        "Clear",
                        cx.listener(|this, _, _, _| {
                            this.clear_queue();
                        }),
                    ))
                    .into_any_element(),
            ),
            SongRequestsSubTab::History => Some(
                action_btn_sm(
                    "history-clear-btn",
                    BtnVariant::Secondary,
                    Some("trash"),
                    "Clear History",
                    cx.listener(|this, _, _, cx| {
                        this.clear_track_history(cx);
                    }),
                )
                .into_any_element(),
            ),
            SongRequestsSubTab::Playlist | SongRequestsSubTab::Settings => None,
        };

        let tabs_bar = div()
            .w_full()
            .h(px(46.))
            .px_4()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme::border_hairline())
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(underline_tab(
                        "sr-tab-playback",
                        "Queue",
                        Some(queue_count),
                        SongRequestsSubTab::Playback,
                    ))
                    .child(underline_tab(
                        "sr-tab-playlist",
                        "Fallback",
                        (fallback_count > 0).then_some(fallback_count),
                        SongRequestsSubTab::Playlist,
                    ))
                    .child(underline_tab(
                        "sr-tab-history",
                        "History",
                        None,
                        SongRequestsSubTab::History,
                    ))
                    .child(underline_tab(
                        "sr-tab-settings",
                        "Rules",
                        None,
                        SongRequestsSubTab::Settings,
                    )),
            )
            .children(right_actions);

        let body: AnyElement = match self.sr_sub_tab {
            SongRequestsSubTab::Playback => self.render_queue_section(cx).into_any_element(),
            SongRequestsSubTab::Playlist => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(self.render_fallback_playlist_view(cx))
                .into_any_element(),
            SongRequestsSubTab::History => self.render_track_history_view(cx).into_any_element(),
            SongRequestsSubTab::Settings => div()
                .flex_1()
                .min_h_0()
                .p_4()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(self.render_sr_settings_view(cx))
                .into_any_element(),
        };

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme::bg_canvas())
            .overflow_hidden()
            .child(tabs_bar)
            .child(body)
    }

    /// Left pinned Broadcast Stage column with adaptive cover tint, full-bleed 16:9 video,
    /// collapsible synced mini-lyrics, and customizable Quick Controls deck.
    fn render_broadcast_stage_column(&self, width_px: f32, cx: &mut Context<Self>) -> Div {
        let current = self.remote_playback.as_ref();
        let current_queue_item =
            current.and_then(|p| self.queue.iter().find(|item| item.id == p.video_id));

        let current_title = current
            .map(|p| p.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Nothing playing".to_owned());

        let requester_line = if let Some(item) = current_queue_item {
            let requester = if item.ordered_by_display_name.is_empty() {
                &item.ordered_by_name
            } else {
                &item.ordered_by_display_name
            };
            format!("Requested by {requester}")
        } else if current.is_some_and(|p| !p.video_id.is_empty()) {
            "Playing from fallback playlist".to_owned()
        } else {
            "Add a song via chat or fallback playlist".to_owned()
        };

        let video_url = current
            .map(|p| p.video_id.as_str())
            .filter(|id| !id.is_empty())
            .map(|id| format!("https://youtu.be/{id}"));

        let needs_desktop_takeover = self.lease_supported
            && self.config.local_audio_enabled
            && self
                .playback_lease
                .is_some_and(|l| l.output != PlaybackOutput::Desktop);

        let status_pill = match &self.audio_snapshot.status {
            PlaybackStatus::Loading(_) => Some(pill_badge("Buffering…", BadgeTone::Accent, true)),
            PlaybackStatus::Error(_) => Some(pill_badge("Audio error", BadgeTone::Danger, true)),
            _ => None,
        };

        let media_h = ((width_px - 28.0) * 9.0 / 16.0).round();
        let video_active = self.config.video_enabled;
        let output_device_label = self
            .config
            .audio_output_device
            .clone()
            .unwrap_or_else(|| "Out".to_owned());

        let media_frame = div()
            .relative()
            .w_full()
            .h(px(media_h))
            .flex_shrink_0()
            .rounded(RADIUS_LG)
            .bg(rgb(0x141414))
            .border_1()
            .border_color(theme::border_hairline())
            .shadow(theme::media_shadow())
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(if let Some(frame) = &self.video_frame {
                img(Arc::clone(frame))
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            } else if let Some(thumb) = &self.thumb_image {
                img(Arc::clone(thumb))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(lucide("disc-3", 28., theme::ink_muted()))
                    .child(div().text_xs().text_color(theme::ink_muted()).child("Idle"))
                    .into_any_element()
            })
            // Subtle glass corner controls (Video + Output Device)
            .child(
                div()
                    .absolute()
                    .top_2()
                    .right_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("stage-toggle-video")
                            .h(px(26.))
                            .px_2()
                            .rounded(RADIUS_SM)
                            .bg(Hsla::from(rgb(0x0e0e0e)).opacity(0.76))
                            .border_1()
                            .border_color(theme::border_control())
                            .hover(|s| s.bg(Hsla::from(rgb(0x1f1f1f)).opacity(0.92)))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if video_active {
                                theme::ink_primary()
                            } else {
                                theme::ink_muted()
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_video_enabled(!video_active, cx);
                            }))
                            .child(lucide(
                                if video_active { "video" } else { "video-off" },
                                12.,
                                if video_active {
                                    theme::ink_primary()
                                } else {
                                    theme::ink_muted()
                                },
                            ))
                            .child(if video_active { "Video" } else { "Audio" }),
                    )
                    .child(self.render_device_dropdown(
                        DeviceDropdownHost::Stage,
                        output_device_label,
                        cx,
                    )),
            );

        let track_meta = div()
            .w_full()
            .flex()
            .items_start()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink_primary())
                            .child(current_title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::ink_secondary())
                            .truncate()
                            .child(requester_line),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(video_url.map(|url| {
                        icon_btn_tip(
                            "stage-open-yt",
                            "external-link",
                            26.,
                            13.,
                            false,
                            "Open on YouTube",
                            move |_, _, cx| {
                                cx.open_url(&url);
                            },
                        )
                    }))
                    .child(icon_btn_tip(
                        "stage-copy-obs-overlay",
                        "tv",
                        26.,
                        13.,
                        self.overlay.viewer_count() > 0,
                        if self.overlay.viewer_count() > 0 {
                            "OBS Overlay connected — click to copy URL"
                        } else {
                            "Copy OBS Video Overlay URL"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.copy_overlay_url(false, cx);
                        }),
                    )),
            );

        div()
            .w(px(width_px))
            .flex_shrink_0()
            .h_full()
            .border_r_1()
            .border_color(theme::border_hairline())
            .bg(theme::stage_ambient_gradient(
                self.thumb_ambient_color,
                self.config.adaptive_stage_tint,
            ))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .id("broadcast-stage-scroll")
                    .flex_1()
                    .min_h_0()
                    .p_3p5()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3p5()
                    .child(media_frame)
                    .children(needs_desktop_takeover.then(|| {
                        action_btn_sm(
                            "take-over-desktop-output",
                            BtnVariant::Primary,
                            Some("laptop"),
                            "Take Over Desktop Audio",
                            cx.listener(|this, _, _, cx| {
                                this.claim_desktop_playback_output(cx);
                            }),
                        )
                    }))
                    .children(status_pill)
                    .child(track_meta)
                    .child(self.render_mini_lyrics_block(cx))
                    .children(self.render_external_media_card(cx)),
            )
            .child(
                div()
                    .id("broadcast-stage-quick-dock")
                    .w_full()
                    .flex_shrink_0()
                    .max_h(px(320.))
                    .px_3p5()
                    .py_3()
                    .border_t_1()
                    .border_color(theme::border_hairline())
                    .overflow_y_scroll()
                    .child(self.render_quick_controls_block(cx)),
            )
    }

    /// Collapsible 3-line synchronized lyrics block with 1-click Hide / Show persistence.
    fn render_mini_lyrics_block(&self, cx: &mut Context<Self>) -> Div {
        if !self.config.show_mini_lyrics {
            return div()
                .w_full()
                .py_2()
                .border_t_1()
                .border_b_1()
                .border_color(theme::border_hairline())
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .child(lucide("mic-vocal", 12., theme::ink_muted()))
                        .child("Lyrics hidden"),
                )
                .child(
                    div()
                        .id("mini-lyrics-show")
                        .px_2()
                        .py_0p5()
                        .rounded(RADIUS_SM)
                        .hover(|s| s.bg(theme::bg_muted()))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(theme::ink_secondary())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_show_mini_lyrics(true, cx);
                        }))
                        .child(lucide("eye", 12., theme::ink_secondary()))
                        .child("Show"),
                );
        }

        let (card_bg, card_border, card_accent) =
            theme::mini_lyrics_card_style(self.thumb_ambient_color);
        let soft_hover = Hsla::from(rgb(0xffffff)).opacity(0.08);
        let muted_line = Hsla::from(rgb(0xffffff)).opacity(0.46);
        let next_line = Hsla::from(rgb(0xffffff)).opacity(0.62);

        let (prev, active, next) = self.current_synced_lyric_triplet();
        let lyrics_body: AnyElement = if prev.is_some() || active.is_some() || next.is_some() {
            div()
                .id("mini-lyrics-body-open")
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap_1()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_lyrics_cinema(cx);
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_line)
                        .truncate()
                        .child(prev.unwrap_or_else(|| " ".to_owned())),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xffffff))
                        .truncate()
                        .child(active.unwrap_or_else(|| "♪".to_owned())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(next_line)
                        .truncate()
                        .child(next.unwrap_or_else(|| " ".to_owned())),
                )
                .into_any_element()
        } else {
            let status_msg = match self.current_lyrics_state() {
                LyricsLoadState::Loading { .. } => "Loading synced lyrics…",
                LyricsLoadState::Loaded { .. } => "Plain lyrics available — open full view",
                LyricsLoadState::NotFound { .. } => "No synced lyrics for this track",
                LyricsLoadState::Error { .. } => "Could not fetch lyrics",
                LyricsLoadState::Idle => "Start playback to see live lyrics",
            };
            div()
                .text_xs()
                .text_color(next_line)
                .child(status_msg)
                .into_any_element()
        };

        div()
            .w_full()
            .px_3()
            .py_2p5()
            .rounded(RADIUS_MD)
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().size(px(6.)).rounded_full().bg(card_accent))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(card_accent)
                                    .child("Lyrics"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id("mini-lyrics-open-full")
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(RADIUS_SM)
                                    .hover(move |s| s.bg(soft_hover))
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(Hsla::from(rgb(0xffffff)).opacity(0.72))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_lyrics_cinema(cx);
                                    }))
                                    .child("Open full"),
                            )
                            .child(icon_btn_tip(
                                "mini-lyrics-hide",
                                "eye-off",
                                22.,
                                12.,
                                false,
                                "Hide mini lyrics",
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_show_mini_lyrics(false, cx);
                                }),
                            )),
                    ),
            )
            .child(lyrics_body)
    }

    /// Customizable Quick Controls grid on the Broadcast Stage + inline editor + pop-out button.
    fn render_quick_controls_block(&self, cx: &mut Context<Self>) -> Div {
        let snap = self.build_quick_actions_snapshot();
        let popup_open = self.quick_actions_popup_window.is_some();
        let customizing = self.quick_actions_customize_open;

        let header = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::ink_muted())
                    .child("Quick controls"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(icon_btn_tip(
                        "stage-customize-qa",
                        if customizing {
                            "check"
                        } else {
                            "sliders-horizontal"
                        },
                        24.,
                        12.,
                        customizing,
                        if customizing {
                            "Done customizing"
                        } else {
                            "Customize quick controls"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.quick_actions_customize_open = !this.quick_actions_customize_open;
                            cx.notify();
                        }),
                    ))
                    .child(icon_btn_tip(
                        "stage-popout-qa",
                        "external-link",
                        24.,
                        12.,
                        popup_open,
                        if popup_open {
                            "Close Quick Actions popup"
                        } else {
                            "Pop out adaptive Quick Actions window"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.toggle_quick_actions_popup(cx);
                        }),
                    )),
            );

        let visible_actions = self.config.visible_stage_quick_actions();
        let hidden_count = snap.actions.len().saturating_sub(visible_actions.len());

        let content: AnyElement = if customizing {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.render_quick_actions_limit_row("stage-qa-limit", cx))
                .child(self.render_quick_actions_customizer("stage-qa", cx))
                .into_any_element()
        } else if visible_actions.is_empty() {
            div()
                .p_3()
                .rounded(RADIUS_MD)
                .bg(theme::bg_card())
                .border_1()
                .border_color(theme::border_hairline())
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .text_xs()
                .text_color(theme::ink_muted())
                .child("No quick controls selected")
                .child(action_btn_sm(
                    "stage-qa-pick-btn",
                    BtnVariant::Secondary,
                    None,
                    "Customize",
                    cx.listener(|this, _, _, cx| {
                        this.quick_actions_customize_open = true;
                        cx.notify();
                    }),
                ))
                .into_any_element()
        } else {
            let mut rows = div().w_full().flex().flex_col().gap_2();
            for (r_idx, pair) in visible_actions.chunks(2).enumerate() {
                let mut row = div().w_full().flex().items_stretch().gap_2();
                for (c_idx, &action) in pair.iter().enumerate() {
                    row = row.child(render_quick_action_tile(
                        ("stage-qa-tile", r_idx * 4 + c_idx),
                        action,
                        &snap,
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.trigger_quick_action(action, cx);
                        }),
                    ));
                }
                if pair.len() == 1 {
                    row = row.child(div().flex_1().min_w_0());
                }
                rows = rows.child(row);
            }
            if hidden_count > 0 {
                rows = rows.child(
                    div()
                        .id("stage-qa-show-all-hint")
                        .pt_0p5()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme::ink_secondary()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_quick_actions_visible_count(None, cx);
                        }))
                        .child(format!("+{hidden_count} more enabled"))
                        .child("Show all"),
                );
            }
            rows.into_any_element()
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(header)
            .child(content)
    }

    /// Compact control allowing the user to pick how many quick actions appear inline (`1..N` or `All`).
    pub(crate) fn render_quick_actions_limit_row(
        &self,
        id_prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let current = self.config.quick_actions_visible_count;
        let is_all = current.is_none();
        let display_num = current.unwrap_or(self.config.quick_actions.len().max(1));

        div()
            .w_full()
            .px_2p5()
            .py_1p5()
            .rounded(RADIUS_SM)
            .bg(theme::bg_card())
            .border_1()
            .border_color(theme::border_hairline())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::ink_secondary())
                    .child("Visible on screen"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(icon_btn_tip(
                        (id_prefix, 0usize),
                        "minus",
                        22.,
                        11.,
                        false,
                        "Show fewer",
                        cx.listener(move |this, _, _, cx| {
                            let next = display_num.saturating_sub(1).max(1);
                            this.set_quick_actions_visible_count(Some(next), cx);
                        }),
                    ))
                    .child(
                        div()
                            .min_w(px(28.))
                            .text_center()
                            .font_family(theme::mono_font())
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::ink_primary())
                            .child(if is_all {
                                "All".to_owned()
                            } else {
                                display_num.to_string()
                            }),
                    )
                    .child(icon_btn_tip(
                        (id_prefix, 1usize),
                        "plus",
                        22.,
                        11.,
                        false,
                        "Show more",
                        cx.listener(move |this, _, _, cx| {
                            let next = display_num.saturating_add(1);
                            this.set_quick_actions_visible_count(Some(next), cx);
                        }),
                    ))
                    .child(
                        div()
                            .id((id_prefix, 2usize))
                            .ml_1()
                            .px_2()
                            .py_0p5()
                            .rounded(RADIUS_SM)
                            .bg(if is_all {
                                theme::bg_elevated()
                            } else {
                                theme::bg_muted()
                            })
                            .border_1()
                            .border_color(if is_all {
                                theme::border_control()
                            } else {
                                theme::border_hairline()
                            })
                            .cursor_pointer()
                            .text_xs()
                            .text_color(if is_all {
                                theme::ink_primary()
                            } else {
                                theme::ink_secondary()
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if is_all {
                                    this.set_quick_actions_visible_count(Some(4), cx);
                                } else {
                                    this.set_quick_actions_visible_count(None, cx);
                                }
                            }))
                            .child("All"),
                    ),
            )
    }

    /// Reusable quick-action toggle & reorder list used in both Stage customizer and Settings modal.
    pub(crate) fn render_quick_actions_customizer(
        &self,
        id_prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = &self.config.quick_actions;
        let mut list = div().w_full().flex().flex_col().gap_1();

        for (idx, &action) in QuickActionKind::ALL.iter().enumerate() {
            let pos = enabled.iter().position(|&a| a == action);
            let is_on = pos.is_some();
            let can_up = pos.is_some_and(|p| p > 0);
            let can_down = pos.is_some_and(|p| p + 1 < enabled.len());

            list = list.child(
                div()
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .rounded(RADIUS_SM)
                    .bg(if is_on {
                        theme::bg_muted()
                    } else {
                        theme::bg_card()
                    })
                    .border_1()
                    .border_color(if is_on {
                        theme::border_control()
                    } else {
                        theme::border_hairline()
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .id((id_prefix, idx * 4))
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_quick_action(action, cx);
                            }))
                            .child(lucide(
                                action.icon(),
                                13.,
                                if is_on {
                                    theme::ink_primary()
                                } else {
                                    theme::ink_muted()
                                },
                            ))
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
                                            .text_color(if is_on {
                                                theme::ink_primary()
                                            } else {
                                                theme::ink_secondary()
                                            })
                                            .truncate()
                                            .child(action.label()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::ink_muted())
                                            .truncate()
                                            .child(action.description()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(can_up.then(|| {
                                icon_btn_tip(
                                    (id_prefix, idx * 4 + 1),
                                    "chevron-up",
                                    20.,
                                    11.,
                                    false,
                                    "Move up",
                                    cx.listener(move |this, _, _, cx| {
                                        this.move_quick_action(action, -1, cx);
                                    }),
                                )
                            }))
                            .children(can_down.then(|| {
                                icon_btn_tip(
                                    (id_prefix, idx * 4 + 2),
                                    "chevron-down",
                                    20.,
                                    11.,
                                    false,
                                    "Move down",
                                    cx.listener(move |this, _, _, cx| {
                                        this.move_quick_action(action, 1, cx);
                                    }),
                                )
                            }))
                            .child(icon_btn_tip(
                                (id_prefix, idx * 4 + 3),
                                if is_on { "check" } else { "plus" },
                                22.,
                                12.,
                                is_on,
                                if is_on {
                                    "Remove from Quick Controls"
                                } else {
                                    "Add to Quick Controls"
                                },
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_quick_action(action, cx);
                                }),
                            )),
                    ),
            );
        }

        list
    }

    /// Compact stacked stage header rendered when window width < 780px.
    fn render_narrow_stage_header(&self, cx: &mut Context<Self>) -> Div {
        let current = self.remote_playback.as_ref();
        let current_title = current
            .map(|p| p.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Nothing playing".to_owned());
        let requester = current
            .and_then(|p| self.queue.iter().find(|item| item.id == p.video_id))
            .map(|item| {
                if item.ordered_by_display_name.is_empty() {
                    item.ordered_by_name.clone()
                } else {
                    item.ordered_by_display_name.clone()
                }
            })
            .unwrap_or_else(|| "Twir Song Requests".to_owned());

        let (_, active_lyric, _) = self.current_synced_lyric_triplet();
        let show_lyrics = self.config.show_mini_lyrics;

        let thumb: AnyElement = if let Some(frame) = &self.video_frame {
            img(Arc::clone(frame))
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else if let Some(img_art) = &self.thumb_image {
            img(Arc::clone(img_art))
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else {
            lucide("disc-3", 20., theme::ink_muted()).into_any_element()
        };

        div()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .py_2p5()
            .border_b_1()
            .border_color(theme::border_hairline())
            .bg(theme::stage_ambient_gradient(
                self.thumb_ambient_color,
                self.config.adaptive_stage_tint,
            ))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .w(px(96.))
                    .h(px(54.))
                    .flex_shrink_0()
                    .rounded(RADIUS_MD)
                    .bg(rgb(0x141414))
                    .border_1()
                    .border_color(theme::border_hairline())
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(thumb),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink_primary())
                            .truncate()
                            .child(current_title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .truncate()
                            .child(requester),
                    )
                    .children((show_lyrics && active_lyric.is_some()).then(|| {
                        div()
                            .text_xs()
                            .text_color(theme::ink_secondary())
                            .truncate()
                            .child(active_lyric.unwrap_or_default())
                    })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(icon_btn_tip(
                        "narrow-toggle-lyrics",
                        if show_lyrics { "eye-off" } else { "eye" },
                        26.,
                        13.,
                        false,
                        if show_lyrics {
                            "Hide mini lyrics"
                        } else {
                            "Show mini lyrics"
                        },
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_show_mini_lyrics(!show_lyrics, cx);
                        }),
                    ))
                    .child(icon_btn_tip(
                        "narrow-popout-qa",
                        "external-link",
                        26.,
                        13.,
                        self.quick_actions_popup_window.is_some(),
                        "Pop out Quick Actions",
                        cx.listener(|this, _, _, cx| {
                            this.toggle_quick_actions_popup(cx);
                        }),
                    )),
            )
    }

    /// Bottom-docked compact quick controls bar for narrow windows (`< 780px`).
    fn render_narrow_quick_controls_bar(&self, cx: &mut Context<Self>) -> Div {
        let visible = self.config.visible_stage_quick_actions();
        let mut container = div()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(theme::border_hairline())
            .bg(theme::bg_canvas())
            .flex()
            .flex_col()
            .gap_1p5();

        for (r_idx, chunk) in visible.chunks(2).enumerate() {
            let mut row = div().w_full().flex().items_center().gap_1p5();
            for (c_idx, &action) in chunk.iter().enumerate() {
                row = row.child(
                    div()
                        .id(("narrow-qa", r_idx * 4 + c_idx))
                        .flex_1()
                        .min_w_0()
                        .px_2p5()
                        .py_1()
                        .rounded(RADIUS_SM)
                        .bg(theme::bg_card())
                        .border_1()
                        .border_color(theme::border_hairline())
                        .hover(|s| {
                            s.bg(theme::bg_muted())
                                .border_color(theme::border_control())
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme::ink_secondary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.trigger_quick_action(action, cx);
                        }))
                        .child(lucide(action.icon(), 12., theme::ink_muted()))
                        .child(div().truncate().child(action.label())),
                );
            }
            if chunk.len() == 1 {
                row = row.child(div().flex_1().min_w_0());
            }
            container = container.child(row);
        }
        container
    }

    /// Compact live card for an external OS media player (Spotify, Yandex Music, browser, etc.)
    /// when it is actively playing or auto-paused by Twir Song Requests.
    fn render_external_media_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.config.needs_system_media_listener() {
            return None;
        }
        let track = self.system_media_track.as_ref()?;
        if !track.is_playing && !track.paused_by_twir {
            return None;
        }

        let track_line = if track.artist.trim().is_empty() {
            track.title.clone()
        } else {
            format!("{} — {}", track.artist, track.title)
        };
        let status_label = if track.is_playing {
            "Playing"
        } else {
            "Paused by Twir"
        };
        let dot_color = if track.is_playing {
            theme::status_success_text()
        } else {
            theme::primary_soft_text()
        };
        let border_color = if track.paused_by_twir {
            theme::primary().opacity(0.28)
        } else {
            theme::border_hairline()
        };
        let time_label = match (track.position_secs, track.duration_secs) {
            (Some(pos), Some(dur)) if dur > 0 => Some(format!(
                "{} / {}",
                format_secs(pos as i64),
                format_secs(dur as i64)
            )),
            _ => None,
        };
        let progress_ratio = match (track.position_secs, track.duration_secs) {
            (Some(pos), Some(dur)) if dur > 0 => Some((pos as f32 / dur as f32).clamp(0.0, 1.0)),
            _ => None,
        };

        let player_id = track.player_id.clone();
        let currently_playing = track.is_playing;
        let toggle_tip = if currently_playing {
            format!("Pause {}", track.source_app)
        } else {
            format!("Resume {}", track.source_app)
        };
        let toggle_icon = if currently_playing { "pause" } else { "play" };

        Some(
            div()
                .w_full()
                .rounded(RADIUS_MD)
                .bg(theme::bg_card())
                .border_1()
                .border_color(border_color)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .px_3()
                        .py_2()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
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
                                                .size(px(6.))
                                                .rounded_full()
                                                .flex_shrink_0()
                                                .bg(dot_color),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme::ink_secondary())
                                                .truncate()
                                                .child(track.source_app.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(if track.paused_by_twir {
                                                    theme::primary_soft_text()
                                                } else {
                                                    theme::ink_muted()
                                                })
                                                .flex_shrink_0()
                                                .child(format!("· {status_label}")),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::ink_primary())
                                        .truncate()
                                        .child(track_line),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .children(time_label.map(|t| {
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme::ink_muted())
                                        .child(t)
                                }))
                                .child(icon_btn_tip(
                                    "stage-ext-media-toggle",
                                    toggle_icon,
                                    24.,
                                    12.,
                                    track.paused_by_twir,
                                    toggle_tip,
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_external_media_player(
                                            player_id.clone(),
                                            currently_playing,
                                            cx,
                                        );
                                    }),
                                )),
                        ),
                )
                .children(progress_ratio.map(|ratio| {
                    div().w_full().h(px(2.)).bg(theme::bg_muted()).child(
                        div().h_full().w(relative(ratio)).bg(if currently_playing {
                            theme::status_success_text().opacity(0.85)
                        } else {
                            theme::primary().opacity(0.75)
                        }),
                    )
                })),
        )
    }

    pub(crate) fn render_device_dropdown(
        &self,
        host: DeviceDropdownHost,
        output_device_label: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.open_device_dropdown == Some(host);
        let selected = self.config.audio_output_device.as_deref();
        let (trigger_id, scroll_id, default_id, item_prefix, refresh_id) = match host {
            DeviceDropdownHost::Stage => (
                "stage-device-dropdown",
                "stage-audio-device-menu-scroll",
                "stage-audio-dev-default",
                "stage-audio-dev-item",
                "stage-dropdown-refresh-devices",
            ),
            DeviceDropdownHost::SettingsModal => (
                "settings-device-dropdown",
                "settings-audio-device-menu-scroll",
                "settings-audio-dev-default",
                "settings-audio-dev-item",
                "settings-dropdown-refresh-devices",
            ),
        };

        let dropdown_menu = open.then(|| {
            let mut items = div()
                .id(scroll_id)
                .max_h(px(260.))
                .flex()
                .flex_col()
                .p_1()
                .gap_0p5()
                .overflow_y_scroll();

            let is_default = selected.is_none();
            items = items.child(
                div()
                    .id(default_id)
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .bg(if is_default {
                        theme::bg_muted()
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(move |s| {
                        if is_default {
                            s
                        } else {
                            s.bg(theme::bg_muted())
                        }
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.select_output_device(None, cx);
                    }))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if is_default {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(theme::ink_primary())
                            .truncate()
                            .child("System Default"),
                    )
                    .children(is_default.then(|| lucide("check", 13., theme::primary()))),
            );

            for (idx, dev_name) in self.output_devices.iter().enumerate() {
                let active = selected == Some(dev_name.as_str());
                let chosen = dev_name.clone();
                items = items.child(
                    div()
                        .id((item_prefix, idx))
                        .w_full()
                        .px_2p5()
                        .py_1p5()
                        .rounded(RADIUS_SM)
                        .cursor_pointer()
                        .bg(if active {
                            theme::bg_muted()
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .hover(move |s| if active { s } else { s.bg(theme::bg_muted()) })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_output_device(Some(chosen.clone()), cx);
                        }))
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
                                .text_color(theme::ink_primary())
                                .truncate()
                                .child(dev_name.clone()),
                        )
                        .children(active.then(|| lucide("check", 13., theme::primary()))),
                );
            }

            deferred(
                anchored().snap_to_window_with_margin(px(12.)).child(
                    div()
                        .mt_1()
                        .w(px(288.))
                        .rounded(RADIUS_MD)
                        .bg(theme::bg_elevated())
                        .border_1()
                        .border_color(theme::border_popover())
                        .shadow(theme::media_shadow())
                        .flex()
                        .flex_col()
                        .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                            if this.open_device_dropdown == Some(host) {
                                this.open_device_dropdown = None;
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(theme::border_popover())
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::ink_secondary())
                                        .child("Audio Output Device"),
                                )
                                .child(icon_btn(
                                    refresh_id,
                                    "refresh-cw",
                                    24.,
                                    12.,
                                    false,
                                    cx.listener(|this, _, _, cx| {
                                        this.refresh_output_devices(cx);
                                    }),
                                )),
                        )
                        .child(items),
                ),
            )
            .with_priority(2)
        });

        div()
            .relative()
            .child(
                div()
                    .id(trigger_id)
                    .h(px(26.))
                    .max_w(px(140.))
                    .px_2()
                    .rounded(RADIUS_SM)
                    .bg(if open {
                        theme::bg_elevated()
                    } else {
                        Hsla::from(rgb(0x0e0e0e)).opacity(0.76)
                    })
                    .border_1()
                    .border_color(theme::border_control())
                    .cursor_pointer()
                    .hover(|s| s.bg(Hsla::from(rgb(0x1f1f1f)).opacity(0.92)))
                    .flex()
                    .items_center()
                    .gap_1()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_device_dropdown(host, cx);
                    }))
                    .child(lucide("headphones", 12., theme::ink_secondary()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::ink_primary())
                            .truncate()
                            .child(output_device_label),
                    )
                    .child(lucide("chevron-down", 12., theme::ink_muted())),
            )
            .children(dropdown_menu)
    }

    fn render_queue_section(&self, cx: &mut Context<Self>) -> Div {
        let total_secs: i64 = self.queue.iter().map(|q| q.duration_seconds.max(0)).sum();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.render_queue_list(cx))
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(theme::border_hairline())
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(theme::ink_muted())
                    .child(format!(
                        "{} track{} · {}",
                        self.queue.len(),
                        if self.queue.len() == 1 { "" } else { "s" },
                        format_secs(total_secs)
                    ))
                    .child("Drag rows to reorder"),
            )
    }

    fn render_queue_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let active_vid = self.remote_playback.as_ref().map(|p| p.video_id.as_str());

        if self.queue.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .child(beta_empty_state(
                    "list-music",
                    "Queue is empty",
                    "Songs requested in chat will appear here.",
                ))
                .into_any_element();
        }

        let mut list = div()
            .id("sr-queue-scroll")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll();

        let count = self.queue.len();
        for (idx, item) in self.queue.iter().enumerate() {
            let is_current = active_vid == Some(item.id.as_str());
            let is_last = idx + 1 == count;
            list = list.child(self.render_queue_row(idx, item, is_current, is_last, cx));
        }
        list.into_any_element()
    }

    fn render_queue_row(
        &self,
        idx: usize,
        item: &QueueItem,
        is_current: bool,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let play_id = item.id.clone();
        let delete_id = item.id.clone();
        let drag_payload = QueueDragPayload {
            index: idx,
            title: item.title.clone(),
        };
        let requester = if item.ordered_by_display_name.is_empty() {
            &item.ordered_by_name
        } else {
            &item.ordered_by_display_name
        };

        let mut row = div()
            .id(("queue-row", idx))
            .w_full()
            .flex_shrink_0()
            .px_4()
            .py_3()
            .bg(if is_current {
                theme::bg_active_row()
            } else {
                gpui_kit::transparent_black()
            })
            .hover(move |s| {
                if is_current {
                    s
                } else {
                    s.bg(theme::bg_hover())
                }
            })
            .flex()
            .items_center()
            .justify_between()
            .gap_2p5()
            .on_drag(drag_payload, |payload, _offset, _window, cx| {
                let title = payload.title.clone();
                cx.new(|_| DragGhostView { title })
            })
            .drag_over::<QueueDragPayload>(|style, _payload, _window, _cx| {
                style.border_t_2().border_color(theme::primary())
            })
            .on_drop::<QueueDragPayload>(cx.listener(
                move |this, payload: &QueueDragPayload, _window, cx| {
                    this.reorder_queue_item(payload.index, idx, cx);
                },
            ));

        if !is_last {
            row = row.border_b_1().border_color(theme::border_hairline());
        }

        row
            // Drag handle + position index or live playing indicator
            .child(
                div()
                    .cursor_grab()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(lucide("grip-vertical", 13., theme::ink_muted()))
                    .child(
                        div()
                            .w(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if is_current {
                                lucide("volume-2", 14., theme::primary_soft_text())
                                    .into_any_element()
                            } else {
                                div()
                                    .font_family(theme::mono_font())
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child(format!("{}", idx + 1))
                                    .into_any_element()
                            }),
                    ),
            )
            // Track title + requester
            .child(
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
                            .truncate()
                            .child(item.title.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .truncate()
                            .child(format!("Added by {requester}")),
                    ),
            )
            // Tabular duration + icon-only Play & Remove actions
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .font_family(theme::mono_font())
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .mr_1()
                            .child(if is_current {
                                format!("Now playing · {}", format_secs(item.duration_seconds))
                            } else {
                                format_secs(item.duration_seconds)
                            }),
                    )
                    .child(icon_btn(
                        ("play-row", idx),
                        "play",
                        28.,
                        14.,
                        is_current,
                        cx.listener(move |this, _, _, _| {
                            this.play_video(play_id.clone());
                        }),
                    ))
                    .child(icon_btn(
                        ("del-row", idx),
                        "trash",
                        28.,
                        14.,
                        false,
                        cx.listener(move |this, _, _, _| {
                            this.delete_queue_item(delete_id.clone());
                        }),
                    )),
            )
    }

    /// Persistent bottom playback dock aligned with Dashboard Beta surfaces & spacing (`h-[72px] px-6`).
    pub(crate) fn render_player_dock(&self, viewport_width: f32, cx: &mut Context<Self>) -> Div {
        let current = self.remote_playback.as_ref();
        let current_queue_item =
            current.and_then(|p| self.queue.iter().find(|item| item.id == p.video_id));

        let title = current
            .map(|p| p.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Nothing playing".to_owned());

        let requester = if let Some(item) = current_queue_item {
            if item.ordered_by_display_name.is_empty() {
                item.ordered_by_name.clone()
            } else {
                item.ordered_by_display_name.clone()
            }
        } else if current.is_some() {
            "Fallback playlist".to_owned()
        } else {
            "Ready for requests".to_owned()
        };

        let is_playing = current.is_some_and(|p| p.is_playing);
        let play_pause_video = current
            .map(|p| p.video_id.clone())
            .filter(|id| !id.is_empty())
            .or_else(|| self.queue.first().map(|q| q.id.clone()));

        let duration_secs = self.current_track_duration_secs();
        let live_position_secs = self.live_playback_position_secs();
        let display_position_secs = match self.seek_dragging_ratio {
            Some(ratio) if duration_secs > 0 => f64::from(ratio) * (duration_secs as f64),
            _ => live_position_secs,
        };

        let ultra_compact = viewport_width < 640.0;
        let compact = viewport_width < 760.0;
        let medium = !compact && viewport_width < 980.0;

        let dock_px = if ultra_compact {
            px(10.)
        } else if compact {
            px(12.)
        } else if medium {
            px(16.)
        } else {
            px(24.)
        };
        let dock_gap = if compact {
            px(8.)
        } else if medium {
            px(12.)
        } else {
            px(16.)
        };
        let track_width = if compact {
            px(136.)
        } else if medium {
            px(168.)
        } else {
            px(220.)
        };
        let thumb_size = if compact { px(34.) } else { px(40.) };
        let time_min_w = if compact { px(32.) } else { px(42.) };
        let volume_slider_w = if ultra_compact {
            px(64.)
        } else if compact {
            px(62.)
        } else if medium {
            px(72.)
        } else {
            px(84.)
        };
        let right_btn_size = if compact { 26. } else { 28. };
        let right_gap = if compact { px(4.) } else { px(6.) };

        let vol_icon = if self.config.volume == 0 {
            "volume-x"
        } else if self.config.volume < 45 {
            "volume-1"
        } else {
            "volume-2"
        };

        let thumb_el: AnyElement = if let Some(thumb) = &self.thumb_image {
            img(Arc::clone(thumb))
                .size(thumb_size)
                .flex_shrink_0()
                .rounded(RADIUS_MD)
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else {
            div()
                .size(thumb_size)
                .flex_shrink_0()
                .rounded(RADIUS_MD)
                .bg(theme::bg_muted())
                .flex()
                .items_center()
                .justify_center()
                .child(lucide("music", 16., theme::ink_muted()))
                .into_any_element()
        };

        let local_on = self.config.local_audio_enabled;
        let play_tip: SharedString = if is_playing { "Pause" } else { "Play" }.into();
        let lyrics_tip = if self.lyrics_cinema_open {
            "Exit Lyrics Cinema Mode"
        } else {
            "Lyrics Cinema Mode"
        };
        let queue_tip = if self.lyrics_cinema_open {
            if self.lyrics_queue_open {
                "Hide Queue"
            } else {
                "Show Queue"
            }
        } else {
            "Open Queue"
        };
        let desktop_audio_tip = if local_on {
            "Desktop Audio: On — click to mute local playback"
        } else {
            "Desktop Audio: Off — click to play audio in Twir Desktop"
        };
        let mute_tip = if self.config.volume == 0 {
            "Unmute"
        } else {
            "Mute"
        };

        div()
            .w_full()
            .h(px(76.))
            .flex_shrink_0()
            .px(dock_px)
            .bg(theme::bg_dock())
            .border_t_1()
            .border_color(theme::border_hairline())
            .flex()
            .items_center()
            .justify_between()
            .gap(dock_gap)
            .overflow_hidden()
            // Left: mini artwork + track title (hidden on ultra-narrow windows to keep seek + volume unclipped)
            .children((!ultra_compact).then(|| {
                div()
                    .w(track_width)
                    .min_w(px(110.))
                    .flex_shrink(1.0)
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(thumb_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::ink_primary())
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .truncate()
                                    .child(requester),
                            ),
                    )
            }))
            // Center: transport buttons + timeline scrubber
            .child(
                div()
                    .flex_1()
                    .min_w(px(130.))
                    .max_w(px(480.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("dock-play-pause")
                                    .size(px(30.))
                                    .rounded_full()
                                    .bg(theme::ink_primary())
                                    .hover(|s| s.opacity(0.88))
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(play_tip.clone()).build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        if is_playing {
                                            this.pause_playback();
                                        } else if let Some(vid) = play_pause_video.clone() {
                                            this.play_video(vid);
                                        }
                                    }))
                                    .child(
                                        div().ml(if is_playing { px(0.) } else { px(1.5) }).child(
                                            lucide(
                                                if is_playing { "pause" } else { "play" },
                                                14.,
                                                theme::bg_canvas(),
                                            ),
                                        ),
                                    ),
                            )
                            .child(icon_btn_tip(
                                "dock-skip",
                                "skip-forward",
                                28.,
                                15.,
                                false,
                                "Skip track",
                                cx.listener(|this, _, _, _| {
                                    this.skip_track();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .min_w(time_min_w)
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_right()
                                    .font_family(theme::mono_font())
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child(format_secs(display_position_secs as i64)),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Slider::new(&self.seek_slider)
                                        .disabled(current.is_none() || duration_secs <= 0),
                                ),
                            )
                            .child(
                                div()
                                    .min_w(time_min_w)
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .font_family(theme::mono_font())
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child(if duration_secs > 0 {
                                        format_secs(duration_secs)
                                    } else {
                                        "--:--".to_owned()
                                    }),
                            ),
                    ),
            )
            // Right: Lyrics Cinema toggle + Queue drawer + Desktop audio + Mute + Volume slider
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(right_gap)
                    .children((!ultra_compact).then(|| {
                        icon_btn_tip(
                            "dock-mini-player",
                            "picture-in-picture-2",
                            right_btn_size,
                            14.,
                            self.mini_player_window.is_some(),
                            if self.mini_player_window.is_some() {
                                "Close Mini-Player"
                            } else {
                                "Open Always-on-Top Mini-Player"
                            },
                            cx.listener(|this, _, _, cx| {
                                this.toggle_mini_player(cx);
                            }),
                        )
                    }))
                    .child(icon_btn_tip(
                        "dock-lyrics-cinema",
                        "mic-vocal",
                        right_btn_size,
                        14.,
                        self.lyrics_cinema_open,
                        lyrics_tip,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_lyrics_cinema(cx);
                        }),
                    ))
                    .children((!ultra_compact).then(|| {
                        icon_btn_tip(
                            "dock-queue-drawer",
                            "list-music",
                            right_btn_size,
                            14.,
                            self.lyrics_cinema_open && self.lyrics_queue_open,
                            queue_tip,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_cinema_queue(cx);
                            }),
                        )
                    }))
                    .children((!ultra_compact).then(|| {
                        icon_btn_tip(
                            "dock-local-audio",
                            "laptop",
                            right_btn_size,
                            14.,
                            local_on,
                            desktop_audio_tip,
                            cx.listener(move |this, _, _, cx| {
                                this.toggle_local_audio(!local_on, cx);
                            }),
                        )
                    }))
                    .child(icon_btn_tip(
                        "dock-mute",
                        vol_icon,
                        right_btn_size,
                        14.,
                        false,
                        mute_tip,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_mute(cx);
                        }),
                    ))
                    .child(
                        div()
                            .w(volume_slider_w)
                            .flex_shrink_0()
                            .child(Slider::new(&self.volume_slider)),
                    )
                    .child(
                        div()
                            .min_w(px(32.))
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_right()
                            .font_family(theme::mono_font())
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .child(format!("{}%", self.config.volume)),
                    ),
            )
    }
    fn render_track_history_view(&self, cx: &mut Context<Self>) -> Div {
        let entries = self.history.entries();
        let count = entries.len();

        let body: AnyElement = if entries.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .child(beta_empty_state(
                    "clock",
                    "No track history yet",
                    "Tracks played via Song Requests or fallback playlist will appear here with 1-click replay, save, and ban actions.",
                ))
                .into_any_element()
        } else {
            let mut list = div()
                .id("sr-history-scroll")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_y_scroll();

            for (idx, entry) in entries.iter().enumerate() {
                let is_last = idx + 1 == count;
                let play_vid = entry.video_id.clone();
                let add_vid = entry.video_id.clone();
                let add_title = entry.title.clone();
                let ban_vid = entry.video_id.clone();
                let ban_title = entry.title.clone();
                let time_str = entry
                    .played_at
                    .with_timezone(&chrono::Local)
                    .format("%H:%M")
                    .to_string();

                let mut row = div()
                    .w_full()
                    .flex_shrink_0()
                    .px_4()
                    .py_3()
                    .hover(|s| s.bg(theme::bg_hover()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3();

                if !is_last {
                    row = row.border_b_1().border_color(theme::border_hairline());
                }

                row = row
                    .child(
                        div()
                            .w(px(40.))
                            .flex_shrink_0()
                            .font_family(theme::mono_font())
                            .text_xs()
                            .text_color(theme::ink_muted())
                            .child(time_str),
                    )
                    .child(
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
                                    .truncate()
                                    .child(entry.title.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .truncate()
                                    .child(format!(
                                        "{} · youtu.be/{}",
                                        entry.requester, entry.video_id
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .children((entry.duration_seconds > 0).then(|| {
                                div()
                                    .font_family(theme::mono_font())
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .mr_1()
                                    .child(format_secs(entry.duration_seconds))
                            }))
                            .child(icon_btn_tip(
                                ("history-play", idx),
                                "play",
                                28.,
                                14.,
                                false,
                                "Play again",
                                cx.listener(move |this, _, _, _| {
                                    this.play_video(play_vid.clone());
                                }),
                            ))
                            .child(icon_btn_tip(
                                ("history-add-pl", idx),
                                "plus",
                                28.,
                                14.,
                                false,
                                "Add to fallback playlist",
                                cx.listener(move |this, _, _, cx| {
                                    this.add_history_track_to_playlist(
                                        add_vid.clone(),
                                        add_title.clone(),
                                        cx,
                                    );
                                }),
                            ))
                            .child(icon_btn_tip(
                                ("history-ban", idx),
                                "ban",
                                28.,
                                14.,
                                false,
                                "Ban track (deny list)",
                                cx.listener(move |this, _, _, cx| {
                                    this.ban_history_track(ban_vid.clone(), ban_title.clone(), cx);
                                }),
                            )),
                    );

                list = list.child(row);
            }
            list.into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(body)
    }
}

fn format_secs(secs: i64) -> String {
    let s = secs.max(0);
    let mins = s / 60;
    let rem = s % 60;
    format!("{mins}:{rem:02}")
}
