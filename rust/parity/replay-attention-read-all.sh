#!/usr/bin/env bash
# Captures POST /attention/read-all and the database snapshot after each case.
# The server must use the same disposable database in this network namespace.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 1)); then
    printf 'usage: %s OUTDIR\n' "${0##*/}" >&2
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
out=$(realpath -m -- "$1")
mkdir -p "$out"
url=http://127.0.0.1:${SCARLETT_PARITY_HTTP_PORT:?}
project=a1000000-0000-4000-8000-000000000001
isolated=a1000000-0000-4000-8000-000000000002
large=a1000000-0000-4000-8000-000000000003
missing=a1000000-0000-4000-8000-000000000999
export TZ=UTC PGOPTIONS='-c timezone=UTC'
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
windows=$out/.request-windows.jsonl

reset() {
    : > "$windows"
    sql -f "$source_dir/attention-receipts-fixtures.sql" >/dev/null
    sql -f <(. "$source_dir/sql/attention-read-all-fixtures.sh"; attention_read_all_fixtures_sql) >/dev/null
}

# Include earlier windows in a continuation chain, not merely the current write.
snapshot() {
    sql <<'SQL' | jq -S --slurpfile windows "$windows" '
        walk(if type == "string" and test("^[0-9]{4}-.*Z$") then
            . as $stamp |
            (first($windows[] | select(.start <= $stamp and $stamp <= .end) | .label) // $stamp)
        else . end)'
SELECT jsonb_build_object(
    'receipts', (
        SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY project, org, person, kind, source, occurrence), '[]'::jsonb)
        FROM (
            SELECT factory_project_id AS project, org_id AS org, user_id AS person, kind, source_id AS source,
                   occurrence, state,
                   to_char(read_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "readAt",
                   to_char(archived_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "archivedAt",
                   to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "createdAt",
                   to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "updatedAt"
            FROM factory_attention_receipts
        ) AS r
    ),
    'decisions', (
        SELECT coalesce(jsonb_agg(to_jsonb(d) ORDER BY project, id), '[]'::jsonb)
        FROM (
            SELECT id, factory_project_id AS project, status, failure_occurrence AS "failureOccurrence",
                   to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "updatedAt",
                   to_char(completed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "completedAt"
            FROM factory_deferred_decisions
        ) AS d
    )
);
SQL
}

enc() { printf '%s' "$1" | base64 -w0 | tr '+/' '-_' | tr -d '='; }

# post PROJECT BEFORE STEPFILE: one POST, recording status, body, and normalized state.
post() {
    local project=$1 before=$2 step=$3
    local t0 t1 code body snap
    local body_file=$out/.body
    t0=$(date -u '+%Y-%m-%dT%H:%M:%S.%3NZ')
    if [[ -n $before ]]; then
        code=$(curl -s --max-time 5 -o "$body_file" -w '%{http_code}' -X POST -G \
            --data-urlencode "before=$before" "$url/web/factory/projects/$project/attention/read-all") ||
            { printf 'attention read-all %s: POST failed (curl exit %s) at %s\n' "${step##*/}" "$?" "$url" >&2; exit 1; }
    else
        code=$(curl -s --max-time 5 -o "$body_file" -w '%{http_code}' -X POST \
            "$url/web/factory/projects/$project/attention/read-all") ||
            { printf 'attention read-all %s: POST failed (curl exit %s) at %s\n' "${step##*/}" "$?" "$url" >&2; exit 1; }
    fi
    t1=$(date -u '+%Y-%m-%dT%H:%M:%S.%3NZ')
    body=$(jq -c '.' "$body_file" 2>/dev/null || jq -Rc '.' "$body_file")
    jq -cn --arg t0 "$t0" --arg t1 "$t1" --arg name "${step##*/}" \
        '{start:$t0, end:$t1, label:"<request-now:\($name)>"}' >> "$windows"
    snap=$(snapshot)
    printf '%s' "$snap" > "$out/.state"
    jq -n --arg project "$project" --arg before "$before" --arg code "$code" \
        --arg t0 "$t0" --arg t1 "$t1" --argjson body "$body" --slurpfile state "$out/.state" \
        '{request: {project: $project, before: (if $before == "" then null else $before end), window: {t0: $t0, t1: $t1}},
          status: ($code | tonumber), body: $body, state: $state[0]}' > "$step"
    rm -f "$out/.state"
    rm -f "$body_file"
    printf '%s\n' "$body"
}

# drain PROJECT PREFIX: follow nextCursor until hasMore=false, one file per request.
drain() {
    local project=$1 prefix=$2 before= n=0 body
    reset
    while :; do
        n=$((n + 1))
        body=$(post "$project" "$before" "$out/$prefix-$n.json")
        [[ $(jq -r '.hasMore' <<<"$body") == true ]] || break
        before=$(jq -r '.nextCursor // empty' <<<"$body")
        if [[ -z $before ]]; then printf 'hasMore without a continuation cursor\n' >&2; exit 1; fi
        if ((n >= 8)); then printf 'drain did not finish in 8 requests\n' >&2; exit 1; fi
    done
}

# Single full read-all on project 001 with no cursor: the one-request result, recorded as is.
reset
post "$project" "" "$out/trap-001-single-post.json" >/dev/null

# Continuation: 260 failed rows and 30 proposed rows. The first request must stop at
# the scan limit with a nextCursor, and the second must finish with hasMore=false.
drain "$large" drain-003

# Continuation resumed from the middle of the automation-failed population (decision 100).
reset
post "$large" "$(enc '["2026-01-01T01:40:00.000Z","d7600000-0000-4000-8000-000000000100"]')" \
    "$out/legacy-array-cursor-003.json" >/dev/null

# Kind filter: restart only the proposed kind; failed receipts must stay as they were.
reset
post "$project" "$(enc '{"automation-proposed":null}')" "$out/kind-proposed-only.json" >/dev/null

# Legacy array cursor resumes automation-failed from the position of decision 150.
reset
post "$project" "$(enc '["2026-02-01T02:30:00.000Z","d7100000-0000-4000-8000-000000000150"]')" \
    "$out/legacy-array-cursor.json" >/dev/null

# Object cursor for automation-failed alone, from the same position.
reset
post "$project" "$(enc '{"automation-failed":["2026-02-01T02:30:00.000Z","d7100000-0000-4000-8000-000000000150"]}')" \
    "$out/object-failed-cursor.json" >/dev/null

# Parked (agent-waiting) kind with no live sessions: a no-op.
reset
post "$project" "$(enc '{"agent-waiting":null}')" "$out/agent-waiting-no-live-sessions.json" >/dev/null

# Invalid cursors: each must answer 400 invalid_cursor and write nothing.
reset
for bad in "not-base64-json!!" "$(enc '{}')" "$(enc '{"bogus-kind":null}')" "$(enc '[]')" \
    "$(enc '{"automation-failed":"x"}')"; do
    name=bad-cursor-$(printf '%s' "$bad" | sha256sum | cut -c1-12)
    post "$project" "$bad" "$out/$name.json" >/dev/null
done

# Unknown or malformed project: the route resolves the project before any work.
reset
post "$missing" "" "$out/project-missing.json" >/dev/null
post "not-a-uuid" "" "$out/project-malformed.json" >/dev/null

# Isolation: the second project's failed and proposed rows, and the other org's
# receipts, must stay unchanged by a read-all on project 001.
reset
post "$isolated" "" "$out/isolated-project-read-all.json" >/dev/null

reset
printf 'recorded to %s\n' "$out"
