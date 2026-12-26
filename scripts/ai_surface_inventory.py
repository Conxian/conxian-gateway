#!/usr/bin/env python3
"""Generated inventory of the gateway's AI/inference surfaces.

Phase 0 of the Open Inference workstream (conxian-business#2869): every
AI/inference surface is classified `real`, `stub` or `unclassified`, with the
evidence that decided it. The inventory is generated from the shared route
registry, not typed by hand, so a new surface cannot appear unclassified and a
withdrawn claim cannot linger.

Classification rules, in order:

* declared with `Availability::Registered(...)`  -> `stub`, carrying the
  registry's own truthful status string;
* otherwise (`Availability::Live`)               -> `real`, but only when at
  least one test file references the path. A live AI surface with no test is
  `unclassified`: a claim without a check is exactly what Phase 0 forbids.

Reuses `openapi_route_inventory.py` for the registry parse so there is one
reader of the route macros, not two.

Usage:
    python3 scripts/ai_surface_inventory.py            # write the artifacts
    python3 scripts/ai_surface_inventory.py --check    # fail when stale
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import openapi_route_inventory as route_inventory  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
JSON_PATH = ROOT / "docs/ai-surface-inventory.json"
MD_PATH = ROOT / "docs/AI_SURFACE_INVENTORY.md"

# Prefixes that make a route an AI/inference surface. Data, not logic: extending
# the scope is an edit here, and the inventory regenerates.
AI_PREFIXES = ("/agent", "/nwc", "/rwa", "/inference")

STATUS_RE = re.compile(r'Registered\(\s*"([^"]*)"\s*\)')
TEST_MODULE = "#[cfg(test)]"


HANDLER_RE = re.compile(r"crate::([\w:]+)")


def registry_handlers() -> dict[tuple[str, str], str]:
    """Handler function name declared for each route in the registry.

    A test may exercise a route by hitting its path or by calling its handler
    directly; both are evidence, so the inventory needs the handler name.
    """
    source = route_inventory.REGISTRY_PATH.read_text()
    handlers: dict[tuple[str, str], str] = {}
    for verb, body in route_inventory._macro_bodies(source):
        path_match = route_inventory.REGISTRY_PATH_RE.search(body)
        handler_match = HANDLER_RE.search(body)
        if not path_match or not handler_match:
            continue
        method = "post" if verb.startswith("post") else (
            "delete" if verb.startswith("delete") else "get"
        )
        key = (route_inventory.relative(path_match.group(1)), method)
        handlers[key] = handler_match.group(1).rsplit("::", 1)[-1]
    return handlers


def stub_reasons() -> dict[tuple[str, str], str]:
    """Registry status text for every `Availability::Registered` route."""
    source = route_inventory.REGISTRY_PATH.read_text()
    reasons: dict[tuple[str, str], str] = {}
    for verb, body in route_inventory._macro_bodies(source):
        path_match = route_inventory.REGISTRY_PATH_RE.search(body)
        status_match = STATUS_RE.search(body)
        if not path_match or not status_match:
            continue
        method = "post" if verb.startswith("post") else (
            "delete" if verb.startswith("delete") else "get"
        )
        key = (route_inventory.relative(path_match.group(1)), method)
        reasons[key] = status_match.group(1)
    return reasons


def exercises_route(path: Path, text: str, route: str) -> bool:
    """True when `route` appears in test code, not merely in production code.

    Most Rust modules carry an inline `#[cfg(test)] mod tests`, so "the file has
    a test" is not evidence about *this route*. A mention counts only when it is
    inside a dedicated `tests/` file or after the module's `#[cfg(test)]` marker.
    """
    if "tests" in path.parts:
        return route in text
    marker = text.find("#[cfg(test)]")
    if marker < 0:
        return False
    return route in text[marker:]


def test_references(route: str, handler: str | None) -> list[str]:
    """Test files that exercise the route, by path or by handler, excluding the
    registry itself."""
    needles = [route] + ([handler] if handler else [])
    hits: list[str] = []
    for pattern in ("internal/**/*.rs", "cmd/**/*.rs"):
        for candidate in ROOT.glob(pattern):
            if candidate == route_inventory.REGISTRY_PATH:
                continue
            try:
                text = candidate.read_text(errors="ignore")
            except OSError:
                continue
            for needle in needles:
                if needle in text and exercises_route(candidate, text, needle):
                    hits.append(str(candidate.relative_to(ROOT)))
                    break
    return sorted(hits)


def build() -> dict:
    published, registered = route_inventory.registry_operations()
    reasons = stub_reasons()
    handlers = registry_handlers()

    surfaces = []
    for path, method in sorted(published | registered):
        if not any(path.startswith(prefix) for prefix in AI_PREFIXES):
            continue
        if (path, method) in registered:
            surfaces.append(
                {
                    "path": path,
                    "method": method,
                    "class": "stub",
                    "reason": reasons.get((path, method), "registered, not live"),
                    "test_references": [],
                }
            )
            continue
        refs = test_references(path, handlers.get((path, method)))
        surfaces.append(
            {
                "path": path,
                "method": method,
                "class": "real" if refs else "unclassified",
                "reason": None if refs else "live surface with no test reference",
                "test_references": refs,
            }
        )

    counts = {"real": 0, "stub": 0, "unclassified": 0}
    for surface in surfaces:
        counts[surface["class"]] += 1

    return {
        "generated_by": "scripts/ai_surface_inventory.py",
        "issue": "conxian-business#2869",
        "scope": "gateway AI/inference routes",
        "prefixes": list(AI_PREFIXES),
        "summary": {"total": len(surfaces), **counts},
        "surfaces": surfaces,
    }


def render_markdown(inventory: dict) -> str:
    summary = inventory["summary"]
    lines = [
        "# AI surface inventory (generated)",
        "",
        f"Generated by `{inventory['generated_by']}` for {inventory['issue']}.",
        "Do not edit by hand; run the script.",
        "",
        f"Scope: {inventory['scope']}. Prefixes: "
        + ", ".join(f"`{prefix}`" for prefix in inventory["prefixes"])
        + ".",
        "",
        f"**{summary['total']} surfaces** — real {summary['real']}, "
        f"stub {summary['stub']}, unclassified {summary['unclassified']}.",
        "",
        "| Route | Class | Evidence |",
        "| --- | --- | --- |",
    ]
    for surface in inventory["surfaces"]:
        if surface["class"] == "stub":
            evidence = f"registry: {surface['reason']}"
        else:
            evidence = (
                ", ".join(f"`{ref}`" for ref in surface["test_references"])
                or surface["reason"]
                or ""
            )
        lines.append(
            f"| `{surface['method'].upper()} {surface['path']}` "
            f"| {surface['class']} | {evidence} |"
        )
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail when stale")
    args = parser.parse_args()

    inventory = build()
    payload = json.dumps(inventory, indent=2) + "\n"
    markdown = render_markdown(inventory)

    if args.check:
        current_json = JSON_PATH.read_text() if JSON_PATH.exists() else ""
        current_md = MD_PATH.read_text() if MD_PATH.exists() else ""
        stale = current_json != payload or current_md != markdown
        if stale:
            print("AI surface inventory is stale; run scripts/ai_surface_inventory.py")
            return 1
        unclassified = inventory["summary"]["unclassified"]
        if unclassified:
            print(f"AI surface inventory has {unclassified} unclassified surface(s)")
            return 1
        print(
            f"AI surface inventory ok: {inventory['summary']['total']} surfaces, "
            f"0 unclassified"
        )
        return 0

    JSON_PATH.write_text(payload)
    MD_PATH.write_text(markdown)
    print(
        f"wrote {JSON_PATH.relative_to(ROOT)} and {MD_PATH.relative_to(ROOT)}: "
        f"{inventory['summary']['total']} surfaces"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
