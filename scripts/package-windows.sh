#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
source "$ROOT/scripts/release-env.sh"
export PATH="$HOME/.cargo/bin:$PATH"

TARGET=x86_64-pc-windows-msvc
cargo xwin build --release --locked --target-dir "$ROOT/target" --target "$TARGET" -p wqshell-updater --bin wqshell-updater
export WQSHELL_UPDATER_EXE="$ROOT/target/$TARGET/release/wqshell-updater.exe"
cargo xwin build --release --locked --target-dir "$ROOT/target" --target "$TARGET" --bin wqshell

dest=dist
if [[ ${WQSHELL_RELEASE:-0} != 1 ]]; then dest=dist/dev; fi
mkdir -p "$dest"
python3 - "target/$TARGET/release/wqshell.exe" "$dest" <<'PY'
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile
import subprocess
import sys

binary = Path(sys.argv[1])
helper = binary.with_name("wqshell-updater.exe").read_bytes()
if not helper.startswith(b"MZ") or helper not in binary.read_bytes():
    raise SystemExit("Missing embedded Windows updater")
kind = subprocess.check_output(["file", str(binary)], text=True)
if not all(marker in kind for marker in ("PE32+", "GUI", "x86-64")):
    raise SystemExit(f"Unexpected Windows executable: {kind}")

destination = Path(sys.argv[2]) / "wqshell-windows-x64.zip"
with TemporaryDirectory(dir=destination.parent) as directory:
    archive = Path(directory) / destination.name
    with ZipFile(archive, "w", ZIP_DEFLATED) as package:
        package.write(binary, "wqshell.exe")
    with ZipFile(archive) as package:
        if package.namelist() != ["wqshell.exe"] or package.testzip() is not None:
            raise SystemExit("Expected a valid ZIP containing only wqshell.exe")
    archive.replace(destination)
print(f"Created {destination.resolve()}")
PY
