#!/usr/bin/env python3
"""Inventory mounted routes against the published OpenAPI document.

First slice of conxian-gateway#1196. It does not generate the document; it makes
the gap measurable and fails when a published path/method is not mounted.

Usage:
    python3 scripts/openapi_route_inventory.py
    python3 scripts/openapi_route_inventory.py --check
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ROUTES_PATH = ROOT / "internal/api/src/routes.rs"
DISCOVERY_PATH = ROOT / "internal/api/src/discovery.rs"
REGISTRY_PATH = ROOT / "internal/api/src/route_registry.rs"
OUTPUT_PATH = ROOT / "docs/openapi-route-inventory.json"
INTERNAL_PATH = ROOT / "scripts/openapi_internal_routes.json"

LET_RE = re.compile(r"^\s{4}let\s+(\w+)\s*=\s*Router::new\(\)", re.MULTILINE)
ROUTE_RE = re.compile(r'\.route\(\s*"([^"]+)"\s*,')
NEST_RE = re.compile(r'\.nest\(\s*"([^"]+)"')
METHOD_CALL_RE = re.compile(r"\b(get|post|put|patch|delete|head|options)\s*\(")
PATH_RE = re.compile(r'^\s{12}"(/[^"]+)":\s*\{', re.MULTILINE)
METHOD_RE = re.compile(
    r'^\s{16}"(get|post|put|patch|delete|head|options)":\s*\{', re.MULTILINE
)
DECLARED_RE = re.compile(
    r'"method":\s*"(get|post|put|patch|delete|head|options)"\s*,\s*"path":\s*"([^"]+)"'
)
REGISTRY_MACRO_RE = re.compile(
    r"\b(get_route|post_route|get_route_doc|post_route_doc|get_root_route_doc"
    r"|get_for_doc|post_for_doc|delete_for_doc)!\s*\("
)
REGISTRY_AVAIL_RE = re.compile(r"Availability::(Live|Registered)")
REGISTRY_PATH_RE = re.compile(r'"([^"]+)"')
PREFIXES = ("/admin/v1", "/api/v1")


def normalise(path: str) -> str:
    path = re.sub(r"\{[^}]+\}", "{}", path)
    path = re.sub(r":[A-Za-z_][A-Za-z0-9_]*", "{}", path)
    return path.rstrip("/") or "/"


def relative(path: str) -> str:
    for prefix in PREFIXES:
        if path == prefix:
            return "/"
        if path.startswith(prefix + "/"):
            return normalise(path[len(prefix) :])
    return normalise(path)


def router_routes(source: str) -> tuple[list[dict], list[str]]:
    lets = [(match.start(), match.group(1)) for match in LET_RE.finditer(source)]
    root_start = max(match.start() for match in re.finditer(r"Router::new\(\)", source))
    routes = []
    for match in ROUTE_RE.finditer(source):
        router = "root"
        if match.start() < root_start:
            for position, name in lets:
                if position < match.start():
                    router = name
                else:
                    break
        end = source.find(".route(", match.end())
        if end == -1:
            end = len(source)
        expression = source[match.end() : end]
        for method in sorted(set(METHOD_CALL_RE.findall(expression))):
            routes.append(
                {
                    "router": router,
                    "path": relative(match.group(1)),
                    "method": method.lower(),
                }
            )
    return routes, sorted(set(NEST_RE.findall(source)))


def openapi_operations(source: str) -> list[dict]:
    paths = list(PATH_RE.finditer(source))
    operations = []
    for index, match in enumerate(paths):
        end = paths[index + 1].start() if index + 1 < len(paths) else len(source)
        body = source[match.end() : end]
        path = relative(match.group(1))
        for method in METHOD_RE.findall(body):
            operations.append({"path": path, "method": method.lower()})
    return operations


def declared_operations(
    source: str, key: str, end_marker: str | None
) -> set[tuple[str, str]]:
    start = source.find(f'"{key}"')
    if start == -1:
        return set()
    end = source.find(f'"{end_marker}"', start) if end_marker else len(source)
    block = source[start:end]
    return {
        (relative(path), method.lower())
        for method, path in DECLARED_RE.findall(block)
    }


def _macro_bodies(source: str):
    """Yield (macro name, argument text) for each registry macro invocation,
    balanced over nested parentheses so `Registered("...")` is handled."""
    for match in REGISTRY_MACRO_RE.finditer(source):
        depth = 1
        index = match.end()
        while index < len(source) and depth:
            char = source[index]
            if char == "(":
                depth += 1
            elif char == ")":
                depth -= 1
            index += 1
        yield match.group(1), source[match.end() : index - 1]


def registry_operations() -> tuple[set[tuple[str, str]], set[tuple[str, str]]]:
    """Routes declared in the shared registry, split by availability.

    Parses every registry macro form (get_route!/post_route! and the
    get_route_doc!/post_route_doc!/get_root_route_doc!/get_for_doc!/
    post_for_doc!/delete_for_doc! family). The first string literal is the mount
    path; a missing Availability token means the root macro's default (Live).
    """
    if not REGISTRY_PATH.exists():
        return set(), set()
    source = REGISTRY_PATH.read_text()
    published: set[tuple[str, str]] = set()
    registered: set[tuple[str, str]] = set()
    for verb, body in _macro_bodies(source):
        path_match = REGISTRY_PATH_RE.search(body)
        if not path_match:
            continue
        if verb.startswith("post"):
            method = "post"
        elif verb.startswith("delete"):
            method = "delete"
        else:
            method = "get"
        avail = REGISTRY_AVAIL_RE.search(body)
        availability = avail.group(1) if avail else "Live"
        key = (relative(path_match.group(1)), method)
        (published if availability == "Live" else registered).add(key)
    return published, registered


def internal_operations() -> set[tuple[str, str]]:
    """Mounted operator/device/process endpoints that are deliberately absent
    from the served catalog. They are still classified, so a route that is in
    none of the four sets is a real gap rather than an unremarked one."""
    document = json.loads(INTERNAL_PATH.read_text())
    return {
        (relative(operation["path"]), operation["method"].lower())
        for operation in document["classes"]["internal"]["operations"]
    }


def build_inventory() -> dict:
    routes, nests = router_routes(ROUTES_PATH.read_text())
    registry_published, registry_registered = registry_operations()
    routes.extend(
        {"router": "route_registry", "path": path, "method": method}
        for path, method in sorted(registry_published | registry_registered)
    )
    discovery_source = DISCOVERY_PATH.read_text()
    published = openapi_operations(discovery_source)
    gated = declared_operations(discovery_source, "x-conxian-gated", "x-conxian-registered")
    registered = (
        declared_operations(discovery_source, "x-conxian-registered", None)
        | registry_registered
    )
    internal = internal_operations()
    declared = gated | registered | internal

    mounted = {(route["path"], route["method"]) for route in routes}
    published_set = {
        (operation["path"], operation["method"]) for operation in published
    } | registry_published
    published_paths = {path for path, _ in published_set}
    published_not_mounted = sorted(published_set - mounted)

    unpublished = []
    seen = set()
    for route in routes:
        key = (route["router"], route["path"], route["method"])
        if (
            key in seen
            or (route["path"], route["method"]) in published_set
            or (route["path"], route["method"]) in declared
        ):
            continue
        seen.add(key)
        unpublished.append(
            {"router": route["router"], "path": route["path"], "method": route["method"]}
        )

    return {
        "generated_by": "scripts/openapi_route_inventory.py",
        "issue": "conxian-gateway#1196",
        "summary": {
            "router_blocks": len({route["router"] for route in routes}),
            "mounted_operations": len(mounted),
            "openapi_paths": len(published_paths),
            "openapi_operations": len(published_set),
            "published_not_mounted": len(published_not_mounted),
            "gated_operations": len(gated),
            "registered_not_live": len(registered),
            "internal_operations": len(internal),
            "mounted_not_published": len(unpublished),
        },
        "nests": nests,
        "published_not_mounted": [
            {"path": path, "method": method} for path, method in published_not_mounted
        ],
        "gated_operations": [
            {"path": path, "method": method} for path, method in sorted(gated)
        ],
        "registered_not_live": [
            {"path": path, "method": method} for path, method in sorted(registered)
        ],
        "internal_operations": [
            {"path": path, "method": method} for path, method in sorted(internal)
        ],
        "mounted_not_published": sorted(
            unpublished, key=lambda item: (item["router"], item["path"], item["method"])
        ),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--check",
        action="store_true",
        help="fail if the committed inventory differs from the generated one",
    )
    args = parser.parse_args()

    inventory = build_inventory()
    rendered = json.dumps(inventory, indent=2) + "\n"

    if args.check:
        current = OUTPUT_PATH.read_text() if OUTPUT_PATH.exists() else ""
        if current != rendered:
            print(
                "openapi route inventory is stale; run "
                "`python3 scripts/openapi_route_inventory.py`",
                file=sys.stderr,
            )
            return 1
        if inventory["summary"]["published_not_mounted"]:
            print(
                "published operations are not mounted: "
                f"{inventory['published_not_mounted']}",
                file=sys.stderr,
            )
            return 1
        unclassified = inventory["mounted_not_published"]
        if unclassified:
            print(
                f"{len(unclassified)} mounted operation(s) are in no published "
                "class. Publish them in `paths`, or declare them in "
                "`x-conxian-gated`, `x-conxian-registered` or "
                "scripts/openapi_internal_routes.json:",
                file=sys.stderr,
            )
            for item in unclassified:
                print(
                    f"  {item['method'].upper()} /api/v1{item['path']} "
                    f"({item['router']})",
                    file=sys.stderr,
                )
            return 1
        print(
            "openapi route inventory ok: "
            f"{inventory['summary']['openapi_operations']} published / "
            f"{inventory['summary']['mounted_operations']} mounted"
        )
        return 0

    OUTPUT_PATH.write_text(rendered)
    print(
        f"wrote {OUTPUT_PATH.relative_to(ROOT)}: "
        f"{inventory['summary']['openapi_operations']} published / "
        f"{inventory['summary']['mounted_operations']} mounted"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
