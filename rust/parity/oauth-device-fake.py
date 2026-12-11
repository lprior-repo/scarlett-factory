"""Fake OpenAI Codex device-code upstream for the OAuth poll replay.

Serves plain HTTP for the native candidate and TLS (with the replay's throwaway CA) for the original,
which reaches it through `oauth-device-preload.cjs`. The usercode endpoint hands out device ids in
the order the behaviour list gives them, and the id names the behaviour that every later poll of
that device follows. Every request is appended to the upstream log so both sides compare by body.
"""
import base64
import json
import ssl
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs


def jwt(claims):
    raw = json.dumps(claims, separators=(",", ":")).encode()
    return ".".join(
        [
            base64.urlsafe_b64encode(b'{"alg":"none"}').rstrip(b"=").decode(),
            base64.urlsafe_b64encode(raw).rstrip(b"=").decode(),
            "sig",
        ]
    )


ACCOUNT_CLAIMS = {"https://api.openai.com/auth": {"chatgpt_account_id": "acct-1"}, "email": "user@example.com"}
TOKENS = {
    "good-code": {
        "access_token": jwt(ACCOUNT_CLAIMS),
        "refresh_token": "fake-refresh",
        "id_token": jwt(ACCOUNT_CLAIMS),
        "expires_in": 3600,
    },
    "noaccount-code": {
        "access_token": jwt({"sub": "no-account"}),
        "refresh_token": "fake-refresh",
        "id_token": jwt({"email": "other@example.com"}),
        "expires_in": 3600,
    },
}


def handler(log_path, behaviours):
    pending_behaviours = list(behaviours)
    issued = [0]
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def reply(self, status, out):
            data = b"" if out is None else json.dumps(out).encode()
            self.send_response(status)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.send_header("connection", "close")
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            self.close_connection = True
            raw = self.rfile.read(int(self.headers.get("content-length", "0"))).decode()
            if "json" in self.headers.get("content-type", ""):
                body = json.loads(raw) if raw else None
            else:
                body = {key: values[0] for key, values in parse_qs(raw).items()}
            with open(log_path, "a") as log:
                log.write(json.dumps({"path": self.path, "body": body}, sort_keys=True) + "\n")
            if self.path == "/api/accounts/deviceauth/usercode":
                with lock:
                    behaviour = pending_behaviours.pop(0)
                    issued[0] += 1
                    device_id = f"dev-{behaviour}-{issued[0]}"
                return self.reply(200, {"device_auth_id": device_id, "user_code": "ABCD-1234", "interval": 60})
            if self.path == "/api/accounts/deviceauth/token":
                device_id = json.loads(raw).get("device_auth_id", "")
                behaviour = device_id.split("-")[1] if device_id.count("-") >= 2 else ""
                if behaviour == "drop":
                    # Closing without a status line surfaces as a transport failure on both sides.
                    return None
                if behaviour == "pending":
                    return self.reply(403, {})
                if behaviour == "notfound":
                    return self.reply(404, {})
                if behaviour == "fail":
                    return self.reply(500, {})
                if behaviour == "success":
                    return self.reply(200, {"authorization_code": "good-code", "code_verifier": "verifier-fixed"})
                if behaviour == "exchangebad":
                    return self.reply(200, {"authorization_code": "bad-code", "code_verifier": "verifier-fixed"})
                if behaviour == "missingfields":
                    return self.reply(200, {"authorization_code": "good-code"})
                if behaviour == "noaccount":
                    return self.reply(200, {"authorization_code": "noaccount-code", "code_verifier": "verifier-fixed"})
                return self.reply(404, {"error": "unknown_device"})
            if self.path == "/oauth/token":
                form = {key: values[0] for key, values in parse_qs(raw).items()}
                code = form.get("code", "")
                if code == "bad-code" or code not in TOKENS:
                    return self.reply(400, {"error": "invalid_grant"})
                return self.reply(200, TOKENS[code])
            return self.reply(404, {"error": "not_found"})

    return Handler


def main():
    log_path, tls_port, plain_port, tls_dir = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
    behaviours = sys.argv[5].split(",")
    handler_class = handler(log_path, behaviours)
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
