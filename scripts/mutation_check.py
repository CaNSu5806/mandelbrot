#!/usr/bin/env python3
"""Mutation check: remove one behaviour at a time and confirm its test fails.

Each entry breaks a single place in production code (Rust, a release script or a workflow), runs
the test that is supposed to guard it, expects that test to FAIL, and restores the file. A
mutation whose test still passes is reported as SURVIVED (a gap). A mutant that does not compile
is INVALID: a compile error is not a detection.

    python3 scripts/mutation_check.py [--out docs/verification/mutation.md] [--only NAME]

Before anything is mutated, every guarding test is run once on the unmutated tree and must pass:
a test that fails anyway would otherwise count as a detection.

The working tree must be clean for the files involved; every file is restored from the copy read
before the mutation, also on interruption (SIGINT, SIGTERM, SIGHUP), and the script ends by
checking that `git diff` is empty for every file it touched. The original of the file being
mutated is also kept under `target/mutation-backup/` (with the mutated text) for the duration of
the run, so a run that was killed outright is repaired by the next start of this script, if the
file still holds the mutation; a file that was changed since is left alone and the run stops.
"""
import re
import signal
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BACKUP = ROOT / "target" / "mutation-backup"

CORE = ["-p", "mandelbrot-core"]
PY = "python"  # marker: run scripts/test_release_scripts.py with the given test names

# (name, what is removed, file, exact old text, mutated text, test command)
# A test command is a list of `cargo test --locked` arguments, or [PY, <unittest names…>].
MUTATIONS = [
    # ---- MB-01: the tree ----------------------------------------------------------------
    ("frequency-scale", "the left child's multiplier is 1 % sharp (MB-01)",
     "crates/core/src/spectrum.rs", "self.q[2 * i + 1] = p.ratio * q;", "self.q[2 * i + 1] = p.ratio * q * 1.01;",
     CORE + ["--test", "mb01_spectral_math", "tdd_example_1"]),
    ("branch-offset", "the right child ignores Offset (MB-01)",
     "crates/core/src/spectrum.rs", "self.q[2 * i + 2] = p.ratio * q + p.offset;", "self.q[2 * i + 2] = p.ratio * q;",
     CORE + ["--test", "mb01_spectral_math", "tdd_example_2"]),
    ("branch-split", "the weight split between the children is wrong (MB-01)",
     "crates/core/src/spectrum.rs", "let left = p.decay * (1.0 - p.branch);", "let left = p.decay * (1.0 - 0.5 * p.branch);",
     CORE + ["--test", "mb01_spectral_math", "gain_is_conserved"]),
    ("depth-gate", "the depth gate opens half a level early (MB-01)",
     "crates/core/src/spectrum.rs", "(depth - level as f64 + 1.0).clamp(0.0, 1.0)", "(depth - level as f64 + 1.5).clamp(0.0, 1.0)",
     CORE + ["--test", "mb01_spectral_math", "fractional_depth"]),
    ("normalizer", "voices are not normalized by the sum of their weights (MB-01)",
     "crates/core/src/voice.rs", "let inv = 1.0 / sum.max(1.0);", "let inv = 1.0 + 0.0 * sum;",
     CORE + ["--test", "mb01_spectral_math", "the_engine_plays_the_analytic_model"]),
    ("phase-hash", "the phase offsets are not the documented hash mapping (MB-01)",
     "crates/core/src/spectrum.rs", "(path_hash(i as u32) >> 8) as f64 / 16_777_216.0 - 0.5", "(path_hash(i as u32) >> 8) as f64 / 16_777_216.0 - 0.25",
     CORE + ["--lib", "phase_offsets_and_pans"]),
    # ---- MB-02: pitch and aliasing ------------------------------------------------------
    ("mask-taper", "the taper between 0.40 and 0.48 fs is missing (MB-02)",
     "crates/core/src/spectrum.rs", "(0.5 * (1.0 + cos_turns(u))).clamp(0.0, 1.0)", "(1.0 + 0.0 * cos_turns(u)).clamp(0.0, 1.0)",
     CORE + ["--test", "mb02_pitch_alias", "taper_band_levels"]),
    ("mask-cutoff", "partials above 0.48 fs are synthesized (MB-02)",
     "crates/core/src/spectrum.rs", "    } else if x >= MASK_END {\n        0.0", "    } else if x >= 100.0 * MASK_END {\n        0.0",
     CORE + ["--test", "mb02_pitch_alias", "partials_above_the_mask"]),
    ("tuning", "A4 is 441 Hz (MB-02)",
     "crates/core/src/spectrum.rs", "    440.0 * ((key - 69.0 + bend) / 12.0).exp2()", "    441.0 * ((key - 69.0 + bend) / 12.0).exp2()",
     CORE + ["--test", "mb02_pitch_alias", "every_midi_key_is_in_tune"]),
    # ---- MB-03: motion and stereo -------------------------------------------------------
    ("phase-reset", "a control change resets the phases (MB-03)",
     "crates/core/src/voice.rs", "        self.seen_norm = norm;\n        self.seen_depth = depth;", "        self.seen_norm = norm;\n        self.seen_depth = depth;\n        self.phase = [0.0; NODES];",
     CORE + ["--test", "mb03_motion_stereo", "automating_every_smoothed_control"]),
    ("muted-phases", "partials that do not sound stop advancing (MB-03)",
     "crates/core/src/voice.rs", "        for i in 0..NODES {\n            self.phase[i] = wrap_unit(self.phase[i] + self.inc[i]);", "        for i in 0..self.sounding_n {\n            self.phase[i] = wrap_unit(self.phase[i] + self.inc[i]);",
     CORE + ["--test", "mb03_motion_stereo", "automating_every_smoothed_control"]),
    ("stale-tables", "a voice keeps its amplitudes when the shared tree changes (MB-03)",
     "crates/core/src/voice.rs", "if !cache || self.seen_epoch != shared.epoch || self.seen_norm != norm || self.seen_depth != depth {", "if !cache || self.seen_norm != norm || self.seen_depth != depth {",
     CORE + ["--test", "mb03_motion_stereo", "automation_sweeps_match_the_reference_model"]),
    ("block-rate-smoothing", "Depth is smoothed on a block-relative grid instead of every sample (MB-03, MB-05)",
     "crates/core/src/engine.rs", "        self.depth = smooth_step(self.depth, v.get(P::Depth), k);", "        if self.bank.now % 16 == 0 {\n            self.depth = smooth_step(self.depth, v.get(P::Depth), k);\n        }",
     CORE + ["--test", "mb03_motion_stereo", "block_boundaries_leave_no_trace"]),
    ("mono-exactness", "spread 0 is not exactly mono (MB-03)",
     "crates/core/src/spectrum.rs", "    (cos_turns((1.0 + p) / 8.0), cos_turns((1.0 - p) / 8.0))", "    (cos_turns((1.0 + p) / 8.0), cos_turns((1.0 - p) / 8.0 + 1.0e-4))",
     CORE + ["--test", "mb03_motion_stereo", "spread_zero_is_exact_mono"]),
    ("velocity-level", "velocity does not change the level (MB-03)",
     "crates/core/src/engine.rs", "vel_amp: quiet((1.0 - sens + sens * v) as f32),", "vel_amp: quiet((1.0 + 0.0 * (sens + v)) as f32),",
     CORE + ["--test", "mb03_motion_stereo", "velocity_raises_level"]),
    ("depth-lfo", "the depth LFO has no effect (MB-03)",
     "crates/core/src/engine.rs", "self.depth + self.depth_amount * (TAU * self.depth_lfo).sin()", "self.depth + 0.0 * self.depth_amount * (TAU * self.depth_lfo).sin()",
     CORE + ["--test", "mb03_motion_stereo", "depth_lfo_breathes"]),
    # ---- MB-04: notes and ownership -----------------------------------------------------
    ("note-identity", "a note-off ignores the note ID (MB-04)",
     "crates/core/src/voice.rs", "let found = self.oldest_down(|h| addr.matches(h.channel, h.key, h.note_id)).or_else(|| {", "let found = self.oldest_down(|h| h.channel == channel && h.key == key).or_else(|| {",
     CORE + ["--test", "mb04_notes", "identical_notes_are_told_apart"]),
    ("stale-release", "a stolen note's ledger entry keeps pointing at the slot (MB-04)",
     "crates/core/src/voice.rs", "                if h.voice == slot as u8 {\n                    h.voice = NO_VOICE;", "                if h.voice == slot as u8 && h.age == u32::MAX {\n                    h.voice = NO_VOICE;",
     CORE + ["--test", "mb04_notes", "a_stale_note_off_never_releases"]),
    ("sustain-scope", "pedal up releases the deferred notes of every channel (MB-04)",
     "crates/core/src/voice.rs", "if h.channel as usize == c && !h.key_down {", "if !h.key_down {",
     CORE + ["--test", "mb04_notes", "the_sustain_pedal_defers"]),
    ("sustain-defer", "the pedal does not hold released keys (MB-04)",
     "crates/core/src/voice.rs", "if self.sustain[h.channel as usize] && h.voice != NO_VOICE {", "if false && self.sustain[h.channel as usize] && h.voice != NO_VOICE {",
     CORE + ["--test", "mb04_notes", "the_sustain_pedal_defers"]),
    ("steal-order", "the newest voice is stolen instead of the oldest (MB-04)",
     "crates/core/src/voice.rs", "if v.age < self.voices[oldest].age {", "if v.age > self.voices[oldest].age {",
     CORE + ["--test", "mb04_notes", "the_seventeenth_note_steals"]),
    ("steal-released-first", "a held voice is stolen although a releasing one exists (MB-04)",
     "crates/core/src/voice.rs", "            if v.env.stage() != Stage::Release {\n                continue;\n            }\n            pick = match pick {", "            if v.env.stage() == Stage::Release {\n                continue;\n            }\n            pick = match pick {",
     CORE + ["--test", "mb04_notes", "the_seventeenth_note_steals"]),
    ("steal-declick", "a stolen voice is cut without the 64-sample fade (MB-04)",
     "crates/core/src/voice.rs", "        self.tail_left = STEAL_FADE;", "        self.tail_left = 0;",
     CORE + ["--test", "mb04_notes", "stealing_is_declicked"]),
    ("ledger-overflow", "a full note ledger is not handled (MB-04)",
     "crates/core/src/voice.rs", "            self.stats.ledger_overflows = self.stats.ledger_overflows.saturating_add(1);\n            self.panic_channel(channel);", "            self.stats.ledger_overflows = self.stats.ledger_overflows.saturating_add(1);",
     CORE + ["--test", "mb04_notes", "ledger_saturation"]),
    ("release-to-zero", "the release does not reach zero (MB-04)",
     "crates/core/src/envelope.rs", "self.anchor * (1.0 - self.pos as f64 / self.len as f64)", "self.anchor * (1.0 - 0.5 * self.pos as f64 / self.len as f64)",
     CORE + ["--lib", "exact_endpoints_of_every_stage"]),
    ("bend-range", "the pitch-bend range is an octave (MB-04)",
     "crates/core/src/midi.rs", "pub const BEND_RANGE: f64 = 2.0;", "pub const BEND_RANGE: f64 = 12.0;",
     CORE + ["--test", "mb04_notes", "channel_mode_messages"]),
    ("midi-velocity-zero", "a MIDI note-on with velocity 0 starts a note (MB-04)",
     "crates/core/src/midi.rs", "        0x90 if d2 > 0 => Some(EventKind::NoteOn", "        0x90 if d2 < 200 => Some(EventKind::NoteOn",
     CORE + ["--lib", "midi1_notes_follow_the_velocity_zero_rule"]),
    # ---- MB-05: timing ------------------------------------------------------------------
    ("event-offset", "events are applied at the start of their block (MB-05)",
     "crates/core/src/engine.rs", "            let at = (e.offset as usize).min(frames);", "            let at = (0 * e.offset as usize).min(frames);",
     CORE + ["--test", "mb05_timing", "an_event_lands_exactly"]),
    ("overflow-policy", "an overflowing block keeps its notes (MB-05)",
     "crates/core/src/engine.rs", "            self.clear_performance();\n            // Nothing sounds", "            // Nothing sounds",
     CORE + ["--test", "mb05_timing", "an_overflowing_block_fails_closed"]),
    ("overflow-finals", "automation beyond the event limit loses its final value (MB-05)",
     "crates/core/src/midi.rs", "                self.finals[id.index()] = Some(plain);", "                let _ = (id, plain);",
     CORE + ["--test", "mb05_timing", "an_overflowing_block_fails_closed"]),
    ("stable-sort", "events at one sample are reordered by the merge (MB-05, MB-10)",
     "crates/core/src/midi.rs", "        for e in self.scratch.iter() {\n            let slot", "        for e in self.scratch.iter().rev() {\n            let slot",
     CORE + ["--lib", "sorting_is_stable_for_equal_offsets"]),
    # ---- MB-06: real time and safety ----------------------------------------------------
    ("rt-allocation", "an allocation on the audio path (MB-06)",
     "crates/core/src/engine.rs", "        let frames = left.len().min(right.len());\n", "        let frames = left.len().min(right.len());\n        std::hint::black_box(vec![0u8; 64]);\n",
     CORE + ["--test", "mb06_realtime", "processing_never_allocates"]),
    ("rt-deallocation", "the adapter's event buffer gives its memory back every block (MB-06, MB-09)",
     "crates/core/src/midi.rs", "    pub fn clear(&mut self) {\n        self.events.clear();", "    pub fn clear(&mut self) {\n        self.events.clear();\n        self.events.shrink_to_fit();",
     ["-p", "mandelbrot-clap", "--test", "mb09_clap_abi", "process_does_not_allocate"]),
    ("rt-allocation-vst3", "the VST3 adapter allocates while collecting events (MB-06, MB-10)",
     "crates/vst3/src/lib.rs", "        events.clear();\n        // SAFETY: the caller guarantees the pointer is null or valid.\n        if let Some(changes)", "        events.clear();\n        std::hint::black_box(Box::new(0u64));\n        // SAFETY: the caller guarantees the pointer is null or valid.\n        if let Some(changes)",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "process_does_not_allocate"]),
    ("rt-allocation-clap", "the CLAP adapter allocates while reporting note ends (MB-06, MB-09)",
     "crates/clap/src/lib.rs", "        self.engine.drain_note_ends(|end| {\n            let pckn", "        std::hint::black_box(Box::new(0u64));\n        self.engine.drain_note_ends(|end| {\n            let pckn",
     ["-p", "mandelbrot-clap", "--test", "mb09_clap_abi", "process_does_not_allocate"]),
    ("output-ceiling", "the output ceiling is bypassed (MB-06)",
     "crates/core/src/engine.rs", "let (ol, or) = (soft_ceiling(pl), soft_ceiling(pr));", "let (ol, or) = (pl, pr);",
     CORE + ["--test", "mb06_realtime", "sixteen_coherent_voices"]),
    ("idle-silence", "idle output is not exactly zero (MB-06)",
     "crates/core/src/engine.rs", "            // Exact silence when nothing plays.\n            self.bank.now = self.bank.now.wrapping_add(1);\n            return (0.0, 0.0);", "            // Exact silence when nothing plays.\n            self.bank.now = self.bank.now.wrapping_add(1);\n            return (1.0e-20, 0.0);",
     CORE + ["--test", "mb06_realtime", "idle_output_is_exact_silence"]),
    ("lfo-sleeps", "the ratio LFO stops while nothing sounds (MB-06)",
     "crates/core/src/engine.rs", "        self.ratio_lfo = wrap_unit(self.ratio_lfo + self.ratio_rate * self.inv_fs);", "        if self.bank.is_sounding() {\n            self.ratio_lfo = wrap_unit(self.ratio_lfo + self.ratio_rate * self.inv_fs);\n        }",
     CORE + ["--test", "mb06_realtime", "idle_output_is_exact_silence"]),
    ("note-end-queue", "the note-end queue grows without bound (MB-06)",
     "crates/core/src/voice.rs", "        if self.ends.len() >= NOTE_END_CAPACITY {", "        if self.ends.len() >= usize::MAX {",
     CORE + ["--test", "mb06_realtime", "queues_are_bounded"]),
    # ---- MB-07: state -------------------------------------------------------------------
    ("state-unknown-key", "unknown keys in a state are skipped instead of rejected (MB-07)",
     "crates/core/src/state.rs", 'let id = ParamId::from_key(key).ok_or_else(|| StateError::UnknownKey(format!("params.{key}")))?;', "let Some(id) = ParamId::from_key(key) else { continue };",
     CORE + ["--lib", "rejects_missing_unknown_and_out_of_range"]),
    ("state-clamps", "out-of-range state values are clamped instead of rejected (MB-07)",
     "crates/core/src/state.rs", "J::Num(n) | J::Int(n) if id.desc().is_valid_plain(*n) => values[id.index()] = crate::params::flush_tiny(*n),", "J::Num(n) | J::Int(n) if n.is_finite() => values[id.index()] = n.clamp(id.desc().min, id.desc().max),",
     CORE + ["--lib", "rejects_missing_unknown_and_out_of_range"]),
    ("state-version", "the state loader accepts any version (MB-07)",
     "crates/core/src/state.rs", "        Some(J::Int(v)) if *v == STATE_VERSION as f64 => {}\n        _ => return Err(StateError::UnsupportedVersion),", "        Some(J::Int(_)) => {}\n        _ => return Err(StateError::UnsupportedVersion),",
     CORE + ["--lib", "rejects_wrong_identity"]),
    ("state-size", "the 64 KiB limit is not enforced (MB-07)",
     "crates/core/src/state.rs", "    if bytes.len() > MAX_STATE_BYTES {\n        return Err(StateError::TooLarge(bytes.len()));", "    if bytes.len() > 1000 * MAX_STATE_BYTES {\n        return Err(StateError::TooLarge(bytes.len()));",
     CORE + ["--lib", "size_limit_is_enforced"]),
    ("state-duplicates", "duplicate keys are accepted (MB-07)",
     "crates/core/src/state.rs", "            if !seen.insert(key.clone()) {", "            if !seen.insert(key.clone()) && key.is_empty() {",
     CORE + ["--lib", "rejects_malformed_truncated_and_duplicate"]),
    ("schema-ids", "the parameter IDs start at 101 (MB-07)",
     "crates/core/src/params.rs", "pub const FIRST_ID: u32 = 100;", "pub const FIRST_ID: u32 = 101;",
     CORE + ["--lib", "stable_schema_snapshot"]),
    ("restore-epoch", "an editor edit older than a state restore is applied on top of it (MB-07)",
     "crates/clap/src/lib.rs", "                if age == EditAge::Stale {", "                if age == EditAge::Stale && e.epoch > 200 {",
     ["-p", "mandelbrot-clap", "--test", "mb07_clap_editor_path", "an_edit_queued_before_a_restore"]),
    ("backlog-gesture-pair", "a gesture's End has no reserved slot in the edit backlog (MB-07)",
     "crates/core/src/rt.rs", "if self.open[i] || used + 2 > self.capacity {", "if self.open[i] || used + 1 > self.capacity {",
     CORE + ["--lib", "backlog_is_bounded"]),
    # ---- MB-08: editor ------------------------------------------------------------------
    ("editor-gesture-end", "a drag never sends its gesture end (MB-08)",
     "crates/editor/src/ui.rs", "            if self.dragging == Some(id) {\n                port.end(id);\n                self.dragging = None;\n            }\n            if self.suppressed == Some(id) {", "            if self.dragging == Some(id) {\n                self.dragging = None;\n            }\n            if self.suppressed == Some(id) {",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "dragging_a_slider"]),
    ("editor-restore-drag", "a drag continues to write after a state restore (MB-08)",
     "crates/editor/src/ui.rs", "                port.end(id);\n                self.suppressed = Some(id);", "                port.end(id);",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "a_restore_during_a_drag"]),
    ("editor-model", "the pictures use a fixed depth instead of the parameter (MB-08)",
     "crates/editor/src/ui.rs", "            depth,\n            dispersion: v.get(ParamId::Dispersion),", "            depth: 3.0 + 0.0 * depth,\n            dispersion: v.get(ParamId::Dispersion),",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "the_pictures_are_the_spectrum_math"]),
    ("editor-stale-meter", "stale telemetry is shown as live (MB-08)",
     "crates/editor/src/ui.rs", "self.meter_seen && self.meter_stale < STALE_FRAMES", "self.meter_seen",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "meters_and_the_live_view"]),
    ("preset-overwrite", "saving a preset overwrites without confirmation (MB-08)",
     "crates/editor/src/library.rs", "if target.exists() && !overwrite {", "if false && target.exists() && !overwrite {",
     ["-p", "mandelbrot-editor", "--lib", "never_overwrites"]),
    # ---- MB-09: CLAP --------------------------------------------------------------------
    ("clap-id", "the CLAP ID changed (MB-09)",
     "crates/core/src/lib.rs", 'pub const CLAP_ID: &str = "com.leo-aa88.mandelbrot";', 'pub const CLAP_ID: &str = "com.leo-aa88.mandelbrot2";',
     ["-p", "mandelbrot-clap", "--test", "mb09_clap_abi", "entry_factory_and_descriptor"]),
    ("clap-instrument", "the CLAP plugin is declared an effect (MB-09)",
     "crates/clap/src/lib.rs", ".with_features([INSTRUMENT, SYNTHESIZER, STEREO])", ".with_features([AUDIO_EFFECT, STEREO])",
     ["-p", "mandelbrot-clap", "--test", "mb09_clap_abi", "entry_factory_and_descriptor"]),
    ("clap-note-end", "NOTE_END events are not sent (MB-09)",
     "crates/clap/src/lib.rs", "            out.try_push(NoteEndEvent::new(end.offset, pckn)).is_ok()", "            NoteEndEvent::new(end.offset, pckn).as_raw().key >= -1 || out.try_push(NoteEndEvent::new(end.offset, pckn)).is_ok()",
     ["-p", "mandelbrot-clap", "--test", "mb09_clap_abi", "notes_automation_and_controllers"]),
    ("clap-midi-dialect", "the note port does not accept MIDI (MB-09)",
     "crates/clap/src/lib.rs", "supported_dialects: NoteDialects::CLAP | NoteDialects::MIDI,", "supported_dialects: NoteDialects::CLAP,",
     ["-p", "mandelbrot-clap", "--test", "mb09_clap_abi", "ports_are_no_audio_in"]),
    ("clap-sleep", "the CLAP plugin asks to sleep (MB-09)",
     "crates/clap/src/lib.rs", "        Ok(ProcessStatus::Continue)", "        Ok(ProcessStatus::Sleep)",
     ["-p", "mandelbrot-clap", "--test", "mb09_clap_abi", "notes_automation_and_controllers"]),
    # ---- MB-10: VST3 --------------------------------------------------------------------
    ("vst3-class-id", "the VST3 processor class ID changed (MB-10)",
     "crates/vst3/src/lib.rs", "pub const PROCESSOR_CID: TUID = uid(0x7F68D91F,", "pub const PROCESSOR_CID: TUID = uid(0x7F68D91E,",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "factory_exports_two_classes"]),
    ("vst3-audio-input", "the VST3 processor accepts an audio input arrangement (MB-10)",
     "crates/vst3/src/lib.rs", "if numIns != 0 || numOuts != 1 || outputs.is_null() {", "if numOuts != 1 || outputs.is_null() {",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "buses_are_an_event_input"]),
    ("vst3-tie-order", "controllers are applied before patch parameters at one sample (MB-10)",
     "crates/vst3/src/lib.rs", "            for pass in 0..2 {", "            for pass in [1, 0] {",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "the_tie_order"]),
    ("vst3-midi-mapping", "every channel's controllers map to channel 1 (MB-10)",
     "crates/vst3/src/lib.rs", "unsafe { *id = midi_param_id(channel as u8, *kind) };", "unsafe { *id = midi_param_id(0 * channel as u8, *kind) };",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "midi_mapping_assigns"]),
    ("vst3-silence-flags", "every block is flagged silent (MB-10)",
     "crates/vst3/src/lib.rs", "if engine.last_block_silent() { 0b11 } else { 0 }", "if engine.last_block_silent() { 0b11 } else { 0b11 }",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "notes_automation_and_mapped_controllers"]),
    ("vst3-tail", "a held note is reported as a finite tail (MB-10)",
     "crates/vst3/src/lib.rs", "        if self.held.load(Ordering::Acquire) {\n            // A held key or pedal is not a finite tail.", "        if self.held.load(Ordering::Acquire) && false {\n            // A held key or pedal is not a finite tail.",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "lifecycle_tail_latency"]),
    ("vst3-stale-edit", "an editor edit older than a component state reaches the host (MB-10)",
     "crates/vst3/src/lib.rs", "Some(e) if e.kind == EditKind::Value && e.epoch != self.epoch() => {}", "Some(e) if e.kind == EditKind::Value && e.epoch != self.epoch() && e.epoch > 200 => {}",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "editor_edits_reach_the_host"]),
    ("vst3-sync-handler", "the host handler is called from inside the editor's set (MB-10)",
     "crates/vst3/src/lib.rs", "        let pushed = lock(&self.edits).push(e);", "        let pushed = lock(&self.edits).push(e);\n        self.drain_edits();",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "editor_edits_reach_the_host"]),
    # ---- MB-13: packaging ---------------------------------------------------------------
    ("package-checksum", "a package with a corrupted file verifies (MB-13)",
     "xtask/src/package.rs", "        if &actual != hash {", "        if &actual != hash && hash.is_empty() {",
     ["-p", "xtask", "verification_fails_closed"]),
    ("package-extra-file", "a package with an extra file verifies (MB-13)",
     "xtask/src/package.rs", '        if rel != "SHA256SUMS" && !expected.contains(&rel) {', '        if rel != "SHA256SUMS" && !expected.contains(&rel) && rel.is_empty() {',
     ["-p", "xtask", "verification_fails_closed"]),
    ("install-overwrite", "install replaces an installed plugin without --force (MB-13)",
     "xtask/src/package.rs", "        if present(existing) && !force {", "        if present(existing) && !force && force {",
     ["-p", "xtask", "install_goes_only_where_told"]),
    ("preset-distance", "two factory presets may measure the same (MB-12)",
     "xtask/src/listen.rs", "pub const MIN_PRESET_DISTANCE_DB: f64 = 3.0;", "pub const MIN_PRESET_DISTANCE_DB: f64 = 300.0;",
     ["-p", "xtask", "every_factory_preset_renders"]),
    # ---- MB-15: release guards ----------------------------------------------------------
    ("release-stale-ci", "a green CI run for another commit lets a release through (MB-15)",
     "scripts/release/check_ci.py", 'for_commit = [r for r in runs if isinstance(r, dict) and r.get("headSha") == sha]', "for_commit = [r for r in runs if isinstance(r, dict)]",
     [PY, "CheckCi"]),
    ("release-newest-ci", "an older green CI run outweighs a newer failed one (MB-15)",
     "scripts/release/check_ci.py", 'if conclusion != "success":', 'if conclusion != "success" and len(mine) == 1:',
     [PY, "CheckCi"]),
    ("release-unfinished-ci", "an unfinished CI run counts as green (MB-15)",
     "scripts/release/check_ci.py", 'if status != "completed":', 'if status != "completed" and status is None:',
     [PY, "CheckCi"]),
    ("release-tag-conflict", "an existing target tag does not stop a release (MB-15)",
     "scripts/release/resolve_version.sh", '    fail "tag ${tag} already exists"', '    echo "tag ${tag} already exists" >&2',
     [PY, "ResolveVersion"]),
    ("release-tag-commit", "a tag that points at another commit is released (MB-15)",
     "scripts/release/resolve_version.sh", '  [ "$tagged" = "$commit" ] || fail', '  [ "$tagged" = "$commit" ] || echo',
     [PY, "ResolveVersion"]),
    ("release-semver", "a malformed tag is accepted as a version (MB-15)",
     "scripts/release/resolve_version.sh", '[[ "$version" =~ $semver ]] || fail "${tag} is not vMAJOR.MINOR.PATCH or vMAJOR.MINOR.PATCH-PRERELEASE"\n', "",
     [PY, "ResolveVersion"]),
    ("release-bad-stamp", "a version stamp that did not land goes unnoticed (MB-15)",
     "scripts/release/stamp_version.sh", 'if [ "$stamped" != "$version" ]; then', 'if [ "$stamped" != "$version" ] && false; then',
     [PY, "StampVersion"]),
    ("release-lock-drift", "a changed external dependency in the lockfile goes unnoticed (MB-15)",
     "scripts/release/verify_lock.py", '        problems.append(f"external package added or changed: {key[0]} {key[1]}")', "        pass",
     [PY, "VerifyLock", "StampVersion"]),
    ("release-lock-checksum", "a changed checksum in the lockfile goes unnoticed (MB-15)",
     "scripts/release/verify_lock.py", '        if a.get("checksum") != b.get("checksum"):', '        if a.get("checksum") != b.get("checksum") and False:',
     [PY, "VerifyLock"]),
    ("release-dry-run", "a dry run reaches the publishing job (MB-15)",
     ".github/workflows/release.yml", "    if: needs.version.outputs.dry_run != 'true'\n", "",
     [PY, "Workflows"]),
    ("release-write-permission", "the build job may write to the repository (MB-15)",
     ".github/workflows/release.yml", "    timeout-minutes: 90\n    strategy:", "    timeout-minutes: 90\n    permissions:\n      contents: write\n    strategy:",
     [PY, "Workflows"]),
    ("ci-test-subset", "CI on Windows runs a subset of the tests (MB-15)",
     ".github/workflows/ci.yml", "          cargo test --workspace --locked --no-fail-fast 2>&1 | tee test.log\n        env:\n          MB_REQUIRE_DISPLAY: \"1\"\n          GALLIUM_DRIVER: llvmpipe", "          cargo test --workspace --locked --no-fail-fast --test 'mb0*' 2>&1 | tee test.log\n        env:\n          MB_REQUIRE_DISPLAY: \"1\"\n          GALLIUM_DRIVER: llvmpipe",
     [PY, "Workflows"]),
    ("ci-inventory", "a test target that did not run goes unnoticed (MB-15)",
     "scripts/check_test_inventory.py", '            problems.append(f"{target} did not run")', "            pass",
     [PY, "Inventory"]),
    ("ci-unpinned-action", "a workflow uses an action by tag instead of by commit (MB-15)",
     ".github/workflows/ci.yml", "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n      - name: System packages", "      - uses: actions/checkout@v7\n      - name: System packages",
     [PY, "Workflows"]),
    # ---- review of 2026-12-11: behaviour added after the adversarial review --------------
    ("denormal-floor", "amplitudes far below audibility are kept, as subnormal numbers (MB-06)",
     "crates/core/src/voice.rs", "pub const QUIET: f32 = 1.0e-20;", "pub const QUIET: f32 = 0.0;",
     CORE + ["--test", "mb06_realtime", "a_weight_that_glides_to_nothing"]),
    ("tiny-values-kept", "a parameter value of 1e-300 is not taken as zero (MB-06, MB-07)",
     "crates/core/src/params.rs", "    if v.abs() < TINY {", "    if v.abs() < 0.0 {",
     CORE + ["--test", "mb07_state", "a_value_too_small_to_mean_anything"]),
    ("overflow-forgets-note-ends", "an overflowing block ends voices without telling the host (MB-04, MB-05)",
     "crates/core/src/engine.rs", "        self.bank.panic();\n        self.clear_bends();", "        self.bank.reset();\n        self.clear_bends();",
     CORE + ["--test", "mb05_timing", "an_overflowing_block_fails_closed"]),
    ("core-malformed-uncounted", "the engine does not check the events it is handed (MB-05)",
     "crates/core/src/engine.rs", "        if !kind.is_well_formed() {", "        if false && !kind.is_well_formed() {",
     CORE + ["--test", "mb05_timing", "malformed_and_out_of_range_events"]),
    ("state-version-float", "a state whose version is 1.0 is accepted (MB-07)",
     "crates/core/src/state.rs", "        Some(J::Int(v)) if *v == STATE_VERSION as f64 => {}", "        Some(J::Int(v) | J::Num(v)) if *v == STATE_VERSION as f64 => {}",
     CORE + ["--test", "mb07_state", "a_rejected_document_leaves_a_running_engine"]),
    ("meter-mixed-snapshot", "a meter reading may mix two blocks (MB-08)",
     "crates/core/src/rt.rs", "            if before % 2 == 0 && self.guard.load(Ordering::Acquire) == before {", "            if before == before {",
     CORE + ["--lib", "a_meter_reading_never_mixes_two_blocks"]),
    ("clap-gesture-dropped", "a gesture event the host's queue refuses is dropped (MB-07, MB-09)",
     "crates/clap/src/lib.rs", "                if !core.host_took(pushed.is_ok()) {\n                    break;\n                }\n                let _ = core.queue.pop();\n            }\n            EditKind::Value => {",
     "                let _ = pushed;\n                let _ = core.queue.pop();\n            }\n            EditKind::Value => {",
     ["-p", "mandelbrot-clap", "--test", "mb07_clap_editor_path", "a_full_host_output_queue"]),
    ("clap-restore-not-republished", "automation published after a restore was posted survives it in the host's read-back (MB-07)",
     "crates/clap/src/lib.rs", "        core.params.set_all(engine.values());\n", "",
     ["-p", "mandelbrot-clap", "--test", "mb07_clap_editor_path", "a_value_the_audio_thread_published"]),
    ("clap-refused-edit-published", "an edit the full backlog refused is still what the host reads back (MB-07)",
     "crates/clap/src/lib.rs", "                self.0.params.replace_if(id, plain, previous);", "                let _ = previous;",
     ["-p", "mandelbrot-clap", "--test", "mb07_clap_editor_path", "a_value_the_full_backlog_refuses"]),
    ("vst3-close-order", "closing the view during a drag ends the gesture from the editor's thread (MB-10, Linux, needs a display)",
     "crates/vst3/src/lib.rs", "        let slot = lock(&self.window).take();\n        if let Some(WindowSlot(w)) = slot {\n            w.close();\n        }\n        self.stop_timer();\n",
     "        self.stop_timer();\n        let slot = lock(&self.window).take();\n        if let Some(WindowSlot(w)) = slot {\n            w.close();\n        }\n",
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_gui"]),
    ("vst3-units-doubled", "VST3 reports a unit next to a text that already carries it (MB-10)",
     "crates/vst3/src/lib.rs", '            // twice or contradict it.\n            copy_wstring("", &mut info.units);', '            // twice or contradict it.\n            copy_wstring(d.unit_label(), &mut info.units);',
     ["-p", "mandelbrot-vst3", "--test", "mb10_vst3_abi", "parameters_are_the_schema"]),
    ("editor-meter-under-reads", "the meters show 0.93 of the real peak (MB-08)",
     "crates/editor/src/ui.rs", "            self.hold_pre = self.hold_pre.max(m.pre_peak);", "            self.hold_pre = self.hold_pre.max(m.pre_peak) * 0.93;",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "a_steady_level_is_shown_as_itself"]),
    ("editor-loaded-status-lies", "a preset the plugin refused is reported as loaded (MB-08)",
     "crates/editor/src/ui.rs", "        self.status = if refused == 0 { loaded } else {", "        self.status = if refused < 99 { loaded } else {",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "a_full_edit_queue_is_visible"]),
    ("editor-note-ends-hidden", "dropped note ends are counted but not shown (MB-08)",
     "crates/editor/src/ui.rs", "            if m.note_ends_dropped > 0 {", "            if m.note_ends_dropped > u32::MAX - 1 {",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "diagnostics_from_the_engine"]),
    ("install-through-dangling-link", "install writes through a link that points nowhere (MB-13)",
     "xtask/src/package.rs", "    path.symlink_metadata().is_ok()", "    path.exists()",
     ["-p", "xtask", "install_never_writes_through_a_link"]),
    ("abi-smoke-version", "the version a CLAP binary reports is not compared (MB-13; needs a built package)",
     "xtask/src/abi.rs", "    if reported != [version] {", "    if reported.is_empty() {",
     [PY, "--package", "PackageExpectations"]),
    ("pins-loose-accepted", "a dependency without an exact pin passes the audit (MB-15)",
     "scripts/check_pins.py", '            if not EXACT.match(dep.get("req", "")):', "            if False:",
     [PY, "Pins"]),
    ("release-pr-run-counts", "a green pull-request run counts as CI for the commit (MB-15)",
     "scripts/release/check_ci.py", '    mine = [r for r in for_commit if r.get("event") == "push"]', "    mine = for_commit",
     [PY, "CheckCi"]),
    ("ci-windows-loses-a-gate-step", "the Windows job stops checking that every test target ran (MB-15)",
     ".github/workflows/ci.yml", "        run: python scripts/check_test_inventory.py test.log", "        run: echo skipped",
     [PY, "Workflows"]),
    # ---- second review of 2026-12-11 -----------------------------------------------------
    ("ci-inventory-colour", "the test inventory cannot read a coloured cargo log, as CI writes it (MB-15)",
     "scripts/check_test_inventory.py", '    for line in ANSI.sub("", log).splitlines():', "    for line in log.splitlines():",
     [PY, "Inventory"]),
    ("clap-restore-lost-at-deactivation", "a restore the audio thread never took is lost when the host deactivates (MB-07)",
     "crates/clap/src/lib.rs", "    settle_untaken_restore(&core.mailbox, &core.params, seen);", "    let _ = (&core.mailbox, seen, settle_untaken_restore);",
     ["-p", "mandelbrot-clap", "--test", "mb07_clap_editor_path", "a_restore_the_audio_thread_never_took"]),
    ("clap-refusing-host-stalls", "a host that keeps refusing gesture reports holds back every edit (MB-07, MB-09)",
     "crates/clap/src/lib.rs", "        if streak < GIVE_UP_AFTER {", "        if streak < u32::MAX {",
     ["-p", "mandelbrot-clap", "--test", "mb07_clap_editor_path", "a_host_that_keeps_refusing"]),
    ("clap-gives-up-at-once", "a report the host refused once is dropped (MB-07, MB-09)",
     "crates/clap/src/lib.rs", "        if streak < GIVE_UP_AFTER {", "        if streak < 1 {",
     ["-p", "mandelbrot-clap", "--test", "mb07_clap_editor_path", "a_host_that_refuses_for_a_while"]),
    ("store-unconditional-rollback", "taking a refused edit back overwrites whatever was written meanwhile (MB-07)",
     "crates/core/src/rt.rs", "        self.values[id.index()].compare_exchange(expected.to_bits(), new.to_bits(), Ordering::Relaxed, Ordering::Relaxed).is_ok()",
     "        let _ = expected;\n        self.values[id.index()].store(new.to_bits(), Ordering::Relaxed);\n        true",
     CORE + ["--lib", "rt::tests"]),
    ("tiny-normalized-kept", "a normalized value of 1e-33 is stored as 9e-34 (MB-06, MB-07, MB-10)",
     "crates/core/src/params.rs", "n.is_finite().then(|| flush_tiny(self.to_plain(n)).clamp(self.min, self.max))", "n.is_finite().then(|| self.to_plain(n))",
     CORE + ["--lib", "automation_too_small"]),
    ("fault-note-end-late", "note ends of the fault path are stamped one sample late (MB-04, MB-06)",
     "crates/core/src/engine.rs", "            self.bank.panic();\n            self.bank.now = self.bank.now.wrapping_add(1);",
     "            self.bank.now = self.bank.now.wrapping_add(1);\n            self.bank.panic();",
     CORE + ["--test", "mb06_realtime", "a_fault_silences"]),
    ("fault-keeps-voices", "a fault leaves the voices running (MB-06)",
     "crates/core/src/engine.rs", "            self.faults = self.faults.saturating_add(1);\n            self.bank.panic();", "            self.faults = self.faults.saturating_add(1);",
     CORE + ["--test", "mb06_realtime", "a_fault_silences"]),
    ("editor-refused-value-loaded", "a preset whose values the plugin refused is reported as loaded (MB-08)",
     "crates/editor/src/ui.rs", "            port.rejected_edits() == rejected\n", "            true\n",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "a_full_edit_queue_is_visible"]),
    ("editor-busy-meter-live", "an incomplete meter reading is shown as live data (MB-08)",
     "crates/editor/src/ui.rs", "        if let Some((m, seq)) = reading.filter(|(_, seq)| *seq != self.meter_seq) {",
     "        if let Some((m, seq)) = Some(reading.unwrap_or((Meter::default(), self.meter_seq.wrapping_add(1)))).filter(|(_, seq)| *seq != self.meter_seq) {",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "a_reopened_editor_shows_no_meter"]),
    ("editor-refused-reports-hidden", "dropped gesture reports are counted but not shown (MB-08)",
     "crates/editor/src/ui.rs", "        if refused > 0 {", "        if refused > u64::MAX - 1 {",
     ["-p", "mandelbrot-editor", "--test", "mb08_editor", "diagnostics_from_the_engine"]),
    ("mutation-repair-overwrites", "repairing an interrupted mutation run overwrites newer work (AGENTS: preserve user work)",
     "scripts/mutation_check.py", "        if current == mutated:\n            path.write_text(original)", "        if current is not None:\n            path.write_text(original)",
     [PY, "MutationRepair"]),
    ("ci-about-without-cli", "CI installs cargo-about without the feature that builds its command (MB-15)",
     ".github/workflows/ci.yml", "          cargo install --locked --features cli cargo-about@0.9.2", "          cargo install --locked cargo-about@0.9.2",
     [PY, "Workflows"]),
    ("ci-unit-tests-not-inventoried", "a package's unit tests can be filtered out unnoticed (MB-15)",
     "scripts/check_test_inventory.py", '            targets.append(f"unit:{crate_name(member)}")', "            pass",
     [PY, "Inventory"]),
]


def run_test(args):
    """Returns (exit code, a test really ran and failed, the mutant built, names of failed tests)."""
    if args[0] == PY:
        cmd = [sys.executable, "scripts/test_release_scripts.py"] + args[1:]
        p = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
        out = p.stdout + p.stderr
        failed = re.findall(r"^(?:FAIL|ERROR): (\w+)", out, re.M)
        ran = bool(re.search(r"^Ran \d+ tests?", out, re.M))
        built = "SyntaxError" not in out and "ImportError" not in out and ran
        return p.returncode, ran and bool(failed), built, failed
    cmd = ["cargo", "test", "--locked"] + args
    p = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    out = p.stdout + p.stderr
    built = "error[E" not in out and "could not compile" not in out and "error: " not in out.split("Running")[0]
    failed = re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M)
    ran = "test result: FAILED" in out and bool(failed)
    return p.returncode, ran, built, failed


def save_backup(rel, original, mutated):
    """Records, before a file is mutated, its original and its mutated text.

    Written to a temporary name and renamed, so a backup is either complete or absent."""
    import json
    import os

    saved = BACKUP / (str(rel) + ".json")
    saved.parent.mkdir(parents=True, exist_ok=True)
    partial = saved.with_name(saved.name + ".partial")
    partial.write_text(json.dumps({"file": str(rel), "original": original, "mutated": mutated}))
    os.replace(partial, saved)
    return saved


def repair_interrupted_run():
    """Puts back a file that a killed run left mutated. Returns False if it refused to.

    Only a file that still holds exactly the mutated text is restored. A file that was changed
    since (someone repaired or edited it) is left alone and so is its backup: overwriting it with
    the old original would destroy newer work. The user decides; the run stops."""
    import json

    if not BACKUP.is_dir():
        return True
    ok = True
    for partial in BACKUP.rglob("*.partial"):
        partial.unlink()  # a backup that was never completed: its mutation was never applied
    for saved in sorted(BACKUP.rglob("*.json")):
        try:
            record = json.loads(saved.read_text())
            rel, original, mutated = record["file"], record["original"], record["mutated"]
        except (ValueError, KeyError, TypeError):
            print(f"{saved}: unreadable backup of an interrupted run; nothing was restored from it", flush=True)
            ok = False
            continue
        path = ROOT / rel
        current = path.read_text() if path.exists() else None
        if current == mutated:
            path.write_text(original)
            print(f"restored {rel} from an interrupted run", flush=True)
        elif current != original:
            print(f"{rel} was changed after an interrupted run left it mutated; it was NOT restored."
                  f" Compare it with the original in {saved}, then delete that file.", flush=True)
            ok = False
            continue
        saved.unlink()
    return ok


def baseline(args, cache):
    """Runs a guarding test on the unmutated tree, once per command. Returns '' if it passes."""
    key = tuple(args)
    if key not in cache:
        if args[0] == PY:
            p = subprocess.run([sys.executable, "scripts/test_release_scripts.py"] + args[1:], cwd=ROOT, capture_output=True, text=True)
            out = p.stdout + p.stderr
            ran = re.search(r"^Ran (\d+) tests?", out, re.M)
            passed = p.returncode == 0 and ran is not None and int(ran.group(1)) > 0
        else:
            p = subprocess.run(["cargo", "test", "--locked"] + args, cwd=ROOT, capture_output=True, text=True)
            out = p.stdout + p.stderr
            counts = [int(n) for n in re.findall(r"test result: ok\. (\d+) passed", out)]
            passed = p.returncode == 0 and sum(counts) > 0
        cache[key] = "" if passed else "the guarding test does not pass (or runs nothing) without the mutation"
    return cache[key]


def main():
    only = None
    out_path = None
    argv = sys.argv[1:]
    if "--only" in argv:
        only = argv[argv.index("--only") + 1]
        if only not in {m[0] for m in MUTATIONS}:
            print(f"--only {only}: no mutation has that name", file=sys.stderr)
            sys.exit(2)
    if "--out" in argv:
        if only:
            print("--out records a complete run: it cannot be combined with --only", file=sys.stderr)
            sys.exit(2)
        out_path = ROOT / argv[argv.index("--out") + 1]

    def interrupted(signum, _frame):
        raise KeyboardInterrupt(f"signal {signum}")

    for name in ("SIGTERM", "SIGHUP"):
        if hasattr(signal, name):
            signal.signal(getattr(signal, name), interrupted)
    if not repair_interrupted_run():
        sys.exit(2)
    rows = []
    ok = True
    touched = set()
    baselines = {}

    def modified():
        """Tracked files that differ from HEAD."""
        out = subprocess.run(["git", "diff", "--name-only"], cwd=ROOT, capture_output=True, text=True).stdout
        return set(out.split())

    modified_before = modified()
    for name, what, rel, old, new, args in MUTATIONS:
        if only and name != only:
            continue
        path = ROOT / rel
        original = path.read_text()
        count = original.count(old)
        shown = ("python3 scripts/test_release_scripts.py " + " ".join(args[1:])) if args[0] == PY else ("cargo test --locked " + " ".join(args))
        if count != 1:
            rows.append((name, what, shown, f"NOT APPLIED (pattern found {count} times)", ""))
            ok = False
            print(f"{name}: pattern found {count} times", flush=True)
            continue
        broken = baseline(args, baselines)
        if broken:
            rows.append((name, what, shown, f"INVALID ({broken})", ""))
            ok = False
            print(f"{name}: {broken}", flush=True)
            continue
        touched.add(rel)
        t0 = time.time()
        mutated = original.replace(old, new)
        saved = save_backup(rel, original, mutated)
        try:
            path.write_text(mutated)
            code, ran, built, failed = run_test(args)
        finally:
            path.write_text(original)
            saved.unlink()
        if path.read_text() != original:
            print(f"{name}: {rel} was not restored", flush=True)
            sys.exit(2)
        if not built:
            verdict = "INVALID (mutant does not build)"
            ok = False
        elif code != 0 and ran:
            verdict = "KILLED"
        elif code != 0:
            verdict = "INVALID (the run failed without a failing test)"
            ok = False
        else:
            verdict = "SURVIVED (test still passes)"
            ok = False
        rows.append((name, what, shown, verdict, ", ".join(sorted(set(failed)))[:160]))
        print(f"{name}: {verdict} [{time.time() - t0:.0f} s] {', '.join(failed[:2])}", flush=True)
    # Everything is back as it was: each file was compared with its original right after the
    # run, and the set of files that differ from HEAD is the same as before the first mutation
    # (empty, when the check is run on a clean tree).
    modified_after = modified()
    # Judged on the files this check mutated. Other files that changed meanwhile were edited by
    # someone else; they are named, but they say nothing about the restore.
    left_changed = (modified_after ^ modified_before) & touched
    others = sorted((modified_after ^ modified_before) - touched)
    if left_changed:
        restored = f"NOT RESTORED: {sorted(left_changed)} differ(s) from HEAD now and did not before"
        ok = False
    elif modified_after & touched:
        restored = "restored to its state before the check (which had uncommitted changes in mutated files: re-run on a clean tree for the record)"
    else:
        restored = "restored: `git diff` is empty for every mutated file"
    if others:
        restored += f" (files the check did not mutate changed during the run: {others}; re-run for the record)"
    head = subprocess.run(["git", "rev-parse", "--short", "HEAD"], cwd=ROOT, capture_output=True, text=True).stdout.strip()
    lines = [
        "# Mutation checks",
        "",
        f"Produced by `python3 scripts/mutation_check.py --out docs/verification/mutation.md` at commit `{head}`.",
        "Each row breaks one place in production code (the engine, an adapter, the editor, a tool, a release script or a",
        "workflow), runs the guarding test, and restores the file. KILLED means that test failed, as it must; the last",
        "column names the test that failed. Every guarding test passed on the unmutated tree first. A mutant that does",
        "not build would be INVALID, never KILLED.",
        "",
        "| Mutation | Behaviour removed | Test | Result | Failing test |",
        "|---|---|---|---|---|",
    ]
    for name, what, shown, verdict, failed in rows:
        lines.append(f"| `{name}` | {what} | `{shown}` | {verdict} | {failed} |")
    killed = sum(1 for r in rows if r[3] == "KILLED")
    lines += ["", f"{killed} of {len(rows)} mutations killed. Working tree {restored}."]
    text = "\n".join(lines) + "\n"
    if out_path:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(text)
    print(f"{killed}/{len(rows)} killed; {restored}")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
