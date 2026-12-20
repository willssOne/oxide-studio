//! Channel Settings panel: a docked, FL-style inspector for `self.selected_channel`.
//! Header (name, color, prev/next), instrument chips, envelope and filter plots with
//! knobs, tone/volume/pan, mixer routing, a mini keyboard and channel actions.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Bounds, ClickEvent, Context, Div, IntoElement,
    MouseButton, MouseDownEvent, MouseUpEvent, PathBuilder, Pixels, Rgba, Stateful, Window, canvas,
    div, ease_out_quint, fill, point, prelude::*, px, relative,
};

use crate::ui::live::Changed;

use super::{theme, widgets};
use crate::project::{
    Channel, DEFAULT_PITCH, InstParam, Instrument, SynthParams, cutoff_hz, palette_color,
};
use crate::ui::studio::{MenuItem, Param, RenameTarget, Studio};

/// Mini keyboard range: C4 (MIDI 48) to B5 (71), two octaves.
const KEY_LO: u8 = 48;
const KEY_HI: u8 = 71;
/// Palette swatches offered in the header.
const SWATCHES: usize = 10;

/// UI-only state for this panel (add fields as needed; must stay Default).
#[derive(Default)]
pub struct InspectorState {
    /// Mini-keyboard key held by the mouse; released on mouse-up or hover-out.
    mouse_note: Option<u8>,
}

impl Studio {
    pub fn render_inspector(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let content = if self.project.channels.is_empty() {
            empty_state().into_any_element()
        } else {
            // Clamp in case the selection is stale (e.g. after a delete).
            let idx = self.selected_channel.min(self.project.channels.len() - 1);
            self.channel_settings(idx, cx)
        };
        div()
            .w(px(280.0))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(widgets::panel_header("Channel Settings"))
            .child(content)
            .into_any_element()
    }

    /// Scrollable settings for channel `idx`. The body fades in whenever the channel changes.
    fn channel_settings(&mut self, idx: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(ch) = self.project.channels.get(idx).cloned() else {
            return empty_state().into_any_element();
        };
        let title = self
            .rename_text(RenameTarget::Channel(idx))
            .unwrap_or_else(|| ch.name.clone());
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .child(self.header_card(idx, &ch, title, cx))
            .child(self.instrument_grid(idx, &ch, cx))
            .child(self.envelope_section(idx, &ch, cx))
            .child(self.filter_section(idx, &ch, cx))
            .child(self.tone_section(idx, &ch, cx))
            .child(self.routing_section(idx, &ch, cx))
            .child(self.keyboard_section(idx, cx))
            .child(self.action_row(idx, cx))
            .with_animation(
                ("insp", idx),
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                |el, d| el.opacity(d),
            );
        div()
            .id("insp-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(body)
            .into_any_element()
    }

    /// Big swatch, name (click to rename), instrument and category, prev/next, color row.
    fn header_card(&self, idx: usize, ch: &Channel, title: String, cx: &mut Context<Self>) -> Div {
        let col = theme::color(ch.color);
        let prev = idx.checked_sub(1);
        let next = (idx + 1 < self.project.channels.len()).then_some(idx + 1);

        let swatches: Vec<_> = (0..SWATCHES)
            .map(|k| {
                let c = palette_color(k);
                div()
                    .id(("insp-col", k))
                    .size(px(14.0))
                    .flex_none()
                    .rounded(px(3.0))
                    .cursor_pointer()
                    .bg(theme::color(c))
                    .border_1()
                    .border_color(if c == ch.color {
                        theme::text()
                    } else {
                        theme::border_strong()
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(channel) = this.project.channels.get_mut(idx) {
                            channel.color = c;
                        }
                        this.commit(cx);
                    }))
            })
            .collect();

        let name = widgets::hint(
            div()
                .id("insp-name")
                .truncate()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_size(px(14.0))
                .cursor_pointer()
                .child(title)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.begin_rename(RenameTarget::Channel(idx), cx);
                })),
            "Click to rename",
            cx,
        );

        let big = div()
            .size(px(44.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme::shade(col, 0.3))
            .bg(theme::vgradient(
                theme::shade(col, 0.15),
                theme::shade(col, -0.2),
            ))
            .text_size(px(18.0))
            .text_color(theme::bg())
            .child(ch.instrument.icon());

        let info = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(name)
            .child(
                div()
                    .truncate()
                    .text_size(px(theme::TEXT_XS))
                    .text_color(theme::text_dim())
                    .child(format!(
                        "{} · {}",
                        ch.instrument.name(),
                        ch.instrument.category().label()
                    )),
            );

        let nav = div()
            .flex_none()
            .flex()
            .gap_1()
            .child(
                widgets::icon_button(("insp-prev", idx), "‹", false, col)
                    .when(prev.is_none(), |d| d.opacity(0.35))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(p) = prev {
                            this.select_channel(p, cx);
                        }
                    })),
            )
            .child(
                widgets::icon_button(("insp-next", idx), "›", false, col)
                    .when(next.is_none(), |d| d.opacity(0.35))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(n) = next {
                            this.select_channel(n, cx);
                        }
                    })),
            );

        let picker = div()
            .flex()
            .items_center()
            .gap_2()
            .child(widgets::caption("Color"))
            .children(swatches);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel_alt())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(big)
                    .child(info)
                    .child(nav),
            )
            .child(picker)
    }

    /// Wrapping grid of instrument chips. Picking one resets params and auditions it.
    fn instrument_grid(&self, idx: usize, ch: &Channel, cx: &mut Context<Self>) -> Div {
        let chips: Vec<AnyElement> = Instrument::ALL
            .iter()
            .enumerate()
            .map(|(k, &inst)| {
                let on = ch.instrument == inst;
                div()
                    .id(("insp-inst", k))
                    .w(px(80.0))
                    .h(px(22.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded(px(4.0))
                    .border_1()
                    .cursor_pointer()
                    .text_size(px(theme::TEXT_XS))
                    .when(on, |d| {
                        d.border_color(theme::accent())
                            .bg(theme::accent_dim())
                            .text_color(theme::text())
                    })
                    .when(!on, |d| {
                        d.border_color(theme::border())
                            .bg(theme::well())
                            .text_color(theme::text_dim())
                            .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
                    })
                    .child(div().flex_none().child(inst.icon()))
                    .child(div().min_w_0().truncate().child(inst.name()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(channel) = this.project.channels.get_mut(idx) {
                            channel.instrument = inst;
                            channel.params = inst.default_params();
                        }
                        this.commit(cx);
                        this.engine.preview(idx, DEFAULT_PITCH);
                    }))
                    .into_any_element()
            })
            .collect();
        div().flex().flex_wrap().gap_1().children(chips)
    }

    /// ADSR plot plus Attack / Decay / Sustain / Release knobs.
    fn envelope_section(&self, idx: usize, ch: &Channel, cx: &mut Context<Self>) -> Div {
        let col = theme::color(ch.color);
        let plot = plot_canvas(envelope_points(&ch.params), col, 70.0);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("Envelope"))
            .child(plot)
            .child(knob_row(
                self,
                "insp-env",
                &[
                    (Param::Inst(idx, InstParam::Attack), "Attack"),
                    (Param::Inst(idx, InstParam::Decay), "Decay"),
                    (Param::Inst(idx, InstParam::Sustain), "Sustain"),
                    (Param::Inst(idx, InstParam::Release), "Release"),
                ],
                col,
                cx,
            ))
    }

    /// Low-pass response plot plus Cutoff / Reso / Env Amt / Drive knobs.
    fn filter_section(&self, idx: usize, ch: &Channel, cx: &mut Context<Self>) -> Div {
        let col = theme::color(ch.color);
        let plot = plot_canvas(
            filter_points(ch.params.cutoff, ch.params.resonance),
            col,
            50.0,
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("Filter"))
            .child(plot)
            .child(knob_row(
                self,
                "insp-filt",
                &[
                    (Param::Inst(idx, InstParam::Cutoff), "Cutoff"),
                    (Param::Inst(idx, InstParam::Resonance), "Reso"),
                    (Param::Inst(idx, InstParam::EnvAmount), "Env Amt"),
                    (Param::Inst(idx, InstParam::Drive), "Drive"),
                ],
                col,
                cx,
            ))
    }

    /// Pitch, the instrument's character knob, and channel volume / pan.
    fn tone_section(&self, idx: usize, ch: &Channel, cx: &mut Context<Self>) -> Div {
        let col = theme::color(ch.color);
        let character = match ch.instrument {
            Instrument::SuperSaw | Instrument::Pad | Instrument::Reese => "Spread",
            Instrument::FmKeys => "FM Index",
            _ => "Tone",
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("Tone"))
            .child(knob_row(
                self,
                "insp-tone",
                &[
                    (Param::Inst(idx, InstParam::Pitch), "Pitch"),
                    (Param::Inst(idx, InstParam::Detune), character),
                    (Param::ChannelVolume(idx), "Volume"),
                    (Param::ChannelPan(idx), "Pan"),
                ],
                col,
                cx,
            ))
    }

    /// Mixer insert chip (opens a track menu) and Mute / Solo toggles.
    fn routing_section(&self, idx: usize, ch: &Channel, cx: &mut Context<Self>) -> Div {
        let track = self
            .project
            .mixer
            .get(ch.mixer_track)
            .map_or_else(|| "Unrouted".to_string(), |m| m.name.clone());
        let insert = div()
            .id("insp-route")
            .flex_1()
            .min_w_0()
            .h(px(22.0))
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .rounded(px(4.0))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::well())
            .text_size(px(theme::TEXT_SM))
            .cursor_pointer()
            .hover(|s| s.border_color(theme::accent()))
            .child(div().truncate().child(track))
            .child(div().flex_none().text_color(theme::text_faint()).child("▾"))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                let items = this.insert_menu(idx);
                this.open_context_menu(ev.position(), items, cx);
            }));
        let mute = flag_button(idx, "insp-mute", "Mute", ch.muted, |c| &mut c.muted, cx);
        let solo = flag_button(idx, "insp-solo", "Solo", ch.solo, |c| &mut c.solo, cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("Routing"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(widgets::caption("Mixer insert").flex_none())
                    .child(insert),
            )
            .child(div().flex().gap_2().child(mute).child(solo))
    }

    /// Context menu listing the master and every insert; picking one routes channel `ch` to it.
    fn insert_menu(&self, ch: usize) -> Vec<MenuItem> {
        let current = self.project.channels.get(ch).map(|c| c.mixer_track);
        self.project
            .mixer
            .iter()
            .enumerate()
            .map(|(t, m)| {
                MenuItem::new(m.name.clone(), move |this, _, cx| {
                    if let Some(c) = this.project.channels.get_mut(ch) {
                        c.mixer_track = t;
                    }
                    this.commit(cx);
                })
                .checked(current == Some(t))
            })
            .collect()
    }

    /// Two-octave clickable keyboard (white keys in a row, black keys overlaid).
    fn keyboard_section(&self, idx: usize, cx: &mut Context<Self>) -> Div {
        let held = self.inspector.mouse_note;
        let mut whites: Vec<AnyElement> = Vec::new();
        let mut blacks: Vec<AnyElement> = Vec::new();
        for pitch in KEY_LO..=KEY_HI {
            let rel = pitch - KEY_LO;
            let (oct, pc) = (usize::from(rel / 12), rel % 12);
            // Pressed keys light up in the accent color.
            let tint = |base: Rgba| {
                if held == Some(pitch) {
                    theme::accent()
                } else {
                    base
                }
            };
            let key = div()
                .id(("insp-key", usize::from(pitch)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.mini_key_down(idx, pitch, cx);
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                        this.mini_key_up(idx, pitch, cx);
                    }),
                )
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if !*hovered {
                        this.mini_key_up(idx, pitch, cx);
                    }
                }));
            if let Some(after) = black_after(pc) {
                // 14 white keys across the width; a black key straddles the seam after `after`.
                let left = (oct * 7 + after) as f32 + 0.7;
                blacks.push(
                    key.absolute()
                        .top_0()
                        .h(px(28.0))
                        .left(relative(left / 14.0))
                        .w(relative(0.6 / 14.0))
                        .rounded_b(px(2.0))
                        .bg(tint(theme::black_key()))
                        .into_any_element(),
                );
            } else {
                whites.push(
                    key.flex_1()
                        .h_full()
                        .rounded_b(px(3.0))
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(tint(theme::white_key()))
                        .into_any_element(),
                );
            }
        }
        let keys = div()
            .relative()
            .flex()
            .w_full()
            .h(px(46.0))
            .children(whites)
            .children(blacks);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("Keyboard"))
            .child(keys)
            .child(widgets::caption(
                "Or play with your computer keyboard: Z–M, Q–P",
            ))
    }

    /// Piano roll, reset, clone and delete.
    fn action_row(&self, idx: usize, cx: &mut Context<Self>) -> Div {
        let piano = widgets::button(("insp-roll", idx), "Piano roll", false)
            .flex_1()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.open_piano_roll(idx, cx);
            }));
        let reset = widgets::button(("insp-reset", idx), "Reset params", false)
            .flex_1()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(c) = this.project.channels.get_mut(idx) {
                    c.params = c.instrument.default_params();
                }
                this.commit(cx);
            }));
        let clone = widgets::button(("insp-clone", idx), "Clone", false)
            .flex_1()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(new) = this.project.clone_channel(idx) {
                    this.selected_channel = new;
                    this.commit(cx);
                }
            }));
        let delete = div()
            .id(("insp-del", idx))
            .flex_1()
            .h(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .border_1()
            .border_color(theme::with_alpha(theme::red(), 0.5))
            .text_size(px(theme::TEXT_XS))
            .text_color(theme::red())
            .cursor_pointer()
            .hover(|s| s.bg(theme::with_alpha(theme::red(), 0.15)))
            .child("Delete")
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.project.remove_channel(idx);
                this.selected_channel = this
                    .selected_channel
                    .min(this.project.channels.len().saturating_sub(1));
                this.commit(cx);
            }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().gap_2().child(piano).child(reset))
            .child(div().flex().gap_2().child(clone).child(delete))
    }

    /// Starts a mini-keyboard note with the mouse.
    fn mini_key_down(&mut self, ch: usize, pitch: u8, cx: &mut Context<Self>) {
        self.inspector.mouse_note = Some(pitch);
        self.engine.note_on(ch, pitch, 0.9);
        cx.changed();
    }

    /// Releases the mouse-held mini-keyboard note, if `pitch` is the one held.
    fn mini_key_up(&mut self, ch: usize, pitch: u8, cx: &mut Context<Self>) {
        if self.inspector.mouse_note == Some(pitch) {
            self.inspector.mouse_note = None;
            self.engine.note_off(ch, pitch);
            cx.changed();
        }
    }
}

// ---------------------------------------------------------------- helpers

fn empty_state() -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .child(div().text_color(theme::text_dim()).child("No channels yet"))
        .child(widgets::caption("Add an instrument from the browser"))
}

/// Uppercase dim label followed by a hairline divider.
fn section(title: &str) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_none()
                .text_size(px(10.0))
                .text_color(theme::text_faint())
                .child(title.to_uppercase()),
        )
        .child(div().flex_1().h(px(1.0)).bg(theme::border()))
}

/// Plot of `height` px showing normalized (x, level) points, filled and stroked in `color`.
fn plot_canvas(pts: Vec<(f32, f32)>, color: Rgba, height: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| paint_plot(window, b, &pts, color),
    )
    .w_full()
    .h(px(height))
}

/// Toggle button for a bool field of channel `idx` (mute, solo).
fn flag_button(
    idx: usize,
    key: &'static str,
    label: &'static str,
    on: bool,
    field: fn(&mut Channel) -> &mut bool,
    cx: &mut Context<Studio>,
) -> Stateful<Div> {
    widgets::button((key, idx), label, on)
        .flex_1()
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(c) = this.project.channels.get_mut(idx) {
                let flag = field(c);
                *flag = !*flag;
            }
            this.commit(cx);
        }))
}

/// Centered, wrapping row of labeled knobs for `(param, label)` pairs.
fn knob_row(
    studio: &Studio,
    key: &'static str,
    knobs: &[(Param, &'static str)],
    col: Rgba,
    cx: &mut Context<Studio>,
) -> Div {
    let els: Vec<AnyElement> = knobs
        .iter()
        .enumerate()
        .map(|(i, &(param, label))| widgets::labeled_knob(studio, (key, i), param, label, col, cx))
        .collect();
    div()
        .flex()
        .flex_wrap()
        .justify_center()
        .gap_3()
        .children(els)
}

/// ADSR outline as normalized (x, level) points. Sustain gets a fixed visual hold segment.
fn envelope_points(p: &SynthParams) -> Vec<(f32, f32)> {
    const HOLD: f32 = 0.5;
    let total = p.attack + p.decay + HOLD + p.release;
    let x = |t: f32| t / total;
    let a = x(p.attack);
    let d = a + x(p.decay);
    let h = d + x(HOLD);
    let sustain = p.sustain.clamp(0.0, 1.0);
    vec![(0.0, 0.0), (a, 1.0), (d, sustain), (h, sustain), (1.0, 0.0)]
}

/// Magnitude of a resonant 2-pole low-pass over 20 Hz..20 kHz (log axis), as (x, level).
/// Level maps -36..+12 dB onto 0..1.
fn filter_points(cutoff: f32, resonance: f32) -> Vec<(f32, f32)> {
    let fc = cutoff_hz(cutoff);
    let q = 0.7 + resonance.clamp(0.0, 1.0) * 6.0;
    const N: usize = 72;
    (0..=N)
        .map(|i| {
            let t = i as f32 / N as f32;
            let r = 20.0 * 1000f32.powf(t) / fc;
            let mag = 1.0 / ((1.0 - r * r).powi(2) + (r / q).powi(2)).sqrt();
            let db = 20.0 * mag.max(1e-4).log10();
            (t, ((db + 36.0) / 48.0).clamp(0.0, 1.0))
        })
        .collect()
}

/// Paints a plot well with a translucent area and a stroke through normalized (x, level) points.
fn paint_plot(window: &mut Window, b: Bounds<Pixels>, pts: &[(f32, f32)], color: Rgba) {
    window.paint_quad(
        fill(b, theme::well())
            .corner_radii(px(4.0))
            .border_widths(px(1.0))
            .border_color(theme::border()),
    );
    let Some(&first) = pts.first() else {
        return;
    };
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    const PAD: f32 = 4.0;
    let map = |(fx, lv): (f32, f32)| {
        point(
            px(x0 + PAD + fx.clamp(0.0, 1.0) * (w - 2.0 * PAD)),
            px(y0 + PAD + (1.0 - lv.clamp(0.0, 1.0)) * (h - 2.0 * PAD)),
        )
    };
    let base = y0 + h - PAD;

    let mut area = PathBuilder::fill();
    area.move_to(map(first));
    for &p in &pts[1..] {
        area.line_to(map(p));
    }
    area.line_to(point(px(x0 + w - PAD), px(base)));
    area.line_to(point(px(x0 + PAD), px(base)));
    area.close();
    if let Ok(path) = area.build() {
        window.paint_path(path, theme::with_alpha(color, 0.18));
    }

    let mut line = PathBuilder::stroke(px(1.5));
    line.move_to(map(first));
    for &p in &pts[1..] {
        line.line_to(map(p));
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, color);
    }
}

/// For a black key (pitch class 1, 3, 6, 8, 10): the white key it sits after, within the octave.
fn black_after(pc: u8) -> Option<usize> {
    match pc {
        1 => Some(0),
        3 => Some(1),
        6 => Some(3),
        8 => Some(4),
        10 => Some(5),
        _ => None,
    }
}
