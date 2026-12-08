#!/usr/bin/env bash
# Smoke tests for wait-ready.sh. Each case is bounded; run with: timeout 60 bash wait-ready.test.sh
set -u
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
source "$here/wait-ready.sh"

fail=0
us() { local t=${EPOCHREALTIME/./}; echo $((10#$t)); }
check() { # name want_rc max_s rc t0_us
    local elapsed_s=$(( ($(us) - $5) / 1000000 ))
    if [[ $4 -ne $2 ]] || (( elapsed_s > $3 )); then
        echo "FAIL $1: rc=$4 (want $2) elapsed=${elapsed_s}s (max $3s)"; fail=1
    else
        echo "ok   $1: rc=$4 elapsed=${elapsed_s}s"
    fi
}

port=$((20000 + RANDOM % 20000))

# Listener that accepts TCP and never answers HTTP: the hung-endpoint case.
python3 - "$port" <<'PY' &
import socket, sys, time
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(64)
held = []
while True:
    c, _ = s.accept(); held.append(c)
PY
hung=$!
sleep 0.5

live_sleep() { sleep 300 & echo $!; }

WAIT_READY_TIMEOUT_S=5
p=$(live_sleep)
t0=$(us)
wait_ready "http://127.0.0.1:$port/" "$p"; rc=$?
check "hung endpoint, live pid, 5s budget" 1 7 "$rc" "$t0"
kill "$p" 2>/dev/null; wait "$p" 2>/dev/null

sleep 0.2 & d=$!; wait "$d" 2>/dev/null
t0=$(us)
wait_ready "http://127.0.0.1:1/" "$d"; rc=$?
check "already-dead pid" 1 1 "$rc" "$t0"

t0=$(us)
wait_ready "http://127.0.0.1:1/" ""; rc=$?
check "non-numeric pid" 1 0 "$rc" "$t0"

python3 -m http.server $((port + 1)) --bind 127.0.0.1 >/dev/null 2>&1 & srv=$!
t0=$(us)
wait_ready "http://127.0.0.1:$((port + 1))/" "$srv"; rc=$?
check "loopback ready" 0 5 "$rc" "$t0"
kill "$srv" 2>/dev/null; wait "$srv" 2>/dev/null

kill "$hung" 2>/dev/null; wait "$hung" 2>/dev/null
exit "$fail"
