//! Browser panel (left column, FL Studio style). Collapsible sections:
//! instruments to add to the rack, patterns, channels, saved projects and effects
//! to insert on the selected mixer track. Left click acts, double-click opens,
//! right-click offers more actions.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, Div, MouseButton, MouseDownEvent,
    Rgba, SharedString, Stateful, Window, div, ease_out_quint, prelude::*, px,
};

use crate::ui::live::Changed;

use super::{theme, widgets};
use crate::project::{Category, DEFAULT_PITCH, FxKind, FxSlot, Instrument, palette_color};
use crate::ui::studio::{MenuItem, RenameTarget, Studio, Tab};

const ROW_H: f32 = 22.0;
/// Number of collapsible sections (size of the per-section arrays).
const SECTIONS: usize = 5;
/// The saved-project list is re-read from disk at most this often.
const PROJECT_REFRESH: Duration = Duration::from_secs(2);
/// Ties a row's hover state to its "+" affordance.
const ROW_GROUP: &str = "browser-row";

/// Collapsible sections, top to bottom. The discriminant indexes the per-section arrays.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Instruments,
    Patterns,
    Channels,
    Projects,
    Effects,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Section::Instruments => "INSTRUMENTS",
            Section::Patterns => "PATTERNS",
            Section::Channels => "CHANNELS",
            Section::Projects => "PROJECTS",
            Section::Effects => "EFFECTS",
        }
    }

    /// Stable element id; paired with the open counter it keys the fade-in.
    fn key(self) -> &'static str {
        match self {
            Section::Instruments => "sec-instruments",
            Section::Patterns => "sec-patterns",
            Section::Channels => "sec-channels",
            Section::Projects => "sec-projects",
            Section::Effects => "sec-effects",
        }
    }
}

/// UI-only state for this panel.
#[derive(Default)]
pub struct BrowserState {
    /// Collapsed flag per section (indexed by `Section as usize`).
    collapsed: [bool; SECTIONS],
    /// Bumped on every expand; `opened_at[s]` is the value when section `s` last opened.
    /// Only a freshly opened section gets a new animation id, so only it fades in.
    open_count: usize,
    opened_at: [usize; SECTIONS],
    /// Cached `Studio::list_projects()`, the time it was read, and the open project at that time.
    projects: Vec<PathBuf>,
    projects_at: Option<Instant>,
    projects_for: Option<PathBuf>,
}

impl BrowserState {
    fn toggle(&mut self, s: Section) {
        let i = s as usize;
        self.collapsed[i] = !self.collapsed[i];
        if !self.collapsed[i] {
            self.open_count += 1;
            self.opened_at[i] = self.open_count;
        }
    }

    /// Re-reads the projects folder when the cache is older than `PROJECT_REFRESH`
    /// or the open project changed (so a fresh save shows up at once).
    fn refresh_projects(&mut self, open: Option<&PathBuf>) {
        let stale = self
            .projects_at
            .is_none_or(|t| t.elapsed() >= PROJECT_REFRESH);
        if stale || self.projects_for.as_ref() != open {
            self.projects = Studio::list_projects();
            self.projects_at = Some(Instant::now());
            self.projects_for = open.cloned();
        }
    }
}

impl Studio {
    pub fn render_browser(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.browser.refresh_projects(self.project_path.as_ref());
        let (n_pat, n_chan) = (self.project.patterns.len(), self.project.channels.len());
        let n_proj = self.browser.projects.len();

        let scroll = div()
            .id("browser-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py_1()
            .child(section(
                self,
                Section::Instruments,
                Instrument::ALL.len(),
                cx,
                instrument_list,
            ))
            .child(section(self, Section::Patterns, n_pat, cx, pattern_list))
            .child(section(self, Section::Channels, n_chan, cx, channel_list))
            .child(section(self, Section::Projects, n_proj, cx, project_list))
            .child(section(
                self,
                Section::Effects,
                FxKind::ALL.len(),
                cx,
                effect_list,
            ));

        div()
            .flex()
            .flex_col()
            .w(px(210.0))
            .flex_none()
            .h_full()
            .overflow_hidden()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(widgets::panel_header("Browser"))
            .child(scroll)
            .into_any_element()
    }
}

// ---------------------------------------------------------------- sections

/// Header plus, when open, the body. A freshly opened body fades in.
fn section(
    studio: &Studio,
    s: Section,
    count: usize,
    cx: &mut Context<Studio>,
    body: impl FnOnce(&Studio, &mut Context<Studio>) -> Div,
) -> Div {
    let i = s as usize;
    let mut col = div()
        .flex()
        .flex_col()
        .child(section_header(studio, s, count, cx));
    if !studio.browser.collapsed[i] {
        let content = body(studio, cx);
        col = col.child(content.with_animation(
            (s.key(), studio.browser.opened_at[i]),
            Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
            |el, d| el.opacity(d),
        ));
    }
    col
}

/// Clickable title bar with the ▾/▸ state and a count badge.
fn section_header(
    studio: &Studio,
    s: Section,
    count: usize,
    cx: &mut Context<Studio>,
) -> Stateful<Div> {
    let collapsed = studio.browser.collapsed[s as usize];
    div()
        .id(s.key())
        .flex()
        .items_center()
        .gap_1()
        .h(px(ROW_H))
        .px_2()
        .bg(theme::panel_alt())
        .border_b_1()
        .border_color(theme::border())
        .text_size(px(theme::TEXT_XS))
        .text_color(theme::text_dim())
        .cursor_pointer()
        .hover(|st| st.text_color(theme::text()))
        .child(
            div()
                .w(px(12.0))
                .flex_none()
                .child(if collapsed { "▸" } else { "▾" }),
        )
        .child(div().flex_1().min_w_0().truncate().child(s.title()))
        .child(
            div()
                .flex_none()
                .px(px(5.0))
                .rounded(px(3.0))
                .bg(theme::well())
                .text_size(px(10.0))
                .text_color(theme::text_faint())
                .child(count.to_string()),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.browser.toggle(s);
            cx.changed();
        }))
}

/// Instruments grouped by category. A row adds the instrument; right-click can also replace
/// the selected channel's instrument.
fn instrument_list(_studio: &Studio, cx: &mut Context<Studio>) -> Div {
    let mut list = div().flex().flex_col();
    for cat in Category::ALL {
        list = list.child(category_label(cat));
        for (i, inst) in Instrument::ALL.into_iter().enumerate() {
            if inst.category() == cat {
                list = list.child(instrument_row(i, inst, cx));
            }
        }
    }
    list
}

fn pattern_list(studio: &Studio, cx: &mut Context<Studio>) -> Div {
    let mut list = div().flex().flex_col();
    for (i, p) in studio.project.patterns.iter().enumerate() {
        let name = studio
            .rename_text(RenameTarget::Pattern(i))
            .unwrap_or_else(|| p.name.clone());
        let el = row(("pat", i), i == studio.selected_pattern)
            .child(swatch(theme::color(p.color)))
            .child(name_cell(name))
            .child(tag(format!("{}b", p.bars)));
        let el = widgets::hint(
            el,
            "Click to select · double-click to open in the channel rack · right-click for more",
            cx,
        )
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            this.select_pattern(i, cx);
            if ev.click_count() >= 2 {
                this.tab = Tab::ChannelRack;
                cx.changed();
            }
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let mut items = vec![
                    MenuItem::new("Rename", move |this, _, cx| {
                        this.begin_rename(RenameTarget::Pattern(i), cx)
                    }),
                    MenuItem::new("Clone", move |this, _, cx| {
                        if let Some(new) = this.project.clone_pattern(i) {
                            this.commit(cx);
                            this.select_pattern(new, cx);
                        }
                    }),
                ];
                if this.project.patterns.len() > 1 {
                    items.push(MenuItem::separator());
                    items.push(
                        MenuItem::new("Delete", move |this, _, cx| delete_pattern(this, i, cx))
                            .danger(),
                    );
                }
                this.open_context_menu(ev.position, items, cx);
            }),
        );
        list = list.child(el);
    }
    list.child(
        row(("pat-new", 0), false)
            .text_color(theme::text_dim())
            .child("+ New pattern")
            .on_click(cx.listener(|this, _, _, cx| this.new_pattern(cx))),
    )
}

fn channel_list(studio: &Studio, cx: &mut Context<Studio>) -> Div {
    let mut list = div().flex().flex_col();
    if studio.project.channels.is_empty() {
        list = list.child(note("No channels yet. Add an instrument above."));
    }
    for (i, ch) in studio.project.channels.iter().enumerate() {
        let color = theme::color(ch.color);
        let name = studio
            .rename_text(RenameTarget::Channel(i))
            .unwrap_or_else(|| ch.name.clone());
        let el = row(("chan", i), i == studio.selected_channel)
            .child(widgets::led_slot(&studio.geom, |g| &g.browser_leds, i, color))
            .child(swatch(color))
            .child(glyph(
                ch.instrument.icon(),
                category_color(ch.instrument.category()),
            ))
            .child(name_cell(name));
        let el = widgets::hint(
            el,
            "Click to select · double-click for the piano roll · right-click for more",
            cx,
        )
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            this.select_channel(i, cx);
            if ev.click_count() >= 2 {
                this.open_piano_roll(i, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let items = vec![
                    MenuItem::new("Piano roll", move |this, _, cx| this.open_piano_roll(i, cx)),
                    MenuItem::new("Rename", move |this, _, cx| {
                        this.begin_rename(RenameTarget::Channel(i), cx)
                    }),
                    MenuItem::new("Clone", move |this, _, cx| {
                        if let Some(new) = this.project.clone_channel(i) {
                            this.commit(cx);
                            this.select_channel(new, cx);
                        }
                    }),
                    MenuItem::separator(),
                    MenuItem::new("Delete", move |this, _, cx| delete_channel(this, i, cx))
                        .danger(),
                ];
                this.open_context_menu(ev.position, items, cx);
            }),
        );
        list = list.child(el);
    }
    list
}

fn project_list(studio: &Studio, cx: &mut Context<Studio>) -> Div {
    let mut list = div()
        .flex()
        .flex_col()
        .child(
            row(("proj-open", 0), false)
                .text_color(theme::text_dim())
                .child("Open…")
                .on_click(cx.listener(|this, _, _, cx| this.open_dialog(cx))),
        )
        .child(
            row(("proj-save", 0), false)
                .text_color(theme::text_dim())
                .child("Save as…")
                .on_click(cx.listener(|this, _, _, cx| this.save_as(cx))),
        );
    if studio.browser.projects.is_empty() {
        list = list.child(note("No saved projects yet"));
    }
    let open = studio.project_path.as_ref();
    for (i, path) in studio.browser.projects.iter().enumerate() {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let p = path.clone();
        let el = row(("proj", i), open == Some(path))
            .child(name_cell(stem))
            .on_click(cx.listener(move |this, _, _, cx| this.load_from(&p, cx)));
        list = list.child(el);
    }
    list.child(
        widgets::caption("Projects folder: ~/OxideStudio/Projects")
            .px_2()
            .pt_1()
            .pb_1(),
    )
}

fn effect_list(studio: &Studio, cx: &mut Context<Studio>) -> Div {
    // Effects go to the selected mixer track (clamped in case the selection is stale).
    let track = studio
        .selected_track
        .min(studio.project.mixer.len().saturating_sub(1));
    let target = studio
        .project
        .mixer
        .get(track)
        .map(|t| t.name.clone())
        .unwrap_or_default();
    let mut list = div()
        .flex()
        .flex_col()
        .child(note(format!("Adds to {target}")));
    for (i, kind) in FxKind::ALL.into_iter().enumerate() {
        let name = kind.name();
        let hint = format!("Click to add {name} to {target}");
        let el = row(("fx", i), false)
            .child(name_cell(name))
            .child(plus_glyph())
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.set_hint(hint.clone(), cx);
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| add_effect(this, track, kind, cx)));
        list = list.child(el);
    }
    list
}

// ---------------------------------------------------------------- rows

/// One instrument row: icon, name, and a "+" that shows on hover.
fn instrument_row(i: usize, inst: Instrument, cx: &mut Context<Studio>) -> Stateful<Div> {
    let name = inst.name();
    let hint = format!("Click to add {name} to the channel rack");
    row(("inst", i), false)
        .child(glyph(inst.icon(), category_color(inst.category())))
        .child(name_cell(name))
        .child(plus_glyph())
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered {
                this.set_hint(hint.clone(), cx);
            }
        }))
        .on_click(cx.listener(move |this, _, _, cx| this.add_instrument(inst, cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let mut items = vec![MenuItem::new("Add to rack", move |this, _, cx| {
                    this.add_instrument(inst, cx)
                })];
                if this.project.channels.get(this.selected_channel).is_some() {
                    items.push(MenuItem::separator());
                    items.push(MenuItem::new(
                        "Replace selected channel's instrument",
                        move |this, _, cx| replace_instrument(this, inst, cx),
                    ));
                }
                this.open_context_menu(ev.position, items, cx);
            }),
        )
}

/// Base of every list row: fixed height, hover tint, and an accent bar + tint when selected.
fn row(id: (&'static str, usize), selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .group(ROW_GROUP)
        .relative()
        .flex()
        .items_center()
        .gap_2()
        .h(px(ROW_H))
        .px_2()
        .rounded(px(4.0))
        .text_size(px(theme::TEXT_XS))
        .text_color(theme::text())
        .cursor_pointer()
        .when(selected, |d| {
            d.bg(theme::with_alpha(theme::accent(), 0.18)).child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(4.0))
                    .bottom(px(4.0))
                    .w(px(2.0))
                    .rounded(px(1.0))
                    .bg(theme::accent()),
            )
        })
        .when(!selected, |d| d.hover(|st| st.bg(theme::raised())))
}

/// Sub-header above each instrument category, with a colored dot.
fn category_label(cat: Category) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .h(px(18.0))
        .px_2()
        .mt_1()
        .text_size(px(10.0))
        .text_color(theme::text_faint())
        .child(
            div()
                .size(px(5.0))
                .flex_none()
                .rounded_full()
                .bg(category_color(cat)),
        )
        .child(cat.label())
}

/// Accent per instrument category: drums orange, bass blue, synths green, keys yellow, pads purple.
fn category_color(cat: Category) -> Rgba {
    match cat {
        Category::Drums => theme::accent(),
        Category::Bass => theme::blue(),
        Category::Synth => theme::green(),
        Category::Keys => theme::yellow(),
        Category::Pads => theme::color(palette_color(4)),
    }
}

/// Colored single-glyph icon cell.
fn glyph(text: &'static str, color: Rgba) -> Div {
    div().w(px(12.0)).flex_none().text_color(color).child(text)
}

/// Narrow colored strip for pattern / channel colors.
fn swatch(color: Rgba) -> Div {
    div()
        .w(px(3.0))
        .h(px(14.0))
        .flex_none()
        .rounded(px(2.0))
        .bg(color)
}

/// Flexible, truncating name cell.
fn name_cell(name: impl Into<SharedString>) -> Div {
    div().flex_1().min_w_0().truncate().child(name.into())
}

/// Dim right-aligned tag (e.g. the bar count of a pattern).
fn tag(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_color(theme::text_dim())
        .child(text.into())
}

/// "+" on the right of a row, visible only while the row is hovered.
fn plus_glyph() -> Div {
    div()
        .flex_none()
        .text_color(theme::accent())
        .opacity(0.0)
        .group_hover(ROW_GROUP, |st| st.opacity(1.0))
        .child("+")
}

/// Dim informational line for empty lists and captions.
fn note(text: impl Into<SharedString>) -> Div {
    div()
        .px_2()
        .py_1()
        .text_size(px(theme::TEXT_XS))
        .text_color(theme::text_faint())
        .child(text.into())
}

// ---------------------------------------------------------------- actions

/// Gives the selected channel `inst` and its default parameters. A channel still named
/// after its old instrument takes the new name; custom names are kept.
fn replace_instrument(this: &mut Studio, inst: Instrument, cx: &mut Context<Studio>) {
    let i = this.selected_channel;
    let Some(ch) = this.project.channels.get_mut(i) else {
        return;
    };
    if ch.name == ch.instrument.name() {
        ch.name = inst.name().to_string();
    }
    ch.instrument = inst;
    ch.params = inst.default_params();
    this.commit(cx);
    this.engine.preview(i, DEFAULT_PITCH);
    this.toast(format!("Replaced with {}", inst.name()), cx);
}

/// Puts `kind` in the first free effect slot of mixer track `track`.
fn add_effect(this: &mut Studio, track: usize, kind: FxKind, cx: &mut Context<Studio>) {
    let Some(mixer) = this.project.mixer.get_mut(track) else {
        return;
    };
    let name = mixer.name.clone();
    match mixer.fx.iter().position(|slot| slot.is_none()) {
        Some(slot) => {
            mixer.fx[slot] = Some(FxSlot::new(kind));
            this.commit(cx);
            this.toast(format!("Added {} to {name}", kind.name()), cx);
        }
        None => this.toast_error(format!("{name} has no free effect slot"), cx),
    }
}

/// Index that keeps the same item selected after removing `removed` from a list of `len` items.
fn selection_after_removal(sel: usize, removed: usize, len: usize) -> usize {
    let sel = if sel > removed { sel - 1 } else { sel };
    sel.min(len.saturating_sub(1))
}

fn delete_channel(this: &mut Studio, i: usize, cx: &mut Context<Studio>) {
    this.project.remove_channel(i);
    this.selected_channel =
        selection_after_removal(this.selected_channel, i, this.project.channels.len());
    this.commit(cx);
}

fn delete_pattern(this: &mut Studio, i: usize, cx: &mut Context<Studio>) {
    // A project always keeps at least one pattern.
    if this.project.patterns.len() <= 1 {
        return;
    }
    this.project.remove_pattern(i);
    let sel = selection_after_removal(this.selected_pattern, i, this.project.patterns.len());
    this.commit(cx);
    this.select_pattern(sel, cx);
}
