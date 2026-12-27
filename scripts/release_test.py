import hashlib
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from zipfile import ZipFile

import plistlib
from release import MAC_FILES, PUBLIC, VERSION, check_binary, verify

MARK = ("WQSHELL_VERSION[" + VERSION + "]").encode() + PUBLIC


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dist = Path(tmp.name)
        for arch, cpu in (("arm64", 0x100000C), ("x86_64", 0x1000007)):
            with ZipFile(self.dist / f"wqshell-macos-{arch}.zip", "w") as z:
                for name in MAC_FILES:
                    if name.endswith("Info.plist"):
                        z.writestr(name, plistlib.dumps(dict(CFBundleVersion=VERSION.split("-")[0],
                                                            CFBundleShortVersionString=VERSION.split("-")[0])))
                    elif not name.endswith("MacOS/wqshell"):
                        z.writestr(name, b"fixture")
                z.writestr("wqshell.app/Contents/MacOS/wqshell", struct.pack("<II", 0xFEEDFACF, cpu) + MARK)
        self.windows = self.dist / "wqshell-windows-x64.zip"
        with ZipFile(self.windows, "w") as z:
            z.writestr("wqshell.exe", b"MZ" + bytes(58) + struct.pack("<I", 64) + b"PE\0\0\x64\x86" + MARK)

    def test_checksums(self):
        verify(self.dist)
        rows = (self.dist / "SHA256SUMS").read_text().splitlines()
        self.assertEqual(len(rows), 3)
        for row in rows:
            digest, name = row.split("  ")
            self.assertEqual(digest, hashlib.sha256((self.dist / name).read_bytes()).hexdigest())

    def test_release_identity(self):
        for data in [MARK.replace(VERSION.encode(), b"0.0.0"), MARK[:-1], MARK + b"/Users/fixture/.cargo/registry",
                     MARK + str(Path.home()).encode(), MARK + str(Path.home()).encode("utf-16le")]:
            with self.assertRaises(ValueError):
                check_binary(data, "mock")

    def test_wrong_bundle_version(self):
        mac = self.dist / "wqshell-macos-arm64.zip"
        with ZipFile(mac) as z:
            entries = {n: z.read(n) for n in z.namelist()}
        with ZipFile(mac, "w") as z:
            for n, data in entries.items():
                z.writestr(n, plistlib.dumps({"CFBundleVersion":"0.0.9"}) if n.endswith(".plist") else data)
        with self.assertRaisesRegex(ValueError, "Bundle version"):
            verify(self.dist)

    def test_metadata(self):
        with ZipFile(self.dist / "wqshell-macos-arm64.zip", "a") as z:
            z.writestr("wqshell.app/._Contents", b"metadata")
        with self.assertRaisesRegex(ValueError, "archive layout"):
            verify(self.dist)

    def test_extra_files(self):
        with ZipFile(self.windows, "a") as z:
            z.writestr("extra", "extra")
        with self.assertRaisesRegex(ValueError, "single Windows executable"):
            verify(self.dist)

    def test_wrong_architecture(self):
        intel = self.dist / "wqshell-macos-x86_64.zip"
        intel.write_bytes((self.dist / "wqshell-macos-arm64.zip").read_bytes())
        with self.assertRaisesRegex(ValueError, "architecture"):
            verify(self.dist)


if __name__ == "__main__":
    unittest.main()
