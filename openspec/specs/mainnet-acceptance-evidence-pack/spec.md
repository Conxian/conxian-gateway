# mainnet-acceptance-evidence-pack Specification

## Purpose

Define the canonical evidence pack required for any promotion from `staged` to `main`.

The evidence pack is an auditable, reviewable artifact that proves:

- mainnet-only production scope
- no stub, mock, placeholder, or testnet residue in production paths (computed by
  `scripts/residue_scan.py`, not asserted by hand)
- successful production validation (required CI checks reported green)
- release-readiness sign-off by the automated policy gate
- accountability anchored to the promotion automation and its reproducible
  evidence (CI run URL + commit SHAs), not to a manually typed human assertion

> **Sovereign automation.** The `staged -> main` gate is satisfied by artifacts the
> system computes and verifies: a CI run URL for the exact candidate, a
> `Required checks: green` verdict, and a `Residue scan result: PASS` produced by the
> deterministic scanner. `.github/workflows/auto-promotion.yml` generates this pack
> and merges only after every required check is green, so no human bottleneck is
> required to release. A red or missing check blocks the merge and leaves the PR open.

## Requirements

### Requirement: Readiness work visibility

If any linked mainnet readiness work (e.g., readiness tracker) is not directly accessible to PR reviewers, the evidence pack MUST record the mainnet pass status directly.

### Requirement: Evidence pack is mandatory for `staged` -> `main`

For any repository in the Conxian portfolio:

- Any pull request targeting `main` with head branch `staged` MUST include a Mainnet Acceptance Evidence Pack.
- The promotion MUST NOT be merged unless the evidence pack is complete.

#### Scenario: Promoting from staged to main

- **WHEN** a pull request targets `main`
- **AND** its source branch is `staged`
- **THEN** the pull request MUST include a Mainnet Acceptance Evidence Pack
- **AND** the evidence MUST be sufficient to prove production safety for mainnet

### Requirement: Strict acceptance criteria for `staged` -> `main`

Any `staged` -> `main` promotion MUST satisfy all criteria below.

- All production paths are explicitly mainnet-scoped.
- No testnet-only logic remains in runtime, deployment, or release paths.
- No stubs, mocks, placeholders, dummy handlers, or fake adapters remain in production paths.
- No temporary bypasses, relaxed checks, or debug-only execution paths remain enabled.
- No testnet principals, endpoints, contract identifiers, wallets, or configuration remain in production configuration.
- Release artifacts, docs, and readiness notes refer to mainnet deployment only.
- Mainnet readiness pass status is verifiable to PR reviewers (see [Requirement: Readiness work visibility](#requirement-readiness-work-visibility)).
- Required checks pass for the promotion candidate.
- Any security, signer, settlement, and governance controls required for production are verified against mainnet expectations.

### Requirement: Hard blockers

The promotion MUST NOT be merged into `main` if any of the following are true:

- A PR or issue references testnet deployment as the active release target.
- Production code is replaced by scaffolding or partial stub behavior.
- Runtime behavior depends on placeholder values or non-production configuration.
- Mainnet acceptance evidence is missing, incomplete, or contradicted by repo contents.
- Release documentation still mixes `dev`, `staged`, and `main` responsibilities.

### Requirement: Evidence required before merge

Before merging a promotion PR, the evidence pack MUST include explicit evidence that:

- Branch source is `staged`.
- Mainnet readiness pass status is verifiable to PR reviewers (see [Requirement: Readiness work visibility](#requirement-readiness-work-visibility)).
- A repo audit confirms no stub or testnet contamination on production paths.
- The automated policy gate confirms mainnet-only production integrity (required checks green + machine residue scan PASS).

If any blocker is found, the change stays out of `main` and is pushed back to `dev` or corrected in `staged` until the full mainnet acceptance standard is met.

### Requirement: Evidence pack format

The evidence pack MUST be captured in one of these forms:

1. In the promotion PR description, under a heading `### Mainnet acceptance evidence pack`, or
2. As a versioned file in-repo (recommended), e.g. `audit/mainnet-acceptance/<YYYY-MM-DD>_<PR-NUMBER>_<SHORT-SHA>.md`, linked from the PR description.

The evidence pack MUST be readable without privileged access.

- Allowed: links to public CI runs, public commit SHAs, public artifacts, public runbooks.
- Not allowed: secrets, private keys, internal-only incident procedures, or operational steps that increase attack surface.

### Requirement: Evidence pack content

The evidence pack MUST include the sections below.

#### 1) Promotion metadata (owner accountability baseline)

The evidence pack MUST include:

- Repository name
- Promotion PR link
- Pre-merge tip-of-`main` SHA
- Merge-base of `main` and `staged` SHA
- `staged` head commit SHA
- SHA capture timestamp (ISO 8601 UTC)
- Canonical remote name (used for all SHA/URL capture, e.g. `origin` or `upstream`)
- Canonical remote fetch URL(s) (record output verbatim; preserve line order; may be multi-line) (e.g. `git remote get-url --all <canonical-remote>`; MUST NOT include embedded credentials; if output contains embedded credentials, remediate the git remote configuration and re-run capture before recording)
- Canonical remote push URL(s) (record output verbatim; preserve line order; may be multi-line. If all push URL(s) are identical to fetch URL(s), repeat the same URL output and add a separate `(same as fetch)` note) (e.g. `git remote get-url --push --all <canonical-remote>`; MUST NOT include embedded credentials; if output contains embedded credentials, remediate the git remote configuration and re-run capture before recording)
- Accountable process (the promotion automation identity, e.g. `.github/workflows/auto-promotion.yml`)
- System approver (the automated gate: required checks green + machine residue scan PASS + branch-promotion policy)
- Business unit(s) impacted

Together, these SHAs and the capture timestamp identify the exact change window being promoted (from the merge-base to the `staged` head), the pre-merge state of `main`, and when that snapshot was taken.

Capture these SHAs **immediately before merging** the promotion PR (after all required checks/approvals are green).

You MUST run `git fetch --prune <canonical-remote> main staged` first so that the `<canonical-remote>/*` refs are current (`--prune` removes stale `<canonical-remote>/*` refs that no longer exist on the remote). `<canonical-remote>` MUST point at the canonical `<org>/<repo>` remote, not a fork (on forks this is typically `upstream`).

Record:

- Canonical remote name: `<canonical-remote>`
- Pre-merge tip-of-`main`: `git rev-parse <canonical-remote>/main`
- Merge-base: `git merge-base <canonical-remote>/main <canonical-remote>/staged`
- `staged` head: `git rev-parse <canonical-remote>/staged`
- SHA capture timestamp: `date -u +%Y-%m-%dT%H:%M:%SZ`
- Canonical remote fetch URL(s): `git remote get-url --all <canonical-remote>` (record output verbatim; preserve line order; if output contains embedded credentials, remediate the git remote configuration and re-run capture before recording)
  - Fallback (older Git): `git config --get-all remote.<canonical-remote>.url` (or `git remote -v` and take the `(fetch)` lines)
- Canonical remote push URL(s): `git remote get-url --push --all <canonical-remote>` (record output verbatim; preserve line order; if all push URL(s) are identical to fetch URL(s), repeat the same URL output and add a separate `(same as fetch)` note; if output contains embedded credentials, remediate the git remote configuration and re-run capture before recording)
  - Fallback (older Git): `git config --get-all remote.<canonical-remote>.pushurl` (or `git remote -v` and take the `(push)` lines)

The configured canonical remote URL(s) can be multi-line (multi-URL remotes). After any necessary remediation, preserve the command output verbatim (including line order).

The configured canonical remote URL(s) MUST NOT include embedded credentials. "Embedded credentials" means secrets present in the URL itself (for example: access tokens, `user:pass@`, or `https://<token>@...`). SSH remote URL forms are allowed (e.g. `git@github.com:org/repo.git` or `ssh://git@github.com/org/repo.git`), provided the URL itself does not contain secrets.

If embedded credentials are discovered during capture, immediately redact them from any draft notes, remediate the git remote configuration to remove embedded credentials, and then re-run the URL capture commands above. The final evidence pack MUST contain only the post-remediation, credential-free URL(s).

If the merge is delayed or `<canonical-remote>/main` or `<canonical-remote>/staged` advances after capture, re-capture and update the evidence pack before merging.

After the merge (or any other updates to `<canonical-remote>/main` or `<canonical-remote>/staged`), re-running `git fetch --prune <canonical-remote> main staged` and then the commands above will yield different values. Reviewers and auditors SHOULD rely on the SHAs recorded in the evidence pack as the source of truth for the pre-merge window.

#### 2) Mainnet-only production scope

The evidence pack MUST clearly state what is being promoted, including:

- A concise summary of the production intent (“what is different on mainnet after this merge”).
- The scope boundary (what is explicitly _not_ part of this promotion).
- Any configuration or dependency pins that affect mainnet behavior (submodules, lockfiles, container tags, etc.).

#### 3) Contamination and residue proof (no stubs/mocks/testnet in production paths)

The evidence pack MUST include evidence that production paths are clean of:

- stubs/mocks/placeholders
- testnet-only principals, endpoints, or default network selections
- references to generated local-only artifacts

“Production paths” means any code/config that can execute in CI, in a deployed runtime, or as a maintainer operational script.
Docs and specs may reference testnet for explanation, but production paths MUST NOT depend on testnet defaults.

Minimum required proof MUST include at least one of:

- A passing “production boundary” check provided by the repo (preferred), or
- Explicit scans (commands + results) over the repo’s production paths.

Recommended scan set (adapt globs per repo):

```bash
# Fail fast on common residue markers in non-doc code.
rg -n --glob '!docs/**' --glob '!openspec/**' --glob '!**/*.md' --glob '!**/*.test.*' --glob '!**/*.spec.*' \
  '(MOCK_|\\bstub\\b|\\bmock\\b|\\bplaceholder\\b|\\bFIXME\\b|\\bTODO\\b)'

# Detect testnet principals embedded as string literals (Stacks testnet prefixes).
rg -n --glob '!docs/**' --glob '!openspec/**' --glob '!**/*.md' \
  "['\"](?:ST|SN)[0-9A-Z]{20,}(?:\\.[a-zA-Z0-9-]{1,128})?['\"]"

# Detect hard-coded testnet defaults in operational scripts.
rg -n --glob 'scripts/**' "networkFromName\\(\\s*['\"]testnet['\"]\\s*\\)"
```

#### 4) Successful production validation

The evidence pack MUST include:

- A link to a passing CI run for the promotion commit (or the promotion PR) showing required checks green.
- Evidence that any label-gated suites relevant to the change scope ran (when applicable).
- Any repo-specific production validations (smoke tests, migrations, contract checks) that are required for mainnet safety.

#### 5) System-gated acceptance (replaces the manual owner sign-off)

The evidence pack is **system-gated**: acceptance is decided by machine-checkable
evidence the promotion gate validates, not by a hand-written owner decision.

The evidence pack MUST include these exact machine-readable lines:

- `Residue scan result: PASS` — a passing production-boundary/residue check over
  the production paths (see section 3).
- `CI run: <https://github.com/<org>/<repo>/actions/runs/<id>>` — a link to a
  passing CI run for the promotion commit.
- `Required checks: green` — the required checks are green for the promotion
  candidate.

The gate rejects a pack whose tokens are missing, placeholder, or set to a
non-passing value (for example `Residue scan result: FAIL`). For a generated
`promotion/staged-to-main-<sha>` candidate, the recorded `Promotion source SHA`
MUST equal the PR head.

A human review may still occur, but it is **not** the acceptance mechanism: the
system gate is authoritative and fails closed.

#### 6) Owner accountability (recorded, not gating)

The evidence pack SHOULD name the accountable owner for traceability.

- The owner is recorded for audit and notification.
- Owner sign-off is **not** required for the system gate to pass; the
  machine-checkable evidence in section 5 is the acceptance condition.

## Template

Copy/paste and fill out for any `staged` -> `main` promotion PR.

```md
### Mainnet acceptance evidence pack

#### Promotion metadata

- Repo: `<org>/<repo>`
- Promotion PR: <link>
- Pre-merge tip-of-`main` SHA: `<sha>`
- Merge-base of `main` and `staged` SHA: `<sha>`
- `staged` head commit SHA: `<sha>`
- SHA capture timestamp: `Captured at (UTC): <YYYY-MM-DDTHH:MM:SSZ>` (after `git fetch --prune <canonical-remote> main staged`; before merge)
- Canonical remote name: `<canonical-remote>` (MUST point at the canonical `<org>/<repo>` remote; on forks this is typically `upstream`)
- Canonical remote fetch URL(s) (e.g. from `git remote get-url --all <canonical-remote>`; fallback: `git config --get-all remote.<canonical-remote>.url`; preserve line order; MUST NOT include embedded credentials; if output contains embedded credentials, remediate the git remote configuration and re-run capture before recording):
  - `<url>` (one line per command output line; preserve order)
- Canonical remote push URL(s) (e.g. from `git remote get-url --push --all <canonical-remote>`; fallback: `git config --get-all remote.<canonical-remote>.pushurl`; preserve line order; MUST NOT include embedded credentials; if output contains embedded credentials, remediate the git remote configuration and re-run capture before recording. If all push URL(s) are identical to fetch URL(s), repeat the same URL output and add a separate `(same as fetch)` note):
  - `<url>` (one line per command output line; preserve order)
  - Note: `(same as fetch)` (use only if all push URL(s) are identical to the fetch URL(s); otherwise delete this line)
- Accountable owner: `<name>` (GitHub: `@<handle>`; optional: `<public Linear profile URL if available>`)
- Approvers (CODEOWNERS): `@<handle>`, `@<handle>` (optional: names)
- Business unit(s): `<bu>`

#### Mainnet-only production scope

- Summary:
  - `<what changes on mainnet>`
- Out of scope:
  - `<what this promotion explicitly does not include>`
- Mainnet-relevant pins/config:
  - `<submodules, versions, tags, env var defaults>`

#### Contamination and residue proof

- Production boundary check:
  - `<link to CI step or command output>`
- Residue scans:
  - `rg ...` result: `<clean | link>`
  - `rg ...` result: `<clean | link>`
- Residue scan result: `PASS`

#### Successful production validation

- CI run: <https://github.com/<org>/<repo>/actions/runs/<id>>
- Required checks: `green`
- Label-gated suites (if applicable): `<ran | not applicable>`
- Repo-specific validations:
  - `<what ran, with links>`

#### Owner accountability (recorded, not gating)

- Recorded owner: `<name>` (GitHub: `@<handle>`)
- Note: owner sign-off is not the acceptance mechanism; the system gate above is.

#### Evidence required before merge (required)

##### Promotion provenance

- Source branch: `staged`
- Compare link / commit range: `<link>`

##### Linked readiness work (mainnet pass)

- Tracker link (public): `<link>`
- If not accessible to reviewers: pass status recorded here + non-sensitive artifact: `<text/link>`

##### Repo audit (no stub/testnet contamination)

- Scope/paths scanned: `<paths>`
- Tooling/commands used: `<commands>`
- Findings: `PASS` / `FAIL`
- Evidence: `<link/artifact>`

##### Reviewer sign-off

- Reviewer: `@<handle>`
- Evidence reviewed: `<links>`

#### Strict acceptance checklist (`staged` -> `main`)

- [ ] All criteria in "Requirement: Strict acceptance criteria for `staged` -> `main`" are satisfied.
- [ ] No items in "Requirement: Hard blockers" apply.
- [ ] All items in "Requirement: Evidence required before merge" are included in this evidence pack.
```
