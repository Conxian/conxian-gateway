#!/usr/bin/env python3
"""Deterministic production-residue scanner for branch promotions.

Scans the *added* lines of a ``base..head`` diff for contamination that must not
reach a production (mainnet) branch: placeholder code, hardcoded secrets, and
loopback endpoints. It emits a machine-readable verdict so ``staged -> main`` is
gated on evidence the system computed, not on a hand-written attestation.

Exit codes:
    0  PASS  — no BLOCK findings (WARN findings are reported but allowed)
    1  FAIL  — at least one BLOCK finding
    2  usage or git error

This module has no third-party dependencies and is safe to run offline.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from dataclasses import dataclass, field

# Paths excluded from residue scanning: tests, docs, examples, fixtures and
# generated/lock content are not production surface. `/vendor/` holds verbatim
# third-party snapshots (see the `[patch.crates-io]` entries); their exhaustive
# match placeholders and doc examples are upstream code, not authored residue.
EXCLUDED_PATH_SUBSTRINGS = (
    "/tests/",
    "/test/",
    "/benches/",
    "/benches.rs",
    "/examples/",
    "/fixtures/",
    "/mocks/",
    "/docs/",
    "/snapshots/",
    "/vendor/",
    "/.github/",
    "/node_modules/",
    "/target/",
    "CHANGELOG",
    ".md",
    ".lock",
    "_test.",
    ".test.",
    "_tests.",
    ".spec.",
)
EXCLUDED_SUFFIXES = (
    ".md",
    ".lock",
    ".json",
    ".snap",
    ".svg",
    ".png",
    ".jpg",
    ".gif",
    ".ico",
)


@dataclass(frozen=True)
class Rule:
    """A residue rule. ``block`` findings fail the scan; others are reported."""

    name: str
    pattern: re.Pattern[str]
    block: bool


# Hard blockers: markers that code is not production-ready or leaks a secret.
BLOCK_RULES = (
    Rule("rust-todo-macro", re.compile(r"\btodo!\s*\("), True),
    Rule("rust-unimplemented-macro", re.compile(r"\bunimplemented!\s*\("), True),
    Rule("rust-dbg-macro", re.compile(r"\bdbg!\s*\("), True),
    Rule("rust-unreachable-placeholder", re.compile(r"\bunreachable!\s*\(\s*\"(?:TODO|FIXME|implement)", re.IGNORECASE), True),
    Rule("aws-access-key-id", re.compile(r"\b(AKIA|ASIA)[0-9A-Z]{16}\b"), True),
    Rule("private-key-material", re.compile(r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----"), True),
    Rule(
        "secret-shaped-hex",
        re.compile(
            r"(?<![A-Za-z0-9])[A-Za-z0-9_]*"
            r"(?:secret|privkey|priv_key|private_key|nsec|seed|mnemonic)"
            r"[A-Za-z0-9_]*\s*(?::\s*[^=;\"']{0,40})?=\s*[\"']?([0-9a-fA-F]{64})[\"']?",
            re.IGNORECASE,
        ),
        True,
    ),
    Rule(
        "hardcoded-secret",
        re.compile(
            r"\b(?:password|passwd|secret|api[_-]?key|access[_-]?key|auth[_-]?token|token)\b"
            r"\s*[:=]\s*[\"'][^\"'\s]{12,}[\"']",
            re.IGNORECASE,
        ),
        True,
    ),
)

# Non-blocking residue: real smells, but the codebase legitimately mentions these
# (multi-network support, documented network config, debug logging under a flag).
WARN_RULES = (
    Rule("todo-comment", re.compile(r"(?://|#|/\*|\*)\s*(?:TODO|FIXME|HACK|XXX)\b"), False),
    Rule("test-double", re.compile(r"\b(?:mock|stub|fake|dummy)\b", re.IGNORECASE), False),
    Rule("testnet-literals", re.compile(r"\b(?:testnet|regtest|signet)\b", re.IGNORECASE), False),
    Rule("loopback-endpoint", re.compile(r"\b(?:127\.0\.0\.1|0\.0\.0\.0|localhost)\b"), False),
    Rule("debug-print", re.compile(r"\b(?:println!|eprintln!|console\.log)\s*\("), False),
)

# Values that look like secrets but are obvious placeholders/examples.
SECRET_PLACEHOLDER_RE = re.compile(
    r"^(?:changeme|change-?me|example|sample|placeholder|your[-_]|xxx+|\*+|redacted|"
    r"<.*>|\$\{.*\}|null|none|todo|tbd)$",
    re.IGNORECASE,
)


# Findings that are known and accepted, each narrow enough to be auditable:
# (path fragment, rule name, substring that must appear on the line). A blanket
# directory exclusion would blind the scanner; this does not.
ACCEPTED_FINDINGS = (
    # The local acceptance harness launches its own gateway against stubs and mints
    # its own API token, so the value is a fixture, not a credential. Real secrets
    # in this file are still caught by gitleaks and the external scanner.
    ("scripts/acceptance/money_path_smoke.py", "hardcoded-secret", "acceptance-api-token"),
)


def _is_accepted(path: str, rule_name: str, line: str) -> bool:
    return any(
        fragment in path and name == rule_name and needle in line
        for fragment, name, needle in ACCEPTED_FINDINGS
    )


# A real key is uniform over the 16 hex symbols; a synthetic fixture (for example
# the secp256k1 scalar 1 used by tests) collapses onto a couple of them.
SYNTHETIC_HEX_MAX_DISTINCT = 8


def _hex_literal_is_synthetic(value: str) -> bool:
    lowered = value.lower()
    if SECRET_PLACEHOLDER_RE.match(lowered):
        return True
    return len(set(lowered)) < SYNTHETIC_HEX_MAX_DISTINCT


@dataclass
class Finding:
    path: str
    line: str
    rule: str
    block: bool

    def as_dict(self) -> dict:
        return {"path": self.path, "line": self.line, "rule": self.rule, "block": self.block}


@dataclass
class Report:
    base: str
    head: str
    scanned_files: list[str] = field(default_factory=list)
    findings: list[Finding] = field(default_factory=list)

    @property
    def blocking(self) -> list[Finding]:
        return [f for f in self.findings if f.block]

    @property
    def warnings(self) -> list[Finding]:
        return [f for f in self.findings if not f.block]

    @property
    def passed(self) -> bool:
        return not self.blocking

    def token(self) -> str:
        return f"Residue scan result: {'PASS' if self.passed else 'FAIL'}"


def _run(args: list[str], cwd: str) -> str:
    proc = subprocess.run(args, cwd=cwd, capture_output=True, text=True, check=False)
    if proc.returncode != 0 and not proc.stdout:
        raise RuntimeError(f"{' '.join(args)} failed: {proc.stderr.strip()}")
    return proc.stdout


def _excluded(path: str) -> bool:
    lowered = "/" + path.lower().lstrip("/")
    if lowered.endswith(EXCLUDED_SUFFIXES):
        return True
    return any(needle in lowered for needle in EXCLUDED_PATH_SUBSTRINGS)


def _changed_files(base: str, head: str, cwd: str) -> list[str]:
    # Added or modified files only; deletions/renames cannot introduce residue.
    out = _run(["git", "diff", "--name-only", "--diff-filter=AM", base, head], cwd)
    return [line.strip() for line in out.splitlines() if line.strip()]


def _added_lines(base: str, head: str, path: str, cwd: str) -> list[str]:
    out = _run(["git", "diff", "--unified=0", base, head, "--", path], cwd)
    added: list[str] = []
    for line in out.splitlines():
        if line.startswith("+++") or line.startswith("---"):
            continue
        if line.startswith("+"):
            added.append(line[1:])
    return added


def _looks_like_placeholder(match_text: str) -> bool:
    quoted = match_text.split("=", 1)[-1].split(":", 1)[-1].strip().strip("\"'")
    return bool(SECRET_PLACEHOLDER_RE.match(quoted))


def scan(base: str, head: str, cwd: str = ".") -> Report:
    report = Report(base=base, head=head)
    for path in _changed_files(base, head, cwd):
        if _excluded(path):
            continue
        report.scanned_files.append(path)
        for raw in _added_lines(base, head, path, cwd):
            stripped = raw.strip()
            if not stripped:
                continue
            for rule in BLOCK_RULES:
                match = rule.pattern.search(raw)
                if match:
                    if _is_accepted(path, rule.name, raw):
                        continue
                    if rule.name == "hardcoded-secret" and _looks_like_placeholder(match.group(0)):
                        continue
                    if rule.name == "secret-shaped-hex" and _hex_literal_is_synthetic(match.group(1)):
                        continue
                    report.findings.append(Finding(path, stripped, rule.name, True))
            for rule in WARN_RULES:
                if rule.pattern.search(raw):
                    report.findings.append(Finding(path, stripped, rule.name, False))
    return report


def render(report: Report, as_json: bool) -> None:
    if as_json:
        print(
            json.dumps(
                {
                    "base": report.base,
                    "head": report.head,
                    "verdict": "PASS" if report.passed else "FAIL",
                    "scanned_files": report.scanned_files,
                    "blocking": [f.as_dict() for f in report.blocking],
                    "warnings": [f.as_dict() for f in report.warnings],
                },
                indent=2,
            )
        )
    else:
        print(f"Residue scan {report.base}..{report.head}: {len(report.scanned_files)} production file(s)")
        for finding in report.blocking:
            print(f"  BLOCK  [{finding.rule}] {finding.path}: {finding.line}")
        for finding in report.warnings:
            print(f"  warn   [{finding.rule}] {finding.path}: {finding.line}")
        print(
            f"  summary: {len(report.blocking)} blocking, {len(report.warnings)} warning(s)"
        )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Scan a promotion diff for production residue.")
    parser.add_argument("--base", required=True, help="base/target SHA or ref")
    parser.add_argument("--head", required=True, help="head/source SHA or ref")
    parser.add_argument("--repo-root", default=".", help="git repository root (default: cwd)")
    parser.add_argument("--json", dest="json_out", metavar="PATH", help="write a JSON report to PATH")
    parser.add_argument("--token", action="store_true", help="print the 'Residue scan result: ...' token last")
    parser.add_argument("--warn-only", action="store_true", help="never fail; report only")
    args = parser.parse_args(argv)

    try:
        report = scan(args.base, args.head, args.repo_root)
    except (RuntimeError, OSError) as exc:  # pragma: no cover - environment error
        print(f"residue scan error: {exc}", file=sys.stderr)
        return 2

    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as handle:
            handle.write(
                json.dumps(
                    {
                        "base": report.base,
                        "head": report.head,
                        "verdict": "PASS" if report.passed else "FAIL",
                        "blocking": [f.as_dict() for f in report.blocking],
                        "warnings": [f.as_dict() for f in report.warnings],
                        "scanned_files": report.scanned_files,
                    },
                    indent=2,
                )
            )

    render(report, as_json=False)
    if args.token:
        print(report.token())

    if not report.passed and not args.warn_only:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
