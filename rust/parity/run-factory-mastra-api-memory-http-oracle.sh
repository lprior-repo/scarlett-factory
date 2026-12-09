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
  stop_app() {
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
  }
  replay() {
    local input=${1:-"$ROOT/factory-mastra-api-memory-inputs.jsonl"}
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      body=$(jq -r '.body // empty' <<<"$line")
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:$status,body:(if $body == "" then null else ($body|fromjson) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$input"
  }
  scoped_state() {
    psql "$database_url" -At -v ON_ERROR_STOP=1 -c "
      SELECT json_build_array(
        (SELECT json_agg(t ORDER BY id) FROM mastra_threads t),
        (SELECT json_agg(m ORDER BY id) FROM mastra_messages m)
      )"
  }

  check_native_write_scope() {
    scoped_state >"$LAB/scoped-before.json"
    replay "$ROOT/factory-mastra-api-memory-scope-inputs.jsonl" >"$LAB/scoped-rejections.jsonl"
    jq -e -s '
      map([.name, .status, .body.error]) == [
        ["reject-thread-ownership-conflict",404,"Session not found"],
        ["reject-cross-resource-message",500,"Thread memory-thread-a not found"],
        ["rollback-batch-on-cross-thread-id-conflict",404,"Session not found"]
      ]' "$LAB/scoped-rejections.jsonl" >/dev/null
    scoped_state >"$LAB/scoped-after.json"
    diff -u "$LAB/scoped-before.json" "$LAB/scoped-after.json"
    printf '%s\n' 'Native memory scope checks: 3 rejected writes, database unchanged'
  }

  for kind in original native; do
    dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    start_app "$kind"
    if [[ $kind == original ]] && ! curl -fsS http://127.0.0.1:4127/api/agents | jq -e 'has("code-agent")' >/dev/null; then
      printf 'The fixture agent code-agent is not registered by src/mastra/index.ts\n' >&2
      return 1
    fi
    replay "$ROOT/factory-mastra-api-memory-inputs.jsonl" >"$LAB/$kind.empty.jsonl"
    psql "$database_url" -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/factory-mastra-api-memory-seed.sh"; factory_mastra_api_memory_seed_sql) >/dev/null
    replay "$ROOT/factory-mastra-api-memory-seeded-inputs.jsonl" >"$LAB/$kind.seeded.jsonl"
    if [[ $kind == native ]]; then
      # The shipped store can reassign message IDs; the native store rejects
      # collisions and rolls back the whole request rather than moving data.
      check_native_write_scope
    fi
    replay "$ROOT/factory-mastra-api-memory-mutation-inputs.jsonl" >"$LAB/$kind.mutations.raw.jsonl"
    if ! jq -e -s 'length == 7 and all(.[]; .status == 200)' "$LAB/$kind.mutations.raw.jsonl" >/dev/null; then
      printf 'Expected seven successful memory mutation cases (%s)\n' "$kind" >&2
      return 1
    fi
    replay "$ROOT/factory-mastra-api-memory-edge-inputs.jsonl" >"$LAB/$kind.edge.raw.jsonl"
    if [[ $kind == original ]]; then printf 'memory mutation success-path cases: %s\n' "$(jq -s '[.[] | select(.status == 200)] | length' "$LAB/$kind.mutations.raw.jsonl")"; fi
    # Normalize generated create-thread timestamps and update-thread timestamps; fixture IDs/message times remain exact.
    jq -cS 'if .name == "create-thread" or .name == "update-thread" then .body |= del(.createdAt,.updatedAt) else . end' "$LAB/$kind.mutations.raw.jsonl" >"$LAB/$kind.mutations.jsonl"
jq -cS 'if (.name | startswith("edge-")) and (.body | type == "object") then .body |= del(.createdAt,.updatedAt) else . end' "$LAB/$kind.edge.raw.jsonl" >"$LAB/$kind.edge.jsonl"
    if [[ $kind == original ]]; then printf 'Normalization: create-thread generated createdAt/updatedAt, and update-thread generated/inherited createdAt/updatedAt are omitted; fixture IDs and save-message createdAt remain exact.\n'; fi
    psql "$database_url" -At -v ON_ERROR_STOP=1 -c "
      SELECT json_build_object(
        'threads', COALESCE((SELECT json_agg(jsonb_build_object('id',id,'resourceId',\"resourceId\",'title',title,'metadata',metadata) ORDER BY id) FROM mastra_threads), '[]'::json),
        'messages', COALESCE((SELECT json_agg(jsonb_build_object('id',id,'threadId',thread_id,'resourceId',\"resourceId\",'content',content,'role',role) ORDER BY id) FROM mastra_messages), '[]'::json),
        'resources', COALESCE((SELECT json_agg(jsonb_build_object('id',id,'workingMemory',\"workingMemory\",'metadata',metadata) ORDER BY id) FROM mastra_resources), '[]'::json)
      )" >"$LAB/$kind.state.json"
    cat "$LAB/$kind.empty.jsonl" "$LAB/$kind.seeded.jsonl" "$LAB/$kind.mutations.jsonl" "$LAB/$kind.edge.jsonl" >"$LAB/$kind.jsonl"
    stop_app
  done
  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl"); then
    printf 'Native Mastra API memory reads or mutations diverged from the shipped original\n' >&2
    return 1
  fi
  if ! diff -u <(jq -cS . "$LAB/original.state.json") <(jq -cS . "$LAB/native.state.json"); then
    printf 'Native Mastra API memory database state diverged from the shipped original\n' >&2
    return 1
  fi
  printf 'memory HTTP oracle cases: %s\n' "$(wc -l <"$LAB/original.jsonl")"
  cat "$LAB/original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-memory-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-memory-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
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
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/run-factory-mastra-api-memory-http-oracle.sh" --inner
fi
