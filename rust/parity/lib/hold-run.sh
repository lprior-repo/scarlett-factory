#!/usr/bin/env bash
# Holds a model run open for active-run oracles. Source this file.
#
# The fake provider answers the run's first model request only after RELEASE exists; ARRIVED is
# touched as soon as that request is held, so a case can wait for the run to be in flight.
# Callers must install `trap hold_cleanup EXIT` before starting anything held, so a failed case
# still releases the run and stops the servers it started.

HOLD_PIDS=()

# hold_script OUT RELEASE ARRIVED [TEXT]: writes the fake-provider script for one held model request.
hold_script() {
  local out=$1 release=$2 arrived=$3 text=${4:-held reply}
  jq -cn --arg release "$release" --arg arrived "$arrived" --arg text "$text" \
    '[{kind:"hold",release:$release,arrived:$arrived,timeoutSecs:120,then:{kind:"text",text:$text}}]' >"$out"
}

# hold_wait_arrived ARRIVED: waits until the held model request has reached the fake provider.
hold_wait_arrived() {
  local arrived=$1 _
  for _ in $(seq 1 300); do
    [[ -e $arrived ]] && return 0
    sleep 0.1
  done
  printf 'Held model request never arrived.\n' >&2
  return 1
}

# hold_send PORT SESSION MESSAGE OUT: sends one message and records its status in OUT.status.
# The send streams until its run ends, so callers run it in the background and wait after release.
hold_send() {
  local port=$1 session=$2 message=$3 out=$4 body
  body=$(jq -cn --arg message "$message" '{message:$message}')
  curl -sS --max-time 120 -o "$out.body" -w '%{http_code}' -X POST \
    -H 'Content-Type: application/json' -H 'accept: application/json' \
    --data "$body" "http://127.0.0.1:$port/api/agent-controller/code/sessions/$session/messages" >"$out.status"
}

# hold_release RELEASE: lets the held model request answer, which lets the run finish.
hold_release() {
  touch -- "$1"
}

# hold_track PID: registers a process the case started so hold_cleanup stops it.
hold_track() {
  HOLD_PIDS+=("$1")
}

# hold_cleanup: releases the active hold and stops every tracked process. Safe to call repeatedly.
hold_cleanup() {
  local pid
  [[ -z ${HOLD_RELEASE:-} ]] || hold_release "$HOLD_RELEASE" 2>/dev/null || true
  for pid in "${HOLD_PIDS[@]}"; do
    kill -TERM -- -"$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
  done
  for pid in "${HOLD_PIDS[@]}"; do
    wait "$pid" 2>/dev/null || true
  done
  HOLD_PIDS=()
  HOLD_RELEASE=
}
