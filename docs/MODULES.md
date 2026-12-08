# Gateway modules — install, upgrade, and live rail health

A module is a named, versioned unit of gateway connectivity declared by a
manifest. Two are built in; more can be installed without a rebuild by placing a
manifest in `GATEWAY_MODULES_DIR`.

## Built-in modules

| Name | Kind | Capabilities |
|---|---|---|
| `trad-gateway` | `trad` | `iso20022.translate`, `iso20022.camt053`, `iso20022.camt054`, `fiat.onramp` |
| `blockchain-rails` | `blockchain` | `bitcoin.observe`, `stacks.observe`, `lightning.invoice` |

## Enablement

`GATEWAY_MODULES` is a comma-separated list. Default:
`trad-gateway,blockchain-rails`. A module that is installed but not listed is
reported `enabled: false`, `health.status: unavailable`.

## Install a module

1. Run the module as an external process that serves `GET /health`.
2. Drop a manifest into the directory named by `GATEWAY_MODULES_DIR`:

```json
{
  "name": "trad-gateway-eu",
  "version": "1.2.0",
  "kind": "trad",
  "description": "EU bank connectivity (ISO 20022 pacs.008)",
  "capabilities": ["iso20022.translate", "iso20022.pacs008"],
  "requires": ["EU_BANK_ENDPOINT"],
  "endpoint": "http://trad-gateway-eu:8080"
}
```

3. Add the name to `GATEWAY_MODULES` and restart the gateway.

An unknown manifest is loaded only when it is explicitly named in
`GATEWAY_MODULES`; it is never silently trusted. A manifest that replaces a
built-in name is reported `source: external-upgrade`.

## Upgrade a module

Bump `version` in the manifest and deploy the new module process. The gateway
reports the manifest version and source at `GET /api/v1/modules/{name}`; it does
not hot-swap a compiled-in module, so a built-in upgrade requires a rebuild and a
new binary (the manifest then reports `external-upgrade` only when an external
process is configured).

## Live blockchain rails

`blockchain-rails` probes each configured rail with a bounded 3-second request:

| Rail | Env | Probe |
|---|---|---|
| Bitcoin | `BITCOIN_RPC_URL` (+ `BITCOIN_RPC_USER`, `BITCOIN_RPC_PASS`) | JSON-RPC `getblockcount` |
| Stacks | `STACKS_RPC_URL` | `GET {base}/v2/info` |
| Lightning | `NWC_URI` or `LIGHTNING_INVOICE_CHECK_URL` / `LIGHTNING_INVOICE_CREATE_URL` (+ `LIGHTNING_INVOICE_API_KEY`) | NWC URI validity, or HTTP probe |

A rail that is not configured is `unavailable`; a configured rail that answers
5xx is `degraded`; a rail that answers 2xx/4xx or returns a height is `ok`. The
module is `ok` only when every configured rail is `ok`.

## Live Trad connectivity

`trad-gateway` is compiled in and reports one of:

- `degraded` — installed but `GATEWAY_TRAD_LIVE` is not `true`.
- `degraded` — live but no fiat provider credentials are configured.
- `ok` — live with at least one of `RAMP_API_KEY`, `STITCH_CLIENT_ID` +
  `STITCH_CLIENT_SECRET`, `OZOW_*`, `PAPSS_*`, `ALCHEMYPAY_*`, `BANXA_*`.

An external `trad` manifest with `endpoint` is probed at `{endpoint}/health`
instead.

## Endpoints (bearer-authenticated)

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/api/v1/modules` | All installed modules, enablement, source, live health |
| `GET` | `/api/v1/modules/{name}` | One module, or `404 unknown_module` |
| `GET` | `/api/v1/rails/health` | Flattened rail observations |

## Fail-closed rules

- A disabled module is never probed and reports `unavailable`.
- An external manifest is used only when named in `GATEWAY_MODULES`.
- Health is observed, not inferred: a registered module with no configured
  endpoint or credentials reports `degraded`, never `ok`.
