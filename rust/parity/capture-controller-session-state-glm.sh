#!/usr/bin/env bash
# Capture the ORIGINAL GET /agent-controller/:controllerId/sessions/:sessionId state route
# against a disposable PostgreSQL database inside a network-less Bubblewrap lab.
# usage: capture-controller-session-state-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]
set -euo pipefail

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
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  ready() {
    local log=$1 deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_original() {
    log="$LAB/original.log"
    setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
      MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
      npm --prefix "$APP" run dev >"$log" 2>&1 &
    server=$!
    ready "$log"
  }
  start_native() {
    log="$LAB/native.log"
    setsid env -i PATH=/nonexistent HOME="$HOME" SCARLETT_PARITY_DISPOSABLE_DB=yes \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
      "$BINARY" >"$log" 2>&1 &
    server=$!
    ready "$log"
  }
  seed() {
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('glm-state-cold','local','Cold synthetic','{"ownerId":"mastra-code","createdBy":"mastra-code","currentModeId":"build","currentModelId":"synthetic/cold-model","modelPersistenceVersion":2,"thinkingLevel":"high","notifications":"bell","tokenUsage":{"promptTokens":11,"completionTokens":4,"totalTokens":15,"cachedInputTokens":2,"reasoningTokens":3},"observationThreshold":30000,"reflectionThreshold":40000,"smartEditing":false,"customTag":"kept"}',now(),now()),
  ('glm-state-defaults','local','Defaults synthetic','{}',now(),now()),
  ('glm-state-foreign','foreign-synthetic','Foreign synthetic','{}',now(),now()),
  ('glm-state-invalid-tasks','local','Invalid tasks synthetic','{"currentModeId":"build","currentModelId":"synthetic/tasks-model","modelPersistenceVersion":2}',now(),now()),
  ('glm-state-thresholds','local','Thresholds synthetic','{"currentModeId":"nonexistent-mode","currentModelId":"synthetic/threshold-model","modelPersistenceVersion":2,"observationThreshold":12345,"reflectionThreshold":23456,"yolo":false,"smartEditing":false,"thinkingLevel":"loud","notifications":"megaphone"}',now(),now()),
  ('glm-state-legacy-model','local','Legacy model synthetic','{"currentModeId":"build","modeModelId_build":"synthetic/legacy-build"}',now(),now()),
  ('glm-state-legacy-only','local','Legacy other mode synthetic','{"currentModeId":"synthetic/single","modeModelId_plan":"synthetic/legacy-plan"}',now(),now()),
  ('glm-state-null-level','local','Null level synthetic','{"currentModeId":"build","currentModelId":"synthetic/null-level","modelPersistenceVersion":2,"thinkingLevel":null}',now(),now());
INSERT INTO mastra_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES
  ('glm-state-cold','task','[{"id":"t1","content":"Read the spec","status":"completed","activeForm":"Reading the spec"},{"id":"t2","content":"Port the route","status":"in_progress","activeForm":"Porting the route"}]',now(),now()),
  ('glm-state-invalid-tasks','task','[{"id":"t1","content":"Missing activeForm","status":"pending"},{"content":"Missing id","status":"pending","activeForm":"Working"}]',now(),now());
SQL
  }
  replay() {
    node "$root/capture-controller-session-state-glm.mjs" "$LAB/$1.json"
  }
  start_original
  seed
  replay original
  psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\",'metadata',metadata) ORDER BY id),'[]'::json) FROM mastra_threads WHERE id LIKE 'glm-state-%'" >&2
  kill -TERM -- "-$server"
  wait "$server" 2>/dev/null || true
  server=
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start_native
    seed
    replay native
  fi
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-session-state-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-session-state-glm.sh" "$app" "$binary"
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
  --setenv LAB "$lab" --setenv BINARY "$binary" \
  /bin/bash "$root/capture-controller-session-state-glm.sh" --inner "$root"
