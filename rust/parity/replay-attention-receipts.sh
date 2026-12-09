#!/usr/bin/env bash
# Run inside the disposable lab after loading the project and work-item schema.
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
        printf 'Run receipt replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
root=$(mktemp -d "${TMPDIR:-/tmp}/attention-receipts-replay.XXXXXX")
printf 'Attention receipt replay: %s\n' "$root"
inputs=$source_dir/attention-receipts-inputs.jsonl
fixture=$source_dir/attention-receipts-fixtures.sql
native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
server=
port=${SCARLETT_PARITY_HTTP_PORT:?}
url=http://127.0.0.1:$port
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() {
    local group=${server:-}
    [[ -n $group ]] || return 0
    kill -TERM -- "-$group" 2>/dev/null || true
    wait "$group" 2>/dev/null || true
    local i
    for ((i = 0; i < 100; i++)); do
        kill -0 -- "-$group" 2>/dev/null || break
        sleep 0.1
    done
    kill -KILL -- "-$group" 2>/dev/null || true
    server=
}
cleanup() {
    stop
    sql <<'SQL'
DELETE FROM factory_attention_receipts WHERE source_id LIKE 'd7000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-attention-%';
SQL
}
trap cleanup EXIT

snapshot() {
    sql <<'SQL'
SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY org, person, kind, source, occurrence), '[]'::jsonb)
FROM (
    SELECT org_id AS org, user_id AS person, kind, source_id AS source, occurrence, state,
           to_char(read_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "readAt",
           to_char(archived_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "archivedAt",
           to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "updatedAt",
           to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "createdAt"
    FROM factory_attention_receipts WHERE source_id LIKE 'd7000000-0000-4000-8000-%'
) AS r;
SQL
}

verify_write() {
    local path=$1 before=$2 after=$3 body=$4
    jq -en --arg path "$path" --slurpfile before "$before" --slurpfile after "$after" \
        --slurpfile body "$body" '
        ($path | split("/")) as $p |
        $p[4] as $project |
        ($p[6:10]) as [$kind,$source,$occurrence,$verb] |
        def owned: .org == "local" and .person == "local" and .kind == $kind
                   and .source == $source and .occurrence == ($occurrence | tonumber);
        ($before[0] | map(select(owned))[0]) as $prev |
        ($after[0] | map(select(owned))) as $next |
        ($body[0].receipt) as $reply |
        ($next | length) == 1 and
        ($before[0] | map(select(owned | not))) == ($after[0] | map(select(owned | not))) and
        ($next[0] as $row |
            $reply == {key:"factory:\($project):attention:\($kind):\($source):\($occurrence)",
                       state:$row.state,readAt:$row.readAt,archivedAt:$row.archivedAt} and
            ($row.updatedAt | test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]{12}Z$")) and
            (if $prev != null then $row.readAt == $prev.readAt and $row.createdAt == $prev.createdAt
             else $row.readAt == $row.createdAt and $row.readAt == $row.updatedAt end) and
            (if $verb == "archive" then $row.state == "archived" and $row.archivedAt == $row.updatedAt
             elif $verb == "read" and $prev.state == "archived" then
                 $row.state == "archived" and $row.archivedAt == ($prev.archivedAt // $row.updatedAt)
             else $row.state == "read" and $row.archivedAt == null end))' >/dev/null
}

run_flow() {
    local label=$1
    shift
    local output=$root/$label name method path status expected count=0
    local previous=$output/before.json
    mkdir "$output"
    sql -f "$fixture"
    PORT=$port setsid "$@" > "$output/server.log" 2>&1 &
    server=$!
    if ! curl -fsS --retry 20 --retry-connrefused --retry-delay 1 --retry-max-time 20 \
        --max-time 2 "$url/health" >/dev/null 2>"$output/readiness.log"; then
        printf 'attention-receipts %s: server on %s not ready (%s)\n' "$label" "$url" "$(cat "$output/readiness.log")" >&2
        cat "$output/server.log" >&2
        return 1
    fi
    snapshot > "$previous"
    while IFS=$'\t' read -r name method path; do
        status=$(curl -sS --max-time 4 -X "$method" -o "$output/$name.body" -w '%{http_code}' "$url$path") ||
            { printf 'attention-receipts %s %s: request to %s failed\n' "$label" "$name" "$url$path" >&2; return 1; }
        printf '%s\n' "$status" > "$output/$name.status"
        snapshot > "$output/$name.rows.json"
        case $name in
            *invalid-project*|*unknown-project*) expected=404 ;;
            *unknown-kind*|*noncanonical*|*invalid-source*) expected=422 ;;
            *stale*|*succeeded-decision*) expected=409 ;;
            *-delegated)
                if [[ $label == original ]]; then
                    expected=409
                    jq -e '. == {"error":"attention_item_not_current"}' "$output/$name.body" >/dev/null ||
                        { printf 'attention-receipts %s %s: refusal body is not attention_item_not_current\n' "$label" "$name" >&2; return 1; }
                else
                    expected=$(<"$root/original/$name.status")
                    cmp "$root/original/$name.body" "$output/$name.body" ||
                        { printf 'attention-receipts %s %s: refusal body differs from original\n' "$label" "$name" >&2; return 1; }
                fi
                ;;
            *) expected=200 ;;
        esac
        if [[ $status != "$expected" ]]; then
            printf '%s %s: got %s, expected %s\n' "$label" "$name" "$status" "$expected" >&2
            cat "$output/$name.body" "$output/server.log" >&2
            return 1
        fi
        if [[ $status == 200 ]]; then
            verify_write "$path" "$previous" "$output/$name.rows.json" "$output/$name.body" ||
                { printf 'attention-receipts %s %s: receipt write does not match the contract\n' "$label" "$name" >&2; return 1; }
            jq -cS '
                def clock: if . == null or startswith("2026-01-06T") then . else "<requested-at>" end;
                .receipt |= (.readAt |= clock | .archivedAt |= clock)' "$output/$name.body" >> "$output/normalized.jsonl"
        else
            cmp "$previous" "$output/$name.rows.json" ||
                { printf 'attention-receipts %s %s: refused request changed rows\n' "$label" "$name" >&2; return 1; }
            if [[ $name != *-delegated ]]; then
                jq -cS . "$output/$name.body" >> "$output/normalized.jsonl"
            fi
        fi
        previous=$output/$name.rows.json
        count=$((count + 1))
    done < <(jq -r '[.name, .method, .path] | @tsv' "$inputs")
    stop
    [[ $count == "$(wc -l < "$inputs")" ]]
    printf '%s: %s receipt responses and database snapshots verified\n' "$label" "$count"
}

run_flow original env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
run_flow native "$native"
cmp "$root/original/normalized.jsonl" "$root/native/normalized.jsonl" ||
    { printf 'attention-receipts: original and native normalized responses differ (%s)\n' "$root" >&2; exit 1; }

# Refusals and reads of seeded timestamps are byte-stable and use the regular
# Rust Anything HTTP recorder; the lifecycle above separately proves effects.
stable=$root/stable
mkdir "$stable"
jq -c 'select(.name | test("invalid-project|unknown-project|unknown-kind|noncanonical|invalid-source|stale|succeeded-decision|own-existing-keeps|archived-proposed-keeps"))' \
    "$inputs" > "$root/stable-inputs.jsonl"
sql -f "$fixture"
"$recorder" app record "$stable" --name attention-receipts --http --no-traps \
    --inputs "$root/stable-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
sql -f "$fixture"
"$recorder" app replay "$stable" --build "$native" --json > "$root/replay.json" || {
    cat "$root/replay.json"
    exit 1
}
jq -e '.total == 9 and .passed == .total and .fallback.names == []' "$root/replay.json"
