#!/usr/bin/env python3
"""The Mandelbrot user journey in an unmodified rawDAWg, with machine-checked results.

A verification aid, not part of the plugin and not run by CI: it needs a built
rawDAWg, an X display and a Mandelbrot package. Everything rawDAWg reads or
writes is redirected into a scratch directory (home, configuration, data,
catalogue, plugin folders, project copies); the rawDAWg checkout is only read.

    python3 scripts/rawdawg_journey.py --rawdawg ~/GitHub/rawDAWg --package dist/mandelbrot-0.1.0-linux-x86_64 \\
        --scratch /path/to/empty/scratch --out docs/verification/screenshots \\
        [--event-horizon "/path/to/Event Horizon.clap"] | tee docs/verification/logs/rawdawg-journey.txt

What it does, for the CLAP and the VST3 build:

 1. installs the package into the scratch plugin folders (`cargo xtask install`) and scans it;
 2. renders rawDAWg's demo project offline, with its own synth and with Mandelbrot (a host finding, reported);
 3. opens a project whose instrument is Mandelbrot with a saved, non-default state; opens the editor;
    drags Depth in the editor; plays the pattern; saves; checks the saved plugin state;
 4. reopens the saved project; checks the editor shows the saved patch; drags Depth in the host's
    parameter list; checks the editor follows; saves; checks the saved plugin state;
 5. with --event-horizon: plays Mandelbrot through Event Horizon as an insert effect.

The pixel positions are those of rawDAWg at ef18f64 in its default 1440x900 window and of
Mandelbrot's editor at 900x600. A layout change in either shows up as a failed check, not as a pass.
"""
import argparse
import base64
import json
import os
import shutil
import struct
import subprocess
import sys
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)

# rawDAWg's main window (1440x900).
PLAY, STOP, FILE_MENU, FILE_SAVE, OPEN_PLUGIN = "126,43", "173,43", "26,14", "53,101", "468,506"
HOST_DEPTH_DRAG = "392,534,436,534"  # the Depth slider of the host's own parameter list, 1.9 -> about 4.5
STATUS_METER = (250, 720, 878, 894)  # master meter in the status bar
MIXER_MASTER, MIXER_INSERT = (262, 290, 370, 525), (412, 440, 370, 525)
# Mandelbrot's editor (900x600).
EDITOR_DEPTH_DRAG = "210,403,165,403"  # the Depth slider, 4.0 -> 1.9
EDITOR_TREE = (8, 432, 92, 356)
EDITOR_WINDOW, EDITOR_CHILD, MAIN = "Mandelbrot — Synth", "^Mandelbrot$", "^rawDAWg"

STATE = {
    "format": "mandelbrot-state",
    "version": 1,
    "plugin": "com.leo-aa88.mandelbrot",
    "params": {
        "depth": 4.0, "ratio": 1.618033988749895, "offset": 0.37, "branch_mix": 0.5, "decay": 0.62, "dispersion": 0.35,
        "spread": 0.6, "gain_db": 0.0, "attack": 0.08, "decay_time": 0.8, "sustain": 0.7, "release": 1.2, "velocity_amp": 0.7,
        "velocity_depth": 1.0, "ratio_lfo_rate": 0.12, "ratio_lfo_amount": 0.03, "depth_lfo_rate": 0.21, "depth_lfo_amount": 0.4,
    },
}  # fmt: skip
VST3_CLASS = "7F68D91F9BEB4C7292F650C3A016EF83"

failures = []
disturbances = []


def check(what, ok, detail=""):
    print(f"  {'ok  ' if ok else 'FAIL'} {what}{' (' + detail + ')' if detail else ''}")
    if not ok:
        failures.append(what)


def read_png(path):
    if not os.path.exists(path):
        # The step that should have taken it failed (and was reported): compare against nothing.
        return []
    data = open(path, "rb").read()
    pos, idat, width, height = 8, b"", 0, 0
    while pos < len(data):
        length, kind = struct.unpack(">I4s", data[pos : pos + 8])
        body = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            width, height = struct.unpack(">II", body[:8])
        elif kind == b"IDAT":
            idat += body
    raw = zlib.decompress(idat)
    stride = 3 * width + 1
    return [raw[y * stride + 1 : (y + 1) * stride] for y in range(height)]


def meter_pixels(path, box):
    """Counts the green pixels of a level meter inside `box` (x0, x1, y0, y1)."""
    rows = read_png(path)
    if not rows:
        return -1
    x0, x1, y0, y1 = box
    count = 0
    for y in range(y0, y1):
        row = rows[y]
        for x in range(x0, x1):
            r, g, b = row[3 * x], row[3 * x + 1], row[3 * x + 2]
            if g > 170 and r < 160 and b < 180 and g - r > 50:
                count += 1
    return count


def region(path, box):
    rows = read_png(path)
    if not rows:
        return None
    x0, x1, y0, y1 = box
    return b"".join(rows[y][3 * x0 : 3 * x1] for y in range(y0, y1))


def both_exist(a, b):
    return os.path.exists(a) and os.path.exists(b)


def same_tree(a, b):
    """The editor's tree view is pixel-identical in two screenshots (both must exist)."""
    return both_exist(a, b) and region(a, EDITOR_TREE) == region(b, EDITOR_TREE)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rawdawg", required=True, help="rawDAWg checkout (read only): target/release/rawdawg and fixtures/demo.rawdawg")
    ap.add_argument("--package", required=True, help="a Mandelbrot package directory made by `cargo xtask package`")
    ap.add_argument("--scratch", required=True, help="an empty or absent directory; everything rawDAWg touches goes here")
    ap.add_argument("--out", required=True, help="directory for the screenshots")
    ap.add_argument("--event-horizon", help="path to an Event Horizon.clap to use as an insert effect")
    args = ap.parse_args()

    rawdawg = os.path.abspath(os.path.expanduser(args.rawdawg))
    binary = os.path.join(rawdawg, "target", "release", "rawdawg")
    demo = os.path.join(rawdawg, "fixtures", "demo.rawdawg")
    scratch, out, package = (os.path.abspath(p) for p in (args.scratch, args.out, args.package))
    if os.path.exists(scratch) and os.listdir(scratch):
        sys.exit(f"{scratch} is not empty: give an empty scratch directory")
    home = os.path.join(scratch, "home")
    for d in (home, os.path.join(scratch, "projects"), out):
        os.makedirs(d, exist_ok=True)
    # Screenshots of an earlier run must not stand in for a step that fails now.
    for old in os.listdir(out):
        if old.startswith("rawdawg-") and old.endswith(".png"):
            os.remove(os.path.join(out, old))
    env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=f"{home}/.config", XDG_DATA_HOME=f"{home}/.local/share")
    catalog = os.path.join(scratch, "catalog.json")

    def show(text):
        return text.replace(scratch, "<scratch>").replace(rawdawg, "<rawDAWg>").replace(ROOT, "<mandelbrot>")

    def run(command, **kw):
        print("$", show(" ".join(command)))
        return subprocess.run(command, capture_output=True, text=True, check=False, **kw)

    def drive(project, preset, *steps):
        denv = dict(os.environ, RAWDAWG_BIN=binary, RAWDAWG_SCRATCH=scratch)
        done = subprocess.run(
            [sys.executable, os.path.join(HERE, "rawdawg_drive.py"), project, preset, *steps], env=denv, capture_output=True, text=True, check=False
        )
        problems = [line for line in done.stdout.splitlines() if "no window" in line or "exited early" in line or "unknown" in line]
        for line in done.stdout.splitlines():
            if line.startswith("movewin:"):
                print("  " + line)
            if line.startswith("disturbed:"):
                print("  " + line)
                disturbances.append(line)
        check(f"rawDAWg driven through {os.path.basename(project)} ({preset})", done.returncode in (0, 3) and not problems, "; ".join(problems))

    def shot(name):
        return os.path.join(out, f"rawdawg-{name}.png")

    version = run([binary, "--version"]).stdout.strip()
    sha = run(["git", "-C", rawdawg, "rev-parse", "HEAD"]).stdout.strip()
    print(f"host: {version}, checkout {sha}")

    print("\n== 1. install into the scratch plugin folders and scan")
    done = run(["cargo", "xtask", "install", "--from", package, "--clap-dir", f"{home}/.clap", "--vst3-dir", f"{home}/.vst3"], cwd=ROOT)
    check("cargo xtask install into scratch folders", done.returncode == 0, show(done.stderr.strip()[-200:]))
    if args.event_horizon:
        shutil.copy(args.event_horizon, f"{home}/.clap/")
    done = run([binary, "--scan-plugins", "--catalog", catalog], env=env)
    report = json.loads(done.stdout) if done.returncode == 0 else {"plugins": [], "quarantined": -1}
    found = {(p["format"], p["id"]): p for p in report["plugins"]}
    for p in report["plugins"]:
        print(f"  scanned {p['format']} {p['id']} '{p['name']}' {p['version']} vendor {p['vendor']} instrument={p['instrument']} effect={p['effect']} gui={p['gui']}")
    check("nothing quarantined", report["quarantined"] == 0)
    for key in (("clap", "com.leo-aa88.mandelbrot"), ("vst3", VST3_CLASS)):
        p = found.get(key)
        check(f"{key[0]} Mandelbrot is an instrument with an editor", bool(p) and p["instrument"] and not p["effect"] and p["gui"])
    effect = next((p for p in report["plugins"] if p["effect"]), None)
    if args.event_horizon:
        check("Event Horizon scanned as an effect", effect is not None)

    print("\n== projects: rawDAWg's demo with Mandelbrot as the instrument, state depth 4.0 (the default is 3.0)")
    blob = base64.b64encode(json.dumps(STATE, indent=2).encode()).decode()
    instruments = {
        "clap": ("com.leo-aa88.mandelbrot", {"format": "clap", "plugin_id": "com.leo-aa88.mandelbrot", "clap_state_b64": blob}),
        "vst3": (VST3_CLASS, {"format": "vst3", "plugin_id": VST3_CLASS, "vst3_component_b64": blob, "vst3_controller_b64": blob}),
    }

    def project(name, fmt=None, insert=False):
        path = os.path.join(scratch, "projects", f"{name}.rawdawg")
        shutil.copytree(demo, path)
        doc = json.load(open(os.path.join(path, "project.json")))
        doc["name"] = name
        if fmt:
            type_id, state = instruments[fmt]
            old = doc["channels"][0]["instrument"]
            doc["channels"][0]["instrument"] = {
                "id": old["id"], "format": fmt, "type_id": type_id, "display_name": "Mandelbrot", "vendor": "leo-aa88",
                "version": found.get((fmt, type_id), {}).get("version", ""), "state_version": 1, "state": state, "bypass": False, "mix": 1.0,
            }  # fmt: skip
        if insert:
            doc["mixer"]["channels"][1]["inserts"] = [{
                "id": "00000000-0000-0000-0000-0000e4000001", "format": effect["format"], "type_id": effect["id"],
                "display_name": effect["name"], "vendor": effect["vendor"], "version": effect["version"], "state_version": 1,
                "state": None, "bypass": False, "mix": 1.0,
            }]  # fmt: skip
        json.dump(doc, open(os.path.join(path, "project.json"), "w"), indent=1)
        return path

    def saved_depths(path):
        doc = json.load(open(os.path.join(path, "project.json")))
        state = doc["channels"][0]["instrument"]["state"]
        return doc["revision"], {k: json.loads(base64.b64decode(v))["params"]["depth"] for k, v in state.items() if k.endswith("_b64")}

    print("\n== 2. offline render (host finding: third-party instruments are left out)")
    peaks = {}
    for name, fmt in (("base", None), ("offline-clap", "clap"), ("offline-vst3", "vst3")):
        wav = os.path.join(scratch, f"{name}.wav")
        done = run([binary, "--headless-render", project(name, fmt), "--output", wav, "--mode", "pattern", "--tail", "2"], env=env)
        print("  " + show(done.stdout.strip()))
        peaks[name] = float(done.stdout.split("peak ")[1].split(",")[0]) if "peak " in done.stdout else None
        check(f"headless render of {name} exits 0", done.returncode == 0)
    check("the native synth is in the offline render", (peaks["base"] or 0) > 0.05, f"peak {peaks['base']}")
    silent = peaks["offline-clap"] == 0.0 and peaks["offline-vst3"] == 0.0
    print(f"  FINDING: offline render with Mandelbrot as the instrument is {'silent, exit 0, no warning' if silent else 'NOT silent'} (clap peak {peaks['offline-clap']}, vst3 peak {peaks['offline-vst3']})")

    for fmt in ("clap", "vst3"):
        print(f"\n== 3. {fmt}: open with saved state, open the editor, edit in the editor, play, save")
        live = project(f"live-{fmt}", fmt)
        drive(
            live, "advanced", "wait:4", f"grab:{MAIN}={shot(fmt + '-1-host-opened')}", f"open:{OPEN_PLUGIN}={EDITOR_WINDOW}", "wait:1",
            f"movewin:{EDITOR_WINDOW}=900,480", f"origin:{EDITOR_CHILD}", f"grab:{EDITOR_CHILD}={shot(fmt + '-2-editor-opened')}",
            f"drag:{EDITOR_DEPTH_DRAG}", "wait:0.8", f"grab:{EDITOR_CHILD}={shot(fmt + '-3-editor-edited')}", f"origin:{MAIN}",
            f"click:{PLAY}", "wait:2.4", f"grab:{EDITOR_CHILD}={shot(fmt + '-4-editor-playing')}", f"grab:{MAIN}={shot(fmt + '-5-host-playing')}",
            f"click:{STOP}", "wait:0.5", f"click:{FILE_MENU}", "wait:1", f"click:{FILE_SAVE}", "wait:2", "kill",
        )  # fmt: skip
        idle, playing = meter_pixels(shot(fmt + "-1-host-opened"), STATUS_METER), meter_pixels(shot(fmt + "-5-host-playing"), STATUS_METER)
        check("master meter is dark before playback", idle == 0, f"{idle} lit pixels")
        check("master meter shows level while the pattern plays Mandelbrot", playing > 300, f"{playing} lit pixels")
        check(
            "the editor's tree view changed with the Depth drag",
            not same_tree(shot(fmt + "-2-editor-opened"), shot(fmt + "-3-editor-edited")) and both_exist(shot(fmt + "-2-editor-opened"), shot(fmt + "-3-editor-edited")),
        )
        revision, depths = saved_depths(live)
        check("the project was saved by the host", revision >= 1, f"revision {revision}")
        check("the saved plugin state holds the editor's edit", all(1.7 < d < 2.1 for d in depths.values()), f"depth {depths}")
        first = depths

        print(f"\n== 4. {fmt}: reopen, check the editor, edit in the host's parameter list, save")
        drive(
            live, "advanced", "wait:4", f"open:{OPEN_PLUGIN}={EDITOR_WINDOW}", "wait:1", f"movewin:{EDITOR_WINDOW}=900,480",
            f"grab:{EDITOR_CHILD}={shot(fmt + '-6-editor-reopened')}", f"drag:{HOST_DEPTH_DRAG}", "wait:1",
            f"grab:{EDITOR_CHILD}={shot(fmt + '-7-editor-after-host-edit')}", f"grab:{MAIN}={shot(fmt + '-8-host-after-host-edit')}",
            f"click:{FILE_MENU}", "wait:1", f"click:{FILE_SAVE}", "wait:2", f"grab:{MAIN}={shot(fmt + '-9-host-saved')}", "kill",
        )  # fmt: skip
        check(
            "after reopening, the editor's tree view is the one saved (not the default, not the original state)",
            same_tree(shot(fmt + "-6-editor-reopened"), shot(fmt + "-3-editor-edited")),
        )
        check(
            "the editor's tree view follows the host's parameter change",
            not same_tree(shot(fmt + "-7-editor-after-host-edit"), shot(fmt + "-6-editor-reopened")) and both_exist(shot(fmt + "-7-editor-after-host-edit"), shot(fmt + "-6-editor-reopened")),
        )
        revision, depths = saved_depths(live)
        check("the saved plugin state holds the host's edit", revision >= 2 and all(4.0 < d <= 5.0 for d in depths.values()), f"revision {revision}, depth {depths}")
        print(f"  saved depth after the editor edit: {first}; after the host edit: {depths}")

        if args.event_horizon and effect:
            print(f"\n== 5. {fmt}: Mandelbrot through Event Horizon as an insert")
            routed = project(f"routed-{fmt}", fmt, insert=True)
            drive(
                routed, "mixer", "wait:4", f"grab:{MAIN}={shot(fmt + '-10-insert-idle')}", f"click:{PLAY}", "wait:2.6",
                f"grab:{MAIN}={shot(fmt + '-11-insert-playing')}", f"click:{STOP}", "wait:0.3", "kill",
            )  # fmt: skip
            for label, box in (("insert strip (after Event Horizon)", MIXER_INSERT), ("master strip", MIXER_MASTER)):
                idle, playing = meter_pixels(shot(fmt + "-10-insert-idle"), box), meter_pixels(shot(fmt + "-11-insert-playing"), box)
                check(f"{label}: dark when idle, level while playing", idle == 0 and playing > 300, f"{idle} -> {playing} lit pixels")

    if disturbances:
        # The desktop has one pointer, and someone else moved it while this ran: clicks may have
        # landed anywhere. Neither a pass nor a finding about the plugin.
        print(f"\nDISTURBED: the pointer was moved by another source {len(disturbances)} time(s); {len(failures)} failed checks. Repeat the run.")
        return 3
    print(f"\n{'PASSED' if not failures else 'FAILED'}: {len(failures)} failed checks")
    for f in failures:
        print("  failed:", f)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
