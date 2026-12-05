#!/usr/bin/env bash
# Record the original Factory catalog against a fresh, disposable local database.
set -euo pipefail
if (($# != 2)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The model catalog recording requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the catalog recording in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || {
        printf 'The original lab must not contain a runtime env file.\n' >&2
        exit 2
    }
done
root=$(mktemp -d "$lab/model-catalog-oracle.XXXXXX")
mkdir -p "$root/home" "$root/empty" "$root/populated"
printf 'Model catalog oracle: %s\n' "$root"
inputs=$source_dir/model-catalog-inputs.jsonl
count=$(jq -s length "$inputs")
port=4152
base=http://127.0.0.1:$port
if [[ -n $(ss -Hln "sport = :$port") ]]; then
    printf 'The model catalog fixture port %s is already in use.\n' "$port" >&2
    exit 2
fi

clean_env=(env -i "PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
    FACTORY_STATE_SECRET=scarlett-model-catalog)
record() {
    local dir=$root/$1
    "${clean_env[@]}" "$recorder" app record "$dir" --name model-catalog --http --no-traps \
        --port "$port" --inputs "$inputs" --ready 'GET /health' --ready-timeout 32 --json \
        -- npm --prefix "$lab" run dev >"$dir/record.json"
    jq -e --argjson count "$count" '.cases == $count and (.recorded | length) == $count' "$dir/record.json"
    "${clean_env[@]}" "$recorder" app replay "$dir" --json >"$dir/replay.json"
    jq -e --argjson count "$count" '.total == $count and .passed == .total' "$dir/replay.json"
}

record empty
empty=$root/empty/rust/app-cases/http
populated=$root/populated/rust/app-cases/http
jq -e '. == {models:[]}' "$empty/catalog-unscoped.body"

# Seed through the shipped API. Saving with check:false does not call the provider.
"${clean_env[@]}" setsid npm --prefix "$lab" run dev >"$root/original-seed.log" 2>&1 &
server=$!
stop_server() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
}
trap stop_server EXIT
ready=false
for ((attempt=0; attempt<150; attempt++)); do
    if curl -q --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then
        ready=true
        break
    fi
    kill -0 "$server" 2>/dev/null || break
    sleep .2
done
if [[ $ready != true ]]; then
    printf 'Original did not become ready; see %s\n' "$root/original-seed.log" >&2
    exit 1
fi
seed() {
    jq -cn --arg name "$1" --argjson models "$2" '{name:$name,url:"https://fixture.example.invalid/v1",
        apiKey:"synthetic-fixture-key",models:$models,check:false}' |
        curl -q --noproxy '*' -fsS --max-time 5 -H 'Content-Type: application/json' -H "Origin: $base" \
            --data-binary @- "$base/web/config/custom-providers" |
        jq -e '.ok == true and .provider.hasApiKey == true'
}
seed 'Zeta Oracle' '["beta","alpha","beta"]'
seed 'Alpha Oracle' '["omega","alpha"]'
stop_server
trap - EXIT

record populated
jq -e '[.models[].id] == ["alpha-oracle/alpha","alpha-oracle/omega","zeta-oracle/alpha","zeta-oracle/beta"]
    and all(.models[]; .hasApiKey == true and .credentialHolder == "personal"
        and (keys == ["credentialHolder","hasApiKey","id","modelName","provider"]))' "$populated/catalog-unscoped.body"
jq -se '.[1] == (.[0] + {fallbackModelId:null})' \
    "$populated/catalog-unscoped.body" "$populated/catalog-user-scope.body"
jq -e '. == {fallbackModelId:null,models:[]}' "$populated/catalog-org-scope.body"
while IFS= read -r name; do
    # Seeding personal providers must only change the unscoped and user catalogs.
    diff -u "$empty/$name.toml" "$populated/$name.toml"
    case "$name" in
        catalog-unscoped|catalog-user-scope) continue ;;
    esac
    cmp "$empty/$name.body" "$populated/$name.body"
done < <(jq -r .name "$inputs")
for name in catalog-empty-scope catalog-case-sensitive-scope catalog-first-invalid-scope; do
    grep -Fxq 'status = 400' "$empty/$name.toml"
    jq -e '. == {error:"invalid_model_scope"}' "$empty/$name.body"
done
for name in catalog-session-id-alone catalog-resource-id-alone catalog-thread-id-alone \
    catalog-empty-thread-precedes-scope catalog-empty-explicit-session-id; do
    grep -Fxq 'status = 400' "$empty/$name.toml"
    jq -e '. == {error:"invalid_session_context"}' "$empty/$name.body"
done
for name in catalog-defaulted-session-address catalog-valid-session-precedes-scope; do
    grep -Fxq 'status = 403' "$empty/$name.toml"
    jq -e '. == {error:"session_model_policy_unavailable"}' "$empty/$name.body"
done
grep -Fxq 'status = 404' "$empty/catalog-local-missing-factory.toml"
jq -e '. == {error:"factory_project_not_found"}' "$empty/catalog-local-missing-factory.body"
cmp "$empty/catalog-first-valid-scope.body" "$empty/catalog-org-scope.body"
printf 'Recorded and replayed %s original requests in each catalog state.\n' "$count"
