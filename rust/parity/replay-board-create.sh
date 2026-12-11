#!/usr/bin/env bash
# Compare guarded POST /boards with the original app and inspect its durable effects.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB RUST_ANYTHING CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
    ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity ]]; then
    printf 'The board replay needs the disposable parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Use a loopback-only namespace.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
proof=$(mktemp -d "${TMPDIR:-/tmp}/board-create-replay.XXXXXX")
printf 'Board creation recording: %s\n' "$proof"
wrapper=$proof/native
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$wrapper"
chmod +x "$wrapper"
projects=/web/factory/projects
project=b3400000-0000-4000-8000-000000000001
settled=a1000000-0000-4000-8000-000000000001
foreign=a1000000-0000-4000-8000-000000000007
path=$projects/$project/boards
base=http://127.0.0.1:4133
server=
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop_server() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
trap stop_server EXIT

jq -cn --arg root "$projects" --arg settled "$settled" --arg foreign "$foreign" '
    def post($name; $id; $data): {name:$name, method:"POST", path:($root+"/"+$id+"/boards"), body:$data};
    post("invalid-project-before-json"; "invalid-id"; "{"),
    post("unknown-project-before-json"; "b3400000-0000-4000-8000-000000000099"; "{"),
    post("other-org-before-json"; $foreign; "{"),
    post("uppercase-project-before-json"; ($settled|ascii_upcase); "{"),
    post("invalid-json"; $settled; "{"),
    post("code-key-before-definition"; $settled; ({key:"work",notAField:true}|tojson)),
    post("unknown-skill"; $settled; ({key:"unknown-skill",name:"Unknown skill",phases:[
        {key:"intake",name:"Intake",kind:"resting"},
        {key:"run",name:"Run",kind:"working",runner:{skill:"absent-parity-skill"}}]}|tojson)),
    post("invalid-board-key-type"; $settled; ({key:5,name:"Bad key",phases:[{key:"intake",name:"Intake",kind:"resting"}]}|tojson)),
    post("invalid-empty-phases"; $settled; ({key:"invalid-empty",name:"Empty",phases:[]}|tojson)),
    post("invalid-phase-kind"; $settled; ({key:"invalid-kind",name:"Kind",phases:[{key:"intake",name:"Intake",kind:"bogus"}]}|tojson)),
    post("invalid-null-auto-start"; $settled; ({key:"invalid-null",name:"Null",phases:[{key:"intake",name:"Intake",kind:"working",autoStart:null}]}|tojson)),
    post("invalid-unknown-board-key"; $settled; ({key:"invalid-extra",name:"Extra",phases:[{key:"intake",name:"Intake",kind:"resting"}],extra:1}|tojson)),
    post("invalid-unknown-phase-key"; $settled; ({key:"invalid-phase-extra",name:"Extra",phases:[{key:"intake",name:"Intake",kind:"resting",bogus:true}]}|tojson)),
    post("invalid-tool-option"; $settled; ({key:"invalid-tool",name:"Tool",phases:[{key:"intake",name:"Intake",kind:"working",tools:["nope"]}]}|tojson)),
    post("invalid-duplicate-phase"; $settled; ({key:"invalid-dup",name:"Dup",phases:[{key:"intake",name:"Intake",kind:"resting"},{key:"intake",name:"Again",kind:"resting"}]}|tojson)),
    post("invalid-unknown-and-duplicate"; $settled; ({key:"invalid-both",name:"Both",phases:[{key:"intake",name:"Intake",kind:"resting"},{key:"intake",name:"Again",kind:"resting"}],extra:true}|tojson)),
    post("invalid-fractional-agent-id"; $settled; ({key:"invalid-frac",name:"Frac",phases:[{key:"intake",name:"Intake",kind:"resting"},{key:"run",name:"Run",kind:"working",runner:{agentId:1.5}}]}|tojson)),
    post("invalid-array-agent-id"; $settled; ({key:"invalid-arr",name:"Arr",phases:[{key:"intake",name:"Intake",kind:"resting"},{key:"run",name:"Run",kind:"working",runner:{agentId:["code-agent"]}}]}|tojson)),
    post("invalid-object-agent-id"; $settled; ({key:"invalid-obj",name:"Obj",phases:[{key:"intake",name:"Intake",kind:"resting"},{key:"run",name:"Run",kind:"working",runner:{agentId:{}}}]}|tojson)),
    post("invalid-other-agent-id"; $settled; ({key:"invalid-other",name:"Other",phases:[{key:"intake",name:"Intake",kind:"resting"},{key:"run",name:"Run",kind:"working",runner:{agentId:"other"}}]}|tojson))
' > "$proof/inputs.jsonl"
"$recorder" app record "$proof" --name board-create --http --no-traps \
    --inputs "$proof/inputs.jsonl" --ready 'GET /health' --ready-timeout 120 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$proof" --build "$wrapper" --json >"$proof/replay.json" || {
    cat "$proof/replay.json" >&2
    exit 1
}
jq -e '.passed == 20 and .total == 20 and .fallback.names == []' "$proof/replay.json"

serve() {
    local log=$1
    shift
    PORT=${base##*:} setsid "$@" > "$log" 2>&1 &
    server=$!
    for ((i=0; i<200; i++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        if ! kill -0 "$server" 2>/dev/null; then break; fi
        sleep .1
    done
    cat "$log" >&2
    return 1
}

cat > "$proof/create.json" <<'JSON'
{"key":"new-board","name":"New custom board","description":null,"phases":[{"key":"intake","name":"Intake","kind":"resting","nextPhases":["build"]},{"key":"build","name":"Build","kind":"working","description":"Do the work","runner":{"context":"work","skill":"parity-created-board-skill","goal":{"objective":"Build the scripted example","maxRuns":4}},"nextPhases":["done"],"autoStart":true,"autoStartWhen":{"operator":"AND","conditions":[{"operator":"OR","conditions":[{"field":"author.trusted","operator":"equals","value":true}]}]},"exitTool":{"id":"submit_fixture","autoApprove":true,"autoApproveWhen":{"operator":"AND","conditions":[{"field":"author.trusted","operator":"equals","value":true},{"field":"item.pullRequest","operator":"not_exists"}]}},"tools":[],"outcomes":[{"key":"finish","label":"Finish","to":"done"}]},{"key":"done","name":"Done","kind":"terminal"}]}
JSON
jq '.key = "parallel-board"' "$proof/create.json" > "$proof/parallel.json"
jq '.key = "rollback-board"' "$proof/create.json" > "$proof/rollback.json"

reset() {
    pg <<SQL
BEGIN;
DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_skill_overrides WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project';
DELETE FROM factory_projects WHERE org_id='local' AND id='$project';
COMMIT;
SQL
}
seed_cold() {
    pg <<SQL
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('$project','local','local','Board create fixture',now(),now());
INSERT INTO factory_skill_overrides
    (id,org_id,factory_project_id,skill_name,content,base_hash,kind,updated_by,updated_at)
VALUES (gen_random_uuid(),'local','$project','parity-created-board-skill','Fixture body','fixture','created','local',now());
SQL
}

post() {
    local input=$1 output=$2
    curl -sS --max-time 15 -o "$output" -w '%{http_code}' -X POST \
        -H 'Content-Type: application/json' -H 'User-Agent: BoardCreateParity/1.0' \
        --data-binary "@$input" "$base$path"
}
version() {
    pg -c "SELECT version FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$project'"
}
exercise() {
    local dir=$1 before job_a job_b status
    mkdir -- "$dir"
    seed_cold
    [[ -z $(version) ]]
    [[ $(post "$proof/create.json" "$dir/create.body") == 201 ]]
    jq -e '.board | .revision == 1 and .source == "stored" and .problems == [] and
        .phases[1].autoStartWhen.conditions[0].conditions[0].field == "item.trusted" and
        .phases[1].exitTool.autoApproveWhen.conditions[0].field == "item.trusted" and
        .phases[1].runner.goal.maxRuns == 4 and .phases[1].tools == null and
        .phases[2].nextPhases == null' "$dir/create.body" >/dev/null
    curl -fsS --max-time 10 "$base$path/new-board" > "$dir/detail.body"
    cmp "$dir/create.body" "$dir/detail.body"
    curl -fsS --max-time 10 "$base$path" > "$dir/catalog.body"
    jq -e '[.boards[].id] == ["work", "new-board"]' "$dir/catalog.body" >/dev/null
    before=$(version)
    [[ -n $before ]]
    [[ $(post "$proof/create.json" "$dir/duplicate.body") == 409 ]]
    [[ $(version) == "$before" ]]
    post "$proof/parallel.json" "$dir/race-a.body" > "$dir/race-a.status" & job_a=$!
    post "$proof/parallel.json" "$dir/race-b.body" > "$dir/race-b.status" & job_b=$!
    wait "$job_a" "$job_b"
    [[ $(printf '%s\n' "$(<"$dir/race-a.status")" "$(<"$dir/race-b.status")" | sort) == $'201\n409' ]]
    [[ $(version) != "$before" ]]
    before=$(version)
    status=$(post "$proof/rollback.json" "$dir/rollback.body")
    [[ $status == 500 && $(version) == "$before" ]]
    pg > "$dir/rows.jsonl" <<SQL
SELECT jsonb_agg(jsonb_build_array(board_key,position,revision,created_by,updated_by,name,description,
       created_at=updated_at) ORDER BY position) FROM factory_boards
WHERE org_id='local' AND factory_project_id='$project';
SELECT jsonb_agg(to_jsonb(p)-'id' ORDER BY board_key,position) FROM factory_board_phases p
WHERE org_id='local' AND factory_project_id='$project' AND board_key <> 'work';
SELECT jsonb_build_object('seeded',seeded_boards,'migrations',applied_migrations) FROM factory_board_definition_versions
WHERE org_id='local' AND factory_project_id='$project';
SELECT jsonb_agg(jsonb_build_array(action,actor_id,actor_type,targets,metadata,context) ORDER BY targets->0->>'id')
FROM audit_events WHERE org_id='local' AND factory_project_id='$project';
SQL
    jq -es '.[0] | map(.[0]) == ["work", "new-board", "parallel-board"]' "$dir/rows.jsonl" >/dev/null
    jq -es '.[1] | length == 6' "$dir/rows.jsonl" >/dev/null
    jq -es '.[3] | length == 2 and all(.[]; .[0] == "factory.board.created")' "$dir/rows.jsonl" >/dev/null
}

pg <<'SQL'
CREATE FUNCTION reject_board_create_phase_fixture() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.board_key = 'rollback-board' AND NEW.phase_key = 'done' THEN
        RAISE EXCEPTION 'Fixture rejects the last phase';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER reject_board_create_phase_fixture BEFORE INSERT ON factory_board_phases
FOR EACH ROW EXECUTE FUNCTION reject_board_create_phase_fixture();
SQL
reset
serve "$proof/original.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
exercise "$proof/original"
stop_server
reset
serve "$proof/native.log" "$wrapper"
exercise "$proof/native-live"
stop_server
for name in create.body detail.body catalog.body duplicate.body rows.jsonl; do
    cmp "$proof/original/$name" "$proof/native-live/$name"
done
printf 'PASS board creation: exact HTTP and PostgreSQL, cold seed, duplicate race and late rollback; native ran without Node\n'
