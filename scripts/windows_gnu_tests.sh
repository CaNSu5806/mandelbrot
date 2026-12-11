#!/usr/bin/env bash
# Runs the whole test suite as Windows executables from WSL.
#
# Every test target of the workspace is cross-built for x86_64-pc-windows-gnu and
# each resulting .exe is started on Windows through WSL interop, with
# MB_REQUIRE_DISPLAY set so that a test which cannot open its window fails
# instead of printing NOT RUN. The list of executables comes from cargo, so a
# new test target cannot be left out.
#
# This is a MinGW build running on the developer's Windows. It is not the MSVC
# build that CI makes and releases ship; say so wherever the result is quoted.
#
# Needs: the x86_64-pc-windows-gnu Rust target, a MinGW-w64 linker, WSL interop.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}"

mapfile -t executables < <(
  cargo test --workspace --locked --target x86_64-pc-windows-gnu --no-run --message-format=json |
    python3 -c '
import json, sys
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if message.get("reason") == "compiler-artifact" and message.get("profile", {}).get("test") and message.get("executable"):
        print(message["executable"])
'
)
if [ "${#executables[@]}" -eq 0 ]; then
  echo "no test executables were built" >&2
  exit 1
fi

export MB_REQUIRE_DISPLAY=1
export WSLENV="${WSLENV:+$WSLENV:}MB_REQUIRE_DISPLAY/w"
failed=0
for exe in "${executables[@]}"; do
  name="$(basename "$exe")"
  echo "=== ${name%-*}"
  # The ABI and embedding tests load the plugin library that sits next to them.
  if (cd "$(dirname "$exe")" && "./$name"); then
    :
  else
    echo "FAILED: $name"
    failed=$((failed + 1))
  fi
done
echo "${#executables[@]} Windows test executables run, $failed failed"
[ "$failed" -eq 0 ]
