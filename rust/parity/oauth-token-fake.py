"""Fake Anthropic token endpoint for the OAuth complete replay.

Serves plain HTTP for the native candidate and TLS (with the replay's throwaway CA) for the
original, which reaches it through a `/etc/hosts` overlay and a port redirect. Every token request
is appended to the upstream log so both sides can be compared by request body.
"""
import json
import ssl
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def handler(log_path):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_POST(self):
            body = self.rfile.read(int(self.headers.get("content-length", "0"))).decode()
            with open(log_path, "a") as log:
                log.write(json.dumps({"path": self.path, "body": body}) + "\n")
            code = json.loads(body).get("code", "")
            if self.path != "/v1/oauth/token":
                status, out = 404, {"error": "not_found"}
            elif code.startswith("bad-code"):
                status, out = 400, {"error": "invalid_grant"}
            else:
                status, out = 200, {
                    "token_type": "bearer",
                    "access_token": "fake-access",
                    "refresh_token": "fake-refresh",
                    "expires_in": 3600,
                }
            data = json.dumps(out).encode()
            self.send_response(status)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    return Handler


def main():
    log_path, tls_port, plain_port, tls_dir = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
    handler_class = handler(log_path)
    plain = ThreadingHTTPServer(("127.0.0.1", plain_port), handler_class)
    threading.Thread(target=plain.serve_forever, daemon=True).start()
    tls = ThreadingHTTPServer(("127.0.0.1", tls_port), handler_class)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(f"{tls_dir}/server.pem", f"{tls_dir}/server.key")
    tls.socket = context.wrap_socket(tls.socket, server_side=True)
    print("ready", flush=True)
    tls.serve_forever()


if __name__ == "__main__":
    main()
