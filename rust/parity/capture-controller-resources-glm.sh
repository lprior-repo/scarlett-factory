#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server=
  stop_app() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
      server=
    fi
  }
  cleanup() {
    stop_app
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  start_original() {
    local log="$LAB/original-$1.log" deadline=$((SECONDS + 90))
    setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
      MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
      npm --prefix "$APP" run dev >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_native() {
    local log="$LAB/native.log" deadline=$((SECONDS + 40))
    setsid env -i PATH=/nonexistent HOME="$LAB/home" \
      DATABASE_URL="postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity" \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes PORT=4127 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      "$BINARY" >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_original first
  "$root/sql/factory-controller-resources-glm-fixtures.sh" "$db"
  node "$root/capture-controller-resources-glm.mjs" first >"$LAB/first.json"
  stop_app
  start_original restarted
  node "$root/capture-controller-resources-glm.mjs" restarted >"$LAB/restarted.json"
  stop_app
  if [[ -n ${BINARY:-} ]]; then
    psql -XqAt -v ON_ERROR_STOP=1 "$db" >/dev/null <<'SQL'
DELETE FROM source_control_sessions WHERE session_id LIKE 'res-view-glm-%';
DELETE FROM mastra_threads WHERE id LIKE 'res-view-glm-%';
SQL
    "$root/sql/factory-controller-resources-glm-fixtures.sh" "$db"
    start_native
    node "$root/capture-controller-resources-glm.mjs" first >"$LAB/native-first.json"
    stop_app
  fi
  psql -XqAt -v ON_ERROR_STOP=1 "$db" >"$LAB/rows.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId",'metadata',metadata) ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'res-view-glm-%';
SQL
  psql -XqAt -v ON_ERROR_STOP=1 "$db" >"$LAB/sessions.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('session_id',session_id,'project_repository_id',project_repository_id,'factory_project_id',factory_project_id,'org_id',org_id,'user_id',user_id,'visibility',visibility) ORDER BY session_id),'[]'::json)
FROM source_control_sessions WHERE session_id LIKE 'res-view-glm-%';
SQL
  jq -n --slurpfile first "$LAB/first.json" --slurpfile restarted "$LAB/restarted.json" --slurpfile rows "$LAB/rows.json" \
    --slurpfile native "$LAB/native-first.json" --slurpfile sessions "$LAB/sessions.json" \
    '{first:$first[0].rows,restarted:$restarted[0].rows,threads:$rows[0],native:$native[0].rows,sessions:$sessions[0]}'
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-resources-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "$root/capture-controller-resources-glm.sh" "$app" "$binary" --inner
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" \
  /bin/bash "$root/capture-controller-resources-glm.sh" --inner
