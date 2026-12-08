#!/usr/bin/env bash
# Original/native parity for STT success paths and realtime minting. Both apps run in a network
# namespace with a fake STT/realtime upstream; the original's provider hosts are rewritten to it
# by factory-voice-fetch-shim.cjs, the native client by SCARLETT_PARITY_STT_BASE_<PROVIDER>.
# Responses and every outbound request (method, path, query, authorization, content-type, body)
# must match exactly.
set -euo pipefail

# provider|host|base-path (the code-sdk stt-registry.js base, with its host rewritten)
PROVIDER_BASES='
OPENAI|api.openai.com|/v1
GROQ|api.groq.com|/openai/v1
DEEPGRAM|api.deepgram.com|/v1
MISTRAL|api.mistral.ai|/v1
ALIBABA|dashscope-intl.aliyuncs.com|/compatible-mode/v1
ALIBABA_CN|dashscope.aliyuncs.com|/compatible-mode/v1
SCALEWAY|api.scaleway.ai|/v1
NVIDIA|integrate.api.nvidia.com|/v1
NEARAI|cloud-api.near.ai|/v1
EVROC|models.think.evroc.com|/v1
'

run_inner() {
  local server='' fake=''
  local pg_port=${SCARLETT_PARITY_PG_PORT:-54339}
  local database_url=postgres://factory:factory@127.0.0.1:$pg_port/scarlett_rust_parity
  local encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  local fake_origin=http://127.0.0.1:$FAKE_PORT
  local host_map='' native_env=() line name provider host base
  while IFS='|' read -r provider host base; do
    [[ -n $provider ]] || continue
    host_map+="${host_map:+,}$host=$fake_origin/$host"
    native_env+=("SCARLETT_PARITY_STT_BASE_$provider=$fake_origin/$host$base")
  done <<<"$PROVIDER_BASES"
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $pg_port -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z ${fake:-} ]] || kill -TERM "$fake" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p $pg_port -U factory scarlett_rust_parity

  start_fake() {
    local phase=$1
    : >"$LAB/outbound-$phase.jsonl"
    node "$ROOT/factory-voice-fake-stt-server.mjs" "$FAKE_PORT" "$LAB/outbound-$phase.jsonl" >"$LAB/fake-$phase.log" 2>&1 &
    fake=$!
    local deadline=$((SECONDS + 15))
    until curl -s --max-time 1 -o /dev/null "$fake_origin/"; do
      (( SECONDS < deadline )) || { cat "$LAB/fake-$phase.log" >&2; return 1; }
      sleep .2
    done
  }
  stop_fake() {
    kill -TERM "$fake" 2>/dev/null || true
    wait "$fake" 2>/dev/null || true
    fake=''
  }

  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$pg_port PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only \
        GITHUB_ACCESS_TOKEN=oracle-status-only \
        NODE_OPTIONS="--require $ROOT/factory-voice-fetch-shim.cjs" FAKE_HOST_MAP="$host_map" \
        PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL="$database_url" \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        SCARLETT_PARITY_ABSENT_INTEGRATION_STATUS=yes SCARLETT_PARITY_SOURCE_CONTROL=github \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only \
        "${native_env[@]}" PORT=4127 "$CANDIDATE" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    printf '%s server did not become ready within 60 seconds\n' "$kind" >&2
    cat "$log" >&2
    return 1
  }
  seed_fixtures() {
    psql -X -q -v ON_ERROR_STOP=1 "$database_url" -f "$ROOT/factory-voice-transcribe-outbound-fixtures.sql" >/dev/null
  }
  stop_app() {
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
  }
  capture() {
    local phase=$1 line name method path header status request_body
    local -a args
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      args=(-sS --max-time 20 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      if jq -e 'has("body")' <<<"$line" >/dev/null; then
        request_body=$(jq -r '.body' <<<"$line")
        args+=(--data-binary "$request_body")
      fi
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -nc --arg name "$name" --argjson status "$status" \
        --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {
          name: $name,
          status: $status,
          body: (if $body == "" then null else (try ($body | fromjson) catch $body) end),
          headers: ($headers | split("\n") | map(
            sub("\r$"; "") | select(test("^[^:]+:"))
            | capture("^(?<key>[^:]+): *(?<value>.*)$")
            | .key |= ascii_downcase
            | select(.key == "content-type" or .key == "vary" or (.key | startswith("access-control-")))
          ) | from_entries)
        }' >>"$LAB/$phase.jsonl"
    done <"$ROOT/factory-voice-transcribe-outbound-inputs.jsonl"
  }

  start_fake original
  start_app original
  seed_fixtures
  capture original
  stop_app
  stop_fake
  dropdb -h 127.0.0.1 -p $pg_port -U factory scarlett_rust_parity
  createdb -h 127.0.0.1 -p $pg_port -U factory scarlett_rust_parity
  start_fake native
  start_app native
  seed_fixtures
  capture native
  stop_app
  stop_fake

  local count
  count=$(wc -l <"$ROOT/factory-voice-transcribe-outbound-inputs.jsonl")
  # Success paths must actually succeed in the original, or the comparison proves nothing.
  if jq -e 'select(.name | test("transcribe|live-session")) | select(.status != 200)' "$LAB/original.jsonl" >/dev/null; then
    printf 'Original success case did not return 200. Oracle data: %s\n' "$LAB" >&2
    return 1
  fi
  if ! diff -u <(jq -S -c . "$LAB/original.jsonl" | sort) <(jq -S -c . "$LAB/native.jsonl" | sort); then
    printf 'Original/native voice transcribe response mismatch. Oracle data: %s\n' "$LAB" >&2
    return 1
  fi
  if ! diff -u <(jq -c . "$LAB/outbound-original.jsonl") <(jq -c . "$LAB/outbound-native.jsonl"); then
    printf 'Original/native outbound provider request mismatch. Oracle data: %s\n' "$LAB" >&2
    return 1
  fi
  printf 'Exact original/native voice transcribe parity: %s/%s responses and %s outbound requests matched.\n' \
    "$count" "$count" "$(wc -l <"$LAB/outbound-original.jsonl")"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} CANDIDATE=${CANDIDATE:?} LAB=${LAB:?} ROOT=${ROOT:?} FAKE_PORT=${FAKE_PORT:?} run_inner
else
  app=${1:?usage: run-factory-voice-transcribe-outbound-oracle.sh SHIPPED_FACTORY_APP NATIVE_RUST_BINARY}
  candidate=${2:?usage: run-factory-voice-transcribe-outbound-oracle.sh SHIPPED_FACTORY_APP NATIVE_RUST_BINARY}
  APP=$(realpath -e -- "$app")
  CANDIDATE=$(realpath -e -- "$candidate")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq npm node; do
    command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
  done
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-voice-outbound-oracle.XXXXXX")
  printf 'Oracle scratch: %s\n' "$LAB" >&2
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
    --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" \
    --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$APP" --setenv CANDIDATE "$CANDIDATE" \
    --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv SCARLETT_PARITY_PG_PORT "${SCARLETT_PARITY_PG_PORT:-54339}" \
    --setenv FAKE_PORT "${SCARLETT_PARITY_FAKE_PORT:-4131}" \
    /bin/bash "$ROOT/run-factory-voice-transcribe-outbound-oracle.sh" --inner
fi
