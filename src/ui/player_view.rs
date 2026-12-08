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
    pill_badge, toggle_switch,
};
use super::theme::{self, RADIUS_LG, RADIUS_MD, RADIUS_SM};
use super::{SongRequestsSubTab, TwirDesktopApp};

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
    pub(crate) fn render_song_requests_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let underline_tab = |id: &'static str, label: &'static str, tab: SongRequestsSubTab| {
            let active = self.sr_sub_tab == tab;
            div()
                .id(id)
                .relative()
                .h_full()
                .cursor_pointer()
                .flex()
                .items_center()
                .text_xs()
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

        let tabs_bar = div()
            .h(px(36.))
            .flex()
            .items_center()
            .gap_5()
            .child(underline_tab(
                "sr-tab-playback",
                "Playback",
                SongRequestsSubTab::Playback,
            ))
            .child(underline_tab(
                "sr-tab-playlist",
                "Playlist",
                SongRequestsSubTab::Playlist,
            ))
            .child(underline_tab(
                "sr-tab-history",
                "History",
                SongRequestsSubTab::History,
            ))
            .child(underline_tab(
                "sr-tab-settings",
                "Settings",
                SongRequestsSubTab::Settings,
            ))
            .into_any_element();

        let header = self.render_page_header_with_tabs(
            "Song Requests",
            "Requests play on the selected platform — YouTube player or your connected Spotify device.",
            None,
            Some(tabs_bar),
        );

        let body: AnyElement = match self.sr_sub_tab {
            SongRequestsSubTab::Playback => self.render_playback_workspace(cx).into_any_element(),
            SongRequestsSubTab::Playlist => self.render_fallback_playlist_view(cx),
            SongRequestsSubTab::History => self.render_track_history_view(cx).into_any_element(),
            SongRequestsSubTab::Settings => self.render_sr_settings_view(cx),
        };

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px_6()
                    .pt_5()
                    .pb_6()
                    .overflow_hidden()
                    .children(self.render_banner())
                    .child(body),
            )
    }

    fn render_playback_workspace(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_4()
            .overflow_hidden()
            .child(self.render_now_playing_stage(cx))
            .child(self.render_queue_section(cx))
    }

    /// Clean Dashboard Beta Now Playing card with 16:9 media preview, live lease status,
    /// uniform `h-7` borderless controls, audio output dropdown, and OBS overlay shortcut.
    fn render_now_playing_stage(&self, cx: &mut Context<Self>) -> Div {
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
            "Add a song via chat or fallback playlist to start playback.".to_owned()
        };

        let video_url_badge = current
            .map(|p| p.video_id.as_str())
            .filter(|id| !id.is_empty())
            .map(|id| format!("youtu.be/{id}"));

        let (status_label, status_tone) = match &self.audio_snapshot.status {
            PlaybackStatus::Playing => ("Playing", BadgeTone::Success),
            PlaybackStatus::Loading(_) => ("Buffering...", BadgeTone::Accent),
            PlaybackStatus::Paused => ("Paused", BadgeTone::Warning),
            PlaybackStatus::Error(_) => ("Audio error", BadgeTone::Danger),
            PlaybackStatus::Idle => {
                if current.is_some_and(|p| p.is_playing) {
                    ("Remote playing", BadgeTone::Neutral)
                } else {
                    ("Idle", BadgeTone::Neutral)
                }
            }
        };

        let needs_desktop_takeover = self.lease_supported
            && self.config.local_audio_enabled
            && self
                .playback_lease
                .is_some_and(|l| l.output != PlaybackOutput::Desktop);

        let lease_badge = self.playback_lease_hint().map(|(label, _)| {
            let tone = match self.playback_lease {
                Some(l) if l.output == PlaybackOutput::Desktop && l.granted => BadgeTone::Success,
                Some(_) if self.config.local_audio_enabled => BadgeTone::Warning,
                _ => BadgeTone::Neutral,
            };
            pill_badge(label, tone, true)
        });

        let show_media_box = self.video_frame.is_some()
            || self.thumb_image.is_some()
            || current.is_some_and(|p| !p.video_id.is_empty());

        let media_frame = div()
            .w(px(224.))
            .h(px(126.))
            .flex_shrink_0()
            .rounded(RADIUS_MD)
            .bg(rgb(0x000000))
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
                lucide("disc-3", 24., theme::ink_muted()).into_any_element()
            });

        let video_active = self.config.video_enabled && self.audio_snapshot.ffmpeg_path.is_some();
        let output_device_label = self
            .config
            .audio_output_device
            .clone()
            .unwrap_or_else(|| "System Default".to_owned());

        div()
            .w_full()
            .rounded(RADIUS_LG)
            .bg(theme::bg_card())
            .flex()
            .flex_col()
            // Card Header (`px-4 pt-3.5 pb-3 border-b border-border`)
            .child(
                div()
                    .px_4()
                    .pt_3p5()
                    .pb_3()
                    .border_b_1()
                    .border_color(theme::border_hairline())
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
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::ink_primary())
                                    .child("Player"),
                            )
                            .child(pill_badge(status_label, status_tone, true))
                            .children(lease_badge),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .children(needs_desktop_takeover.then(|| {
                                action_btn_sm(
                                    "take-over-desktop-output",
                                    BtnVariant::Primary,
                                    Some("laptop"),
                                    "Use Desktop Output",
                                    cx.listener(|this, _, _, cx| {
                                        this.claim_desktop_playback_output(cx);
                                    }),
                                )
                            }))
                            .child(action_btn_sm(
                                "stage-toggle-video",
                                BtnVariant::Secondary,
                                Some(if video_active { "video" } else { "video-off" }),
                                if video_active {
                                    "Video On"
                                } else if self.audio_snapshot.ffmpeg_path.is_some() {
                                    "Video Off"
                                } else {
                                    "No ffmpeg"
                                },
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_video_enabled(!video_active, cx);
                                }),
                            ))
                            .child(self.render_device_dropdown(output_device_label, cx))
                            .child(action_btn_sm(
                                "stage-open-lyrics",
                                BtnVariant::Secondary,
                                Some("mic-vocal"),
                                "Lyrics",
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_lyrics_cinema(cx);
                                }),
                            ))
                            .child(action_btn_sm(
                                "stage-copy-obs-overlay",
                                BtnVariant::Secondary,
                                Some("tv"),
                                if self.overlay.viewer_count() > 0 {
                                    "OBS Connected"
                                } else {
                                    "OBS Overlay"
                                },
                                cx.listener(|this, _, _, cx| {
                                    this.copy_overlay_url(false, cx);
                                }),
                            )),
                    ),
            )
            // Card Body (`p-4 gap-4`)
            .child(
                div()
                    .w_full()
                    .p_4()
                    .flex()
                    .items_center()
                    .gap_4()
                    .children(show_media_box.then_some(media_frame))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .rounded(RADIUS_MD)
                            .bg(theme::bg_canvas())
                            .px_3p5()
                            .py_3()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(lucide("music", 14., theme::ink_muted()))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::ink_primary())
                                            .truncate()
                                            .child(current_title),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(theme::ink_muted())
                                            .truncate()
                                            .child(requester_line),
                                    )
                                    .children(video_url_badge.map(|url| {
                                        div()
                                            .flex_shrink_0()
                                            .font_family(theme::mono_font())
                                            .text_xs()
                                            .text_color(theme::ink_muted())
                                            .child(url)
                                    })),
                            ),
                    ),
            )
    }

    fn render_device_dropdown(&self, output_device_label: String, cx: &mut Context<Self>) -> Div {
        let open = self.device_dropdown_open;
        let selected = self.config.audio_output_device.as_deref();

        let dropdown_menu = open.then(|| {
            let mut items = div()
                .id("audio-device-menu-scroll")
                .max_h(px(260.))
                .flex()
                .flex_col()
                .p_1()
                .gap_0p5()
                .overflow_y_scroll();

            let is_default = selected.is_none();
            items = items.child(
                div()
                    .id("audio-dev-default")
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
                        .id(("audio-dev-item", idx))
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
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.device_dropdown_open = false;
                            cx.notify();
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
                                    "dropdown-refresh-devices",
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
                    .id("stage-device-dropdown")
                    .h(px(28.))
                    .max_w(px(210.))
                    .px_2p5()
                    .rounded(RADIUS_SM)
                    .bg(if open {
                        theme::bg_elevated()
                    } else {
                        theme::bg_muted()
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_elevated()))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_device_dropdown(cx);
                    }))
                    .child(lucide("headphones", 13., theme::ink_secondary()))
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
                    .child(lucide("chevron-down", 13., theme::ink_muted())),
            )
            .children(dropdown_menu)
    }

    fn render_queue_section(&self, cx: &mut Context<Self>) -> Div {
        let total_secs: i64 = self.queue.iter().map(|q| q.duration_seconds.max(0)).sum();
        let accept_requests = self.sr_settings.as_ref().is_some_and(|s| s.enabled);

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(RADIUS_LG)
            .bg(theme::bg_card())
            .overflow_hidden()
            // Exact `song-requests-queue-beta.vue` header (`px-4 pt-3.5 pb-3 border-b border-border`)
            .child(
                div()
                    .px_4()
                    .pt_3p5()
                    .pb_3()
                    .border_b_1()
                    .border_color(theme::border_hairline())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::ink_primary())
                                    .child("Queue"),
                            )
                            .child(
                                div()
                                    .font_family(theme::mono_font())
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child(format!(
                                        "{} tracks · {}",
                                        self.queue.len(),
                                        format_secs(total_secs)
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::ink_secondary())
                                            .child("Accept requests"),
                                    )
                                    .child(toggle_switch(
                                        "queue-accept-requests",
                                        accept_requests,
                                        cx.listener(move |this, _, _, cx| {
                                            this.toggle_accept_requests(!accept_requests, cx);
                                        }),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(icon_btn(
                                        "sr-refresh",
                                        "refresh-cw",
                                        28.,
                                        14.,
                                        false,
                                        cx.listener(|this, _, _, _| {
                                            this.trigger_background_sync();
                                        }),
                                    ))
                                    .child(action_btn_sm(
                                        "sr-clear-queue",
                                        BtnVariant::Secondary,
                                        Some("trash-2"),
                                        "Clear",
                                        cx.listener(|this, _, _, _| {
                                            this.clear_queue();
                                        }),
                                    )),
                            ),
                    ),
            )
            .child(self.render_queue_list(cx))
    }

    fn render_queue_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let active_vid = self.remote_playback.as_ref().map(|p| p.video_id.as_str());

        if self.queue.is_empty() {
            return div()
                .flex_1()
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
                        "trash-2",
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

        let compact = viewport_width < 760.0;
        let medium = !compact && viewport_width < 980.0;

        let dock_px = if compact {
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
        let time_min_w = if compact { px(34.) } else { px(42.) };
        let volume_slider_w = if compact {
            px(58.)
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
            // Left: mini artwork + track title
            .child(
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
                    ),
            )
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
                    .child(icon_btn_tip(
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
                    ))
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
                    .child(icon_btn_tip(
                        "dock-queue-drawer",
                        "list-music",
                        right_btn_size,
                        14.,
                        self.lyrics_cinema_open && self.lyrics_queue_open,
                        queue_tip,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_cinema_queue(cx);
                        }),
                    ))
                    .child(icon_btn_tip(
                        "dock-local-audio",
                        "laptop",
                        right_btn_size,
                        14.,
                        local_on,
                        desktop_audio_tip,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_local_audio(!local_on, cx);
                        }),
                    ))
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
            .rounded(RADIUS_LG)
            .bg(theme::bg_card())
            .overflow_hidden()
            .child(
                div()
                    .px_4()
                    .pt_3p5()
                    .pb_3()
                    .border_b_1()
                    .border_color(theme::border_hairline())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::ink_primary())
                                    .child("Recently Played"),
                            )
                            .child(
                                div()
                                    .font_family(theme::mono_font())
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .child(format!("{count} tracks")),
                            ),
                    )
                    .child(action_btn_sm(
                        "history-clear-btn",
                        BtnVariant::Secondary,
                        Some("trash-2"),
                        "Clear History",
                        cx.listener(|this, _, _, cx| {
                            this.clear_track_history(cx);
                        }),
                    )),
            )
            .child(body)
    }
}

fn format_secs(secs: i64) -> String {
    let s = secs.max(0);
    let mins = s / 60;
    let rem = s % 60;
    format!("{mins}:{rem:02}")
}
