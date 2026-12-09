#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -f ${SCARLETT_PARITY_DB:-scarlett_rust_parity} 2>/dev/null || true
  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT

  start_app() {
    local kind=$1 scenario=$2 log="$LAB/$1-$2.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 \
        MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    printf 'Factory server was not ready (%s/%s)\n' "$kind" "$scenario" >&2
    return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }
  replay() {
    local first_route_id='' second_route_id='' first_route_revision=''
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line"); method=$(jq -r '.method' <<<"$line"); path=$(jq -r '.path' <<<"$line"); body=$(jq -r '.body // empty' <<<"$line")
      path=${path//'{first_route_id}'/$first_route_id}; path=${path//'{second_route_id}'/$second_route_id}; path=${path//'{first_route_revision}'/$first_route_revision}
      body=${body//'{first_route_id}'/$first_route_id}; body=${body//'{second_route_id}'/$second_route_id}; body=${body//'{first_route_revision}'/$first_route_revision}
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      if [[ $method == POST && $path != */reorder ]]; then
        created=$(jq -r '.intakeRoute.id // empty' "$LAB/body" 2>/dev/null || true)
        if [[ -n $created && -z $first_route_id ]]; then first_route_id=$created
        elif [[ -n $created && -z $second_route_id ]]; then second_route_id=$created; fi
      fi
      # Track the first route's latest revision from any response that carries it.
      revision=$(jq -r --arg id "$first_route_id" 'if .intakeRoute.id == $id then (.intakeRoute.revision // empty) else empty end' "$LAB/body" 2>/dev/null || true)
      if [[ -n $revision ]]; then first_route_revision=$revision; fi
      jq -nSc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:$status,body:(if $body == "" then null else ($body|(try fromjson catch $body)|if type == "object" and has("intakeRoutes") then .intakeRoutes|=map({id:.id,name:.name,target:.target}) else . end) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$ROOT/factory-rule-ingestion-inputs.jsonl"
  }
  dump_rows() {
    local table=$1 where=$2 file=$3 order=${4:-id}
    if [[ -n "$where" ]]; then
      psql -q -t -A -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        -c "SELECT $table.* FROM $table WHERE $where ORDER BY $table.factory_project_id, $table.$order;" > "$file"
    else
      psql -q -t -A -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        -c "SELECT $table.* FROM $table ORDER BY $table.factory_project_id, $table.$order;" > "$file"
    fi
  }
  # Generated ids and timestamps differ per run; number ids by first appearance and mask timestamps.
  normalize() {
    awk '{
      out = ""; line = $0
      while (match(line, /[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}/)) {
        id = substr(line, RSTART, RLENGTH)
        if (!(id in ids)) ids[id] = "<uuid-" (++count) ">"
        out = out substr(line, 1, RSTART - 1) ids[id]; line = substr(line, RSTART + RLENGTH)
      }
      out = out line
      gsub(/[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9:.]+(Z|[+-][0-9]{2}(:?[0-9]{2})?)/, "<timestamp>", out)
      print out
    }' "$1"
  }
  for scenario in default; do
    # Run migrations by starting and stopping the original app briefly
    echo "$scenario: running migrations" >&2
    start_app original "$scenario"
    stop_app
    psql -q -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      -c "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES
         ('a1000000-0000-4000-8000-000000000001', 'local', 'local', 'Rule Test Project', '2026-01-01', '2026-01-01'),
         ('a1000000-0000-4000-8000-000000000002', 'local', 'local', 'Second Project', '2026-01-01', '2026-01-01');"
    psql -q -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      -c "INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
         VALUES
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'backlog', 'Backlog', 0, 1, 'local', '2026-01-01', 'local', '2026-01-01'),
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'Work', 1, 1, 'local', '2026-01-01', 'local', '2026-01-01');"
    psql -q -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      -c "INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, next_phases, tools)
         VALUES
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'backlog', 'todo', 0, 'Todo', 'resting', '[]', '[]'),
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'backlog', 'review', 1, 'Review', 'working', '[]', '[]'),
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'backlog', 'done', 2, 'Done', 'terminal', '[]', '[]'),
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'intake', 0, 'Intake', 'resting', '[]', '[]'),
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'pr-review', 1, 'PR review', 'working', '[]', '[]'),
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'done', 2, 'Done', 'terminal', '[]', '[]'),
         (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'canceled', 3, 'Canceled', 'terminal', '[]', '[]');"
    for kind in original native; do
      echo "$scenario: starting $kind" >&2
      start_app "$kind" "$scenario"
      replay > "$LAB/$kind-$scenario.jsonl" 2>&1
      stop_app
      dump_rows "factory_intake_routes" "factory_project_id = 'a1000000-0000-4000-8000-000000000001'" "$LAB/$kind-routes.sql" position
      # Reset the seeded-defaults manifest with the routes: a lock row left behind would
      # (correctly) stop the next app from re-seeding defaults it believes the user deleted.
      psql -q -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        -c "DELETE FROM factory_intake_routes WHERE factory_project_id IN ('a1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000002');" \
        -c "DELETE FROM factory_intake_route_locks WHERE factory_project_id IN ('a1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000002');"
    done
    echo "$scenario: diffing responses" >&2
    for f in original-$scenario.jsonl native-$scenario.jsonl original-routes.sql native-routes.sql; do normalize "$LAB/$f" > "$LAB/$f.norm"; done
    diff -u "$LAB/original-$scenario.jsonl.norm" "$LAB/native-$scenario.jsonl.norm" | tee "$LAB/$scenario-diff.txt"
    diff -u "$LAB/original-routes.sql.norm" "$LAB/native-routes.sql.norm" | tee "$LAB/$scenario-routes-diff.txt"
    if [[ -s "$LAB/$scenario-diff.txt" ]]; then
      echo "$scenario: RESPONSES DIFFER" >&2
      cat "$LAB/$scenario-diff.txt"
      exit 1
    fi
    if [[ -s "$LAB/$scenario-routes-diff.txt" ]]; then
      echo "$scenario: ROUTES DIFFER" >&2
      cat "$LAB/$scenario-routes-diff.txt"
      exit 1
    fi
    echo "$scenario: PASS" >&2
  done
  cat "$LAB/original-default.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-rule-ingestion-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-rule-ingestion-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app"); BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }; done
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX"); chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  cp "$ROOT/factory-rule-ingestion-inputs.jsonl" "$LAB/rule-ingestion-inputs.jsonl"
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/run-factory-rule-ingestion-http-oracle.sh" --inner
fi
