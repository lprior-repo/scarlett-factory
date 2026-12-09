#!/usr/bin/env bash
# Compare local project creation refusals, HTTP projections, seeded Work, and stored identities.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    echo "usage: $0 LAB_DIR RECORDER CANDIDATE_BINARY" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    echo "refusing project-create replay without the exact disposable parity database" >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        echo "refusing parity replay while non-loopback interfaces are present" >&2
        exit 2
    fi
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { echo 'Refusing a lab with runtime env files.' >&2; exit 2; }
done
cd "$lab"
proof=$(mktemp -d "${TMPDIR:-/tmp}/project-create-replay.XXXXXX")
printf 'Project creation recording: %s\n' "$proof"
wrapper=$proof/run-native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$wrapper"
chmod +x "$wrapper"
base=http://127.0.0.1:4133
route=/web/factory/projects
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

# These invalid payloads exercise the source schema boundary; unknown keys are intentionally
# excluded because Zod's project-create object strips them rather than rejecting them.
jq -cn --arg over_name "$(printf '%201s' '' | tr ' ' x)" --arg over_description "$(printf '%2001s' '' | tr ' ' x)" '
  def post($name;$body): {name:$name,method:"POST",path:"/web/factory/projects",headers:{"Content-Type":"application/json"},body:$body};
  post("malformed-json";"{") ,
  post("missing-name";({description:"description only"}|tojson)),
  post("non-string-name";({name:4}|tojson)),
  post("blank-name";({name:" \t "}|tojson)),
  post("name-over-200";({name:$over_name}|tojson)),
  post("astral-name-over-200-code-points";({name: ("😀" * 201)}|tojson)),
  post("description-not-string-or-null";({name:"x",description:4}|tojson)),
  post("description-over-2000";({name:"x",description:$over_description}|tojson)),
  post("astral-description-over-2000-code-points";({name:"x",description: ("😀" * 2001)}|tojson)),
  post("invalid-model-id";({name:"x",defaultModelId:"provider /model"}|tojson)),
  post("astral-model-id-over-256-code-points";({name:"x",defaultModelId: ("provider/" + ("😀" * 248))}|tojson)),
  post("invalid-model-scope";({name:"x",modelScope:"team"}|tojson)),
  post("null-model-id";({name:"x",defaultModelId:null}|tojson))
' > "$proof/refusals.jsonl"
baseline=$(pg -c "SELECT count(*) FROM factory_projects WHERE org_id='local'")
"$recorder" app record "$proof" --name project-create-refusals --http --no-traps \
    --inputs "$proof/refusals.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$proof" --build "$wrapper" --json >"$proof/refusal-replay.json" || {
    cat "$proof/refusal-replay.json" >&2
    exit 1
}
jq -e '.passed == 13 and .total == 13 and .fallback.names == []' "$proof/refusal-replay.json"
[[ $(pg -c "SELECT count(*) FROM factory_projects WHERE org_id='local'") == "$baseline" ]]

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
request() {
    local method=$1 path=$2 out=$3
    shift 3
    curl -sS --max-time 20 -o "$out" -w '%{http_code}' -X "$method" "$@" "$base$path"
}
normalize() {
    jq -S --arg id "$2" 'walk(
        if type == "object" then del(.createdAt,.updatedAt)
        elif . == $id then "<created-project>"
        else .
        end
    )' "$1"
}
exercise() {
    local dir=$1 label=$2 payload=$3 status id list_status
    mkdir -p -- "$dir"
    status=$(request POST "$route" "$dir/$label.create" -H 'Content-Type: application/json' --data-binary "$payload")
    [[ $status == 201 ]] || { cat "$dir/$label.create" >&2; return 1; }
    id=$(jq -er '.project.id | select(test("^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$"))' "$dir/$label.create")
    jq -e '.project.createdBy == "local" and .project.orgId == "local" and
        .project.createdAt == .project.updatedAt and .project.buildPushDebounceMinutes == 30' "$dir/$label.create" >/dev/null
    # Snapshot immediately after POST; a catalog read could seed a missing board itself.
    pg -c "SELECT jsonb_build_object(
      'projectId',p.id::text,
      'project',to_jsonb(p)-ARRAY['id','created_at','updated_at'],
      'intake',(SELECT to_jsonb(l)-ARRAY['id','locked_at'] FROM factory_intake_route_locks l WHERE l.org_id=p.org_id AND l.factory_project_id=p.id::text),
      'marker',(SELECT to_jsonb(v)-ARRAY['id','version','updated_at'] FROM factory_board_definition_versions v WHERE v.org_id=p.org_id AND v.factory_project_id=p.id::text),
      'work',(SELECT to_jsonb(b)-ARRAY['id','created_at','updated_at'] FROM factory_boards b WHERE b.org_id=p.org_id AND b.factory_project_id=p.id::text AND b.board_key='work'),
      'phases',(SELECT jsonb_agg(to_jsonb(ph)-ARRAY['id','created_at','updated_at'] ORDER BY ph.position) FROM factory_board_phases ph WHERE ph.org_id=p.org_id AND ph.factory_project_id=p.id::text AND ph.board_key='work')
    ) FROM factory_projects p WHERE p.org_id='local' AND p.id='$id'" > "$dir/$label.storage"
    jq -e --arg id "$id" '
      .projectId == $id and .work.factory_project_id == $id and .work.created_by == "factory:new-project" and .work.revision == 1 and
      .intake.factory_project_id == $id and .intake.intake_order_origin == "explicit" and .intake.intake_evaluator == "intake-order" and
      .intake.intake_order == [] and .intake.seeded_defaults == [] and .marker.seeded_boards == ["work"] and
      ([.phases[].phase_key] == ["intake","planning","execute","pr-review","done","canceled"])' "$dir/$label.storage" >/dev/null
    [[ $(request GET "$route/$id" "$dir/$label.detail") == 200 ]]
    cmp <(jq -S . "$dir/$label.create") <(jq -S . "$dir/$label.detail")
    list_status=$(request GET "$route" "$dir/$label.list")
    [[ $list_status == 200 ]]
    jq -e --arg id "$id" '[.projects[] | select(.id == $id)] | select(length == 1) | .[0]' \
        "$dir/$label.list" >"$dir/$label.listed"
    cmp <(jq -S '.project + {repositories:[]}' "$dir/$label.create") <(jq -S . "$dir/$label.listed")
    [[ $(request GET "$route/$id/boards" "$dir/$label.catalog") == 200 ]]
    [[ $(request GET "$route/$id/boards/work" "$dir/$label.work") == 200 ]]
    jq -e '[.boards[].id] == ["work"]' "$dir/$label.catalog" >/dev/null
    jq -e '.board.key == "work" and ([.board.phases[].key] | index("triage") == null)' "$dir/$label.work" >/dev/null
    for name in create listed catalog work storage; do
        normalize "$dir/$label.$name" "$id" >"$dir/$label.$name.normalized"
    done
}

install_failures() {
    pg <<'SQL'
CREATE FUNCTION parity_project_create_reject() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM factory_projects p WHERE p.id::text=NEW.factory_project_id AND p.org_id=NEW.org_id
        AND p.name=TG_ARGV[0]) THEN
        RAISE EXCEPTION 'synthetic provisioning failure';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER parity_project_create_intake BEFORE INSERT ON factory_intake_route_locks
    FOR EACH ROW EXECUTE FUNCTION parity_project_create_reject('Parity rejected intake');
CREATE TRIGGER parity_project_create_board BEFORE INSERT ON factory_board_phases
    FOR EACH ROW WHEN (NEW.phase_key = 'planning') EXECUTE FUNCTION parity_project_create_reject('Parity rejected Work');
SQL
}
cleanup() {
    stop_server
    pg <<'SQL' >/dev/null 2>&1 || true
DROP TRIGGER IF EXISTS parity_project_create_intake ON factory_intake_route_locks;
DROP TRIGGER IF EXISTS parity_project_create_board ON factory_board_phases;
DROP FUNCTION IF EXISTS parity_project_create_reject();
SQL
}
trap cleanup EXIT
install_failures

exercise_failures() {
    local dir=$1 rejected_id
    [[ $(request POST "$route" "$dir/reject-intake" -H 'Content-Type: application/json' \
        --data-binary '{"name":"Parity rejected intake"}') == 500 ]]
    [[ $(pg -c "SELECT count(*) FROM factory_projects WHERE name='Parity rejected intake'") == 0 ]]
    [[ $(request POST "$route" "$dir/reject-work" -H 'Content-Type: application/json' \
        --data-binary '{"name":"Parity rejected Work"}') == 201 ]]
    rejected_id=$(jq -er '.project.id | select(test("^[0-9a-f-]{36}$"))' "$dir/reject-work")
    [[ $(pg -c "SELECT count(*) FROM factory_projects p JOIN factory_intake_route_locks l
        ON l.factory_project_id=p.id::text AND l.org_id=p.org_id WHERE p.id='$rejected_id'") == 1 ]]
    [[ $(pg -c "SELECT
        (SELECT count(*) FROM factory_boards WHERE factory_project_id='$rejected_id') +
        (SELECT count(*) FROM factory_board_phases WHERE factory_project_id='$rejected_id')") == 0 ]]
}

configured='{"name":"  Parity-created project  ","description":" Local project create replay ","defaultModelId":" anthropic/claude-opus-5.5 ","modelScope":"factory"}'
with_defaults=$(jq -cn '{name:("😀" * 200),description:" \u00a0 ",unknownField:42}')
model_boundary=$(jq -cn '{name:"Model boundary project",defaultModelId:("provider/" + ("😀" * 247))}')
serve "$proof/original.log" env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev
exercise "$proof/original" configured "$configured"
exercise "$proof/original" defaults "$with_defaults"
exercise "$proof/original" model-boundary "$model_boundary"
exercise_failures "$proof/original"
stop_server
serve "$proof/native.log" "$wrapper"
exercise "$proof/native" configured "$configured"
exercise "$proof/native" defaults "$with_defaults"
exercise "$proof/native" model-boundary "$model_boundary"
exercise_failures "$proof/native"
stop_server

for label in configured defaults model-boundary; do
    for name in create listed catalog work storage; do
        diff -u "$proof/original/$label.$name.normalized" "$proof/native/$label.$name.normalized"
    done
done
jq -e '.project | .name == "Parity-created project" and .description == "Local project create replay" and .defaultModelId == "anthropic/claude-opus-5.5" and .modelScope == "factory"' "$proof/native/configured.create" >/dev/null
jq -e '.project | (.name | length) == 200 and .description == null and .defaultModelId == null and .modelPacks == [] and .modelScope == "hybrid"' "$proof/native/defaults.create" >/dev/null
printf 'PASS: exact project creation refusals without fallback; original and Rust project reads, Work and intake state, lock rollback, and board seed failure matched.\n'
