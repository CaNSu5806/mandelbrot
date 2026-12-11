# Mandelbrot — user guide

Mandelbrot is an instrument. It makes no sound until it receives notes: add it to an instrument track in your host and
play it from a MIDI clip or a keyboard.

## The idea

Every note is a tree of sine partials. The root is the note's fundamental. Each partial has two children:

```text
left child   frequency = Ratio × parent            weight = Decay × (1 − Branch Mix) × parent
right child  frequency = Ratio × parent + Offset   weight = Decay × Branch Mix × parent
```

(frequencies are in units of the fundamental). The tree is six levels deep: 1 + 2 + 4 + 8 + 16 + 32 = 63 partials.
You do not edit partials; you change the rule and the whole spectrum follows.

A few rules worth knowing:

| Ratio | Offset | Branch Mix | You get |
|---|---|---|---|
| 2 | any | 0 | octaves only: 1, 2, 4, 8, 16, 32 |
| 2 | 1 | 0.5 | every harmonic from 1 to 63, each once |
| 3 | 0 | 0 | 1, 3, 9, 27: hollow, clarinet-like |
| 3 | 1 | any | integer partials, unevenly spaced |
| 1.5 | 1 | 0.5 | stacked fifths with shifted copies: bright, glassy |
| φ ≈ 1.618 | 0.37 | 0.5 | inharmonic but related to itself: bell-like, 46 distinct frequencies |
| 1.1 – 1.4 | > 0 | 0.5 | many partials close together: metal, clusters |

When Ratio and Offset are whole numbers the sound is harmonic and has a clear pitch. Otherwise it is inharmonic: the
note you play sets where the lowest partial is, and the rest do not line up with a harmonic series.

## The editor

One window, dark, resizable (900 × 600 by default, 700 × 480 at least).

- **Top row:** preset selector with previous/next, **Save / Load** (your own preset files), **Gain**, and the output
  meters. The meters show the real output of the plugin. "Ceiling active" means the output stage is rounding off
  peaks (see Loudness). If audio is not running, the editor says so instead of showing old values.
- **Spectral tree:** the 63 partials by level. Circle size is loudness, line width is weight. Purple sounds at full
  level, blue is fading in (fractional Depth), orange is reduced or removed because it is too close to half the
  sample rate, grey is silent.
- **Spectrum:** where the partials are and how loud. Partials that share a frequency are drawn once, as their sum.
  **Log / Linear** switches the frequency axis. The shaded band on the right is where partials are faded out.
- **Model waveform:** about four periods of what one voice plays at steady state. It is computed from the same
  formulas as the sound, but it is a picture of the model, not a scope of the output. For inharmonic settings it is
  not periodic, and the label says so.

While nothing plays, the pictures show the patch at A4 (440 Hz). While a note sounds, they follow the most recent
note and the real, modulated Depth and Ratio.

**Sliders:** drag, click on the track, or focus with Tab and use the arrow keys. Double-click a control's *name* to
reset it. Hover for what the control does and its range.

## Controls

### Tree

| Control | Range | Default | What it does |
|---|---|---|---|
| **Depth** | 0 – 5 levels | 3 | How many levels of the tree sound. 0 is the root alone (a sine). Fractions fade the next level in, so sweeping Depth is smooth. |
| **Ratio** | 1.10 – 3.00 | 2.00 | Frequency multiplier from a partial to its children. Quick picks: 1.5, φ, 2, 3. |
| **Offset** | 0 – 1.5 | 1.00 | Added to the right child's multiplier. 0 puts both children on the same frequency. |
| **Branch Mix** | 0 – 1 | 0.50 | Share of each partial's weight that goes to its right child. 0 leaves only the left spine. |
| **Decay** | 0 – 0.90 | 0.55 | Level of each tree level relative to the one above. Low: dark and simple. High: bright and dense. |
| **Dispersion** | 0 – 1 | 0.15 | Spreads the partials' starting phases with a fixed pattern. Changes the wave shape and the attack, not the pitch. |
| **Spread** | 0 – 1 | 0.30 | Stereo width. Left branches lean left, right branches right; the root stays in the centre. 0 is exact mono. |
| **Gain** | −36 – 0 dB | −12 dB | Output level. |

### Envelope

| Control | Range | Default | What it does |
|---|---|---|---|
| **Attack** | 2 ms – 4 s | 20 ms | Rise from silence to full level. |
| **Decay Time** | 5 ms – 4 s | 250 ms | Fall from full level to the sustain level. There is no hold stage. |
| **Sustain** | 0 – 1 | 0.75 | Level held while the key or the pedal is down. 0 makes a percussive sound. |
| **Release** | 5 ms – 8 s | 350 ms | Fade to silence after key and pedal are up. |

Envelope times apply to the next stage that starts: changing Release while a note is already releasing does not
change that note.

### Advanced

| Control | Range | Default | What it does |
|---|---|---|---|
| **Velocity > Level** | 0 – 1 | 0.70 | How much velocity changes loudness. 0: every note at full level. |
| **Velocity > Depth** | 0 – 5 levels | 1 | Tree levels added at full velocity: harder notes are brighter. Set at note-on. |
| **Ratio LFO Rate / Amount** | 0.05 – 10 Hz / 0 – 0.8 | 0.2 Hz / 0 | A slow sine that moves Ratio up and down: every partial above the root glides. |
| **Depth LFO Rate / Amount** | 0.05 – 10 Hz / 0 – 3 levels | 0.35 Hz / 0 | A slow sine that opens and closes levels: the spectrum breathes. |

Both LFOs are shared by all notes and run all the time, also through silence; they are not tied to the host's tempo.

All 18 parameters are host parameters and can be automated. Automation is applied at the exact sample.

## Factory presets

| Preset | What it is | Try |
|---|---|---|
| Pure Origin | One sine per note. The reference. | anything |
| Harmonic Ladder | Octaves only; velocity adds higher octaves. | a melody, soft and hard |
| Golden Spiral | Golden-ratio bell-pad with gentle motion. | slow chords, C3 – C5 |
| Obsidian Bell | Struck inharmonic bell, decays to silence. | single notes, let them ring |
| Glass Cathedral | Bright, dense, wide, very long release. | hold a chord, release, wait |
| Fractal Reed | Integer partials; depth on velocity. | a line with dynamics, C3 – C5 |
| Binary Organ | Harmonics 1 to 15, organ envelope, no velocity. | chords |
| Iron Bloom | 63 close partials in a short burst. | low notes clang, high notes tick |
| Astral Dust | Slow sweeps of ratio and depth. | long notes, octaves |
| Hollow Signal | Partials 1, 3, 9; soft attack, nearly mono. | bass or lead |
| Alien Choir | Narrow ratio, wide stereo, slow attack. | chords in the middle register |
| Singularity | Everything at the edge. Loud and harsh by design. | low notes; turn Gain down first |

Selecting a preset sets all 18 parameters (your host sees them change). After you move anything the selector shows
"Custom patch".

## Your own presets

**Save / Load** opens the preset panel. Type a name and press **Save**; the file goes to

- Linux: `~/.local/share/mandelbrot/presets/` (or `$XDG_DATA_HOME/mandelbrot/presets/`)
- Windows: `%APPDATA%\Mandelbrot\Presets\`

as `<name>.mandelbrotpreset`, a small text file you can copy and share. Saving under a name that exists asks first:
press **Overwrite** to replace it. Saved presets are listed with a **Load** button each; a file from somewhere else
can be loaded by typing its path. A file that is not a valid Mandelbrot preset is refused and your sound stays as it
was. There is no file dialog (the plugin does not open windows of its own inside your host).

Your host's project also stores the complete patch. It stores the 18 parameter values and nothing else: no held notes,
no pedal state, no editor layout.

## MIDI support

| Message | Supported |
|---|---|
| Notes, all 16 channels (same sound on each) | yes; 16 voices in total |
| Velocity | yes (level and depth) |
| Pitch bend | yes, ±2 semitones, fixed |
| Sustain pedal (CC64) | yes, per channel |
| All Sound Off (CC120), Reset All Controllers (CC121), All Notes Off (CC123) | yes |
| Mod wheel, aftertouch, other controllers, program change | ignored |
| MPE, per-note pitch or expression, MIDI 2.0 | no |

In **VST3** hosts, pitch bend, the pedal and the three channel messages arrive through the host's MIDI-controller
mapping. A host that does not support that mapping (rawDAWg, for one) sends notes only to the VST3 version; use the
CLAP version there.

When more than 16 notes sound, a new note takes the quietest note that is already fading out, or else the oldest
note. The note that is cut fades over 64 samples rather than stopping dead. With many fast cuts you will hear soft
thumps.

## Loudness

- A single note is quiet on purpose: every voice has 12 dB of fixed headroom so that a 16-note chord does not
  overload. A single full-velocity note at the default Gain peaks around −27 dBFS. Turn **Gain** up for sparse
  playing, down for dense chords.
- The output never exceeds 0.99 of full scale. Up to 0.85 nothing is changed; above that, peaks are rounded off
  ("Ceiling active"). That is a safety net, not a compressor: if it is active most of the time, lower Gain.
- There is no latency.

## Limits

- Platforms: Windows x64 and Ubuntu x86_64 (22.04 or later). Formats: CLAP and VST3. No standalone application.
- Sample rates 32 kHz to 192 kHz; blocks up to 8192 frames; stereo output, 32-bit float. No audio input.
- The editor is embedded in the host's window (Win32, or X11 including XWayland) and needs a working OpenGL
  driver. Where it cannot open, the plugin still plays and is controlled from the host's own parameter view.
- Partials above 0.48 × the sample rate are never produced, and partials are faded from 0.40 ×. At 44.1 kHz and
  48 kHz a bright patch on a high note therefore loses its top; the editor shows what is removed. Fast sweeps of
  Ratio or pitch are frequency modulation and have sidebands, as with any oscillator.
- Opening a level or raising Decay makes the partials that were already sounding slightly quieter (the total is
  normalized).
- A block that carries more than 4096 events is silenced and all notes are dropped; the editor reports it. No
  ordinary host does this.
- 0.1 has no effects, filters, sequencer, tempo sync or modulation matrix. Use your host's.

## Removing it

Delete the files you copied (`Mandelbrot.clap`, the `Mandelbrot.vst3` folder) and, if you like, the preset folder
named above.
