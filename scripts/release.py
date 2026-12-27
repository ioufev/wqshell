"""Check the Cargo version, release channel and portable archives."""
import hashlib
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
from zipfile import ZipFile

PLATFORMS = ("macos-arm64", "macos-x86_64", "windows-x64")


def channel(event, ref, version):
    if event != "push" or not ref.startswith("refs/tags/"):
        return "test"
    if ref != "refs/tags/v" + version or not re.fullmatch(
        r"[0-9]+\.[0-9]+\.[0-9]+(?:-(?:alpha|beta|rc)\.[1-9][0-9]*)?", version
    ):
        raise ValueError("Expected a tag matching Cargo.toml, e.g. v0.1.0 or v0.1.0-beta.1")
    return "preview" if "-" in version else "stable"


def check():
    import json
    cargo = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version=1"]
    ))
    version = next(p["version"] for p in cargo["packages"] if p["name"] == "wqshell")
    kind = channel(os.environ["GITHUB_EVENT_NAME"], os.environ["GITHUB_REF"], version)
    for key in ("WQSHELL_GITHUB_CLIENT_ID", "WQSHELL_GOOGLE_CLIENT_ID"):
        if not os.getenv(key, "").strip():
            if kind != "test":
                raise ValueError("Missing Actions variable: " + key)
            print("::warning::Test package has no " + key)
    print("WqShell", version, kind)
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print("channel=" + kind, file=out)


def verify(directory):
    hashes = []
    for platform in PLATFORMS:
        path = directory / ("wqshell-" + platform + ".zip")
        with ZipFile(path) as archive:
            if archive.testzip():
                raise ValueError("Corrupt archive: " + path.name)
            if platform == "windows-x64":
                if archive.namelist() != ["wqshell.exe"]:
                    raise ValueError("Expected a single Windows executable")
                with archive.open("wqshell.exe") as exe:
                    header = exe.read(64)
                    exe.seek(struct.unpack_from("<I", header, 60)[0])
                    if header[:2] != b"MZ" or exe.read(6) != b"PE\0\0\x64\x86":
                        raise ValueError("Expected x64 PE")
            else:
                if any(not n.startswith(("wqshell.app/", "__MACOSX/")) for n in archive.namelist()):
                    raise ValueError("Unexpected macOS archive layout")
                archive.getinfo("wqshell.app/Contents/Info.plist")
                with archive.open("wqshell.app/Contents/MacOS/wqshell") as exe:
                    cpu = 0x100000C if platform == "macos-arm64" else 0x1000007
                    if exe.read(8) != struct.pack("<II", 0xFEEDFACF, cpu):
                        raise ValueError("Unexpected architecture: " + platform)
        hashes.append(hashlib.sha256(path.read_bytes()).hexdigest() + "  " + path.name)
    (directory / "SHA256SUMS").write_text("\n".join(hashes) + "\n", encoding="ascii")


if __name__ == "__main__":
    if sys.argv[1:] == ["check"]:
        check()
    elif sys.argv[1:] == ["verify"]:
        verify(Path("dist"))
    else:
        sys.exit("Usage: release.py check|verify")
