# Org-wide ITIL5 workflow inventory — 2026-12-13

Snapshot of every open issue in the `Conxian` organisation, checked against
the workflow vocabulary in `.github/ISSUE_WORKFLOW.md`.

Method: GitHub search API (`org:Conxian is:issue is:open`, 248 results); labels
read from the issue payloads. Gateway labels were re-read after the #729 pass.

## Totals

- Open issues: **248**
- Issues with at least one workflow gap: **31**
- Gap types: `type` 15, `DRI` 8, `multi-DRI` 5, `multi-type` 4, `priority` 3, `state` 3, `multi-state` 2

## Open issues by repository

| Repository | Open | Gaps |
| --- | --- | --- |
| `conxian-business` | 122 | 18 |
| `conxian-gateway` | 33 | 1 |
| `conxius-platform` | 21 | 1 |
| `conxius-enclave-sdk` | 15 | 1 |
| `.github` | 10 | 3 |
| `conxian_market` | 10 | 0 |
| `conxius-wallet` | 9 | 1 |
| `.github-private` | 8 | 1 |
| `conxian-nexus` | 6 | 2 |
| `lib-conxian-core` | 5 | 1 |
| `conxian-labs-site` | 5 | 0 |
| `conxian-org-site` | 2 | 0 |
| `conxian-tenant0-access` | 1 | 1 |
| `conxian.github.io` | 1 | 1 |

## Vocabulary drift

- `state:*` is the de-facto workflow vocabulary in `conxian-business`,
  `conxian-gateway`, `conxian_market`, `conxius-wallet`, `conxius-platform`,
  `conxius-enclave-sdk`, `lib-conxian-core`, `conxian-nexus`, `conxian-labs-site`
  and `conxian-org-site`. `.github/ISSUE_WORKFLOW.md` ratifies the `state:*`
  mapping only for `conxian-business`; every other repo is documented as using
  `status:*`. Either ratify `state:*` org-wide or migrate the drift.
- `conxian-tenant0-access#37` and `conxian.github.io#23` carry both `state:*` and
  `status:*`; `conxian-tenant0-access` also uses the business type vocabulary
  while the doc gives it the default set.
- Multi-state labels (`blocked` plus `qualified`/`in-progress`/`verification`)
  were the largest gap class; the gateway set was normalised in this pass.

## Remaining gaps (outside the gateway pass)

| Issue | Gap | Title |
| --- | --- | --- |
| `.github#43` | multi-DRI | Run org-wide GitHub operating model alignment using issue-only control |
| `.github#53` | multi-type | Resolve residual public repository presentation metadata from control  |
| `.github#114` | type, priority, state, DRI | [P1] Org-wide release publishing hygiene: annotated tags, assets, mani |
| `.github-private#213` | DRI | SECURITY: AWS root session access key IDs exposed (public gateway comm |
| `conxian-business#1788` | multi-DRI | Funding program: apply to Tier-1 funders (Btrust / OpenSats / HRF) |
| `conxian-business#2145` | type | [ops] Multi-cloud remediation: 6 live violations (1 duplicate-deployme |
| `conxian-business#2231` | type | P1: Map and version the full estate system configuration |
| `conxian-business#2233` | type | P2: Review and retire stale systems, configs, and tests |
| `conxian-business#2236` | type | P0: Restore lightning-node invoice API (align LNbits/clnrest after bit |
| `conxian-business#2263` | type | Org asset alignment — every public surface probed 2026-11-30, five gap |
| `conxian-business#2317` | type | P2: minor readiness hardening (labs root /security.txt, CAA records, l |
| `conxian-business#2371` | type | Half the automation is not running: 29 of 58 workflows had no success  |
| `conxian-business#2382` | type | tenant0 is a live tenant surface but is absent from the service regist |
| `conxian-business#2556` | type | ops: OCI A1.Flex capacity blocked in af-johannesburg-1 (retry live) |
| `conxian-business#2578` | type | BOS Phase 3: deploy-on-merge with signed evidence and rollback |
| `conxian-business#2584` | type | Workspace install hygiene: stale pnpm-lock.yaml + wallet pnpm pin |
| `conxian-business#2614` | type | tenant0 runner hangs on pnpm install and post-job cleanup, blocking PR |
| `conxian-business#2646` | type, priority, state, DRI | [ops] Workflow failure triage |
| `conxian-business#2681` | DRI | P1: Community liquidity lease program (RFC-042R §4.1) — policy, contra |
| `conxian-business#2682` | DRI | P0: SA counsel opinion — non-custodial Lightning liquidity lease chara |
| `conxian-business#2683` | DRI | P1: LP agreement, risk disclosure, and professional-only eligibility f |
| `conxian-business#2684` | DRI | P1: Liquidity lease language audit, sanctions, exchange-control and ta |
| `conxian-nexus#174` | multi-type, multi-DRI | Governance: restore license policy and complete source/dependency lice |
| `conxian-nexus#803` | DRI | Release assets: ship binary, SBOM and SHA256SUMS with the next version |
| `conxian-tenant0-access#37` | multi-state | [SECURITY] Vault recovered 22/22; auto-promotion machine identity pend |
| `conxian.github.io#23` | multi-state | Add AGENTS.md — the only Conxian repo without one |
| `conxius-enclave-sdk#241` | multi-type | [P0] Qualify Android KeyMint/StrongBox authorization and Play Integrit |
| `conxius-platform#1167` | multi-type | [ORG-WIDE] Protocol Handoff & Routing Layer Alignment (2026-07-15) |
| `conxius-wallet#357` | multi-DRI | Reduce technical debt and enforce code-quality / mobile-delivery effic |
| `lib-conxian-core#722` | type, priority, state | feat(transport): EVM/Solana RPC transport features and BSC taxonomy re |

## Gateway status after this pass

- 33 open issues; one gap remains: `#189` has two assignees (research item that
  needs a single-DRI decision).
- `#1395`, `#1396`, `#1397`, `#1455` now have a DRI; `#1397` and `#1455` now
  carry `type:change`; `#1455` now has priority, state, and scope.
- `#729` moved `qualified -> verification` with evidence attached and PR #1462.
- `#500`, `#768`, `#961`-`#964`, `#975`, `#1072`, `#1232` now carry exactly one
  state label.

