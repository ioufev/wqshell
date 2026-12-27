"""Verify local or manually built portable archives."""
import hashlib
import plistlib
import re
import os
import json
import subprocess
from pathlib import Path
import struct
import sys
from zipfile import ZipFile
from tempfile import TemporaryDirectory

PLATFORMS = ("macos-arm64", "macos-x86_64", "windows-x64")


ROOT = Path(__file__).resolve().parent.parent
VERSION = re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M)[1]
PUBLIC = (ROOT / "assets/update.pub").read_bytes()
MAC_FILES = {"wqshell.app/Contents/" + name for name in
             ("Info.plist", "Resources/icon.icns", "MacOS/wqshell", "_CodeSignature/CodeResources")}


def check_binary(binary, platform):
    versions = set(re.findall(rb"WQSHELL_VERSION\[([^\]]{1,80})\]", binary))
    if versions != {VERSION.encode()}:
        raise ValueError("Executable version mismatch: " + platform)
    if len(PUBLIC) != 32 or PUBLIC not in binary:
        raise ValueError("Unexpected update key: " + platform)
    if re.search(rb"(?:/Users/|/home/|[A-Za-z]:[\\/]Users[\\/])[A-Za-z0-9_.-]+[\\/](?:\.cargo|\.rustup|[^\x00\s]{0,100}/target/)", binary):
        raise ValueError("Foreign build path in " + platform)
    for prefix in (str(Path.home()), str(ROOT)):
        if len(prefix) > 3 and any(prefix.encode(codec) in binary for codec in ("utf8", "utf-16le")):
            raise ValueError("Personal build path in " + platform)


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
                files = [n for n in archive.namelist() if not n.endswith("/")]
                if set(files) != MAC_FILES or len(files) != len(MAC_FILES) or any(
                        "/._" in n or not n.startswith("wqshell.app/") or ".." in n.split("/")
                        for n in archive.namelist()):
                    raise ValueError("Unexpected macOS archive layout")
                info = plistlib.loads(archive.read("wqshell.app/Contents/Info.plist"))
                for key in ("CFBundleVersion", "CFBundleShortVersionString"):
                    if info.get(key) != VERSION.split("-")[0]:
                        raise ValueError("Bundle version mismatch: " + platform)
                with archive.open("wqshell.app/Contents/MacOS/wqshell") as exe:
                    cpu = 0x100000C if platform == "macos-arm64" else 0x1000007
                    if exe.read(8) != struct.pack("<II", 0xFEEDFACF, cpu):
                        raise ValueError("Unexpected architecture: " + platform)
            name = "wqshell.exe" if platform.startswith("windows") else "wqshell.app/Contents/MacOS/wqshell"
            check_binary(archive.read(name), platform)
        hashes.append(hashlib.sha256(path.read_bytes()).hexdigest() + "  " + path.name)
    (directory / "SHA256SUMS").write_text("\n".join(hashes) + "\n", encoding="ascii")


def verify_mac_signature(path):
    # Reconstruct only the files installed by the updater, without Finder metadata.
    with TemporaryDirectory() as tmp, ZipFile(path) as archive:
        for name in MAC_FILES:
            archive.extract(name, tmp)
        bundle = Path(tmp) / "wqshell.app"
        (bundle / "Contents/MacOS/wqshell").chmod(0o755)
        subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", str(bundle)], check=True)


def sign(directory):
    version = VERSION
    verify(directory)
    notes = {lang: (ROOT / "changelog" / version / (lang + ".md")).read_text(encoding="utf8").strip()
             for lang in ("zh-CN", "en")}
    if not all(notes.values()):
        raise ValueError("Empty release notes")
    key = Path(os.environ.get("WQSHELL_UPDATE_KEY", "~/.wqshell-signing/update.key")).expanduser()
    if key.stat().st_mode & 0o077:
        raise PermissionError("Set update key permissions to 600")
    assets = {}
    for platform in PLATFORMS:
        path = directory / ("wqshell-" + platform + ".zip")
        if platform.startswith("macos"):
            verify_mac_signature(path)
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
    (sign if sys.argv[1] == "sign" else verify)(Path("dist"))
