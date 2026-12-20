//! Root view. Owns the project and the audio engine; every panel is an
//! `impl Studio { pub fn render_xxx(...) }` block in its own module.
//!
//! Shared services for panels: `commit` (undo-aware), `live` (per-frame engine
//! snapshot), `playhead`, `meter_levels`, the `Param` knob system, hints,
//! toasts, context menus and inline renaming.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, Context, FocusHandle, KeyDownEvent, KeyUpEvent,
    MouseButton, MouseMoveEvent, PathPromptOptions, Pixels, Point, SharedString, Window, anchored,
    canvas, deferred, div, ease_out_quint, prelude::*, px,
};

use super::live::{Changed, Geom, PanelKind, Panels};
use super::{browser, channel_rack, inspector, piano_roll, playlist, theme};
use crate::audio::{AudioEngine, Live};
use crate::project::{DEFAULT_PITCH, InstParam, Instrument, MIXER_TRACKS, Note, PlayMode, Project};

gpui::actions!(
    oxide,
    [
        TogglePlay,
        StopPlayback,
        ToggleMode,
        ShowPlaylist,
        ShowChannelRack,
        ShowPianoRoll,
        ToggleMixer,
        ToggleBrowser,
        ToggleInspector,
        Undo,
        Redo,
        NewProject,
        OpenProject,
        SaveProject,
        SaveProjectAs,
        ExportWav,
        ToggleRecord,
        ToggleMetronome,
        ToggleTypingKeyboard,
        Quit
    ]
);

/// A continuously adjustable value that knobs/faders can drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Param {
    Bpm,
    Swing,
    ChannelVolume(usize),
    ChannelPan(usize),
    /// Instrument parameter of a channel.
    Inst(usize, InstParam),
    MixerVolume(usize),
    MixerPan(usize),
    /// (mixer track, fx slot, param index 0..4)
    FxParam(usize, usize, usize),
    /// (mixer track, fx slot) dry/wet
    FxMix(usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Playlist,
    ChannelRack,
    PianoRoll,
}

/// Something that can be renamed inline (see `begin_rename`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameTarget {
    Channel(usize),
    Pattern(usize),
    Track(usize),
    MixerTrack(usize),
}

pub type MenuAction = Rc<dyn Fn(&mut Studio, &mut Window, &mut Context<Studio>)>;

/// One entry of a context/dropdown menu.
#[derive(Clone)]
pub struct MenuItem {
    pub label: SharedString,
    pub shortcut: Option<SharedString>,
    pub action: Option<MenuAction>,
    pub danger: bool,
    pub checked: Option<bool>,
    pub separator: bool,
}

impl MenuItem {
    pub fn new(
        label: impl Into<SharedString>,
        action: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            action: Some(Rc::new(action)),
            danger: false,
            checked: None,
            separator: false,
        }
    }

    pub fn separator() -> Self {
        Self {
            label: "".into(),
            shortcut: None,
            action: None,
            danger: false,
            checked: None,
            separator: true,
        }
    }

    pub fn shortcut(mut self, s: impl Into<SharedString>) -> Self {
        self.shortcut = Some(s.into());
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }
}

struct ContextMenu {
    position: Point<Pixels>,
    items: Vec<MenuItem>,
    serial: usize,
}

struct Toast {
    text: SharedString,
    error: bool,
    at: Instant,
    serial: usize,
}

#[derive(Clone, Copy, Debug)]
struct ParamDrag {
    param: Param,
    last_y: f32,
}

/// A computer-keyboard note being held.
struct HeldKey {
    channel: usize,
    pitch: u8,
    /// (pattern, start step) when recording.
    recording: Option<(usize, f64)>,
}

pub struct Studio {
    pub project: Project,
    pub engine: AudioEngine,
    /// Engine snapshot taken at the start of every frame.
    pub live: Live,
    pub mode: PlayMode,
    /// Pattern shown in the channel rack / piano roll and played in Pattern mode.
    pub selected_pattern: usize,
    /// Channel edited in the piano roll / inspector, played by the typing keyboard.
    pub selected_channel: usize,
    /// Mixer track whose effects are shown in the mixer's FX rack.
    pub selected_track: usize,
    pub tab: Tab,
    pub show_mixer: bool,
    pub show_browser: bool,
    pub show_inspector: bool,
    /// Computer keyboard plays the selected channel.
    pub typing_keyboard: bool,
    /// Typing-keyboard notes are recorded into the pattern while playing.
    pub recording: bool,
    pub metronome: bool,
    /// Typing keyboard octave offset (0 = 'z' plays C4 / MIDI 48).
    pub octave: i32,
    /// Per-panel UI state (each panel module owns its struct).
    pub channel_rack: channel_rack::ChannelRackState,
    pub piano_roll: piano_roll::PianoRollState,
    pub playlist: playlist::PlaylistState,
    pub browser: browser::BrowserState,
    pub inspector: inspector::InspectorState,
    pub project_path: Option<PathBuf>,
    pub dirty: bool,
    pub fps: f32,
    /// Where live elements sit inside the cached panels (see live.rs).
    pub geom: Geom,
    panels: Panels,

    undo: Vec<Project>,
    redo: Vec<Project>,
    last_snapshot: Project,
    last_commit: Option<Instant>,
    hint: SharedString,
    toast: Option<Toast>,
    menu: Option<ContextMenu>,
    serial: usize,
    rename: Option<(RenameTarget, String)>,
    focus: FocusHandle,
    param_drag: Option<ParamDrag>,
    held_keys: HashMap<SharedString, HeldKey>,
    meter_disp: [[f32; 2]; MIXER_TRACKS],
    meter_hold: [[f32; 2]; MIXER_TRACKS],
    meter_hold_t: [[f32; 2]; MIXER_TRACKS],
    last_frame: Instant,
    last_title: String,
}

const UNDO_LIMIT: usize = 200;
const COALESCE: Duration = Duration::from_millis(500);

impl Studio {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let project = Project::demo();
        let engine = AudioEngine::new(project.clone());
        let focus = cx.focus_handle();
        window.focus(&focus);
        let live = engine.live();
        let mut s = Self {
            last_snapshot: project.clone(),
            project,
            engine,
            live,
            mode: PlayMode::Pattern,
            selected_pattern: 0,
            selected_channel: 0,
            selected_track: 0,
            tab: Tab::ChannelRack,
            show_mixer: true,
            show_browser: true,
            show_inspector: true,
            typing_keyboard: true,
            recording: false,
            metronome: false,
            octave: 0,
            channel_rack: Default::default(),
            piano_roll: Default::default(),
            playlist: Default::default(),
            browser: Default::default(),
            inspector: Default::default(),
            project_path: None,
            dirty: false,
            fps: 0.0,
            undo: Vec::new(),
            redo: Vec::new(),
            last_commit: None,
            hint: "Welcome to Oxide Studio — press Space to play".into(),
            toast: None,
            menu: None,
            serial: 0,
            rename: None,
            focus,
            param_drag: None,
            held_keys: HashMap::new(),
            meter_disp: [[0.0; 2]; MIXER_TRACKS],
            meter_hold: [[0.0; 2]; MIXER_TRACKS],
            meter_hold_t: [[0.0; 2]; MIXER_TRACKS],
            last_frame: Instant::now(),
            last_title: String::new(),
            geom: Default::default(),
            panels: Panels::new(cx),
        };
        s.update_title(window);
        // profiling aid: `OXIDE_PROFILE=play` starts playback immediately
        if std::env::var("OXIDE_PROFILE").as_deref() == Ok("play") {
            s.engine.play();
        }
        s
    }

    // ================================================================ project & undo

    /// Call after mutating `self.project`: records undo (rapid successive commits,
    /// e.g. during a drag, coalesce into one step), pushes to the engine, repaints.
    pub fn commit(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let coalesce = self.last_commit.is_some_and(|t| now - t < COALESCE);
        let current = self.project.clone();
        let prev = std::mem::replace(&mut self.last_snapshot, current);
        if !coalesce {
            self.undo.push(prev);
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.last_commit = Some(now);
        self.dirty = true;
        self.engine.set_project(self.project.clone());
        cx.changed();
    }

    fn replace_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.project = project;
        self.last_snapshot = self.project.clone();
        self.last_commit = None;
        self.clamp_selection();
        self.engine.set_project(self.project.clone());
        self.engine.set_pattern(self.selected_pattern);
        cx.changed();
    }

    fn clamp_selection(&mut self) {
        let p = &self.project;
        self.selected_pattern = self
            .selected_pattern
            .min(p.patterns.len().saturating_sub(1));
        self.selected_channel = self
            .selected_channel
            .min(p.channels.len().saturating_sub(1));
        self.selected_track = self.selected_track.min(p.mixer.len().saturating_sub(1));
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.undo.pop() {
            let cur = std::mem::replace(&mut self.project, prev);
            self.redo.push(cur);
            let p = self.project.clone();
            self.replace_project(p, cx);
            self.dirty = true;
            self.toast("Undo", cx);
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if let Some(next) = self.redo.pop() {
            let cur = std::mem::replace(&mut self.project, next);
            self.undo.push(cur);
            let p = self.project.clone();
            self.replace_project(p, cx);
            self.dirty = true;
            self.toast("Redo", cx);
        }
    }

    // ================================================================ transport

    /// Current playhead in sixteenth steps if playing, else None (smoothly interpolated).
    /// In Pattern mode it's relative to the selected pattern; in Song mode to bar 0.
    pub fn playhead(&self) -> Option<f64> {
        self.live.playing.then_some(self.live.position)
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if self.engine.is_playing() {
            self.engine.stop();
        } else {
            self.engine.play();
        }
        self.live = self.engine.live();
        cx.changed();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.engine.stop();
        self.live = self.engine.live();
        cx.changed();
    }

    pub fn set_mode(&mut self, mode: PlayMode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.engine.set_mode(mode);
        cx.changed();
    }

    /// Moves the playhead (in the current mode's step units).
    pub fn seek(&mut self, step: f64, cx: &mut Context<Self>) {
        self.engine.seek(step);
        self.live = self.engine.live();
        cx.changed();
    }

    pub fn select_pattern(&mut self, pattern: usize, cx: &mut Context<Self>) {
        if pattern < self.project.patterns.len() {
            self.selected_pattern = pattern;
            self.engine.set_pattern(pattern);
            cx.changed();
        }
    }

    /// Adds a new empty pattern and selects it.
    pub fn new_pattern(&mut self, cx: &mut Context<Self>) {
        let idx = self.project.add_pattern();
        self.commit(cx);
        self.select_pattern(idx, cx);
    }

    pub fn select_channel(&mut self, channel: usize, cx: &mut Context<Self>) {
        if channel < self.project.channels.len() {
            self.selected_channel = channel;
            cx.changed();
        }
    }

    /// Opens the piano roll for `channel`.
    pub fn open_piano_roll(&mut self, channel: usize, cx: &mut Context<Self>) {
        self.selected_channel = channel;
        self.tab = Tab::PianoRoll;
        cx.changed();
    }

    pub fn select_track(&mut self, track: usize, cx: &mut Context<Self>) {
        if track < self.project.mixer.len() {
            self.selected_track = track;
            cx.changed();
        }
    }

    /// Adds a channel with `instrument`, selects it and auditions it.
    pub fn add_instrument(&mut self, instrument: Instrument, cx: &mut Context<Self>) {
        let idx = self.project.add_channel(instrument.name(), instrument);
        self.selected_channel = idx;
        self.commit(cx);
        self.engine.preview(idx, DEFAULT_PITCH);
        self.toast(format!("Added {}", instrument.name()), cx);
    }

    /// Smoothed stereo level and peak-hold of a mixer track for drawing meters.
    pub fn meter_levels(&self, track: usize) -> ([f32; 2], [f32; 2]) {
        let t = track.min(MIXER_TRACKS - 1);
        (self.meter_disp[t], self.meter_hold[t])
    }

    /// Output level of a channel (0..~1) for activity LEDs.
    pub fn channel_activity(&self, channel: usize) -> f32 {
        self.live.activity.get(channel).copied().unwrap_or(0.0)
    }

    fn update_meters(&mut self, dt: f32) {
        for t in 0..MIXER_TRACKS {
            for c in 0..2 {
                let p = self.live.peaks[t][c];
                let d = &mut self.meter_disp[t][c];
                *d = if p > *d {
                    p
                } else {
                    *d + (p - *d) * (dt * 12.0).min(1.0)
                };
                if p >= self.meter_hold[t][c] {
                    self.meter_hold[t][c] = p;
                    self.meter_hold_t[t][c] = 1.2;
                } else {
                    self.meter_hold_t[t][c] -= dt;
                    if self.meter_hold_t[t][c] < 0.0 {
                        self.meter_hold[t][c] = (self.meter_hold[t][c] - dt * 0.6).max(0.0);
                    }
                }
            }
        }
    }

    fn meters_active(&self) -> bool {
        self.meter_disp
            .iter()
            .chain(self.meter_hold.iter())
            .any(|m| m[0] > 0.0005 || m[1] > 0.0005)
    }

    // ================================================================ params

    pub fn param_range(param: Param) -> (f32, f32) {
        match param {
            Param::Bpm => (40.0, 300.0),
            Param::Swing => (0.0, 1.0),
            Param::ChannelVolume(_) => (0.0, 1.0),
            Param::MixerVolume(_) => (0.0, 1.25),
            Param::ChannelPan(_) | Param::MixerPan(_) => (-1.0, 1.0),
            Param::Inst(_, p) => p.range(),
            Param::FxParam(..) | Param::FxMix(..) => (0.0, 1.0),
        }
    }

    pub fn param_default(param: Param) -> f32 {
        match param {
            Param::Bpm => 128.0,
            Param::Swing => 0.0,
            Param::ChannelVolume(_) => 0.8,
            Param::MixerVolume(_) => 1.0,
            Param::ChannelPan(_) | Param::MixerPan(_) => 0.0,
            Param::Inst(_, p) => crate::project::SynthParams::default().get(p),
            Param::FxParam(..) => 0.5,
            Param::FxMix(..) => 1.0,
        }
    }

    /// Bipolar params draw their knob arc from the center.
    pub fn param_bipolar(param: Param) -> bool {
        matches!(
            param,
            Param::ChannelPan(_) | Param::MixerPan(_) | Param::Inst(_, InstParam::Pitch)
        )
    }

    pub fn param_value(&self, param: Param) -> f32 {
        let p = &self.project;
        match param {
            Param::Bpm => p.bpm,
            Param::Swing => p.swing,
            Param::ChannelVolume(i) => p.channels.get(i).map_or(0.0, |c| c.volume),
            Param::ChannelPan(i) => p.channels.get(i).map_or(0.0, |c| c.pan),
            Param::Inst(i, ip) => p.channels.get(i).map_or(0.0, |c| c.params.get(ip)),
            Param::MixerVolume(i) => p.mixer.get(i).map_or(0.0, |m| m.volume),
            Param::MixerPan(i) => p.mixer.get(i).map_or(0.0, |m| m.pan),
            Param::FxParam(t, s, k) => self.fx_slot(t, s).map_or(0.0, |f| f.params[k.min(3)]),
            Param::FxMix(t, s) => self.fx_slot(t, s).map_or(0.0, |f| f.mix),
        }
    }

    fn fx_slot(&self, track: usize, slot: usize) -> Option<crate::project::FxSlot> {
        self.project
            .mixer
            .get(track)?
            .fx
            .get(slot)
            .copied()
            .flatten()
    }

    /// Value normalized to 0..=1 for drawing.
    pub fn param_value01(&self, param: Param) -> f32 {
        let (lo, hi) = Self::param_range(param);
        (self.param_value(param) - lo) / (hi - lo)
    }

    /// "Kick · Volume 80%" style description used for hints.
    pub fn param_label(&self, param: Param) -> String {
        let p = &self.project;
        let ch = |i: usize| {
            p.channels
                .get(i)
                .map_or("?", |c| c.name.as_str())
                .to_string()
        };
        let tr = |i: usize| p.mixer.get(i).map_or("?", |m| m.name.as_str()).to_string();
        let v = self.param_value(param);
        match param {
            Param::Bpm => format!("Tempo · {v:.0} BPM"),
            Param::Swing => format!("Swing · {:.0}%", v * 100.0),
            Param::ChannelVolume(i) => format!("{} · Volume {:.0}%", ch(i), v * 100.0),
            Param::ChannelPan(i) => format!("{} · Pan {}", ch(i), fmt_pan(v)),
            Param::Inst(i, ip) => format!("{} · {} {}", ch(i), ip.label(), ip.format(v)),
            Param::MixerVolume(i) => format!("{} · Volume {}", tr(i), fmt_db(v)),
            Param::MixerPan(i) => format!("{} · Pan {}", tr(i), fmt_pan(v)),
            Param::FxParam(t, s, k) => {
                let Some(f) = self.fx_slot(t, s) else {
                    return String::new();
                };
                format!(
                    "{} · {} · {} {}",
                    tr(t),
                    f.kind.name(),
                    f.kind.param_names()[k.min(3)],
                    f.kind.format_param(k, v)
                )
            }
            Param::FxMix(t, s) => {
                let name = self.fx_slot(t, s).map_or("FX", |f| f.kind.name());
                format!("{} · {} · Mix {:.0}%", tr(t), name, v * 100.0)
            }
        }
    }

    pub fn set_param(&mut self, param: Param, value: f32, cx: &mut Context<Self>) {
        let (lo, hi) = Self::param_range(param);
        let v = value.clamp(lo, hi);
        let p = &mut self.project;
        match param {
            Param::Bpm => p.bpm = v.round(),
            Param::Swing => p.swing = v,
            Param::ChannelVolume(i) => p.channels.get_mut(i).into_iter().for_each(|c| c.volume = v),
            Param::ChannelPan(i) => p.channels.get_mut(i).into_iter().for_each(|c| c.pan = v),
            Param::Inst(i, ip) => p
                .channels
                .get_mut(i)
                .into_iter()
                .for_each(|c| c.params.set(ip, v)),
            Param::MixerVolume(i) => p.mixer.get_mut(i).into_iter().for_each(|m| m.volume = v),
            Param::MixerPan(i) => p.mixer.get_mut(i).into_iter().for_each(|m| m.pan = v),
            Param::FxParam(t, s, k) => {
                if let Some(Some(f)) = p.mixer.get_mut(t).and_then(|m| m.fx.get_mut(s)) {
                    f.params[k.min(3)] = v;
                }
            }
            Param::FxMix(t, s) => {
                if let Some(Some(f)) = p.mixer.get_mut(t).and_then(|m| m.fx.get_mut(s)) {
                    f.mix = v;
                }
            }
        }
        self.commit(cx);
    }

    /// Add `amount` (fraction of the full range) to a param.
    pub fn nudge_param(&mut self, param: Param, amount: f32, cx: &mut Context<Self>) {
        let (lo, hi) = Self::param_range(param);
        let v = self.param_value(param) + amount * (hi - lo);
        self.set_param(param, v, cx);
    }

    /// Start a vertical drag on `param` from window y position `y`.
    pub fn begin_drag(&mut self, param: Param, y: f32, cx: &mut Context<Self>) {
        self.param_drag = Some(ParamDrag { param, last_y: y });
        self.show_param_hint(param, cx);
    }

    pub fn is_dragging(&self, param: Param) -> bool {
        self.param_drag.is_some_and(|d| d.param == param)
    }

    pub fn show_param_hint(&mut self, param: Param, cx: &mut Context<Self>) {
        let label = self.param_label(param);
        self.set_hint(label, cx);
    }

    fn on_root_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.param_drag.as_mut() else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.param_drag = None;
            cx.changed();
            return;
        }
        let y: f32 = ev.position.y.into();
        let dy = drag.last_y - y;
        drag.last_y = y;
        let param = drag.param;
        // 200px of travel = full range; shift = fine
        let scale = if ev.modifiers.shift { 1000.0 } else { 200.0 };
        self.nudge_param(param, dy / scale, cx);
        self.show_param_hint(param, cx);
    }

    // ================================================================ hints, toasts, menus

    /// Text shown in the status bar (e.g. on hover).
    pub fn set_hint(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        if self.hint != text {
            self.hint = text;
            cx.notify(); // status bar lives in the root, panels are unaffected
        }
    }

    /// Transient notification in the status bar.
    pub fn toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.serial += 1;
        self.toast = Some(Toast {
            text: text.into(),
            error: false,
            at: Instant::now(),
            serial: self.serial,
        });
        cx.notify();
    }

    pub fn toast_error(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast(text, cx);
        if let Some(t) = self.toast.as_mut() {
            t.error = true;
        }
    }

    /// Opens a context menu at a window position (e.g. `MouseDownEvent::position`).
    pub fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        items: Vec<MenuItem>,
        cx: &mut Context<Self>,
    ) {
        self.serial += 1;
        self.menu = Some(ContextMenu {
            position,
            items,
            serial: self.serial,
        });
        cx.notify();
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    // ================================================================ renaming

    /// Starts inline renaming; typed keys edit the name until Enter/Escape.
    pub fn begin_rename(&mut self, target: RenameTarget, cx: &mut Context<Self>) {
        let p = &self.project;
        let name = match target {
            RenameTarget::Channel(i) => p.channels.get(i).map(|c| c.name.clone()),
            RenameTarget::Pattern(i) => p.patterns.get(i).map(|c| c.name.clone()),
            RenameTarget::Track(i) => p.tracks.get(i).map(|c| c.name.clone()),
            RenameTarget::MixerTrack(i) => p.mixer.get(i).map(|c| c.name.clone()),
        };
        if let Some(name) = name {
            self.rename = Some((target, name));
            self.set_hint("Type a name · Enter to confirm · Esc to cancel", cx);
            cx.changed();
        }
    }

    /// If `target` is being renamed, the text to display (with a caret).
    pub fn rename_text(&self, target: RenameTarget) -> Option<String> {
        match &self.rename {
            Some((t, s)) if *t == target => Some(format!("{s}▏")),
            _ => None,
        }
    }

    fn finish_rename(&mut self, apply: bool, cx: &mut Context<Self>) {
        let Some((target, name)) = self.rename.take() else {
            return;
        };
        let name = name.trim().to_string();
        if apply && !name.is_empty() {
            let p = &mut self.project;
            let slot = match target {
                RenameTarget::Channel(i) => p.channels.get_mut(i).map(|c| &mut c.name),
                RenameTarget::Pattern(i) => p.patterns.get_mut(i).map(|c| &mut c.name),
                RenameTarget::Track(i) => p.tracks.get_mut(i).map(|c| &mut c.name),
                RenameTarget::MixerTrack(i) => p.mixer.get_mut(i).map(|c| &mut c.name),
            };
            if let Some(slot) = slot {
                *slot = name;
            }
            self.commit(cx);
        }
        cx.changed();
    }

    // ================================================================ files

    pub fn projects_dir() -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("OxideStudio")
            .join("Projects")
    }

    pub fn exports_dir() -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("OxideStudio")
            .join("Exports")
    }

    /// Saved projects (*.oxs) in the projects folder, newest first.
    pub fn list_projects() -> Vec<PathBuf> {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> =
            std::fs::read_dir(Self::projects_dir())
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "oxs"))
                .map(|e| {
                    let t = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    (t, e.path())
                })
                .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        files.into_iter().map(|(_, p)| p).collect()
    }

    pub fn new_project(&mut self, cx: &mut Context<Self>) {
        let mut p = Project::empty();
        for inst in [
            Instrument::Kick,
            Instrument::Clap,
            Instrument::ClosedHat,
            Instrument::Snare,
        ] {
            p.add_channel(inst.name(), inst);
        }
        self.engine.stop();
        self.undo.clear();
        self.redo.clear();
        self.selected_pattern = 0;
        self.selected_channel = 0;
        self.replace_project(p, cx);
        self.project_path = None;
        self.dirty = false;
        self.toast("New project", cx);
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        match self.project_path.clone() {
            Some(path) => self.save_to(path, cx),
            None => self.save_as(cx),
        }
    }

    pub fn save_as(&mut self, cx: &mut Context<Self>) {
        let dir = Self::projects_dir();
        let _ = std::fs::create_dir_all(&dir);
        let name = format!("{}.oxs", sanitize(&self.project.name));
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        let fallback = dir.join(&name);
        cx.spawn(async move |this, cx| {
            let path = match rx.await {
                Ok(Ok(Some(p))) => Some(p),
                Ok(Ok(None)) => None,
                // no file dialog available: save into the projects folder
                _ => Some(fallback),
            };
            if let Some(path) = path {
                this.update(cx, |this, cx| this.save_to(path, cx)).ok();
            }
        })
        .detach();
    }

    pub fn save_to(&mut self, mut path: PathBuf, cx: &mut Context<Self>) {
        if path.extension().is_none() {
            path.set_extension("oxs");
        }
        if let Some(stem) = path.file_stem() {
            self.project.name = stem.to_string_lossy().to_string();
        }
        let result = serde_json::to_string_pretty(&self.project)
            .map_err(|e| e.to_string())
            .and_then(|json| std::fs::write(&path, json).map_err(|e| e.to_string()));
        match result {
            Ok(()) => {
                self.project_path = Some(path.clone());
                self.dirty = false;
                self.toast(format!("Saved {}", path.display()), cx);
            }
            Err(e) => self.toast_error(format!("Save failed: {e}"), cx),
        }
    }

    pub fn open_dialog(&mut self, cx: &mut Context<Self>) {
        let _ = std::fs::create_dir_all(Self::projects_dir());
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open project".into()),
        });
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok(Some(paths))) => {
                if let Some(p) = paths.into_iter().next() {
                    this.update(cx, |this, cx| this.load_from(&p, cx)).ok();
                }
            }
            Ok(Ok(None)) => {}
            _ => {
                this.update(cx, |this, cx| {
                    this.toast_error(
                        "No file dialog available — open projects from the browser",
                        cx,
                    )
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn load_from(&mut self, path: &Path, cx: &mut Context<Self>) {
        let result = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<Project>(&s).map_err(|e| e.to_string()));
        match result {
            Ok(mut p) => {
                // repair anything a hand-edited/old file might be missing
                let n = p.channels.len();
                for pat in &mut p.patterns {
                    pat.steps
                        .resize(n, vec![Default::default(); crate::project::MAX_STEPS]);
                    pat.notes.resize(n, Vec::new());
                    for s in &mut pat.steps {
                        s.resize(crate::project::MAX_STEPS, Default::default());
                    }
                }
                if p.patterns.is_empty() {
                    p.patterns
                        .push(crate::project::Pattern::new("Pattern 1", 0xff8a3d, n));
                }
                self.engine.stop();
                self.undo.clear();
                self.redo.clear();
                self.selected_pattern = 0;
                self.selected_channel = 0;
                self.replace_project(p, cx);
                self.project_path = Some(path.to_path_buf());
                self.dirty = false;
                self.toast(format!("Opened {}", path.display()), cx);
            }
            Err(e) => self.toast_error(format!("Open failed: {e}"), cx),
        }
    }

    pub fn export_wav(&mut self, cx: &mut Context<Self>) {
        let dir = Self::exports_dir();
        let _ = std::fs::create_dir_all(&dir);
        let name = format!("{}.wav", sanitize(&self.project.name));
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        let fallback = dir.join(&name);
        let project = self.project.clone();
        cx.spawn(async move |this, cx| {
            let path = match rx.await {
                Ok(Ok(Some(p))) => p,
                Ok(Ok(None)) => return,
                _ => fallback,
            };
            this.update(cx, |this, cx| this.toast("Rendering song…", cx))
                .ok();
            let target = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let samples = crate::audio::render_song_offline(project, 44_100.0);
                    let secs = samples.len() as f32 / 2.0 / 44_100.0;
                    crate::audio::write_wav(&target, &samples, 44_100).map(|_| secs)
                })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(secs) => this.toast(format!("Exported {:.1}s to {}", secs, path.display()), cx),
                Err(e) => this.toast_error(format!("Export failed: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    fn update_title(&mut self, window: &mut Window) {
        let title = format!(
            "{}{} — Oxide Studio",
            self.project.name,
            if self.dirty { " •" } else { "" }
        );
        if title != self.last_title {
            window.set_window_title(&title);
            self.last_title = title;
        }
    }

    // ================================================================ keyboard

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let key = ks.key.as_str();

        if self.rename.is_some() {
            match key {
                "enter" => self.finish_rename(true, cx),
                "escape" => self.finish_rename(false, cx),
                "backspace" => {
                    if let Some((_, s)) = self.rename.as_mut() {
                        s.pop();
                    }
                    cx.changed();
                }
                _ => {
                    if !ks.modifiers.control
                        && !ks.modifiers.alt
                        && let Some(ch) = ks.key_char.as_ref()
                        && let Some((_, s)) = self.rename.as_mut()
                        && s.chars().count() < 32
                    {
                        s.push_str(ch);
                        cx.changed();
                    }
                }
            }
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.menu.is_some() {
            self.close_menu(cx);
            cx.stop_propagation();
            return;
        }

        let handled = match self.tab {
            Tab::PianoRoll => self.piano_roll_key_down(ev, window, cx),
            Tab::Playlist => self.playlist_key_down(ev, window, cx),
            Tab::ChannelRack => self.channel_rack_key_down(ev, window, cx),
        };
        if handled {
            cx.stop_propagation();
            return;
        }

        let plain = !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform;
        if self.typing_keyboard && plain {
            if key == "-" || key == "=" {
                self.octave = (self.octave + if key == "=" { 1 } else { -1 }).clamp(-3, 3);
                self.toast(format!("Keyboard octave: C{}", 4 + self.octave), cx);
                cx.stop_propagation();
                return;
            }
            if let Some(semi) = typing_key_semitone(key) {
                if !ev.is_held && !self.project.channels.is_empty() {
                    let pitch = (48 + self.octave * 12 + semi).clamp(0, 127) as u8;
                    let channel = self.selected_channel.min(self.project.channels.len() - 1);
                    self.engine.note_on(channel, pitch, 0.85);
                    let recording =
                        (self.recording && self.live.playing && self.mode == PlayMode::Pattern)
                            .then(|| (self.selected_pattern, self.engine.live().position));
                    self.held_keys.insert(
                        ks.key.clone().into(),
                        HeldKey {
                            channel,
                            pitch,
                            recording,
                        },
                    );
                }
                cx.stop_propagation();
            }
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key: SharedString = ev.keystroke.key.clone().into();
        let Some(held) = self.held_keys.remove(&key) else {
            return;
        };
        self.engine.note_off(held.channel, held.pitch);
        if let Some((pat, start)) = held.recording
            && let Some(pattern) = self.project.patterns.get_mut(pat)
        {
            let len = pattern.length_steps() as f64;
            let now = self.engine.live().position;
            let start_q = (start.round() as u32) % pattern.length_steps();
            let mut dur = now - start;
            if dur < 0.0 {
                dur += len;
            }
            let length = (dur.round() as u32).max(1);
            if let Some(notes) = pattern.notes.get_mut(held.channel) {
                notes.retain(|n| !(n.start == start_q && n.pitch == held.pitch));
                notes.push(Note {
                    start: start_q,
                    length,
                    pitch: held.pitch,
                    velocity: 0.85,
                });
            }
            self.commit(cx);
        }
    }

    // ================================================================ layout

    fn render_tabs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tab = |id: &'static str,
                   label: &'static str,
                   key: &'static str,
                   t: Tab,
                   cx: &mut Context<Self>| {
            let active = self.tab == t;
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .h_full()
                .px_3()
                .cursor_pointer()
                .text_size(px(theme::TEXT_SM))
                .border_b_2()
                .when(active, |d| {
                    d.border_color(theme::accent()).text_color(theme::text())
                })
                .when(!active, |d| {
                    d.border_color(gpui::transparent_black())
                        .text_color(theme::text_dim())
                        .hover(|s| s.text_color(theme::text()).bg(theme::panel_alt()))
                })
                .child(label)
                .child(
                    div()
                        .text_size(px(9.5))
                        .px(px(4.0))
                        .rounded(px(3.0))
                        .bg(theme::well())
                        .text_color(theme::text_faint())
                        .child(key),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = t;
                    cx.changed();
                }))
        };
        let toggles = div()
            .flex()
            .gap_1()
            .pr_2()
            .child(
                super::widgets::button("tg-browser", "Browser", self.show_browser).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.show_browser = !this.show_browser;
                        cx.changed();
                    }),
                ),
            )
            .child(
                super::widgets::button("tg-inspector", "Channel", self.show_inspector).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.show_inspector = !this.show_inspector;
                        cx.changed();
                    }),
                ),
            )
            .child(
                super::widgets::button("tg-mixer", "Mixer", self.show_mixer).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.show_mixer = !this.show_mixer;
                        cx.changed();
                    },
                )),
            );
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(32.0))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::border())
            .child(tab("tab-playlist", "Playlist", "F5", Tab::Playlist, cx))
            .child(tab("tab-rack", "Channel Rack", "F6", Tab::ChannelRack, cx))
            .child(tab("tab-piano", "Piano Roll", "F7", Tab::PianoRoll, cx))
            .child(div().flex_1())
            .child(toggles)
            .into_any_element()
    }

    fn render_status_bar(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        let toast = self.toast.as_ref().and_then(|t| {
            let age = t.at.elapsed().as_secs_f32();
            (age < 3.5).then(|| {
                let fade = if age > 3.0 {
                    1.0 - (age - 3.0) / 0.5
                } else {
                    1.0
                };
                let col = if t.error {
                    theme::red()
                } else {
                    theme::accent()
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(18.0))
                    .rounded(px(3.0))
                    .bg(theme::with_alpha(col, 0.15))
                    .border_1()
                    .border_color(theme::with_alpha(col, 0.5))
                    .text_color(theme::text())
                    .opacity(fade)
                    .child(div().size(px(6.0)).rounded_full().bg(col))
                    .child(t.text.clone())
                    .with_animation(
                        ("toast", t.serial),
                        Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
                        |el, d| el.ml(px((1.0 - d) * 24.0)),
                    )
            })
        });
        let fps = if self.live.playing {
            format!("UI {:.0} fps", self.fps)
        } else {
            "UI idle".to_string()
        };
        let info = format!(
            "{} · CPU {:.0}% · {:.1} kHz · {} undo",
            fps,
            self.live.cpu * 100.0,
            self.live.sample_rate / 1000.0,
            self.undo.len()
        );
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(24.0))
            .px_3()
            .bg(theme::panel())
            .border_t_1()
            .border_color(theme::border())
            .text_size(px(theme::TEXT_XS))
            .text_color(theme::text_dim())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(self.hint.clone()),
            )
            .children(toast)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_3()
                    .whitespace_nowrap()
                    .text_color(theme::text_faint())
                    .when(self.typing_keyboard, |d| {
                        d.child(format!("Keys: C{}", 4 + self.octave))
                    })
                    .when(self.recording, |d| {
                        d.child(div().text_color(theme::red()).child("● REC"))
                    })
                    .child(info),
            )
            .into_any_element()
    }

    fn render_menu_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let serial = menu.serial;
        let items: Vec<AnyElement> = menu
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                if item.separator {
                    return div()
                        .h(px(1.0))
                        .my_1()
                        .mx_2()
                        .bg(theme::border())
                        .into_any_element();
                }
                let enabled = item.action.is_some();
                div()
                    .id(("ctx-item", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .mx_1()
                    .px_2()
                    .h(px(24.0))
                    .rounded(px(4.0))
                    .text_size(px(theme::TEXT_SM))
                    .text_color(if !enabled {
                        theme::text_faint()
                    } else if item.danger {
                        theme::red()
                    } else {
                        theme::text()
                    })
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(theme::with_alpha(theme::accent(), 0.18)))
                    })
                    .child(div().w(px(12.0)).text_color(theme::accent()).child(
                        match item.checked {
                            Some(true) => "✓",
                            _ => "",
                        },
                    ))
                    .child(div().flex_1().child(item.label.clone()))
                    .children(item.shortcut.clone().map(|s| {
                        div()
                            .text_size(px(10.5))
                            .text_color(theme::text_faint())
                            .child(s)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let action = this
                            .menu
                            .as_ref()
                            .and_then(|m| m.items.get(i))
                            .and_then(|it| it.action.clone());
                        this.menu = None;
                        if let Some(a) = action {
                            a(this, window, cx);
                        }
                        cx.changed();
                    }))
                    .into_any_element()
            })
            .collect();
        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.0))
                    .child(
                        div()
                            .id("ctx-menu")
                            .occlude()
                            .min_w(px(190.0))
                            .py_1()
                            .bg(theme::panel_alt())
                            .border_1()
                            .border_color(theme::border_strong())
                            .rounded(px(6.0))
                            .shadow_lg()
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                            .children(items)
                            .with_animation(
                                ("ctx-anim", serial),
                                Animation::new(Duration::from_millis(140))
                                    .with_easing(ease_out_quint()),
                                |el, d| el.opacity(d).mt(px((1.0 - d) * -6.0)),
                            ),
                    ),
            )
            .with_priority(10)
            .into_any_element(),
        )
    }
}

const BROWSER_W: f32 = 210.0;
const INSPECTOR_W: f32 = 280.0;

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // per-frame bookkeeping
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.25);
        self.last_frame = now;
        // only meaningful while frames are continuous (playing / animating)
        if dt > 0.0 && dt < 0.1 {
            self.fps += (1.0 / dt - self.fps) * 0.1;
        }
        self.live = self.engine.live();
        self.update_meters(dt);
        self.update_title(window);
        let toast_alive = self
            .toast
            .as_ref()
            .is_some_and(|t| t.at.elapsed().as_secs_f32() < 3.6);
        if self.live.playing || self.meters_active() || toast_alive || !self.held_keys.is_empty() {
            window.request_animation_frame();
        }

        let toolbar = self.render_transport(window, cx);
        // heavy panels are cached views: replayed from the last frame unless `changed()`
        let browser = self.show_browser.then(|| {
            div()
                .flex_none()
                .w(px(BROWSER_W))
                .h_full()
                .child(self.panels.element(PanelKind::Browser))
        });
        let inspector = self.show_inspector.then(|| {
            div()
                .flex_none()
                .w(px(INSPECTOR_W))
                .h_full()
                .child(self.panels.element(PanelKind::Inspector))
        });
        let tabs = self.render_tabs(cx);
        let tab = self.tab;
        let content = self.panels.element(PanelKind::Content);
        let mixer = self
            .show_mixer
            .then(|| self.panels.element(PanelKind::Mixer));
        let overlay = self.render_live_overlay();
        let status = self.render_status_bar(cx);
        let menu = self.render_menu_overlay(cx);
        let built = now.elapsed();
        let profiler = profile::enabled().then(|| {
            // zero-size canvas painted last: marks the end of this frame's layout + paint
            canvas(|_, _, _| {}, move |_, _, _, _| profile::frame(now, built))
                .absolute()
                .size_0()
        });

        div()
            .id("studio-root")
            .track_focus(&self.focus)
            .key_context("Studio")
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| this.toggle_play(cx)))
            .on_action(cx.listener(|this, _: &StopPlayback, _, cx| this.stop(cx)))
            .on_action(cx.listener(|this, _: &ToggleMode, _, cx| {
                let m = match this.mode {
                    PlayMode::Pattern => PlayMode::Song,
                    PlayMode::Song => PlayMode::Pattern,
                };
                this.set_mode(m, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowPlaylist, _, cx| {
                this.tab = Tab::Playlist;
                cx.changed();
            }))
            .on_action(cx.listener(|this, _: &ShowChannelRack, _, cx| {
                this.tab = Tab::ChannelRack;
                cx.changed();
            }))
            .on_action(cx.listener(|this, _: &ShowPianoRoll, _, cx| {
                this.tab = Tab::PianoRoll;
                cx.changed();
            }))
            .on_action(cx.listener(|this, _: &ToggleMixer, _, cx| {
                this.show_mixer = !this.show_mixer;
                cx.changed();
            }))
            .on_action(cx.listener(|this, _: &ToggleBrowser, _, cx| {
                this.show_browser = !this.show_browser;
                cx.changed();
            }))
            .on_action(cx.listener(|this, _: &ToggleInspector, _, cx| {
                this.show_inspector = !this.show_inspector;
                cx.changed();
            }))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.redo(cx)))
            .on_action(cx.listener(|this, _: &NewProject, _, cx| this.new_project(cx)))
            .on_action(cx.listener(|this, _: &OpenProject, _, cx| this.open_dialog(cx)))
            .on_action(cx.listener(|this, _: &SaveProject, _, cx| this.save(cx)))
            .on_action(cx.listener(|this, _: &SaveProjectAs, _, cx| this.save_as(cx)))
            .on_action(cx.listener(|this, _: &ExportWav, _, cx| this.export_wav(cx)))
            .on_action(cx.listener(|this, _: &ToggleRecord, _, cx| {
                this.recording = !this.recording;
                cx.changed();
            }))
            .on_action(cx.listener(|this, _: &ToggleMetronome, _, cx| {
                this.metronome = !this.metronome;
                this.engine.set_metronome(this.metronome);
                cx.changed();
            }))
            .on_action(cx.listener(|this, _: &ToggleTypingKeyboard, _, cx| {
                this.typing_keyboard = !this.typing_keyboard;
                cx.changed();
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.param_drag.take().is_some() {
                        cx.changed();
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(px(theme::TEXT_SM))
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .children(browser)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(tabs)
                            .child(
                                div().flex_1().min_h_0().overflow_hidden().child(
                                    div().size_full().child(content).with_animation(
                                        ("tab-anim", tab as usize),
                                        Animation::new(Duration::from_millis(220))
                                            .with_easing(ease_out_quint()),
                                        |el, d| {
                                            el.opacity(0.35 + 0.65 * d).mt(px((1.0 - d) * 10.0))
                                        },
                                    ),
                                ),
                            )
                            .children(mixer.map(|m| {
                                div()
                                    .flex_none()
                                    .h(px(290.0))
                                    .border_t_1()
                                    .border_color(theme::border_strong())
                                    .child(m)
                                    .with_animation(
                                        "mixer-in",
                                        Animation::new(Duration::from_millis(200))
                                            .with_easing(ease_out_quint()),
                                        |el, d| el.opacity(d),
                                    )
                            })),
                    )
                    .children(inspector),
            )
            .child(status)
            .child(overlay)
            .children(menu)
            .children(profiler)
    }
}

/// `OXIDE_PROFILE=1`: once a second, print frame pacing and UI CPU cost to stderr.
mod profile {
    use std::cell::RefCell;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    pub fn enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("OXIDE_PROFILE").is_some())
    }

    #[derive(Default)]
    struct Stats {
        window: Option<Instant>,
        last_start: Option<Instant>,
        frames: u32,
        build: Duration,
        cpu: Duration,
        cpu_max: Duration,
        gap_max: Duration,
    }

    thread_local! { static STATS: RefCell<Stats> = RefCell::default(); }

    /// `start`: render() entry; `built`: time spent building elements.
    pub fn frame(start: Instant, built: Duration) {
        let cpu = start.elapsed();
        STATS.with_borrow_mut(|s| {
            if let Some(prev) = s.last_start {
                s.gap_max = s.gap_max.max(start - prev);
            }
            s.last_start = Some(start);
            s.frames += 1;
            s.build += built;
            s.cpu += cpu;
            s.cpu_max = s.cpu_max.max(cpu);
            let w = *s.window.get_or_insert(start);
            if w.elapsed() >= Duration::from_secs(1) {
                let n = s.frames.max(1);
                eprintln!(
                    "[profile] {:>3} fps | build avg {:>5.2}ms | build+layout+paint avg {:>5.2}ms max {:>5.2}ms | worst gap {:>5.1}ms",
                    s.frames,
                    s.build.as_secs_f64() * 1e3 / n as f64,
                    s.cpu.as_secs_f64() * 1e3 / n as f64,
                    s.cpu_max.as_secs_f64() * 1e3,
                    s.gap_max.as_secs_f64() * 1e3,
                );
                *s = Stats::default();
            }
        });
    }
}

/// Tracker-style computer keyboard layout → semitone offset from the base C.
pub fn typing_key_semitone(key: &str) -> Option<i32> {
    Some(match key {
        "z" => 0,
        "s" => 1,
        "x" => 2,
        "d" => 3,
        "c" => 4,
        "v" => 5,
        "g" => 6,
        "b" => 7,
        "h" => 8,
        "n" => 9,
        "j" => 10,
        "m" => 11,
        "," => 12,
        "q" => 12,
        "2" => 13,
        "w" => 14,
        "3" => 15,
        "e" => 16,
        "r" => 17,
        "5" => 18,
        "t" => 19,
        "6" => 20,
        "y" => 21,
        "7" => 22,
        "u" => 23,
        "i" => 24,
        "9" => 25,
        "o" => 26,
        "0" => 27,
        "p" => 28,
        _ => return None,
    })
}

/// "C4"-style name for a MIDI pitch (60 = C5 in this app's convention).
pub fn pitch_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", NAMES[(pitch % 12) as usize], pitch / 12)
}

pub fn fmt_pan(v: f32) -> String {
    if v.abs() < 0.01 {
        "C".into()
    } else if v < 0.0 {
        format!("{:.0}% L", -v * 100.0)
    } else {
        format!("{:.0}% R", v * 100.0)
    }
}

pub fn fmt_db(gain: f32) -> String {
    if gain < 0.001 {
        "-∞ dB".into()
    } else {
        format!("{:+.1} dB", 20.0 * gain.log10())
    }
}

fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.trim().is_empty() {
        "Untitled".into()
    } else {
        s
    }
}
