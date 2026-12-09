#!/usr/bin/env bash
# Repeatable disconnected model-catalog parity against the shipped Factory.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 3)); then printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2; exit 2; fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'Requires the isolated Scarlett parity database.\n' >&2; exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { echo 'Use a network namespace with only loopback.' >&2; exit 2; }
done </proc/net/dev
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1"); recorder=$(realpath -e -- "$2"); candidate=$(realpath -e -- "$3"); test -x "$candidate"
for file in "$lab"/.env*; do
    [[ (! -e $file && ! -L $file) || ${file##*/} == .env.example ]] || {
        echo 'Original lab has a runtime env file.' >&2; exit 2
    }
done
root=$(mktemp -d "${TMPDIR:-/tmp}/default-model-catalog.XXXXXX")
printf 'Default model catalog replay: %s\n' "$root"
mkdir -p "$root/home" "$root/empty" "$root/populated" "$root/data"
inputs=$root/model-inputs.jsonl
jq -c 'select(((.path | startswith("/web/config/models")) or (.path | startswith("/web/config/providers"))) and
    .name != "catalog-defaulted-session-address" and .name != "catalog-valid-session-precedes-scope")' \
    "$source_dir/model-catalog-inputs.jsonl" >"$inputs"
count=$(jq -s length "$inputs"); [[ $count -gt 0 ]]
port=4152; base=http://127.0.0.1:$port
[[ -z $(ss -Hln "sport = :$port") ]] || { echo "Port $port is occupied." >&2; exit 2; }
clean=(env -i "PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC HOST=127.0.0.1
    "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1
    OPENAI_API_KEY=synthetic-process-key
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=scarlett-model-catalog)
original_env=("${clean[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false)
record() {
    local profile=$1 cases_file=$2 expected=$3
    shift 3
    rm -f -- "$lab/.mastra/dev.lock"
    "${original_env[@]}" "$@" "$recorder" app record "$root/$profile" --name default-model-catalog --http --no-traps \
        --port "$port" --inputs "$cases_file" --ready 'GET /health' --ready-timeout 120 --json -- \
        npm --prefix "$lab" run dev >"$root/$profile-record.json"
    jq -e --argjson n "$expected" '.cases == $n and (.recorded|length) == $n' "$root/$profile-record.json" >/dev/null
    rm -f -- "$lab/.mastra/dev.lock"
    "${original_env[@]}" "$@" "$recorder" app replay "$root/$profile" --json >"$root/$profile-original.json"
    jq -e --argjson n "$expected" '.total == $n and .passed == .total' "$root/$profile-original.json" >/dev/null
}
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' \
    "$candidate" >"$root/run-native"
chmod +x "$root/run-native"

# Full native replay of a recorded profile: every case, with the same launch env the original recorded under.
replay_native() {
    local profile=$1 expected=$2
    shift 2
    local report=$root/$profile-native.json
    if ! "${clean[@]}" "SCARLETT_PARITY_ORIGINAL_ROOT=$lab" "$@" "$recorder" app replay "$root/$profile" --build "$root/run-native" --json >"$report"; then
        jq '{total,passed,fallback,failures}' "$report" >&2; return 1
    fi
    jq -e --argjson n "$expected" '.total == $n and .passed == .total and .fallback.cases == 0' "$report" >/dev/null
    printf 'PASS: %s catalog, %s/%s exact native responses without the cold switch or fallback\n' "$profile" "$expected" "$expected"
}

# Empty-state requests include valid scopes, malformed scopes, invalid session addresses and missing projects.
record empty "$inputs" "$count"
empty=$root/empty/rust/app-cases/http
for name in catalog-empty-scope catalog-case-sensitive-scope catalog-first-invalid-scope; do
    grep -Fxq 'status = 400' "$empty/$name.toml"
    jq -e '. == {error:"invalid_model_scope"}' "$empty/$name.body" >/dev/null
done
for name in catalog-session-id-alone catalog-resource-id-alone catalog-thread-id-alone catalog-empty-thread-precedes-scope catalog-empty-explicit-session-id; do
    grep -Fxq 'status = 400' "$empty/$name.toml"
    jq -e '. == {error:"invalid_session_context"}' "$empty/$name.body" >/dev/null
done
grep -Fxq 'status = 404' "$empty/catalog-local-missing-factory.toml"
jq -e '. == {error:"factory_project_not_found"}' "$empty/catalog-local-missing-factory.body" >/dev/null
for name in catalog-unscoped catalog-user-scope catalog-org-scope catalog-first-valid-scope; do
    grep -Fxq 'status = 200' "$empty/$name.toml"
done
jq -e '. == {fallbackModelId:null,models:[]}' "$empty/catalog-user-scope.body" >/dev/null
jq -e '. == {fallbackModelId:null,models:[]}' "$empty/catalog-org-scope.body" >/dev/null
jq -e '. == {models:[]}' "$empty/catalog-unscoped.body" >/dev/null
replay_native empty "$count"

# Save only synthetic check:false credentials through the original; no provider is contacted.
server=
stop_original() { if [[ -n ${server:-} ]]; then kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=; fi; }
ready_original() {
    local i; for ((i=0;i<150;i++)); do
        curl -q --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1 && return 0
        kill -0 "$server" 2>/dev/null || break; sleep .2
    done
    echo "Original startup failed; inspect $root/original-seed.log" >&2; return 1
}
trap stop_original EXIT
"${original_env[@]}" setsid npm --prefix "$lab" run dev >"$root/original-seed.log" 2>&1 & server=$!
ready_original
seed() {
    jq -cn --arg name "$1" --argjson models "$2" --arg scope "$3" \
        '{name:$name,url:"https://fixture.example.invalid/v1",apiKey:"synthetic-placeholder",models:$models,scope:$scope,check:false}' |
    curl -q --noproxy '*' -fsS --max-time 5 -H 'Content-Type: application/json' -H "Origin: $base" --data-binary @- \
        "$base/web/config/custom-providers" | jq -e --arg scope "$3" '.ok and .provider.hasApiKey and .provider.scope == $scope' >/dev/null
}
seed 'Zeta Oracle' '["beta","alpha","beta"]' user
seed 'Alpha Oracle' '["omega","alpha"]' user
seed 'Org Oracle' '["shared"]' org
stop_original; trap - EXIT
record populated "$inputs" "$count"
populated=$root/populated/rust/app-cases/http
jq -e '.fallbackModelId == null and [.models[].id] == ["alpha-oracle/alpha","alpha-oracle/omega","zeta-oracle/alpha","zeta-oracle/beta"]
 and all(.models[]; .hasApiKey and .credentialHolder == "personal" and
 (keys == ["credentialHolder","hasApiKey","id","modelName","provider"]))' "$populated/catalog-user-scope.body" >/dev/null
jq -e '. == {fallbackModelId:null,models:[{id:"org-oracle/shared",provider:"org-oracle",modelName:"shared",hasApiKey:true,credentialHolder:"organization"}]}' \
    "$populated/catalog-org-scope.body" >/dev/null
jq -se '.[2] == {models:(.[0].models + .[1].models | sort_by(.id))}' \
    "$populated/catalog-user-scope.body" "$populated/catalog-org-scope.body" "$populated/catalog-unscoped.body" >/dev/null
for name in catalog-unscoped catalog-user-scope catalog-org-scope catalog-first-valid-scope; do
    grep -Fxq 'status = 200' "$populated/$name.toml"
done
replay_native populated "$count"

# Every runtime-state and launch-state branch is recorded from the original, then replayed natively with the same env.
single_profile() {
    local profile=$1 case_name=$2
    shift 2
    local inputs=$root/$profile-inputs.jsonl
    jq -c --arg n "$case_name" 'select(.name == $n)' "$source_dir/model-catalog-inputs.jsonl" >"$inputs"
    mkdir -p "$root/$profile"
    record "$profile" "$inputs" 1 "$@"
    replay_native "$profile" 1 "$@"
}
mkdir -p "$root/authless-data"
single_profile authless catalog-defaulted-session-address "MASTRA_APP_DATA_DIR=$root/authless-data"
mkdir -p "$root/authfree-data" "$root/authjson-data"
single_profile authfree catalog-unscoped "MASTRA_APP_DATA_DIR=$root/authfree-data"
printf '{}\n' >"$root/authjson-data/auth.json"
single_profile authjson catalog-unscoped "MASTRA_APP_DATA_DIR=$root/authjson-data"
mkdir -p "$root/authstored-data"
printf '%s\n' '{"apikey:anthropic":{"type":"api_key","key":"synthetic-anthropic-key"}}' >"$root/authstored-data/auth.json"
single_profile authstored catalog-unscoped "MASTRA_APP_DATA_DIR=$root/authstored-data"
mkdir -p "$root/authmastra-data"
printf '%s\n' '{"apikey:mastra":{"type":"api_key","key":"synthetic-mastra-key"}}' >"$root/authmastra-data/auth.json"
single_profile authmastra catalog-unscoped "MASTRA_APP_DATA_DIR=$root/authmastra-data"
mkdir -p "$root/authempty-data"
printf '%s\n' '{"apikey:openai":{"type":"api_key","key":""}}' >"$root/authempty-data/auth.json"
single_profile authempty catalog-unscoped "MASTRA_APP_DATA_DIR=$root/authempty-data"
mkdir -p "$root/authwhitespace-data"
printf '%s\n' '{"apikey:openai":{"type":"api_key","key":"   "}}' >"$root/authwhitespace-data/auth.json"
single_profile authwhitespace catalog-unscoped "MASTRA_APP_DATA_DIR=$root/authwhitespace-data"

native_port=4153
native_base=http://127.0.0.1:$native_port
[[ -z $(ss -Hln "sport = :$native_port") ]] || { echo "Port $native_port is occupied." >&2; exit 2; }
native_pid=
fixture=
stop_native() {
    if [[ -n $native_pid ]]; then
        kill -TERM -- "$native_pid" 2>/dev/null || true
        wait "$native_pid" 2>/dev/null || true
        native_pid=
    fi
}
cleanup() {
    stop_native
    if [[ -n $fixture ]]; then rm -- "$fixture"; fi
}
trap cleanup EXIT
start_native() {
    local label=$1 i
    shift
    [[ -z $(ss -Hln "sport = :$native_port") ]] || { printf "Port %s is occupied before %s.\n" "$native_port" "$label" >&2; return 1; }
    "${clean[@]}" env "PORT=$native_port" "SCARLETT_PARITY_ORIGINAL_ROOT=$lab" "$@" "$root/run-native" >"$root/$label.log" 2>&1 & native_pid=$!
    for ((i=0;i<600;i++)); do
        curl -q --noproxy '*' -fsS --max-time 1 "$native_base/health" >/dev/null 2>&1 && ss -Hlnp "sport = :$native_port" | grep -q "pid=$native_pid," && return 0
        kill -0 "$native_pid" 2>/dev/null || break
        sleep .1
    done
    printf 'Native startup failed: %s\n' "$root/$label.log" >&2
    return 1
}

live_request() {
    local base=$1 dir=$2 n=$3
    curl -q --noproxy '*' -sS --max-time 10 -o "$dir/$n.body" -w '%{http_code}' "$base/web/config/models" >"$dir/$n.status"
}
live_sequence() {
    local base=$1 dir=$2 data=$3
    mkdir -p "$dir"
    live_request "$base" "$dir" 1
    printf '{}\n' >"$data/auth.json"
    live_request "$base" "$dir" 2
    rm -- "$data/auth.json"
    live_request "$base" "$dir" 3
}
live_original() {
    local pid i
    mkdir -p "$root/live-original-data"
    "${clean[@]}" "MASTRA_APP_DATA_DIR=$root/live-original-data" MASTRA_AUTO_REFRESH_PROVIDERS=false \
        setsid npm --prefix "$lab" run dev >"$root/live-original.log" 2>&1 & pid=$!
    for ((i=0;i<900;i++)); do
        curl -q --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1 && break
        kill -0 "$pid" 2>/dev/null || { cat "$root/live-original.log" >&2; return 1; }
        sleep .1
    done
    live_sequence "$base" "$root/live-original" "$root/live-original-data"
    kill -TERM -- "-$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    rm -f -- "$lab/.mastra/dev.lock"
}
live_original
mkdir -p "$root/live-native-data"
start_native auth-appears "MASTRA_APP_DATA_DIR=$root/live-native-data"
live_sequence "$native_base" "$root/live-native" "$root/live-native-data"
stop_native
for n in 1 2 3; do
    cmp -s "$root/live-original/$n.status" "$root/live-native/$n.status"
    jq -e -n --slurpfile a "$root/live-original/$n.body" --slurpfile b "$root/live-native/$n.body" '$a == $b' >/dev/null
done

for prefix in 'MASTRA_GATEWAY_VERSION=v2' 'MASTRA_GATEWAY_API_KEY=synthetic-placeholder' \
    'MASTRA_DEPLOYMENT_ID=synthetic-placeholder'; do
    name=${prefix%%=*}
    single_profile "launch-${name,,}" catalog-unscoped "$prefix"
done

# These paths must be relative to the original repo, not the Rust process's working directory.
for dotenv_file in .env .env.local .env.development; do
    (set -o noclobber; printf 'MASTRA_GATEWAY_VERSION=v2\n' >"$lab/$dotenv_file")
    fixture=$lab/$dotenv_file
    single_profile "dotenv-${dotenv_file#.}" catalog-unscoped
    rm -- "$fixture"
    fixture=
done
printf 'PASS: runtime auth file (including removal), live session, v2/key/deployment, and dotenv guards\n'
