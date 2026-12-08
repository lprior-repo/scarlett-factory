#!/usr/bin/env bash
# Replay the health and feature-flag probes that the original answers outside GET.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The config/health replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the config/health replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || {
        printf 'Refusing a lab with runtime env files.\n' >&2
        exit 2
    }
done
root=$(mktemp -d "$lab/config-health-replay.XXXXXX")
printf 'Config and health recording: %s\n' "$root"
wrapper=$root/run-native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab\nexec %q "$@"\n' \
    "$candidate" >"$wrapper"
chmod +x "$wrapper"

# Every non-GET probe below reaches the original fallback today. The GET and OPTIONS
# /health controls prove the boundary between the native and delegated methods.
jq -cn '
  def req($name; $method; $path; $headers; $body):
    {name: $name, method: $method, path: $path, headers: $headers}
    + (if $body == null then {} else {body: $body} end);
  req("health-get-native-control"; "GET"; "/health"; {}; null),
  req("health-post"; "POST"; "/health"; {"Content-Type": "application/json"}; "{}"),
  req("health-put"; "PUT"; "/health"; {}; null),
  req("health-patch"; "PATCH"; "/health"; {"Content-Type": "application/json"}; "{\"x\":1}"),
  req("health-delete"; "DELETE"; "/health"; {}; null),
  req("health-options-native-control"; "OPTIONS"; "/health";
      {"Origin": "http://localhost:3000", "Access-Control-Request-Method": "GET"}; null),
  req("features-get-with-origin"; "GET"; "/web/config/features"; {"Origin": "http://localhost:3000"}; null),
  req("features-get-with-query"; "GET"; "/web/config/features?probe=1"; {}; null),
  req("features-post"; "POST"; "/web/config/features"; {"Content-Type": "application/json"}; "{}"),
  req("features-put"; "PUT"; "/web/config/features"; {}; null),
  req("features-delete"; "DELETE"; "/web/config/features"; {}; null),
  req("features-options-preflight"; "OPTIONS"; "/web/config/features";
      {"Origin": "http://localhost:3000", "Access-Control-Request-Method": "GET",
       "Access-Control-Request-Headers": "content-type"}; null),
  req("features-options-bare"; "OPTIONS"; "/web/config/features"; {}; null)
' >"$root/inputs.jsonl"

mkdir -p "$root/recording"
original_cmd=(env GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token
    HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev)
"$recorder" app record "$root/recording" --name config-health --http --no-traps \
    --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- \
    "${original_cmd[@]}"
"$recorder" app replay "$root/recording" --build "$wrapper" --json >"$root/replay.json" || {
    cat "$root/replay.json" >&2
    exit 1
}
jq -e '.total == 13 and .passed == .total and .fallback.names == []' "$root/replay.json" >/dev/null
printf 'PASS: config features and health probes matched the shipped original without fallback.\n'
