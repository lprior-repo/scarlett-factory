#!/usr/bin/env bash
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
  log=
  ready() {
    local deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start() {
    local kind=$1
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$HOME" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    ready
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  seed_foreign() {
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('modeglm-foreign','foreign-synthetic','Private synthetic','{}',now(),now());
SQL
  }
  reseed() {
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
UPDATE mastra_threads SET metadata = metadata || '{"currentModeId":"build","currentModelId":"create-time","modeModelId_build":"synthetic/legacy-build","customTag":"untouched"}'::jsonb WHERE id = 'modeglm-legacy-build';
UPDATE mastra_threads SET metadata = metadata || '{"currentModeId":"plan","currentModelId":"create-time","modeModelId_plan":"synthetic/legacy-plan","modeModelId_build":"synthetic/legacy-build"}'::jsonb WHERE id = 'modeglm-legacy-stale-mode';
UPDATE mastra_threads SET metadata = metadata || '{"currentModeId":"build","currentModelId":"synthetic/only-current"}'::jsonb WHERE id = 'modeglm-legacy-unmarked-single';
UPDATE mastra_threads SET metadata = (metadata - 'currentModelId' - 'modelPersistenceVersion') || '{"currentModeId":"build","modeModelId_build":"synthetic/only-mode-key"}'::jsonb WHERE id = 'modeglm-legacy-only-mode-key';
UPDATE mastra_threads SET metadata = (metadata - 'currentModelId' - 'modelPersistenceVersion') || '{"currentModeId":"build","modeModelId_plan":"synthetic/other-mode-key"}'::jsonb WHERE id = 'modeglm-legacy-other-mode-key';
UPDATE mastra_threads SET metadata = metadata || '{"currentModeId":"build","currentModelId":"synthetic/v2-model","modelPersistenceVersion":2,"modeModelId_build":"synthetic/stale-legacy"}'::jsonb WHERE id = 'modeglm-v2-marked-with-legacy';
UPDATE mastra_threads SET metadata = metadata || '{"currentModeId":"build","currentModelId":"synthetic/v3-model","modelPersistenceVersion":3,"modeModelId_build":"synthetic/stale-legacy"}'::jsonb WHERE id = 'modeglm-v3-newer-format';
UPDATE mastra_threads SET metadata = '{}'::jsonb WHERE id = 'modeglm-empty-metadata';
UPDATE mastra_threads SET metadata = metadata - 'currentModeId' || '{"currentModeId":"plan","customTag":"kept"}'::jsonb WHERE id = 'modeglm-stale-saved-mode';
SQL
  }
  run() {
    local kind=$1 phase=$2
    node "$root/capture-controller-mode-glm.mjs" "$phase" >"$OUT/$kind-$phase.json"
    psql -XqAt -v ON_ERROR_STOP=1 "$db" >"$OUT/$kind-$phase-rows.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId",'metadata',metadata) ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'modeglm-%';
SQL
  }
  capture() {
    local kind=$1
    seed_foreign
    run "$kind" cold
    run "$kind" create
    reseed
    run "$kind" live
    run "$kind" resume
    run "$kind" state
  }
  start original
  capture original
  stop
  if [[ -n $BINARY ]]; then
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
DELETE FROM mastra_threads WHERE id LIKE 'modeglm-%';
SQL
    start native
    capture native
  fi
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-mode-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-mode-glm.sh" "$app" "$binary"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
mkdir -p "${MODE_GLM_OUT_DIR:?set MODE_GLM_OUT_DIR to a directory that survives the lab}" "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --bind "$MODE_GLM_OUT_DIR" "$lab/out" --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv APP "$lab/app" --setenv LAB "$lab" --setenv BINARY "$binary" --setenv OUT "$lab/out" \
  /bin/bash "$root/capture-controller-mode-glm.sh" --inner
rm -rf -- "$lab"
