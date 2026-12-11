//! Standalone, resizable, adaptive floating Quick Actions deck window.
//!
//! Automatically adapts its column count to the current window width (`1`..=`4` columns),
//! supports always-on-top pinning, inline action customization, and persists position + size.

use std::time::Duration;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use tokio::sync::watch;

use crate::config::QuickActionKind;

use super::TwirDesktopApp;
use super::components::lucide;
use super::theme::{self, RADIUS_LG, RADIUS_MD, RADIUS_SM};

pub const QUICK_POPUP_DEFAULT_WIDTH: f32 = 380.;
pub const QUICK_POPUP_DEFAULT_HEIGHT: f32 = 228.;
pub const QUICK_POPUP_MIN_WIDTH: f32 = 216.;
pub const QUICK_POPUP_MIN_HEIGHT: f32 = 124.;
const QUICK_POPUP_EDGE_MARGIN: f32 = 18.;
const MIN_VISIBLE_OVERLAP: f32 = 48.;
const POSITION_EPSILON: f32 = 0.5;

/// Computes responsive grid columns for the Quick Actions popup based on viewport width.
pub fn quick_actions_columns(width: f32, action_count: usize) -> usize {
    let max_cols = if width < 320. {
        1
    } else if width < 520. {
        2
    } else if width < 720. {
        3
    } else {
        4
    };
    max_cols.min(action_count.max(1))
}

/// Lock-free UI snapshot pushed from [`TwirDesktopApp`] into [`QuickActionsPopupView`].
#[derive(Clone)]
pub struct QuickActionsSnapshot {
    pub actions: Vec<QuickActionKind>,
    pub sr_enabled: bool,
    pub queue_len: usize,
    pub auto_ducking_enabled: bool,
    pub ducking_active: bool,
    pub ducking_level: u8,
    pub mic_rms: f32,
    pub mic_threshold: f32,
    pub volume: u8,
    pub preset_game: u8,
    pub preset_chat: u8,
    pub brb_minutes: i32,
    pub brb_busy: bool,
    pub video_enabled: bool,
    pub mini_player_open: bool,
    pub lyrics_open: bool,
    pub is_pinned: bool,
    pub ambient_color: Option<Hsla>,
    pub adaptive_tint: bool,
}

impl Default for QuickActionsSnapshot {
    fn default() -> Self {
        Self {
            actions: crate::config::default_quick_actions(),
            sr_enabled: false,
            queue_len: 0,
            auto_ducking_enabled: false,
            ducking_active: false,
            ducking_level: 35,
            mic_rms: 0.0,
            mic_threshold: 0.05,
            volume: 50,
            preset_game: 25,
            preset_chat: 55,
            brb_minutes: 5,
            brb_busy: false,
            video_enabled: true,
            mini_player_open: false,
            lyrics_open: false,
            is_pinned: true,
            ambient_color: None,
            adaptive_tint: true,
        }
    }
}

/// Resolves initial bounds for the Quick Actions popup window.
pub(crate) fn resolve_quick_actions_bounds(
    saved_pos: Option<(f32, f32)>,
    saved_size: Option<(f32, f32)>,
    all_visible_bounds: &[Bounds<Pixels>],
    preferred_visible_bounds: Option<Bounds<Pixels>>,
) -> Bounds<Pixels> {
    let (w, h) = saved_size
        .map(|(w, h)| {
            (
                w.clamp(QUICK_POPUP_MIN_WIDTH, 960.),
                h.clamp(QUICK_POPUP_MIN_HEIGHT, 640.),
            )
        })
        .unwrap_or((QUICK_POPUP_DEFAULT_WIDTH, QUICK_POPUP_DEFAULT_HEIGHT));
    let win_size = size(px(w), px(h));

    if let Some((x, y)) = saved_pos
        && x.is_finite()
        && y.is_finite()
        && all_visible_bounds.iter().any(|b| {
            let left = f32::from(b.origin.x);
            let top = f32::from(b.origin.y);
            let right = left + f32::from(b.size.width);
            let bottom = top + f32::from(b.size.height);
            (x + w).min(right) - x.max(left) >= MIN_VISIBLE_OVERLAP
                && (y + h).min(bottom) - y.max(top) >= MIN_VISIBLE_OVERLAP
        })
    {
        return Bounds::new(point(px(x), px(y)), win_size);
    }

    if let Some(b) = preferred_visible_bounds.or_else(|| all_visible_bounds.first().copied()) {
        let min_x = f32::from(b.origin.x);
        let min_y = f32::from(b.origin.y);
        let max_x = min_x + f32::from(b.size.width);
        let max_y = min_y + f32::from(b.size.height);
        let x = (max_x - w - QUICK_POPUP_EDGE_MARGIN).max(min_x);
        let y = (max_y - h - 148.).max(min_y + QUICK_POPUP_EDGE_MARGIN);
        return Bounds::new(point(px(x), px(y)), win_size);
    }

    Bounds::new(
        point(px(QUICK_POPUP_EDGE_MARGIN), px(QUICK_POPUP_EDGE_MARGIN)),
        win_size,
    )
}

/// Renders one calm, monochrome quick-action tile shared between the Broadcast Stage
/// and the standalone adaptive Quick Actions popup.
pub(crate) fn render_quick_action_tile(
    id: impl Into<ElementId>,
    action: QuickActionKind,
    snap: &QuickActionsSnapshot,
    compact: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (value_label, sub_left, sub_right, active, green_dot, show_vu) = match action {
        QuickActionKind::AcceptRequests => (
            if snap.sr_enabled { "On" } else { "Off" }.to_owned(),
            if snap.sr_enabled {
                "Chat !sr"
            } else {
                "Paused"
            }
            .to_owned(),
            format!("{} queued", snap.queue_len),
            snap.sr_enabled,
            snap.sr_enabled,
            false,
        ),
        QuickActionKind::AutoDucking => (
            if snap.auto_ducking_enabled {
                format!("{}%", snap.ducking_level)
            } else {
                "Off".to_owned()
            },
            if snap.ducking_active {
                "Ducking"
            } else if snap.auto_ducking_enabled {
                "Listening"
            } else {
                "Disabled"
            }
            .to_owned(),
            String::new(),
            snap.auto_ducking_enabled,
            snap.ducking_active,
            snap.auto_ducking_enabled,
        ),
        QuickActionKind::VolumePreset => {
            let is_game = snap.volume <= snap.preset_game.saturating_add(4);
            let (cur, next) = if is_game {
                (
                    format!("{}%", snap.preset_game),
                    format!("Game · next {}%", snap.preset_chat),
                )
            } else {
                (
                    format!("{}%", snap.preset_chat),
                    format!("Chat · next {}%", snap.preset_game),
                )
            };
            (cur, next, String::new(), !is_game, false, false)
        }
        QuickActionKind::BrbTimer => (
            if snap.brb_busy {
                "…".to_owned()
            } else {
                format!("{}m", snap.brb_minutes)
            },
            "Twir overlay".to_owned(),
            "Start".to_owned(),
            snap.brb_busy,
            false,
            false,
        ),
        QuickActionKind::ToggleVideo => (
            if snap.video_enabled { "On" } else { "Off" }.to_owned(),
            "Local H.264".to_owned(),
            String::new(),
            snap.video_enabled,
            snap.video_enabled,
            false,
        ),
        QuickActionKind::ToggleMute => {
            let muted = snap.volume == 0;
            (
                if muted {
                    "Muted".to_owned()
                } else {
                    format!("{}%", snap.volume)
                },
                if muted {
                    "Click to restore"
                } else {
                    "Instant mute"
                }
                .to_owned(),
                String::new(),
                muted,
                false,
                false,
            )
        }
        QuickActionKind::SkipTrack => (
            "Skip".to_owned(),
            "Advance queue".to_owned(),
            String::new(),
            false,
            false,
            false,
        ),
        QuickActionKind::ObsOverlay => (
            "Copy URL".to_owned(),
            "OBS Browser".to_owned(),
            String::new(),
            false,
            false,
            false,
        ),
        QuickActionKind::MiniPlayer => (
            if snap.mini_player_open {
                "Open"
            } else {
                "Closed"
            }
            .to_owned(),
            "Floating window".to_owned(),
            String::new(),
            snap.mini_player_open,
            snap.mini_player_open,
            false,
        ),
        QuickActionKind::LyricsCinema => (
            if snap.lyrics_open { "Open" } else { "View" }.to_owned(),
            "Synced lyrics".to_owned(),
            String::new(),
            snap.lyrics_open,
            false,
            false,
        ),
    };

    let bg = if active {
        theme::bg_muted()
    } else {
        theme::bg_card()
    };
    let border = if active {
        theme::border_control()
    } else {
        theme::border_hairline()
    };

    let vu_ratio = (snap.mic_rms / 0.25).clamp(0.0, 1.0);
    let thresh_ratio = (snap.mic_threshold / 0.25).clamp(0.04, 0.96);

    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .px(if compact { px(9.) } else { px(11.) })
        .py(if compact { px(8.) } else { px(10.) })
        .rounded(RADIUS_MD)
        .bg(bg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .hover(|s| {
            s.bg(theme::bg_elevated())
                .border_color(theme::border_control())
        })
        .on_click(on_click)
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(lucide(
                            action.icon(),
                            13.,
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
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ink_primary())
                                .truncate()
                                .child(action.label()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .children(
                            green_dot.then(|| div().size(px(6.)).rounded_full().bg(rgb(0x3ddc84))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::ink_secondary())
                                .child(value_label),
                        ),
                ),
        )
        .child(if show_vu {
            div()
                .relative()
                .w_full()
                .h(px(4.))
                .mt(px(3.))
                .rounded_full()
                .bg(Hsla::from(rgb(0xffffff)).opacity(0.08))
                .overflow_hidden()
                .child(div().h_full().w(relative(vu_ratio)).rounded_full().bg(
                    if snap.ducking_active {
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
                        .w(px(1.5))
                        .bg(theme::ink_primary()),
                )
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_1p5()
                .text_xs()
                .text_color(theme::ink_muted())
                .child(div().flex_1().min_w_0().truncate().child(sub_left))
                .children((!sub_right.is_empty()).then(|| div().flex_shrink_0().child(sub_right)))
                .into_any_element()
        })
}

pub struct QuickActionsPopupView {
    app: Entity<TwirDesktopApp>,
    snapshot: QuickActionsSnapshot,
    customize_open: bool,
    initial_origin: (f32, f32),
    has_moved: bool,
    _bounds_sub: Subscription,
}

impl QuickActionsPopupView {
    pub fn new(
        app: Entity<TwirDesktopApp>,
        mut rx: watch::Receiver<QuickActionsSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = rx.borrow().clone();
        let b = window.bounds();
        let initial_origin = (f32::from(b.origin.x), f32::from(b.origin.y));

        let bounds_sub = cx.observe_window_bounds(window, |this, window, cx| {
            let b = window.bounds();
            let pos = (f32::from(b.origin.x), f32::from(b.origin.y));
            let size_pair = (f32::from(b.size.width), f32::from(b.size.height));
            if (pos.0 - this.initial_origin.0).abs() > POSITION_EPSILON
                || (pos.1 - this.initial_origin.1).abs() > POSITION_EPSILON
            {
                this.has_moved = true;
            }
            let persist_pos = this.has_moved.then_some(pos);
            let app = this.app.clone();
            cx.defer(move |cx| {
                app.update(cx, |app, _| {
                    app.persist_quick_actions_popup_geometry(persist_pos, Some(size_pair));
                });
            });
            cx.notify();
        });

        let app_for_close = app.clone();
        window.on_window_should_close(cx, move |window, cx| {
            let b = window.bounds();
            let size_pair = (f32::from(b.size.width), f32::from(b.size.height));
            let app = app_for_close.clone();
            cx.defer(move |cx| {
                app.update(cx, |app, cx| {
                    app.persist_quick_actions_popup_geometry(None, Some(size_pair));
                    app.quick_actions_popup_window = None;
                    cx.notify();
                });
            });
            true
        });

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let latest = if rx.has_changed().unwrap_or(false) {
                    Some(rx.borrow_and_update().clone())
                } else {
                    None
                };
                if let Some(next) = latest {
                    let alive = this.update(cx, |view, cx| {
                        view.snapshot = next;
                        cx.notify();
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();

        Self {
            app,
            snapshot,
            customize_open: false,
            initial_origin,
            has_moved: false,
            _bounds_sub: bounds_sub,
        }
    }

    pub fn current_geometry(&self, window: &Window) -> (Option<(f32, f32)>, (f32, f32)) {
        let b = window.bounds();
        let pos = (f32::from(b.origin.x), f32::from(b.origin.y));
        let size_pair = (f32::from(b.size.width), f32::from(b.size.height));
        (self.has_moved.then_some(pos), size_pair)
    }

    fn render_customize_panel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let enabled = &self.snapshot.actions;
        let mut list = div()
            .id("qa-popup-customize-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();

        for action in QuickActionKind::ALL {
            let is_on = enabled.contains(&action);
            let app = self.app.clone();
            list = list.child(
                div()
                    .id(("qa-pop-toggle", action as usize))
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
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_elevated()))
                    .on_click(move |_, _, cx| {
                        app.update(cx, |app, cx| {
                            app.toggle_quick_action(action, cx);
                        });
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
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
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if is_on {
                                        theme::ink_primary()
                                    } else {
                                        theme::ink_secondary()
                                    })
                                    .child(action.label()),
                            ),
                    )
                    .child(lucide(
                        if is_on { "check" } else { "plus" },
                        13.,
                        if is_on {
                            theme::ink_primary()
                        } else {
                            theme::ink_muted()
                        },
                    )),
            );
        }

        let _ = cx;
        list
    }
}

impl Render for QuickActionsPopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vp_w = f32::from(window.viewport_size().width);
        let compact = vp_w < 300.;
        let actions = &self.snapshot.actions;
        let cols = quick_actions_columns(vp_w, actions.len());

        let header = div()
            .w_full()
            .h(px(34.))
            .px_2p5()
            .border_b_1()
            .border_color(theme::border_hairline())
            .bg(theme::bg_rail())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .id("qa-popup-drag-area")
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_grab()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.start_window_move();
                    })
                    .child(lucide("grip-horizontal", 13., theme::ink_muted()))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink_primary())
                            .truncate()
                            .child("Quick Actions"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("qa-popup-customize-btn")
                            .size(px(24.))
                            .rounded(RADIUS_SM)
                            .bg(if self.customize_open {
                                theme::bg_elevated()
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .hover(|s| s.bg(theme::bg_muted()))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|w, cx| Tooltip::new("Customize quick actions").build(w, cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.customize_open = !this.customize_open;
                                cx.notify();
                            }))
                            .child(lucide(
                                if self.customize_open {
                                    "check"
                                } else {
                                    "sliders-horizontal"
                                },
                                13.,
                                theme::ink_secondary(),
                            )),
                    )
                    .child({
                        let pinned = self.snapshot.is_pinned;
                        let app = self.app.clone();
                        div()
                            .id("qa-popup-pin-btn")
                            .size(px(24.))
                            .rounded(RADIUS_SM)
                            .bg(if pinned {
                                theme::bg_muted()
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .hover(|s| s.bg(theme::bg_elevated()))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(move |w, cx| {
                                Tooltip::new(if pinned {
                                    "Unpin from top"
                                } else {
                                    "Pin always on top"
                                })
                                .build(w, cx)
                            })
                            .on_click(move |_, window, cx| {
                                let b = window.bounds();
                                let origin = (f32::from(b.origin.x), f32::from(b.origin.y));
                                let size_pair = (f32::from(b.size.width), f32::from(b.size.height));
                                app.update(cx, |app, cx| {
                                    app.toggle_quick_actions_popup_pin(
                                        Some(origin),
                                        Some(size_pair),
                                        cx,
                                    );
                                });
                            })
                            .child(lucide(
                                if pinned { "pin" } else { "pin-off" },
                                13.,
                                if pinned {
                                    theme::ink_primary()
                                } else {
                                    theme::ink_muted()
                                },
                            ))
                    })
                    .child({
                        let app = self.app.clone();
                        div()
                            .id("qa-popup-close-btn")
                            .size(px(24.))
                            .rounded(RADIUS_SM)
                            .hover(|s| s.bg(theme::bg_muted()))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(|w, cx| Tooltip::new("Close popup").build(w, cx))
                            .on_click(move |_, window, cx| {
                                let b = window.bounds();
                                let size_pair = (f32::from(b.size.width), f32::from(b.size.height));
                                app.update(cx, |app, cx| {
                                    app.persist_quick_actions_popup_geometry(None, Some(size_pair));
                                    app.quick_actions_popup_window = None;
                                    cx.notify();
                                });
                                window.remove_window();
                            })
                            .child(lucide("x", 13., theme::ink_secondary()))
                    }),
            );

        let body: AnyElement = if self.customize_open {
            self.render_customize_panel(cx).into_any_element()
        } else if actions.is_empty() {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_xs()
                .text_color(theme::ink_muted())
                .child("No quick actions enabled.")
                .child(
                    div()
                        .id("qa-popup-empty-add")
                        .px_2p5()
                        .py_1()
                        .rounded(RADIUS_SM)
                        .bg(theme::bg_muted())
                        .text_color(theme::ink_primary())
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.customize_open = true;
                            cx.notify();
                        }))
                        .child("Choose actions"),
                )
                .into_any_element()
        } else {
            let mut grid = div()
                .id("qa-popup-grid-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2();

            for (row_idx, chunk) in actions.chunks(cols).enumerate() {
                let mut row = div().w_full().flex().items_stretch().gap_2();
                for (col_idx, &action) in chunk.iter().enumerate() {
                    let app = self.app.clone();
                    row = row.child(render_quick_action_tile(
                        ("qa-pop-tile", row_idx * 16 + col_idx),
                        action,
                        &self.snapshot,
                        compact,
                        move |_, _, cx| {
                            app.update(cx, |app, cx| {
                                app.trigger_quick_action(action, cx);
                            });
                        },
                    ));
                }
                for _ in chunk.len()..cols {
                    row = row.child(div().flex_1().min_w_0());
                }
                grid = grid.child(row);
            }
            grid.into_any_element()
        };

        div()
            .size_full()
            .font_family(theme::ui_font())
            .rounded(RADIUS_LG)
            .border_1()
            .border_color(theme::border_control())
            .bg(theme::stage_ambient_gradient(
                self.snapshot.ambient_color,
                self.snapshot.adaptive_tint,
            ))
            .text_color(theme::ink_primary())
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_2p5()
                    .flex()
                    .flex_col()
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, point, px, size};

    use super::{
        QUICK_POPUP_MIN_HEIGHT, QUICK_POPUP_MIN_WIDTH, quick_actions_columns,
        resolve_quick_actions_bounds,
    };

    #[test]
    fn quick_actions_columns_scales_adaptively() {
        assert_eq!(quick_actions_columns(240., 6), 1);
        assert_eq!(quick_actions_columns(380., 6), 2);
        assert_eq!(quick_actions_columns(580., 6), 3);
        assert_eq!(quick_actions_columns(820., 6), 4);
        assert_eq!(quick_actions_columns(820., 2), 2);
        assert_eq!(quick_actions_columns(240., 0), 1);
    }

    #[test]
    fn resolve_bounds_clamps_saved_size_and_falls_back_offscreen() {
        let display = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)));
        let b = resolve_quick_actions_bounds(
            Some((9999., 9999.)),
            Some((120., 80.)),
            &[display],
            Some(display),
        );
        assert_eq!(f32::from(b.size.width), QUICK_POPUP_MIN_WIDTH);
        assert_eq!(f32::from(b.size.height), QUICK_POPUP_MIN_HEIGHT);
        assert!(f32::from(b.origin.x) < 1920.);
    }
}
