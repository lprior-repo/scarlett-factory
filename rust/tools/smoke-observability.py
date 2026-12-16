#!/usr/bin/env python3
"""Seed and exercise PG-backed observability read routes on a disposable local DB.

Set SCARLETT_DISPOSABLE_DB=1 only against a disposable database. The script
uses randomized, namespaced IDs and deletes only rows bearing those IDs.
"""

import json
import os
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request
from urllib.parse import urlencode
from uuid import uuid4

BASE = os.environ.get("SCARLETT_BASE_URL", "http://127.0.0.1:4112").rstrip("/")
PREFIX = "codex-observability-smoke-" + uuid4().hex
TRACE = PREFIX + "-trace"
SPAN = PREFIX + "-span"
FOREIGN_ID = PREFIX + "-foreign-metric"
IDS = {kind: PREFIX + "-" + kind for kind in ("metric", "log", "score", "feedback")}

if os.environ.get("SCARLETT_DISPOSABLE_DB") != "1":
    sys.exit("refusing to seed data: set SCARLETT_DISPOSABLE_DB=1 for a disposable DB")


def psql(sql):
    proc = subprocess.run(
        [
            "docker",
            "exec",
            "-i",
            os.environ.get("SCARLETT_PG_CONTAINER", "scarlett-factory-pg"),
            "psql",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            os.environ.get("SCARLETT_PG_USER", "factory"),
            "-d",
            os.environ.get("SCARLETT_PG_DATABASE", "factory"),
            "-q",
        ],
        input=sql,
        text=True,
        capture_output=True,
        check=False,
    )
    if proc.returncode:
        raise RuntimeError(f"psql failed: {proc.stderr.strip()}")
    return proc


def cleanup():
    psql(f"""DELETE FROM scarlett_observability_events WHERE id IN ({",".join(repr(v) for v in [*IDS.values(), FOREIGN_ID])});
DELETE FROM mastra_ai_spans WHERE \"traceId\" = '{TRACE}' AND \"spanId\" = '{SPAN}' AND \"organizationId\" = 'local' AND \"userId\" = 'local';
DELETE FROM mastra_ai_spans WHERE \"traceId\" = '{TRACE}-foreign' AND \"spanId\" = '{SPAN}-foreign' AND \"organizationId\" = 'other-org' AND \"userId\" = 'other-user';
""")


def request(path):
    req = urllib.request.Request(BASE + path, headers={"Accept": "application/json"})
    try:
        response = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
            req, timeout=20
        )
    except urllib.error.HTTPError as exc:
        response = exc
    with response:
        raw = response.read()
        if response.status != 200:
            raise RuntimeError(
                f"GET {path}: expected 200, got {response.status}: {raw[:500]!r}"
            )
        if response.headers.get_content_type() != "application/json":
            raise RuntimeError(
                f"GET {path}: expected JSON, got {response.headers.get_content_type()}"
            )
        value = json.loads(raw)
    print(f"PASS GET {path} [200]")
    return value


def request_status(path, expected):
    req = urllib.request.Request(BASE + path, headers={"Accept": "application/json"})
    try:
        response = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
            req, timeout=20
        )
    except urllib.error.HTTPError as exc:
        response = exc
    with response:
        raw = response.read()
        if response.status != expected:
            raise RuntimeError(
                f"GET {path}: expected {expected}, got {response.status}: {raw[:500]!r}"
            )
        value = json.loads(raw)
    print(f"PASS GET {path} [{expected}]")
    return value


def range_url(path, key, value):
    return (
        path
        + "?"
        + urlencode({"traceId": TRACE, key: json.dumps(value, separators=(",", ":"))})
    )


def contains(value, needle):
    if isinstance(value, str):
        return needle in value
    if isinstance(value, dict):
        return any(contains(k, needle) or contains(v, needle) for k, v in value.items())
    if isinstance(value, list):
        return any(contains(v, needle) for v in value)
    return False


def main():
    parsed = urllib.parse.urlsplit(BASE)
    if (
        parsed.scheme != "http"
        or parsed.hostname not in ("127.0.0.1", "localhost")
        or not parsed.port
        or parsed.username
        or parsed.path
        or parsed.query
        or parsed.fragment
    ):
        sys.exit("SCARLETT_BASE_URL must be a local loopback HTTP URL")
    rows = []
    for kind, event_id in IDS.items():
        payload = {
            "id": event_id,
            "organizationId": "local",
            "userId": "local",
            "runId": PREFIX + "-run",
            "entityType": "agent",
            "entityId": PREFIX + "-entity",
            "entityName": PREFIX + "-entity-name",
            "serviceName": PREFIX + "-service",
            "environment": PREFIX + "-environment",
            "tags": [PREFIX + "-tag"],
            "metadata": {"smoke": PREFIX},
            kind + "Id": event_id,
            "traceId": TRACE,
            "spanId": SPAN,
            "timestamp": "2026-01-01T00:00:00Z",
        }
        if kind == "metric":
            payload.update(
                {
                    "name": PREFIX + "-metric",
                    "value": 42,
                    "unit": "count",
                    "metricType": "counter",
                    "labels": {"smoke": PREFIX},
                }
            )
        elif kind == "log":
            payload.update(
                {
                    "level": "info",
                    "message": PREFIX + "-message",
                    "data": {"smoke": PREFIX},
                }
            )
        elif kind == "score":
            payload.update(
                {
                    "scorerId": PREFIX + "-scorer",
                    "score": 0.875,
                    "source": "LIVE",
                    "input": {"smoke": PREFIX},
                    "output": {"smoke": PREFIX},
                }
            )
        else:
            payload.update(
                {
                    "feedbackType": "thumbs_up",
                    "feedback": {"value": "positive"},
                    "comment": PREFIX + "-comment",
                    "value": "positive",
                    "reviewStatus": "needs-review",
                }
            )
        rows.append(
            f"('{kind}', '{event_id}', '{json.dumps(payload, separators=(',', ':'))}'::jsonb, '2026-01-01T00:00:00Z')"
        )
    foreign_payload = {
        "id": FOREIGN_ID,
        "organizationId": "other-org",
        "userId": "other-user",
        "name": PREFIX + "-foreign",
        "value": 99,
        "metricType": "counter",
        "timestamp": "2026-01-01T00:00:00Z",
    }
    rows.append(
        f"('metric', '{FOREIGN_ID}', '{json.dumps(foreign_payload, separators=(',', ':'))}'::jsonb, '2026-01-01T00:00:00Z')"
    )
    values = ",\n".join(rows)
    sql = f"""INSERT INTO scarlett_observability_events(kind,id,payload,\"timestamp\") VALUES
{values} ON CONFLICT(kind,id) DO UPDATE SET payload=EXCLUDED.payload, \"timestamp\"=EXCLUDED.\"timestamp\";
INSERT INTO mastra_ai_spans("traceId","spanId",name,"spanType","isEvent","startedAt","organizationId","userId","entityType","entityId","entityName","serviceName",environment,tags,"createdAt",attributes,input,output)
VALUES ('{TRACE}','{SPAN}','{PREFIX}-span-name','agent_run',false,'2026-01-01T00:00:00','local','local','agent','{PREFIX}-entity','{PREFIX}-entity-name','{PREFIX}-service','{PREFIX}-environment','["{PREFIX}-tag"]'::jsonb,'2026-01-01T00:00:00','{{"smoke":"{PREFIX}"}}','{{"input":"{PREFIX}"}}','{{"output":"{PREFIX}"}}'),
('{TRACE}-foreign','{SPAN}-foreign','{PREFIX}-foreign-span','agent_run',false,'2026-01-01T00:00:00','other-org','other-user','agent','{PREFIX}-foreign-entity','{PREFIX}-foreign-entity-name','{PREFIX}-foreign-service','{PREFIX}-foreign-environment','["{PREFIX}-foreign-tag"]'::jsonb,'2026-01-01T00:00:00','{{"smoke":"{PREFIX}-foreign"}}','{{}}','{{}}')
ON CONFLICT(\"traceId\",\"spanId\") DO UPDATE SET name=EXCLUDED.name;"""
    try:
        psql(sql)
        # Seeded trace plus the four event-backed categories, their detail reads,
        # and discovery reads. Discovery response shapes vary by route but must
        # surface the seeded unique dimensions.
        reads = [
            (
                "/api/observability/traces?entityType=agent&entityId="
                + PREFIX
                + "-entity",
                PREFIX,
            ),
            (
                "/api/observability/traces/light?entityType=agent&entityId="
                + PREFIX
                + "-entity",
                PREFIX,
            ),
            ("/api/observability/branches?traceId=" + TRACE, PREFIX),
            ("/api/observability/traces/" + TRACE + "/branches/" + SPAN, PREFIX),
            ("/api/observability/traces/" + TRACE, PREFIX),
            ("/api/observability/traces/" + TRACE + "/light", PREFIX),
            ("/api/observability/traces/" + TRACE + "/spans/" + SPAN, PREFIX),
            ("/api/observability/traces/" + TRACE + "/trajectory", "steps"),
        ]
        plural = {
            "metric": "metrics",
            "log": "logs",
            "score": "scores",
            "feedback": "feedback",
        }
        for kind, event_id in IDS.items():
            collection = plural[kind]
            if kind in ("metric", "log"):
                reads.append(
                    (f"/api/observability/{collection}?traceId={TRACE}", event_id)
                )
            else:
                reads += [
                    (f"/api/observability/{collection}?traceId={TRACE}", event_id),
                    (f"/api/observability/{collection}/{event_id}", event_id),
                ]
        for path, query, marker in [
            ("metric-names", "", PREFIX + "-metric"),
            ("metric-label-keys", "?metricName=" + PREFIX + "-metric", "smoke"),
            (
                "metric-label-values",
                "?metricName=" + PREFIX + "-metric&labelKey=smoke",
                PREFIX,
            ),
            ("entity-types", "", "agent"),
            ("entity-names", "?entityType=agent", PREFIX + "-entity-name"),
            ("service-names", "", PREFIX + "-service"),
            ("environments", "", PREFIX + "-environment"),
            ("tags", "", PREFIX + "-tag"),
        ]:
            reads.append(("/api/observability/discovery/" + path + query, marker))
        for path, marker in reads:
            result = request(path)
            if not contains(result, marker):
                raise RuntimeError(
                    f"GET {path}: response did not include seeded marker {marker!r}"
                )
        trajectory = request("/api/observability/traces/" + TRACE + "/trajectory")
        if trajectory.get("steps") != [] or "rawOutput" in trajectory:
            raise RuntimeError(
                "a lone agent run must yield an empty trajectory without raw output"
            )
        # Complex date filters are JSON query parameters in the pinned server.
        # Seeded spans/events are at 2026-01-01, so a future interval excludes them.
        future = {"start": "2099-01-01T00:00:00Z", "end": "2099-01-02T00:00:00Z"}
        future_exclusive = {
            "start": "2026-01-01T00:00:00Z",
            "startExclusive": True,
            "end": "2099-01-02T00:00:00Z",
        }
        for field in ("startedAt", "endedAt", "dateRange"):
            for bounds in (future, future_exclusive):
                filtered = request(
                    range_url("/api/observability/traces", field, bounds)
                )
                if filtered.get("spans"):
                    raise RuntimeError(
                        f"trace {field} range returned seeded/current rows: {filtered.get('spans')[:1]!r}"
                    )
            invalid = request_status(
                range_url("/api/observability/traces", field, {"start": "not-a-date"}),
                400,
            )
            if not invalid.get("issues"):
                raise RuntimeError(
                    f"invalid trace {field} range did not include validation issues"
                )
        for path in ("scores", "feedback", "metrics"):
            data = request(range_url("/api/observability/" + path, "timestamp", future))
            if data[path] or data["pagination"]["total"] != 0:
                raise RuntimeError(f"event {path} did not respect timestamp filter")
            request_status(
                range_url("/api/observability/" + path, "timestamp", {"start": "bad"}),
                400,
            )
        filtered_logs = request(
            range_url("/api/observability/logs", "timestamp", future)
        )
        if filtered_logs.get("logs"):
            raise RuntimeError("logs timestamp range returned seeded/current rows")
        invalid_logs = request_status(
            range_url("/api/observability/logs", "timestamp", {"start": "not-a-date"}),
            400,
        )
        if not invalid_logs.get("issues"):
            raise RuntimeError(
                "invalid logs timestamp range did not include validation issues"
            )
        foreign = request("/api/observability/metrics?name=" + PREFIX + "-foreign")
        if contains(foreign, FOREIGN_ID):
            raise RuntimeError(
                "non-local seeded metric leaked into local observability results"
            )
        print(f"PASS {len(reads)} seeded observability reads + non-local isolation")
    finally:
        cleanup()


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError) as exc:
        print(f"FAIL {exc}", file=sys.stderr)
        sys.exit(1)
