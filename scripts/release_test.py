import hashlib
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from zipfile import ZipFile

from release import verify


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dist = Path(tmp.name)
        for arch, cpu in (("arm64", 0x100000C), ("x86_64", 0x1000007)):
            with ZipFile(self.dist / f"wqshell-macos-{arch}.zip", "w") as z:
                z.writestr("wqshell.app/Contents/Info.plist", b"plist")
                z.writestr("wqshell.app/Contents/MacOS/wqshell", struct.pack("<II", 0xFEEDFACF, cpu))
        self.windows = self.dist / "wqshell-windows-x64.zip"
        with ZipFile(self.windows, "w") as z:
            z.writestr("wqshell.exe", b"MZ" + bytes(58) + struct.pack("<I", 64) + b"PE\0\0\x64\x86")

    def test_checksums(self):
        verify(self.dist)
        rows = (self.dist / "SHA256SUMS").read_text().splitlines()
        self.assertEqual(len(rows), 3)
        for row in rows:
            digest, name = row.split("  ")
            self.assertEqual(digest, hashlib.sha256((self.dist / name).read_bytes()).hexdigest())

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
