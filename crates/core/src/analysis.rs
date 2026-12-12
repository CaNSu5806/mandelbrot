//! Offline rendering and measurement helpers for tests and tools.
//!
//! Everything here drives the production [`Engine`] through
//! [`Engine::process_block`], the same call the adapters make. Nothing in
//! this module is used on the audio thread; it allocates freely.

use crate::engine::{Engine, Meter, PrepareSpec};
use crate::midi::{EventBuffer, EventKind, NoteAddr, ANY};
use crate::params::{ParamId, ParamValues};
use crate::voice::NoteEnd;
use std::f64::consts::PI;

/// A stereo buffer.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Stereo {
    pub l: Vec<f32>,
    pub r: Vec<f32>,
}

impl Stereo {
    pub fn silence(frames: usize) -> Stereo {
        Stereo { l: vec![0.0; frames], r: vec![0.0; frames] }
    }

    pub fn len(&self) -> usize {
        self.l.len()
    }

    pub fn is_empty(&self) -> bool {
        self.l.is_empty()
    }

    /// Largest magnitude of either channel.
    pub fn peak(&self) -> f32 {
        self.l.iter().chain(self.r.iter()).fold(0.0f32, |m, v| m.max(v.abs()))
    }

    /// RMS over both channels.
    pub fn rms(&self) -> f64 {
        if self.l.is_empty() {
            return 0.0;
        }
        let sum: f64 = self.l.iter().chain(self.r.iter()).map(|v| (*v as f64) * (*v as f64)).sum();
        (sum / (2 * self.l.len()) as f64).sqrt()
    }

    /// `true` if every sample is finite.
    pub fn is_finite(&self) -> bool {
        self.l.iter().chain(self.r.iter()).all(|v| v.is_finite())
    }

    /// Index of the last sample that is not exactly zero, if any.
    pub fn last_nonzero(&self) -> Option<usize> {
        (0..self.l.len()).rev().find(|i| self.l[*i] != 0.0 || self.r[*i] != 0.0)
    }

    /// Largest absolute difference to `other` and the RMS of the difference.
    pub fn difference(&self, other: &Stereo) -> (f32, f64) {
        assert_eq!(self.len(), other.len(), "buffers of different length");
        let mut peak = 0.0f32;
        let mut sum = 0.0f64;
        for (a, b) in self.l.iter().zip(other.l.iter()).chain(self.r.iter().zip(other.r.iter())) {
            let d = a - b;
            peak = peak.max(d.abs());
            sum += (d as f64) * (d as f64);
        }
        (peak, (sum / (2 * self.len().max(1)) as f64).sqrt())
    }

    /// `true` if both channels are bit-identical to `other`'s.
    pub fn bit_equal(&self, other: &Stereo) -> bool {
        let same = |a: &[f32], b: &[f32]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
        same(&self.l, &other.l) && same(&self.r, &other.r)
    }

    /// Mid signal `(L + R) / 2` as `f64`.
    pub fn mono(&self) -> Vec<f64> {
        self.l.iter().zip(self.r.iter()).map(|(a, b)| (*a as f64 + *b as f64) * 0.5).collect()
    }
}

/// An event timeline in absolute samples: the canonical description of a
/// performance, independent of block sizes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timeline {
    events: Vec<(u64, EventKind)>,
    sorted: bool,
}

impl Timeline {
    pub fn new() -> Timeline {
        Timeline::default()
    }

    /// Adds an event at absolute sample `at`. Events at the same sample keep
    /// the order in which they were added.
    pub fn at(&mut self, at: u64, kind: EventKind) -> &mut Self {
        self.events.push((at, kind));
        self.sorted = false;
        self
    }

    /// A MIDI-style note (no note ID): on at `start`, off `length` samples later.
    pub fn note(&mut self, start: u64, length: u64, channel: u8, key: u8, velocity: f32) -> &mut Self {
        self.at(start, EventKind::NoteOn { channel, key, note_id: ANY, velocity });
        self.at(start + length, EventKind::NoteOff { addr: NoteAddr::key(channel, key) })
    }

    /// A note with a host note ID.
    pub fn note_id(&mut self, start: u64, length: u64, channel: u8, key: u8, note_id: i32, velocity: f32) -> &mut Self {
        self.at(start, EventKind::NoteOn { channel, key, note_id, velocity });
        self.at(start + length, EventKind::NoteOff { addr: NoteAddr { channel: channel as i16, key: key as i16, note_id } })
    }

    /// Automation of one parameter (plain value).
    pub fn param(&mut self, at: u64, id: ParamId, plain: f64) -> &mut Self {
        self.at(at, EventKind::Param { id, plain })
    }

    /// A linear automation ramp: one point every `step` samples from `from`
    /// at `start` to `to` at `start + length`.
    pub fn ramp(&mut self, start: u64, length: u64, step: u64, id: ParamId, from: f64, to: f64) -> &mut Self {
        let step = step.max(1);
        let mut t = 0;
        while t < length {
            self.param(start + t, id, from + (to - from) * t as f64 / length as f64);
            t += step;
        }
        self.param(start + length, id, to)
    }

    /// The events in time order (stable for equal times).
    pub fn events(&mut self) -> &[(u64, EventKind)] {
        if !self.sorted {
            self.events.sort_by_key(|e| e.0);
            self.sorted = true;
        }
        &self.events
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Sample of the last event, or 0.
    pub fn end(&self) -> u64 {
        self.events.iter().map(|e| e.0).max().unwrap_or(0)
    }
}

/// What a render produced besides audio.
#[derive(Clone, Debug, Default)]
pub struct RenderLog {
    /// Ended notes with the absolute sample at which each ended.
    pub note_ends: Vec<(u64, NoteEnd)>,
    /// The meter taken after every block.
    pub meters: Vec<Meter>,
    /// The last meter (counters are cumulative).
    pub last: Meter,
    /// Number of blocks whose output was exactly silent.
    pub silent_blocks: usize,
}

/// Renders `frames` samples of `timeline` through `engine`, cut into blocks
/// whose sizes cycle through `partition`. Events are delivered to
/// [`Engine::process_block`] with their offset inside their block.
pub fn render_into(engine: &mut Engine, timeline: &mut Timeline, frames: usize, partition: &[usize]) -> (Stereo, RenderLog) {
    assert!(!partition.is_empty() && partition.iter().all(|n| *n > 0), "block sizes must be positive");
    let mut out = Stereo::silence(frames);
    let mut log = RenderLog::default();
    let mut buffer = EventBuffer::new();
    let events = timeline.events();
    let mut next = 0;
    let mut pos = 0usize;
    let mut block = 0usize;
    while pos < frames {
        let len = partition[block % partition.len()].min(frames - pos);
        block += 1;
        buffer.clear();
        while next < events.len() && (events[next].0 as usize) < pos + len {
            // Events before the start of the render are applied at its first sample.
            let offset = (events[next].0 as usize).saturating_sub(pos);
            buffer.push(offset as u32, events[next].1);
            next += 1;
        }
        engine.process_block(&buffer, &mut out.l[pos..pos + len], &mut out.r[pos..pos + len]);
        engine.drain_note_ends(|end| {
            log.note_ends.push((pos as u64 + end.offset as u64, *end));
            true
        });
        if engine.last_block_silent() {
            log.silent_blocks += 1;
        }
        let meter = engine.take_meter();
        log.meters.push(meter);
        log.last = meter;
        pos += len;
    }
    (out, log)
}

/// Renders a timeline with a fresh engine.
pub fn render(values: &ParamValues, sample_rate: f64, timeline: &mut Timeline, frames: usize, partition: &[usize]) -> (Stereo, RenderLog) {
    let max_block = partition.iter().copied().max().unwrap_or(1).min(crate::engine::MAX_BLOCK);
    let mut engine = Engine::new(PrepareSpec { sample_rate, max_block }, values).expect("a supported sample rate and block size");
    render_into(&mut engine, timeline, frames, partition)
}

/// Deterministic pseudo-random numbers for test event generation
/// (SplitMix64; the same sequence on every platform).
#[derive(Clone, Debug)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..1`.
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform integer in `0..n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n.max(1)
    }

    /// Uniform in `lo..hi`.
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

/// Hann window of `n` points (periodic form).
pub fn hann(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos()).collect()
}

/// Four-term Blackman-Harris window (side lobes below -92 dB).
pub fn blackman_harris(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| {
            let x = 2.0 * PI * i as f64 / n as f64;
            0.35875 - 0.48829 * x.cos() + 0.14128 * (2.0 * x).cos() - 0.01168 * (3.0 * x).cos()
        })
        .collect()
}

/// Amplitude and phase (radians, sine reference at the first sample) of the
/// sinusoid at `freq` hertz in `signal`, by correlating with a
/// Hann-windowed complex exponential at exactly that frequency. Accurate for
/// components at least a few bins (`fs / len`) away from their neighbours.
pub fn tone(signal: &[f64], sample_rate: f64, freq: f64) -> (f64, f64) {
    let n = signal.len();
    let w = hann(n);
    let step = 2.0 * PI * freq / sample_rate;
    let (mut re, mut im, mut norm) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let x = signal[i] * w[i];
        let a = step * i as f64;
        re += x * a.cos();
        im -= x * a.sin();
        norm += w[i];
    }
    let amp = 2.0 * re.hypot(im) / norm;
    // x = A sin(ωn + φ) correlates to (A/2)(sin φ - j cos φ)… → φ = atan2(re, -im).
    (amp, re.atan2(-im))
}

/// In-place radix-2 FFT of `re`/`im` (length a power of two).
pub fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    assert!(n.is_power_of_two() && im.len() == n, "FFT length must be a power of two");
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * PI / len as f64;
        let (wr, wi) = (angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let next = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = next;
            }
        }
        len <<= 1;
    }
}

/// Magnitude spectrum of `signal` (length a power of two) under `window`,
/// scaled so a sinusoid of amplitude A that sits on a bin reads A. Returns
/// bins `0..=n/2`.
pub fn spectrum(signal: &[f64], window: &[f64]) -> Vec<f64> {
    let n = signal.len();
    let mut re: Vec<f64> = signal.iter().zip(window.iter()).map(|(s, w)| s * w).collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    let gain: f64 = window.iter().sum::<f64>() / 2.0;
    (0..=n / 2).map(|k| re[k].hypot(im[k]) / gain).collect()
}

/// Decibels of a linear ratio, floored at -300.
pub fn db(x: f64) -> f64 {
    20.0 * x.max(1.0e-15).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_measures_amplitude_and_phase_of_a_known_sine() {
        let fs = 48_000.0;
        let n = 1 << 15;
        for (freq, amp, phase) in [(440.0, 0.5, 0.0), (1234.567, 0.25, 1.0), (9000.1, 1.0, -2.0)] {
            let x: Vec<f64> = (0..n).map(|i| amp * (2.0 * PI * freq * i as f64 / fs + phase).sin()).collect();
            let (a, p) = tone(&x, fs, freq);
            assert!((a - amp).abs() < 1e-6 * amp.max(1.0), "{freq}: amplitude {a}");
            let d = (p - phase + PI).rem_euclid(2.0 * PI) - PI;
            assert!(d.abs() < 1e-6, "{freq}: phase {p} vs {phase}");
        }
    }

    #[test]
    fn fft_spectrum_finds_bin_centred_tones_at_their_amplitude() {
        let n = 4096;
        let x: Vec<f64> = (0..n)
            .map(|i| 0.7 * (2.0 * PI * 100.0 * i as f64 / n as f64).sin() + 0.1 * (2.0 * PI * 900.0 * i as f64 / n as f64).cos())
            .collect();
        for window in [hann(n), blackman_harris(n)] {
            let s = spectrum(&x, &window);
            assert_eq!(s.len(), n / 2 + 1);
            assert!((s[100] - 0.7).abs() < 1e-9 && (s[900] - 0.1).abs() < 1e-9);
            assert!(s[500] < 1e-9);
        }
        // Blackman-Harris leakage of an off-bin tone is far below -60 dB ten bins away.
        let y: Vec<f64> = (0..n).map(|i| (2.0 * PI * 100.37 * i as f64 / n as f64).sin()).collect();
        let s = spectrum(&y, &blackman_harris(n));
        assert!(db(s[111]) < -90.0 && db(s[89]) < -90.0, "{} {}", db(s[111]), db(s[89]));
    }

    #[test]
    fn timeline_orders_events_stably() {
        let mut t = Timeline::new();
        t.note(10, 5, 0, 60, 1.0);
        t.param(10, ParamId::Ratio, 1.5);
        t.at(0, EventKind::Sustain { channel: 0, down: true });
        let kinds: Vec<u64> = t.events().iter().map(|e| e.0).collect();
        assert_eq!(kinds, vec![0, 10, 10, 15]);
        assert!(matches!(t.events()[1].1, EventKind::NoteOn { .. }), "same-sample events keep insertion order");
        assert!(matches!(t.events()[2].1, EventKind::Param { .. }));
        assert_eq!(t.end(), 15);
        let mut r = Timeline::new();
        r.ramp(0, 100, 25, ParamId::Depth, 0.0, 5.0);
        let pts: Vec<(u64, f64)> = r
            .events()
            .iter()
            .map(|e| match e.1 {
                EventKind::Param { plain, .. } => (e.0, plain),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(pts, vec![(0, 0.0), (25, 1.25), (50, 2.5), (75, 3.75), (100, 5.0)]);
    }

    #[test]
    fn rng_is_the_pinned_sequence() {
        let mut r = Rng(1);
        assert_eq!(r.next_u64(), 0x910A_2DEC_8902_5CC1);
        let mut r = Rng(42);
        for _ in 0..1000 {
            let u = r.unit();
            assert!((0.0..1.0).contains(&u));
            assert!(r.below(7) < 7);
        }
    }
}
