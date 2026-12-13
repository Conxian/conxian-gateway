# Org-wide ITIL5 workflow inventory — 2026-12-13

Snapshot of every open issue in the `Conxian` organisation, checked against
the workflow vocabulary in `.github/ISSUE_WORKFLOW.md`.

Method: GitHub search API (`org:Conxian is:issue is:open`, 249 results at the
evening re-read); labels and assignees read from the issue payloads.

## Totals

- Open issues: **249**
- Issues with at least one workflow gap: **0** (was 31 in the morning snapshot; 20 remained after the gateway pass and were closed in the evening pass below)
- Gap types found in the morning snapshot: `type` 15, `DRI` 8, `multi-DRI` 5, `multi-type` 4, `priority` 3, `state` 3, `multi-state` 2

## Open issues by repository

| Repository | Open | Gaps |
| --- | --- | --- |
| `conxian-business` | 122 | 0 |
| `conxian-gateway` | 34 | 0 |
| `conxius-platform` | 21 | 0 |
| `conxius-enclave-sdk` | 15 | 0 |
| `.github` | 10 | 0 |
| `conxian_market` | 10 | 0 |
| `conxius-wallet` | 9 | 0 |
| `.github-private` | 8 | 0 |
| `conxian-nexus` | 6 | 0 |
| `lib-conxian-core` | 5 | 0 |
| `conxian-labs-site` | 5 | 0 |
| `conxian-org-site` | 2 | 0 |
| `conxian-tenant0-access` | 1 | 0 |
| `conxian.github.io` | 1 | 0 |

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

## Gaps closed in the evening pass

Twenty issues still carried a gap after the gateway pass. Each was read and
normalised against the vocabulary above; the org now audits clean (0 gaps).

| Issue | Gap | Resolution |
| --- | --- | --- |
| `.github#43` | multi-DRI | DRI set to `botshelomokoka` |
| `.github#53` | multi-type | kept `type:governance`, dropped `type:change` |
| `.github#114` | type, priority, state, DRI | added `type:change`, `priority:P1`, `state:qualified`, DRI |
| `.github-private#213` | DRI | DRI set to `botshelomokoka` (owner action) |
| `conxian-business#1788` | multi-DRI | DRI set to `botshelomokoka` |
| `conxian-business#2646` | type, priority, state, DRI | added `type:ops`, `priority:P2`, `state:in-progress`, DRI |
| `conxian-business#2681`-`#2684` | DRI | DRI set to `botshelomokoka` |
| `conxian-gateway#189` | multi-DRI | DRI set to `botshelomokoka` |
| `conxian-gateway#1469` | type, priority, state, DRI | added `type:problem`, `priority:P1`, `state:qualified`, DRI |
| `conxian-nexus#174` | multi-type, multi-DRI | kept `type:governance`, dropped `type:finance`; DRI set |
| `conxian-nexus#803` | DRI | DRI set to `botshelomokoka` |
| `conxian-tenant0-access#37` | multi-state | dropped `status:blocked`, kept `state:blocked` |
| `conxian.github.io#23` | multi-state | dropped `status:triage`, kept `state:intake` |
| `conxius-enclave-sdk#241` | multi-type | kept `type:change`, dropped `type:research` |
| `conxius-platform#1167` | multi-type | kept `type:strategy`, dropped `type:change` |
| `conxius-wallet#357` | multi-DRI | DRI set to `botshelomokoka` |
| `lib-conxian-core#722` | type, priority, state | added `type:change`, `priority:P2`, `state:qualified` |

Two follow-ups remain policy decisions rather than label gaps:

- `state:*` is still unratified outside `conxian-business` (see Vocabulary drift).
  Every repository now uses it consistently, so ratifying it org-wide is the
  cheaper option than migrating back to `status:*`.
- `type:ops` exists only in `conxian-business`; other repositories that need an
  ops tracker (`.github`, gateway) would have to add the label first.

## Gateway status after this pass

- 34 open issues, zero workflow gaps. `#189` now has a single DRI.
- `#1395`, `#1396`, `#1397`, `#1455` now have a DRI; `#1397` and `#1455` now
  carry `type:change`; `#1455` now has priority, state, and scope.
- `#729` moved `qualified -> verification` with evidence attached and PR #1462.
- `#500`, `#768`, `#961`-`#964`, `#975`, `#1072`, `#1232` now carry exactly one
  state label.

