#!/usr/bin/env python3
"""Smoke-test file-configured processor and tool provider read routes."""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

LOOPBACK = "127.0.0.1"
UNKNOWN_ID = "__smoke_unknown_provider__"
DEFAULT_REGISTRY = (
    Path(__file__).resolve().parent / "fixtures" / "provider-registry.json"
)


def load_registry(path: str) -> tuple[dict[str, Any], dict[str, Any]]:
    registry = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(registry, dict):
        raise TypeError("registry root must be a JSON object")
    maps = []
    for name in ("processorProviders", "toolProviders"):
        value = registry.get(name)
        if not isinstance(value, dict):
            raise TypeError(f"registry field {name} must be an object map")
        for provider_id, definition in value.items():
            if (
                not isinstance(provider_id, str)
                or not provider_id
                or not isinstance(definition, dict)
            ):
                raise ValueError(
                    f"registry field {name} must map nonempty IDs to objects"
                )
        maps.append(value)
    return maps[0], maps[1]


def get_json(base: str, path: str, timeout: float) -> tuple[int, Any | None]:
    request = urllib.request.Request(
        base + path,
        headers={"Accept": "application/json"},
        method="GET",
    )
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=timeout) as response:
            status, body = response.status, response.read()
    except urllib.error.HTTPError as error:
        status, body = error.code, error.read()
    except (urllib.error.URLError, TimeoutError, OSError) as error:
        raise RuntimeError(
            f"{path}: request failed ({type(error).__name__})"
        ) from error
    try:
        return status, json.loads(body)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return status, None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=4112, help="loopback API port")
    parser.add_argument(
        "--timeout", type=float, default=4.0, help="request timeout in seconds"
    )
    parser.add_argument(
        "--registry",
        default=os.environ.get("SCARLETT_PROVIDER_REGISTRY", str(DEFAULT_REGISTRY)),
        help="registry JSON path (default: SCARLETT_PROVIDER_REGISTRY or checked-in fixture)",
    )
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        parser.error("--port must be between 1 and 65535")

    try:
        processors, tools = load_registry(args.registry)
    except (OSError, ValueError, TypeError) as error:
        parser.error(f"invalid provider registry: {error}")
    if not processors or not tools:
        parser.error(
            "registry must contain at least one processor and one tool provider"
        )

    processor_id = next(iter(processors))
    tool_id = next(iter(tools))
    enc = urllib.parse.quote
    base = f"http://{LOOPBACK}:{args.port}"
    processor = processors[processor_id]
    processor_detail = dict(processor.get("info", {}))
    processor_detail.update(
        {
            key: processor[key]
            for key in ("availablePhases", "configSchema")
            if key in processor
        }
    )
    processor_list_item = dict(processor.get("info", {}))
    processor_list_item.update(
        {key: processor[key] for key in ("availablePhases",) if key in processor}
    )
    tool = tools[tool_id]
    tool_info = dict(tool.get("info", {}))
    tool_info.update(
        {key: tool[key] for key in ("displayName", "capabilities") if key in tool}
    )
    checks: list[tuple[str, int, Any | None]] = [
        ("/api/processor-providers", 200, {"providers": [processor_list_item]}),
        (
            f"/api/processor-providers/{enc(processor_id, safe='')}",
            200,
            processor_detail,
        ),
        ("/api/tool-providers", 200, {"providers": [tool_info]}),
    ]

    tool_prefix = f"/api/tool-providers/{enc(tool_id, safe='')}"
    known_slug = tool.get("tools", {}).get("data", [{}])[0].get("id", "echo")
    schema = tool.get("schemas", {}).get(known_slug)
    auth_id = next(iter(tool.get("authStatus", {"sample-auth": {}})))
    connection_id = next(iter(tool.get("usage", {"sample-connection": {}})))
    checks.extend(
        [
            (f"{tool_prefix}/toolkits", 200, tool.get("toolkits")),
            (f"{tool_prefix}/tools", 200, tool.get("tools")),
            (f"{tool_prefix}/tools/{enc(known_slug, safe='')}/schema", 200, schema),
            (
                f"{tool_prefix}/auth-status/{enc(auth_id, safe='')}",
                200,
                {"status": tool.get("authStatus", {}).get(auth_id)},
            ),
            (
                f"{tool_prefix}/connections/{enc(connection_id, safe='')}/usage",
                200,
                tool.get("usage", {}).get(connection_id),
            ),
            (
                f"{tool_prefix}/connections?toolkit=sample",
                200,
                tool.get("connections", {}).get("sample"),
            ),
            (
                f"{tool_prefix}/connection-fields?toolkit=sample",
                200,
                tool.get("connection-fields"),
            ),
            (f"{tool_prefix}/health", 200, tool.get("health")),
        ]
    )

    unknown_prefix = f"/api/tool-providers/{UNKNOWN_ID}"
    checks.extend(
        [
            (f"/api/processor-providers/{UNKNOWN_ID}", 404, None),
            (f"{unknown_prefix}/toolkits", 404, None),
            (f"{unknown_prefix}/tools", 404, None),
            (f"{unknown_prefix}/tools/unknown/schema", 404, None),
            (f"{unknown_prefix}/auth-status/unknown", 404, None),
            (f"{unknown_prefix}/connections/unknown/usage", 404, None),
            (f"{unknown_prefix}/health", 404, None),
        ]
    )

    failures = 0
    successes = 0
    for path, expected_status, expected_body in checks:
        try:
            actual_status, actual_body = get_json(base, path, args.timeout)
        except RuntimeError as error:
            print(f"FAIL {error}")
            failures += 1
            continue
        if actual_status != expected_status:
            print(f"FAIL {path}: expected HTTP {expected_status}, got {actual_status}")
            failures += 1
        elif expected_body is not None and actual_body != expected_body:
            print(f"FAIL {path}: response did not match configured registry entry")
            failures += 1
        else:
            successes += 1
    print(
        f"Provider registry smoke: {successes}/{len(checks)} passed; {failures} failed"
    )
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
