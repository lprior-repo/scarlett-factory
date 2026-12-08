#!/usr/bin/env bash
# Record the original's POST /boards for the `review` key when the project already owns a board
# under it, then replay native-only: the refusal must match and leave the durable state unchanged.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The review-key board replay requires the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use a loopback-only namespace.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
root=$(mktemp -d "$lab/board-create-review-key-replay.XXXXXX")
mkdir -p -- "$root/comparison"
printf 'Review-key board recording: %s\n' "$root"
wrapper=$root/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$wrapper"
chmod +x "$wrapper"
project=c1000000-0000-4000-8000-000000000001
path=/web/factory/projects/$project/boards
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
reset() {
    pg <<SQL
DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='local' AND id='$project';
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','local','local','Review-key board fixture',now(),now());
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

review=$(jq -cn '{key:"review",name:"Owned review",description:null,phases:[{key:"intake",name:"Intake",kind:"resting"}]}')
inputs=$root/inputs.jsonl
jq -cn --arg path "$path" --arg body "$review" '
    {name:"review-key-create-empty-project", method:"POST", path:$path, headers:{"content-type":"application/json"}, body:$body},
    {name:"review-key-create-owned-review", method:"POST", path:$path, headers:{"content-type":"application/json"}, body:$body},
    {name:"review-key-list-after-refusal", method:"GET", path:$path, headers:{"accept":"application/json"}}
' > "$inputs"

reset
"$recorder" app record "$root/comparison" --name board-create-review-key --http --no-traps \
    --inputs "$inputs" --ready 'GET /health' --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
dump_state "$root/original-state.tsv"

reset
"$recorder" app replay "$root/comparison" --build "$wrapper" --json >"$root/replay.json" || {
    cat "$root/replay.json" >&2
    exit 1
}
jq -e '.total == 3 and .passed == .total and .fallback.names == []' "$root/replay.json" >/dev/null
dump_state "$root/native-state.tsv"
cmp "$root/original-state.tsv" "$root/native-state.tsv"
printf 'PASS review-key board create: original refusal and durable state match; native ran without Node\n'
