#!/usr/bin/env bash
# Shared readiness wait for replay servers and fixtures.
# Polls URL until curl succeeds, for up to 120 s (600 x 0.2 s), matching the recorder's --ready-timeout 120.
# Returns 1 early if PID is gone or a zombie, and 1 on timeout.
# Liveness comes from /proc: kill -0 reports success for PIDs bash has already reaped.
# usage: wait_ready URL PID [curl args...]
wait_ready() {
    local url=$1 pid=$2 attempt proc_stat
    shift 2
    [[ $pid =~ ^[0-9]+$ ]] || return 1
    for ((attempt = 0; attempt < 600; attempt++)); do
        if curl -fsS --max-time 2 "$@" "$url" >/dev/null 2>&1; then return 0; fi
        { proc_stat=$(cat -- "/proc/$pid/stat"); } 2>/dev/null || return 1
        proc_stat=${proc_stat##*) }
        [[ ${proc_stat%% *} != Z ]] || return 1
        sleep 0.2
    done
    return 1
}
