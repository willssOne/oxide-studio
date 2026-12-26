//! Channel Rack: an FL-Studio-style step sequencer for the selected pattern.
//!
//! One row per channel: activity LED, mute/solo, pan + volume knobs, mixer
//! route, channel button, then the step grid. Each grid is ONE canvas (cheap to
//! repaint every frame); mouse handling sits on a relative wrapper around it and
//! maps positions back to steps with `step_at` / `velocity_at`.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Rgba, SharedString, Window, canvas, div, fill, point, prelude::*, px,
    size, transparent_black,
};

use crate::ui::live::Changed;

use super::{theme, widgets};
use crate::project::{Category, DEFAULT_PITCH, Instrument, Pattern, Step};
use crate::ui::studio::{MenuItem, Param, RenameTarget, Studio};

/// Channel row height.
const ROW_H: f32 = 30.0;
const STEP_W: f32 = 22.0;
const STEP_H: f32 = 24.0;
/// Top edge of the step rectangles inside a row.
const STEP_Y: f32 = (ROW_H - STEP_H) / 2.0;
/// Distance between neighbouring steps of one beat group (22 px step + 3 px gap).
const STEP_PITCH: f32 = STEP_W + 3.0;
/// Distance between the first steps of two beat groups (4 steps + 8 px gap).
const GROUP_PITCH: f32 = 4.0 * STEP_PITCH + 5.0;
/// Channel name button width.
const NAME_W: f32 = 130.0;
/// Width of a row's columns left of the grid (used for the scroll content width).
const FIXED_W: f32 = 330.0;

/// What the step grids show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RackView {
    /// On/off steps, tinted by velocity.
    #[default]
    Steps,
    /// Velocity bars for the active steps.
    Velocity,
}

/// A stroke started in one channel's grid. Moves within that row keep applying it.
#[derive(Clone, Copy, Debug)]
struct GridDrag {
    channel: usize,
    /// Velocity stroke: the vertical position sets the velocity of the step under the cursor.
    velocity: bool,
    /// Value written to every step the stroke crosses (false erases).
    on: bool,
}

/// UI-only state for this panel (add fields as needed; must stay Default).
#[derive(Default)]
pub struct ChannelRackState {
    pub view: RackView,
    /// Last painted bounds of each row's step grid, for mouse hit-testing.
    grid_bounds: Vec<widgets::BoundsCell>,
    drag: Option<GridDrag>,
}

/// Everything one grid canvas needs for a frame, copied out of the project.
pub(super) struct RowPaint {
    steps: Vec<Step>,
    color: Rgba,
    velocity_view: bool,
    /// (step under the playhead, glow 0..=1) when playing in Pattern mode.
    head: Option<(usize, f32)>,
}

// ---------------------------------------------------------------- geometry

/// X offset of step `s` inside a grid.
fn step_x(s: usize) -> f32 {
    (s / 4) as f32 * GROUP_PITCH + (s % 4) as f32 * STEP_PITCH
}

fn grid_width(len: usize) -> f32 {
    if len == 0 {
        0.0
    } else {
        step_x(len - 1) + STEP_W
    }
}

/// Step under a local x position (inverse of `step_x`), if it is inside `len` steps.
fn step_at(x: f32, len: usize) -> Option<usize> {
    if x < 0.0 {
        return None;
    }
    let group = (x / GROUP_PITCH) as usize;
    let within = x - group as f32 * GROUP_PITCH;
    let s = group * 4 + ((within / STEP_PITCH) as usize).min(3);
    (s < len).then_some(s)
}

/// Velocity 0..=1 for a local y inside a row (top of the step = full).
fn velocity_at(y: f32) -> f32 {
    (1.0 - (y - STEP_Y) / STEP_H).clamp(0.05, 1.0)
}

// ---------------------------------------------------------------- painting

/// Fill of an active step: the channel color tinted into the "on" white, darker for softer hits.
fn on_fill(color: Rgba, velocity: f32, glow: f32) -> Rgba {
    let tinted = theme::mix(theme::step_on(), color, 0.45);
    let c = theme::shade(tinted, -(1.0 - velocity.clamp(0.0, 1.0)) * 0.5);
    theme::mix(c, theme::step_on(), glow * 0.35)
}

/// Paints all steps of one row in a single pass.
pub(super) fn paint_row(window: &mut Window, b: Bounds<Pixels>, row: &RowPaint) {
    let ox = f32::from(b.origin.x);
    let oy = f32::from(b.origin.y) + STEP_Y;
    let rect =
        |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    for (s, st) in row.steps.iter().enumerate() {
        let x = ox + step_x(s);
        // 1.0 right as a step fires, fading to 0 over the step's duration
        let glow = row.head.filter(|(h, _)| *h == s).map_or(0.0, |(_, k)| k);
        let slot = if (s / 4) % 2 == 1 {
            theme::step_off_alt()
        } else {
            theme::step_off()
        };

        if row.velocity_view {
            window.paint_quad(fill(rect(x, oy, STEP_W, STEP_H), slot).corner_radii(px(3.0)));
            if st.on {
                let h = (STEP_H * st.velocity.clamp(0.0, 1.0)).max(2.0);
                let c = theme::mix(row.color, theme::step_on(), glow * 0.35);
                let bar = rect(x, oy + STEP_H - h, STEP_W, h);
                window.paint_quad(
                    fill(
                        bar,
                        theme::vgradient(theme::shade(c, 0.2), theme::shade(c, -0.25)),
                    )
                    .corner_radii(px(3.0)),
                );
            }
        } else if st.on {
            let c = on_fill(row.color, st.velocity, glow);
            window.paint_quad(
                fill(
                    rect(x, oy, STEP_W, STEP_H),
                    theme::vgradient(theme::shade(c, 0.1), theme::shade(c, -0.12)),
                )
                .corner_radii(px(3.0)),
            );
        } else {
            window.paint_quad(
                fill(
                    rect(x, oy, STEP_W, STEP_H),
                    theme::mix(slot, row.color, glow * 0.18),
                )
                .corner_radii(px(3.0)),
            );
        }

        if glow > 0.0 {
            // wash over the playing step, then a soft halo and a crisp outline
            let head = theme::playhead();
            window.paint_quad(
                fill(
                    rect(x, oy, STEP_W, STEP_H),
                    theme::with_alpha(head, 0.12 * glow),
                )
                .corner_radii(px(3.0)),
            );
            window.paint_quad(
                fill(
                    rect(x - 3.0, oy - 3.0, STEP_W + 6.0, STEP_H + 6.0),
                    transparent_black(),
                )
                .corner_radii(px(6.0))
                .border_widths(px(2.0))
                .border_color(theme::with_alpha(head, 0.2 * glow)),
            );
            window.paint_quad(
                fill(
                    rect(x - 1.0, oy - 1.0, STEP_W + 2.0, STEP_H + 2.0),
                    transparent_black(),
                )
                .corner_radii(px(4.0))
                .border_widths(px(1.5))
                .border_color(theme::with_alpha(head, 0.9 * glow)),
            );
        }
    }
}

/// Segmented-control button (Bars, Steps/Velocity).
fn segment(
    id: (&'static str, usize),
    label: impl Into<SharedString>,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(20.0))
        .min_w(px(24.0))
        .px(px(5.0))
        .rounded(px(3.0))
        .text_size(px(10.5))
        .cursor_pointer()
        .when(active, |d| {
            d.bg(theme::accent())
                .text_color(theme::well())
                .font_weight(FontWeight::BOLD)
        })
        .when(!active, |d| {
            d.text_color(theme::text_dim())
                .hover(|s| s.bg(theme::raised_hover()).text_color(theme::text()))
        })
        .child(label.into())
}

/// Well holding a group of segments.
fn seg_group() -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(1.0))
        .p(px(2.0))
        .rounded(px(4.0))
        .bg(theme::well())
        .border_1()
        .border_color(theme::border())
}

// ---------------------------------------------------------------- menus

/// Dims a menu entry when `off` (disabled entries have no action).
fn disabled(mut item: MenuItem, off: bool) -> MenuItem {
    if off {
        item.action = None;
    }
    item
}

fn instrument_label(inst: Instrument) -> String {
    format!("{}  {}", inst.icon(), inst.name())
}

/// Every instrument, grouped by category with separators, built with `make`.
fn grouped_instruments(make: impl Fn(Instrument) -> MenuItem) -> Vec<MenuItem> {
    let mut items = Vec::new();
    for cat in Category::ALL {
        let group: Vec<Instrument> = Instrument::ALL
            .into_iter()
            .filter(|i| i.category() == cat)
            .collect();
        if group.is_empty() {
            continue;
        }
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        items.extend(group.into_iter().map(&make));
    }
    items
}

/// "+ Channel" menu: adds a channel with the chosen instrument.
fn add_channel_menu() -> Vec<MenuItem> {
    grouped_instruments(|inst| {
        MenuItem::new(instrument_label(inst), move |this, _, cx| {
            this.add_instrument(inst, cx)
        })
    })
}

impl Studio {
    pub(super) fn rack_row_paint(
        &self,
        steps: Vec<Step>,
        color: Rgba,
        head: Option<(usize, f32)>,
    ) -> RowPaint {
        RowPaint {
            steps,
            color,
            velocity_view: self.channel_rack.view == RackView::Velocity,
            head,
        }
    }

    pub fn render_channel_rack(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // one hit-test cell per channel row
        let channels = self.project.channels.len();
        self.channel_rack
            .grid_bounds
            .resize_with(channels, || Rc::new(Cell::new(Bounds::default())));

        let pat_idx = self.selected_pattern;
        let Some(pattern) = self.project.patterns.get(pat_idx) else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(theme::panel())
                .child(widgets::panel_header("Channel Rack"))
                .into_any_element();
        };
        let len = pattern.length_steps() as usize;

        let header = self.rack_header(pat_idx, pattern, cx);
        let rows: Vec<AnyElement> = (0..channels)
            .map(|i| self.rack_row(i, pattern, len, cx))
            .collect();
        let footer = self.rack_footer(cx);

        let add_row = widgets::hint(
            div()
                .id("cr-add-row")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .h(px(ROW_H))
                .mx(px(8.0))
                .my(px(3.0))
                .rounded(px(4.0))
                .border_1()
                .border_dashed()
                .border_color(theme::border_strong())
                .text_size(px(theme::TEXT_XS))
                .text_color(theme::text_faint())
                .cursor_pointer()
                .hover(|s| s.text_color(theme::text()).border_color(theme::accent()))
                .child("+ Add channel")
                .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                    this.open_context_menu(ev.position(), add_channel_menu(), cx);
                })),
            "Add a channel with an instrument",
            cx,
        );

        // rows scroll vertically; the content is at least as wide as the steps
        let content_w = FIXED_W + grid_width(len);
        let scroll = div()
            .id("cr-scroll")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(content_w))
                    .children(rows)
                    .child(add_row),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .child(header)
            .child(scroll)
            .child(footer)
            .into_any_element()
    }

    /// Up/down arrows change the selected channel.
    pub fn channel_rack_key_down(
        &mut self,
        ev: &gpui::KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return false;
        }
        let n = self.project.channels.len();
        if n == 0 {
            return false;
        }
        let cur = self.selected_channel.min(n - 1);
        match ev.keystroke.key.as_str() {
            "up" => {
                self.select_channel(cur.saturating_sub(1), cx);
                true
            }
            "down" => {
                self.select_channel((cur + 1).min(n - 1), cx);
                true
            }
            _ => false,
        }
    }

    // ------------------------------------------------------------ layout pieces

    fn rack_header(&self, pat_idx: usize, pattern: &Pattern, cx: &mut Context<Self>) -> gpui::Div {
        let name = self
            .rename_text(RenameTarget::Pattern(pat_idx))
            .unwrap_or_else(|| pattern.name.clone());
        let name_btn = widgets::hint(
            div()
                .id("cr-pattern")
                .flex()
                .items_center()
                .gap_1()
                .h(px(22.0))
                .max_w(px(200.0))
                .px(px(6.0))
                .rounded(px(4.0))
                .bg(theme::well())
                .border_1()
                .border_color(theme::border_strong())
                .cursor_pointer()
                .hover(|s| s.border_color(theme::accent()))
                .child(
                    div()
                        .flex_none()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(theme::color(pattern.color)),
                )
                .child(div().min_w_0().truncate().child(name))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.begin_rename(RenameTarget::Pattern(pat_idx), cx)
                })),
            "Pattern name · click to rename",
            cx,
        );

        let mut bars = seg_group();
        for n in [1u32, 2, 4, 8] {
            bars = bars.child(widgets::hint(
                segment(("cr-bars", n as usize), n.to_string(), pattern.bars == n).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(p) = this.project.patterns.get_mut(pat_idx) {
                            p.bars = n;
                        }
                        this.commit(cx);
                    }),
                ),
                "Pattern length in bars (16 steps per bar)",
                cx,
            ));
        }
        let bars = div()
            .flex()
            .items_center()
            .gap_1()
            .text_color(theme::text_dim())
            .child("Bars")
            .child(bars);

        let view = self.channel_rack.view;
        let views = seg_group()
            .child(widgets::hint(
                segment(("cr-view", 0), "Steps", view == RackView::Steps).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.channel_rack.view = RackView::Steps;
                        cx.changed();
                    },
                )),
                "Steps view: click and drag to paint on/off",
                cx,
            ))
            .child(widgets::hint(
                segment(("cr-view", 1), "Velocity", view == RackView::Velocity).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.channel_rack.view = RackView::Velocity;
                        cx.changed();
                    }),
                ),
                "Velocity view: drag up/down on a step to set its velocity",
                cx,
            ));

        let clear = widgets::hint(
            widgets::button("cr-clear", "Clear", false).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if let Some(p) = this.project.patterns.get_mut(pat_idx) {
                        p.steps.iter_mut().flatten().for_each(|s| s.on = false);
                    }
                    this.commit(cx);
                },
            )),
            "Turn off every step of this pattern",
            cx,
        );
        let add = widgets::hint(
            widgets::button("cr-add", "+ Channel", false).on_click(cx.listener(
                |this, ev: &ClickEvent, _, cx| {
                    this.open_context_menu(ev.position(), add_channel_menu(), cx);
                },
            )),
            "Add a channel with an instrument",
            cx,
        );

        // clip instead of spilling over neighbouring panels when the panel is narrow
        widgets::panel_header("Channel Rack")
            .overflow_hidden()
            .child(name_btn)
            .child(bars)
            .child(views)
            .child(div().flex_1())
            .child(clear)
            .child(add)
    }

    fn rack_footer(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_4()
            .h(px(44.0))
            .px_3()
            .bg(theme::panel_alt())
            .border_t_1()
            .border_color(theme::border())
            .child(widgets::labeled_knob(
                self,
                "cr-swing",
                Param::Swing,
                "Swing",
                theme::accent(),
                cx,
            ))
            .child(
                div()
                    .text_size(px(theme::TEXT_XS))
                    .text_color(theme::text_dim())
                    .child(
                        "Click/drag: paint steps · Right: erase · Double-click name: piano roll",
                    ),
            )
    }

    /// One channel row: controls on the left, the step grid, then the note badge.
    fn rack_row(
        &self,
        i: usize,
        pattern: &Pattern,
        len: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(ch) = self.project.channels.get(i) else {
            return div().into_any_element();
        };
        let Some(cell) = self.channel_rack.grid_bounds.get(i).cloned() else {
            return div().into_any_element();
        };
        let selected = self.selected_channel == i;
        let color = theme::color(ch.color);
        let green = theme::green();
        let note_count = pattern.notes.get(i).map_or(0, |n| n.len());
        let steps: Vec<Step> = pattern
            .steps
            .get(i)
            .map_or_else(Vec::new, |row| row.iter().take(len).copied().collect());

        let led = widgets::led_slot(&self.geom, |g| &g.rack_leds, i, color);

        // mute: click toggles, right-click toggles solo (yellow "S")
        let mute = widgets::hint(
            div()
                .id(("cr-mute", i))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(18.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(if ch.solo {
                    theme::yellow()
                } else if ch.muted {
                    theme::border_strong()
                } else {
                    theme::shade(green, -0.3)
                })
                .text_size(px(9.0))
                .font_weight(FontWeight::BOLD)
                .text_color(if ch.solo {
                    theme::yellow()
                } else if ch.muted {
                    theme::text_faint()
                } else {
                    theme::well()
                })
                .when(ch.muted, |d| d.bg(theme::well()))
                .when(!ch.muted, |d| {
                    d.bg(theme::vgradient(
                        theme::shade(green, 0.12),
                        theme::shade(green, -0.12),
                    ))
                })
                .cursor_pointer()
                .child(if ch.solo { "S" } else { "" })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(c) = this.project.channels.get_mut(i) {
                        c.muted = !c.muted;
                    }
                    this.commit(cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        if let Some(c) = this.project.channels.get_mut(i) {
                            c.solo = !c.solo;
                        }
                        this.commit(cx);
                    }),
                ),
            "Mute (click) · Solo (right-click)",
            cx,
        );

        let pan = widgets::knob(
            self,
            ("cr-pan", i),
            Param::ChannelPan(i),
            20.0,
            theme::text_dim(),
            cx,
        );
        let vol = widgets::knob(
            self,
            ("cr-vol", i),
            Param::ChannelVolume(i),
            20.0,
            theme::accent(),
            cx,
        );

        // mixer insert the channel is routed to
        let route = widgets::hint(
            div()
                .id(("cr-route", i))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(24.0))
                .h(px(20.0))
                .rounded(px(3.0))
                .bg(theme::well())
                .border_1()
                .border_color(theme::border())
                .text_size(px(10.5))
                .text_color(theme::text_dim())
                .cursor_pointer()
                .hover(|s| {
                    s.border_color(theme::border_strong())
                        .text_color(theme::text())
                })
                .child(ch.mixer_track.to_string())
                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    let items = this.rack_route_menu(i);
                    this.open_context_menu(ev.position(), items, cx);
                })),
            "Mixer route: click to pick the insert",
            cx,
        );

        // channel button: select + audition, double-click opens the piano roll
        let name_text = self
            .rename_text(RenameTarget::Channel(i))
            .unwrap_or_else(|| ch.name.clone());
        let name = widgets::hint(
            div()
                .id(("cr-chan", i))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.0))
                .w(px(NAME_W))
                .h(px(22.0))
                .overflow_hidden()
                .rounded(px(4.0))
                .border_1()
                .border_color(if selected {
                    theme::with_alpha(theme::accent(), 0.8)
                } else {
                    theme::border()
                })
                .when(selected, |d| {
                    d.bg(theme::vgradient(
                        theme::shade(theme::accent_dim(), 0.12),
                        theme::accent_dim(),
                    ))
                })
                .when(!selected, |d| {
                    d.bg(theme::raised_gradient(theme::raised()))
                        .hover(|s| s.border_color(theme::border_strong()))
                })
                .child(div().flex_none().w(px(3.0)).h(px(22.0)).bg(color))
                .child(
                    div()
                        .flex_none()
                        .w(px(12.0))
                        .text_color(color)
                        .child(ch.instrument.icon()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if selected {
                            theme::text()
                        } else {
                            theme::text_dim()
                        })
                        .child(name_text),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if ev.click_count >= 2 {
                            this.open_piano_roll(i, cx);
                        } else {
                            this.select_channel(i, cx);
                            this.engine.preview(i, DEFAULT_PITCH);
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        let items = this.rack_channel_menu(i);
                        this.open_context_menu(ev.position, items, cx);
                    }),
                ),
            "Click: select and audition · Double-click: piano roll · Right-click: channel menu",
            cx,
        );

        // step grid: one canvas, mouse handled on the relative wrapper
        // the playing step's glow is painted by the live overlay (see live.rs)
        let row = self.rack_row_paint(steps, color, None);
        let geom = self.geom.clone();
        let grid = div()
            .relative()
            .flex_none()
            .w(px(grid_width(len)))
            .h(px(ROW_H))
            .child(
                canvas(
                    move |b, _, _| cell.set(b),
                    move |b, _, window, _| {
                        geom.rack_rows.set(i, crate::ui::live::Clip::capture(b, window));
                        paint_row(window, b, &row)
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.rack_grid_press(i, ev, true, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.rack_grid_press(i, ev, false, cx)
                }),
            )
            .on_mouse_move(
                cx.listener(move |this, ev: &MouseMoveEvent, _, cx| this.rack_grid_move(i, ev, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.channel_rack.drag = None),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, _, _, _| this.channel_rack.drag = None),
            );

        // piano-roll note count for this pattern
        let badge = (note_count > 0).then(|| {
            widgets::hint(
                div()
                    .id(("cr-notes", i))
                    .flex()
                    .items_center()
                    .h(px(16.0))
                    .px(px(4.0))
                    .rounded(px(3.0))
                    .bg(theme::well())
                    .text_size(px(10.0))
                    .text_color(theme::text_dim())
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme::text()))
                    .child(format!("♪ {note_count}"))
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.open_piano_roll(i, cx)),
                    ),
                "Piano-roll notes in this pattern · click to open the piano roll",
                cx,
            )
        });

        let base = if i % 2 == 0 {
            theme::panel()
        } else {
            theme::panel_alt()
        };
        let bg = if selected {
            theme::mix(base, theme::accent(), 0.09)
        } else {
            base
        };

        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .h(px(ROW_H))
            .px(px(8.0))
            .bg(bg)
            .border_b_1()
            .border_color(theme::grid_line())
            .child(div().flex_none().child(led))
            .child(mute)
            .child(pan)
            .child(vol)
            .child(route)
            .child(name)
            .child(grid)
            .child(div().flex_none().w(px(40.0)).children(badge))
            .into_any_element()
    }

    // ------------------------------------------------------------ menus

    fn rack_channel_menu(&self, i: usize) -> Vec<MenuItem> {
        let count = self.project.channels.len();
        let mut items = vec![
            MenuItem::new("Piano roll", move |this, _, cx| this.open_piano_roll(i, cx)),
            MenuItem::new("Rename", move |this, _, cx| {
                this.begin_rename(RenameTarget::Channel(i), cx)
            }),
            MenuItem::new("Clone", move |this, _, cx| {
                if let Some(new) = this.project.clone_channel(i) {
                    this.selected_channel = new;
                    this.commit(cx);
                }
            }),
            disabled(
                MenuItem::new("Move up", move |this, _, cx| {
                    this.rack_shift_channel(i, -1, cx)
                }),
                i == 0,
            ),
            disabled(
                MenuItem::new("Move down", move |this, _, cx| {
                    this.rack_shift_channel(i, 1, cx)
                }),
                i + 1 >= count,
            ),
            MenuItem::separator(),
            disabled(MenuItem::new("Change instrument ▸", |_, _, _| {}), true),
        ];
        items.extend(grouped_instruments(move |inst| {
            MenuItem::new(instrument_label(inst), move |this, _, cx| {
                this.rack_set_instrument(i, inst, cx)
            })
        }));
        items.push(MenuItem::separator());
        for count in [2usize, 4, 8] {
            items.push(MenuItem::new(
                format!("Fill every {count} steps"),
                move |this, _, cx| {
                    this.rack_edit_steps(i, cx, move |s, st| {
                        if s % count == 0 {
                            st.on = true;
                        }
                    })
                },
            ));
        }
        items.push(MenuItem::new("Clear steps", move |this, _, cx| {
            this.rack_edit_steps(i, cx, |_, st| st.on = false)
        }));
        items.push(MenuItem::new("Randomize steps", move |this, _, cx| {
            this.rack_edit_steps(i, cx, |_, st| {
                st.on = fastrand::f32() < 0.3;
                if st.on {
                    st.velocity = 0.6 + 0.4 * fastrand::f32();
                }
            })
        }));
        items.push(MenuItem::separator());
        items.push(
            MenuItem::new("Delete", move |this, _, cx| this.rack_delete_channel(i, cx)).danger(),
        );
        items
    }

    /// Mixer routing: "Master" plus every insert, the current one checked.
    fn rack_route_menu(&self, i: usize) -> Vec<MenuItem> {
        let current = self.project.channels.get(i).map_or(0, |c| c.mixer_track);
        self.project
            .mixer
            .iter()
            .enumerate()
            .map(|(t, track)| {
                MenuItem::new(track.name.clone(), move |this, _, cx| {
                    if let Some(c) = this.project.channels.get_mut(i) {
                        c.mixer_track = t;
                    }
                    this.commit(cx);
                })
                .checked(t == current)
            })
            .collect()
    }

    // ------------------------------------------------------------ edits

    fn rack_pattern_len(&self) -> usize {
        self.project
            .patterns
            .get(self.selected_pattern)
            .map_or(0, |p| p.length_steps() as usize)
    }

    /// Applies `edit` to every step of channel `ch` in the selected pattern, then commits.
    fn rack_edit_steps(
        &mut self,
        ch: usize,
        cx: &mut Context<Self>,
        edit: impl Fn(usize, &mut Step),
    ) {
        let len = self.rack_pattern_len();
        if let Some(row) = self
            .project
            .patterns
            .get_mut(self.selected_pattern)
            .and_then(|p| p.steps.get_mut(ch))
        {
            for (s, st) in row.iter_mut().take(len).enumerate() {
                edit(s, st);
            }
        }
        self.commit(cx);
    }

    fn rack_shift_channel(&mut self, i: usize, delta: i32, cx: &mut Context<Self>) {
        self.selected_channel = self.project.move_channel(i, delta);
        self.commit(cx);
    }

    fn rack_set_instrument(&mut self, i: usize, inst: Instrument, cx: &mut Context<Self>) {
        if let Some(c) = self.project.channels.get_mut(i) {
            c.instrument = inst;
            c.params = inst.default_params();
        }
        self.commit(cx);
        self.engine.preview(i, DEFAULT_PITCH);
    }

    fn rack_delete_channel(&mut self, i: usize, cx: &mut Context<Self>) {
        self.project.remove_channel(i);
        if self.selected_channel > i {
            self.selected_channel -= 1;
        }
        self.selected_channel = self
            .selected_channel
            .min(self.project.channels.len().saturating_sub(1));
        self.commit(cx);
    }

    // ------------------------------------------------------------ grid mouse

    /// Press in a row's grid. Left paints (toggles and drags), right erases;
    /// in Velocity view a left press sets the velocity of the step under the cursor.
    fn rack_grid_press(
        &mut self,
        ch: usize,
        ev: &MouseDownEvent,
        left: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(cell) = self.channel_rack.grid_bounds.get(ch) else {
            return;
        };
        let (x, y) = widgets::local_pos(cell, ev.position);
        let Some(s) = step_at(x, self.rack_pattern_len()) else {
            return;
        };
        let velocity_stroke = left && self.channel_rack.view == RackView::Velocity;
        let drag = if !left {
            GridDrag {
                channel: ch,
                velocity: false,
                on: false,
            }
        } else if velocity_stroke {
            GridDrag {
                channel: ch,
                velocity: true,
                on: true,
            }
        } else {
            // a plain toggle: the stroke paints the opposite of the step it starts on
            let was_on = self
                .project
                .patterns
                .get(self.selected_pattern)
                .and_then(|p| p.steps.get(ch))
                .and_then(|r| r.get(s))
                .is_some_and(|st| st.on);
            GridDrag {
                channel: ch,
                velocity: false,
                on: !was_on,
            }
        };
        self.channel_rack.drag = Some(drag);
        self.selected_channel = ch;
        let changed = self.rack_grid_apply(drag, s, y);
        if drag.on && !velocity_stroke {
            self.engine.preview(ch, DEFAULT_PITCH);
        }
        if changed {
            self.commit(cx);
        } else {
            cx.changed();
        }
    }

    /// Drag across a row's grid. Ends the stroke when no button is held (released elsewhere).
    fn rack_grid_move(&mut self, ch: usize, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.channel_rack.drag else {
            return;
        };
        if ev.pressed_button.is_none() {
            self.channel_rack.drag = None;
            return;
        }
        if drag.channel != ch {
            return;
        }
        let Some(cell) = self.channel_rack.grid_bounds.get(ch) else {
            return;
        };
        let (x, y) = widgets::local_pos(cell, ev.position);
        let Some(s) = step_at(x, self.rack_pattern_len()) else {
            return;
        };
        if self.rack_grid_apply(drag, s, y) {
            self.commit(cx);
        }
    }

    /// Writes one stroke onto step `s`. Returns true if anything changed.
    fn rack_grid_apply(&mut self, drag: GridDrag, s: usize, y: f32) -> bool {
        let Some(step) = self
            .project
            .patterns
            .get_mut(self.selected_pattern)
            .and_then(|p| p.steps.get_mut(drag.channel))
            .and_then(|row| row.get_mut(s))
        else {
            return false;
        };
        if drag.velocity {
            let v = velocity_at(y);
            let changed = !step.on || (step.velocity - v).abs() > 0.005;
            step.on = true;
            step.velocity = v;
            changed
        } else {
            let changed = step.on != drag.on;
            step.on = drag.on;
            changed
        }
    }
}
