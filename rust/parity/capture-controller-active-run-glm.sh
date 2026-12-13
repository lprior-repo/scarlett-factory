#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
pg_port=${CAPTURE_PG_PORT:-54339}
http_port=${CAPTURE_HTTP_PORT:-4127}
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:${pg_port}/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p ${pg_port} -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p ${pg_port} -U factory scarlett_rust_parity
  start() {
    local kind=$1
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=${http_port} HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${pg_port}/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=${http_port} \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    local deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:${http_port}/health" >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  dump_rows() {
    psql -XqAt -v ON_ERROR_STOP=1 "$1" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'active-run-glm-%';
SQL
  }
  start original
  stop
  $root/sql/factory-controller-active-run-glm-fixtures.sh "$db"
  start original
  CAPTURE_HTTP_PORT=${http_port} node "$root/capture-controller-active-run-glm.mjs" >"$LAB/http.json"
  stop
  dump_rows "$db" >"$LAB/rows.json"
  jq -n --slurpfile http "$LAB/http.json" --slurpfile rows "$LAB/rows.json" \
    '{requests:$http[0].requests, run_setup:$http[0].run_setup, after:$rows[0]}' >"$LAB/original.json"
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p ${pg_port} -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p ${pg_port} -U factory scarlett_rust_parity
    start native
    stop
    $root/sql/factory-controller-active-run-glm-fixtures.sh "$db"
    start native
    CAPTURE_HTTP_PORT=${http_port} node "$root/capture-controller-active-run-glm.mjs" >"$LAB/native.json"
    stop
    dump_rows "$db" >"$LAB/native-rows.json"
    jq -n --slurpfile native "$LAB/native.json" --slurpfile rows "$LAB/native-rows.json" \
      '{requests:$native[0].requests, run_setup:$native[0].run_setup, after:$rows[0]}' >"$LAB/native-full.json"
    diff -u <(jq -cS 'del(.run_setup)' "$LAB/original.json") <(jq -cS 'del(.run_setup)' "$LAB/native-full.json")
    printf "Matched %s controller active-run cases against the original.\n" "$(jq '.requests | length' "$LAB/original.json")"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-active-run-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-active-run-glm.sh" "$app" ${binary:+"$binary"}
fi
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
  --setenv LAB "$lab" --setenv BINARY "$binary" --setenv CAPTURE_PG_PORT "$pg_port" --setenv CAPTURE_HTTP_PORT "$http_port" \
  /bin/bash "$root/capture-controller-active-run-glm.sh" --inner
cp "$lab/original.json" "$root/rust-controller-active-run-glm-original.json"
