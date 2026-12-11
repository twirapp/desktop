//! Twir Dashboard Beta OAuth 2.0 PKCE sign-in card.

use std::sync::Arc;

use gpui_kit::*;

use super::TwirDesktopApp;
use super::components::{BtnVariant, action_btn, beta_input};
use super::theme::{self, RADIUS_LG, RADIUS_MD};

impl TwirDesktopApp {
    pub(crate) fn render_auth_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut card = div()
            .w_full()
            .max_w(px(440.))
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .rounded(RADIUS_LG)
            .bg(theme::bg_card())
            .border_1()
            .border_color(theme::border_hairline())
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        img(Arc::clone(&self.logo_image))
                            .size(px(36.))
                            .flex_shrink_0()
                            .rounded_full(),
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
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::ink_primary())
                                    .child("Sign in to Twir"),
                            )
                            .child(div().text_xs().text_color(theme::ink_muted()).child(
                                "Native YouTube Song Requests, global hotkeys, and Discord Listening status.",
                            )),
                    ),
            );

        if self.auth_show_advanced {
            card = card
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ink_muted())
                                .child("Twir Origin"),
                        )
                        .child(beta_input(&self.origin_input)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::ink_muted())
                                .child(
                                    "Public OAuth Client ID (callback: http://127.0.0.1/callback)",
                                ),
                        )
                        .child(beta_input(&self.client_id_input)),
                );
        }

        card = card
            .children(self.auth_error.as_ref().map(|err| {
                div()
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_MD)
                    .bg(theme::status_danger_bg())
                    .text_xs()
                    .text_color(theme::status_danger_text())
                    .child(err.clone())
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(action_btn(
                        "oauth-sign-in",
                        BtnVariant::Primary,
                        Some("external-link"),
                        if self.auth_busy {
                            "Waiting for browser..."
                        } else {
                            "Sign in with Twir"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.start_oauth_sign_in(cx);
                        }),
                    ))
                    .child(action_btn(
                        "oauth-toggle-advanced",
                        BtnVariant::Ghost,
                        None,
                        if self.auth_show_advanced {
                            "Hide advanced"
                        } else {
                            "Custom OAuth / Origin"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.auth_show_advanced = !this.auth_show_advanced;
                            cx.notify();
                        }),
                    )),
            );

        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }
}
