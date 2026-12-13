"""Unit tests for the production-residue scanner used by promotion gating."""
from __future__ import annotations

import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/residue_scan.py"
spec = importlib.util.spec_from_file_location("residue_scan_under_test", SCRIPT)
assert spec and spec.loader
residue = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = residue
spec.loader.exec_module(residue)


def make_repo(before: dict[str, str], after: dict[str, str]) -> tuple[str, str, str]:
    """Create a temp git repo with a ``before`` base commit and an ``after`` head."""
    tmp = tempfile.mkdtemp(prefix="residue-")
    subprocess.run(["git", "init", "-q"], cwd=tmp, check=True)
    subprocess.run(["git", "config", "user.email", "test@example.com"], cwd=tmp, check=True)
    subprocess.run(["git", "config", "user.name", "test"], cwd=tmp, check=True)

    def write(files: dict[str, str]) -> None:
        for path, content in files.items():
            target = Path(tmp) / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(content, encoding="utf-8")

    write(before)
    subprocess.run(["git", "add", "-A"], cwd=tmp, check=True)
    subprocess.run(["git", "commit", "-qm", "base"], cwd=tmp, check=True)
    base = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=tmp, text=True).strip()

    write(after)
    subprocess.run(["git", "add", "-A"], cwd=tmp, check=True)
    subprocess.run(["git", "commit", "-qm", "head"], cwd=tmp, check=True)
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=tmp, text=True).strip()
    return tmp, base, head


class ResidueScanTests(unittest.TestCase):
    def test_clean_production_change_passes(self) -> None:
        tmp, base, head = make_repo(
            {"src/lib.rs": "pub fn a() {}\n"},
            {"src/lib.rs": "pub fn a() {}\npub fn b() {}\n"},
        )
        report = residue.scan(base, head, tmp)
        self.assertTrue(report.passed)
        self.assertEqual(report.token(), "Residue scan result: PASS")

    def test_vendored_snapshot_is_not_scanned(self) -> None:
        tmp, base, head = make_repo(
            {"src/lib.rs": "pub fn a() {}\n"},
            {
                "src/lib.rs": "pub fn a() {}\npub fn b() {}\n",
                "vendor/upstream/src/lib.rs": "pub fn c() { todo!() }\n",
            },
        )
        report = residue.scan(base, head, tmp)
        self.assertTrue(report.passed)
        self.assertNotIn("vendor/upstream/src/lib.rs", report.scanned_files)

    def test_todo_macro_blocks(self) -> None:
        tmp, base, head = make_repo(
            {"src/lib.rs": "pub fn a() {}\n"},
            {"src/lib.rs": "pub fn a() {}\npub fn b() { todo!() }\n"},
        )
        report = residue.scan(base, head, tmp)
        self.assertFalse(report.passed)
        self.assertEqual(report.blocking[0].rule, "rust-todo-macro")
        self.assertEqual(report.token(), "Residue scan result: FAIL")

    def test_unimplemented_macro_blocks(self) -> None:
        tmp, base, head = make_repo(
            {"src/lib.rs": "pub fn a() {}\n"},
            {"src/lib.rs": "pub fn b() -> u8 { unimplemented!() }\n"},
        )
        self.assertFalse(residue.scan(base, head, tmp).passed)

    def test_test_paths_are_excluded(self) -> None:
        tmp, base, head = make_repo(
            {"src/lib.rs": "pub fn a() {}\n"},
            {"tests/t.rs": "fn t() { todo!() }\n", "benches/b.rs": "fn b() { todo!() }\n"},
        )
        self.assertTrue(residue.scan(base, head, tmp).passed)

    def test_hardcoded_secret_blocks(self) -> None:
        tmp, base, head = make_repo(
            {"config/settings.env": "mode=prod\n"},
            {"config/settings.env": 'mode=prod\npassword = "supersecretvalue123"\n'},
        )
        self.assertFalse(residue.scan(base, head, tmp).passed)

    def test_placeholder_secret_is_allowed(self) -> None:
        tmp, base, head = make_repo(
            {"config/settings.env": "mode=prod\n"},
            {"config/settings.env": 'mode=prod\npassword = "changeme"\n'},
        )
        self.assertTrue(residue.scan(base, head, tmp).passed)

    def test_debug_print_is_warning_only(self) -> None:
        tmp, base, head = make_repo(
            {"src/lib.rs": "pub fn a() {}\n"},
            {"src/lib.rs": "pub fn a() {}\npub fn b() { println!(\"x\"); }\n"},
        )
        report = residue.scan(base, head, tmp)
        self.assertTrue(report.passed)
        self.assertTrue(any(f.rule == "debug-print" for f in report.warnings))


if __name__ == "__main__":
    unittest.main()
