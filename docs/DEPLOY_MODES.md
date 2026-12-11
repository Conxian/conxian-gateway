# Gateway deployment modes — managed vs sovereign

The gateway is one artifact (`conxian-gateway`) with **two supported operating
models**. Both are legitimate; they must be labelled so a running instance is
never an unowned duplicate.

| | Managed | Sovereign |
|---|---|---|
| Who operates it | Conxian-Labs | The client (self-managed), or Conxian-Labs under a managed-deployment contract (on-site, cloud, co-located) |
| Provisioned by | DigitalOcean droplet `conxian-gateway-node` (`165.22.87.84`, systemd `conxian-gateway`), shipped by `scripts/deploy-sovereign.sh` | `conxian-cli init` / `docker compose up` from the client's own host, or the operator script `scripts/deploy-sovereign.sh` |
| Public host | `api.conxian-labs.com` and `gateway.conxian.org` (Cloudflare Worker `conxian-proxy` → droplet `:3000`) | The client's own hostname; the org reference instance is reachable only on its private `:3000` |
| TLS / WAF | Cloudflare (proxied); the Worker → origin hop is HTTP on `:3000` | Client's perimeter |
| Secrets | Droplet `/etc/conxian-gateway.env` | Client-held (`EnvironmentFile`, KMS/HSM) |
| CD | `deploy-do.yml` builds on the runner, installs over SSH, restarts the unit, smoke-checks and publishes a manifest | Client pipeline; `scripts/deploy-sovereign.sh` is the reference systemd path |
| Cost model | Conxian operates; billed as a managed tier | Client's own infrastructure cost |

## Canonical rule

> Every running gateway is either **managed** or **sovereign**. A host that is
> neither is an unowned duplicate and must be reconciled: labelled, given an
> owner, or retired.

The org reference instances:

- **Managed** — DigitalOcean droplet `conxian-gateway-node` (`165.22.87.84`,
  systemd `conxian-gateway`, `:3000`) behind the Cloudflare Worker
  `conxian-proxy`, serving `https://api.conxian-labs.com` and
  `https://gateway.conxian.org`. Promoted from the sovereign reference on
  2026-11-29 after Render `conxian-gateway` was suspended for free-tier usage;
  Render is no longer in the request path.
- **Sovereign reference** — any client-hosted instance. `scripts/deploy-sovereign.sh`
  is the reference systemd path; the org droplet above started as this lane and
  is now the managed origin.

## Why this matters

Two unlabelled instances of the same service create a split-brain: a client or
operator cannot tell which host is authoritative, deployments land on the wrong
one, and cost/ownership is untracked. See the preflight gate in
`scripts/verify_deploy_preflight.py`, which fails when a provider service exists
that no deployment-mode record claims.

## Managed origin host

```bash
# Build from the released source, ship, restart (see scripts/deploy-sovereign.sh)
scripts/deploy-sovereign.sh --host 165.22.87.84 --ref origin/main
```

The droplet runs the bare binary under systemd:

- Unit `conxian-gateway.service` → `ExecStart=/usr/local/bin/conxian-gateway`,
  `EnvironmentFile=/etc/conxian-gateway.env`, `WorkingDirectory=/srv/conxian/gateway`.
- Listen `:3000`. Rollback keeps the previous binary at
  `/usr/local/bin/conxian-gateway.old.<ts>`.

## Fedimint rehearsal invariant

A gateway has no Fedimint trust anchor until `FedimintAdapter::discover_federation`
succeeds. `verify_state_proof` fails closed when no federation is configured;
there is no production environment flag that enables a presence-only rehearsal
path. The adapter does not read a `FEDIMINT_REHEARSAL` environment variable; a
regression test sets it and confirms that proof verification still fails closed.
The rehearsal path exists only in tests that supply an explicit federation
configuration, so a proof cannot be accepted merely because it carries a
non-empty `blinded_signature`.

## Public edge (CI)

The Cloudflare Worker `conxian-proxy` (routes `api.conxian-labs.com/*` and
`gateway.conxian.org/*`) forwards to `http://gateway-origin.conxian-labs.com:3000`,
a DNS-only A record for the droplet. `.github/workflows/deploy-do.yml` smoke-checks
`https://api.conxian-labs.com/api/v1/health`, `/api/v1/version` and
`/api/v1/billing/balance`.

Origin TLS is the remaining hardening step: install a Cloudflare Origin
Certificate on the droplet and switch the Worker → origin hop to HTTPS with
Full (strict). Until then the origin leg is HTTP on `:3000`.
