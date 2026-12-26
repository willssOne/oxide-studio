//! Mixer insert effects.
//!
//! Each mixer slot owns one `FxProcessor`, created off the audio thread. The engine calls
//! `process` on blocks of up to 128 frames, in place, in slot order. All buffers are allocated
//! in `new`; `process` and `reset` never allocate.
//!
//! Dry/wet: every effect blends `slot.mix` between the dry input (saved per block) and its wet
//! output. Continuous params are smoothed once per block so knob turns don't zipper; discrete
//! params (choices, switches, step counts) are read raw from the slot so they switch cleanly.

use crate::audio::dsp::{
    DelayLine, OnePole, Smoothed, Svf, db_to_gain, gain_to_db, sine, soft_clip,
};
use crate::project::{
    DELAY_TIMES, FxKind, FxSlot, bitcrush_bits, bitcrush_downsample, cutoff_hz, fx_choice,
};

/// Largest chunk handled at once; `process` splits longer inputs into chunks of this size.
const MAX_BLOCK: usize = 128;
/// Smoothing time constant for continuous params (knob moves).
const PARAM_SMOOTH_SECS: f32 = 0.02;
/// Smoothing time constant for the dry/wet mix.
const MIX_SMOOTH_SECS: f32 = 0.01;
/// Slew time for delay-length changes (tempo or time-division changes).
const DELAY_SLEW_SECS: f32 = 0.08;
/// Longest delay line, in seconds.
const MAX_DELAY_SECS: f32 = 4.0;
/// Recursive state below this is flushed to zero, keeping it out of the (slow) denormal range.
const FLUSH: f32 = 1e-20;
/// Tiny DC offset fed into IIR filters so their state settles near 1e-18 instead of decaying
/// into denormals during silence.
const DC: f32 = 1e-18;

const REVERB_INPUT_GAIN: f32 = 0.015;
/// Freeverb tunings (samples at 44.1 kHz).
const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];
/// Right-channel tunings are offset by this many samples (at 44.1 kHz) for stereo width.
const STEREO_SPREAD: usize = 23;

/// Asymmetry of the distortion clipper; makes the two halves clip differently (even harmonics).
const DIST_BIAS: f32 = 0.12;

const CHORUS_BASE_MS: f32 = 12.0;
const CHORUS_DEPTH_MS: f32 = 8.0;
const CHORUS_MAX_MS: f32 = 30.0;

/// Soft-knee width of the compressor (dB).
const COMP_KNEE_DB: f32 = 6.0;

/// Flushes tiny values to zero.
#[inline]
fn flush(x: f32) -> f32 {
    if x.abs() < FLUSH { 0.0 } else { x }
}

/// Per-block (or per-sample) smoothing coefficient for a time constant `secs`.
#[inline]
fn smooth_coef(secs: f32, frames: f32, sr: f32) -> f32 {
    1.0 - (-frames / (secs * sr)).exp()
}

/// Guards tempo-synced maths against zero, negative or NaN tempo.
fn safe_bpm(bpm: f32) -> f32 {
    if bpm.is_finite() && bpm >= 1.0 {
        bpm
    } else {
        120.0
    }
}

/// One-pole low-pass whose state is flushed, returning the filtered value.
#[inline]
fn lowpass_flushed(lp: &mut OnePole, x: f32) -> f32 {
    let y = flush(lp.process(x));
    lp.z = y;
    y
}

/// Smooths the four normalized params once per block. Only continuous entries should be used
/// from the result; discrete entries must come from the raw slot params.
#[derive(Clone, Copy, Debug, Default)]
struct ParamSmoother {
    v: [Smoothed; 4],
    primed: bool,
}

impl ParamSmoother {
    fn next(&mut self, target: [f32; 4], frames: usize, sr: f32) -> [f32; 4] {
        if self.primed {
            let c = smooth_coef(PARAM_SMOOTH_SECS, frames as f32, sr);
            for (s, t) in self.v.iter_mut().zip(target) {
                s.next(t, c);
            }
        } else {
            // First block after creation: snap instead of sweeping in from zero.
            for (s, t) in self.v.iter_mut().zip(target) {
                s.value = t;
            }
            self.primed = true;
        }
        self.v.map(|s| s.value)
    }
}

// ---------------------------------------------------------------- biquad EQ

/// Normalized biquad coefficients (a0 divided out). Unity by default.
#[derive(Clone, Copy, Debug)]
struct Coeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for Coeffs {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }
}

/// Shared RBJ setup: amplitude `A`, and cos/sin of the normalized centre frequency.
fn rbj(f0: f32, gain_db: f32, sr: f32) -> (f64, f64, f64) {
    let a = 10f64.powf(f64::from(gain_db) / 40.0);
    let w0 = std::f64::consts::TAU * f64::from(f0) / f64::from(sr);
    let (sin, cos) = w0.sin_cos();
    (a, cos, sin)
}

impl Coeffs {
    fn normalized(b: [f64; 3], a: [f64; 3]) -> Self {
        let a0 = a[0];
        Self {
            b0: (b[0] / a0) as f32,
            b1: (b[1] / a0) as f32,
            b2: (b[2] / a0) as f32,
            a1: (a[1] / a0) as f32,
            a2: (a[2] / a0) as f32,
        }
    }

    /// RBJ peaking EQ (Audio EQ Cookbook).
    fn peaking(f0: f32, q: f32, gain_db: f32, sr: f32) -> Self {
        let (a, cos, sin) = rbj(f0, gain_db, sr);
        let alpha = sin / (2.0 * f64::from(q));
        Self::normalized(
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        )
    }

    /// RBJ low shelf with shelf slope S = 1.
    fn low_shelf(f0: f32, gain_db: f32, sr: f32) -> Self {
        let (a, cos, sin) = rbj(f0, gain_db, sr);
        let sa = 2.0 * a.sqrt() * sin * std::f64::consts::FRAC_1_SQRT_2;
        Self::normalized(
            [
                a * ((a + 1.0) - (a - 1.0) * cos + sa),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - sa),
            ],
            [
                (a + 1.0) + (a - 1.0) * cos + sa,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - sa,
            ],
        )
    }

    /// RBJ high shelf with shelf slope S = 1.
    fn high_shelf(f0: f32, gain_db: f32, sr: f32) -> Self {
        let (a, cos, sin) = rbj(f0, gain_db, sr);
        let sa = 2.0 * a.sqrt() * sin * std::f64::consts::FRAC_1_SQRT_2;
        Self::normalized(
            [
                a * ((a + 1.0) + (a - 1.0) * cos + sa),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - sa),
            ],
            [
                (a + 1.0) - (a - 1.0) * cos + sa,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - sa,
            ],
        )
    }
}

/// Direct-form-II transposed biquad, one per band per channel.
#[derive(Clone, Copy, Debug, Default)]
struct Biquad {
    c: Coeffs,
    z1: f32,
    z2: f32,
}

impl Biquad {
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let c = self.c;
        let y = c.b0 * x + self.z1;
        self.z1 = flush(c.b1 * x - c.a1 * y + self.z2);
        self.z2 = flush(c.b2 * x - c.a2 * y);
        y
    }
}

// ---------------------------------------------------------------- effect states

struct FilterFx {
    sr: f32,
    smooth: ParamSmoother,
    /// Stereo pair of state-variable filters.
    svf: [Svf; 2],
}

impl FilterFx {
    fn new(sr: f32) -> Self {
        Self {
            sr,
            smooth: ParamSmoother::default(),
            svf: [Svf::default(); 2],
        }
    }

    fn process(&mut self, raw: &[f32; 4], l: &mut [f32], r: &mut [f32]) {
        let p = self.smooth.next(*raw, l.len(), self.sr);
        // Type is a choice: read raw so it switches instantly.
        let mode = fx_choice(raw[2], 3);
        let fc = cutoff_hz(p[0]);
        // Keep resonance short of self-oscillation.
        let reso = p[1].clamp(0.0, 1.0) * 0.95;
        for s in self.svf.iter_mut() {
            s.set(fc, reso, self.sr);
        }
        for (ch, buf) in [l, r].into_iter().enumerate() {
            let svf = &mut self.svf[ch];
            for x in buf.iter_mut() {
                let o = svf.process(*x + DC);
                *x = match mode {
                    0 => o.low,
                    1 => o.band,
                    _ => o.high,
                };
            }
        }
    }

    fn reset(&mut self) {
        for s in self.svf.iter_mut() {
            s.reset();
        }
    }
}

struct EqFx {
    sr: f32,
    smooth: ParamSmoother,
    /// `bands[b][ch]`: band `b` (low shelf, mid peak, high shelf) on channel `ch`.
    bands: [[Biquad; 2]; 3],
    /// Gain (dB) the current band coefficients were computed for.
    applied_db: [f32; 3],
}

impl EqFx {
    fn new(sr: f32) -> Self {
        Self {
            sr,
            smooth: ParamSmoother::default(),
            bands: Default::default(),
            applied_db: [0.0; 3],
        }
    }

    fn process(&mut self, raw: &[f32; 4], l: &mut [f32], r: &mut [f32]) {
        let p = self.smooth.next(*raw, l.len(), self.sr);
        for b in 0..3 {
            // Coefficients are only recomputed when the gain actually moved.
            let db = (p[b].clamp(0.0, 1.0) - 0.5) * 24.0;
            if (db - self.applied_db[b]).abs() < 1e-4 {
                continue;
            }
            self.applied_db[b] = db;
            let c = match b {
                0 => Coeffs::low_shelf(200.0, db, self.sr),
                1 => Coeffs::peaking(1000.0, 0.8, db, self.sr),
                _ => Coeffs::high_shelf(5000.0, db, self.sr),
            };
            for ch in self.bands[b].iter_mut() {
                ch.c = c;
            }
        }
        for (ch, buf) in [l, r].into_iter().enumerate() {
            for x in buf.iter_mut() {
                let mut y = *x + DC;
                for band in self.bands.iter_mut() {
                    y = band[ch].process(y);
                }
                *x = y;
            }
        }
    }

    fn reset(&mut self) {
        for band in self.bands.iter_mut() {
            for ch in band.iter_mut() {
                ch.z1 = 0.0;
                ch.z2 = 0.0;
            }
        }
    }
}

struct DelayFx {
    sr: f32,
    smooth: ParamSmoother,
    lines: [DelayLine; 2],
    /// Feedback-path tone filters.
    tone: [OnePole; 2],
    /// Current delay length in samples; slews toward the tempo-synced target.
    length: Smoothed,
    length_primed: bool,
    /// Per-sample slew coefficient for `length`.
    slew: f32,
}

impl DelayFx {
    fn new(sr: f32) -> Self {
        let max = (MAX_DELAY_SECS * sr) as usize + 2;
        Self {
            sr,
            smooth: ParamSmoother::default(),
            lines: [DelayLine::new(max), DelayLine::new(max)],
            tone: [OnePole::default(); 2],
            length: Smoothed::default(),
            length_primed: false,
            slew: smooth_coef(DELAY_SLEW_SECS, 1.0, sr),
        }
    }

    fn process(&mut self, raw: &[f32; 4], bpm: f32, l: &mut [f32], r: &mut [f32]) {
        let sr = self.sr;
        let p = self.smooth.next(*raw, l.len(), sr);

        // Time is a choice (read raw); the per-sample slew glides between lengths.
        let steps = DELAY_TIMES[fx_choice(raw[0], DELAY_TIMES.len())].1;
        let max_len = MAX_DELAY_SECS * sr - 2.0;
        let target = (steps * 60.0 / safe_bpm(bpm) / 4.0 * sr).clamp(1.0, max_len);
        if !self.length_primed {
            self.length.value = target;
            self.length_primed = true;
        }

        let feedback = p[1].clamp(0.0, 0.95);
        // Tone: low-pass in the feedback path, 800 Hz (dark) .. 16 kHz (bright).
        let tone_hz = 800.0 * 20f32.powf(p[2].clamp(0.0, 1.0));
        for t in self.tone.iter_mut() {
            t.set(tone_hz, sr);
        }
        let ping_pong = raw[3] > 0.5;

        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*xl, *xr);
            let d = self.length.next(target, self.slew);
            let tap_l = self.lines[0].read(d);
            let tap_r = self.lines[1].read(d);
            let fb_l = lowpass_flushed(&mut self.tone[0], tap_l);
            let fb_r = lowpass_flushed(&mut self.tone[1], tap_r);
            // Ping-pong: each channel's feedback re-enters on the opposite side.
            let (back_l, back_r) = if ping_pong {
                (fb_r, fb_l)
            } else {
                (fb_l, fb_r)
            };
            self.lines[0].write(in_l + flush(feedback * back_l));
            self.lines[1].write(in_r + flush(feedback * back_r));
            *xl = tap_l;
            *xr = tap_r;
        }
    }

    fn reset(&mut self) {
        for line in self.lines.iter_mut() {
            line.clear();
        }
        for t in self.tone.iter_mut() {
            t.z = 0.0;
        }
    }
}

/// Feedback comb with one-pole damping in the loop (Freeverb style).
struct Comb {
    line: DelayLine,
    delay: f32,
    store: f32,
}

/// Schroeder allpass (Freeverb style).
struct Allpass {
    line: DelayLine,
    delay: f32,
}

/// One channel's tank: parallel combs feeding series allpasses.
struct Tank {
    combs: Vec<Comb>,
    allpasses: Vec<Allpass>,
}

fn scale_to_rate(samples_at_44k: usize, sr: f32) -> usize {
    (samples_at_44k as f32 * sr / 44_100.0).round() as usize
}

impl Tank {
    fn new(sr: f32, spread: usize) -> Self {
        let combs: Vec<Comb> = COMB_TUNING
            .iter()
            .map(|&n| {
                let d = scale_to_rate(n + spread, sr).max(1);
                Comb {
                    line: DelayLine::new(d + 1),
                    delay: d as f32,
                    store: 0.0,
                }
            })
            .collect();
        let allpasses: Vec<Allpass> = ALLPASS_TUNING
            .iter()
            .map(|&n| {
                let d = scale_to_rate(n + spread, sr).max(1);
                Allpass {
                    line: DelayLine::new(d + 1),
                    delay: d as f32,
                }
            })
            .collect();
        Self { combs, allpasses }
    }

    /// One sample through the tank. `feedback` sets the room size, `damp` the high-frequency decay.
    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let mut sum = 0.0;
        for c in self.combs.iter_mut() {
            let out = c.line.read(c.delay);
            c.store = flush(out * (1.0 - damp) + c.store * damp);
            c.line.write(input + c.store * feedback);
            sum += out;
        }
        let mut x = sum;
        for a in self.allpasses.iter_mut() {
            let bo = a.line.read(a.delay);
            a.line.write(flush(x + bo * 0.5));
            x = bo - x;
        }
        x
    }

    fn reset(&mut self) {
        for c in self.combs.iter_mut() {
            c.line.clear();
            c.store = 0.0;
        }
        for a in self.allpasses.iter_mut() {
            a.line.clear();
        }
    }
}

struct ReverbFx {
    sr: f32,
    smooth: ParamSmoother,
    pre: DelayLine,
    tanks: [Tank; 2],
}

impl ReverbFx {
    fn new(sr: f32) -> Self {
        Self {
            sr,
            smooth: ParamSmoother::default(),
            pre: DelayLine::new((0.1 * sr) as usize + 2),
            tanks: [Tank::new(sr, 0), Tank::new(sr, STEREO_SPREAD)],
        }
    }

    fn process(&mut self, raw: &[f32; 4], l: &mut [f32], r: &mut [f32]) {
        let p = self.smooth.next(*raw, l.len(), self.sr);
        // Freeverb mapping: room size 0.7..0.98 feedback, damping up to 0.4 in the comb loop.
        let feedback = 0.7 + 0.28 * p[0].clamp(0.0, 1.0);
        let damp = 0.4 * p[1].clamp(0.0, 1.0);
        let width = p[2].clamp(0.0, 1.0);
        let wet1 = 0.5 + width * 0.5;
        let wet2 = (1.0 - width) * 0.5;
        let pre_delay = p[3].clamp(0.0, 1.0) * 0.1 * self.sr;

        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let input = (*xl + *xr) * REVERB_INPUT_GAIN;
            let delayed = self.pre.read(pre_delay);
            self.pre.write(input);
            let wl = self.tanks[0].process(delayed, feedback, damp);
            let wr = self.tanks[1].process(delayed, feedback, damp);
            *xl = wl * wet1 + wr * wet2;
            *xr = wr * wet1 + wl * wet2;
        }
    }

    fn reset(&mut self) {
        self.pre.clear();
        for t in self.tanks.iter_mut() {
            t.reset();
        }
    }
}

/// Asymmetric soft clip. The bias makes the halves clip differently; the subtraction keeps
/// silence at silence.
#[inline]
fn shape(x: f32, drive: f32) -> f32 {
    soft_clip(x * drive + DIST_BIAS) - soft_clip(DIST_BIAS)
}

struct DistFx {
    sr: f32,
    smooth: ParamSmoother,
    /// Previous input per channel, for the 2x oversampling midpoint.
    prev: [f32; 2],
    /// DC blockers (20 Hz high-pass) after the clipper.
    dc: [OnePole; 2],
    /// Post-distortion tone low-pass.
    tone: [OnePole; 2],
}

impl DistFx {
    fn new(sr: f32) -> Self {
        let mut dc = [OnePole::default(); 2];
        for d in dc.iter_mut() {
            d.set(20.0, sr);
        }
        Self {
            sr,
            smooth: ParamSmoother::default(),
            prev: [0.0; 2],
            dc,
            tone: [OnePole::default(); 2],
        }
    }

    fn process(&mut self, raw: &[f32; 4], l: &mut [f32], r: &mut [f32]) {
        let p = self.smooth.next(*raw, l.len(), self.sr);
        let drive = 40f32.powf(p[0].clamp(0.0, 1.0));
        let tone_hz = 1000.0 * 16f32.powf(p[1].clamp(0.0, 1.0));
        let out_gain = p[2].clamp(0.0, 1.0) * 1.4;
        for t in self.tone.iter_mut() {
            t.set(tone_hz, self.sr);
        }

        for (ch, buf) in [l, r].into_iter().enumerate() {
            for x in buf.iter_mut() {
                let cur = *x;
                // 2x oversampling: clip at the midpoint and at the sample, then average.
                let mid = 0.5 * (self.prev[ch] + cur);
                let y = 0.5 * (shape(mid, drive) + shape(cur, drive));
                self.prev[ch] = cur;
                // High-pass the clipper's DC offset away.
                let ac = y - lowpass_flushed(&mut self.dc[ch], y);
                let toned = lowpass_flushed(&mut self.tone[ch], ac);
                *x = toned * out_gain;
            }
        }
    }

    fn reset(&mut self) {
        self.prev = [0.0; 2];
        for f in self.dc.iter_mut().chain(self.tone.iter_mut()) {
            f.z = 0.0;
        }
    }
}

/// Sample-and-hold bit reducer. Both params are discrete, so they are read raw.
#[derive(Default)]
struct BitcrushFx {
    held: [f32; 2],
    /// Frames since the last latch.
    phase: u32,
}

#[inline]
fn quantize(x: f32, steps: f32) -> f32 {
    (x * steps).round() / steps
}

impl BitcrushFx {
    fn process(&mut self, raw: &[f32; 4], l: &mut [f32], r: &mut [f32]) {
        let bits = bitcrush_bits(raw[0]).clamp(2, 16);
        let steps = (1u32 << (bits - 1)) as f32;
        let every = bitcrush_downsample(raw[1]).clamp(1, 64);
        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            if self.phase == 0 {
                self.held = [quantize(*xl, steps), quantize(*xr, steps)];
            }
            self.phase += 1;
            if self.phase >= every {
                self.phase = 0;
            }
            *xl = self.held[0];
            *xr = self.held[1];
        }
    }

    fn reset(&mut self) {
        self.held = [0.0; 2];
        self.phase = 0;
    }
}

struct ChorusFx {
    sr: f32,
    smooth: ParamSmoother,
    lines: [DelayLine; 2],
    /// LFO phase in cycles; the right channel runs a quarter cycle ahead.
    phase: f32,
}

impl ChorusFx {
    fn new(sr: f32) -> Self {
        let max = (CHORUS_MAX_MS * 0.001 * sr) as usize + 2;
        Self {
            sr,
            smooth: ParamSmoother::default(),
            lines: [DelayLine::new(max), DelayLine::new(max)],
            phase: 0.0,
        }
    }

    fn process(&mut self, raw: &[f32; 4], l: &mut [f32], r: &mut [f32]) {
        let p = self.smooth.next(*raw, l.len(), self.sr);
        let sr = self.sr;
        let rate = 0.05 + 4.0 * p[0].clamp(0.0, 1.0);
        let inc = rate / sr;
        let base = CHORUS_BASE_MS * 0.001 * sr;
        let depth = p[1].clamp(0.0, 1.0) * CHORUS_DEPTH_MS * 0.001 * sr;
        let feedback = 0.6 * p[2].clamp(0.0, 1.0);

        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let dl = base + depth * sine(self.phase);
            let dr = base + depth * sine(self.phase + 0.25);
            let (in_l, in_r) = (*xl, *xr);
            let tap_l = self.lines[0].read(dl);
            let tap_r = self.lines[1].read(dr);
            self.lines[0].write(in_l + flush(feedback * tap_l));
            self.lines[1].write(in_r + flush(feedback * tap_r));
            *xl = tap_l;
            *xr = tap_r;
            self.phase = (self.phase + inc).fract();
        }
    }

    fn reset(&mut self) {
        for line in self.lines.iter_mut() {
            line.clear();
        }
    }
}

/// Feed-forward, stereo-linked peak compressor with a soft knee.
struct CompFx {
    sr: f32,
    smooth: ParamSmoother,
    /// Smoothed detector level (dB).
    env_db: f32,
    /// Gain reduction (dB, <= 0) at the last frame. Excludes makeup gain.
    gr_db: f32,
}

impl CompFx {
    fn new(sr: f32) -> Self {
        Self {
            sr,
            smooth: ParamSmoother::default(),
            env_db: -120.0,
            gr_db: 0.0,
        }
    }

    fn process(&mut self, raw: &[f32; 4], l: &mut [f32], r: &mut [f32]) {
        let p = self.smooth.next(*raw, l.len(), self.sr);
        let sr = self.sr;
        let threshold = -40.0 * p[0].clamp(0.0, 1.0);
        let ratio = 1.0 + 19.0 * p[1].clamp(0.0, 1.0);
        let attack = (-1.0 / ((0.1 + 50.0 * p[2].clamp(0.0, 1.0)) * 0.001 * sr)).exp();
        let release = (-1.0 / ((10.0 + 500.0 * p[3].clamp(0.0, 1.0)) * 0.001 * sr)).exp();
        // Gain-reduction slope above threshold (<= 0 dB per dB).
        let slope = 1.0 / ratio - 1.0;
        // Makeup: half of what a signal at the threshold would lose.
        let makeup = -(threshold * (1.0 - 1.0 / ratio)) * 0.5;

        for (xl, xr) in l.iter_mut().zip(r.iter_mut()) {
            let peak = xl.abs().max(xr.abs());
            let level = gain_to_db(peak);
            let coef = if level > self.env_db { attack } else { release };
            self.env_db = level + (self.env_db - level) * coef;

            let over = self.env_db - threshold;
            let gr = if 2.0 * over < -COMP_KNEE_DB {
                0.0
            } else if 2.0 * over > COMP_KNEE_DB {
                slope * over
            } else {
                let t = over + COMP_KNEE_DB * 0.5;
                slope * t * t / (2.0 * COMP_KNEE_DB)
            };
            self.gr_db = gr;

            let g = db_to_gain(gr + makeup);
            *xl *= g;
            *xr *= g;
        }
    }

    fn reset(&mut self) {
        self.env_db = -120.0;
        self.gr_db = 0.0;
    }
}

enum State {
    Filter(FilterFx),
    Eq(EqFx),
    Delay(DelayFx),
    Reverb(ReverbFx),
    Distortion(DistFx),
    Bitcrush(BitcrushFx),
    Chorus(ChorusFx),
    Compressor(CompFx),
}

/// DSP state for one effect slot. Created (and its buffers allocated) off the audio thread.
pub struct FxProcessor {
    kind: FxKind,
    state: State,
    mix: Smoothed,
    mix_primed: bool,
    mix_coef: f32,
    dry_l: [f32; MAX_BLOCK],
    dry_r: [f32; MAX_BLOCK],
}

impl FxProcessor {
    pub fn new(kind: FxKind, sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        let state = match kind {
            FxKind::Filter => State::Filter(FilterFx::new(sr)),
            FxKind::Eq => State::Eq(EqFx::new(sr)),
            FxKind::Delay => State::Delay(DelayFx::new(sr)),
            FxKind::Reverb => State::Reverb(ReverbFx::new(sr)),
            FxKind::Distortion => State::Distortion(DistFx::new(sr)),
            FxKind::Bitcrush => State::Bitcrush(BitcrushFx::default()),
            FxKind::Chorus => State::Chorus(ChorusFx::new(sr)),
            FxKind::Compressor => State::Compressor(CompFx::new(sr)),
        };
        Self {
            kind,
            state,
            mix: Smoothed::default(),
            mix_primed: false,
            mix_coef: smooth_coef(MIX_SMOOTH_SECS, 1.0, sr),
            dry_l: [0.0; MAX_BLOCK],
            dry_r: [0.0; MAX_BLOCK],
        }
    }

    pub fn kind(&self) -> FxKind {
        self.kind
    }

    /// Processes a stereo block in place. `slot.params` are normalized 0..=1 (see
    /// `FxKind::param_names`); `slot.mix` is dry/wet. `bpm` is for tempo-synced effects.
    /// Must not allocate.
    pub fn process(&mut self, slot: &FxSlot, bpm: f32, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        let mut start = 0;
        while start < frames {
            let end = (start + MAX_BLOCK).min(frames);
            self.process_block(slot, bpm, &mut left[start..end], &mut right[start..end]);
            start = end;
        }
    }

    fn process_block(&mut self, slot: &FxSlot, bpm: f32, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        self.dry_l[..n].copy_from_slice(l);
        self.dry_r[..n].copy_from_slice(r);

        let raw = &slot.params;
        match &mut self.state {
            State::Filter(s) => s.process(raw, l, r),
            State::Eq(s) => s.process(raw, l, r),
            State::Delay(s) => s.process(raw, bpm, l, r),
            State::Reverb(s) => s.process(raw, l, r),
            State::Distortion(s) => s.process(raw, l, r),
            State::Bitcrush(s) => s.process(raw, l, r),
            State::Chorus(s) => s.process(raw, l, r),
            State::Compressor(s) => s.process(raw, l, r),
        }

        // Dry/wet blend: out = dry * (1 - mix) + wet * mix, with the mix smoothed per sample.
        let target = slot.mix.clamp(0.0, 1.0);
        if !self.mix_primed {
            self.mix.value = target;
            self.mix_primed = true;
        }
        for (i, (xl, xr)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
            let m = self.mix.next(target, self.mix_coef);
            *xl = self.dry_l[i] + (*xl - self.dry_l[i]) * m;
            *xr = self.dry_r[i] + (*xr - self.dry_r[i]) * m;
        }
    }

    /// Clears tails (delay lines, reverb) e.g. when playback stops.
    // The engine does not call this yet; the allow keeps the bin build warning-free.
    #[allow(dead_code)]
    pub fn reset(&mut self) {
        match &mut self.state {
            State::Filter(s) => s.reset(),
            State::Eq(s) => s.reset(),
            State::Delay(s) => s.reset(),
            State::Reverb(s) => s.reset(),
            State::Distortion(s) => s.reset(),
            State::Bitcrush(s) => s.reset(),
            State::Chorus(s) => s.reset(),
            State::Compressor(s) => s.reset(),
        }
    }

    /// Current compressor gain reduction in dB (0 or negative). 0 for other effects.
    // Intended for the UI meter; allowed until a caller exists.
    #[allow(dead_code)]
    pub fn gain_reduction_db(&self) -> f32 {
        match &self.state {
            State::Compressor(c) => c.gr_db,
            _ => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const SR: f32 = 48_000.0;
    const BLOCK: usize = 128;

    fn slot(kind: FxKind, params: [f32; 4], mix: f32) -> FxSlot {
        FxSlot {
            kind,
            enabled: true,
            params,
            mix,
        }
    }

    /// Runs the processor over the buffers in 128-frame blocks, like the engine does.
    fn run(fx: &mut FxProcessor, slot: &FxSlot, l: &mut [f32], r: &mut [f32]) {
        for (lb, rb) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)) {
            fx.process(slot, 120.0, lb, rb);
        }
    }

    fn sine_wave(freq: f32, secs: f32) -> Vec<f32> {
        let n = (secs * SR) as usize;
        (0..n).map(|i| (TAU * freq * i as f32 / SR).sin()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn every_kind_stays_finite_and_bounded() {
        for kind in FxKind::ALL {
            let s = slot(kind, kind.default_params(), 1.0);
            let mut fx = FxProcessor::new(kind, SR);
            let mut l = sine_wave(220.0, 2.0);
            let mut r = l.clone();
            run(&mut fx, &s, &mut l, &mut r);
            let peak = l.iter().chain(r.iter()).fold(0.0f32, |m, x| {
                if x.is_finite() {
                    m.max(x.abs())
                } else {
                    f32::INFINITY
                }
            });
            assert!(peak < 4.0, "{}: peak {peak}", kind.name());
        }
    }

    #[test]
    fn delay_echoes_quarter_note_at_120_bpm() {
        // Quarter note is DELAY_TIMES index 5; pick the middle of that bucket.
        let time = 5.5 / DELAY_TIMES.len() as f32;
        let s = slot(FxKind::Delay, [time, 0.0, 1.0, 0.0], 1.0);
        let mut fx = FxProcessor::new(FxKind::Delay, SR);
        let mut l = vec![0.0; 48_000];
        let mut r = vec![0.0; 48_000];
        l[0] = 1.0;
        r[0] = 1.0;
        run(&mut fx, &s, &mut l, &mut r);
        let first = l.iter().position(|x| x.abs() > 0.5).expect("no echo");
        assert!((first as i64 - 24_000).abs() <= 2, "echo at sample {first}");
    }

    #[test]
    fn low_pass_attenuates_high_tone() {
        let s = slot(FxKind::Filter, [0.2, 0.0, 0.0, 0.0], 1.0);
        let mut l = sine_wave(10_000.0, 0.2);
        let mut r = l.clone();
        let mut fx = FxProcessor::new(FxKind::Filter, SR);
        run(&mut fx, &s, &mut l, &mut r);
        // Measure after the filter has settled.
        let tail = &l[l.len() / 2..];
        let gain_db = 20.0 * (rms(tail) / std::f32::consts::FRAC_1_SQRT_2).log10();
        assert!(gain_db < -20.0, "10 kHz only attenuated {gain_db} dB");
    }

    #[test]
    fn compressor_reports_gain_reduction() {
        let s = slot(FxKind::Compressor, [1.0, 1.0, 0.2, 0.4], 1.0);
        let mut fx = FxProcessor::new(FxKind::Compressor, SR);
        let mut l = sine_wave(220.0, 0.5);
        let mut r = l.clone();
        run(&mut fx, &s, &mut l, &mut r);
        let gr = fx.gain_reduction_db();
        assert!(gr < -10.0, "gain reduction only {gr} dB");
    }

    #[test]
    fn flat_eq_is_transparent() {
        let s = slot(FxKind::Eq, [0.5, 0.5, 0.5, 0.0], 1.0);
        let mut fx = FxProcessor::new(FxKind::Eq, SR);
        let input = sine_wave(1_000.0, 0.2);
        let mut l = input.clone();
        let mut r = input.clone();
        run(&mut fx, &s, &mut l, &mut r);
        let err = l
            .iter()
            .zip(&input)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 1e-3, "flat EQ changed the signal by {err}");
    }
}
