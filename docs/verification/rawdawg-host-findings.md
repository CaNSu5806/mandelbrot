# rawDAWg host findings (to report upstream; nothing was changed in rawDAWg)

Reference host: rawDAWg, `rawdawg-audio/rawDAWg`. Read at `ca709fdfd2c4f1494c08c12b7ec5f5a3b337afab` (2026-12-11
15:04 -03:00); while this work was in progress the owner committed `ef18f646401d3482074f7ade084bb3d475c84aef`
(17:07 -03:00, repository links only: `git diff ca709fd ef18f64 -- crates` changes URL strings and no hosting
behaviour). Line references below hold for both. The checkout was only read; nothing in it was edited, built or
committed by this project.

Each section says how the fact was established: **read from source** (not yet exercised) or **confirmed by running**
(with the command). Nothing here is specific to Mandelbrot, and Mandelbrot contains no code path that depends on
rawDAWg.

## 1. Offline export and `--headless-render` do not run third-party plugins

Status: **read from source** at both SHAs; the run that confirms it for an instrument is recorded in
[rawdawg.md](rawdawg.md).

* `crates/audio-engine/src/offline.rs:143-145` compiles the project with an empty externals map;
  `crates/audio-engine/src/plan.rs:491-500` calls `compile_with(…, &mut crate::externals::NoExternals)`;
  `NoExternals` (`crates/audio-engine/src/externals.rs:23-30`) returns `Ok(None)` for every instance.
* The result is a missing-plugin stand-in: **silent for an instrument**, pass-through for an insert
  (`plan.rs:249-289, 299-301, 358-361`). `missing_plugins` is discarded and no warning is printed.
* Both `--headless-render` (`crates/app/src/cli.rs:207-229`) and File › Export (`crates/app/src/ui/export.rs:316-319`)
  take this path. Third-party plugins run only in the live GUI engine, and only while an audio device is running
  (`crates/app/src/ui/mod.rs:834, 869-878`).

Event Horizon recorded the same for effects at `26876b0`. For an instrument the consequence is stronger: the export of
a channel played by a third-party instrument is silence, without a warning.

**Minimal reproduction (any third-party instrument):** copy `fixtures/demo.rawdawg`, replace `channels[0].instrument`
with a third-party instrument instance (shape in section 4), run
`rawdawg --headless-render <copy> --output a.wav --mode pattern --tail 2`. Expected: the instrument is in `a.wav`, or
the export refuses or warns. Actual: silence for that channel, exit 0.

## 2. CLAP instrument hosting (read from source, `crates/plugin-host/src/clap.rs`)

* Classified as an instrument by the `instrument` feature and no `audio-effect` feature (`describe.rs:45-46`,
  `app/src/ui/mod.rs:3500-3511`).
* Only note port 0 is examined; `supported_dialects` decides, `preferred_dialect` is ignored (`clap.rs:296-303`).
* Notes are sent as `CLAP_EVENT_NOTE_ON/OFF` on port 0 with the event's channel, key and a **real note ID ≥ 0**
  (`(source tag << 24) | id`; sequencer IDs restart at 0 on every loop pass) when the port lists the CLAP dialect
  (`clap.rs:802-841`). Note-off velocity is always 0.
* Pitch bend, every CC (CC64 sustain, CC120, CC123, mod wheel) and channel pressure are sent **only as
  `CLAP_EVENT_MIDI`, and only if note port 0 also lists the MIDI dialect** (`clap.rs:854-863`). A plugin that
  declares only the CLAP dialect gets no bend and no sustain.
* `NOTE_CHOKE` is never sent. A global all-notes-off becomes CC123 for a MIDI-capable port, otherwise a `NOTE_OFF`
  with key −1 and note ID −1 on one channel (`clap.rs:846-853`). Panic is staged on channel 0 only (host issue #57).
* **Plugin output events are never read** (`clap.rs:958, 1007`): `NOTE_END`, parameter gestures and values from the
  plugin are ignored; the host polls `params.get_value` on its main thread. Process status is ignored (the plugin is
  processed every block, also while the transport is stopped).
* `activate` and `start_processing` are both called on the main thread (`clap.rs:594-611`); `reset()` is in practice
  never called; transport stop sends note-offs, no `stop_processing`.
* Host extensions offered: `timer-support`, `gui`, `params`, `posix-fd-support`. `request_callback` is recorded and
  never serviced (`host.rs:46-56`). The scanner's host offers no extensions at all.
* Editor: embedded only (X11 / Win32), `create → set_scale(1.0) → get_size → can_resize → set_parent → show`; `hide`
  is never called. **On close the host deletes the plugin's timers without the plugin unregistering them**
  (`clap.rs:439-445`).

## 3. VST3 instrument hosting (read from source, `crates/plugin-host/src/vst3.rs`)

* Instrument = the `PClassInfo2` sub-categories contain `Instrument` (`vst3.rs:608-621`).
* On Linux `ModuleEntry` is called with a **null** library handle (`vst3.rs:68-126`).
* `setBusArrangements` is called with one `kStereo` per bus; for an instrument without audio input `numIns` is 0 and
  the inputs pointer is a dangling non-null pointer (`vst3.rs:1203-1236`). Anything but `kResultTrue`/`kResultOk`
  turns the plugin into a silent stand-in. 32-bit samples only; `maxSamplesPerBlock` 8192.
* Events: `NoteOnEvent` / `NoteOffEvent` with `noteId ≥ 0`, velocity `0..1`, bus 0 (`vst3.rs:1570-1626`).
* **There is no `IMidiMapping` anywhere in the host**: a VST3 instrument receives **no pitch bend, no sustain pedal
  and no channel-mode messages** in rawDAWg. This is a host limitation; Mandelbrot implements the standard mapping
  and it is exercised by its own ABI tests and other hosts.
* Parameter queues are capped at 64 points per parameter per block; the rest are dropped silently
  (`vst3.rs:1551-1561`). `outputParameterChanges->addParameterData` returns null.
* `IConnectionPoint` is connected both ways when both sides implement it (`vst3.rs:932-937`).
* `performEdit` is forwarded to the processor; `beginEdit`/`endEdit` are ignored; `restartComponent` is recorded and
  not acted on.
* A parameter flush while inactive runs `setupProcessing(kOffline, 64, 48000)`, `setActive(1)`, `setProcessing(1)`,
  `process` with `numSamples = 0` and no buses, then deactivates (`vst3.rs:1253-1288`).

## 4. Project files (read from source: `crates/project/src/model.rs`, `plugin_state.rs`, `validate.rs`)

A third-party instrument replaces `channels[i].instrument`:

```json
{
  "id": "<uuid>", "format": "clap", "type_id": "com.leo-aa88.mandelbrot",
  "display_name": "Mandelbrot", "vendor": "leo-aa88", "version": "0.1.0", "state_version": 1,
  "state": { "format": "clap", "plugin_id": "com.leo-aa88.mandelbrot", "clap_state_b64": "<base64 of the state>" },
  "bypass": false, "mix": 1.0, "path_hint": "/abs/path/Mandelbrot.clap"
}
```

VST3: `"format": "vst3"`, `"type_id"` = 32 upper-case hex digits of the processor class ID, and
`"state": {"format":"vst3","plugin_id":"<same>","vst3_component_b64":"…","vst3_controller_b64":"…"}`. `type_id` is the
bare ID (no `clap:` prefix). `"state": null` means plugin defaults. Blobs over 16 KiB are moved to
`plugin-state/<sha256>.bin` on save.

## 5. Command line and isolation (read from source: `crates/app/src/cli.rs`, `plugins.rs`, `prefs.rs`, `scan.rs`)

* `--scan-plugins`, hidden `--catalog FILE`, `--open PATH`, `--headless-render PROJECT --output FILE [--mode
  pattern|song] [--tail S]`, `--device ID`, `--no-audio`, `--list-audio-devices`, `--screenshot FILE.png`,
  `--ui-preset …`. There is no `--rescan-plugins`.
* Linux search paths: `$HOME/.clap`, `/usr/lib/clap`, `/usr/local/lib/clap`, `CLAP_PATH`; `$HOME/.vst3`,
  `/usr/lib/vst3`, `/usr/local/lib/vst3`. Windows: `%COMMONPROGRAMFILES%\CLAP|VST3`,
  `%LOCALAPPDATA%\Programs\Common\CLAP|VST3`, `CLAP_PATH`.
* Linux configuration: `$XDG_CONFIG_HOME/rawdawg` (else `$HOME/.config/rawdawg`), data `$XDG_DATA_HOME/rawdawg`.
  On Windows the configuration directory comes from the known-folder API, **not** from the `APPDATA` variable, so an
  environment variable cannot redirect it; `--catalog FILE` isolates the catalogue only.
* With `--no-audio` plugins are instantiated but never activated or processed.
