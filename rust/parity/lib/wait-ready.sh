#!/usr/bin/env bash
# Shared readiness wait for replay servers and fixtures.
# Polls URL until curl succeeds, within an absolute budget (WAIT_READY_TIMEOUT_S, default 120 s,
# matching the recorder's --ready-timeout 120). Each probe is capped at the time left in the budget,
# so a hung endpoint cannot extend the wait.
# Returns 1 early if PID is gone or a zombie, and 1 on timeout.
# Time comes from /proc/uptime (boot-based, not stepped by wall-clock changes), not EPOCHREALTIME.
# Liveness comes from /proc: kill -0 reports success for PIDs bash has already reaped.
# usage: wait_ready URL PID [curl args...]

# Monotonic time in hundredths of a second since boot.
mono_cs() {
    local up
    read -r up _ </proc/uptime
    up=${up/./}
    echo $((10#$up))
}

wait_ready() {
    local url=$1 pid=$2 deadline now remaining_cs probe_s proc_stat
    shift 2
    [[ $pid =~ ^[0-9]+$ ]] || return 1
    deadline=$(($(mono_cs) + ${WAIT_READY_TIMEOUT_S:-120} * 100))
    while :; do
        now=$(mono_cs)
        remaining_cs=$((deadline - now))
        ((remaining_cs >= 100)) || return 1
        probe_s=$((remaining_cs / 100))
        if ((probe_s > 2)); then probe_s=2; fi
        if curl -fsS --max-time "$probe_s" "$@" "$url" >/dev/null 2>&1; then return 0; fi
        { proc_stat=$(cat -- "/proc/$pid/stat"); } 2>/dev/null || return 1
        proc_stat=${proc_stat##*) }
        [[ ${proc_stat%% *} != Z ]] || return 1
        sleep 0.2
    done
}
