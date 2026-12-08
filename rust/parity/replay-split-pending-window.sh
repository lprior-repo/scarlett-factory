#!/usr/bin/env bash
# Compare the original and native Factory routes on one seed: legacy cards 201 and 202 with no split
# marker, so boot defers 201 and the post-listen backfill writes it. Evidence (no hold is armed): the
# backfill is fire-and-forget (factory.js:764, aborted and awaited only at shutdown, :1885-1891), and
# factory_work_item_split_locks waits behind the backfill's open transaction (a relation lock, not the
# pool), and the 201 write lands before listen, so a pause on it stalls boot and no post-listen window
# exists. This replay does not exercise an abort in flight: no barrier is armed after listen. The
# abort window is covered natively by stop_mid_pass_leaves_marker_absent_and_resumed_pass_completes
# (factory-work-item-split-pass.rs, private lab PG, holds factory_board_items), which asserts the marker
# stays absent and a resumed pass completes. No original-side oracle for that window exists yet: the
# shipped split-migration.js (factory-src dist) aborts between cards (:361) and skips
# recordWorkItemSplitComplete when aborted (storage/domains/work-items/base.js:979).
# The replay waits (bounded 30s) for the split marker and a stable dump, then compares HTTP reads and
# the normalized database state against the original.
set -euo pipefail
if (($# != 3)); then
    printf 'usage: %s LAB RECORDER CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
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
card_work=71000000-0000-4000-8000-000000000201
boardless_work=71000000-0000-4000-8000-000000000203
server_db=$expected_db
wrapper=$root/native-only
printf '#!/bin/bash\ncd %q\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$lab" "$candidate" >"$wrapper"
chmod +x "$wrapper"
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
# Each server starts from the same template database, so the second run never sees the first run's copies.
reset_database() {
    psql "${DATABASE_URL%/*}/postgres" -Xq -v ON_ERROR_STOP=1 \
        -c "DROP DATABASE IF EXISTS scarlett_rust_parity WITH (FORCE)" \
        -c "CREATE DATABASE scarlett_rust_parity TEMPLATE scarlett_rust_parity_template"
}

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

# After the split rows, before boot: legacy cards with no split marker. Both the boot pass and the
# post-listen backfill read them, so the seed is in place before either server starts.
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
 ('d6000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','work',NULL,NULL,NULL,'Window legacy card','before','["done"]','[]','{}','{}',NULL,1,'local','2026-01-10T00:00:00Z','2026-01-10T00:00:00Z'),
 ('d6000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','work',NULL,NULL,NULL,'Window legacy card for the working PR','before','["planning"]','[]','{}','{}',NULL,1,'local','2026-01-11T00:00:00Z','2026-01-11T00:00:00Z');
COMMIT;
SQL
}

# Rows are read unsorted, timestamps are masked, and each uuid is then numbered by first appearance
# (uuid#1, uuid#2, ...) after the rows are sorted by their text with uuids masked. A row that points at
# the wrong card therefore shows as a diff. Rows tied on masked text differ only in ids, so their
# numbering is symmetric and their order does not change the result.
canonical_rows() {
    perl -e '
        my $uuid = qr/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/;
        my %rows;
        while (my $line = <STDIN>) {
            chomp $line;
            my ($table, $row) = split /\t/, $line, 2;
            push @{$rows{$table}}, $row;
        }
        my %ids;
        for my $table (qw(boards work sources marker)) {
            my @sorted = sort { ($a =~ s/$uuid/<uuid>/gr) cmp ($b =~ s/$uuid/<uuid>/gr) } @{$rows{$table} // []};
            for my $row (@sorted) {
                $row =~ s{($uuid)}{$ids{$1} //= "uuid#" . keys %ids}ge;
                print "$table\t$row\n";
            }
        }
    '
}
dump_state() {
    local stamp='\d{4}-\d{2}-\d{2}T[0-9:.]+[+-][0-9]{2}:[0-9]{2}'
    sql <<SQL | canonical_rows
SELECT 'boards' || chr(9) || regexp_replace(to_jsonb(b)::text, '$stamp', '<ts>', 'g') FROM factory_board_items b WHERE b.org_id='local' AND b.factory_project_id='$project'
UNION ALL SELECT 'work' || chr(9) || regexp_replace(to_jsonb(w)::text, '$stamp', '<ts>', 'g') FROM factory_work_items w WHERE w.org_id='local' AND w.factory_project_id='$project'
UNION ALL SELECT 'sources' || chr(9) || regexp_replace(to_jsonb(s)::text, '$stamp', '<ts>', 'g') FROM factory_work_item_sources s WHERE s.org_id='local' AND s.factory_project_id='$project'
UNION ALL SELECT 'marker' || chr(9) || regexp_replace(to_jsonb(m)::text, '$stamp', '<ts>', 'g') FROM factory_work_item_split_state m WHERE m.id='work_item_split';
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
    setsid env PORT=$port DATABASE_URL=$server_db "$@" >"$root/$mode.log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<600; attempt++)); do
        curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1 && return
        kill -0 "$server" 2>/dev/null || break
        sleep .2
    done
    cat "$root/$mode.log" >&2
    return 1
}
# One request: status and body land under the mode and the label.
call() {
    local mode=$1 label=$2 method=$3 path=$4 body=${5:-}
    local args=(-sS --max-time 8 -X "$method" -A "scarlett-split-window/$label" -o "$root/$mode.$label.body" -w '%{http_code}\n')
    [[ -z $body ]] || args+=(-H 'Content-Type: application/json' --data-binary "$body")
    curl "${args[@]}" "$base$path" >"$root/$mode.$label.status"
}
# Wait (bounded, 30s) until the split marker exists and the normalized dump holds still for several
# polls. A dump that never settles fails the replay rather than comparing a moving target.
wait_settled() {
    local previous= current= marker= same=0
    for ((attempt=0; attempt<150; attempt++)); do
        marker=$(sql -c "SELECT count(*) FROM factory_work_item_split_state WHERE id = 'work_item_split'")
        current=$(dump_state)
        if [[ $marker == 1 && $current == "$previous" ]]; then
            same=$((same + 1))
        else
            same=0
        fi
        if ((same >= 5)); then
            printf '%s\n' "$current"
            return 0
        fi
        previous=$current
        sleep .2
    done
    printf 'The split backfill did not settle within 30 seconds.\n' >&2
    return 1
}

run_window() {
    local mode=$1
    shift
    reset_database
    seed_split
    seed_window
    start "$mode" "$@"
    wait_settled >"$root/$mode.settled.db"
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
# Route and board ids and timestamps are generated per boot on both sides. Ids are numbered by first
# appearance within each body, so a body that names another card's id shows as a diff; status codes
# compare exactly.
normalize() {
    perl -0777 -pe 's/[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z/<ts>/g; s{([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})}{$ids{$1} //= "uuid#" . keys %ids}ge' "$1"
}
for label in $labels; do
    cmp "$root/original.$label.status" "$root/native.$label.status" || {
        diff -u "$root/original.$label.status" "$root/native.$label.status" >&2 || true
        printf 'FAIL: %s status differs from the original\n' "$label" >&2
        exit 1
    }
    diff -u <(normalize "$root/original.$label.body") <(normalize "$root/native.$label.body") >&2 || {
        printf 'FAIL: %s body differs from the original\n' "$label" >&2
        exit 1
    }
done
for state in settled after; do
    cmp "$root/original.$state.db" "$root/native.$state.db" || {
        diff -u "$root/original.$state.db" "$root/native.$state.db" >&2 || true
        printf 'FAIL: the database %s differs from the original\n' "$state" >&2
        exit 1
    }
done
printf 'PASS: split pending window responses and database state matched the original without fallback.\n'
