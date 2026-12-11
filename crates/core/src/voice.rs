//! Voices and note ownership (TDD §4, ADR 0002).
//!
//! [`VoiceBank`] owns the sixteen voices, the bounded ledger of logical
//! note-ons, the per-channel sustain pedals and the queue of ended notes. It
//! is the single implementation of "which note does this event mean":
//!
//! * A **note-on** always starts a new voice: the first idle slot, else the
//!   quietest voice that is already releasing (ties: the oldest), else the
//!   oldest voice. A stolen voice hands its last output sample to a 64-sample
//!   linear fade in the same slot, so the cut does not click.
//! * A **note-off** that names channel and key ends one logical note: the
//!   oldest still-held note-on that matches (FIFO), by note ID when one is
//!   given. If that note's voice was stolen in the meantime the off consumes
//!   the ledger entry and touches nothing else, so a late off can never
//!   release a newer note. An off with a wildcard channel or key applies to
//!   every held note it matches.
//! * The **sustain pedal** of a channel defers key-ups of that channel only.
//! * A **choke** ends every matching voice at once, pedal or not.

use crate::envelope::{Adsr, EnvTargets, Stage};
use crate::midi::{NoteAddr, CHANNELS, MAX_EVENTS};
use crate::osc::{wrap_unit, SineTable};
use crate::spectrum::{depth_gate, mask_with, Tree, LEVELS, LEVEL_OF, NODES};

/// Polyphony.
pub const MAX_VOICES: usize = 16;
/// Length of the de-click fade of a stolen or choked voice, in samples.
pub const STEAL_FADE: u32 = 64;
/// Logical note-ons the ledger can hold (keys down, or held by a pedal).
pub const LEDGER_CAPACITY: usize = 128;
/// Ended notes kept for the adapter between two drains.
pub const NOTE_END_CAPACITY: usize = MAX_EVENTS + MAX_VOICES;

const NO_VOICE: u8 = u8::MAX;

/// Amplitudes below this (-400 dBFS) are exactly zero.
///
/// A partial that quiet is some 250 dB below the resolution of the 32-bit
/// output, so leaving it out changes no sample; keeping it would mean
/// arithmetic on subnormal numbers once a weight decays far enough (Decay
/// or Branch Mix gliding to 0), which some processors execute a hundred
/// times slower. The floor is far enough above the smallest normal number
/// (1.2e-38) that the products in the voice loop stay normal too.
pub const QUIET: f32 = 1.0e-20;

/// `0.0` for an amplitude below [`QUIET`], otherwise `a` unchanged.
#[inline(always)]
pub fn quiet(a: f32) -> f32 {
    if a.abs() < QUIET {
        0.0
    } else {
        a
    }
}

/// Per-sample tables every voice reads: the tree, its level sums, the pans
/// and the phase offsets for the current (smoothed, modulated) controls.
#[derive(Clone, Debug)]
pub struct Shared {
    pub tree: Tree,
    /// Nominal gains as `f32`.
    pub w: [f32; NODES],
    /// Sum of the nominal gains of each level.
    pub level_sum: [f32; LEVELS],
    pub pan_l: [f32; NODES],
    pub pan_r: [f32; NODES],
    /// `dispersion * PHASE_OFFSET`, in cycles.
    pub phase_off: [f64; NODES],
    /// Changes whenever `tree`, `w`, `level_sum` or the pans change.
    pub epoch: u64,
}

impl Default for Shared {
    fn default() -> Self {
        Shared {
            tree: Tree { q: [0.0; NODES], w: [0.0; NODES] },
            w: [0.0; NODES],
            level_sum: [0.0; LEVELS],
            pan_l: [0.0; NODES],
            pan_r: [0.0; NODES],
            phase_off: [0.0; NODES],
            epoch: 0,
        }
    }
}

/// A note the plugin has finished playing (release ended, stolen or choked).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteEnd {
    /// Sample offset inside the block in which it ended.
    pub offset: u32,
    pub channel: u8,
    pub key: u8,
    /// `-1` when the note-on carried no ID.
    pub note_id: i32,
}

/// What a new note reads from the patch at note-on.
#[derive(Clone, Copy, Debug)]
pub struct NoteStart {
    pub attack_samples: u32,
    /// Fundamental at bend 0, divided by the sample rate.
    pub base_norm: f64,
    /// Amplitude factor from velocity: `1 - s + s*v`.
    pub vel_amp: f32,
    /// Depth added by velocity: `velocity_depth * v`.
    pub vel_depth: f64,
}

/// One voice: 63 phase accumulators, an envelope and a de-click tail.
#[derive(Clone, Debug)]
pub struct Voice {
    pub env: Adsr,
    pub channel: u8,
    pub key: u8,
    pub note_id: i32,
    /// Order of the note-on (larger is newer).
    pub age: u32,
    base_norm: f64,
    vel_amp: f32,
    vel_depth: f64,
    /// Base phase of every candidate partial in cycles, `0..1`.
    phase: [f64; NODES],
    /// Phase increment per sample (`f * q / fs`).
    inc: [f64; NODES],
    /// Left and right amplitude of the `k`-th sounding partial.
    amp_l: [f32; NODES],
    amp_r: [f32; NODES],
    /// Tree index of the `k`-th sounding partial (non-zero amplitude).
    sounding: [u8; NODES],
    sounding_n: usize,
    seen_epoch: u64,
    seen_norm: f64,
    seen_depth: f64,
    /// Output of the last rendered sample.
    last: (f32, f32),
    tail_start: (f32, f32),
    tail_now: (f32, f32),
    tail_left: u32,
}

impl Default for Voice {
    fn default() -> Self {
        Voice {
            env: Adsr::default(),
            channel: 0,
            key: 0,
            note_id: -1,
            age: 0,
            base_norm: 0.0,
            vel_amp: 0.0,
            vel_depth: 0.0,
            phase: [0.0; NODES],
            inc: [0.0; NODES],
            amp_l: [0.0; NODES],
            amp_r: [0.0; NODES],
            sounding: [0; NODES],
            sounding_n: 0,
            seen_epoch: u64::MAX,
            seen_norm: f64::NAN,
            seen_depth: f64::NAN,
            last: (0.0, 0.0),
            tail_start: (0.0, 0.0),
            tail_now: (0.0, 0.0),
            tail_left: 0,
        }
    }
}

impl Voice {
    #[inline]
    pub fn is_idle(&self) -> bool {
        self.env.is_idle()
    }

    #[inline]
    pub fn tail_active(&self) -> bool {
        self.tail_left > 0
    }

    /// Current level used to pick the quietest releasing voice.
    #[inline]
    pub fn level(&self) -> f64 {
        self.env.peek() * self.vel_amp as f64
    }

    /// Partials currently evaluated (non-zero amplitude).
    #[inline]
    pub fn sounding_partials(&self) -> usize {
        self.sounding_n
    }

    /// Base phases, for tests of phase continuity.
    pub fn phases(&self) -> &[f64; NODES] {
        &self.phase
    }

    fn start(&mut self, channel: u8, key: u8, note_id: i32, age: u32, s: &NoteStart) {
        self.env.note_on(s.attack_samples);
        self.channel = channel;
        self.key = key;
        self.note_id = note_id;
        self.age = age;
        self.base_norm = s.base_norm;
        self.vel_amp = s.vel_amp;
        self.vel_depth = s.vel_depth;
        // A reused slot inherits nothing: phases start at zero.
        self.phase = [0.0; NODES];
        self.seen_epoch = u64::MAX;
        self.seen_norm = f64::NAN;
        self.seen_depth = f64::NAN;
        self.last = (0.0, 0.0);
    }

    /// Ends the voice at once and moves what it was playing into the
    /// de-click tail. If a tail is already fading in this slot the two are
    /// combined; there is one tail per slot, however often it is stolen.
    fn cut(&mut self) {
        let carried = if self.tail_left > 0 { self.tail_now } else { (0.0, 0.0) };
        self.tail_start = (self.last.0 + carried.0, self.last.1 + carried.1);
        self.tail_now = self.tail_start;
        self.tail_left = STEAL_FADE;
        self.last = (0.0, 0.0);
        self.env.kill();
    }

    /// Next sample of the de-click tail: a linear fade that reaches exactly
    /// zero on its 64th sample.
    #[inline]
    fn tail_next(&mut self) -> (f32, f32) {
        self.tail_left -= 1;
        let g = self.tail_left as f32 / STEAL_FADE as f32;
        self.tail_now = (self.tail_start.0 * g, self.tail_start.1 * g);
        self.tail_now
    }

    /// Recomputes increments and amplitudes for the current controls.
    #[inline]
    fn refresh(&mut self, shared: &Shared, table: &SineTable, norm: f64, depth: f64) {
        let mut gate = [0.0f32; LEVELS];
        let mut sum = 0.0f32;
        for n in 0..LEVELS {
            gate[n] = quiet(depth_gate(n, depth) as f32);
            sum += gate[n] * shared.level_sum[n];
        }
        // Normalize by max(1, Σ w·g) taken before the mask (TDD §3.2).
        let inv = 1.0 / sum.max(1.0);
        let mut count = 0;
        for i in 0..NODES {
            let inc = norm * shared.tree.q[i];
            self.inc[i] = inc;
            let weight = shared.w[i] * gate[LEVEL_OF[i] as usize];
            let amp = if weight > 0.0 { weight * inv * mask_with(inc, |u| table.cos_turns(u) as f64) as f32 } else { 0.0 };
            // Below the floor a channel's amplitude is exactly zero (see
            // `QUIET`); a partial with nothing on either side is not summed.
            let (l, r) = (quiet(amp * shared.pan_l[i]), quiet(amp * shared.pan_r[i]));
            if l > 0.0 || r > 0.0 {
                // Compact: entry `count` belongs to partial `i`.
                self.amp_l[count] = l;
                self.amp_r[count] = r;
                self.sounding[count] = i as u8;
                count += 1;
            }
        }
        self.sounding_n = count;
        self.seen_epoch = shared.epoch;
        self.seen_norm = norm;
        self.seen_depth = depth;
    }

    /// Renders one sample of this voice (envelope and velocity applied,
    /// before headroom and output gain) and advances every phase.
    ///
    /// `bend_ratio` is `2^(bend/12)` of the voice's channel, `depth_base`
    /// the smoothed depth plus the depth LFO. With `cache` off the tables
    /// are recomputed every sample (the reference the cached path must match).
    #[inline]
    pub fn render(
        &mut self,
        shared: &Shared,
        table: &SineTable,
        bend_ratio: f64,
        depth_base: f64,
        env: &EnvTargets,
        cache: bool,
    ) -> (f32, f32) {
        let norm = self.base_norm * bend_ratio;
        let depth = (depth_base + self.vel_depth).clamp(0.0, crate::spectrum::MAX_DEPTH);
        if !cache || self.seen_epoch != shared.epoch || self.seen_norm != norm || self.seen_depth != depth {
            self.refresh(shared, table, norm, depth);
        }
        // Three passes over the sounding partials so each stays simple
        // enough to run several partials at a time: table positions, table
        // reads, then a four-lane sum (the summation order is fixed: lane
        // `k % 4`, lanes combined as (0 + 1) + (2 + 3)).
        let n = self.sounding_n;
        let mut index = [0u16; NODES];
        let mut frac = [0.0f32; NODES];
        for k in 0..n {
            let i = self.sounding[k] as usize;
            let (whole, f) = SineTable::position(self.phase[i] + shared.phase_off[i]);
            index[k] = whole;
            frac[k] = f;
        }
        let mut sine = [0.0f32; NODES];
        for k in 0..n {
            sine[k] = table.at(index[k], frac[k]);
        }
        let mut acc_l = [0.0f32; 4];
        let mut acc_r = [0.0f32; 4];
        let mut k = 0;
        while k + 4 <= n {
            for j in 0..4 {
                acc_l[j] += sine[k + j] * self.amp_l[k + j];
                acc_r[j] += sine[k + j] * self.amp_r[k + j];
            }
            k += 4;
        }
        for j in 0..n - k {
            acc_l[j] += sine[k + j] * self.amp_l[k + j];
            acc_r[j] += sine[k + j] * self.amp_r[k + j];
        }
        let l = (acc_l[0] + acc_l[1]) + (acc_l[2] + acc_l[3]);
        let r = (acc_r[0] + acc_r[1]) + (acc_r[2] + acc_r[3]);
        // Every candidate advances, sounding or not, so a partial that the
        // depth gate or the mask lets back in is where it would have been.
        for i in 0..NODES {
            self.phase[i] = wrap_unit(self.phase[i] + self.inc[i]);
        }
        let e = self.env.next(env) as f32 * self.vel_amp;
        self.last = (l * e, r * e);
        self.last
    }
}

/// One logical note-on that has not been fully released yet.
#[derive(Clone, Copy, Debug)]
struct Held {
    /// Order of the note-on.
    age: u32,
    channel: u8,
    key: u8,
    note_id: i32,
    /// The key is still down (no note-off yet).
    key_down: bool,
    /// Slot of the voice that plays it, or `NO_VOICE` if it was stolen.
    voice: u8,
}

/// Counters for conditions that are handled but worth knowing about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BankStats {
    /// Voices cut to make room for a new note.
    pub steals: u32,
    /// Note-ons that found the ledger full (a channel or global panic followed).
    pub ledger_overflows: u32,
    /// Ended notes discarded because nobody drained the queue.
    pub note_ends_dropped: u32,
}

/// The sixteen voices and everything that decides who owns them.
#[derive(Debug)]
pub struct VoiceBank {
    pub voices: [Voice; MAX_VOICES],
    ledger: [Option<Held>; LEDGER_CAPACITY],
    held: usize,
    sustain: [bool; CHANNELS],
    next_age: u32,
    ends: Vec<NoteEnd>,
    /// Sample offset stamped on ended notes.
    pub now: u32,
    pub stats: BankStats,
    /// Channel and key of the most recent note-on.
    pub last_note: Option<(u8, u8)>,
}

impl Default for VoiceBank {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceBank {
    /// Allocates the bank. Not for the audio thread.
    pub fn new() -> VoiceBank {
        VoiceBank {
            voices: std::array::from_fn(|_| Voice::default()),
            ledger: [None; LEDGER_CAPACITY],
            held: 0,
            sustain: [false; CHANNELS],
            next_age: 0,
            ends: Vec::with_capacity(NOTE_END_CAPACITY),
            now: 0,
            stats: BankStats::default(),
            last_note: None,
        }
    }

    /// Voices that are not idle.
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| !v.is_idle()).count()
    }

    /// `true` if any voice or de-click tail still produces output.
    #[inline]
    pub fn is_sounding(&self) -> bool {
        self.voices.iter().any(|v| !v.is_idle() || v.tail_active())
    }

    /// `true` while a key is down or a pedal holds a note: the sound does
    /// not end by itself.
    pub fn any_held(&self) -> bool {
        self.held > 0 || self.voices.iter().any(|v| !v.is_idle() && v.env.stage() != Stage::Release)
    }

    /// Logical notes in the ledger.
    pub fn held_notes(&self) -> usize {
        self.held
    }

    pub fn sustain_down(&self, channel: u8) -> bool {
        self.sustain[channel as usize & (CHANNELS - 1)]
    }

    fn push_end(&mut self, channel: u8, key: u8, note_id: i32) {
        if self.ends.len() >= NOTE_END_CAPACITY {
            // Nobody is draining. Keep the newest: drop the oldest entry.
            self.ends.remove(0);
            self.stats.note_ends_dropped = self.stats.note_ends_dropped.saturating_add(1);
        }
        self.ends.push(NoteEnd { offset: self.now, channel, key, note_id });
    }

    /// Hands ended notes to `sink` in order. `sink` returns `false` to
    /// refuse one (a full host queue): that one and the rest stay queued.
    pub fn drain_note_ends(&mut self, mut sink: impl FnMut(&NoteEnd) -> bool) {
        let mut taken = 0;
        for end in self.ends.iter() {
            if !sink(end) {
                break;
            }
            taken += 1;
        }
        self.ends.drain(..taken);
    }

    /// Ended notes waiting to be drained.
    pub fn pending_note_ends(&self) -> usize {
        self.ends.len()
    }

    /// Re-stamps queued ends to offset 0 (they are reported in a later block).
    pub fn rebase_note_ends(&mut self) {
        for e in self.ends.iter_mut() {
            e.offset = 0;
        }
    }

    /// Next note order number. When the counter would wrap, the live ages
    /// (at most 16 voices and 128 ledger entries) are renumbered `0..n` in
    /// the same order first, so "older" stays meaningful forever.
    fn take_age(&mut self) -> u32 {
        if self.next_age == u32::MAX {
            self.renumber_ages();
        }
        let age = self.next_age;
        self.next_age += 1;
        age
    }

    fn renumber_ages(&mut self) {
        let rank = |bank: &VoiceBank, age: u32| -> u32 {
            let voices = bank.voices.iter().filter(|v| !v.is_idle() && v.age < age).count();
            let stolen = bank.ledger.iter().flatten().filter(|h| h.voice == NO_VOICE && h.age < age).count();
            (voices + stolen) as u32
        };
        let mut voice_ages = [0u32; MAX_VOICES];
        for (i, v) in self.voices.iter().enumerate() {
            voice_ages[i] = rank(self, v.age);
        }
        let mut ledger_ages = [0u32; LEDGER_CAPACITY];
        for (i, h) in self.ledger.iter().enumerate() {
            if let Some(h) = h {
                ledger_ages[i] = rank(self, h.age);
            }
        }
        let mut top = 0;
        for (v, age) in self.voices.iter_mut().zip(voice_ages) {
            if !v.is_idle() {
                v.age = age;
                top = top.max(age + 1);
            }
        }
        for (h, age) in self.ledger.iter_mut().zip(ledger_ages) {
            if let Some(h) = h {
                h.age = age;
                top = top.max(age + 1);
            }
        }
        self.next_age = top;
    }

    /// Test hook: moves the order counter (to exercise the wrap).
    #[doc(hidden)]
    pub fn set_next_age(&mut self, age: u32) {
        self.next_age = age;
    }

    #[doc(hidden)]
    pub fn next_age(&self) -> u32 {
        self.next_age
    }

    fn ledger_remove(&mut self, index: usize) {
        if self.ledger[index].take().is_some() {
            self.held -= 1;
        }
    }

    /// Cuts the voice in `slot` (steal or choke): note end, de-click tail,
    /// and the ledger entry that pointed at it loses its voice.
    fn cut_voice(&mut self, slot: usize) {
        let (channel, key, note_id) = (self.voices[slot].channel, self.voices[slot].key, self.voices[slot].note_id);
        self.voices[slot].cut();
        self.push_end(channel, key, note_id);
        for i in 0..LEDGER_CAPACITY {
            if let Some(h) = &mut self.ledger[i] {
                if h.voice == slot as u8 {
                    h.voice = NO_VOICE;
                    // A pedal-held note without a voice has nothing left to do.
                    if !h.key_down {
                        self.ledger_remove(i);
                    }
                }
            }
        }
    }

    /// Picks the slot for a new note, stealing if all sixteen are busy.
    fn allocate(&mut self) -> usize {
        if let Some(slot) = self.voices.iter().position(|v| v.is_idle()) {
            return slot;
        }
        // Quietest releasing voice; equal levels: the oldest.
        let mut pick: Option<usize> = None;
        for (i, v) in self.voices.iter().enumerate() {
            if v.env.stage() != Stage::Release {
                continue;
            }
            pick = match pick {
                None => Some(i),
                Some(p) => {
                    let (a, b) = (v.level(), self.voices[p].level());
                    if a < b || (a == b && v.age < self.voices[p].age) {
                        Some(i)
                    } else {
                        Some(p)
                    }
                }
            };
        }
        // Otherwise the oldest voice.
        let slot = pick.unwrap_or_else(|| {
            let mut oldest = 0;
            for (i, v) in self.voices.iter().enumerate() {
                if v.age < self.voices[oldest].age {
                    oldest = i;
                }
            }
            oldest
        });
        self.cut_voice(slot);
        self.stats.steals = self.stats.steals.saturating_add(1);
        slot
    }

    /// A key goes down. Returns the slot of the new voice.
    pub fn note_on(&mut self, channel: u8, key: u8, note_id: i32, start: &NoteStart) -> usize {
        if self.held >= LEDGER_CAPACITY {
            // More logical notes than the ledger tracks. Pairing later offs
            // with the right note is no longer certain, so ownership is
            // dropped openly: first this channel, then everything.
            self.stats.ledger_overflows = self.stats.ledger_overflows.saturating_add(1);
            self.panic_channel(channel);
            if self.held >= LEDGER_CAPACITY {
                for c in 0..CHANNELS as u8 {
                    self.panic_channel(c);
                }
            }
        }
        let slot = self.allocate();
        let age = self.take_age();
        self.voices[slot].start(channel, key, note_id, age, start);
        if let Some(free) = self.ledger.iter().position(|h| h.is_none()) {
            self.ledger[free] = Some(Held { age, channel, key, note_id, key_down: true, voice: slot as u8 });
            self.held += 1;
        }
        self.last_note = Some((channel, key));
        slot
    }

    fn release_voice(&mut self, slot: usize, release_samples: u32) {
        let v = &mut self.voices[slot];
        if v.is_idle() {
            return;
        }
        v.env.release(release_samples);
        if v.is_idle() {
            // Released at amplitude zero: it ended right here.
            let (channel, key, note_id) = (v.channel, v.key, v.note_id);
            self.push_end(channel, key, note_id);
        }
    }

    /// The key of ledger entry `index` went up.
    fn key_up(&mut self, index: usize, release_samples: u32) {
        let Some(h) = self.ledger[index] else { return };
        if self.sustain[h.channel as usize] && h.voice != NO_VOICE {
            // The pedal holds it.
            if let Some(entry) = &mut self.ledger[index] {
                entry.key_down = false;
            }
            return;
        }
        if h.voice != NO_VOICE {
            self.release_voice(h.voice as usize, release_samples);
        }
        self.ledger_remove(index);
    }

    /// Oldest ledger entry with the key down that satisfies `pred`.
    fn oldest_down(&self, pred: impl Fn(&Held) -> bool) -> Option<usize> {
        let mut best: Option<(usize, u32)> = None;
        for (i, h) in self.ledger.iter().enumerate() {
            if let Some(h) = h {
                if h.key_down && pred(h) && best.is_none_or(|(_, age)| h.age < age) {
                    best = Some((i, h.age));
                }
            }
        }
        best.map(|(i, _)| i)
    }

    /// A key goes up.
    pub fn note_off(&mut self, addr: &NoteAddr, release_samples: u32) {
        if addr.is_one_key() {
            let (channel, key) = (addr.channel as u8, addr.key as u8);
            // One key-up ends one note-on: the oldest that matches. With a
            // note ID that names a note-on which carried none, fall back to
            // the oldest ID-less note of the key, never to another ID.
            let found = self.oldest_down(|h| addr.matches(h.channel, h.key, h.note_id)).or_else(|| {
                (addr.note_id >= 0).then(|| self.oldest_down(|h| h.channel == channel && h.key == key && h.note_id < 0)).flatten()
            });
            if let Some(index) = found {
                self.key_up(index, release_samples);
            }
        } else {
            for index in 0..LEDGER_CAPACITY {
                if let Some(h) = self.ledger[index] {
                    if h.key_down && addr.matches(h.channel, h.key, h.note_id) {
                        self.key_up(index, release_samples);
                    }
                }
            }
        }
    }

    /// Ends every matching voice at once (64-sample de-click), pedal or not,
    /// and forgets the matching logical notes.
    pub fn choke(&mut self, addr: &NoteAddr) {
        for slot in 0..MAX_VOICES {
            let v = &self.voices[slot];
            if !v.is_idle() && addr.matches(v.channel, v.key, v.note_id) {
                self.cut_voice(slot);
            }
        }
        for index in 0..LEDGER_CAPACITY {
            if let Some(h) = self.ledger[index] {
                if addr.matches(h.channel, h.key, h.note_id) {
                    self.ledger_remove(index);
                }
            }
        }
    }

    /// Sustain pedal of one channel. Lifting it releases the notes of that
    /// channel whose keys are already up, and no others.
    pub fn set_sustain(&mut self, channel: u8, down: bool, release_samples: u32) {
        let c = channel as usize & (CHANNELS - 1);
        let was = std::mem::replace(&mut self.sustain[c], down);
        if was && !down {
            for index in 0..LEDGER_CAPACITY {
                if let Some(h) = self.ledger[index] {
                    if h.channel as usize == c && !h.key_down {
                        if h.voice != NO_VOICE {
                            self.release_voice(h.voice as usize, release_samples);
                        }
                        self.ledger_remove(index);
                    }
                }
            }
        }
    }

    /// CC123: every key of the channel goes up (the pedal still holds).
    pub fn all_notes_off(&mut self, channel: u8, release_samples: u32) {
        for index in 0..LEDGER_CAPACITY {
            if let Some(h) = self.ledger[index] {
                if h.channel == channel && h.key_down {
                    self.key_up(index, release_samples);
                }
            }
        }
    }

    /// CC120: silence the channel at once.
    pub fn all_sound_off(&mut self, channel: u8) {
        self.choke(&NoteAddr { channel: channel as i16, key: -1, note_id: -1 });
    }

    /// Silences a channel and lifts its pedal.
    fn panic_channel(&mut self, channel: u8) {
        self.all_sound_off(channel);
        self.sustain[channel as usize & (CHANNELS - 1)] = false;
    }

    /// Cuts every voice with its de-click tail and forgets all ownership
    /// (state restore). Ended notes are reported.
    pub fn choke_all(&mut self) {
        for slot in 0..MAX_VOICES {
            if !self.voices[slot].is_idle() {
                self.cut_voice(slot);
            }
        }
        self.ledger = [None; LEDGER_CAPACITY];
        self.held = 0;
        self.sustain = [false; CHANNELS];
    }

    /// Overload or fault: every voice ends at once, without a tail (the
    /// block must be exact silence), and is reported as ended; ownership
    /// and pedals are forgotten. Note ends still waiting for the host are
    /// kept. No allocation, no deallocation.
    pub fn panic(&mut self) {
        self.choke_all();
        for v in self.voices.iter_mut() {
            v.tail_left = 0;
            v.tail_now = (0.0, 0.0);
            v.last = (0.0, 0.0);
        }
    }

    /// Number of subnormal amplitudes in the voices' tables (always zero;
    /// a test hook for the denormal guarantee).
    #[doc(hidden)]
    pub fn subnormal_amplitudes(&self) -> usize {
        self.voices
            .iter()
            .map(|v| {
                let n = v.sounding_n;
                v.amp_l[..n].iter().chain(v.amp_r[..n].iter()).filter(|a| a.is_subnormal()).count() + usize::from(v.vel_amp.is_subnormal())
            })
            .sum()
    }

    /// Hard reset: voices, tails, ledger, pedals, order counter and pending
    /// note ends are cleared at once. No allocation, no deallocation.
    pub fn reset(&mut self) {
        for v in self.voices.iter_mut() {
            v.env.kill();
            v.tail_left = 0;
            v.tail_now = (0.0, 0.0);
            v.last = (0.0, 0.0);
            v.phase = [0.0; NODES];
        }
        self.ledger = [None; LEDGER_CAPACITY];
        self.held = 0;
        self.sustain = [false; CHANNELS];
        self.next_age = 0;
        self.ends.clear();
        self.last_note = None;
    }

    /// One stereo sample of all voices and tails, before headroom and gain.
    #[inline]
    pub fn render(
        &mut self,
        shared: &Shared,
        table: &SineTable,
        bend_ratio: &[f64; CHANNELS],
        depth_base: f64,
        env: &EnvTargets,
        cache: bool,
    ) -> (f32, f32) {
        let mut l = 0.0f32;
        let mut r = 0.0f32;
        for slot in 0..MAX_VOICES {
            let v = &mut self.voices[slot];
            if !v.is_idle() {
                let (vl, vr) = v.render(shared, table, bend_ratio[v.channel as usize & (CHANNELS - 1)], depth_base, env, cache);
                l += vl;
                r += vr;
                if v.is_idle() {
                    let (channel, key, note_id) = (v.channel, v.key, v.note_id);
                    self.push_end(channel, key, note_id);
                }
            }
            let v = &mut self.voices[slot];
            if v.tail_left > 0 {
                let (tl, tr) = v.tail_next();
                l += tl;
                r += tr;
            }
        }
        (l, r)
    }
}
