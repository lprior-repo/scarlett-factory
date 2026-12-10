#!/usr/bin/env bash
PG_PORT=${SCARLETT_PARITY_PG_PORT:-54339}
set -euo pipefail
run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:$PG_PORT/scarlett_rust_parity
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $PG_PORT -k $PGSOCK" -l "$LAB/pg.log" start >/dev/null
  pg_ctl -D "$LAB/pgdata" status >/dev/null || { echo "own Postgres is not running; aborting" >&2; exit 1; }
  local server='' database_url=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() { [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true; pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p $PG_PORT -U factory scarlett_rust_parity
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$PG_PORT PGUSER=factory DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=oracle-local-only PORT=4129 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL=postgres://factory:factory@127.0.0.1:$PG_PORT/scarlett_rust_parity SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4129 "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4129/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2; return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }
  raw_head() {
    local path=$1 body=$2; shift 2
    local request="HEAD $path HTTP/1.1"$'\r\n'"Host: 127.0.0.1:4129"$'\r\n'"Connection: close"$'\r\n' header sep
    for header in "$@"; do request+="$header"$'\r\n'; done
    request+=$'\r\n'"$body"
    exec 3<>/dev/tcp/127.0.0.1/4129
    printf '%s' "$request" >&3
    timeout 10 cat <&3 >"$LAB/raw"
    exec 3>&-
    sep=$(LC_ALL=C grep -abm1 $'^\r$' "$LAB/raw" | cut -d: -f1)
    head -c $((sep + 2)) "$LAB/raw" >"$LAB/headers"
    tail -c +$((sep + 3)) "$LAB/raw" >"$LAB/body"
    head -n1 "$LAB/raw" | tr -d '\r' | cut -d' ' -f2
  }
  replay() {
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      local name method path body status
      name=$(jq -r '.name' <<<"$line"); method=$(jq -r '.method' <<<"$line"); path=$(jq -r '.path' <<<"$line"); body=$(jq -r '.body // empty' <<<"$line")
      : >"$LAB/body"
      local header
      local -a hdrs=()
      while IFS= read -r -d '' header; do hdrs+=("$header"); done < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      if [[ $method == HEAD ]]; then
        status=$(raw_head "$path" "$body" "${hdrs[@]}")
      else
        local -a args=(-sS --max-time 10 -D "$LAB/headers" -w '%{http_code}' -X "$method" -o "$LAB/body")
        for header in "${hdrs[@]}"; do args+=(-H "$header"); done
        [[ -z $body ]] || args+=(--data-binary "$body")
        status=$(curl "${args[@]}" "http://127.0.0.1:4129$path")
      fi
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '{name:$name,status:$status,body:(if $body == "" then null else ($body|fromjson? // $body) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or .key == "content-length" or .key == "transfer-encoding" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$ROOT/factory-mastra-api-gate-inputs.jsonl"
  }
  start_app original
  replay >"$LAB/original.jsonl"
  stop_app
  dropdb -h 127.0.0.1 -p $PG_PORT -U factory scarlett_rust_parity
  createdb -h 127.0.0.1 -p $PG_PORT -U factory scarlett_rust_parity
  start_app native
  replay >"$LAB/native.jsonl"
  stop_app
  diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl")
  cat "$LAB/original.jsonl"
}
if [[ ${1:-} == --inner ]]; then APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner; else
  app=$(realpath -e -- "${1:?usage: run-factory-mastra-api-gate-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}"); binary=$(realpath -e -- "${2:?usage: run-factory-mastra-api-gate-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P); [[ -x $binary ]] || exit 2
  for file in "$app"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || exit 2; done
  for tool in bwrap initdb pg_ctl createdb dropdb curl jq npm node; do command -v "$tool" >/dev/null || exit 2; done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  # Postgres rejects Unix socket paths over 107 bytes; the lab path under the replay HOME is too long.
  PGSOCK=$(mktemp -d /tmp/pgs.XXXXXX); chmod 700 "$PGSOCK"; trap 'rm -rf "$PGSOCK"' EXIT
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX"); chmod 700 "$LAB"; mkdir -p "$LAB/home" "$LAB/mastra"; initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" --bind "$PGSOCK" "$PGSOCK" --bind "$LAB/mastra" "$app/.mastra" --proc /proc --dev /dev --setenv PATH "$PATH" --setenv PG_PORT "$PG_PORT" --setenv PGSOCK "$PGSOCK" --setenv HOME "$LAB/home" --setenv APP "$app" --setenv BINARY "$binary" --setenv LAB "$LAB" --setenv ROOT "$ROOT" /bin/bash "$ROOT/run-factory-mastra-api-gate-http-oracle.sh" --inner
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-mastra-api-gate.XXXXXX"); chmod 700 "$LAB"; mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"; initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$app/.mastra" --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$app" --setenv BINARY "$binary" --setenv LAB "$LAB" --setenv ROOT "$ROOT" /bin/bash "$ROOT/run-factory-mastra-api-gate-http-oracle.sh" --inner
fi
