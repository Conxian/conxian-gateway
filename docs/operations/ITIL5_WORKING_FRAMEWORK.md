# ITIL5 working framework — conxian-gateway

**Adopted:** 2026-12-13 · **Owner:** `conxian-labs-operations` ·
**Canonical model:** `conxian-business/docs/ITIL_OPERATING_MODEL.md` (access-gated) ·
**Scope:** the service surface owned by this repository.

This file records how the organization's ITIL (Version 5) aligned operating model
applies in `conxian-gateway`. It is a local implementation note, not a second
canonical policy and not a claim of ITIL certification or conformity. The full
model, incident policy, SOP register and service registry live in the access-gated
business repository. Public artifacts here are sanitized: no customer data,
secrets, contracts, payment records or exploit detail.

---

## 1. Service scope

| Service | Role | Criticality | Public health | Runbook |
|---|---|---|---|---|
| `gateway-api` | Public API, billing, routing and x402 surface | critical | `/api/v1/health` | `docs/operations/GATEWAY_DEPLOY_ROLLBACK_RUNBOOK.md` |
| `gateway-cli` | Installer and operator CLI (`conxian-cli`) | medium | n/a (client binary) | `docs/operations/GATEWAY_DEPLOY_ROLLBACK_RUNBOOK.md` |

A service listed here is a repository-owned surface, not a claim of production
qualification. Criticality and SLO targets are owned by the canonical service
registry; where this repository does not declare a target, the catalogue says so.

---

## 2. Phased adoption

| Phase | Outcome | Artifact in this repo | State |
|---|---|---|---|
| 0. Baseline | Service record, owner, dependencies | [`SERVICE_CATALOGUE.md`](SERVICE_CATALOGUE.md) | done |
| 1. Intake | Every work item has an outcome, owner, priority and evidence | `.github/ISSUE_TEMPLATE/*` | done |
| 2. Change | Every material change has type, risk, rollback and verification | `PULL_REQUEST_TEMPLATE.md`, `change.yml` | done |
| 3. Operate | Incident, problem and service-request routes plus a runbook | `incident.yml`, `problem.yml`, `service_request.yml`, runbook | done |
| 4. Improve | Improvement and risk records | `improvement.yml`, `risk.yml` | done |
| 5. Assure | A guard that fails if the working layer drifts | `scripts/verify_itil5_framework.py` | done |
| 6. Org rollout | Same templates and guards across the organization | this layer | done |

"Implemented" means the artifact exists and its guard passes. It does not mean the
practice has been exercised in production; record that separately as evidence.

---

## 3. Work intake

| Template | Prefix | Labels |
|---|---|---|
| Incident | `[incident] ...` | `type:incident`, `state:intake`, `evidence:required` |
| Problem | `[problem] ...` | `type:problem`, `state:intake`, `evidence:required` |
| Change | `[change] ...` | `type:change`, `state:intake`, `evidence:required` |
| Service request | `[request] ...` | `type:service-request`, `state:intake`, `evidence:required` |
| Improvement | `[improvement] ...` | `type:improvement`, `state:intake`, `evidence:required` |
| Risk | `[risk] ...` | `type:risk`, `state:intake`, `evidence:required` |

Every issue states: outcome and measurable acceptance; priority `P0`–`P3`;
accountable owner; current verified state; dependencies; bounded next action;
privacy class; evidence link or opaque restricted reference.

---

## 4. Change enablement

| Type | Examples | Route | Approval |
|---|---|---|---|
| Standard | docs, tests, dependency bumps, copy fixes | feature -> `dev` -> `staged` -> `main` | required checks + CODEOWNERS |
| Normal | feature, behaviour, config, schema, workflow | feature -> `dev` -> `staged` -> `main` | required checks + independent review |
| Emergency | incident mitigation, rollback, security fix | hotfix -> `main`, or fast-track through `dev` | incident commander + owner; retrospective |

Every PR records change type, service(s) affected, risk and blast radius,
rollback, and verification or evidence. A change with no rollback path is not a
standard change.

---

## 5. Incident, problem and service request

- An incident is a live interruption. Triage against a live probe before setting
  severity; a single failed probe that recovers is noise.
- A problem is the cause behind one or more incidents. It closes on exit criteria,
  not on a workaround.
- A service request is routine work. It never carries secrets in the issue body.
- Security vulnerabilities use the private route in `SECURITY.md`, not a public
  incident.

Severity is `SEV1`–`SEV4`, from total loss of a critical service to no user impact.

---

## 6. Evidence boundary

- Evidence is a link, run ID, measurement or reproducible command — not an
  assertion.
- Public issues carry public-safe evidence only. Restricted evidence is referenced
  by an opaque identifier and held in the access-gated repository.
- A green check proves the check ran. It does not prove production acceptance,
  independent review or provider health.

---

## 7. Definition of done

A work item is done when the outcome is met and verified, the evidence is attached,
the change record is complete, and any residual risk is recorded with an owner.

---

## 8. Guard

`scripts/verify_itil5_framework.py` runs in `.github/workflows/itil5-guard.yml` and
fails when this layer drifts: missing files, missing form fields, missing service
rows, a missing runbook marker, or a secret-like string.
