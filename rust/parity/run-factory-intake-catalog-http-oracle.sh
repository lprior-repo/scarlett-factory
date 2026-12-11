#!/usr/bin/env bash
set -euo pipefail

run_inner() {
<<<<<<< HEAD
  local database_url=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
=======
  local database_url=postgres://factory@127.0.0.1:$PG_PORT/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
>>>>>>> origin/port/pg-lab-test
  local encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  local server=''
  local inputs="$LAB/intake-inputs.jsonl"
  local baseline="$LAB/intake-baseline.dump"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
<<<<<<< HEAD
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
=======
  createdb -h 127.0.0.1 -p $PG_PORT -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
>>>>>>> origin/port/pg-lab-test
  start_original() {
    local log="$LAB/$1.log" deadline=$((SECONDS + 60))
    env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
      GITHUB_ACCESS_TOKEN=offline-oracle-token DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only \
      PORT=4129 HOST=127.0.0.1 setsid env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4129/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_native() {
    local log="$LAB/$1.log" deadline=$((SECONDS + 30))
    setsid env -i PATH=/nonexistent HOME="$LAB/home" \
<<<<<<< HEAD
      DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
=======
      DATABASE_URL=postgres://factory:factory@127.0.0.1:$PG_PORT/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
>>>>>>> origin/port/pg-lab-test
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
      SCARLETT_PARITY_SOURCE_CONTROL=github SCARLETT_PARITY_INTAKE_FAKE_PROVIDER=yes \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" PORT=4129 \
      "$PROBE" >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4129/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .1
    done
    cat "$log" >&2
    return 1
  }
  stop_app() {
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
  }
  replay() {
    local stage=$1 source_file=${2:-$inputs} line name method path body header status
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      if jq -e 'has("rawBody")' >/dev/null <<<"$line"; then
        body=$(jq -r '.rawBody' <<<"$line")
      else
        body=$(jq -c '.body // empty' <<<"$line")
      fi
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4129$path")
      jq -nc --arg stage "$stage" --arg name "$name" --argjson status "$status" \
        --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {stage:$stage,name:$name,status:$status,
         body:(if $body == "" then null else ($body | fromjson) end),
         headers:($headers | split("\n") | map(sub("\r$"; "") | select(test("^[^:]+:"))
           | capture("^(?<key>[^:]+): *(?<value>.*)$") | .key |= ascii_downcase
           | select(.key == "content-type" or .key == "vary" or (.key | startswith("access-control-")))) | from_entries)}'
    done <"$source_file"
  }
  restore_snapshot() {
<<<<<<< HEAD
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    pg_restore -h 127.0.0.1 -p 54339 -U factory --no-owner --no-privileges -d scarlett_rust_parity "$1"
  }
  sql() {
    psql -h 127.0.0.1 -p 54339 -U factory -d scarlett_rust_parity -X -q -At -F $'\t' -v ON_ERROR_STOP=1 "$@"
=======
    dropdb -h 127.0.0.1 -p $PG_PORT -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    createdb -h 127.0.0.1 -p $PG_PORT -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    pg_restore -h 127.0.0.1 -p $PG_PORT -U factory --no-owner --no-privileges -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} "$1"
  }
  sql() {
    psql -h 127.0.0.1 -p $PG_PORT -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -X -q -At -F $'\t' -v ON_ERROR_STOP=1 "$@"
>>>>>>> origin/port/pg-lab-test
  }
  # Legacy shapes Node's init folds (`intake_settings`) and copies (`intake_source_bindings`).
  seed_legacy() {
    sql <<'SQL'
CREATE TABLE intake_settings (id UUID PRIMARY KEY, org_id TEXT NOT NULL, user_id TEXT NOT NULL, config JSONB NOT NULL, created_at TIMESTAMPTZ NOT NULL, updated_at TIMESTAMPTZ NOT NULL);
CREATE TABLE intake_source_bindings (id UUID PRIMARY KEY, org_id TEXT NOT NULL, integration_id TEXT NOT NULL, source_id TEXT NOT NULL, factory_project_id TEXT NOT NULL, created_by_user_id TEXT, created_at TIMESTAMPTZ NOT NULL, updated_at TIMESTAMPTZ NOT NULL);
INSERT INTO intake_settings VALUES
  ('11111111-1111-4111-8111-111111111111', 'local', 'u1', '{"linear":{"enabled":true,"sourceIds":["a","b"]}}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('22222222-2222-4222-8222-222222222222', 'local', 'u2', '{"linear":{"enabled":false,"sourceIds":["c"]}}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('33333333-3333-4333-8333-333333333333', 'local', 'u3', '{"linear":{"enabled":true,"sourceIds":["b","d"]}}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('44444444-4444-4444-8444-444444444444', 'other', 'u4', '{"linear":{"enabled":true,"sourceIds":["z"]}}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
INSERT INTO intake_source_bindings VALUES
  ('55555555-5555-4555-8555-555555555555', 'local', 'linear', 'a', '00000000-0000-4000-8000-000000000001', 'u1', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z'),
  ('66666666-6666-4666-8666-666666666666', 'local', 'linear', 'b', '00000000-0000-4000-8000-000000000002', NULL, '2026-01-03T00:00:00Z', '2026-01-03T00:00:00Z');
SQL
  }
  # Linked GitHub repositories (alpha is linked to two projects, unlinked is linked to none) and Vanta
  # orgs with the source to select, plus one org that already selects a GitHub repository.
  seed_linked() {
    sql <<'SQL'
DELETE FROM intake_data_migrations;
DELETE FROM intake_org_settings;
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES
  ('f1000000-0000-4000-8000-000000000001', 'local', 'local', 'Linked alpha', '2026-01-01', '2026-01-01'),
  ('f1000000-0000-4000-8000-000000000002', 'local', 'local', 'Linked beta', '2026-01-01', '2026-01-01')
ON CONFLICT (id) DO NOTHING;
INSERT INTO source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) VALUES
  ('f2000000-0000-4000-8000-000000000001', 'github', 'local', 'local', '2001', 'acme', 'Organization', '{}', '2026-01-01 00:00:00+00')
ON CONFLICT (id) DO NOTHING;
INSERT INTO source_control_repositories (id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at) VALUES
  ('f3000000-0000-4000-8000-000000000001', 'f2000000-0000-4000-8000-000000000001', '5001', 'acme/alpha', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000002', 'f2000000-0000-4000-8000-000000000001', '5002', 'acme/beta', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f3000000-0000-4000-8000-000000000003', 'f2000000-0000-4000-8000-000000000001', '5003', 'acme/unlinked', 'main', '{}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00')
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) VALUES
  ('f4000000-0000-4000-8000-000000000001', 'f1000000-0000-4000-8000-000000000001', 'github', 'f2000000-0000-4000-8000-000000000001', 'local', '2026-01-01 00:00:00+00'),
  ('f4000000-0000-4000-8000-000000000002', 'f1000000-0000-4000-8000-000000000002', 'github', 'f2000000-0000-4000-8000-000000000001', 'local', '2026-01-01 00:00:00+00')
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_project_repositories (id, connection_id, repository_id, branch, setup_command, teardown_command, position, in_environment, last_build_status, last_build_error, created_at, updated_at) VALUES
  ('f5000000-0000-4000-8000-000000000001', 'f4000000-0000-4000-8000-000000000001', 'f3000000-0000-4000-8000-000000000001', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f5000000-0000-4000-8000-000000000002', 'f4000000-0000-4000-8000-000000000001', 'f3000000-0000-4000-8000-000000000002', 'main', NULL, NULL, 2, true, 'configured', NULL, '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f5000000-0000-4000-8000-000000000003', 'f4000000-0000-4000-8000-000000000002', 'f3000000-0000-4000-8000-000000000001', 'main', NULL, NULL, 1, true, 'configured', NULL, '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00')
ON CONFLICT (id) DO NOTHING;
INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at) VALUES
  ('f6000000-0000-4000-8000-000000000001', 'local', '{"github":{"enabled":true,"sourceIds":["acme/existing"]}}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f6000000-0000-4000-8000-000000000002', 'vanta-unselected', '{"vanta":{"enabled":true,"sourceIds":null}}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f6000000-0000-4000-8000-000000000003', 'vanta-selected', '{"vanta":{"enabled":true,"sourceIds":["vanta:vulnerabilities"]}}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00'),
  ('f6000000-0000-4000-8000-000000000004', 'vanta-off', '{"vanta":{"enabled":false,"sourceIds":null}}', '2026-01-01 00:00:00+00', '2026-01-01 00:00:00+00');
SQL
  }
  # Ordered, id- and wall-clock-free projection of the intake tables for a byte diff. Every data-migration
  # marker is included: boot and init write the copy-bindings marker and the GitHub/Vanta addSourcesOnce markers.
  dump_state() {
    local tables="'intake_org_settings','intake_source_subscriptions','intake_data_migrations'"
    if [[ $1 == legacy ]]; then tables+=",'intake_settings','intake_source_bindings'"; fi
    sql -c "SELECT table_name, column_name, data_type, is_nullable FROM information_schema.columns WHERE table_schema = 'public' AND table_name IN ($tables) ORDER BY 1, 2" \
      -c "SELECT tablename, indexname, indexdef FROM pg_indexes WHERE schemaname = 'public' AND tablename IN ($tables) ORDER BY 1, 2" \
      -c "SELECT org_id, config::text FROM intake_org_settings ORDER BY 1" \
      -c "SELECT org_id, integration_id, source_id, factory_project_id, coalesce(labels::text, 'NULL'), coalesce(created_by_user_id, 'NULL'), created_at FROM intake_source_subscriptions ORDER BY 1, 2, 3, 4" \
      -c "SELECT name FROM intake_data_migrations ORDER BY 1"
    if [[ $1 == legacy ]]; then
      sql -c "SELECT org_id, user_id, config::text FROM intake_settings ORDER BY 1, 2" \
        -c "SELECT org_id, integration_id, source_id, factory_project_id, coalesce(created_by_user_id, 'NULL'), created_at FROM intake_source_bindings ORDER BY 1, 2, 3, 4"
    fi
  }
  # Cold database: the baseline with the intake tables dropped (legacy seeded when asked), or, for `linked`,
  # the baseline's intake schema with its markers cleared and the source-control links and selections seeded.
  # Both apps start from the identical snapshot; the original's boot init and the native
  # request-time init must produce the same responses and the same ordered state.
  cold_scenario() {
    local name=$1 mode=$2 seed=${3:-drop} snapshot="$LAB/$1.dump" cold_inputs="$LAB/$1-inputs.jsonl"
    grep -E '"name":"(config-read-no-origin|bindings-read)"' "$inputs" >"$cold_inputs"
    restore_snapshot "$baseline"
    if [[ $seed == linked ]]; then
      seed_linked
    else
      sql -c 'DROP TABLE IF EXISTS intake_org_settings, intake_source_subscriptions, intake_data_migrations, intake_settings, intake_source_bindings'
      if [[ $mode == legacy ]]; then seed_legacy; fi
    fi
<<<<<<< HEAD
    pg_dump -h 127.0.0.1 -p 54339 -U factory -Fc -f "$snapshot" scarlett_rust_parity
=======
    pg_dump -h 127.0.0.1 -p $PG_PORT -U factory -Fc -f "$snapshot" ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
>>>>>>> origin/port/pg-lab-test
    restore_snapshot "$snapshot"
    start_original "$name-original"
    replay "$name-original" "$cold_inputs" >"$LAB/$name-original.jsonl"
    stop_app
    dump_state "$mode" >"$LAB/$name-original.state"
    restore_snapshot "$snapshot"
    start_native "$name-native"
    replay "$name-native" "$cold_inputs" >"$LAB/$name-native.jsonl"
    stop_app
    dump_state "$mode" >"$LAB/$name-native.state"
    if ! diff -u <(jq -cS 'del(.stage)' "$LAB/$name-original.jsonl") <(jq -cS 'del(.stage)' "$LAB/$name-native.jsonl") >&2 \
      || ! diff -u "$LAB/$name-original.state" "$LAB/$name-native.state" >&2; then
      printf 'Native cold intake init diverged from the shipped Factory original (%s)\n' "$name" >&2
      return 1
    fi
  }

  printf '%s\n' \
    '{"name":"config-read-no-origin","method":"GET","path":"/web/intake/config"}' \
    '{"name":"config-put-empty","method":"PUT","path":"/web/intake/config","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{}}' \
    '{"name":"config-put-disabled-unknown","method":"PUT","path":"/web/intake/config","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{"not-installed":{"enabled":false,"sourceIds":null}}}' \
    '{"name":"config-put-enabled-unknown","method":"PUT","path":"/web/intake/config","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{"not-installed":{"enabled":true,"sourceIds":null}}}' \
    '{"name":"config-put-malformed","method":"PUT","path":"/web/intake/config","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"rawBody":"not-json"}' \
    '{"name":"bindings-read","method":"GET","path":"/web/intake/bindings"}' \
    '{"name":"binding-put-invalid-json-shape","method":"PUT","path":"/web/intake/bindings","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{"integrationId":"linear"}}' \
    '{"name":"binding-put-unknown-integration","method":"PUT","path":"/web/intake/bindings","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{"integrationId":"linear","sourceId":"source","factoryProjectId":"project","labels":null}}' \
    '{"name":"binding-delete-unknown-integration","method":"DELETE","path":"/web/intake/bindings?integrationId=linear&sourceId=source&factoryProjectId=project","headers":{"Origin":"http://localhost:4173"}}' \
    '{"name":"labels-get","method":"GET","path":"/web/intake/label-routes"}' \
    '{"name":"labels-put","method":"PUT","path":"/web/intake/label-routes","headers":{"Origin":"http://localhost:4173","Content-Type":"application/json"},"body":{}}' \
    '{"name":"sources-read","method":"GET","path":"/web/intake/sources"}' \
    '{"name":"sources-filtered-empty","method":"GET","path":"/web/intake/sources?integrationId=not-installed"}' \
    '{"name":"items-read-no-cursor","method":"GET","path":"/web/intake/items"}' \
    '{"name":"items-read-invalid-cursor","method":"GET","path":"/web/intake/items?cursor=not-base64-json"}' \
    '{"name":"config-read-foreign-origin","method":"GET","path":"/web/intake/config","headers":{"Origin":"https://example.com"}}' \
    '{"name":"bindings-read-foreign-origin","method":"GET","path":"/web/intake/bindings","headers":{"Origin":"https://example.com"}}' \
    '{"name":"sources-read-foreign-origin","method":"GET","path":"/web/intake/sources","headers":{"Origin":"https://example.com"}}' \
    '{"name":"items-read-foreign-origin","method":"GET","path":"/web/intake/items?cursor=not-base64-json","headers":{"Origin":"https://example.com"}}' \
    '{"name":"labels-get-foreign-origin","method":"GET","path":"/web/intake/label-routes","headers":{"Origin":"https://example.com"}}' \
    '{"name":"labels-put-foreign-origin","method":"PUT","path":"/web/intake/label-routes","headers":{"Origin":"https://example.com","Content-Type":"application/json"},"body":{}}' \
    >"$inputs"

  start_original original
  curl -fsS --max-time 10 http://127.0.0.1:4129/web/intake/config >/dev/null
<<<<<<< HEAD
  pg_dump -h 127.0.0.1 -p 54339 -U factory -Fc -f "$baseline" scarlett_rust_parity
=======
  pg_dump -h 127.0.0.1 -p $PG_PORT -U factory -Fc -f "$baseline" ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
>>>>>>> origin/port/pg-lab-test
  replay original >"$LAB/original.jsonl"
  stop_app
  restore_snapshot "$baseline"
  start_native native
  replay native >"$LAB/native.jsonl"
  stop_app
  if ! diff -u <(jq -cS 'del(.stage)' "$LAB/original.jsonl") <(jq -cS 'del(.stage)' "$LAB/native.jsonl") >&2; then
    printf 'Native intake HTTP diverged from the shipped Factory original\n' >&2
    return 1
  fi
  cold_scenario plain plain
  cold_scenario legacy legacy
  cold_scenario linked plain linked
  cat "$LAB/original.jsonl" "$LAB/plain-original.jsonl" "$LAB/legacy-original.jsonl" "$LAB/linked-original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} LAB=${LAB:?} PROBE=${PROBE:?} run_inner
else
  app=${1:?usage: run-factory-intake-catalog-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  probe=${2:?usage: run-factory-intake-catalog-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app")
  PROBE=$(realpath -e -- "$probe")
  [[ -x $PROBE ]] || { echo "Rust binary is not executable: $PROBE" >&2; exit 2; }
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { echo "Refusing runtime env file: $file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb pg_dump pg_restore psql curl jq npm node; do
    command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
  done
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  printf 'Oracle scratch: %s\n' "$LAB" >&2
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/home/gh"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
    --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$APP/.mastra" \
    --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv PROBE "$PROBE" --setenv LAB "$LAB" \
    --setenv ROOT "$ROOT" /bin/bash "$ROOT/run-factory-intake-catalog-http-oracle.sh" --inner
fi
