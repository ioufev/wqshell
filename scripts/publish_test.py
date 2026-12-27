import unittest
from unittest.mock import patch
import publish as p


class Publishing(unittest.TestCase):
    def test_default_is_local_only(self):
        with patch.object(p, "local", return_value={}), patch.object(p, "remote", side_effect=AssertionError):
            p.main([])

    def test_reject_partial_or_mismatched_assets(self):
        expected = {"latest.json": "sha256:123"}
        p.match_assets(expected, [{"name":"latest.json","hash_algo":"sha256","hash_value":"123"}])
        p.match_assets(expected, [{"name":"latest.json","digest":"sha256:123"}])
        for rows in [[], [{"name":"latest.json","digest":"sha256:0"}]]:
            with self.assertRaises(ValueError):
                p.match_assets(expected, rows)

    def test_confirmation_never_sends_token_elsewhere(self):
        path = "/ioufev/wqshell/-/releases/123/asset-upload-confirmation/"
        self.assertEqual(p.confirm_url(p.CNB + path + "a/b", "123"), p.CNB + path + "a/b")
        for bad in ["https://example.com" + path, p.CNB + "/foo", p.CNB + path + "../x"]:
            with self.assertRaises(ValueError):
                p.confirm_url(bad, "123")


    def test_stage_resume_and_publish_without_network(self):
        import tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            notes = folder / "notes"
            notes.write_text("中英文")
            files = {"latest.json": "sha256:abc"}
            drafts = {}
            calls = []

            def api(url, token, method="GET", body=None):
                calls.append(method)
                if method == "POST":
                    drafts[url + "/123"] = dict(body, id=123, assets=[])
                    return drafts[url + "/123"]
                if method == "PATCH":
                    drafts[url].update(body)
                return drafts[url]

            def upload(base, token, rid, name):
                drafts[base + "/" + rid]["assets"].append(dict(name=name, digest=files[name]))

            with patch.multiple(p, DIST=folder, NOTES=notes, request=api, upload=upload,
                                credentials=lambda: ("a","b")):
                p.remote("stage", files)
                p.remote("stage", files)
                self.assertEqual(calls.count("POST"), 2)
                self.assertTrue(all(r["draft"] for r in drafts.values()))
                drafts[p.BASE + "/123"]["assets"][0]["digest"] = "wrong"
                with self.assertRaises(ValueError):
                    p.remote("publish", files)
                self.assertNotIn("PATCH", calls)
                drafts[p.BASE + "/123"]["assets"][0]["digest"] = "sha256:abc"
                p.remote("publish", files)
                self.assertEqual(calls.count("PATCH"), 2)

    def test_index_changes_only_after_both_downloads_verify(self):
        import tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as directory:
            index = Path(directory) / "downloads.json"
            index.write_text("old")
            assets = {n: "sha256:" + p.hashlib.sha256(n.encode()).hexdigest()
                      for n in ["latest.json", "latest.json.sig", "package"]}
            def download(url, output):
                output.write_bytes(url.split("/")[-1].encode())
            def corrupt(url, output):
                download(url, output)
                if "cnb.cool" in url:
                    output.write_bytes(b"bad")
            with patch.object(p,"INDEX",index), patch.object(p,"request",corrupt):
                with self.assertRaises(ValueError):
                    p.remote("verify", assets)
                self.assertEqual(index.read_text(), "old")
            with patch.object(p,"INDEX",index), patch.object(p,"request",download):
                p.remote("verify", assets)
                self.assertEqual(p.json.loads(index.read_text())["stable"],p.TAG)


if __name__ == "__main__":
    unittest.main()
