//! The three pictures of the patch: the spectral tree, the spectrum and the
//! model waveform.
//!
//! All three are functions of one [`Snapshot`], the same resolved spectrum
//! the engine plays for those controls. Geometry is computed by plain
//! functions ([`tree_nodes`], [`spectrum_bars`], [`wave_points`]) that the
//! tests check against the math; the painters only draw what those return.

use crate::theme;
use egui::{Color32, Pos2, Rect, Stroke};
use mb_core::spectrum::{parent, Snapshot, LEVELS, NODES};

/// Why a node looks the way it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeState {
    /// Sounding at its full gate and mask.
    Sounding,
    /// Admitted by depth, fading in (gate between 0 and 1).
    Fading,
    /// Admitted by depth but attenuated or silenced by the frequency mask.
    Masked,
    /// Carries no weight (depth gate closed, or its branch has weight 0).
    Silent,
}

/// One node of the tree picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeVisual {
    pub index: usize,
    pub pos: Pos2,
    pub radius: f32,
    pub state: NodeState,
    /// Width of the branch from the parent: the node's share of the level.
    pub branch_width: f32,
}

pub fn node_state(snapshot: &Snapshot, i: usize) -> NodeState {
    let p = &snapshot.partials[i];
    if p.gate <= 0.0 || p.w <= 0.0 {
        NodeState::Silent
    } else if p.mask < 1.0 {
        NodeState::Masked
    } else if p.gate < 1.0 {
        NodeState::Fading
    } else {
        NodeState::Sounding
    }
}

/// Lays the 63 nodes out in `rect`: level `n` on row `n`, left children to
/// the left. Radius grows with the square root of the effective amplitude;
/// branch width with the nominal weight.
pub fn tree_nodes(snapshot: &Snapshot, rect: Rect) -> [NodeVisual; NODES] {
    let row = rect.height() / LEVELS as f32;
    std::array::from_fn(|i| {
        let p = &snapshot.partials[i];
        let level = p.level;
        let first = (1usize << level) - 1;
        let slots = (1usize << level) as f32;
        let x = rect.left() + rect.width() * ((i - first) as f32 + 0.5) / slots;
        let y = rect.top() + row * (level as f32 + 0.5);
        let state = node_state(snapshot, i);
        let radius = if state == NodeState::Silent { 1.5 } else { 2.0 + 9.0 * (p.amp as f32).sqrt() };
        NodeVisual { index: i, pos: Pos2::new(x, y), radius, state, branch_width: 0.5 + 5.0 * (p.w * p.gate) as f32 }
    })
}

fn state_colour(state: NodeState) -> Color32 {
    match state {
        NodeState::Sounding => theme::ACCENT,
        NodeState::Fading => theme::COLD,
        NodeState::Masked => theme::WARN,
        NodeState::Silent => theme::RAISED,
    }
}

/// Draws the tree.
pub fn paint_tree(painter: &egui::Painter, rect: Rect, snapshot: &Snapshot) {
    painter.rect_filled(rect, 4.0, theme::PANEL);
    let nodes = tree_nodes(snapshot, rect.shrink(6.0));
    for n in nodes.iter().skip(1) {
        let up = nodes[parent(n.index)];
        let colour = if n.state == NodeState::Silent { theme::RAISED } else { state_colour(n.state).gamma_multiply(0.6) };
        painter.line_segment([up.pos, n.pos], Stroke::new(n.branch_width, colour));
    }
    for n in nodes.iter() {
        if n.state == NodeState::Silent {
            painter.circle_stroke(n.pos, n.radius, Stroke::new(1.0, theme::RAISED));
        } else {
            painter.circle_filled(n.pos, n.radius, state_colour(n.state));
        }
    }
    let font = egui::FontId::proportional(10.0);
    let row = (rect.height() - 12.0) / LEVELS as f32;
    for level in 0..LEVELS {
        let y = rect.top() + 6.0 + row * (level as f32 + 0.5);
        painter.text(Pos2::new(rect.left() + 4.0, y), egui::Align2::LEFT_CENTER, format!("{level}"), font.clone(), theme::DIM);
    }
}

/// One spectral line of the spectrum picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub freq: f64,
    /// Level in dB relative to a full-scale voice (0 dB = amplitude 1).
    pub db: f64,
    pub x: f32,
    pub top: f32,
    /// Partials that coincide on this frequency.
    pub count: usize,
}

/// Lowest level shown in the spectrum, in dB.
pub const SPECTRUM_FLOOR_DB: f64 = -72.0;
/// Lowest frequency of the logarithmic axis, in hertz.
pub const LOG_AXIS_START: f64 = 20.0;

/// Horizontal position of `freq` on the spectrum's axis (`0..=1`).
pub fn freq_to_unit(freq: f64, sample_rate: f64, log: bool) -> f64 {
    let nyquist = sample_rate / 2.0;
    let u = if log { (freq.max(LOG_AXIS_START) / LOG_AXIS_START).ln() / (nyquist / LOG_AXIS_START).ln() } else { freq / nyquist };
    u.clamp(0.0, 1.0)
}

/// The spectrum as bars: one per distinct frequency (coinciding partials
/// are one bar, their coherent sum), level from the mid signal `(L + R) / 2`.
pub fn spectrum_bars(snapshot: &Snapshot, rect: Rect, log: bool) -> Vec<Bar> {
    snapshot
        .lines(1e-6)
        .iter()
        .map(|line| {
            let mid = ((line.left.0 + line.right.0) * 0.5).hypot((line.left.1 + line.right.1) * 0.5);
            // A centred partial of amplitude a reads a·cos(π/4) per side; show a.
            let db = 20.0 * (mid * std::f64::consts::SQRT_2).max(1e-12).log10();
            let unit = freq_to_unit(line.freq, snapshot.sample_rate, log);
            let height = ((db - SPECTRUM_FLOOR_DB) / -SPECTRUM_FLOOR_DB).clamp(0.0, 1.0);
            Bar {
                freq: line.freq,
                db,
                x: rect.left() + rect.width() * unit as f32,
                top: rect.bottom() - rect.height() * height as f32,
                count: line.count,
            }
        })
        .collect()
}

/// Draws the spectrum with the mask band shaded.
pub fn paint_spectrum(painter: &egui::Painter, rect: Rect, snapshot: &Snapshot, log: bool) {
    painter.rect_filled(rect, 4.0, theme::PANEL);
    let inner = rect.shrink(6.0);
    let fs = snapshot.sample_rate;
    // The taper (0.40 to 0.48 fs) and the silent band above it.
    let x = |f: f64| inner.left() + inner.width() * freq_to_unit(f, fs, log) as f32;
    let taper = Rect::from_min_max(Pos2::new(x(0.40 * fs), inner.top()), Pos2::new(x(0.48 * fs), inner.bottom()));
    let silent = Rect::from_min_max(Pos2::new(x(0.48 * fs), inner.top()), Pos2::new(inner.right(), inner.bottom()));
    painter.rect_filled(taper, 0.0, theme::WARN.gamma_multiply(0.12));
    painter.rect_filled(silent, 0.0, theme::HOT.gamma_multiply(0.12));
    for db in [-24.0, -48.0] {
        let y = inner.bottom() - inner.height() * ((db - SPECTRUM_FLOOR_DB) / -SPECTRUM_FLOOR_DB) as f32;
        painter.line_segment([Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)], Stroke::new(1.0, theme::RAISED));
    }
    for bar in spectrum_bars(snapshot, inner, log) {
        if bar.db <= SPECTRUM_FLOOR_DB {
            continue;
        }
        let colour = if bar.freq / fs > 0.40 { theme::WARN } else { theme::ACCENT };
        painter.line_segment([Pos2::new(bar.x, inner.bottom()), Pos2::new(bar.x, bar.top)], Stroke::new(2.0, colour));
    }
    // Masked partials that no longer sound: a tick on the axis shows where they would be.
    for p in snapshot.partials.iter().filter(|p| p.masked() && !p.audible()) {
        let px = x(p.freq.min(fs / 2.0));
        painter.line_segment([Pos2::new(px, inner.bottom()), Pos2::new(px, inner.bottom() - 5.0)], Stroke::new(1.0, theme::HOT));
    }
}

/// How many samples of the model waveform to show: about four periods of
/// the fundamental, between 64 and 4096 samples.
pub fn wave_frames(snapshot: &Snapshot) -> usize {
    let period = snapshot.sample_rate / snapshot.fundamental.max(1.0);
    ((4.0 * period).round() as usize).clamp(64, 4096)
}

/// The mid signal of the model waveform, `-1..=1` (a full-scale voice is ±1).
pub fn wave_samples(snapshot: &Snapshot) -> Vec<f32> {
    let (l, r) = snapshot.waveform(wave_frames(snapshot));
    l.iter().zip(r.iter()).map(|(a, b)| (a + b) * 0.5 * std::f32::consts::SQRT_2).collect()
}

/// The waveform as a polyline in `rect`.
pub fn wave_points(samples: &[f32], rect: Rect) -> Vec<Pos2> {
    let n = samples.len().max(2);
    samples
        .iter()
        .enumerate()
        .map(|(i, v)| {
            Pos2::new(rect.left() + rect.width() * i as f32 / (n - 1) as f32, rect.center().y - v.clamp(-1.0, 1.0) * rect.height() * 0.5)
        })
        .collect()
}

/// Draws the model waveform.
pub fn paint_wave(painter: &egui::Painter, rect: Rect, samples: &[f32]) {
    painter.rect_filled(rect, 4.0, theme::PANEL);
    let inner = rect.shrink(6.0);
    painter.line_segment(
        [Pos2::new(inner.left(), inner.center().y), Pos2::new(inner.right(), inner.center().y)],
        Stroke::new(1.0, theme::RAISED),
    );
    painter.add(egui::Shape::line(wave_points(samples, inner), Stroke::new(1.5, theme::COLD)));
}
