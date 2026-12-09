#!/usr/bin/env bash
# Run inside the isolated PostgreSQL lab after bootstrapping and loading project-storage-fixtures.sql.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)

if (($# != 4)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR DIOXUS_PUBLIC_DIR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The native HTTP replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the native HTTP replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
export MASTRACODE_UI_DIST
MASTRACODE_UI_DIST=$(realpath -e -- "$4")
test -x "$recorder" && test -x "$candidate" && test -r "$lab/package.json"
index=$(<"$MASTRACODE_UI_DIST/index.html")
loader_pattern='src="/(\./)?(assets/[^" ]+\.js)"'
if [[ ! $index =~ $loader_pattern ]]; then
    printf 'The Dioxus bundle index did not name a release JavaScript loader.\n' >&2
    exit 2
fi
loader=${BASH_REMATCH[2]}

recording=$(mktemp -d "${TMPDIR:-/tmp}/native-http-replay.XXXXXX")
inputs=$recording/inputs.jsonl
cp -- "$source_dir/intake-inputs.jsonl" "$inputs"
printf '%s\n' \
    '{"name":"native-ui-root","method":"GET","path":"/"}' \
    '{"name":"native-ui-index","method":"GET","path":"/index.html"}' \
    '{"name":"native-ui-index-with-origin","method":"GET","path":"/index.html","headers":{"Origin":"https://example.test"}}' \
    '{"name":"native-ui-index-with-loopback-origin","method":"GET","path":"/index.html","headers":{"Origin":"http://localhost:5173"}}' \
    '{"name":"native-ui-deep-link","method":"GET","path":"/factories/example/boards/work","headers":{"Accept":"text/html"}}' \
    '{"name":"native-ui-api-not-intercepted","method":"GET","path":"/web/config/features","headers":{"Accept":"text/html"}}' \
    '{"name":"native-ui-health-not-intercepted","method":"GET","path":"/health","headers":{"Accept":"text/html"}}' >> "$inputs"
printf '{"name":"native-ui-loader","method":"GET","path":"/%s"}\n' "$loader" >> "$inputs"

printf 'Native HTTP recording: %s\n' "$recording"
"$recorder" app record "$recording" --name spa-intake --http --inputs "$inputs" --no-traps \
    --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY" GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
cases=$recording/rust/app-cases/http
grep -Fq 'fixture-shared' "$cases/intake-registered-integration-settings.body"
grep -Fq 'Everything else goes to Work' "$cases/intake-project-rules.body"
"$recorder" app replay "$recording"
report=$recording/replay.json
"$recorder" app replay "$recording" --build "$candidate" --json > "$report" || {
    cat -- "$report"
    exit 1
}
cat -- "$report"
grep -A 1 '^  "fallback": {$' "$report" | grep -Fxq '    "cases": 0,'
