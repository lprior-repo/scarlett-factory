#!/usr/bin/env bash
# Replay unmatched paths (the catch-all) recorded from the original SPA dev server, native-only.
set -euo pipefail
if (($# != 3)); then printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2; exit 2; fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    echo 'Requires the isolated Scarlett parity database.' >&2; exit 2
fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1"); recorder=$(realpath -e -- "$2"); candidate=$(realpath -e -- "$3"); test -x "$candidate"
for file in "$lab"/.env*; do
    [[ (! -e $file && ! -L $file) || ${file##*/} == .env.example ]] || {
        echo 'Original lab has a runtime env file.' >&2; exit 2
    }
done
root=$(mktemp -d "$lab/web-not-found.XXXXXX")
printf 'Web catch-all replay: %s\n' "$root"
mkdir -p "$root/home" "$root/ui"
cp -- "$lab/src/mastra/public/factory/index.html" "$root/ui/index.html"
inputs=$source_dir/web-not-found-inputs.jsonl
count=$(jq -s length "$inputs")
port=4171; base=http://127.0.0.1:$port
[[ -z $(ss -Hln "sport = :$port") ]] || { echo "Port $port is occupied." >&2; exit 2; }
clean=(env -i "PATH=$PATH" "SCARLETT_PARITY_ORIGINAL_ROOT=$lab" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC HOST=127.0.0.1
    "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=scarlett-web-not-found)
original_env=("${clean[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false)
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' \
    "$candidate" >"$root/run-native"
chmod +x "$root/run-native"

fail() {
    printf 'Web catch-all check failed: %s\n' "$1" >&2
    if [[ -n ${2:-} && -s $2 ]]; then head -c 512 "$2" >&2; printf '\n' >&2; fi
    exit 1
}

recording=$root
"${original_env[@]}" "MASTRACODE_UI_DIST=$root/ui" "$recorder" app record "$recording" --name web-not-found --http --no-traps \
    --port "$port" --inputs "$inputs" --ready 'GET /health' --ready-timeout 60 --json -- \
    npm --prefix "$lab" run dev >"$root/record.json"
jq -e --argjson n "$count" '.cases == $n and (.recorded|length) == $n' "$root/record.json" >/dev/null \
    || fail "original recording does not contain $count cases" "$root/record.json"

report=$root/native.json
if ! "${clean[@]}" "MASTRACODE_UI_DIST=$root/ui" "$recorder" app replay "$recording" \
    --build "$root/run-native" --json >"$report"; then
    jq '{total,passed,fallback,failures}' "$report" >&2; exit 1
fi
jq -e --argjson n "$count" '.total == $n and .passed == .total and .fallback.cases == 0' "$report" >/dev/null \
    || fail "native replay was not $count/$count exact with zero fallback" "$report"
printf 'PASS: web catch-all (%s unmatched-path cases), %s/%s exact native responses with zero fallback\n' "$count" "$count" "$count"
