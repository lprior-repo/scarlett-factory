#!/usr/bin/env bash
HOLD_PIDS=()

hold_script() {
  local out=$1 release=$2 arrived=$3 text=${4:-held reply}
  jq -cn --arg release "$release" --arg arrived "$arrived" --arg text "$text" \
    '[{kind:"hold",release:$release,arrived:$arrived,timeoutSecs:120,then:{kind:"text",text:$text}}]' >"$out"
}

hold_wait_arrived() {
  local arrived=$1 _
  for _ in $(seq 1 300); do
    [[ -e $arrived ]] && return 0
    sleep 0.1
  done
  printf 'Held model request never arrived.\n' >&2
  return 1
}

hold_send() {
  local port=$1 session=$2 message=$3 out=$4 body
  body=$(jq -cn --arg message "$message" '{message:$message}')
  curl -sS --max-time 120 -o "$out.body" -w '%{http_code}' -X POST \
    -H 'Content-Type: application/json' -H 'accept: application/json' \
    --data "$body" "http://127.0.0.1:$port/api/agent-controller/code/sessions/$session/messages" >"$out.status"
}

hold_release() {
  touch -- "$1"
}

hold_track() {
  HOLD_PIDS+=("$1")
}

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
