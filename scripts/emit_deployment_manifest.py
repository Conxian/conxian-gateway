#!/usr/bin/env python3
"""Emit the deployment manifest and verification result for a completed gateway deploy.

The contract is owned by `conxius-platform`:

- `schemas/deployment-manifest.schema.json`
- `schemas/verification-result.schema.json`

This script produces the two instances the contract spine expects, from facts the deploy job
already holds: the commit it installed, the binary it installed, and the checks it ran. It
publishes nothing itself -- `deploy-do.yml` commits the output to the `deployment-manifests`
branch, which `conxian-business` reads anonymously. No cross-repository credential is involved.

It fails closed. A missing fact, a malformed checksum or a check that did not pass exits
non-zero instead of writing a record that looks like evidence. A failed deployment is
therefore never recorded as a successful one: the gate on the consuming side treats a
`status: failed` manifest as a defect, so there is no path where a broken deploy reads green.

Usage:
    python3 scripts/emit_deployment_manifest.py \
        --repo Conxian/conxian-gateway \
        --commit-sha "$GITHUB_SHA" \
        --artifact target/release/gateway \
        --artifact-reference /usr/local/bin/conxian-gateway \
        --check local-health=passed \
        --check public-health=passed \
        --evidence-uri "https://github.com/Conxian/conxian-gateway/actions/runs/123" \
        --out-dir manifests

Exit codes: 0 wrote both instances, 2 a required fact is missing or invalid.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

MANIFEST_VERSION = "1.0.0"
RESULT_VERSION = "1.0.0"

ENVIRONMENTS = ("dev", "staging", "production", "testnet", "preview")
TRIGGERS = ("tag", "push", "manual", "scheduled", "promotion")
ARTIFACT_TYPES = ("docker-image", "npm-package", "nixos-config", "static-site", "binary", "wasm-bundle")
CHECK_STATUSES = ("passed", "failed", "skipped", "error")

SEMVER = re.compile(r"^v?[0-9]+\.[0-9]+\.[0-9]+")
SHA256 = re.compile(r"^[a-f0-9]{64}$")
COMMIT_SHA = re.compile(r"^[a-f0-9]{40}$")
REPO = re.compile(r"^[a-zA-Z0-9._-]+/[a-zA-Z0-9._-]+$")


class EmitError(Exception):
    """A required fact is missing or would produce an invalid record."""


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def read_version(cargo_toml: Path) -> str:
    """Prefer the workspace package version; fall back to a package version."""
    if not cargo_toml.exists():
        raise EmitError(f"{cargo_toml} not found; pass --version explicitly")
    section = None
    for raw in cargo_toml.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if line.startswith("["):
            section = line.strip("[]")
            continue
        if section in {"workspace.package", "package"}:
            match = re.match(r'version\s*=\s*"([^"]+)"', line)
            if match:
                return match.group(1)
    raise EmitError(f"no version found in {cargo_toml}; pass --version explicitly")


def parse_checks(values: list[str]) -> list[dict]:
    checks = []
    for raw in values:
        name, _, status = raw.partition("=")
        name, status = name.strip(), status.strip()
        if not name:
            raise EmitError(f"check '{raw}' has no name; use NAME=STATUS")
        if status not in CHECK_STATUSES:
            raise EmitError(f"check '{name}' has status '{status}'; expected one of {', '.join(CHECK_STATUSES)}")
        checks.append({"name": name, "status": status})
    if not checks:
        raise EmitError("at least one --check is required: a manifest without verification is a claim")
    return checks


def build_manifest(args, checksum: str, timestamp: str) -> dict:
    doc = {
        "manifestVersion": MANIFEST_VERSION,
        "repo": args.repo,
        "version": args.version,
        "environment": args.environment,
        "timestamp": timestamp,
        "commitSha": args.commit_sha,
        "trigger": args.trigger,
        "status": "succeeded",
        "artifacts": [
            {
                "type": args.artifact_type,
                "name": args.artifact_name,
                "reference": args.artifact_reference,
                "checksum": checksum,
            }
        ],
        "verificationRef": f"{args.service}.verification.json",
    }
    if args.promotion_source:
        doc["promotionSource"] = args.promotion_source
    return doc


def build_result(args, checks: list[dict], timestamp: str) -> dict:
    evidence = {"type": "artifact-uri", "uri": args.evidence_uri} if args.evidence_uri else None
    rendered = []
    for check in checks:
        entry = dict(check)
        if evidence:
            entry["evidence"] = evidence
        rendered.append(entry)
    return {
        "resultVersion": RESULT_VERSION,
        "manifestRef": f"{args.service}.json",
        "timestamp": timestamp,
        "verifier": args.verifier,
        "outcome": "passed",
        "checks": rendered,
    }


def validate(args, manifest: dict, result: dict, checks: list[dict]) -> None:
    """The same constraints the consuming gate applies, checked here so a bad record never ships."""
    if not REPO.match(args.repo):
        raise EmitError(f"--repo '{args.repo}' must be owner/repo")
    if not SEMVER.match(args.version):
        raise EmitError(f"version '{args.version}' is not semver; the schema requires ^v?N.N.N")
    if args.environment not in ENVIRONMENTS:
        raise EmitError(f"environment '{args.environment}' not in {ENVIRONMENTS}")
    if args.trigger not in TRIGGERS:
        raise EmitError(f"trigger '{args.trigger}' not in {TRIGGERS}")
    if args.artifact_type not in ARTIFACT_TYPES:
        raise EmitError(f"artifact type '{args.artifact_type}' not in {ARTIFACT_TYPES}")
    if not COMMIT_SHA.match(args.commit_sha):
        raise EmitError(f"--commit-sha '{args.commit_sha}' is not a 40-character hex SHA")
    for artifact in manifest["artifacts"]:
        if not SHA256.match(artifact["checksum"]):
            raise EmitError("artifact checksum is not a SHA-256 hex digest")
        if not artifact.get("name"):
            raise EmitError("artifact name is required")

    failed = [c["name"] for c in checks if c["status"] != "passed"]
    if failed:
        raise EmitError(
            "these checks did not pass: "
            + ", ".join(failed)
            + " -- a deployment manifest records a successful deployment, so nothing was written"
        )
    if result["outcome"] != "passed":
        raise EmitError("verification outcome must be 'passed' for a successful deployment")


def write_json(directory: Path, name: str, doc: dict) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / name
    with tempfile.NamedTemporaryFile("w", dir=directory, delete=False, encoding="utf-8") as tmp:
        json.dump(doc, tmp, indent=2)
        tmp.write("\n")
        staged = Path(tmp.name)
    staged.replace(target)
    return target


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--repo", required=True)
    ap.add_argument("--service", default="gateway", help="file stem; must match the consumer's manifest source")
    ap.add_argument("--version", default=None, help="defaults to the Cargo.toml package version")
    ap.add_argument("--cargo-toml", type=Path, default=Path("Cargo.toml"))
    ap.add_argument("--environment", default="production", choices=ENVIRONMENTS)
    ap.add_argument("--commit-sha", required=True)
    ap.add_argument("--trigger", default="manual", choices=TRIGGERS)
    ap.add_argument("--promotion-source", default=None, choices=("dev", "staging", "testnet"))
    ap.add_argument("--artifact", type=Path, required=True, help="the deployed artifact, hashed for the checksum")
    ap.add_argument("--artifact-type", default="binary", choices=ARTIFACT_TYPES)
    ap.add_argument("--artifact-name", default="conxian-gateway")
    ap.add_argument("--artifact-reference", default=None, help="where it was installed, e.g. /usr/local/bin/conxian-gateway")
    ap.add_argument("--check", action="append", default=[], metavar="NAME=STATUS")
    ap.add_argument("--evidence-uri", default=None, help="link to the run that produced the checks")
    ap.add_argument("--verifier", default="deploy-do.yml")
    ap.add_argument("--out-dir", type=Path, required=True)
    ap.add_argument("--now", default=None, help="ISO 8601 override for the timestamp (tests)")
    args = ap.parse_args(argv)

    try:
        if not args.artifact.is_file():
            raise EmitError(f"artifact '{args.artifact}' does not exist; nothing was deployed to describe")
        args.version = args.version or read_version(args.cargo_toml)
        args.artifact_reference = args.artifact_reference or str(args.artifact)
        checks = parse_checks(args.check)

        timestamp = args.now or datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        checksum = sha256_of(args.artifact)
        manifest = build_manifest(args, checksum, timestamp)
        result = build_result(args, checks, timestamp)
        validate(args, manifest, result, checks)
    except EmitError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    manifest_path = write_json(args.out_dir, f"{args.service}.json", manifest)
    result_path = write_json(args.out_dir, f"{args.service}.verification.json", result)
    print(f"wrote {manifest_path} ({manifest['version']} @ {args.commit_sha[:12]})")
    print(f"wrote {result_path} ({result['outcome']}, {len(checks)} check(s))")
    return 0


if __name__ == "__main__":
    sys.exit(main())
