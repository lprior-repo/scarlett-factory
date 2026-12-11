#!/usr/bin/env bash
# Raw-TCP parity for the HTTP/1 request-head gate and the HTTP/2 prior-knowledge preface.
# Compares the candidate with raw-socket-original.json, recorded from the shipped node:http original.
set -euo pipefail

if (($# != 3)); then
    printf 'usage: %s LAB RECORDER CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
candidate=$(realpath -e -- "$3")
test -x "$candidate"

port=${RAW_SOCKET_PORT:-44315}
if curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
    printf "port %s already answers; stop the stray candidate first\n" "$port" >&2
    exit 1
fi
log=$(mktemp)
env PORT="$port" SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_DISPOSABLE_DB=yes \
    DATABASE_URL="${DATABASE_URL:?the raw-socket replay needs the isolated parity DATABASE_URL}" "$candidate" >"$log" 2>&1 &
server_pid=$!
cleanup() {
    kill -TERM "$server_pid" 2>/dev/null || true
    # Graceful shutdown waits on idle connections, so a stray socket can outlive TERM.
    for ((attempt = 0; attempt < 50; attempt++)); do
        kill -0 "$server_pid" 2>/dev/null || break
        sleep 0.1
    done
    kill -KILL "$server_pid" 2>/dev/null || true
    rm -f -- "$log"
}
trap cleanup EXIT

for ((attempt = 0; attempt < 150; attempt++)); do
    if curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
        break
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
        tail -n 60 "$log" >&2 || true
        exit 1
    fi
    sleep .2
done

python3 "$source_dir/raw-socket-check.py" "$port"
