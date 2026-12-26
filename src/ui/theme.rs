//! Colors, gradients and sizes shared by every panel. Use these instead of literal colors.

use gpui::{Background, Rgba, linear_color_stop, linear_gradient, rgb};

// ---- surfaces (darkest to lightest)
/// Window background behind everything.
pub fn bg() -> Rgba {
    rgb(0x111418)
}
/// Recessed wells: grids, displays, meter tracks.
pub fn well() -> Rgba {
    rgb(0x0c0e11)
}
/// Main panel body.
pub fn panel() -> Rgba {
    rgb(0x1a1e24)
}
/// Alternating rows, headers, secondary surfaces.
pub fn panel_alt() -> Rgba {
    rgb(0x20252c)
}
/// Raised controls (buttons, clips, strips).
pub fn raised() -> Rgba {
    rgb(0x293039)
}
/// Hovered raised control.
pub fn raised_hover() -> Rgba {
    rgb(0x323a45)
}

// ---- lines
pub fn border() -> Rgba {
    rgb(0x2a3038)
}
pub fn border_strong() -> Rgba {
    rgb(0x3a434e)
}
/// Faint grid line (sixteenths).
pub fn grid_line() -> Rgba {
    rgb(0x1b2026)
}
/// Beat line.
pub fn beat_line() -> Rgba {
    rgb(0x252b33)
}
/// Bar line.
pub fn bar_line() -> Rgba {
    rgb(0x38414c)
}

// ---- text
pub fn text() -> Rgba {
    rgb(0xe8edf2)
}
pub fn text_dim() -> Rgba {
    rgb(0x8d98a5)
}
pub fn text_faint() -> Rgba {
    rgb(0x5a6470)
}

// ---- accents
/// Primary accent (orange).
pub fn accent() -> Rgba {
    rgb(0xff8a3d)
}
/// Darker accent for active backgrounds.
pub fn accent_dim() -> Rgba {
    rgb(0x5a3518)
}
pub fn green() -> Rgba {
    rgb(0x72e0a0)
}
pub fn yellow() -> Rgba {
    rgb(0xffd166)
}
pub fn red() -> Rgba {
    rgb(0xff5c7a)
}
pub fn blue() -> Rgba {
    rgb(0x4cc9f0)
}
/// Playhead line.
pub fn playhead() -> Rgba {
    rgb(0xb8f36a)
}

// ---- step sequencer
pub fn step_off() -> Rgba {
    rgb(0x2b323b)
}
/// Off step on alternate beat groups.
pub fn step_off_alt() -> Rgba {
    rgb(0x3a2e30)
}
pub fn step_on() -> Rgba {
    rgb(0xf2f5f8)
}

// ---- piano keys
pub fn white_key() -> Rgba {
    rgb(0xe4e8ec)
}
pub fn black_key() -> Rgba {
    rgb(0x1b1f24)
}

/// Converts a 0xRRGGBB project color to Rgba.
pub fn color(c: u32) -> Rgba {
    rgb(c)
}

/// Same color with alpha.
pub fn with_alpha(mut c: Rgba, a: f32) -> Rgba {
    c.a = a;
    c
}

/// Mix `a` toward `b` by `t` (0..=1).
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Lighten (t > 0) or darken (t < 0) a color.
pub fn shade(c: Rgba, t: f32) -> Rgba {
    if t >= 0.0 {
        mix(c, rgb(0xffffff), t)
    } else {
        mix(c, rgb(0x000000), -t)
    }
}

/// Vertical gradient from `top` to `bottom`.
pub fn vgradient(top: Rgba, bottom: Rgba) -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(top, 0.0),
        linear_color_stop(bottom, 1.0),
    )
}

/// Subtle raised-surface gradient for toolbars and headers.
pub fn header_gradient() -> Background {
    vgradient(rgb(0x252b33), rgb(0x1c2128))
}

/// Gradient for a raised button/clip of base color `c`.
pub fn raised_gradient(c: Rgba) -> Background {
    vgradient(shade(c, 0.08), shade(c, -0.12))
}

/// Text size helpers (px).
pub const TEXT_XS: f32 = 11.0;
pub const TEXT_SM: f32 = 12.5;
