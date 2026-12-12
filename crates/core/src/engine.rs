//! The instrument: parameters, smoothing, the two LFOs, the shared tree
//! tables, the voice bank, output staging and the block timeline.
//!
//! Everything is allocated in [`Engine::new`]. [`Engine::process_block`],
//! [`Engine::render`], [`Engine::handle`] and [`Engine::reset`] never
//! allocate, free, lock, block, log or panic.
//!
//! The engine is a per-sample machine. Events are applied between samples,
//! at their offsets, so the output depends on the event timeline and never
//! on how a host cuts that timeline into blocks.

use crate::envelope::{smooth_step, stage_samples, EnvTargets};
use crate::midi::{EventBuffer, EventKind, BEND_RANGE, CHANNELS};
use crate::osc::{wrap_unit, SineTable};
use crate::params::{flush_tiny, ParamId as P, ParamValues, PARAM_COUNT};
use crate::spectrum::{note_hz, pan_gains_with, TreeParams, LEVELS, MAX_DEPTH, NODES, PATH_PAN, PHASE_OFFSET};
use crate::voice::{quiet, BankStats, NoteEnd, NoteStart, Shared, VoiceBank, MAX_VOICES, STEAL_FADE};
use std::f64::consts::TAU;
use std::fmt;

/// Lowest accepted sample rate in hertz.
pub const MIN_SAMPLE_RATE: f64 = 32_000.0;
/// Highest accepted sample rate in hertz.
pub const MAX_SAMPLE_RATE: f64 = 192_000.0;
/// Largest accepted maximum block size in frames.
pub const MAX_BLOCK: usize = 8192;
/// Time constant of parameter smoothing in seconds.
pub const SMOOTH_SECONDS: f64 = 0.010;
/// Time constant of pitch-bend smoothing in seconds.
pub const BEND_SMOOTH_SECONDS: f64 = 0.005;
/// Fixed gain of every voice before the output gain: 16 voices at full
/// level sum to 4 (12 dB over one), so one note is quieter than a chord.
pub const VOICE_HEADROOM: f32 = 0.25;
/// Below this magnitude the output stage is exactly linear.
pub const CEILING_KNEE: f32 = 0.85;
/// The output never exceeds this magnitude.
pub const CEILING: f32 = 0.99;
/// Range of the effective ratio (the range of the Ratio parameter).
pub const RATIO_MIN: f64 = 1.10;
pub const RATIO_MAX: f64 = 3.00;
/// Longest release in seconds (the range of the Release parameter).
pub const MAX_RELEASE_SECONDS: f64 = 8.0;

/// What the host promised at activation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrepareSpec {
    pub sample_rate: f64,
    /// Largest block the host will ask for, in frames.
    pub max_block: usize,
}

/// Why an engine could not be prepared.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrepareError {
    /// Not a finite rate inside 32 kHz … 192 kHz.
    SampleRate(f64),
    /// Zero, or more than 8192 frames.
    BlockSize(usize),
}

impl fmt::Display for PrepareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrepareError::SampleRate(r) => write!(f, "unsupported sample rate {r} Hz (supported: {MIN_SAMPLE_RATE} to {MAX_SAMPLE_RATE})"),
            PrepareError::BlockSize(n) => write!(f, "unsupported maximum block size {n} (supported: 1 to {MAX_BLOCK})"),
        }
    }
}

impl std::error::Error for PrepareError {}

impl PrepareSpec {
    /// Checks the spec without preparing anything.
    pub fn validate(&self) -> Result<(), PrepareError> {
        if !(self.sample_rate.is_finite() && (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&self.sample_rate)) {
            return Err(PrepareError::SampleRate(self.sample_rate));
        }
        if self.max_block == 0 || self.max_block > MAX_BLOCK {
            return Err(PrepareError::BlockSize(self.max_block));
        }
        Ok(())
    }
}

/// How long sound can continue with no further input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tail {
    /// A key or pedal holds a note: it does not end by itself.
    Infinite,
    /// Nothing is held. A conservative bound: the longest release plus the de-click fade.
    Samples(u64),
}

/// The finite tail at `sample_rate`: 8 s of release plus the 64-sample fade.
pub fn release_tail_samples(sample_rate: f64) -> u64 {
    stage_samples(MAX_RELEASE_SECONDS, sample_rate) as u64 + STEAL_FADE as u64 + 1
}

/// Real measurements of the audio thread since the last [`Engine::take_meter`].
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Meter {
    /// Peak magnitude of the actual output, per channel.
    pub peak_l: f32,
    pub peak_r: f32,
    /// Peak magnitude before the soft ceiling, both channels. Above 0.85
    /// the ceiling was shaping the output.
    pub pre_peak: f32,
    /// Voices sounding now.
    pub voices: u32,
    /// Fundamental of the most recent note including bend, in hertz; 0 before the first note.
    pub fundamental: f32,
    /// Depth now: smoothed value plus LFO, clamped (velocity is per voice and not included).
    pub depth: f32,
    /// Ratio now: smoothed value plus LFO, clamped.
    pub ratio: f32,
    /// Sample rate the engine is running at, in hertz.
    pub sample_rate: f32,
    /// Non-finite samples replaced by silence. Stays 0 with clean input.
    pub faults: u32,
    /// Voices cut to make room.
    pub steals: u32,
    /// Note-ons that found the note ledger full.
    pub ledger_overflows: u32,
    /// Blocks that carried more than the admitted number of events.
    pub event_overflows: u32,
    /// Malformed protocol events dropped.
    pub malformed_events: u32,
    /// Ended notes nobody collected.
    pub note_ends_dropped: u32,
}

/// The output stage: exactly linear up to 0.85, then a smooth knee that
/// approaches 0.99 and never passes it. Odd, monotonic, continuous in value
/// and slope, zero latency.
#[inline]
pub fn soft_ceiling(x: f32) -> f32 {
    let a = x.abs();
    if a <= CEILING_KNEE {
        x
    } else {
        let room = CEILING - CEILING_KNEE;
        let y = CEILING_KNEE + room * (1.0 - (-(a - CEILING_KNEE) / room).exp());
        y.min(CEILING).copysign(x)
    }
}

/// The instrument.
pub struct Engine {
    spec: PrepareSpec,
    inv_fs: f64,
    /// The base patch: what the host and the editor set (plain units).
    values: ParamValues,
    // Smoothed controls.
    depth: f64,
    ratio: f64,
    offset: f64,
    branch: f64,
    decay: f64,
    dispersion: f64,
    spread: f64,
    gain: f64,
    gain_target: f64,
    ratio_rate: f64,
    ratio_amount: f64,
    depth_rate: f64,
    depth_amount: f64,
    /// One-pole coefficients.
    k_smooth: f64,
    k_bend: f64,
    /// LFO phases in cycles.
    ratio_lfo: f64,
    depth_lfo: f64,
    table: SineTable,
    shared: Shared,
    built_tree: TreeParams,
    built_spread: f64,
    built_dispersion: f64,
    bank: VoiceBank,
    bend_target: [f64; CHANNELS],
    bend: [f64; CHANNELS],
    bend_ratio: [f64; CHANNELS],
    /// Bit per channel whose bend is still gliding.
    bend_moving: u16,
    cache: bool,
    // Telemetry.
    peak_l: f32,
    peak_r: f32,
    pre_peak: f32,
    faults: u32,
    /// Set by [`Engine::inject_fault`] (tests only).
    fault_injected: bool,
    event_overflows: u32,
    malformed: u32,
    depth_now: f64,
    ratio_now: f64,
    block_silent: bool,
}

fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

impl Engine {
    /// Prepares an engine for `spec` with the patch `values`. Allocates.
    pub fn new(spec: PrepareSpec, values: &ParamValues) -> Result<Engine, PrepareError> {
        spec.validate()?;
        let fs = spec.sample_rate;
        let mut clean = ParamValues::default();
        for id in P::ALL {
            clean.set(id, values.get(id));
        }
        let mut e = Engine {
            spec,
            inv_fs: 1.0 / fs,
            values: clean,
            depth: 0.0,
            ratio: 0.0,
            offset: 0.0,
            branch: 0.0,
            decay: 0.0,
            dispersion: 0.0,
            spread: 0.0,
            gain: 0.0,
            gain_target: 0.0,
            ratio_rate: 0.0,
            ratio_amount: 0.0,
            depth_rate: 0.0,
            depth_amount: 0.0,
            k_smooth: 1.0 - (-1.0 / (SMOOTH_SECONDS * fs)).exp(),
            k_bend: 1.0 - (-1.0 / (BEND_SMOOTH_SECONDS * fs)).exp(),
            ratio_lfo: 0.0,
            depth_lfo: 0.0,
            table: SineTable::new(),
            shared: Shared::default(),
            built_tree: TreeParams { ratio: f64::NAN, offset: f64::NAN, branch: f64::NAN, decay: f64::NAN },
            built_spread: f64::NAN,
            built_dispersion: f64::NAN,
            bank: VoiceBank::new(),
            bend_target: [0.0; CHANNELS],
            bend: [0.0; CHANNELS],
            bend_ratio: [1.0; CHANNELS],
            bend_moving: 0,
            cache: true,
            peak_l: 0.0,
            peak_r: 0.0,
            pre_peak: 0.0,
            faults: 0,
            fault_injected: false,
            event_overflows: 0,
            malformed: 0,
            depth_now: 0.0,
            ratio_now: 0.0,
            block_silent: true,
        };
        e.snap_controls();
        Ok(e)
    }

    pub fn spec(&self) -> PrepareSpec {
        self.spec
    }

    pub fn sample_rate(&self) -> f64 {
        self.spec.sample_rate
    }

    /// The base patch as the engine holds it.
    pub fn values(&self) -> &ParamValues {
        &self.values
    }

    /// The voices and note ownership, for inspection.
    pub fn bank(&self) -> &VoiceBank {
        &self.bank
    }

    /// Test hook into note ownership (e.g. to move the order counter).
    #[doc(hidden)]
    pub fn bank_mut(&mut self) -> &mut VoiceBank {
        &mut self.bank
    }

    /// Test hook: with `false`, every voice recomputes its tables on every
    /// sample. The output must be identical either way.
    #[doc(hidden)]
    pub fn set_table_caching(&mut self, on: bool) {
        self.cache = on;
    }

    /// Every smoothed control jumps to its target and the tables are rebuilt.
    fn snap_controls(&mut self) {
        let v = &self.values;
        self.depth = v.get(P::Depth);
        self.ratio = v.get(P::Ratio);
        self.offset = v.get(P::Offset);
        self.branch = v.get(P::BranchMix);
        self.decay = v.get(P::Decay);
        self.dispersion = v.get(P::Dispersion);
        self.spread = v.get(P::Spread);
        self.gain_target = db_to_gain(v.get(P::GainDb));
        self.gain = self.gain_target;
        self.ratio_rate = v.get(P::RatioLfoRate);
        self.ratio_amount = v.get(P::RatioLfoAmount);
        self.depth_rate = v.get(P::DepthLfoRate);
        self.depth_amount = v.get(P::DepthLfoAmount);
        self.depth_now = self.depth;
        self.ratio_now = self.ratio;
        self.update_tables(self.ratio);
    }

    /// Sets the base value of a parameter (plain units). Non-finite values
    /// are ignored; finite values are clamped into the range. Takes effect
    /// according to the parameter's [`crate::params::Scope`].
    #[inline]
    pub fn set_param(&mut self, id: P, plain: f64) {
        let Some(v) = id.desc().sanitize_plain(plain) else { return };
        self.values.0[id.index()] = v;
        if id == P::GainDb {
            self.gain_target = db_to_gain(v);
        }
    }

    /// Rebuilds whichever shared tables are stale for the effective ratio
    /// and the smoothed controls. Does nothing when nothing changed.
    #[inline]
    fn update_tables(&mut self, ratio_eff: f64) {
        let tp = TreeParams { ratio: ratio_eff, offset: self.offset, branch: self.branch, decay: self.decay };
        if tp != self.built_tree {
            self.built_tree = tp;
            let s = &mut self.shared;
            s.tree.rebuild(&tp);
            let mut sums = [0.0f32; LEVELS];
            for i in 0..NODES {
                // A weight far below anything audible is exactly zero, so the
                // voices never multiply by a subnormal number.
                let w = quiet(s.tree.w[i] as f32);
                s.w[i] = w;
                sums[crate::spectrum::LEVEL_OF[i] as usize] += w;
            }
            s.level_sum = sums;
            s.epoch = s.epoch.wrapping_add(1);
        }
        if self.spread != self.built_spread {
            self.built_spread = self.spread;
            let table = &self.table;
            for i in 0..NODES {
                let (l, r) = pan_gains_with(self.spread * PATH_PAN[i], |u| table.cos_turns(u) as f64);
                self.shared.pan_l[i] = l as f32;
                self.shared.pan_r[i] = r as f32;
            }
            self.shared.epoch = self.shared.epoch.wrapping_add(1);
        }
        if self.dispersion != self.built_dispersion {
            self.built_dispersion = self.dispersion;
            for i in 0..NODES {
                self.shared.phase_off[i] = flush_tiny(self.dispersion * PHASE_OFFSET[i]);
            }
        }
    }

    fn release_samples(&self) -> u32 {
        stage_samples(self.values.get(P::Release), self.spec.sample_rate)
    }

    /// Applies one event at the current sample position.
    #[inline]
    pub fn handle(&mut self, kind: &EventKind) {
        if !kind.is_well_formed() {
            // Dropped and counted, whatever built it (ADR 0002).
            self.malformed = self.malformed.saturating_add(1);
            return;
        }
        match *kind {
            EventKind::Param { id, plain } => self.set_param(id, plain),
            EventKind::NoteOn { channel, key, note_id, velocity } => {
                let v = flush_tiny(velocity.clamp(0.0, 1.0) as f64);
                let sens = self.values.get(P::VelocityAmp);
                let start = NoteStart {
                    attack_samples: stage_samples(self.values.get(P::Attack), self.spec.sample_rate),
                    base_norm: note_hz(key as f64, 0.0) * self.inv_fs,
                    vel_amp: quiet((1.0 - sens + sens * v) as f32),
                    vel_depth: self.values.get(P::VelocityDepth) * v,
                };
                self.bank.note_on(channel, key, note_id, &start);
            }
            EventKind::NoteOff { addr } => {
                let n = self.release_samples();
                self.bank.note_off(&addr, n);
            }
            EventKind::NoteChoke { addr } => self.bank.choke(&addr),
            EventKind::PitchBend { channel, value } => {
                let c = channel as usize & (CHANNELS - 1);
                self.bend_target[c] = flush_tiny(value.clamp(-1.0, 1.0) as f64) * BEND_RANGE;
                self.bend_moving |= 1 << c;
            }
            EventKind::Sustain { channel, down } => {
                let n = self.release_samples();
                self.bank.set_sustain(channel, down, n);
            }
            EventKind::AllNotesOff { channel } => {
                let n = self.release_samples();
                self.bank.all_notes_off(channel, n);
            }
            EventKind::AllSoundOff { channel } => self.bank.all_sound_off(channel),
            EventKind::ResetControllers { channel } => {
                let c = channel as usize & (CHANNELS - 1);
                self.bend_target[c] = 0.0;
                self.bend_moving |= 1 << c;
                let n = self.release_samples();
                self.bank.set_sustain(channel, false, n);
            }
        }
    }

    /// One sample of everything.
    #[inline]
    fn tick(&mut self) -> (f32, f32) {
        // Controls move first; the sample is rendered with the new values.
        let (v, k) = (&self.values, self.k_smooth);
        self.depth = smooth_step(self.depth, v.get(P::Depth), k);
        self.ratio = smooth_step(self.ratio, v.get(P::Ratio), k);
        self.offset = smooth_step(self.offset, v.get(P::Offset), k);
        self.branch = smooth_step(self.branch, v.get(P::BranchMix), k);
        self.decay = smooth_step(self.decay, v.get(P::Decay), k);
        self.dispersion = smooth_step(self.dispersion, v.get(P::Dispersion), k);
        self.spread = smooth_step(self.spread, v.get(P::Spread), k);
        self.gain = smooth_step(self.gain, self.gain_target, k);
        self.ratio_rate = smooth_step(self.ratio_rate, v.get(P::RatioLfoRate), k);
        self.ratio_amount = smooth_step(self.ratio_amount, v.get(P::RatioLfoAmount), k);
        self.depth_rate = smooth_step(self.depth_rate, v.get(P::DepthLfoRate), k);
        self.depth_amount = smooth_step(self.depth_amount, v.get(P::DepthLfoAmount), k);

        // The LFOs run on the sample clock whether or not anything sounds.
        // Exact sines here, not the table: an error in the ratio is a
        // frequency error, and frequency errors accumulate as phase. The
        // sine is skipped only when its amount is exactly zero.
        let ratio_eff = if self.ratio_amount != 0.0 {
            (self.ratio + self.ratio_amount * (TAU * self.ratio_lfo).sin()).clamp(RATIO_MIN, RATIO_MAX)
        } else {
            self.ratio
        };
        let depth_base = if self.depth_amount != 0.0 { self.depth + self.depth_amount * (TAU * self.depth_lfo).sin() } else { self.depth };
        self.ratio_lfo = wrap_unit(self.ratio_lfo + self.ratio_rate * self.inv_fs);
        self.depth_lfo = wrap_unit(self.depth_lfo + self.depth_rate * self.inv_fs);
        self.ratio_now = ratio_eff;
        self.depth_now = depth_base;

        self.update_tables(ratio_eff);

        if self.bend_moving != 0 {
            for c in 0..CHANNELS {
                if self.bend_moving & (1 << c) != 0 {
                    self.bend[c] = smooth_step(self.bend[c], self.bend_target[c], self.k_bend);
                    self.bend_ratio[c] = (self.bend[c] / 12.0).exp2();
                    if self.bend[c] == self.bend_target[c] {
                        self.bend_moving &= !(1 << c);
                    }
                }
            }
        }

        if !self.bank.is_sounding() {
            // Exact silence when nothing plays.
            self.bank.now = self.bank.now.wrapping_add(1);
            return (0.0, 0.0);
        }
        let env = EnvTargets {
            decay_samples: stage_samples(self.values.get(P::DecayTime), self.spec.sample_rate),
            sustain: self.values.get(P::Sustain),
            smooth: self.k_smooth,
        };
        let (l, r) = self.bank.render(&self.shared, &self.table, &self.bend_ratio, depth_base, &env, self.cache);
        let g = VOICE_HEADROOM * self.gain as f32;
        let (pl, pr) = (l * g, r * g);
        if !(pl.is_finite() && pr.is_finite()) || std::mem::take(&mut self.fault_injected) {
            // A fault, never expected with admitted input: silence, every
            // voice ended (and reported as ended at this sample), and a count.
            self.faults = self.faults.saturating_add(1);
            self.bank.panic();
            self.bank.now = self.bank.now.wrapping_add(1);
            return (0.0, 0.0);
        }
        self.bank.now = self.bank.now.wrapping_add(1);
        self.pre_peak = self.pre_peak.max(pl.abs()).max(pr.abs());
        let (ol, or) = (soft_ceiling(pl), soft_ceiling(pr));
        self.peak_l = self.peak_l.max(ol.abs());
        self.peak_r = self.peak_r.max(or.abs());
        if ol != 0.0 || or != 0.0 {
            self.block_silent = false;
        }
        (ol, or)
    }

    /// Renders `left.len()` samples (the shorter of the two slices) with no
    /// events. The output replaces what the buffers held.
    #[inline]
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (a, b) = self.tick();
            *l = a;
            *r = b;
        }
    }

    /// Processes one block: every event is applied before the sample at its
    /// offset, in buffer order for equal offsets. Events must be ordered by
    /// offset; one that claims a position behind the cursor is applied at
    /// the cursor, one past the end of the block after its last sample. A
    /// block of zero frames applies its events and renders nothing.
    ///
    /// An overflowed buffer (more than [`crate::midi::MAX_EVENTS`] events)
    /// fails closed: the patch takes every automated parameter's final
    /// value, all notes, pedals and bends are reset, the block is exact
    /// silence and [`Meter::event_overflows`] counts it.
    pub fn process_block(&mut self, events: &EventBuffer, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        self.block_silent = true;
        self.bank.now = 0;
        self.bank.rebase_note_ends();
        self.malformed = self.malformed.saturating_add(events.malformed());
        if events.overflowed() {
            self.event_overflows = self.event_overflows.saturating_add(1);
            for e in events.events() {
                if let EventKind::Param { id, plain } = e.kind {
                    self.set_param(id, plain);
                }
            }
            for (i, last) in events.overflow_finals().iter().enumerate() {
                if let Some(plain) = last {
                    self.set_param(P::ALL[i], *plain);
                }
            }
            self.clear_performance();
            // Nothing sounds, so this is exact silence; the control
            // timeline (smoothers, LFOs) still advances by the block.
            self.render(left, right);
            return;
        }
        let mut cursor = 0usize;
        for e in events.events() {
            let at = (e.offset as usize).min(frames);
            if at > cursor {
                self.render(&mut left[cursor..at], &mut right[cursor..at]);
                cursor = at;
            }
            self.handle(&e.kind);
        }
        if cursor < frames {
            self.render(&mut left[cursor..], &mut right[cursor..]);
        }
    }

    /// Number of subnormal amplitudes inside the voices (always zero; a
    /// test hook for the denormal guarantee).
    #[doc(hidden)]
    pub fn subnormal_amplitudes(&self) -> usize {
        self.bank.subnormal_amplitudes() + self.shared.w.iter().filter(|w| w.is_subnormal()).count()
    }

    /// Test hook: the next sample that has voices to render is treated as a
    /// non-finite result, so the fault path (which admitted input never
    /// reaches) can be tested.
    #[doc(hidden)]
    pub fn inject_fault(&mut self) {
        self.fault_injected = true;
    }

    /// `true` if every sample of the last [`process_block`](Self::process_block) was exactly zero.
    pub fn last_block_silent(&self) -> bool {
        self.block_silent
    }

    /// Overload: drops all notes, tails, pedals and bends at once. Every
    /// voice that ends this way is reported as ended, and note ends still
    /// waiting for the host are kept.
    fn clear_performance(&mut self) {
        self.bank.panic();
        self.clear_bends();
    }

    fn clear_bends(&mut self) {
        self.bend_target = [0.0; CHANNELS];
        self.bend = [0.0; CHANNELS];
        self.bend_ratio = [1.0; CHANNELS];
        self.bend_moving = 0;
    }

    /// Host reset: voices, tails, controllers, the note ledger, ages and
    /// all phases (voices and LFOs) are cleared at once and every smoothed
    /// control jumps to its target. The patch is kept. No de-click: a reset
    /// is a discontinuity by definition.
    pub fn reset(&mut self) {
        // The host asked for this, so it knows every note is gone: pending
        // note ends are discarded with everything else.
        self.bank.reset();
        self.clear_bends();
        self.ratio_lfo = 0.0;
        self.depth_lfo = 0.0;
        self.snap_controls();
        self.block_silent = true;
    }

    /// Replaces the whole patch (state restore) at a block boundary. Every
    /// control jumps to the restored value, the LFOs restart at phase zero,
    /// pedals and bends are cleared, and sounding voices are cut through
    /// their 64-sample de-click tails (and reported as ended).
    pub fn restore(&mut self, values: &ParamValues) {
        for id in P::ALL {
            self.set_param(id, values.get(id));
        }
        self.bank.choke_all();
        self.bend_target = [0.0; CHANNELS];
        self.bend = [0.0; CHANNELS];
        self.bend_ratio = [1.0; CHANNELS];
        self.bend_moving = 0;
        self.ratio_lfo = 0.0;
        self.depth_lfo = 0.0;
        self.snap_controls();
    }

    /// See [`Tail`].
    pub fn tail(&self) -> Tail {
        if self.bank.any_held() {
            Tail::Infinite
        } else {
            Tail::Samples(release_tail_samples(self.spec.sample_rate))
        }
    }

    /// Hands ended notes to `sink`; see [`VoiceBank::drain_note_ends`].
    #[inline]
    pub fn drain_note_ends(&mut self, sink: impl FnMut(&NoteEnd) -> bool) {
        self.bank.drain_note_ends(sink);
    }

    /// Voices sounding now.
    pub fn active_voices(&self) -> usize {
        self.bank.active_voices()
    }

    /// Partials evaluated on the last sample across all voices, and the
    /// candidates of the sounding voices (63 each).
    pub fn partial_load(&self) -> (usize, usize) {
        let mut sounding = 0;
        let mut voices = 0;
        for v in self.bank.voices.iter().filter(|v| !v.is_idle()) {
            sounding += v.sounding_partials();
            voices += 1;
        }
        (sounding, voices * NODES)
    }

    /// Effective controls right now: `(depth, ratio)`, LFOs included.
    pub fn effective(&self) -> (f64, f64) {
        (self.depth_now.clamp(0.0, MAX_DEPTH), self.ratio_now)
    }

    /// Reads the meter and starts a new peak window. O(1) apart from one
    /// pass over the sixteen voices.
    pub fn take_meter(&mut self) -> Meter {
        let BankStats { steals, ledger_overflows, note_ends_dropped } = self.bank.stats;
        let fundamental = match self.bank.last_note {
            Some((channel, key)) => note_hz(key as f64, self.bend[channel as usize & (CHANNELS - 1)]) as f32,
            None => 0.0,
        };
        let m = Meter {
            peak_l: self.peak_l,
            peak_r: self.peak_r,
            pre_peak: self.pre_peak,
            voices: self.bank.active_voices().min(MAX_VOICES) as u32,
            fundamental,
            depth: self.depth_now.clamp(0.0, MAX_DEPTH) as f32,
            ratio: self.ratio_now as f32,
            sample_rate: self.spec.sample_rate as f32,
            faults: self.faults,
            steals,
            ledger_overflows,
            event_overflows: self.event_overflows,
            malformed_events: self.malformed,
            note_ends_dropped,
        };
        self.peak_l = 0.0;
        self.peak_r = 0.0;
        self.pre_peak = 0.0;
        m
    }
}

/// Number of patch parameters, re-exported for adapters that size arrays.
pub const PARAMS: usize = PARAM_COUNT;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceiling_is_linear_then_bounded_odd_monotonic_and_smooth() {
        for k in 0..=850 {
            let x = k as f32 / 1000.0;
            assert_eq!(soft_ceiling(x), x);
            assert_eq!(soft_ceiling(-x), -x);
        }
        let mut last = soft_ceiling(0.85);
        let mut last_slope = 1.0f32;
        for k in 1..=40_000 {
            let x = 0.85 + k as f32 * 0.0005;
            let y = soft_ceiling(x);
            assert!(y >= last, "monotonic at {x}");
            assert!(y <= CEILING, "bounded at {x}: {y}");
            assert_eq!(soft_ceiling(-x), -y, "odd");
            let slope = (y - last) / 0.0005;
            assert!(slope <= last_slope + 2e-3, "slope never grows: {slope} after {last_slope} at {x}");
            last = y;
            last_slope = slope.max(0.0);
        }
        // Slope is continuous through the knee: just above it the curve still tracks the line.
        assert!((soft_ceiling(0.851) - 0.851).abs() < 1e-5);
        assert_eq!(soft_ceiling(1.0e9), CEILING);
        assert_eq!(soft_ceiling(f32::INFINITY), CEILING);
        assert_eq!(soft_ceiling(f32::NEG_INFINITY), -CEILING);
    }

    #[test]
    fn prepare_accepts_the_documented_rates_and_blocks_only() {
        let v = ParamValues::default();
        for rate in [32_000.0, 44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0, 50_000.0] {
            for block in [1, 64, 8192] {
                assert!(Engine::new(PrepareSpec { sample_rate: rate, max_block: block }, &v).is_ok(), "{rate} {block}");
            }
        }
        for rate in [0.0, 8_000.0, 31_999.9, 192_000.1, 384_000.0, -48_000.0, f64::NAN, f64::INFINITY] {
            assert!(matches!(Engine::new(PrepareSpec { sample_rate: rate, max_block: 64 }, &v), Err(PrepareError::SampleRate(_))));
        }
        for block in [0, 8193, usize::MAX] {
            assert_eq!(
                Engine::new(PrepareSpec { sample_rate: 48_000.0, max_block: block }, &v).err(),
                Some(PrepareError::BlockSize(block))
            );
        }
        assert!(PrepareError::SampleRate(1.0).to_string().contains("sample rate"));
    }

    #[test]
    fn tail_constants() {
        assert_eq!(release_tail_samples(48_000.0), 384_000 + 64 + 1);
        let e = Engine::new(PrepareSpec { sample_rate: 48_000.0, max_block: 64 }, &ParamValues::default()).unwrap();
        assert_eq!(e.tail(), Tail::Samples(384_065));
    }
}
