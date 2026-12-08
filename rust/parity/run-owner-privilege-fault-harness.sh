#!/usr/bin/env bash
# Privilege-fault harness for the owner transfer. The app role `factory` is a non-superuser with no table rights of
# its own. `scarlett_boot` is a fixture-only superuser that owns the database and creates the table. Boot gets
# temporary table rights for `factory`; after readiness and the seed, each phase revokes one privilege, expects the
# PostgreSQL error as a raw 500, then restores it. Native mode runs the binary with no Node on PATH. With
# SCARLETT_PARITY_ORIGINAL_APP set, the same phases run that private original Mastra app (`npm run dev`) instead,
# with SCARLETT_PARITY_NODE_BIN (a Node 24 bin dir) first on PATH.
set -euo pipefail

if [[ ${1:-} == --inner ]]; then
  shift
  inner() {
    local db=${SCARLETT_PARITY_DB:-scarlett_rust_parity} port=$SCARLETT_PARITY_PG_PORT
    app_log="$LAB/app.log"
    local owner_path=/api/agent-controller/code/sessions/local/threads/owner-t-other/owner
    local -a admin=(psql -h 127.0.0.1 -p "$port" -U scarlett_boot -d "$db" -v ON_ERROR_STOP=1 -q)
    server=""
    cleanup() {
      [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
      pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
      cat "$app_log" >&2 2>/dev/null || true
    }
    trap cleanup EXIT

    pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $port -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
    createdb -h 127.0.0.1 -p "$port" -U scarlett_boot "$db"
    "${admin[@]}" -c "CREATE ROLE factory LOGIN PASSWORD 'factory' NOSUPERUSER NOCREATEDB NOCREATEROLE" \
      -c "GRANT CONNECT ON DATABASE $db TO factory" -c "GRANT USAGE ON SCHEMA public TO factory"

    start_app() {
      local budget=60
      [[ -z ${ORIGINAL_APP:-} ]] || budget=240
      local deadline=$((SECONDS + budget))
      if [[ -n ${ORIGINAL_APP:-} ]]; then
        setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT="$port" \
          DATABASE_URL="postgres://factory:factory@127.0.0.1:$port/$db" \
          SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
          FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
          FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
          npm --prefix "$ORIGINAL_APP" run dev >"$app_log" 2>&1 &
      else
        setsid env -i PATH=/nonexistent HOME="$LAB/home" \
          DATABASE_URL="postgres://factory:factory@127.0.0.1:$port/$db" \
          SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
          FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
          "$BINARY" >"$app_log" 2>&1 &
      fi
      server=$!
      while (( SECONDS < deadline )); do
        curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return 0
        kill -0 "$server" 2>/dev/null || { cat "$app_log" >&2; return 1; }
        sleep .2
      done
      cat "$app_log" >&2
      return 1
    }

    # call NAME METHOD PATH: writes NAME.headers and NAME.body, prints the status code.
    call() {
      curl -sS --max-time 10 -X "$2" -D "$LAB/$1.headers" -o "$LAB/$1.body" -w '%{http_code}' \
        "http://127.0.0.1:4127$3"
    }
    show() {
      printf '== %s HTTP %s\n-- headers\n' "$1" "$2"
      tr -d '\r' < "$LAB/$1.headers"
      printf -- '-- body\n'
      cat "$LAB/$1.body"
      printf '\n'
    }
    expect_status() {
      [[ $1 == "$2" ]] || { printf 'FAIL %s: want HTTP %s got %s\n' "$3" "$2" "$1" >&2; exit 1; }
    }
    expect_error() {
      jq -e --arg m "$2" '.error == $m' "$LAB/$1.body" >/dev/null \
        || { printf 'FAIL %s: body error is not %s\n' "$1" "$2" >&2; exit 1; }
    }
    expect_owner_ok() {
      jq -e '.ok == true and .ownerId == "local"' "$LAB/$1.body" >/dev/null \
        || { printf 'FAIL %s: body is not ok/local\n' "$1" >&2; exit 1; }
    }
    reset_other() {
      "${admin[@]}" -c "UPDATE mastra_threads SET metadata = jsonb_set(metadata, '{ownerId}', '\"someone-else\"') WHERE id = 'owner-t-other'"
    }
    rows() {
      "${admin[@]}" -At -c "SELECT id || ' owner=' || coalesce(metadata->>'ownerId', '<none>') FROM mastra_threads WHERE id IN ('owner-t-other', 'owner-t-fault') ORDER BY id"
    }
    log_mark() { wc -c < "$LAB/pg.log"; }
    # PostgreSQL statements and errors issued by the app role since the mark.
    log_since() { tail -c +$(( $1 + 1 )) "$LAB/pg.log" | grep 'user=factory' | grep -E 'mastra_threads|ERROR' || true; }
    health() {
      local status
      status=$(call "$1" GET /health)
      show "$1" "$status"
      expect_status "$status" 200 "$1"
    }

    # Fixture-only bootstrap owner creates the table. Boot is temporary: factory owns the table (the startup schema
    # check runs DDL on it) and may CREATE in public.
    "${admin[@]}" -f "$ROOT/factory-mastra-api-owner-transfer-fixtures.sql"
    "${admin[@]}" -c "ALTER TABLE mastra_threads OWNER TO factory" -c "GRANT CREATE ON SCHEMA public TO factory"
    start_app
    # Readiness reached; re-seed as the bootstrap owner, then hand the table back: only the scoped grants remain.
    "${admin[@]}" -f "$ROOT/factory-mastra-api-owner-transfer-fixtures.sql"
    seeded=$("${admin[@]}" -At -c "SELECT count(*) FROM mastra_threads WHERE id LIKE 'owner-t-%'")
    expect_status "$seeded" 6 seed-rows
    "${admin[@]}" -c "ALTER TABLE mastra_threads OWNER TO scarlett_boot" -c "REVOKE CREATE ON SCHEMA public FROM factory" \
      -c "GRANT SELECT, INSERT, UPDATE, DELETE ON mastra_threads TO factory"
    health health-base

    echo "== BASELINE: healthy transfer with the full grant"
    reset_other
    status=$(call owner-base POST "$owner_path"); show owner-base "$status"
    expect_status "$status" 200 owner-base
    expect_owner_ok owner-base
    echo "-- rows:"; rows

    echo "== PHASE A: SELECT revoked on mastra_threads (first owner query fails)"
    reset_other
    "${admin[@]}" -c "REVOKE SELECT ON mastra_threads FROM factory"
    mark=$(log_mark)
    health health-a
    status=$(call owner-a POST "$owner_path"); show owner-a "$status"
    expect_status "$status" 500 owner-a
    expect_error owner-a "permission denied for table mastra_threads"
    echo "-- app-role PG statements/errors:"; log_since "$mark"
    echo "-- rows (must still be someone-else):"; rows

    echo "== PHASE B: SELECT restored, healthy transfer repeated"
    "${admin[@]}" -c "GRANT SELECT ON mastra_threads TO factory"
    health health-b
    reset_other
    status=$(call owner-b POST "$owner_path"); show owner-b "$status"
    expect_status "$status" 200 owner-b
    expect_owner_ok owner-b
    echo "-- rows:"; rows

    echo "== PHASE C: column SELECT only on (id, resourceId); the metadata read is the third query"
    reset_other
    "${admin[@]}" -c "REVOKE SELECT ON mastra_threads FROM factory" \
      -c "GRANT SELECT (id, \"resourceId\") ON mastra_threads TO factory"
    mark=$(log_mark)
    health health-c
    status=$(call owner-c POST "$owner_path"); show owner-c "$status"
    expect_status "$status" 500 owner-c
    expect_error owner-c "permission denied for table mastra_threads"
    echo "-- app-role PG statements/errors:"; log_since "$mark"
    echo "-- rows (must still be someone-else):"; rows
    "${admin[@]}" -c "REVOKE SELECT (id, \"resourceId\") ON mastra_threads FROM factory" \
      -c "GRANT SELECT ON mastra_threads TO factory"

    echo "== PHASE D: SELECT kept, UPDATE revoked (reads pass, the owner write fails)"
    reset_other
    "${admin[@]}" -c "REVOKE UPDATE ON mastra_threads FROM factory"
    mark=$(log_mark)
    status=$(call owner-d POST "$owner_path"); show owner-d "$status"
    expect_status "$status" 500 owner-d
    expect_error owner-d "Failed to persist owner for thread: owner-t-other"
    echo "-- app-role PG statements/errors:"; log_since "$mark"
    echo "-- rows (must still be someone-else):"; rows
    "${admin[@]}" -c "GRANT UPDATE ON mastra_threads TO factory"

    echo "== PHASE F: DB trigger fault on owner-t-fault (fixture RAISE 'parity owner fault')"
    status=$(call owner-f POST /api/agent-controller/code/sessions/local/threads/owner-t-fault/owner); show owner-f "$status"
    expect_status "$status" 500 owner-f
    expect_error owner-f "Failed to persist owner for thread: owner-t-fault"
    echo "-- rows (owner-t-fault must be unchanged):"; rows

    echo "== PHASE G: four contending transfers on one thread (per-thread lock serializes them)"
    reset_other
    pids=()
    for i in 1 2 3 4; do
      ( call "contend-$i" POST "$owner_path" >"$LAB/contend-$i.status" ) &
      pids+=("$!")
    done
    wait "${pids[@]}"
    for i in 1 2 3 4; do
      status=$(cat "$LAB/contend-$i.status")
      show "contend-$i" "$status"
      expect_status "$status" 200 "contend-$i"
      expect_owner_ok "contend-$i"
    done
    echo "-- rows (owner-t-other must be local):"; rows
    [[ $("${admin[@]}" -At -c "SELECT metadata->>'ownerId' FROM mastra_threads WHERE id = 'owner-t-other'") == local ]] \
      || { printf 'FAIL contend-rows: owner-t-other is not local\n' >&2; exit 1; }

    echo "== PHASE E: every grant restored, health and healthy transfer"
    health health-e
    reset_other
    status=$(call owner-e POST "$owner_path"); show owner-e "$status"
    expect_status "$status" 200 owner-e
    expect_owner_ok owner-e
    echo "-- rows:"; rows
    echo "ALL PHASES PASSED"
  }
  inner
  exit
fi

app_binary=$(realpath -e -- "${1:?usage: $0 NATIVE_BINARY}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
self=$(realpath -e -- "${BASH_SOURCE[0]}")
[[ -x $app_binary ]] || { printf 'Rust binary is not executable: %s\n' "$app_binary" >&2; exit 2; }
original_app=""
if [[ -n ${SCARLETT_PARITY_ORIGINAL_APP:-} ]]; then
  original_app=$(realpath -e -- "$SCARLETT_PARITY_ORIGINAL_APP")
  [[ -f $original_app/package.json ]] || { printf 'Not an app dir: %s\n' "$original_app" >&2; exit 2; }
  : "${SCARLETT_PARITY_NODE_BIN:?set SCARLETT_PARITY_NODE_BIN to the Node 24 bin dir for the original}"
  PATH="$SCARLETT_PARITY_NODE_BIN:$PATH"
  command -v npm >/dev/null || { printf 'npm not found in %s\n' "$SCARLETT_PARITY_NODE_BIN" >&2; exit 2; }
fi
for tool in bwrap initdb pg_ctl createdb psql curl jq setsid; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
: "${SCARLETT_PARITY_PG_PORT:?set SCARLETT_PARITY_PG_PORT to the isolated PostgreSQL port}"
lab=$(mktemp -d "${TMPDIR:-/tmp}/owner-privilege-fault.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock"
initdb -D "$lab/pgdata" --auth=trust --username=scarlett_boot >/dev/null
printf "log_statement = 'all'\nlog_line_prefix = '%%m user=%%u db=%%d '\n" >> "$lab/pgdata/postgresql.conf"

# The original app writes .mastra and src/mastra/public under its tree; the tree is a private reflink copy, so bind it
# read-write. Its node_modules and sources stay as they are on disk.
bind_app=()
[[ -z $original_app ]] || bind_app=(--bind "$original_app" "$original_app")
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$lab" "$lab" \
  "${bind_app[@]}" --proc /proc --dev /dev \
  --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv LAB "$lab" --setenv ROOT "$root" \
  --setenv BINARY "$app_binary" --setenv SCARLETT_PARITY_PG_PORT "$SCARLETT_PARITY_PG_PORT" \
  --setenv SCARLETT_PARITY_DB "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" \
  --setenv ORIGINAL_APP "$original_app" \
  /bin/bash "$self" --inner
