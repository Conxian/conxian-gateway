"""Regression tests: a private key shaped like hex must block a promotion.

Covers the gap behind GitGuardian incident 43185714. The NIP-47 example private key
sat in ``internal/api/src/nwc_backend.rs`` as ``const VALID_SECRET: &str = "<64 hex>"``
and no local gate matched it: the pre-existing ``hardcoded-secret`` rule anchors on a
word boundary, so ``\\bsecret\\b`` never matches inside ``VALID_SECRET``, and it expects
the keyword immediately before ``[:=]``, which a Rust type annotation breaks.
"""
from __future__ import annotations

import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/residue_scan.py"
spec = importlib.util.spec_from_file_location("residue_scan_secret_hex", SCRIPT)
assert spec and spec.loader
residue = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = residue
spec.loader.exec_module(residue)

# The published NIP-47 example key, assembled from chunks so this repository never
# contains the value contiguously (it would be flagged by external scanners, and we
# do not want to re-introduce what the rule exists to catch).
EXAMPLE_KEY = "".join(
    ["71a8c14c", "1407c113", "601079c4", "302dab36", "460f0ccd", "0ad506f1", "f2dc73b5", "100e4f3c"]
)
# Synthetic fixture: secp256k1 scalar 1. Low nibble diversity, no wallet behind it.
SYNTHETIC_KEY = "0" * 63 + "1"
# A public key is not secret material and must not be blocked.
PUBLIC_KEY = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"

SOURCE_PATH = "internal/api/src/nwc_backend.rs"


def make_repo(before: dict[str, str], after: dict[str, str]) -> tuple[str, str, str]:
    """Create a temp git repo with a ``before`` base commit and an ``after`` head."""
    tmp = tempfile.mkdtemp(prefix="residue-secret-hex-")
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


def scan_added(line: str) -> list[str]:
    """Return the blocking rule names produced by promoting a file containing ``line``."""
    tmp, base, head = make_repo({SOURCE_PATH: "// placeholder\n"}, {SOURCE_PATH: line + "\n"})
    report = residue.scan(base, head, cwd=tmp)
    return [f.rule for f in report.blocking]


class SecretShapedHexTests(unittest.TestCase):
    def test_example_key_in_rust_constant_blocks(self) -> None:
        rules = scan_added(f'    const VALID_SECRET: &str = "{EXAMPLE_KEY}";')
        self.assertIn("secret-shaped-hex", rules)

    def test_example_key_in_inline_nwc_uri_blocks(self) -> None:
        line = (
            f'    let uri = "nostr+walletconnect://{PUBLIC_KEY}'
            f'?relay=wss%3A%2F%2Frelay.damus.io&secret={EXAMPLE_KEY}";'
        )
        self.assertIn("secret-shaped-hex", scan_added(line))

    def test_example_key_under_private_key_identifier_blocks(self) -> None:
        rules = scan_added(f'    const NWC_PRIVATE_KEY: &str = "{EXAMPLE_KEY}";')
        self.assertIn("secret-shaped-hex", rules)

    def test_synthetic_scalar_fixture_is_allowed(self) -> None:
        rules = scan_added(f'    const VALID_SECRET: &str = "{SYNTHETIC_KEY}";')
        self.assertEqual(rules, [])

    def test_public_key_constant_is_not_secret_material(self) -> None:
        rules = scan_added(f'    const VALID_PUBKEY: &str = "{PUBLIC_KEY}";')
        self.assertEqual(rules, [])

    def test_short_non_scalar_value_is_not_hex_shaped(self) -> None:
        rules = scan_added('    const VALID_SECRET: &str = "deadbeef";')
        self.assertEqual(rules, [])

    def test_rule_is_registered_as_blocking(self) -> None:
        names = {rule.name: rule.block for rule in residue.BLOCK_RULES}
        self.assertTrue(names.get("secret-shaped-hex"))


class AcceptedFindingsTests(unittest.TestCase):
    """The allowlist must stay narrow: it may not excuse the same rule elsewhere."""

    ACCEPTANCE_PATH = "scripts/acceptance/money_path_smoke.py"
    # The line that actually trips ``hardcoded-secret``: a standalone ``token=``
    # keyword, unlike ``API_TOKEN`` where ``_`` removes the word boundary.
    FIXTURE_LINE = (
        '            "GET", f"/api/v1/billing/metered/{TENANT}", token="acceptance-api-token"'
    )

    def test_known_fixture_token_is_allowed(self) -> None:
        tmp, base, head = make_repo(
            {"README.md": "base\n"}, {self.ACCEPTANCE_PATH: self.FIXTURE_LINE + "\n"}
        )
        self.assertEqual([f.rule for f in residue.scan(base, head, cwd=tmp).blocking], [])

    def test_same_line_in_another_path_still_blocks(self) -> None:
        tmp, base, head = make_repo(
            {"README.md": "base\n"}, {"internal/api/src/config.rs": self.FIXTURE_LINE + "\n"}
        )
        self.assertIn("hardcoded-secret", [f.rule for f in residue.scan(base, head, cwd=tmp).blocking])

    def test_different_secret_in_the_same_path_still_blocks(self) -> None:
        line = '            "GET", f"/api/v1/billing/metered/{TENANT}", token="other-real-token"'
        tmp, base, head = make_repo(
            {"README.md": "base\n"}, {self.ACCEPTANCE_PATH: line + "\n"}
        )
        self.assertIn("hardcoded-secret", [f.rule for f in residue.scan(base, head, cwd=tmp).blocking])


if __name__ == "__main__":
    unittest.main()
