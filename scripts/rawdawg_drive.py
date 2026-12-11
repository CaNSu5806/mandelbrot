#!/usr/bin/env python3
"""Drive an unmodified rawDAWg through real X11 pointer input, for host evidence.

This is a verification aid, not part of the plugin. It starts rawDAWg with its
home, configuration and data directories redirected to a scratch directory,
then sends real pointer events through the XTEST extension and saves window
contents with XGetImage. Nothing in rawDAWg is patched, and nothing is read
from or written to the user's real rawDAWg settings, catalogue or plugins.

    RAWDAWG_BIN=/path/to/rawdawg RAWDAWG_SCRATCH=/scratch/dir \\
        python3 scripts/rawdawg_drive.py <project> <ui-preset|-> <step>...

RAWDAWG_SCRATCH must contain `home/` (with the plugins under `home/.clap` and
`home/.vst3`) and `catalog.json` (written by `rawdawg --scan-plugins --catalog`).
The commands used for the recorded evidence are in docs/verification/rawdawg.md.

Steps (coordinates are pixels relative to the current origin window):

    wait:<seconds>               sleep
    origin:<title regex>         make that window the origin (default: rawDAWg's main window)
    movewin:<title regex>=<x>,<y> move a top-level window (root coordinates)
    click:<x>,<y>                left click          dclick:<x>,<y>   double click
    rclick:<x>,<y>               right click
    drag:<x1>,<y1>,<x2>,<y2>     left drag
    grab:<title regex>=<file>    save that window's pixels as a PNG
    windows                      print the X window tree
    kill                         terminate rawDAWg (it is terminated at the end anyway)

Keyboard input is deliberately absent: under XWayland (WSLg) synthetic key
events do not reach the host's window, and a key left down would stay down in
the X server. Needs libX11, libXtst and `xwininfo`; X11 only.
"""
import ctypes
import os
import re
import struct
import subprocess
import sys
import time
import zlib


class XImage(ctypes.Structure):
    _fields_ = [
        ("width", ctypes.c_int),
        ("height", ctypes.c_int),
        ("xoffset", ctypes.c_int),
        ("format", ctypes.c_int),
        ("data", ctypes.POINTER(ctypes.c_ubyte)),
        ("byte_order", ctypes.c_int),
        ("bitmap_unit", ctypes.c_int),
        ("bitmap_bit_order", ctypes.c_int),
        ("bitmap_pad", ctypes.c_int),
        ("depth", ctypes.c_int),
        ("bytes_per_line", ctypes.c_int),
        ("bits_per_pixel", ctypes.c_int),
    ]


def load_x11():
    x11 = ctypes.CDLL("libX11.so.6")
    xtst = ctypes.CDLL("libXtst.so.6")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
    x11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
    x11.XMoveWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int]
    x11.XGetImage.restype = ctypes.POINTER(XImage)
    x11.XGetImage.argtypes = [
        ctypes.c_void_p,
        ctypes.c_ulong,
        ctypes.c_int,
        ctypes.c_int,
        ctypes.c_uint,
        ctypes.c_uint,
        ctypes.c_ulong,
        ctypes.c_int,
    ]
    xtst.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
    xtst.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong]
    return x11, xtst


WINDOW_LINE = re.compile(r"^\s*(0x[0-9a-f]+) \"([^\"]*)\".*?\s(\d+)x(\d+)\+(-?\d+)\+(-?\d+)\s+\+(-?\d+)\+(-?\d+)", re.M)


def window_tree():
    return subprocess.run(["xwininfo", "-root", "-tree"], capture_output=True, text=True, check=False).stdout


def find_window(pattern, timeout):
    """Returns (id, title, width, height, root x, root y) of the first window whose title matches."""
    end = time.time() + timeout
    while True:
        for m in WINDOW_LINE.finditer(window_tree()):
            if re.search(pattern, m.group(2)) and int(m.group(3)) > 200:
                return int(m.group(1), 16), m.group(2), int(m.group(3)), int(m.group(4)), int(m.group(7)), int(m.group(8))
        if time.time() >= end:
            return None
        time.sleep(0.25)


def write_png(path, width, height, bgrx, stride):
    rows = bytearray()
    for y in range(height):
        line = bgrx[y * stride : y * stride + 4 * width]
        rgb = bytearray(3 * width)
        rgb[0::3] = line[2::4]
        rgb[1::3] = line[1::4]
        rgb[2::3] = line[0::4]
        rows.append(0)
        rows += rgb

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(rows))) + chunk(b"IEND", b""))


def main():
    if len(sys.argv) < 3 or sys.argv[1] in ("-h", "--help"):
        print(__doc__)
        return 2
    binary = os.environ.get("RAWDAWG_BIN")
    scratch = os.environ.get("RAWDAWG_SCRATCH")
    if not binary or not scratch or not os.path.isdir(os.path.join(scratch, "home")):
        print("set RAWDAWG_BIN and RAWDAWG_SCRATCH (a directory containing home/): refusing to run against live settings")
        return 2
    scratch = os.path.abspath(scratch)
    project, preset, steps = sys.argv[1], sys.argv[2], sys.argv[3:]

    env = dict(os.environ)
    env.pop("WAYLAND_DISPLAY", None)  # X11, so that XTEST reaches the window
    env.update(
        HOME=f"{scratch}/home",
        XDG_CONFIG_HOME=f"{scratch}/home/.config",
        XDG_DATA_HOME=f"{scratch}/home/.local/share",
        LIBGL_ALWAYS_SOFTWARE="1",
    )
    command = [binary, "--open", project, "--device", "alsa:null", "--catalog", f"{scratch}/catalog.json"]
    if preset != "-":
        command += ["--ui-preset", preset]
    log = open(os.path.join(scratch, "rawdawg-drive.log"), "w")
    host = subprocess.Popen(command, cwd=scratch, env=env, stdout=log, stderr=subprocess.STDOUT)

    x11, xtst = load_x11()
    display = x11.XOpenDisplay(None)
    status = 0
    try:
        main_window = find_window(r"^rawDAWg", 40.0)
        if not display or not main_window:
            print("no X display or no rawDAWg window")
            return 1
        origin = [main_window[4], main_window[5]]
        print(f"rawDAWg window {main_window[2]}x{main_window[3]} at {origin[0]},{origin[1]}")

        def move(x, y):
            xtst.XTestFakeMotionEvent(display, -1, origin[0] + x, origin[1] + y, 0)
            x11.XSync(display, 0)

        def button(down, which=1):
            xtst.XTestFakeButtonEvent(display, which, 1 if down else 0, 0)
            x11.XSync(display, 0)

        for step in steps:
            op, _, arg = step.partition(":")
            if host.poll() is not None:
                print("rawDAWg exited early with", host.returncode)
                status = 1
                break
            if op == "wait":
                time.sleep(float(arg))
            elif op in ("click", "dclick", "rclick"):
                x, y = (int(v) for v in arg.split(","))
                which = 3 if op == "rclick" else 1
                move(x, y)
                time.sleep(0.3)  # the host must have drawn a frame with the pointer here before the press
                for _ in range(2 if op == "dclick" else 1):
                    button(True, which)
                    time.sleep(0.08)
                    button(False, which)
                    time.sleep(0.12)
            elif op == "drag":
                x1, y1, x2, y2 = (int(v) for v in arg.split(","))
                move(x1, y1)
                time.sleep(0.2)
                button(True)
                try:
                    for i in range(1, 11):
                        move(x1 + (x2 - x1) * i // 10, y1 + (y2 - y1) * i // 10)
                        time.sleep(0.05)
                finally:
                    button(False)
            elif op in ("origin", "movewin", "grab"):
                pattern, _, value = arg.partition("=")
                found = find_window(pattern, 8.0)
                if not found:
                    print(f"{op}: no window matches {pattern!r}")
                    status = 1
                    continue
                if op == "origin":
                    origin[0], origin[1] = found[4], found[5]
                elif op == "movewin":
                    x, y = (int(v) for v in value.split(","))
                    x11.XMoveWindow(display, found[0], x, y)
                    x11.XSync(display, 0)
                    time.sleep(0.8)
                else:
                    image = x11.XGetImage(display, found[0], 0, 0, found[2], found[3], 0xFFFFFFFF, 2)
                    if not image or image.contents.bits_per_pixel != 32:
                        print(f"grab: no 32-bit image for {found[1]!r}")
                        status = 1
                        continue
                    im = image.contents
                    write_png(value, im.width, im.height, ctypes.string_at(im.data, im.bytes_per_line * im.height), im.bytes_per_line)
                    print(f"grab: {found[1]!r} {im.width}x{im.height} -> {value}")
            elif op == "windows":
                print(window_tree())
            elif op == "kill":
                host.terminate()
            else:
                print("unknown step", step)
                status = 2
                break
    finally:
        if display:
            for which in (1, 3):
                xtst.XTestFakeButtonEvent(display, which, 0, 0)
            x11.XSync(display, 0)
        if host.poll() is None:
            host.terminate()
        try:
            host.wait(timeout=10)
        except subprocess.TimeoutExpired:
            host.kill()
        log.close()
    return status


if __name__ == "__main__":
    sys.exit(main())
