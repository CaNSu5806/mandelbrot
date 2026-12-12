# The rawDAWg journey (MB-14)

Mandelbrot run inside an **unmodified** rawDAWg, the reference host. rawDAWg was not patched, rebuilt or
configured for this: the binary is the owner's own release build of
`ef18f646401d3482074f7ade084bb3d475c84aef` (`rawdawg 0.1.0`), and its checkout was only read.

Machine: WSL2 (Ubuntu 22.04) on Windows 11, X11 through WSLg, software OpenGL (`LIBGL_ALWAYS_SOFTWARE=1`), **no sound
card**: the host's audio engine runs in real time against ALSA's `null` device, which discards the samples. Nothing
here was heard. Levels were read from the host's and the plugin's own meters.

## Isolation

Everything rawDAWg reads or writes was redirected into an empty scratch directory: `HOME`, `XDG_CONFIG_HOME`,
`XDG_DATA_HOME`, the catalogue (`--catalog`), the plugin folders (`$HOME/.clap`, `$HOME/.vst3`) and the projects
(copies of rawDAWg's own `fixtures/demo.rawdawg`). The owner's settings, catalogue, projects and installed plugins
were not read or written. `cargo xtask install` was given the scratch folders explicitly.

## How it was driven

`--scan-plugins`, `--headless-render` and `--open` are rawDAWg's own command line. The interactive part (open the
plugin window, drag a control, Play, File › Save) has no command line, so it was done with **real X11 pointer
input** (the XTEST extension) by [`scripts/rawdawg_drive.py`](../../scripts/rawdawg_drive.py), and the window
contents were saved with `XGetImage`. [`scripts/rawdawg_journey.py`](../../scripts/rawdawg_journey.py) runs the whole
journey and **checks the results itself**: the saved project files are parsed, meters are measured in the
screenshots, and the editor's tree view is compared pixel for pixel between runs. The pointer is the desktop's own,
so the driver also checks that nobody else moved it (see "Reliability of the driver").

```bash
cargo xtask package
python3 scripts/rawdawg_journey.py --rawdawg ~/GitHub/rawDAWg --package dist/mandelbrot-0.1.0-linux-x86_64 \
    --scratch <empty scratch dir> --out artifacts/rawdawg \
    --event-horizon "<Event Horizon package>/Event Horizon.clap" | tee docs/verification/logs/rawdawg-journey.txt
```

The log of the recorded run is [logs/rawdawg-journey.txt](logs/rawdawg-journey.txt); a selection of its screenshots
is in [screenshots/](screenshots/).

## What was exercised, per format (CLAP and VST3)

| Step | How it was checked | CLAP | VST3 |
|---|---|---|---|
| Install from the package into a per-user folder | `cargo xtask install --from … --clap-dir … --vst3-dir …`, exit 0 | PASS | PASS |
| Scan | `--scan-plugins`: found, not quarantined, `instrument: true`, `effect: false`, `gui: true`, name, vendor and version as declared | PASS | PASS |
| Load as the instrument of a channel, with a saved state | Project whose instrument state has Depth 4.0 (the default is 3.0); the host's parameter list shows `4.00 levels`, formatted by the plugin | PASS | PASS |
| Parameters listed with the plugin's own text | Screenshot: `1.618`, `80.0 ms`, `1.200 s`, `0.0 dB` | PASS | PASS |
| Open the editor embedded in the host's window | Editor window grabbed: tree, spectrum, waveform, controls, meters drawn | PASS | PASS |
| Edit in the editor reaches the host | Drag Depth in the editor; host shows `1.90 levels`, marks the project unsaved, status "Recorded plugin window edit (Mandelbrot)", Undo enabled | PASS | PASS |
| Play notes from the host's sequencer | Play; the host's master meter goes from dark to level; the editor shows "playing", `Voices 5/16`, its own L/R meters at about −11 dB | PASS | PASS |
| Save | File › Save; `project.json` revision 1, the plugin state inside it has Depth 1.9 | PASS | PASS |
| Reopen | The editor's tree view is pixel-identical to the one saved | PASS | PASS |
| Edit in the host reaches the editor | Drag Depth in the host's parameter list; the editor's tree view changes; saved state has Depth 4.5 | PASS | PASS |
| Route into Event Horizon | Project with Event Horizon (CLAP, the owner's local 0.1.0 package) as insert 1 of the channel's mixer strip: strip and master meters dark when idle, at level while playing | PASS | PASS |

Screenshots: editor in the host while it plays
([CLAP](screenshots/rawdawg-clap-4-editor-playing.png), [VST3](screenshots/rawdawg-vst3-4-editor-playing.png)),
host while it plays ([CLAP](screenshots/rawdawg-clap-5-host-playing.png),
[VST3](screenshots/rawdawg-vst3-5-host-playing.png)), editor after reopening
([CLAP](screenshots/rawdawg-clap-6-editor-reopened.png), [VST3](screenshots/rawdawg-vst3-6-editor-reopened.png)),
editor after the host's edit ([CLAP](screenshots/rawdawg-clap-7-editor-after-host-edit.png),
[VST3](screenshots/rawdawg-vst3-7-editor-after-host-edit.png)), through Event Horizon
([CLAP](screenshots/rawdawg-clap-11-insert-playing.png), [VST3](screenshots/rawdawg-vst3-11-insert-playing.png)).

## What was not exercised

| Step | Status | Why, and how to do it |
|---|---|---|
| Hearing it | NOT RUN | No sound card on this machine. Open one of the projects with a real device and listen. |
| Live MIDI keyboard, typing keyboard | NOT RUN | No MIDI device; synthetic key events do not reach a window under WSLg. Notes came from the host's pattern. |
| Recording notes | NOT RUN | Needs live note input (see above). |
| Pitch bend and sustain from the host | CLAP: sent by the host as MIDI, **not observed** here (the demo pattern contains bend and CC events, but nothing on screen shows their effect); VST3: not sent by rawDAWg at all ([finding 3](rawdawg-host-findings.md)) | With a sound card: play the demo pattern, the fifth note bends. Both paths are covered at the ABI by `mb09_clap_abi` and `mb10_vst3_abi`. |
| Host automation clips | NOT RUN | rawDAWg offers no automation entry for a third-party parameter in the parameter list's context menu at this revision, and the journey did not find another route. The parameter path automation uses (host value → plugin, sample-accurate) was exercised by the host-side drag above and by the ABI tests. |
| Offline export | RUN, and it is silent | A host limitation: [finding 1](rawdawg-host-findings.md). |
| rawDAWg on Windows | NOT RUN | Its configuration directory cannot be redirected by an environment variable ([finding 5](rawdawg-host-findings.md)); running it would touch the owner's live settings. Needs the owner, or a disposable Windows account. |
| Other hosts (REAPER, Bitwig, …) | NOT RUN | None is installed; installing one needs the owner's approval. |

## Observations about the host

Recorded in [rawdawg-host-findings.md](rawdawg-host-findings.md): the silent offline export (confirmed by running),
parameter values carried as 32-bit floats, and the screenshot option that does not exit while a plugin window is
open. None of them is worked around in Mandelbrot.

## Reliability of the driver

The journey uses the desktop's one pointer, which it shares with whoever is at the machine, and it depends on the
window manager putting windows where it is asked to and on rawDAWg registering clicks. All three made runs fail at
scattered places while this was being set up. What the driver does about each:

* **Window moves.** Coordinates were taken before the window manager had moved the plugin window clear of the
  host's controls. The driver waits until the window rests at its new place.
* **Someone else's input.** A pointer moved by someone else sends clicks anywhere. The driver compares the pointer
  with where it put it before and after every click and at the end of every drag, and it presses only when the
  window it aims at is the one under the pointer (a covering window gets no click). A run in which any of this does
  not hold ends as **DISTURBED** (exit status 3): neither a pass nor a finding about the plugin; repeat it. Under
  WSLg the X pointer also follows the real mouse when it passes over these windows, and it moves to the real mouse
  when a new window maps; so the pointer is not checked after the one click that opens a window (where that press
  landed is checked just before it).
* **Clicks rawDAWg did not register.** The click on "Open plugin window" sometimes does nothing; the editor opens
  normally when clicked again. The driver clicks that button until the window exists, at most three times; the
  window must exist, or the run fails.

A missing screenshot fails its check, and screenshots of an earlier run are deleted at the start, so a step that did
not happen cannot pass by comparison with an old picture.

Tally. With the plugin build of the first review (`77a03a2`): four runs failed before the first two measures (one
more passed), then three passed. With the build of the second review (`2f39430`): one run failed (the plugin window
did not open; the journey then crashed on the missing screenshot), three ended DISTURBED (in one of them every check
passed), and after the last two measures the run passed; that run is the recorded log. A failed check is never
turned into a pass; when a run fails, the screenshots around the failed step (`artifacts/rawdawg/`) show what the
host and the editor looked like. No failure was a plugin result that came out wrong after the input had
demonstrably arrived.
