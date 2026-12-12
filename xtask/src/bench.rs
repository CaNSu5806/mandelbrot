//! Processing-time measurements and the soak run.
//!
//! `bench` times `Engine::process_block` per block for the cases of MB-11
//! and writes a table. `soak` runs the engine for a wall-clock duration
//! under random admissible events and checks every block.
//!
//! These are software measurements on whatever machine runs them. They are
//! not a real-time audio device test: no audio callback, no xrun counter.

use crate::{Args, Res};
use mb_core::analysis::Rng;
use mb_core::engine::{Engine, PrepareSpec, CEILING};
use mb_core::midi::{EventBuffer, EventKind, NoteAddr};
use mb_core::params::{ParamId as P, ParamValues, DESCRIPTORS};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

struct Case {
    name: &'static str,
    rate: f64,
    block: usize,
    voices: usize,
    patch: ParamValues,
    /// Automation points per block on every tree parameter.
    automation: usize,
}

struct Stats {
    blocks: usize,
    mean: f64,
    p50: f64,
    p95: f64,
    p99: f64,
    max: f64,
    over: usize,
    sounding: usize,
    candidates: usize,
    masked: usize,
}

fn deep() -> ParamValues {
    // All 63 partials of every voice: depth 5, no velocity depth needed.
    ParamValues::default().with(P::Depth, 5.0).with(P::VelocityDepth, 0.0).with(P::Decay, 0.9)
}

fn run_case(case: &Case, seconds: f64) -> Res<Stats> {
    let mut engine = Engine::new(PrepareSpec { sample_rate: case.rate, max_block: case.block }, &case.patch)?;
    let mut events = EventBuffer::new();
    // Low keys so that no partial is masked: the worst case evaluates all of them.
    for k in 0..case.voices {
        events.push(0, EventKind::NoteOn { channel: 0, key: 24 + (k as u8 % 12), note_id: k as i32, velocity: 1.0 });
    }
    let (mut l, mut r) = (vec![0.0f32; case.block], vec![0.0f32; case.block]);
    engine.process_block(&events, &mut l, &mut r);
    let blocks = ((case.rate * seconds) as usize / case.block).max(10);
    let mut times = Vec::with_capacity(blocks);
    let mut rng = Rng(1);
    let tree = [P::Depth, P::Ratio, P::Offset, P::BranchMix, P::Decay, P::Dispersion, P::Spread];
    for _ in 0..blocks {
        events.clear();
        for i in 0..case.automation {
            let at = (i * case.block / case.automation) as u32;
            for id in tree {
                let d = id.desc();
                // Depth stays at 5 (all partials); the others move over their whole range.
                let plain = if id == P::Depth { 5.0 } else { d.to_plain(rng.unit()) };
                events.push(at, EventKind::Param { id, plain });
            }
        }
        let start = Instant::now();
        engine.process_block(&events, &mut l, &mut r);
        times.push(start.elapsed().as_secs_f64());
    }
    let (sounding, candidates) = engine.partial_load();
    let meter = engine.take_meter();
    if meter.faults != 0 || l.iter().chain(r.iter()).any(|v| !v.is_finite() || v.abs() > CEILING) {
        return Err(format!("{}: invariant violated during the benchmark", case.name).into());
    }
    let budget = case.block as f64 / case.rate;
    let over = times.iter().filter(|t| **t > budget).count();
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    times.sort_by(f64::total_cmp);
    let q = |f: f64| times[((times.len() - 1) as f64 * f) as usize];
    Ok(Stats {
        blocks,
        mean,
        p50: q(0.50),
        p95: q(0.95),
        p99: q(0.99),
        max: *times.last().unwrap(),
        over,
        sounding,
        candidates,
        masked: candidates - sounding,
    })
}

fn cpu_model() -> String {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("model name")).and_then(|l| l.split(':').nth(1)).map(|m| m.trim().to_owned()))
        .or_else(|| std::env::var("PROCESSOR_IDENTIFIER").ok())
        .unwrap_or_else(|| "unknown CPU".into())
}

/// The CPUs the scheduler may run this process on (Linux), as the kernel prints the list.
fn cpu_affinity() -> Option<String> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|l| l.strip_prefix("Cpus_allowed_list:")).map(|l| l.trim().to_owned())
}

fn os_description() -> String {
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").map(|s| s.trim().to_owned()).unwrap_or_default();
    if kernel.is_empty() {
        std::env::consts::OS.to_owned()
    } else {
        format!("{} {kernel}", std::env::consts::OS)
    }
}

fn cases() -> Vec<Case> {
    let mut v = Vec::new();
    let lfo = deep().with(P::RatioLfoAmount, 0.5).with(P::RatioLfoRate, 5.0).with(P::DepthLfoAmount, 1.0).with(P::DepthLfoRate, 7.0);
    for rate in [48_000.0, 96_000.0] {
        for block in [64usize, 128, 512] {
            for voices in [1usize, 16] {
                v.push(Case {
                    name: "depth 0",
                    rate,
                    block,
                    voices,
                    patch: ParamValues::default().with(P::Depth, 0.0).with(P::VelocityDepth, 0.0),
                    automation: 0,
                });
                v.push(Case { name: "depth 5", rate, block, voices, patch: deep(), automation: 0 });
            }
            v.push(Case { name: "depth 5, both LFOs", rate, block, voices: 16, patch: lfo, automation: 0 });
            v.push(Case { name: "depth 5, dense automation", rate, block, voices: 16, patch: deep(), automation: 8 });
        }
    }
    v
}

fn row(out: &mut String, case: &Case, s: &Stats) {
    let budget = case.block as f64 / case.rate;
    let pct = |t: f64| 100.0 * t / budget;
    let _ = writeln!(
        out,
        "| {} | {} | {} | {} | {}/{} | {} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} % | {:.1} % | {} of {} |",
        case.name,
        case.rate as u32 / 1000,
        case.block,
        case.voices,
        s.sounding,
        s.candidates,
        s.masked,
        s.mean * 1e6,
        s.p50 * 1e6,
        s.p95 * 1e6,
        s.p99 * 1e6,
        s.max * 1e6,
        pct(s.p99),
        pct(s.max),
        s.over,
        s.blocks
    );
}

const HEADER: &str = "| Case | kHz | Block | Voices | Partials sounding/candidates | Not sounding | Mean µs | p50 µs | p95 µs | p99 µs | Max µs | p99 of deadline | Max of deadline | Blocks over deadline |\n|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n";

pub fn bench(args: &Args) -> Res<()> {
    let seconds: f64 = args.num("--seconds", 20.0)?;
    let target_minutes: f64 = args.num("--target-minutes", 0.0)?;
    // The target is defined over 10 minutes of audio (TDD MB-11): checked
    // before anything runs.
    if args.flag("--enforce-target") && (target_minutes.is_nan() || target_minutes < 10.0) {
        return Err("--enforce-target needs --target-minutes 10 or more: the MB-11 target is defined over 10 minutes".into());
    }
    let mut out = String::new();
    let _ = writeln!(out, "# Benchmark (MB-11)\n");
    let _ = writeln!(
        out,
        "`cargo xtask bench --seconds {seconds}{}`, Mandelbrot {}.\n",
        if target_minutes > 0.0 { format!(" --target-minutes {target_minutes}") } else { String::new() },
        mb_core::VERSION
    );
    let _ = writeln!(out, "* CPU: {} ({} logical cores)", cpu_model(), std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0));
    let _ = writeln!(out, "* OS: {}", os_description());
    if let Some(cpus) = cpu_affinity() {
        let _ = writeln!(out, "* CPUs this run was allowed on: {cpus}");
    }
    let _ = writeln!(
        out,
        "* Compiler: Rust {} (release profile: opt-level 3, thin LTO), target `{}`",
        env!("XTASK_RUSTC"),
        env!("XTASK_TARGET")
    );
    let _ = writeln!(
        out,
        "* Measured: wall-clock time of each `Engine::process_block` call on one thread at normal priority. Each case plays\n  its voices on low keys so that no partial is masked: \"depth 5\" evaluates all 63 partials of every voice.\n* Blocks are processed back to back, faster than real time: \"20 seconds\" and \"10 minutes\" are lengths of audio,\n  not of the run, and the caches stay warmer than they would between the callbacks of an audio device.\n"
    );
    let _ = writeln!(
        out,
        "This is a software measurement on a shared machine, not a real-time device test. A block that took longer than\nits deadline here was usually pre-empted by the operating system; with an audio device it would be an xrun, and\nthat gate needs real hardware (see `PROGRESS.md`).\n"
    );
    out.push_str(HEADER);
    for case in cases() {
        let stats = run_case(&case, seconds)?;
        row(&mut out, &case, &stats);
        eprintln!(
            "{:28} {:3} kHz block {:4} voices {:2}: p99 {:6.1} µs",
            case.name,
            case.rate as u32 / 1000,
            case.block,
            case.voices,
            stats.p99 * 1e6
        );
    }
    let mut target_met = None;
    if target_minutes > 0.0 {
        let case = Case { name: "MB-11 target: depth 5", rate: 48_000.0, block: 128, voices: 16, patch: deep(), automation: 0 };
        let stats = run_case(&case, target_minutes * 60.0)?;
        let budget = case.block as f64 / case.rate;
        let _ = writeln!(out, "\n## MB-11 target case, {target_minutes} minutes of audio\n");
        let _ =
            writeln!(out, "Target: p99 ≤ 50 % of the 2.667 ms deadline and max < 100 %, 48 kHz, 128-frame blocks, 16 voices at depth 5.\n");
        out.push_str(HEADER);
        row(&mut out, &case, &stats);
        let (p99, max) = (stats.p99 / budget, stats.max / budget);
        target_met = Some(p99 <= 0.5 && max < 1.0);
        let _ = writeln!(
            out,
            "\np99 is {:.1} % of the deadline ({}); the slowest block was {:.1} % ({}); {} of {} blocks exceeded the deadline.",
            100.0 * p99,
            if p99 <= 0.5 { "within the target" } else { "ABOVE the target" },
            100.0 * max,
            if max < 1.0 { "within the target" } else { "ABOVE the target on this machine" },
            stats.over,
            stats.blocks
        );
    }
    match args.get("--out") {
        Some(path) => {
            std::fs::write(path, &out)?;
            println!("wrote {path}");
        }
        None => print!("{out}"),
    }
    if args.flag("--enforce-target") {
        match target_met {
            Some(true) => {}
            Some(false) => return Err("the MB-11 target was not met in this run (see the report)".into()),
            None => return Err("--enforce-target needs --target-minutes".into()),
        }
    }
    Ok(())
}

fn rss_kib() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * 4)
}

fn random_event(rng: &mut Rng) -> EventKind {
    let channel = rng.below(16) as u8;
    let key = 20 + rng.below(90) as u8;
    match rng.below(20) {
        0..=7 => EventKind::NoteOn {
            channel,
            key,
            note_id: if rng.below(2) == 0 { -1 } else { rng.below(256) as i32 },
            velocity: rng.unit() as f32,
        },
        8..=12 => EventKind::NoteOff { addr: NoteAddr { channel: channel as i16, key: key as i16, note_id: -1 } },
        13 => EventKind::Sustain { channel, down: rng.below(2) == 0 },
        14 => EventKind::PitchBend { channel, value: rng.range(-1.0, 1.0) as f32 },
        15 => match rng.below(4) {
            0 => EventKind::AllNotesOff { channel },
            1 => EventKind::AllSoundOff { channel },
            2 => EventKind::ResetControllers { channel },
            _ => EventKind::NoteChoke { addr: NoteAddr { channel: -1, key: key as i16, note_id: -1 } },
        },
        _ => {
            let d = &DESCRIPTORS[rng.below(DESCRIPTORS.len() as u64) as usize];
            EventKind::Param { id: d.id, plain: d.to_plain(rng.unit()) }
        }
    }
}

/// Runs the engine for `--minutes` of wall-clock time under random
/// admissible input, in blocks of varying size at varying sample rates,
/// and checks every block: finite, at or below the ceiling, no faults, no
/// overflow counters, bounded voices, and (Linux) no growth of the
/// resident set after warm-up.
pub fn soak(args: &Args) -> Res<()> {
    let minutes: f64 = args.num("--minutes", 30.0)?;
    let mut log = String::new();
    let result = run_soak(minutes, &mut log);
    if let Err(e) = &result {
        // A failed run replaces an earlier log too: a stale pass must not stay behind.
        let line = format!("SOAK FAILED: {e}");
        println!("{line}");
        log.push_str(&line);
        log.push('\n');
    }
    if let Some(path) = args.get("--log") {
        std::fs::write(path, &log)?;
    }
    result
}

fn run_soak(minutes: f64, log: &mut String) -> Res<()> {
    if !(minutes.is_finite() && minutes > 0.0) {
        return Err("--minutes must be a positive number: nothing would be run".into());
    }
    let deadline = Instant::now() + Duration::from_secs_f64(minutes * 60.0);
    let mut say = |line: String| {
        println!("{line}");
        log.push_str(&line);
        log.push('\n');
    };
    say(format!("soak: {minutes} minutes, Mandelbrot {}, {} on {}", mb_core::VERSION, cpu_model(), os_description()));
    let mut rng = Rng(2026);
    let rates = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
    let sizes = [1usize, 17, 64, 128, 257, 512, 1024, 4096, 8192];
    let (mut blocks, mut frames, mut peak, mut pre_peak, mut steals, mut rounds) = (0u64, 0u64, 0.0f32, 0.0f32, 0u64, 0u32);
    let mut warm_rss = None;
    let mut next_report = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline {
        let rate = rates[rounds as usize % rates.len()];
        // A random patch from the whole admitted range, then random events on top.
        let mut patch = ParamValues::default();
        for d in DESCRIPTORS.iter() {
            patch.set(d.id, d.to_plain(rng.unit()));
        }
        let mut engine = Engine::new(PrepareSpec { sample_rate: rate, max_block: 8192 }, &patch)?;
        let mut events = EventBuffer::new();
        let (mut l, mut r) = (vec![0.0f32; 8192], vec![0.0f32; 8192]);
        let round_end = (Instant::now() + Duration::from_secs(20)).min(deadline);
        while Instant::now() < round_end {
            let n = sizes[rng.below(sizes.len() as u64) as usize];
            events.clear();
            let count = rng.below(48) as usize;
            let mut offsets: Vec<u32> = (0..count).map(|_| rng.below(n as u64) as u32).collect();
            offsets.sort();
            for at in offsets {
                events.push(at, random_event(&mut rng));
            }
            engine.process_block(&events, &mut l[..n], &mut r[..n]);
            for i in 0..n {
                if !(l[i].is_finite() && r[i].is_finite()) || l[i].abs() > CEILING || r[i].abs() > CEILING {
                    return Err(format!("soak: block {blocks}: sample {} / {} violates the output bound", l[i], r[i]).into());
                }
            }
            let m = engine.take_meter();
            if m.faults != 0 || m.event_overflows != 0 || m.malformed_events != 0 || m.voices > 16 {
                return Err(format!("soak: block {blocks}: invariant violated: {m:?}").into());
            }
            engine.drain_note_ends(|_| true);
            peak = peak.max(m.peak_l).max(m.peak_r);
            pre_peak = pre_peak.max(m.pre_peak);
            blocks += 1;
            frames += n as u64;
        }
        steals += engine.take_meter().steals as u64;
        rounds += 1;
        if rounds == 3 {
            warm_rss = rss_kib();
        }
        if Instant::now() >= next_report {
            next_report += Duration::from_secs(300);
            say(format!(
                "  {rounds} rounds, {blocks} blocks, {:.1} hours of audio, peak {peak:.4}, resident set {}",
                frames as f64 / 48_000.0 / 3600.0,
                rss_kib().map_or_else(|| "not available".to_owned(), |kib| format!("{kib} KiB"))
            ));
        }
    }
    // Growth is measured from the end of round 3 to the end of the run: only
    // when at least one round ran after warm-up.
    let growth = match (warm_rss, rss_kib()) {
        (Some(a), Some(b)) if rounds > 3 => Some(b as i64 - a as i64),
        _ => None,
    };
    say(format!(
        "soak finished: {rounds} engine instances, {blocks} blocks, {frames} frames, largest output peak {peak:.4} (ceiling {CEILING}), largest pre-ceiling peak {pre_peak:.3}, {steals} steals"
    ));
    if blocks == 0 {
        return Err("no block was processed: nothing was checked".into());
    }
    say(match growth {
        Some(g) => format!("resident set growth after warm-up: {g} KiB"),
        None if rounds <= 3 => "resident set growth: NOT CHECKED, no round ran after the three 20-second rounds of warm-up".to_owned(),
        None => "resident set growth: NOT CHECKED, the resident set size is not available on this system".to_owned(),
    });
    if let Some(g) = growth {
        if g > 16 * 1024 {
            return Err(format!("the resident set grew by {g} KiB after warm-up").into());
        }
    }
    say("no invariant violation: every sample finite and at or below the ceiling, fault count 0, no overflow counters".to_owned());
    Ok(())
}
