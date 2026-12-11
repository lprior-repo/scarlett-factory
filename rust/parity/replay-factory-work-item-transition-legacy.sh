#!/usr/bin/env bash
# Legacy transitions under MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run: an unsplit work_items row moves in place.
# The shipped original and the native binary run the same requests against identical fixtures; their
# normalized responses, final rows, and audit rows must match. Ineligible and lock-contended cards are
# outside this replay: both fall back to the shipped engine, which native-only mode cannot serve.
set -euo pipefail
if (($# != 2)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${PGPORT:-54339}/scarlett_rust_parity ]]; then
  printf 'Usage in disposable lab: %s <shipped-factory-app> <native-dev-binary>\n' "$0" >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Refusing non-loopback network.\n' >&2; exit 2; }
done </proc/net/dev
app=$(realpath -e -- "$1") candidate=$(realpath -e -- "$2")
root=$(mktemp -d "${TMPDIR:-/tmp}/work-item-legacy-transition.XXXXXX")
chmod 700 "$root"
mkdir "$root/home"
project=a1000000-0000-4000-8000-0000000000b1
card=d6000000-0000-4000-8000-000000000001
base=http://127.0.0.1:4127
pid= mode=
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() {
  if [[ -n $pid ]]; then kill -TERM -- "-$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; pid=; fi
}
cleanup() { stop; echo "KEEP root=$root" >&2; }
trap cleanup EXIT
vars=(DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1
  MASTRA_FACTORY_WORK_ITEM_SPLIT=dry-run FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=legacy-transition-parity-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false)

start() {
  if [[ $mode == original ]]; then
    setsid env -i PATH="$PATH" HOME="$root/home" PGHOST=127.0.0.1 PGPORT="${PGPORT:-54339}" PGUSER=factory \
      "${vars[@]}" npm --prefix "$app" run dev >"$root/$mode.log" 2>&1 &
  else
    setsid env -i PATH=/nonexistent HOME="$root/home" "${vars[@]}" SCARLETT_PARITY_NATIVE_ONLY=yes \
      "$candidate" >"$root/$mode.log" 2>&1 &
  fi
  pid=$!
  for ((i=0; i<1200; i++)); do
    if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
    kill -0 "$pid" 2>/dev/null || break
    sleep .1
  done
  cat "$root/$mode.log" >&2
  printf '%s server did not become ready.\n' "$mode" >&2
  return 1
}

reset() {
  sql <<SQL
DELETE FROM factory_deferred_decisions WHERE factory_project_id='$project';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE factory_project_id='$project');
DELETE FROM factory_rule_ingress WHERE factory_project_id='$project';
DELETE FROM audit_events WHERE factory_project_id='$project';
DELETE FROM work_items WHERE factory_project_id='$project';
DELETE FROM factory_work_items WHERE factory_project_id='$project';
DELETE FROM factory_board_items WHERE factory_project_id='$project';
DELETE FROM factory_board_phases WHERE factory_project_id='$project';
DELETE FROM factory_boards WHERE factory_project_id='$project';
DELETE FROM factory_projects WHERE id='$project';
INSERT INTO factory_projects (id,org_id,created_by,name,description,model_scope,default_thinking_level,auto_run_enabled,created_at,updated_at)
VALUES ('$project','local','local','Legacy transition parity','isolated fixture','hybrid','low',false,now(),now());
INSERT INTO factory_boards (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES (gen_random_uuid(),'local','$project','triage-lab','Triage Lab',0,1,'local',now(),'local',now());
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,next_phases,auto_start)
VALUES (gen_random_uuid(),'local','$project','triage-lab','queued',0,'Queued','resting','["held"]',false),
       (gen_random_uuid(),'local','$project','triage-lab','held',1,'Held','resting',NULL,false);
INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES (
  '$card', 'local', '$project', 'triage-lab', NULL, NULL, NULL,
  'Legacy transition fixture', NULL, '["queued"]',
  '[{"stage":"queued","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',
  '{}', '{}', NULL, 5, 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z'
);
SQL
}

# req REQUEST_ID OVERRIDES: a valid move from queued at revision 5 unless OVERRIDES says otherwise.
req() {
  jq -cn --arg id "$1" --argjson o "$2" '
    {board:"triage-lab",stage:"held",expectedRevision:5,requestId:("\uFEFF"+$id+" "),cause:"legacy"} + $o'
}
post() { # NAME EXPECTED_STATUS(or *) BODY [CARD]
  local name=$1 expected=$2 input=$3 target=${4:-$card} seen
  seen=$(curl -sS --max-time 8 -H 'Content-Type: application/json' --data-binary "$input" \
    -o "$root/$mode.$name.raw" -w '%{http_code}' "$base/web/factory/projects/$project/work-items/$target/transition")
  jq -cn --argjson status "$seen" --rawfile body "$root/$mode.$name.raw" \
    '{status:$status, body:($body | fromjson? // $body)}' >"$root/$mode.$name.json"
  if [[ $expected != '*' && $seen != "$expected" ]]; then
    printf '%s %s: expected %s, received %s\n' "$mode" "$name" "$expected" "$seen" >&2
    cat "$root/$mode.$name.raw" >&2
    return 1
  fi
}
requests=(move move-replay stale disallowed disallowed-replay ghost-stage absent-card invalid-json invalid-board invalid-revision)
sequence() {
  post move 200 "$(req c6000000-0000-4000-8000-000000000001 '{"cause":"legacy-move"}')"
  post move-replay 200 "$(req c6000000-0000-4000-8000-000000000001 '{"cause":"legacy-move"}')"
  post stale '*' "$(req c6000000-0000-4000-8000-000000000002 '{"stage":"queued","cause":"stale"}')"
  post disallowed '*' "$(req c6000000-0000-4000-8000-000000000003 '{"stage":"queued","expectedRevision":6,"cause":"disallowed"}')"
  post disallowed-replay '*' "$(req c6000000-0000-4000-8000-000000000003 '{"stage":"queued","expectedRevision":6,"cause":"disallowed"}')"
  post ghost-stage '*' "$(req c6000000-0000-4000-8000-000000000004 '{"stage":"nonexistent","expectedRevision":6,"cause":"ghost"}')"
  post absent-card '*' "$(req c6000000-0000-4000-8000-000000000005 '{"expectedRevision":6,"cause":"absent"}')" \
    d6000000-0000-4000-8000-0000000000ff
  post invalid-json '*' '{'
  post invalid-board '*' "$(req c6000000-0000-4000-8000-000000000006 '{"board":" triage-lab","expectedRevision":6}')"
  post invalid-revision '*' "$(req c6000000-0000-4000-8000-000000000007 '{"expectedRevision":"6"}')"
}
snapshot() {
  sql -c "SELECT jsonb_build_object(
    'legacy', (SELECT to_jsonb(w) FROM work_items w WHERE id='$card'),
    'splitCards', (SELECT count(*) FROM factory_work_items WHERE factory_project_id='$project'),
    'splitBoardItems', (SELECT count(*) FROM factory_board_items WHERE factory_project_id='$project'),
    'audit', (SELECT coalesce(jsonb_agg(jsonb_build_object('action', action, 'targets', targets, 'metadata', metadata)
      ORDER BY action, targets::text), '[]') FROM audit_events WHERE factory_project_id='$project'))" \
    >"$root/$mode.snapshot.json"
}
norm() {
  jq -S 'walk(if type == "string" then
      gsub("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"; "<uuid>")
      | gsub("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+(Z|[+-][0-9]{2}:?[0-9]{2})"; "<ts>")
    else . end)' "$1"
}

# The shipped server creates the schema on first boot; stop it before the fixture reset.
mode=original
start
stop
for mode in original native; do
  reset
  start
  sequence
  stop
  snapshot
  sql -c "SELECT (SELECT revision=7 AND stages::jsonb='[\"queued\"]'::jsonb FROM work_items WHERE id='$card')
    AND (SELECT count(*)=0 FROM factory_work_items WHERE factory_project_id='$project')
    AND (SELECT count(*)=0 FROM factory_board_items WHERE factory_project_id='$project')" | grep -qx t
done
jq -e '.body.result.transitionId != null' "$root/native.move.json" >/dev/null
[[ $(jq -r .body.result.transitionId "$root/native.move.json") == "$(jq -r .body.result.transitionId "$root/native.move-replay.json")" ]]
for name in "${requests[@]}"; do
  cmp <(norm "$root/original.$name.json") <(norm "$root/native.$name.json") || { echo "DIFF $name" >&2; diff <(norm "$root/original.$name.json") <(norm "$root/native.$name.json") >&2; }
done
cmp <(norm "$root/original.snapshot.json") <(norm "$root/native.snapshot.json")
printf 'Legacy dry-run transitions matched the shipped original: %d requests, final rows and audit.\n' "${#requests[@]}"
