#!/usr/bin/env bash
# Record the original Factory catalog against a fresh, disposable local database.
set -euo pipefail
if (($# < 2 || $# > 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING [CANDIDATE]\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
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
mkdir -p "$root/home" "$root/empty" "$root/populated" "$root/preferences" "$root/removal" "$root/saves"
if (($# == 3)); then
    candidate=$(realpath -e -- "$3")
    test -x "$candidate"
    printf '#!/bin/bash\nexport PATH=/no-node SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_COLD_MODEL_CATALOG=yes\nexec %q "$@"\n' \
        "$candidate" >"$root/run-native"
    chmod +x "$root/run-native"
fi
printf 'Model catalog oracle: %s\n' "$root"
inputs=$source_dir/model-catalog-inputs.jsonl
populated_inputs=$root/populated-inputs.jsonl
cat "$inputs" "$source_dir/model-catalog-policy-inputs.jsonl" >"$populated_inputs"
port=4152
base=http://127.0.0.1:$port
if [[ -n $(ss -Hln "sport = :$port") ]]; then
    printf 'The model catalog fixture port %s is already in use.\n' "$port" >&2
    exit 2
fi

clean_env=(env -i "PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
    FACTORY_STATE_SECRET=scarlett-model-catalog)
original_env=("${clean_env[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false)
record() {
    local dir=$root/$1 inputs=$2 count
    shift 2
    count=$(jq -s length "$inputs")
    "${original_env[@]}" "$recorder" app record "$dir" --name model-catalog --http --no-traps \
        --port "$port" --inputs "$inputs" --ready 'GET /health' --ready-timeout 32 --json "$@" \
        -- npm --prefix "$lab" run dev >"$dir/record.json"
    jq -e --argjson count "$count" '.cases == $count and (.recorded | length) == $count' "$dir/record.json"
    "${original_env[@]}" "$recorder" app replay "$dir" --json >"$dir/replay.json"
    jq -e --argjson count "$count" '.total == $count and .passed == .total' "$dir/replay.json"
}

replay_native() {
    local profile=$1 expected
    [[ -x $root/run-native ]] || return 0
    expected=$(jq '.recorded | length' "$root/$profile/rust/app-cases/rust-anything.json")
    local report=$root/$profile/native-replay.json
    if ! "${clean_env[@]}" "$recorder" app replay "$root/$profile" \
        --build "$root/run-native" --json >"$report"; then
        jq '{total, passed, fallback, failures}' "$report" >&2
        return 1
    fi
    jq -e --argjson expected "$expected" \
        '.total == $expected and .passed == .total and .fallback.cases == 0' "$report"
}

record_provider_saves() {
    local inputs=$source_dir/provider-save-inputs.jsonl hooks=$source_dir/provider-save-effects.sh
    local cases=$root/saves/rust/app-cases/http hook_command
    printf -v hook_command 'bash %q' "$hooks"
    record saves "$inputs" --db-reset "$hook_command reset" --db-dump "$hook_command dump"
    replay_native saves

    # The original tape must include successful writes, not just matching refusals.
    jq -e '.ok and .provider == {id:"save-oracle-shared",name:"Save Oracle Shared",
        url:"https://fixture.example.invalid/v1",hasApiKey:true,scope:"user",authScheme:"x-api-key",
        headers:[{name:"X-Secret",secret:true},{name:"X-Public",secret:false,value:"public-one"}],
        models:["a","a","b"]}' "$cases/16-save-create-personal-with-secrets.body"
    jq -e '.ok and .provider.scope == "org" and (.provider.hasApiKey | not)' \
        "$cases/18-save-org-same-name.body"
    jq -se '.[0].provider.lastCheck == {at:"2026-02-01T00:00:00.000Z",ok:true}
        and (.[1].provider | has("lastCheck") | not)' "$cases/21-save-rename-seeded-keeps-last-check.body" \
        "$cases/22-save-endpoint-change-invalidates-last-check.body"
    jq -se '.[0].provider.hasApiKey and .[0].provider.headers == [
        {name:"x-secret",secret:true},{name:"X-Public",secret:false,value:"public-one"}]
        and .[1].provider.headers == [{name:"X-Public",secret:false,value:"public-one"},{name:"x-secret",secret:true}]
        and .[1].provider.models == ["after-move"]' "$cases/23-save-rename-shared-keeps-secrets.body" \
        "$cases/29-save-change-host-with-new-secrets.body"
    jq -se 'map(.error) == ["header_value_required","api_key_required","api_key_required","api_key_required",
        "header_value_required","provider_name_taken","header_refused"]' \
        "$cases/24-save-secret-to-public-requires-new-value.body" "$cases/25-save-host-change-requires-key.body" \
        "$cases/26-save-port-change-requires-key.body" "$cases/27-save-scheme-change-requires-key.body" \
        "$cases/28-save-host-change-requires-secret-header.body" "$cases/31-save-rename-conflict-does-not-overwrite.body" \
        "$cases/32-save-resolved-scheme-refuses-key-header.body"
    jq -se '[.[0].models[].id | select(startswith("save-oracle-"))] ==
        ["save-oracle-personal/after-move","save-oracle-renamed/renamed"]
        and [.[1].models[].id | select(startswith("save-oracle-"))] == ["save-oracle-org-renamed/org-after-edit"]' \
        "$cases/35-save-personal-models-after-save.body" "$cases/36-save-org-models-after-save.body"
    "${clean_env[@]}" bash "$hooks" dump | jq -e 'length == 6
        and ([.[] | select(.creator == "foreign-creator" or .creator == "peer-creator")
            | [.provider,.models,.edited]] == [["save-oracle-foreign",["foreign-model"],false],
                                             ["save-oracle-peer",["peer-model"],false]])
        and ([.[] | select(.key == "encrypted" and .headers == "encrypted")
            | [.org,.user,.creator,.provider,.models,.edited]] ==
              [["local","local","local","save-oracle-personal",["after-move"],true]])
        and all(.[]; .key != "unsealed" and .headers != "unsealed")'
    printf 'Recorded and replayed %s provider save requests.\n' "$(jq -s length "$inputs")"
}

if [[ ${SCARLETT_PARITY_PROVIDER_SAVE_ONLY:-} == yes ]]; then
    record_provider_saves
    exit
fi

record empty "$inputs"
empty=$root/empty/rust/app-cases/http
populated=$root/populated/rust/app-cases/http
jq -e '. == {models:[]}' "$empty/catalog-unscoped.body"
replay_native empty

# Seed through the shipped API. Saving with check:false does not call the provider.
"${original_env[@]}" setsid npm --prefix "$lab" run dev >"$root/original-seed.log" 2>&1 &
server=$!
stop_server() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
}
wait_for_server() {
    local address=$1 pid=$2 log=$3 attempt
    for ((attempt=0; attempt<150; attempt++)); do
        if curl -q --noproxy '*' -fsS --max-time 1 "$address/health" >/dev/null 2>&1; then
            return 0
        fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .2
    done
    printf 'Server did not become ready; see %s\n' "$log" >&2
    return 1
}
trap stop_server EXIT
wait_for_server "$base" "$server" "$root/original-seed.log"
seed() {
    jq -cn --arg name "$1" --argjson models "$2" --arg scope "$3" \
        '{name:$name,url:"https://fixture.example.invalid/v1",apiKey:"synthetic-fixture-key",
          models:$models,scope:$scope,check:false}' |
        curl -q --noproxy '*' -fsS --max-time 5 -H 'Content-Type: application/json' -H "Origin: $base" \
            --data-binary @- "$base/web/config/custom-providers" |
        jq -e --arg scope "$3" '.ok == true and .provider.hasApiKey == true and .provider.scope == $scope'
}
seed 'Zeta Oracle' '["beta","alpha","beta"]' user
seed 'Alpha Oracle' '["omega","alpha"]' user
seed 'Org Oracle' '["shared"]' org
packs='{"modelPacks":[{"id":"personal","name":"Personal","models":[{"modelId":"alpha-oracle/alpha","thinkingLevel":"low"}]}],"defaultModelPackId":"personal"}'
curl -q --noproxy '*' -fsS --max-time 5 -X PUT -H 'Content-Type: application/json' -H "Origin: $base" \
    --data-binary "$packs" "$base/web/config/model-packs" >"$root/personal-packs.json"
jq -e --argjson packs "$packs" '.modelPacks == $packs.modelPacks and .defaultModelPackId == $packs.defaultModelPackId' \
    "$root/personal-packs.json"
stop_server
trap - EXIT

for fixture in project-storage transcript session-storage; do
    "${clean_env[@]}" psql -Xq -v ON_ERROR_STOP=1 "$expected_db" -f "$source_dir/$fixture-fixtures.sql"
done
"${clean_env[@]}" psql -Xq -v ON_ERROR_STOP=1 "$expected_db" -f <(. "$source_dir/sql/model-catalog-session-fixtures.sh"; model_catalog_session_fixtures_sql)
record populated "$populated_inputs"
replay_native populated
jq -e '.fallbackModelId == null
    and [.models[].id] == ["alpha-oracle/alpha","alpha-oracle/omega","zeta-oracle/alpha","zeta-oracle/beta"]
    and all(.models[]; .hasApiKey == true and .credentialHolder == "personal"
        and (keys == ["credentialHolder","hasApiKey","id","modelName","provider"]))' "$populated/catalog-user-scope.body"
jq -e '. == {fallbackModelId:null,models:[{id:"org-oracle/shared",provider:"org-oracle",
    modelName:"shared",hasApiKey:true,credentialHolder:"organization"}]}' "$populated/catalog-org-scope.body"
jq -se '.[2] == {models: (.[0].models + .[1].models | sort_by(.id))}' \
    "$populated/catalog-user-scope.body" "$populated/catalog-org-scope.body" "$populated/catalog-unscoped.body"
for name in catalog-first-valid-scope catalog-hybrid-project catalog-factory-project; do
    grep -Fxq 'status = 200' "$populated/$name.toml"
    cmp "$populated/$name.body" "$populated/catalog-org-scope.body"
done
for name in catalog-scope-precedes-factory catalog-user-project; do
    grep -Fxq 'status = 200' "$populated/$name.toml"
    cmp "$populated/$name.body" "$populated/catalog-user-scope.body"
done
for name in catalog-local-personal-session catalog-linked-owner-session catalog-channel-session \
    catalog-mismatched-binding-resource; do
    grep -Fxq 'status = 200' "$populated/$name.toml"
    jq -se '.[2] == {modelPacks:.[0].modelPacks,defaultModelPackId:.[0].defaultModelPackId,
        modelSelection:{kind:"model"},modelScope:"user",defaultModelId:.[0].modelId,
        personalThinkingLevel:.[0].thinkingLevel,models:.[1].models}' \
        "$root/personal-packs.json" "$populated/catalog-user-scope.body" "$populated/$name.body"
done
grep -Fxq 'status = 200' "$populated/catalog-factory-project-session.toml"
jq -se '.[1] == {modelPacks:[],defaultModelPackId:null,modelSelection:{kind:"model"},
    modelScope:"factory",defaultModelId:null,personalThinkingLevel:null,models:.[0].models}' \
    "$populated/catalog-org-scope.body" "$populated/catalog-factory-project-session.body"
for name in catalog-foreign-private-session catalog-ambiguous-binding catalog-orphaned-binding \
    catalog-foreign-project-session; do
    grep -Fxq 'status = 403' "$populated/$name.toml"
    jq -e '. == {error:"session_model_policy_unavailable"}' "$populated/$name.body"
done
grep -Fxq 'status = 200' "$populated/catalog-shared-peer-session.toml"
jq -e '. == {modelPacks:[{id:"default",name:"Default",models:[{modelId:"peer/legacy",thinkingLevel:"medium"}]}],
    defaultModelPackId:"default",modelSelection:{kind:"model"},modelScope:"user",
    defaultModelId:"peer/legacy",personalThinkingLevel:"medium",models:[]}' \
    "$populated/catalog-shared-peer-session.body"
grep -Fxq 'status = 200' "$populated/catalog-hybrid-historical-run.toml"
jq -se '.[1] == {modelPacks:[{id:"default",name:"Default",
    models:[{modelId:"anthropic/claude-x",thinkingLevel:"high"}]}],
    defaultModelPackId:"default",modelSelection:{kind:"model"},modelScope:"factory",
    defaultModelId:"anthropic/claude-x",personalThinkingLevel:null,models:.[0].models}' \
    "$populated/catalog-org-scope.body" "$populated/catalog-hybrid-historical-run.body"
grep -Fxq 'status = 200' "$populated/catalog-binding-project-override.toml"
cmp "$populated/catalog-factory-project-session.body" "$populated/catalog-binding-project-override.body"
grep -Fxq 'status = 404' "$populated/catalog-foreign-project.toml"
cmp "$populated/catalog-foreign-project.body" "$empty/catalog-local-missing-factory.body"
while IFS= read -r name; do
    # Seeded providers change successful catalogs, but not unrelated refusals.
    diff -u "$empty/$name.toml" "$populated/$name.toml"
    case "$name" in
        catalog-unscoped|catalog-user-scope|catalog-org-scope|catalog-first-valid-scope|providers-*) continue ;;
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
for state in "$empty" "$populated"; do
    for name in providers-browser providers-with-query providers-no-accept; do
        grep -Fxq 'status = 200' "$state/$name.toml"
        cmp "$state/providers-browser.body" "$state/$name.body"
    done
done
jq -e '. == {providers:[{provider:"mastra",source:"none",orgKey:false}],orgKeyAdmin:true}' \
    "$empty/providers-browser.body"
jq -e '. == {providers:[
    {provider:"alpha-oracle",source:"stored-user",custom:true,userCredential:"api_key"},
    {provider:"mastra",source:"none",orgKey:false},
    {provider:"org-oracle",source:"stored-org",custom:true,orgCredential:"api_key",orgKey:true},
    {provider:"zeta-oracle",source:"stored-user",custom:true,userCredential:"api_key"}
  ],orgKeyAdmin:true}' "$populated/providers-browser.body"

preferences_inputs=$source_dir/personal-model-inputs.jsonl
record preferences "$preferences_inputs"
replay_native preferences
preferences=$root/preferences/rust/app-cases/http
jq -e '. == {modelId:null,thinkingLevel:null,modelPacks:[],defaultModelPackId:null}' \
    "$preferences/02-personal-empty.body"
cmp "$preferences/02-personal-empty.body" "$preferences/22-personal-absent-after-clear.body"
cmp "$preferences/06-personal-default-legacy-pack.body" \
    "$preferences/15-personal-default-unchanged-after-refusals.body"
jq -e '. == {modelId:"alpha-oracle/omega",thinkingLevel:"medium",defaultModelPackId:"default",
    modelPacks:[{id:"default",name:"Default",models:[{modelId:"alpha-oracle/omega",thinkingLevel:"medium"}]}]}' \
    "$preferences/06-personal-default-legacy-pack.body"
grep -Fxq 'status = 400' "$preferences/14-personal-packs-name-too-long.toml"
jq -e '.defaultModelPackId == "astral" and (.modelPacks[0].name | length) == 21' \
    "$preferences/16-personal-packs-astral-name.body"
jq -se '.[1] == (.[0] | .modelId = "alpha-oracle/omega"
    | .modelPacks[1].models |= ([{modelId:"alpha-oracle/omega",thinkingLevel:"high"}, .[2]]))' \
    "$preferences/17-personal-packs-replace.body" "$preferences/19-personal-default-retains-tail.body"
jq -se '.[0] as $defaults | .[1] | .modelScope == "user" and .defaultModelId == "alpha-oracle/omega"
    and .personalThinkingLevel == "high" and .modelPacks == $defaults.modelPacks' \
    "$preferences/19-personal-default-retains-tail.body" "$preferences/20-personal-session-reads-new-default.body"
[[ $("${clean_env[@]}" psql -XAt "$expected_db" -c \
    "SELECT user_id || ':' || model_id FROM user_default_models ORDER BY org_id, user_id") == peer-user:peer/legacy ]]

# Damage a stored header only after startup to exercise the catalog, not startup migration.
(
    damaged="mastra:factory-secret:v1:!!!"
    cleanup_damage() {
        stop_server
        "${clean_env[@]}" psql -Xq -v ON_ERROR_STOP=1 "$expected_db" -v damaged="$damaged" <<'SQL'
UPDATE user_custom_providers SET headers = NULL
WHERE org_id = 'local' AND user_id = 'local' AND provider_id = 'alpha-oracle' AND headers = :'damaged';
SQL
    }
    get_models() {
        curl -q --noproxy '*' -fsS --max-time 5 "$1/web/config/models$2"
    }
    "${original_env[@]}" setsid npm --prefix "$lab" run dev >"$root/original-damage.log" 2>&1 &
    server=$!
    trap cleanup_damage EXIT
    wait_for_server "$base" "$server" "$root/original-damage.log"
    get_models "$base" '?scope=user' | cmp "$populated/catalog-user-scope.body" -
    "${clean_env[@]}" psql -XAt -v ON_ERROR_STOP=1 "$expected_db" -v damaged="$damaged" <<'SQL' | grep -Fxq alpha-oracle
UPDATE user_custom_providers SET headers = :'damaged'
WHERE org_id = 'local' AND user_id = 'local' AND provider_id = 'alpha-oracle' AND headers IS NULL
RETURNING provider_id;
SQL
    get_models "$base" '?scope=user' >"$root/damaged-user.json"
    get_models "$base" '?scope=org' >"$root/healthy-org.json"
    get_models "$base" '' >"$root/damaged-unscoped.json"
    jq -e '. == {fallbackModelId:null,models:[]}' "$root/damaged-user.json"
    cmp "$root/healthy-org.json" "$populated/catalog-org-scope.body"
    jq -e '. == {models:[]}' "$root/damaged-unscoped.json"
    if [[ -x $root/run-native ]]; then
        stop_server
        "${clean_env[@]}" setsid "$root/run-native" >"$root/native-damage.log" 2>&1 &
        server=$!
        wait_for_server "$base" "$server" "$root/native-damage.log"
        get_models "$base" '?scope=user' | cmp "$root/damaged-user.json" -
        get_models "$base" '?scope=org' | cmp "$root/healthy-org.json" -
        get_models "$base" '' | cmp "$root/damaged-unscoped.json" -
    fi
)

removal_inputs=$source_dir/provider-removal-inputs.jsonl
hooks=$source_dir/provider-removal-effects.sh
printf -v hook_command 'bash %q' "$hooks"
record removal "$removal_inputs" --db-reset "$hook_command reset" --db-dump "$hook_command dump"
replay_native removal
removal=$root/removal/rust/app-cases/http
for name in 04-removal-decoded-personal-id-and-first-scope 09-removal-organization-delete \
    12-removal-unrecognized-scope-is-personal; do
    grep -Fxq 'status = 200' "$removal/$name.toml"
    jq -e '. == {ok:true}' "$removal/$name.body"
done
for name in 02-removal-peer-provider-not-owned 03-removal-org-only-does-not-match-personal \
    05-removal-personal-repeat 10-removal-organization-repeat; do
    grep -Fxq 'status = 404' "$removal/$name.toml"
    jq -e '. == {error:"custom_provider_not_found",message:"This provider no longer exists."}' "$removal/$name.body"
done
jq -se '[.[0].providers[] | select(.id == "remove-oracle-shared") | .scope] == ["user","org"]
    and [.[1].providers[] | select(.id == "remove-oracle-shared") | .scope] == ["org"]
    and [.[2].providers[].id | select(startswith("remove-oracle-"))] == ["remove-oracle-org"]' \
    "$removal/01-removal-settings-before.body" "$removal/06-removal-settings-after-personal-delete.body" \
    "$removal/13-removal-settings-after-delete.body"
jq -se '([.[0].models[].id | select(startswith("remove-oracle-"))] == ["remove-oracle-personal/personal-only"])
    and ([.[1].models[].id | select(startswith("remove-oracle-shared/"))] == ["remove-oracle-shared/org-model"])
    and (.[2].models == [.[1].models[] | select(.provider != "remove-oracle-shared")])' \
    "$removal/07-removal-personal-models-after-delete.body" "$removal/08-removal-org-models-before-delete.body" \
    "$removal/11-removal-org-models-after-delete.body"
"${clean_env[@]}" bash "$hooks" dump | jq -e 'length == 5
    and ([.[] | select(.[0] == "local" and .[1] == "peer-user") | .[2]] ==
        ["remove-oracle-peer","remove-oracle-shared"])
    and ([.[] | select(.[0] == "foreign-org")] | length) == 2
    and ([.[] | select(.[0] == "local" and .[1] == null) | .[2]] == ["remove-oracle-org"])'
printf 'Recorded and replayed %s empty, %s populated, %s personal preference, and %s provider removal requests.\n' \
    "$(jq -s length "$inputs")" "$(jq -s length "$populated_inputs")" \
    "$(jq -s length "$preferences_inputs")" "$(jq -s length "$removal_inputs")"
record_provider_saves
