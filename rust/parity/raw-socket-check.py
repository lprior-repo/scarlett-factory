#!/usr/bin/env python3
"""Raw-TCP checks of the HTTP/1 request head gate and the HTTP/2 prior-knowledge preface.

Every case writes bytes to a socket and records what the server sends before it closes.
  raw-socket-check.py --record PORT   record the original's replies into raw-socket-original.json
  raw-socket-check.py PORT            compare a candidate with the recorded original replies
A case the original answers with a client error (or closes without writing) must match byte
for byte. A case the original accepts must not be answered with a client error by the candidate.
"""
import json
import pathlib
import socket
import sys
import time

HERE = pathlib.Path(__file__).parent
RECORDED = HERE / "raw-socket-original.json"
H2_PREFACE_ORIGINAL = (HERE / "h2-preface-original-response.bin").read_bytes()
H2_PREFACE = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
EMPTY_SETTINGS = b"\x00\x00\x00\x04\x00\x00\x00\x00\x00"


def head_of_len(total: int) -> bytes:
    """A GET whose head, terminator included, is exactly `total` bytes."""
    pre = b"GET / HTTP/1.1\r\nHost: a\r\nX: "
    post = b"\r\n\r\n"
    return pre + b"a" * (total - len(pre) - len(post)) + post


# (name, payload, seconds to wait for the server, shut down the write side after sending)
CASES = [
    ("h2-preface", H2_PREFACE, 5, False),
    ("h2-preface-settings", H2_PREFACE + EMPTY_SETTINGS, 5, False),
    ("idle-silent", b"", 75, False),
    ("partial-head-408", b"GET / HTTP/1.1\r\nHost: a\r\n", 75, False),
    ("header-limit-ok", head_of_len(16408), 5, False),
    ("header-limit-431", head_of_len(16409), 5, False),
    ("method_unknown", b"FOO / HTTP/1.1\r\nHost: a\r\n\r\n", 5, False),
    ("method_lower", b"get / HTTP/1.1\r\nHost: a\r\n\r\n", 5, False),
    ("version_2", b"GET / HTTP/2.0\r\nHost: a\r\n\r\n", 5, False),
    ("version_1_2", b"GET / HTTP/1.2\r\nHost: a\r\n\r\n", 5, False),
    ("version_missing", b"GET /\r\nHost: a\r\n\r\n", 5, False),
    ("url_space", b"GET /a b HTTP/1.1\r\nHost: a\r\n\r\n", 5, False),
    ("url_ctl", b"GET /a\x01 HTTP/1.1\r\nHost: a\r\n\r\n", 5, False),
    ("url_nonascii", b"GET /\xc3\xa9 HTTP/1.1\r\nHost: a\r\n\r\n", 5, False),
    ("hname_space", b"GET / HTTP/1.1\r\nFoo Bar: x\r\nHost: a\r\n\r\n", 5, False),
    ("hname_nocolon", b"GET / HTTP/1.1\r\nFoo\r\nHost: a\r\n\r\n", 5, False),
    ("hname_empty", b"GET / HTTP/1.1\r\n: x\r\nHost: a\r\n\r\n", 5, False),
    ("hvalue_ctl", b"GET / HTTP/1.1\r\nX: a\x01b\r\nHost: a\r\n\r\n", 5, False),
    ("hvalue_tab", b"GET / HTTP/1.1\r\nX: a\tb\r\nHost: a\r\n\r\n", 5, False),
    ("hvalue_obstext", b"GET / HTTP/1.1\r\nX: a\xe9b\r\nHost: a\r\n\r\n", 5, False),
    ("lone_lf_header", b"GET / HTTP/1.1\nHost: a\r\n\r\n", 5, False),
    ("lone_lf_value", b"GET / HTTP/1.1\r\nX: a\nHost: a\r\n\r\n", 5, False),
    ("bare_cr_value", b"GET / HTTP/1.1\r\nX: a\rb\r\nHost: a\r\n\r\n", 5, False),
    ("obs_fold", b"GET / HTTP/1.1\r\nX: a\r\n b\r\nHost: a\r\n\r\n", 5, False),
    ("cl_te", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n", 5, False),
    ("cl_two_diff", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nab", 5, False),
    ("cl_two_same", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\nab", 5, False),
    ("cl_nondigit", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: abc\r\n\r\n", 5, False),
    ("cl_plus", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: +2\r\n\r\nab", 5, False),
    ("te_gzip", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip\r\n\r\n", 5, False),
    ("te_chunked_gzip", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n", 5, False),
    ("leading_crlf", b"\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n", 5, False),
    ("chunk_ok", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0\r\n\r\n", 5, False),
    ("chunk_bad_size", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\nZZ\r\nab\r\n0\r\n\r\n", 5, False),
    ("chunk_no_crlf", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nabXX0\r\n\r\n", 5, False),
    ("chunk_mid_bad", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\nZ\r\ncd\r\n0\r\n\r\n", 5, False),
    ("chunk_bad_trailer", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nbad trailer\r\n\r\n", 5, False),
    ("chunk_truncated_half_close", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab", 5, True),
    ("body_short_half_close", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\n\r\nab", 5, True),
]


def exchange(port: int, payload: bytes, wait: float, half_close: bool) -> bytes:
    data = b""
    with socket.create_connection(("127.0.0.1", port), timeout=wait) as sock:
        if payload:
            sock.sendall(payload)
        if half_close:
            sock.shutdown(socket.SHUT_WR)
        try:
            while chunk := sock.recv(65536):
                data += chunk
                # Keep-alive servers hold the socket open after answering; stop once they go quiet.
                sock.settimeout(1.5)
        except socket.timeout:
            pass
    return data


def is_client_error(response: bytes) -> bool:
    return (
        response.startswith(b"HTTP/1.1 4")
        and response.endswith(b"\r\nConnection: close\r\n\r\n")
        and len(response) < 200
    )


def record(port: int) -> int:
    recorded = {}
    for name, payload, wait, half_close in CASES:
        recorded[name] = exchange(port, payload, wait, half_close).hex()
        print(f"{name:28} {bytes.fromhex(recorded[name])[:80]!r}")
    if bytes.fromhex(recorded["h2-preface"]) != H2_PREFACE_ORIGINAL:
        print("original h2-preface reply differs from h2-preface-original-response.bin", file=sys.stderr)
        return 1
    RECORDED.write_text(json.dumps(recorded, indent=1, sort_keys=True) + "\n")
    return 0


def check(port: int) -> int:
    expected = json.loads(RECORDED.read_text())
    failures = []
    for name, payload, wait, half_close in CASES:
        original = bytes.fromhex(expected[name])
        got = exchange(port, payload, wait, half_close)
        if original == b"" or is_client_error(original):
            ok = got == original
            detail = f"want {original!r}"
        else:
            ok = not is_client_error(got)
            detail = "candidate rejected what the original accepts"
        status = "ok  " if ok else "FAIL"
        print(f"{status} {name:28} got {got[:80]!r}")
        if not ok:
            failures.append(f"{name}: got {got!r}, {detail}")
    for failure in failures:
        print(failure, file=sys.stderr)
    return 1 if failures else 0


def main() -> int:
    if len(sys.argv) == 3 and sys.argv[1] == "--record":
        return record(int(sys.argv[2]))
    if len(sys.argv) == 2:
        return check(int(sys.argv[1]))
    print("usage: raw-socket-check.py [--record] PORT", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
