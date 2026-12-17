"""The release-please version-bump PR is the documented release trigger.

It opens straight against `main`, so the staged-promotion route cannot apply to
it. These tests pin the exemption to the release automation and to the branch
shape release-please actually uses.
"""
from __future__ import annotations

import importlib.util
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/branch_promotion_policy.py"
spec = importlib.util.spec_from_file_location("release_please_policy_under_test", SCRIPT)
assert spec and spec.loader
policy = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = policy
spec.loader.exec_module(policy)

SHA = "d" * 40
REPO = "Conxian/conxian-gateway"
HEAD = "release-please--branches--main--components--conxian-gateway"


def context(*, head=HEAD, actor="app/github-actions", head_repo=REPO, base="main", body=""):
    return policy.PullRequestContext(
        number=1577,
        base_ref=base,
        head_ref=head,
        base_sha=SHA,
        head_sha=SHA,
        base_repo=REPO,
        head_repo=head_repo,
        body=body,
        actor=actor,
    )


class ReleasePleaseRouteTests(unittest.TestCase):
    def test_release_pr_from_release_automation_is_accepted(self):
        self.assertEqual(policy.validate_pull_request(context()), [])

    def test_release_pr_without_promotion_body_is_still_accepted(self):
        body = "## [0.4.1](https://example.test/compare) (2026-12-17)\n\n### Bug Fixes\n"
        self.assertEqual(policy.validate_pull_request(context(body=body)), [])

    def test_hand_made_branch_cannot_borrow_the_exemption(self):
        errors = policy.validate_pull_request(context(actor="botshelomokoka"))
        self.assertTrue(any("must come from 'staged'" in error for error in errors))

    def test_forked_release_pr_is_rejected(self):
        errors = policy.validate_pull_request(context(head_repo="someone/lib-conxian-core"))
        self.assertTrue(any("must come from this repository" in error for error in errors))

    def test_lookalike_branch_name_is_rejected(self):
        errors = policy.validate_pull_request(
            context(head="release-please--branches--main--components--")
        )
        self.assertTrue(any("must come from 'staged'" in error for error in errors))

    def test_release_pr_into_staged_is_not_exempted(self):
        errors = policy.validate_pull_request(context(base="staged"))
        self.assertTrue(any("must come from 'dev'" in error for error in errors))


if __name__ == "__main__":
    unittest.main()
