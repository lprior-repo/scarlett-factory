#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server= fake_a= fake_b=
  cleanup() {
    for pid in "$server" "$fake_a" "$fake_b"; do
      [[ -z $pid ]] || kill -TERM -- "-$pid" 2>/dev/null || true
    done
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  setsid env -i PATH="$PATH" HOME="$HOME" FAKE_PROVIDER_PORT=4131 FAKE_PROVIDER_TOOL=create-workflow \
    FAKE_PROVIDER_LOG="$LAB/provider-a.jsonl" \
    "$FAKE_PROVIDER_SERVER" >"$LAB/provider-a.log" 2>&1 &
  fake_a=$!
  setsid env -i PATH="$PATH" HOME="$HOME" FAKE_PROVIDER_PORT=4132 FAKE_PROVIDER_TOOL=ask_user \
    FAKE_PROVIDER_LOG="$LAB/provider-b.jsonl" \
    "$FAKE_PROVIDER_SERVER" >"$LAB/provider-b.log" 2>&1 &
  fake_b=$!
  wait_ready() {
    local port=$1 pid=$2 log=$3 deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1 && return
      kill -0 "$pid" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start() {
    local kind=$1 log
    if [[ $kind == original ]]; then
      log="$LAB/original.log"
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      log="$LAB/native.log"
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    wait_ready 4127 "$server" "$log"
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  wait_ready 4131 "$fake_a" "$LAB/provider-a.log"
  wait_ready 4132 "$fake_b" "$LAB/provider-b.log"
  start original
  if ! node "${APPROVAL_CAPTURE_MJS:-$root/capture-controller-approval.mjs}" original >"$LAB/original.json"; then
    cat "$LAB/original.log" >&2
    exit 1
  fi
  stop
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start native
    if ! node "${APPROVAL_CAPTURE_MJS:-$root/capture-controller-approval.mjs}" native >"$LAB/native.json"; then
      cat "$LAB/native.log" >&2
      exit 1
    fi
    stop
    jq -cS '[.requests[] | select(.name | startswith("notPendingTool")) | {name, status, body, response}]' \
      "$LAB/original.json" >"$LAB/original-notpending.json"
    jq -cS '[.requests[] | select(.name | startswith("notPendingTool")) | {name, status, body, response}]' \
      "$LAB/native.json" >"$LAB/native-notpending.json"
    diff -u "$LAB/original-notpending.json" "$LAB/native-notpending.json"
    printf "Matched %s approval not-pending cases against the original.\n" \
      "$(jq '[.requests[] | select(.name | startswith("notPendingTool"))] | length' "$LAB/native.json")"
  fi
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-approval.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash \
    "$root/capture-controller-approval.sh" "$app" ${binary:+"$binary"}
fi
FAKE_PROVIDER_SERVER=$("$root/build-fake-provider.sh")
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" \
  --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
  --setenv APPROVAL_CAPTURE_MJS "$root/capture-controller-approval.mjs" \
  /bin/bash "$root/capture-controller-approval.sh" --inner
cp "$lab/original.json" "$root/factory-controller-approval-original.json"