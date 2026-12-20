//! Piano Roll panel: edits the notes of the selected channel in the selected pattern.
//!
//! Rows are MIDI pitches (highest on top), columns are sixteenth steps. The grid, the
//! keyboard and the velocity lane are each ONE canvas; hit-testing and editing happen here.
//! Pointer gestures live in `PianoRollState::drag` and commit on every change (`commit`
//! coalesces them into a single undo step).

use std::collections::HashSet;

use gpui::{
    AnyElement, Bounds, Context, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Rgba, ScrollHandle, ScrollWheelEvent, Window, canvas, div, fill, point,
    prelude::*, px, size,
};

use crate::ui::live::Changed;

use super::{theme, widgets};
use crate::project::{MAX_STEPS, Note, PITCH_MAX, PITCH_MIN, Project, STEPS_PER_BAR};
use crate::ui::studio::{Studio, pitch_name};

/// Height of one pitch row.
const ROW_H: f32 = 14.0;
/// Width of the keyboard column.
const KEY_W: f32 = 56.0;
/// Height of the velocity lane.
const VEL_H: f32 = 70.0;
/// Height of the note grid: one row per pitch.
const GRID_H: f32 = (PITCH_MAX - PITCH_MIN + 1) as f32 * ROW_H;
const DEFAULT_ZOOM: f32 = 24.0;
const ZOOM_MIN: f32 = 10.0;
const ZOOM_MAX: f32 = 60.0;
/// Right-most pixels of a note that start a resize drag.
const RESIZE_ZONE: f32 = 6.0;
/// Velocity of notes created with the Draw tool.
const DRAW_VELOCITY: f32 = 0.8;
/// Velocity of notes auditioned from the on-screen keyboard.
const KEY_VELOCITY: f32 = 0.85;
/// Pitch shown near the top of the grid when the panel first opens.
const INITIAL_TOP_PITCH: u8 = 72;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tool {
    #[default]
    Draw,
    Select,
}

/// Grid size for new notes, moves, resizes and quantize.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Snap {
    Step,
    Eighth,
    #[default]
    Quarter,
    Half,
    Bar,
}

impl Snap {
    const ALL: [Snap; 5] = [
        Snap::Step,
        Snap::Eighth,
        Snap::Quarter,
        Snap::Half,
        Snap::Bar,
    ];

    /// Length in sixteenth steps.
    fn steps(self) -> u32 {
        match self {
            Snap::Step => 1,
            Snap::Eighth => 2,
            Snap::Quarter => 4,
            Snap::Half => 8,
            Snap::Bar => STEPS_PER_BAR,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Snap::Step => "1/16",
            Snap::Eighth => "1/8",
            Snap::Quarter => "1/4",
            Snap::Half => "1/2",
            Snap::Bar => "Bar",
        }
    }
}

/// UI-only state for this panel (must stay Default).
#[derive(Default)]
pub struct PianoRollState {
    tool: Tool,
    snap: Snap,
    /// Length of the next note drawn, in steps. 0 = the snap length.
    new_len: u32,
    /// Horizontal zoom in px per step. 0 = default.
    zoom: f32,
    /// Other channels' notes in this pattern are shown as dimmed outlines.
    ghost: bool,
    scroll: ScrollHandle,
    /// The view has been scrolled to its initial position.
    scrolled: bool,
    grid_bounds: widgets::BoundsCell,
    keys_bounds: widgets::BoundsCell,
    vel_bounds: widgets::BoundsCell,
    /// Selected notes keyed by (start, pitch). Only valid for `owner`.
    selected: HashSet<(u32, u8)>,
    /// (pattern, channel) the selection belongs to.
    owner: (usize, usize),
    drag: Option<Drag>,
    /// On-screen key being held: (channel, pitch). Sounds via `note_on`.
    held_key: Option<(usize, u8)>,
}

impl PianoRollState {
    fn zoom_px(&self) -> f32 {
        if self.zoom > 0.0 {
            self.zoom
        } else {
            DEFAULT_ZOOM
        }
    }

    /// Length of a newly drawn note, in steps.
    fn draw_len(&self) -> u32 {
        if self.new_len > 0 {
            self.new_len
        } else {
            self.snap.steps()
        }
    }
}

/// A pointer gesture in progress. Note indices stay valid while it runs (gestures only
/// change positions and velocities); `owner` and `count` detect a channel switch or an
/// undo, which drop the gesture.
struct Drag {
    owner: (usize, usize),
    count: usize,
    gesture: Gesture,
}

enum Gesture {
    /// Moves `items` (note index, note as it was at press time) by a snapped offset.
    Move {
        items: Vec<(usize, Note)>,
        /// Index into `items` of the note under the pointer (previewed while moving).
        primary: usize,
        press: (f32, f32),
        dx: i32,
        dp: i32,
        /// A plain click on one of several selected notes narrows the selection to it
        /// on release, if the notes did not move.
        collapse: bool,
    },
    /// Changes the length of note `idx`.
    Resize {
        idx: usize,
        note: Note,
        press_x: f32,
    },
    /// Rubber-band selection on top of `base` (the selection kept by Shift).
    Marquee {
        anchor: (f32, f32),
        now: (f32, f32),
        base: HashSet<(u32, u8)>,
    },
    /// Sets the velocity of the notes `items` from the lane's y position.
    Velocity { items: Vec<usize> },
}

/// Per-frame copy of what a canvas paints. Canvas closures must be 'static.
struct View {
    sw: f32,
    steps: u32,
    color: Rgba,
    /// This channel's notes, each with its selected flag.
    notes: Vec<(Note, bool)>,
    /// Other channels' notes and their colors (only when ghosts are enabled).
    ghosts: Vec<(Note, Rgba)>,
    playhead: Option<f32>,
}

impl Studio {
    pub fn render_piano_roll(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (ch, pi) = (self.selected_channel, self.selected_pattern);
        let Some(channel) = self.project.channels.get(ch) else {
            return empty_state("Add a channel to edit its notes");
        };
        let Some(pattern) = self.project.patterns.get(pi) else {
            return empty_state("Add a pattern to edit its notes");
        };
        let color = theme::color(channel.color);
        let (channel_name, pattern_name) = (channel.name.clone(), pattern.name.clone());
        let steps = pattern.length_steps();
        let notes: Vec<Note> = pattern.notes.get(ch).cloned().unwrap_or_default();
        let ghost = self.piano_roll.ghost;
        let ghosts = if ghost {
            self.pr_ghosts(ch, color)
        } else {
            Vec::new()
        };

        // A selection belongs to one channel in one pattern; forget it when that changes,
        // and drop keys whose notes no longer exist (undo, redo, loads).
        if self.piano_roll.owner != (pi, ch) {
            self.piano_roll.owner = (pi, ch);
            self.piano_roll.selected.clear();
            self.piano_roll.drag = None;
        }
        let live: HashSet<(u32, u8)> = notes.iter().map(key).collect();
        self.piano_roll.selected.retain(|k| live.contains(k));
        if !self.piano_roll.scrolled {
            self.piano_roll.scrolled = true;
            let top = row_top(INITIAL_TOP_PITCH) - ROW_H;
            self.piano_roll.scroll.set_offset(point(px(0.0), px(-top)));
        }

        let (tool, snap) = (self.piano_roll.tool, self.piano_roll.snap);
        let sw = self.piano_roll.zoom_px();
        let flagged: Vec<(Note, bool)> = notes
            .iter()
            .map(|n| (*n, self.piano_roll.selected.contains(&key(n))))
            .collect();
        // the playhead line is painted by the live overlay (see live.rs)
        let playhead: Option<f32> = None;
        let held = self
            .piano_roll
            .held_key
            .filter(|(c, _)| *c == ch)
            .map(|(_, p)| p);
        let grid_view = View {
            sw,
            steps,
            color,
            notes: flagged.clone(),
            ghosts,
            playhead,
        };
        let lane_view = View {
            sw,
            steps,
            color,
            notes: flagged,
            ghosts: Vec::new(),
            playhead: None,
        };
        let grid_w = MAX_STEPS as f32 * sw;

        let header = header_bar(cx, color, channel_name, pattern_name, tool, snap, ghost);
        let grid = grid_el(
            cx,
            &self.piano_roll.grid_bounds,
            grid_view,
            grid_hint(tool),
            self.geom.clone(),
        );
        let keys = keys_el(cx, &self.piano_roll.keys_bounds, held);
        let lane = lane_el(cx, &self.piano_roll.vel_bounds, lane_view, grid_w);
        let lane_label = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .w(px(KEY_W))
            .h(px(VEL_H))
            .pr_2()
            .bg(theme::panel_alt())
            .border_r_1()
            .border_color(theme::border())
            .text_size(px(theme::TEXT_XS))
            .text_color(theme::text_faint())
            .child("Vel");

        // Keys, grid and lane scroll together; the content is sized for both axes.
        let body = div()
            .id("pr-scroll")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&self.piano_roll.scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(px(KEY_W + grid_w))
                    .h(px(GRID_H + VEL_H))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_none()
                            .h(px(GRID_H))
                            .child(keys)
                            .child(grid),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_none()
                            .h(px(VEL_H))
                            .child(lane_label)
                            .child(lane),
                    ),
            );

        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.0))
            .px_2()
            .border_t_1()
            .border_color(theme::border())
            .text_size(px(theme::TEXT_XS))
            .text_color(theme::text_faint())
            .child("Draw: click add · drag move · edge resize · right-click delete · Shift-drag select · Del/Ctrl+A/Ctrl+D/arrows");

        // Root listeners see the pointer anywhere in the panel, so gestures that leave the
        // grid keep working and a release anywhere ends them.
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .on_mouse_move(
                cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.pr_pointer_move(ev, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.pr_end_drag(cx);
                    this.pr_release_key(cx);
                }),
            )
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }

    /// Key presses while this panel's tab is active. Return true if handled
    /// (stops the typing keyboard / shortcuts from seeing it).
    pub fn piano_roll_key_down(
        &mut self,
        ev: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        // Plain keys only act on a selection, so typing-keyboard notes still play otherwise.
        let plain = !m.control && !m.alt && !m.platform;
        let has_sel = !self.piano_roll.selected.is_empty();
        let step = self.piano_roll.snap.steps() as i32;
        match ks.key.as_str() {
            "delete" | "backspace" if plain => self.pr_delete_selected(cx),
            "a" if m.control => {
                self.pr_select_all(cx);
                true
            }
            "d" if m.control => self.pr_duplicate(cx),
            "escape" if plain && has_sel => {
                self.piano_roll.selected.clear();
                cx.changed();
                true
            }
            "up" if plain && has_sel => self.pr_nudge_selected(0, if m.shift { 12 } else { 1 }, cx),
            "down" if plain && has_sel => {
                self.pr_nudge_selected(0, if m.shift { -12 } else { -1 }, cx)
            }
            "left" if plain && has_sel => self.pr_nudge_selected(-step, 0, cx),
            "right" if plain && has_sel => self.pr_nudge_selected(step, 0, cx),
            _ => false,
        }
    }

    // ================================================================ state helpers

    /// (pattern, channel) that the piano roll edits.
    fn pr_target(&self) -> (usize, usize) {
        (self.selected_pattern, self.selected_channel)
    }

    fn pr_steps(&self) -> u32 {
        self.project
            .patterns
            .get(self.selected_pattern)
            .map_or(0, |p| p.length_steps())
    }

    fn pr_notes_ref(&self) -> &[Note] {
        let (p, c) = self.pr_target();
        match self.project.patterns.get(p).and_then(|q| q.notes.get(c)) {
            Some(v) => v,
            None => &[],
        }
    }

    fn pr_note(&self, idx: usize) -> Option<Note> {
        self.pr_notes_ref().get(idx).copied()
    }

    /// A gesture starting now on the current target.
    fn pr_drag(&self, gesture: Gesture) -> Drag {
        Drag {
            owner: self.pr_target(),
            count: self.pr_notes_ref().len(),
            gesture,
        }
    }

    /// Other channels' notes in the selected pattern, with their colors.
    fn pr_ghosts(&self, ch: usize, fallback: Rgba) -> Vec<(Note, Rgba)> {
        let Some(pattern) = self.project.patterns.get(self.selected_pattern) else {
            return Vec::new();
        };
        pattern
            .notes
            .iter()
            .enumerate()
            .filter(|(c, _)| *c != ch)
            .flat_map(|(c, list)| {
                let gc = self
                    .project
                    .channels
                    .get(c)
                    .map_or(fallback, |k| theme::color(k.color));
                list.iter().map(move |n| (*n, gc))
            })
            .collect()
    }

    /// Note under the local grid point (x, y): its index, and whether the point is in its
    /// resize zone at the right edge.
    fn pr_hit(&self, x: f32, y: f32) -> Option<(usize, bool)> {
        let sw = self.piano_roll.zoom_px();
        self.pr_notes_ref()
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, n)| {
                if !pitch_visible(n.pitch) {
                    return None;
                }
                let x0 = n.start as f32 * sw;
                let x1 = (n.start + n.length) as f32 * sw;
                let y0 = row_top(n.pitch);
                let inside = x >= x0 && x < x1 && y >= y0 && y < y0 + ROW_H;
                let zone = RESIZE_ZONE.min((x1 - x0) / 2.0);
                inside.then_some((i, x >= x1 - zone))
            })
    }

    // ================================================================ header actions

    fn pr_set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.piano_roll.tool = tool;
        cx.changed();
    }

    fn pr_set_snap(&mut self, snap: Snap, cx: &mut Context<Self>) {
        self.piano_roll.snap = snap;
        // The snap value is also the default length of new notes.
        self.piano_roll.new_len = 0;
        cx.changed();
    }

    fn pr_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.piano_roll.zoom = (self.piano_roll.zoom_px() + delta).clamp(ZOOM_MIN, ZOOM_MAX);
        cx.changed();
    }

    fn pr_toggle_ghost(&mut self, cx: &mut Context<Self>) {
        self.piano_roll.ghost = !self.piano_roll.ghost;
        cx.changed();
    }

    fn pr_clear(&mut self, cx: &mut Context<Self>) {
        let (p, c) = self.pr_target();
        let Some(notes) = notes_mut(&mut self.project, p, c) else {
            return;
        };
        if notes.is_empty() {
            return;
        }
        notes.clear();
        self.piano_roll.selected.clear();
        self.commit(cx);
    }

    /// Snaps the selected notes' starts (or every note's, if nothing is selected) to the grid.
    fn pr_quantize(&mut self, cx: &mut Context<Self>) {
        let snap = self.piano_roll.snap.steps();
        let steps = self.pr_steps();
        let (p, c) = self.pr_target();
        let only_selected = !self.piano_roll.selected.is_empty();
        let mut changed = false;
        let mut sel = HashSet::new();
        if let Some(notes) = notes_mut(&mut self.project, p, c) {
            for n in notes.iter_mut() {
                let picked = self.piano_roll.selected.contains(&key(n));
                if only_selected && !picked {
                    continue;
                }
                let q = ((n.start + snap / 2) / snap * snap).min(steps.saturating_sub(1));
                if q != n.start {
                    n.start = q;
                    changed = true;
                }
                if picked {
                    sel.insert(key(n));
                }
            }
        }
        self.piano_roll.selected = sel;
        if changed {
            self.commit(cx);
        }
    }

    // ================================================================ grid pointer

    /// Mouse down on the grid (local px). `double` = second click of a double-click.
    fn pr_grid_press(
        &mut self,
        x: f32,
        y: f32,
        double: bool,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let hit = self.pr_hit(x, y);
        if double {
            if let Some((idx, _)) = hit {
                self.pr_remove(vec![idx], cx);
            }
            return;
        }
        match hit {
            Some((idx, true)) if self.piano_roll.tool == Tool::Draw && !extend => {
                self.pr_begin_resize(idx, x)
            }
            Some((idx, _)) => self.pr_begin_move(idx, (x, y), extend, cx),
            None if extend => self.pr_begin_marquee((x, y), true, cx),
            None if self.piano_roll.tool == Tool::Draw => self.pr_draw(x, y, cx),
            None => self.pr_begin_marquee((x, y), false, cx),
        }
    }

    /// Draw tool on empty grid: adds a note (previewed) and starts moving it.
    fn pr_draw(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        let sw = self.piano_roll.zoom_px();
        let snap = self.piano_roll.snap.steps();
        let steps = self.pr_steps();
        let Some(pitch) = pitch_at(y) else { return };
        if x < 0.0 {
            return;
        }
        let start = (x / sw / snap as f32).floor() as u32 * snap;
        if start >= steps {
            return;
        }
        let length = self.piano_roll.draw_len().min(steps - start).max(1);
        let overlaps = self
            .pr_notes_ref()
            .iter()
            .any(|n| n.pitch == pitch && n.start < start + length && start < n.start + n.length);
        if overlaps {
            return;
        }
        let (p, c) = self.pr_target();
        let Some(notes) = notes_mut(&mut self.project, p, c) else {
            return;
        };
        notes.push(Note {
            start,
            length,
            pitch,
            velocity: DRAW_VELOCITY,
        });
        let idx = notes.len() - 1;
        let note = notes[idx];
        let count = notes.len();
        self.piano_roll.selected = HashSet::from([key(&note)]);
        self.piano_roll.drag = Some(Drag {
            owner: (p, c),
            count,
            gesture: Gesture::Move {
                items: vec![(idx, note)],
                primary: 0,
                press: (x, y),
                dx: 0,
                dp: 0,
                collapse: false,
            },
        });
        self.engine.preview(c, pitch);
        self.commit(cx);
    }

    /// Press on a note body: selects it (Shift/Ctrl toggles instead) and starts a move of
    /// the whole selection when the note is part of it.
    fn pr_begin_move(
        &mut self,
        idx: usize,
        press: (f32, f32),
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(note) = self.pr_note(idx) else {
            return;
        };
        let k = key(&note);
        if extend {
            if !self.piano_roll.selected.remove(&k) {
                self.piano_roll.selected.insert(k);
            }
            cx.changed();
            return;
        }
        let was_selected = self.piano_roll.selected.contains(&k);
        let items: Vec<(usize, Note)> = if was_selected {
            let sel = &self.piano_roll.selected;
            self.pr_notes_ref()
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, n)| sel.contains(&key(n)))
                .collect()
        } else {
            self.piano_roll.selected = HashSet::from([k]);
            vec![(idx, note)]
        };
        let primary = items.iter().position(|(i, _)| *i == idx).unwrap_or(0);
        let collapse = was_selected && items.len() > 1;
        self.piano_roll.drag = Some(self.pr_drag(Gesture::Move {
            items,
            primary,
            press,
            dx: 0,
            dp: 0,
            collapse,
        }));
        self.engine.preview(self.selected_channel, note.pitch);
        cx.changed();
    }

    fn pr_begin_resize(&mut self, idx: usize, x: f32) {
        if let Some(note) = self.pr_note(idx) {
            self.piano_roll.drag = Some(self.pr_drag(Gesture::Resize {
                idx,
                note,
                press_x: x,
            }));
        }
    }

    /// Starts a rubber-band selection at `pos`. `extend` keeps the current selection.
    fn pr_begin_marquee(&mut self, pos: (f32, f32), extend: bool, cx: &mut Context<Self>) {
        let base = if extend {
            self.piano_roll.selected.clone()
        } else {
            HashSet::new()
        };
        self.piano_roll.selected = base.clone();
        self.piano_roll.drag = Some(self.pr_drag(Gesture::Marquee {
            anchor: pos,
            now: pos,
            base,
        }));
        cx.changed();
    }

    /// Right-click (or right-drag) erases the note under the pointer.
    fn pr_erase_at(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        if let Some((idx, _)) = self.pr_hit(x, y) {
            self.pr_remove(vec![idx], cx);
        }
    }

    /// Removes the notes at `idxs` and drops their selection.
    fn pr_remove(&mut self, mut idxs: Vec<usize>, cx: &mut Context<Self>) {
        let (p, c) = self.pr_target();
        let Some(notes) = notes_mut(&mut self.project, p, c) else {
            return;
        };
        idxs.sort_unstable();
        idxs.dedup();
        for &i in idxs.iter().rev() {
            if i < notes.len() {
                notes.remove(i);
            }
        }
        let live: HashSet<(u32, u8)> = notes.iter().map(key).collect();
        self.piano_roll.selected.retain(|k| live.contains(k));
        self.commit(cx);
    }

    fn pr_pointer_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let grid = widgets::local_pos(&self.piano_roll.grid_bounds, ev.position);
        match ev.pressed_button {
            Some(MouseButton::Left) => {
                // A held key sounds while the pointer stays on the keys; gliding along them
                // re-pitches it, and leaving them releases it.
                let (kx, ky) = widgets::local_pos(&self.piano_roll.keys_bounds, ev.position);
                let on_keys = (0.0..KEY_W).contains(&kx) && (0.0..GRID_H).contains(&ky);
                if !on_keys {
                    self.pr_release_key(cx);
                } else if let Some((ch, held)) = self.piano_roll.held_key
                    && let Some(p) = pitch_at(ky)
                    && p != held
                {
                    self.engine.note_off(ch, held);
                    self.engine.note_on(ch, p, KEY_VELOCITY);
                    self.piano_roll.held_key = Some((ch, p));
                    cx.changed();
                }
                let lane = widgets::local_pos(&self.piano_roll.vel_bounds, ev.position);
                self.pr_drag_move(grid, lane, cx);
            }
            Some(MouseButton::Right) => self.pr_erase_at(grid.0, grid.1, cx),
            // No button down: a release we did not see ends any gesture.
            _ => {
                self.pr_end_drag(cx);
                self.pr_release_key(cx);
            }
        }
    }

    /// Applies the pointer position to the active gesture. `grid` is local to the grid,
    /// `lane` local to the velocity lane.
    fn pr_drag_move(&mut self, grid: (f32, f32), lane: (f32, f32), cx: &mut Context<Self>) {
        let Some(mut drag) = self.piano_roll.drag.take() else {
            return;
        };
        let (p, c) = self.pr_target();
        if drag.owner != (p, c) || drag.count != self.pr_notes_ref().len() {
            return; // channel switched, or the list changed under us (undo): drop the gesture
        }
        let sw = self.piano_roll.zoom_px();
        let snap = self.piano_roll.snap.steps() as i32;
        let steps = self.pr_steps() as i32;
        match &mut drag.gesture {
            Gesture::Move {
                items,
                primary,
                press,
                dx,
                dp,
                ..
            } => {
                let (min_s, max_s) = min_max(items.iter().map(|(_, n)| n.start as i32));
                let (min_p, max_p) = min_max(items.iter().map(|(_, n)| n.pitch as i32));
                // Horizontal moves snap to the grid; vertical moves are whole semitones.
                let want_dx = ((grid.0 - press.0) / sw / snap as f32).round() as i32 * snap;
                let lo_x = -min_s;
                let hi_x = (steps - 1 - max_s).max(lo_x);
                let ndx = want_dx.max(lo_x).min(hi_x);
                let want_dp = -((grid.1 - press.1) / ROW_H).round() as i32;
                let lo_p = PITCH_MIN as i32 - min_p;
                let hi_p = (PITCH_MAX as i32 - max_p).max(lo_p);
                let ndp = want_dp.max(lo_p).min(hi_p);
                if (ndx, ndp) != (*dx, *dp) {
                    if let Some(notes) = notes_mut(&mut self.project, p, c) {
                        let mut sel = HashSet::with_capacity(items.len());
                        for (i, orig) in items.iter() {
                            if let Some(n) = notes.get_mut(*i) {
                                n.start = (orig.start as i32 + ndx).max(0) as u32;
                                n.pitch = (orig.pitch as i32 + ndp).clamp(0, 127) as u8;
                                sel.insert(key(n));
                            }
                        }
                        self.piano_roll.selected = sel;
                    }
                    if ndp != *dp
                        && let Some((_, n)) = items.get(*primary)
                    {
                        self.engine
                            .preview(c, (n.pitch as i32 + ndp).clamp(0, 127) as u8);
                    }
                    *dx = ndx;
                    *dp = ndp;
                    self.commit(cx);
                }
            }
            Gesture::Resize { idx, note, press_x } => {
                let max_len = (steps - note.start as i32).max(1);
                let target = note.length as f32 + (grid.0 - *press_x) / sw;
                let len = ((target / snap as f32).round() as i32 * snap)
                    .max(snap)
                    .min(max_len) as u32;
                let mut changed = false;
                if let Some(n) = notes_mut(&mut self.project, p, c).and_then(|v| v.get_mut(*idx))
                    && n.length != len
                {
                    n.length = len;
                    changed = true;
                }
                if changed {
                    // The resized length becomes the length of the next note drawn.
                    self.piano_roll.new_len = len;
                    self.commit(cx);
                }
            }
            Gesture::Marquee { anchor, now, base } => {
                *now = grid;
                let (x0, x1) = (anchor.0.min(now.0), anchor.0.max(now.0));
                let (y0, y1) = (anchor.1.min(now.1), anchor.1.max(now.1));
                let mut sel = base.clone();
                for n in self.pr_notes_ref() {
                    let (nx0, nx1) = (n.start as f32 * sw, (n.start + n.length) as f32 * sw);
                    let ny0 = row_top(n.pitch);
                    if nx0 < x1 && nx1 > x0 && ny0 < y1 && ny0 + ROW_H > y0 {
                        sel.insert(key(n));
                    }
                }
                self.piano_roll.selected = sel;
                cx.changed();
            }
            Gesture::Velocity { items } => {
                let v = (1.0 - lane.1 / VEL_H).clamp(0.0, 1.0);
                let mut changed = false;
                if let Some(notes) = notes_mut(&mut self.project, p, c) {
                    for &i in items.iter() {
                        if let Some(n) = notes.get_mut(i)
                            && n.velocity != v
                        {
                            n.velocity = v;
                            changed = true;
                        }
                    }
                }
                if changed {
                    self.commit(cx);
                }
            }
        }
        self.piano_roll.drag = Some(drag);
    }

    /// Ends the active gesture. A plain click on one of several selected notes narrows the
    /// selection to that note.
    fn pr_end_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.piano_roll.drag.take() else {
            return;
        };
        if let Gesture::Move {
            items,
            primary,
            dx: 0,
            dp: 0,
            collapse: true,
            ..
        } = &drag.gesture
            && let Some((_, n)) = items.get(*primary)
        {
            self.piano_roll.selected = HashSet::from([key(n)]);
            cx.changed();
        }
    }

    // ================================================================ velocity lane

    /// Press in the lane: edits the notes whose start is under the cursor (within half a
    /// step). If any of them is selected, the whole selection is edited instead.
    fn pr_vel_press(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        let sw = self.piano_roll.zoom_px();
        let notes = self.pr_notes_ref();
        let near: Vec<usize> = notes
            .iter()
            .enumerate()
            .filter(|(_, n)| (n.start as f32 - x / sw).abs() <= 0.5)
            .map(|(i, _)| i)
            .collect();
        if near.is_empty() {
            return;
        }
        let sel = &self.piano_roll.selected;
        let items = if near.iter().any(|&i| sel.contains(&key(&notes[i]))) {
            notes
                .iter()
                .enumerate()
                .filter(|(_, n)| sel.contains(&key(n)))
                .map(|(i, _)| i)
                .collect()
        } else {
            near
        };
        self.piano_roll.drag = Some(self.pr_drag(Gesture::Velocity { items }));
        // Lane gestures only use the lane position; the grid position is ignored.
        self.pr_drag_move((0.0, 0.0), (x, y), cx);
    }

    // ================================================================ keyboard column

    fn pr_key_press(&mut self, y: f32, cx: &mut Context<Self>) {
        self.pr_release_key(cx);
        let Some(p) = pitch_at(y) else { return };
        let ch = self.selected_channel;
        self.engine.note_on(ch, p, KEY_VELOCITY);
        self.piano_roll.held_key = Some((ch, p));
        cx.changed();
    }

    fn pr_release_key(&mut self, cx: &mut Context<Self>) {
        if let Some((ch, p)) = self.piano_roll.held_key.take() {
            self.engine.note_off(ch, p);
            cx.changed();
        }
    }

    // ================================================================ selection edits

    fn pr_select_all(&mut self, cx: &mut Context<Self>) {
        self.piano_roll.selected = self.pr_notes_ref().iter().map(key).collect();
        cx.changed();
    }

    fn pr_delete_selected(&mut self, cx: &mut Context<Self>) -> bool {
        let sel = &self.piano_roll.selected;
        let idxs: Vec<usize> = self
            .pr_notes_ref()
            .iter()
            .enumerate()
            .filter(|(_, n)| sel.contains(&key(n)))
            .map(|(i, _)| i)
            .collect();
        if idxs.is_empty() {
            return false;
        }
        self.pr_remove(idxs, cx);
        true
    }

    /// Copies the selection to the right, placed one selection-width after it (Ctrl+D).
    /// The copies become the new selection.
    fn pr_duplicate(&mut self, cx: &mut Context<Self>) -> bool {
        let steps = self.pr_steps();
        let (p, c) = self.pr_target();
        let sel = self.piano_roll.selected.clone();
        let Some(notes) = notes_mut(&mut self.project, p, c) else {
            return false;
        };
        let picked: Vec<Note> = notes
            .iter()
            .filter(|n| sel.contains(&key(n)))
            .copied()
            .collect();
        if picked.is_empty() {
            return false;
        }
        let first = picked.iter().map(|n| n.start).min().unwrap_or(0);
        let end = picked.iter().map(|n| n.start + n.length).max().unwrap_or(0);
        let span = end - first;
        let mut new_sel = HashSet::new();
        for n in picked {
            let start = n.start + span;
            if start >= steps {
                continue;
            }
            let copy = Note {
                start,
                length: n.length.min(steps - start).max(1),
                ..n
            };
            let overlaps = notes.iter().any(|o| {
                o.pitch == copy.pitch
                    && o.start < copy.start + copy.length
                    && copy.start < o.start + o.length
            });
            if !overlaps {
                new_sel.insert(key(&copy));
                notes.push(copy);
            }
        }
        if !new_sel.is_empty() {
            self.piano_roll.selected = new_sel;
            self.commit(cx);
        }
        true
    }

    /// Moves the selected notes by whole steps and semitones, clamped so that the whole
    /// selection stays inside the pattern and the pitch range.
    fn pr_nudge_selected(&mut self, dstart: i32, dpitch: i32, cx: &mut Context<Self>) -> bool {
        let steps = self.pr_steps() as i32;
        let (p, c) = self.pr_target();
        let sel = self.piano_roll.selected.clone();
        let Some(notes) = notes_mut(&mut self.project, p, c) else {
            return false;
        };
        let idxs: Vec<usize> = (0..notes.len())
            .filter(|&i| sel.contains(&key(&notes[i])))
            .collect();
        if idxs.is_empty() {
            return false;
        }
        let (min_s, max_s) = min_max(idxs.iter().map(|&i| notes[i].start as i32));
        let (min_p, max_p) = min_max(idxs.iter().map(|&i| notes[i].pitch as i32));
        let lo_s = -min_s;
        let ds = dstart.max(lo_s).min((steps - 1 - max_s).max(lo_s));
        let lo_p = PITCH_MIN as i32 - min_p;
        let dp = dpitch.max(lo_p).min((PITCH_MAX as i32 - max_p).max(lo_p));
        if ds == 0 && dp == 0 {
            return true;
        }
        let mut new_sel = HashSet::new();
        for &i in &idxs {
            let n = &mut notes[i];
            n.start = (n.start as i32 + ds).max(0) as u32;
            n.pitch = (n.pitch as i32 + dp).clamp(0, 127) as u8;
            new_sel.insert(key(n));
        }
        let first_pitch = notes[idxs[0]].pitch;
        self.piano_roll.selected = new_sel;
        if dp != 0 {
            self.engine.preview(c, first_pitch);
        }
        self.commit(cx);
        true
    }
}

// ==================================================================== element builders

/// Panel header: channel and pattern names, tools, snap, edit actions, zoom and ghosts.
fn header_bar(
    cx: &mut Context<Studio>,
    color: Rgba,
    channel: String,
    pattern: String,
    tool: Tool,
    snap: Snap,
    ghost: bool,
) -> gpui::Div {
    widgets::panel_header("Piano Roll")
        .child(div().size(px(8.0)).flex_none().rounded_full().bg(color))
        .child(div().max_w(px(150.0)).truncate().child(channel))
        .child(div().text_color(theme::text_faint()).child("·"))
        .child(
            div()
                .max_w(px(150.0))
                .truncate()
                .text_color(theme::text_dim())
                .child(pattern),
        )
        .child(div().flex_1())
        .child(tool_btn(
            "pr-draw",
            "Draw",
            tool == Tool::Draw,
            "Draw: click adds a note, drag moves it, drag its right edge to resize",
            |this, cx| this.pr_set_tool(Tool::Draw, cx),
            cx,
        ))
        .child(tool_btn(
            "pr-select",
            "Select",
            tool == Tool::Select,
            "Select: drag on empty space to box-select, drag selected notes to move them",
            |this, cx| this.pr_set_tool(Tool::Select, cx),
            cx,
        ))
        .child(divider())
        .children(Snap::ALL.map(|s| {
            tool_btn(
                ("pr-snap", s as usize),
                s.label(),
                snap == s,
                "Grid for new notes, moves, resizes and quantize",
                move |this, cx| this.pr_set_snap(s, cx),
                cx,
            )
        }))
        .child(divider())
        .child(tool_btn(
            "pr-quant",
            "Quantize",
            false,
            "Snap the selected notes (or all notes) to the grid",
            |this, cx| this.pr_quantize(cx),
            cx,
        ))
        .child(tool_btn(
            "pr-clear",
            "Clear",
            false,
            "Delete every note of this channel in this pattern",
            |this, cx| this.pr_clear(cx),
            cx,
        ))
        .child(divider())
        .child(tool_btn(
            "pr-zoom-out",
            "-",
            false,
            "Zoom out (Ctrl+wheel)",
            |this, cx| this.pr_zoom(-2.0, cx),
            cx,
        ))
        .child(tool_btn(
            "pr-zoom-in",
            "+",
            false,
            "Zoom in (Ctrl+wheel)",
            |this, cx| this.pr_zoom(2.0, cx),
            cx,
        ))
        .child(tool_btn(
            "pr-ghost",
            "Ghost",
            ghost,
            "Show other channels' notes in this pattern as dim outlines",
            |this, cx| this.pr_toggle_ghost(cx),
            cx,
        ))
}

/// Header button with a status-bar hint; `on` runs on click.
fn tool_btn(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    active: bool,
    tip: &'static str,
    on: impl Fn(&mut Studio, &mut Context<Studio>) + 'static,
    cx: &mut Context<Studio>,
) -> gpui::Stateful<gpui::Div> {
    let el = widgets::button(id, label, active)
        .on_click(cx.listener(move |this, _, _, cx| on(this, cx)));
    widgets::hint(el, tip, cx)
}

fn grid_hint(tool: Tool) -> &'static str {
    match tool {
        Tool::Draw => {
            "Click: add note · drag: move · right edge: resize · right-click or double-click: delete · Shift-drag: select"
        }
        Tool::Select => {
            "Click: select · Shift-click: toggle · drag: box-select or move selection · right-click: delete"
        }
    }
}

/// The note grid: one canvas for everything, with mouse handling on the wrapper.
fn grid_el(
    cx: &mut Context<Studio>,
    bounds: &widgets::BoundsCell,
    view: View,
    hint: &'static str,
    geom: crate::ui::live::Geom,
) -> AnyElement {
    let width = MAX_STEPS as f32 * view.sw;
    let el = div()
        .id("pr-grid")
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(GRID_H))
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    geom.piano_head.set(Some(crate::ui::live::LineGeom {
                        clip: crate::ui::live::Clip::capture(b, window),
                        x0: 0.0,
                        px_per_step: view.sw,
                    }));
                    paint_grid(window, b, &view)
                },
            )
            .absolute()
            .size_full(),
        )
        .child(widgets::track_bounds(bounds))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                let (x, y) = widgets::local_pos(&this.piano_roll.grid_bounds, ev.position);
                let extend = ev.modifiers.shift || ev.modifiers.control;
                this.pr_grid_press(x, y, ev.click_count >= 2, extend, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                let (x, y) = widgets::local_pos(&this.piano_roll.grid_bounds, ev.position);
                this.pr_erase_at(x, y, cx);
            }),
        )
        .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
            // Ctrl+wheel zooms; plain wheel scrolls the view as usual.
            let d = widgets::scroll_lines(&ev.delta);
            if ev.modifiers.control && d != 0.0 {
                cx.stop_propagation();
                this.pr_zoom(d.signum() * 2.0, cx);
            }
        }));
    widgets::hint(el, hint, cx).into_any_element()
}

/// Piano keys; clicking or dragging across them auditions the channel.
fn keys_el(cx: &mut Context<Studio>, bounds: &widgets::BoundsCell, held: Option<u8>) -> AnyElement {
    let mut el = div()
        .id("pr-keys")
        .relative()
        .flex_none()
        .w(px(KEY_W))
        .h(px(GRID_H))
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| paint_keys(window, b, held),
            )
            .absolute()
            .size_full(),
        )
        .child(widgets::track_bounds(bounds))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                let (_, y) = widgets::local_pos(&this.piano_roll.keys_bounds, ev.position);
                this.pr_key_press(y, cx);
            }),
        );
    // Octave labels on the C keys.
    for p in (PITCH_MIN..=PITCH_MAX).filter(|p| p % 12 == 0) {
        el = el.child(
            div()
                .absolute()
                .left(px(4.0))
                .top(px(row_top(p)))
                .h(px(ROW_H))
                .flex()
                .items_center()
                .text_size(px(theme::TEXT_XS))
                .text_color(theme::black_key())
                .child(pitch_name(p)),
        );
    }
    widgets::hint(
        el,
        "Click or drag across the keys to audition this channel",
        cx,
    )
    .into_any_element()
}

/// Velocity lane under the grid.
fn lane_el(
    cx: &mut Context<Studio>,
    bounds: &widgets::BoundsCell,
    view: View,
    width: f32,
) -> AnyElement {
    let el = div()
        .id("pr-vel")
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(VEL_H))
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| paint_lane(window, b, &view),
            )
            .absolute()
            .size_full(),
        )
        .child(widgets::track_bounds(bounds))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                let (x, y) = widgets::local_pos(&this.piano_roll.vel_bounds, ev.position);
                this.pr_vel_press(x, y, cx);
            }),
        );
    widgets::hint(
        el,
        "Drag in the lane to set the velocity of the notes under the cursor",
        cx,
    )
    .into_any_element()
}

fn empty_state(message: &'static str) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::panel())
        .child(widgets::panel_header("Piano Roll"))
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::text_dim())
                .child(message),
        )
        .into_any_element()
}

fn divider() -> gpui::Div {
    div().w(px(1.0)).h(px(16.0)).flex_none().bg(theme::border())
}

// ==================================================================== free helpers

/// Mutable notes of one channel in one pattern.
fn notes_mut(project: &mut Project, pattern: usize, channel: usize) -> Option<&mut Vec<Note>> {
    project.patterns.get_mut(pattern)?.notes.get_mut(channel)
}

/// Selection key of a note.
fn key(n: &Note) -> (u32, u8) {
    (n.start, n.pitch)
}

/// (min, max) of the values, or (0, 0) when there are none.
fn min_max(vals: impl Iterator<Item = i32>) -> (i32, i32) {
    let (lo, hi) = vals.fold((i32::MAX, i32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
    if lo > hi { (0, 0) } else { (lo, hi) }
}

/// Black keys on a piano: C#, D#, F#, G#, A#.
fn is_black(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

fn pitch_visible(pitch: u8) -> bool {
    (PITCH_MIN..=PITCH_MAX).contains(&pitch)
}

/// Y offset of a pitch's row inside the grid.
fn row_top(pitch: u8) -> f32 {
    (PITCH_MAX as i32 - pitch as i32) as f32 * ROW_H
}

/// Pitch of the row under local y, if it is a valid pitch.
fn pitch_at(y: f32) -> Option<u8> {
    let p = PITCH_MAX as i32 - (y / ROW_H).floor() as i32;
    (PITCH_MIN as i32..=PITCH_MAX as i32)
        .contains(&p)
        .then_some(p as u8)
}

/// (x, y, width) of a note's box inside its row, inset by 1px.
fn note_box(n: &Note, sw: f32) -> (f32, f32, f32) {
    (
        n.start as f32 * sw + 1.0,
        row_top(n.pitch) + 1.0,
        (n.length as f32 * sw - 2.0).max(2.0),
    )
}

fn origin_size(b: Bounds<Pixels>) -> ((f32, f32), f32, f32) {
    (
        (f32::from(b.origin.x), f32::from(b.origin.y)),
        f32::from(b.size.width),
        f32::from(b.size.height),
    )
}

/// Box at (x, y) relative to the canvas origin `o`.
fn rect(o: (f32, f32), x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(o.0 + x), px(o.1 + y)), size(px(w), px(h)))
}

/// Darkens the canvas beyond the pattern's last step.
fn shade_past_end(
    window: &mut Window,
    o: (f32, f32),
    w: f32,
    h: f32,
    steps: u32,
    sw: f32,
    c: Rgba,
) {
    let end = steps as f32 * sw;
    if end < w {
        window.paint_quad(fill(rect(o, end, 0.0, w - end, h), c));
    }
}

/// Row backgrounds, lines, ghosts, notes and playhead of the grid, in one canvas.
fn paint_grid(window: &mut Window, b: Bounds<Pixels>, v: &View) {
    let (o, w, h) = origin_size(b);
    let sw = v.sw;
    let black_row = theme::mix(theme::panel(), theme::well(), 0.5);
    for p in PITCH_MIN..=PITCH_MAX {
        let bg = if is_black(p) {
            black_row
        } else {
            theme::panel()
        };
        window.paint_quad(fill(rect(o, 0.0, row_top(p), w, ROW_H), bg));
        // Separator under each C and F row: the B/C and E/F boundaries.
        if p % 12 == 0 || p % 12 == 5 {
            window.paint_quad(fill(
                rect(o, 0.0, row_top(p) + ROW_H - 1.0, w, 1.0),
                theme::border(),
            ));
        }
    }
    shade_past_end(
        window,
        o,
        w,
        h,
        v.steps,
        sw,
        theme::with_alpha(theme::well(), 0.6),
    );
    for s in 0..MAX_STEPS as u32 {
        let line = if s % STEPS_PER_BAR == 0 {
            theme::bar_line()
        } else if s % 4 == 0 {
            theme::beat_line()
        } else {
            theme::grid_line()
        };
        window.paint_quad(fill(rect(o, s as f32 * sw, 0.0, 1.0, h), line));
    }
    for (n, color) in &v.ghosts {
        if !pitch_visible(n.pitch) {
            continue;
        }
        let (x, y, nw) = note_box(n, sw);
        window.paint_quad(
            fill(
                rect(o, x, y, nw, ROW_H - 2.0),
                theme::with_alpha(*color, 0.12),
            )
            .corner_radii(px(3.0))
            .border_widths(px(1.0))
            .border_color(theme::with_alpha(*color, 0.5)),
        );
    }
    for (n, selected) in &v.notes {
        if !pitch_visible(n.pitch) {
            continue;
        }
        // Brighter with velocity: quiet notes sink toward the background.
        let body = theme::mix(
            theme::panel_alt(),
            v.color,
            0.4 + 0.6 * n.velocity.clamp(0.0, 1.0),
        );
        let (x, y, nw) = note_box(n, sw);
        let (edge, bw) = if *selected {
            (theme::text(), 1.5)
        } else {
            (theme::shade(body, -0.35), 1.0)
        };
        window.paint_quad(
            fill(rect(o, x, y, nw, ROW_H - 2.0), body)
                .corner_radii(px(3.0))
                .border_widths(px(bw))
                .border_color(edge),
        );
        // Grip on the right edge, where resize drags start.
        window.paint_quad(fill(
            rect(o, x + nw - 4.0, y + 3.0, 2.0, ROW_H - 8.0),
            theme::with_alpha(theme::shade(body, 0.35), 0.8),
        ));
    }
    if let Some(pos) = v.playhead {
        window.paint_quad(fill(rect(o, pos * sw, 0.0, 2.0, h), theme::playhead()));
    }
}

/// White and black keys, with the held key highlighted.
fn paint_keys(window: &mut Window, b: Bounds<Pixels>, held: Option<u8>) {
    let (o, w, _) = origin_size(b);
    for p in PITCH_MIN..=PITCH_MAX {
        if !is_black(p) {
            window.paint_quad(fill(rect(o, 0.0, row_top(p), w, ROW_H), theme::white_key()));
            window.paint_quad(fill(
                rect(o, 0.0, row_top(p) + ROW_H - 1.0, w, 1.0),
                theme::border_strong(),
            ));
        }
    }
    for p in PITCH_MIN..=PITCH_MAX {
        if is_black(p) {
            window.paint_quad(fill(
                rect(o, 0.0, row_top(p), w * 0.62, ROW_H),
                theme::black_key(),
            ));
        }
    }
    if let Some(p) = held {
        window.paint_quad(fill(
            rect(o, 0.0, row_top(p), w, ROW_H),
            theme::with_alpha(theme::accent(), 0.6),
        ));
    }
}

/// Velocity stems and dots at each note's start.
fn paint_lane(window: &mut Window, b: Bounds<Pixels>, v: &View) {
    let (o, w, h) = origin_size(b);
    window.paint_quad(fill(rect(o, 0.0, 0.0, w, h), theme::well()));
    shade_past_end(
        window,
        o,
        w,
        h,
        v.steps,
        v.sw,
        theme::with_alpha(theme::black_key(), 0.5),
    );
    for s in (0..MAX_STEPS as u32).step_by(4) {
        let line = if s % STEPS_PER_BAR == 0 {
            theme::bar_line()
        } else {
            theme::beat_line()
        };
        window.paint_quad(fill(rect(o, s as f32 * v.sw, 0.0, 1.0, h), line));
    }
    for (n, selected) in &v.notes {
        let x = n.start as f32 * v.sw + 2.0;
        let top = (1.0 - n.velocity.clamp(0.0, 1.0)) * (h - 8.0);
        let col = if *selected { theme::text() } else { v.color };
        window.paint_quad(fill(
            rect(o, x, top + 4.0, 2.0, h - top - 4.0),
            theme::with_alpha(col, 0.45),
        ));
        window.paint_quad(fill(rect(o, x - 1.5, top, 5.0, 5.0), col).corner_radii(px(2.5)));
    }
}
