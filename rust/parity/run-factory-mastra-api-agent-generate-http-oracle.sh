#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server='' fake='' database_url=postgres://factory@127.0.0.1:${ORACLE_PG_PORT:-54339}/scarlett_rust_parity
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p ${ORACLE_PG_PORT:-54339} -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z ${fake:-} ]] || kill -TERM -- -"$fake" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  start_fake() {
    local kind=$1 deadline=$((SECONDS + 15))
    : >"$LAB/$kind.provider.jsonl"
    setsid env -i PATH="$PATH" HOME="$LAB/home" FAKE_PROVIDER_PORT=4131 \
      FAKE_PROVIDER_LOG="$LAB/$kind.provider.jsonl" "$FAKE_PROVIDER_SERVER" \
      >"$LAB/$kind.provider.log" 2>&1 &
    fake=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4131/health >/dev/null 2>&1 && return
      kill -0 "$fake" || { cat "$LAB/$kind.provider.log" >&2; return 1; }
      sleep .1
    done
    cat "$LAB/$kind.provider.log" >&2
    printf 'Fake provider was not ready (%s)\n' "$kind" >&2
    return 1
  }
  stop_fake() { kill -TERM -- -"$fake" 2>/dev/null || true; wait "$fake" 2>/dev/null || true; fake=''; }
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$LAB/bin:$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=${ORACLE_PG_PORT:-54339} PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only OPENAI_BASE_URL=http://127.0.0.1:4131/v1 OPENAI_API_KEY=oracle \
        ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_API_KEY=oracle \
        PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH="$LAB/bin" HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${ORACLE_PG_PORT:-54339}/scarlett_rust_parity \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        OPENAI_BASE_URL=http://127.0.0.1:4131/v1 OPENAI_API_KEY=oracle \
        ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_API_KEY=oracle PORT=4127 \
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
  replay() {
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      local name method path body status
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      body=$(jq -r '.body // empty' <<<"$line")
      local -a args=(-sS --max-time 30 -N -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        def normalize_string: gsub("[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}";"<uuid>")
          | gsub("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.+-]+Z?";"<timestamp>")
          | gsub("\"date\"[[:space:]]*:[[:space:]]*\"[^\"]*\"";"\"date\":\"<timestamp>\"")
          | gsub("\"(?<timeKey>createdAt|updatedAt|timestamp|startedAt|endedAt)\"[[:space:]]*:[[:space:]]*[0-9]+";"\"\(.timeKey)\":\"<timestamp>\"");
        def norm: if type == "string" then normalize_string elif type == "array" then map(norm) elif type == "object" then with_entries(if .key == "date" and (.value|type) == "string" then .value="<timestamp>" elif (.key|test("^(createdAt|updatedAt|timestamp|startedAt|endedAt)$")) and (.value|type) == "number" then .value="<timestamp>" else .value |= norm end) else . end;
        {name:$name,status:$status,body:(try ($body|fromjson|norm) catch ($body|normalize_string)),headers:($headers|split("\n")|map(sub("\r$";"")|select(test("^[^:]+:"))|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done < "$ROOT/factory-mastra-api-agent-generate-inputs.jsonl"
  }
  local -a kinds=(original native)
  [[ ${ORIGINAL_ONLY:-no} != yes ]] || kinds=(original)
  for kind in "${kinds[@]}"; do
    dropdb -h 127.0.0.1 -p ${ORACLE_PG_PORT:-54339} -U factory --if-exists scarlett_rust_parity
    createdb -h 127.0.0.1 -p ${ORACLE_PG_PORT:-54339} -U factory scarlett_rust_parity
    start_fake "$kind"
    start_app "$kind"
    replay >"$LAB/$kind.jsonl"
    stop_app
    stop_fake
  done
  if [[ ${ORIGINAL_ONLY:-no} != yes ]]; then
    # Node and npm differ by design (the native PATH has neither), so only their probe tokens are masked. The probe
    # is COMMON_BINARIES in @mastra/code-sdk/dist/utils/binaries.js:5-26, consumed by agents/instructions.js:35.
    local probe_norm='walk(if type == "string" then sub("Common binaries: (?<line>[^\n]*)"; "Common binaries: " + (.line | gsub("(?<pre>^|, )(?<tool>node|npm): [^,]*"; "\(.pre)\(.tool): <node-or-npm>"))) else . end)'
    jq -cS "$probe_norm" "$LAB/original.jsonl" | jq -Rsj -f "$ROOT/factory-oracle-mask-ids.jq" >"$LAB/original.normalized.jsonl"
    jq -cS "$probe_norm" "$LAB/native.jsonl" | jq -Rsj -f "$ROOT/factory-oracle-mask-ids.jq" >"$LAB/native.normalized.jsonl"
    diff -u "$LAB/original.normalized.jsonl" "$LAB/native.normalized.jsonl"
    jq -s -cS "[.[] | {method,path,body}] | $probe_norm" "$LAB/original.provider.jsonl" | jq -Rsj -f "$ROOT/factory-oracle-mask-ids.jq" >"$LAB/original.provider.json"
    jq -s -cS "[.[] | {method,path,body}] | $probe_norm" "$LAB/native.provider.jsonl" | jq -Rsj -f "$ROOT/factory-oracle-mask-ids.jq" >"$LAB/native.provider.json"
    diff -u "$LAB/original.provider.json" "$LAB/native.provider.json"
    printf 'Matched %s agent generate/stream HTTP cases and provider requests against the shipped original.\n' \
      "$(jq -s length "$LAB/original.jsonl")"
  else
    jq -c '{name,status,body:(if (.name|startswith("generate-") or startswith("stream-")) and (.body|type=="object") then {text:.body.text,finishReason:.body.finishReason,usage:.body.usage,stepCount:(.body.steps|length)} else .body end)}' "$LAB/original.jsonl"
    printf '%s\n' '--- provider requests (payload contents withheld) ---'
    jq -cS '{method,path,model:.body.model,stream:(.body.stream // false),inputRoles:(.body.input|map(.role)),inputLengths:(.body.input|map(if .content|type=="string" then (.content|length) else null end)),toolCount:(.body.tools|length)}' "$LAB/original.provider.jsonl"
  fi
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} FAKE_PROVIDER_SERVER=${FAKE_PROVIDER_SERVER:?} ORIGINAL_ONLY=${ORIGINAL_ONLY:-no} run_inner
else
  app=${1:?usage: run-factory-mastra-api-agent-generate-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-agent-generate-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP_SOURCE=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  FAKE_PROVIDER_SERVER=$("$ROOT/build-fake-provider.sh")
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  [[ -d $APP_SOURCE/node_modules ]] || { printf 'Missing shipped app dependencies: %s/node_modules\n' "$APP_SOURCE" >&2; exit 2; }
  for file in "$APP_SOURCE"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }; done
  for tool in bwrap initdb pg_ctl createdb dropdb curl jq npm node tar; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  chmod 700 "$LAB"
  trap 'rm -rf -- "$LAB"' EXIT
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/app"
  # Probe names: COMMON_BINARIES (binaries.js:5-26). node/npm are left off the native PATH on purpose; npx is not probed.
  mkdir -p "$LAB/bin"
  for name in python python3 pnpm yarn bun git rg fd fdfind curl wget docker make gcc g++ go rustc cargo; do
    if path=$(type -P "$name"); then ln -s "$path" "$LAB/bin/$name"; fi
  done
  tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
    -cf - -C "$APP_SOURCE" . | tar -xf - -C "$LAB/app"
  mkdir -p "$LAB/app/.mastra"
  ln -s "$APP_SOURCE/node_modules" "$LAB/app/node_modules"
  APP="$LAB/app"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  oracle_status=0
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" \
    --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
    --setenv ORIGINAL_ONLY "${ORIGINAL_ONLY:-no}" \
    /bin/bash "$ROOT/run-factory-mastra-api-agent-generate-http-oracle.sh" --inner || oracle_status=$?
  if [[ -n ${ORACLE_ARTIFACT_DIR:-} ]]; then
    mkdir -p -- "$ORACLE_ARTIFACT_DIR"
    cp -- "$LAB"/*.jsonl "$ORACLE_ARTIFACT_DIR"/
  fi
  exit "$oracle_status"
fi
