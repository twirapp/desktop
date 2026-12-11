//! Cinema Lyrics Mode — ambient cover-tinted full-window view with smooth 60 FPS
//! animated time-synced lyrics and live 16:9 video playback.

use std::sync::Arc;

use gpui_kit::*;

use crate::lyrics::{LyricLine, LyricsTrack, active_line_index};
use crate::player::PlaybackStatus;

use super::components::{
    BtnVariant, action_btn_sm, beta_input, icon_btn, icon_btn_tip, lucide, toggle_switch,
};
use super::theme::{self, RADIUS_MD, RADIUS_SM};
use super::{LYRICS_ANIM_DURATION, QUEUE_DRAWER_ANIM_DURATION, TwirDesktopApp};

const QUEUE_DRAWER_WIDTH: f32 = 332.0;

#[derive(Debug, Clone, PartialEq)]
pub enum LyricsLoadState {
    Idle,
    Loading {
        video_id: String,
    },
    Loaded {
        video_id: String,
        track: LyricsTrack,
    },
    NotFound {
        video_id: String,
        query: String,
    },
    Error {
        video_id: String,
        message: String,
    },
}

impl TwirDesktopApp {
    /// Returns the loaded lyrics track only if it matches the currently playing `video_id`.
    pub(crate) fn active_lyrics_track(&self) -> Option<&LyricsTrack> {
        match self.current_lyrics_state() {
            LyricsLoadState::Loaded { track, .. } => Some(track),
            _ => None,
        }
    }

    /// Returns the lyrics load state if it belongs to the currently playing `video_id`.
    pub(crate) fn current_lyrics_state(&self) -> &LyricsLoadState {
        let Some(current_vid) = self
            .remote_playback
            .as_ref()
            .map(|p| p.video_id.as_str())
            .filter(|id| !id.is_empty())
        else {
            return &LyricsLoadState::Idle;
        };
        let matches = match &self.lyrics_state {
            LyricsLoadState::Loading { video_id }
            | LyricsLoadState::Loaded { video_id, .. }
            | LyricsLoadState::NotFound { video_id, .. }
            | LyricsLoadState::Error { video_id, .. } => video_id == current_vid,
            LyricsLoadState::Idle => true,
        };
        if matches {
            &self.lyrics_state
        } else {
            &LyricsLoadState::Idle
        }
    }

    /// Returns the currently active and next synced lyric lines (for both Cinema Mode & OBS overlay).
    pub(crate) fn current_synced_lyric_pair(&self) -> (Option<String>, Option<String>) {
        let (_, active, next) = self.current_synced_lyric_triplet();
        (active, next)
    }

    /// Returns `(previous, active, next)` synced lyric lines for the inline Broadcast Stage mini-lyrics block.
    pub(crate) fn current_synced_lyric_triplet(
        &self,
    ) -> (Option<String>, Option<String>, Option<String>) {
        let Some(track) = self.active_lyrics_track() else {
            return (None, None, None);
        };
        if !track.has_synced() {
            return (None, None, None);
        }
        let pos = self.live_playback_position_secs() + self.lyrics_offset_secs;
        match active_line_index(&track.synced, pos) {
            Some(idx) => {
                let prev = idx
                    .checked_sub(1)
                    .and_then(|i| track.synced.get(i))
                    .map(|l| l.text.clone());
                let active = track.synced.get(idx).map(|l| l.text.clone());
                let next = track.synced.get(idx + 1).map(|l| l.text.clone());
                (prev, active, next)
            }
            None => (None, None, track.synced.first().map(|l| l.text.clone())),
        }
    }

    pub(crate) fn live_playback_position_secs(&self) -> f64 {
        let current_vid = self
            .remote_playback
            .as_ref()
            .map(|p| p.video_id.as_str())
            .filter(|id| !id.is_empty());
        let audio_matches_current =
            current_vid.is_some() && self.audio_snapshot.video_id.as_deref() == current_vid;

        if self.has_desktop_playback_lease() && self.config.local_audio_enabled {
            // Never fake-advance or leak the previous track's position while switching/loading.
            return if audio_matches_current {
                self.audio_snapshot.position_secs.max(0.0)
            } else {
                0.0
            };
        }
        if audio_matches_current
            && (self.audio_snapshot.status == PlaybackStatus::Playing
                || self.audio_snapshot.status == PlaybackStatus::Paused)
        {
            self.audio_snapshot.position_secs
        } else if let Some(remote) = &self.remote_playback {
            let elapsed = if remote.is_playing {
                self.remote_playback_synced_at
                    .map(|t| t.elapsed().as_secs_f64())
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            (remote.position + elapsed).max(0.0)
        } else {
            0.0
        }
    }

    pub(crate) fn render_cinema_lyrics_view(
        &self,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let narrow = viewport_width < 880.0;
        let current = self.remote_playback.as_ref();
        let current_queue_item =
            current.and_then(|p| self.queue.iter().find(|item| item.id == p.video_id));

        let display_title = current
            .map(|p| p.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Nothing playing".to_owned());

        let display_artist = if let Some(item) = current_queue_item {
            let req = if item.ordered_by_display_name.is_empty() {
                &item.ordered_by_name
            } else {
                &item.ordered_by_display_name
            };
            match self
                .active_lyrics_track()
                .filter(|t| !t.artist_name.trim().is_empty())
            {
                Some(track) => format!("{} · Requested by {req}", track.artist_name),
                None => format!("Requested by {req}"),
            }
        } else if let Some(track) = self
            .active_lyrics_track()
            .filter(|t| !t.artist_name.trim().is_empty())
        {
            match &track.album_name {
                Some(album) => format!("{} · {}", track.artist_name, album),
                None => track.artist_name.clone(),
            }
        } else if current.is_some() {
            "Twir Song Requests".to_owned()
        } else {
            "Start a song to see live synced lyrics".to_owned()
        };

        let ambient = self
            .thumb_ambient_color
            .unwrap_or_else(|| rgb(0x1e252b).into());
        let mut deep = ambient;
        deep.l = (deep.l * 0.45).clamp(0.06, 0.11);
        deep.s = (deep.s * 0.65).clamp(0.04, 0.22);

        let lyrics_state = self.current_lyrics_state();
        let status_label = match lyrics_state {
            LyricsLoadState::Idle => "Lyrics",
            LyricsLoadState::Loading { .. } => "Searching LRCLIB...",
            LyricsLoadState::Loaded { track, .. } if track.has_synced() => "Synced · LRCLIB",
            LyricsLoadState::Loaded { track, .. } if track.instrumental => "Instrumental",
            LyricsLoadState::Loaded { .. } => "Plain Lyrics · LRCLIB",
            LyricsLoadState::NotFound { .. } => "No lyrics found",
            LyricsLoadState::Error { .. } => "Lyrics lookup error",
        };

        let show_offset_controls = self
            .active_lyrics_track()
            .is_some_and(LyricsTrack::has_synced);
        let offset_label = if self.lyrics_offset_secs.abs() < 0.05 {
            "0.0s".to_owned()
        } else {
            format!("{:+.1}s", self.lyrics_offset_secs)
        };

        let show_video = self.lyrics_show_video && self.video_frame.is_some();
        let video_w = if narrow { px(260.) } else { px(360.) };
        let video_h = if narrow { px(146.) } else { px(202.) };
        let cover_size = if narrow { px(220.) } else { px(310.) };
        let cover_element: AnyElement = if show_video && let Some(frame) = &self.video_frame {
            div()
                .w(video_w)
                .h(video_h)
                .rounded(px(12.))
                .bg(rgb(0x000000))
                .shadow(theme::media_shadow())
                .overflow_hidden()
                .child(
                    img(Arc::clone(frame))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
                .into_any_element()
        } else if let Some(thumb) = &self.thumb_image {
            div()
                .size(cover_size)
                .rounded(px(12.))
                .bg(rgb(0x0d0d0d))
                .shadow(theme::media_shadow())
                .overflow_hidden()
                .child(
                    img(Arc::clone(thumb))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
                .into_any_element()
        } else {
            div()
                .size(cover_size)
                .rounded(px(12.))
                .bg(Hsla::from(rgb(0x000000)).opacity(0.28))
                .flex()
                .items_center()
                .justify_center()
                .child(lucide(
                    "disc-3",
                    48.,
                    Hsla::from(rgb(0xffffff)).opacity(0.32),
                ))
                .into_any_element()
        };

        let search_bar = self.lyrics_search_open.then(|| {
            div()
                .w_full()
                .pt_2()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(beta_input(&self.lyrics_search_input)),
                )
                .child(action_btn_sm(
                    "lyrics-manual-search-go",
                    BtnVariant::Primary,
                    Some("search"),
                    "Find",
                    cx.listener(|this, _, _, cx| {
                        this.search_lyrics_manually(cx);
                    }),
                ))
        });

        let lyrics_column = self.render_lyrics_body(cx);
        let queue_drawer = self.render_cinema_queue_drawer(cx);
        let queue_btn_label = if self.queue.is_empty() {
            "Queue".to_owned()
        } else {
            format!("Queue ({})", self.queue.len())
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(linear_gradient(
                135.0,
                linear_color_stop(ambient, 0.0),
                linear_color_stop(deep, 1.0),
            ))
            .flex()
            .overflow_hidden()
            // Left main Cinema Stage (top bar + video/cover + synced lyrics)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    // Subtle top utility strip
                    .children(
                        self.render_banner(cx)
                            .map(|banner| div().px_6().pt_3().child(banner)),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(52.))
                            .px_6()
                            .flex_shrink_0()
                            .flex()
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
                                            .px_2p5()
                                            .py_1()
                                            .rounded(RADIUS_SM)
                                            .bg(Hsla::from(rgb(0x000000)).opacity(0.24))
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(lucide(
                                                "mic-vocal",
                                                13.,
                                                Hsla::from(rgb(0xffffff)).opacity(0.75),
                                            ))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(
                                                        Hsla::from(rgb(0xffffff)).opacity(0.78),
                                                    )
                                                    .child(status_label),
                                            ),
                                    )
                                    .children(show_offset_controls.then(|| {
                                        div()
                                            .px_1()
                                            .py_0p5()
                                            .rounded(RADIUS_SM)
                                            .bg(Hsla::from(rgb(0x000000)).opacity(0.24))
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(cinema_chip_btn(
                                                "lyrics-offset-minus",
                                                "-0.5s",
                                                cx.listener(|this, _, _, cx| {
                                                    this.lyrics_offset_secs =
                                                        (this.lyrics_offset_secs - 0.5)
                                                            .clamp(-15.0, 15.0);
                                                    cx.notify();
                                                }),
                                            ))
                                            .child(cinema_chip_btn(
                                                "lyrics-offset-reset",
                                                offset_label,
                                                cx.listener(|this, _, _, cx| {
                                                    this.lyrics_offset_secs = 0.0;
                                                    cx.notify();
                                                }),
                                            ))
                                            .child(cinema_chip_btn(
                                                "lyrics-offset-plus",
                                                "+0.5s",
                                                cx.listener(|this, _, _, cx| {
                                                    this.lyrics_offset_secs =
                                                        (this.lyrics_offset_secs + 0.5)
                                                            .clamp(-15.0, 15.0);
                                                    cx.notify();
                                                }),
                                            ))
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(cinema_icon_label_btn(
                                        "cinema-toggle-video",
                                        if show_video { "image" } else { "video" },
                                        if show_video { "Cover" } else { "Video" },
                                        false,
                                        cx.listener(move |this, _, _, cx| {
                                            if show_video {
                                                this.lyrics_show_video = false;
                                            } else {
                                                this.lyrics_show_video = true;
                                                if !this.config.video_enabled {
                                                    this.toggle_video_enabled(true, cx);
                                                    return;
                                                }
                                            }
                                            cx.notify();
                                        }),
                                    ))
                                    .child(cinema_icon_label_btn(
                                        "cinema-manual-search-toggle",
                                        "search",
                                        "Match song",
                                        self.lyrics_search_open,
                                        cx.listener(|this, _, _, cx| {
                                            this.lyrics_search_open = !this.lyrics_search_open;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(cinema_icon_label_btn(
                                        "cinema-copy-obs-lyrics",
                                        "tv",
                                        "OBS Lyrics",
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            this.copy_lyrics_overlay_url(cx);
                                        }),
                                    ))
                                    .child(cinema_icon_label_btn(
                                        "cinema-toggle-queue",
                                        "list-music",
                                        queue_btn_label,
                                        self.lyrics_queue_open,
                                        cx.listener(|this, _, _, cx| {
                                            this.toggle_cinema_queue(cx);
                                        }),
                                    ))
                                    .child(icon_btn_tip(
                                        "cinema-close",
                                        "x",
                                        28.,
                                        15.,
                                        false,
                                        "Exit Lyrics Cinema Mode",
                                        cx.listener(|this, _, _, cx| {
                                            this.lyrics_cinema_open = false;
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    )
                    // Main 2-column Cinema Stage
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .px(if narrow { px(20.) } else { px(32.) })
                            .pb_6()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(if narrow { px(24.) } else { px(40.) })
                            .overflow_hidden()
                            // Left column: live video or cover art + title + artist
                            .child(
                                div()
                                    .w(if show_video { video_w } else { cover_size })
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .child(cover_element)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_lg()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme::ink_primary())
                                                    .truncate()
                                                    .child(display_title),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(
                                                        Hsla::from(rgb(0xffffff)).opacity(0.65),
                                                    )
                                                    .truncate()
                                                    .child(display_artist),
                                            ),
                                    )
                                    .children(search_bar),
                            )
                            // Right column: animated synced or plain lyrics stage
                            .child(lyrics_column),
                    ),
            )
            // Right slide-out Queue drawer (smoothly animates 0px <-> 332px at 60 FPS)
            .children(queue_drawer)
    }

    fn render_cinema_queue_drawer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let raw_t = (self.lyrics_queue_anim_started_at.elapsed().as_secs_f32()
            / QUEUE_DRAWER_ANIM_DURATION.as_secs_f32())
        .clamp(0.0, 1.0);
        let p = ease_out_cubic(raw_t);
        let width = if self.lyrics_queue_open {
            QUEUE_DRAWER_WIDTH * p
        } else {
            QUEUE_DRAWER_WIDTH * (1.0 - p)
        };
        if width < 1.0 {
            return None;
        }

        let total_secs: i64 = self.queue.iter().map(|q| q.duration_seconds.max(0)).sum();
        let accept_requests = self.sr_settings.as_ref().is_some_and(|s| s.enabled);
        let active_vid = self.remote_playback.as_ref().map(|p| p.video_id.as_str());

        let list_body: AnyElement = if self.queue.is_empty() {
            div()
                .flex_1()
                .p_6()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(lucide(
                    "list-music",
                    22.,
                    Hsla::from(rgb(0xffffff)).opacity(0.32),
                ))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(Hsla::from(rgb(0xffffff)).opacity(0.75))
                        .child("Queue is empty"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(Hsla::from(rgb(0xffffff)).opacity(0.45))
                        .child("Viewer !sr requests will show up here."),
                )
                .into_any_element()
        } else {
            let mut scroll = div()
                .id("cinema-queue-scroll")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_y_scroll();

            let count = self.queue.len();
            for (idx, item) in self.queue.iter().enumerate() {
                let is_current = active_vid == Some(item.id.as_str());
                let is_last = idx + 1 == count;
                let play_id = item.id.clone();
                let del_id = item.id.clone();
                let requester = if item.ordered_by_display_name.is_empty() {
                    &item.ordered_by_name
                } else {
                    &item.ordered_by_display_name
                };

                let mut row = div()
                    .w_full()
                    .px_3p5()
                    .py_2p5()
                    .bg(if is_current {
                        Hsla::from(rgb(0xffffff)).opacity(0.09)
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(move |s| {
                        if is_current {
                            s
                        } else {
                            s.bg(Hsla::from(rgb(0xffffff)).opacity(0.05))
                        }
                    })
                    .flex()
                    .items_center()
                    .gap_2p5();

                if !is_last {
                    row = row
                        .border_b_1()
                        .border_color(Hsla::from(rgb(0xffffff)).opacity(0.06));
                }

                scroll = scroll.child(
                    row.child(
                        div()
                            .w(px(18.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if is_current {
                                lucide("volume-2", 13., theme::primary_soft_text())
                                    .into_any_element()
                            } else {
                                div()
                                    .font_family(theme::mono_font())
                                    .text_xs()
                                    .text_color(Hsla::from(rgb(0xffffff)).opacity(0.4))
                                    .child(format!("{}", idx + 1))
                                    .into_any_element()
                            }),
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
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::ink_primary())
                                    .truncate()
                                    .child(item.title.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(Hsla::from(rgb(0xffffff)).opacity(0.5))
                                    .truncate()
                                    .child(format!(
                                        "{requester} · {}",
                                        format_queue_secs(item.duration_seconds)
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .child(icon_btn(
                                ("cinema-q-play", idx),
                                "play",
                                24.,
                                12.,
                                is_current,
                                cx.listener(move |this, _, _, _| {
                                    this.play_video(play_id.clone());
                                }),
                            ))
                            .child(icon_btn(
                                ("cinema-q-del", idx),
                                "trash-2",
                                24.,
                                12.,
                                false,
                                cx.listener(move |this, _, _, _| {
                                    this.delete_queue_item(del_id.clone());
                                }),
                            )),
                    ),
                );
            }
            scroll.into_any_element()
        };

        Some(
            div()
                .w(px(width))
                .h_full()
                .flex_shrink_0()
                .overflow_hidden()
                .border_l_1()
                .border_color(Hsla::from(rgb(0xffffff)).opacity(0.08))
                .bg(Hsla::from(rgb(0x111111)).opacity(0.62))
                .child(
                    // Fixed inner width prevents text wrapping/jitter during slide animation.
                    div()
                        .w(px(QUEUE_DRAWER_WIDTH))
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .px_4()
                                .pt_3p5()
                                .pb_3()
                                .border_b_1()
                                .border_color(Hsla::from(rgb(0xffffff)).opacity(0.08))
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
                                                .items_baseline()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme::ink_primary())
                                                        .child("Up Next"),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(theme::mono_font())
                                                        .text_xs()
                                                        .text_color(
                                                            Hsla::from(rgb(0xffffff)).opacity(0.45),
                                                        )
                                                        .child(format!(
                                                            "{} · {}",
                                                            self.queue.len(),
                                                            format_queue_secs(total_secs)
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .child(icon_btn_tip(
                                                    "cinema-q-refresh",
                                                    "refresh-cw",
                                                    26.,
                                                    13.,
                                                    false,
                                                    "Refresh queue",
                                                    cx.listener(|this, _, _, _| {
                                                        this.trigger_background_sync();
                                                    }),
                                                ))
                                                .child(icon_btn_tip(
                                                    "cinema-q-clear",
                                                    "trash-2",
                                                    26.,
                                                    13.,
                                                    false,
                                                    "Clear queue",
                                                    cx.listener(|this, _, _, _| {
                                                        this.clear_queue();
                                                    }),
                                                ))
                                                .child(icon_btn_tip(
                                                    "cinema-q-close",
                                                    "x",
                                                    26.,
                                                    13.,
                                                    false,
                                                    "Hide Queue",
                                                    cx.listener(|this, _, _, cx| {
                                                        this.toggle_cinema_queue(cx);
                                                    }),
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(Hsla::from(rgb(0xffffff)).opacity(0.65))
                                                .child("Accept requests"),
                                        )
                                        .child(toggle_switch(
                                            "cinema-q-accept",
                                            accept_requests,
                                            cx.listener(move |this, _, _, cx| {
                                                this.toggle_accept_requests(!accept_requests, cx);
                                            }),
                                        )),
                                ),
                        )
                        .child(list_body),
                ),
        )
    }

    fn render_lyrics_body(&self, cx: &mut Context<Self>) -> Div {
        let wrap = div()
            .flex_1()
            .min_w_0()
            .max_w(px(640.))
            .h_full()
            .flex()
            .flex_col()
            .justify_center()
            .overflow_hidden();

        match self.current_lyrics_state() {
            LyricsLoadState::Idle => wrap.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.82))
                            .child("Waiting for music"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.5))
                            .child("Play a track from the queue or fallback playlist to display time-synced lyrics."),
                    ),
            ),
            LyricsLoadState::Loading { .. } => wrap.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(lucide(
                        "loader-circle",
                        20.,
                        Hsla::from(rgb(0xffffff)).opacity(0.65),
                    ))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.75))
                            .child("Fetching synced lyrics..."),
                    ),
            ),
            LyricsLoadState::Loaded { track, .. } if track.has_synced() => {
                let pos = self.live_playback_position_secs() + self.lyrics_offset_secs;
                wrap.child(self.render_synced_karaoke(&track.synced, pos, cx))
            }
            LyricsLoadState::Loaded { track, .. } if track.instrumental => wrap.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.88))
                            .child("Instrumental"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.55))
                            .child("This track has no vocals."),
                    ),
            ),
            LyricsLoadState::Loaded { track, .. } if track.has_plain() => {
                let mut scroll = div()
                    .id("cinema-plain-lyrics-scroll")
                    .flex_1()
                    .min_h_0()
                    .py_6()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .overflow_y_scroll();
                for line in &track.plain {
                    scroll = scroll.child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.82))
                            .child(line.clone()),
                    );
                }
                wrap.child(scroll)
            }
            LyricsLoadState::Loaded { .. } | LyricsLoadState::NotFound { .. } => wrap.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .max_w(px(440.))
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.85))
                            .child("No synced lyrics found"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.55))
                            .child("Try searching with the clean artist and song title below:"),
                    )
                    .child(
                        div()
                            .pt_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(beta_input(&self.lyrics_search_input)),
                            )
                            .child(action_btn_sm(
                                "lyrics-notfound-search",
                                BtnVariant::Primary,
                                Some("search"),
                                "Search LRCLIB",
                                cx.listener(|this, _, _, cx| {
                                    this.search_lyrics_manually(cx);
                                }),
                            )),
                    ),
            ),
            LyricsLoadState::Error { message, .. } => wrap.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::status_danger_text())
                            .child("Could not load lyrics"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.6))
                            .child(message.clone()),
                    ),
            ),
        }
    }

    /// Renders a focused karaoke window centered around the active line with smooth 60 FPS
    /// cubic ease-out vertical glide, font-size scaling, and opacity transitions on every line change.
    /// Clicking any line seeks playback directly to its timestamp.
    fn render_synced_karaoke(
        &self,
        lines: &[LyricLine],
        position_secs: f64,
        cx: &mut Context<Self>,
    ) -> Div {
        let active_idx = active_line_index(lines, position_secs);
        let offset = self.lyrics_offset_secs;

        let raw_t = (self.lyrics_anim_started_at.elapsed().as_secs_f32()
            / LYRICS_ANIM_DURATION.as_secs_f32())
        .clamp(0.0, 1.0);
        let progress = ease_out_cubic(raw_t);
        let prev_idx = if raw_t < 1.0 && self.lyrics_anim_to_idx == active_idx {
            self.lyrics_anim_from_idx
        } else {
            active_idx
        };

        // Vertical glide: advancing lines glide gently upward (+44px -> 0px),
        // seeking backward glides gently downward (-44px -> 0px).
        let glide_y = match (prev_idx, active_idx) {
            (Some(p), Some(c)) if c != p => {
                let dir = if c > p { 1.0_f32 } else { -1.0_f32 };
                (1.0 - progress) * 44.0 * dir
            }
            (None, Some(_)) => (1.0 - progress) * 34.0,
            _ => 0.0,
        };

        let mut col = div()
            .w_full()
            .mt(px(glide_y))
            .flex()
            .flex_col()
            .justify_center()
            .gap_5();

        match active_idx {
            None => {
                col = col.child(
                    div()
                        .text_size(px(28.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(Hsla::from(rgb(0xffffff)).opacity(0.55))
                        .child("•  •  •"),
                );
                for (idx, line) in lines.iter().enumerate().take(5) {
                    let target_secs = (line.time_secs - offset).max(0.0);
                    let alpha = match idx {
                        0 => 0.48,
                        1 => 0.34,
                        2 => 0.24,
                        3 => 0.16,
                        _ => 0.10,
                    };
                    col = col.child(
                        div()
                            .id(("lyric-intro-line", idx))
                            .cursor_pointer()
                            .rounded(RADIUS_MD)
                            .hover(|s| s.text_color(Hsla::from(rgb(0xffffff)).opacity(0.85)))
                            .text_size(px(22.))
                            .line_height(px(30.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(alpha))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.seek_to(target_secs, cx);
                            }))
                            .child(line.text.clone()),
                    );
                }
            }
            Some(cur) => {
                let start = cur.saturating_sub(2);
                let end = (cur + 6).min(lines.len());

                for (idx, line) in lines.iter().enumerate().take(end).skip(start) {
                    let target_secs = (line.time_secs - offset).max(0.0);
                    let is_active = idx == cur;
                    let rel_to = idx as isize - cur as isize;
                    let (to_font, to_lh, to_alpha) = lyric_slot_style(rel_to);

                    let (from_font, from_lh, from_alpha) = match prev_idx {
                        Some(p) => lyric_slot_style(idx as isize - p as isize),
                        None => (22., 30., 0.44),
                    };

                    let font_px = lerp(from_font, to_font, progress);
                    let line_h = lerp(from_lh, to_lh, progress);
                    let alpha = lerp(from_alpha, to_alpha, progress);
                    let weight = if is_active && progress > 0.35 {
                        FontWeight::BOLD
                    } else {
                        FontWeight::SEMIBOLD
                    };

                    col = col.child(
                        div()
                            .id(("lyric-line", idx))
                            .cursor_pointer()
                            .rounded(RADIUS_MD)
                            .hover(move |s| {
                                if is_active {
                                    s
                                } else {
                                    s.text_color(Hsla::from(rgb(0xffffff)).opacity(0.85))
                                }
                            })
                            .text_size(px(font_px))
                            .line_height(px(line_h))
                            .font_weight(weight)
                            .text_color(Hsla::from(rgb(0xffffff)).opacity(alpha))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.seek_to(target_secs, cx);
                            }))
                            .child(line.text.clone()),
                    );
                }
            }
        }

        col
    }
}

fn lyric_slot_style(rel: isize) -> (f32, f32, f32) {
    match rel {
        0 => (32., 40., 1.0),
        -1 => (20., 28., 0.34),
        -2 => (20., 28., 0.18),
        r if r < -2 => (20., 28., 0.0),
        1 => (22., 30., 0.44),
        2 => (22., 30., 0.30),
        3 => (22., 30., 0.20),
        4 => (22., 30., 0.13),
        5 => (22., 30., 0.08),
        _ => (22., 30., 0.0),
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn cinema_chip_btn<E: Into<ElementId>>(
    id: E,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .px_2()
        .py_0p5()
        .rounded(RADIUS_SM)
        .cursor_pointer()
        .hover(|s| s.bg(Hsla::from(rgb(0xffffff)).opacity(0.12)))
        .font_family(theme::mono_font())
        .text_xs()
        .text_color(Hsla::from(rgb(0xffffff)).opacity(0.75))
        .on_click(on_click)
        .child(label.into())
}

fn format_queue_secs(secs: i64) -> String {
    let s = secs.max(0);
    let mins = s / 60;
    let rem = s % 60;
    format!("{mins}:{rem:02}")
}

fn cinema_icon_label_btn<E: Into<ElementId>>(
    id: E,
    icon_name: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let fg = if active {
        theme::primary_soft_text()
    } else {
        Hsla::from(rgb(0xffffff)).opacity(0.8)
    };
    let bg = if active {
        theme::primary_soft_bg()
    } else {
        Hsla::from(rgb(0x000000)).opacity(0.24)
    };
    div()
        .id(id.into())
        .h(px(28.))
        .px_2p5()
        .rounded(RADIUS_SM)
        .bg(bg)
        .hover(move |s| {
            if active {
                s
            } else {
                s.bg(Hsla::from(rgb(0xffffff)).opacity(0.14))
            }
        })
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1p5()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_click(on_click)
        .child(lucide(icon_name, 13., fg))
        .child(label.into())
}
