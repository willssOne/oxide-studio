//! Reusable controls. Knobs, faders and meters are painted on a `canvas`
//! (cheap to redraw every frame). Knobs/faders: drag vertically, scroll wheel,
//! double-click to reset; the drag itself is handled by `Studio` (see `Param`).

use std::cell::Cell;
use std::f32::consts::PI;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, ElementId, MouseButton, PathBuilder, Pixels, Rgba, ScrollDelta,
    SharedString, Window, canvas, div, fill, point, prelude::*, px, size,
};

use super::live::{Clip, Geom, LiveGeom, Slots};
use super::theme;
use crate::ui::studio::{Param, Studio};

/// Shared cell holding an element's last painted bounds (window coordinates).
/// Use with [`track_bounds`] to convert mouse positions into element-local coordinates.
pub type BoundsCell = Rc<Cell<Bounds<Pixels>>>;

/// An invisible, absolutely positioned full-size canvas that records its parent's
/// bounds into `cell` every frame. Put it as a child of a `.relative()` element.
pub fn track_bounds(cell: &BoundsCell) -> impl IntoElement {
    let cell = cell.clone();
    canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {})
        .absolute()
        .size_full()
}

/// Mouse position relative to `cell`'s origin, as plain f32 (x, y).
pub fn local_pos(cell: &BoundsCell, position: gpui::Point<Pixels>) -> (f32, f32) {
    let b = cell.get();
    (
        f32::from(position.x - b.origin.x),
        f32::from(position.y - b.origin.y),
    )
}

pub fn scroll_lines(delta: &ScrollDelta) -> f32 {
    match delta {
        ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
        ScrollDelta::Lines(l) => l.y,
    }
}

fn attach_param_handlers(
    el: gpui::Stateful<gpui::Div>,
    param: Param,
    cx: &mut Context<Studio>,
) -> gpui::Stateful<gpui::Div> {
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
            if ev.click_count >= 2 {
                let d = Studio::param_default(param);
                this.set_param(param, d, cx);
            } else {
                this.begin_drag(param, ev.position.y.into(), cx);
            }
            cx.stop_propagation();
        }),
    )
    .on_scroll_wheel(
        cx.listener(move |this, ev: &gpui::ScrollWheelEvent, _, cx| {
            let fine = if ev.modifiers.shift { 0.002 } else { 0.02 };
            this.nudge_param(param, scroll_lines(&ev.delta) * fine, cx);
            this.show_param_hint(param, cx);
            cx.stop_propagation();
        }),
    )
    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
        if *hovered {
            this.show_param_hint(param, cx);
        }
    }))
}

/// Rotary knob of `diameter` px for `param`, arc colored `color`.
/// Bipolar params (pan, pitch) draw from the center.
pub fn knob(
    studio: &Studio,
    id: impl Into<ElementId>,
    param: Param,
    diameter: f32,
    color: Rgba,
    cx: &mut Context<Studio>,
) -> AnyElement {
    let v = studio.param_value01(param).clamp(0.0, 1.0);
    let bipolar = Studio::param_bipolar(param);
    let active = studio.is_dragging(param);
    let el = div()
        .id(id.into())
        .size(px(diameter))
        .flex_none()
        .cursor_ns_resize()
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| paint_knob(window, b, v, bipolar, color, active),
            )
            .size_full(),
        );
    attach_param_handlers(el, param, cx).into_any_element()
}

/// Knob with a small caption under it.
pub fn labeled_knob(
    studio: &Studio,
    id: impl Into<ElementId>,
    param: Param,
    label: impl Into<SharedString>,
    color: Rgba,
    cx: &mut Context<Studio>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(3.0))
        .child(knob(studio, id, param, 30.0, color, cx))
        .child(
            div()
                .text_size(px(10.0))
                .text_color(theme::text_dim())
                .child(label.into()),
        )
        .into_any_element()
}

fn paint_knob(
    window: &mut Window,
    b: Bounds<Pixels>,
    v: f32,
    bipolar: bool,
    color: Rgba,
    active: bool,
) {
    let d = f32::from(b.size.width.min(b.size.height));
    let c = point(
        f32::from(b.origin.x) + f32::from(b.size.width) / 2.0,
        f32::from(b.origin.y) + f32::from(b.size.height) / 2.0,
    );
    let r = d / 2.0 - 2.0;
    // body
    let body = Bounds::new(
        point(px(c.x - r + 3.0), px(c.y - r + 3.0)),
        size(px((r - 3.0) * 2.0), px((r - 3.0) * 2.0)),
    );
    window.paint_quad(
        fill(body, theme::vgradient(theme::raised_hover(), theme::well()))
            .corner_radii(px(r))
            .border_widths(px(1.0))
            .border_color(theme::border_strong()),
    );
    // arcs: 270° sweep from 135° to 405°
    let start = 0.75 * PI;
    let sweep = 1.5 * PI;
    let arc = |from: f32, to: f32, width: f32, col: Rgba, window: &mut Window| {
        if (to - from).abs() < 0.001 {
            return;
        }
        let steps = ((to - from).abs() / 0.12).ceil().max(2.0) as usize;
        let mut pb = PathBuilder::stroke(px(width));
        for i in 0..=steps {
            let a = from + (to - from) * i as f32 / steps as f32;
            let p = point(px(c.x + r * a.cos()), px(c.y + r * a.sin()));
            if i == 0 {
                pb.move_to(p);
            } else {
                pb.line_to(p);
            }
        }
        if let Ok(path) = pb.build() {
            window.paint_path(path, col);
        }
    };
    arc(start, start + sweep, 2.5, theme::well(), window);
    let val_a = start + sweep * v;
    let from = if bipolar { start + sweep * 0.5 } else { start };
    let col = if active {
        theme::shade(color, 0.25)
    } else {
        color
    };
    arc(from.min(val_a), from.max(val_a), 2.5, col, window);
    // pointer
    let inner = r - 5.0;
    let mut pb = PathBuilder::stroke(px(2.0));
    pb.move_to(point(
        px(c.x + inner * 0.35 * val_a.cos()),
        px(c.y + inner * 0.35 * val_a.sin()),
    ));
    pb.line_to(point(
        px(c.x + inner * val_a.cos()),
        px(c.y + inner * val_a.sin()),
    ));
    if let Ok(path) = pb.build() {
        window.paint_path(path, theme::text());
    }
}

/// Vertical fader `height` px tall for `param`.
pub fn fader(
    studio: &Studio,
    id: impl Into<ElementId>,
    param: Param,
    height: f32,
    color: Rgba,
    cx: &mut Context<Studio>,
) -> AnyElement {
    let v = studio.param_value01(param).clamp(0.0, 1.0);
    let active = studio.is_dragging(param);
    let el = div()
        .id(id.into())
        .w(px(22.0))
        .h(px(height))
        .flex_none()
        .cursor_ns_resize()
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let x = f32::from(b.origin.x);
                    let y = f32::from(b.origin.y);
                    let w = f32::from(b.size.width);
                    let h = f32::from(b.size.height);
                    let cap_h = 12.0;
                    let travel = h - cap_h;
                    let cap_y = y + travel * (1.0 - v);
                    // track
                    window.paint_quad(
                        fill(
                            Bounds::new(point(px(x + w / 2.0 - 2.0), px(y)), size(px(4.0), px(h))),
                            theme::well(),
                        )
                        .corner_radii(px(2.0)),
                    );
                    // filled part
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(px(x + w / 2.0 - 2.0), px(cap_y + cap_h / 2.0)),
                                size(px(4.0), px(y + h - cap_y - cap_h / 2.0)),
                            ),
                            theme::with_alpha(color, 0.75),
                        )
                        .corner_radii(px(2.0)),
                    );
                    // unity tick (for 0..1.25 ranges unity sits at 80%)
                    // cap
                    let cap_col = if active {
                        theme::shade(color, 0.1)
                    } else {
                        theme::raised_hover()
                    };
                    window.paint_quad(
                        fill(
                            Bounds::new(point(px(x), px(cap_y)), size(px(w), px(cap_h))),
                            theme::vgradient(
                                theme::shade(cap_col, 0.15),
                                theme::shade(cap_col, -0.2),
                            ),
                        )
                        .corner_radii(px(3.0))
                        .border_widths(px(1.0))
                        .border_color(theme::border_strong()),
                    );
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(x + 3.0), px(cap_y + cap_h / 2.0 - 0.5)),
                            size(px(w - 6.0), px(1.0)),
                        ),
                        theme::text(),
                    ));
                },
            )
            .size_full(),
        );
    attach_param_handlers(el, param, cx).into_any_element()
}

/// Stereo level meter `height` px tall. `levels` linear 0..~1, `hold` peak-hold levels.
pub fn meter(levels: [f32; 2], hold: [f32; 2], width: f32, height: f32) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| paint_meter(window, b, levels, hold),
    )
    .w(px(width))
    .h(px(height))
    .flex_none()
    .into_any_element()
}

/// An empty meter that records where it was painted; the live overlay fills it in.
pub fn meter_slot(slots: &Geom, index: usize, width: f32, height: f32) -> AnyElement {
    let geom = slots.clone();
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            geom.meters.set(index, Clip::capture(b, window));
            paint_meter(window, b, [0.0; 2], [0.0; 2]);
        },
    )
    .w(px(width))
    .h(px(height))
    .flex_none()
    .into_any_element()
}

/// Stereo peak meter with hold lines, in `b`.
pub fn paint_meter(window: &mut Window, b: Bounds<Pixels>, levels: [f32; 2], hold: [f32; 2]) {
            let x = f32::from(b.origin.x);
            let y = f32::from(b.origin.y);
            let h = f32::from(b.size.height);
            let bar_w = (f32::from(b.size.width) - 1.0) / 2.0;
            for ch in 0..2 {
                let bx = x + ch as f32 * (bar_w + 1.0);
                window.paint_quad(fill(
                    Bounds::new(point(px(bx), px(y)), size(px(bar_w), px(h))),
                    theme::well(),
                ));
                let l = meter_scale(levels[ch]);
                if l > 0.002 {
                    let top = y + h * (1.0 - l);
                    let col = if l > 0.95 {
                        theme::red()
                    } else if l > 0.8 {
                        theme::yellow()
                    } else {
                        theme::green()
                    };
                    window.paint_quad(fill(
                        Bounds::new(point(px(bx), px(top)), size(px(bar_w), px(y + h - top))),
                        theme::vgradient(col, theme::shade(col, -0.45)),
                    ));
                }
                let hl = meter_scale(hold[ch]);
                if hl > 0.01 {
                    let hy = y + h * (1.0 - hl);
                    window.paint_quad(fill(
                        Bounds::new(point(px(bx), px(hy)), size(px(bar_w), px(1.5))),
                        if hl > 0.95 {
                            theme::red()
                        } else {
                            theme::text()
                        },
                    ));
                }
            }
}

/// Maps linear amplitude to a 0..1 meter height (dB scale, -48 dB floor).
pub fn meter_scale(level: f32) -> f32 {
    if level <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * level.log10();
    ((db + 48.0) / 48.0).clamp(0.0, 1.0)
}

/// Small round activity LED.
/// An unlit LED that records where it was painted into `slots`; the live overlay lights it.
pub fn led_slot(slots: &Geom, pick: fn(&LiveGeom) -> &Slots, index: usize, color: Rgba) -> AnyElement {
    let geom = slots.clone();
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            pick(&geom).set(index, Clip::capture(b, window));
            paint_led(window, b, 0.0, color);
        },
    )
    .size(px(7.0))
    .flex_none()
    .into_any_element()
}

pub fn paint_led(window: &mut Window, b: Bounds<Pixels>, level: f32, color: Rgba) {
    let l = level.clamp(0.0, 1.0);
    window.paint_quad(
        fill(b, theme::mix(theme::well(), color, (l * 3.0).min(1.0)))
            .corner_radii(px(3.5))
            .border_widths(px(1.0))
            .border_color(theme::border_strong()),
    );
}

/// Oscilloscope of `samples` drawn in a well.
pub fn scope(samples: Vec<f32>, width: f32, height: f32, color: Rgba) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let x = f32::from(b.origin.x);
            let y = f32::from(b.origin.y);
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            window.paint_quad(
                fill(b, theme::well())
                    .corner_radii(px(4.0))
                    .border_widths(px(1.0))
                    .border_color(theme::border()),
            );
            window.paint_quad(fill(
                Bounds::new(
                    point(px(x + 2.0), px(y + h / 2.0)),
                    size(px(w - 4.0), px(1.0)),
                ),
                theme::grid_line(),
            ));
            if samples.len() < 2 {
                return;
            }
            // trigger on a rising zero crossing for a stable picture
            let half = samples.len() / 2;
            let start = (1..half)
                .find(|&i| samples[i - 1] <= 0.0 && samples[i] > 0.0)
                .unwrap_or(0);
            let view = &samples[start..start + half];
            let mut pb = PathBuilder::stroke(px(1.5));
            let n = (w as usize).max(2);
            for i in 0..n {
                let s = view[i * view.len() / n];
                let p = point(
                    px(x + 2.0 + i as f32 * (w - 4.0) / n as f32),
                    px(y + h / 2.0 - s.clamp(-1.0, 1.0) * (h / 2.0 - 3.0)),
                );
                if i == 0 {
                    pb.move_to(p);
                } else {
                    pb.line_to(p);
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(width))
    .h(px(height))
    .flex_none()
    .into_any_element()
}

/// Standard button. `active` = toggled on. Attach `.on_click(...)`.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .text_size(px(theme::TEXT_XS))
        .cursor_pointer()
        .border_1()
        .when(active, |d| {
            d.border_color(theme::accent())
                .bg(theme::vgradient(
                    theme::shade(theme::accent_dim(), 0.12),
                    theme::accent_dim(),
                ))
                .text_color(theme::text())
        })
        .when(!active, |d| {
            d.border_color(theme::border_strong())
                .bg(theme::raised_gradient(theme::raised()))
                .text_color(theme::text_dim())
                .hover(|s| s.bg(theme::raised_hover()).text_color(theme::text()))
        })
        .active(|s| s.opacity(0.8))
        .child(label.into())
}

/// Square icon button (single glyph).
pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: impl Into<SharedString>,
    active: bool,
    active_color: Rgba,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.0))
        .flex_none()
        .rounded(px(4.0))
        .cursor_pointer()
        .border_1()
        .text_size(px(12.0))
        .when(active, |d| {
            d.border_color(active_color)
                .bg(theme::with_alpha(active_color, 0.22))
                .text_color(active_color)
        })
        .when(!active, |d| {
            d.border_color(theme::border_strong())
                .bg(theme::raised_gradient(theme::raised()))
                .text_color(theme::text_dim())
                .hover(|s| s.bg(theme::raised_hover()).text_color(theme::text()))
        })
        .active(|s| s.opacity(0.75))
        .child(glyph.into())
}

/// Panel header strip with a title; add more children for right-aligned tools after a `flex_1` spacer.
pub fn panel_header(title: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(30.0))
        .px_2()
        .bg(theme::header_gradient())
        .border_b_1()
        .border_color(theme::border())
        .text_size(px(theme::TEXT_SM))
        .text_color(theme::text())
        .child(
            div()
                .w(px(3.0))
                .h(px(14.0))
                .rounded(px(2.0))
                .bg(theme::accent()),
        )
        .child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title.into()),
        )
}

/// Small dim caption.
pub fn caption(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(10.0))
        .text_color(theme::text_faint())
        .child(text.into())
}

/// Adds a status-bar hint shown while hovering `el`.
pub fn hint(
    el: gpui::Stateful<gpui::Div>,
    text: &'static str,
    cx: &mut Context<Studio>,
) -> gpui::Stateful<gpui::Div> {
    el.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
        if *hovered {
            this.set_hint(text, cx);
        }
    }))
}
