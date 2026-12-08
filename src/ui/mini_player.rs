//! Always-on-top compact floating Mini-Player window.

use std::sync::Arc;

use gpui_kit::*;
use tokio::sync::watch;

use super::TwirDesktopApp;
use super::components::{icon_btn, lucide};
use super::theme::{self, RADIUS_LG, RADIUS_MD, RADIUS_SM};

pub const MINI_PLAYER_WIDTH: f32 = 392.;
pub const MINI_PLAYER_HEIGHT: f32 = 104.;

/// Lock-free UI snapshot pushed from [`TwirDesktopApp`] so [`MiniPlayerView::render`]
/// never re-entrantly reads the parent entity during window creation or updates.
#[derive(Clone)]
pub struct MiniPlayerSnapshot {
    pub title: String,
    pub subtitle: String,
    pub is_playing: bool,
    pub volume: u8,
    pub thumb_image: Option<Arc<Image>>,
    pub progress_ratio: f32,
    pub time_label: String,
    pub lyric_line: Option<String>,
    pub ducking_active: bool,
}

impl Default for MiniPlayerSnapshot {
    fn default() -> Self {
        Self {
            title: "Nothing playing".to_owned(),
            subtitle: "Twir Song Requests".to_owned(),
            is_playing: false,
            volume: 50,
            thumb_image: None,
            progress_ratio: 0.0,
            time_label: String::new(),
            lyric_line: None,
            ducking_active: false,
        }
    }
}

/// Floating always-on-top Mini-Player view synchronized with [`TwirDesktopApp`].
pub struct MiniPlayerView {
    app: WeakEntity<TwirDesktopApp>,
    snapshot_rx: watch::Receiver<MiniPlayerSnapshot>,
    _subscription: Subscription,
}

impl MiniPlayerView {
    pub fn new(
        app: Entity<TwirDesktopApp>,
        snapshot_rx: watch::Receiver<MiniPlayerSnapshot>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&app, |_, _, cx| {
            cx.notify();
        });
        Self {
            app: app.downgrade(),
            snapshot_rx,
            _subscription: subscription,
        }
    }
}

impl Render for MiniPlayerView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.snapshot_rx.borrow().clone();
        let play_icon = if snap.is_playing { "pause" } else { "play" };
        let vol_icon = if snap.volume == 0 {
            "volume-x"
        } else {
            "volume-2"
        };

        let weak_play = self.app.clone();
        let weak_skip = self.app.clone();
        let weak_mute = self.app.clone();
        let weak_vol_down = self.app.clone();
        let weak_vol_up = self.app.clone();
        let weak_close = self.app.clone();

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
                            .child(match snap.thumb_image {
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
                                            .child(snap.title),
                                    )
                                    .children(snap.ducking_active.then(|| {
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
                            .child(match snap.lyric_line {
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
                                    .child(snap.subtitle),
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
                                                    snap.volume == 0,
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
                                                    .child(format!("{}%", snap.volume)),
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
                                            .children((!snap.time_label.is_empty()).then(|| {
                                                div()
                                                    .font_family(theme::mono_font())
                                                    .text_xs()
                                                    .text_color(theme::ink_muted())
                                                    .child(snap.time_label)
                                            }))
                                            .child(
                                                icon_btn(
                                                    "mini-close",
                                                    "x",
                                                    24.,
                                                    13.,
                                                    false,
                                                    move |_, window, cx| {
                                                        if let Some(app) = weak_close.upgrade() {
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
                        .w(relative(snap.progress_ratio))
                        .bg(theme::primary()),
                ),
            )
            .into_any_element()
    }
}
