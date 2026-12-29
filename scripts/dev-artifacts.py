"""Verify local development builds without touching the release channel."""
import hashlib
from pathlib import Path
import re
import sys
from zipfile import ZipFile


def version(data):
    markers = set(re.findall(rb"WQSHELL_VERSION\[([^\]]{1,80})\]", data))
    if len(markers) != 1:
        raise ValueError("Missing or inconsistent WqShell version")
    value = markers.pop().decode("ascii")
    if not re.fullmatch(r"\d+\.\d+\.\d+-dev\.\d+\+(?:[a-f0-9]+|unknown)", value):
        raise ValueError(f"Expected development build, got {value}")
    return value


def verify():
    folder = Path("dist/dev")
    versions, sums = set(), []
    for platform in ("macos-arm64", "macos-x86_64", "windows-x64"):
        path = folder / f"wqshell-{platform}.zip"
        with ZipFile(path) as archive:
            if archive.testzip() is not None:
                raise ValueError(f"Damaged archive: {path}")
            binary = ("wqshell.exe" if platform.startswith("windows")
                      else "wqshell.app/Contents/MacOS/wqshell")
            versions.add(version(archive.read(binary)))
        sums.append(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n")
    if len(versions) != 1:
        raise ValueError(f"Mixed development builds: {versions}")
    value = versions.pop()
    (folder / "VERSION").write_text(value + "\n")
    (folder / "SHA256SUMS").write_text("".join(sums))
    print("Local development build", value)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        print(version(Path(sys.argv[1]).read_bytes()))
    else:
        verify()
