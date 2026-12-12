//! Mandelbrot core: the recursive spectral engine and everything that is
//! independent of a plugin format or a window system.
//!
//! * [`params`]: the one parameter schema (IDs, keys, ranges, mappings, text).
//! * [`spectrum`]: the fixed 63-node affine spectral tree, depth gate,
//!   frequency mask, phase offsets and pans, as plain scalar math.
//! * [`osc`]: the shared sine table.
//! * [`envelope`], [`voice`], [`midi`]: ADSR, voices, note ownership.
//! * [`engine`]: the instrument. Sample-accurate, allocation-free processing.
//! * [`state`], [`presets`]: the versioned document format and factory patches.
//! * [`rt`]: lock-free transport between the audio thread and the rest.
//! * [`analysis`]: measurement and offline rendering helpers for tests and tools.
//!
//! No `unsafe`, no host SDK, no UI.
#![forbid(unsafe_code)]

pub mod analysis;
pub mod engine;
pub mod envelope;
pub mod midi;
pub mod osc;
pub mod params;
pub mod presets;
pub mod rt;
pub mod spectrum;
pub mod state;
pub mod voice;

/// Product name shown to hosts and users.
pub const PRODUCT_NAME: &str = "Mandelbrot";
/// Stable CLAP plugin ID (ADR 0001). Never change after a release.
pub const CLAP_ID: &str = "com.leo-aa88.mandelbrot";
/// Vendor string (ADR 0001).
pub const VENDOR: &str = "leo-aa88";
/// Project URL.
pub const URL: &str = "https://github.com/rawdawg-audio/mandelbrot";
/// One-line description shown by hosts.
pub const DESCRIPTION: &str = "Recursive spectral synthesizer";
/// Plugin version (the workspace version).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
