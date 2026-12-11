//! The shared sine table.
//!
//! One table of 4096 points per cycle (plus a guard point) serves every
//! partial of every voice, both LFOs, the mask taper and the pan law. It is
//! allocated once in [`SineTable::new`] (at `Engine` preparation) and read
//! with linear interpolation; the worst-case error against `sin` is about
//! `(2π/4096)² / 8 ≈ 2.9e-7` (-130 dB), measured by the test below.

use std::f64::consts::PI;

/// log2 of the table length.
pub const TABLE_BITS: u32 = 12;
/// Points per cycle.
pub const TABLE_SIZE: usize = 1 << TABLE_BITS;

/// 2^52: adding and subtracting it rounds a double in `0..2^51` to the
/// nearest integer, exactly, with no integer conversion.
const ROUND_MAGIC: f64 = 4_503_599_627_370_496.0;

/// `x - floor(x)` for `0 <= x < 2^51`, exact, in `0..1`. Written with the
/// round-by-magic-constant idiom instead of `floor` or an integer cast:
/// both of those are slow in a loop on baseline x86-64 (a library call, or
/// a saturating conversion), and this form is plain adds and compares.
#[inline(always)]
pub fn wrap_unit(x: f64) -> f64 {
    let frac = x - ((x + ROUND_MAGIC) - ROUND_MAGIC);
    // Branch-free: adds exactly 1.0 or 0.0.
    frac + ((frac < 0.0) as u32) as f64
}

/// One cycle of a sine, `TABLE_SIZE + 1` points.
#[derive(Clone)]
pub struct SineTable {
    points: Box<[f32; TABLE_SIZE + 1]>,
}

impl Default for SineTable {
    fn default() -> Self {
        Self::new()
    }
}

impl SineTable {
    /// Builds the table. Allocates; call off the audio thread.
    pub fn new() -> SineTable {
        let mut points = Box::new([0.0f32; TABLE_SIZE + 1]);
        for (i, p) in points.iter_mut().enumerate() {
            *p = (2.0 * PI * i as f64 / TABLE_SIZE as f64).sin() as f32;
        }
        // Exact at the quarter points, whatever the platform's `sin` rounds to.
        points[0] = 0.0;
        points[TABLE_SIZE / 4] = 1.0;
        points[TABLE_SIZE / 2] = 0.0;
        points[3 * TABLE_SIZE / 4] = -1.0;
        points[TABLE_SIZE] = 0.0;
        SineTable { points }
    }

    /// `sin(2π · turns)` for `-1 <= turns < 500000`, which covers every use
    /// in the engine (phases in `0..1` plus offsets in `-0.5..=0.5`). Outside
    /// that range, and for NaN, the result is meaningless (possibly not
    /// finite) but the call never panics or reads out of bounds; the engine's
    /// non-finite guard is the backstop.
    #[inline(always)]
    pub fn sin_turns(&self, turns: f64) -> f32 {
        let (index, frac) = Self::position(turns);
        self.at(index, frac)
    }

    /// Table position of `turns`: the index of the point at or below it and
    /// the fraction of the way to the next point.
    #[inline(always)]
    pub fn position(turns: f64) -> (u16, f32) {
        // Shift by one cycle so the position is positive, then split it into
        // floor and fraction without a float-to-integer cast (see
        // [`wrap_unit`]): the rounded integer is read from the mantissa.
        let pos = (turns + 1.0) * TABLE_SIZE as f64;
        let whole = pos as i32;
        ((whole & (TABLE_SIZE as i32 - 1)) as u16, (pos - whole as f64) as f32)
    }

    /// Linear interpolation between point `index` and the next.
    #[inline(always)]
    pub fn at(&self, index: u16, frac: f32) -> f32 {
        let i = index as usize & (TABLE_SIZE - 1);
        let a = self.points[i];
        let b = self.points[i + 1];
        a + frac * (b - a)
    }

    /// `cos(2π · turns)`, same domain as [`sin_turns`](Self::sin_turns).
    #[inline(always)]
    pub fn cos_turns(&self, turns: f64) -> f32 {
        self.sin_turns(turns + 0.25)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_matches_sin_within_its_documented_error() {
        let t = SineTable::new();
        let mut worst = 0.0f64;
        for k in 0..400_000 {
            let turns = -1.0 + k as f64 * (3.5 / 400_000.0);
            let got = t.sin_turns(turns) as f64;
            let want = (2.0 * PI * turns).sin();
            worst = worst.max((got - want).abs());
        }
        assert!(worst < 4.0e-7, "worst error {worst:e}");
        println!("sine table worst error {worst:e}");
        assert_eq!(t.sin_turns(0.0), 0.0);
        assert_eq!(t.sin_turns(0.25), 1.0);
        assert_eq!(t.sin_turns(0.5), 0.0);
        assert_eq!(t.sin_turns(0.75), -1.0);
        assert_eq!(t.sin_turns(-0.25), -1.0);
        assert_eq!(t.sin_turns(1.25), 1.0);
        assert_eq!(t.cos_turns(0.0), 1.0);
        assert_eq!(t.cos_turns(0.5), -1.0);
    }

    #[test]
    fn wrap_unit_is_exactly_x_minus_floor() {
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        for k in 0..2_000_000u32 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let unit = (state >> 11) as f64 / (1u64 << 53) as f64;
            // Mix of magnitudes: phases (0..1), increments (0..190), large values.
            let x = match k % 4 {
                0 => unit,
                1 => unit * 190.0,
                2 => unit * 1.0e6,
                _ => (k as f64) + if k % 8 == 3 { 0.0 } else { 0.5 },
            };
            let got = wrap_unit(x);
            assert_eq!(got.to_bits(), (x - x.floor()).to_bits(), "x = {x:e}");
            assert!((0.0..1.0).contains(&got));
        }
        for x in [0.0, 0.5, 1.0, 1.5, 2.5, 3.5, 1.0 - f64::EPSILON / 2.0, 2.0 - f64::EPSILON, 188.99999999999997] {
            assert_eq!(wrap_unit(x).to_bits(), (x - x.floor()).to_bits(), "x = {x:e}");
        }
    }

    #[test]
    fn position_is_floor_and_fraction() {
        for k in 0..200_000 {
            let turns = -1.0 + k as f64 * (3.5 / 200_000.0);
            let (index, frac) = SineTable::position(turns);
            let pos = (turns + 1.0) * TABLE_SIZE as f64;
            assert_eq!(index as usize, pos.floor() as usize % TABLE_SIZE, "turns {turns}");
            assert_eq!(frac, (pos - pos.floor()) as f32, "turns {turns}");
        }
    }

    #[test]
    fn out_of_domain_input_never_panics() {
        let t = SineTable::new();
        for x in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -5.0, 1.0e12, -1.0e12, 499_999.5] {
            let _ = t.sin_turns(x);
            let _ = t.cos_turns(x);
        }
        // The top of the documented domain is still exact.
        assert!((t.sin_turns(499_999.25) - 1.0).abs() < 1e-6);
    }
}
