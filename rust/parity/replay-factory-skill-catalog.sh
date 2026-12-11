#!/usr/bin/env bash
# Run only in the warmed, disposable Factory recording lab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
root=$(mktemp -d "${TMPDIR:-/tmp}/skill-catalog-replay.XXXXXX")
printf 'Skill catalog replay: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/skill-overrides-read-fixtures.sh"; skill_overrides_read_fixtures_sql)
mkdir "$root/recording"
"$recorder" app record "$root/recording" --name factory-skill-catalog --http --no-traps \
    --inputs "$source_dir/factory-skill-catalog-inputs.jsonl" \
    --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev

http="$root/recording/rust/app-cases/http"
jq -e '(.canEdit | not) and any(.skills[]; .origin == "folder") and any(.skills[]; .origin == "bundled")' \
    "$http/skills-list-no-project.body" > /dev/null
jq -e '.canEdit and any(.skills[]; .name == "factory-plan" and has("edited")) and
    any(.skills[]; .name == "parity-custom-scout" and .origin == "project") and
    any(.skills[]; .name == "parity-bad-created" and has("error")) and
    all(.skills[]; .name != "parity-orphan-edit" and .description != "Foreign org")' \
    "$http/skills-list-populated-project.body" > /dev/null
jq -e '.canEdit and any(.skills[]; .name == "factory-build" and .description == "Other project") and
    all(.skills[]; .origin != "project")' "$http/skills-list-second-project.body" > /dev/null

native=$root/run-without-node
printf '#!/bin/bash\ncd %q\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$lab" "$candidate" > "$native"
chmod +x "$native"
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/replay.json" || {
    jq '{passed,total,fallback,groups}' "$root/replay.json"
    exit 1
}
jq -e '.total == 18 and .passed == .total and .fallback.names == []' "$root/replay.json"
