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
