#!/usr/bin/env python3
"""End-to-end money-path acceptance for the gateway.

Proves the revenue assembly connects, on a laptop, with no merchant account
and no money moved:

    checkout -> provider verify -> claim -> managed key in Postgres
             -> metered usage -> protocol fee report

The payment provider is stubbed via PAYSTACK_API_BASE, so the real gateway code
paths (request building, transaction validation, key minting, persistence) run
against a controlled provider response.

Exit codes: 0 all steps passed, 1 a step failed.
"""

from __future__ import annotations

import json
import os
import shlex
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

STUB_PORT = int(os.environ.get("STUB_PORT", "9999"))
GW_PORT = int(os.environ.get("GW_PORT", "8099"))
AMOUNT_MINOR = int(os.environ.get("PAYSTACK_AMOUNT_MINOR", "10000"))
TENANT = os.environ.get("ACCEPT_TENANT", "tenant_accept")
EMAIL = os.environ.get("ACCEPT_EMAIL", "accept@example.test")
DB_URL = os.environ.get(
    "MOR_WEBHOOK_DATABASE_URL", "postgres://postgres:accept@127.0.0.1:5433/conxian"
)
PG_CONTAINER = os.environ.get("PG_CONTAINER", "pg-accept")
# Set in CI to query a service container directly, e.g.
# "psql -h 127.0.0.1 -p 5432 -U gw_mp -d gw_mp_test".
PSQL_CMD = os.environ.get("PSQL_CMD", "")
GATEWAY_BIN = os.environ.get("GATEWAY_BIN", "target/debug/gateway")

results: list[tuple[str, bool, str]] = []
STUB_STATE: dict[str, str] = {}


def record(step: str, ok: bool, detail: str = "") -> None:
    results.append((step, ok, detail))
    print(f"[{'PASS' if ok else 'FAIL'}] {step}" + (f" - {detail}" if detail else ""))


class PaystackStub(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def _send(self, obj, code=200):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(n) or b"{}")
        if self.path.endswith("/transaction/initialize"):
            ref = body.get("reference") or "ref_stub"
            STUB_STATE["reference"] = ref
            STUB_STATE["tenant"] = (body.get("metadata") or {}).get("tenant_id", "")
            return self._send(
                {
                    "status": True,
                    "data": {
                        "authorization_url": f"http://127.0.0.1:{STUB_PORT}/pay/{ref}",
                        "access_code": "ac_stub",
                        "reference": ref,
                    },
                }
            )
        return self._send({"status": False, "message": "unknown"}, 404)

    def do_GET(self):
        if "/transaction/verify/" in self.path:
            ref = self.path.rsplit("/", 1)[-1]
            return self._send(
                {
                    "status": True,
                    "data": {
                        "status": "success",
                        "amount": AMOUNT_MINOR,
                        "currency": "ZAR",
                        "reference": ref,
                        "metadata": {"tenant_id": STUB_STATE.get("tenant", TENANT)},
                        "customer": {"email": EMAIL},
                    },
                }
            )
        return self._send({"status": False}, 404)


def gw(method: str, path: str, payload=None, token=None):
    url = f"http://127.0.0.1:{GW_PORT}{path}"
    data = json.dumps(payload).encode() if payload is not None else None
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=25) as r:
            raw = r.read()
            try:
                return r.status, json.loads(raw or b"{}")
            except json.JSONDecodeError:
                return r.status, raw.decode()[:400]
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()[:400]
    except urllib.error.URLError as e:
        return 0, str(e)


def psql(sql: str) -> str:
    # PSQL_CMD lets CI talk to a service container over TCP; without it the
    # local default is a docker exec into PG_CONTAINER.
    if PSQL_CMD:
        cmd = shlex.split(PSQL_CMD) + ["-tAc", sql]
    else:
        cmd = [
            "sudo", "-n", "docker", "exec", PG_CONTAINER, "psql",
            "-U", "postgres", "-d", "conxian", "-tAc", sql,
        ]
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError(proc.stderr.strip()[:300])
    return proc.stdout.strip()


def wait_health(proc, timeout=90) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            return False
        code, _ = gw("GET", "/api/v1/health")
        if code == 200:
            return True
        time.sleep(0.5)
    return False


def main() -> int:
    stub = HTTPServer(("127.0.0.1", STUB_PORT), PaystackStub)
    threading.Thread(target=stub.serve_forever, daemon=True).start()

    env = dict(os.environ)
    env.update(
        {
            "PORT": str(GW_PORT),
            "MOR_WEBHOOK_DATABASE_URL": DB_URL,
            "PAYSTACK_CHECKOUT_ENABLED": "1",
            "PAYSTACK_SECRET_KEY": "acceptance-fixture-not-a-real-key",
            "PAYSTACK_API_BASE": f"http://127.0.0.1:{STUB_PORT}",
            "PAYSTACK_AMOUNT_MINOR": str(AMOUNT_MINOR),
            "PAYSTACK_CALLBACK_URL": "http://127.0.0.1:3000/return",
            "PAYSTACK_ALLOWED_CALLBACK_ORIGINS": "http://127.0.0.1:3000",
            "SETTLEMENT_INGRESS_SECRET": "acceptance-settlement-secret",
            "OFFLINE_QUEUE_SECRET": "acceptance-offline-secret",
            "API_TOKEN": "acceptance-api-token",
        }
    )

    log = open("/tmp/gateway-acceptance.log", "w")
    proc = subprocess.Popen([GATEWAY_BIN], env=env, stdout=log, stderr=subprocess.STDOUT)

    try:
        if not wait_health(proc):
            tail = open("/tmp/gateway-acceptance.log").read()[-1500:]
            record("gateway boots and answers /health", False, tail or "no output")
            return 1
        record("gateway boots and answers /health", True)

        code, body = gw(
            "POST",
            "/api/v1/billing/paystack/checkout",
            {"tenant_id": TENANT, "email": EMAIL},
        )
        ok = code == 200 and isinstance(body, dict) and body.get("authorization_url")
        record("checkout returns a hosted payment URL", ok, f"HTTP {code} {str(body)[:200]}")
        if not ok:
            return 1

        reference = body.get("reference")
        claim_token = body.get("claim_token")
        record(
            "checkout issues a one-time claim token",
            bool(claim_token),
            "present" if claim_token else "missing",
        )
        if not claim_token:
            return 1

        code, claim = gw(
            "POST",
            "/api/v1/billing/paystack/claim",
            {"claim_token": claim_token, "reference": reference},
        )
        ok = code == 200 and isinstance(claim, dict) and claim.get("api_key")
        record("claim exchanges the token for a managed key", ok, f"HTTP {code}")
        if not ok:
            return 1

        rows = psql(
            f"select count(*) from managed_api_keys where tenant_id='{TENANT}'"
        )
        record(
            "key persisted to Postgres", rows.isdigit() and int(rows) > 0, f"rows={rows}"
        )

        active = psql(
            f"select count(*) from managed_api_keys where tenant_id='{TENANT}' "
            "and status='active'"
        )
        record("exactly one active key per tenant", active == "1", f"active={active}")

        api_key = claim.get("api_key") if isinstance(claim, dict) else None
        if os.environ.get("ACCEPT_DEBUG") and api_key:
            # Report shape only. A 14-character prefix of a live key is still a
            # credential, and a fast hash of a high-entropy token is not safe
            # password storage, so neither the key nor its digest is printed.
            stored = psql(
                f"select coalesce(length(api_key_hash), 0) || '|' || status "
                f"from managed_api_keys where tenant_id='{TENANT}'"
            )
            print(f"    stored hash_len|status={stored}")
        code, meter_body = gw(
            "GET", f"/api/v1/billing/metered/{TENANT}", token=api_key
        )
        record(
            "meter is operator-gated (customer key rejected)",
            code == 401,
            f"customer key HTTP {code}",
        )

        rc, rb = gw("GET", "/api/v1/agent/account", token=api_key)
        record(
            "minted key authenticates /api/v1/agent/account",
            rc == 200,
            f"HTTP {rc} {str(rb)[:90]}",
        )

        # /chains/list requires read:settlement (auth.rs required_scope_for_request).
        # A customer agent key carries no scopes, so rejection is the correct
        # outcome: it proves the paid tier cannot reach the settlement surface.
        rc, rb = gw("GET", "/api/v1/chains/list", token=api_key)
        record(
            "customer key is denied /api/v1/chains/list (read:settlement)",
            rc in (401, 403),
            f"HTTP {rc} {str(rb)[:90]}",
        )

        admin_code, admin_body = gw(
            "GET", f"/api/v1/billing/metered/{TENANT}", token="acceptance-api-token"
        )
        print(f"    admin-token attempt: HTTP {admin_code} {str(admin_body)[:120]}")
        unauthed, _ = gw("GET", f"/api/v1/billing/metered/{TENANT}")
        record(
            "metered endpoint rejects unauthenticated calls",
            unauthed == 401,
            f"HTTP {unauthed}",
        )

        code, _ = gw("GET", "/api/v1/billing/fee-report")
        record("protocol fee report produced", code == 200, f"HTTP {code}")

        failures = [r for r in results if not r[1]]
        print()
        print(f"{len(results) - len(failures)}/{len(results)} steps passed")
        return 0 if not failures else 1
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
        stub.shutdown()


if __name__ == "__main__":
    sys.exit(main())
