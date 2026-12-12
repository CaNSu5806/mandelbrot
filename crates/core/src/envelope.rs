//! The amplitude envelope: linear attack, linear decay, sustain, linear
//! release (TDD §3.3).
//!
//! Exact shape, with `N = max(1, round(seconds * fs))` latched when a stage
//! is entered (a running stage never changes its duration):
//!
//! | Stage | Sample `k` of the stage | Ends |
//! |---|---|---|
//! | Attack | `k / N_a`, `k = 0 … N_a-1` (starts at exactly 0) | after `N_a` samples |
//! | Decay | `1 + (S0 - 1) * k / N_d`, `k = 0 … N_d-1` (starts at exactly 1); `S0` is the sustain level at decay entry | after `N_d` samples |
//! | Sustain | starts at exactly `S0`, then follows the current sustain level through a 10 ms one-pole | at release |
//! | Release | `A0 * (1 - k / N_r)`, `k = 0 … N_r`; `A0` is the value the envelope had for that sample anyway | after the exact 0 at `k = N_r` |
//!
//! Every handoff is continuous: the first value of a stage is the value the
//! previous stage was heading for. A release that starts at amplitude 0 ends
//! at once.

/// Envelope stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// Samples of a stage that lasts `seconds`: `max(1, round(seconds * fs))`.
#[inline]
pub fn stage_samples(seconds: f64, sample_rate: f64) -> u32 {
    let n = (seconds * sample_rate).round();
    if n >= 1.0 {
        n.min(u32::MAX as f64) as u32
    } else {
        1
    }
}

/// What the envelope reads from the patch when it enters a stage or sits in sustain.
#[derive(Clone, Copy, Debug)]
pub struct EnvTargets {
    /// Decay length in samples (read at decay entry).
    pub decay_samples: u32,
    /// Sustain level `0..=1` (read at decay entry and followed during sustain).
    pub sustain: f64,
    /// One-pole coefficient of the 10 ms sustain smoother.
    pub smooth: f64,
}

/// Differences below this are closed in one step, so smoothing ends at the
/// exact target instead of creeping towards it through denormals.
pub const SNAP: f64 = 1.0e-9;

/// One smoothing step of `value` towards `target` with coefficient `k`.
#[inline(always)]
pub fn smooth_step(value: f64, target: f64, k: f64) -> f64 {
    let d = target - value;
    if d.abs() <= SNAP {
        target
    } else {
        value + k * d
    }
}

/// One voice's ADSR.
#[derive(Clone, Copy, Debug)]
pub struct Adsr {
    stage: Stage,
    /// Sample index inside the stage.
    pos: u32,
    /// Stage length in samples.
    len: u32,
    /// Decay target or release start.
    anchor: f64,
    /// Sustain level being held.
    level: f64,
}

impl Default for Adsr {
    fn default() -> Self {
        Adsr { stage: Stage::Idle, pos: 0, len: 1, anchor: 0.0, level: 0.0 }
    }
}

impl Adsr {
    #[inline]
    pub fn stage(&self) -> Stage {
        self.stage
    }

    #[inline]
    pub fn is_idle(&self) -> bool {
        self.stage == Stage::Idle
    }

    /// Starts the attack from exactly 0.
    pub fn note_on(&mut self, attack_samples: u32) {
        *self = Adsr { stage: Stage::Attack, pos: 0, len: attack_samples.max(1), anchor: 0.0, level: 0.0 };
    }

    /// The value the next [`next`](Self::next) call returns, without advancing.
    #[inline]
    pub fn peek(&self) -> f64 {
        match self.stage {
            Stage::Idle => 0.0,
            Stage::Attack => self.pos as f64 / self.len as f64,
            Stage::Decay => 1.0 + (self.anchor - 1.0) * (self.pos as f64 / self.len as f64),
            Stage::Sustain => self.level,
            Stage::Release => {
                if self.pos >= self.len {
                    0.0
                } else {
                    self.anchor * (1.0 - self.pos as f64 / self.len as f64)
                }
            }
        }
    }

    /// Starts the release from the current value. No-op when idle or
    /// already releasing.
    pub fn release(&mut self, release_samples: u32) {
        if matches!(self.stage, Stage::Idle | Stage::Release) {
            return;
        }
        let from = self.peek();
        if from <= 0.0 {
            // Nothing to fade.
            self.stage = Stage::Idle;
            return;
        }
        *self = Adsr { stage: Stage::Release, pos: 0, len: release_samples.max(1), anchor: from, level: 0.0 };
    }

    /// Stops at once (the caller handles the de-click).
    pub fn kill(&mut self) {
        self.stage = Stage::Idle;
    }

    /// The envelope value for the current sample; advances by one sample.
    #[inline]
    pub fn next(&mut self, t: &EnvTargets) -> f64 {
        let value = self.peek();
        match self.stage {
            Stage::Idle => {}
            Stage::Attack => {
                self.pos += 1;
                if self.pos >= self.len {
                    self.stage = Stage::Decay;
                    self.pos = 0;
                    self.len = t.decay_samples.max(1);
                    self.anchor = t.sustain;
                }
            }
            Stage::Decay => {
                self.pos += 1;
                if self.pos >= self.len {
                    self.stage = Stage::Sustain;
                    self.level = self.anchor;
                }
            }
            Stage::Sustain => {
                self.level = smooth_step(self.level, t.sustain, t.smooth);
            }
            Stage::Release => {
                if self.pos >= self.len {
                    self.stage = Stage::Idle;
                } else {
                    self.pos += 1;
                }
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(decay: u32, sustain: f64) -> EnvTargets {
        EnvTargets { decay_samples: decay, sustain, smooth: 0.1 }
    }

    #[test]
    fn stage_lengths_round_and_never_reach_zero() {
        assert_eq!(stage_samples(0.02, 48_000.0), 960);
        assert_eq!(stage_samples(0.002, 44_100.0), 88);
        assert_eq!(stage_samples(0.0, 48_000.0), 1);
        assert_eq!(stage_samples(1.0e-9, 48_000.0), 1);
        assert_eq!(stage_samples(8.0, 192_000.0), 1_536_000);
        assert_eq!(stage_samples(f64::NAN, 48_000.0), 1);
    }

    #[test]
    fn exact_endpoints_of_every_stage() {
        let mut e = Adsr::default();
        assert!(e.is_idle());
        assert_eq!(e.next(&targets(4, 0.5)), 0.0);
        e.note_on(4);
        let t = targets(4, 0.5);
        let got: Vec<f64> = (0..11).map(|_| e.next(&t)).collect();
        // Attack 0, 1/4, 2/4, 3/4; decay 1, 0.875, 0.75, 0.625; sustain 0.5 …
        assert_eq!(got, vec![0.0, 0.25, 0.5, 0.75, 1.0, 0.875, 0.75, 0.625, 0.5, 0.5, 0.5]);
        assert_eq!(e.stage(), Stage::Sustain);
        e.release(5);
        assert_eq!(e.stage(), Stage::Release);
        let rel: Vec<f64> = (0..6).map(|_| e.next(&t)).collect();
        assert_eq!(rel[0], 0.5, "the release starts at the exact current amplitude");
        for (k, v) in rel.iter().enumerate() {
            assert!((v - 0.5 * (1.0 - k as f64 / 5.0)).abs() < 1e-15, "release sample {k} = {v}");
        }
        assert_eq!(rel[5], 0.0, "exact zero at the end");
        assert!(e.is_idle(), "idle right after the zero");
        assert_eq!(e.next(&t), 0.0);
    }

    #[test]
    fn decay_latches_its_target_and_sustain_follows_changes_smoothly() {
        let mut e = Adsr::default();
        e.note_on(1);
        let mut t = targets(4, 0.8);
        assert_eq!(e.next(&t), 0.0);
        // Decay entered with sustain 0.8; a change during decay does not bend the ramp.
        t.sustain = 0.2;
        t.decay_samples = 100;
        let decay: Vec<f64> = (0..4).map(|_| e.next(&t)).collect();
        for (k, v) in decay.iter().enumerate() {
            assert!((v - (1.0 - 0.2 * k as f64 / 4.0)).abs() < 1e-15, "decay sample {k} = {v}");
        }
        // Sustain starts at the latched level (continuous), then moves to the new one.
        let first = e.next(&t);
        assert!((first - 0.8).abs() < 1e-15);
        let mut last = first;
        for _ in 0..400 {
            let v = e.next(&t);
            assert!(v <= last && v >= 0.2, "monotonic approach");
            assert!(last - v <= 0.1 * 0.6 + 1e-12, "no step larger than the smoother allows");
            last = v;
        }
        assert_eq!(last, 0.2, "settles on the exact target");
    }

    #[test]
    fn release_from_any_stage_is_continuous_and_zero_amplitude_ends_at_once() {
        let t = targets(8, 0.5);
        // During attack.
        let mut e = Adsr::default();
        e.note_on(8);
        for _ in 0..3 {
            e.next(&t);
        }
        let would_be = e.peek();
        assert_eq!(would_be, 3.0 / 8.0);
        e.release(4);
        assert_eq!(e.next(&t), would_be);
        // During decay.
        let mut e = Adsr::default();
        e.note_on(2);
        for _ in 0..5 {
            e.next(&t);
        }
        let would_be = e.peek();
        e.release(4);
        assert_eq!(e.next(&t), would_be);
        // At the very first sample: amplitude 0, nothing to release.
        let mut e = Adsr::default();
        e.note_on(8);
        e.release(4);
        assert!(e.is_idle());
        // Releasing twice does not restart the fade.
        let mut e = Adsr::default();
        e.note_on(1);
        e.next(&t);
        e.next(&t);
        e.release(10);
        let a = e.next(&t);
        e.release(1000);
        let b = e.next(&t);
        assert!(b < a);
        assert!((b - a * (1.0 - 1.0 / 10.0) / 1.0).abs() < 0.2);
    }

    #[test]
    fn smoothing_snaps_to_the_target() {
        let mut v = 1.0;
        let mut steps = 0;
        while v != 0.0 {
            v = smooth_step(v, 0.0, 0.01);
            steps += 1;
            assert!(steps < 5000, "must terminate");
            assert!(v == 0.0 || v > SNAP * 0.9, "no creeping below the snap distance");
        }
        assert_eq!(smooth_step(0.5, 0.5, 0.3), 0.5);
    }
}
