#!/usr/bin/env bash
# Compare shipped Factory skill mutations and their PostgreSQL effects in a private lab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run only against the explicitly opted-in disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
[[ -x $lab/node_modules/.bin/tsx || -d $lab/node_modules ]] || {
    printf 'Lab must contain the installed Scarlett npm distribution.\n' >&2
    exit 2
}
root=$(mktemp -d "${TMPDIR:-/tmp}/skill-write-replay.XXXXXX")
printf 'Skill write replay artifacts: %s\n' "$root"
export TZ=UTC PGOPTIONS='-c timezone=UTC'
project=a1000000-0000-4000-8000-000000000001
port=43741
pid=
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
[[ $(sql -c "SELECT count(*) FROM factory_projects WHERE id = '$project' AND org_id = 'local'") == 1 ]] || {
    printf 'The known local Factory fixture project is missing from the disposable database.\n' >&2
    exit 2
}
original_hash=f55d470522a9c1633c6ea92a311d68b5d9a3c050a0b4bc3fab7d62effe94905c

stop() {
    if [[ -n $pid ]]; then
        kill -TERM -- "-$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        kill -KILL -- "-$pid" 2>/dev/null || true
        pid=
    fi
}
cleanup() {
    stop
    sql <<SQL >/dev/null 2>&1 || true
DROP TRIGGER IF EXISTS parity_reject_skill_audit ON audit_events;
DROP FUNCTION IF EXISTS parity_reject_skill_audit();
DROP TRIGGER IF EXISTS parity_reject_skill_revision ON factory_skill_override_revisions;
DROP FUNCTION IF EXISTS parity_reject_skill_revision();
SQL
}
trap cleanup EXIT

native=$root/run-without-node
printf '#!/bin/bash\ncd %q\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$lab" "$candidate" > "$native"
chmod +x "$native"

# The local project is a seeded, known fixture. Refusals are captured through the actual
# shipped npm server before any direct mutation probes; replay is native-only and Node-free.
mkdir "$root/recording"
cd "$lab"
"$recorder" app record "$root/recording" --name factory-skill-write-refusals --http --no-traps \
    --inputs "$source_dir/factory-skill-write-refusal-inputs.jsonl" \
    --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev
"$recorder" app replay "$root/recording" --build "$native" --json > "$root/refusal-replay.json" || {
    jq '{passed,total,fallback,groups}' "$root/refusal-replay.json"
    exit 1
}
count=$(wc -l < "$source_dir/factory-skill-write-refusal-inputs.jsonl")
jq -e --argjson count "$count" '.total == $count and .passed == .total and .fallback.names == []' "$root/refusal-replay.json"

start() {
    local mode=$1
    if [[ $mode == original ]]; then
        setsid env PORT="$port" HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm run dev > "$root/$mode.log" 2>&1 &
    else
        setsid env PORT="$port" "$native" > "$root/$mode.log" 2>&1 &
    fi
    pid=$!
    for ((attempt = 0; attempt < 150; attempt++)); do
        if curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then return; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .2
    done
    cat "$root/$mode.log" >&2
    return 1
}

reset_case() {
    # This fixed fixture project is isolated to the disposable parity database.
    sql <<SQL
BEGIN;
DELETE FROM audit_events WHERE factory_project_id = '$project' AND action LIKE 'factory.skill.%';
DELETE FROM factory_skill_overrides WHERE org_id = 'local' AND factory_project_id = '$project';
DELETE FROM factory_skill_override_revisions WHERE org_id = 'local' AND factory_project_id = '$project';
COMMIT;
SQL
}

snapshot() {
    sql <<SQL
SELECT jsonb_build_object(
  'overrides', (SELECT coalesce(jsonb_agg(to_jsonb(s) - 'id' - 'updated_at' ORDER BY s.skill_name), '[]'::jsonb)
    FROM factory_skill_overrides s WHERE s.org_id = 'local' AND s.factory_project_id = '$project'),
  'revisions', (SELECT coalesce(jsonb_agg(to_jsonb(r) - 'id' - 'updated_at' ORDER BY r.org_id, r.factory_project_id), '[]'::jsonb)
    FROM factory_skill_override_revisions r WHERE r.org_id = 'local' AND r.factory_project_id = '$project'),
  'audit', (SELECT coalesce(jsonb_agg(to_jsonb(a) - 'id' - 'occurred_at' ORDER BY a.ctid), '[]'::jsonb)
    FROM audit_events a WHERE a.factory_project_id = '$project' AND a.action LIKE 'factory.skill.%')
);
SQL
}

request() {
    local mode=$1 name=$2 method=$3 path=$4 body=${5-} status
    local origin="http://127.0.0.1:$port"
    local args=(-sS --max-time 10 -X "$method" -H "Origin: $origin" -H 'Accept: application/json'
        -w '%{http_code}' -o "$root/$mode.$name.body")
    [[ $method == DELETE ]] || args+=(-H 'Content-Type: application/json' --data-binary "$body")
    status=$(curl "${args[@]}" "http://127.0.0.1:$port/web/factory/projects/$project/skills$path")
    printf '%s\n' "$status" > "$root/$mode.$name.status"
    [[ $status != 000 ]]
}

create_body='{"name":"parity-scratch-audit","content":"---\nname: parity-scratch-audit\ndescription: Created v1\n---\n\n# parity-scratch-audit\n\nReplay body.\n"}'
save_body='{"content":"---\nname: parity-scratch-audit\ndescription: Created v2\n---\n\n# parity-scratch-audit\n\nReplay body.\n"}'
plan_body='{"content":"---\nname: factory-plan\ndescription: Replay edit\n---\n\n# factory-plan\n\nReplay body.\n"}'
triage_body='{"content":"---\nname: factory-triage\ndescription: Concurrent save\n---\n\n# factory-triage\n\nReplay body.\n"}'
orphan_body='{"name":"parity-orphan-replace","content":"---\nname: parity-orphan-replace\ndescription: Replace orphan edit\n---\n\n# parity-orphan-replace\n\nReplay body.\n"}'
race_body='{"name":"parity-race-create","content":"---\nname: parity-race-create\ndescription: One winner\n---\n\n# parity-race-create\n\nReplay body.\n"}'
rollback_body='{"name":"parity-rollback","content":"---\nname: parity-rollback\ndescription: Must roll back\n---\n\n# parity-rollback\n\nReplay body.\n"}'
audit_failure_body='{"name":"parity-audit-unavailable","content":"---\nname: parity-audit-unavailable\ndescription: Commit before auditing\n---\nbody"}'
malformed_yaml='{"name":"parity-malformed-yaml","content":"---\nname: [unclosed\ndescription: invalid\n---\nbody"}'

for mode in original native; do
    reset_case
    cd "$lab"
    start "$mode"

    # An edit-only row with no shipped original is invisible; create must replace it as a
    # project-created override instead of leaving a permanently orphaned edit.
    sql <<SQL
INSERT INTO factory_skill_overrides (id, org_id, factory_project_id, skill_name, content, base_hash, kind, updated_by, updated_at)
VALUES ('7b000000-0000-4000-8000-000000000001', 'local', '$project', 'parity-orphan-replace',
        E'---\\nname: parity-orphan-replace\\ndescription: orphan\\n---\\norphan', 'orphan-base', 'edit', 'local', now());
SQL

    request "$mode" create POST '' "$create_body"
    [[ $(<"$root/$mode.create.status") == 201 ]]
    jq -e '.skill.name == "parity-scratch-audit" and .skill.description == "Created v1" and .skill.origin == "project" and (.skill.builtIn | not)' "$root/$mode.create.body" >/dev/null
    request "$mode" save PUT /parity-scratch-audit "$save_body"
    [[ $(<"$root/$mode.save.status") == 200 ]]
    jq -e '.skill.description == "Created v2" and .skill.origin == "project"' "$root/$mode.save.body" >/dev/null
    request "$mode" revert-created DELETE /parity-scratch-audit
    [[ $(<"$root/$mode.revert-created.status") == 200 ]]
    jq -e '.skill == null' "$root/$mode.revert-created.body" >/dev/null
    request "$mode" repeat-revert-created DELETE /parity-scratch-audit
    [[ $(<"$root/$mode.repeat-revert-created.status") == 404 ]]

    request "$mode" edit-original PUT /factory-plan "$plan_body"
    [[ $(<"$root/$mode.edit-original.status") == 200 ]]
    [[ $(sql -c "SELECT base_hash FROM factory_skill_overrides WHERE org_id = 'local' AND factory_project_id = '$project' AND skill_name = 'factory-plan'") == "$original_hash" ]]
    printf '%s\n' "$original_hash" > "$root/$mode.original-hash"
    request "$mode" revert-original DELETE /factory-plan
    [[ $(<"$root/$mode.revert-original.status") == 200 ]]
    jq -e '.skill.name == "factory-plan" and .skill.origin == "bundled" and .skill.builtIn' "$root/$mode.revert-original.body" >/dev/null
    request "$mode" repeat-revert-original DELETE /factory-plan
    [[ $(<"$root/$mode.repeat-revert-original.status") == 200 ]]

    request "$mode" replace-orphan POST '' "$orphan_body"
    [[ $(<"$root/$mode.replace-orphan.status") == 201 ]]
    jq -e '.skill.name == "parity-orphan-replace" and .skill.origin == "project"' "$root/$mode.replace-orphan.body" >/dev/null

    # Simultaneous creates exercise uniqueness and transaction serialization on the DB.
    children=()
    for n in 1 2 3 4 5; do
        request "$mode" "race-create-$n" POST '' "$race_body" &
        children+=("$!")
    done
    for child in "${children[@]}"; do wait "$child"; done
    [[ $(for n in 1 2 3 4 5; do cat "$root/$mode.race-create-$n.status"; done | sort | tr '\n' ' ') == '201 409 409 409 409 ' ]]

    # Concurrent edits to a second built-in in the same project must each commit serially.
    children=()
    for n in 1 2 3 4 5; do
        request "$mode" "serial-save-$n" PUT /factory-triage "$triage_body" &
        children+=("$!")
    done
    for child in "${children[@]}"; do wait "$child"; done
    for n in 1 2 3 4 5; do [[ $(<"$root/$mode.serial-save-$n.status") == 200 ]]; done

    # The transaction must not retain the override when revision advancement fails.
    snapshot > "$root/$mode.before-rollback"
    sql <<'SQL'
CREATE FUNCTION parity_reject_skill_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'intentional skill revision failure'; END $$;
CREATE TRIGGER parity_reject_skill_revision BEFORE UPDATE ON factory_skill_override_revisions
  FOR EACH ROW WHEN (NEW.org_id = 'local' AND NEW.factory_project_id = 'a1000000-0000-4000-8000-000000000001')
  EXECUTE FUNCTION parity_reject_skill_revision();
SQL
    request "$mode" failed-create POST '' "$rollback_body"
    [[ $(<"$root/$mode.failed-create.status") == 500 ]]
    sql -c 'DROP TRIGGER parity_reject_skill_revision ON factory_skill_override_revisions; DROP FUNCTION parity_reject_skill_revision()'
    snapshot > "$root/$mode.after-rollback"
    cmp "$root/$mode.before-rollback" "$root/$mode.after-rollback"

    # Malformed YAML diagnostics still need the original decoder; the native
    # path fails closed before even creating an override or bumping a revision.
    request "$mode" malformed-yaml POST '' "$malformed_yaml"
    if [[ $mode == original ]]; then
        [[ $(<"$root/$mode.malformed-yaml.status") == 400 ]]
        jq -e '(.error == "invalid_skill") and (.message | startswith("Invalid frontmatter:"))' \
            "$root/$mode.malformed-yaml.body" >/dev/null
    else
        [[ $(<"$root/$mode.malformed-yaml.status") == 501 ]]
        jq -e '. == {"error":"native_route_unavailable"}' "$root/$mode.malformed-yaml.body" >/dev/null
    fi
    snapshot > "$root/$mode.after-yaml"
    cmp "$root/$mode.before-rollback" "$root/$mode.after-yaml"

    snapshot > "$root/$mode.snapshot"
    # Auditing is best-effort after commit, not part of the skill transaction.
    sql <<'SQL'
CREATE FUNCTION parity_reject_skill_audit() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'intentional skill audit failure'; END $$;
CREATE TRIGGER parity_reject_skill_audit BEFORE INSERT ON audit_events
  FOR EACH ROW WHEN (NEW.action = 'factory.skill.created' AND
      NEW.targets::jsonb @> '[{"id":"parity-audit-unavailable","type":"skill"}]'::jsonb)
  EXECUTE FUNCTION parity_reject_skill_audit();
SQL
    request "$mode" failed-audit POST '' "$audit_failure_body"
    [[ $(<"$root/$mode.failed-audit.status") == 201 ]]
    stamp=$(sql -c "SELECT to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')
        FROM factory_skill_overrides WHERE org_id = 'local' AND factory_project_id = '$project'
        AND skill_name = 'parity-audit-unavailable'")
    [[ -n $stamp ]]
    jq -e --arg stamp "$stamp" '.skill.created.updatedAt == $stamp and .skill.created.updatedBy == "local"' \
        "$root/$mode.failed-audit.body" >/dev/null
    sql -c 'DROP TRIGGER parity_reject_skill_audit ON audit_events; DROP FUNCTION parity_reject_skill_audit()'
    snapshot > "$root/$mode.after-audit-error"
    stop
    # Normalize only server-generated response timestamps; compare returned projections too.
    for name in create save revert-created edit-original revert-original repeat-revert-original replace-orphan \
        race-create-1 race-create-2 race-create-3 race-create-4 race-create-5 \
        serial-save-1 serial-save-2 serial-save-3 serial-save-4 serial-save-5; do
        jq -S 'walk(if type == "object" then del(.created.updatedAt, .edited.updatedAt) else . end)' \
            "$root/$mode.$name.body" > "$root/$mode.$name.normalized"
    done
done

# Match each ordered response independent of request completion order for the race group.
for name in create save revert-created edit-original revert-original repeat-revert-original replace-orphan; do
    cmp "$root/original.$name.normalized" "$root/native.$name.normalized"
done
for mode in original native; do
    for group in race-create serial-save; do
        for n in 1 2 3 4 5; do cat "$root/$mode.$group-$n.normalized"; done | jq -sS 'sort_by(.skill.name // .error // "")' > "$root/$mode.$group.responses"
    done
done
cmp "$root/original.race-create.responses" "$root/native.race-create.responses"
cmp "$root/original.serial-save.responses" "$root/native.serial-save.responses"
cmp "$root/original.original-hash" "$root/native.original-hash"
cmp "$root/original.snapshot" "$root/native.snapshot"
cmp "$root/original.after-audit-error" "$root/native.after-audit-error"
jq -e '(.audit | length) == 12 and .revisions[0].revision == 12 and
    (.audit | map(.action) | group_by(.) | map({(.[0]): length}) | add |
        .["factory.skill.created"] == 3 and .["factory.skill.updated"] == 7 and
        .["factory.skill.reverted"] == 1 and .["factory.skill.deleted"] == 1)' "$root/native.snapshot" >/dev/null
jq -e '(.audit | length) == 12 and .revisions[0].revision == 13 and
    any(.overrides[]; .skill_name == "parity-audit-unavailable" and .kind == "created")' \
    "$root/native.after-audit-error" >/dev/null
jq -e '.overrides | all(.[]; .skill_name != "factory-plan")' "$root/native.snapshot" >/dev/null
jq -e '.overrides | any(.skill_name == "parity-orphan-replace" and .kind == "created" and .base_hash == "") and
       any(.skill_name == "factory-triage" and .kind == "edit") and
       any(.skill_name == "parity-race-create" and .kind == "created") and
       all(.[]; .skill_name != "parity-rollback")' "$root/native.snapshot" >/dev/null
printf 'Matched refusal HTTP replay and ordered create/save/revert/orphan/race/rollback PostgreSQL effects.\nArtifacts: %s\n' "$root"
