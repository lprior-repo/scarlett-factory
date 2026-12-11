#!/usr/bin/env bash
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
