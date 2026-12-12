//! The deterministic performances `render` and `listen` play: explicit
//! event timelines, no MIDI files, no randomness.

use crate::Res;
use mb_core::analysis::{render_into, Stereo, Timeline};
use mb_core::engine::{Engine, Meter, PrepareSpec};
use mb_core::midi::EventKind;
use mb_core::params::{ParamId as P, ParamValues};

/// A named performance.
pub struct Scenario {
    pub name: String,
    /// What is played, for the manifest.
    pub description: String,
    pub timeline: Timeline,
    /// Samples after which every key and pedal is up.
    pub released_at: u64,
    /// Nominal length in samples (rendering continues until the release has ended).
    pub frames: u64,
}

pub const NAMES: [&str; 9] = ["note", "chord", "octaves", "velocity", "bend", "motion", "pedal", "steal", "silence"];

fn on(t: &mut Timeline, at: u64, channel: u8, key: u8, velocity: f32) {
    t.at(at, EventKind::NoteOn { channel, key, note_id: -1, velocity });
}

/// Builds the scenario `name` for `seconds` at `rate`. Keys and pedals are
/// all released at 60 % of the duration, so the rest is the release.
pub fn build(name: &str, rate: f64, seconds: f64) -> Res<Scenario> {
    if !(seconds.is_finite() && (0.1..=600.0).contains(&seconds)) {
        return Err("--seconds must be between 0.1 and 600".into());
    }
    if !(mb_core::engine::MIN_SAMPLE_RATE..=mb_core::engine::MAX_SAMPLE_RATE).contains(&rate) {
        return Err("--rate must be between 32000 and 192000".into());
    }
    let s = |t: f64| (t * rate).round() as u64;
    let frames = s(seconds);
    let hold = s(seconds * 0.6);
    let mut t = Timeline::new();
    let description = match name {
        "note" => {
            t.note(0, hold, 0, 57, 0.8);
            "A3 (key 57) at velocity 0.8, held for 60 % of the duration".to_owned()
        }
        "chord" => {
            for (i, key) in [45u8, 52, 57, 60, 64].iter().enumerate() {
                let start = s(0.03 * i as f64);
                t.note(start, hold - start, 0, *key, 0.8);
            }
            "A minor seventh spread A2 E3 A3 C4 E4 (keys 45 52 57 60 64), strummed 30 ms apart at velocity 0.8, held for 60 % of the duration"
                .to_owned()
        }
        "octaves" => {
            let step = hold / 6;
            for (i, key) in [24u8, 36, 48, 60, 72, 84].iter().enumerate() {
                t.note(i as u64 * step, step * 9 / 10, 0, *key, 0.8);
            }
            "C1 C2 C3 C4 C5 C6 (keys 24 … 84) one after another at velocity 0.8".to_owned()
        }
        "velocity" => {
            let step = hold / 4;
            for (i, velocity) in [0.15f32, 0.4, 0.7, 1.0].iter().enumerate() {
                t.note(i as u64 * step, step * 9 / 10, 0, 57, *velocity);
            }
            "A3 four times at velocities 0.15, 0.4, 0.7, 1.0".to_owned()
        }
        "bend" => {
            t.note(0, hold, 0, 57, 0.8);
            t.note(0, hold, 0, 64, 0.8);
            // Up two semitones, back, down two, back: one wheel move every 2 ms.
            let quarter = hold / 5;
            for (seg, (from, to)) in [(0.0f32, 1.0f32), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)].iter().enumerate() {
                let start = quarter / 2 + seg as u64 * quarter;
                let steps = (quarter / s(0.002).max(1)).max(1);
                for k in 0..=steps {
                    let value = from + (to - from) * k as f32 / steps as f32;
                    t.at(start + k * quarter / steps, EventKind::PitchBend { channel: 0, value });
                }
            }
            "A3 and E4 held; pitch wheel up two semitones, back, down two, back".to_owned()
        }
        "motion" => {
            for key in [45u8, 57, 64] {
                t.note(0, hold, 0, key, 0.8);
            }
            let third = hold / 3;
            t.ramp(0, third, 64, P::Depth, 0.0, 5.0);
            t.ramp(third, third, 64, P::Ratio, 1.1, 3.0);
            t.ramp(2 * third, third, 64, P::BranchMix, 0.0, 1.0);
            t.ramp(2 * third, third, 64, P::Spread, 0.0, 1.0);
            "A2 A3 E4 held while automation sweeps Depth 0→5, then Ratio 1.1→3.0, then Branch Mix 0→1 with Spread 0→1 (the patch's other values stay)"
                .to_owned()
        }
        "pedal" => {
            let step = hold / 8;
            t.at(0, EventKind::Sustain { channel: 0, down: true });
            for (i, key) in [45u8, 52, 57, 60, 64, 69].iter().enumerate() {
                t.note(i as u64 * step, step / 2, 0, *key, 0.7);
            }
            t.at(hold, EventKind::Sustain { channel: 0, down: false });
            "Arpeggio A2 E3 A3 C4 E4 A4 of short notes with the sustain pedal down; pedal up at 60 % of the duration".to_owned()
        }
        "steal" => {
            let step = (hold / 40).max(1);
            for i in 0..40u64 {
                let key = 40 + ((i * 7) % 36) as u8;
                on(&mut t, i * step, 0, key, 0.8);
            }
            t.at(hold, EventKind::NoteOff { addr: mb_core::midi::NoteAddr { channel: -1, key: -1, note_id: -1 } });
            "Forty overlapping notes that are never released until the end: twenty-four of them steal a voice".to_owned()
        }
        "silence" => "no notes: the instrument idles".to_owned(),
        other => return Err(format!("unknown scenario `{other}` ({})", NAMES.join(", ")).into()),
    };
    Ok(Scenario { name: name.to_owned(), description, timeline: t, released_at: hold, frames })
}

pub struct Rendered {
    pub audio: Stereo,
    /// The engine's meter at the end (cumulative counters).
    pub meter: Meter,
    /// `true` if the render ran until every voice had ended.
    pub ended: bool,
}

/// Renders a scenario with the production engine: the nominal length, then
/// on until the release has ended (at most the longest release plus the
/// de-click after the nominal end), so the file ends in silence.
pub fn render(values: &ParamValues, rate: f64, scenario: &Scenario) -> Res<Rendered> {
    let mut engine = Engine::new(PrepareSpec { sample_rate: rate, max_block: 512 }, values)?;
    let mut timeline = scenario.timeline.clone();
    let (mut audio, mut log) = render_into(&mut engine, &mut timeline, scenario.frames as usize, &[512]);
    let limit = mb_core::engine::release_tail_samples(rate) as usize;
    let mut extra = 0usize;
    let mut empty = Timeline::new();
    while engine.active_voices() > 0 && extra < limit {
        let (more, more_log) = render_into(&mut engine, &mut empty, 512, &[512]);
        audio.l.extend_from_slice(&more.l);
        audio.r.extend_from_slice(&more.r);
        log = more_log;
        extra += 512;
    }
    let ended = engine.active_voices() == 0;
    if !audio.is_finite() || log.last.faults != 0 {
        return Err("the engine produced a fault during an offline render".into());
    }
    Ok(Rendered { audio, meter: log.last, ended })
}
