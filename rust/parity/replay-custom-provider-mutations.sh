#!/usr/bin/env bash
# Run in a loopback-only namespace against a disposable Scarlett DB.
# Each scenario seeds state through the original server, then records recorded
# inputs against the original and replays the same inputs against native Rust.
set -euo pipefail
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The mutation replay requires the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
lab=$(realpath -e -- "$1")
output=$(realpath -e -- "$2")
recorder=$(realpath -e -- "$3")
candidate=$(realpath -e -- "$4")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || {
        printf 'The original lab must not contain a runtime env file.\n' >&2
        exit 2
    }
done
root=$(mktemp -d "$output/custom-provider-mutations.XXXXXX")
mkdir -p "$root/home"
printf 'Custom provider mutation replay: %s\n' "$root"
port=4153
base=http://127.0.0.1:$port
origin=http://127.0.0.1:$port
key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
readonly startup_timeout=60
common=("PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=true
    FACTORY_STATE_SECRET=scarlett-provider-mutations)
# Scenario environments. The original entry requires FACTORY_CREDENTIAL_ENCRYPTION_KEY at startup.
keyed_env=("${common[@]}" "FACTORY_CREDENTIAL_ENCRYPTION_KEY=$key")
hosted_env=("${keyed_env[@]}" MASTRA_DEPLOYMENT_ID=dep-mutation-replay)
psql_db() {
    env -i "PATH=$PATH" "HOME=$root/home" psql -Xqt -v ON_ERROR_STOP=1 "$expected_db" -c "$1"
}
truncate_state() {
    psql_db 'TRUNCATE user_custom_providers, custom_providers'
}
server=''
start_original() {
    local -n scenario_env=$1
    setsid env -i "${scenario_env[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev \
        > "$root/original-$2.log" 2>&1 &
    server=$!
    local deadline=$((SECONDS + startup_timeout))
    while ((SECONDS < deadline)); do
        if curl -q --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return 0; fi
        kill -0 "$server" 2>/dev/null || break
        sleep .2
    done
    printf 'Original seed server did not become ready within %ss: %s\n' \
        "$startup_timeout" "$root/original-$2.log" >&2
    tail -n 60 "$root/original-$2.log" >&2
    return 1
}
stop_original() {
    [[ -n $server ]] || return 0
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
}
trap stop_original EXIT
save() {
    curl -q --noproxy '*' -fsS --max-time 5 -H 'Content-Type: application/json' -H "Origin: $origin" \
        --data-binary "$1" "$base/web/config/custom-providers" | jq -e '.ok == true' >/dev/null
}
# record SCENARIO_ENV_NAME INPUTS_FILE CASE_COUNT
record() {
    local -n scenario_env=$1
    local dir=$root/$2
    mkdir -p "$dir"
    env -i "${scenario_env[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false "$recorder" app record "$dir" \
        --name "custom-provider-$2" --http --no-traps --port "$port" --inputs "$root/$2.jsonl" \
        --ready 'GET /health' --ready-timeout "$startup_timeout" --json -- npm --prefix "$lab" run dev > "$dir/record.json"
    printf '#!/bin/bash\nexport PATH=/no-node SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$dir/run-native"
    chmod +x "$dir/run-native"
    env -i "${scenario_env[@]}" "$recorder" app replay "$dir" --build "$dir/run-native" --json > "$dir/replay.json" || {
        jq . "$dir/replay.json" >&2
        return 1
    }
    jq -e --argjson total "$3" '.total == $total and .passed == $total and .fallback.cases == 0' "$dir/replay.json"
}

# Scenario 1: undecodable id delete against a DB that has providers.
truncate_state
start_original keyed_env undecodable-seed
save '{"name":"Alpha","scope":"user","url":"https://fixture.example.invalid/v1","models":["a"],"apiKey":"synthetic-provider-key","check":false}'
stop_original
cat > "$root/undecodable.jsonl" <<'JSON'
{"name":"remove-undecodable-id-populated","method":"DELETE","path":"/web/config/custom-providers/%FF"}
{"name":"settings-after-undecodable","method":"GET","path":"/web/config/custom-providers","headers":{"accept":"application/json"}}
JSON
record keyed_env undecodable 2
jq -e '[.providers[].id] == ["alpha"]' "$root/undecodable/rust/app-cases/http/settings-after-undecodable.body"

# Scenario 2: hosted refusal on save and on both check paths. The legacy row
# keeps an http URL that a hosted Factory must refuse before any outbound call.
truncate_state
start_original keyed_env hosted-seed
save '{"name":"Legacy","scope":"user","url":"http://fixture.example.invalid/v1","models":["l"],"check":false}'
stop_original
cat > "$root/hosted.jsonl" <<JSON
{"name":"save-http-hosted","method":"POST","path":"/web/config/custom-providers","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"name\\":\\"Hosted\\",\\"url\\":\\"http://fixture.example.invalid/v1\\",\\"models\\":[\\"h\\"],\\"check\\":false}"}
{"name":"check-http-draft-hosted","method":"POST","path":"/web/config/custom-providers/check","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"url\\":\\"http://fixture.example.invalid/v1\\"}"}
{"name":"check-local-draft-hosted","method":"POST","path":"/web/config/custom-providers/check","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"url\\":\\"https://127.0.0.1:9/v1\\"}"}
{"name":"check-saved-legacy-hosted","method":"POST","path":"/web/config/custom-providers/check","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"previousId\\":\\"legacy\\"}"}
JSON
record hosted_env hosted 4
jq -e '.error == "custom_endpoint_url_refused"' "$root/hosted/rust/app-cases/http/save-http-hosted.body"
jq -e '.error == "custom_endpoint_url_refused"' "$root/hosted/rust/app-cases/http/check-http-draft-hosted.body"
jq -e '.error == "custom_endpoint_url_refused"' "$root/hosted/rust/app-cases/http/check-saved-legacy-hosted.body"
test "$(psql_db "SELECT count(*) FROM user_custom_providers WHERE provider_id = 'hosted'" | tr -d '[:space:]')" = 0

# Scenario 3: methods the bare collection path must not admit. The original
# answers these with its global 404 (or the auth gate); native must match.
truncate_state
start_original keyed_env bare-seed
save '{"name":"Alpha","scope":"user","url":"https://fixture.example.invalid/v1","models":["a"],"apiKey":"synthetic-provider-key","check":false}'
stop_original
cat > "$root/bare.jsonl" <<'JSON'
{"name":"delete-bare-local","method":"DELETE","path":"/web/config/custom-providers"}
{"name":"head-bare-local","method":"HEAD","path":"/web/config/custom-providers"}
{"name":"options-bare-local","method":"OPTIONS","path":"/web/config/custom-providers","headers":{"origin":"http://127.0.0.1:4153","access-control-request-method":"DELETE"}}
{"name":"put-bare-local","method":"PUT","path":"/web/config/custom-providers"}
{"name":"delete-bare-nonlocal","method":"DELETE","path":"/web/config/custom-providers","headers":{"host":"fixture.example.invalid","origin":"https://fixture.example.invalid"}}
JSON
record keyed_env bare 5
truncate_state
printf 'Custom provider mutation replay passed: %s\n' "$root"
