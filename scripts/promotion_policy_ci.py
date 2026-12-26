#!/usr/bin/env python3
"""Run the branch promotion policy on a pull request from any CI system.

GitHub Actions supplied the `pull_request` event payload; CircleCI does not, so
the same policy is fed from the GitHub API instead. No rule changes here — this
module only builds the payload shape `branch_promotion_policy` already reads.

Two details decide whether the result means anything:

* **The rules come from the base commit, not from the pull request.** A gate
  that executes the candidate's copy of itself can be rewritten by the candidate.
  The policy is downloaded at the base SHA and imported from there, so a pull
  request that weakens `branch_promotion_policy.py` is judged by the rules it is
  trying to change. The head copy's verdict is printed as a note when it differs,
  which is how a rule change announces itself instead of silently applying.
* **Absence is not a pass.** A promotion pull request whose evidence cannot be
  fetched fails; a feature pull request whose evidence cannot be fetched prints a
  warning and exits 0, because the policy is advisory there and a rate limit must
  not stop ordinary work.

  CIRCLE_PULL_REQUEST=https://github.com/Conxian/conxian-business/pull/3102 \
    python3 scripts/promotion_policy_ci.py
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

PROMOTION_TARGETS = {"staged", "main"}
PROMOTION_HEADS = {"dev", "staged"}
POLICY_PATH = "scripts/branch_promotion_policy.py"
PR_URL_RE = re.compile(r"https://github\.com/(?P<repo>[^/]+/[^/]+)/pull/(?P<number>\d+)")
API = "https://api.github.com"


def pull_request_ref(url: str) -> tuple[str, int]:
    match = PR_URL_RE.match(url.strip())
    if not match:
        raise ValueError(f"not a pull-request URL: {url!r}")
    return match.group("repo"), int(match.group("number"))


def event_from_pull_request(pr: dict[str, Any], repo: str) -> dict[str, Any]:
    """Shape a REST pull-request object into the payload the policy reads."""
    return {
        "repository": {"full_name": repo},
        "sender": {"login": (pr.get("user") or {}).get("login", "")},
        "pull_request": {
            "number": pr["number"],
            "body": pr.get("body") or "",
            "user": {"login": (pr.get("user") or {}).get("login", "")},
            "base": {
                "ref": pr["base"]["ref"],
                "sha": pr["base"]["sha"],
                "repo": {"full_name": (pr["base"].get("repo") or {}).get("full_name", repo)},
            },
            "head": {
                "ref": pr["head"]["ref"],
                "sha": pr["head"]["sha"],
                "repo": {"full_name": (pr["head"].get("repo") or {}).get("full_name")},
            },
        },
    }


def _get(url: str, token: str) -> Any:
    headers = {"Accept": "application/vnd.github+json"}
    # A token is preferred, not required: these repositories are public, so a
    # project without a CircleCI token can still read its own pull requests. The
    # cost is the anonymous rate limit, which the caller reports when it bites.
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.loads(response.read().decode("utf-8"))


def _load_policy(source: str, token: str, repo: str, base_sha: str) -> Any:
    """Import branch_promotion_policy from the base commit, falling back to the checkout."""
    if source == "base":
        url = f"{API}/repos/{repo}/contents/{POLICY_PATH}?ref={base_sha}"
        payload = _get(url, token)
        import base64

        text = base64.b64decode(payload["content"]).decode("utf-8")
        handle = tempfile.NamedTemporaryFile("w", suffix=".py", delete=False, encoding="utf-8")
        handle.write(text)
        handle.close()
        location = handle.name
    else:
        location = str(Path(__file__).resolve().parent / "branch_promotion_policy.py")
    spec = importlib.util.spec_from_file_location(f"policy_{source}", location)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load the policy from {location}")
    module = importlib.util.module_from_spec(spec)
    # dataclasses resolve their annotations through sys.modules, so the module has
    # to be registered before it executes.
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--pull-request", default=os.environ.get("CIRCLE_PULL_REQUEST", ""))
    parser.add_argument("--head-branch", default=os.environ.get("CIRCLE_BRANCH", ""))
    args = parser.parse_args()

    if not args.pull_request:
        print("No pull request on this build (push to a trunk branch); the policy does not apply.")
        return 0

    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    if not token:
        print("NOTE: no GH_TOKEN in this project; reading the public API anonymously.")
    repo, number = pull_request_ref(args.pull_request)
    promotion = args.head_branch in PROMOTION_HEADS

    try:
        pr = _get(f"{API}/repos/{repo}/pulls/{number}", token)
    except (urllib.error.URLError, ValueError, KeyError) as error:
        if promotion:
            print(
                f"ERROR: {repo}#{number} is a promotion pull request (head {args.head_branch!r}) "
                f"and its evidence could not be read: {error}. A promotion must prove itself.",
                file=sys.stderr,
            )
            return 1
        print(f"NOTE: could not read {repo}#{number} ({error}); the policy is advisory on this branch.")
        return 0

    event = event_from_pull_request(pr, repo)
    base_sha = event["pull_request"]["base"]["sha"]
    policy = _load_policy("base", token, repo, base_sha)
    ctx = policy.context_from_event(event)
    errors = policy.validate_pull_request(ctx)

    print(f"Branch promotion check: {ctx.head_repo or 'unknown'}:{ctx.head_ref} -> {ctx.base_repo}:{ctx.base_ref} (PR #{ctx.number})")
    print(f"Rules: {POLICY_PATH} at the base commit {base_sha[:8]}.")

    head = _load_policy("head", token, repo, base_sha)
    head_errors = head.validate_pull_request(head.context_from_event(event))
    if head_errors != errors:
        print(
            "NOTE: this pull request changes the verdict of its own policy; the head copy says "
            f"{'pass' if not head_errors else 'fail'}, the base copy says {'pass' if not errors else 'fail'}. "
            "The base copy decides."
        )

    if errors:
        for error in errors:
            print(f"ERROR: {error}", file=sys.stderr)
        return 1
    # `advisories` is younger than the five forked copies of this policy; a copy
    # without it is older, not exceptional.
    for note in getattr(policy, "advisories", lambda _ctx: [])(ctx):
        print(f"NOTE: {note}")
    print("Pull request received.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
