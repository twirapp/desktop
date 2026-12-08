//! Always-on-top compact floating Mini-Player window.

use gpui_kit::*;

use super::components::{icon_btn, lucide};
use super::lyrics_view::LyricsLoadState;
use super::theme::{self, RADIUS_LG, RADIUS_MD, RADIUS_SM};
use super::{TwirDesktopApp, format_duration};

pub const MINI_PLAYER_WIDTH: f32 = 392.;
pub const MINI_PLAYER_HEIGHT: f32 = 104.;

/// Floating always-on-top Mini-Player view synchronized with [`TwirDesktopApp`].
pub struct MiniPlayerView {
    app: WeakEntity<TwirDesktopApp>,
    _subscription: Subscription,
}

impl MiniPlayerView {
    pub fn new(app: Entity<TwirDesktopApp>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&app, |_, _, cx| {
            cx.notify();
        });
        Self {
            app: app.downgrade(),
            _subscription: subscription,
        }
    }
}

impl Render for MiniPlayerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app_entity) = self.app.upgrade() else {
            return div().size_full().bg(theme::bg_rail()).into_any_element();
        };

        let (
            title,
            subtitle,
            is_playing,
            volume,
            thumb_image,
            progress_ratio,
            time_label,
            lyric_line,
            ducking_active,
        ) = {
            let app = app_entity.read(cx);
            let title = app
                .current_title()
                .unwrap_or_else(|| "Nothing playing".to_owned());
            let is_playing = app.is_playing();
            let volume = app.effective_volume();
            let thumb = app.thumb_image.clone();
            let pos = app.live_playback_position_secs();
            let dur = app.current_duration_secs();
            let ratio = dur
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
            let lyric_line = match &app.lyrics_state {
                LyricsLoadState::Loaded { track, .. } if track.has_synced() => {
                    crate::lyrics::active_line_index(&track.synced, pos + app.lyrics_offset_secs)
                        .and_then(|idx| track.synced.get(idx))
                        .map(|line| line.text.clone())
                        .filter(|s| !s.trim().is_empty())
                }
                _ => None,
            };
            let subtitle = app
                .queue
                .first()
                .map(|q| format!("Requested by {}", q.ordered_by_display_name))
                .unwrap_or_else(|| "Twir Song Requests".to_owned());
            let ducking = app.ducking.state().is_ducking();
            (
                title, subtitle, is_playing, volume, thumb, ratio, time_label, lyric_line, ducking,
            )
        };

        let play_icon = if is_playing { "pause" } else { "play" };
        let vol_icon = if volume == 0 { "volume-x" } else { "volume-2" };

        let weak_play = self.app.clone();
        let weak_skip = self.app.clone();
        let weak_mute = self.app.clone();
        let weak_vol_down = self.app.clone();
        let weak_vol_up = self.app.clone();
        let weak_focus = self.app.clone();

        div()
            .id("mini-player-root")
            .size_full()
            .bg(theme::bg_rail())
            .border_1()
            .border_color(theme::border_popover())
            .rounded(RADIUS_LG)
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_between()
            .font_family(theme::ui_font())
            .text_color(theme::ink_primary())
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(
                div()
                    .flex_1()
                    .px_3()
                    .pt_2p5()
                    .pb_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(52.))
                            .flex_shrink_0()
                            .rounded(RADIUS_MD)
                            .bg(theme::bg_muted())
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(match thumb_image {
                                Some(image) => img(image)
                                    .size(px(52.))
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element(),
                                None => lucide("music", 20., theme::ink_muted()).into_any_element(),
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
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::ink_primary())
                                            .truncate()
                                            .child(title),
                                    )
                                    .children(ducking_active.then(|| {
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(RADIUS_SM)
                                            .bg(theme::status_warning_bg())
                                            .text_xs()
                                            .text_color(theme::status_warning_text())
                                            .child("MIC")
                                    })),
                            )
                            .child(match lyric_line {
                                Some(line) => div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::primary_soft_text())
                                    .truncate()
                                    .child(line),
                                None => div()
                                    .text_xs()
                                    .text_color(theme::ink_muted())
                                    .truncate()
                                    .child(subtitle),
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .pt_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .id("mini-play-pause")
                                                    .size(px(26.))
                                                    .rounded_full()
                                                    .bg(theme::ink_primary())
                                                    .hover(|s| s.opacity(0.9))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                        cx.stop_propagation()
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(app) = weak_play.upgrade() {
                                                            app.update(cx, |this, cx| {
                                                                this.toggle_play_pause(cx);
                                                            });
                                                        }
                                                    })
                                                    .child(lucide(
                                                        play_icon,
                                                        13.,
                                                        theme::bg_canvas(),
                                                    )),
                                            )
                                            .child(
                                                icon_btn(
                                                    "mini-skip",
                                                    "skip-forward",
                                                    26.,
                                                    13.,
                                                    false,
                                                    move |_, _, cx| {
                                                        if let Some(app) = weak_skip.upgrade() {
                                                            app.update(cx, |this, cx| {
                                                                this.skip_track();
                                                                cx.notify();
                                                            });
                                                        }
                                                    },
                                                )
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                }),
                                            )
                                            .child(
                                                icon_btn(
                                                    "mini-mute",
                                                    vol_icon,
                                                    26.,
                                                    13.,
                                                    volume == 0,
                                                    move |_, _, cx| {
                                                        if let Some(app) = weak_mute.upgrade() {
                                                            app.update(cx, |this, cx| {
                                                                this.toggle_mute(cx);
                                                            });
                                                        }
                                                    },
                                                )
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .id("mini-vol-down")
                                                    .px_1()
                                                    .h(px(22.))
                                                    .rounded(RADIUS_SM)
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(theme::bg_hover()))
                                                    .flex()
                                                    .items_center()
                                                    .text_xs()
                                                    .text_color(theme::ink_muted())
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                        cx.stop_propagation()
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(app) = weak_vol_down.upgrade() {
                                                            app.update(cx, |this, cx| {
                                                                this.adjust_volume_by(-5, cx);
                                                            });
                                                        }
                                                    })
                                                    .child("-"),
                                            )
                                            .child(
                                                div()
                                                    .font_family(theme::mono_font())
                                                    .text_xs()
                                                    .text_color(theme::ink_secondary())
                                                    .child(format!("{volume}%")),
                                            )
                                            .child(
                                                div()
                                                    .id("mini-vol-up")
                                                    .px_1()
                                                    .h(px(22.))
                                                    .rounded(RADIUS_SM)
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(theme::bg_hover()))
                                                    .flex()
                                                    .items_center()
                                                    .text_xs()
                                                    .text_color(theme::ink_muted())
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                        cx.stop_propagation()
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(app) = weak_vol_up.upgrade() {
                                                            app.update(cx, |this, cx| {
                                                                this.adjust_volume_by(5, cx);
                                                            });
                                                        }
                                                    })
                                                    .child("+"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .children((!time_label.is_empty()).then(|| {
                                                div()
                                                    .font_family(theme::mono_font())
                                                    .text_xs()
                                                    .text_color(theme::ink_muted())
                                                    .child(time_label)
                                            }))
                                            .child(
                                                icon_btn(
                                                    "mini-close",
                                                    "x",
                                                    24.,
                                                    13.,
                                                    false,
                                                    move |_, window, cx| {
                                                        if let Some(app) = weak_focus.upgrade() {
                                                            app.update(cx, |this, cx| {
                                                                this.mini_player_window = None;
                                                                cx.notify();
                                                            });
                                                        }
                                                        window.remove_window();
                                                    },
                                                )
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                }),
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(
                div().w_full().h(px(3.)).bg(theme::bg_muted()).child(
                    div()
                        .h_full()
                        .w(relative(progress_ratio))
                        .bg(theme::primary()),
                ),
            )
            .into_any_element()
    }
}
