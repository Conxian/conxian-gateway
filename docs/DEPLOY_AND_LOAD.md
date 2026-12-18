# Deploy + Load (G4/G6) — operator runbook

The gateway has **two deployment modes** (see `docs/DEPLOY_MODES.md`):

- **Managed** — DigitalOcean droplet `conxian-gateway-node` (`165.22.87.84`,
  systemd, bare binary), behind the Cloudflare Worker `conxian-proxy`, serving
  `https://api.conxian-labs.com` and `https://gateway.conxian.org`. This is the
  only public production instance and the CI deploy target
  (`.github/workflows/deploy-do.yml`). Render `conxian-gateway` was retired on
  2026-11-28 and is not in the request path.
- **Sovereign reference** — any client-hosted instance running the same binary
  under systemd or Docker. `scripts/deploy-sovereign.sh` is the reference systemd
  path; the org droplet above started as this lane and is now the managed origin.

Both serve billing (`/api/v1/billing/quote`, `/balance`) with fail-closed
`/billing/verify` and `/billing/subscribe`.

## 0. Managed deploy (CI, current production)

`workflow_dispatch` on `.github/workflows/deploy-do.yml` builds the release
binary on the runner, installs it over SSH, restarts `conxian-gateway.service`,
smoke-checks the public surface, confirms the installed binary matches the built
artifact, and publishes a deployment manifest. Requires `DO_DEPLOY_HOST`,
`DO_DEPLOY_USER` and `DO_DEPLOY_SSH_KEY` in the `production` environment.
Promotion to `main` does not deploy by itself; dispatch the workflow with the
intended ref.

## 1. Sovereign reference deploy (systemd, operator only)

The droplet runs the gateway as a bare binary under systemd (no Docker on the
host). `scripts/deploy-sovereign.sh` builds the released source, ships it, swaps
the binary atomically and restarts:

```bash
scripts/deploy-sovereign.sh --host 165.22.87.84 --ref origin/main
```

- Unit: `/etc/systemd/system/conxian-gateway.service` → `ExecStart=/usr/local/bin/conxian-gateway`,
  `EnvironmentFile=/etc/conxian-gateway.env`, `WorkingDirectory=/srv/conxian/gateway`, listens `:3000`.
- Rollback: the script keeps `/usr/local/bin/conxian-gateway.old.<ts>`; move it back and restart.
- Smoke: `/api/v1/health`, `/api/v1/version`, `/api/v1/billing/quote` (POST `{"plan":"indie","term":"monthly"}`), `/api/v1/billing/balance`.
- The workspace binary name is `gateway`; it is renamed to `conxian-gateway` on the host.

> **Never point a public hostname at a sovereign reference host.** If a client
> wants Conxian to run it, it becomes a managed deployment: declare it in
> `docs/operations/deployment-inventory.json` and give it a managed deploy path.

## 2. Managed deploy secrets

`.github/workflows/deploy-do.yml` builds on the runner, installs over SSH and
smoke-checks the public surface. Configure (Repo → Settings → Environments →
`production`):

| Secret | Purpose |
|--------|---------|
| `DO_DEPLOY_HOST` | Droplet host (`165.22.87.84` or its DNS name) |
| `DO_DEPLOY_USER` | SSH user with write access to `/usr/local/bin` and the unit |
| `DO_DEPLOY_SSH_KEY` | Private key for that user |

No Render credential is used; Render was retired on 2026-11-28. The droplet's
runtime env lives in `/etc/conxian-gateway.env` (see `docs/DEPLOY_MODES.md`).

> Note: this is a single-host pattern. Before horizontal scaling, swap
> `InMemoryCreditStore` for Neon/Postgres and move to a registry + orchestrator.

## 3. Load test (`scripts/load_test.py`)

Stdlib-only; no deps.

```bash
# Baseline
python3 scripts/load_test.py --url http://localhost:3000 --concurrency 10 --duration 30

# 10x ramp (the hyperscale gate)
python3 scripts/load_test.py --url http://localhost:3000 --ramp --base 5 --duration 60
```

Passing bar: at 10x concurrency, **error rate < 0.1%** and **p95 < 200 ms**
(both are enforced by the script; non-zero exit code = gate failed).

## 4. Where this lands on the readiness tracker

- **G4 (elastic + observable)**: managed `deploy-do.yml` + smoke checks. Remaining: real
  cloud autoscaling, metrics/alerting (Prometheus `/metrics` already exists).
- **G6 (hyperscale test)**: `scripts/load_test.py`. Run it against a live
  deployment after G1.

## Deploy triggers

`deploy-do.yml` is `workflow_dispatch` only. It is intentionally NOT triggered by
promotion to `main`; a release is not a deployment until the workflow is dispatched
with the intended ref.

## 5. State durability across a restart

Measured 2026-12-18 by reading the wiring and exercising it. A restart is a
power loss, a deploy, or an OOM kill; the operator needs to know what survives.

| State | Backing store | Survives a restart |
|:---|:---|:---|
| Settlement proposals | `SETTLEMENT_LOG_PATH` (JSON lines, fsync per write) | **Yes** — restored at startup, last 1000 |
| Offline POS receipts | `offline_queue.db` (encrypted file) | **Yes** |
| Tracked mempool state | `Persistence` backend (Tableland/Kwil) when configured | Yes if configured; otherwise memory only |
| Audit events | `AUDIT_BACKEND=postgres` sink | Yes if configured |
| Billing credit ledger | process memory | **No** |
| Onboarding tenants and idempotency keys | process memory | **No** |
| Lightning payment challenges | process memory | **No** — pending challenges fail closed |
| Rate-limit windows | process memory | **No** — windows reset, which is safe |

Settlement proposals used to live only in a `VecDeque`, so an accepted proposal
vanished on restart with no record. They are now appended to a JSON-lines file
and fsynced before the caller is acknowledged; a write failure returns
`503 settlement_log_unavailable` and the proposal is **not** accepted (C3). A
torn final line from a power loss is repaired on the next append, so it cannot
swallow the record after it.

Set `SETTLEMENT_LOG_PATH` to a durable volume in production. The default is the
working directory, which is durable on the systemd host and ephemeral in a
container without a mounted volume.

Volatile state that remains volatile is listed above on purpose: a credit
ledger or an idempotency key that disappears is a correctness problem, not a
storage problem, and it needs a database decision rather than a file.
