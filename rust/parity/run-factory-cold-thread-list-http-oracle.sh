#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  local kinds=original
  [[ ${ORIGINAL_ONLY:-} == yes ]] || kinds='original native'
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 90))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes RUST_ANYTHING_FALLBACK_LOG="$LAB/fallback.log" \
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
    local input=$1
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      local name method path status
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      local -a args=(-sS --max-time 60 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -ncS --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:$status,body:(if $body == "" then null else ($body|try fromjson catch $body) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or .key == "location" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$input"
  }
  seed() {
    psql "$database_url" -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/transcript-fixtures.sh"; transcript_fixtures_sql)
    psql "$database_url" -Xq -v ON_ERROR_STOP=1 -f "$ROOT/project-storage-fixtures.sql"
    psql "$database_url" -Xq -v ON_ERROR_STOP=1 -f <(. "$ROOT/sql/factory-cold-thread-list-fixtures.sh"; factory_cold_thread_list_fixtures_sql)
  }
  for kind in $kinds; do
    dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start_app "$kind"
    replay "$ROOT/factory-cold-thread-list-empty-inputs.jsonl" >"$LAB/$kind.empty.jsonl"
    stop_app
    seed >/dev/null
    start_app "$kind"
    replay "$ROOT/factory-cold-thread-list-seeded-inputs.jsonl" >"$LAB/$kind.seeded.jsonl"
    replay "$ROOT/factory-cold-thread-list-edge-inputs.jsonl" >"$LAB/$kind.edge.jsonl"
    stop_app
    cat "$LAB/$kind.empty.jsonl" "$LAB/$kind.seeded.jsonl" >"$LAB/$kind.jsonl"
  done
  if [[ ${ORIGINAL_ONLY:-} != yes ]]; then
    diff -u "$ROOT/factory-cold-thread-list-original.jsonl" "$LAB/original.jsonl"
    diff -u "$LAB/original.jsonl" "$LAB/native.jsonl"
    diff -u "$LAB/original.edge.jsonl" "$LAB/native.edge.jsonl"
    [[ -f $LAB/fallback.log && ! -s $LAB/fallback.log ]]
  fi
  printf 'cold session thread list oracle cases: %s\n' "$(wc -l <"$LAB/original.jsonl")" >&2
  printf 'cold session thread list edge cases: %s\n' "$(wc -l <"$LAB/original.edge.jsonl")" >&2
  cat "$LAB/original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:-} LAB=${LAB:?} ROOT=${ROOT:?} ORIGINAL_ONLY=${ORIGINAL_ONLY:-no} run_inner
else
  app=$(realpath -e -- "${1:?usage: run-factory-cold-thread-list-http-oracle.sh SHIPPED_FACTORY_APP [RUST_APP_BINARY]}")
  binary=''
  if [[ -n ${2:-} ]]; then binary=$(realpath -e -- "$2"); fi
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  if [[ -n $binary && ! -x $binary ]]; then printf 'Rust binary is not executable: %s\n' "$binary" >&2; exit 2; fi
  for file in "$app"/.env*; do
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
  trap 'rm -rf -- "$LAB"' EXIT
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/app"
  cp -as -- "$app/." "$LAB/app/"
  app="$LAB/app"
  [[ ! -e $app/.mastra ]] || rm -rf -- "$app/.mastra"
  mkdir -p "$app/.mastra" "$app/src/mastra/public"
  original_only=no
  [[ -n $binary ]] || original_only=yes
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
    --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$app" --setenv BINARY "$binary" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv ORIGINAL_ONLY "$original_only" \
    /bin/bash "$ROOT/run-factory-cold-thread-list-http-oracle.sh" --inner
fi
