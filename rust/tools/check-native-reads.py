#!/usr/bin/env python3
"""Compare safe local GET route statuses with the checked-in Mastra API census."""

from __future__ import annotations

import argparse
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
CENSUS = REPO_ROOT / "rust" / "parity" / "mastra-api-census.md"
LOOPBACK = "127.0.0.1"
CLIENT = urllib.request.build_opener(urllib.request.ProxyHandler({}))
SKIP_PATH_PARTS = (
    "/stream",
    "/voice/",
    "/speakers",
    "/auth/sso/callback",
    "/skills/popular",
    "/skills-sh/popular",
)
LOCAL_INTEGRATION_STATUSES = {
    "/api/observability/traces": 200,
    "/api/observability/traces/light": 200,
    "/api/observability/branches": 200,
    "/api/observability/logs": 200,
    "/api/observability/metrics": 200,
    "/api/observability/scores": 200,
    "/api/observability/feedback": 200,
    "/api/observability/discovery/metric-names": 200,
    "/api/observability/discovery/entity-types": 200,
    "/api/observability/discovery/entity-names": 200,
    "/api/observability/discovery/service-names": 200,
    "/api/observability/discovery/environments": 200,
    "/api/observability/discovery/tags": 200,
}
LOCAL_MISSING_TRACE_DETAILS = {
    "/api/observability/traces/probe",
    "/api/observability/traces/probe/light",
    "/api/observability/traces/probe/trajectory",
    "/api/observability/traces/probe/spans/probe",
    "/api/observability/traces/probe/branches/probe",
}


def read_routes() -> list[tuple[str, str, int]]:
    routes: list[tuple[str, str, int]] = []
    for line in CENSUS.read_text(encoding="utf-8").splitlines():
        if not line.startswith("| GET |") or "| Read |" not in line:
            continue
        columns = [column.strip() for column in line.strip("|").split("|")]
        if len(columns) < 6:
            continue
        path = columns[1].strip("`")
        try:
            expected = int(columns[5])
        except ValueError:
            continue
        if not path.startswith("/api/") or columns[4] == "Y":
            continue
        if any(part in path for part in SKIP_PATH_PARTS):
            continue
        probe_path = re.sub(r":[^/]+", "probe", path)
        routes.append((path, probe_path, expected))
    return routes


def status_for(url: str, timeout: float) -> int | str:
    request = urllib.request.Request(
        url,
        headers={"Accept": "application/json"},
        method="GET",
    )
    try:
        with CLIENT.open(request, timeout=timeout) as response:
            return response.status
    except urllib.error.HTTPError as error:
        return error.code
    except (urllib.error.URLError, TimeoutError, OSError) as error:
        return f"ERR ({type(error).__name__})"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--port", type=int, default=4112, help="local API port (default: 4112)"
    )
    parser.add_argument(
        "--timeout", type=float, default=4.0, help="per-route timeout in seconds"
    )
    parser.add_argument(
        "--local-integrations",
        action="store_true",
        help="expect observability and provider integrations enabled locally",
    )
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        parser.error("--port must be between 1 and 65535")

    base = f"http://{LOOPBACK}:{args.port}"
    routes = read_routes()
    differences: list[tuple[str, int, int | str]] = []
    groups: dict[str, list[int]] = {"observability": [], "providers": [], "other": []}
    status_counts = {"2xx": 0, "4xx": 0, "5xx": 0, "other": 0}
    for route, probe_path, expected in routes:
        if args.local_integrations:
            if expected >= 500 and route in LOCAL_INTEGRATION_STATUSES:
                expected = LOCAL_INTEGRATION_STATUSES[route]
            elif expected >= 500 and probe_path in LOCAL_MISSING_TRACE_DETAILS:
                expected = 404
            elif (
                route
                in (
                    "/api/observability/scores/:scoreId",
                    "/api/observability/feedback/:feedbackId",
                )
                and expected >= 500
            ):
                expected = 200
            elif expected >= 500 and route.startswith(
                ("/api/tool-providers", "/api/processor-providers")
            ):
                expected = 200 if ":" not in route else 404
        actual = status_for(base + probe_path, args.timeout)
        if isinstance(actual, int):
            bucket = f"{actual // 100}xx"
            status_counts[bucket if bucket in status_counts else "other"] += 1
        else:
            status_counts["other"] += 1
        group = (
            "observability"
            if route.startswith("/api/observability/")
            else "providers"
            if "providers" in route
            else "other"
        )
        groups[group].append(1 if actual == expected else 0)
        if actual != expected:
            differences.append((route, expected, actual))

    print(f"Probed {len(routes)} safe local GET routes on {LOOPBACK}:{args.port}.")
    print(
        f"Status matches: {len(routes) - len(differences)}; differences: {len(differences)}."
    )
    for group, results in groups.items():
        if results:
            print(f"{group}: {sum(results)}/{len(results)} statuses matched.")
    print(
        "Actual statuses: "
        + ", ".join(f"{key}={value}" for key, value in status_counts.items())
    )
    for route, expected, actual in differences:
        print(f"DIFF expected={expected} actual={actual} route={route}")
    return 1 if differences else 0


if __name__ == "__main__":
    sys.exit(main())
