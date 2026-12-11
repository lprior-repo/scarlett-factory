# GitHub API stand-in for the parity lab: serves the App installation-token and
# collaborator-permission and issue/pull endpoints over TLS on 127.0.0.1:443 inside the lab netns.
import http.server
import json
import re
import ssl
import time
import sys

CERT, KEY, PORT = sys.argv[1], sys.argv[2], int(sys.argv[3])
MEMBERS = {"octocat": "write", "slowmember": "write"}
# Permission lookups slower than the sender gate's 5s budget.
DELAY = {"slowmember": 6}
# Installation 43 cannot mint a token; the lookup's auth failure path reads that.
UNAUTHORIZED_INSTALLATIONS = {"43"}
USER = {"login": "octocat"}
# Items of octo/repo keyed by (kind, number). issues/7 is a pull request, as GitHub returns it.
ITEMS = {
    ("issues", 3): {
        "title": "Open issue", "html_url": "https://github.com/octo/repo/issues/3",
        "state": "open", "state_reason": None, "assignees": [], "labels": [{"name": "bug"}],
        "user": USER, "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-02T00:00:00Z",
    },
    ("issues", 4): {
        "title": "Closed issue", "html_url": "https://github.com/octo/repo/issues/4",
        "state": "closed", "state_reason": "completed", "assignees": [], "labels": [],
        "user": USER, "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-02T00:00:00Z",
    },
    ("issues", 7): {
        "title": "Pull 7 as issue", "html_url": "https://github.com/octo/repo/pull/7",
        "state": "closed", "state_reason": None, "assignees": [], "labels": [],
        "user": USER, "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-03T00:00:00Z",
        "pull_request": {"url": "https://api.github.com/repos/octo/repo/pulls/7"},
    },
    ("pulls", 7): {
        "title": "Merged pull", "html_url": "https://github.com/octo/repo/pull/7",
        "state": "closed", "draft": False, "merged": True, "merged_at": "2026-01-03T00:00:00Z",
        "assignees": [], "requested_reviewers": [], "labels": [], "user": USER,
        "head": {"name": "feature"}, "base": {"name": "main"}, "created_at": "2026-01-01T00:00:00Z",
    },
    ("pulls", 8): {
        "title": "Draft pull", "html_url": "https://github.com/octo/repo/pull/8",
        "state": "open", "draft": True, "merged": False, "merged_at": None,
        "assignees": [], "requested_reviewers": [], "labels": [], "user": USER,
        "head": {"name": "draft"}, "base": {"name": "main"}, "created_at": "2026-01-01T00:00:00Z",
    },
    ("pulls", 9): {
        "title": "Closed unmerged pull", "html_url": "https://github.com/octo/repo/pull/9",
        "state": "closed", "draft": False, "merged": False, "merged_at": None,
        "assignees": [], "requested_reviewers": [], "labels": [], "user": USER,
        "head": {"name": "dropped"}, "base": {"name": "main"}, "created_at": "2026-01-01T00:00:00Z",
    },
}


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def send_json(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json; charset=utf-8")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        self.rfile.read(length)
        installation = re.fullmatch(r"/app/installations/(\d+)/access_tokens", self.path)
        if installation and installation.group(1) in UNAUTHORIZED_INSTALLATIONS:
            return self.send_json(401, {"message": "Bad credentials"})
        if installation:
            return self.send_json(201, {"token": "ghs_oracle", "expires_at": "2099-01-01T00:00:00Z"})
        self.send_json(404, {"message": "Not Found"})

    def do_GET(self):
        match = re.fullmatch(r"/repos/[^/]+/[^/]+/collaborators/([^/]+)/permission", self.path)
        if match:
            login = match.group(1)
            sys.stderr.write(f"{time.time():.3f} fixture delay start {login}\n")
            time.sleep(DELAY.get(login, 0))
            if login in MEMBERS:
                return self.send_json(200, {"permission": MEMBERS[login], "user": {"login": login}})
        item = re.fullmatch(r"/repos/octo/repo/(issues|pulls)/(\d+)", self.path)
        if item and (item.group(1), int(item.group(2))) in ITEMS:
            return self.send_json(200, ITEMS[(item.group(1), int(item.group(2)))])
        self.send_json(404, {"message": "Not Found"})

    def log_message(self, fmt, *args):
        sys.stderr.write(f"{time.time():.3f} fixture {self.command} {self.path}\n")


server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(CERT, KEY)
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
