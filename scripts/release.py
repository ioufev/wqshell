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


if __name__ == "__main__":
    if sys.argv[1:] != ["verify"]:
        sys.exit("Usage: release.py verify")
    verify(Path("dist"))
