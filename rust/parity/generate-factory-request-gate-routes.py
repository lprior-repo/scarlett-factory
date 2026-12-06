#!/usr/bin/env python3
"""Generate the gate route table from Factory contracts and direct-route extras."""

from __future__ import annotations

import argparse
import re
import sys
from collections import OrderedDict
from pathlib import Path

CONTRACT = re.compile(
    r'^\s*([A-Za-z_$][\w$]*):\s*\{\s*\n\s*method:\s*"([A-Z]+)",\s*\n\s*path:\s*"([^"]+)"',
    re.MULTILINE,
)
EXTRAS = Path(__file__).with_name("factory-request-gate-extras.routes")


def extra_routes() -> list[tuple[str, str]]:
    extras = []
    for line_number, raw_line in enumerate(EXTRAS.read_text().splitlines(), start=1):
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        match = re.fullmatch(r"([A-Z]+)\s+(/\S+)", line)
        if not match or not match.group(2).startswith("/web/"):
            raise ValueError(f"invalid direct route at {EXTRAS}:{line_number}")
        method, path = match.groups()
        path = normalize_path(path)
        extras.append((method, path))
    return extras


REFERENCE = re.compile(r"\b(?:FACTORY_ROUTE_CONTRACTS|contracts)\.([A-Za-z_$][\w$]*)\b")


def normalize_path(path: str) -> str:
    def normalize_parameter(match: re.Match[str]) -> str:
        name = re.sub(r"(?<!^)([A-Z])", r"_\1", match.group(1)).lower()
        return "{" + name + "}"

    return re.sub(r":([A-Za-z_$][\w$]*)", normalize_parameter, path)


def generated(app: Path) -> str:
    routes = app / "node_modules/@mastra/factory/dist/routes"
    contracts_path = routes / "contracts.js"
    if not contracts_path.is_file():
        raise ValueError(f"missing shipped Factory contracts: {contracts_path}")
    definitions = {
        name: (method, normalize_path(path))
        for name, method, path in CONTRACT.findall(contracts_path.read_text())
    }
    registered = set()
    for source in routes.glob("*.js"):
        if source.name != "contracts.js":
            registered.update(REFERENCE.findall(source.read_text()))
    registered.difference_update({"js", "ts"})
    unknown = sorted(registered - definitions.keys())
    if unknown:
        raise ValueError(f"route modules reference unknown contract(s): {', '.join(unknown)}")

    grouped: OrderedDict[str, list[str]] = OrderedDict()
    for name in definitions:
        if name not in registered:
            continue
        method, path = definitions[name]
        methods = grouped.setdefault(path, [])
        if method not in methods:
            methods.append(method)
    for method, path in extra_routes():
        methods = grouped.setdefault(path, [])
        if method not in methods:
            methods.append(method)

    entries = [
        "    Route {\n"
        f'        path: "{path}",\n'
        f"        methods: &{methods!r},\n"
        "    },\n"
        for path, methods in grouped.items()
    ]
    # Rust string formatting uses double-quoted method names, not Python repr.
    rendered = "".join(entries).replace("'", '"')
    return "&[\n" + rendered + "]\n"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("app", type=Path, help="installed Scarlett app root")
    parser.add_argument("--check", action="store_true", help="fail if generated Rust is stale")
    args = parser.parse_args()
    output = Path(__file__).with_name("factory-request-gate-contract-routes.rs")
    try:
        content = generated(args.app.resolve())
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 2
    if args.check:
        if not output.is_file() or output.read_text() != content:
            print(f"stale generated route table: {output}", file=sys.stderr)
            return 1
        return 0
    output.write_text(content)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
