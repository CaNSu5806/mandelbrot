//! The one parameter schema.
//!
//! Every consumer derives from [`DESCRIPTORS`]: the engine, the state
//! format, CLAP (plain values), VST3 (normalized values through
//! [`ParamDesc::to_normalized`] / [`ParamDesc::to_plain`]) and the editor.
//!
//! Values are stored in **plain** (physical) units everywhere. IDs and keys
//! are append-only and never repurposed (ADR 0001); `stable_schema_snapshot`
//! pins them.

use std::fmt::Write as _;

/// Number of parameters.
pub const PARAM_COUNT: usize = 18;

/// Stable parameter identity. The discriminant is the index into
/// [`DESCRIPTORS`]; the host-visible numeric ID is [`ParamId::id`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum ParamId {
    Depth = 0,
    Ratio = 1,
    Offset = 2,
    BranchMix = 3,
    Decay = 4,
    Dispersion = 5,
    Spread = 6,
    GainDb = 7,
    Attack = 8,
    DecayTime = 9,
    Sustain = 10,
    Release = 11,
    VelocityAmp = 12,
    VelocityDepth = 13,
    RatioLfoRate = 14,
    RatioLfoAmount = 15,
    DepthLfoRate = 16,
    DepthLfoAmount = 17,
}

/// First host-visible parameter ID.
pub const FIRST_ID: u32 = 100;

impl ParamId {
    /// Every parameter in schema order.
    pub const ALL: [ParamId; PARAM_COUNT] = [
        ParamId::Depth,
        ParamId::Ratio,
        ParamId::Offset,
        ParamId::BranchMix,
        ParamId::Decay,
        ParamId::Dispersion,
        ParamId::Spread,
        ParamId::GainDb,
        ParamId::Attack,
        ParamId::DecayTime,
        ParamId::Sustain,
        ParamId::Release,
        ParamId::VelocityAmp,
        ParamId::VelocityDepth,
        ParamId::RatioLfoRate,
        ParamId::RatioLfoAmount,
        ParamId::DepthLfoRate,
        ParamId::DepthLfoAmount,
    ];

    /// Index into [`DESCRIPTORS`] and [`ParamValues`].
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Host-visible stable numeric ID (100…117).
    #[inline]
    pub const fn id(self) -> u32 {
        FIRST_ID + self as u32
    }

    /// The parameter with this host-visible ID.
    #[inline]
    pub fn from_id(id: u32) -> Option<ParamId> {
        let index = id.checked_sub(FIRST_ID)? as usize;
        ParamId::ALL.get(index).copied()
    }

    /// The parameter with this state key.
    pub fn from_key(key: &str) -> Option<ParamId> {
        DESCRIPTORS.iter().find(|d| d.key == key).map(|d| d.id)
    }

    #[inline]
    pub fn desc(self) -> &'static ParamDesc {
        &DESCRIPTORS[self as usize]
    }
}

/// How a plain value maps to the normalized `0..=1` range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mapping {
    /// `plain = min + n * (max - min)`.
    Linear,
    /// `plain = min * (max / min)^n` (envelope times and LFO rates).
    Log,
}

/// When a change of the base value becomes audible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Follows the target through the 10 ms one-pole smoother, every sample.
    Smoothed,
    /// Read when an envelope stage is entered; a running stage keeps its duration.
    StageEntry,
    /// The sustain level: latched as the decay target at decay entry and
    /// followed through a 10 ms one-pole during the sustain stage.
    SustainStage,
    /// Read at note-on; sounding notes keep their value.
    NoteOn,
}

/// Editor grouping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// The recursion itself.
    Tree,
    /// Phase, stereo and output.
    Output,
    /// ADSR.
    Envelope,
    /// Velocity routing.
    Velocity,
    /// The two LFOs.
    Motion,
}

/// Unit, used for text formatting and parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Dimensionless; `decimals` digits.
    None,
    Levels,
    Decibels,
    Seconds,
    Hertz,
}

/// Everything known about one parameter.
#[derive(Clone, Copy, Debug)]
pub struct ParamDesc {
    pub id: ParamId,
    /// Stable key in state and preset documents.
    pub key: &'static str,
    /// Name shown by hosts and the editor.
    pub label: &'static str,
    pub unit: Unit,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub mapping: Mapping,
    pub scope: Scope,
    pub group: Group,
    /// Digits after the decimal point in value text.
    pub decimals: u8,
    /// Every parameter here is automatable; the flag exists so adapters
    /// derive their host flags from the schema rather than assume it.
    pub automatable: bool,
    /// What the control does to the sound.
    pub tooltip: &'static str,
}

const fn p(
    id: ParamId,
    key: &'static str,
    label: &'static str,
    unit: Unit,
    range: (f64, f64, f64),
    mapping: Mapping,
    scope: Scope,
    group: Group,
    decimals: u8,
    tooltip: &'static str,
) -> ParamDesc {
    ParamDesc {
        id,
        key,
        label,
        unit,
        min: range.0,
        max: range.1,
        default: range.2,
        mapping,
        scope,
        group,
        decimals,
        automatable: true,
        tooltip,
    }
}

use Group as G;
use Mapping::{Linear, Log};
use ParamId as P;
use Scope as S;
use Unit as U;

/// The schema, in ID order.
pub static DESCRIPTORS: [ParamDesc; PARAM_COUNT] = [
    p(
        P::Depth,
        "depth",
        "Depth",
        U::Levels,
        (0.0, 5.0, 3.0),
        Linear,
        S::Smoothed,
        G::Tree,
        2,
        "How many levels of the tree sound. 0 is the root alone (a sine); fractions fade the next level in.",
    ),
    p(
        P::Ratio,
        "ratio",
        "Ratio",
        U::None,
        (1.10, 3.00, 2.00),
        Linear,
        S::Smoothed,
        G::Tree,
        3,
        "Frequency multiplier from each partial to its children. 2 and 3 are harmonic; 1.5 and 1.618 are not.",
    ),
    p(
        P::Offset,
        "offset",
        "Offset",
        U::None,
        (0.0, 1.50, 1.00),
        Linear,
        S::Smoothed,
        G::Tree,
        3,
        "Added to the right child's multiplier. 0 stacks both children on one frequency; 1 with Ratio 2 fills in every harmonic.",
    ),
    p(
        P::BranchMix,
        "branch_mix",
        "Branch Mix",
        U::None,
        (0.0, 1.0, 0.50),
        Linear,
        S::Smoothed,
        G::Tree,
        3,
        "Splits each partial's weight between its left (0) and right (1) child. 0 is a plain ladder of Ratio powers.",
    ),
    p(
        P::Decay,
        "decay",
        "Decay",
        U::None,
        (0.0, 0.90, 0.55),
        Linear,
        S::Smoothed,
        G::Tree,
        3,
        "Level of each tree level relative to the one above. Low is dark and simple, high is bright and dense.",
    ),
    p(
        P::Dispersion,
        "dispersion",
        "Dispersion",
        U::None,
        (0.0, 1.0, 0.15),
        Linear,
        S::Smoothed,
        G::Output,
        3,
        "Spreads the partials' phases with a fixed pattern. Changes the wave shape and attack, not the pitch.",
    ),
    p(
        P::Spread,
        "spread",
        "Spread",
        U::None,
        (0.0, 1.0, 0.30),
        Linear,
        S::Smoothed,
        G::Output,
        3,
        "Stereo width: left branches lean left, right branches lean right. 0 is exact mono.",
    ),
    p(
        P::GainDb,
        "gain_db",
        "Gain",
        U::Decibels,
        (-36.0, 0.0, -12.0),
        Linear,
        S::Smoothed,
        G::Output,
        1,
        "Output level. Each voice also has a fixed 12 dB of headroom, so one note is quieter than a chord.",
    ),
    p(
        P::Attack,
        "attack",
        "Attack",
        U::Seconds,
        (0.002, 4.0, 0.02),
        Log,
        S::StageEntry,
        G::Envelope,
        3,
        "Time to rise from silence to full level. Applies to the next note.",
    ),
    p(
        P::DecayTime,
        "decay_time",
        "Decay Time",
        U::Seconds,
        (0.005, 4.0, 0.25),
        Log,
        S::StageEntry,
        G::Envelope,
        3,
        "Time to fall from full level to the sustain level. There is no hold stage.",
    ),
    p(
        P::Sustain,
        "sustain",
        "Sustain",
        U::None,
        (0.0, 1.0, 0.75),
        Linear,
        S::SustainStage,
        G::Envelope,
        3,
        "Level held while the key (or the pedal) is down.",
    ),
    p(
        P::Release,
        "release",
        "Release",
        U::Seconds,
        (0.005, 8.0, 0.35),
        Log,
        S::StageEntry,
        G::Envelope,
        3,
        "Time to fade to silence after the key and the pedal are up.",
    ),
    p(
        P::VelocityAmp,
        "velocity_amp",
        "Velocity > Level",
        U::None,
        (0.0, 1.0, 0.70),
        Linear,
        S::NoteOn,
        G::Velocity,
        3,
        "How much key velocity changes loudness. 0 plays every note at full level.",
    ),
    p(
        P::VelocityDepth,
        "velocity_depth",
        "Velocity > Depth",
        U::Levels,
        (0.0, 5.0, 1.0),
        Linear,
        S::NoteOn,
        G::Velocity,
        2,
        "Tree levels added at full velocity: harder notes are brighter.",
    ),
    p(
        P::RatioLfoRate,
        "ratio_lfo_rate",
        "Ratio LFO Rate",
        U::Hertz,
        (0.05, 10.0, 0.20),
        Log,
        S::Smoothed,
        G::Motion,
        3,
        "Speed of the slow sweep of Ratio.",
    ),
    p(
        P::RatioLfoAmount,
        "ratio_lfo_amount",
        "Ratio LFO Amount",
        U::None,
        (0.0, 0.8, 0.0),
        Linear,
        S::Smoothed,
        G::Motion,
        3,
        "How far the LFO moves Ratio up and down. Every partial above the root glides.",
    ),
    p(
        P::DepthLfoRate,
        "depth_lfo_rate",
        "Depth LFO Rate",
        U::Hertz,
        (0.05, 10.0, 0.35),
        Log,
        S::Smoothed,
        G::Motion,
        3,
        "Speed of the sweep of Depth.",
    ),
    p(
        P::DepthLfoAmount,
        "depth_lfo_amount",
        "Depth LFO Amount",
        U::Levels,
        (0.0, 3.0, 0.0),
        Linear,
        S::Smoothed,
        G::Motion,
        2,
        "How many levels the LFO adds and removes: the spectrum breathes.",
    ),
];

impl ParamDesc {
    /// Plain value for a normalized one. `n` is clamped to `0..=1`; the
    /// ends map to exactly `min` and `max`.
    pub fn to_plain(&self, n: f64) -> f64 {
        let n = if n.is_nan() { 0.0 } else { n.clamp(0.0, 1.0) };
        if n <= 0.0 {
            return self.min;
        }
        if n >= 1.0 {
            return self.max;
        }
        let v = match self.mapping {
            Mapping::Linear => self.min + n * (self.max - self.min),
            Mapping::Log => self.min * (self.max / self.min).powf(n),
        };
        v.clamp(self.min, self.max)
    }

    /// Normalized value for a plain one (clamped to the range).
    pub fn to_normalized(&self, plain: f64) -> f64 {
        let v = if plain.is_nan() { self.default } else { plain.clamp(self.min, self.max) };
        if v <= self.min {
            return 0.0;
        }
        if v >= self.max {
            return 1.0;
        }
        let n = match self.mapping {
            Mapping::Linear => (v - self.min) / (self.max - self.min),
            Mapping::Log => (v / self.min).ln() / (self.max / self.min).ln(),
        };
        n.clamp(0.0, 1.0)
    }

    /// Normalized default.
    pub fn default_normalized(&self) -> f64 {
        self.to_normalized(self.default)
    }

    /// Automation input: `None` for NaN or infinity (the event is ignored),
    /// otherwise the value clamped into the range, with [`flush_tiny`]
    /// applied.
    #[inline]
    pub fn sanitize_plain(&self, plain: f64) -> Option<f64> {
        plain.is_finite().then(|| flush_tiny(plain).clamp(self.min, self.max))
    }

    /// Automation input in normalized form (VST3): `None` for non-finite,
    /// otherwise the plain value with [`flush_tiny`] applied, like
    /// [`sanitize_plain`](Self::sanitize_plain): what the adapter stores
    /// must be what the engine plays.
    #[inline]
    pub fn sanitize_normalized(&self, n: f64) -> Option<f64> {
        n.is_finite().then(|| flush_tiny(self.to_plain(n)).clamp(self.min, self.max))
    }

    /// State input: only finite values inside the range are valid. Nothing
    /// is clamped.
    #[inline]
    pub fn is_valid_plain(&self, plain: f64) -> bool {
        plain.is_finite() && plain >= self.min && plain <= self.max
    }

    /// Unit text for hosts that show it separately from the number.
    pub fn unit_label(&self) -> &'static str {
        match self.unit {
            Unit::None => "",
            Unit::Levels => "levels",
            Unit::Decibels => "dB",
            Unit::Seconds => "s",
            Unit::Hertz => "Hz",
        }
    }

    /// Value text with its unit, e.g. `3.00 levels`, `-12.0 dB`, `20.0 ms`.
    pub fn format_plain(&self, plain: f64) -> String {
        let v = if plain.is_finite() { plain.clamp(self.min, self.max) } else { self.default };
        let mut s = String::new();
        let d = self.decimals as usize;
        match self.unit {
            Unit::None => {
                let _ = write!(s, "{v:.d$}");
            }
            Unit::Levels => {
                let _ = write!(s, "{v:.d$} levels");
            }
            Unit::Decibels => {
                let _ = write!(s, "{v:.d$} dB");
            }
            Unit::Hertz => {
                let _ = write!(s, "{v:.d$} Hz");
            }
            Unit::Seconds => {
                if v < 1.0 {
                    let _ = write!(s, "{:.1} ms", v * 1000.0);
                } else {
                    let _ = write!(s, "{v:.d$} s");
                }
            }
        }
        s
    }

    /// Value text for a normalized value.
    pub fn format_normalized(&self, n: f64) -> String {
        self.format_plain(self.to_plain(n))
    }

    /// Parses value text: a number with an optional unit. Times accept `ms`
    /// and `s`; other units are accepted and ignored when they match the
    /// parameter. Returns the plain value clamped into the range, or `None`.
    pub fn parse_plain(&self, text: &str) -> Option<f64> {
        let t = text.trim();
        let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E')).unwrap_or(t.len());
        // "1e" or "e" alone are not numbers; `parse` rejects them.
        let (number, suffix) = t.split_at(split);
        let value: f64 = number.trim().parse().ok()?;
        if !value.is_finite() {
            return None;
        }
        let suffix = suffix.trim().to_ascii_lowercase();
        let plain = match (self.unit, suffix.as_str()) {
            (_, "") => value,
            (Unit::Seconds, "ms") => value / 1000.0,
            (Unit::Seconds, "s") => value,
            (Unit::Hertz, "hz") => value,
            (Unit::Decibels, "db") => value,
            (Unit::Levels, "levels") | (Unit::Levels, "level") => value,
            _ => return None,
        };
        Some(plain.clamp(self.min, self.max))
    }
}

/// A complete set of plain parameter values, in schema order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamValues(pub [f64; PARAM_COUNT]);

impl Default for ParamValues {
    fn default() -> Self {
        ParamValues(std::array::from_fn(|i| DESCRIPTORS[i].default))
    }
}

/// Magnitudes below this are taken as exactly zero wherever a value enters
/// the instrument (parameters, state documents, velocities).
pub const TINY: f64 = 1.0e-30;

/// `0.0` for a magnitude below [`TINY`], otherwise `v` unchanged.
///
/// No control of this instrument means anything at 1e-30 of its range, and
/// a value like 1e-310 would otherwise turn into subnormal arithmetic in
/// the voice loop, which some processors execute a hundred times slower
/// (TDD MB-06: no denormal stall). Applied at admission, so the engine, the
/// host's read-back and a saved state all hold the same number.
#[inline]
pub fn flush_tiny(v: f64) -> f64 {
    if v.abs() < TINY {
        0.0
    } else {
        v
    }
}

impl ParamValues {
    #[inline]
    pub fn get(&self, id: ParamId) -> f64 {
        self.0[id.index()]
    }

    /// Stores a plain value, clamped into the range; non-finite values are ignored.
    #[inline]
    pub fn set(&mut self, id: ParamId, plain: f64) {
        if let Some(v) = id.desc().sanitize_plain(plain) {
            self.0[id.index()] = v;
        }
    }

    /// Builder form of [`set`](Self::set).
    pub fn with(mut self, id: ParamId, plain: f64) -> Self {
        self.set(id, plain);
        self
    }

    #[inline]
    pub fn normalized(&self, id: ParamId) -> f64 {
        id.desc().to_normalized(self.get(id))
    }

    /// `true` if every value is finite and inside its range.
    pub fn is_valid(&self) -> bool {
        DESCRIPTORS.iter().all(|d| d.is_valid_plain(self.0[d.id.index()]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The contract of TDD §3.3. Changing a line here changes what saved
    /// sessions and host automation mean: IDs and keys are append-only.
    #[test]
    fn automation_too_small_to_mean_anything_is_zero_in_both_forms() {
        for d in DESCRIPTORS.iter() {
            for tiny in [1.0e-33, -1.0e-33, 1.0e-300, -0.0] {
                if let Some(v) = d.sanitize_plain(tiny) {
                    assert!(v.to_bits() == 0f64.to_bits() || v == d.min, "{}: plain {tiny} -> {v}", d.key);
                }
                // Normalized: only parameters whose range starts at 0 map a tiny
                // normalized value to a tiny plain one.
                let v = d.sanitize_normalized(tiny).unwrap();
                if d.min == 0.0 {
                    assert_eq!(v.to_bits(), 0f64.to_bits(), "{}: normalized {tiny} -> {v}", d.key);
                }
            }
        }
    }

    #[test]
    fn stable_schema_snapshot() {
        let expected: [(u32, &str, f64, f64, f64, Mapping); PARAM_COUNT] = [
            (100, "depth", 0.0, 5.0, 3.0, Linear),
            (101, "ratio", 1.10, 3.00, 2.00, Linear),
            (102, "offset", 0.0, 1.50, 1.00, Linear),
            (103, "branch_mix", 0.0, 1.0, 0.50, Linear),
            (104, "decay", 0.0, 0.90, 0.55, Linear),
            (105, "dispersion", 0.0, 1.0, 0.15, Linear),
            (106, "spread", 0.0, 1.0, 0.30, Linear),
            (107, "gain_db", -36.0, 0.0, -12.0, Linear),
            (108, "attack", 0.002, 4.0, 0.02, Log),
            (109, "decay_time", 0.005, 4.0, 0.25, Log),
            (110, "sustain", 0.0, 1.0, 0.75, Linear),
            (111, "release", 0.005, 8.0, 0.35, Log),
            (112, "velocity_amp", 0.0, 1.0, 0.70, Linear),
            (113, "velocity_depth", 0.0, 5.0, 1.0, Linear),
            (114, "ratio_lfo_rate", 0.05, 10.0, 0.20, Log),
            (115, "ratio_lfo_amount", 0.0, 0.8, 0.0, Linear),
            (116, "depth_lfo_rate", 0.05, 10.0, 0.35, Log),
            (117, "depth_lfo_amount", 0.0, 3.0, 0.0, Linear),
        ];
        assert_eq!(DESCRIPTORS.len(), expected.len());
        for (i, (d, e)) in DESCRIPTORS.iter().zip(expected.iter()).enumerate() {
            assert_eq!(d.id.index(), i, "descriptor order is ID order");
            assert_eq!(d.id, ParamId::ALL[i]);
            assert_eq!((d.id.id(), d.key, d.min, d.max, d.default, d.mapping), *e, "parameter {i}");
            assert!(d.automatable && !d.label.is_empty() && !d.tooltip.is_empty());
            assert_eq!(ParamId::from_id(d.id.id()), Some(d.id));
            assert_eq!(ParamId::from_key(d.key), Some(d.id));
        }
        assert_eq!(ParamId::from_id(99), None);
        assert_eq!(ParamId::from_id(118), None);
        assert_eq!(ParamId::from_id(0), None);
        assert_eq!(ParamId::from_key("Depth"), None, "keys are case-sensitive");
        // Keys and labels are unique.
        for a in 0..PARAM_COUNT {
            for b in a + 1..PARAM_COUNT {
                assert_ne!(DESCRIPTORS[a].key, DESCRIPTORS[b].key);
                assert_ne!(DESCRIPTORS[a].label, DESCRIPTORS[b].label);
            }
        }
        // Log mapping exactly for envelope times and LFO rates, linear elsewhere.
        for d in DESCRIPTORS.iter() {
            let want_log = matches!(d.unit, Unit::Seconds | Unit::Hertz);
            assert_eq!(d.mapping == Log, want_log, "{}", d.key);
        }
    }

    #[test]
    fn mapping_is_monotonic_exact_at_the_ends_and_round_trips() {
        for d in DESCRIPTORS.iter() {
            assert_eq!(d.to_plain(0.0), d.min);
            assert_eq!(d.to_plain(1.0), d.max);
            assert_eq!(d.to_normalized(d.min), 0.0);
            assert_eq!(d.to_normalized(d.max), 1.0);
            let mut last = d.min;
            for k in 1..=1000 {
                let n = k as f64 / 1000.0;
                let v = d.to_plain(n);
                assert!(v > last || k == 1000 && v == d.max, "{} not increasing at {n}", d.key);
                assert!(v >= d.min && v <= d.max);
                let back = d.to_normalized(v);
                assert!((back - n).abs() < 1e-12, "{} {n} -> {v} -> {back}", d.key);
                last = v;
            }
            let dn = d.default_normalized();
            assert!((d.to_plain(dn) - d.default).abs() <= 1e-12 * d.default.abs().max(1.0), "{}", d.key);
        }
        // The log mapping is geometric: the midpoint is the geometric mean.
        let a = P::Attack.desc();
        assert!((a.to_plain(0.5) - (0.002f64 * 4.0).sqrt()).abs() < 1e-12);
    }

    #[test]
    fn automation_clamps_finite_values_and_ignores_non_finite_ones() {
        for d in DESCRIPTORS.iter() {
            assert_eq!(d.sanitize_plain(f64::NAN), None);
            assert_eq!(d.sanitize_plain(f64::INFINITY), None);
            assert_eq!(d.sanitize_plain(f64::NEG_INFINITY), None);
            assert_eq!(d.sanitize_plain(d.max + 1e9), Some(d.max));
            assert_eq!(d.sanitize_plain(d.min - 1e9), Some(d.min));
            assert_eq!(d.sanitize_plain(d.default), Some(d.default));
            assert_eq!(d.sanitize_normalized(f64::NAN), None);
            assert_eq!(d.sanitize_normalized(7.0), Some(d.max));
            assert_eq!(d.sanitize_normalized(-7.0), Some(d.min));
            // State validation never clamps.
            assert!(d.is_valid_plain(d.min) && d.is_valid_plain(d.max) && d.is_valid_plain(d.default));
            assert!(!d.is_valid_plain(d.max + 1e-9) && !d.is_valid_plain(d.min - 1e-9) && !d.is_valid_plain(f64::NAN));
        }
        let mut v = ParamValues::default();
        v.set(P::Ratio, f64::NAN);
        assert_eq!(v.get(P::Ratio), 2.0);
        v.set(P::Ratio, 99.0);
        assert_eq!(v.get(P::Ratio), 3.0);
        assert!(v.is_valid());
        v.0[P::Ratio.index()] = 3.5;
        assert!(!v.is_valid());
    }

    #[test]
    fn text_formats_with_units_and_parses_back() {
        assert_eq!(P::Depth.desc().format_plain(3.0), "3.00 levels");
        assert_eq!(P::Ratio.desc().format_plain(crate::presets::PHI), "1.618");
        assert_eq!(P::GainDb.desc().format_plain(-12.0), "-12.0 dB");
        assert_eq!(P::Attack.desc().format_plain(0.02), "20.0 ms");
        assert_eq!(P::Release.desc().format_plain(2.5), "2.500 s");
        assert_eq!(P::RatioLfoRate.desc().format_plain(0.2), "0.200 Hz");
        assert_eq!(P::Depth.desc().format_plain(f64::NAN), "3.00 levels");
        assert_eq!(P::Attack.desc().parse_plain("20 ms"), Some(0.02));
        assert_eq!(P::Attack.desc().parse_plain("1.5s"), Some(1.5));
        assert_eq!(P::Attack.desc().parse_plain("0.25"), Some(0.25));
        assert_eq!(P::Attack.desc().parse_plain("9000 ms"), Some(4.0), "clamped");
        assert_eq!(P::GainDb.desc().parse_plain(" -6 dB "), Some(-6.0));
        assert_eq!(P::Depth.desc().parse_plain("2.5 levels"), Some(2.5));
        assert_eq!(P::RatioLfoRate.desc().parse_plain("3 Hz"), Some(3.0));
        assert_eq!(P::Ratio.desc().parse_plain("1.5"), Some(1.5));
        for bad in ["", "abc", "1.5 dB", "nan", "inf", "--3", "1e", "3 ms"] {
            assert_eq!(P::Ratio.desc().parse_plain(bad), None, "{bad:?}");
        }
        // Every parameter's own text parses back to (nearly) the same value.
        for d in DESCRIPTORS.iter() {
            for k in 0..=20 {
                let v = d.to_plain(k as f64 / 20.0);
                let back = d.parse_plain(&d.format_plain(v)).unwrap_or_else(|| panic!("{} {}", d.key, d.format_plain(v)));
                let step = 0.5 * 10f64.powi(-(d.decimals as i32)) + 1e-12;
                let tolerance = if d.unit == Unit::Seconds && v < 1.0 { 0.00005 + 1e-12 } else { step };
                assert!((back - v).abs() <= tolerance, "{} {v} -> {:?} -> {back}", d.key, d.format_plain(v));
            }
        }
    }
}
