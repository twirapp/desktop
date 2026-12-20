//! Twir Dashboard Beta-parity YouTube Fallback Playlist tab (`song-requests-fallback-beta.vue`).

use gpui_kit::*;

use crate::twir_api::{FallbackPlaylistItem, FallbackPlaylistSearchItem};

use super::TwirDesktopApp;
use super::components::{
    BadgeTone, BtnVariant, action_btn, action_btn_sm, beta_empty_state, beta_input,
    beta_switch_card, icon_btn, lucide, pill_badge,
};
use super::theme::{self, RADIUS_LG, RADIUS_MD};

const PLAYLIST_PAGE_SIZE: usize = 20;

#[derive(Clone)]
struct PlaylistDragPayload {
    index: usize,
    title: String,
}

struct PlaylistDragGhost {
    title: String,
}

impl Render for PlaylistDragGhost {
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
    pub(crate) fn render_fallback_playlist_view(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.fallback_playlist_supported {
            return div()
                .flex_1()
                .p_4()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .w_full()
                        .rounded(RADIUS_LG)
                        .bg(theme::bg_card())
                        .p_6()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::ink_primary())
                                .child("Fallback Playlist API not available on this Twir server yet"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::ink_muted())
                                .child("Deploy the latest Twir API build with /v1/song-requests/playlist endpoints, then click Retry."),
                        )
                        .child(
                            div()
                                .pt_2()
                                .child(action_btn_sm(
                                    "retry-fallback-playlist",
                                    BtnVariant::Secondary,
                                    Some("refresh-cw"),
                                    "Retry",
                                    cx.listener(|this, _, _, cx| {
                                        this.fallback_playlist_supported = true;
                                        this.fetch_fallback_playlist(cx);
                                    }),
                                )),
                        ),
                )
                .into_any_element();
        }

        let Some(view) = &self.fallback_playlist else {
            return div()
                .flex_1()
                .m_4()
                .rounded(RADIUS_LG)
                .bg(theme::bg_card())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(div().text_sm().text_color(theme::ink_muted()).child(
                    if self.fallback_playlist_loading {
                        "Loading fallback playlist..."
                    } else {
                        "Fallback playlist not loaded."
                    },
                ))
                .child(action_btn_sm(
                    "reload-fallback-playlist",
                    BtnVariant::Secondary,
                    Some("refresh-cw"),
                    "Reload",
                    cx.listener(|this, _, _, cx| {
                        this.fetch_fallback_playlist(cx);
                    }),
                ))
                .into_any_element();
        };

        let enabled = view.settings.enabled;
        let shuffle = view.settings.shuffle;
        let total_items = view.total_items;
        let total_filtered = view.total;
        let total_duration = view.total_duration_seconds as i64;
        let page = self.fallback_playlist_page;
        let page_count = (total_filtered as usize)
            .div_ceil(PLAYLIST_PAGE_SIZE)
            .max(1);
        let active_vid = self.remote_playback.as_ref().map(|p| p.video_id.as_str());

        let search_results_block = (!self.fallback_playlist_search_results.is_empty()).then(|| {
            let mut list = div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .rounded(RADIUS_MD)
                .bg(theme::bg_canvas());

            let count = self.fallback_playlist_search_results.len();
            for (idx, track) in self.fallback_playlist_search_results.iter().enumerate() {
                let already_added = view.video_ids.iter().any(|id| id == &track.video_id);
                let is_last = idx + 1 == count;
                list = list.child(self.render_playlist_search_row(
                    idx,
                    track,
                    already_added,
                    is_last,
                    cx,
                ));
            }
            list
        });

        let has_pagination = page_count > 1;
        let tracks_body: AnyElement = if view.items.is_empty() {
            beta_empty_state(
                "list-music",
                "Fallback playlist is empty",
                "Add YouTube videos, search queries, or playlist URLs above. They will play automatically whenever the viewer queue is empty.",
            )
            .into_any_element()
        } else {
            let mut rows = div().w_full().flex_shrink_0().flex().flex_col();
            let count = view.items.len();
            for (idx, item) in view.items.iter().enumerate() {
                let is_current = active_vid == Some(item.video_id.as_str());
                let is_last = idx + 1 == count;
                let global_idx = page * PLAYLIST_PAGE_SIZE + idx + 1;
                rows = rows.child(self.render_playlist_item_row(
                    idx,
                    global_idx,
                    item,
                    is_current,
                    is_last,
                    is_last && !has_pagination,
                    cx,
                ));
            }
            rows.into_any_element()
        };

        let pagination_footer = has_pagination.then(|| {
            div()
                .flex_shrink_0()
                .px_4()
                .py_2p5()
                .border_t_1()
                .border_color(theme::border_hairline())
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .child(format!("Page {} of {}", page + 1, page_count)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(action_btn_sm(
                            "playlist-prev-page",
                            BtnVariant::Secondary,
                            None,
                            "Previous",
                            cx.listener(move |this, _, _, cx| {
                                if page > 0 {
                                    this.set_fallback_playlist_page(page - 1, cx);
                                }
                            }),
                        ))
                        .child(action_btn_sm(
                            "playlist-next-page",
                            BtnVariant::Secondary,
                            None,
                            "Next",
                            cx.listener(move |this, _, _, cx| {
                                if page + 1 < page_count {
                                    this.set_fallback_playlist_page(page + 1, cx);
                                }
                            }),
                        )),
                )
        });

        div()
            .id("fallback-playlist-scroll")
            .track_scroll(&self.fallback_playlist_scroll)
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_4()
                    // 1. Enable + Shuffle switch cards (exact BetaSwitchCard grid)
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .flex()
                            .gap_3()
                            .child(div().flex_1().min_w_0().child(beta_switch_card(
                                "fallback-enabled",
                                "Enable fallback playlist",
                                "Play tracks from this playlist automatically when the viewer queue is empty.",
                                enabled,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_fallback_playlist_settings(!enabled, shuffle, cx);
                                }),
                            )))
                            .child(div().flex_1().min_w_0().child(beta_switch_card(
                                "fallback-shuffle",
                                "Shuffle playback",
                                "Pick tracks in repeat-free random order instead of sequentially.",
                                shuffle,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_fallback_playlist_settings(enabled, !shuffle, cx);
                                }),
                            ))),
                    )
                    // 2. Add / Search card
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .p_4()
                            .rounded(RADIUS_LG)
                            .bg(theme::bg_card())
                            .flex()
                            .flex_col()
                            .gap_3()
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
                                            .child("Add tracks or import YouTube playlist"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::ink_muted())
                                            .child("Paste a YouTube video/playlist URL or video ID and click Add, or search YouTube by title."),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_1().min_w_0().child(beta_input(&self.fallback_add_input)))
                                    .child(action_btn(
                                        "fallback-search-btn",
                                        BtnVariant::Secondary,
                                        Some("search"),
                                        if self.fallback_playlist_searching {
                                            "Searching..."
                                        } else {
                                            "Search"
                                        },
                                        cx.listener(|this, _, _, cx| {
                                            this.search_fallback_playlist_youtube(cx);
                                        }),
                                    ))
                                    .child(action_btn(
                                        "fallback-add-btn",
                                        BtnVariant::Primary,
                                        Some("plus"),
                                        if self.fallback_playlist_busy {
                                            "Adding..."
                                        } else {
                                            "Add"
                                        },
                                        cx.listener(|this, _, window, cx| {
                                            this.submit_fallback_playlist_add(window, cx);
                                        }),
                                    )),
                            )
                            .children(search_results_block),
                    )
                    // 3. Playlist Tracks card
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .rounded(RADIUS_LG)
                            .bg(theme::bg_card())
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex_shrink_0()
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
                                            .items_baseline()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme::ink_primary())
                                                    .child("Playlist Tracks"),
                                            )
                                            .child(
                                                div()
                                                    .font_family(theme::mono_font())
                                                    .text_xs()
                                                    .text_color(theme::ink_muted())
                                                    .child(format!(
                                                        "{total_items} tracks · {}",
                                                        format_duration(total_duration)
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .w(px(180.))
                                                    .child(beta_input(&self.fallback_filter_input)),
                                            )
                                            .child(action_btn_sm(
                                                "fallback-apply-filter",
                                                BtnVariant::Secondary,
                                                Some("search"),
                                                "Filter",
                                                cx.listener(|this, _, _, cx| {
                                                    this.fallback_playlist_page = 0;
                                                    this.fetch_fallback_playlist(cx);
                                                }),
                                            ))
                                            .child(icon_btn(
                                                "fallback-refresh",
                                                "refresh-cw",
                                                28.,
                                                14.,
                                                false,
                                                cx.listener(|this, _, _, cx| {
                                                    this.fetch_fallback_playlist(cx);
                                                }),
                                            ))
                                            .child(action_btn_sm(
                                                "fallback-clear-all",
                                                BtnVariant::Secondary,
                                                Some("trash"),
                                                "Clear",
                                                cx.listener(|this, _, _, cx| {
                                                    this.clear_fallback_playlist(cx);
                                                }),
                                            )),
                                    ),
                            )
                            .child(tracks_body)
                            .children(pagination_footer),
                    ),
            )
            .into_any_element()
    }

    fn render_playlist_search_row(
        &self,
        idx: usize,
        track: &FallbackPlaylistSearchItem,
        already_added: bool,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let track_clone = track.clone();
        let mut row = div()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .py_2p5()
            .hover(|s| s.bg(theme::bg_hover()))
            .flex()
            .items_center()
            .justify_between()
            .gap_3();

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
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::ink_primary())
                        .truncate()
                        .child(track.title.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .truncate()
                        .child(format!(
                            "{} · {}",
                            if track.author.is_empty() {
                                "YouTube"
                            } else {
                                &track.author
                            },
                            format_duration(track.duration_seconds)
                        )),
                ),
        )
        .child(if already_added {
            pill_badge("In playlist", BadgeTone::Success, false).into_any_element()
        } else {
            action_btn_sm(
                ("fallback-add-result", idx),
                BtnVariant::Secondary,
                Some("plus"),
                "Add",
                cx.listener(move |this, _, _, cx| {
                    this.add_fallback_playlist_search_item(track_clone.clone(), cx);
                }),
            )
            .into_any_element()
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_playlist_item_row(
        &self,
        local_idx: usize,
        number: usize,
        item: &FallbackPlaylistItem,
        is_current: bool,
        is_last: bool,
        round_bottom: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let play_id = item.id;
        let del_id = item.id;
        let drag_payload = PlaylistDragPayload {
            index: local_idx,
            title: item.title.clone(),
        };
        let mut row = div()
            .id(("fallback-item-row", number))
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
            .gap_3()
            .on_drag(drag_payload, |payload, _offset, _window, cx| {
                let title = payload.title.clone();
                cx.new(|_| PlaylistDragGhost { title })
            })
            .drag_over::<PlaylistDragPayload>(|style, _payload, _window, _cx| {
                style.border_t_2().border_color(theme::primary())
            })
            .on_drop::<PlaylistDragPayload>(cx.listener(
                move |this, payload: &PlaylistDragPayload, _window, cx| {
                    this.reorder_fallback_playlist_item(payload.index, local_idx, cx);
                },
            ));

        if !is_last {
            row = row.border_b_1().border_color(theme::border_hairline());
        } else if round_bottom {
            row = row.rounded_b(RADIUS_LG);
        }

        row.child(
            div()
                .cursor_grab()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(lucide("grip-vertical", 13., theme::ink_muted()))
                .child(
                    div()
                        .w(px(22.))
                        .text_center()
                        .font_family(theme::mono_font())
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .child(format!("{number}")),
                ),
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
                        .child(item.title.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .truncate()
                        .child(if item.author.is_empty() {
                            format!("youtu.be/{}", item.video_id)
                        } else {
                            item.author.clone()
                        }),
                ),
        )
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
                            format!("Now playing · {}", format_duration(item.duration_seconds))
                        } else {
                            format_duration(item.duration_seconds)
                        }),
                )
                .child(icon_btn(
                    ("fallback-play", number),
                    "play",
                    28.,
                    14.,
                    is_current,
                    cx.listener(move |this, _, _, cx| {
                        this.play_fallback_playlist_item(play_id, cx);
                    }),
                ))
                .child(icon_btn(
                    ("fallback-del", number),
                    "trash",
                    28.,
                    14.,
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.delete_fallback_playlist_item(del_id, cx);
                    }),
                )),
        )
    }
}

fn format_duration(secs: i64) -> String {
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
