#!/usr/bin/env python3
"""Fail if the conxian-gateway ITIL5 working layer drifts from the adopted shape."""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

FRAMEWORK_FILES = [
    "docs/operations/ITIL5_WORKING_FRAMEWORK.md",
    "docs/operations/SERVICE_CATALOGUE.md",
    "docs/operations/GATEWAY_DEPLOY_ROLLBACK_RUNBOOK.md",
    ".github/ISSUE_TEMPLATE/incident.yml",
    ".github/ISSUE_TEMPLATE/problem.yml",
    ".github/ISSUE_TEMPLATE/change.yml",
    ".github/ISSUE_TEMPLATE/service_request.yml",
    ".github/ISSUE_TEMPLATE/improvement.yml",
    ".github/ISSUE_TEMPLATE/risk.yml",
]

SERVICE_NAMES = ["gateway-api", "gateway-cli"]
RUNBOOK_MARKERS = [".github/workflows/deploy-do.yml", ".github/workflows/rollback.yml", "docs/DEPLOY_MODES.md", "docs/REDEPLOY_RUNBOOK.md"]
WORKFLOW = ".github/workflows/itil5-guard.yml"

SECRET_PATTERNS = [
    re.compile(r"BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY"),
    re.compile(r"sk_live_[A-Za-z0-9]"),
    re.compile(r"ghp_[A-Za-z0-9]{20,}"),
    re.compile(r"AKIA[0-9A-Z]{16}"),
    re.compile(r"xox[baprs]-[A-Za-z0-9-]+"),
]

failures: list[str] = []


def read(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


def require(condition: bool, message: str) -> None:
    if not condition:
        failures.append(message)


def main() -> int:
    for rel in FRAMEWORK_FILES:
        path = ROOT / rel
        if not path.is_file():
            failures.append(f"{rel} is missing")
            continue
        require(len(path.read_text(encoding="utf-8").strip()) > 100,
                f"{rel} is not substantive")

    if failures:
        report()
        return 1

    for rel in FRAMEWORK_FILES:
        if not rel.startswith(".github/ISSUE_TEMPLATE/"):
            continue
        body = read(rel)
        for field in ("name:", "description:", "title:", "labels:", "body:"):
            require(field in body, f"{rel} is missing {field}")
        require("state:intake" in body, f"{rel} does not set state:intake")
        require(re.search(r"labels:\n(?:\s+- .*\n)+", body) is not None,
                f"{rel} has no label block")

    incident = read(".github/ISSUE_TEMPLATE/incident.yml")
    require("type:incident" in incident, "incident form lacks type:incident")
    require("SEV1" in incident, "incident form lacks severity vocabulary")
    require("SECURITY.md" in incident, "incident form lacks the private security route")
    require("privacy" in incident.lower(), "incident form lacks a privacy class")

    change = read(".github/ISSUE_TEMPLATE/change.yml")
    require("type:change" in change, "change form lacks type:change")
    require("change_type" in change, "change form lacks change_type")
    require("rollback" in change.lower(), "change form lacks rollback")
    require("verification" in change.lower(), "change form lacks verification")

    request = read(".github/ISSUE_TEMPLATE/service_request.yml")
    require("type:service-request" in request, "service request form lacks its type label")
    require("secrets" in request.lower(), "service request form lacks the secrets rule")

    pr = read(".github/PULL_REQUEST_TEMPLATE.md")
    for field in ("ITIL change record", "Change type", "Service(s) affected",
                  "Rollback", "Verification / evidence"):
        require(field in pr, f"PR template is missing {field}")

    catalogue = read("docs/operations/SERVICE_CATALOGUE.md")
    for service in SERVICE_NAMES:
        require(service in catalogue, f"service catalogue is missing {service}")
    require("not yet independently measured" in catalogue.lower(),
            "service catalogue must state the SLO measurement caveat")

    text = read("docs/operations/GATEWAY_DEPLOY_ROLLBACK_RUNBOOK.md")
    for marker in RUNBOOK_MARKERS:
        require(marker in text, f"runbook is missing {marker}")

    framework = read("docs/operations/ITIL5_WORKING_FRAMEWORK.md")
    for phrase in ("Phase", "Incident", "Problem", "Service request",
                   "Change enablement", "Evidence boundary", "Definition of done"):
        require(phrase in framework, f"framework doc is missing {phrase}")

    for rel in FRAMEWORK_FILES:
        content = read(rel)
        for pattern in SECRET_PATTERNS:
            require(pattern.search(content) is None,
                    f"{rel} contains a secret-like string matching {pattern.pattern}")

    require("scripts/verify_itil5_framework.py" in read(WORKFLOW),
            "the ITIL5 guard workflow does not run the guard")

    report()
    return 1 if failures else 0


def report() -> None:
    if failures:
        print("FAIL: the ITIL5 working layer drifted:")
        for failure in failures:
            print(f"  - {failure}")
    else:
        print("PASS: the ITIL5 working layer matches the adopted shape.")


if __name__ == "__main__":
    sys.exit(main())
