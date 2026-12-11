#!/usr/bin/env bash
# Run pinned Factory and a native candidate against one disposable provider oracle.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 5)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY RUST_ANYTHING PROVIDER_FIXTURE NATIVE_FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || exit 2
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
output=$(realpath -e -- "$2")
recorder=$(realpath -e -- "$3")
fixture=$(realpath -e -- "$4")
native=$(realpath -e -- "$5")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || exit 2
done
recording=$(mktemp -d "$output/factory-provider-check-replay.XXXXXX")
printf 'Provider check replay: %s\n' "$recording"
export TZ=UTC
export PORT=4152
server=
provider=
stop_group() {
    if [[ -n $1 ]]; then
        kill -TERM -- "-$1" 2>/dev/null || true
        wait "$1" 2>/dev/null || true
        kill -KILL -- "-$1" 2>/dev/null || true
    fi
}
cleanup() { stop_group "$server"; stop_group "$provider"; }
trap cleanup EXIT
ready() {
    local url=$1 pid=$2 log=$3
    for ((attempt=0; attempt<150; ++attempt)); do
        if curl -q --noproxy '*' -fs --max-time 1 "$url" >/dev/null; then return 0; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .2
    done
    cat "$log" >&2
    return 1
}
start_fixture() {
    local name=$1
    stop_group "$provider"
    setsid "$fixture" "$recording/$name-requests.jsonl" >"$recording/fixture-$name.log" 2>&1 &
    provider=$!
    ready http://127.0.0.1:43932/health "$provider" "$recording/fixture-$name.log"
}
start_fixture record
setsid env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >"$recording/original-start.log" 2>&1 &
server=$!
base=http://127.0.0.1:$PORT
ready "$base/health" "$server" "$recording/original-start.log"
stop_group "$server"
server=

inputs=$source_dir/provider-check-inputs.jsonl
hooks=$source_dir/provider-check-effects.sh
printf -v hook 'bash %q' "$hooks"
"$recorder" app record "$recording" --name factory-provider-checks --http --no-traps \
    --inputs "$inputs" --port "$PORT" --ready 'GET /health' --ready-timeout 32 \
    --normalize timestamps --normalize 'latency="latencyMs":[[:space:]]*[0-9]+' \
    --db-reset "$hook reset" --db-dump "$hook dump" --json \
    -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >"$recording/record.json"
count=$(jq -s length "$inputs")
jq -e --argjson count "$count" '.cases == $count and (.recorded | length) == $count' "$recording/record.json"
start_fixture original
"$recorder" app replay "$recording" --json >"$recording/original.json"
jq -e --argjson count "$count" '.total == $count and .passed == .total' "$recording/original.json"
start_fixture native

# Native provider saves read the disconnected cold-catalog profile.
export SCARLETT_PARITY_COLD_MODEL_CATALOG=yes
"$recorder" app replay "$recording" --build "$native" --json >"$recording/native.json" || { cat "$recording/native.json"; exit 1; }
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.cases == 0' "$recording/native.json"

# Given a local provider that captures the checks, compare their actual paths,
# auth, custom headers and JSON payloads. Ignore only transport-generated headers
# and request order (Factory intentionally runs list and completion together).
project_requests() {
    jq -sS 'map({method,path,body:(if .body == "" then null else (.body | fromjson) end),
        headers:(.headers | map({key:(.[0]|ascii_downcase),value:.[1]}) | from_entries
            | with_entries(select(.key=="authorization" or .key=="x-api-key" or .key=="accept"
                or .key=="content-type" or (.key|startswith("x-")))))}) | sort' "$1"
}
project_requests "$recording/original-requests.jsonl" >"$recording/original-wire.json"
project_requests "$recording/native-requests.jsonl" >"$recording/native-wire.json"
cmp "$recording/original-wire.json" "$recording/native-wire.json"
jq -e 'any(.[]; .path == "/success/chat/completions" and .body == {model:"not-advertised",stream:true,
        messages:[{role:"user",content:"Reply with the single word \"yes\"."}]})
    and any(.[]; .path == "/filter/models" and .headers["x-api-key"] == "synthetic-secret-key"
        and .headers["x-oracle-secret"] == "synthetic-header-secret")
    and all(.[]; .path != "/success/models" or .headers.authorization != "Bearer synthetic-redirect-key")' "$recording/native-wire.json"
bash "$hooks" dump >"$recording/native-storage.json"
jq -e 'all(.[]; .provider != "provider-check-oracle-failure")
    and any(.[]; .provider == "provider-check-oracle-success" and .keySealed and .headersSealed and .dated
        and .check == {ok:true} and .models == ["alpha"])
    and all(.[] | select(.provider == "provider-check-cas-row" or .provider == "provider-check-org-row");
        .dated and .check == {ok:true} and (.edited | not))
    and any(.[]; .user == "peer" and .check == null and .models == ["peer-model"])' "$recording/native-storage.json"
printf 'Matched %s provider check requests, outbound payloads and PostgreSQL effects without Node fallback.\n' "$count"

# Hold each response until an unchecked edit has committed. The first edit
# leaves the tested URL unchanged, so comparing only the URL cannot pass.
bash "$hooks" reset
setsid "$native" >"$recording/native-races.log" 2>&1 &
server=$!
ready "$base/health" "$server" "$recording/native-races.log"
api=$base/web/config/custom-providers
request() {
    local method=$1 url=$2 name=$3 timeout=$4
    shift 4
    curl -q --noproxy '*' -sS --max-time "$timeout" -X "$method" \
        -H "Origin: $base" -H 'Content-Type: application/json' \
        -o "$recording/$name.json" -w '%{http_code}' "$url" "$@"
}
post() { request POST "$1" "$2" "$3" --data-binary "$4"; }
wait_for_probe() {
    local path=$1 pid=$2
    for ((attempt=0; attempt<150; ++attempt)); do
        if jq -se --arg path "$path" \
            'any(.[]; .path == $path)' "$recording/native-requests.jsonl" >/dev/null; then
            return 0
        fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .02
    done
    printf 'The stalled provider request never reached %s.\n' "$path" >&2
    return 1
}
check_url=http://127.0.0.1:43932/hold/check
edit_draft() {
    jq -cn --arg url "$1" --arg model "$2" --argjson check "$3" \
        '{previousId:"provider-check-cas-row",name:"Provider Check Cas Row",
            url:$url,models:[$model],check:$check}'
}
assert_winner() {
    bash "$hooks" dump >"$recording/$1.json"
    jq -e --arg url "$check_url" --arg model "$2" \
        'any(.[]; .provider == "provider-check-cas-row" and .url == $url
            and .models == [$model] and .check == null)' "$recording/$1.json"
}
[[ $(post "$api" seed-stored-check 2 "$(edit_draft "$check_url" initial false)") == 200 ]]
post "$api/check" stale-check 8 '{"previousId":"provider-check-cas-row","scope":"user"}' >"$recording/stale-check.status" &
probe=$!
wait_for_probe /hold/check/models "$probe"
[[ $(post "$api" winning-stored-edit 2 "$(edit_draft "$check_url" winning-check-edit false)") == 200 ]]
touch "$recording/release-check"
wait "$probe"
[[ $(<"$recording/stale-check.status") == 200 ]]
jq -e '.check.models.ok and (has("provider") | not)' "$recording/stale-check.json"
assert_winner after-stale-check winning-check-edit

post "$api" stale-save 8 "$(edit_draft http://127.0.0.1:43932/hold/save stale-model true)" >"$recording/stale-save.status" &
probe=$!
wait_for_probe /hold/save/models "$probe"
[[ $(post "$api" winning-checked-edit 2 "$(edit_draft "$check_url" winning-save-edit false)") == 200 ]]
touch "$recording/release-save"
wait "$probe"
[[ $(<"$recording/stale-save.status") == 409 ]]
jq -e '.error == "custom_provider_changed"' "$recording/stale-save.json"
assert_winner after-stale-save winning-save-edit

# POST check must not shadow DELETE when a provider's ID is "check".
[[ $(post "$api" create-id-check 2 '{"name":"Check","url":"http://127.0.0.1:43932/success","models":["alpha"]}') == 200 ]]
jq -e '.provider.id == "check"' "$recording/create-id-check.json"
[[ $(request DELETE "$api/check" delete-id-check 2) == 200 ]]
[[ $(post "$api/check" lookup-deleted-id 2 '{"previousId":"check","scope":"user"}') == 404 ]]
jq -e '.error == "custom_provider_not_found"' "$recording/lookup-deleted-id.json"
printf 'Stale checks and saves preserved the winning edits; DELETE with provider ID check stayed native.\n'
