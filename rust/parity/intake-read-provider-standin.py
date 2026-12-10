import http.server
import json
import re
import ssl
import sys

CERT, KEY, LOG = sys.argv[1], sys.argv[2], sys.argv[3]
ISSUE_SHAPE = {"number": 0, "title": "", "html_url": "", "user": {"login": "octocat"}, "assignees": [{"login": "alice"}], "labels": ["bug", {"name": "needs-triage"}], "comments": 2, "created_at": "2026-02-01T03:04:05Z", "updated_at": "2026-02-02T03:04:05Z", "pull_request": None}
PULL_SHAPE = {"number": 0, "title": "", "html_url": "", "user": {"login": "octocat"}, "assignees": [{"login": "alice"}, {"login": None}], "requested_reviewers": [{"login": "bob"}, {}], "labels": ["bug", {"name": "drafts"}, {"name": None}], "body": "  write tests  ", "state": "open", "draft": False, "merged": None, "merged_at": None, "mergeable": True, "base": {"ref": "main"}, "head": {"ref": "feature"}, "created_at": "2026-02-03T03:04:05Z", "updated_at": "2026-02-04T03:04:05Z"}
REPOSITORIES = {"acme/alpha": ("5001", 3), "acme/beta": ("5002", 0), "octo-org/gamma": ("6001", 32), "acme/forbidden": ("5009", 1), "acme/missing": ("5010", 1)}
GITLAB_PROJECTS = [
    {"id": 9901, "path_with_namespace": "gitlab-local/zeta", "default_branch": "main", "web_url": "http://127.0.0.1:4128/gitlab-local/zeta"},
    {"id": 9902, "path_with_namespace": "gitlab-local/empty", "default_branch": None, "web_url": "http://127.0.0.1:4128/gitlab-local/empty"},
]
GITLAB_ISSUES = {
    "9901": [{"id": 11, "iid": 7, "title": "Zeta broken", "state": "opened", "labels": ["bug", {"name": "urgent", "color": "#c11"}], "assignee": {"name": "  Git Lab  ", "username": "gitlab", "id": 1}, "web_url": "http://127.0.0.1:4128/gitlab-local/zeta/-/issues/7", "created_at": "2026-03-01T00:00:00.000Z", "updated_at": "2026-03-02T00:00:00.000Z"}, {"id": 12, "iid": 8, "title": "Zeta blank name", "state": "opened", "labels": [], "assignee": {"name": "   ", "username": "nameless", "id": 2}, "web_url": "http://127.0.0.1:4128/gitlab-local/zeta/-/issues/8", "created_at": "2026-03-03T00:00:00.000Z", "updated_at": "2026-03-04T00:00:00.000Z"}],
    "9902": [],
}


def shape(template, offset, repository, number):
    issue = dict(template)
    issue["number"] = number
    issue["title"] = f"{repository} #{number}"
    issue["html_url"] = f"https://github.com/{repository}/issues/{number}"
    return issue


def github_issues(repository):
    external_id, count = REPOSITORIES[repository]
    issues = []
    for index in range(count):
        number = index + 1 + (100 if repository == "acme/alpha" and index >= 0 else 0)
        if repository == "acme/alpha" and index in (0, 1):
            issues.append({"number": number, "title": f"{repository} PR-ish {number}", "html_url": f"https://github.com/{repository}/pull/{number}", "pull_request": {"url": f"https://api.github.com/repos/{repository}/pulls/{number}"}})
            continue
        issues.append(shape(ISSUE_SHAPE, index, repository, number))
    return issues


def github_pulls(repository):
    pulls = []
    if repository in ("acme/alpha", "octo-org/gamma"):
        for index in range(2):
            pull = dict(PULL_SHAPE)
            pull["number"] = 900 + index
            pull["title"] = f"{repository} pull {index}"
            pull["html_url"] = f"https://github.com/{repository}/pull/{900 + index}"
            pulls.append(pull)
        draft = dict(PULL_SHAPE)
        draft.update(number=904, title="draft pull", html_url=f"https://github.com/{repository}/pull/904", draft=True)
        pulls.append(draft)
    return pulls


class Base(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        with open(LOG, "a") as log:
            log.write(f"{self.command} {'yes' if (self.headers.get('authorization') or self.headers.get('private-token')) else 'no'} {self.path}\n")

    def send(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.serve()

    def serve(self):
        self.send(404, {"message": "Not Found"})


class Github(Base):
    def serve(self):
        match = re.fullmatch(r"/repos/([^/]+/[^/]+)/(issues|pulls)\?(.*)", self.path)
        if not match:
            return self.send(404, {"message": "Not Found"})
        repository, kind, query = match.group(1), match.group(2), match.group(3)
        if repository not in REPOSITORIES or repository == "acme/missing":
            return self.send(404, {"message": "Not Found", "documentation_url": "https://docs.github.com/rest"})
        if repository == "acme/forbidden":
            return self.send(403, {"message": "Resource not accessible by integration"})
        page = int(re.search(r"(?:^|&)page=(\d+)", query).group(1))
        if kind == "issues":
            items = github_issues(repository)
        else:
            items = github_pulls(repository)
        start = (page - 1) * 30
        self.send(200, items[start:start + 30])


class Gitlab(Base):
    def serve(self):
        if self.path.startswith("/api/v4/projects?"):
            return self.send(200, GITLAB_PROJECTS)
        project = re.fullmatch(r"/api/v4/projects/(\d+)", self.path)
        if project:
            found = [item for item in GITLAB_PROJECTS if str(item["id"]) == project.group(1)]
            return self.send(200, found[0]) if found else self.send(404, {"message": "404 Project Not Found"})
        match = re.fullmatch(r"/api/v4/projects/(\d+)/issues\?(.*)", self.path)
        if match:
            page = int(re.search(r"(?:^|&)page=(\d+)", match.group(2)).group(1))
            return self.send(200, GITLAB_ISSUES.get(match.group(1), [])[ (page - 1) * 30: page * 30])
        return self.send(404, {"message": "404 Project Not Found"})


open(LOG, "a").close()
gitlab = http.server.ThreadingHTTPServer(("127.0.0.1", 4128), Gitlab)
github = http.server.ThreadingHTTPServer(("127.0.0.1", 443), Github)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(CERT, KEY)
github.socket = context.wrap_socket(github.socket, server_side=True)
import threading
threading.Thread(target=gitlab.serve_forever, daemon=True).start()
github.serve_forever()
