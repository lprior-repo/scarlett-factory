#!/usr/bin/env bash
set -euo pipefail

run_inner() {
<<<<<<< HEAD
  # The drift check imports the lab app, so it runs here inside the network-less sandbox, never on the host.
  TMPDIR=$LAB node "$ROOT/generate-mastra-listing.mjs" --lab "$APP" --check || { printf 'Listing snapshot drifted from the lab app\n' >&2; exit 2; }
  local server='' database_url=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
=======
  local server='' database_url=postgres://factory@127.0.0.1:54339/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
>>>>>>> origin/port/pg-lab-test
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p 54339 -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PROBE_PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      # Native probes Common binaries on the same effective PATH npm gives the original's children (NATIVE_PATH).
<<<<<<< HEAD
      # The original runs under `npm --prefix "$APP"`, so its process.cwd() is $APP; native matches it.
      setsid env -C "$APP" -i PATH="$NATIVE_PATH" HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
=======
      setsid env -i PATH="$NATIVE_PATH" HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
>>>>>>> origin/port/pg-lab-test
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 \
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
  version_id() {
    psql -h 127.0.0.1 -p 54339 -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XAtq -v ON_ERROR_STOP=1 \
      -c 'SELECT id FROM mastra_agent_versions WHERE "agentId"='"'oracle-agent'"' ORDER BY "versionNumber" '"$1"' LIMIT 1'
  }
  replay() {
    local input="$ROOT/factory-mastra-api-agents-inputs.jsonl"
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      [[ $path != *'@latest'* ]] || path=${path//@latest/$(version_id DESC)}
      [[ $path != *'@first'* ]] || path=${path//@first/$(version_id ASC)}
      body=$(jq -r '.body // empty' <<<"$line")
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        def norm: walk(if type == "string" and test("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";"i") then "<uuid>" elif type == "string" and test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T") then "<timestamp>" else . end);
        {name:$name,status:$status,body:(if $body == "" then null else (try ($body|fromjson|norm) catch $body) end),headers:($headers|split("\n")|map(sub("\r$";"")|select(test("^[^:]+:"))|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$input"
  }
  for kind in original native; do
    dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    createdb -h 127.0.0.1 -p 54339 -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    start_app "$kind"
    replay >"$LAB/$kind.jsonl"
    stop_app
  done
  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl"); then
    printf 'Native Mastra agent/tool HTTP diverged from the shipped original\n' >&2
    return 1
  fi
  cat "$LAB/original.jsonl"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-agents-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-agents-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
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
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/probe-bin"
  cmp -s "$APP/node_modules/@mastra/core/dist/provider-registry.json" "$ROOT/factory-mastra-provider-registry.json" \
    || { printf 'Lab provider registry differs from the vendored registry: %s\n' "$APP" >&2; exit 2; }
  # Common binaries are probed with `which` on PATH. Each probed tool the host has is linked into probe-bin, which
  # precedes the host PATH, so both sides resolve every probed name exactly as the host does. npm is left out: its shim derives its lib dir from $0, so a link here breaks it; the host PATH resolves it identically. npm prepends the app's
  # node_modules/.bin and node's directory for its children; NATIVE_PATH is that same effective PATH for native.
  for name in python python3 node pnpm yarn bun git rg fd fdfind curl wget docker make gcc g++ go rustc cargo which; do
    real=$(type -P "$name") || continue
    ln -s "$real" "$LAB/probe-bin/$name"
  done
  PROBE_PATH="$LAB/probe-bin:$PATH"
  NATIVE_PATH="$APP/node_modules/.bin:$PROBE_PATH"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv PROBE_PATH "$PROBE_PATH" --setenv NATIVE_PATH "$NATIVE_PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/run-factory-mastra-api-agents-http-oracle.sh" --inner
fi
