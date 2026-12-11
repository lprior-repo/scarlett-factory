#!/usr/bin/env bash
# Compare the original and native scoped working-PR route in the disposable loopback lab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The working pull request replay requires the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the working pull request replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { echo 'Refusing a lab with runtime env files.' >&2; exit 2; }
done
root=$(mktemp -d "${TMPDIR:-/tmp}/working-pull-request.XXXXXX")
printf 'Working pull request replay artifacts: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
project=a1000000-0000-4000-8000-000000000001
card=72000000-0000-4000-8000-000000000201
work=71000000-0000-4000-8000-000000000201
wrapper=$root/native-only
printf '#!/bin/bash\ncd %q\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$lab" "$candidate" >"$wrapper"
chmod +x "$wrapper"
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
seed_fixture() {
    sql <<'SQL'
BEGIN;
DELETE FROM audit_events WHERE org_id = 'local' AND factory_project_id = 'a1000000-0000-4000-8000-000000000001'
  AND (targets::jsonb -> 0 ->> 'id') IN ('72000000-0000-4000-8000-000000000201','72000000-0000-4000-8000-000000000202');
DELETE FROM factory_work_item_sources WHERE work_item_id IN (
  '71000000-0000-4000-8000-000000000201','71000000-0000-4000-8000-000000000202','71000000-0000-4000-8000-000000000203');
DELETE FROM factory_board_versions WHERE org_id='local' AND factory_project_id='a1000000-0000-4000-8000-000000000001';
DELETE FROM factory_board_items WHERE id::text IN (
  '72000000-0000-4000-8000-000000000201','72000000-0000-4000-8000-000000000202',
  '72000000-0000-4000-8000-000000000203');
DELETE FROM factory_work_items WHERE id::text IN (
  '71000000-0000-4000-8000-000000000201','71000000-0000-4000-8000-000000000202',
  '71000000-0000-4000-8000-000000000203');
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at) VALUES
 ('71000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','Synthetic issue with attached PR','2026-03-01','2026-03-01'),
 ('71000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','Synthetic PR card','2026-03-01','2026-03-01'),
 ('71000000-0000-4000-8000-000000000203','local','a1000000-0000-4000-8000-000000000002','Other project issue','2026-03-01','2026-03-01');
INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at) VALUES
 ('72000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','work','["planning"]','[]','{}','{"keep":"yes","openPullRequestNumber":4,"pullRequestHeadSha":"abc","pullRequestHeadAt":"2026-03-01T00:00:00Z","pullRequestHeadDeliveryId":"delivery"}',1,'local','2026-03-01','2026-03-01','2026-03-01'),
 ('72000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000202','work','["planning"]','[]','{}','{}',1,'local','2026-03-01','2026-03-01','2026-03-01'),
 ('72000000-0000-4000-8000-000000000203','local','a1000000-0000-4000-8000-000000000002','71000000-0000-4000-8000-000000000203','work','["planning"]','[]','{}','{}',1,'local','2026-03-01','2026-03-01','2026-03-01');
-- Synthetic hosted repository URLs; attached PR is deliberately the only eligible selection.
INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,state,labels,metadata,role,revision,synced_at,created_at,updated_at) VALUES
 ('73000000-0000-4000-8000-000000000201','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','issue','issue:synthetic-1','synthetic#1','https://github.com/parity-fixture/repository/issues/1','open','[]','{"githubIssueNumber":1,"state":"open"}','origin',1,'2026-03-01','2026-03-01','2026-03-01'),
 ('73000000-0000-4000-8000-000000000202','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','pull-request','pull-request:17','synthetic#17','https://github.com/parity-fixture/repository/pull/17','open','[]','{"githubPullRequestNumber":17,"state":"open"}','attached',1,'2026-03-01','2026-03-01','2026-03-01'),
 ('73000000-0000-4000-8000-000000000203','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000201','github','github','pull-request','pull-request:18','synthetic#18','https://github.com/parity-fixture/repository/pull/18','closed','[]','{"githubPullRequestNumber":18,"state":"closed"}','attached',1,'2026-03-01','2026-03-01','2026-03-01'),
 ('73000000-0000-4000-8000-000000000204','local','a1000000-0000-4000-8000-000000000001','71000000-0000-4000-8000-000000000202','github','github','pull-request','pull-request:19','synthetic#19','https://github.com/parity-fixture/repository/pull/19','open','[]','{"githubPullRequestNumber":19,"state":"open"}','origin',1,'2026-03-01','2026-03-01','2026-03-01');
COMMIT;
SQL
    if [[ -n ${RETIRED_STAGE:-} ]]; then
        sql <<RETIRED
UPDATE factory_board_items SET board = 'review', stages = '["$RETIRED_STAGE"]', stage_history = '[{"stage":"$RETIRED_STAGE"}]'
 WHERE id = '$card';
RETIRED
    fi
}
dump_state() {
    sql <<SQL
SELECT jsonb_build_object(
 'cards',(SELECT jsonb_agg(to_jsonb(b) ORDER BY b.id) FROM factory_board_items b WHERE b.id::text IN ('$card','72000000-0000-4000-8000-000000000202','72000000-0000-4000-8000-000000000203')),
 'work',(SELECT jsonb_agg(to_jsonb(w) ORDER BY w.id) FROM factory_work_items w WHERE w.id::text IN ('$work','71000000-0000-4000-8000-000000000202','71000000-0000-4000-8000-000000000203')),
 'sources',(SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM factory_work_item_sources s WHERE s.work_item_id IN ('$work','71000000-0000-4000-8000-000000000202')),
 'version',(SELECT to_jsonb(v) FROM factory_board_versions v WHERE v.org_id='local' AND v.factory_project_id='$project'),
 'audit',(SELECT COALESCE(jsonb_agg(to_jsonb(a)-'id'-'occurred_at' ORDER BY a.action,a.context), '[]'::jsonb) FROM audit_events a WHERE a.org_id='local' AND a.factory_project_id='$project' AND a.action='factory.work_item.updated' AND (a.targets::jsonb->0->>'id') IN ('$card','72000000-0000-4000-8000-000000000202'))
);
SQL
}
cd "$lab"
seed_fixture
dump_state >"$root/before.json"
inputs=$source_dir/working-pull-request-inputs.jsonl
"$recorder" app record "$root" --name working-pull-request --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
report=$root/native.json
"$recorder" app replay "$root" --build "$wrapper" --json >"$report" || {
    jq '{passed,total,fallback,groups}' "$report" >&2
    exit 1
}
jq -e --argjson count "$(wc -l <"$inputs")" \
    '.total == $count and .passed == .total and .fallback.names == []' "$report"
dump_state >"$root/after-refusals.json"
cmp "$root/before.json" "$root/after-refusals.json"

server=
port=43761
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
put() {
    local mode=$1 label=$2 revision=$3 number=$4
    curl -sS --max-time 8 -X PUT -A "scarlett-working-pr/$label" \
        -H 'Content-Type: application/json' \
        --data-binary "{\"pullRequest\":$number,\"expectedRevision\":$revision}" \
        -o "$root/$mode.$label.body" -w '%{http_code}\n' \
        "$base/web/factory/projects/$project/work-items/$card/working-pull-request" \
        >"$root/$mode.$label.status"
}
check_success_and_race() {
    local mode=$1 left right
    shift
    seed_fixture
    start "$mode" "$@"
    put "$mode" select 1 17.0
    [[ $(<"$root/$mode.select.status") == 200 ]] || { cat "$root/$mode.select.body" "$root/$mode.log" >&2; return 1; }
    dump_state >"$root/$mode.select.db"
    jq -e --arg card "$card" '
        .cards[] | select(.id == $card) |
        .revision == 2 and .metadata.openPullRequestNumber == 17 and
        (.metadata | has("pullRequestHeadSha") and has("pullRequestHeadAt") and has("pullRequestHeadDeliveryId")) and
        .metadata.pullRequestHeadSha == null and .metadata.pullRequestHeadAt == null and
        .metadata.pullRequestHeadDeliveryId == null and .metadata.keep == "yes"
    ' "$root/$mode.select.db"
    jq -e '.version != null and (.audit | length) == 1' "$root/$mode.select.db"
    put "$mode" repeat 2 17
    [[ $(<"$root/$mode.repeat.status") == 200 ]]
    cmp "$root/$mode.select.body" "$root/$mode.repeat.body"
    dump_state >"$root/$mode.repeat.db"
    cmp <(jq -S 'del(.audit)' "$root/$mode.select.db") <(jq -S 'del(.audit)' "$root/$mode.repeat.db")
    jq -e '(.audit | length) == 2' "$root/$mode.repeat.db"
    cmp <(jq -S '{work,sources}' "$root/before.json") <(jq -S '{work,sources}' "$root/$mode.repeat.db")
    jq -S 'del(.workItem.updatedAt,.workItem.changedAt)' "$root/$mode.repeat.body" >"$root/$mode.response"
    jq -S 'del(.version.id,.version.version,.version.updated_at) | .cards |= map(del(.updated_at,.changed_at))' \
        "$root/$mode.repeat.db" >"$root/$mode.effect"

    seed_fixture
    put "$mode" race 1 17 & left=$!
    put "$mode" competitor 1 17 & right=$!
    wait "$left"; wait "$right"
    [[ $(sort "$root/$mode.race.status" "$root/$mode.competitor.status" | paste -sd, -) == 200,409 ]]
    dump_state >"$root/$mode.race.db"
    jq -e --arg card "$card" '
        ([.cards[] | select(.id == $card)][0] | .revision == 2 and .metadata.openPullRequestNumber == 17)
        and (.audit | length) == 1 and .version != null
    ' "$root/$mode.race.db"
    stop
}
check_success_and_race original env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev
check_success_and_race native "$wrapper"
RETIRED_STAGE=review check_success_and_race retired-open-original env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev
RETIRED_STAGE=review check_success_and_race retired-open-native "$wrapper"
RETIRED_STAGE=done check_success_and_race retired-done-original env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev
RETIRED_STAGE=done check_success_and_race retired-done-native "$wrapper"
for scenario in '' retired-open- retired-done-; do
    diff -u "$root/${scenario}original.response" "$root/${scenario}native.response"
    diff -u "$root/${scenario}original.effect" "$root/${scenario}native.effect"
done
printf 'PASS: exact working PR refusals without fallback; success, no-op, concurrent revisions and retired Review cards matched the original in PostgreSQL.\n'
