import unittest
from release import channel


class ReleaseTests(unittest.TestCase):
    def test_non_release_runs(self):
        for event, ref in [("push", "refs/heads/main"),
                           ("workflow_dispatch", "refs/tags/v1.0.0"),
                           ("workflow_dispatch", "refs/heads/main")]:
            self.assertEqual(channel(event, ref, "1.0.0"), "test")

    def test_publish(self):
        self.assertEqual(channel("push", "refs/tags/v1.0.0", "1.0.0"), "stable")
        for suffix in ("alpha.1", "beta.2", "rc.1"):
            version = "1.0.0-" + suffix
            self.assertEqual(channel("push", "refs/tags/v" + version, version), "preview")

    def test_invalid(self):
        for tag, version in [("v1.0.1", "1.0.0"), ("v1.0.0", "1.0.0-rc.1"),
                             ("v1.0.0-test", "1.0.0-test")]:
            with self.assertRaises(ValueError):
                channel("push", "refs/tags/" + tag, version)


if __name__ == "__main__":
    unittest.main()
