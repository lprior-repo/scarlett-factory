#!/usr/bin/env bash
set -euo pipefail

run_inner() {
  local server=''
  local database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  local encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  if [[ $MODE == --custom-provider-readiness ]]; then
    createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory scarlett_custom_provider_readiness
    local fixture="$LAB/readiness-v1"
    cp "$ROOT/factory-custom-provider-readiness-v1-fixture.txt" "$fixture"
    SCARLETT_CUSTOM_PROVIDER_READINESS_DB=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/scarlett_custom_provider_readiness \
      SCARLETT_CUSTOM_PROVIDER_READINESS_V1_FIXTURE="$fixture" \
      "$PROBE" --exact units::factory_custom_provider_readiness::tests::pg_schemas_commit_and_org_rows_survive_corrupt_user_retry --ignored
    return
  fi

  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}

  start_app() {
    local log="$LAB/$1.app.log" deadline=$((SECONDS + 60))
    env -i PATH="$PATH" HOME="$HOME" XDG_CACHE_HOME="$HOME/.cache" XDG_CONFIG_HOME="$HOME/.config" \
      XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
      DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" \
      FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 \
      setsid env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    printf 'Factory did not become ready within 60 seconds (%s)\n' "$1" >&2
    cat "$log" >&2
    return 1
  }
  stop_app() {
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
  }
  # Native-only Rust front door: no Node on PATH, no original fallback process.
  start_native() {
    local log="$LAB/$1.app.log" deadline=$((SECONDS + 30))
    setsid env -i PATH=/nonexistent HOME="$HOME" \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" PORT=4127 \
      "$PROBE" >"$log" 2>&1 &
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .1
    done
    printf 'Native front door did not become ready within 30 seconds (%s)\n' "$1" >&2
    cat "$log" >&2
    return 1
  }
  replay_inputs() {
    local input=$1 stage=$2 line name method path header status
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r '.name' <<<"$line")
      method=$(jq -r '.method' <<<"$line")
      path=$(jq -r '.path' <<<"$line")
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w '%{http_code}')
      while IFS= read -r -d '' header; do args+=(-H "$header"); done \
        < <(jq -j '(.headers // {}) | to_entries[] | .key as $k | (.value | if type == "array" then .[] else . end) | "\($k): \(.)\u0000"' <<<"$line")
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -nc --arg stage "$stage" --arg name "$name" --argjson status "$status" \
        --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" '
        {
          $stage, $name, $status,
          body: (if $body == "" then null else ($body | try fromjson catch $body) end),
          headers: ($headers | split("\n") | map(
            sub("\r$"; "") | capture("^(?<key>[^:]+): *(?<value>.*)$")
            | .key |= ascii_downcase
            | select(.key == "content-type" or .key == "vary" or (.key | startswith("access-control-")))
          ) | from_entries)
        }'
    done <"$input"
  }

  if [[ $MODE == --custom-provider-http ]]; then
    local inputs="$LAB/custom-provider-inputs.jsonl" phase server_kind
    printf '%s\n' \
      '{"name":"get-no-origin","method":"GET","path":"/web/config/custom-providers"}' \
      '{"name":"get-loopback-origin","method":"GET","path":"/web/config/custom-providers","headers":{"Origin":"http://localhost:4173"}}' \
      '{"name":"get-subdomain-localhost-origin","method":"GET","path":"/web/config/custom-providers","headers":{"Origin":"http://app.LOCALHOST:5173"}}' \
      '{"name":"get-127-origin","method":"GET","path":"/web/config/custom-providers","headers":{"Origin":"http://127.9.8.7"}}' \
      '{"name":"get-ipv6-origin","method":"GET","path":"/web/config/custom-providers","headers":{"Origin":"http://[::1]:3000"}}' \
      '{"name":"get-foreign-origin","method":"GET","path":"/web/config/custom-providers","headers":{"Origin":"https://untrusted.invalid"}}' \
      '{"name":"get-malformed-origin","method":"GET","path":"/web/config/custom-providers","headers":{"Origin":"null"}}' \
      '{"name":"get-localhost-lookalike-origin","method":"GET","path":"/web/config/custom-providers","headers":{"Origin":"http://localhost.evil.test"}}' \
      '{"name":"options-preflight","method":"OPTIONS","path":"/web/config/custom-providers","headers":{"Origin":"http://localhost:4173","Access-Control-Request-Method":"GET"}}' \
      >"$inputs"
    reset_db() {
      dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
      createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    }
    local corrupt_sql="update user_custom_providers set api_key = 'mastra:factory-secret:v1:not-an-envelope' where provider_id = 'offline-http-user'"
    local repair_sql="update user_custom_providers set api_key = null where provider_id = 'offline-http-user'"
    run_sql() {
      psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -Xq -v ON_ERROR_STOP=1 -c "$1"
    }
    head -n 2 "$inputs" >"$LAB/custom-provider-get.jsonl"
    seed() {
      [[ $1 == cold ]] && return
      # reset_db leaves no schema: bootstrap it with an empty-start original, then seed.
      start_app "bootstrap-$1"
      stop_app
      psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -Xq -v ON_ERROR_STOP=1 -f "$ROOT/factory-custom-provider-http-seed.sql"
      [[ $1 == corrupt ]] && run_sql "$corrupt_sql"
      return 0
    }
    # corrupt: a row the readiness migration cannot decrypt fails startup, then
    # the repaired row must let a later request initialize. late-corrupt: once
    # ready, an undecryptable row is a list error rather than readiness error.
    for phase in cold seeded corrupt late-corrupt; do
      for server_kind in original native; do
        reset_db
        seed "$phase"
        if [[ $server_kind == original ]]; then
          start_app "$phase-original"
        else
          start_native "$phase-native"
        fi
        {
          replay_inputs "$inputs" "$phase"
          case $phase in
            corrupt)
              run_sql "$repair_sql"
              replay_inputs "$LAB/custom-provider-get.jsonl" "$phase-repaired"
              ;;
            late-corrupt)
              run_sql "$corrupt_sql"
              replay_inputs "$LAB/custom-provider-get.jsonl" "$phase-after-ready"
              ;;
          esac
        } >"$LAB/$phase.$server_kind.jsonl"
        stop_app
      done
      # Header order is not part of the HTTP contract; compare canonical JSON.
      if ! diff -u <(jq -cS . "$LAB/$phase.original.jsonl") <(jq -cS . "$LAB/$phase.native.jsonl") >&2; then
        printf 'Native custom-provider HTTP diverged from the original in phase %s\n' "$phase" >&2
        return 1
      fi
      if grep -Fq -e custom-http-synthetic-key -e custom-http-synthetic-secret-header "$LAB/$phase.native.jsonl"; then
        printf 'Native custom-provider HTTP leaked a secret in phase %s\n' "$phase" >&2
        return 1
      fi
      cat "$LAB/$phase.original.jsonl"
    done
    return
  fi

  if [[ $MODE == --models-http ]]; then
    local inputs="$LAB/models-http-inputs.jsonl" server_kind user_project org_project
    reset_db() {
      dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
      createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    }
    seed_models() {
      SCARLETT_PARITY_DISPOSABLE_DB=yes DATABASE_URL="$database_url" \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" \
        psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -Xq -v ON_ERROR_STOP=1 -f "$ROOT/factory-models-http-seed.sql"
    }
        echo '{"user":"00000000-0000-4000-8000-000000000068","org":"00000000-0000-4000-8000-000000000067"}' > "$LAB/model-project-ids.json"
    check_receipt_hash() {
      local file=$1 name=$2 canonical actual expected actual_length expected_length
      canonical=$(jq -s -cS --arg name "$name" \
        'first(.[] | select(.name == $name) | .body.models)' "$file")
      [[ $canonical != null ]] || { printf 'Missing model array for %s\n' "$name" >&2; return 1; }
      actual=$(printf '%s' "$canonical" | sha256sum | awk '{print $1}')
      actual_length=$(jq -s -r --arg name "$name" \
        'first(.[] | select(.name == $name) | .body.models | length)' "$file")
      expected=$(jq -r --arg name "$name" \
        'select(.name == $name) | .body.models.sha256' "$ROOT/factory-catalog-authenticated-original.jsonl")
      expected_length=$(jq -r --arg name "$name" \
        'select(.name == $name) | .body.models.length' "$ROOT/factory-catalog-authenticated-original.jsonl")
      [[ $actual == "$expected" && $actual_length == "$expected_length" ]] || {
        printf 'Model receipt mismatch for %s: length %s/%s, sha256 %s/%s\n' \
          "$name" "$actual_length" "$expected_length" "$actual" "$expected" >&2
        return 1
      }
    }
    for server_kind in original native; do
      reset_db
      # reset_db leaves no schema: bootstrap it with an empty-start original, then seed.
      start_app "bootstrap-$server_kind"
      stop_app
      seed_models
      user_project=$(jq -r '.user' "$LAB/model-project-ids.json")
      org_project=$(jq -r '.org' "$LAB/model-project-ids.json")
      {
        printf '%s\n' \
          '{"name":"models-loopback","method":"GET","path":"/web/config/models","headers":{"Origin":"http://localhost:4173"}}' \
          '{"name":"models-scope-user","method":"GET","path":"/web/config/models?scope=user","headers":{"Origin":"http://localhost:4173"}}' \
          '{"name":"models-scope-org","method":"GET","path":"/web/config/models?scope=org","headers":{"Origin":"http://localhost:4173"}}' \
          '{"name":"models-scope-precedes-project","method":"GET","path":"/web/config/models?scope=user&factoryId=00000000-0000-4000-8000-000000000000","headers":{"Origin":"http://localhost:4173"}}' \
          '{"name":"models-invalid-scope","method":"GET","path":"/web/config/models?scope=bogus","headers":{"Origin":"http://localhost:4173"}}' \
          '{"name":"models-missing-project","method":"GET","path":"/web/config/models?factoryId=00000000-0000-4000-8000-000000000000","headers":{"Origin":"http://localhost:4173"}}' \
          '{"name":"models-untrusted-origin","method":"GET","path":"/web/config/models","headers":{"Origin":"https://untrusted.invalid"}}' \
          '{"name":"models-post-method","method":"POST","path":"/web/config/models","headers":{"Origin":"http://localhost:4173"}}' \
          '{"name":"models-foreign-host","method":"GET","path":"/web/config/models","headers":{"Host":"factory.example.test:4127"}}'
        printf '%s\n' \
          '{"name":"models-repeated-origin-trusted-first","method":"GET","path":"/web/config/models","headers":{"Origin":["http://localhost:4173","https://untrusted.invalid"]}}' \
          '{"name":"models-repeated-origin-untrusted-first","method":"GET","path":"/web/config/models","headers":{"Origin":["https://untrusted.invalid","http://localhost:4173"]}}' \
          '{"name":"models-repeated-origin-both-loopback","method":"GET","path":"/web/config/models","headers":{"Origin":["http://localhost:4173","http://localhost:4173"]}}'
        jq -nc --arg id "$user_project" \
          '{name:"models-project-user",method:"GET",path:("/web/config/models?factoryId="+$id),headers:{Origin:"http://localhost:4173"}}'
        jq -nc --arg id "$org_project" \
          '{name:"models-project-org",method:"GET",path:("/web/config/models?factoryId="+$id),headers:{Origin:"http://localhost:4173"}}'
      } >"$inputs"
      if [[ $server_kind == original ]]; then
        start_app models-original
      else
        start_native models-native
      fi
      replay_inputs "$inputs" seeded >"$LAB/models.$server_kind.jsonl"
      stop_app
    done
    if ! diff -u <(jq -cS . "$LAB/models.original.jsonl") <(jq -cS . "$LAB/models.native.jsonl") >&2; then
      printf 'Native models HTTP diverged from the original\\n' >&2
      return 1
    fi
    check_receipt_hash "$LAB/models.native.jsonl" models-loopback
    check_receipt_hash "$LAB/models.native.jsonl" models-scope-user
    check_receipt_hash "$LAB/models.native.jsonl" models-scope-org
    jq -e -s '
      first(.[] | select(.name == "models-loopback")) as $loopback
      | first(.[] | select(.name == "models-scope-user")) as $scope_user
      | first(.[] | select(.name == "models-scope-org")) as $scope_org
      | first(.[] | select(.name == "models-project-user")) as $project_user
      | first(.[] | select(.name == "models-project-org")) as $project_org
      | first(.[] | select(.name == "models-scope-precedes-project")) as $precedence
      | first(.[] | select(.name == "models-invalid-scope")) as $invalid
      | first(.[] | select(.name == "models-missing-project")) as $missing
      | first(.[] | select(.name == "models-untrusted-origin")) as $untrusted
      | $loopback.status == 200 and ($loopback.body.models | length) == 375
        and $scope_user.status == 200 and ($scope_user.body.models | length) == 374
        and $scope_org.status == 200 and ($scope_org.body.models | length) == 374
        and $invalid.status == 400 and $invalid.body.error == "invalid_model_scope"
        and $missing.status == 404 and $missing.body.error == "factory_project_not_found"
        and $precedence.status == 200 and $precedence.body == $scope_user.body
        and $project_user.body == $scope_user.body
        and $project_org.body == $scope_org.body
        and ($untrusted.body.models | length) == 0
    ' "$LAB/models.original.jsonl" >/dev/null
    if grep -Fq -e catalog-oracle-synthetic-key -e synthetic-secret-header "$LAB/models.native.jsonl"; then
      printf 'Native models HTTP leaked a credential or secret header\\n' >&2
      return 1
    fi
    cat "$LAB/models.original.jsonl"
    return
  fi

  if [[ $MODE == --authenticated ]]; then
    start_app authenticated
    if [[ -n $PROBE ]]; then
      SCARLETT_PARITY_DISPOSABLE_DB=yes DATABASE_URL="$database_url" \
        "$PROBE" --exact units::factory_catalog_custom_reads::tests::matches_original_custom_provider_settings \
        --ignored >&2
    fi
    return
  fi

  start_app cold
  replay_inputs "$ROOT/factory-models-cold-inputs.jsonl" cold
  stop_app

  psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -Xq -v ON_ERROR_STOP=1 \
    -f "$ROOT/factory-models-fixtures.sql"
  start_app seeded
  replay_inputs "$ROOT/factory-models-seeded-inputs.jsonl" seeded
  [[ $(psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -XAtc \
    "select count(*) from model_provider_credentials where data::text like '%mastra:factory-secret:v1:%'") == 2 ]]
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  app=${1:?usage: run-factory-models-http-oracle.sh SHIPPED_FACTORY_APP [--authenticated [RUST_TEST_BINARY] | --custom-provider-readiness RUST_TEST_BINARY | --custom-provider-http RUST_APP_BINARY | --models-http RUST_APP_BINARY]}
  MODE=${2:-}
  [[ -z $MODE || $MODE == --authenticated || $MODE == --custom-provider-readiness || $MODE == --custom-provider-http || $MODE == --models-http ]] || {
    echo "Unknown mode: $MODE" >&2; exit 2
  }
  if [[ ($MODE == --custom-provider-readiness || $MODE == --custom-provider-http || $MODE == --models-http) && -z ${3:-} ]]; then
    echo "$MODE requires a Rust binary" >&2; exit 2
  fi
  PROBE=''
  if [[ -n ${3:-} ]]; then
    [[ -n $MODE ]] || { echo "Test probe requires an authenticated or readiness mode" >&2; exit 2; }
    PROBE=$(realpath -e -- "$3")
    [[ -f $PROBE && -x $PROBE ]] || { echo "Probe is not an executable: $PROBE" >&2; exit 2; }
  fi
  APP=$(realpath -e -- "$app")
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  for file in "$APP"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || {
      echo "Refusing runtime env file: $file" >&2; exit 2;
    }
  done
  for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq sha256sum npm node openssl tar; do
    command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
  done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
      run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
  printf 'Oracle scratch: %s\n' "$LAB" >&2
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"
  # Locked @mastra/core dist/capabilities overlay: extracted from the checked-in tarball the lock names,
  # refused unless its integrity matches the lock and its version matches the mounted original.
  REPO=$(cd -- "$ROOT/../.." && pwd -P)
  CAP_TGZ="$REPO/vendor/mastra-core-1.87.0-alpha.12.tgz"
  [[ "sha512-$(openssl dgst -sha512 -binary "$CAP_TGZ" | base64 -w0)" == "$(jq -r '.packages["node_modules/@mastra/core"].integrity' "$REPO/package-lock.json")" ]] || {
    echo "Vendor tarball integrity differs from package-lock.json: $CAP_TGZ" >&2; exit 2
  }
  CAP_SRC="$LAB/capabilities-source"
  mkdir -p "$CAP_SRC"
  tar -xzf "$CAP_TGZ" -C "$CAP_SRC" package/package.json package/dist/capabilities
  [[ $(jq -r .version "$CAP_SRC/package/package.json") == "$(jq -r .version "$APP/node_modules/@mastra/core/package.json")" ]] || {
    echo "Mounted @mastra/core version differs from the locked tarball" >&2; exit 2
  }
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  mkdir -p "$LAB/tmp"
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --setenv TMPDIR "$LAB/tmp" \
    --ro-bind / / --bind "$LAB" "$LAB" \
    --ro-bind "$CAP_SRC/package/dist/capabilities" "$APP/node_modules/@mastra/core/dist/capabilities" \
    --bind "$LAB/mastra" "$APP/.mastra" \
    --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv XDG_CACHE_HOME "$LAB/home/.cache" --setenv XDG_CONFIG_HOME "$LAB/home/.config" \
    --setenv XDG_DATA_HOME "$LAB/home/.local/share" --setenv XDG_STATE_HOME "$LAB/home/.local/state" \
    --setenv SCARLETT_PARITY_PG_PORT "${SCARLETT_PARITY_PG_PORT:?}" --setenv SCARLETT_PARITY_DB "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" \
    --setenv APP "$APP" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    --setenv MODE "$MODE" --setenv PROBE "$PROBE" \
    /bin/bash "$ROOT/run-factory-models-http-oracle.sh" --inner
fi
