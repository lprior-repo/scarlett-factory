#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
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
    printf 'Factory server was not ready (%s)\n' "$kind" >&2
    return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }
  state_dump() {
    psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XAtq -v ON_ERROR_STOP=1 <<'SQL'
SELECT jsonb_build_object(
  'promptBlocks', COALESCE((SELECT jsonb_agg((to_jsonb(p)-'activeVersionId'-'createdAt'-'updatedAt'-'createdAtZ'-'updatedAtZ') || jsonb_build_object('activeVersionNumber',v."versionNumber") ORDER BY p.id) FROM mastra_prompt_blocks p LEFT JOIN mastra_prompt_block_versions v ON v.id=p."activeVersionId"),'[]'::jsonb),
  'promptBlockVersions', COALESCE((SELECT jsonb_agg(to_jsonb(v)-'id'-'createdAt'-'createdAtZ' ORDER BY v."blockId",v."versionNumber") FROM mastra_prompt_block_versions v),'[]'::jsonb),
  'scorers', COALESCE((SELECT jsonb_agg((to_jsonb(s)-'activeVersionId'-'createdAt'-'updatedAt'-'createdAtZ'-'updatedAtZ') || jsonb_build_object('activeVersionNumber',v."versionNumber") ORDER BY s.id) FROM mastra_scorer_definitions s LEFT JOIN mastra_scorer_definition_versions v ON v.id=s."activeVersionId"),'[]'::jsonb),
  'scorerVersions', COALESCE((SELECT jsonb_agg(to_jsonb(v)-'id'-'createdAt'-'createdAtZ' ORDER BY v."scorerDefinitionId",v."versionNumber") FROM mastra_scorer_definition_versions v),'[]'::jsonb)
)::text;
SQL
  }
  replay() {
    local input=${1:-$ROOT/factory-mastra-api-stored-resources-inputs.jsonl}
    : >"$LAB/mutations"
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      body=$(jq -r '.body // empty' <<<"$line")
      if [[ $path == *'@latest'* ]]; then
        local resource_id version_table parent_column
        resource_id=$(cut -d/ -f5 <<<"$path")
        if [[ $path == /api/stored/prompt-blocks/* ]]; then
          version_table=mastra_prompt_block_versions
          parent_column=blockId
        elif [[ $path == /api/stored/scorers/* ]]; then
          version_table=mastra_scorer_definition_versions
          parent_column=scorerDefinitionId
        else
          printf 'Unexpected version placeholder path: %s\n' "$path" >&2
          return 2
        fi
        [[ $resource_id =~ ^[[:alnum:]_-]+$ ]] || { printf 'Unsafe resource id in test path: %s\n' "$resource_id" >&2; return 2; }
        version=$(psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XAtq -v ON_ERROR_STOP=1 -c "SELECT id FROM $version_table WHERE \"$parent_column\"='$resource_id' ORDER BY \"versionNumber\" DESC LIMIT 1")
        path=${path//@latest/$version}
      fi
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        def norm: walk(if type == "string" and test("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";"i") then "<uuid>" elif type == "string" and test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T") then "<timestamp>" else . end);
        {name:$name,status:$status,body:(if $body == "" then null else (try ($body|fromjson|norm) catch $body) end),headers:($headers|split("\n")|map(sub("\r$";"")|select(test("^[^:]+:"))|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
      if (( status < 400 )) && [[ $method == POST || $method == PATCH || $method == DELETE || $method == PUT ]]; then state_dump >>"$LAB/mutations"; fi
    done <"$input"
  }
  for kind in original native; do
    dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    start_app "$kind"
    replay >"$LAB/$kind.jsonl"
    stop_app
    cp "$LAB/mutations" "$LAB/$kind.mutations"
  done
  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl") \
      || ! diff -u <(jq -cS . "$LAB/original.mutations") <(jq -cS . "$LAB/native.mutations"); then
    printf 'Native stored-resource HTTP/storage behavior diverged from shipped original\n' >&2
    return 1
  fi
  cat "$LAB/original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-stored-resources-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-stored-resources-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }; done
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" \
    --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/run-factory-mastra-api-stored-resources-http-oracle.sh" --inner
fi
