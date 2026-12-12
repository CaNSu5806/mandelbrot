# ADR 0002 — Invariants, failure model, accepted limitations, verification

Status: accepted · 2026-12-11
Contract: TDD §2, §4, §5, §6.

A counter-example to an invariant or to the failure model below is a defect. A scenario listed under accepted
limitations is not.

## Invariants and how each is kept

| Invariant | Mechanism | Evidence |
|---|---|---|
| Finite output, never above 0.99 | amplitudes of a voice sum to ≤ 1; fixed headroom; soft ceiling; non-finite guard | `mb06_realtime` (adversarial sequences, 16 coherent voices at 0 dB) |
| Exact silence when idle | no voice and no tail → `+0.0`, no arithmetic on the output | `mb06_realtime`, `mb04_notes` |
| No heap allocation **or deallocation**, lock, block, log, I/O or panic on the audio thread | everything allocated in `Engine::new`, `EventBuffer::new` and adapter activation; fixed arrays; a counting allocator in the tests | `mb06_realtime`; ABI tests of both adapters |
| Bounded work per sample and per event | fixed 63-node tree, 16 voices, 128-entry ledger, bounded queues (ADR 0003 lists the bounds) | code review; `queues_are_bounded` |
| Output independent of block partition | per-sample engine; events applied between samples | `mb05_timing` (bit-identical, 8 partitions × 4 rates), ABI tests |
| Phases never reset after note-on | controls change increments and amplitudes only | `mb03_motion_stereo`; oracle comparisons under automation |
| One parameter, state and DSP implementation | `mb_core`; adapters translate events and values only | ABI tests compare both formats with the engine bit for bit |
| Complete, ordered note lifecycle | ledger of logical note-ons with FIFO release; every ended voice reported once | `mb04_notes` |
| A late or stale note-off never releases another note | an off consumes the ledger entry of *its* note-on, voice or no voice | `mb04_notes` |
| State is transactional | whole document parsed and validated into a new value before anything is applied | `state` unit tests, `mb07_state`, ABI tests |
| A restore is newer than every edit made before it | edits carry the restore generation; older values are dropped, gesture ends still delivered | `rt` unit tests, adapter tests |
| The host is never called while the editor holds a lock | ports only queue; delivery in `frame_done` or on the host's timer | adapter tests |
| Honest telemetry | meters come from the audio thread; "audio not running" is shown instead of old data | `mb08_editor` |
| No silent degradation | steals, ledger and event overflows, malformed events, dropped note ends and faults are counted and shown | `mb04`, `mb05`, `mb06`, `mb08` |
| No denormal stall | values below 1e-30 are 0 at admission, amplitudes below 1e-20 are 0 in the voice; smoothers and envelopes end on exact values | `mb06_realtime` (amplitude tables inspected every sample while Decay and Branch Mix glide to nothing) |

## Notes and ownership (the rules)

* **Allocation.** First idle slot (lowest index); else the quietest voice in release (equal level: the oldest); else
  the oldest voice. Age is the order of note-ons; when the 32-bit counter would wrap, the live ages (≤ 16 + 128) are
  renumbered in order.
* **De-click.** A stolen or choked voice hands its last stereo output sample to a 64-sample linear fade in its slot
  (it reaches exactly 0 on the 64th sample). If the slot is cut again while fading, the running fade value and the
  new last sample are added into one new fade: one tail per slot, always.
* **Ledger.** Every note-on is a logical note (channel, key, optional note ID, key down, its voice or none), in a
  fixed array of 128. A note leaves the ledger when its key goes up and no pedal holds it, when it is choked, or when
  its key is up and its voice was stolen.
* **Note-off.**
  * naming channel and key: ends **one** note, the oldest still-held one that matches (and matches the note ID, when
    one is given). No note ID (`−1`): the oldest of that key, ID or not (MIDI semantics, also for CLAP and VST3 hosts
    that send no IDs). A note ID that matches nothing: falls back to the oldest note of that key that carried **no**
    ID; never to a note with a different ID.
  * with a wildcard channel or key (CLAP): every held note it matches.
  * If the matching note's voice was stolen, the off consumes the ledger entry and does nothing else.
* **Choke** (CLAP `NOTE_CHOKE`, CC120): every matching voice stops at once with the de-click, pedal or not, releasing
  voices included; matching ledger entries are removed.
* **Sustain** (CC64 ≥ 64) is per channel: key-ups of that channel are deferred; pedal up releases exactly the notes
  of that channel whose keys are up. **CC123** is a key-up for every held note of the channel (so the pedal still
  holds them). **CC120** chokes the channel and leaves the pedal alone. **CC121** centres the bend and lifts the
  pedal (releasing what it held).
* **MIDI 1.0** note-on with velocity 0 is a note-off. A CLAP or VST3 note-on with velocity 0 is a note-on (silent
  at full velocity sensitivity).
* **Reset** (host `reset`): voices, tails, ledger, pedals, bends, ages, all phases and both LFO phases cleared at
  once, smoothed controls jump to their targets, pending note ends are discarded. No de-click: a reset is a
  discontinuity by definition.
* **State restore:** applied at the start of a block: the patch is replaced, controls jump, LFOs restart at phase 0,
  pedals and bends are cleared, sounding voices are cut through their de-click tails and reported as ended. This is
  a documented transport discontinuity.
* **Note ends** (CLAP `NOTE_END`): one per voice that ended (release finished, stolen, choked, cut by a restore),
  with the channel, key and note ID of its note-on, at the sample it ended. Kept in a fixed queue of 4112; if the
  host's output queue refuses, they stay queued for the next block; if nobody drains, the oldest are dropped and
  counted. No note end is invented: a note that never got a voice produces none. Polyphonic modulation and
  per-note expression are not advertised.

## Event timeline

* Events are applied before the sample at their offset, in arrival order for equal offsets. An offset behind the
  cursor is applied at the cursor; an offset past the block after its last sample.
* **CLAP** delivers one ordered list; it is taken as is. **VST3** delivers note events and one queue per parameter;
  they are merged by offset, and at equal offsets the order is: patch parameters (queue order, then point order),
  then controller parameters (bend, sustain, channel modes), then note events in list order. An equivalent CLAP
  sequence with that tie order produces the same samples (ABI test).
* **Admission limit: 4096 events per block**, automation included. A block with more **fails closed**: every
  automated parameter takes its final value of the block (so the patch equals what the host believes), all notes,
  tails, pedals and bends are reset, the block is exact silence, and `event_overflows` counts it. Every voice that
  is cut this way is reported as ended at the start of the block, and note ends that were still waiting for the host
  are kept (only a host `reset` discards them: the host asked for it). Nothing is queued for later, so no note-off
  can be lost into a backlog. This is the one case where the output depends on block partition, and it is an
  explicitly exceptional input. The internal fault path (a non-finite sample, never expected) ends voices the same
  way.
* **Malformed events** (channel ≥ 16, key ≥ 128, non-finite velocity or bend, a note ID below −1, in any event kind)
  are dropped and counted, by the adapters' checked constructors and again by the engine for whatever it is handed.
  Non-finite automation is ignored; finite out-of-range automation is clamped. State documents are never clamped:
  out of range is rejected, and `version` must be the integer 1 (`1.0` is rejected).
* **Values too small to mean anything.** A parameter value, velocity or bend of magnitude below 1e-30 is taken as
  exactly 0 where it enters (automation, editor, state documents), and an amplitude below 1e-20 (−400 dBFS) is
  exactly 0 inside a voice. Neither changes a sample of the 32-bit output; both keep subnormal numbers, which some
  processors compute a hundred times slower, out of the voice loop (ADR 0003).
* A block of zero frames applies its events and renders nothing.

## Thread transport

* `SharedParams`: the patch as atomics; what the host reads back and what a state save writes.
* Editor → engine (CLAP): `EditBacklog` (bounded at 4096, behind a mutex, never touched by the audio thread) →
  `EditQueue` (lock-free, 1024) → audio thread. **Full policy:** a `Begin` is accepted only if there is room for it
  and for its `End`; an `End` of an accepted `Begin` always fits; a `Value` that does not fit replaces the newest
  queued value of the same parameter and generation, or is rejected; rejections are counted and shown in the editor.
  Gesture pairs are never broken.
* Editor → host (VST3): the same backlog, drained on the host's UI thread into `IComponentHandler`.
* State restore: `RestoreMailbox`, a sequence lock around a complete patch plus the restore count; one writer
  (serialized by a mutex on the non-real-time side); the audio thread reads a whole set or nothing.
* **Generations.** Every restore increments a counter; every editor edit carries the counter's value (6 bits) from
  when it was made. A value older than the patch it would be applied to is dropped; one made after a restore the
  audio thread has not taken yet waits for it. Gesture begin/end reach the host: an event the host's output queue
  refuses stays at the head of the editor's queue, with everything behind it, and is offered again in the next block
  (CLAP), so order is kept and no gesture stays open. A host that refuses 16 times in a row (`GIVE_UP_AFTER`, about
  40 ms at 48 kHz and 128 frames) is taken to be refusing such reports: they are then dropped, counted and shown in
  the editor until one is accepted again, so that the edits behind them keep reaching the engine. On the main thread
  while inactive the same rule covers refused values.
* **The store the host reads back** (`SharedParams`: `get_value`, `getParamNormalized`, saved state) has three
  writers, and their order is fixed as follows. (1) An editor edit and a state restore are serialized by a mutex
  held only by non-real-time threads: an edit is made wholly before a restore (which then replaces it in the store
  and makes it stale in the queue) or wholly after it. (2) The editor publishes its value *before* queueing it, so
  whatever the audio thread writes when it takes the edit, or a host event after it, comes later; a value the full
  backlog refuses is taken back. (3) When the audio thread takes a restore it publishes the engine's whole patch
  again, because automation of the previous patch may have been published after the main thread published the
  restored one. (4) If the host deactivates before any block took a posted restore, deactivation (main thread,
  audio stopped, mailbox writers excluded) publishes the restore again; edits made after it are still queued and are
  written back by the inactive flush or the first block. A value the full backlog refuses is taken back only if the
  store still holds it (compare-and-set), so a value written meanwhile is not overwritten. At rest the store, the
  engine and the editor agree.
* Telemetry: `SharedMeter` (atomics under a sequence lock), published once per block, read by the editor at most
  once per frame. Everything but the peaks belongs to one block; the peaks are the largest since the last reading.
  The reader never waits for the audio thread: if that thread lost the processor in the middle of a publish, there
  is no reading for that frame (`HostPort::meter` returns `Some(None)`) and the editor treats it as nothing new.
* CLAP `tail.get` may be called on the host's main thread while the audio thread processes: it reads a word the
  audio thread publishes after every block, never the engine.

## Overload, misuse and failure

* Unsupported sample rate (outside 32 kHz … 192 kHz or not finite) or maximum block (0 or more than 8192): refused
  at activation; nothing is prepared.
* Anything but one stereo output and 32-bit samples: refused at negotiation (VST3 `setBusArrangements`,
  `canProcessSampleSize`; CLAP port and buffer checks).
* A host that calls VST3 `setActive` while `process` runs: the audio thread only *tries* to take the engine and
  skips the block; it never waits.
* The editor cannot open (no display, no OpenGL): the adapter reports the failure; audio, parameters and state are
  unaffected.
* A host that destroys the parent window, closes during a drag, or opens and closes repeatedly: the open gesture is
  ended, the window is released, GL libraries stay pinned (Linux).

## Accepted limitations (documented, not hidden)

1. **Extreme stealing is audible.** Each cut is a 64-sample linear fade of a held value, not a release: a dense
   burst of steals sounds like soft thumps. Polyphony is 16.
2. **MIDI scope.** Pitch bend is fixed at ±2 semitones (no RPN), per channel. Supported controllers: CC64, CC120,
   CC121, CC123. No aftertouch, mod wheel, program change, MPE, MIDI 2.0 or per-note expression. All 16 channels
   play the same patch.
3. **VST3 controllers need the host's `IMidiMapping` support.** A host without it (rawDAWg) delivers no bend or
   sustain to the VST3 version. Tie order between VST3 queues is defined by this plugin, not by the format.
4. **Ledger overflow** (more than 128 keys down at once) drops ownership of a channel (or of all channels) openly
   rather than guessing which note an off belongs to.
5. **Preset files use an in-editor list** and a path field, not a native file dialog. Overwriting needs a second,
   explicit confirmation. Presets are never replaced silently.
6. **Editor embedding:** Win32 `HWND` and X11 (including XWayland), embedded only, OpenGL only; no fallback
   renderer. On a machine without usable OpenGL the editor refuses to open.
7. **GL libraries stay loaded (Linux)** after the first editor window (unloading them crashes hosts). They are
   recognised by when they appear: every library loaded into the process between the creation of the first editor
   window and its fourth frame (about 0.1 s) is kept. A library that another thread of the host loads in exactly
   that interval (another plugin, during a session load) is kept as well, until the process ends: it cannot be
   unloaded or replaced on disk and reloaded. Nothing else is affected by it.
8. **VST3 telemetry needs `IConnectionPoint`.** Without it the editor shows that meters are unavailable.
9. **VST3 host without `IRunLoop` on Linux:** editor edits are delivered to the host from the editor's thread.
10. **Panics.** None by design on the audio path. CLAP entry points catch one (clack); a VST3 entry point would
    abort the process.
11. **Tail reporting is conservative:** infinite while a key or pedal holds a note, otherwise the longest possible
    release (8 s) plus the de-click, whatever the patch's actual release is.
12. **Performance numbers** are from one machine under WSL2; no audio-device xrun measurement was possible in the
    build environment.

## Verification layers

1. Unit tests in every core module.
2. Acceptance tests MB-01 … MB-07 on the production engine (`crates/core/tests`), with an independent reference
   model for the signal path.
3. MB-08 editor tests with real pointer and keyboard input (`crates/editor/tests`).
4. MB-09 / MB-10 ABI tests that load the built plugin binaries and drive them through CLAP / VST3, including native
   X11 and Win32 embedding (`crates/*/tests`).
5. Tools: `cargo xtask abi-smoke` on packaged artifacts, `bench`, `soak`, `listen`.
6. Release logic: `scripts/test_release_scripts.py` (negative cases).
7. External: validators and hosts; results and open gates in `docs/verification/`.
8. Mutation checks: `scripts/mutation_check.py`, `docs/verification/mutation.md`.
