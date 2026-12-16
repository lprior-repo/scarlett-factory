#!/usr/bin/env python3
"""Exercise Scarlett on loopback. Use --mutate only with a disposable database."""

import argparse
import json
import os
import sys
import urllib.error
import urllib.request
from uuid import uuid4


class NativeAPI:
    def __init__(self, port):
        self.base = f"http://127.0.0.1:{port}"
        self.client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        self.count = 0

    def check(
        self, path, fields=(), *, method="GET", body=None, status=200, headers=None
    ):
        request = urllib.request.Request(
            self.base + path,
            method=method,
            data=None if body is None else json.dumps(body).encode(),
            headers={
                "Accept": "application/json",
                "Content-Type": "application/json",
                **(headers or {}),
            },
        )
        try:
            response = self.client.open(request, timeout=35)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            if response.status != status:
                raise ValueError(
                    f"{method} {path} expected {status}, got {response.status}"
                )
            if status == 204:
                value = None
            else:
                if response.headers.get_content_type() != "application/json":
                    raise ValueError(f"{method} {path} did not return JSON")
                value = json.load(response)
                for field in fields:
                    if not isinstance(value, dict) or field not in value:
                        raise ValueError(f"{path} missing {field}")
        print(f"PASS {method} {path} [{status}]")
        self.count += 1
        return value

    def reads(self):
        if self.check("/health").get("success") is not True:
            raise ValueError("health failed")
        if self.check("/ready").get("status") != "ready":
            raise ValueError("service is not ready")
        for path, field in [
            ("/web/config/features", "knowledge"),
            ("/web/config/default-model", "modelId"),
            ("/web/config/providers", "providers"),
            ("/web/config/custom-providers", "providers"),
            ("/web/factory/projects", "projects"),
            ("/web/factory/skills", "skills"),
            ("/web/linear/status", "enabled"),
            ("/web/jira/status", "enabled"),
            ("/api/openapi.json", "paths"),
            ("/api/agents", "code-agent"),
            ("/api/agent-controller", "agentControllers"),
            ("/api/tools", "list-available-agents"),
            ("/api/workflows", "code-agent-input-processor"),
            ("/api/datasets", "datasets"),
            ("/api/schedules", "schedules"),
            ("/api/stored/agents", "agents"),
            ("/api/vectors", "vectors"),
            ("/api/workspaces", "workspaces"),
        ]:
            self.check(path, [field])
        if not isinstance(self.check("/web/config/models").get("models"), list):
            raise TypeError("invalid model catalog")
        self.check("/web/config/om", ["config"])
        self.check("/api/mcp/builtin", ["enabled"])
        self.check(
            "/api/agents/code-agent/browser/session",
            ["hasSession", "screencastAvailable"],
        )
        self.check("/api/agents/code-agent/suspended-runs", ["runs", "total"])
        self.check(
            "/api/agents/code-agent/threads/unknown/objective", ["error"], status=404
        )
        self.check("/api/memory/status", ["issues"], status=400)
        self.check("/web/verification", ["enabled", "running", "certificate", "error"])
        self.check(
            "/web/verification",
            ["error"],
            status=401,
            headers={"Origin": "https://example.org"},
        )

    def review(self):
        result = self.check("/web/verification/review", method="POST", body={})
        cert = result.get("certificate")
        if not cert or not cert["approved"] or len(cert["verdicts"]) != 9:
            raise ValueError(
                "verification did not return approval from a complete panel"
            )
        if self.check("/web/verification")["certificate"] != cert:
            raise ValueError("latest certificate was not retained")

    def lifecycle(self):
        name = f"Smoke {uuid4()}"
        projects = "/web/factory/projects"
        self.check(projects, ["error"], method="POST", body={"name": ""}, status=400)
        project = self.check(
            projects, ["project"], method="POST", body={"name": name}, status=201
        )
        root = projects + "/" + project["project"]["id"]
        try:
            self.check(root, method="PATCH", body={"name": name + " updated"})
            if self.check(root)["project"]["name"] != name + " updated":
                raise ValueError("project name was not persisted")
            for suffix, field in [
                ("boards", "boards"),
                ("boards/work", "board"),
                ("sessions", "sessions"),
                ("environment", "environment"),
                ("attention", "items"),
                ("audit", "events"),
                ("run-queue", "slots"),
                ("decisions", "decisions"),
                ("work-items/filter-options", "labels"),
            ]:
                self.check(root + "/" + suffix, [field])
            items = root + "/work-items"
            card = self.check(
                items, method="POST", body={"board": "work", "title": name}
            )["workItem"]
            path = "/web/factory/work-items/" + card["id"]
            self.check(path, method="PATCH", body={"title": name + " edited"})
            rows = self.check(items)["workItems"]
            if not any(
                row["id"] == card["id"] and row["title"] == name + " edited"
                for row in rows
            ):
                raise ValueError("card edit missing from board")
            self.check(path, method="DELETE")
            if self.check(items)["workItems"]:
                raise ValueError("deleted card still present")
        finally:
            self.check(root, method="DELETE", status=204)
        self.check(root, ["error"], status=404)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=4112)
    parser.add_argument(
        "--mutate",
        action="store_true",
        help="exercise temporary project and card writes",
    )
    parser.add_argument(
        "--review", action="store_true", help="require the local verification board"
    )
    args = parser.parse_args()
    if args.mutate and os.environ.get("SCARLETT_DISPOSABLE_DB") != "1":
        parser.error("set SCARLETT_DISPOSABLE_DB=1 only for a disposable DB")
    client = NativeAPI(args.port)
    client.reads()
    if args.review:
        client.review()
    if args.mutate:
        client.lifecycle()
    print(f"{client.count} HTTP checks passed")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, TypeError, KeyError) as exc:
        sys.exit(f"FAIL {exc}")
