#!/usr/bin/env bash
# Record the original's custom-key board replace (PATCH) and reset (POST) under MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run,
# then replay native-only under the same mode. Custom-key replaces never reach the work-item store,
# so responses and durable board state must match without a fallback.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The split dry-run board replace replay requires the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use a loopback-only namespace.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
root=$(mktemp -d "$lab/board-replace-split-dry-run-replay.XXXXXX")
mkdir -p -- "$root/comparison"
printf 'Split dry-run board replace recording: %s\n' "$root"
wrapper=$root/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run\nexec %q "$@"\n' "$candidate" > "$wrapper"
chmod +x "$wrapper"
project=c1000000-0000-4000-8000-000000000002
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
VALUES ('$project','local','local','Split dry-run replace fixture',now(),now());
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

custom=$(jq -cn '{key:"split-dry-run-board",name:"Split dry-run board",description:null,phases:[{key:"intake",name:"Intake",kind:"resting"}]}')
renamed=$(jq -cn '{name:"Split dry-run renamed",description:null,phases:[{key:"intake",name:"Intake",kind:"resting"}],expectedRevision:1}')
inputs=$root/inputs.jsonl
reset_body=$(jq -cn '{expectedRevision:2}')
jq -cn --arg path "$path" --arg body "$custom" --arg renamed "$renamed" --arg reset "$reset_body" '
    {name:"split-dry-run-replace-create", method:"POST", path:$path, headers:{"content-type":"application/json"}, body:$body},
    {name:"split-dry-run-replace-rename", method:"PATCH", path:($path + "/split-dry-run-board"), headers:{"content-type":"application/json"}, body:$renamed},
    {name:"split-dry-run-replace-stale", method:"PATCH", path:($path + "/split-dry-run-board"), headers:{"content-type":"application/json"}, body:$renamed},
    {name:"split-dry-run-replace-unknown", method:"PATCH", path:($path + "/split-dry-run-nope"), headers:{"content-type":"application/json"}, body:$renamed},
    {name:"split-dry-run-replace-reset", method:"POST", path:($path + "/split-dry-run-board/reset"), headers:{"content-type":"application/json"}, body:$reset}
' > "$inputs"

reset
"$recorder" app record "$root/comparison" --name board-replace-split-dry-run --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run npm --prefix "$lab" run dev
dump_state "$root/original-state.tsv"

reset
"$recorder" app replay "$root/comparison" --build "$wrapper" --json >"$root/replay.json" || {
    cat "$root/replay.json" >&2
    exit 1
}
jq -e '.total == 5 and .passed == .total and .fallback.names == []' "$root/replay.json" >/dev/null
dump_state "$root/native-state.tsv"
cmp "$root/original-state.tsv" "$root/native-state.tsv"
printf 'PASS split dry-run board replace: original and native agree under dry-run; native ran without Node\n'
