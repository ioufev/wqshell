"""Verify local or manually built portable archives."""
import hashlib
from pathlib import Path
import struct
import sys
from zipfile import ZipFile

PLATFORMS = ("macos-arm64", "macos-x86_64", "windows-x64")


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


def sign(directory):
    import json
    import os
    import re
    import subprocess
    version = re.search(r'^version = "([^"]+)"', Path("Cargo.toml").read_text(), re.M)[1]
    notes = {lang: (Path("changelog") / version / (lang + ".md")).read_text(encoding="utf8").strip()
             for lang in ("zh-CN", "en")}
    key = Path(os.environ.get("WQSHELL_UPDATE_KEY", "~/.wqshell-signing/update.key")).expanduser()
    if key.stat().st_mode & 0o077:
        raise PermissionError("Set update key permissions to 600")
    assets = {}
    for platform in PLATFORMS:
        path = directory / ("wqshell-" + platform + ".zip")
        with ZipFile(path) as archive:
            exe = "wqshell.exe" if platform.startswith("windows") else "wqshell.app/Contents/MacOS/wqshell"
            if Path("assets/update.pub").read_bytes() not in archive.read(exe):
                raise ValueError("Unexpected update key in " + platform)
        assets[platform] = dict(size=path.stat().st_size, sha256=hashlib.sha256(path.read_bytes()).hexdigest())
    manifest = directory / "latest.json"
    manifest.write_text(json.dumps(dict(version=version, notes=notes, platforms=assets),
                                   ensure_ascii=False, indent=2) + "\n", encoding="utf8")
    subprocess.run(["swift", "scripts/update-key.swift", "sign", str(key), str(manifest)], check=True)
    subprocess.run(["swift", "scripts/update-key.swift", "verify", "assets/update.pub", str(manifest)], check=True)
    (directory / "RELEASE_NOTES.md").write_text(
        f"# WqShell {version}\n\n" + "\n\n---\n\n".join(notes.values()) + "\n", encoding="utf8")


if __name__ == "__main__":
    if sys.argv[1:] not in (["verify"], ["sign"]):
        sys.exit("Usage: release.py verify|sign")
    verify(Path("dist"))
    if sys.argv[1] == "sign":
        sign(Path("dist"))
