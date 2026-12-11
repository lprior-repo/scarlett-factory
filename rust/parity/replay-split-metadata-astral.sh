#!/usr/bin/env bash
# Compare the original and native work-item split backfill on legacy cards whose jsonb metadata is a
# string. Splitting a string is per UTF-16 code unit in the original (metadata-keys.js splitCardMetadata
# uses Object.entries), so an astral character becomes two lone surrogate keys. The control case has
# BMP text only. Each case runs in a fresh database, boots the server, waits for the database to settle,
# reads the board endpoints, and compares the status, body, and normalized database state.
set -euo pipefail
if (($# != 3)); then
    printf 'usage: %s LAB RECORDER CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The split metadata replay requires the disposable parity database.\n' >&2
    exit 2
fi
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$3")
cd "$lab"
root=$(mktemp -d "$HOME/.cache/tmp/split-metadata-astral.XXXXXX")
printf 'Split metadata replay artifacts: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
project=b1000000-0000-4000-8000-000000000001
card=e1000000-0000-4000-8000-000000000001
wrapper=$root/native-only
printf '#!/bin/bash\ncd %q\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$lab" "$candidate" >"$wrapper"
chmod +x "$wrapper"
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
reset_database() {
    psql "${DATABASE_URL%/*}/postgres" -Xq -v ON_ERROR_STOP=1 \
        -c "DROP DATABASE IF EXISTS scarlett_rust_parity WITH (FORCE)" \
        -c "CREATE DATABASE scarlett_rust_parity TEMPLATE scarlett_rust_parity_template"
}

# One legacy card, no split marker, metadata is the jsonb string given as $1 (a valid JSON literal).
seed_card() {
    sql -v metadata="$1" <<'SQL'
BEGIN;
CREATE TABLE IF NOT EXISTS factory_work_item_split_state (
  id text PRIMARY KEY, legacy_updated_at timestamptz, legacy_id text, completed_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS work_items (
  id uuid NOT NULL, org_id text NOT NULL, factory_project_id text NOT NULL, board text,
  external_source jsonb, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL,
  description text, stages jsonb NOT NULL, stage_history jsonb NOT NULL, sessions jsonb NOT NULL,
  metadata jsonb, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz,
  accepted_at timestamptz, comment_count integer DEFAULT 0 NOT NULL, feed_activity_at timestamptz,
  revision integer DEFAULT 1 NOT NULL, created_by text NOT NULL, created_at timestamptz NOT NULL,
  updated_at timestamptz NOT NULL, PRIMARY KEY (id)
);
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('b1000000-0000-4000-8000-000000000001','local','local','Split metadata project',now(),now())
ON CONFLICT (id) DO NOTHING;
INSERT INTO work_items (id,org_id,factory_project_id,board,external_source,source_key,parent_work_item_id,title,description,stages,stage_history,sessions,metadata,triage_type,revision,created_by,created_at,updated_at) VALUES
 ('e1000000-0000-4000-8000-000000000001','local','b1000000-0000-4000-8000-000000000001','work',NULL,NULL,NULL,'Split metadata card','text','["planning"]','[]','[]',:'metadata'::jsonb,NULL,1,'local','2026-01-10T00:00:00Z','2026-01-10T00:00:00Z');
COMMIT;
SQL
}

# Rows are read unsorted, timestamps are masked, and each uuid is numbered by first appearance.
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
port=43763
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
    local mode=$1 label=$2
    shift 2
    setsid env PORT=$port DATABASE_URL=$expected_db "$@" >"$root/$mode.$label.log" 2>&1 &
    server=$!
    for ((attempt=0; attempt<600; attempt++)); do
        curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1 && return
        kill -0 "$server" 2>/dev/null || break
        sleep .2
    done
    cat "$root/$mode.$label.log" >&2
    return 1
}
call() {
    local mode=$1 label=$2 method=$3 path=$4
    curl -sS --max-time 8 -X "$method" -A "scarlett-split-metadata/$label" -o "$root/$mode.$label.body" \
        -w '%{http_code}\n' "$base$path" >"$root/$mode.$label.status"
}
# Polls until the normalized dump holds still for five polls (bounded at 30 seconds). A dump that
# never settles fails the replay rather than comparing a moving target.
wait_settled() {
    local previous= current= same=0
    for ((attempt=0; attempt<150; attempt++)); do
        current=$(dump_state)
        if [[ $current == "$previous" ]]; then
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

run_case() {
    local mode=$1 case=$2
    shift 2
    local metadata
    case $case in
        bmp) metadata='"é"' ;;
        astral) metadata='"😀é"' ;;
    esac
    reset_database
    seed_card "$metadata"
    start "$mode" "$case" "$@"
    wait_settled >"$root/$mode.$case.settled.db"
    call "$mode" "$case.boards" GET "/web/factory/projects/$project/boards"
    call "$mode" "$case.board-work" GET "/web/factory/projects/$project/boards/work"
    dump_state >"$root/$mode.$case.after.db"
    stop
}

for case in bmp astral; do
    run_case original "$case" npm run dev
    run_case native "$case" "$wrapper"
    for label in "$case.boards" "$case.board-work"; do
        cmp "$root/original.$label.status" "$root/native.$label.status" || {
            diff -u "$root/original.$label.status" "$root/native.$label.status" >&2 || true
            printf 'FAIL: %s status differs from the original\n' "$label" >&2
            exit 1
        }
        cmp "$root/original.$label.body" "$root/native.$label.body" || {
            diff -u "$root/original.$label.body" "$root/native.$label.body" >&2 || true
            printf 'FAIL: %s body differs from the original\n' "$label" >&2
            exit 1
        }
    done
    for state in settled after; do
        cmp "$root/original.$case.$state.db" "$root/native.$case.$state.db" || {
            diff -u "$root/original.$case.$state.db" "$root/native.$case.$state.db" >&2 || true
            printf 'FAIL: %s database %s differs from the original\n' "$case" "$state" >&2
            exit 1
        }
    done
    printf 'case %s: original and native match. original log errors: %s\n' "$case" \
        "$(grep -c -i 'error\|22P05' "$root/original.$case.log" || true)" >&2
done
printf 'PASS: split metadata responses and database state matched the original without fallback. %s\n' "$root"
