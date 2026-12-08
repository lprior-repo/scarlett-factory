#!/usr/bin/env python3
"""Sends the HTTP/2 prior-knowledge preface to a server and compares the reply with the bytes the
shipped Node/Mastra original returned. The original is node:http (HTTP/1 only), so it answers the
preface with a bare 400 and closes. Usage: h2-preface-check.py PORT"""
import pathlib
import socket
import sys
import time

PREFACE = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
EMPTY_SETTINGS = b"\x00\x00\x00\x04\x00\x00\x00\x00\x00"
EXPECTED = (pathlib.Path(__file__).parent / "h2-preface-original-response.bin").read_bytes()


def exchange(port: int, payload: bytes) -> bytes:
    data = b""
    with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
        sock.sendall(payload)
        deadline = time.monotonic() + 4
        try:
            while chunk := sock.recv(65536):
                data += chunk
                if time.monotonic() > deadline:
                    break
        except socket.timeout:
            pass
    return data


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: h2-preface-check.py PORT", file=sys.stderr)
        return 2
    port = int(sys.argv[1])
    failures = []
    for label, payload in (("preface", PREFACE), ("preface+settings", PREFACE + EMPTY_SETTINGS)):
        got = exchange(port, payload)
        if got != EXPECTED:
            failures.append(f"{label}: got {got!r}, want {EXPECTED!r}")
    for failure in failures:
        print(failure, file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
