#!/usr/bin/env python3
"""Smoke-test persisted verification review telemetry on a disposable local DB."""

import json
import os
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def api(base, path, method="GET", body=None):
    req = urllib.request.Request(
        base + path,
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={"Accept": "application/json", "Content-Type": "application/json"},
    )
    try:
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
            req, timeout=40
        ) as res:
            require(res.status == 200, f"{method} {path}: HTTP {res.status}")
            return json.load(res)
    except urllib.error.HTTPError as exc:
        raise SystemExit(
            f"{method} {path}: HTTP {exc.code}: {exc.read().decode(errors='replace')}"
        )


def main():
    require(
        os.environ.get("SCARLETT_DISPOSABLE_DB") == "1",
        "requires SCARLETT_DISPOSABLE_DB=1",
    )
    port = os.environ.get("SCARLETT_PORT", "4112")
    require(port.isdecimal() and 0 < int(port) < 65536, "invalid port")
    base = f"http://127.0.0.1:{port}"
    require(base.startswith("http://127.0.0.1:"), "loopback-only base required")
    before = api(
        base,
        "/api/observability/traces?entityId=verified-factory&name=Verification%20review&perPage=100",
    )
    before_ids = {row.get("traceId") for row in before.get("spans", [])}
    result = api(base, "/web/verification/review", "POST", {})
    cert = result.get("certificate") or result
    require(
        isinstance(cert.get("approved"), bool), "review response lacks approved verdict"
    )
    approved = cert["approved"]
    traces = api(
        base,
        "/api/observability/traces?entityId=verified-factory&name=Verification%20review&perPage=100",
    )
    matches = [
        t
        for t in traces.get("spans", [])
        if t.get("entityId") == "verified-factory"
        and t.get("name") == "Verification review"
        and t.get("traceId") not in before_ids
    ]
    require(matches, "new verification trace not found")
    trace = matches[0]
    trace_id = trace["traceId"]
    span_id = trace.get("spanId")
    require(span_id, "review trace has no spanId")

    def events(kind, params):
        query = urllib.parse.urlencode(params)
        return api(base, f"/api/observability/{kind}?{query}").get(kind, [])

    metric = next(
        (
            e
            for e in events(
                "metrics",
                {
                    "traceId": trace_id,
                    "spanId": span_id,
                    "name": "verification.duration_ms",
                },
            )
            if e.get("name") == "verification.duration_ms"
        ),
        None,
    )
    log = next(
        (
            e
            for e in events("logs", {"traceId": trace_id, "spanId": span_id})
            if e.get("traceId") == trace_id
        ),
        None,
    )
    score = next(
        (
            e
            for e in events(
                "scores",
                {
                    "traceId": trace_id,
                    "spanId": span_id,
                    "scorerId": "verified-factory",
                },
            )
            if e.get("scorerId") == "verified-factory"
        ),
        None,
    )
    require(metric is not None, "verification duration metric missing")
    require(
        isinstance(metric.get("value"), (int, float)) and metric["value"] >= 0,
        "invalid review duration",
    )
    require(log is not None, "verification log missing")
    require(score is not None, "verification score missing")
    require(
        metric.get("traceId") == trace_id and metric.get("spanId") == span_id,
        "metric trace/span mismatch",
    )
    require(
        log.get("traceId") == trace_id and log.get("spanId") == span_id,
        "log trace/span mismatch",
    )
    require(
        score.get("traceId") == trace_id and score.get("spanId") == span_id,
        "score trace/span mismatch",
    )
    require(
        metric.get("labels", {}).get("verdict")
        == ("approved" if approved else "rejected"),
        "metric verdict label mismatch",
    )
    require(score.get("score") == int(approved), "score does not match review verdict")
    started = datetime.fromisoformat(trace["startedAt"])
    ended = datetime.fromisoformat(trace["endedAt"])
    require(
        started.tzinfo is not None and ended.tzinfo is not None,
        "span timestamps must include a timezone",
    )
    span_ms = (ended - started).total_seconds() * 1000
    require(
        abs(span_ms - metric["value"]) <= 1,
        f"metric duration {metric['value']}ms differs from span duration {span_ms}ms",
    )
    score_id = score.get("scoreId") or score.get("id")
    require(score_id, "score has no ID")
    score_detail = api(
        base, f"/api/observability/scores/{urllib.parse.quote(score_id, safe='')}"
    )
    require(
        score_detail.get("score") == score, "score detail does not match list record"
    )
    trace_scores = api(
        base,
        f"/api/observability/traces/{urllib.parse.quote(trace_id, safe='')}/{urllib.parse.quote(span_id, safe='')}/scores",
    )
    score_records = trace_scores.get(
        "scores", trace_scores if isinstance(trace_scores, list) else []
    )
    require(
        any(
            (item.get("scoreId") or item.get("id")) == score_id
            for item in score_records
        ),
        "trace score endpoint does not include matching score ID",
    )
    print(
        json.dumps(
            {
                "approved": approved,
                "traceId": trace_id,
                "spanId": span_id,
                "metric": metric,
                "log": log,
                "score": score,
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
