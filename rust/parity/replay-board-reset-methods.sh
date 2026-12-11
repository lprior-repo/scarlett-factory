#!/usr/bin/env bash
# Record the original's non-POST methods on POST-only board reset, and POST reset on the review and work boards,
# under MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run, then replay native-only under the same mode. Every case must
# match the original's status, body and durable board state with no Node fallback.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The board reset methods replay requires the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use a loopback-only namespace.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
root=$(mktemp -d "$lab/board-reset-methods-replay.XXXXXX")
mkdir -p -- "$root/comparison"
printf 'Board reset methods recording: %s\n' "$root"
wrapper=$root/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run\nexec %q "$@" 2>>%q\n' "$candidate" "$root/native-stderr.log" > "$wrapper"
chmod +x "$wrapper"
project=c1000000-0000-4000-8000-000000000003
path=/web/factory/projects/$project/boards
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
reset() {
    pg <<SQL
DELETE FROM factory_board_items;
DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='local' AND id='$project';
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','local','local','Board reset methods fixture',now(),now());
SQL
}
dump_state() {
    pg -F $'\t' >"$1" <<SQL
SELECT 'board', to_jsonb(t)-ARRAY['id','created_at','updated_at'] FROM factory_boards t
 WHERE org_id='local' AND factory_project_id='$project' ORDER BY board_key;
SELECT 'phase', to_jsonb(t)-ARRAY['id','created_at','updated_at'] FROM factory_board_phases t
 WHERE org_id='local' AND factory_project_id='$project' ORDER BY board_key,position;
SELECT 'audit', to_jsonb(t)-ARRAY['id','occurred_at','created_at','updated_at'] FROM audit_events t
 WHERE org_id='local' AND factory_project_id='$project' ORDER BY action, targets::text;
SQL
}

custom=$(jq -cn '{key:"reset-methods-board",name:"Reset methods board",description:null,phases:[{key:"intake",name:"Intake",kind:"resting"}]}')
reset_body=$(jq -cn '{expectedRevision:1}')
renamed=$(jq -cn '{name:"Reset methods renamed",description:null,phases:[{key:"intake",name:"Intake",kind:"resting"}],expectedRevision:1}')
inputs=$root/inputs.jsonl
jq -cn --arg path "$path" --arg custom "$custom" --arg reset "$reset_body" --arg renamed "$renamed" '
    {name:"reset-methods-create", method:"POST", path:$path, headers:{"content-type":"application/json"}, body:$custom},
    {name:"reset-methods-get", method:"GET", path:($path + "/reset-methods-board/reset"), headers:{}},
    {name:"reset-methods-put", method:"PUT", path:($path + "/reset-methods-board/reset"), headers:{"content-type":"application/json"}, body:$reset},
    {name:"reset-methods-patch", method:"PATCH", path:($path + "/reset-methods-board/reset"), headers:{"content-type":"application/json"}, body:$renamed},
    {name:"reset-methods-delete", method:"DELETE", path:($path + "/reset-methods-board/reset"), headers:{}},
    {name:"reset-methods-review-reset", method:"POST", path:($path + "/review/reset"), headers:{"content-type":"application/json"}, body:$reset},
    {name:"reset-methods-work-reset", method:"POST", path:($path + "/work/reset"), headers:{"content-type":"application/json"}, body:$reset},
    {name:"reset-methods-custom-reset", method:"POST", path:($path + "/reset-methods-board/reset"), headers:{"content-type":"application/json"}, body:$reset}
' > "$inputs"

reset_script=$root/reset-board.sh
{ printf '#!/usr/bin/env bash\nset -euo pipefail\nproject=%q\n' "$project"; declare -f pg reset; printf 'reset\n'; } >"$reset_script"
chmod +x "$reset_script"
reset
"$recorder" app record "$root/comparison" --name board-reset-methods --http --no-traps \
    --inputs "$inputs" --db-reset "$reset_script" --ready 'GET /health' --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run npm --prefix "$lab" run dev
dump_state "$root/original-state.tsv"

reset
"$recorder" app replay "$root/comparison" --build "$wrapper" --json >"$root/replay.json" || {
    cat "$root/replay.json" >&2
    exit 1
}
jq -e '.total == 8 and .passed == .total and .fallback.names == []' "$root/replay.json" >/dev/null
dump_state "$root/native-state.tsv"
cmp "$root/original-state.tsv" "$root/native-state.tsv"
printf 'PASS board reset methods: original and native agree under dry-run; native ran without Node\n'
