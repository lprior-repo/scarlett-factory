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
FROM mastra_threads WHERE id LIKE 'perm-write-%';
SQL
  }
  capture_phase() {
    local phase=$1 requests="$LAB/$1.jsonl"
    if [[ $phase == restarted ]]; then
      requests="$root/capture-controller-permissions-write-5090-restarted.jsonl"
    else
      jq -c --arg phase "$phase" 'select($phase == "first" or (.originalOnly | not))' \
        "$root/capture-controller-permissions-write-5090-inputs.jsonl" >"$requests"
    fi
    CAPTURE_HTTP_TIMEOUT=10 bash "$root/capture-controller-http.sh" "$requests" |
      jq --slurpfile requests "$requests" '
        INDEX($requests[]; .name) as $by_name |
        {rows: map(($by_name[.name] | {name,method,path}) + {
          status, keys:(.body | if type == "object" or type == "array" then keys_unsorted | map(tostring) else null end), body
        })}'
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
  session_dump() {
    local phase=$1
    psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "SELECT json_agg(t) FROM (SELECT session_id, project_repository_id, factory_project_id, org_id, user_id, visibility FROM source_control_sessions WHERE session_id LIKE 'perm-write-%' ORDER BY session_id) t" >"$LAB/$phase-sessions.json"
  }
  start_original first
  "$root/sql/factory-controller-permissions-write-5090-fixtures.sh" "$db"
  dump seeded
  capture_phase first >"$LAB/first.json"
  session_dump seeded
  dump first-rules
  stop_app
  start_original restarted
  capture_phase restarted >"$LAB/restarted.json"
  stop_app
  dump persisted
  session_dump persisted
  if [[ -n ${BINARY:-} ]]; then
    psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "TRUNCATE mastra_threads, source_control_sessions" >/dev/null
    "$root/sql/factory-controller-permissions-write-5090-fixtures.sh" "$db" >/dev/null
    log="$LAB/native.log"
    setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL="$native_db" \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes PORT=4127 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      "$BINARY" >"$log" 2>&1 &
    server=$!
    wait_ready "$log"
    capture_phase native >"$LAB/native.json"
    stop_app
    dump native-rules
  fi
  [[ -s "$LAB/native.json" ]] || printf '{"phase":"native","rows":[]}' >"$LAB/native.json"
  jq -n --slurpfile first "$LAB/first.json" --slurpfile restarted "$LAB/restarted.json" \
    --slurpfile seeded "$LAB/seeded.json" --slurpfile persisted "$LAB/persisted.json" \
    --slurpfile seededSessions "$LAB/seeded-sessions.json" --slurpfile persistedSessions "$LAB/persisted-sessions.json" \
    --slurpfile native "$LAB/native.json" --slurpfile firstRules "$LAB/first-rules.json" --slurpfile nativeRules "$LAB/native-rules.json" '
    def comparable: map(select(.name != "create_live") | {key:.name, value:[.status, (.body|tostring)]}) | from_entries;
    ($first[0].rows | comparable) as $expected |
    ($firstRules[0] | INDEX(.id)) as $before |
    ($nativeRules[0] | INDEX(.id)) as $after |
    {
      first: $first[0].rows, restarted: $restarted[0].rows,
      seeded: $seeded[0], persisted: $persisted[0], native: $native[0].rows,
      mismatches: [$native[0].rows | comparable | to_entries[] | select(.value != $expected[.key]) | .key],
      rulesMismatches: [if $nativeRules[0] then
        ($before + $after | keys[]) as $id | select($before[$id] != $after[$id]) | $id
      else empty end],
      firstRules: $firstRules[0], nativeRules: ($nativeRules[0] // []),
      seededSessions: $seededSessions[0], persistedSessions: $persistedSessions[0]
    }' >"$LAB/report.json"
  mismatches=$(jq '.mismatches | length' "$LAB/report.json")
  rules=$(jq '.rulesMismatches | length' "$LAB/report.json")
  matched=$(jq '[.native[]? | select(.name | startswith("create_") | not)] | length' "$LAB/report.json")
  cat "$LAB/report.json"
  jq -e '(.first | INDEX(.name)) as $calls |
    $calls.put_tool_same_origin.status == 200 and $calls.put_tool_foreign_origin.status == 401' "$LAB/report.json" >/dev/null
  if [[ -n ${BINARY:-} ]]; then
    (( matched > 0 && mismatches == 0 && rules == 0 )) || exit 1
    printf 'Matched %s permissions write cases against the original.\n' "$matched" >&2
  fi
  exit 0
fi
app=$(realpath -e -- "${1:?usage: capture-controller-permissions-write-5090.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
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
    run -- /bin/bash "$root/capture-controller-permissions-write-5090.sh" "$app" "$binary" --inner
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
  /bin/bash "$root/capture-controller-permissions-write-5090.sh" --inner
