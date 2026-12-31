import json
import io
from contextlib import redirect_stdout
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch
import withdraw as w

EMPTY = {"schemaVersion": 1, "revision": 1, "withdrawn": []}


class Withdrawal(unittest.TestCase):
    def setUp(self):
        self.status, self.index = w.plan(EMPTY, "9.0.2", "9.0.1", "critical", "测试", "Test", "9.0.3")
        self.files = tempfile.TemporaryDirectory()
        self.addCleanup(self.files.cleanup)
        root = Path(self.files.name)
        for name, rid in [("github", "101"), ("cnb", "202")]:
            (root / f"v9.0.2.{name}.id").write_text(rid)
        for obj, key, value in [(w.pub, "DIST", root), (w, "preflight", lambda _: None),
                                (w.pub, "credentials", lambda: ("fake", "fake"))]:
            p = patch.object(obj, key, value)
            p.start()
            self.addCleanup(p.stop)
        self.removed = []
        self.fail = None
        self.mismatch = False
        def mock(url, token, method="GET"):
            rid = url.split("/")[-1]
            if method == "DELETE":
                if rid == self.fail:
                    raise RuntimeError("Mock interruption")
                self.removed.append(rid)
            return dict(id=rid, tag_name="v9.0.9" if self.mismatch and rid=="202" else "v9.0.2",
                        draft=False, prerelease=False)
        p = patch.object(w.pub, "request", mock)
        p.start()
        self.addCleanup(p.stop)

    def apply(self, channel="both", confirmation="withdraw-v9.0.2"):
        with redirect_stdout(io.StringIO()):
            w.apply("9.0.2", confirmation, channel, self.status, "9.0.1")

    def test_plan(self):
        self.assertEqual(self.index, {"stable":"v9.0.1"})
        for bad in ["9.0.2", "../9.0.1", "9.0.1-rc.1"]:
            with self.assertRaises(ValueError):
                w.plan(EMPTY,"9.0.2",bad,"normal","测试","test")
        with self.assertRaises(ValueError):
            w.plan(EMPTY,"9.0.2","9.0.1","critical","测试","test","9.0.1")
        second, _ = w.plan(self.status,"9.0.3","9.0.4","important","测试","test","9.0.4")
        self.assertEqual(second["withdrawn"][0]["replacement"], "9.0.4")

    def test_preflight(self):
        with self.assertRaises(ValueError):
            self.apply(confirmation="wrong")
        self.mismatch=True
        with self.assertRaises(ValueError):
            self.apply()
        self.assertEqual(self.removed, [])

    def test_recover(self):
        self.fail="202"
        with self.assertRaises(RuntimeError):
            self.apply()
        self.assertEqual(self.removed, ["101"])
        self.fail=None
        self.apply("cnb")
        self.assertEqual(self.removed, ["101","202"])

@unittest.skipUnless(sys.platform == "darwin", "Signing uses macOS CryptoKit")
class LocalSigning(unittest.TestCase):
    def test_isolated_prepare_and_preflight(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            public = root / "public"
            key = root / "assets/update.pub"
            status = public / "release-status.json"
            index = public / "downloads.json"
            for folder in (public, key.parent, root / "scripts"):
                folder.mkdir()
            shutil.copy(w.pub.ROOT / "scripts/update-key.swift", root / "scripts")
            seed = root / "ephemeral.key"
            self.addCleanup(os.chdir, Path.cwd())
            os.chdir(root)
            with patch.dict(os.environ, WQSHELL_UPDATE_KEY=str(seed)), \
                    patch.multiple(w, PUBLIC=public, STATUS=status, KEY=key), \
                    patch.object(w.pub, "INDEX", index):
                def swift(mode, file):
                    subprocess.run(["swift","scripts/update-key.swift",mode,seed,file], check=True)
                swift("init", key)
                new, fallback = w.plan(EMPTY, "9.0.2", "9.0.1", "important", "模拟", "Simulation")
                w.prepare(new, fallback)
                self.assertEqual(json.loads(status.read_bytes()), new)
                self.assertEqual(json.loads(index.read_bytes()), fallback)
                manifest = public / "latest.json"
                manifest.write_text('{"version":"9.0.1"}')
                swift("sign", manifest)
                def simulated_get(url, output):
                    shutil.copy(public / url.split("/")[-1], output)
                with patch.object(w.pub, "request", simulated_get):
                    w.preflight("9.0.1")
                    with self.assertRaises(ValueError):
                        w.preflight("9.0.9")
