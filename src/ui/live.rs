//! Frame-rate architecture.
//!
//! Laying out and painting the whole studio (~2k elements) costs ~10 ms of CPU, far over a
//! 240 Hz frame budget. So the heavy panels are separate GPUI views rendered with
//! [`AnyView::cached`]: GPUI replays their previous layout and paint unless the panel view
//! itself is notified. Only the root (`Studio`) re-renders every animation frame.
//!
//! * Edits call [`Changed::changed`], which notifies the root *and* every panel view.
//!   A plain `cx.notify()` repaints only the root (toolbar, status bar, menus, overlay).
//! * Anything that moves every frame (playheads, meters, step glow, activity LEDs) is
//!   painted by the root's [`Studio::render_live_overlay`] on top of the cached panels.
//!   Panels record where those things go into [`LiveGeom`] when they paint.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AnyElement, AnyView, App, AppContext, Bounds, ContentMask, Context, Entity, EntityId, Global,
    IntoElement, Pixels, Render, StyleRefinement, Styled, WeakEntity, Window,
    canvas, div, fill, point, px, size,
};

use super::channel_rack::{RowPaint, paint_row};
use super::studio::{Studio, Tab};
use super::{theme, widgets};
use crate::project::{MIXER_TRACKS, PlayMode};

// ---------------------------------------------------------------- geometry registry

/// Where something was painted, and the clip that applied to it.
#[derive(Clone, Copy, Debug)]
pub struct Clip {
    pub bounds: Bounds<Pixels>,
    pub mask: Bounds<Pixels>,
}

impl Clip {
    /// Call from a paint callback.
    pub fn capture(bounds: Bounds<Pixels>, window: &Window) -> Self {
        Clip {
            bounds,
            mask: window.content_mask().bounds,
        }
    }
}

/// A playhead line: `x = origin.x + x0 + steps * px_per_step`.
#[derive(Clone, Copy, Debug)]
pub struct LineGeom {
    pub clip: Clip,
    pub x0: f32,
    pub px_per_step: f32,
}

/// Painted positions of live elements inside cached panels, keyed by index.
#[derive(Default)]
pub struct LiveGeom {
    pub rack_rows: Slots,
    pub rack_leds: Slots,
    pub browser_leds: Slots,
    pub meters: Slots,
    pub piano_head: Cell<Option<LineGeom>>,
    pub playlist_head: Cell<Option<LineGeom>>,
}

/// Index → last painted clip.
#[derive(Default)]
pub struct Slots(RefCell<Vec<Option<Clip>>>);

impl Slots {
    pub fn set(&self, i: usize, clip: Clip) {
        let mut v = self.0.borrow_mut();
        if v.len() <= i {
            v.resize(i + 1, None);
        }
        v[i] = Some(clip);
    }
    pub fn get(&self, i: usize) -> Option<Clip> {
        self.0.borrow().get(i).copied().flatten()
    }
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}

// ---------------------------------------------------------------- cached panel views

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanelKind {
    Browser,
    Inspector,
    Mixer,
    /// The active tab (playlist / channel rack / piano roll).
    Content,
}

/// A cached view that renders one panel by borrowing the `Studio`.
pub struct PanelView {
    studio: WeakEntity<Studio>,
    kind: PanelKind,
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.kind;
        self.studio
            .update(cx, |s, cx| s.render_panel(kind, window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// Entity ids of all panel views, so `changed()` can invalidate them from any `Studio` context.
#[derive(Default)]
struct PanelIds(Vec<EntityId>);
impl Global for PanelIds {}

pub struct Panels {
    pub browser: Entity<PanelView>,
    pub inspector: Entity<PanelView>,
    pub mixer: Entity<PanelView>,
    pub content: Entity<PanelView>,
}

impl Panels {
    pub fn new(cx: &mut Context<Studio>) -> Self {
        let studio = cx.entity().downgrade();
        let mut make = |kind| {
            let studio = studio.clone();
            cx.new(|_| PanelView { studio, kind })
        };
        let p = Panels {
            browser: make(PanelKind::Browser),
            inspector: make(PanelKind::Inspector),
            mixer: make(PanelKind::Mixer),
            content: make(PanelKind::Content),
        };
        let ids = [&p.browser, &p.inspector, &p.mixer, &p.content]
            .map(|e| e.entity_id())
            .to_vec();
        cx.set_global(PanelIds(ids));
        p
    }

    /// The panel as a cached element filling its parent.
    pub fn element(&self, kind: PanelKind) -> AnyElement {
        let e = match kind {
            PanelKind::Browser => &self.browser,
            PanelKind::Inspector => &self.inspector,
            PanelKind::Mixer => &self.mixer,
            PanelKind::Content => &self.content,
        };
        AnyView::from(e.clone())
            .cached(StyleRefinement::default().size_full())
            .into_any_element()
    }
}

pub trait Changed {
    /// State visible in the panels changed: repaint the root and every cached panel.
    fn changed(&mut self);
}

impl Changed for Context<'_, Studio> {
    fn changed(&mut self) {
        self.notify();
        let ids = self
            .try_global::<PanelIds>()
            .map(|p| p.0.clone())
            .unwrap_or_default();
        let app: &mut App = self;
        for id in ids {
            app.notify(id);
        }
    }
}

// ---------------------------------------------------------------- overlay

impl Studio {
    /// Panel contents, rendered inside its cached view.
    pub fn render_panel(
        &mut self,
        kind: PanelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // a panel that re-renders repaints its live slots; drop the stale ones first
        match kind {
            PanelKind::Browser => {
                self.geom.browser_leds.clear();
                self.render_browser(window, cx)
            }
            PanelKind::Inspector => self.render_inspector(window, cx),
            PanelKind::Mixer => {
                self.geom.meters.clear();
                self.render_mixer(window, cx)
            }
            PanelKind::Content => match self.tab {
                Tab::Playlist => {
                    self.geom.playlist_head.set(None);
                    self.render_playlist(window, cx)
                }
                Tab::ChannelRack => {
                    self.geom.rack_rows.clear();
                    self.geom.rack_leds.clear();
                    self.render_channel_rack(window, cx)
                }
                Tab::PianoRoll => {
                    self.geom.piano_head.set(None);
                    self.render_piano_roll(window, cx)
                }
            },
        }
    }

    /// Everything that changes every frame inside the panels, painted over them.
    pub fn render_live_overlay(&self) -> AnyElement {
        let geom = self.geom.clone();
        let playhead = self.playhead();
        let mode = self.mode;
        let tab = self.tab;
        let n_channels = self.project.channels.len();

        // rack rows with the playing step (Pattern mode only, like the panel used to)
        let mut rack: Vec<(usize, RowPaint)> = Vec::new();
        if tab == Tab::ChannelRack
            && mode == PlayMode::Pattern
            && let Some(pos) = playhead
            && let Some(pattern) = self.project.patterns.get(self.selected_pattern)
        {
            let len = pattern.length_steps() as usize;
            if len > 0 {
                let pos = pos.rem_euclid(len as f64) as f32;
                let head = Some(((pos.floor() as usize).min(len - 1), 1.0 - pos.fract()));
                for (i, ch) in self.project.channels.iter().enumerate() {
                    let steps = pattern
                        .steps
                        .get(i)
                        .map_or_else(Vec::new, |r| r.iter().take(len).copied().collect());
                    rack.push((i, self.rack_row_paint(steps, theme::color(ch.color), head)));
                }
            }
        }

        let leds: Vec<(f32, gpui::Rgba)> = (0..n_channels)
            .map(|i| {
                (
                    self.channel_activity(i),
                    theme::color(self.project.channels[i].color),
                )
            })
            .collect();
        let show_rack_leds = tab == Tab::ChannelRack;
        let show_browser_leds = self.show_browser;
        let meters: Option<Vec<([f32; 2], [f32; 2])>> = self
            .show_mixer
            .then(|| (0..MIXER_TRACKS).map(|t| self.meter_levels(t)).collect());
        let piano = (tab == Tab::PianoRoll && mode == PlayMode::Pattern)
            .then_some(playhead)
            .flatten();
        let song = (tab == Tab::Playlist && mode == PlayMode::Song)
            .then_some(playhead)
            .flatten();

        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let masked = |window: &mut Window, clip: Clip, f: &mut dyn FnMut(&mut Window)| {
                    window.with_content_mask(Some(ContentMask { bounds: clip.mask }), |w| f(w));
                };
                for (i, row) in &rack {
                    if let Some(clip) = geom.rack_rows.get(*i) {
                        masked(window, clip, &mut |w| paint_row(w, clip.bounds, row));
                    }
                }
                for (i, &(level, color)) in leds.iter().enumerate() {
                    if level < 0.01 {
                        continue;
                    }
                    let slots = [
                        show_rack_leds.then(|| geom.rack_leds.get(i)).flatten(),
                        show_browser_leds.then(|| geom.browser_leds.get(i)).flatten(),
                    ];
                    for clip in slots.into_iter().flatten() {
                        masked(window, clip, &mut |w| {
                            widgets::paint_led(w, clip.bounds, level, color)
                        });
                    }
                }
                if let Some(meters) = &meters {
                    for (t, &(lv, hold)) in meters.iter().enumerate() {
                        if let Some(clip) = geom.meters.get(t) {
                            masked(window, clip, &mut |w| {
                                widgets::paint_meter(w, clip.bounds, lv, hold)
                            });
                        }
                    }
                }
                let line = |window: &mut Window, g: Option<LineGeom>, steps: f64| {
                    let Some(g) = g else { return };
                    let x = f32::from(g.clip.bounds.origin.x) + g.x0 + steps as f32 * g.px_per_step;
                    masked(window, g.clip, &mut |w| {
                        w.paint_quad(fill(
                            Bounds::new(
                                point(px(x), g.clip.bounds.origin.y),
                                size(px(2.0), g.clip.bounds.size.height),
                            ),
                            theme::playhead(),
                        ))
                    });
                };
                if let Some(p) = piano {
                    line(window, geom.piano_head.get(), p);
                }
                if let Some(p) = song {
                    line(window, geom.playlist_head.get(), p);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }
}

pub type Geom = Rc<LiveGeom>;
