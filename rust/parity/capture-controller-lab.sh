#!/usr/bin/env bash
set -euo pipefail
suite=$1
shift
case "$suite" in abort|goal-view|resource-view|om-read|om-overview|thread-owner|thread-switch) ;; *) exit 2 ;; esac
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  start() {
    local kind=$1 timeout=55 log="$LAB/$1.log"
    if [[ $kind == original ]]; then
      timeout=120
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    local deadline=$((SECONDS + timeout))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    printf "%s failed readiness within %ss\n" "$kind" "$timeout" >&2
    cat "$log" >&2
    return 1
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  capture() {
    local kind=$1 driver="$root/capture-controller-$suite-glm"
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start "$kind"
    stop
    "$root/sql/factory-controller-$suite-glm-fixtures.sh" "$db"
    printf '{}\n' >"$LAB/initial.json"
    if [[ $suite == om-overview ]]; then
      bash "$driver.sh" --rows "$db" | jq '{before:.}' >"$LAB/initial.json"
    fi
    start "$kind"
    if [[ -f "$driver-setup.jsonl" ]]; then
      bash "$root/capture-controller-http.sh" "$driver-setup.jsonl" >"$LAB/setup.json"
      bash "$driver.sh" --rows "$db" >"$LAB/before.json"
      jq -n --slurpfile setup "$LAB/setup.json" --slurpfile before "$LAB/before.json" \
        '{setup:$setup[0], before:$before[0]}' >"$LAB/initial.json"
    fi
    bash "$root/capture-controller-http.sh" "$driver.jsonl" >"$LAB/http.json"
    stop
    bash "$driver.sh" --rows "$db" >"$LAB/rows.json"
    jq --slurpfile http "$LAB/http.json" --slurpfile rows "$LAB/rows.json" \
      '{requests:$http[0]} as $requests |
       (if has("setup") then . + $requests else $requests + . end) + {after:$rows[0]}' \
      "$LAB/initial.json" >"$LAB/$kind.json"
  }
  capture original
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    capture native
    diff -u <(jq -cS . "$LAB/original.json") <(jq -cS . "$LAB/native.json")
    printf 'Matched %s controller %s cases against the original.\n' "$(jq '.requests | length' "$LAB/native.json")" "$suite"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-$suite-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-lab.sh" "$suite" "$app" ${binary:+"$binary"}
fi
lab=$(mktemp -d "${TMPDIR:?}/pg.XXXXXX")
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
  /bin/bash "$root/capture-controller-lab.sh" "$suite" --inner
cp "$lab/original.json" "$root/rust-controller-$suite-glm-original.json"
