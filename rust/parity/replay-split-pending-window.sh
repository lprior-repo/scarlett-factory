#!/usr/bin/env bash
# Compare the original and native Factory routes while legacy cards are not yet copied: the
# split marker is absent and the legacy rows arrive after boot, so the Node original's init-time
# pending flag stays clear and the routes read the split tables only.
set -euo pipefail
if (($# != 3)); then
    printf 'usage: %s LAB RECORDER CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The split pending window replay requires the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the split pending window replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { echo 'Refusing a lab with runtime env files.' >&2; exit 2; }
done
cd "$lab"
root=$(mktemp -d "$lab/split-pending-window.XXXXXX")
printf 'Split pending window replay artifacts: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
project=a1000000-0000-4000-8000-000000000001
card=72000000-0000-4000-8000-000000000201
card_work=71000000-0000-4000-8000-000000000201
boardless_work=71000000-0000-4000-8000-000000000203
wrapper=$root/native-only
printf '#!/bin/bash\ncd %q\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$lab" "$candidate" >"$wrapper"
chmod +x "$wrapper"
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }

# Before boot: split rows only, no marker. Card 201 has a work row. Card 203 is a board row with
# no work row, the case the working-PR route must refuse or defer while the split is pending.
seed_split() {
    sql <<'SQL'
BEGIN;
DO $$ BEGIN
  IF to_regclass('factory_work_item_split_state') IS NOT NULL THEN
    DELETE FROM factory_work_item_split_state WHERE id = 'work_item_split';
  END IF;
END $$;
DO $$ BEGIN
  IF to_regclass('work_items') IS NOT NULL THEN
    DELETE FROM work_items WHERE id::text IN ('d6000000-0000-4000-8000-000000000201','d6000000-0000-4000-8000-000000000202');
  END IF;
END $$;
DELETE FROM factory_work_item_sources WHERE work_item_id IN (
  '71000000-0000-4000-8000-000000000201','71000000-0000-4000-8000-000000000202','71000000-0000-4000-8000-000000000203',
  'd6000000-0000-4000-8000-000000000201','d6000000-0000-4000-8000-000000000202');
DELETE FROM factory_board_items WHERE id::text IN (
  '72000000-0000-4000-8000-000000000201','72000000-0000-4000-8000-000000000202','72000000-0000-4000-8000-000000000203');
DELETE FROM factory_work_items WHERE id::text IN (
  '71000000-0000-4000-8000-000000000201','71000000-0000-4000-8000-000000000202','71000000-0000-4000-8000-000000000203');
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at) VALUES
 ('71000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','Split card with work row','2026-03-01','2026-03-01');
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at) VALUES
 ('72000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','work','["planning"]','[]','{}','{}',1,'local','2026-03-01','2026-03-01','2026-03-01'),
 ('72000000-0000-4000-8000-000000000203','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000203','work','["planning"]','[]','{}','{}',1,'local','2026-03-01','2026-03-01','2026-03-01');
INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,state,labels,metadata,role,revision,synced_at,created_at,updated_at) VALUES
 ('73000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','issue','issue:window-1','window#1','https://github.com/parity-fixture/repository/issues/1','open','[]','{"githubIssueNumber":1,"state":"open"}','origin',1,'2026-03-01','2026-03-01','2026-03-01'),
 ('73000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','pull-request','pull-request:17','window#17','https://github.com/parity-fixture/repository/pull/17','open','[]','{"githubPullRequestNumber":17,"state":"open"}','attached',1,'2026-03-01','2026-03-01','2026-03-01');
COMMIT;
SQL
}

# After boot: legacy rows with no split marker. This is the pending window: the native boot
# backfill has already run, and these rows only exist for the routes that read them.
seed_window() {
    sql <<'SQL'
BEGIN;
CREATE TABLE IF NOT EXISTS factory_work_item_split_state (
  id text PRIMARY KEY, legacy_updated_at timestamptz, legacy_id text, completed_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS work_items (
  id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text,
  external_source json, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL,
  description text, stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL,
  metadata json, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz,
  accepted_at timestamptz, comment_count integer DEFAULT 0, feed_activity_at timestamptz,
  revision integer DEFAULT 1, created_by text NOT NULL, created_at timestamptz NOT NULL,
  updated_at timestamptz NOT NULL
);
INSERT INTO work_items (id,org_id,factory_project_id,board,external_source,source_key,parent_work_item_id,title,description,stages,stage_history,sessions,metadata,triage_type,revision,created_by,created_at,updated_at) VALUES
 ('d6000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','work',NULL,NULL,NULL,'Window legacy card','before','["planning"]','[]','{}','{}',NULL,1,'local','2026-01-10T00:00:00Z','2026-01-10T00:00:00Z'),
 ('d6000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','work',NULL,NULL,NULL,'Window legacy card for the working PR','before','["planning"]','[]','{}','{}',NULL,1,'local','2026-01-11T00:00:00Z','2026-01-11T00:00:00Z');
COMMIT;
SQL
}

dump_state() {
    sql <<SQL
SELECT jsonb_build_object(
 'boards',(SELECT COALESCE(jsonb_agg(to_jsonb(b) ORDER BY b.id), '[]'::jsonb) FROM factory_board_items b WHERE b.org_id='local' AND b.factory_project_id='$project'),
 'work',(SELECT COALESCE(jsonb_agg(to_jsonb(w) ORDER BY w.id), '[]'::jsonb) FROM factory_work_items w WHERE w.org_id='local' AND w.factory_project_id='$project'),
 'sources',(SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.id), '[]'::jsonb) FROM factory_work_item_sources s WHERE s.org_id='local' AND s.factory_project_id='$project'),
 'marker',(SELECT COALESCE(jsonb_agg(to_jsonb(m)), '[]'::jsonb) FROM factory_work_item_split_state m WHERE m.id='work_item_split')
);
SQL
}

server=
port=43762
base=http://127.0.0.1:$port
stop() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
trap stop EXIT
start() {
    local mode=$1
    shift
    setsid env PORT=$port "$@" >"$root/$mode.log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<150; attempt++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$server" 2>/dev/null || break
        sleep .2
    done
    cat "$root/$mode.log" >&2
    return 1
}
# One request in the window: status and body land under the mode and the label.
call() {
    local mode=$1 label=$2 method=$3 path=$4 body=${5:-}
    local args=(-sS --max-time 8 -X "$method" -A "scarlett-split-window/$label" -o "$root/$mode.$label.body" -w '%{http_code}\n')
    [[ -z $body ]] || args+=(-H 'Content-Type: application/json' --data-binary "$body")
    curl "${args[@]}" "$base$path" >"$root/$mode.$label.status"
}
run_window() {
    local mode=$1
    shift
    seed_split
    start "$mode" "$@"
    seed_window
    dump_state >"$root/$mode.before.db"
    call "$mode" boards GET "/web/factory/projects/$project/boards"
    call "$mode" board-work GET "/web/factory/projects/$project/boards/work"
    call "$mode" intake-routes GET "/web/factory/projects/$project/intake-routes"
    call "$mode" decisions GET "/web/factory/projects/$project/decisions"
    call "$mode" attention-read POST "/web/factory/projects/$project/attention/automation-failed/d7000000-0000-4000-8000-000000000001/1/read"
    call "$mode" working-pr-boardless PUT \
        "/web/factory/projects/$project/work-items/$boardless_work/working-pull-request" \
        '{"pullRequest":17,"expectedRevision":1}'
    call "$mode" working-pr-split PUT \
        "/web/factory/projects/$project/work-items/$card_work/working-pull-request" \
        '{"pullRequest":17,"expectedRevision":1}'
    call "$mode" board-delete DELETE "/web/factory/projects/$project/boards/custom-empty?expectedRevision=1"
    dump_state >"$root/$mode.after.db"
    stop
}
run_window original npm run dev
run_window native "$wrapper"
labels='boards board-work intake-routes decisions attention-read working-pr-boardless working-pr-split board-delete'
for label in $labels; do
    for field in status body; do
        cmp "$root/original.$label.$field" "$root/native.$label.$field" || {
            diff -u "$root/original.$label.$field" "$root/native.$label.$field" >&2 || true
            printf 'FAIL: %s %s differs from the original\n' "$label" "$field" >&2
            exit 1
        }
    done
done
cmp "$root/original.after.db" "$root/native.after.db" || {
    diff -u "$root/original.after.db" "$root/native.after.db" >&2 || true
    printf 'FAIL: the database after the window differs from the original\n' >&2
    exit 1
}
printf 'PASS: split pending window responses and database state matched the original without fallback.\n'
