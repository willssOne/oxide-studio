//! Instrument voices. One `Voice` per sounding note; the engine renders it one sample at a
//! time and passes the channel's `SynthParams` on every call, so knob changes reach notes
//! that are already playing.
//!
//! - Drums are one-shots with their own decay envelopes. `release` only chokes them: a
//!   short fade, then the voice is done.
//! - Pluck is Karplus-Strong. Its delay line is allocated in `new`; `render` never allocates.
//! - Everything else is an oscillator bank feeding the shared drive -> low-pass stage and
//!   then the channel ADSR.

use std::f32::consts::{PI, TAU};

use super::dsp::{self, Adsr, DelayLine, OnePole, Svf, SvfOut};
use crate::project::{Instrument, SynthParams, Wave, cutoff_hz};

/// Oscillator phase slots per voice. The most any instrument uses is 8 (Organ: 7 drawbars + LFO).
const NOSC: usize = 8;
/// Frequency of MIDI 60, the reference pitch for drum tuning.
const MIDI60_HZ: f32 = 261.625_58;
/// Release fade for drums (choke): long enough to avoid a click, short enough to read as a choke.
const DRUM_FADE_S: f32 = 0.005;
/// Release fade for plucks.
const PLUCK_FADE_S: f32 = 0.03;

/// One sounding note. Created by the engine on note-on; rendered sample by sample.
pub struct Voice {
    pub channel: usize,
    pub pitch: u8,
    instrument: Instrument,
    velocity: f32,
    sr: f32,
    /// Seconds since note-on.
    t: f32,
    /// Set by `release` (note-off or engine choke).
    released: bool,
    /// Set once the voice is silent; `render` returns 0 from then on.
    done: bool,
    /// Release fade gain for drums and plucks (melodic voices fade through `env`).
    fade: f32,
    /// Channel ADSR for melodic voices.
    env: Adsr,
    /// Oscillator phases in cycles (0..1), one per slot.
    ph: [f32; NOSC],
    /// Last pitch lookup as (semitones, Hz), so `powf` only runs when the pitch changes.
    hz_cache: (f32, f32),
    /// Last cutoff lookup as (normalized, Hz).
    cut_cache: (f32, f32),
    /// Drum shaping filters.
    f1: Filter,
    f2: Filter,
    /// Voice low-pass (melodic) or output low-pass (drums, pluck).
    out: Filter,
    /// SuperSaw: one-pole low-pass subtracted from the saws to remove low-end mud.
    lp: OnePole,
    /// Pluck: the Karplus-Strong loop.
    string: Option<DelayLine>,
    /// Pluck: smoothed output power, used to detect a string that has died away.
    energy: f32,
}

/// `Svf` that only recomputes its coefficients when the target changes (`tan` is not free).
#[derive(Clone, Copy, Debug, Default)]
struct Filter {
    svf: Svf,
    hz: f32,
    res: f32,
}

impl Filter {
    #[inline]
    fn run(&mut self, x: f32, hz: f32, res: f32, sr: f32) -> SvfOut {
        if hz != self.hz || res != self.res {
            self.svf.set(hz, res, sr);
            self.hz = hz;
            self.res = res;
        }
        self.svf.process(x)
    }
}

impl Voice {
    pub fn new(
        channel: usize,
        instrument: Instrument,
        params: &SynthParams,
        pitch: u8,
        velocity: f32,
        sample_rate: f32,
    ) -> Self {
        let st = pitch as f32 + params.pitch;
        let hz = dsp::midi_to_freq(st);
        let mut v = Self {
            channel,
            pitch,
            instrument,
            velocity,
            sr: sample_rate,
            t: 0.0,
            released: false,
            done: false,
            fade: 1.0,
            env: Adsr::new(sample_rate),
            ph: [0.0; NOSC],
            hz_cache: (st, hz),
            cut_cache: (-1.0, 0.0),
            f1: Filter::default(),
            f2: Filter::default(),
            out: Filter::default(),
            lp: OnePole::default(),
            string: None,
            energy: 1.0,
        };
        match instrument {
            Instrument::SuperSaw => {
                v.lp.set(100.0, sample_rate);
                v.randomise_phases();
            }
            // detuned copies start at random phases so they don't stack into one big peak
            Instrument::Reese | Instrument::Pad => v.randomise_phases(),
            Instrument::Pluck => v.string = Some(karplus_string(hz, params.detune, sample_rate)),
            _ => {}
        }
        v
    }

    /// Note-off. Melodic voices enter their ADSR release; drums and plucks fade out in a few ms.
    pub fn release(&mut self) {
        self.released = true;
        self.env.release();
    }

    pub fn is_released(&self) -> bool {
        self.released
    }

    /// True once the voice is silent and can be dropped.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Next mono sample. `params` is the channel's current parameters (live knob changes apply).
    pub fn render(&mut self, params: &SynthParams) -> f32 {
        if self.done {
            return 0.0;
        }
        let st = self.pitch as f32 + params.pitch;
        let hz = self.note_hz(st);
        let inst = self.instrument;
        let y = if inst == Instrument::Pluck {
            self.pluck(params, hz)
        } else if inst.is_drum() {
            self.drum_voice(inst, params, hz / MIDI60_HZ)
        } else {
            self.melodic(inst, params, hz)
        };
        self.t += 1.0 / self.sr;
        y * self.velocity
    }

    // ------------------------------------------------------------ shared helpers

    fn randomise_phases(&mut self) {
        for ph in self.ph.iter_mut() {
            *ph = fastrand::f32();
        }
    }

    /// Frequency in Hz of `st` semitones (MIDI pitch incl. the channel's pitch offset).
    #[inline]
    fn note_hz(&mut self, st: f32) -> f32 {
        if st != self.hz_cache.0 {
            self.hz_cache = (st, dsp::midi_to_freq(st));
        }
        self.hz_cache.1
    }

    /// Cutoff in Hz for a normalized cutoff, cached while the value is unchanged.
    #[inline]
    fn cut_hz(&mut self, norm: f32) -> f32 {
        if norm != self.cut_cache.0 {
            self.cut_cache = (norm, cutoff_hz(norm));
        }
        self.cut_cache.1
    }

    /// Advances oscillator `slot` by `hz`. Returns its phase (0..1) and phase increment.
    #[inline]
    fn step(&mut self, slot: usize, hz: f32) -> (f32, f32) {
        let dt = (hz / self.sr).clamp(0.0, 0.49);
        let ph = self.ph[slot];
        self.ph[slot] = (ph + dt).fract();
        (ph, dt)
    }

    #[inline]
    fn sin_at(&mut self, slot: usize, hz: f32) -> f32 {
        dsp::sine(self.step(slot, hz).0)
    }

    #[inline]
    fn saw_at(&mut self, slot: usize, hz: f32) -> f32 {
        let (ph, dt) = self.step(slot, hz);
        dsp::saw_blep(ph, dt)
    }

    #[inline]
    fn square_at(&mut self, slot: usize, hz: f32, pw: f32) -> f32 {
        let (ph, dt) = self.step(slot, hz);
        dsp::square_blep(ph, dt, pw)
    }

    #[inline]
    fn tri_at(&mut self, slot: usize, hz: f32) -> f32 {
        let (ph, _) = self.step(slot, hz);
        1.0 - 4.0 * (ph - 0.5).abs()
    }

    /// Drive, then the low-pass. `env` (0..1) is the filter envelope; drums pass 0.
    /// The filter keeps running while bypassed so its state never goes stale.
    #[inline]
    fn shape(&mut self, x: f32, p: &SynthParams, env: f32) -> f32 {
        let x = drive_stage(x, p.drive);
        let cut = (p.cutoff + p.env_amount * env * (1.0 - p.cutoff)).clamp(0.0, 1.0);
        let hz = self.cut_hz(cut);
        let lp = self.out.run(x, hz, p.resonance, self.sr).low;
        // fully open: pass the signal untouched
        if cut >= 0.99 { x } else { lp }
    }

    /// Six squares at the TR-808 hi-hat frequencies, roughly -1..1.
    fn metal(&mut self, tune: f32) -> f32 {
        const FREQS: [f32; 6] = [205.3, 304.4, 369.6, 522.7, 540.0, 800.0];
        let mut s = 0.0;
        for (i, f) in FREQS.iter().enumerate() {
            s += self.square_at(i, *f * tune, 0.5);
        }
        s / FREQS.len() as f32
    }

    // ------------------------------------------------------------ drums

    /// Drum output: natural envelope, release fade, drive and tone filter.
    fn drum_voice(&mut self, inst: Instrument, p: &SynthParams, tune: f32) -> f32 {
        let (x, end) = self.drum(inst, p, tune);
        if self.released {
            self.fade = (self.fade - 1.0 / (self.sr * DRUM_FADE_S)).max(0.0);
        }
        if self.t >= end || self.fade <= 0.0 {
            self.done = true;
        }
        self.shape(x, p, 0.0) * self.fade
    }

    /// Drum body before the output stage. Returns (sample, natural end time in seconds).
    /// `tune` is the frequency ratio against MIDI 60 (pitch offset + channel pitch).
    fn drum(&mut self, inst: Instrument, p: &SynthParams, tune: f32) -> (f32, f32) {
        let t = self.t;
        let sr = self.sr;
        // Tone: brightness / noise amount
        let tone = p.detune.clamp(0.0, 1.0);
        // Decay scales every drum's length: default 0.3 is 1x, range 0.2x..4x.
        let mult = (p.decay / 0.3).clamp(0.2, 4.0);
        match inst {
            Instrument::Kick => {
                let tau = 0.055 * mult;
                // pitch sweep 160 -> 48 Hz over ~30 ms
                let f = (48.0 + 112.0 * (-t / 0.03).exp()) * tune;
                let body = self.sin_at(0, f) * (-t / tau).exp();
                // 1-2 ms noise click, level from Tone
                let click = dsp::noise() * (-t / 0.0015).exp() * (0.05 + 0.3 * tone);
                (0.9 * body + click, 8.0 * tau)
            }
            Instrument::Kick808 => {
                let tau = 0.17 * mult;
                // long sub sweep 120 -> 45 Hz with constant soft saturation
                let f = (45.0 + 75.0 * (-t / 0.05).exp()) * tune;
                let body = self.sin_at(0, f) * (-t / tau).exp();
                (0.95 * sat(body, 1.4), 8.0 * tau)
            }
            Instrument::Snare => {
                let body_env = (-t / (0.02 * mult)).exp();
                let noise_env = (-t / (0.03 * mult)).exp();
                let body =
                    (self.sin_at(0, 180.0 * tune) + 0.5 * self.sin_at(1, 330.0 * tune)) * body_env;
                let n = self.f1.run(dsp::noise(), 4000.0, 0.25, sr).band * noise_env;
                // Tone shifts the balance from the body (low) to the snare wires (high)
                let mix = 0.5 * body * (1.2 - 0.5 * tone) + 0.5 * n * (0.4 + 0.8 * tone);
                (mix, 8.0 * 0.03 * mult)
            }
            Instrument::Clap => {
                let tail_tau = 0.045 * mult;
                // three short bursts 11 ms apart, then a decaying tail
                let mut env = 0.0;
                for k in 0..3 {
                    let t0 = k as f32 * 0.011;
                    if t >= t0 {
                        env += (-(t - t0) / 0.005).exp();
                    }
                }
                if t >= 0.033 {
                    env += 0.5 * (-(t - 0.033) / tail_tau).exp();
                }
                // band-passed around 1.2 kHz
                let n = self.f1.run(dsp::noise(), 1200.0, 0.2, sr).band;
                (1.2 * n * env, 0.033 + 8.0 * tail_tau)
            }
            Instrument::ClosedHat | Instrument::OpenHat => {
                let base = if inst == Instrument::ClosedHat {
                    0.018
                } else {
                    0.06
                };
                let tau = base * mult;
                let metal = self.metal(tune);
                let x = 0.5 * metal + dsp::noise() * (0.1 + 0.3 * tone);
                // high-passed at ~7 kHz
                let hp = self.f1.run(x, 7000.0, 0.1, sr).high;
                (2.2 * hp * (-t / tau).exp(), 8.0 * tau)
            }
            Instrument::Crash => {
                let tau = 0.17 * mult;
                let metal = self.metal(tune);
                let x = 0.5 * metal + dsp::noise() * (0.2 + 0.4 * tone);
                let hp = self.f1.run(x, 5000.0, 0.1, sr).high;
                // slight emphasis around 6 kHz
                let bp = self.f2.run(x, 6000.0, 0.4, sr).band;
                (1.3 * (0.8 * hp + 0.3 * bp) * (-t / tau).exp(), 8.0 * tau)
            }
            Instrument::Tom => {
                let tau = 0.07 * mult;
                // pitch sweep 220 -> 110 Hz at the reference pitch
                let f = (110.0 + 110.0 * (-t / 0.05).exp()) * tune;
                let body = self.sin_at(0, f) * (-t / tau).exp();
                let n = dsp::noise() * (-t / 0.01).exp() * (0.05 + 0.15 * tone);
                (0.85 * (body + n), 8.0 * tau)
            }
            Instrument::Rim => {
                let tau = 0.008 * mult;
                let body = self.sin_at(0, 1700.0 * tune) * (-t / tau).exp();
                let click = dsp::noise() * (-t / 0.002).exp() * (0.3 + 0.4 * tone);
                // band-passed around the tuned 1.7 kHz so the level holds across pitches
                let x = self.f1.run(0.7 * body + click, 1800.0 * tune, 0.2, sr).band;
                (x, 8.0 * tau)
            }
            Instrument::Cowbell => {
                let tau = 0.06 * mult;
                // TR-808 style: two squares, band-passed near 2.6 kHz
                let sq = 0.5
                    * (self.square_at(0, 540.0 * tune, 0.5) + self.square_at(1, 800.0 * tune, 0.5));
                // band centre follows the tuning so high notes don't spike
                let bp = self.f1.run(sq, 2600.0 * tune, 0.3, sr).band;
                ((0.3 * bp + 0.25 * sq) * (-t / tau).exp(), 8.0 * tau)
            }
            Instrument::Shaker => {
                let tau = 0.035 * mult;
                // ~20 ms swell, then a fast decay; noise band-passed near 6 kHz
                let env = (t / 0.02).min(1.0) * (-t / tau).exp();
                let n = self.f1.run(dsp::noise(), 6000.0, 0.3, sr).band;
                (n * env, 0.02 + 8.0 * tau)
            }
            _ => (0.0, 0.0),
        }
    }

    // ------------------------------------------------------------ pluck

    /// Karplus-Strong string. `Decay` sets the loop feedback; release damps it quickly.
    fn pluck(&mut self, p: &SynthParams, hz: f32) -> f32 {
        // Decay 0..2 maps to loop feedback 0.990..0.9995 per loop at MIDI 60. The per-loop
        // feedback is fb_ref^(261.6 / hz) so the decay in seconds is the same at every pitch
        // (a loop repeats hz times per second).
        let fb_ref = 0.990 + 0.0095 * (p.decay / 2.0).clamp(0.0, 1.0).sqrt();
        let mut fb = (fb_ref.ln() * MIDI60_HZ / hz).exp();
        if self.released {
            fb = fb.min(0.9);
        }
        // the two-point average adds half a sample of delay, so compensate for pitch
        let period = (self.sr / hz - 0.5).max(2.0);
        let y = match self.string.as_mut() {
            Some(dl) => {
                let y = 0.5 * (dl.read(period) + dl.read(period + 1.0));
                dl.write(fb * y);
                y
            }
            None => 0.0,
        };
        self.energy += (y * y - self.energy) * 0.0005;
        if self.released {
            self.fade = (self.fade - 1.0 / (self.sr * PLUCK_FADE_S)).max(0.0);
        }
        if self.fade <= 0.0 || self.energy < 1e-7 {
            self.done = true;
        }
        // a short ramp in so the noise excitation doesn't start at full level
        let ramp = (self.t / 0.0015).min(1.0);
        self.shape(1.5 * y * ramp * self.fade, p, 0.0)
    }

    // ------------------------------------------------------------ melodic

    /// Melodic voice: oscillator(s) -> drive/low-pass -> channel ADSR.
    fn melodic(&mut self, inst: Instrument, p: &SynthParams, hz: f32) -> f32 {
        let amp = self
            .env
            .next(p.attack.max(0.001), p.decay, p.sustain, p.release);
        if self.env.is_done() {
            self.done = true;
        }
        let x = match inst {
            Instrument::Synth(wave) => {
                let raw = match wave {
                    Wave::Sine => 0.5 * self.sin_at(0, hz),
                    Wave::Saw => 0.35 * self.saw_at(0, hz),
                    Wave::Square => 0.35 * self.square_at(0, hz, 0.5),
                    Wave::Triangle => 0.5 * self.tri_at(0, hz),
                };
                self.shape(raw, p, amp)
            }
            Instrument::SuperSaw => {
                // seven saws spread symmetrically, up to 0.5 semitone apart
                const OFFSETS: [f32; 7] = [-1.0, -0.66, -0.33, 0.0, 0.33, 0.66, 1.0];
                let spread = p.detune.clamp(0.0, 1.0) * 0.5;
                let mut sum = 0.0;
                for (i, o) in OFFSETS.iter().enumerate() {
                    sum += self.saw_at(i, hz * ratio(*o * spread));
                }
                let x = 0.15 * sum;
                // remove the mud below ~100 Hz
                let mud = self.lp.process(x);
                self.shape(x - mud, p, amp)
            }
            Instrument::Bass => {
                // sine sub plus a filtered saw for the bite, with a touch of drive on the mix
                let sub = self.sin_at(0, hz);
                let saw = self.saw_at(1, hz);
                let saw = self.shape(saw, p, amp);
                drive_stage(0.7 * sub + 0.3 * saw, 0.15)
            }
            Instrument::Reese => {
                let d = p.detune.clamp(0.0, 1.0) * 0.3;
                let a = self.saw_at(0, hz * ratio(-d));
                let b = self.saw_at(1, hz * ratio(d));
                let sub = self.sin_at(2, 0.5 * hz);
                self.shape(0.22 * (a + b) + 0.35 * sub, p, amp)
            }
            Instrument::FmKeys => {
                // the modulator decays faster than the carrier; index scales with Tone
                let mod_env = (-self.t / (p.decay.max(0.02) * 0.5)).exp();
                let index = p.detune.clamp(0.0, 1.0) * 6.0 * (0.3 + 0.7 * mod_env);
                // 2:1 phase modulation
                let (ph_m, _) = self.step(1, 2.0 * hz);
                let (ph_c, _) = self.step(0, hz);
                let carrier = (TAU * ph_c + index * dsp::sine(ph_m)).sin();
                let mut x = 0.5 * carrier;
                // quiet 14:1 "tine" partial at the attack, skipped above Nyquist
                if 14.0 * hz < 0.45 * self.sr {
                    x += 0.12 * (-self.t / 0.02).exp() * self.sin_at(2, 14.0 * hz);
                }
                self.shape(x, p, amp)
            }
            Instrument::Organ => {
                // drawbars: sub, fundamental, 2nd, 3rd, 4th, 6th and 8th harmonic
                const HARMONICS: [f32; 7] = [0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0];
                const WEIGHTS: [f32; 7] = [0.5, 1.0, 0.6, 0.4, 0.25, 0.15, 0.1];
                // slow vibrato, depth from Tone (up to 0.2 semitone)
                let lfo = self.sin_at(7, 5.5);
                let bend = ratio(p.detune.clamp(0.0, 1.0) * 0.2 * lfo);
                // percussive 2nd and 3rd harmonic click at the attack
                let click = (-self.t / 0.04).exp();
                let nyquist = 0.45 * self.sr;
                let mut s = 0.0;
                for i in 0..7 {
                    let f = hz * HARMONICS[i] * bend;
                    if f < nyquist {
                        let boost = if i == 2 || i == 3 {
                            1.0 + 0.8 * click
                        } else {
                            1.0
                        };
                        s += WEIGHTS[i] * boost * self.sin_at(i, f);
                    }
                }
                // weights sum to 3.0
                let x = s / 3.0 * 0.9;
                self.shape(x, p, amp)
            }
            Instrument::Chip => {
                // +12 semitone blip for the first 15 ms
                let blip = if self.t < 0.015 { 2.0 } else { 1.0 };
                // pulse width cycles 1/8 -> 1/4 -> 1/2; Tone sets the rate (0 = fixed 1/2)
                let rate = 6.0 * p.detune.clamp(0.0, 1.0);
                let pw = if rate < 0.01 {
                    0.5
                } else {
                    let (lfo, _) = self.step(1, rate);
                    match (lfo * 3.0) as usize {
                        0 => 0.125,
                        1 => 0.25,
                        _ => 0.5,
                    }
                };
                let sq = self.square_at(0, hz * blip, pw);
                self.shape(0.5 * sq, p, amp)
            }
            Instrument::Pad => {
                // three detuned saws plus a triangle an octave up, with a slow pitch wobble
                let spread = p.detune.clamp(0.0, 1.0) * 0.25;
                let wobble = ratio(0.1 * self.sin_at(4, 0.3));
                let a = self.saw_at(0, hz * ratio(-spread) * wobble);
                let b = self.saw_at(1, hz * wobble);
                let c = self.saw_at(2, hz * ratio(spread) * wobble);
                let tri = self.tri_at(3, 2.0 * hz * wobble);
                self.shape(0.08 * (a + b + c) + 0.12 * tri, p, amp)
            }
            // drums and pluck are routed elsewhere in `render`
            _ => 0.0,
        };
        let y = x * amp;
        if inst == Instrument::Chip {
            // 16 amplitude levels: the crunchy 8-bit staircase
            (y * 7.5).round() / 7.5
        } else {
            y
        }
    }
}

/// Karplus-Strong delay line pre-filled with a noise burst. The burst is low-passed by
/// `tone` and normalised so the pluck starts at a similar level whatever the brightness.
fn karplus_string(hz: f32, tone: f32, sr: f32) -> DelayLine {
    // sized for one octave below the note so a live pitch drop still fits
    let len = (sr / (hz * 0.5).max(8.0)).ceil() as usize + 4;
    let mut dl = DelayLine::new(len);
    let fc = 1000.0 + 15_000.0 * tone.clamp(0.0, 1.0);
    let mut lp = OnePole::default();
    lp.set(fc, sr);
    // RMS of white noise through a one-pole low-pass is about 0.577 * sqrt(pi * fc / sr)
    let rms = 0.577 * (PI * fc / sr).min(1.0).sqrt();
    let gain = 0.3 / rms;
    for _ in 0..dl.len() {
        dl.write(gain * lp.process(dsp::noise()));
    }
    dl
}

/// Pre-filter saturation (`amount` 0..1). Bypassed at zero so clean sounds stay clean.
#[inline]
fn drive_stage(x: f32, amount: f32) -> f32 {
    if amount < 1e-3 {
        x
    } else {
        dsp::soft_clip(x * (1.0 + 8.0 * amount)) / (1.0 + 2.0 * amount)
    }
}

/// Saturation that keeps the peak level: `soft_clip(g * x) / soft_clip(g)`.
#[inline]
fn sat(x: f32, g: f32) -> f32 {
    dsp::soft_clip(g * x) / dsp::soft_clip(g)
}

/// Frequency ratio for a detune in semitones. Linear approximation, within ~1 cent for
/// the small detunes used here.
#[inline]
fn ratio(semitones: f32) -> f32 {
    1.0 + semitones * 0.057_762_27
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    #[test]
    fn every_voice_ends_within_six_seconds_of_release() {
        for inst in Instrument::ALL {
            let params = inst.default_params();
            let mut v = Voice::new(0, inst, &params, 60, 1.0, SR);
            for _ in 0..(0.5 * SR) as usize {
                v.render(&params);
            }
            v.release();
            assert!(v.is_released(), "{} not released", inst.name());
            let limit = (6.0 * SR) as usize;
            let mut n = 0;
            while !v.is_done() {
                v.render(&params);
                n += 1;
                assert!(
                    n < limit,
                    "{} still sounding 6 s after release",
                    inst.name()
                );
            }
        }
    }

    #[test]
    fn drums_choke_within_ten_milliseconds() {
        for inst in Instrument::ALL.into_iter().filter(|i| i.is_drum()) {
            let params = inst.default_params();
            let mut v = Voice::new(0, inst, &params, 60, 1.0, SR);
            for _ in 0..(0.01 * SR) as usize {
                v.render(&params);
            }
            v.release();
            let limit = (0.01 * SR) as usize;
            let mut n = 0;
            while !v.is_done() {
                v.render(&params);
                n += 1;
                assert!(n < limit, "{} did not choke in 10 ms", inst.name());
            }
        }
    }

    #[test]
    fn single_voice_peak_is_in_range_at_velocity_one() {
        for inst in Instrument::ALL {
            let params = inst.default_params();
            let mut v = Voice::new(0, inst, &params, 60, 1.0, SR);
            let mut peak = 0.0f32;
            for _ in 0..(2.0 * SR) as usize {
                let s = v.render(&params);
                assert!(s.is_finite(), "{}: non-finite sample", inst.name());
                peak = peak.max(s.abs());
            }
            assert!(
                (0.05..=1.2).contains(&peak),
                "{}: peak {peak:.3} out of range",
                inst.name()
            );
        }
    }

    #[test]
    fn sine_at_a4_has_440_hz_of_zero_crossings() {
        let params = SynthParams {
            cutoff: 1.0,
            ..SynthParams::default()
        };
        let mut v = Voice::new(0, Instrument::Synth(Wave::Sine), &params, 69, 1.0, SR);
        let mut prev = 0.0f32;
        let mut crossings = 0u32;
        for _ in 0..(0.5 * SR) as usize {
            let s = v.render(&params);
            if (s >= 0.0) != (prev >= 0.0) {
                crossings += 1;
            }
            prev = s;
        }
        // 440 Hz gives 2 * 440 * 0.5 = 440 crossings in half a second
        let expected = 440.0f32;
        assert!(
            (crossings as f32 - expected).abs() <= expected * 0.03,
            "{crossings} crossings"
        );
    }

    #[test]
    fn extreme_settings_stay_finite() {
        let extremes = [
            SynthParams {
                attack: 0.001,
                decay: 0.01,
                sustain: 0.0,
                release: 0.01,
                cutoff: 0.0,
                resonance: 1.0,
                env_amount: 1.0,
                pitch: -24.0,
                detune: 1.0,
                drive: 1.0,
            },
            SynthParams {
                attack: 2.0,
                decay: 3.0,
                sustain: 1.0,
                release: 4.0,
                cutoff: 0.2,
                resonance: 1.0,
                env_amount: 1.0,
                pitch: 24.0,
                detune: 0.0,
                drive: 0.0,
            },
        ];
        for inst in Instrument::ALL {
            for params in &extremes {
                for pitch in [24u8, 96] {
                    let mut v = Voice::new(0, inst, params, pitch, 1.0, SR);
                    for i in 0..(0.5 * SR) as usize {
                        if i == (0.25 * SR) as usize {
                            v.release();
                        }
                        let s = v.render(params);
                        assert!(s.is_finite() && s.abs() < 50.0, "{}: {s}", inst.name());
                    }
                }
            }
        }
    }
}
