from __future__ import annotations

import unittest

from scripts import branch_promotion_policy as policy
from scripts.promotion_policy_ci import event_from_pull_request, pull_request_ref

REPO = "Conxian/conxian-business"


def pull_request(base: str, head_ref: str, body: str) -> dict:
    return {
        "number": 4242,
        "body": body,
        "user": {"login": "openhands"},
        "base": {"ref": base, "sha": "a" * 40, "repo": {"full_name": REPO}},
        "head": {"ref": head_ref, "sha": "b" * 40, "repo": {"full_name": REPO}},
    }


class PullRequestReferenceTests(unittest.TestCase):
    def test_a_pull_request_url_yields_repo_and_number(self) -> None:
        self.assertEqual(
            pull_request_ref("https://github.com/Conxian/conxian-business/pull/3102"),
            (REPO, 3102),
        )

    def test_anything_else_is_refused(self) -> None:
        # Silently treating an unparseable URL as "no pull request" would make the
        # gate pass on the one build where it was meant to speak.
        with self.assertRaises(ValueError):
            pull_request_ref("https://github.com/Conxian/conxian-business/actions/runs/1")


class EventShapingTests(unittest.TestCase):
    def test_an_empty_promotion_body_is_refused(self) -> None:
        event = event_from_pull_request(pull_request("main", "staged", ""), REPO)
        ctx = policy.context_from_event(event)
        errors = policy.validate_pull_request(ctx)
        self.assertTrue(errors, "an empty mainnet pack must not pass")
        self.assertTrue(
            any("Mainnet Acceptance Evidence Pack" in error for error in errors), errors
        )

    def test_a_circleci_pipeline_url_counts_as_evidence(self) -> None:
        # The gate is judged by what actually executes. Actions has not run here for
        # weeks, so an evidence matrix that only accepts an Actions URL cannot be
        # satisfied honestly.
        body = (
            "## Mainnet Acceptance Evidence Pack\n"
            "#### Promotion metadata\n"
            "- CI run: https://app.circleci.com/pipelines/gh/Conxian/conxian-business/646\n"
            "- Required checks: green\n"
            "- Residue scan result: PASS\n"
        )
        for base, head in (("main", "staged"), ("staged", "dev")):
            with self.subTest(base=base):
                event = event_from_pull_request(pull_request(base, head, body), REPO)
                errors = policy.validate_pull_request(policy.context_from_event(event))
                self.assertFalse([e for e in errors if "CI run URL" in e], errors)

    def test_a_feature_pull_request_is_never_asked_for_a_mainnet_pack(self) -> None:
        # Whether the Feature -> dev checklist blocks or advises differs between the
        # forked copies of this policy; asking a feature branch for a mainnet pack
        # must never happen in any of them.
        event = event_from_pull_request(pull_request("dev", "fix/a-thing", ""), REPO)
        ctx = policy.context_from_event(event)
        errors = policy.validate_pull_request(ctx)
        self.assertFalse([e for e in errors if "Mainnet" in e], errors)


if __name__ == "__main__":
    unittest.main()
