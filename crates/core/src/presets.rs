//! The factory patches: fixed parameter data, no randomness, nothing that
//! needs another plugin.
//!
//! Each row is the complete patch in schema order. `docs/USER_GUIDE.md`
//! describes how to play them; `cargo xtask listen` renders each one.

use crate::params::{ParamValues, PARAM_COUNT};
use crate::state::Preset;

/// One factory patch.
#[derive(Clone, Copy, Debug)]
pub struct FactoryPreset {
    pub name: &'static str,
    /// What it is and how to play it.
    pub description: &'static str,
    /// Plain values in schema order: depth, ratio, offset, branch_mix,
    /// decay, dispersion, spread, gain_db, attack, decay_time, sustain,
    /// release, velocity_amp, velocity_depth, ratio_lfo_rate,
    /// ratio_lfo_amount, depth_lfo_rate, depth_lfo_amount.
    pub values: [f64; PARAM_COUNT],
}

impl FactoryPreset {
    pub fn values(&self) -> ParamValues {
        ParamValues(self.values)
    }

    pub fn to_preset(&self) -> Preset {
        Preset { name: self.name.to_owned(), params: self.values() }
    }
}

/// The golden ratio, the ratio of "Golden Spiral".
pub const PHI: f64 = std::f64::consts::GOLDEN_RATIO;

/// The twelve factory patches, in menu order.
pub static FACTORY: [FactoryPreset; 12] = [
    FactoryPreset {
        name: "Pure Origin",
        description: "The root alone: one sine per note. The reference for everything else.",
        //        depth ratio offset branch decay disp  spread gain   atk    dec   sus   rel   v>lvl v>dep rRate rAmt dRate dAmt
        values: [0.0, 2.0, 1.0, 0.5, 0.55, 0.0, 0.0, -12.0, 0.01, 0.25, 1.0, 0.2, 0.7, 0.0, 0.2, 0.0, 0.35, 0.0],
    },
    FactoryPreset {
        name: "Harmonic Ladder",
        description: "Ratio 2 down the left spine: octaves only, brighter the harder you play.",
        values: [3.0, 2.0, 0.0, 0.0, 0.6, 0.0, 0.2, -12.0, 0.01, 0.4, 0.7, 0.4, 0.7, 2.0, 0.2, 0.0, 0.35, 0.0],
    },
    FactoryPreset {
        name: "Golden Spiral",
        description: "Golden-ratio branching with gentle motion. Inharmonic but tuned to itself; try slow chords.",
        values: [4.0, PHI, 0.37, 0.5, 0.62, 0.35, 0.6, -12.0, 0.08, 0.8, 0.7, 1.2, 0.7, 1.0, 0.12, 0.03, 0.21, 0.4],
    },
    FactoryPreset {
        name: "Obsidian Bell",
        description: "A struck inharmonic bell: instant attack, long decay to silence. Play single notes and let them ring.",
        values: [4.5, 2.76, 0.51, 0.42, 0.7, 0.2, 0.45, -12.0, 0.002, 2.2, 0.0, 2.5, 0.85, 0.5, 0.2, 0.0, 0.35, 0.0],
    },
    FactoryPreset {
        name: "Glass Cathedral",
        description: "Bright, dense fifths-and-offsets with a very long release. Hold a chord, then let go.",
        values: [5.0, 1.5, 1.0, 0.65, 0.78, 0.5, 0.85, -14.0, 0.35, 1.5, 0.8, 5.0, 0.6, 0.0, 0.2, 0.0, 0.1, 0.5],
    },
    FactoryPreset {
        name: "Fractal Reed",
        description: "Integer partials, lopsided branches, and depth on velocity: soft is hollow, hard is reedy.",
        values: [1.5, 3.0, 1.0, 0.25, 0.65, 0.05, 0.15, -12.0, 0.03, 0.2, 0.85, 0.25, 0.6, 3.0, 0.2, 0.0, 0.35, 0.0],
    },
    FactoryPreset {
        name: "Binary Organ",
        description: "Ratio 2, offset 1: every harmonic up to the eighth, organ envelope, no velocity.",
        values: [3.0, 2.0, 1.0, 0.5, 0.5, 0.0, 0.25, -12.0, 0.005, 0.05, 1.0, 0.08, 0.0, 0.0, 0.2, 0.0, 0.35, 0.0],
    },
    FactoryPreset {
        name: "Iron Bloom",
        description: "Sixty-three close inharmonic partials in a short burst. Percussive; low notes clang, high notes tick.",
        values: [5.0, 1.31, 0.83, 0.5, 0.85, 0.7, 0.5, -13.0, 0.002, 0.35, 0.0, 0.3, 0.9, 0.0, 0.2, 0.0, 0.35, 0.0],
    },
    FactoryPreset {
        name: "Astral Dust",
        description: "Slow sweeps of ratio and depth with scattered phases. A drifting pad; hold long notes.",
        values: [3.5, 2.4, 0.25, 0.55, 0.6, 1.0, 0.9, -12.0, 0.6, 2.0, 0.6, 4.0, 0.5, 0.5, 0.05, 0.25, 0.08, 1.5],
    },
    FactoryPreset {
        name: "Hollow Signal",
        description: "Three widely spaced partials (1, 3, 9) with a soft attack, nearly mono. A hollow lead or bass that sits in a mix.",
        values: [2.0, 3.0, 0.0, 0.0, 0.8, 0.25, 0.1, -12.0, 0.07, 0.7, 0.45, 0.9, 0.7, 0.5, 0.2, 0.0, 0.35, 0.0],
    },
    FactoryPreset {
        name: "Alien Choir",
        description: "Narrow ratio, wide stereo, slow attack and a density that breathes. Chords in the middle register.",
        values: [3.0, 1.25, 0.5, 0.5, 0.7, 0.6, 1.0, -13.0, 1.2, 1.0, 0.85, 2.5, 0.5, 0.5, 0.31, 0.04, 0.17, 2.0],
    },
    FactoryPreset {
        name: "Singularity",
        description: "Everything at the edge: full depth, densest ratio, fast shimmer. Loud and harsh by design; start low.",
        values: [5.0, 1.1, 1.5, 0.5, 0.9, 1.0, 1.0, -15.0, 0.05, 3.0, 0.5, 6.0, 0.8, 0.0, 6.0, 0.1, 3.0, 1.0],
    },
];

/// The factory patch called `name` (ASCII case-insensitive).
pub fn find(name: &str) -> Option<&'static FactoryPreset> {
    FACTORY.iter().find(|p| p.name.eq_ignore_ascii_case(name))
}

/// The factory patch whose values are exactly `values`, if any.
pub fn matching(values: &ParamValues) -> Option<&'static FactoryPreset> {
    FACTORY.iter().find(|p| p.values == values.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{ParamId as P, DESCRIPTORS};
    use crate::state::validate_name;

    #[test]
    fn the_twelve_named_patches_exist_with_valid_fixed_data() {
        let names: Vec<&str> = FACTORY.iter().map(|p| p.name).collect();
        assert_eq!(
            names,
            [
                "Pure Origin",
                "Harmonic Ladder",
                "Golden Spiral",
                "Obsidian Bell",
                "Glass Cathedral",
                "Fractal Reed",
                "Binary Organ",
                "Iron Bloom",
                "Astral Dust",
                "Hollow Signal",
                "Alien Choir",
                "Singularity"
            ]
        );
        for p in FACTORY.iter() {
            assert!(p.values().is_valid(), "{}: a value is outside its range", p.name);
            assert!(validate_name(p.name).is_ok() && !p.description.is_empty());
            for (d, v) in DESCRIPTORS.iter().zip(p.values.iter()) {
                assert!(d.is_valid_plain(*v), "{}: {} = {v}", p.name, d.key);
            }
            // Each survives the preset document exactly.
            let doc = p.to_preset();
            assert_eq!(Preset::from_bytes(&doc.to_bytes()).unwrap(), doc);
            assert_eq!(find(&p.name.to_uppercase()).map(|f| f.name), Some(p.name));
            assert_eq!(matching(&p.values()).map(|f| f.name), Some(p.name));
        }
        // No two patches are the same data.
        for a in 0..FACTORY.len() {
            for b in a + 1..FACTORY.len() {
                assert_ne!(FACTORY[a].values, FACTORY[b].values);
            }
        }
        assert!(find("No Such Patch").is_none());
    }

    #[test]
    fn the_patches_have_the_properties_their_names_promise() {
        let v = |name: &str| find(name).unwrap().values();
        // Pure Origin: root only, no velocity depth, no LFO.
        let o = v("Pure Origin");
        assert_eq!((o.get(P::Depth), o.get(P::VelocityDepth), o.get(P::RatioLfoAmount), o.get(P::DepthLfoAmount)), (0.0, 0.0, 0.0, 0.0));
        // Harmonic Ladder: ratio 2, left spine only.
        let h = v("Harmonic Ladder");
        assert_eq!((h.get(P::Ratio), h.get(P::BranchMix)), (2.0, 0.0));
        // Golden Spiral: phi, non-zero offset, some motion.
        let g = v("Golden Spiral");
        assert_eq!(g.get(P::Ratio), PHI);
        assert!(g.get(P::Offset) > 0.0 && g.get(P::RatioLfoAmount) > 0.0 && g.get(P::DepthLfoAmount) > 0.0);
        // Obsidian Bell and Iron Bloom: percussive (no sustain), non-integer ratio.
        for name in ["Obsidian Bell", "Iron Bloom"] {
            assert_eq!(v(name).get(P::Sustain), 0.0);
            assert!(v(name).get(P::Ratio).fract() != 0.0);
        }
        assert!(v("Iron Bloom").get(P::DecayTime) < 0.5 && v("Iron Bloom").get(P::Depth) == 5.0);
        assert!(v("Glass Cathedral").get(P::Release) >= 4.0 && v("Glass Cathedral").get(P::BranchMix) > 0.5);
        // Fractal Reed: integer ratio and offset, asymmetric split, depth on velocity.
        let r = v("Fractal Reed");
        assert!(r.get(P::Ratio).fract() == 0.0 && r.get(P::Offset).fract() == 0.0);
        assert!(r.get(P::BranchMix) != 0.5 && r.get(P::VelocityDepth) >= 2.0);
        // Binary Organ: r = 2, δ = 1.
        assert_eq!((v("Binary Organ").get(P::Ratio), v("Binary Organ").get(P::Offset)), (2.0, 1.0));
        // Astral Dust: slow LFOs, high dispersion.
        let a = v("Astral Dust");
        assert!(a.get(P::RatioLfoRate) <= 0.1 && a.get(P::DepthLfoRate) <= 0.1 && a.get(P::Dispersion) >= 0.9);
        // Hollow Signal: sparse and narrow.
        assert!(v("Hollow Signal").get(P::Depth) <= 2.0 && v("Hollow Signal").get(P::Spread) <= 0.15);
        // Alien Choir: wide, slow attack, moving depth.
        let c = v("Alien Choir");
        assert!(c.get(P::Spread) == 1.0 && c.get(P::Attack) >= 1.0 && c.get(P::DepthLfoAmount) >= 1.0);
        // Singularity: the extremes.
        let s = v("Singularity");
        assert_eq!((s.get(P::Depth), s.get(P::Decay), s.get(P::Ratio)), (5.0, 0.9, 1.1));
    }
}
