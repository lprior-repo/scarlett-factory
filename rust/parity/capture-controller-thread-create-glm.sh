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
  start() {
    local kind=$1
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
    local deadline=$((SECONDS + 55))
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
  rows() {
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'id', CASE WHEN id ~ '^[0-9a-f]{8}-' THEN '<uuid>' ELSE id END,
  'resourceId',"resourceId",'title',title,'metadata',metadata,
  'createdAtZ', to_char("createdAtZ" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
  'updatedAtZ', to_char("updatedAtZ" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
  'createdAtIsZ', "createdAt" = "createdAtZ" AT TIME ZONE 'UTC',
  'updatedAtIsZ', "updatedAt" = "updatedAtZ" AT TIME ZONE 'UTC')
  ORDER BY "createdAtZ", id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'thread-create-glm-%' OR "resourceId" IN ('local','foreign-synthetic','peer-user','thread-create-glm-self');
SQL
  }
  start original
  stop
  "$root/sql/factory-controller-thread-create-glm-fixtures.sh" "$db"
  start original
  before=$(date -u +%Y-%m-%dT%H:%M:%SZ)
  node "$root/capture-controller-thread-create-glm.mjs" >"$LAB/http.json"
  after=$(date -u +%Y-%m-%dT%H:%M:%SZ)
  stop
  rows >"$LAB/rows.json"
  psql -XqAt -v ON_ERROR_STOP=1 "$db" >"$LAB/ids.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'session_id', session_id, 'user_id', user_id, 'org_id', org_id) ORDER BY session_id),'[]'::json)
FROM source_control_sessions WHERE session_id LIKE 'thread-create-glm-%';
SQL
  jq -n --argjson before "\"$before\"" --argjson after "\"$after\"" \
    --slurpfile http "$LAB/http.json" --slurpfile rows "$LAB/rows.json" --slurpfile ids "$LAB/ids.json" \
    '{window:{before:$before,after:$after}, requests:$http[0], threads:$rows[0], sessions:$ids[0]}' >"$LAB/original.json"
  if [[ -n $BINARY ]]; then
    psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "DELETE FROM mastra_threads WHERE id NOT IN ('thread-create-glm-foreign','thread-create-glm-self','thread-create-glm-peer')" >/dev/null
    start native
    node "$root/capture-controller-thread-create-glm.mjs" >"$LAB/native-http.json"
    stop
    rows >"$LAB/native-rows.json"
    jq -n --argjson before "\"$before\"" --argjson after "\"$after\"" \
      --slurpfile http "$LAB/native-http.json" --slurpfile rows "$LAB/native-rows.json" --slurpfile ids "$LAB/ids.json" \
      '{window:{before:$before,after:$after}, requests:$http[0], threads:$rows[0], sessions:$ids[0]}' >"$LAB/native.json"
    norm() { jq -c '.requests[]|select(.name != "create_malformed_json")|(.name)+" "+(.status|tostring)+" "+(.body|tostring)' "$1" | sed -E 's/[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z/<t>/g; s/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}/<uuid>/g'; }
    diff -u <(norm "$LAB/original.json") <(norm "$LAB/native.json") || { echo "controller thread-create replay diverged from the original" >&2; exit 1; }
    diff -u <(jq -cS '.threads[]|del(.createdAtZ,.updatedAtZ)' "$LAB/original.json") <(jq -cS '.threads[]|del(.createdAtZ,.updatedAtZ)' "$LAB/native.json") || exit 1
    for kind in original native; do jq -e -c '.requests[]|select(.name == "create_malformed_json")|select(.status == 400 and .body.error == "Invalid request body" and (.body.issues|length) == 1 and .body.issues[0].field == "body")' "$LAB/$kind.json" >/dev/null || exit 1; done
    printf 'Matched %s controller thread-create cases against the original; create_malformed_json matches status and shape only (V8 JSON.parse message text is not reproduced).\n' "$(jq '.requests|length' "$LAB/native.json")"
  else
    printf '%s\n' "--- ORIGINAL HTTP ---"
    jq -c '.requests[]' "$LAB/original.json"
    printf '%s\n' "--- ORIGINAL THREADS ---"
    jq -c '.threads[]' "$LAB/original.json"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-thread-create-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-thread-create-glm.sh" "$app" ${binary:+"$binary"}
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/thread-create-glm-lab.XXXXXX")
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
  /bin/bash "$root/capture-controller-thread-create-glm.sh" --inner
cp "$lab/original.json" "$root/rust-controller-thread-create-glm-original.json"
