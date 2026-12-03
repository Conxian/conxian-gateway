import hashlib
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "emit_deployment_manifest", Path(__file__).parent / "emit_deployment_manifest.py"
)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

SHA = "a" * 40


class EmitterTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.artifact = self.tmp / "gateway"
        self.artifact.write_bytes(b"pretend this is a release binary\n")
        self.cargo = self.tmp / "Cargo.toml"
        self.cargo.write_text(
            '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "0.1.5"\n',
            encoding="utf-8",
        )
        self.out = self.tmp / "manifests"

    def tearDown(self):
        self._tmp.cleanup()

    def emit(self, **overrides):
        args = [
            ("--repo", "Conxian/conxian-gateway"),
            ("--commit-sha", SHA),
            ("--artifact", str(self.artifact)),
            ("--artifact-reference", "/usr/local/bin/conxian-gateway"),
            ("--cargo-toml", str(self.cargo)),
            ("--check", "local-health=passed"),
            ("--check", "public-health=passed"),
            ("--evidence-uri", "https://github.com/Conxian/conxian-gateway/actions/runs/1"),
            ("--out-dir", str(self.out)),
            ("--now", "2026-12-03T12:00:00Z"),
        ]
        argv = []
        used = set()
        for key, value in args:
            if key in overrides:
                value = overrides[key]
                used.add(key)
            if value is not None:
                argv.extend([key, value])
        for key, value in overrides.items():
            if key not in used and value is not None:
                argv.extend([key, value])
        return MODULE.main(argv)

    def load(self, name):
        return json.loads((self.out / name).read_text(encoding="utf-8"))

    def test_writes_manifest_and_verification_result(self):
        self.assertEqual(self.emit(), 0)
        self.assertTrue((self.out / "gateway.json").exists())
        self.assertTrue((self.out / "gateway.verification.json").exists())

    def test_manifest_carries_the_deployed_facts(self):
        self.assertEqual(self.emit(), 0)
        doc = self.load("gateway.json")
        self.assertEqual(doc["commitSha"], SHA)
        self.assertEqual(doc["version"], "0.1.5")
        self.assertEqual(doc["environment"], "production")
        self.assertEqual(doc["status"], "succeeded")
        self.assertEqual(doc["verificationRef"], "gateway.verification.json")

    def test_checksum_is_the_sha256_of_the_artifact(self):
        self.assertEqual(self.emit(), 0)
        expected = hashlib.sha256(self.artifact.read_bytes()).hexdigest()
        self.assertEqual(self.load("gateway.json")["artifacts"][0]["checksum"], expected)

    def test_verification_result_references_the_manifest_and_records_checks(self):
        self.assertEqual(self.emit(), 0)
        doc = self.load("gateway.verification.json")
        self.assertEqual(doc["manifestRef"], "gateway.json")
        self.assertEqual(doc["outcome"], "passed")
        self.assertEqual([c["name"] for c in doc["checks"]], ["local-health", "public-health"])

    def test_missing_artifact_writes_nothing(self):
        self.assertEqual(self.emit(**{"--artifact": str(self.tmp / "absent")}), 2)
        self.assertFalse(self.out.exists())

    def test_failed_check_writes_nothing(self):
        self.assertEqual(self.emit(**{"--check": "public-health=failed"}), 2)
        self.assertFalse(self.out.exists())

    def test_skipped_check_writes_nothing(self):
        self.assertEqual(self.emit(**{"--check": "public-health=skipped"}), 2)
        self.assertFalse(self.out.exists())

    def test_no_checks_writes_nothing(self):
        code = MODULE.main([
            "--repo", "Conxian/conxian-gateway",
            "--commit-sha", SHA,
            "--artifact", str(self.artifact),
            "--cargo-toml", str(self.cargo),
            "--out-dir", str(self.out),
        ])
        self.assertEqual(code, 2)
        self.assertFalse(self.out.exists())

    def test_bad_commit_sha_is_rejected(self):
        self.assertEqual(self.emit(**{"--commit-sha": "not-a-sha"}), 2)
        self.assertFalse(self.out.exists())

    def test_version_is_read_from_the_workspace_package(self):
        self.assertEqual(self.emit(), 0)
        self.assertEqual(self.load("gateway.json")["version"], "0.1.5")

    def test_missing_cargo_toml_requires_an_explicit_version(self):
        self.assertEqual(self.emit(**{"--cargo-toml": str(self.tmp / "nope.toml")}), 2)
        self.assertEqual(
            self.emit(**{"--cargo-toml": str(self.tmp / "nope.toml"), "--version": "0.1.5"}), 0
        )


if __name__ == "__main__":
    unittest.main()
