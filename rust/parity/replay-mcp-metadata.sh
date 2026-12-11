#!/usr/bin/env bash
# Compare the public MCP discovery document, not token verification or the tool endpoint.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 3)); then printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2; exit 2; fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    echo 'Requires the isolated Scarlett parity database.' >&2; exit 2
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
root=$(mktemp -d "${TMPDIR:-/tmp}/mcp-metadata.XXXXXX")
printf 'MCP metadata replay: %s\n' "$root"
mkdir -p "$root/home" "$root/ui"
cp -- "$lab/src/mastra/public/factory/index.html" "$root/ui/index.html"
inputs=$source_dir/mcp-metadata-inputs.jsonl
count=$(jq -s length "$inputs")
port=4162; base=http://127.0.0.1:$port
route=/.well-known/oauth-protected-resource/mcp
[[ -z $(ss -Hln "sport = :$port") ]] || { echo "Port $port is occupied." >&2; exit 2; }
clean=(env -i "PATH=$PATH" "SCARLETT_PARITY_ORIGINAL_ROOT=$lab" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC HOST=127.0.0.1
    "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=scarlett-mcp-metadata)
original_env=("${clean[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false)
issuer=https://issuer.example.invalid/realm/
printf -v issuer_env 'MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER=\xc2\xa0%s\t ' "$issuer"
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' \
    "$candidate" >"$root/run-native"
chmod +x "$root/run-native"
response=$root/response.json
fail() {
    printf 'MCP metadata check failed: %s\n' "$1" >&2
    if [[ -n ${2:-} && -s $2 ]]; then head -c 512 "$2" >&2; printf '\n' >&2; fi
    exit 1
}

replay() {
    local profile=$1 resource=$2
    shift 2
    # Given an issuer and a public URL profile, record the actual shipped route.
    mkdir -- "$root/$profile"
    "${original_env[@]}" "MASTRACODE_UI_DIST=$root/ui" "$issuer_env" "$@" "$recorder" app record "$root/$profile" --name mcp-metadata --http --no-traps \
        --port "$port" --inputs "$inputs" --ready 'GET /health' --ready-timeout 60 --json -- \
        npm --prefix "$lab" run dev >"$root/$profile-record.json"
    jq -e --argjson n "$count" '.cases == $n and (.recorded|length) == $n' "$root/$profile-record.json" >/dev/null \
        || fail "original recording for $profile does not contain $count cases"
    jq -e --arg resource "$resource" --arg issuer "$issuer" '. == {resource:$resource,
        authorization_servers:[$issuer], bearer_methods_supported:["header"], resource_name:"Mastra Factory"}' \
        "$root/$profile/rust/app-cases/http/mcp-metadata-default-request.body" >/dev/null \
        || fail "$profile default metadata body differs from $resource" "$root/$profile/rust/app-cases/http/mcp-metadata-default-request.body"
    jq -e '. == {knowledge:false,mcp:true}' \
        "$root/$profile/rust/app-cases/http/mcp-feature-enabled.body" >/dev/null \
        || fail "$profile feature flag body is not {knowledge:false,mcp:true}" "$root/$profile/rust/app-cases/http/mcp-feature-enabled.body"
    # When the same requests hit Rust with the SPA enabled, metadata is still served by the API.
    # Then every recorded response must match with no original processes or fallback requests.
    local report=$root/$profile-native.json
    if ! "${clean[@]}" "$issuer_env" "$@" "MASTRACODE_UI_DIST=$root/ui" "$recorder" app replay "$root/$profile" \
        --build "$root/run-native" --json >"$report"; then
        jq '{total,passed,fallback,failures}' "$report" >&2; return 1
    fi
    jq -e --argjson n "$count" '.total == $n and .passed == .total and .fallback.cases == 0' "$report" >/dev/null \
        || fail "$profile native replay was not $count/$count exact with zero fallback" "$report"
    printf 'PASS: MCP metadata and feature flag (%s), %s/%s exact native responses with zero fallback\n' "$profile" "$count" "$count"
}

# Without a usable issuer the original never mounts discovery; record its actual responses and replay them.
replay_unmounted() {
    local profile=$1
    shift
    mkdir -- "$root/$profile"
    "${original_env[@]}" "MASTRACODE_UI_DIST=$root/ui" "$@" "$recorder" app record "$root/$profile" --name mcp-metadata --http --no-traps \
        --port "$port" --inputs "$inputs" --ready 'GET /health' --ready-timeout 60 --json -- \
        npm --prefix "$lab" run dev >"$root/$profile-record.json"
    jq -e --argjson n "$count" '.cases == $n and (.recorded|length) == $n' "$root/$profile-record.json" >/dev/null \
        || fail "original recording for $profile does not contain $count cases"
    local report=$root/$profile-native.json
    if ! "${clean[@]}" "$@" "MASTRACODE_UI_DIST=$root/ui" "$recorder" app replay "$root/$profile" \
        --build "$root/run-native" --json >"$report"; then
        jq '{total,passed,fallback,failures}' "$report" >&2; return 1
    fi
    jq -e --argjson n "$count" '.total == $n and .passed == .total and .fallback.cases == 0' "$report" >/dev/null \
        || fail "$profile native replay was not $count/$count exact with zero fallback" "$report"
    printf 'PASS: MCP metadata unmounted (%s), %s/%s exact native responses with zero fallback\n' "$profile" "$count" "$count"
}

replay explicit https://factory.example.invalid/base/mcp 'MASTRACODE_PUBLIC_URL=https://factory.example.invalid/base///'
replay default http://localhost:4111/mcp
replay empty /mcp 'MASTRACODE_PUBLIC_URL='
replay_unmounted disabled
replay_unmounted blank 'MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER=   '

native_pid=; dotenv=
stop() {
    if [[ -n $native_pid ]]; then kill -TERM -- "$native_pid" 2>/dev/null || true; wait "$native_pid"; native_pid=; fi
}
cleanup() { stop; if [[ -n $dotenv ]]; then rm -- "$dotenv"; fi; }
trap cleanup EXIT
start() {
    local label=$1
    shift
    "${clean[@]}" "MASTRACODE_UI_DIST=$root/ui" "$@" "$root/run-native" >"$root/$label.log" 2>&1 & native_pid=$!
    # The original's boot timeout is 60s; tune with SCARLETT_NATIVE_BOOT_TIMEOUT.
    local boot_timeout=${SCARLETT_NATIVE_BOOT_TIMEOUT:-60} deadline
    deadline=$((SECONDS+boot_timeout))
    while ((SECONDS < deadline)); do
        curl -q --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1 && return 0
        kill -0 "$native_pid" 2>/dev/null || break; sleep .1
    done
    echo "Native startup failed; inspect $root/$label.log" >&2; tail -n 40 "$root/$label.log" >&2; return 1
}
status() { curl -q --noproxy '*' -sS --max-time 4 -o "$response" -w '%{http_code}' "$@"; }
# Without an issuer or a blank issuer, do not invent metadata.
start disabled
[[ $(status "$base/") == 200 ]] || fail "SPA root is not 200" "$response"
cmp -s "$root/ui/index.html" "$response" || fail "SPA root body differs from the fixture" "$response"
[[ $(status "$base/web/config/features") == 200 ]] || fail "features without an issuer is not 200" "$response"
jq -e '. == {knowledge:false,mcp:false}' "$response" >/dev/null || fail "features without an issuer body differs" "$response"
stop
start blank 'MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER=   '
[[ $(status "$base/web/config/features") == 200 ]] || fail "features with a blank issuer is not 200" "$response"
jq -e '. == {knowledge:false,mcp:false}' "$response" >/dev/null || fail "features with a blank issuer body differs" "$response"
stop
start guarded "$issuer_env"
[[ $(status "$base$route") == 200 ]] || fail "guarded metadata is not 200" "$response"
[[ $(status -H 'Accept: text/html' "$base/mcp") == 401 ]] || fail "guarded unauthenticated /mcp is not 401" "$response"
[[ $(status -X POST "$base$route") == 404 ]] || fail "guarded metadata POST is not 404" "$response"
[[ $(status "$base$route/") == 404 ]] || fail "guarded metadata trailing slash is not 404" "$response"
# Dotenv files are a startup snapshot: a file created while the original runs is not read.
( set -o noclobber; printf 'MASTRACODE_PUBLIC_URL=http://changed.example.invalid\n' >"$lab/.env.local" ) \
    || fail "could not create the runtime dotenv fixture"
dotenv=$lab/.env.local
[[ $(status "$base$route") == 200 ]] || fail "metadata with a runtime dotenv file is not 200" "$response"
jq -e '.resource == "http://localhost:4111/mcp"' "$response" >/dev/null \
    || fail "a runtime dotenv file changed the boot metadata origin" "$response"
rm -- "$dotenv"; dotenv=
stop
# A startup dotenv file is read by the original, so its recorded metadata is replayed natively.
( set -o noclobber; printf 'MASTRACODE_PUBLIC_URL=http://changed.example.invalid\n' >"$lab/.env.development" ) \
    || fail "could not create the startup dotenv fixture"
dotenv=$lab/.env.development
replay startup-dotenv http://changed.example.invalid/mcp
rm -- "$dotenv"; dotenv=
printf 'PASS: disabled and blank issuer, other metadata methods and paths, runtime dotenv snapshot, and startup dotenv replay\n'
