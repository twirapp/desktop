//! Floating compact Mini-Player window with cover-driven ambient gradient,
//! hover window controls, volume wheel gestures, and clickable seek bar.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use tokio::sync::watch;

use super::TwirDesktopApp;
use super::components::lucide;
use super::theme::{self, RADIUS_LG, RADIUS_SM};

pub const MINI_PLAYER_WIDTH: f32 = 412.;
pub const MINI_PLAYER_HEIGHT: f32 = 112.;
pub const MINI_PLAYER_EDGE_MARGIN: f32 = 16.;
pub const MINI_PLAYER_CORNER_RADIUS: f32 = 12.;
pub const MINI_PLAYER_COVER_SIZE: f32 = 84.;
pub const MINI_PLAYER_VOLUME_STEP: i16 = 5;

const MIN_VISIBLE_OVERLAP_X: f32 = 48.;
const MIN_VISIBLE_OVERLAP_Y: f32 = 32.;
const POSITION_EPSILON: f32 = 0.5;
const VOLUME_FEEDBACK_DURATION: Duration = Duration::from_millis(1400);

/// Lock-free UI snapshot pushed from [`TwirDesktopApp`] so [`MiniPlayerView::render`]
/// never re-entrantly reads the parent entity during window creation or updates.
#[derive(Clone)]
pub struct MiniPlayerSnapshot {
    pub title: String,
    pub subtitle: String,
    pub is_playing: bool,
    pub has_track: bool,
    pub volume: u8,
    pub thumb_image: Option<Arc<Image>>,
    pub ambient_color: Option<Hsla>,
    pub progress_ratio: f32,
    pub duration_secs: Option<i64>,
    pub time_label: String,
    pub lyric_line: Option<String>,
    pub ducking_active: bool,
    pub is_pinned: bool,
}

impl Default for MiniPlayerSnapshot {
    fn default() -> Self {
        Self {
            title: "Nothing playing".to_owned(),
            subtitle: "Twir Song Requests".to_owned(),
            is_playing: false,
            has_track: false,
            volume: 50,
            thumb_image: None,
            ambient_color: None,
            progress_ratio: 0.0,
            duration_secs: None,
            time_label: String::new(),
            lyric_line: None,
            ducking_active: false,
            is_pinned: true,
        }
    }
}

/// Computes the default bottom-right origin inside a display's visible working area
/// inset by [`MINI_PLAYER_EDGE_MARGIN`].
pub(crate) fn default_mini_player_origin(visible_bounds: Bounds<Pixels>) -> Point<Pixels> {
    let min_x = f32::from(visible_bounds.origin.x);
    let min_y = f32::from(visible_bounds.origin.y);
    let max_x = min_x + f32::from(visible_bounds.size.width);
    let max_y = min_y + f32::from(visible_bounds.size.height);

    let x = (max_x - MINI_PLAYER_WIDTH - MINI_PLAYER_EDGE_MARGIN).max(min_x);
    let y = (max_y - MINI_PLAYER_HEIGHT - MINI_PLAYER_EDGE_MARGIN).max(min_y);
    point(px(x), px(y))
}

/// Returns `true` when placing the mini-player at `pos` keeps a usable portion
/// of the window visible within at least one connected display's working area.
pub(crate) fn is_position_visible_on_displays(
    pos: (f32, f32),
    displays: &[Bounds<Pixels>],
) -> bool {
    let (x, y) = pos;
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    let rect_right = x + MINI_PLAYER_WIDTH;
    let rect_bottom = y + MINI_PLAYER_HEIGHT;

    displays.iter().any(|bounds| {
        let left = f32::from(bounds.origin.x);
        let top = f32::from(bounds.origin.y);
        let right = left + f32::from(bounds.size.width);
        let bottom = top + f32::from(bounds.size.height);

        let overlap_w = (rect_right.min(right) - x.max(left)).max(0.0);
        let overlap_h = (rect_bottom.min(bottom) - y.max(top)).max(0.0);
        overlap_w >= MIN_VISIBLE_OVERLAP_X && overlap_h >= MIN_VISIBLE_OVERLAP_Y
    })
}

/// Resolves initial mini-player window bounds, using `saved_pos` when still visible on
/// a connected display and otherwise falling back to the bottom-right corner of the
/// preferred (or first available) display.
pub(crate) fn resolve_mini_player_bounds(
    saved_pos: Option<(f32, f32)>,
    all_visible_bounds: &[Bounds<Pixels>],
    preferred_visible_bounds: Option<Bounds<Pixels>>,
) -> Bounds<Pixels> {
    let window_size = size(px(MINI_PLAYER_WIDTH), px(MINI_PLAYER_HEIGHT));

    if let Some((x, y)) = saved_pos
        && is_position_visible_on_displays((x, y), all_visible_bounds)
    {
        return Bounds::new(point(px(x), px(y)), window_size);
    }

    if let Some(target_bounds) =
        preferred_visible_bounds.or_else(|| all_visible_bounds.first().copied())
    {
        return Bounds::new(default_mini_player_origin(target_bounds), window_size);
    }

    Bounds::new(
        point(px(MINI_PLAYER_EDGE_MARGIN), px(MINI_PLAYER_EDGE_MARGIN)),
        window_size,
    )
}

/// Filters window origins before persisting to config so Wayland's synthetic `(0, 0)`
/// unmoved origin never clobbers a saved position or writes bogus zeros.
pub(crate) fn persistable_window_position(
    current: (f32, f32),
    initial: (f32, f32),
    has_moved: bool,
) -> Option<(f32, f32)> {
    if !current.0.is_finite() || !current.1.is_finite() {
        return None;
    }
    let is_zero = current.0.abs() < POSITION_EPSILON && current.1.abs() < POSITION_EPSILON;
    let unchanged = (current.0 - initial.0).abs() < POSITION_EPSILON
        && (current.1 - initial.1).abs() < POSITION_EPSILON;

    if is_zero && (!has_moved || unchanged) {
        return None;
    }
    if unchanged && !has_moved {
        return None;
    }
    Some(current)
}

/// Computes the left-to-right background gradient stops `(left, right)` from an
/// optional cover ambient color, with a clean dark slate fallback when no cover is loaded.
pub(crate) fn mini_player_gradient_stops(ambient_color: Option<Hsla>) -> (Hsla, Hsla) {
    match ambient_color {
        Some(ambient) => {
            let left = Hsla {
                h: ambient.h,
                s: (ambient.s * 1.35).clamp(0.14, 0.48),
                l: (ambient.l * 1.12).clamp(0.15, 0.24),
                a: 1.0,
            };
            let right = Hsla {
                h: ambient.h,
                s: (ambient.s * 0.35).clamp(0.03, 0.14),
                l: (ambient.l * 0.45).clamp(0.06, 0.10),
                a: 1.0,
            };
            (left, right)
        }
        None => (Hsla::from(rgb(0x202226)), Hsla::from(rgb(0x131417))),
    }
}

/// Computes the target playback seek position in seconds for a click at `click_x`
/// along a progress bar of width `bar_width`.
pub(crate) fn calculate_seek_position(
    click_x: f32,
    bar_width: f32,
    duration_secs: Option<i64>,
) -> Option<f64> {
    let duration = duration_secs.filter(|&d| d > 0)? as f64;
    if !click_x.is_finite() || !bar_width.is_finite() || bar_width <= 0.0 {
        return None;
    }
    let ratio = (f64::from(click_x) / f64::from(bar_width)).clamp(0.0, 1.0);
    Some(ratio * duration)
}

/// Converts a vertical scroll wheel delta into a signed volume adjustment step (`±5`).
pub(crate) fn scroll_volume_delta(delta_y: f32) -> i16 {
    if !delta_y.is_finite() || delta_y.abs() < f32::EPSILON {
        return 0;
    }
    if delta_y > 0.0 {
        MINI_PLAYER_VOLUME_STEP
    } else {
        -MINI_PLAYER_VOLUME_STEP
    }
}

/// Picks the appropriate Lucide volume icon for the given `0..=100` level.
pub(crate) fn volume_icon_name(volume: u8) -> &'static str {
    match volume {
        0 => "volume-x",
        1..=50 => "volume-1",
        _ => "volume-2",
    }
}

/// Floating compact Mini-Player view synchronized with [`TwirDesktopApp`].
pub struct MiniPlayerView {
    app: WeakEntity<TwirDesktopApp>,
    snapshot_rx: watch::Receiver<MiniPlayerSnapshot>,
    is_hovered: bool,
    progress_hovered: bool,
    volume_feedback_until: Option<Instant>,
    initial_origin: (f32, f32),
    last_observed_origin: (f32, f32),
    has_moved: bool,
    _subscriptions: Vec<Subscription>,
}

impl MiniPlayerView {
    pub fn new(
        app: Entity<TwirDesktopApp>,
        snapshot_rx: watch::Receiver<MiniPlayerSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let origin = window.window_bounds().get_bounds().origin;
        let initial_origin = (f32::from(origin.x), f32::from(origin.y));

        let app_sub = cx.observe(&app, |_, _, cx| {
            cx.notify();
        });
        let bounds_sub = cx.observe_window_bounds(window, |this, window, _cx| {
            this.record_window_bounds(window);
        });

        let weak_view = cx.weak_entity();
        let weak_app = app.downgrade();
        let this_window_id = window.window_handle().window_id();
        window.on_window_should_close(cx, move |window, cx| {
            let persist_pos = weak_view
                .read_with(cx, |view, _| view.current_persistable_position(window))
                .ok()
                .flatten();
            if let Some(app_entity) = weak_app.upgrade() {
                app_entity.update(cx, |this, cx| {
                    if let Some(pos) = persist_pos {
                        this.persist_mini_player_position(pos);
                    }
                    if this
                        .mini_player_window
                        .as_ref()
                        .is_some_and(|h| h.window_id() == this_window_id)
                    {
                        this.mini_player_window = None;
                        cx.notify();
                    }
                });
            }
            true
        });

        Self {
            app: app.downgrade(),
            snapshot_rx,
            is_hovered: false,
            progress_hovered: false,
            volume_feedback_until: None,
            initial_origin,
            last_observed_origin: initial_origin,
            has_moved: false,
            _subscriptions: vec![app_sub, bounds_sub],
        }
    }

    fn record_window_bounds(&mut self, window: &Window) {
        let origin = window.window_bounds().get_bounds().origin;
        let current = (f32::from(origin.x), f32::from(origin.y));
        if !current.0.is_finite() || !current.1.is_finite() {
            return;
        }
        let dx = (current.0 - self.last_observed_origin.0).abs();
        let dy = (current.1 - self.last_observed_origin.1).abs();
        if dx > POSITION_EPSILON || dy > POSITION_EPSILON {
            let is_zero = current.0.abs() < POSITION_EPSILON && current.1.abs() < POSITION_EPSILON;
            let initial_non_zero = self.initial_origin.0.abs() >= POSITION_EPSILON
                || self.initial_origin.1.abs() >= POSITION_EPSILON;
            if !is_zero || self.has_moved || initial_non_zero {
                self.has_moved = true;
                self.last_observed_origin = current;
            }
        }
    }

    pub(crate) fn current_persistable_position(&self, window: &Window) -> Option<(f32, f32)> {
        let origin = window.window_bounds().get_bounds().origin;
        let current = (f32::from(origin.x), f32::from(origin.y));
        persistable_window_position(current, self.initial_origin, self.has_moved).or_else(|| {
            self.has_moved
                .then(|| {
                    persistable_window_position(
                        self.last_observed_origin,
                        self.initial_origin,
                        true,
                    )
                })
                .flatten()
        })
    }

    pub(crate) fn current_reopen_origin(&self, window: &Window) -> Option<(f32, f32)> {
        let origin = window.window_bounds().get_bounds().origin;
        let current = (f32::from(origin.x), f32::from(origin.y));
        if !current.0.is_finite() || !current.1.is_finite() {
            return None;
        }
        let is_zero = current.0.abs() < POSITION_EPSILON && current.1.abs() < POSITION_EPSILON;
        if is_zero && !self.has_moved {
            return None;
        }
        Some(current)
    }

    fn is_volume_feedback_active(&self) -> bool {
        self.volume_feedback_until
            .is_some_and(|until| Instant::now() < until)
    }

    fn trigger_volume_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta_y = f32::from(event.delta.pixel_delta(px(16.)).y);
        let step = scroll_volume_delta(delta_y);
        if step == 0 {
            return;
        }
        self.volume_feedback_until = Some(Instant::now() + VOLUME_FEEDBACK_DURATION);
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |this, cx| {
                this.adjust_volume_by(step, cx);
            });
        }
        cx.notify();
    }

    fn render_window_controls(&self, is_pinned: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let pin_icon = if is_pinned { "pin" } else { "pin-off" };
        let pin_tip: SharedString = if is_pinned {
            "Unpin from top".into()
        } else {
            "Pin always on top".into()
        };
        let pin_color = if is_pinned {
            theme::ink_primary()
        } else {
            Hsla::from(rgb(0xffffff)).opacity(0.58)
        };

        div()
            .id("mini-window-controls")
            .absolute()
            .top(px(8.))
            .right(px(8.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(Hsla::from(rgb(0x0b0b0d)).opacity(0.76))
            .border_1()
            .border_color(Hsla::from(rgb(0xffffff)).opacity(0.10))
            .flex()
            .items_center()
            .gap(px(2.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("mini-pin")
                    .size(px(24.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(Hsla::from(rgb(0xffffff)).opacity(0.14)))
                    .tooltip(move |window, cx| Tooltip::new(pin_tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let persist_pos = this.current_persistable_position(window);
                        let reopen_origin = this.current_reopen_origin(window);
                        if let Some(app) = this.app.upgrade() {
                            app.update(cx, |app, cx| {
                                app.toggle_mini_player_pin(persist_pos, reopen_origin, cx);
                            });
                        }
                    }))
                    .child(lucide(pin_icon, 12., pin_color)),
            )
            .child(
                div()
                    .id("mini-expand")
                    .size(px(24.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(Hsla::from(rgb(0xffffff)).opacity(0.14)))
                    .tooltip(|window, cx| Tooltip::new("Return to main window").build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let persist_pos = this.current_persistable_position(window);
                        if let Some(app) = this.app.upgrade() {
                            app.update(cx, |app, cx| {
                                app.expand_from_mini_player(persist_pos, cx);
                            });
                        }
                    }))
                    .child(lucide(
                        "maximize-2",
                        12.,
                        Hsla::from(rgb(0xffffff)).opacity(0.84),
                    )),
            )
            .child(
                div()
                    .id("mini-close")
                    .size(px(24.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(rgb(0xc42b1c)))
                    .tooltip(|window, cx| Tooltip::new("Close Mini-Player").build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let persist_pos = this.current_persistable_position(window);
                        let window_id = window.window_handle().window_id();
                        if let Some(app) = this.app.upgrade() {
                            app.update(cx, |app, cx| {
                                if let Some(pos) = persist_pos {
                                    app.persist_mini_player_position(pos);
                                }
                                if app
                                    .mini_player_window
                                    .as_ref()
                                    .is_some_and(|h| h.window_id() == window_id)
                                {
                                    app.mini_player_window = None;
                                    cx.notify();
                                }
                            });
                        }
                        window.remove_window();
                    }))
                    .child(lucide("x", 13., Hsla::from(rgb(0xffffff)).opacity(0.88))),
            )
    }
}

impl Render for MiniPlayerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.snapshot_rx.borrow().clone();
        let (grad_left, grad_right) = mini_player_gradient_stops(snap.ambient_color);

        let play_icon = if snap.is_playing { "pause" } else { "play" };
        let play_tip: SharedString = if snap.is_playing {
            "Pause".into()
        } else {
            "Play".into()
        };
        let vol_icon = volume_icon_name(snap.volume);
        let vol_tip: SharedString = format!(
            "Volume: {}% (click to {}, scroll to adjust)",
            snap.volume,
            if snap.volume == 0 { "unmute" } else { "mute" }
        )
        .into();
        let show_volume_pct =
            self.is_hovered || snap.volume == 0 || self.is_volume_feedback_active();
        let can_restart = snap.has_track;
        let can_seek = snap.duration_secs.is_some_and(|d| d > 0);
        let duration_secs = snap.duration_secs;
        let progress_ratio = snap.progress_ratio.clamp(0.0, 1.0);

        let weak_restart = self.app.clone();
        let weak_play = self.app.clone();
        let weak_skip = self.app.clone();
        let weak_mute = self.app.clone();
        let weak_seek = self.app.clone();

        let restart_btn = {
            let icon_color = if can_restart {
                Hsla::from(rgb(0xffffff)).opacity(0.84)
            } else {
                Hsla::from(rgb(0xffffff)).opacity(0.28)
            };
            let tip: SharedString = if can_restart {
                "Restart track".into()
            } else {
                "Nothing playing".into()
            };
            let btn = div()
                .id("mini-restart")
                .size(px(28.))
                .rounded_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(lucide("skip-back", 15., icon_color));

            if can_restart {
                btn.cursor_pointer()
                    .hover(|s| s.bg(Hsla::from(rgb(0xffffff)).opacity(0.12)))
                    .on_click(move |_, _, cx| {
                        if let Some(app) = weak_restart.upgrade() {
                            app.update(cx, |this, cx| {
                                this.seek_to(0.0, cx);
                            });
                        }
                    })
            } else {
                btn
            }
        };

        let play_pause_btn = div()
            .id("mini-play-pause")
            .size(px(36.))
            .rounded_full()
            .bg(rgb(0xffffff))
            .hover(|s| s.bg(Hsla::from(rgb(0xffffff)).opacity(0.88)))
            .cursor_pointer()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |window, cx| Tooltip::new(play_tip.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                if let Some(app) = weak_play.upgrade() {
                    app.update(cx, |this, cx| {
                        this.toggle_play_pause(cx);
                    });
                }
            })
            .child(
                div()
                    .ml(if snap.is_playing { px(0.) } else { px(1.5) })
                    .child(lucide(play_icon, 16., rgb(0x111111).into())),
            );

        let skip_btn = div()
            .id("mini-skip")
            .size(px(28.))
            .rounded_full()
            .cursor_pointer()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .hover(|s| s.bg(Hsla::from(rgb(0xffffff)).opacity(0.12)))
            .tooltip(|window, cx| Tooltip::new("Skip track").build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                if let Some(app) = weak_skip.upgrade() {
                    app.update(cx, |this, cx| {
                        this.skip_track();
                        cx.notify();
                    });
                }
            })
            .child(lucide(
                "skip-forward",
                15.,
                Hsla::from(rgb(0xffffff)).opacity(0.84),
            ));

        let volume_btn = div()
            .id("mini-volume")
            .h(px(28.))
            .min_w(px(28.))
            .px(if show_volume_pct { px(7.) } else { px(0.) })
            .rounded_full()
            .cursor_pointer()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .hover(|s| s.bg(Hsla::from(rgb(0xffffff)).opacity(0.12)))
            .tooltip(move |window, cx| Tooltip::new(vol_tip.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                this.trigger_volume_scroll(event, cx);
            }))
            .on_click(move |_, _, cx| {
                if let Some(app) = weak_mute.upgrade() {
                    app.update(cx, |this, cx| {
                        this.toggle_mute(cx);
                    });
                }
            })
            .child(lucide(
                vol_icon,
                15.,
                if snap.volume == 0 {
                    theme::status_danger_text()
                } else {
                    Hsla::from(rgb(0xffffff)).opacity(0.84)
                },
            ))
            .children(show_volume_pct.then(|| {
                div()
                    .font_family(theme::mono_font())
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if snap.volume == 0 {
                        theme::status_danger_text()
                    } else {
                        Hsla::from(rgb(0xffffff)).opacity(0.76)
                    })
                    .child(format!("{}%", snap.volume))
            }));

        let progress_bar = {
            let mut bar = div()
                .id("mini-progress-bar")
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(10.))
                .flex()
                .flex_col()
                .justify_end()
                .cursor(if can_seek {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::Arrow
                })
                .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                    if this.progress_hovered != *hovered {
                        this.progress_hovered = *hovered;
                        cx.notify();
                    }
                }))
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    cx.stop_propagation();
                    let viewport_w = f32::from(window.viewport_size().width);
                    let bar_width = if viewport_w > 0.0 {
                        viewport_w
                    } else {
                        MINI_PLAYER_WIDTH
                    };
                    if let Some(target_secs) = calculate_seek_position(
                        f32::from(event.position.x),
                        bar_width,
                        duration_secs,
                    ) && let Some(app) = weak_seek.upgrade()
                    {
                        app.update(cx, |this, cx| {
                            this.seek_to(target_secs, cx);
                        });
                    }
                })
                .child(
                    div()
                        .w_full()
                        .h(if self.progress_hovered && can_seek {
                            px(4.)
                        } else {
                            px(3.)
                        })
                        .bg(Hsla::from(rgb(0xffffff)).opacity(0.14))
                        .child(div().h_full().w(relative(progress_ratio)).bg(
                            if self.progress_hovered && can_seek {
                                theme::primary_hover()
                            } else {
                                theme::primary()
                            },
                        )),
                );
            if !snap.time_label.is_empty() {
                let seek_tip: SharedString = format!("{} · Click to seek", snap.time_label).into();
                bar =
                    bar.tooltip(move |window, cx| Tooltip::new(seek_tip.clone()).build(window, cx));
            }
            bar
        };

        div()
            .id("mini-player-root")
            .window_control_area(WindowControlArea::Drag)
            .relative()
            .size_full()
            .bg(linear_gradient(
                100.0,
                linear_color_stop(grad_left, 0.0),
                linear_color_stop(grad_right, 1.0),
            ))
            .border_1()
            .border_color(Hsla::from(rgb(0xffffff)).opacity(0.12))
            .rounded(px(MINI_PLAYER_CORNER_RADIUS))
            .overflow_hidden()
            .font_family(theme::ui_font())
            .text_color(theme::ink_primary())
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                if this.is_hovered != *hovered {
                    this.is_hovered = *hovered;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if event.click_count >= 2 {
                        cx.stop_propagation();
                        let persist_pos = this.current_persistable_position(window);
                        if let Some(app) = this.app.upgrade() {
                            app.update(cx, |app, cx| {
                                app.expand_from_mini_player(persist_pos, cx);
                            });
                        }
                    } else {
                        // Starts native dragging on macOS/Wayland/X11; on Windows
                        // `start_window_move()` is a no-op and leaving propagation open lets
                        // `WM_NCLBUTTONDOWN` over `WindowControlArea::Drag` (`HTCAPTION`) drag.
                        window.start_window_move();
                    }
                }),
            )
            .child(
                div()
                    .size_full()
                    .px(px(14.))
                    .pt(px(12.))
                    .pb(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .child(
                        div()
                            .id("mini-cover-art")
                            .size(px(MINI_PLAYER_COVER_SIZE))
                            .flex_shrink_0()
                            .rounded(RADIUS_LG)
                            .bg(Hsla::from(rgb(0x000000)).opacity(0.32))
                            .shadow(theme::media_shadow())
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                                this.trigger_volume_scroll(event, cx);
                            }))
                            .child(match snap.thumb_image {
                                Some(image) => img(image)
                                    .size(px(MINI_PLAYER_COVER_SIZE))
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element(),
                                None => {
                                    lucide("music", 28., Hsla::from(rgb(0xffffff)).opacity(0.45))
                                        .into_any_element()
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(MINI_PLAYER_COVER_SIZE))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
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
                                                    .text_size(px(14.))
                                                    .line_height(px(18.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme::ink_primary())
                                                    .truncate()
                                                    .child(snap.title),
                                            )
                                            .children(snap.ducking_active.then(|| {
                                                div()
                                                    .px_1p5()
                                                    .py(px(1.))
                                                    .flex_shrink_0()
                                                    .rounded(RADIUS_SM)
                                                    .bg(theme::status_warning_bg())
                                                    .text_size(px(10.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme::status_warning_text())
                                                    .child("MIC")
                                            })),
                                    )
                                    .child(match snap.lyric_line {
                                        Some(line) => div()
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.84))
                                            .truncate()
                                            .child(line),
                                        None => div()
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .text_color(Hsla::from(rgb(0xffffff)).opacity(0.62))
                                            .truncate()
                                            .child(snap.subtitle),
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(8.))
                                    .child(restart_btn)
                                    .child(play_pause_btn)
                                    .child(skip_btn)
                                    .child(volume_btn),
                            ),
                    ),
            )
            .children(
                self.is_hovered
                    .then(|| self.render_window_controls(snap.is_pinned, cx)),
            )
            .child(progress_bar)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, Hsla, Pixels, point, px, size};

    use super::{
        MINI_PLAYER_EDGE_MARGIN, MINI_PLAYER_HEIGHT, MINI_PLAYER_VOLUME_STEP, MINI_PLAYER_WIDTH,
        calculate_seek_position, default_mini_player_origin, is_position_visible_on_displays,
        mini_player_gradient_stops, persistable_window_position, resolve_mini_player_bounds,
        scroll_volume_delta, volume_icon_name,
    };

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn default_origin_places_card_in_bottom_right_with_margin() {
        let primary = rect(0.0, 0.0, 1920.0, 1040.0);
        let origin = default_mini_player_origin(primary);
        assert_eq!(
            f32::from(origin.x),
            1920.0 - MINI_PLAYER_WIDTH - MINI_PLAYER_EDGE_MARGIN
        );
        assert_eq!(
            f32::from(origin.y),
            1040.0 - MINI_PLAYER_HEIGHT - MINI_PLAYER_EDGE_MARGIN
        );

        // Secondary monitor offset with top panel inset.
        let secondary = rect(1920.0, 32.0, 2560.0, 1408.0);
        let sec_origin = default_mini_player_origin(secondary);
        assert_eq!(
            f32::from(sec_origin.x),
            1920.0 + 2560.0 - MINI_PLAYER_WIDTH - MINI_PLAYER_EDGE_MARGIN
        );
        assert_eq!(
            f32::from(sec_origin.y),
            32.0 + 1408.0 - MINI_PLAYER_HEIGHT - MINI_PLAYER_EDGE_MARGIN
        );
    }

    #[test]
    fn saved_position_validation_and_disconnected_monitor_fallback() {
        let primary = rect(0.0, 0.0, 1920.0, 1040.0);
        let secondary = rect(1920.0, 0.0, 2560.0, 1440.0);

        // Saved position on secondary monitor is kept while secondary is connected.
        let saved_on_secondary = (2400.0, 900.0);
        assert!(is_position_visible_on_displays(
            saved_on_secondary,
            &[primary, secondary]
        ));
        let resolved_connected = resolve_mini_player_bounds(
            Some(saved_on_secondary),
            &[primary, secondary],
            Some(primary),
        );
        assert_eq!(f32::from(resolved_connected.origin.x), 2400.0);
        assert_eq!(f32::from(resolved_connected.origin.y), 900.0);
        assert_eq!(f32::from(resolved_connected.size.width), MINI_PLAYER_WIDTH);
        assert_eq!(
            f32::from(resolved_connected.size.height),
            MINI_PLAYER_HEIGHT
        );

        // Once the secondary monitor is disconnected, fallback moves to primary bottom-right.
        assert!(!is_position_visible_on_displays(
            saved_on_secondary,
            &[primary]
        ));
        let resolved_disconnected =
            resolve_mini_player_bounds(Some(saved_on_secondary), &[primary], Some(primary));
        let expected_fallback = default_mini_player_origin(primary);
        assert_eq!(resolved_disconnected.origin, expected_fallback);

        // Non-finite coordinates are always rejected.
        assert!(!is_position_visible_on_displays(
            (f32::NAN, 100.0),
            &[primary]
        ));
        assert!(!is_position_visible_on_displays(
            (100.0, f32::INFINITY),
            &[primary]
        ));
    }

    #[test]
    fn wayland_zero_origin_is_not_persisted_unless_moved() {
        // Unmoved (0, 0) reported on Wayland must not overwrite saved position.
        assert_eq!(
            persistable_window_position((0.0, 0.0), (0.0, 0.0), false),
            None
        );
        // Unmoved non-zero initial origin also needs no rewrite.
        assert_eq!(
            persistable_window_position((1492.0, 912.0), (1492.0, 912.0), false),
            None
        );
        // Dragging to a real screen coordinate persists it.
        assert_eq!(
            persistable_window_position((640.0, 420.0), (1492.0, 912.0), true),
            Some((640.0, 420.0))
        );
        // Explicitly dragging from a non-zero origin to top-left (0, 0) persists (0, 0).
        assert_eq!(
            persistable_window_position((0.0, 0.0), (1492.0, 912.0), true),
            Some((0.0, 0.0))
        );
    }

    #[test]
    fn gradient_stops_derive_warm_dark_ramp_from_ambient_and_fallback_when_none() {
        let ambient = Hsla {
            h: 0.02,
            s: 0.28,
            l: 0.18,
            a: 1.0,
        };
        let (left, right) = mini_player_gradient_stops(Some(ambient));
        assert!((left.h - ambient.h).abs() < 1e-5);
        assert!((right.h - ambient.h).abs() < 1e-5);
        assert!(left.l > right.l);
        assert!(left.s > right.s);
        assert!((0.15..=0.24).contains(&left.l));
        assert!((0.06..=0.10).contains(&right.l));
        assert_eq!(left.a, 1.0);
        assert_eq!(right.a, 1.0);

        let (fb_left, fb_right) = mini_player_gradient_stops(None);
        assert!(fb_left.l > fb_right.l);
        assert_eq!(fb_left.a, 1.0);
        assert_eq!(fb_right.a, 1.0);
    }

    #[test]
    fn seek_position_maps_click_ratio_and_handles_invalid_inputs() {
        assert_eq!(
            calculate_seek_position(0.0, MINI_PLAYER_WIDTH, Some(200)),
            Some(0.0)
        );
        assert_eq!(
            calculate_seek_position(MINI_PLAYER_WIDTH * 0.5, MINI_PLAYER_WIDTH, Some(200)),
            Some(100.0)
        );
        assert_eq!(
            calculate_seek_position(MINI_PLAYER_WIDTH, MINI_PLAYER_WIDTH, Some(200)),
            Some(200.0)
        );
        // Clamped outside bounds.
        assert_eq!(
            calculate_seek_position(-20.0, MINI_PLAYER_WIDTH, Some(200)),
            Some(0.0)
        );
        assert_eq!(
            calculate_seek_position(MINI_PLAYER_WIDTH + 50.0, MINI_PLAYER_WIDTH, Some(200)),
            Some(200.0)
        );
        // Invalid durations or bar widths return None.
        assert_eq!(
            calculate_seek_position(100.0, MINI_PLAYER_WIDTH, None),
            None
        );
        assert_eq!(
            calculate_seek_position(100.0, MINI_PLAYER_WIDTH, Some(0)),
            None
        );
        assert_eq!(
            calculate_seek_position(100.0, MINI_PLAYER_WIDTH, Some(-10)),
            None
        );
        assert_eq!(calculate_seek_position(100.0, 0.0, Some(200)), None);
        assert_eq!(
            calculate_seek_position(f32::NAN, MINI_PLAYER_WIDTH, Some(200)),
            None
        );
    }

    #[test]
    fn scroll_delta_and_volume_icons_map_expected_values() {
        assert_eq!(scroll_volume_delta(16.0), MINI_PLAYER_VOLUME_STEP);
        assert_eq!(scroll_volume_delta(-16.0), -MINI_PLAYER_VOLUME_STEP);
        assert_eq!(scroll_volume_delta(0.0), 0);
        assert_eq!(scroll_volume_delta(f32::NAN), 0);

        assert_eq!(volume_icon_name(0), "volume-x");
        assert_eq!(volume_icon_name(1), "volume-1");
        assert_eq!(volume_icon_name(50), "volume-1");
        assert_eq!(volume_icon_name(51), "volume-2");
        assert_eq!(volume_icon_name(100), "volume-2");
    }
}
