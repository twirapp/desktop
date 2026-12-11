//! Twir Dashboard Beta Global Hotkeys settings screen.

use gpui_kit::*;

use crate::hotkeys::{HotkeyAction, HotkeysStatus, is_linux_wayland_session};

use super::components::{
    BadgeTone, BtnVariant, action_btn, beta_input, icon_btn, keycap_preview, pill_badge,
    section_panel, toggle_switch,
};
use super::{TwirDesktopApp, theme};

impl TwirDesktopApp {
    pub(crate) fn render_hotkeys_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let header_actions = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::ink_muted())
                    .child("Saved automatically"),
            )
            .child(action_btn(
                "reset-hotkeys-defaults",
                BtnVariant::Ghost,
                Some("rotate-ccw"),
                "Reset Defaults",
                cx.listener(|this, _, window, cx| {
                    this.reset_hotkeys_defaults(window, cx);
                }),
            ))
            .into_any_element();

        let header = self.render_page_header(
            "Global Hotkeys",
            "Control playback, volume, and viewer requests from anywhere on your desktop.",
            Some(header_actions),
        );

        let status = self.hotkeys.status();
        let status_tone = match status {
            HotkeysStatus::Active(n) if *n > 0 => BadgeTone::Success,
            HotkeysStatus::Active(_) | HotkeysStatus::Disabled => BadgeTone::Neutral,
            HotkeysStatus::Unavailable(_) => BadgeTone::Warning,
        };

        let platform_note: Option<&'static str> = match status {
            HotkeysStatus::Unavailable(_) => Some(
                "Global hotkeys are unavailable in this session. On Linux, global grabs require an X11 or XWayland display.",
            ),
            HotkeysStatus::Active(_) if is_linux_wayland_session() => Some(
                "Running on Wayland via XWayland: global shortcuts capture input from XWayland windows; native Wayland windows may require compositor keybind forwarding.",
            ),
            _ => None,
        };

        let mut rows = div().flex().flex_col();
        for (idx, action) in HotkeyAction::ALL.into_iter().enumerate() {
            let is_last = idx + 1 == HotkeyAction::ALL.len();
            rows = rows.child(self.render_hotkey_row(action, is_last, cx));
        }

        let enabled = self.config.hotkeys.enabled;

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .id("hotkeys-scroll")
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
                    .child(
                        section_panel(
                            "Global Listener",
                            Some("Register OS-wide media shortcuts while Twir is in the background."),
                            Some(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(pill_badge(status.label(), status_tone, true))
                                    .child(toggle_switch(
                                        "hotkeys-enabled",
                                        enabled,
                                        cx.listener(move |this, _, _, cx| {
                                            this.toggle_hotkeys_enabled(!enabled, cx);
                                        }),
                                    ))
                                    .into_any_element(),
                            ),
                        )
                        .children(platform_note.map(|note| {
                            div()
                                .px_4()
                                .py_3()
                                .text_xs()
                                .text_color(theme::ink_muted())
                                .child(note)
                        })),
                    )
                    .child(
                        section_panel(
                            "Keybindings",
                            Some("Modifiers (Ctrl, Shift, Alt, Super/Cmd) + key, or media keys like MediaPlayPause."),
                            None,
                        )
                        .child(rows),
                    ),
            )
    }

    fn render_hotkey_row(
        &self,
        action: HotkeyAction,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let error_msg = self
            .hotkey_validation_errors
            .get(&action)
            .map(String::as_str)
            .or_else(|| self.hotkeys.binding_error(action))
            .map(ToOwned::to_owned);

        let current_combo = self.hotkey_input(action).read(cx).value().to_string();

        let mut row = div()
            .w_full()
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_4();

        if !is_last {
            row = row.border_b_1().border_color(theme::border_hairline());
        }

        row.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ink_primary())
                                .child(action.label()),
                        )
                        .child(keycap_preview(&current_combo)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::ink_muted())
                        .child(action.description()),
                )
                .children(error_msg.map(|err| {
                    div()
                        .pt_0p5()
                        .text_xs()
                        .text_color(theme::status_danger_text())
                        .child(err)
                })),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .w(px(210.))
                        .child(beta_input(self.hotkey_input(action))),
                )
                .child(icon_btn(
                    ("clear-hotkey", action.index()),
                    "x",
                    28.,
                    14.,
                    false,
                    cx.listener(move |this, _, window, cx| {
                        this.clear_hotkey_input(action, window, cx);
                    }),
                )),
        )
    }
}
