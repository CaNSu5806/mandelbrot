//! Shared helpers for the acceptance tests, including an independent
//! reference model of the instrument.
//!
//! [`Oracle`] is written from the formulas of TDD §3 in the most direct way:
//! `f64` throughout, `sin` from the standard library for every partial, the
//! whole tree rebuilt on every sample, no tables, no caching, no sharing
//! between voices. It deliberately reuses nothing from the engine's signal
//! path (only constants of the schema and the documented hash and pan
//! tables), so agreement between the two is evidence about the engine.
#![allow(dead_code)]

use mb_core::analysis::{Stereo, Timeline};
use mb_core::engine::{Engine, PrepareSpec};
use mb_core::midi::EventKind;
use mb_core::params::{ParamId as P, ParamValues};
use mb_core::spectrum::{PATH_PAN, PHASE_OFFSET};
use std::f64::consts::PI;

pub const RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
pub const PARTITIONS: [&[usize]; 8] = [&[1], &[17], &[64], &[128], &[257], &[1024], &[8192], &[1, 5, 64, 3, 480, 2, 31, 1000]];

pub fn engine(fs: f64, values: &ParamValues) -> Engine {
    Engine::new(PrepareSpec { sample_rate: fs, max_block: 8192 }, values).expect("supported spec")
}

/// A patch that isolates the oscillator: no velocity routing, no LFO, an
/// envelope that is at exactly 1 after its first samples, mono, 0 dB.
pub fn flat_patch() -> ParamValues {
    ParamValues::default()
        .with(P::VelocityAmp, 0.0)
        .with(P::VelocityDepth, 0.0)
        .with(P::RatioLfoAmount, 0.0)
        .with(P::DepthLfoAmount, 0.0)
        .with(P::Attack, 0.002)
        .with(P::DecayTime, 0.005)
        .with(P::Sustain, 1.0)
        .with(P::Release, 0.005)
        .with(P::Dispersion, 0.0)
        .with(P::Spread, 0.0)
        .with(P::GainDb, 0.0)
}

pub fn hz(key: f64) -> f64 {
    440.0 * 2f64.powf((key - 69.0) / 12.0)
}

/// Samples of an envelope stage, as the TDD defines them.
pub fn stage(seconds: f64, fs: f64) -> u64 {
    ((seconds * fs).round() as u64).max(1)
}

const SNAP: f64 = 1.0e-9;

fn smooth(value: f64, target: f64, k: f64) -> f64 {
    let d = target - value;
    if d.abs() <= SNAP {
        target
    } else {
        value + k * d
    }
}

fn frac(x: f64) -> f64 {
    x - x.floor()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum OStage {
    Attack,
    Decay,
    Sustain,
    Release,
    Done,
}

#[derive(Clone)]
struct OVoice {
    channel: u8,
    key: u8,
    f0: f64,
    vel_amp: f64,
    vel_depth: f64,
    phase: [f64; 63],
    stage: OStage,
    pos: u64,
    len: u64,
    anchor: f64,
    level: f64,
    key_down: bool,
}

impl OVoice {
    fn env_peek(&self) -> f64 {
        match self.stage {
            OStage::Attack => self.pos as f64 / self.len as f64,
            OStage::Decay => 1.0 + (self.anchor - 1.0) * (self.pos as f64 / self.len as f64),
            OStage::Sustain => self.level,
            OStage::Release => {
                if self.pos >= self.len {
                    0.0
                } else {
                    self.anchor * (1.0 - self.pos as f64 / self.len as f64)
                }
            }
            OStage::Done => 0.0,
        }
    }
}

/// The reference model. Supports parameter automation, note on/off (FIFO
/// per key, no stealing: keep to sixteen notes) and pitch bend.
pub struct Oracle {
    fs: f64,
    target: ParamValues,
    depth: f64,
    ratio: f64,
    offset: f64,
    branch: f64,
    decay: f64,
    dispersion: f64,
    spread: f64,
    gain: f64,
    ratio_rate: f64,
    ratio_amount: f64,
    depth_rate: f64,
    depth_amount: f64,
    ratio_lfo: f64,
    depth_lfo: f64,
    bend_target: [f64; 16],
    bend: [f64; 16],
    voices: Vec<OVoice>,
}

impl Oracle {
    pub fn new(fs: f64, v: &ParamValues) -> Oracle {
        Oracle {
            fs,
            target: *v,
            depth: v.get(P::Depth),
            ratio: v.get(P::Ratio),
            offset: v.get(P::Offset),
            branch: v.get(P::BranchMix),
            decay: v.get(P::Decay),
            dispersion: v.get(P::Dispersion),
            spread: v.get(P::Spread),
            gain: 10f64.powf(v.get(P::GainDb) / 20.0),
            ratio_rate: v.get(P::RatioLfoRate),
            ratio_amount: v.get(P::RatioLfoAmount),
            depth_rate: v.get(P::DepthLfoRate),
            depth_amount: v.get(P::DepthLfoAmount),
            ratio_lfo: 0.0,
            depth_lfo: 0.0,
            bend_target: [0.0; 16],
            bend: [0.0; 16],
            voices: Vec::new(),
        }
    }

    pub fn handle(&mut self, kind: &EventKind) {
        match *kind {
            EventKind::Param { id, plain } => {
                let d = id.desc();
                if plain.is_finite() {
                    self.target.0[id.index()] = plain.clamp(d.min, d.max);
                }
            }
            EventKind::NoteOn { channel, key, velocity, .. } => {
                let v = velocity as f64;
                let sens = self.target.get(P::VelocityAmp);
                self.voices.push(OVoice {
                    channel,
                    key,
                    f0: hz(key as f64),
                    vel_amp: 1.0 - sens + sens * v,
                    vel_depth: self.target.get(P::VelocityDepth) * v,
                    phase: [0.0; 63],
                    stage: OStage::Attack,
                    pos: 0,
                    len: stage(self.target.get(P::Attack), self.fs),
                    anchor: 0.0,
                    level: 0.0,
                    key_down: true,
                });
            }
            EventKind::NoteOff { addr } => {
                let release = stage(self.target.get(P::Release), self.fs);
                if let Some(v) = self.voices.iter_mut().find(|v| v.key_down && v.channel as i16 == addr.channel && v.key as i16 == addr.key)
                {
                    v.key_down = false;
                    let from = v.env_peek();
                    if from <= 0.0 {
                        v.stage = OStage::Done;
                    } else {
                        v.stage = OStage::Release;
                        v.pos = 0;
                        v.len = release;
                        v.anchor = from;
                    }
                }
            }
            EventKind::PitchBend { channel, value } => self.bend_target[channel as usize] = value as f64 * 2.0,
            other => panic!("the oracle does not model {other:?}"),
        }
    }

    /// One stereo output sample.
    pub fn tick(&mut self) -> (f64, f64) {
        let fs = self.fs;
        let k = 1.0 - (-1.0 / (0.010 * fs)).exp();
        let kb = 1.0 - (-1.0 / (0.005 * fs)).exp();
        let t = self.target;
        self.depth = smooth(self.depth, t.get(P::Depth), k);
        self.ratio = smooth(self.ratio, t.get(P::Ratio), k);
        self.offset = smooth(self.offset, t.get(P::Offset), k);
        self.branch = smooth(self.branch, t.get(P::BranchMix), k);
        self.decay = smooth(self.decay, t.get(P::Decay), k);
        self.dispersion = smooth(self.dispersion, t.get(P::Dispersion), k);
        self.spread = smooth(self.spread, t.get(P::Spread), k);
        self.gain = smooth(self.gain, 10f64.powf(t.get(P::GainDb) / 20.0), k);
        self.ratio_rate = smooth(self.ratio_rate, t.get(P::RatioLfoRate), k);
        self.ratio_amount = smooth(self.ratio_amount, t.get(P::RatioLfoAmount), k);
        self.depth_rate = smooth(self.depth_rate, t.get(P::DepthLfoRate), k);
        self.depth_amount = smooth(self.depth_amount, t.get(P::DepthLfoAmount), k);

        let r = (self.ratio + self.ratio_amount * (2.0 * PI * self.ratio_lfo).sin()).clamp(1.1, 3.0);
        let depth_base = self.depth + self.depth_amount * (2.0 * PI * self.depth_lfo).sin();
        self.ratio_lfo = frac(self.ratio_lfo + self.ratio_rate / fs);
        self.depth_lfo = frac(self.depth_lfo + self.depth_rate / fs);
        for c in 0..16 {
            self.bend[c] = smooth(self.bend[c], self.bend_target[c], kb);
        }

        // The recurrence, written out.
        let mut q = [0.0f64; 63];
        let mut w = [0.0f64; 63];
        q[0] = 1.0;
        w[0] = 1.0;
        for i in 0..31 {
            q[2 * i + 1] = r * q[i];
            w[2 * i + 1] = self.decay * (1.0 - self.branch) * w[i];
            q[2 * i + 2] = r * q[i] + self.offset;
            w[2 * i + 2] = self.decay * self.branch * w[i];
        }
        let level = |i: usize| ((i + 1) as f64).log2().floor() as usize;

        let decay_len = stage(t.get(P::DecayTime), fs);
        let sustain = t.get(P::Sustain);
        let (mut out_l, mut out_r) = (0.0, 0.0);
        for v in self.voices.iter_mut() {
            if v.stage == OStage::Done {
                continue;
            }
            let f = v.f0 * 2f64.powf(self.bend[v.channel as usize] / 12.0);
            let depth = (depth_base + v.vel_depth).clamp(0.0, 5.0);
            let gate = |n: usize| if n == 0 { 1.0 } else { (depth - n as f64 + 1.0).clamp(0.0, 1.0) };
            let total: f64 = (0..63).map(|i| w[i] * gate(level(i))).sum();
            let norm = total.max(1.0);
            let (mut l, mut rr) = (0.0, 0.0);
            for i in 0..63 {
                let x = f * q[i] / fs;
                let mask = if x <= 0.40 {
                    1.0
                } else if x >= 0.48 {
                    0.0
                } else {
                    0.5 * (1.0 + (PI * (x - 0.40) / 0.08).cos())
                };
                let amp = w[i] * gate(level(i)) * mask / norm;
                if amp > 0.0 {
                    let pan = self.spread * PATH_PAN[i];
                    let s = amp * (2.0 * PI * (v.phase[i] + self.dispersion * PHASE_OFFSET[i])).sin();
                    l += s * ((1.0 + pan) * PI / 4.0).cos();
                    rr += s * ((1.0 - pan) * PI / 4.0).cos();
                }
                v.phase[i] = frac(v.phase[i] + x);
            }
            // Envelope: value for this sample, then advance.
            let e = v.env_peek();
            match v.stage {
                OStage::Attack => {
                    v.pos += 1;
                    if v.pos >= v.len {
                        v.stage = OStage::Decay;
                        v.pos = 0;
                        v.len = decay_len;
                        v.anchor = sustain;
                    }
                }
                OStage::Decay => {
                    v.pos += 1;
                    if v.pos >= v.len {
                        v.stage = OStage::Sustain;
                        v.level = v.anchor;
                    }
                }
                OStage::Sustain => v.level = smooth(v.level, sustain, k),
                OStage::Release => {
                    if v.pos >= v.len {
                        v.stage = OStage::Done;
                    } else {
                        v.pos += 1;
                    }
                }
                OStage::Done => {}
            }
            out_l += l * e * v.vel_amp;
            out_r += rr * e * v.vel_amp;
        }
        let g = 0.25 * self.gain;
        (ceiling(out_l * g), ceiling(out_r * g))
    }

    /// Renders `frames` samples of `timeline`.
    pub fn render(fs: f64, values: &ParamValues, timeline: &mut Timeline, frames: usize) -> (Vec<f64>, Vec<f64>) {
        let mut o = Oracle::new(fs, values);
        let events = timeline.events().to_vec();
        let mut next = 0;
        let (mut l, mut r) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
        for n in 0..frames {
            while next < events.len() && events[next].0 as usize <= n {
                o.handle(&events[next].1);
                next += 1;
            }
            let (a, b) = o.tick();
            l.push(a);
            r.push(b);
        }
        (l, r)
    }
}

fn ceiling(x: f64) -> f64 {
    let a = x.abs();
    if a <= 0.85 {
        x
    } else {
        (0.85 + 0.14 * (1.0 - (-(a - 0.85) / 0.14).exp())).min(0.99).copysign(x)
    }
}

/// Largest absolute difference between an engine render and the oracle.
pub fn oracle_error(got: &Stereo, want: &(Vec<f64>, Vec<f64>)) -> f64 {
    assert_eq!(got.len(), want.0.len());
    let mut worst = 0.0f64;
    for n in 0..got.len() {
        worst = worst.max((got.l[n] as f64 - want.0[n]).abs()).max((got.r[n] as f64 - want.1[n]).abs());
    }
    worst
}

/// Renders with the engine and with the oracle and returns both and their
/// largest difference.
pub fn against_oracle(fs: f64, values: &ParamValues, timeline: &mut Timeline, frames: usize) -> (Stereo, f64) {
    let (got, _) = mb_core::analysis::render(values, fs, timeline, frames, &[64]);
    let want = Oracle::render(fs, values, timeline, frames);
    let err = oracle_error(&got, &want);
    (got, err)
}

/// The sustained portion of one held note: `frames` samples starting
/// `skip` samples after the note-on.
pub fn held_note(fs: f64, values: &ParamValues, key: u8, velocity: f32, skip: usize, frames: usize) -> Stereo {
    let mut t = Timeline::new();
    t.at(0, EventKind::NoteOn { channel: 0, key, note_id: -1, velocity });
    let (out, log) = mb_core::analysis::render(values, fs, &mut t, skip + frames, &[256]);
    assert_eq!(log.last.faults, 0);
    Stereo { l: out.l[skip..].to_vec(), r: out.r[skip..].to_vec() }
}
