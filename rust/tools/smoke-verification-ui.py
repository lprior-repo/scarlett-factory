#!/usr/bin/env python3
"""Headless verification UI smoke; mutations are restricted to an opted-in disposable DB."""

import json
import os
import sys
import time
import urllib.request
from urllib.parse import urlparse

from playwright.sync_api import Error as PlaywrightError
from playwright.sync_api import sync_playwright

UI_BASE = os.getenv("SCARLETT_UI_BASE_URL", "http://127.0.0.1:3000/dioxus").rstrip("/")
API_BASE = os.getenv("SCARLETT_API_BASE_URL", "http://127.0.0.1:4112").rstrip("/")
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def loopback(url):
    parsed = urlparse(url)
    return parsed.scheme in ("http", "https") and parsed.hostname in (
        "127.0.0.1",
        "localhost",
        "::1",
    )


def api(method, path, body=None):
    req = urllib.request.Request(
        API_BASE + path,
        data=None if body is None else json.dumps(body).encode(),
        method=method,
        headers={"Content-Type": "application/json"} if body is not None else {},
    )
    with OPENER.open(req, timeout=30) as resp:
        raw = resp.read().decode()
        return json.loads(raw) if raw else None


def main():
    if os.getenv("SCARLETT_DISPOSABLE_DB") != "1":
        print(
            "Refusing mutations: set SCARLETT_DISPOSABLE_DB=1 only for a dedicated disposable database.",
            file=sys.stderr,
        )
        return 2
    if not loopback(UI_BASE) or not loopback(API_BASE):
        print(
            "Refusing non-loopback URL; UI and API must use localhost/127.0.0.1.",
            file=sys.stderr,
        )
        return 2
    project_id = None
    name = f"UI verification smoke {int(time.time())}-{os.urandom(3).hex()}"
    failures = []
    console_errors = []
    network_errors = []
    try:
        project = api("POST", "/web/factory/projects", {"name": name})["project"]
        project_id = project["id"]
        with sync_playwright() as p:
            browser = p.chromium.launch(
                headless=True,
                executable_path="/usr/bin/chromium",
                args=["--no-sandbox"],
            )
            page = browser.new_page()
            page.on(
                "console",
                lambda msg: (
                    console_errors.append(f"{msg.text} @ {msg.location}")
                    if msg.type == "error"
                    else None
                ),
            )
            page.on("pageerror", lambda error: console_errors.append(str(error)))
            page.on(
                "requestfailed",
                lambda req: network_errors.append(
                    f"{req.method} {req.url}: {req.failure}"
                ),
            )
            page.on(
                "response",
                lambda resp: (
                    network_errors.append(
                        f"HTTP {resp.status} {resp.request.method} {resp.url}"
                    )
                    if resp.status >= 400
                    else None
                ),
            )
            try:
                page.goto(
                    UI_BASE + f"/factories/{project_id}/settings/verification",
                    wait_until="domcontentloaded",
                    timeout=30000,
                )
                page.get_by_role("heading", name="Factory verification").wait_for(
                    timeout=30000
                )
                page.get_by_text("Verified Factory workspace", exact=False).wait_for()
                with page.expect_response(
                    lambda response: (
                        response.request.method == "POST"
                        and response.url.endswith("/web/verification/review")
                    ),
                    timeout=240000,
                ) as review_response:
                    page.get_by_role("button", name="Run verification review").click(
                        timeout=30000
                    )
                response = review_response.value
                if response.status != 200:
                    raise AssertionError(
                        f"review POST returned HTTP {response.status}: {response.text()}"
                    )
                result = response.json()
                certificate = result.get("certificate")
                assert result.get("enabled") is True, (
                    f"review disabled in response: {result!r}"
                )
                assert result.get("running") is False, (
                    f"review still running in response: {result!r}"
                )
                assert isinstance(certificate, dict), (
                    f"review response has no certificate: {result!r}"
                )
                assert certificate.get("approved") is True, (
                    f"review certificate not approved: {certificate!r}"
                )
                assert (
                    certificate.get("reviewers_approved") == 9
                    and certificate.get("reviewers_total") == 9
                ), f"expected 9/9 reviewers: {certificate!r}"
                page.get_by_text("9 of 9 reviewers approved", exact=False).wait_for(
                    timeout=240000
                )
                page.get_by_text("Workspace digest:", exact=False).wait_for()
                assert page.get_by_role("heading", name="Approved").count() == 1, (
                    "certificate did not show Approved"
                )
                print(
                    "PASS verification review returned approved certificate (9/9 reviewers)"
                )
            except (
                PlaywrightError,
                AssertionError,
                ValueError,
                TypeError,
                KeyError,
            ) as exc:
                failures.append(f"UI flow: {exc}")
            finally:
                browser.close()
    except (PlaywrightError, OSError, ValueError, KeyError, TypeError) as exc:
        failures.append(f"Project setup failed: {exc}")
    finally:
        if project_id:
            try:
                api("DELETE", f"/web/factory/projects/{project_id}")
                print(f"PASS cleanup deleted smoke project {project_id}")
            except (OSError, ValueError) as exc:
                failures.append(f"Cleanup failed for owned project {project_id}: {exc}")
    if console_errors:
        failures.append("Browser console errors: " + repr(console_errors))
    if network_errors:
        failures.append("Browser HTTP/network errors: " + repr(network_errors))
    if failures:
        for failure in failures:
            print("FAIL " + failure, file=sys.stderr)
        return 1
    print("PASS no browser console or HTTP/network errors")
    return 0


if __name__ == "__main__":
    sys.exit(main())
