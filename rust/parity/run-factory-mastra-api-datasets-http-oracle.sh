#!/usr/bin/env bash
set -euo pipefail
PG_PORT=${SCARLETT_PARITY_PG_PORT:?set SCARLETT_PARITY_PG_PORT to a free port}

run_inner() {
  local server='' fake='' database_url=postgres://factory@127.0.0.1:$PG_PORT/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $PG_PORT -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p "$PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  start_fake() {
    local deadline=$((SECONDS + 15))
    : >"$LAB/fake.provider.jsonl"
    setsid env -i PATH="$PATH" HOME="$LAB/home" FAKE_PROVIDER_PORT=4131 \
      FAKE_PROVIDER_LOG="$LAB/fake.provider.jsonl" "$FAKE_PROVIDER_SERVER" \
      >"$LAB/fake.provider.log" 2>&1 &
    fake=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4131/health >/dev/null 2>&1 && return
      kill -0 "$fake" || { cat "$LAB/fake.provider.log" >&2; return 1; }
      sleep .1
    done
    printf 'Fake provider was not ready\n' >&2
    return 1
  }
  stop_fake() { kill -TERM -- -"$fake" 2>/dev/null || true; wait "$fake" 2>/dev/null || true; fake=''; }
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$PG_PORT PGUSER=factory \
        DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        MASTRA_GATEWAY_API_KEY=oracle MASTRA_GATEWAY_URL=http://127.0.0.1:4131 GOOGLE_API_KEY=oracle GOOGLE_BASE_URL=http://127.0.0.1:4131/v1beta \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only OPENAI_BASE_URL=http://127.0.0.1:4131/v1 OPENAI_API_KEY=oracle DEEPSEEK_BASE_URL=http://127.0.0.1:4131/v1 DEEPSEEK_API_KEY=oracle ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_API_KEY=oracle PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:$PG_PORT/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        MASTRA_GATEWAY_API_KEY=oracle MASTRA_GATEWAY_URL=http://127.0.0.1:4131 GOOGLE_API_KEY=oracle GOOGLE_BASE_URL=http://127.0.0.1:4131/v1beta \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= OPENAI_BASE_URL=http://127.0.0.1:4131/v1 OPENAI_API_KEY=oracle DEEPSEEK_BASE_URL=http://127.0.0.1:4131/v1 DEEPSEEK_API_KEY=oracle ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1 ANTHROPIC_API_KEY=oracle PORT=4127 \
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
    local input="$ROOT/factory-mastra-api-datasets-inputs.jsonl"
    local dataset_id='' item_id='' purge_item_id='' result_id='' version='' batch_item_id='' line name method path body status
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line" | sed "s/@datasetId/$dataset_id/g; s/@itemId/$item_id/g; s/@purgeItemId/$purge_item_id/g; s/@resultId/$result_id/g; s/@version/$version/g")
      body=$(jq -r '.body // empty' <<<"$line" | sed "s/@batchItemId/$batch_item_id/g; s/@itemId/$item_id/g")
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$line")
      [[ -z $body ]] || args+=(--data-binary "$body")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      if (( status >= 400 )); then printf 'oracle case %s: %s %s -> %s (%s)\n' "$name" "$method" "$path" "$status" "$(tr -d '\n' < "$LAB/body")" >&2; fi
      if [[ $name == datasets-create ]]; then dataset_id=$(jq -r '.id' "$LAB/body"); fi
      if [[ $name == datasets-add-purge-item ]]; then purge_item_id=$(jq -r '.id' "$LAB/body"); fi
      if [[ $name == datasets-add-item ]]; then item_id=$(jq -r '.id' "$LAB/body"); version=$(jq -r '.datasetVersion' "$LAB/body"); fi
      if [[ $name == experiment-result-submit ]]; then result_id=$(jq -r '.id' "$LAB/body"); fi
      if [[ $name == datasets-batch-add ]]; then batch_item_id=$(jq -r '.items[0].id' "$LAB/body"); fi
      if [[ $name == datasets-experiment-create-only || $name == datasets-experiment-create-only-idempotent ]]; then
        jq -e '.experimentId == "oracle-experiment"' "$LAB/body" >/dev/null || { printf 'Create-only experiment failed: %s\n' "$(cat "$LAB/body")" >&2; return 1; }
      fi
      if [[ $name == datasets-experiments-after-create || $name == experiments-after-create ]]; then
        jq -e '.pagination.total == 1 and .experiments[0].id == "oracle-experiment"' "$LAB/body" >/dev/null || { printf 'Experiment listing failed: %s\n' "$(cat "$LAB/body")" >&2; return 1; }
      fi
      if [[ $name == experiments-get-created || $name == datasets-experiments-get-created ]]; then
        jq -e '.id == "oracle-experiment"' "$LAB/body" >/dev/null || { printf 'Experiment retrieval failed: %s\n' "$(cat "$LAB/body")" >&2; return 1; }
      fi
      if [[ $name == datasets-experiment-results-empty ]]; then
        jq -e '.results == [] and .pagination.total == 0' "$LAB/body" >/dev/null || { printf 'Empty experiment results mismatch: %s\n' "$(cat "$LAB/body")" >&2; return 1; }
      fi
jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {name:$name,status:$status,body:(if $body == "" then null else (try ($body|fromjson|walk(if type == "object" then with_entries(if (.key == "createdAt" or .key == "updatedAt" or .key == "startedAt" or .key == "completedAt" or .key == "purgedAt") and (.value|type)=="string" then .value="<timestamp>" elif .key == "error" and (.value|type)=="string" then .value |= gsub("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";"<uuid>") elif (.value|type)=="string" and (.value|test("^[0-9a-f]{8}-[0-9a-f-]{27}$")) then .value="<uuid>" else . end) else . end)) catch $body) end),headers:($headers|split("\n")|map(sub("\r$";"")|capture("^(?<key>[^:]+): *(?<value>.*)$")|.key|=ascii_downcase|select(.key == "content-type" or .key == "vary" or (.key|startswith("access-control-"))))|from_entries)}'
    done <"$input"
  }
  for kind in original native; do
    dropdb -h 127.0.0.1 -p "$PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    createdb -h 127.0.0.1 -p "$PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    start_fake
    start_app "$kind"
    replay >"$LAB/$kind.jsonl"
    stop_app
    stop_fake
    cp "$LAB/fake.provider.jsonl" "$LAB/fake.provider.$kind.jsonl"
  done
  if ! diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl"); then
    printf 'Native datasets HTTP diverged from the shipped original\n' >&2
    return 1
  fi
  if ! diff -u <(jq -cS . "$LAB/fake.provider.original.jsonl") <(jq -cS . "$LAB/fake.provider.native.jsonl"); then
    printf 'Native provider requests diverged from the shipped original\n' >&2
    return 1
  fi
  printf 'PASS native datasets/experiments: %s HTTP cases, %s provider requests\n' "$(jq -s length "$LAB/original.jsonl")" "$(jq -s length "$LAB/fake.provider.original.jsonl")"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} BINARY=${BINARY:?} LAB=${LAB:?} ROOT=${ROOT:?} FAKE_PROVIDER_SERVER=${FAKE_PROVIDER_SERVER:?} run_inner
else
  app=${1:?usage: run-factory-mastra-api-datasets-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  binary=${2:?usage: run-factory-mastra-api-datasets-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
  APP=$(realpath -e -- "$app")
  BINARY=$(realpath -e -- "$binary")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  FAKE_PROVIDER_SERVER=$("$ROOT/build-fake-provider.sh")
  [[ -x $BINARY ]] || { printf 'Rust binary is not executable: %s\n' "$BINARY" >&2; exit 2; }
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb curl jq npm node; do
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
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
    --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv SCARLETT_PARITY_PG_PORT "$PG_PORT" --setenv PG_PORT "$PG_PORT" \
    --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" \
    /bin/bash "$ROOT/run-factory-mastra-api-datasets-http-oracle.sh" --inner
fi
