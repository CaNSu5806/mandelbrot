//! Mandelbrot developer tools.
//!
//! ```text
//! cargo xtask render   --preset "Golden Spiral" --input chord --seconds 10 --out golden.wav
//!                      [--rate 48000] [--param key=value ...]
//! cargo xtask listen   --out artifacts/listening [--manifest docs/verification/listening-manifest.md]
//! cargo xtask bench    [--seconds 20] [--target-minutes 10 [--enforce-target]] [--out docs/verification/bench.md]
//! cargo xtask soak     --minutes 30 [--log docs/verification/logs/soak.txt]
//! cargo xtask package  [--target x86_64-pc-windows-gnu] [--out dist]
//! cargo xtask install  --from dist/<package> [--clap-dir DIR] [--vst3-dir DIR] [--force]
//! cargo xtask abi-smoke --clap <file> --vst3 <bundle-or-file> [--expect-version X.Y.Z]
//! ```
//!
//! Everything here renders the production engine or loads the real plugin
//! binaries; nothing is simulated and nothing opens an audio device.

mod abi;
mod bench;
mod listen;
mod package;
mod scenario;

use mb_core::analysis::Stereo;
use mb_core::params::{ParamId, ParamValues};
use mb_core::presets;
use std::path::{Path, PathBuf};

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Minimal `--key value` argument reader.
pub struct Args(Vec<String>);

impl Args {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().position(|a| a == key).and_then(|i| self.0.get(i + 1)).map(|s| s.as_str())
    }
    pub fn all(&self, key: &str) -> Vec<&str> {
        self.0.iter().enumerate().filter(|(_, a)| *a == key).filter_map(|(i, _)| self.0.get(i + 1)).map(|s| s.as_str()).collect()
    }
    pub fn flag(&self, key: &str) -> bool {
        self.0.iter().any(|a| a == key)
    }
    pub fn num<T: std::str::FromStr>(&self, key: &str, default: T) -> Res<T> {
        match self.get(key) {
            Some(v) => v.parse().map_err(|_| format!("{key}: `{v}` is not a valid number").into()),
            None => Ok(default),
        }
    }
}

/// Repository root (the directory that holds the workspace manifest).
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask lives in the workspace").to_path_buf()
}

/// Writes a 32-bit float stereo WAV exactly as rendered (no normalization,
/// no dither, no gain).
pub fn write_wav(path: &Path, audio: &Stereo, sample_rate: u32) -> Res<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let spec = hound::WavSpec { channels: 2, sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut w = hound::WavWriter::create(path, spec)?;
    for (l, r) in audio.l.iter().zip(audio.r.iter()) {
        w.write_sample(*l)?;
        w.write_sample(*r)?;
    }
    w.finalize()?;
    Ok(())
}

/// The patch a command line asks for: a factory preset (default: the
/// default patch) with `--param key=value` overrides in plain units.
pub fn values_from(args: &Args) -> Res<ParamValues> {
    let mut v = match args.get("--preset") {
        Some(name) => {
            presets::find(name).ok_or_else(|| format!("unknown preset `{name}` (see `cargo xtask listen` for the list)"))?.values()
        }
        None => ParamValues::default(),
    };
    for kv in args.all("--param") {
        let (k, val) = kv.split_once('=').ok_or("--param expects key=value (plain units)")?;
        let id = ParamId::from_key(k).ok_or_else(|| format!("unknown parameter key `{k}`"))?;
        let plain: f64 = val.parse().map_err(|_| format!("--param {k}: `{val}` is not a number"))?;
        if !id.desc().is_valid_plain(plain) {
            return Err(format!("--param {k}={val} is outside {} … {}", id.desc().min, id.desc().max).into());
        }
        v.set(id, plain);
    }
    Ok(v)
}

fn render(args: &Args) -> Res<()> {
    let rate: f64 = args.num("--rate", 48_000.0)?;
    let seconds: f64 = args.num("--seconds", 10.0)?;
    let values = values_from(args)?;
    let name = args.get("--input").unwrap_or("chord");
    let scenario = scenario::build(name, rate, seconds)?;
    let rendered = scenario::render(&values, rate, &scenario)?;
    let out = PathBuf::from(args.get("--out").unwrap_or("render.wav"));
    write_wav(&out, &rendered.audio, rate as u32)?;
    println!(
        "wrote {} ({:.2} s at {} Hz, scenario `{name}`: {}; keys up at {:.2} s; peak {:.4}, rms {:.4}, ends in silence: {})",
        out.display(),
        rendered.audio.len() as f64 / rate,
        rate,
        scenario.description,
        scenario.released_at as f64 / rate,
        rendered.audio.peak(),
        rendered.audio.rms(),
        rendered.ended
    );
    Ok(())
}

fn usage() {
    eprintln!(
        "usage: cargo xtask <render|listen|bench|soak|package|install|abi-smoke> [options]\nsee xtask/src/main.rs for the options of each command"
    );
}

fn main() {
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() {
        usage();
        std::process::exit(2);
    }
    let cmd = argv.remove(0);
    let args = Args(argv);
    let result = match cmd.as_str() {
        "render" => render(&args),
        "listen" => listen::run(&args),
        "bench" => bench::bench(&args),
        "soak" => bench::soak(&args),
        "package" => package::package(&args),
        "install" => package::install(&args),
        "abi-smoke" => abi::smoke(&args),
        _ => {
            usage();
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("xtask {cmd}: {e}");
        std::process::exit(1);
    }
}
