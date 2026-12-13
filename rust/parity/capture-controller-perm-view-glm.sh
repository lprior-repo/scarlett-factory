#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  native_db=$(grep -m1 '^ *DATABASE_URL=postgres://factory:' "$root/capture-controller-lifecycle.sh" | sed -E 's/^ *DATABASE_URL=([^ ]*) .*$/\1/')
  [[ -n $native_db ]] || { printf 'Native parity database url not found\n' >&2; exit 2; }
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
  dump() {
    psql -XqAt -v ON_ERROR_STOP=1 "$db" >"$LAB/$1.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'metadata',metadata) ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'perm-view-glm-%';
SQL
  }
  capture_phase() {
    local phase=$1 requests=$2 output=$3
    CAPTURE_HTTP_TIMEOUT=10 bash "$root/capture-controller-http.sh" "$root/$requests" >"$LAB/$output-http.json"
    jq -n --arg phase "$phase" --slurpfile requests "$root/$requests" \
      --slurpfile response "$LAB/$output-http.json" '
      def js_keys:
        if type == "object" then keys_unsorted
        elif type == "array" then [range(0; length) | tostring]
        else null
        end;
      $requests as $spec | ($response[0]) as $rows |
      {phase:$phase,rows:[
        range(0; ($rows | length)) as $i |
        $rows[$i] as $row | $spec[$i] as $request |
        {name:$request.name,method:$request.method,path:$request.path,status:$row.status,
         keys:($row.body | js_keys),body:$row.body}
      ]}' >"$LAB/$output.json"
  }
  wait_ready() {
    local log=$1 deadline=$((SECONDS + 90))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_original() {
    local log="$LAB/original-$1.log"
    setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
      MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
      npm --prefix "$APP" run dev >"$log" 2>&1 &
    server=$!
    wait_ready "$log"
  }
  start_original first
  "$root/sql/factory-controller-perm-view-glm-fixtures.sh" "$db"
  dump seeded
  capture_phase first capture-controller-perm-view-glm.jsonl first
  stop_app
  start_original restarted
  capture_phase restarted capture-controller-perm-view-glm-restarted.jsonl restarted
  stop_app
  dump persisted
  if [[ -n ${BINARY:-} ]]; then
    psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "TRUNCATE mastra_threads, source_control_sessions" >/dev/null
    "$root/sql/factory-controller-perm-view-glm-fixtures.sh" "$db" >/dev/null
    log="$LAB/native.log"
    setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL="$native_db" \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes PORT=4127 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      "$BINARY" >"$log" 2>&1 &
    server=$!
    wait_ready "$log"
    capture_phase first capture-controller-perm-view-glm.jsonl native
    stop_app
  fi
  jq -n --slurpfile first "$LAB/first.json" --slurpfile restarted "$LAB/restarted.json" \
    --slurpfile seeded "$LAB/seeded.json" --slurpfile persisted "$LAB/persisted.json" \
    --slurpfile native "$LAB/native.json" -f "$root/controller-perm-view-glm-report.jq"
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-perm-view-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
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
    run -- /bin/bash "$root/capture-controller-perm-view-glm.sh" "$app" "$binary" --inner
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
  /bin/bash "$root/capture-controller-perm-view-glm.sh" --inner
