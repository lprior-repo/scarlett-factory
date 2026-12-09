#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
dump_rows() {
  local db=$1
  local threads messages states
  threads=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'glm-state-%';
SQL
)
  messages=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',thread_id) ORDER BY id),'[]'::json)
FROM mastra_messages WHERE thread_id LIKE 'glm-state-%';
SQL
)
  states=$(psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('threadId',"threadId",'type',type) ORDER BY "threadId",type),'[]'::json)
FROM mastra_thread_state WHERE "threadId" LIKE 'glm-state-%';
SQL
)
  jq -n --argjson threads "$threads" --argjson messages "$messages" --argjson states "$states" \
    '{threads:$threads,messages:$messages,states:$states}'
}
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
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  start() {
    local kind=$1 log deadline
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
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
    deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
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
  start original
  stop
  "$root/sql/factory-controller-om-overview-glm-fixtures.sh" "$db"
  dump_rows "$db" >"$LAB/before.json"
  start original
  node "$root/capture-controller-om-overview-glm.mjs" >"$LAB/http.json"
  stop
  dump_rows "$db" >"$LAB/rows.json"
  jq -n --slurpfile http "$LAB/http.json" --slurpfile before "$LAB/before.json" --slurpfile rows "$LAB/rows.json" \
    '{requests:$http[0], before:$before[0], after:$rows[0]}' >"$LAB/original.json"
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start native
    stop
    "$root/sql/factory-controller-om-overview-glm-fixtures.sh" "$db"
    dump_rows "$db" >"$LAB/native-before.json"
    start native
    node "$root/capture-controller-om-overview-glm.mjs" >"$LAB/native.json"
    stop
    dump_rows "$db" >"$LAB/native-rows.json"
    jq -n --slurpfile native "$LAB/native.json" --slurpfile before "$LAB/native-before.json" --slurpfile rows "$LAB/native-rows.json" \
      '{requests:$native[0], before:$before[0], after:$rows[0]}' >"$LAB/native-full.json"
    compare='del(.requests[] | select(.name == "live_after_state_put"))'
    diff -u <(jq -cS "$compare" "$LAB/original.json") <(jq -cS "$compare" "$LAB/native-full.json")
    printf "Matched %s controller session overview cases against the original.\n" \
      "$(jq '[.[] | select(.name != "live_after_state_put")] | length' "$LAB/native.json")"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-om-overview-glm.sh <Scarlett app checkout> [native binary]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/capture-controller-om-overview-glm.sh" "$app" ${binary:+"$binary"}
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar -C "$app" -cf - \
  --exclude=node_modules --exclude=.beads --exclude=.cargo --exclude=target \
  --exclude=.git --exclude=.jj --exclude=.direnv --exclude=.worktrees \
  --exclude='*.log' --exclude='.env' --exclude='.env.*' \
  --exclude=__pycache__ --exclude=.pytest_cache --exclude=.DS_Store \
  . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" \
  /bin/bash "$root/capture-controller-om-overview-glm.sh" --inner
cp "$lab/original.json" "$root/rust-controller-om-overview-glm-original.json"
