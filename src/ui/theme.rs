//! Twir Dashboard Beta design tokens (1:1 with `web/layers/dashboard/assets/css/dashboard-beta.css`).

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

/// Official Twir emblem SVG (from `web/layers/dashboard/components/twir-logo.vue`).
pub const TWIR_LOGO_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 32 32">
  <g clip-path="url(#a)">
    <path fill="#fff" d="M27.3333 27.3333A16.0289 16.0289 0 0 1 16 32.0278a16.0272 16.0272 0 0 1-11.3333-4.6945A16.0282 16.0282 0 0 1-.0278 16a16.0278 16.0278 0 1 1 27.3611 11.3333Z"/>
    <path fill="url(#b)" fill-rule="evenodd" d="M21.3333 27.3333c-.2666.6667.2667 1.3334.9334 1.0667a13.8666 13.8666 0 1 0-18.8-18.5333c-.4.8.5333 1.3333 1.2 1.0666a12.4003 12.4003 0 0 1 12.9333 1.2c.2667.2667.8.2667 1.0667 0l1.2-1.3333.2666-.6667a2.267 2.267 0 0 1 1.1546-2.3815 2.2669 2.2669 0 0 1 3.3017 1.5512A2.2664 2.2664 0 0 1 22.1333 12c-.2666 0-.5333 0-.8.2667l-1.2 1.2c-.2666.2666-.2666.8 0 1.0666C22.8 18.2667 23.2 23.0667 21.3333 27.2v.1333ZM16.4 30l.5333-.2667.4-.4a10.2836 10.2836 0 0 0-15.0666-14L2 15.8667c0 2.1333.5333 4.4 1.4667 6.2666 0 .2667.1333.4 0 .5334L3.0667 28c0 .5333.4.9333.9333.9333l5.4667-.6666H10c2 1.0666 4.2667 1.6 6.6667 1.6L16.4 30ZM7.0667 19.6a2.215 2.215 0 0 0 1.5804.6156 2.2156 2.2156 0 0 0 2.0179-1.4113 2.2163 2.2163 0 0 0-.5317-2.4043A2.2158 2.2158 0 0 0 7 16.4667 2.2159 2.2159 0 0 0 7.0667 19.6Zm8.6666 5.4667a2.1678 2.1678 0 0 1-3.0666 0 2.1686 2.1686 0 0 1 0-3.0667 2.1681 2.1681 0 0 1 3.0666 0 2.1684 2.1684 0 0 1 0 3.0667Z" clip-rule="evenodd"/>
  </g>
  <defs>
    <linearGradient id="b" x1="-4" x2="33.6" y1="36.6667" y2="-1.0667" gradientUnits="userSpaceOnUse">
      <stop stop-color="#1F84FC"/>
      <stop offset="1" stop-color="#844BFF"/>
    </linearGradient>
    <clipPath id="a">
      <path fill="#fff" d="M0 0h32v32H0z"/>
    </clipPath>
  </defs>
</svg>"##;

pub fn ui_font() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        ".AppleSystemUIFont"
    }
    #[cfg(target_os = "windows")]
    {
        "Segoe UI Variable"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "Adwaita Sans"
    }
}

pub fn mono_font() -> &'static str {
    "JetBrains Mono"
}

// Radii (balanced studio scale: 6px controls/thumbs, 8px cards/inputs/tiles, 10px media/modals)
pub const RADIUS_SM: Pixels = px(6.);
pub const RADIUS_MD: Pixels = px(8.);
pub const RADIUS_LG: Pixels = px(10.);

// Surfaces (pure neutral obsidian dark — zero bluish slate)
pub fn bg_canvas() -> Hsla {
    rgb(0x0e0e0e).into()
}
pub fn bg_rail() -> Hsla {
    rgb(0x121212).into()
}
pub fn bg_card() -> Hsla {
    rgb(0x171717).into()
}
pub fn bg_dock() -> Hsla {
    rgb(0x121212).into()
}
pub fn bg_muted() -> Hsla {
    rgb(0x1f1f1f).into()
}
pub fn bg_elevated() -> Hsla {
    rgb(0x262626).into()
}
pub fn bg_hover() -> Hsla {
    Hsla::from(rgb(0x262626)).opacity(0.45)
}
pub fn bg_active_row() -> Hsla {
    rgb(0x1f1f1f).into()
}
pub fn bg_input() -> Hsla {
    rgb(0x171717).into()
}

/// Subtle adaptive top-to-bottom cover tint for the Broadcast Stage (ytm-rs style).
pub fn stage_ambient_gradient(ambient: Option<Hsla>, enabled: bool) -> Background {
    if !enabled {
        return bg_canvas().into();
    }
    let Some(mut tint) = ambient else {
        return bg_canvas().into();
    };
    tint.s = tint.s.clamp(0.18, 0.52);
    tint.l = tint.l.clamp(0.24, 0.42);
    let top = Hsla { a: 0.24, ..tint }.blend(bg_canvas());
    let mid = Hsla { a: 0.08, ..tint }.blend(bg_canvas());
    linear_gradient(
        180.,
        linear_color_stop(top, 0.0),
        linear_color_stop(mid, 0.42),
    )
}

/// Adaptive soft cover-tinted styling `(background, border, accent)` for the inline Mini-Lyrics card.
/// Falls back to a refined Twir-blue tint when the cover/video is dark or monochrome so the card
/// always stands out clearly at a glance.
pub fn mini_lyrics_card_style(ambient: Option<Hsla>) -> (Background, Hsla, Hsla) {
    let tint = ambient.filter(|c| c.s >= 0.14);
    let (h, s_top, s_bot, s_border, s_accent) = match tint {
        Some(c) => (
            c.h,
            c.s.clamp(0.26, 0.56),
            c.s.clamp(0.20, 0.46),
            c.s.clamp(0.32, 0.62),
            c.s.clamp(0.40, 0.72),
        ),
        None => (222.0 / 360.0, 0.46, 0.36, 0.58, 0.74),
    };

    let top = Hsla {
        h,
        s: s_top,
        l: 0.35,
        a: 0.26,
    }
    .blend(bg_card());
    let bottom = Hsla {
        h,
        s: s_bot,
        l: 0.17,
        a: 0.48,
    }
    .blend(bg_canvas());
    let bg = linear_gradient(
        145.,
        linear_color_stop(top, 0.0),
        linear_color_stop(bottom, 1.0),
    );
    let border = Hsla {
        h,
        s: s_border,
        l: 0.65,
        a: 0.24,
    };
    let accent = Hsla {
        h,
        s: s_accent,
        l: 0.77,
        a: 1.0,
    };
    (bg, border, accent)
}

// Borders (subtle crisp hairlines)
pub fn border_hairline() -> Hsla {
    Hsla::from(rgb(0xffffff)).opacity(0.075)
}
pub fn border_control() -> Hsla {
    Hsla::from(rgb(0xffffff)).opacity(0.13)
}
pub fn border_popover() -> Hsla {
    rgb(0x2a2a2a).into()
}

// Ink hierarchy
pub fn ink_primary() -> Hsla {
    rgb(0xf5f5f5).into()
}
pub fn ink_secondary() -> Hsla {
    rgb(0xa8a8a8).into()
}
pub fn ink_muted() -> Hsla {
    rgb(0x6e6e6e).into()
}

// Brand & semantic accents (exact Twir Beta tokens)
pub fn primary() -> Hsla {
    rgb(0x2f6feb).into()
}
pub fn primary_hover() -> Hsla {
    rgb(0x3b7df5).into()
}
pub fn primary_active() -> Hsla {
    rgb(0x255ec9).into()
}
pub fn primary_soft_bg() -> Hsla {
    Hsla::from(rgb(0x2f6feb)).opacity(0.14)
}
pub fn primary_soft_text() -> Hsla {
    rgb(0x9dc0ff).into()
}

pub fn status_success() -> Hsla {
    rgb(0x53f91e).into()
}
pub fn status_success_bg() -> Hsla {
    Hsla::from(rgb(0x53f91e)).opacity(0.14)
}
pub fn status_success_text() -> Hsla {
    rgb(0xe8ffe2).into()
}

pub fn status_warning() -> Hsla {
    rgb(0xf59e0b).into()
}
pub fn status_warning_bg() -> Hsla {
    Hsla::from(rgb(0xf59e0b)).opacity(0.14)
}
pub fn status_warning_text() -> Hsla {
    rgb(0xfde68a).into()
}

pub fn status_live() -> Hsla {
    rgb(0xff453a).into()
}

pub fn status_danger() -> Hsla {
    rgb(0xd92623).into()
}
pub fn status_danger_bg() -> Hsla {
    Hsla::from(rgb(0xfb302d)).opacity(0.14)
}
pub fn status_danger_text() -> Hsla {
    rgb(0xf87171).into()
}

/// Subtle popover elevation shadow (mirrors `--elevation-popover`).
pub fn media_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: Hsla::from(rgb(0x000000)).opacity(0.32),
        offset: point(px(0.), px(8.)),
        blur_radius: px(16.),
        spread_radius: px(-2.),
        inset: false,
    }]
}

/// Applies Twir Dashboard Beta tokens to `gpui-component`'s global [`Theme`] (used by `Input` & `Slider`).
pub fn apply_beta_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = ui_font().into();
        theme.mono_font_family = mono_font().into();
        theme.radius = RADIUS_SM;
        theme.radius_lg = RADIUS_LG;
        theme.colors.background = bg_canvas();
        theme.colors.foreground = ink_primary();
        theme.colors.sidebar = bg_rail();
        theme.colors.sidebar_foreground = ink_primary();
        theme.colors.sidebar_border = border_hairline();
        theme.colors.sidebar_accent = bg_muted();
        theme.colors.sidebar_accent_foreground = ink_primary();
        theme.colors.sidebar_primary = primary();
        theme.colors.sidebar_primary_foreground = ink_primary();
        theme.colors.secondary = bg_muted();
        theme.colors.secondary_hover = bg_elevated();
        theme.colors.secondary_active = border_popover();
        theme.colors.secondary_foreground = ink_secondary();
        theme.colors.muted = bg_muted();
        theme.colors.muted_foreground = ink_muted();
        theme.colors.popover = bg_elevated();
        theme.colors.popover_foreground = ink_primary();
        theme.colors.accent = bg_hover();
        theme.colors.accent_foreground = ink_primary();
        theme.colors.border = border_hairline();
        theme.colors.input = bg_input();
        theme.colors.ring = primary();
        theme.colors.primary = primary();
        theme.colors.primary_hover = primary_hover();
        theme.colors.primary_active = primary_active();
        theme.colors.primary_foreground = ink_primary();
        theme.colors.danger = status_danger();
        theme.colors.danger_hover = rgb(0xe53935).into();
        theme.colors.danger_active = rgb(0xb91c1c).into();
        theme.colors.danger_foreground = ink_primary();
        theme.colors.slider_bar = primary();
        theme.colors.slider_thumb = ink_primary();
        theme.colors.switch = bg_elevated();
        theme.colors.switch_thumb = ink_primary();
    });
}
