//! Project data model. Plain serializable data; the UI clones it into the
//! audio engine after every edit (`Studio::commit`).

use serde::{Deserialize, Serialize};

/// Sixteenth-note steps per bar.
pub const STEPS_PER_BAR: u32 = 16;
/// Maximum pattern length in bars.
pub const MAX_PATTERN_BARS: u32 = 8;
/// Step storage per channel per pattern.
pub const MAX_STEPS: usize = (STEPS_PER_BAR * MAX_PATTERN_BARS) as usize;
/// Number of playlist tracks.
pub const PLAYLIST_TRACKS: usize = 12;
/// Number of bars in the playlist.
pub const PLAYLIST_BARS: u32 = 64;
/// Mixer tracks: index 0 is Master, 1.. are inserts.
pub const MIXER_TRACKS: usize = 11;
/// Effect slots per mixer track.
pub const FX_SLOTS: usize = 4;
/// Pitch a step-sequencer step triggers (C5 in this app's naming, MIDI 60).
pub const DEFAULT_PITCH: u8 = 60;
/// Piano roll pitch range.
pub const PITCH_MIN: u8 = 24;
pub const PITCH_MAX: u8 = 96;

// ---------------------------------------------------------------- instruments

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wave {
    Sine,
    Saw,
    Square,
    Triangle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Drums,
    Bass,
    Synth,
    Keys,
    Pads,
}

impl Category {
    pub const ALL: [Category; 5] = [
        Category::Drums,
        Category::Bass,
        Category::Synth,
        Category::Keys,
        Category::Pads,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Category::Drums => "Drums",
            Category::Bass => "Bass",
            Category::Synth => "Synths",
            Category::Keys => "Keys & Plucks",
            Category::Pads => "Pads",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Instrument {
    // drums (one-shot, pitch param tunes them)
    Kick,
    Kick808,
    Snare,
    Clap,
    ClosedHat,
    OpenHat,
    Crash,
    Tom,
    Rim,
    Cowbell,
    Shaker,
    // melodic
    /// Classic subtractive synth with selectable waveform.
    Synth(Wave),
    /// 7 detuned saws (detune param = spread).
    SuperSaw,
    /// Sub sine + filtered saw, mono-ish bass.
    Bass,
    /// Reese-style detuned saw bass.
    Reese,
    /// 2-operator FM electric-piano/bell.
    FmKeys,
    /// Karplus-Strong plucked string.
    Pluck,
    /// Additive drawbar organ.
    Organ,
    /// Square pulse with fast pitch blip, 8-bit style.
    Chip,
    /// Slow detuned saw/tri pad.
    Pad,
}

impl Instrument {
    pub const ALL: [Instrument; 23] = [
        Instrument::Kick,
        Instrument::Kick808,
        Instrument::Snare,
        Instrument::Clap,
        Instrument::ClosedHat,
        Instrument::OpenHat,
        Instrument::Crash,
        Instrument::Tom,
        Instrument::Rim,
        Instrument::Cowbell,
        Instrument::Shaker,
        Instrument::Bass,
        Instrument::Reese,
        Instrument::Synth(Wave::Saw),
        Instrument::Synth(Wave::Square),
        Instrument::Synth(Wave::Sine),
        Instrument::Synth(Wave::Triangle),
        Instrument::SuperSaw,
        Instrument::Chip,
        Instrument::FmKeys,
        Instrument::Pluck,
        Instrument::Organ,
        Instrument::Pad,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Instrument::Kick => "Kick",
            Instrument::Kick808 => "808",
            Instrument::Snare => "Snare",
            Instrument::Clap => "Clap",
            Instrument::ClosedHat => "Closed Hat",
            Instrument::OpenHat => "Open Hat",
            Instrument::Crash => "Crash",
            Instrument::Tom => "Tom",
            Instrument::Rim => "Rimshot",
            Instrument::Cowbell => "Cowbell",
            Instrument::Shaker => "Shaker",
            Instrument::Synth(Wave::Saw) => "Saw Lead",
            Instrument::Synth(Wave::Square) => "Square Lead",
            Instrument::Synth(Wave::Sine) => "Sine",
            Instrument::Synth(Wave::Triangle) => "Triangle",
            Instrument::SuperSaw => "SuperSaw",
            Instrument::Bass => "Sub Bass",
            Instrument::Reese => "Reese",
            Instrument::FmKeys => "FM Keys",
            Instrument::Pluck => "Pluck",
            Instrument::Organ => "Organ",
            Instrument::Chip => "Chip",
            Instrument::Pad => "Pad",
        }
    }

    /// Single glyph used as an icon in lists.
    pub fn icon(self) -> &'static str {
        match self.category() {
            Category::Drums => "◉",
            Category::Bass => "▼",
            Category::Synth => "∿",
            Category::Keys => "♪",
            Category::Pads => "≋",
        }
    }

    pub fn category(self) -> Category {
        match self {
            Instrument::Kick
            | Instrument::Kick808
            | Instrument::Snare
            | Instrument::Clap
            | Instrument::ClosedHat
            | Instrument::OpenHat
            | Instrument::Crash
            | Instrument::Tom
            | Instrument::Rim
            | Instrument::Cowbell
            | Instrument::Shaker => Category::Drums,
            Instrument::Bass | Instrument::Reese => Category::Bass,
            Instrument::Synth(_) | Instrument::SuperSaw | Instrument::Chip => Category::Synth,
            Instrument::FmKeys | Instrument::Pluck | Instrument::Organ => Category::Keys,
            Instrument::Pad => Category::Pads,
        }
    }

    pub fn is_drum(self) -> bool {
        self.category() == Category::Drums
    }

    /// Sensible starting parameters for this instrument.
    pub fn default_params(self) -> SynthParams {
        let base = SynthParams::default();
        match self {
            Instrument::Kick808 => SynthParams { decay: 0.6, ..base },
            Instrument::OpenHat | Instrument::Crash => SynthParams { decay: 0.6, ..base },
            i if i.is_drum() => base,
            Instrument::Bass => SynthParams {
                attack: 0.003,
                release: 0.08,
                cutoff: 0.35,
                env_amount: 0.3,
                ..base
            },
            Instrument::Reese => SynthParams {
                cutoff: 0.4,
                resonance: 0.2,
                detune: 0.5,
                release: 0.15,
                ..base
            },
            Instrument::SuperSaw => SynthParams {
                attack: 0.01,
                release: 0.35,
                cutoff: 0.75,
                detune: 0.5,
                ..base
            },
            Instrument::Pad => SynthParams {
                attack: 0.6,
                decay: 1.0,
                sustain: 0.8,
                release: 1.5,
                cutoff: 0.55,
                detune: 0.4,
                ..base
            },
            Instrument::Pluck => SynthParams {
                decay: 0.5,
                sustain: 0.0,
                release: 0.3,
                cutoff: 0.8,
                ..base
            },
            Instrument::FmKeys => SynthParams {
                decay: 0.8,
                sustain: 0.3,
                release: 0.4,
                detune: 0.35, // FM index
                ..base
            },
            Instrument::Organ => SynthParams {
                attack: 0.005,
                sustain: 1.0,
                release: 0.08,
                ..base
            },
            Instrument::Chip => SynthParams {
                attack: 0.001,
                decay: 0.15,
                sustain: 0.6,
                release: 0.05,
                cutoff: 1.0,
                ..base
            },
            _ => base,
        }
    }
}

/// Per-channel instrument parameters. All instruments read the same struct;
/// drums interpret `pitch` as tuning and `decay` as length multiplier.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SynthParams {
    /// Seconds.
    pub attack: f32,
    /// Seconds.
    pub decay: f32,
    /// 0..=1
    pub sustain: f32,
    /// Seconds.
    pub release: f32,
    /// Normalized 0..=1 (maps exponentially to ~30 Hz..18 kHz).
    pub cutoff: f32,
    /// 0..=1
    pub resonance: f32,
    /// Filter envelope amount 0..=1.
    pub env_amount: f32,
    /// Semitones -24..=24.
    pub pitch: f32,
    /// 0..=1: unison spread / FM index / drum tone, depending on instrument.
    pub detune: f32,
    /// 0..=1 pre-filter saturation.
    pub drive: f32,
}

impl Default for SynthParams {
    fn default() -> Self {
        Self {
            attack: 0.005,
            decay: 0.3,
            sustain: 0.7,
            release: 0.2,
            cutoff: 1.0,
            resonance: 0.1,
            env_amount: 0.0,
            pitch: 0.0,
            detune: 0.3,
            drive: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstParam {
    Attack,
    Decay,
    Sustain,
    Release,
    Cutoff,
    Resonance,
    EnvAmount,
    Pitch,
    Detune,
    Drive,
}

impl InstParam {
    pub fn label(self) -> &'static str {
        match self {
            InstParam::Attack => "Attack",
            InstParam::Decay => "Decay",
            InstParam::Sustain => "Sustain",
            InstParam::Release => "Release",
            InstParam::Cutoff => "Cutoff",
            InstParam::Resonance => "Reso",
            InstParam::EnvAmount => "Env Amt",
            InstParam::Pitch => "Pitch",
            InstParam::Detune => "Tone",
            InstParam::Drive => "Drive",
        }
    }

    pub fn range(self) -> (f32, f32) {
        match self {
            InstParam::Attack => (0.001, 2.0),
            InstParam::Decay => (0.01, 3.0),
            InstParam::Release => (0.01, 4.0),
            InstParam::Pitch => (-24.0, 24.0),
            _ => (0.0, 1.0),
        }
    }

    pub fn format(self, v: f32) -> String {
        match self {
            InstParam::Attack | InstParam::Decay | InstParam::Release => {
                if v < 1.0 {
                    format!("{:.0} ms", v * 1000.0)
                } else {
                    format!("{v:.2} s")
                }
            }
            InstParam::Cutoff => format!("{:.0} Hz", cutoff_hz(v)),
            InstParam::Pitch => format!("{v:+.0} st"),
            _ => format!("{:.0}%", v * 100.0),
        }
    }
}

/// Maps a normalized cutoff 0..=1 to Hz (exponential).
pub fn cutoff_hz(norm: f32) -> f32 {
    30.0 * (18_000.0f32 / 30.0).powf(norm.clamp(0.0, 1.0))
}

impl SynthParams {
    pub fn get(&self, p: InstParam) -> f32 {
        match p {
            InstParam::Attack => self.attack,
            InstParam::Decay => self.decay,
            InstParam::Sustain => self.sustain,
            InstParam::Release => self.release,
            InstParam::Cutoff => self.cutoff,
            InstParam::Resonance => self.resonance,
            InstParam::EnvAmount => self.env_amount,
            InstParam::Pitch => self.pitch,
            InstParam::Detune => self.detune,
            InstParam::Drive => self.drive,
        }
    }

    pub fn set(&mut self, p: InstParam, v: f32) {
        let (lo, hi) = p.range();
        let v = v.clamp(lo, hi);
        match p {
            InstParam::Attack => self.attack = v,
            InstParam::Decay => self.decay = v,
            InstParam::Sustain => self.sustain = v,
            InstParam::Release => self.release = v,
            InstParam::Cutoff => self.cutoff = v,
            InstParam::Resonance => self.resonance = v,
            InstParam::EnvAmount => self.env_amount = v,
            InstParam::Pitch => self.pitch = v.round(),
            InstParam::Detune => self.detune = v,
            InstParam::Drive => self.drive = v,
        }
    }
}

// ---------------------------------------------------------------- effects

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FxKind {
    Filter,
    Eq,
    Delay,
    Reverb,
    Distortion,
    Bitcrush,
    Chorus,
    Compressor,
}

impl FxKind {
    pub const ALL: [FxKind; 8] = [
        FxKind::Filter,
        FxKind::Eq,
        FxKind::Delay,
        FxKind::Reverb,
        FxKind::Distortion,
        FxKind::Bitcrush,
        FxKind::Chorus,
        FxKind::Compressor,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FxKind::Filter => "Filter",
            FxKind::Eq => "3-Band EQ",
            FxKind::Delay => "Delay",
            FxKind::Reverb => "Reverb",
            FxKind::Distortion => "Distortion",
            FxKind::Bitcrush => "Bitcrusher",
            FxKind::Chorus => "Chorus",
            FxKind::Compressor => "Compressor",
        }
    }

    /// Names of the 4 normalized params (0..=1). Empty string = unused.
    pub fn param_names(self) -> [&'static str; 4] {
        match self {
            FxKind::Filter => ["Cutoff", "Reso", "Type", ""],
            FxKind::Eq => ["Low", "Mid", "High", ""],
            FxKind::Delay => ["Time", "Feedback", "Tone", "Ping-pong"],
            FxKind::Reverb => ["Size", "Damping", "Width", "Pre-delay"],
            FxKind::Distortion => ["Drive", "Tone", "Output", ""],
            FxKind::Bitcrush => ["Bits", "Rate", "", ""],
            FxKind::Chorus => ["Rate", "Depth", "Feedback", ""],
            FxKind::Compressor => ["Threshold", "Ratio", "Attack", "Release"],
        }
    }

    pub fn default_params(self) -> [f32; 4] {
        match self {
            FxKind::Filter => [0.6, 0.2, 0.0, 0.0],
            FxKind::Eq => [0.5, 0.5, 0.5, 0.0],
            FxKind::Delay => [0.5, 0.4, 0.6, 0.0],
            FxKind::Reverb => [0.6, 0.4, 0.8, 0.1],
            FxKind::Distortion => [0.4, 0.6, 0.7, 0.0],
            FxKind::Bitcrush => [0.4, 0.3, 0.0, 0.0],
            FxKind::Chorus => [0.3, 0.5, 0.2, 0.0],
            FxKind::Compressor => [0.5, 0.4, 0.2, 0.4],
        }
    }

    pub fn default_mix(self) -> f32 {
        match self {
            FxKind::Delay => 0.3,
            FxKind::Reverb => 0.3,
            FxKind::Chorus => 0.5,
            _ => 1.0,
        }
    }

    /// Human readable value of param `i` at normalized value `v`.
    pub fn format_param(self, i: usize, v: f32) -> String {
        match (self, i) {
            (FxKind::Filter, 0) => format!("{:.0} Hz", cutoff_hz(v)),
            (FxKind::Filter, 2) => match fx_choice(v, 3) {
                0 => "Low-pass".into(),
                1 => "Band-pass".into(),
                _ => "High-pass".into(),
            },
            (FxKind::Eq, _) => format!("{:+.1} dB", (v - 0.5) * 24.0),
            (FxKind::Delay, 0) => DELAY_TIMES[fx_choice(v, DELAY_TIMES.len())].0.into(),
            (FxKind::Delay, 3) => if v > 0.5 { "On" } else { "Off" }.into(),
            (FxKind::Reverb, 3) => format!("{:.0} ms", v * 100.0),
            (FxKind::Bitcrush, 0) => format!("{} bit", bitcrush_bits(v)),
            (FxKind::Bitcrush, 1) => format!("÷{}", bitcrush_downsample(v)),
            (FxKind::Chorus, 0) => format!("{:.2} Hz", 0.05 + v * 4.0),
            (FxKind::Compressor, 0) => format!("{:.1} dB", -40.0 * v),
            (FxKind::Compressor, 1) => format!("{:.1}:1", 1.0 + v * 19.0),
            (FxKind::Compressor, 2) => format!("{:.1} ms", 0.1 + v * 50.0),
            (FxKind::Compressor, 3) => format!("{:.0} ms", 10.0 + v * 500.0),
            _ => format!("{:.0}%", v * 100.0),
        }
    }
}

/// Maps normalized 0..=1 to one of `n` choices.
pub fn fx_choice(v: f32, n: usize) -> usize {
    ((v.clamp(0.0, 1.0) * n as f32) as usize).min(n - 1)
}

/// Tempo-synced delay times: (label, length in sixteenth steps).
pub const DELAY_TIMES: [(&str, f32); 7] = [
    ("1/32", 0.5),
    ("1/16", 1.0),
    ("1/8T", 4.0 / 3.0),
    ("1/8", 2.0),
    ("1/8.", 3.0),
    ("1/4", 4.0),
    ("1/2", 8.0),
];

pub fn bitcrush_bits(v: f32) -> u32 {
    (16.0 - v.clamp(0.0, 1.0) * 14.0).round() as u32
}

pub fn bitcrush_downsample(v: f32) -> u32 {
    1 + (v.clamp(0.0, 1.0) * 31.0) as u32
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FxSlot {
    pub kind: FxKind,
    pub enabled: bool,
    /// Normalized params, meaning per `FxKind::param_names`.
    pub params: [f32; 4],
    /// Dry/wet 0..=1.
    pub mix: f32,
}

impl FxSlot {
    pub fn new(kind: FxKind) -> Self {
        Self {
            kind,
            enabled: true,
            params: kind.default_params(),
            mix: kind.default_mix(),
        }
    }
}

// ---------------------------------------------------------------- patterns

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Channel {
    pub name: String,
    pub instrument: Instrument,
    #[serde(default)]
    pub params: SynthParams,
    /// 0.0..=1.0
    pub volume: f32,
    /// -1.0 (left) ..= 1.0 (right)
    pub pan: f32,
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    /// Index into `Project::mixer`.
    pub mixer_track: usize,
    /// 0xRRGGBB
    pub color: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub on: bool,
    /// 0..=1
    pub velocity: f32,
}

impl Default for Step {
    fn default() -> Self {
        Step {
            on: false,
            velocity: 0.8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Start, in sixteenth steps from pattern start.
    pub start: u32,
    /// Length in sixteenth steps (>= 1).
    pub length: u32,
    /// MIDI pitch (60 = C5 in this app).
    pub pitch: u8,
    /// 0.0..=1.0
    pub velocity: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pattern {
    pub name: String,
    pub color: u32,
    /// Length in bars, 1..=MAX_PATTERN_BARS.
    pub bars: u32,
    /// `steps[channel][step]`, each inner vec has MAX_STEPS entries.
    pub steps: Vec<Vec<Step>>,
    /// `notes[channel]` piano-roll notes.
    pub notes: Vec<Vec<Note>>,
}

impl Pattern {
    pub fn new(name: impl Into<String>, color: u32, channels: usize) -> Self {
        Self {
            name: name.into(),
            color,
            bars: 1,
            steps: vec![vec![Step::default(); MAX_STEPS]; channels],
            notes: vec![Vec::new(); channels],
        }
    }

    pub fn length_steps(&self) -> u32 {
        self.bars * STEPS_PER_BAR
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clip {
    pub pattern: usize,
    pub track: usize,
    pub start_bar: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistTrack {
    pub name: String,
    pub muted: bool,
    pub color: u32,
}

impl Default for PlaylistTrack {
    fn default() -> Self {
        Self {
            name: "Track".into(),
            muted: false,
            color: 0x5b6670,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MixerTrack {
    pub name: String,
    /// 0.0..=1.25 (1.0 = unity)
    pub volume: f32,
    /// -1.0..=1.0
    pub pan: f32,
    pub muted: bool,
    /// Up to FX_SLOTS effects, processed top to bottom.
    pub fx: Vec<Option<FxSlot>>,
    pub color: u32,
}

impl Default for MixerTrack {
    fn default() -> Self {
        Self {
            name: "Insert".into(),
            volume: 1.0,
            pan: 0.0,
            muted: false,
            fx: vec![None; FX_SLOTS],
            color: 0x5b6670,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayMode {
    Pattern,
    Song,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub name: String,
    pub bpm: f32,
    /// 0..=1; delays every odd sixteenth by up to half a step.
    pub swing: f32,
    pub channels: Vec<Channel>,
    pub patterns: Vec<Pattern>,
    pub clips: Vec<Clip>,
    pub tracks: Vec<PlaylistTrack>,
    pub mixer: Vec<MixerTrack>,
}

impl Default for Project {
    fn default() -> Self {
        Self::empty()
    }
}

const PALETTE: [u32; 10] = [
    0xff8a3d, 0x4cc9f0, 0x72e0a0, 0xff5c7a, 0xb48cff, 0xffd166, 0x3d9bff, 0xf06bd2, 0x9be15d,
    0x63e6e2,
];

pub fn palette_color(i: usize) -> u32 {
    PALETTE[i % PALETTE.len()]
}

impl Project {
    /// A blank project: master + inserts, one empty pattern, no channels.
    pub fn empty() -> Self {
        let mut mixer = vec![MixerTrack {
            name: "Master".into(),
            volume: 0.8,
            color: 0xff8a3d,
            ..Default::default()
        }];
        for i in 1..MIXER_TRACKS {
            mixer.push(MixerTrack {
                name: format!("Insert {i}"),
                color: palette_color(i - 1),
                ..Default::default()
            });
        }
        let tracks = (0..PLAYLIST_TRACKS)
            .map(|i| PlaylistTrack {
                name: format!("Track {}", i + 1),
                ..Default::default()
            })
            .collect();
        Project {
            name: "Untitled".into(),
            bpm: 128.0,
            swing: 0.0,
            channels: Vec::new(),
            patterns: vec![Pattern::new("Pattern 1", palette_color(0), 0)],
            clips: Vec::new(),
            tracks,
            mixer,
        }
    }

    pub fn add_channel(&mut self, name: impl Into<String>, instrument: Instrument) -> usize {
        let idx = self.channels.len();
        let mixer_track = (idx % (MIXER_TRACKS - 1)) + 1;
        self.channels.push(Channel {
            name: name.into(),
            instrument,
            params: instrument.default_params(),
            volume: 0.8,
            pan: 0.0,
            muted: false,
            solo: false,
            mixer_track,
            color: palette_color(idx),
        });
        for p in &mut self.patterns {
            p.steps.push(vec![Step::default(); MAX_STEPS]);
            p.notes.push(Vec::new());
        }
        idx
    }

    pub fn remove_channel(&mut self, idx: usize) {
        if idx >= self.channels.len() {
            return;
        }
        self.channels.remove(idx);
        for p in &mut self.patterns {
            p.steps.remove(idx);
            p.notes.remove(idx);
        }
    }

    /// Duplicates a channel (settings + its steps/notes in every pattern) right after it.
    pub fn clone_channel(&mut self, idx: usize) -> Option<usize> {
        let mut ch = self.channels.get(idx)?.clone();
        ch.name = format!("{} 2", ch.name);
        ch.color = palette_color(self.channels.len());
        self.channels.insert(idx + 1, ch);
        for p in &mut self.patterns {
            let s = p.steps[idx].clone();
            let n = p.notes[idx].clone();
            p.steps.insert(idx + 1, s);
            p.notes.insert(idx + 1, n);
        }
        Some(idx + 1)
    }

    /// Moves channel `idx` up (-1) or down (+1). Returns its new index.
    pub fn move_channel(&mut self, idx: usize, delta: i32) -> usize {
        let to = idx as i32 + delta;
        if idx >= self.channels.len() || to < 0 || to as usize >= self.channels.len() {
            return idx;
        }
        let to = to as usize;
        self.channels.swap(idx, to);
        for p in &mut self.patterns {
            p.steps.swap(idx, to);
            p.notes.swap(idx, to);
        }
        to
    }

    pub fn add_pattern(&mut self) -> usize {
        let idx = self.patterns.len();
        self.patterns.push(Pattern::new(
            format!("Pattern {}", idx + 1),
            palette_color(idx),
            self.channels.len(),
        ));
        idx
    }

    pub fn clone_pattern(&mut self, idx: usize) -> Option<usize> {
        let mut p = self.patterns.get(idx)?.clone();
        p.name = format!("{} (copy)", p.name);
        p.color = palette_color(self.patterns.len());
        self.patterns.push(p);
        Some(self.patterns.len() - 1)
    }

    /// Removes a pattern and every clip using it. Keeps at least one pattern.
    pub fn remove_pattern(&mut self, idx: usize) {
        if self.patterns.len() <= 1 || idx >= self.patterns.len() {
            return;
        }
        self.patterns.remove(idx);
        self.clips.retain(|c| c.pattern != idx);
        for c in &mut self.clips {
            if c.pattern > idx {
                c.pattern -= 1;
            }
        }
    }

    /// Song length in bars (end of the last clip), at least 1.
    pub fn song_bars(&self) -> u32 {
        self.clips
            .iter()
            .map(|c| c.start_bar + self.patterns.get(c.pattern).map_or(1, |p| p.bars))
            .max()
            .unwrap_or(1)
            .max(1)
    }

    /// True if any channel is soloed.
    pub fn any_solo(&self) -> bool {
        self.channels.iter().any(|c| c.solo)
    }

    /// A demo project so the app makes sound on first launch.
    pub fn demo() -> Self {
        let mut p = Project::empty();
        p.name = "Demo".into();
        p.bpm = 124.0;
        p.swing = 0.15;
        let kick = p.add_channel("Kick", Instrument::Kick);
        let clap = p.add_channel("Clap", Instrument::Clap);
        let hat = p.add_channel("Closed Hat", Instrument::ClosedHat);
        let ohat = p.add_channel("Open Hat", Instrument::OpenHat);
        let bass = p.add_channel("Sub Bass", Instrument::Bass);
        let lead = p.add_channel("SuperSaw", Instrument::SuperSaw);
        let keys = p.add_channel("FM Keys", Instrument::FmKeys);
        p.channels[hat].volume = 0.55;
        p.channels[ohat].volume = 0.45;
        p.channels[lead].volume = 0.5;

        // effects: reverb on the lead insert, delay on keys, comp on master
        p.mixer[p.channels[lead].mixer_track].fx[0] = Some(FxSlot::new(FxKind::Reverb));
        p.mixer[p.channels[keys].mixer_track].fx[0] = Some(FxSlot::new(FxKind::Delay));
        p.mixer[0].fx[0] = Some(FxSlot::new(FxKind::Compressor));

        // Pattern 1: drums
        {
            let pat = &mut p.patterns[0];
            pat.name = "Drums".into();
            for s in [0, 4, 8, 12] {
                pat.steps[kick][s].on = true;
            }
            for s in [4, 12] {
                pat.steps[clap][s].on = true;
            }
            for s in 0..16 {
                if s % 2 == 1 {
                    pat.steps[hat][s] = Step {
                        on: true,
                        velocity: if s % 4 == 3 { 0.5 } else { 0.8 },
                    };
                }
            }
            pat.steps[ohat][14].on = true;
        }

        // Pattern 2: bass + chords
        let p2 = p.add_pattern();
        {
            let pat = &mut p.patterns[p2];
            pat.name = "Bass & Keys".into();
            pat.bars = 2;
            let roots = [45u8, 45, 41, 43]; // A A F G
            for (i, r) in roots.iter().enumerate() {
                for off in [0u32, 3, 6] {
                    pat.notes[bass].push(Note {
                        start: i as u32 * 8 + off,
                        length: 2,
                        pitch: *r,
                        velocity: 0.9,
                    });
                }
                for (k, iv) in [12u8, 15, 19].iter().enumerate() {
                    pat.notes[keys].push(Note {
                        start: i as u32 * 8,
                        length: 6,
                        pitch: r + iv + if k == 1 && *r != 45 { 1 } else { 0 },
                        velocity: 0.7,
                    });
                }
            }
        }

        // Pattern 3: lead
        let p3 = p.add_pattern();
        {
            let pat = &mut p.patterns[p3];
            pat.name = "Lead".into();
            pat.bars = 2;
            let melody = [
                (0, 69, 3),
                (3, 72, 3),
                (6, 76, 2),
                (8, 74, 4),
                (12, 72, 4),
                (16, 69, 3),
                (19, 72, 3),
                (22, 74, 2),
                (24, 71, 8),
            ];
            for (start, pitch, len) in melody {
                pat.notes[lead].push(Note {
                    start,
                    length: len,
                    pitch,
                    velocity: 0.8,
                });
            }
        }

        p.tracks[0].name = "Drums".into();
        p.tracks[1].name = "Bass & Keys".into();
        p.tracks[2].name = "Lead".into();
        for bar in 0..16 {
            p.clips.push(Clip {
                pattern: 0,
                track: 0,
                start_bar: bar,
            });
        }
        for bar in (4..16).step_by(2) {
            p.clips.push(Clip {
                pattern: p2,
                track: 1,
                start_bar: bar,
            });
        }
        for bar in (8..16).step_by(2) {
            p.clips.push(Clip {
                pattern: p3,
                track: 2,
                start_bar: bar,
            });
        }
        p
    }
}
