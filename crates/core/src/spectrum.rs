//! The fixed binary spectral tree (TDD §3.1, ADR 0003) as scalar math.
//!
//! Sixty-three candidate partials sit in a binary heap: node `i` has the
//! children `2i + 1` (left) and `2i + 2` (right); the root is node 0 and the
//! levels are 0…5. Four numbers generate every multiplier `q` and nominal
//! gain `w`:
//!
//! ```text
//! q[0] = 1                 w[0] = 1
//! q[2i+1] = r*q[i]         w[2i+1] = a*(1-b)*w[i]
//! q[2i+2] = r*q[i] + δ     w[2i+2] = a*b*w[i]
//! ```
//!
//! This module is the single definition of that recurrence, of the depth
//! gate, the frequency mask, the per-node phase offsets and the per-node
//! pans. The engine evaluates exactly these functions (the two cosines
//! through its sine table); the editor draws exactly the [`Snapshot`] built
//! here.

use std::f64::consts::PI;

/// Tree levels (0…5).
pub const LEVELS: usize = 6;
/// Candidate partials per voice.
pub const NODES: usize = 63;
/// Highest depth value.
pub const MAX_DEPTH: f64 = 5.0;
/// Normalized frequency (`f / fs`) up to which a partial is unattenuated.
pub const MASK_START: f64 = 0.40;
/// Normalized frequency from which a partial is silent.
pub const MASK_END: f64 = 0.48;

/// Level of heap node `i`: `floor(log2(i + 1))`.
pub const fn level_of(i: usize) -> usize {
    (usize::BITS - 1 - (i + 1).leading_zeros()) as usize
}

/// `true` if node `i` is a right child.
pub const fn is_right(i: usize) -> bool {
    i > 0 && i % 2 == 0
}

/// Parent of node `i` (`i > 0`).
pub const fn parent(i: usize) -> usize {
    (i - 1) / 2
}

/// First node of level `n`.
pub const fn level_start(n: usize) -> usize {
    (1 << n) - 1
}

/// Level of every node.
pub static LEVEL_OF: [u8; NODES] = {
    let mut t = [0u8; NODES];
    let mut i = 0;
    while i < NODES {
        t[i] = level_of(i) as u8;
        i += 1;
    }
    t
};

/// The four generators of the tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeParams {
    /// `r`: frequency scale per level.
    pub ratio: f64,
    /// `δ`: affine offset of the right child.
    pub offset: f64,
    /// `b`: share of a node's weight that goes to its right child.
    pub branch: f64,
    /// `a`: weight of a level relative to the one above.
    pub decay: f64,
}

/// Multipliers and nominal gains of all 63 nodes.
#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    /// Frequency multiplier of each node relative to the fundamental.
    pub q: [f64; NODES],
    /// Nominal non-negative gain of each node, before gate, mask and normalization.
    pub w: [f64; NODES],
}

impl Tree {
    /// Evaluates the recurrence for `p`.
    pub fn build(p: &TreeParams) -> Tree {
        let mut t = Tree { q: [0.0; NODES], w: [0.0; NODES] };
        t.rebuild(p);
        t
    }

    /// Evaluates the recurrence in place. Thirty-one parents, no allocation.
    #[inline]
    pub fn rebuild(&mut self, p: &TreeParams) {
        let left = p.decay * (1.0 - p.branch);
        let right = p.decay * p.branch;
        self.q[0] = 1.0;
        self.w[0] = 1.0;
        for i in 0..NODES / 2 {
            let (q, w) = (self.q[i], self.w[i]);
            self.q[2 * i + 1] = p.ratio * q;
            self.w[2 * i + 1] = left * w;
            self.q[2 * i + 2] = p.ratio * q + p.offset;
            self.w[2 * i + 2] = right * w;
        }
    }

    /// Sum of the nominal gains of level `n` (analytically `a^n`).
    pub fn level_weight(&self, n: usize) -> f64 {
        let start = level_start(n);
        self.w[start..start + (1 << n)].iter().sum()
    }
}

/// Depth gate `g(n, D) = clamp(D - n + 1, 0, 1)`; the root is always 1.
#[inline]
pub fn depth_gate(level: usize, depth: f64) -> f64 {
    if level == 0 {
        1.0
    } else {
        (depth - level as f64 + 1.0).clamp(0.0, 1.0)
    }
}

/// Frequency mask over normalized frequency `x = f*q / fs`, with the cosine
/// supplied by the caller as a function of turns (`cos_turns(u) = cos(2πu)`).
/// 1 up to 0.40, a raised cosine from 1 to 0 over 0.40…0.48, 0 from 0.48.
#[inline]
pub fn mask_with(x: f64, cos_turns: impl FnOnce(f64) -> f64) -> f64 {
    if x <= MASK_START {
        1.0
    } else if x >= MASK_END {
        0.0
    } else {
        // Half a cosine period across the band: u runs over 0…0.5 turns.
        let u = (x - MASK_START) / (2.0 * (MASK_END - MASK_START));
        (0.5 * (1.0 + cos_turns(u))).clamp(0.0, 1.0)
    }
}

/// [`mask_with`] with the exact cosine.
#[inline]
pub fn mask(x: f64) -> f64 {
    mask_with(x, |u| (2.0 * PI * u).cos())
}

/// The path hash of node `i`: Murmur3's 32-bit finalizer applied to
/// `i * 0x9E3779B9` (wrapping). Integer-only, so it is the same on every
/// platform and in every build.
pub const fn path_hash(i: u32) -> u32 {
    let mut h = i.wrapping_mul(0x9E37_79B9);
    h ^= h >> 16;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    h = h.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 16;
    h
}

/// Phase offset of node `i` in cycles at dispersion 1: the top 24 bits of
/// [`path_hash`] mapped linearly onto `[-0.5, 0.5)`; exactly 0 for the root.
pub const fn phase_offset(i: usize) -> f64 {
    if i == 0 {
        0.0
    } else {
        (path_hash(i as u32) >> 8) as f64 / 16_777_216.0 - 0.5
    }
}

/// [`phase_offset`] of every node.
pub static PHASE_OFFSET: [f64; NODES] = {
    let mut t = [0.0; NODES];
    let mut i = 0;
    while i < NODES {
        t[i] = phase_offset(i);
        i += 1;
    }
    t
};

/// Signed path value of node `i` in `(-1, 1)`: walking down from the root,
/// step `k` adds `-2^-k` for a left turn and `+2^-k` for a right turn. The
/// root is 0, the left subtree is negative, the right subtree positive.
pub const fn path_pan(i: usize) -> f64 {
    let mut value = 0.0;
    let mut node = i;
    // Walk up; the turn taken into a node of level k has weight 2^-k.
    while node > 0 {
        let weight = 1.0 / (1u32 << level_of(node)) as f64;
        if is_right(node) {
            value += weight;
        } else {
            value -= weight;
        }
        node = parent(node);
    }
    value
}

/// [`path_pan`] of every node.
pub static PATH_PAN: [f64; NODES] = {
    let mut t = [0.0; NODES];
    let mut i = 0;
    while i < NODES {
        t[i] = path_pan(i);
        i += 1;
    }
    t
};

/// Equal-power gains for pan position `p` in `-1..=1` with a caller-supplied
/// cosine in turns: `L = cos((1 + p)π/4)`, `R = cos((1 - p)π/4)`. Both sides
/// are the same function of `±p`, so `p = 0` gives bit-identical gains.
#[inline]
pub fn pan_gains_with(p: f64, cos_turns: impl Fn(f64) -> f64) -> (f64, f64) {
    (cos_turns((1.0 + p) / 8.0), cos_turns((1.0 - p) / 8.0))
}

/// [`pan_gains_with`] with the exact cosine.
#[inline]
pub fn pan_gains(p: f64) -> (f64, f64) {
    pan_gains_with(p, |u| (2.0 * PI * u).cos())
}

/// Fundamental frequency in hertz of MIDI key `key` bent by `bend` semitones.
#[inline]
pub fn note_hz(key: f64, bend: f64) -> f64 {
    440.0 * ((key - 69.0 + bend) / 12.0).exp2()
}

/// Per-voice normalizer: `max(1, Σ w·g)` over all nodes, before the mask.
pub fn normalizer(tree: &Tree, depth: f64) -> f64 {
    let mut sum = 0.0;
    for n in 0..LEVELS {
        sum += depth_gate(n, depth) * tree.level_weight(n);
    }
    sum.max(1.0)
}

/// The effective, already modulated controls of one sounding voice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Voicing {
    pub tree: TreeParams,
    /// Effective depth, `0..=5`.
    pub depth: f64,
    /// Phase-offset scale, `0..=1`.
    pub dispersion: f64,
    /// Stereo width, `0..=1`.
    pub spread: f64,
}

/// One candidate partial of a voice, fully resolved.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Partial {
    pub index: usize,
    pub level: usize,
    /// Frequency multiplier.
    pub q: f64,
    /// Frequency in hertz.
    pub freq: f64,
    /// Normalized frequency `freq / fs`.
    pub x: f64,
    /// Nominal gain from the recurrence.
    pub w: f64,
    /// Depth gate, `0..=1`.
    pub gate: f64,
    /// Frequency mask, `0..=1`.
    pub mask: f64,
    /// Effective amplitude: `w * gate * mask / normalizer`.
    pub amp: f64,
    /// Pan position `spread * path_pan`.
    pub pan: f64,
    pub gain_l: f64,
    pub gain_r: f64,
    /// Phase offset in cycles: `dispersion * phase_offset`.
    pub phase: f64,
}

impl Partial {
    /// Sounding at all.
    pub fn audible(&self) -> bool {
        self.amp > 0.0
    }

    /// Admitted by the depth gate but attenuated or silenced by the mask.
    pub fn masked(&self) -> bool {
        self.gate > 0.0 && self.w > 0.0 && self.mask < 1.0
    }
}

/// A spectral line: every partial that shares one frequency, summed with phase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub freq: f64,
    /// Complex amplitude of the left channel (sine reference).
    pub left: (f64, f64),
    /// Complex amplitude of the right channel.
    pub right: (f64, f64),
    /// How many partials coincide here.
    pub count: usize,
}

impl Line {
    pub fn amp_left(&self) -> f64 {
        self.left.0.hypot(self.left.1)
    }
    pub fn amp_right(&self) -> f64 {
        self.right.0.hypot(self.right.1)
    }
}

/// The complete resolved spectrum of one voice: what the engine plays for
/// these controls, and what the editor draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub partials: [Partial; NODES],
    /// The per-voice normalizer, `max(1, Σ w·g)`.
    pub normalizer: f64,
    pub fundamental: f64,
    pub sample_rate: f64,
    pub voicing: Voicing,
}

impl Snapshot {
    /// Resolves every partial of a voice at fundamental `f0` hertz.
    pub fn new(v: &Voicing, f0: f64, fs: f64) -> Snapshot {
        let tree = Tree::build(&v.tree);
        let norm = normalizer(&tree, v.depth);
        let partials = std::array::from_fn(|i| {
            let level = level_of(i);
            let q = tree.q[i];
            let freq = f0 * q;
            let x = freq / fs;
            let gate = depth_gate(level, v.depth);
            let m = mask(x);
            let pan = v.spread * PATH_PAN[i];
            let (gain_l, gain_r) = pan_gains(pan);
            Partial {
                index: i,
                level,
                q,
                freq,
                x,
                w: tree.w[i],
                gate,
                mask: m,
                amp: tree.w[i] * gate * m / norm,
                pan,
                gain_l,
                gain_r,
                phase: v.dispersion * PHASE_OFFSET[i],
            }
        });
        Snapshot { partials, normalizer: norm, fundamental: f0, sample_rate: fs, voicing: *v }
    }

    /// Partials that sound.
    pub fn audible_count(&self) -> usize {
        self.partials.iter().filter(|p| p.audible()).count()
    }

    /// Partials the depth gate admits but the mask attenuates or silences.
    pub fn masked_count(&self) -> usize {
        self.partials.iter().filter(|p| p.masked()).count()
    }

    /// Distinct spectral lines, ascending in frequency. Partials whose
    /// frequencies differ by less than `tolerance_hz` are one line: their
    /// phase-coherent sum, exactly as they add in the output.
    pub fn lines(&self, tolerance_hz: f64) -> Vec<Line> {
        let mut sounding: Vec<&Partial> = self.partials.iter().filter(|p| p.audible()).collect();
        sounding.sort_by(|a, b| a.freq.total_cmp(&b.freq));
        let mut lines: Vec<Line> = Vec::new();
        for p in sounding {
            let angle = 2.0 * PI * p.phase;
            // sin(ωt + φ) = cos φ · sin ωt + sin φ · cos ωt
            let (re, im) = (p.amp * angle.cos(), p.amp * angle.sin());
            match lines.last_mut() {
                Some(line) if (p.freq - line.freq).abs() < tolerance_hz => {
                    line.left.0 += re * p.gain_l;
                    line.left.1 += im * p.gain_l;
                    line.right.0 += re * p.gain_r;
                    line.right.1 += im * p.gain_r;
                    line.count += 1;
                }
                _ => {
                    lines.push(Line { freq: p.freq, left: (re * p.gain_l, im * p.gain_l), right: (re * p.gain_r, im * p.gain_r), count: 1 })
                }
            }
        }
        lines
    }

    /// The steady-state model waveform of this voice at full envelope and
    /// velocity, before output gain: `frames` stereo samples starting at
    /// phase zero, evaluated with exact sines. For inharmonic ratios it is
    /// not periodic; it is a window of the model, not a loopable cycle.
    pub fn waveform(&self, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let mut l = vec![0.0f32; frames];
        let mut r = vec![0.0f32; frames];
        for p in self.partials.iter().filter(|p| p.audible()) {
            for n in 0..frames {
                let phase = (p.x * n as f64).fract() + p.phase;
                let s = p.amp * (2.0 * PI * phase).sin();
                l[n] += (s * p.gain_l) as f32;
                r[n] += (s * p.gain_r) as f32;
            }
        }
        (l, r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heap_topology_is_the_documented_one() {
        assert_eq!(NODES, (1 << LEVELS) - 1);
        let levels: Vec<usize> = (0..NODES).map(level_of).collect();
        assert_eq!(&levels[..7], &[0, 1, 1, 2, 2, 2, 2]);
        assert_eq!(levels[30], 4);
        assert_eq!(levels[31], 5);
        assert_eq!(levels[62], 5);
        for n in 0..LEVELS {
            assert_eq!(levels.iter().filter(|l| **l == n).count(), 1 << n);
            assert_eq!(level_of(level_start(n)), n);
        }
        for i in 1..NODES {
            let p = parent(i);
            assert_eq!(level_of(p) + 1, level_of(i));
            assert_eq!(if is_right(i) { 2 * p + 2 } else { 2 * p + 1 }, i);
        }
        assert!(!is_right(0));
        assert_eq!(LEVEL_OF.iter().map(|l| *l as usize).collect::<Vec<_>>(), levels);
    }

    #[test]
    fn phase_offsets_and_pans_are_fixed_numbers() {
        // Pinned: a change here changes the sound of every saved patch.
        assert_eq!(path_hash(0), 0);
        assert_eq!(path_hash(1), 0x92CA_2F0E);
        assert_eq!(path_hash(2), 0x3CD6_E3F3);
        assert_eq!(path_hash(62), 0xF9D6_56F3);
        assert_eq!(PHASE_OFFSET[0], 0.0);
        assert_eq!(PHASE_OFFSET[1], 9_620_015.0 / 16_777_216.0 - 0.5);
        assert_eq!(PHASE_OFFSET[62], 16_373_334.0 / 16_777_216.0 - 0.5);
        for (i, o) in PHASE_OFFSET.iter().enumerate() {
            assert!((-0.5..0.5).contains(o), "node {i}: {o}");
        }
        // All 62 non-root offsets differ: the hash does not collapse the tree.
        for a in 1..NODES {
            for b in a + 1..NODES {
                assert_ne!(PHASE_OFFSET[a], PHASE_OFFSET[b]);
            }
        }
        assert_eq!(&PATH_PAN[..7], &[0.0, -0.5, 0.5, -0.75, -0.25, 0.25, 0.75]);
        assert_eq!(PATH_PAN[31], -(0.5 + 0.25 + 0.125 + 0.0625 + 0.03125));
        assert_eq!(PATH_PAN[62], 0.5 + 0.25 + 0.125 + 0.0625 + 0.03125);
        for i in 1..NODES {
            assert!(PATH_PAN[i].abs() < 1.0);
            // Mirror symmetry: the tree is balanced left to right.
            let n = level_of(i);
            let mirror = level_start(n) + ((1 << n) - 1 - (i - level_start(n)));
            assert_eq!(PATH_PAN[mirror], -PATH_PAN[i]);
        }
    }

    #[test]
    fn equal_power_pan_is_exact_at_the_centre_and_the_edges() {
        let (l, r) = pan_gains(0.0);
        assert_eq!(l, r, "centre is bit-identical on both sides");
        assert!((l - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-15, "centre is -3 dB per side");
        let (l, r) = pan_gains(-1.0);
        assert!((l - 1.0).abs() < 1e-15 && r.abs() < 1e-15);
        let (l, r) = pan_gains(1.0);
        assert!(l.abs() < 1e-15 && (r - 1.0).abs() < 1e-15);
        for k in -100..=100 {
            let (l, r) = pan_gains(k as f64 / 100.0);
            assert!((l * l + r * r - 1.0).abs() < 1e-14, "power is constant");
            let (l2, r2) = pan_gains(-k as f64 / 100.0);
            assert_eq!((l, r), (r2, l2), "mirror symmetry is exact");
        }
    }

    #[test]
    fn mask_is_one_tapers_and_reaches_zero() {
        assert_eq!(mask(0.0), 1.0);
        assert_eq!(mask(0.40), 1.0);
        assert_eq!(mask(0.48), 0.0);
        assert_eq!(mask(0.5), 0.0);
        assert_eq!(mask(187.0), 0.0);
        assert!((mask(0.44) - 0.5).abs() < 1e-12, "half way is half");
        let mut last = 1.0;
        for k in 1..800 {
            let x = 0.40 + 0.08 * k as f64 / 800.0;
            let m = mask(x);
            assert!(m < last && m > 0.0 && m < 1.0, "strictly decreasing inside the band at {x}");
            last = m;
        }
        // Continuous at both ends.
        assert!(1.0 - mask(0.40 + 1e-9) < 1e-12);
        assert!(mask(0.48 - 1e-9) < 1e-12);
    }

    #[test]
    fn depth_gate_matches_the_definition() {
        for n in 0..LEVELS {
            assert_eq!(depth_gate(n, 5.0), 1.0);
        }
        assert_eq!((1..LEVELS).map(|n| depth_gate(n, 0.0)).sum::<f64>(), 0.0);
        assert_eq!(depth_gate(0, 0.0), 1.0);
        assert_eq!(depth_gate(0, -3.0), 1.0, "the root is never gated");
        assert_eq!(depth_gate(1, 1.5), 1.0);
        assert_eq!(depth_gate(2, 1.5), 0.5);
        assert_eq!(depth_gate(3, 1.5), 0.0);
        assert_eq!(depth_gate(3, 2.25), 0.25);
    }
}
