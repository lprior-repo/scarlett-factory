#!/usr/bin/env bash
# Run inside an isolated Factory lab; only the original lifecycle starts npm.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run with only loopback in an isolated network namespace.\n' >&2
        exit 2
    fi
done </proc/net/dev

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
output=$(realpath -e -- "$2")
recorder=$(realpath -e -- "$3")
candidate=$(realpath -e -- "$4")
recording=$(mktemp -d "$output/factory-sandbox-envs-replay.XXXXXX")
printf 'Sandbox environment replay: %s\n' "$recording"
export TZ=UTC

project=a1000000-0000-4000-8000-000000000006
name=PARITY_ENCRYPTED_ENV_CYCLE
pid=
port=43815
root="http://127.0.0.1:$port/web/factory/projects/$project/sandbox-envs"
request_body="$recording/response.json"
request_headers="$recording/response.headers"

sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() {
    if [[ -n $pid ]]; then
        kill -TERM -- "-$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        kill -KILL -- "-$pid" 2>/dev/null || true
        pid=
    fi
}
cleanup_lifecycle() {
    sql <<SQL
BEGIN;
DROP TRIGGER IF EXISTS parity_refuse_sandbox_revision ON factory_sandbox_env_revisions;
DROP FUNCTION IF EXISTS parity_refuse_sandbox_revision();
DELETE FROM audit_events WHERE org_id = 'local' AND factory_project_id = '$project'
  AND targets::jsonb @> '[{"id":"$name"}]';
DELETE FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = '$project' AND name = '$name';
DELETE FROM factory_sandbox_env_revisions WHERE org_id = 'local' AND project_id = '$project';
COMMIT;
SQL
}
trap stop EXIT
start() {
    local mode=$1 ready=0
    if [[ $mode == original ]]; then
        setsid env PORT="$port" HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >"$recording/$mode.log" 2>&1 &
    else
        setsid env PORT="$port" "$native" >"$recording/$mode.log" 2>&1 &
    fi
    pid=$!
    for ((attempt = 0; attempt < 150; attempt++)); do
        if curl -fs --max-time 1 "http://127.0.0.1:$port/health" >/dev/null; then ready=1; break; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .2
    done
    if ((ready == 0)); then cat "$recording/$mode.log" >&2; return 1; fi
}

native=$recording/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_COLD_SANDBOX_ENVS=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

# Warm the fresh schema before inserting fixtures. The primary key and the
# whole database belong to this test; another run never shares this instance.
start original
stop
sql -f "$source_dir/project-storage-fixtures.sql"
sql -f <(. "$source_dir/sql/sandbox-env-read-fixtures.sh"; sandbox_env_read_fixtures_sql)
cat "$source_dir/sandbox-env-read-inputs.jsonl" "$source_dir/sandbox-env-refusal-inputs.jsonl" > "$recording/inputs.jsonl"
"$recorder" app record "$recording" --name factory-sandbox-envs --http --no-traps \
    --inputs "$recording/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$recording"
report=$recording/replay.json
"$recorder" app replay "$recording" --build "$native" --json > "$report" || { cat "$report"; exit 1; }
jq -e '.total == 21 and .passed == .total and .fallback.names == []' "$report" || { cat "$report"; exit 1; }

http() {
    local expect=$1 method=$2 suffix=$3 got; shift 3
    got=$(curl -sS --max-time 5 -A scarlett-sandbox-parity \
        -H 'X-Forwarded-For: 127.0.0.1, 127.0.0.2' \
        -w '%{http_code}' -D "$request_headers" -o "$request_body" -X "$method" "$root$suffix" "$@")
    if [[ $got != "$expect" ]]; then
        printf '%s case %s: expected HTTP %s, got %s\n' "$method" "$suffix" "$expect" "$got" >&2
        return 1
    fi
    grep -Eiq '^cache-control: no-store[[:space:]]*$' "$request_headers"
}
metadata() {
    local mode=$1 applies=$2
    jq -ce --arg name "$name" --arg applies "$applies" '
        select(keys == ["env"] and (.env | keys) == ["appliesTo","name","updatedAt","updatedBy"])
        | select(.env.name == $name and .env.appliesTo == $applies and .env.updatedBy == "local"
            and (.env.updatedAt | test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\\.[0-9]{3}Z$")))
        | .env.updatedAt = "timestamp"' "$request_body" >> "$recording/$mode.outcomes"
}
revision() {
    local expectation=$1 pair previous=$revision_id previous_build=$build_id
    pair=$(sql -c "SELECT revision || '|' || build_revision FROM factory_sandbox_env_revisions WHERE org_id = 'local' AND project_id = '$project'")
    revision_id=${pair%%|*}; build_id=${pair#*|}
    local uuid='^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$'
    [[ $revision_id =~ $uuid ]]
    [[ -z $build_id || $build_id =~ $uuid ]]
    case $expectation in
        unchanged) [[ $revision_id == "$previous" && $build_id == "$previous_build" ]] ;;
        runtime) [[ $revision_id != "$previous" && $build_id == "$previous_build" ]] ;;
        build) [[ $revision_id != "$previous" && -n $build_id && $build_id != "$previous_build" ]] ;;
        *) return 2 ;;
    esac
}
stored() {
    sql -c "SELECT value FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = '$project' AND name = '$name'"
}
# Both the original and Rust writes must yield envelopes decryptable by the
# installed Factory implementation. Only this isolated assertion uses Node.
check_secret() {
    local expected=$1 envelope=$2
    [[ $envelope == mastra:factory-secret:v1:* && $envelope != *"$expected"* ]]
    printf '%s' "$envelope" | node --input-type=module -e '
        import { readFileSync } from "node:fs";
        import { pathToFileURL } from "node:url";
        import assert from "node:assert/strict";
        const sdk = await import(pathToFileURL(`${process.argv[1]}/node_modules/@mastra/factory/dist/secret-encryption.js`));
        const primary = { id: "v1", key: Buffer.from(process.env.FACTORY_CREDENTIAL_ENCRYPTION_KEY, "base64") };
        const result = await sdk.createFactorySecretEncryption({ primary }).decrypt(readFileSync(0, "utf8"));
        assert.deepEqual(result, { value: process.argv[2], needsReencryption: false });
    ' "$lab" "$expected"
}
patch_applies() {
    http 200 PATCH "/$name" -H 'Content-Type: application/json' -d "{\"appliesTo\":\"$1\",\"value\":\"not a replacement\"}"
}
unicode_boundary() {
    local request="$recording/unicode.json" previous invalid_name
    jq -cn '{value: ("🦀" * 32768), appliesTo:"runtime"}' > "$request"
    http 200 PUT "/$name" -H 'Content-Type: application/json' --data-binary "@$request"
    metadata "$mode" runtime
    revision runtime
    previous=$(stored)
    [[ $previous == mastra:factory-secret:v1:* ]]

    jq -cn '{value: ("🦀" * 32769), appliesTo:"runtime"}' > "$request"
    http 400 PUT "/$name" -H 'Content-Type: application/json' --data-binary "@$request"
    jq -e '. == {error:"invalid_sandbox_env", message:"Too big: expected string to have <=32768 characters"}' "$request_body" >/dev/null
    [[ $(stored) == "$previous" ]]
    revision unchanged
    rm -- "$request"

    printf -v invalid_name 'Z%.0s' {1..127}
    http 400 PUT "/${invalid_name}%F0%9F%A6%80" -H 'Content-Type: application/json' -d '{}'
    jq -e --arg name "${invalid_name}🦀" '. == {error:"invalid_name",
        message: ($name + ": Use letters, digits and underscores, not starting with a digit.")}' "$request_body" >/dev/null
}
exercise() {
    local mode=$1 revision_id= build_id= initial sealed second
    local secret='synthetic "quoted" value 🔒' replacement='another synthetic value'
    cleanup_lifecycle
    start "$mode"
    http 200 PUT "/$name" -H 'Content-Type: Application/JSON+vendor' \
        -d "$(jq -cn --arg secret "$secret" '{value:$secret,appliesTo:"runtime"}')"
    metadata "$mode" runtime
    revision runtime
    sealed=$(stored)
    check_secret "$secret" "$sealed"
    initial=$(sql -c "SELECT id::text || '|' || created_at::text FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = '$project' AND name = '$name'")
    http 200 PUT "/$name" -H 'Content-Type: application/json' \
        -d "$(jq -cn --arg secret "$secret" '{value:$secret,appliesTo:"runtime"}')"
    metadata "$mode" runtime
    revision runtime
    second=$(stored)
    [[ $sealed != "$second" ]]
    check_secret "$secret" "$second"
    [[ $initial == "$(sql -c "SELECT id::text || '|' || created_at::text FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = '$project' AND name = '$name'")" ]]
    http 200 PUT "/$name" -H 'Content-Type: application/json' \
        -d "$(jq -cn --arg secret "$replacement" '{value:$secret,appliesTo:"both"}')"
    metadata "$mode" both
    revision build
    sealed=$(stored)
    check_secret "$replacement" "$sealed"

    patch_applies build; metadata "$mode" build; revision runtime
    patch_applies build; metadata "$mode" build; revision unchanged
    patch_applies runtime; metadata "$mode" runtime; revision build
    patch_applies both; metadata "$mode" both; revision build
    [[ $sealed == "$(stored)" ]]
    http 200 GET ''
    jq -e --arg name "$name" '.writable == true and ([.envs[] | keys] == [["appliesTo","name","updatedAt","updatedBy"]]) and .envs[0].name == $name' "$request_body" >/dev/null
    http 204 DELETE "/$name" -H 'Content-Type: text/plain' -d 'no JSON needed'
    [[ ! -s $request_body && -z $(stored) ]]
    revision build
    http 200 GET ''
    jq -e '. == {envs:[],writable:true}' "$request_body" >/dev/null

    sql -c "SELECT jsonb_build_object('action', action, 'org', org_id, 'actor', actor_id, 'actorType', actor_type,
        'targets', targets, 'metadata', metadata, 'context', context) FROM audit_events
        WHERE org_id = 'local' AND factory_project_id = '$project' AND targets::jsonb @> '[{\"id\":\"$name\"}]'
        ORDER BY occurred_at ASC, id ASC" > "$recording/$mode.audit.jsonl"
    jq -se --arg name "$name" 'length == 8 and all(.[ ]; .org == "local" and .actor == "local"
        and .actorType == "human" and .targets == [{id:$name,name:$name,type:"sandbox_env"}]
        and .metadata.__actorProfile == {name:"Local user"}
        and .context == {location:"127.0.0.1",userAgent:"scarlett-sandbox-parity"})
        and [.[].action] == (["set","set","set","updated","updated","updated","updated","deleted"] | map("factory.sandbox_env." + .))
        and [.[].metadata.appliesTo] == ["runtime","runtime","both","build","build","runtime","both",null]' "$recording/$mode.audit.jsonl" >/dev/null
    unicode_boundary
    stop
}
trap 'stop; cleanup_lifecycle' EXIT
exercise original
exercise native
cmp "$recording/original.outcomes" "$recording/native.outcomes"
cmp "$recording/original.audit.jsonl" "$recording/native.audit.jsonl"

# A failure publishing the revision must roll back the native variable write,
# and no audit success event may exist for the rolled-back request.
cleanup_lifecycle
sql <<'SQL'
CREATE FUNCTION parity_refuse_sandbox_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'synthetic revision write failure';
END $$;
CREATE TRIGGER parity_refuse_sandbox_revision BEFORE INSERT OR UPDATE ON factory_sandbox_env_revisions
FOR EACH ROW EXECUTE FUNCTION parity_refuse_sandbox_revision();
SQL
start native
http 500 PUT "/$name" -H 'Content-Type: application/json' \
    -d '{"value":"synthetic rollback fixture","appliesTo":"build"}'
[[ -z $(stored) ]]
[[ $(sql -c "SELECT count(*) FROM audit_events WHERE factory_project_id = '$project' AND targets::jsonb @> '[{\"id\":\"$name\"}]'") == 0 ]]
stop
cleanup_lifecycle

# Keyless startup: the shipped entry reads FACTORY_CREDENTIAL_ENCRYPTION_KEY with
# requiredEnv while loading (src/mastra/index.ts:137), so the original never serves
# the Factory handler without a key. Native must refuse startup the same way.
no_key_log=$recording/no-key.log
no_key_status=0
env -u FACTORY_CREDENTIAL_ENCRYPTION_KEY PORT="$port" timeout 30 "$native" >"$no_key_log" 2>&1 || no_key_status=$?
[[ $no_key_status == 1 ]] || { cat "$no_key_log" >&2; printf 'keyless native exited %s, expected 1\n' "$no_key_status" >&2; exit 1; }
grep -Fqx 'Error: FACTORY_CREDENTIAL_ENCRYPTION_KEY is required. See .env.example.' "$no_key_log" \
    || { cat "$no_key_log" >&2; printf 'keyless native did not refuse like the original\n' >&2; exit 1; }
! curl -fs --max-time 1 "http://127.0.0.1:$port/health" >/dev/null
printf '21 original/native HTTP cases matched; encrypted CRUD, Unicode limits, revisions, audit, rollback, and keyless startup refusal passed.\n'
