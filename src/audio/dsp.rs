//! Small DSP building blocks shared by instruments and effects.
//! Everything here is allocation-free after construction.

use std::f32::consts::{PI, TAU};

/// White noise in -1..1.
#[inline]
pub fn noise() -> f32 {
    fastrand::f32() * 2.0 - 1.0
}

/// Cheap tanh-like soft clipper (exact enough for audio, |out| < 1).
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    // clamp: the rational approximation can overshoot 1.0 by an ulp near |x| = 3
    (x * (27.0 + x * x) / (27.0 + 9.0 * x * x)).clamp(-1.0, 1.0)
}

#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[inline]
pub fn gain_to_db(g: f32) -> f32 {
    20.0 * g.max(1e-6).log10()
}

#[inline]
pub fn midi_to_freq(pitch: f32) -> f32 {
    440.0 * 2f32.powf((pitch - 69.0) / 12.0)
}

/// PolyBLEP residual for band-limited saw/square. `t` = phase 0..1, `dt` = freq/sr.
#[inline]
pub fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// Band-limited saw at `phase` (0..1) with phase increment `dt`.
#[inline]
pub fn saw_blep(phase: f32, dt: f32) -> f32 {
    2.0 * phase - 1.0 - poly_blep(phase, dt)
}

/// Band-limited square at `phase` (0..1) with pulse width `pw`.
#[inline]
pub fn square_blep(phase: f32, dt: f32, pw: f32) -> f32 {
    let mut v = if phase < pw { 1.0 } else { -1.0 };
    v += poly_blep(phase, dt);
    v -= poly_blep((phase + 1.0 - pw).fract(), dt);
    v
}

#[inline]
pub fn sine(phase: f32) -> f32 {
    (phase * TAU).sin()
}

/// Topology-preserving-transform state variable filter (Zavalishin).
/// Stable under fast modulation.
#[derive(Clone, Copy, Debug, Default)]
pub struct Svf {
    ic1: f32,
    ic2: f32,
    g: f32,
    k: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct SvfOut {
    pub low: f32,
    pub band: f32,
    pub high: f32,
}

impl Svf {
    /// `resonance` 0..1 (1 = near self-oscillation).
    pub fn set(&mut self, cutoff_hz: f32, resonance: f32, sample_rate: f32) {
        let fc = cutoff_hz.clamp(10.0, sample_rate * 0.45);
        self.g = (PI * fc / sample_rate).tan();
        // Q from 0.5 .. ~20
        let q = 0.5 + resonance.clamp(0.0, 1.0).powi(2) * 19.5;
        self.k = 1.0 / q;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> SvfOut {
        let g = self.g;
        let k = self.k;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let v3 = x - self.ic2;
        let v1 = a1 * self.ic1 + a2 * v3;
        let v2 = self.ic2 + a2 * self.ic1 + a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        SvfOut {
            low: v2,
            band: v1,
            high: x - k * v1 - v2,
        }
    }

    pub fn reset(&mut self) {
        self.ic1 = 0.0;
        self.ic2 = 0.0;
    }
}

/// One-pole low-pass (use `x - lp` for a high-pass).
#[derive(Clone, Copy, Debug, Default)]
pub struct OnePole {
    pub z: f32,
    a: f32,
}

impl OnePole {
    pub fn set(&mut self, cutoff_hz: f32, sample_rate: f32) {
        self.a = 1.0 - (-TAU * cutoff_hz / sample_rate).exp();
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        self.z += self.a * (x - self.z);
        self.z
    }
}

/// Linear-attack, exponential decay/release ADSR. Times in seconds.
#[derive(Clone, Copy, Debug)]
pub struct Adsr {
    stage: Stage,
    level: f32,
    sample_rate: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Attack,
    Decay,
    Release,
    Done,
}

impl Adsr {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            stage: Stage::Attack,
            level: 0.0,
            sample_rate,
        }
    }

    pub fn release(&mut self) {
        if self.stage != Stage::Done {
            self.stage = Stage::Release;
        }
    }

    pub fn is_done(&self) -> bool {
        self.stage == Stage::Done
    }

    /// Advance one sample with the given (possibly live-changing) settings.
    #[inline]
    pub fn next(&mut self, attack: f32, decay: f32, sustain: f32, release: f32) -> f32 {
        let sr = self.sample_rate;
        match self.stage {
            Stage::Attack => {
                self.level += 1.0 / (attack.max(0.0005) * sr);
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                let coef = (-1.0 / (decay.max(0.001) * sr / 4.0)).exp();
                self.level = sustain + (self.level - sustain) * coef;
            }
            Stage::Release => {
                let coef = (-1.0 / (release.max(0.001) * sr / 4.0)).exp();
                self.level *= coef;
                if self.level < 0.0005 {
                    self.level = 0.0;
                    self.stage = Stage::Done;
                }
            }
            Stage::Done => {}
        }
        self.level
    }
}

/// Fractional delay line (linear interpolation). Max length fixed at construction.
#[derive(Clone, Debug)]
pub struct DelayLine {
    buf: Vec<f32>,
    write: usize,
}

impl DelayLine {
    pub fn new(max_samples: usize) -> Self {
        Self {
            buf: vec![0.0; max_samples.max(2)],
            write: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    #[inline]
    pub fn write(&mut self, x: f32) {
        self.buf[self.write] = x;
        self.write = (self.write + 1) % self.buf.len();
    }

    /// Reads the sample written `delay` samples ago (1.0 = previous write).
    #[inline]
    pub fn read(&self, delay: f32) -> f32 {
        let len = self.buf.len();
        let d = delay.clamp(1.0, (len - 1) as f32);
        let pos = self.write as f32 - d;
        let pos = if pos < 0.0 { pos + len as f32 } else { pos };
        let i = pos as usize % len;
        let frac = pos - pos.floor();
        let a = self.buf[i];
        let b = self.buf[(i + 1) % len];
        a + (b - a) * frac
    }

    pub fn clear(&mut self) {
        self.buf.iter_mut().for_each(|s| *s = 0.0);
    }
}

/// Smooths a parameter toward its target to avoid zipper noise.
#[derive(Clone, Copy, Debug, Default)]
pub struct Smoothed {
    pub value: f32,
}

impl Smoothed {
    #[inline]
    pub fn next(&mut self, target: f32, coef: f32) -> f32 {
        self.value += (target - self.value) * coef;
        self.value
    }
}
