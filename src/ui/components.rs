//! Custom native GPUI UI primitives matching Twir Dashboard Beta 1:1.
//!
//! Mirrors `web/layers/dashboard/assets/css/dashboard-beta.css`, `betaButtonVariants`,
//! `Input.vue`, `Switch.vue`, `BetaSwitchCard.vue`, and `BetaEmptyState.vue`:
//! - Strict radii: `4px` (`RADIUS_SM`) controls/inputs/badges, `6px` (`RADIUS_MD`)
//!   switch cards/tracks/popovers/media, `8px` (`RADIUS_LG`) cards.
//! - Borderless cards & buttons (surface contrast `#111111` vs `#171717` vs `#1f1f1f` vs `#262626`);
//!   borders only on structural dividers (`#1f1f1f`), popovers (`#2e2e2e`), and unchecked switches.

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

use super::theme::{self, RADIUS_LG, RADIUS_MD, RADIUS_SM};

/// Renders a crisp Lucide SVG icon bundled in `gpui-kit-assets`.
pub fn lucide(name: &'static str, size_px: f32, color: Hsla) -> Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
}

/// Beta-styled text input (`h-8 rounded bg-muted px-2.5 py-1 text-xs border-transparent`).
pub fn beta_input(state: &Entity<InputState>) -> Input {
    Input::new(state)
        .h(px(32.))
        .px(px(10.))
        .py(px(4.))
        .rounded(RADIUS_SM)
        .bg(theme::bg_muted())
        .text_xs()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

/// Soft translucent pill badge matching Twir Beta status colors (`rounded` = 4px).
pub fn pill_badge(label: impl Into<SharedString>, tone: BadgeTone, dot: bool) -> Div {
    let (bg, fg, dot_color) = match tone {
        BadgeTone::Neutral => (
            theme::bg_muted(),
            theme::ink_secondary(),
            theme::ink_muted(),
        ),
        BadgeTone::Accent => (
            theme::primary_soft_bg(),
            theme::primary_soft_text(),
            theme::primary(),
        ),
        BadgeTone::Success => (
            theme::status_success_bg(),
            theme::status_success_text(),
            theme::status_success(),
        ),
        BadgeTone::Warning => (
            theme::status_warning_bg(),
            theme::status_warning_text(),
            theme::status_warning(),
        ),
        BadgeTone::Danger => (
            theme::status_danger_bg(),
            theme::status_danger_text(),
            theme::status_danger(),
        ),
    };

    div()
        .px_2()
        .py_0p5()
        .rounded(RADIUS_SM)
        .bg(bg)
        .flex()
        .items_center()
        .gap_1p5()
        .children(dot.then(|| div().size(px(6.)).rounded_full().bg(dot_color)))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.into()),
        )
}

#[derive(Debug, Clone)]
pub struct InlineFeedback {
    pub tone: BadgeTone,
    pub message: String,
}

impl InlineFeedback {
    pub fn info(message: impl Into<String>) -> Self {
        Self {
            tone: BadgeTone::Accent,
            message: message.into(),
        }
    }

    pub fn success(message: impl Into<String>) -> Self {
        Self {
            tone: BadgeTone::Success,
            message: message.into(),
        }
    }

    pub fn danger(message: impl Into<String>) -> Self {
        Self {
            tone: BadgeTone::Danger,
            message: message.into(),
        }
    }

    pub fn neutral(message: impl Into<String>) -> Self {
        Self {
            tone: BadgeTone::Neutral,
            message: message.into(),
        }
    }
}

/// Contextual inline status notice rendered right next to the controls that triggered it.
pub fn inline_feedback_banner(feedback: &InlineFeedback) -> Div {
    let (bg, fg, dot_color) = match feedback.tone {
        BadgeTone::Neutral => (
            theme::bg_muted(),
            theme::ink_secondary(),
            theme::ink_muted(),
        ),
        BadgeTone::Accent => (
            theme::primary_soft_bg(),
            theme::primary_soft_text(),
            theme::primary(),
        ),
        BadgeTone::Success => (
            theme::status_success_bg(),
            theme::status_success_text(),
            theme::status_success(),
        ),
        BadgeTone::Warning => (
            theme::status_warning_bg(),
            theme::status_warning_text(),
            theme::status_warning(),
        ),
        BadgeTone::Danger => (
            theme::status_danger_bg(),
            theme::status_danger_text(),
            theme::status_danger(),
        ),
    };

    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(RADIUS_MD)
        .bg(bg)
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .size(px(6.))
                .rounded_full()
                .flex_shrink_0()
                .bg(dot_color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(fg)
                .child(feedback.message.clone()),
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtnVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

/// Default Beta button (`h-8 px-3 gap-1.5 rounded border-0 text-xs font-medium`).
pub fn action_btn<E: Into<ElementId>>(
    id: E,
    variant: BtnVariant,
    icon_name: Option<&'static str>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    action_btn_sized(id, variant, 32., px(12.), 14., icon_name, label, on_click)
}

/// Small Beta button (`size="sm"`: `h-7 px-2.5 gap-1 rounded border-0 text-xs font-medium`).
pub fn action_btn_sm<E: Into<ElementId>>(
    id: E,
    variant: BtnVariant,
    icon_name: Option<&'static str>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    action_btn_sized(id, variant, 28., px(10.), 13., icon_name, label, on_click)
}

#[allow(clippy::too_many_arguments)]
fn action_btn_sized<E: Into<ElementId>>(
    id: E,
    variant: BtnVariant,
    height_px: f32,
    pad_x: Pixels,
    icon_px: f32,
    icon_name: Option<&'static str>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label_str: SharedString = label.into();

    let (bg, hover_bg, fg) = match variant {
        BtnVariant::Primary => (
            theme::primary(),
            theme::primary_hover(),
            theme::ink_primary(),
        ),
        BtnVariant::Secondary => (
            theme::bg_muted(),
            theme::bg_elevated(),
            theme::ink_primary(),
        ),
        BtnVariant::Ghost => (
            gpui_kit::transparent_black(),
            theme::bg_hover(),
            theme::ink_secondary(),
        ),
        BtnVariant::Danger => (
            theme::status_danger_bg(),
            Hsla::from(rgb(0xfb302d)).opacity(0.22),
            theme::status_danger_text(),
        ),
    };

    div()
        .id(id.into())
        .h(px(height_px))
        .px(pad_x)
        .rounded(RADIUS_SM)
        .cursor_pointer()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .bg(bg)
        .hover(move |s| s.bg(hover_bg).text_color(theme::ink_primary()))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_click(on_click)
        .children(icon_name.map(|name| lucide(name, icon_px, fg)))
        .child(label_str)
}

/// Compact borderless icon-only button matching Beta `icon-sm` (`size-7 rounded`).
pub fn icon_btn<E: Into<ElementId>>(
    id: E,
    icon_name: &'static str,
    size_px: f32,
    icon_px: f32,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let fg = if active {
        theme::primary_soft_text()
    } else {
        theme::ink_muted()
    };
    let bg = if active {
        theme::primary_soft_bg()
    } else {
        gpui_kit::transparent_black()
    };

    div()
        .id(id.into())
        .size(px(size_px))
        .rounded(RADIUS_SM)
        .bg(bg)
        .cursor_pointer()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .hover(|s| s.bg(theme::bg_elevated()))
        .on_click(on_click)
        .child(lucide(icon_name, icon_px, fg))
}

/// Same as [`icon_btn`] with a native hover tooltip.
pub fn icon_btn_tip<E: Into<ElementId>>(
    id: E,
    icon_name: &'static str,
    size_px: f32,
    icon_px: f32,
    active: bool,
    tooltip_text: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let tip: SharedString = tooltip_text.into();
    icon_btn(id, icon_name, size_px, icon_px, active, on_click)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}

/// Exact Twir Beta pill toggle switch (`w-8 h-[18px]`, `14px` thumb, `#2f6feb` on, `#262626` off).
pub fn toggle_switch<E: Into<ElementId>>(
    id: E,
    checked: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let track = div()
        .w(px(32.))
        .h(px(18.))
        .rounded_full()
        .flex()
        .items_center()
        .bg(if checked {
            theme::primary()
        } else {
            theme::bg_elevated()
        })
        .border_1()
        .border_color(if checked {
            gpui_kit::transparent_black()
        } else {
            theme::border_control()
        })
        .child(
            div()
                .size(px(14.))
                .rounded_full()
                .bg(if checked {
                    theme::ink_primary()
                } else {
                    theme::ink_muted()
                })
                .ml(if checked { px(15.) } else { px(1.) }),
        );

    div()
        .id(id.into())
        .cursor_pointer()
        .flex_shrink_0()
        .on_click(on_click)
        .child(track)
}

/// Standalone Twir Beta switch card (`rounded-md bg-card p-3`), matching `BetaSwitchCard.vue`.
pub fn beta_switch_card<E: Into<ElementId>>(
    id: E,
    title: impl Into<SharedString>,
    description: &'static str,
    checked: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .w_full()
        .p_3()
        .rounded(RADIUS_MD)
        .bg(theme::bg_card())
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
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
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .child(description),
                ),
        )
        .child(toggle_switch(id, checked, on_click))
}

/// Clean Twir Beta section card (`rounded-lg bg-card`, header `px-4 pt-3.5 pb-3 border-b border-border`).
pub fn section_panel(
    title: &'static str,
    subtitle: Option<&'static str>,
    right_slot: Option<AnyElement>,
) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(RADIUS_LG)
        .bg(theme::bg_card())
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
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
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
                        .children(subtitle.map(|sub| {
                            div()
                                .text_xs()
                                .text_color(theme::ink_muted())
                                .truncate()
                                .child(sub)
                        })),
                )
                .children(right_slot.map(|el| div().flex_shrink_0().child(el))),
        )
}

/// Dark Beta segmented control track (`rounded-md bg-background p-0.5`).
pub fn segmented_track() -> Div {
    div()
        .p(px(2.))
        .rounded(RADIUS_MD)
        .bg(theme::bg_canvas())
        .flex()
        .items_center()
        .gap_1()
}

/// One segment inside [`segmented_track`] (`h-7 px-2.5 rounded`, active `bg-popover`).
pub fn segment_btn<E: Into<ElementId>>(
    id: E,
    icon_name: Option<&'static str>,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let fg = if active {
        theme::ink_primary()
    } else {
        theme::ink_muted()
    };

    div()
        .id(id.into())
        .h(px(28.))
        .px_2p5()
        .rounded(RADIUS_SM)
        .cursor_pointer()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1p5()
        .bg(if active {
            theme::bg_elevated()
        } else {
            gpui_kit::transparent_black()
        })
        .hover(move |s| {
            if active {
                s
            } else {
                s.text_color(theme::ink_primary())
            }
        })
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_click(on_click)
        .children(icon_name.map(|name| lucide(name, 14., fg)))
        .child(label)
}

/// Exact Twir Beta empty state block (`BetaEmptyState.vue`).
pub fn beta_empty_state(
    icon_name: &'static str,
    title: &'static str,
    description: &'static str,
) -> Div {
    div()
        .w_full()
        .px_6()
        .py_9()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(
            div()
                .size(px(36.))
                .rounded(RADIUS_MD)
                .bg(theme::bg_muted())
                .flex()
                .items_center()
                .justify_center()
                .child(lucide(icon_name, 18., theme::ink_muted())),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::ink_primary())
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .child(description),
                ),
        )
}

/// Renders an accelerator combo (e.g. `Ctrl+Shift+Space`) as crisp borderless Beta keycaps.
pub fn keycap_preview(combo: &str) -> Div {
    let trimmed = combo.trim();
    if trimmed.is_empty() {
        return div()
            .text_xs()
            .text_color(theme::ink_muted())
            .child("Unbound");
    }

    let mut row = div().flex().items_center().gap_1();
    for part in trimmed.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        row = row.child(
            div()
                .px_1p5()
                .py_0p5()
                .rounded(RADIUS_SM)
                .bg(theme::bg_muted())
                .font_family(theme::mono_font())
                .text_xs()
                .text_color(theme::ink_secondary())
                .child(part.to_owned()),
        );
    }
    row
}
