#!/usr/bin/env bash
# Run in a loopback-only namespace against the disposable Scarlett DB.
# Records provider-key PUT/DELETE and the provider listing read-back from the original,
# then replays the same inputs against native Rust with the Node path unavailable.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The provider-key replay requires the disposable Scarlett database.\n' >&2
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
root=$(mktemp -d "$output/provider-keys.XXXXXX")
mkdir -p "$root/home"
printf 'Provider key replay: %s\n' "$root"
port=4154
origin=http://127.0.0.1:$port
key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
original_env=(env -i "PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 "PGPORT=${PGPORT:-54339}" PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_STATE_SECRET=scarlett-provider-keys
    "FACTORY_CREDENTIAL_ENCRYPTION_KEY=$key" MASTRA_AUTO_REFRESH_PROVIDERS=false)

# Every write goes to the original and to the replay; each case is order-dependent only through
# the listing read-back, which must match the same database state on both sides.
cat > "$root/inputs.jsonl" <<JSON
{"name":"put-openai-valid","method":"PUT","path":"/web/config/providers/openai/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"key\\":\\"synthetic-openai-key\\"}"}
{"name":"list-after-openai-put","method":"GET","path":"/web/config/providers","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"put-anthropic-org-body-scope","method":"PUT","path":"/web/config/providers/anthropic/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"key\\":\\"synthetic-anthropic-key\\",\\"scope\\":\\"org\\"}"}
{"name":"put-google-trimmed-key","method":"PUT","path":"/web/config/providers/google/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"key\\":\\"  synthetic-google-key  \\"}"}
{"name":"put-missing-key","method":"PUT","path":"/web/config/providers/openai/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{}"}
{"name":"put-blank-key","method":"PUT","path":"/web/config/providers/openai/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"key\\":\\"   \\"}"}
{"name":"put-non-string-key","method":"PUT","path":"/web/config/providers/openai/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"key\\":7}"}
{"name":"put-invalid-json","method":"PUT","path":"/web/config/providers/openai/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{not json"}
{"name":"put-null-body","method":"PUT","path":"/web/config/providers/openai/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"null"}
{"name":"put-deployment-provider","method":"PUT","path":"/web/config/providers/amazon-bedrock/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"key\\":\\"synthetic-bedrock-key\\"}"}
{"name":"put-unknown-provider-echo","method":"PUT","path":"/web/config/providers/not-a-real-provider/key","headers":{"origin":"$origin","content-type":"application/json"},"body":"{\\"key\\":\\"synthetic-unknown-key\\"}"}
{"name":"list-after-puts","method":"GET","path":"/web/config/providers","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"delete-openai-user-scope","method":"DELETE","path":"/web/config/providers/openai/key","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"delete-anthropic-org-query","method":"DELETE","path":"/web/config/providers/anthropic/key?scope=org","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"delete-amazon-bedrock-deployment","method":"DELETE","path":"/web/config/providers/amazon-bedrock/key","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"get-key-path-not-found","method":"GET","path":"/web/config/providers/openai/key","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"put-foreign-host-unauthorized","method":"PUT","path":"/web/config/providers/openai/key","headers":{"host":"fixture.example.invalid","content-type":"application/json"},"body":"{\\"key\\":\\"synthetic-openai-key\\"}"}
{"name":"delete-google-cleanup","method":"DELETE","path":"/web/config/providers/google/key","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"delete-anthropic-cleanup","method":"DELETE","path":"/web/config/providers/anthropic/key","headers":{"origin":"$origin","accept":"application/json"}}
JSON
count=$(jq -s length "$root/inputs.jsonl")
[[ $count == 19 ]]

psql_db() {
    env -i "PATH=$PATH" "HOME=$root/home" psql -Xqt -v ON_ERROR_STOP=1 "$expected_db" -c "$1"
}
# Provider keys are rows in model_provider_credentials; every run starts from an empty table so
# the recording and the native replay see the same state.
reset_credentials() {
    psql_db "DO \$\$ BEGIN IF to_regclass('public.model_provider_credentials') IS NOT NULL THEN DELETE FROM model_provider_credentials; END IF; END \$\$"
}
reset_credentials
dir=$root/provider-keys
mkdir -p "$dir"
"${original_env[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false "$recorder" app record "$dir" \
    --name provider-keys --http --no-traps --port "$port" --inputs "$root/inputs.jsonl" \
    --ready 'GET /health' --ready-timeout 120 --json -- npm --prefix "$lab" run dev > "$dir/record.json"
printf '#!/bin/bash\nexport PATH=/no-node SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$dir/run-native"
chmod +x "$dir/run-native"
reset_credentials
"${original_env[@]}" "$recorder" app replay "$dir" --build "$dir/run-native" --json > "$dir/replay.json" || {
    jq . "$dir/replay.json" >&2
    exit 1
}
jq -e --argjson total "$count" '.total == $total and .passed == $total and .fallback.cases == 0' "$dir/replay.json"
reset_credentials
printf 'Provider key replay passed: %s\n' "$root"
