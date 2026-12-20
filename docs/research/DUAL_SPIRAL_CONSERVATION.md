# Verification conservation: what the gateway records, and what it does not

**Status:** instrumentation only. Nothing here influences routing, fees, admission or settlement.

## Attribution

The Dual Spiral / Verification Conservation hypothesis is upstream research. It is developed and
maintained in the `dual-spiral-hypothesis` repository, together with its derivations, simulation
harness and cited sources; that repository is the authority for the mathematics.

This repository consumes one idea from it: a verification pipeline can be described by arrivals,
resolutions and outstanding work. Everything below is the bookkeeping needed to measure those three
quantities. It is not a restatement of the hypothesis, and it does not reproduce its results.

Anything published from this code — a post, a paper, a slide, a customer document — must name the
upstream research and its cited sources. The canonical citation list lives in the research
repository, not here.

## What is measured

`internal/engine/src/verification_spiral.rs` derives one snapshot from three cumulative counters:

```text
arrivals  — requests admitted to attestation verification
completed — requests that verified
failed    — requests the verifier rejected

residual  = arrivals - completed - failed
```

A positive residual is admitted work that has not resolved. Zero means nothing is outstanding. A
negative residual means the counters contradict the identity — a double count, a reset, or two
writers on the same total — and is reported as `inconsistent` rather than clamped to zero, because
clamping would hide the fault this exists to expose.

The counters come from `/api/v1/verify`. A request is admitted when it reaches the verifier, and
every admission records exactly one outcome. Attestation types the gateway refuses before
verification (`BitVm` without a JobCard, unhandled variants) are not admissions: counting them
would create work that can never resolve.

## Where to read it

| Surface | Field |
| --- | --- |
| `GET /api/v1/metrics` | `verification_spiral` — the full snapshot |
| `GET /metrics` | `conxian_verification_in_flight` — the residual as a gauge |

Until this change the three counters were exported as Prometheus counters and never incremented, so
they always read zero. They now move, which means the existing
`conxian_verification_requests_total`, `..._success_total` and `..._failure_total` series change
from permanently-zero to real values. Any dashboard that treated zero as "no verification" needs to
be re-read.

## What this does not establish

- **It is not the Verification Conservation inequality.** That inequality is upstream, and it needs
  a derivation someone else can reproduce before it means anything. What ships here is arithmetic.
- **It cannot predict.** A residual of zero describes the past, not the next hour. There is no
  capacity model, no arrival-rate term and no forecast.
- **It does not measure financial liquidity.** Verification capacity and settlement liquidity are
  different quantities; this observes neither.
- **It must not gate anything.** No backpressure, no admission control, no routing weight, no SLA
  claim. Those need calibration against production telemetry and a decision recorded on its own
  merits.

## Why the gateway is the right place to start

`shadow_observation` already observes the node's network, blockchain, fee, mempool and block stats
on a bounded RPC budget. What it never observed was the gateway's own queue, because the gateway did
not have one to observe. These counters are that missing signal — the gateway's own arrivals,
resolutions and outstanding work — and they are the input any capacity model would need first.
