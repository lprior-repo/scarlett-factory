#!/usr/bin/env bash
# Shared readiness wait for replay servers and fixtures.
# Polls URL until curl succeeds, for up to 120 s (600 x 0.2 s), matching the recorder's --ready-timeout 120.
# Returns 1 early if the process PID exits first, and 1 on timeout.
# usage: wait_ready URL PID [curl args...]
wait_ready() {
    local url=$1 pid=$2 attempt
    shift 2
    for ((attempt = 0; attempt < 600; attempt++)); do
        if curl -fsS --max-time 2 "$@" "$url" >/dev/null 2>&1; then return 0; fi
        kill -0 "$pid" 2>/dev/null || return 1
        sleep 0.2
    done
    return 1
}
