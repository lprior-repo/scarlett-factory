#!/usr/bin/env bash
# Record the original's POST /boards for a custom key while the project's Work seed fails, then
# replay native-only: the seed failure is logged and skipped, so the board is created and served
# as before, the duplicate is refused, and the durable state matches.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The unprepared board create replay requires the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use a loopback-only namespace.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
root=$(mktemp -d "$lab/board-create-unprepared-replay.XXXXXX")
mkdir -p -- "$root/comparison"
printf 'Unprepared board create recording: %s\n' "$root"
wrapper=$root/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$wrapper"
chmod +x "$wrapper"
project=c1000000-0000-4000-8000-000000000001
path=/web/factory/projects/$project/boards
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
# Refuses the Work seed of this one project so the registry's prepare fails on every load.
refuse_work_seed() {
    pg <<'SQL'
CREATE OR REPLACE FUNCTION parity_refuse_work_seed() RETURNS trigger LANGUAGE plpgsql AS $fn$
BEGIN
    IF NEW.board_key = 'work' AND NEW.factory_project_id = 'c1000000-0000-4000-8000-000000000001' THEN
        RAISE EXCEPTION 'parity: the Work seed is refused';
    END IF;
    RETURN NEW;
END
$fn$;
DROP TRIGGER IF EXISTS parity_refuse_work_seed ON factory_boards;
CREATE TRIGGER parity_refuse_work_seed BEFORE INSERT ON factory_boards
    FOR EACH ROW EXECUTE FUNCTION parity_refuse_work_seed();
SQL
}
reset() {
    pg <<SQL
DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='local' AND id='$project';
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','local','local','Unprepared registry fixture',now(),now());
SQL
    refuse_work_seed
}
cleanup() {
    pg -c 'DROP TRIGGER IF EXISTS parity_refuse_work_seed ON factory_boards' >/dev/null || true
}
trap cleanup EXIT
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

custom=$(jq -cn '{key:"unprepared-board",name:"Unprepared board",description:null,phases:[{key:"intake",name:"Intake",kind:"resting"}]}')
inputs=$root/inputs.jsonl
jq -cn --arg path "$path" --arg body "$custom" '
    {name:"unprepared-create-custom", method:"POST", path:$path, headers:{"content-type":"application/json"}, body:$body},
    {name:"unprepared-create-duplicate", method:"POST", path:$path, headers:{"content-type":"application/json"}, body:$body},
    {name:"unprepared-get-custom", method:"GET", path:($path + "/unprepared-board"), headers:{"accept":"application/json"}}
' > "$inputs"

reset
"$recorder" app record "$root/comparison" --name board-create-unprepared --http --no-traps \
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
printf 'PASS unprepared board create: original and native agree with a failed Work seed; native ran without Node\n'
