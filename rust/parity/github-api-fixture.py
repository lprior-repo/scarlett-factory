# GitHub API stand-in for the parity lab: serves the App installation-token and
# collaborator-permission endpoints over TLS on 127.0.0.1:443 inside the lab netns.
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
        if re.fullmatch(r"/app/installations/\d+/access_tokens", self.path):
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
        self.send_json(404, {"message": "Not Found"})

    def log_message(self, fmt, *args):
        sys.stderr.write(f"{time.time():.3f} fixture {self.command} {self.path}\n")


server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(CERT, KEY)
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
