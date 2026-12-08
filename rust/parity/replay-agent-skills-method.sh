#!/usr/bin/env bash
# Run in a loopback-only namespace against the disposable Scarlett DB.
# Records the original's answers for controller-skill requests that used to delegate before
# session validation: non-POST methods and controller ids that do not decode as UTF-8. Then replays
# the same inputs against native Rust with the Node path unavailable.
set -euo pipefail
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The agent-skills method replay requires the disposable Scarlett database.\n' >&2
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
root=$(mktemp -d "$output/agent-skills-method.XXXXXX")
mkdir -p "$root/home"
printf 'Agent-skills method replay: %s\n' "$root"
port=4155
origin=http://127.0.0.1:$port
key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
original_env=(env -i "PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_STATE_SECRET=scarlett-agent-skills-method
    "FACTORY_CREDENTIAL_ENCRYPTION_KEY=$key" MASTRA_AUTO_REFRESH_PROVIDERS=false)

# Non-POST methods are refused before any body or session check. The bad-path cases are POSTs whose
# controller id is not valid UTF-8; the original decides between a 400 and a route miss, and the
# native handler must give the same answer without a body or session check.
body='{\"sessionId\":\"00000000-0000-4000-8000-000000000001\",\"name\":\"fixture-skill\"}'
cat > "$root/inputs.jsonl" <<JSON
{"name":"get-prepare-method","method":"GET","path":"/web/agent-controller/code/skills/prepare","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"put-invoke-method","method":"PUT","path":"/web/agent-controller/code/skills/invoke","headers":{"origin":"$origin","content-type":"application/json"},"body":"$body"}
{"name":"delete-prepare-method","method":"DELETE","path":"/web/agent-controller/code/skills/prepare","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"patch-invoke-method","method":"PATCH","path":"/web/agent-controller/code/skills/invoke","headers":{"origin":"$origin","content-type":"application/json"},"body":"$body"}
{"name":"head-prepare-method","method":"HEAD","path":"/web/agent-controller/code/skills/prepare","headers":{"origin":"$origin"}}
{"name":"options-invoke-preflight","method":"OPTIONS","path":"/web/agent-controller/code/skills/invoke","headers":{"origin":"$origin","access-control-request-method":"POST"}}
{"name":"get-invoke-foreign-host","method":"GET","path":"/web/agent-controller/code/skills/invoke","headers":{"host":"fixture.example.invalid","accept":"application/json"}}
{"name":"get-bad-utf8-controller","method":"GET","path":"/web/agent-controller/%FF/skills/prepare","headers":{"origin":"$origin","accept":"application/json"}}
{"name":"post-bad-utf8-controller-invoke","method":"POST","path":"/web/agent-controller/%FF/skills/invoke","headers":{"origin":"$origin","content-type":"application/json"},"body":"$body"}
{"name":"post-truncated-utf8-controller-prepare","method":"POST","path":"/web/agent-controller/%C3/skills/prepare","headers":{"origin":"$origin","content-type":"application/json"},"body":"$body"}
{"name":"post-bad-utf8-controller-foreign-host","method":"POST","path":"/web/agent-controller/%FF/skills/invoke","headers":{"host":"fixture.example.invalid","content-type":"application/json"},"body":"$body"}
{"name":"post-bad-utf8-controller-no-body","method":"POST","path":"/web/agent-controller/%FE/skills/prepare","headers":{"origin":"$origin"}}
JSON
count=$(jq -s length "$root/inputs.jsonl")
[[ $count == 12 ]]

dir=$root/agent-skills-method
mkdir -p "$dir"
"${original_env[@]}" "$recorder" app record "$dir" \
    --name agent-skills-method --http --no-traps --port "$port" --inputs "$root/inputs.jsonl" \
    --ready 'GET /health' --ready-timeout 120 --json -- npm --prefix "$lab" run dev > "$dir/record.json"
printf '#!/bin/bash\nexport PATH=/no-node SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$dir/run-native"
chmod +x "$dir/run-native"
"${original_env[@]}" "$recorder" app replay "$dir" --build "$dir/run-native" --json > "$dir/replay.json" || {
    jq . "$dir/replay.json" >&2
    exit 1
}
jq -e --argjson total "$count" '.total == $total and .passed == $total and .fallback.cases == 0' "$dir/replay.json"
printf 'Agent-skills method replay passed: %s\n' "$root"
