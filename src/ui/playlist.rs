//! Playlist panel: the song arranger. Clips are absolutely positioned divs over one
//! grid canvas, each with a canvas mini-preview of its pattern. All lane mouse
//! handling sits on one `.relative()` wrapper and is hit-tested in Rust.

use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Rgba,
    ScrollWheelEvent, Window, canvas, div, fill, point, prelude::*, px, size,
};

use crate::ui::live::Changed;

use super::{theme, widgets};
use crate::project::{Clip, Note, PLAYLIST_BARS, Pattern, PlayMode, STEPS_PER_BAR};
use crate::ui::studio::{MenuItem, RenameTarget, Studio, Tab};

/// Bar width (px) until the user zooms.
const DEFAULT_BAR_W: f32 = 56.0;
const MIN_BAR_W: f32 = 24.0;
const MAX_BAR_W: f32 = 140.0;
/// Width of the track-header column.
const HEADER_W: f32 = 120.0;
/// Height of the bar ruler.
const RULER_H: f32 = 24.0;
/// Height of one track lane.
const ROW_H: f32 = 44.0;
/// Width of the pattern picker column.
const PICKER_W: f32 = 150.0;
/// Inset of a clip from its lane edges.
const CLIP_PAD: f32 = 2.0;
/// Height of a clip's title strip.
const TITLE_H: f32 = 13.0;
const FOOTER: &str = "Click: paint pattern · Drag: move · Shift-drag: duplicate · Right-click: delete · Click ruler: seek";

/// An in-progress left-drag of one clip.
#[derive(Clone, Copy, Debug)]
struct ClipDrag {
    /// Index into `Project::clips`.
    clip: usize,
    /// Bars between the clip's start and the grab point, so the clip keeps its offset under the cursor.
    grab: u32,
}

/// UI-only state for this panel.
#[derive(Default)]
pub struct PlaylistState {
    /// Bar width in px; 0 means "use DEFAULT_BAR_W" (keeps `Default` derivable).
    bar_w: f32,
    /// Last painted bounds of the ruler and the lanes (window coordinates).
    ruler_bounds: widgets::BoundsCell,
    lanes_bounds: widgets::BoundsCell,
    /// Clip being moved by a left drag.
    drag: Option<ClipDrag>,
    /// Right-button erase drag in progress.
    erasing: bool,
    /// Ruler scrub in progress.
    scrubbing: bool,
    /// Clip last clicked; target of the Delete key.
    selected_clip: Option<usize>,
}

/// A pattern reduced to normalized (0..1) coordinates for its clip mini-preview.
#[derive(Default)]
struct Preview {
    /// (x, y) of each on step; y is the channel's row.
    dots: Vec<(f32, f32)>,
    /// (x, y, width) of each note; y is pitch mapped over the pattern's pitch range.
    notes: Vec<(f32, f32, f32)>,
}

impl Preview {
    fn of(pattern: &Pattern) -> Self {
        let steps = pattern.length_steps().max(1);
        let len = steps as f32;
        let rows = pattern.steps.len().max(1) as f32;
        let mut pv = Preview::default();
        for (ch, track) in pattern.steps.iter().enumerate() {
            let y = (ch as f32 + 0.5) / rows;
            for (s, st) in track.iter().enumerate().take(steps as usize) {
                if st.on {
                    pv.dots.push((s as f32 / len, y));
                }
            }
        }
        let all: Vec<Note> = pattern
            .notes
            .iter()
            .flatten()
            .filter(|n| n.start < steps)
            .copied()
            .collect();
        // map the pitch range to the full height; at least an octave so flat parts still read
        if let (Some(lo), Some(hi)) = (
            all.iter().map(|n| n.pitch).min(),
            all.iter().map(|n| n.pitch).max(),
        ) {
            let hi = hi.max(lo.saturating_add(12));
            let span = (hi - lo) as f32;
            for n in &all {
                let y = 1.0 - (n.pitch - lo) as f32 / span;
                let w = n.length.max(1) as f32 / len;
                pv.notes.push((n.start as f32 / len, y, w));
            }
        }
        pv
    }
}

/// Everything a clip div needs, copied out of the project before building the tree.
struct ClipView {
    name: String,
    color: u32,
    bars: u32,
    start: u32,
    track: usize,
    muted: bool,
    preview: Rc<Preview>,
}

// ---------------------------------------------------------------- painting

/// Solid rectangle for canvas painting.
fn rect(window: &mut Window, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
    window.paint_quad(fill(
        Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        c,
    ));
}

/// One canvas behind all lanes: 4-bar shading, bar/beat lines, muted-lane dimming, song end.
fn paint_grid(window: &mut Window, b: Bounds<Pixels>, bar_w: f32, muted: &[bool], song_end: u32) {
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    for g in (1..PLAYLIST_BARS / 4).step_by(2) {
        let x = x0 + (g * 4) as f32 * bar_w;
        rect(
            window,
            x,
            y0,
            4.0 * bar_w,
            h,
            theme::with_alpha(theme::well(), 0.22),
        );
    }
    // quarter-bar subdivisions, then bar lines (brighter every 4 bars)
    for bar in 0..PLAYLIST_BARS {
        for beat in 1..4 {
            let x = x0 + (bar as f32 + beat as f32 / 4.0) * bar_w;
            rect(window, x, y0, 1.0, h, theme::grid_line());
        }
    }
    for bar in 0..=PLAYLIST_BARS {
        let c = if bar % 4 == 0 {
            theme::bar_line()
        } else {
            theme::beat_line()
        };
        rect(window, x0 + bar as f32 * bar_w, y0, 1.0, h, c);
    }
    // muted lanes are dimmed over the grid; row separators
    for (t, &m) in muted.iter().enumerate() {
        let y = y0 + t as f32 * ROW_H;
        if m {
            rect(
                window,
                x0,
                y,
                w,
                ROW_H,
                theme::with_alpha(theme::well(), 0.5),
            );
        }
        rect(window, x0, y + ROW_H - 1.0, w, 1.0, theme::grid_line());
    }
    rect(
        window,
        x0 + song_end as f32 * bar_w - 1.0,
        y0,
        2.0,
        h,
        theme::with_alpha(theme::accent(), 0.5),
    );
}

/// Ruler: bar ticks, the song region tinted, and the song end marker.
fn paint_ruler(window: &mut Window, b: Bounds<Pixels>, bar_w: f32, song_end: u32) {
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let end = song_end as f32 * bar_w;
    rect(
        window,
        x0,
        y0,
        end,
        h,
        theme::with_alpha(theme::accent(), 0.14),
    );
    for bar in 0..=PLAYLIST_BARS {
        let th = if bar % 4 == 0 { 10.0 } else { 5.0 };
        rect(
            window,
            x0 + bar as f32 * bar_w,
            y0 + h - th,
            1.0,
            th,
            theme::text_faint(),
        );
    }
    rect(window, x0, y0 + h - 1.0, w, 1.0, theme::border());
    rect(window, x0 + end - 1.0, y0, 2.0, h, theme::accent());
}

/// Mini preview inside a clip: a dot per on step (row = channel), a bar per note (row = pitch).
fn paint_preview(window: &mut Window, b: Bounds<Pixels>, pv: &Preview, col: Rgba) {
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height) - 2.0);
    let dot = theme::with_alpha(theme::shade(col, 0.6), 0.9);
    for &(x, y) in &pv.dots {
        rect(window, x0 + x * w, y0 + 1.0 + y * h, 2.0, 2.0, dot);
    }
    let bar = theme::with_alpha(theme::well(), 0.7);
    for &(x, y, len) in &pv.notes {
        rect(
            window,
            x0 + x * w,
            y0 + 1.0 + y * h,
            (len * w).max(1.5),
            2.0,
            bar,
        );
    }
}

/// A clip block: pattern-colored gradient body, darker title strip, mini preview.
fn clip_el(cv: ClipView, bar_w: f32, selected: bool) -> AnyElement {
    let col = theme::color(cv.color);
    let x = cv.start as f32 * bar_w + CLIP_PAD;
    let y = cv.track as f32 * ROW_H + CLIP_PAD;
    let w = (cv.bars as f32 * bar_w - 2.0 * CLIP_PAD).max(4.0);
    let h = ROW_H - 2.0 * CLIP_PAD;
    let preview = cv.preview;
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(4.0))
        .border_1()
        .border_color(if selected {
            theme::accent()
        } else {
            theme::shade(col, -0.35)
        })
        .bg(theme::vgradient(
            theme::shade(col, 0.08),
            theme::shade(col, -0.22),
        ))
        .when(cv.muted, |d| d.opacity(0.35))
        .child(
            div()
                .flex_none()
                .h(px(TITLE_H))
                .px(px(4.0))
                .flex()
                .items_center()
                .bg(theme::shade(col, -0.45))
                .text_size(px(10.0))
                .text_color(theme::text())
                .truncate()
                .child(cv.name),
        )
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| paint_preview(window, b, &preview, col),
            )
            .flex_1()
            .w_full(),
        )
        .into_any_element()
}

impl Studio {
    // ---------------------------------------------------------------- state helpers

    /// Current bar width in px.
    fn playlist_bar_w(&self) -> f32 {
        if self.playlist.bar_w > 0.0 {
            self.playlist.bar_w
        } else {
            DEFAULT_BAR_W
        }
    }

    fn playlist_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.playlist.bar_w = (self.playlist_bar_w() * factor).clamp(MIN_BAR_W, MAX_BAR_W);
        cx.changed();
    }

    /// Length in bars of a pattern (at least 1; 1 if the index is stale).
    fn playlist_bars_of(&self, pattern: usize) -> u32 {
        self.project
            .patterns
            .get(pattern)
            .map_or(1, |p| p.bars.max(1))
    }

    /// Index of the clip on `track` covering `bar`, if any.
    fn playlist_clip_at(&self, track: usize, bar: u32) -> Option<usize> {
        self.project.clips.iter().position(|c| {
            c.track == track
                && bar >= c.start_bar
                && bar < c.start_bar + self.playlist_bars_of(c.pattern)
        })
    }

    /// True if bars `start..start+len` on `track` touch no clip other than `ignore`.
    fn playlist_span_free(
        &self,
        track: usize,
        start: u32,
        len: u32,
        ignore: Option<usize>,
    ) -> bool {
        self.project.clips.iter().enumerate().all(|(i, c)| {
            if Some(i) == ignore || c.track != track {
                return true;
            }
            let clen = self.playlist_bars_of(c.pattern);
            c.start_bar >= start + len || start >= c.start_bar + clen
        })
    }

    /// Maps a lane-local position to (bar, track), clamped to the arrangement.
    fn playlist_cell(&self, x: f32, y: f32) -> Option<(u32, usize)> {
        let n = self.project.tracks.len();
        if n == 0 {
            return None;
        }
        // `as` saturates, so negative offsets land on 0
        let bar = ((x / self.playlist_bar_w()) as u32).min(PLAYLIST_BARS - 1);
        let track = ((y / ROW_H) as usize).min(n - 1);
        Some((bar, track))
    }

    /// Removes a clip and keeps the selection pointing at the same clip.
    fn playlist_remove_clip(&mut self, ci: usize) {
        if ci >= self.project.clips.len() {
            return;
        }
        self.project.clips.remove(ci);
        self.playlist.selected_clip = match self.playlist.selected_clip {
            Some(s) if s == ci => None,
            Some(s) if s > ci => Some(s - 1),
            other => other,
        };
    }

    fn playlist_erase_at(&mut self, track: usize, bar: u32, cx: &mut Context<Self>) {
        if let Some(ci) = self.playlist_clip_at(track, bar) {
            self.playlist_remove_clip(ci);
            self.commit(cx);
        }
    }

    /// Moves the dragged clip so its grab point sits on `bar`/`track`.
    /// Positions that would overlap another clip are ignored, so the clip keeps its last valid spot.
    fn playlist_move_clip(
        &mut self,
        drag: ClipDrag,
        bar: u32,
        track: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(clip) = self.project.clips.get(drag.clip).copied() else {
            self.playlist.drag = None;
            return;
        };
        let len = self.playlist_bars_of(clip.pattern);
        let max_start = PLAYLIST_BARS.saturating_sub(len) as i64;
        let start = (bar as i64 - drag.grab as i64).clamp(0, max_start) as u32;
        if start == clip.start_bar && track == clip.track {
            return;
        }
        if self.playlist_span_free(track, start, len, Some(drag.clip)) {
            let c = &mut self.project.clips[drag.clip];
            c.start_bar = start;
            c.track = track;
            self.commit(cx);
        }
    }

    fn playlist_open_clip(&mut self, ci: usize, cx: &mut Context<Self>) {
        let Some(pattern) = self.project.clips.get(ci).map(|c| c.pattern) else {
            return;
        };
        self.select_pattern(pattern, cx);
        self.tab = Tab::ChannelRack;
        cx.changed();
    }

    /// Seeks to the ruler position under `pos`, switching to Song mode first if needed.
    fn playlist_scrub(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let (x, _) = widgets::local_pos(&self.playlist.ruler_bounds, pos);
        let bar = (x / self.playlist_bar_w()).clamp(0.0, PLAYLIST_BARS as f32);
        if self.mode != PlayMode::Song {
            self.set_mode(PlayMode::Song, cx);
        }
        self.seek(bar as f64 * STEPS_PER_BAR as f64, cx);
    }

    fn playlist_toggle_mute(&mut self, track: usize, cx: &mut Context<Self>) {
        if let Some(t) = self.project.tracks.get_mut(track) {
            t.muted = !t.muted;
            self.commit(cx);
        }
    }

    fn playlist_clear_track(&mut self, track: usize, cx: &mut Context<Self>) {
        let before = self.project.clips.len();
        self.project.clips.retain(|c| c.track != track);
        if self.project.clips.len() != before {
            self.playlist.selected_clip = None;
            self.playlist.drag = None;
            self.commit(cx);
        }
    }

    /// Removes a pattern and its clips, then keeps a valid pattern selected.
    fn playlist_delete_pattern(&mut self, idx: usize, cx: &mut Context<Self>) {
        if self.project.patterns.len() <= 1 {
            return;
        }
        self.project.remove_pattern(idx);
        let sel = self.selected_pattern;
        let sel = if sel >= idx {
            sel.saturating_sub(1)
        } else {
            sel
        };
        self.playlist.selected_clip = None;
        self.commit(cx);
        self.select_pattern(sel.min(self.project.patterns.len() - 1), cx);
    }

    // ---------------------------------------------------------------- mouse handlers

    /// Left press on the lanes: select/drag/duplicate a clip, or paint the brush pattern.
    fn playlist_lane_down(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        let (x, y) = widgets::local_pos(&self.playlist.lanes_bounds, ev.position);
        let Some((bar, track)) = self.playlist_cell(x, y) else {
            return;
        };
        if let Some(ci) = self.playlist_clip_at(track, bar) {
            let Some(clip) = self.project.clips.get(ci).copied() else {
                return;
            };
            if ev.click_count >= 2 {
                self.playlist_open_clip(ci, cx);
                return;
            }
            let mut ci = ci;
            if ev.modifiers.shift {
                // duplicate, then drag the copy; the original stays put
                self.project.clips.push(clip);
                ci = self.project.clips.len() - 1;
                self.commit(cx);
            }
            self.playlist.selected_clip = Some(ci);
            self.playlist.drag = Some(ClipDrag {
                clip: ci,
                grab: bar - clip.start_bar,
            });
        } else {
            // empty cell: paint the brush pattern here and keep dragging it
            let pattern = self.selected_pattern;
            if self.project.patterns.get(pattern).is_none() {
                return;
            }
            let len = self.playlist_bars_of(pattern);
            let start = bar.min(PLAYLIST_BARS.saturating_sub(len));
            if self.playlist_span_free(track, start, len, None) {
                self.project.clips.push(Clip {
                    pattern,
                    track,
                    start_bar: start,
                });
                let ci = self.project.clips.len() - 1;
                self.playlist.selected_clip = Some(ci);
                self.playlist.drag = Some(ClipDrag {
                    clip: ci,
                    grab: bar - start,
                });
                self.commit(cx);
            } else {
                self.toast_error("No room there: clips can't overlap", cx);
            }
        }
        cx.changed();
    }

    /// Right press on the lanes: delete the clip under the cursor and start erasing.
    fn playlist_lane_erase(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        self.playlist.drag = None;
        self.playlist.erasing = true;
        let (x, y) = widgets::local_pos(&self.playlist.lanes_bounds, ev.position);
        if let Some((bar, track)) = self.playlist_cell(x, y) {
            self.playlist_erase_at(track, bar, cx);
        }
    }

    /// Drag handling on the lanes. Buttons released outside clear the drag states.
    fn playlist_lane_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(button) = ev.pressed_button else {
            self.playlist.drag = None;
            self.playlist.erasing = false;
            return;
        };
        let (x, y) = widgets::local_pos(&self.playlist.lanes_bounds, ev.position);
        match button {
            MouseButton::Left => {
                if let (Some(drag), Some((bar, track))) =
                    (self.playlist.drag, self.playlist_cell(x, y))
                {
                    self.playlist_move_clip(drag, bar, track, cx);
                }
            }
            MouseButton::Right if self.playlist.erasing => {
                if let Some((bar, track)) = self.playlist_cell(x, y) {
                    self.playlist_erase_at(track, bar, cx);
                }
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- menus

    /// Context menu for a pattern in the picker.
    fn playlist_pattern_menu(&self, i: usize) -> Vec<MenuItem> {
        let mut delete = MenuItem::new("Delete", move |this, _, cx| {
            this.playlist_delete_pattern(i, cx)
        })
        .shortcut("Del")
        .danger();
        if self.project.patterns.len() <= 1 {
            delete.action = None;
        }
        vec![
            MenuItem::new("Rename", move |this, _, cx| {
                this.begin_rename(RenameTarget::Pattern(i), cx)
            }),
            MenuItem::new("Clone", move |this, _, cx| {
                if let Some(n) = this.project.clone_pattern(i) {
                    this.commit(cx);
                    this.select_pattern(n, cx);
                }
            }),
            MenuItem::separator(),
            delete,
        ]
    }

    /// Menu of every pattern, opened from the brush chip.
    fn playlist_brush_menu(&self) -> Vec<MenuItem> {
        self.project
            .patterns
            .iter()
            .enumerate()
            .map(|(i, p)| {
                MenuItem::new(p.name.clone(), move |this, _, cx| {
                    this.select_pattern(i, cx)
                })
                .checked(i == self.selected_pattern)
            })
            .collect()
    }

    fn playlist_track_menu(&self, t: usize) -> Vec<MenuItem> {
        let muted = self.project.tracks.get(t).is_some_and(|tr| tr.muted);
        vec![
            MenuItem::new("Rename", move |this, _, cx| {
                this.begin_rename(RenameTarget::Track(t), cx)
            }),
            MenuItem::new("Mute", move |this, _, cx| this.playlist_toggle_mute(t, cx))
                .checked(muted),
            MenuItem::separator(),
            MenuItem::new("Clear track", move |this, _, cx| {
                this.playlist_clear_track(t, cx)
            })
            .danger(),
        ]
    }

    // ---------------------------------------------------------------- render

    pub fn render_playlist(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let bar_w = self.playlist_bar_w();
        let song_end = self.project.song_bars().min(PLAYLIST_BARS);
        let sel = self.playlist.selected_clip;
        let lanes_w = PLAYLIST_BARS as f32 * bar_w;
        let lanes_h = self.project.tracks.len() as f32 * ROW_H;
        let content_w = HEADER_W + lanes_w;
        let content_h = RULER_H + lanes_h;

        // The song-mode playhead is painted by the live overlay (see live.rs); this records
        // where the scrolled content sits so it can find the line's x.
        let geom = self.geom.clone();
        let head_anchor = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                geom.playlist_head.set(Some(crate::ui::live::LineGeom {
                    clip: crate::ui::live::Clip::capture(b, window),
                    x0: HEADER_W,
                    px_per_step: bar_w / STEPS_PER_BAR as f32,
                }));
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(content_w))
        .h(px(content_h));

        // Previews once per pattern per frame; every clip of a pattern shares one.
        let previews: Vec<Rc<Preview>> = self
            .project
            .patterns
            .iter()
            .map(|p| Rc::new(Preview::of(p)))
            .collect();
        let clips: Vec<AnyElement> = self
            .project
            .clips
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let p = self.project.patterns.get(c.pattern)?;
                let cv = ClipView {
                    name: p.name.clone(),
                    color: p.color,
                    bars: p.bars.max(1),
                    start: c.start_bar,
                    track: c.track,
                    muted: self.project.tracks.get(c.track).is_some_and(|t| t.muted),
                    preview: previews.get(c.pattern)?.clone(),
                };
                Some(clip_el(cv, bar_w, sel == Some(i)))
            })
            .collect();
        let muted: Vec<bool> = self.project.tracks.iter().map(|t| t.muted).collect();
        let grid = canvas(
            |_, _, _| {},
            move |b, _, window, _| paint_grid(window, b, bar_w, &muted, song_end),
        )
        .absolute()
        .size_full();

        // ---- ruler: bar numbers every bar, every 2nd or 4th bar when zoomed out
        let every = if bar_w >= 40.0 {
            1
        } else if bar_w >= 28.0 {
            2
        } else {
            4
        };
        let numbers = (0..PLAYLIST_BARS).step_by(every).map(|b| {
            div()
                .absolute()
                .left(px(b as f32 * bar_w + 3.0))
                .top(px(4.0))
                .text_size(px(10.0))
                .text_color(theme::text_dim())
                .child(format!("{}", b + 1))
        });
        let ruler = widgets::hint(
            div()
                .id("pl-ruler")
                .relative()
                .flex_none()
                .w(px(lanes_w))
                .h(px(RULER_H))
                .bg(theme::panel_alt())
                .child(
                    canvas(
                        |_, _, _| {},
                        move |b, _, window, _| paint_ruler(window, b, bar_w, song_end),
                    )
                    .absolute()
                    .size_full(),
                )
                .children(numbers)
                .child(widgets::track_bounds(&self.playlist.ruler_bounds))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        this.playlist.scrubbing = true;
                        this.playlist_scrub(ev.position, cx);
                    }),
                )
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                    if ev.pressed_button == Some(MouseButton::Left) && this.playlist.scrubbing {
                        this.playlist_scrub(ev.position, cx);
                    } else {
                        this.playlist.scrubbing = false;
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.playlist.scrubbing = false),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.playlist.scrubbing = false),
                ),
            "Click or drag: seek the song position (switches to Song mode)",
            cx,
        );
        let corner = div()
            .flex_none()
            .w(px(HEADER_W))
            .h(px(RULER_H))
            .bg(theme::panel_alt())
            .border_b_1()
            .border_r_1()
            .border_color(theme::border());
        let ruler_row = div()
            .flex()
            .flex_row()
            .flex_none()
            .h(px(RULER_H))
            .child(corner)
            .child(ruler);

        // ---- lanes: one grid canvas, clip divs on top, all mouse handling on this wrapper
        let lanes = widgets::hint(
            div()
                .id("pl-lanes")
                .relative()
                .flex_none()
                .w(px(lanes_w))
                .h(px(lanes_h))
                .child(grid)
                .children(clips)
                .child(widgets::track_bounds(&self.playlist.lanes_bounds))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _, cx| this.playlist_lane_down(ev, cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        this.playlist_lane_erase(ev, cx)
                    }),
                )
                .on_mouse_move(
                    cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.playlist_lane_move(ev, cx)),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.playlist.drag = None),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.playlist.drag = None),
                )
                .on_mouse_up(
                    MouseButton::Right,
                    cx.listener(|this, _, _, _| this.playlist.erasing = false),
                ),
            FOOTER,
            cx,
        );
        let headers = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(HEADER_W))
            .children(self.playlist_track_rows(cx));
        let body_rows = div()
            .flex()
            .flex_row()
            .flex_none()
            .child(headers)
            .child(lanes);

        let content = div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(content_w))
            .h(px(content_h))
            .child(ruler_row)
            .child(body_rows)
            .child(head_anchor);

        let scroll = div()
            .id("pl-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_scroll()
            .bg(theme::panel())
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                // Ctrl + wheel zooms the timeline
                let d = widgets::scroll_lines(&ev.delta);
                if ev.modifiers.control && d != 0.0 {
                    this.playlist_zoom(if d > 0.0 { 1.1 } else { 1.0 / 1.1 }, cx);
                    cx.stop_propagation();
                }
            }))
            .child(content);

        let footer = div()
            .flex_none()
            .h(px(20.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .border_t_1()
            .border_color(theme::border())
            .text_size(px(10.5))
            .text_color(theme::text_faint())
            .child(FOOTER);

        let main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(scroll)
            .child(footer);
        let body = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .child(self.playlist_picker(cx))
            .child(main);

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::panel())
            .child(self.playlist_header(cx))
            .child(body)
            .into_any_element()
    }

    /// Header: brush chip, song toggle, song length readout, zoom.
    fn playlist_header(&self, cx: &mut Context<Self>) -> gpui::Div {
        let song_on = self.mode == PlayMode::Song;
        let (brush_name, brush_color) = self
            .project
            .patterns
            .get(self.selected_pattern)
            .map(|p| (p.name.clone(), theme::color(p.color)))
            .unwrap_or_else(|| ("—".into(), theme::text_faint()));

        let chip = widgets::hint(
            div()
                .id("pl-brush")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .h(px(22.0))
                .px(px(6.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(theme::border_strong())
                .bg(theme::raised_gradient(theme::raised()))
                .hover(|s| s.bg(theme::raised_hover()))
                .cursor_pointer()
                .text_size(px(theme::TEXT_XS))
                .text_color(theme::text())
                .child(
                    div()
                        .flex_none()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded(px(2.0))
                        .bg(brush_color),
                )
                .child(div().max_w(px(140.0)).truncate().child(brush_name))
                .child(div().text_color(theme::text_faint()).child("▾"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        let items = this.playlist_brush_menu();
                        this.open_context_menu(ev.position, items, cx);
                    }),
                ),
            "Brush: the pattern that clicks paint onto the arrangement",
            cx,
        );

        let song = widgets::hint(
            widgets::button("pl-song", "Song mode", song_on).on_click(cx.listener(
                move |this, _, _, cx| {
                    let next = if this.mode == PlayMode::Song {
                        PlayMode::Pattern
                    } else {
                        PlayMode::Song
                    };
                    this.set_mode(next, cx);
                },
            )),
            "Song mode: play the arrangement instead of the selected pattern",
            cx,
        );

        let zoom_out = widgets::hint(
            widgets::icon_button("pl-zoom-out", "-", false, theme::accent())
                .on_click(cx.listener(|this, _, _, cx| this.playlist_zoom(0.8, cx))),
            "Zoom out (Ctrl+wheel)",
            cx,
        );
        let zoom_in = widgets::hint(
            widgets::icon_button("pl-zoom-in", "+", false, theme::accent())
                .on_click(cx.listener(|this, _, _, cx| this.playlist_zoom(1.25, cx))),
            "Zoom in (Ctrl+wheel)",
            cx,
        );

        widgets::panel_header("Playlist")
            .child(div().text_color(theme::text_dim()).child("Brush:"))
            .child(chip)
            .child(song)
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(theme::TEXT_XS))
                    .text_color(theme::text_dim())
                    .child(format!("Song: {} bars", self.project.song_bars())),
            )
            .child(zoom_out)
            .child(zoom_in)
    }

    /// Left column: pattern chips, plus a "New pattern" button.
    fn playlist_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<AnyElement> = self
            .project
            .patterns
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let col = theme::color(p.color);
                let selected = i == self.selected_pattern;
                let label = self
                    .rename_text(RenameTarget::Pattern(i))
                    .unwrap_or_else(|| p.name.clone());
                let row = div()
                    .id(("pl-pat", i))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .mx(px(3.0))
                    .my(px(1.0))
                    .px(px(6.0))
                    .h(px(24.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(if selected { col } else { theme::with_alpha(col, 0.0) })
                    .bg(if selected {
                        theme::with_alpha(col, 0.22)
                    } else {
                        theme::with_alpha(col, 0.0)
                    })
                    .when(!selected, |d| d.hover(|s| s.bg(theme::raised())))
                    .text_size(px(theme::TEXT_SM))
                    .text_color(if selected { theme::text() } else { theme::text_dim() })
                    .cursor_pointer()
                    .child(div().flex_none().w(px(4.0)).h(px(14.0)).rounded(px(2.0)).bg(col))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(theme::TEXT_XS))
                            .text_color(theme::text_faint())
                            .child(format!("{}b", p.bars)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.select_pattern(i, cx);
                            if ev.click_count >= 2 {
                                this.tab = Tab::ChannelRack;
                                cx.changed();
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            let items = this.playlist_pattern_menu(i);
                            this.open_context_menu(ev.position, items, cx);
                        }),
                    );
                widgets::hint(
                    row,
                    "Click: brush · Double-click: open in channel rack · Right-click: rename, clone, delete",
                    cx,
                )
                .into_any_element()
            })
            .collect();

        let list = div()
            .id("pl-pat-list")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .py(px(2.0))
            .children(rows);
        let new_btn = widgets::hint(
            widgets::button("pl-new-pattern", "+ New pattern", false)
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| this.new_pattern(cx))),
            "Add an empty pattern and select it as the brush",
            cx,
        );

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(PICKER_W))
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::panel_alt())
            .child(
                div()
                    .flex_none()
                    .h(px(22.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .child(widgets::caption("PATTERNS")),
            )
            .child(list)
            .child(
                div()
                    .flex_none()
                    .p(px(4.0))
                    .border_t_1()
                    .border_color(theme::border())
                    .child(new_btn),
            )
            .into_any_element()
    }

    /// Track header rows: color strip, name (double-click renames), mute toggle.
    fn playlist_track_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.project
            .tracks
            .iter()
            .enumerate()
            .map(|(t, track)| {
                let col = theme::color(track.color);
                let muted = track.muted;
                let label = self
                    .rename_text(RenameTarget::Track(t))
                    .unwrap_or_else(|| track.name.clone());
                let mute = widgets::hint(
                    div()
                        .id(("pl-mute", t))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .w(px(18.0))
                        .h(px(16.0))
                        .mr(px(4.0))
                        .rounded(px(3.0))
                        .border_1()
                        .text_size(px(9.5))
                        .font_weight(gpui::FontWeight::BOLD)
                        .cursor_pointer()
                        .when(muted, |d| {
                            d.bg(theme::accent())
                                .border_color(theme::accent())
                                .text_color(theme::well())
                        })
                        .when(!muted, |d| {
                            d.border_color(theme::border_strong())
                                .text_color(theme::text_faint())
                                .hover(|s| s.text_color(theme::text()))
                        })
                        .child("M")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                // keep the row's handlers (rename) from firing too
                                cx.stop_propagation();
                                this.playlist_toggle_mute(t, cx);
                            }),
                        ),
                    "Mute track: muted tracks are silent and dimmed",
                    cx,
                );
                let row = div()
                    .id(("pl-trk", t))
                    .relative()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .w(px(HEADER_W))
                    .h(px(ROW_H))
                    .pl(px(9.0))
                    .pr(px(2.0))
                    .bg(theme::panel_alt())
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(px(3.0))
                            .h(px(ROW_H))
                            .bg(col),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::TEXT_SM))
                            .text_color(if muted {
                                theme::text_faint()
                            } else {
                                theme::text()
                            })
                            .child(label),
                    )
                    .child(mute)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            if ev.click_count >= 2 {
                                this.begin_rename(RenameTarget::Track(t), cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            let items = this.playlist_track_menu(t);
                            this.open_context_menu(ev.position, items, cx);
                        }),
                    );
                widgets::hint(
                    row,
                    "Double-click: rename · Right-click: mute or clear track",
                    cx,
                )
                .into_any_element()
            })
            .collect()
    }

    /// Delete removes the clip last clicked. Returns false so other handlers still see other keys.
    pub fn playlist_key_down(
        &mut self,
        ev: &gpui::KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if ev.keystroke.key.as_str() != "delete" {
            return false;
        }
        let Some(ci) = self.playlist.selected_clip else {
            return false;
        };
        if ci >= self.project.clips.len() {
            self.playlist.selected_clip = None;
            return false;
        }
        self.playlist_remove_clip(ci);
        self.commit(cx);
        true
    }
}
