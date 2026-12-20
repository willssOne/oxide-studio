//! Audio engine: cpal output stream, sample-accurate step sequencer with swing,
//! instrument voices, per-insert effect chains, mixer, metering and export.
//!
//! The UI owns an [`AudioEngine`] and pushes a fresh [`Project`] clone after
//! every edit via [`AudioEngine::set_project`]. The audio callback holds the
//! lock for one buffer; the UI only takes it briefly.

pub mod dsp;
pub mod fx;
pub mod instruments;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use parking_lot::Mutex;

use crate::project::{
    DEFAULT_PITCH, FX_SLOTS, Instrument, MIXER_TRACKS, PlayMode, Project, STEPS_PER_BAR,
};
use fx::FxProcessor;
use instruments::Voice;

/// Samples kept for the master oscilloscope.
pub const SCOPE_LEN: usize = 1024;
const MAX_VOICES: usize = 96;
/// Internal processing block (frames).
const BLOCK: usize = 128;

struct ActiveVoice {
    voice: Voice,
    /// Samples until automatic note-off (sequenced notes); None = held (live/one-shot).
    gate_left: Option<u64>,
    /// Started from the computer keyboard / piano keys; released by `note_off`.
    live: bool,
    age: u64,
}

struct Click {
    t: u32,
    accent: bool,
}

/// Snapshot of engine state for the UI, read once per frame.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub playing: bool,
    /// Playhead in sixteenth steps, interpolated between audio callbacks for smooth drawing.
    /// Pattern-relative in Pattern mode, song-relative in Song mode.
    pub position: f64,
    /// Decaying stereo peak per mixer track (index 0 = master), linear 0..~1.
    pub peaks: [[f32; 2]; MIXER_TRACKS],
    /// Decaying output level per channel (for activity LEDs).
    pub activity: Vec<f32>,
    /// Audio thread load 0..1.
    pub cpu: f32,
    /// Last SCOPE_LEN master samples (mono), oldest first.
    pub scope: Vec<f32>,
    pub sample_rate: f32,
}

struct EngineState {
    project: Project,
    sample_rate: f32,
    playing: bool,
    /// Offline rendering: stop at the end of the song instead of looping.
    stop_at_end: bool,
    mode: PlayMode,
    pattern: usize,
    /// Position in sixteenth steps (fractional).
    position: f64,
    /// Last integer step whose events were fired (-1 = none yet in this loop).
    last_fired: i64,
    voices: Vec<ActiveVoice>,
    voice_counter: u64,
    fx: Vec<Vec<Option<FxProcessor>>>,
    bus_l: Vec<Vec<f32>>,
    bus_r: Vec<Vec<f32>>,
    peaks: [[f32; 2]; MIXER_TRACKS],
    activity: Vec<f32>,
    scope: Vec<f32>,
    scope_pos: usize,
    metronome: bool,
    click: Option<Click>,
    cpu: f32,
    // playhead interpolation
    pos_at_callback: f64,
    callback_time: Option<Instant>,
    callback_secs: f64,
}

impl EngineState {
    fn new(project: Project, sample_rate: f32) -> Self {
        let mut s = Self {
            project,
            sample_rate,
            playing: false,
            stop_at_end: false,
            mode: PlayMode::Pattern,
            pattern: 0,
            position: 0.0,
            last_fired: -1,
            voices: Vec::with_capacity(MAX_VOICES),
            voice_counter: 0,
            fx: (0..MIXER_TRACKS)
                .map(|_| (0..FX_SLOTS).map(|_| None).collect())
                .collect(),
            bus_l: vec![vec![0.0; BLOCK]; MIXER_TRACKS],
            bus_r: vec![vec![0.0; BLOCK]; MIXER_TRACKS],
            peaks: [[0.0; 2]; MIXER_TRACKS],
            activity: Vec::new(),
            scope: vec![0.0; SCOPE_LEN],
            scope_pos: 0,
            metronome: false,
            click: None,
            cpu: 0.0,
            pos_at_callback: 0.0,
            callback_time: None,
            callback_secs: 0.0,
        };
        s.sync_fx();
        s
    }

    /// Creates/replaces effect processors so they match the project's slots.
    fn sync_fx(&mut self) {
        for t in 0..MIXER_TRACKS {
            for s in 0..FX_SLOTS {
                let want = self
                    .project
                    .mixer
                    .get(t)
                    .and_then(|m| m.fx.get(s).copied().flatten())
                    .map(|slot| slot.kind);
                let have = self.fx[t][s].as_ref().map(|p| p.kind());
                if want != have {
                    self.fx[t][s] = want.map(|k| FxProcessor::new(k, self.sample_rate));
                }
            }
        }
        self.activity.resize(self.project.channels.len(), 0.0);
    }

    fn step_secs(&self) -> f32 {
        60.0 / self.project.bpm.max(1.0) / 4.0
    }

    fn loop_len_steps(&self) -> f64 {
        match self.mode {
            PlayMode::Pattern => {
                self.project
                    .patterns
                    .get(self.pattern)
                    .map_or(STEPS_PER_BAR, |p| p.length_steps()) as f64
            }
            PlayMode::Song => (self.project.song_bars() * STEPS_PER_BAR) as f64,
        }
    }

    /// Time (in steps) at which integer step `n` fires, including swing.
    fn step_time(&self, n: i64) -> f64 {
        if n % 2 == 1 {
            n as f64 + self.project.swing.clamp(0.0, 1.0) as f64 * 0.5
        } else {
            n as f64
        }
    }

    fn trigger(
        &mut self,
        channel: usize,
        pitch: u8,
        velocity: f32,
        gate_steps: Option<f32>,
        live: bool,
    ) {
        let Some(ch) = self.project.channels.get(channel) else {
            return;
        };
        let inst = ch.instrument;
        // choke groups: same drum channel retriggers, closed hat chokes open hats
        if inst.is_drum() {
            let project = &self.project;
            for v in self.voices.iter_mut() {
                let other = project.channels.get(v.voice.channel).map(|c| c.instrument);
                let same = v.voice.channel == channel;
                let choke = inst == Instrument::ClosedHat && other == Some(Instrument::OpenHat);
                if same || choke {
                    v.voice.release();
                    v.gate_left = Some(0);
                }
            }
        }
        if self.voices.len() >= MAX_VOICES {
            // steal: prefer the oldest released voice, else the oldest
            let idx = self
                .voices
                .iter()
                .enumerate()
                .min_by_key(|(_, v)| (!v.voice.is_released(), v.age))
                .map(|(i, _)| i)
                .unwrap_or(0);
            self.voices.swap_remove(idx);
        }
        // drums are one-shots: never gate them (only chokes cut them short)
        let gate_steps = if inst.is_drum() { None } else { gate_steps };
        let gate_left = gate_steps.map(|g| (g * self.step_secs() * self.sample_rate) as u64);
        self.voice_counter += 1;
        let voice = Voice::new(channel, inst, &ch.params, pitch, velocity, self.sample_rate);
        self.voices.push(ActiveVoice {
            voice,
            gate_left,
            live,
            age: self.voice_counter,
        });
    }

    /// Fire every event that starts at local `step` of pattern `pat`.
    fn fire_pattern_step(&mut self, pat: usize, step: u32) {
        let Some(p) = self.project.patterns.get(pat) else {
            return;
        };
        if step >= p.length_steps() {
            return;
        }
        let mut events: Vec<(usize, u8, f32, f32)> = Vec::new();
        for (ch, steps) in p.steps.iter().enumerate() {
            if let Some(st) = steps.get(step as usize)
                && st.on
            {
                events.push((ch, DEFAULT_PITCH, st.velocity, 1.0));
            }
        }
        for (ch, notes) in p.notes.iter().enumerate() {
            for n in notes.iter().filter(|n| n.start == step) {
                events.push((ch, n.pitch, n.velocity, n.length.max(1) as f32));
            }
        }
        for (ch, pitch, vel, gate) in events {
            self.trigger(ch, pitch, vel, Some(gate), false);
        }
    }

    fn fire_step(&mut self, step: i64) {
        if step < 0 {
            return;
        }
        let step = step as u32;
        if self.metronome && step % 4 == 0 {
            self.click = Some(Click {
                t: 0,
                accent: step % STEPS_PER_BAR == 0,
            });
        }
        match self.mode {
            PlayMode::Pattern => self.fire_pattern_step(self.pattern, step),
            PlayMode::Song => {
                let bar = step / STEPS_PER_BAR;
                let mut hits: Vec<(usize, u32)> = Vec::new();
                for c in &self.project.clips {
                    if self.project.tracks.get(c.track).is_some_and(|t| t.muted) {
                        continue;
                    }
                    let bars = self.project.patterns.get(c.pattern).map_or(1, |p| p.bars);
                    if bar >= c.start_bar && bar < c.start_bar + bars {
                        hits.push((c.pattern, step - c.start_bar * STEPS_PER_BAR));
                    }
                }
                for (pat, local) in hits {
                    self.fire_pattern_step(pat, local);
                }
            }
        }
    }

    /// Advance the sequencer by one sample, firing due events.
    fn tick(&mut self, steps_per_sample: f64) {
        let len = self.loop_len_steps();
        if self.position >= len {
            self.position %= len;
            self.last_fired = -1;
        }
        loop {
            let n = self.last_fired + 1;
            if n as f64 >= len || self.position < self.step_time(n) {
                break;
            }
            self.fire_step(n);
            self.last_fired = n;
        }
        self.position += steps_per_sample;
        if self.position >= len {
            self.position -= len;
            self.last_fired = -1;
            if self.stop_at_end {
                self.playing = false;
                self.position = 0.0;
            }
        }
    }

    fn click_sample(&mut self) -> f32 {
        let Some(c) = self.click.as_mut() else {
            return 0.0;
        };
        let t = c.t as f32 / self.sample_rate;
        c.t += 1;
        if t > 0.03 {
            self.click = None;
            return 0.0;
        }
        let f = if c.accent { 1760.0 } else { 1320.0 };
        dsp::sine(f * t) * (-t * 180.0).exp() * 0.35
    }

    /// Render interleaved stereo frames into `out` (len = frames * 2).
    fn render(&mut self, out: &mut [f32]) {
        let started = Instant::now();
        self.pos_at_callback = self.position;
        self.callback_time = Some(started);
        let frames = out.len() / 2;
        self.callback_secs = frames as f64 / self.sample_rate as f64;
        for chunk in out.chunks_mut(BLOCK * 2) {
            self.render_block(chunk);
        }
        let load = started.elapsed().as_secs_f32() / self.callback_secs.max(1e-6) as f32;
        self.cpu += (load - self.cpu) * 0.1;
    }

    fn render_block(&mut self, out: &mut [f32]) {
        let n = out.len() / 2;
        let sr = self.sample_rate;
        let steps_per_sample = 1.0 / (self.step_secs() as f64 * sr as f64);
        let n_tracks = self.project.mixer.len().min(MIXER_TRACKS);
        if self.activity.len() != self.project.channels.len() {
            self.activity.resize(self.project.channels.len(), 0.0);
        }
        for t in 0..MIXER_TRACKS {
            self.bus_l[t][..n].fill(0.0);
            self.bus_r[t][..n].fill(0.0);
        }
        let any_solo = self.project.any_solo();
        let mut ch_peak = vec![0f32; 0];
        ch_peak.resize(self.activity.len(), 0.0);

        for i in 0..n {
            if self.playing {
                self.tick(steps_per_sample);
            }
            let click = self.click_sample();
            self.bus_l[0][i] += click;
            self.bus_r[0][i] += click;

            let project = &self.project;
            for v in self.voices.iter_mut() {
                if let Some(g) = v.gate_left.as_mut() {
                    if *g == 0 {
                        if !v.voice.is_released() {
                            v.voice.release();
                        }
                    } else {
                        *g -= 1;
                    }
                }
                let Some(ch) = project.channels.get(v.voice.channel) else {
                    v.gate_left = Some(0);
                    continue;
                };
                let s = v.voice.render(&ch.params);
                if ch.muted || (any_solo && !ch.solo) {
                    continue;
                }
                let s = s * ch.volume;
                if let Some(p) = ch_peak.get_mut(v.voice.channel) {
                    *p = p.max(s.abs());
                }
                let (l, r) = pan_gains(ch.pan);
                let bus = ch.mixer_track.min(n_tracks.saturating_sub(1));
                self.bus_l[bus][i] += s * l;
                self.bus_r[bus][i] += s * r;
            }
        }
        self.voices.retain(|v| !v.voice.is_done());

        let block_secs = n as f32 / sr;
        let decay = (-block_secs * 6.0).exp();
        for (a, p) in self.activity.iter_mut().zip(ch_peak) {
            *a = (*a * decay).max(p);
        }

        // insert effects, insert faders, sum into master
        let bpm = self.project.bpm;
        for t in 1..n_tracks {
            self.process_fx(t, n, bpm);
            let track = &self.project.mixer[t];
            let (gl, gr) = pan_gains(track.pan);
            let g = if track.muted { 0.0 } else { track.volume };
            let (mut pl, mut pr) = (0f32, 0f32);
            for i in 0..n {
                let l = self.bus_l[t][i] * g * gl;
                let r = self.bus_r[t][i] * g * gr;
                pl = pl.max(l.abs());
                pr = pr.max(r.abs());
                self.bus_l[0][i] += l;
                self.bus_r[0][i] += r;
            }
            self.peaks[t][0] = (self.peaks[t][0] * decay).max(pl);
            self.peaks[t][1] = (self.peaks[t][1] * decay).max(pr);
        }

        // master
        self.process_fx(0, n, bpm);
        let m = &self.project.mixer[0];
        let (gl, gr) = pan_gains(m.pan);
        let g = if m.muted { 0.0 } else { m.volume };
        let (mut pl, mut pr) = (0f32, 0f32);
        for i in 0..n {
            let l = dsp::soft_clip(self.bus_l[0][i] * g * gl);
            let r = dsp::soft_clip(self.bus_r[0][i] * g * gr);
            pl = pl.max(l.abs());
            pr = pr.max(r.abs());
            out[i * 2] = l;
            out[i * 2 + 1] = r;
            self.scope[self.scope_pos] = (l + r) * 0.5;
            self.scope_pos = (self.scope_pos + 1) % SCOPE_LEN;
        }
        self.peaks[0][0] = (self.peaks[0][0] * decay).max(pl);
        self.peaks[0][1] = (self.peaks[0][1] * decay).max(pr);
    }

    fn process_fx(&mut self, track: usize, n: usize, bpm: f32) {
        let Some(mt) = self.project.mixer.get(track) else {
            return;
        };
        for s in 0..FX_SLOTS {
            let Some(slot) = mt.fx.get(s).copied().flatten() else {
                continue;
            };
            if !slot.enabled {
                continue;
            }
            if let Some(p) = self.fx[track][s].as_mut()
                && p.kind() == slot.kind
            {
                let (l, r) = (&mut self.bus_l[track][..n], &mut self.bus_r[track][..n]);
                p.process(&slot, bpm, l, r);
            }
        }
    }

    fn live(&self) -> Live {
        let len = self.loop_len_steps();
        let mut position = self.position;
        if self.playing
            && let Some(t) = self.callback_time
        {
            let elapsed = t
                .elapsed()
                .as_secs_f64()
                .min(self.callback_secs * 2.0 + 0.01);
            let steps_per_sec = 1.0 / self.step_secs() as f64;
            position = (self.pos_at_callback + elapsed * steps_per_sec) % len.max(1.0);
        }
        let mut scope = Vec::with_capacity(SCOPE_LEN);
        scope.extend_from_slice(&self.scope[self.scope_pos..]);
        scope.extend_from_slice(&self.scope[..self.scope_pos]);
        Live {
            playing: self.playing,
            position,
            peaks: self.peaks,
            activity: self.activity.clone(),
            cpu: self.cpu,
            scope,
            sample_rate: self.sample_rate,
        }
    }
}

/// Simple linear pan law (center = unity on both sides).
fn pan_gains(pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    ((1.0 - p).min(1.0), (1.0 + p).min(1.0))
}

pub struct AudioEngine {
    state: Arc<Mutex<EngineState>>,
    _stream: Option<cpal::Stream>,
    /// Set when no audio device could be opened; the UI still works silently.
    pub error: Option<String>,
}

impl AudioEngine {
    pub fn new(project: Project) -> Self {
        let state = Arc::new(Mutex::new(EngineState::new(project, 48_000.0)));
        // OXIDE_AUDIO=null: render in real time without touching the sound card
        // (headless tests). OXIDE_AUDIO_DUMP=<file.wav> also records the output.
        if std::env::var("OXIDE_AUDIO").as_deref() == Ok("null") {
            let dump = std::env::var_os("OXIDE_AUDIO_DUMP").map(std::path::PathBuf::from);
            spawn_null_sink(Arc::downgrade(&state), dump);
            return Self {
                state,
                _stream: None,
                error: None,
            };
        }
        let (stream, error) = match open_stream(state.clone()) {
            Ok(s) => (Some(s), None),
            Err(e) => {
                eprintln!("audio disabled: {e}");
                (None, Some(e))
            }
        };
        Self {
            state,
            _stream: stream,
            error,
        }
    }

    pub fn set_project(&self, project: Project) {
        let mut s = self.state.lock();
        s.project = project;
        s.sync_fx();
    }

    pub fn play(&self) {
        let mut s = self.state.lock();
        if !s.playing {
            s.last_fired = -1;
            let pos = s.position;
            // resume from a seek position, re-firing the step we're on
            s.last_fired = pos.floor() as i64 - 1;
            s.playing = true;
        }
    }

    pub fn stop(&self) {
        let mut s = self.state.lock();
        s.playing = false;
        s.position = 0.0;
        s.last_fired = -1;
        for v in s.voices.iter_mut().filter(|v| !v.live) {
            v.voice.release();
            v.gate_left = Some(0);
        }
    }

    pub fn is_playing(&self) -> bool {
        self.state.lock().playing
    }

    pub fn set_mode(&self, mode: PlayMode) {
        let mut s = self.state.lock();
        if s.mode != mode {
            s.mode = mode;
            s.position = 0.0;
            s.last_fired = -1;
        }
    }

    pub fn set_pattern(&self, pattern: usize) {
        self.state.lock().pattern = pattern;
    }

    /// Moves the playhead to `step` (works while playing or stopped).
    pub fn seek(&self, step: f64) {
        let mut s = self.state.lock();
        let len = s.loop_len_steps();
        s.position = step.clamp(0.0, (len - 0.001).max(0.0));
        s.last_fired = s.position.ceil() as i64 - 1;
    }

    pub fn set_metronome(&self, on: bool) {
        self.state.lock().metronome = on;
    }

    /// Everything the UI needs for one frame.
    pub fn live(&self) -> Live {
        self.state.lock().live()
    }

    /// Starts a held note (computer keyboard / clicked piano key).
    pub fn note_on(&self, channel: usize, pitch: u8, velocity: f32) {
        self.state
            .lock()
            .trigger(channel, pitch, velocity, None, true);
    }

    pub fn note_off(&self, channel: usize, pitch: u8) {
        let mut s = self.state.lock();
        for v in s.voices.iter_mut() {
            if v.live && v.voice.channel == channel && v.voice.pitch == pitch {
                v.voice.release();
                v.live = false;
            }
        }
    }

    /// Short audition of a channel (clicking a channel button or placing a note).
    pub fn preview(&self, channel: usize, pitch: u8) {
        let mut s = self.state.lock();
        s.trigger(channel, pitch, 0.85, Some(2.0), false);
    }
}

/// Renders the whole song (Song mode, no loop) plus a reverb/release tail.
/// Returns interleaved stereo samples.
pub fn render_song_offline(project: Project, sample_rate: f32) -> Vec<f32> {
    let mut st = EngineState::new(project, sample_rate);
    st.mode = PlayMode::Song;
    st.stop_at_end = true;
    st.playing = true;
    let mut out = Vec::new();
    let mut buf = vec![0f32; 1024 * 2];
    // safety cap: 30 minutes
    let cap = (sample_rate * 60.0 * 30.0) as usize * 2;
    while st.playing && out.len() < cap {
        st.render(&mut buf);
        out.extend_from_slice(&buf);
    }
    let tail = (sample_rate * 3.0) as usize * 2;
    let mut rendered = 0;
    while rendered < tail {
        st.render(&mut buf);
        out.extend_from_slice(&buf);
        rendered += buf.len();
    }
    // trim trailing silence
    while out.len() > 2 && out[out.len() - 2..].iter().all(|s| s.abs() < 1e-4) {
        out.truncate(out.len() - 2);
    }
    out
}

/// Writes interleaved stereo f32 samples as a 16-bit PCM WAV.
pub fn write_wav(path: &Path, samples: &[f32], sample_rate: u32) -> std::io::Result<()> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, bytes)
}

/// Real-time paced render loop with no output device. Exits when the engine is dropped.
/// If `dump` is set, writes the output as a 32-bit float stereo WAV (header kept valid as it grows).
fn spawn_null_sink(state: std::sync::Weak<Mutex<EngineState>>, dump: Option<std::path::PathBuf>) {
    use std::io::{Seek, SeekFrom, Write};
    const RATE: u32 = 48_000;
    const FRAMES: usize = 480; // 10ms
    std::thread::spawn(move || {
        let mut file = dump.and_then(|p| match std::fs::File::create(&p) {
            Ok(f) => Some(f),
            Err(e) => {
                eprintln!("audio dump {}: {e}", p.display());
                None
            }
        });
        let mut data_bytes: u32 = 0;
        let mut buf = vec![0f32; FRAMES * 2];
        let start = Instant::now();
        let mut rendered: u64 = 0;
        while let Some(state) = state.upgrade() {
            state.lock().render(&mut buf);
            drop(state);
            if let Some(f) = file.as_mut() {
                let bytes: Vec<u8> = buf.iter().flat_map(|s| s.to_le_bytes()).collect();
                data_bytes += bytes.len() as u32;
                let ok = f.seek(SeekFrom::Start(0)).is_ok()
                    && f.write_all(&float_wav_header(RATE, data_bytes)).is_ok()
                    && f.seek(SeekFrom::End(0)).is_ok()
                    && f.write_all(&bytes).is_ok();
                if !ok {
                    file = None;
                }
            }
            rendered += FRAMES as u64;
            let due = std::time::Duration::from_micros(rendered * 1_000_000 / RATE as u64);
            if let Some(wait) = due.checked_sub(start.elapsed()) {
                std::thread::sleep(wait);
            }
        }
    });
}

fn float_wav_header(rate: u32, data_bytes: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    h.extend_from_slice(&2u16.to_le_bytes()); // stereo
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * 8).to_le_bytes()); // byte rate
    h.extend_from_slice(&8u16.to_le_bytes()); // block align
    h.extend_from_slice(&32u16.to_le_bytes()); // bits
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data_bytes.to_le_bytes());
    h
}

fn open_stream(state: Arc<Mutex<EngineState>>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or("no default output device")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    {
        let mut s = state.lock();
        s.sample_rate = config.sample_rate as f32;
        // recreate effects at the real sample rate
        for t in s.fx.iter_mut() {
            t.iter_mut().for_each(|p| *p = None);
        }
        s.sync_fx();
    }
    let stream = match format {
        cpal::SampleFormat::F32 => build::<f32>(&device, &config, state),
        cpal::SampleFormat::I16 => build::<i16>(&device, &config, state),
        cpal::SampleFormat::U16 => build::<u16>(&device, &config, state),
        cpal::SampleFormat::I32 => build::<i32>(&device, &config, state),
        other => return Err(format!("unsupported sample format {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    state: Arc<Mutex<EngineState>>,
) -> Result<cpal::Stream, String> {
    let channels = config.channels as usize;
    let mut scratch: Vec<f32> = Vec::new();
    let mut logged = std::env::var_os("OXIDE_PROFILE").is_none();
    let sr = config.sample_rate as f32;
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let frames = data.len() / channels.max(1);
                if !logged {
                    logged = true;
                    eprintln!(
                        "[profile] audio callback: {frames} frames ({:.1} ms) at {sr} Hz",
                        frames as f32 / sr * 1000.0
                    );
                }
                scratch.resize(frames * 2, 0.0);
                state.lock().render(&mut scratch);
                for (i, frame) in data.chunks_exact_mut(channels.max(1)).enumerate() {
                    for (c, sample) in frame.iter_mut().enumerate() {
                        let v = scratch[i * 2 + c.min(1)];
                        *sample = T::from_sample(v);
                    }
                }
            },
            |e| eprintln!("audio stream error: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_state(mode: PlayMode, pattern: usize) -> EngineState {
        let mut s = EngineState::new(Project::demo(), 48_000.0);
        s.mode = mode;
        s.pattern = pattern;
        s.playing = true;
        s
    }

    /// Renders `secs` of audio and returns the peak absolute sample.
    fn render_peak(state: &mut EngineState, secs: f32) -> f32 {
        let mut buf = vec![0f32; 960];
        let mut peak = 0f32;
        for _ in 0..(secs * 100.0) as usize {
            state.render(&mut buf);
            peak = buf.iter().fold(peak, |m, s| m.max(s.abs()));
            assert!(buf.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        }
        peak
    }

    #[test]
    fn drum_pattern_makes_sound_and_loops() {
        let mut s = engine_state(PlayMode::Pattern, 0);
        assert!(render_peak(&mut s, 1.0) > 0.05);
        assert!(s.position < 16.0);
        let kick_track = s.project.channels[0].mixer_track;
        assert!(s.peaks[kick_track][0] > 0.0);
    }

    #[test]
    fn piano_roll_pattern_makes_sound() {
        let mut s = engine_state(PlayMode::Pattern, 1);
        assert!(render_peak(&mut s, 1.0) > 0.02);
    }

    #[test]
    fn song_mode_follows_playlist() {
        let mut s = engine_state(PlayMode::Song, 0);
        assert!(render_peak(&mut s, 2.0) > 0.05);
        let song_steps = (s.project.song_bars() * STEPS_PER_BAR) as f64;
        assert!(s.position < song_steps);
    }

    #[test]
    fn stopped_engine_is_silent() {
        let mut s = engine_state(PlayMode::Pattern, 0);
        s.playing = false;
        assert_eq!(render_peak(&mut s, 0.5), 0.0);
    }

    #[test]
    fn swing_delays_odd_steps() {
        let mut s = engine_state(PlayMode::Pattern, 0);
        s.project.swing = 1.0;
        assert_eq!(s.step_time(1), 1.5);
        assert_eq!(s.step_time(2), 2.0);
    }

    #[test]
    fn every_instrument_renders_finite_audio() {
        for inst in Instrument::ALL {
            let mut p = Project::empty();
            let ch = p.add_channel(inst.name(), inst);
            p.patterns[0].steps[ch][0].on = true;
            p.patterns[0].notes[ch].push(crate::project::Note {
                start: 4,
                length: 4,
                pitch: 48,
                velocity: 1.0,
            });
            let mut s = EngineState::new(p, 48_000.0);
            s.playing = true;
            let peak = render_peak(&mut s, 1.0);
            assert!(peak > 0.01, "{} is silent", inst.name());
        }
    }

    #[test]
    fn every_effect_processes_finite_audio() {
        for kind in crate::project::FxKind::ALL {
            let mut p = Project::demo();
            for t in 0..MIXER_TRACKS {
                p.mixer[t].fx[1] = Some(crate::project::FxSlot::new(kind));
            }
            let mut s = EngineState::new(p, 48_000.0);
            s.mode = PlayMode::Song;
            s.playing = true;
            let peak = render_peak(&mut s, 2.0);
            assert!(peak > 0.01, "{} silenced the mix", kind.name());
        }
    }

    #[test]
    fn offline_render_covers_song() {
        let p = Project::demo();
        let bars = p.song_bars() as f32;
        let secs_expected = bars * 4.0 * 60.0 / p.bpm;
        let out = render_song_offline(p, 22_050.0);
        let secs = out.len() as f32 / 2.0 / 22_050.0;
        assert!(secs >= secs_expected * 0.98, "{secs} < {secs_expected}");
        assert!(secs < secs_expected + 3.5);
    }
}
