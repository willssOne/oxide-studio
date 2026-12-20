//! FL-style mixer. Left: one channel strip per mixer track (Master first, then
//! inserts). Right: the insert FX rack of the selected track. Every edit goes
//! through `commit`, so it is undoable and reaches the audio engine.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, ElementId, MouseButton,
    MouseDownEvent, Pixels, Point, Rgba, Window, div, ease_out_quint, point, prelude::*, px,
};

use super::{theme, widgets};
use crate::project::{FX_SLOTS, FxKind, FxSlot, MixerTrack};
use crate::ui::studio::{MenuItem, Param, RenameTarget, Studio, fmt_db};

/// Strip widths (px): Master is wider than the inserts.
const MASTER_W: f32 = 86.0;
const INSERT_W: f32 = 64.0;
/// Fader and meter height (px).
const FADER_H: f32 = 140.0;
/// FX rack width (px).
const RACK_W: f32 = 300.0;
/// Filled FX card and empty slot row heights (px). Four cards fit the 260 px panel.
const CARD_H: f32 = 66.0;
const EMPTY_H: f32 = 26.0;
/// Width of one knob column in an FX card: four param columns plus Mix.
const KNOB_COL_W: f32 = 54.0;

impl Studio {
    pub fn render_mixer(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let s: &Studio = self;
        let sel = s.selected_track.min(s.project.mixer.len().max(1) - 1);
        let sel_name = s.project.mixer.get(sel).map(|t| t.name.clone());

        // Right side of the header: selected track name, then the FX tag.
        let header = widgets::panel_header("Mixer")
            .child(div().flex_1())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::TEXT_XS))
                    .text_color(theme::text_dim())
                    .child(sel_name.unwrap_or_default()),
            )
            .child(
                div()
                    .px(px(5.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(theme::border_strong())
                    .text_size(px(10.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme::text_dim())
                    .child("FX"),
            );

        let mut strips: Vec<AnyElement> = Vec::with_capacity(s.project.mixer.len() + 1);
        for (i, track) in s.project.mixer.iter().enumerate() {
            if i == 1 {
                strips.push(mx_separator());
            }
            strips.push(mx_strip(s, i, track, i == sel, cx));
        }

        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .child(
                div()
                    .id("mx-strips")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_row()
                    .overflow_x_scroll()
                    .children(strips),
            )
            .child(mx_rack(s, sel, cx));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .child(header)
            .child(body)
            .into_any_element()
    }
}

// ---------------------------------------------------------------- channel strips

/// Thin divider between Master and the inserts.
fn mx_separator() -> AnyElement {
    div()
        .w(px(9.0))
        .h_full()
        .flex_none()
        .flex()
        .justify_center()
        .child(div().w(px(1.0)).h_full().bg(theme::border_strong()))
        .into_any_element()
}

/// One channel strip for mixer track `i`. Click selects, double-click renames,
/// right-click opens the track menu.
fn mx_strip(
    s: &Studio,
    i: usize,
    t: &MixerTrack,
    selected: bool,
    cx: &mut Context<Studio>,
) -> AnyElement {
    let master = i == 0;
    let color = theme::color(t.color);
    let name = t.name.clone();
    let (lv, hold) = s.meter_levels(i);

    // Routing: channels whose mixer_track is this track.
    let routed: Vec<&str> = s
        .project
        .channels
        .iter()
        .filter(|c| c.mixer_track == i)
        .map(|c| c.name.as_str())
        .collect();
    let routing_text = if master {
        "OUT".to_string()
    } else {
        format!("{} ch", routed.len())
    };
    let routing_tip = if routed.is_empty() {
        format!("No channels routed to {name}")
    } else {
        format!("Channels on {name}: {}", routed.join(", "))
    };

    // Name row: while renaming, the edited text replaces the name.
    let rename = s.rename_text(RenameTarget::MixerTrack(i));
    let renaming = rename.is_some();
    let shown = rename.unwrap_or_else(|| name.clone());
    let name_color = if renaming || master {
        theme::accent()
    } else {
        theme::text()
    };
    let name_row = div()
        .id(("mx-name", i))
        .w_full()
        .h(px(15.0))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.0))
        .px(px(2.0))
        .cursor_pointer()
        // colored track strip
        .child(
            div()
                .w(px(3.0))
                .h(px(11.0))
                .flex_none()
                .rounded(px(1.5))
                .bg(color),
        )
        .children((!master).then(|| {
            div()
                .flex_none()
                .text_size(px(theme::TEXT_XS))
                .text_color(theme::text_faint())
                .child(format!("{i}"))
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::TEXT_XS))
                .text_color(name_color)
                .child(shown),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if ev.click_count >= 2 {
                    this.begin_rename(RenameTarget::MixerTrack(i), cx);
                }
            }),
        );
    let name_row = widgets::hint(
        name_row,
        "Double-click to rename · right-click for track options",
        cx,
    );

    // FX slot indicators: lit = enabled, dim = bypassed, dark outline = empty.
    let accent = theme::accent();
    let dots = div()
        .flex()
        .flex_none()
        .gap(px(2.0))
        .children((0..FX_SLOTS).map(|slot| {
            let fx = t.fx.get(slot).copied().flatten();
            let (fill, edge, tip) = match fx {
                Some(f) if f.enabled => (
                    accent,
                    accent,
                    format!("{name}, FX {}: {} (on)", slot + 1, f.kind.name()),
                ),
                Some(f) => (
                    theme::with_alpha(accent, 0.25),
                    theme::with_alpha(accent, 0.6),
                    format!("{name}, FX {}: {} (bypassed)", slot + 1, f.kind.name()),
                ),
                None => (
                    theme::well(),
                    theme::border_strong(),
                    format!("{name}, FX {}: empty", slot + 1),
                ),
            };
            div()
                .id(("mx-fxi", i * 10 + slot))
                .w(px(12.0))
                .h(px(5.0))
                .flex_none()
                .rounded(px(2.0))
                .border_1()
                .border_color(edge)
                .bg(fill)
                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                    if *h {
                        this.set_hint(tip.clone(), cx);
                    }
                }))
        }));

    let pan = widgets::knob(
        s,
        ("mx-pan", i),
        Param::MixerPan(i),
        22.0,
        theme::text_dim(),
        cx,
    );

    let faders = div()
        .h(px(FADER_H))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(widgets::fader(
            s,
            ("mx-vol", i),
            Param::MixerVolume(i),
            FADER_H,
            color,
            cx,
        ))
        .child(widgets::meter(lv, hold, 10.0, FADER_H));

    let db = div()
        .h(px(13.0))
        .flex_none()
        .text_size(px(theme::TEXT_XS))
        .text_color(theme::text_dim())
        .child(fmt_db(t.volume));

    let mute = widgets::hint(
        mx_chip(("mx-mute", i), "M", t.muted, theme::red()).on_click(cx.listener(
            move |this, _, _, cx| {
                if let Some(t) = this.project.mixer.get_mut(i) {
                    t.muted = !t.muted;
                }
                this.commit(cx);
            },
        )),
        "Mute this track",
        cx,
    );

    let route = div()
        .id(("mx-route", i))
        .w_full()
        .h(px(12.0))
        .flex_none()
        .text_center()
        .truncate()
        .text_size(px(10.0))
        .text_color(theme::text_faint())
        .child(routing_text)
        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
            if *h {
                this.set_hint(routing_tip.clone(), cx);
            }
        }));

    let mut strip = div()
        .id(("mx-strip", i))
        .relative()
        .flex_none()
        .h_full()
        .w(px(if master { MASTER_W } else { INSERT_W }))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(3.0))
        .px(px(3.0))
        .py(px(4.0))
        .overflow_hidden()
        .bg(if selected {
            theme::panel_alt()
        } else {
            theme::panel()
        })
        .border_r_1()
        .border_color(theme::border())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| this.select_track(i, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let items = this.mx_strip_items(i);
                this.open_context_menu(ev.position, items, cx);
            }),
        )
        .child(name_row)
        .child(dots)
        .child(pan)
        .child(faders)
        .child(db)
        .child(mute)
        .child(route);
    // 2 px accent bar on the selected strip (overlay, so nothing shifts)
    strip = strip.children(selected.then(|| {
        div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(2.0))
            .bg(theme::accent())
    }));
    strip.into_any_element()
}

/// Small toggle chip (mute, power, menu). Lit in `on_color` when `on`.
fn mx_chip(
    id: impl Into<ElementId>,
    label: &'static str,
    on: bool,
    on_color: Rgba,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .w(px(22.0))
        .h(px(16.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.0))
        .border_1()
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::BOLD)
        .cursor_pointer()
        .when(on, |d| {
            d.border_color(on_color)
                .bg(theme::with_alpha(on_color, 0.22))
                .text_color(on_color)
        })
        .when(!on, |d| {
            d.border_color(theme::border_strong())
                .bg(theme::raised_gradient(theme::raised()))
                .text_color(theme::text_dim())
                .hover(|s| s.bg(theme::raised_hover()).text_color(theme::text()))
        })
        .child(label)
}

// ---------------------------------------------------------------- FX rack

/// Insert FX rack for mixer track `t`: a title and four slots. Scrolls if taller than the panel.
fn mx_rack(s: &Studio, t: usize, cx: &mut Context<Studio>) -> AnyElement {
    let rack = div()
        .w(px(RACK_W))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .border_l_1()
        .border_color(theme::border_strong())
        .bg(theme::panel_alt());
    let Some(track) = s.project.mixer.get(t) else {
        return rack.into_any_element();
    };
    let color = theme::color(track.color);

    let title = div()
        .h(px(20.0))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .border_b_1()
        .border_color(theme::border())
        .text_size(px(theme::TEXT_XS))
        .child(div().size(px(6.0)).flex_none().rounded_full().bg(color))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::text())
                .child(format!("FX · {}", track.name)),
        );

    let mut slots: Vec<AnyElement> = Vec::with_capacity(FX_SLOTS);
    for slot in 0..FX_SLOTS {
        match track.fx.get(slot).copied().flatten() {
            Some(fx) => slots.push(mx_fx_card(s, t, slot, fx, &track.name, color, cx)),
            None => slots.push(mx_empty_slot(t, slot, &track.name, cx)),
        }
    }
    let list = div()
        .id("fx-rack")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .children(slots);

    rack.child(title).child(list).into_any_element()
}

/// A filled FX slot: power toggle, name, menu button, then its param knobs and Mix.
fn mx_fx_card(
    s: &Studio,
    t: usize,
    slot: usize,
    fx: FxSlot,
    track_name: &str,
    color: Rgba,
    cx: &mut Context<Studio>,
) -> AnyElement {
    let key = t * 10 + slot;
    let kind_idx = FxKind::ALL.iter().position(|k| *k == fx.kind).unwrap_or(0);
    let on = fx.enabled;
    let tip = format!(
        "{} on {track_name}{} — right-click for options",
        fx.kind.name(),
        if on { "" } else { " (bypassed)" }
    );

    let header = div()
        .id(("fx-head", key))
        .h(px(16.0))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            mx_chip(("fx-pwr", key), "⏻", on, theme::green())
                .on_click(cx.listener(move |this, _, _, cx| this.mx_toggle_fx(t, slot, cx))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(if on { theme::text() } else { theme::text_dim() })
                .child(fx.kind.name()),
        )
        .child(
            mx_chip(("fx-menu", key), "⋯", false, theme::accent()).on_click(cx.listener(
                move |this, ev: &ClickEvent, _, cx| {
                    let items = this.mx_slot_items(t, slot, ev.position());
                    this.open_context_menu(ev.position(), items, cx);
                },
            )),
        )
        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
            if *h {
                this.set_hint(tip.clone(), cx);
            }
        }));

    // One knob per non-empty param, padded to four columns so Mix always sits last.
    let mut cols: Vec<AnyElement> = Vec::with_capacity(5);
    for (k, &name) in fx.kind.param_names().iter().enumerate() {
        if name.is_empty() {
            cols.push(div().w(px(KNOB_COL_W)).flex_none().into_any_element());
        } else {
            let id = ("fx", t * 100 + slot * 10 + k);
            cols.push(mx_knob(s, id, Param::FxParam(t, slot, k), name, color, cx));
        }
    }
    cols.push(mx_knob(
        s,
        ("fx", t * 100 + slot * 10 + 4),
        Param::FxMix(t, slot),
        "Mix",
        color,
        cx,
    ));
    let body = div().flex().flex_row().children(cols);

    div()
        .id(("fx-card", key * 10 + kind_idx))
        .relative()
        .flex_none()
        .w_full()
        .h(px(CARD_H))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .px(px(4.0))
        .pt(px(2.0))
        .pb(px(1.0))
        .rounded(px(5.0))
        .border_1()
        .text_size(px(theme::TEXT_XS))
        .when(on, |d| {
            d.border_color(theme::with_alpha(color, 0.45))
                .bg(theme::vgradient(theme::raised(), theme::panel_alt()))
        })
        .when(!on, |d| d.border_color(theme::border()).bg(theme::well()))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let items = this.mx_slot_items(t, slot, ev.position);
                this.open_context_menu(ev.position, items, cx);
            }),
        )
        .child(header)
        .child(body)
        // newly added cards fade and slide in; the id changes with the effect kind
        .with_animation(
            ("fx-in", key * 10 + kind_idx),
            Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
            |el, d| el.opacity(0.3 + 0.7 * d).left(px((1.0 - d) * 16.0)),
        )
        .into_any_element()
}

/// Empty slot: a dashed "+ Add effect" row. Click or right-click lists the effect kinds.
fn mx_empty_slot(t: usize, slot: usize, track_name: &str, cx: &mut Context<Studio>) -> AnyElement {
    let tip = format!(
        "Add an effect to {track_name}, slot {} — click or right-click",
        slot + 1
    );
    div()
        .id(("fx-empty", t * 10 + slot))
        .flex_none()
        .w_full()
        .h(px(EMPTY_H))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .border_1()
        .border_dashed()
        .border_color(theme::border_strong())
        .text_size(px(theme::TEXT_XS))
        .text_color(theme::text_faint())
        .cursor_pointer()
        .hover(|st| st.text_color(theme::accent()).border_color(theme::accent()))
        .child("+ Add effect")
        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
            if *h {
                this.set_hint(tip.clone(), cx);
            }
        }))
        .on_any_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
            this.open_context_menu(ev.position, mx_kind_items(t, slot, None), cx);
        }))
        .into_any_element()
}

/// Compact knob with a short caption, sized for the FX card (22 px knob).
fn mx_knob(
    s: &Studio,
    id: impl Into<ElementId>,
    param: Param,
    label: &'static str,
    color: Rgba,
    cx: &mut Context<Studio>,
) -> AnyElement {
    div()
        .w(px(KNOB_COL_W))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(1.0))
        .child(widgets::knob(s, id, param, 22.0, color, cx))
        .child(
            div()
                .w_full()
                .h(px(13.0))
                .text_center()
                .truncate()
                .text_size(px(9.5))
                .text_color(theme::text_dim())
                .child(label),
        )
        .into_any_element()
}

/// One menu entry per effect kind. Choosing one puts a fresh effect in `slot`.
/// `current` gets a check mark (used by the Replace list).
fn mx_kind_items(track: usize, slot: usize, current: Option<FxKind>) -> Vec<MenuItem> {
    FxKind::ALL
        .iter()
        .map(|&kind| {
            MenuItem::new(kind.name(), move |this, _, cx| {
                this.mx_set_slot(track, slot, Some(FxSlot::new(kind)), cx)
            })
            .checked(current == Some(kind))
        })
        .collect()
}

// ---------------------------------------------------------------- mutations & menus

impl Studio {
    /// Edits the FX chain of mixer track `track` (padded to FX_SLOTS) and commits.
    fn mx_edit_chain(
        &mut self,
        track: usize,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Vec<Option<FxSlot>>),
    ) {
        let found = match self.project.mixer.get_mut(track) {
            Some(t) => {
                t.fx.resize(FX_SLOTS, None);
                edit(&mut t.fx);
                true
            }
            None => false,
        };
        if found {
            self.commit(cx);
        }
    }

    fn mx_set_slot(
        &mut self,
        track: usize,
        slot: usize,
        fx: Option<FxSlot>,
        cx: &mut Context<Self>,
    ) {
        self.mx_edit_chain(track, cx, move |chain| {
            if let Some(entry) = chain.get_mut(slot) {
                *entry = fx;
            }
        });
    }

    fn mx_toggle_fx(&mut self, track: usize, slot: usize, cx: &mut Context<Self>) {
        self.mx_edit_chain(track, cx, move |chain| {
            if let Some(Some(f)) = chain.get_mut(slot) {
                f.enabled = !f.enabled;
            }
        });
    }

    /// Right-click menu of mixer track `i`.
    fn mx_strip_items(&self, i: usize) -> Vec<MenuItem> {
        let has_channel = self.project.channels.get(self.selected_channel).is_some();
        let has_fx = self
            .project
            .mixer
            .get(i)
            .is_some_and(|t| t.fx.iter().any(Option::is_some));

        let mut route = MenuItem::new("Route selected channel here", move |this, _, cx| {
            if let Some(c) = this.project.channels.get_mut(this.selected_channel) {
                c.mixer_track = i;
            }
            this.commit(cx);
        });
        if !has_channel {
            route.action = None;
        }
        let mut clear = MenuItem::new("Clear FX", move |this, _, cx| {
            this.mx_edit_chain(i, cx, |chain| chain.iter_mut().for_each(|e| *e = None));
        })
        .danger();
        if !has_fx {
            clear.action = None;
        }

        vec![
            MenuItem::new("Rename", move |this, _, cx| {
                this.begin_rename(RenameTarget::MixerTrack(i), cx)
            }),
            MenuItem::new("Reset volume & pan", move |this, _, cx| {
                if let Some(t) = this.project.mixer.get_mut(i) {
                    t.volume = 1.0;
                    t.pan = 0.0;
                }
                this.commit(cx);
            }),
            MenuItem::separator(),
            route,
            MenuItem::separator(),
            clear,
        ]
    }

    /// Menu of a filled FX slot. `pos` is where the Replace list opens beside it.
    fn mx_slot_items(&self, track: usize, slot: usize, pos: Point<Pixels>) -> Vec<MenuItem> {
        let Some(Some(fx)) = self
            .project
            .mixer
            .get(track)
            .and_then(|t| t.fx.get(slot))
            .copied()
        else {
            return Vec::new();
        };

        let mut up = MenuItem::new("Move up", move |this, _, cx| {
            this.mx_edit_chain(track, cx, move |c| c.swap(slot, slot.saturating_sub(1)));
        });
        if slot == 0 {
            up.action = None;
        }
        let mut down = MenuItem::new("Move down", move |this, _, cx| {
            this.mx_edit_chain(track, cx, move |c| c.swap(slot, slot + 1));
        });
        if slot + 1 >= FX_SLOTS {
            down.action = None;
        }
        // The menu has no real submenus: "Replace" opens the kind list as a second menu.
        let replace = MenuItem::new("Replace ▸", move |this, window, cx| {
            // Open beside the menu; flip to the left near the window's right edge.
            let flip = pos.x + px(200.0) > window.viewport_size().width;
            let x = pos.x + if flip { px(-200.0) } else { px(190.0) };
            let items = mx_kind_items(track, slot, Some(fx.kind));
            this.open_context_menu(point(x, pos.y), items, cx);
        });
        let remove = MenuItem::new("Remove", move |this, _, cx| {
            this.mx_set_slot(track, slot, None, cx)
        })
        .danger();

        vec![
            MenuItem::new(
                if fx.enabled { "Bypass" } else { "Enable" },
                move |this, _, cx| this.mx_toggle_fx(track, slot, cx),
            ),
            MenuItem::separator(),
            up,
            down,
            replace,
            MenuItem::separator(),
            remove,
        ]
    }
}
