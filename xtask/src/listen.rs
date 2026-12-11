//! The listening set: every factory preset and the motion, velocity,
//! pedal and steal cases, rendered by the production engine at 48 kHz, with
//! a manifest of patches, timelines, levels, spectral measures and hashes.
//!
//! The files are for people to listen to. The numbers in the manifest say
//! that the files are finite, bounded and different from each other; they
//! say nothing about whether the instrument sounds good.

use crate::scenario::{self, Scenario};
use crate::{write_wav, Args, Res};
use mb_core::analysis::{db, hann, spectrum, Stereo};
use mb_core::params::{ParamValues, DESCRIPTORS};
use mb_core::presets::FACTORY;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const RATE: f64 = 48_000.0;
/// Octave bands of the spectral profile: centre frequencies in hertz.
const BANDS: [f64; 10] = [31.5, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
/// Time slices of the level profile.
const SLICES: usize = 8;

/// Measurements of one rendered file.
pub struct Measured {
    pub seconds: f64,
    pub peak_db: f64,
    pub rms_db: f64,
    /// Amplitude-weighted mean frequency of the mid signal, in hertz.
    pub centroid: f64,
    /// Side energy relative to mid energy, in dB (-120 for mono).
    pub width_db: f64,
    /// Energy per octave band relative to the total, in dB (floored at -80).
    pub bands: [f64; 10],
    /// RMS per eighth of the file relative to the loudest eighth, in dB (floored at -80).
    pub slices: [f64; SLICES],
}

pub fn measure(audio: &Stereo) -> Measured {
    let mono = audio.mono();
    let n = 1 << 14;
    let window = hann(n);
    let mut power = vec![0.0f64; n / 2 + 1];
    let mut frames = 0;
    let mut start = 0;
    while start + n <= mono.len() {
        for (p, v) in power.iter_mut().zip(spectrum(&mono[start..start + n], &window)) {
            *p += v * v;
        }
        frames += 1;
        start += n / 2;
    }
    let bin = RATE / n as f64;
    let total: f64 = power.iter().skip(1).sum::<f64>().max(1e-30);
    let centroid = power.iter().enumerate().skip(1).map(|(k, p)| k as f64 * bin * p).sum::<f64>() / total;
    let mut bands = [-80.0; 10];
    for (b, centre) in BANDS.iter().enumerate() {
        let (lo, hi) = (centre / 2f64.sqrt(), centre * 2f64.sqrt());
        let e: f64 = power.iter().enumerate().filter(|(k, _)| (*k as f64 * bin) >= lo && (*k as f64 * bin) < hi).map(|(_, p)| *p).sum();
        bands[b] = (10.0 * (e / total).max(1e-8).log10()).max(-80.0);
    }
    let _ = frames;
    let side: f64 = audio.l.iter().zip(audio.r.iter()).map(|(a, b)| ((a - b) as f64 * 0.5).powi(2)).sum();
    let mid: f64 = mono.iter().map(|v| v * v).sum::<f64>().max(1e-30);
    let mut slices = [-80.0; SLICES];
    let len = (mono.len() / SLICES).max(1);
    let rms: Vec<f64> = (0..SLICES)
        .map(|i| {
            let part = &mono[(i * len).min(mono.len())..((i + 1) * len).min(mono.len())];
            (part.iter().map(|v| v * v).sum::<f64>() / part.len().max(1) as f64).sqrt()
        })
        .collect();
    let loudest = rms.iter().cloned().fold(1e-30, f64::max);
    for i in 0..SLICES {
        slices[i] = db(rms[i] / loudest).max(-80.0);
    }
    Measured {
        seconds: audio.len() as f64 / RATE,
        peak_db: db(audio.peak() as f64),
        rms_db: db(audio.rms()),
        centroid,
        width_db: if side == 0.0 { -120.0 } else { (10.0 * (side / mid).log10()).max(-120.0) },
        bands,
        slices,
    }
}

/// How different two renders are: the RMS difference, in dB, of their
/// spectral and level profiles together. Zero for identical files.
pub fn distance(a: &Measured, b: &Measured) -> f64 {
    let spectral: f64 = a.bands.iter().zip(b.bands.iter()).map(|(x, y)| (x - y).powi(2)).sum();
    let temporal: f64 = a.slices.iter().zip(b.slices.iter()).map(|(x, y)| (x - y).powi(2)).sum();
    ((spectral + temporal) / (a.bands.len() + a.slices.len()) as f64).sqrt()
}

fn sha256(path: &Path) -> Res<String> {
    Ok(Sha256::digest(std::fs::read(path)?).iter().map(|b| format!("{b:02x}")).collect())
}

fn file_name(preset: &str, scenario: &str) -> String {
    format!("{}--{scenario}.wav", preset.to_lowercase().replace(' ', "-"))
}

fn patch_text(v: &ParamValues) -> String {
    DESCRIPTORS.iter().map(|d| format!("{}={}", d.key, v.get(d.id))).collect::<Vec<_>>().join(" ")
}

struct Entry {
    file: String,
    preset: String,
    scenario: String,
    description: String,
    measured: Measured,
    hash: String,
    steals: u32,
    events: usize,
}

fn render_one(out: &Path, preset: &str, values: &ParamValues, scenario: &Scenario) -> Res<Entry> {
    let rendered = scenario::render(values, RATE, scenario)?;
    if !rendered.ended {
        return Err(format!("{preset} / {}: the release did not end", scenario.name).into());
    }
    if rendered.audio.peak() > mb_core::engine::CEILING {
        return Err(format!("{preset} / {}: output above the ceiling", scenario.name).into());
    }
    let file = file_name(preset, &scenario.name);
    let path = out.join(&file);
    write_wav(&path, &rendered.audio, RATE as u32)?;
    Ok(Entry {
        hash: sha256(&path)?,
        file,
        preset: preset.to_owned(),
        scenario: scenario.name.clone(),
        description: scenario.description.clone(),
        measured: measure(&rendered.audio),
        steals: rendered.meter.steals,
        events: scenario.timeline.len(),
    })
}

/// The scenarios rendered for every factory preset, and their nominal lengths in seconds.
const PER_PRESET: [(&str, f64); 3] = [("chord", 10.0), ("note", 6.0), ("velocity", 8.0)];
/// Extra cases: scenario, preset, seconds.
const EXTRA: [(&str, &str, f64); 6] = [
    ("octaves", "Fractal Reed", 12.0),
    ("bend", "Golden Spiral", 8.0),
    ("motion", "Binary Organ", 12.0),
    ("pedal", "Obsidian Bell", 10.0),
    ("steal", "Glass Cathedral", 6.0),
    ("octaves", "Singularity", 12.0),
];

pub fn run(args: &Args) -> Res<()> {
    let out = PathBuf::from(args.get("--out").unwrap_or("artifacts/listening"));
    std::fs::create_dir_all(&out)?;
    let mut entries = Vec::new();
    for preset in FACTORY.iter() {
        for (name, seconds) in PER_PRESET {
            entries.push(render_one(&out, preset.name, &preset.values(), &scenario::build(name, RATE, seconds)?)?);
        }
    }
    for (name, preset, seconds) in EXTRA {
        let p = mb_core::presets::find(preset).ok_or("unknown preset in the extra cases")?;
        entries.push(render_one(&out, p.name, &p.values(), &scenario::build(name, RATE, seconds)?)?);
    }

    // How different the presets are from each other, on the same chord.
    let chords: Vec<&Entry> = entries.iter().filter(|e| e.scenario == "chord").collect();
    let mut closest = (f64::MAX, "", "");
    let mut matrix = String::new();
    for a in chords.iter() {
        let mut nearest = (f64::MAX, "");
        for b in chords.iter() {
            if a.preset != b.preset {
                let d = distance(&a.measured, &b.measured);
                if d < nearest.0 {
                    nearest = (d, &b.preset);
                }
                if d < closest.0 {
                    closest = (d, &a.preset, &b.preset);
                }
            }
        }
        let _ = writeln!(matrix, "| {} | {} | {:.1} |", a.preset, nearest.1, nearest.0);
    }

    let mut m = String::new();
    let _ = writeln!(m, "# Listening set\n");
    let _ = writeln!(
        m,
        "Generated by `cargo xtask listen --out {}` with the production engine (Mandelbrot {}), {} Hz, 32-bit float stereo, no\nnormalization. Every file runs until its release has ended, so it ends in exact silence.\n",
        out.display(),
        mb_core::VERSION,
        RATE
    );
    let _ = writeln!(
        m,
        "**These numbers are not a listening result.** They show that each file is finite, below the ceiling and measurably\ndifferent from the others. Whether the instrument is musical is for a person to judge: see the checklist at the end.\n"
    );
    let _ = writeln!(m, "## Files\n");
    let _ = writeln!(m, "| File | Preset | Scenario | Length | Peak | RMS | Centroid | Width | Steals | SHA-256 |");
    let _ = writeln!(m, "|---|---|---|---:|---:|---:|---:|---:|---:|---|");
    for e in entries.iter() {
        let _ = writeln!(
            m,
            "| `{}` | {} | {} | {:.2} s | {:.1} dBFS | {:.1} dBFS | {:.0} Hz | {} | {} | `{}` |",
            e.file,
            e.preset,
            e.scenario,
            e.measured.seconds,
            e.measured.peak_db,
            e.measured.rms_db,
            e.measured.centroid,
            if e.measured.width_db <= -119.0 { "mono".to_owned() } else { format!("{:.1} dB", e.measured.width_db) },
            e.steals,
            e.hash
        );
    }
    let _ = writeln!(m, "\n## Scenarios (event timelines)\n");
    let mut seen = Vec::new();
    for e in entries.iter() {
        if !seen.contains(&e.scenario) {
            seen.push(e.scenario.clone());
            let seconds =
                PER_PRESET.iter().find(|p| p.0 == e.scenario).map(|p| p.1).or(EXTRA.iter().find(|x| x.0 == e.scenario).map(|x| x.2));
            let _ = writeln!(
                m,
                "* **{}** ({} s nominal, {} events): {}. All keys and pedals are up at 60 % of the nominal length; the rest is the patch's release.",
                e.scenario,
                seconds.unwrap_or(0.0),
                e.events,
                e.description
            );
        }
    }
    let _ = writeln!(m, "\n## Patches (plain values, schema order)\n");
    for p in FACTORY.iter() {
        let _ = writeln!(m, "* **{}**: {}\n  `{}`", p.name, p.description, patch_text(&p.values()));
    }
    let _ = writeln!(m, "\n## How different the presets are\n");
    let _ = writeln!(
        m,
        "Distance between two presets playing the same chord: the RMS difference, in dB, of their ten octave-band levels and\ntheir eight time-slice levels. 0 would be identical files.\n"
    );
    let _ = writeln!(m, "| Preset | Nearest other preset | Distance (dB) |\n|---|---|---:|");
    m.push_str(&matrix);
    let _ = writeln!(m, "\nClosest pair overall: **{}** and **{}**, {:.1} dB apart.", closest.1, closest.2, closest.0);
    let _ = writeln!(m, "\n## What a person has to judge (not done by this tool)\n");
    for line in [
        "Is each preset audibly different from a plain additive ladder (compare with `harmonic-ladder--chord.wav`)?",
        "Is the pitch usable across the octaves files, including the inharmonic presets?",
        "Do the motion, bend and velocity files change smoothly, with no clicks or zipper noise?",
        "Does the steal file thump more than is acceptable?",
        "Routed into Event Horizon in a host, does the pair make musical sense?",
    ] {
        let _ = writeln!(m, "- [ ] {line}");
    }
    std::fs::write(out.join("manifest.md"), &m)?;
    if let Some(path) = args.get("--manifest") {
        std::fs::write(path, &m)?;
        println!("wrote {path}");
    }
    println!("rendered {} files to {} (closest pair: {} / {}, {:.1} dB)", entries.len(), out.display(), closest.1, closest.2, closest.0);
    // Two presets that measure the same are one preset too many.
    if closest.0 < MIN_PRESET_DISTANCE_DB {
        return Err(format!(
            "presets {} and {} are only {:.2} dB apart (minimum {MIN_PRESET_DISTANCE_DB})",
            closest.1, closest.2, closest.0
        )
        .into());
    }
    Ok(())
}

/// Smallest accepted distance between two factory presets on the chord scenario.
pub const MIN_PRESET_DISTANCE_DB: f64 = 3.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_factory_preset_renders_finite_bounded_and_distinct() {
        let chord = scenario::build("chord", RATE, 3.0).unwrap();
        let measured: Vec<(&str, Measured)> = FACTORY
            .iter()
            .map(|p| {
                let r = scenario::render(&p.values(), RATE, &chord).unwrap();
                assert!(r.ended, "{}: the release did not end", p.name);
                assert!(r.audio.is_finite() && r.audio.peak() <= mb_core::engine::CEILING, "{}", p.name);
                assert!(r.audio.peak() > 0.005, "{}: nearly silent (peak {})", p.name, r.audio.peak());
                assert_eq!(*r.audio.l.last().unwrap(), 0.0, "{}: the file does not end in silence", p.name);
                assert_eq!(r.meter.faults, 0);
                (p.name, measure(&r.audio))
            })
            .collect();
        for (i, a) in measured.iter().enumerate() {
            for b in measured.iter().skip(i + 1) {
                let d = distance(&a.1, &b.1);
                if d < 2.0 * MIN_PRESET_DISTANCE_DB {
                    println!("close pair: {} / {}: {d:.2} dB", a.0, b.0);
                }
                assert!(d >= MIN_PRESET_DISTANCE_DB, "{} and {} are only {d:.2} dB apart", a.0, b.0);
            }
            assert_eq!(distance(&a.1, &a.1), 0.0);
        }
        // Spot checks of the measures themselves: the sine patch is the
        // darkest and exactly mono; the wide patches are not mono.
        let centroid = |name: &str| measured.iter().find(|m| m.0 == name).unwrap().1.centroid;
        let width = |name: &str| measured.iter().find(|m| m.0 == name).unwrap().1.width_db;
        assert!(
            measured.iter().all(|m| m.0 == "Pure Origin" || m.1.centroid > centroid("Pure Origin")),
            "the root-only patch has the lowest centroid"
        );
        assert_eq!(width("Pure Origin"), -120.0);
        assert!(width("Alien Choir") > -30.0 && width("Glass Cathedral") > -30.0);
    }

    #[test]
    fn every_scenario_builds_renders_and_is_deterministic() {
        let patch = mb_core::presets::find("Golden Spiral").unwrap().values();
        for name in scenario::NAMES {
            let s = scenario::build(name, RATE, 2.0).unwrap();
            let a = scenario::render(&patch, RATE, &s).unwrap();
            let b = scenario::render(&patch, RATE, &s).unwrap();
            assert!(a.audio.bit_equal(&b.audio), "{name}: two renders differ");
            assert!(a.ended && a.audio.is_finite(), "{name}");
            if name == "silence" {
                assert_eq!(a.audio.peak(), 0.0);
            } else {
                assert!(a.audio.peak() > 0.001, "{name} is silent");
                assert!(s.released_at < s.frames);
            }
            if name == "steal" {
                assert_eq!(a.meter.steals, 24, "forty notes on sixteen voices");
            }
        }
        assert!(scenario::build("nonsense", RATE, 2.0).is_err());
        assert!(scenario::build("note", RATE, 0.0).is_err());
        assert!(scenario::build("note", 1_000.0, 2.0).is_err());
    }
}
