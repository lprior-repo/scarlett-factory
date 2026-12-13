#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if (($# != 3)) || [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Usage: %s LAB RUST_ANYTHING CANDIDATE (in the disposable lab)\n' "$0" >&2; exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || { printf 'Refusing non-loopback network.\n' >&2; exit 2; }
done </proc/net/dev
lab=$(realpath -e -- "$1") recorder=$(realpath -e -- "$2") candidate=$(realpath -e -- "$3")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { printf 'Refusing lab runtime env file.\n' >&2; exit 2; }
done
cd "$lab"
root=$(mktemp -d "${TMPDIR:-/tmp}/resting-transition-replay.XXXXXX")
printf 'Resting transition replay: %s\n' "$root"
mkdir "$root/home" "$root/recording"
export HOME="$root/home" MASTRA_TELEMETRY_DISABLED=1 TZ=UTC
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=resting-transition-parity-only
unset GH_TOKEN GITHUB_TOKEN GITLAB_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
project=a1000000-0000-4000-8000-000000000091
ids=72000000-0000-4000-8000-00000000009
requests=87000000-0000-4000-8000-00000000009
path=/web/factory/projects/$project
port=43896 record_port=43898 base=http://127.0.0.1:43896
pid= watcher= blocker=
sql() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
stop() {
    if [[ -n $watcher ]]; then kill "$watcher" 2>/dev/null || true; wait "$watcher" 2>/dev/null || true; watcher=; fi
    if [[ -n $blocker ]]; then kill "$blocker" 2>/dev/null || true; wait "$blocker" 2>/dev/null || true; blocker=; fi
    if [[ -n $pid ]]; then kill -TERM -- "-$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; pid=; fi
}
trap stop EXIT
native=$root/run-without-node
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"

sql <<SQL
CREATE TABLE work_items (
    id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
    board text, external_source json, source_key text, claim_key text,
    parent_work_item_id text, title text NOT NULL, description text,
    stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL,
    metadata json, triage_type text, autonomy_armed_at timestamptz,
    plans_preapproved_at timestamptz, accepted_at timestamptz,
    comment_count integer NOT NULL DEFAULT 0, feed_activity_at timestamptz,
    revision integer NOT NULL DEFAULT 1, created_by text NOT NULL,
    created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
);
CREATE UNIQUE INDEX work_items_project_source_key_unique
    ON work_items (factory_project_id, source_key);
CREATE UNIQUE INDEX work_items_org_claim_key_unique
    ON work_items (org_id, claim_key);
INSERT INTO factory_projects (id,org_id,created_by,name,description,model_scope,default_thinking_level,auto_run_enabled,created_at,updated_at)
VALUES ('$project','local','local','Move parity','isolated fixture','hybrid','low',false,now(),now());
INSERT INTO factory_boards (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES (gen_random_uuid(),'local','$project','triage-lab','Triage Lab',0,1,'local',now(),'local',now());
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,next_phases,auto_start)
VALUES (gen_random_uuid(),'local','$project','triage-lab','queued',0,'Queued','resting','["held","finish"]',false),
       (gen_random_uuid(),'local','$project','triage-lab','held',1,'Held','resting',NULL,false),
       (gen_random_uuid(),'local','$project','triage-lab','finish',2,'Finish','terminal',NULL,false);
INSERT INTO factory_boards (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES (gen_random_uuid(),'local','$project','work','Work',1,1,'local',now(),'local',now());
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,next_phases,auto_start)
VALUES (gen_random_uuid(),'local','$project','work','intake',0,'Intake','resting','["done"]',false),
       (gen_random_uuid(),'local','$project','work','done',1,'Done','terminal',NULL,false),
       (gen_random_uuid(),'local','$project','work','canceled',2,'Canceled','terminal',NULL,false);
SQL
cards() {
    sql <<SQL
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
SELECT ('71000000-0000-4000-8000-00000000009'||n)::uuid, 'local', '$project', 'Fixture '||n, 3, '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z' FROM generate_series(1,5) AS n;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
    sessions, metadata, revision, autonomy_armed_at, created_by, created_at, updated_at, changed_at)
SELECT ('$ids'||n)::uuid, 'local', '$project', '71000000-0000-4000-8000-00000000009'||n,
    'triage-lab', '["queued"]', '[{"stage":"queued","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',
    '{}', CASE WHEN n=2 THEN '{"label":"preserve"}'::jsonb ELSE NULL END,
    5, '2026-01-02T00:00:00Z', 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z' FROM generate_series(1,5) AS n;
SQL
}
legacy_card() {
    sql <<SQL
INSERT INTO work_items (
    id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
    title, description, stages, stage_history, sessions, metadata, triage_type,
    revision, created_by, created_at, updated_at
) VALUES (
    '${ids}6', 'local', '$project', 'triage-lab', NULL, NULL, NULL,
    'Legacy transition fixture', NULL, '["queued"]',
    '[{"stage":"queued","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',
    '{}', '{}', NULL, 5, 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z'
);
SQL
}
cards
jq -cn --arg p "$path" --arg card "${ids}1" --arg id "${requests}1" '
  def post($n;$path;$text): {name:$n,method:"POST",path:$path,body:$text,headers:{"Content-Type":"application/json"}};
  ($p+"/work-items/"+$card+"/transition") as $url |
  {board:"triage-lab",stage:"held",expectedRevision:5,requestId:$id,cause:"file"} as $valid |
  post("invalid-project";"/web/factory/projects/invalid/work-items/invalid/transition";"{"),
  post("missing-project";"/web/factory/projects/a1000000-0000-4000-8000-ffffffffffff/work-items/invalid/transition";"{"),
  post("invalid-card";($p+"/work-items/invalid/transition");"{"), post("invalid-json";$url;"{"),
  post("invalid-id";$url;($valid+{requestId:"wrong"}|tojson)),
  post("invalid-board";$url;($valid+{board:" triage-lab"}|tojson)),
  post("invalid-stage";$url;($valid+{stage:("a"*129)}|tojson)),
  post("invalid-revision";$url;($valid+{expectedRevision:"5"}|tojson)),
  post("unsafe-revision";$url;($valid+{expectedRevision:9007199254740992}|tojson)),
  post("long-unicode-cause";$url;($valid+{cause:("😀"*257)}|tojson))
' >"$root/refusals.jsonl"
PORT="$record_port" "$recorder" app record "$root/recording" --name resting-move-refusals --http --no-traps \
    --inputs "$root/refusals.jsonl" --ready 'GET /health' --ready-timeout 30 -- env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$root/recording" --build "$native" --json >"$root/tool-replay.json" || { cat "$root/tool-replay.json"; exit 1; }
jq -e '.total==10 and .passed==.total and .fallback.names==[]' "$root/tool-replay.json"

start() {
    local mode=$1; shift
    setsid env PORT="$port" RUST_ANYTHING_FALLBACK_JOURNAL="$root/$mode.journal" "$@" >"$root/$mode.log" 2>&1 &
    pid=$!
    for ((i=0; i<300; i++)); do
        if curl -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .1
    done
    cat "$root/$mode.log" >&2; return 1
}
post() {
    local name=$1 card=$2 status=$3 input=$4 seen
    seen=$(curl -sS --max-time 8 -H 'Content-Type: application/json' -H 'User-Agent: move-parity' \
        -H 'X-Forwarded-For: 192.0.2.80, 192.0.2.81' --data-binary "$input" \
        -o "$root/$mode.$name.json" -w '%{http_code}' "$base$path/work-items/$ids$card/transition")
    if [[ $seen != "$status" && ! ($status == race && ($seen == 200 || $seen == 409)) ]]; then
        printf '%s %s: expected %s, received %s\n' "$mode" "$name" "$status" "$seen" >&2
        cat "$root/$mode.$name.json" >&2
        return 1
    fi
}
body() {
    jq -cn --arg board "${6:-triage-lab}" --arg stage "$1" --argjson rev "$2" --arg id "$requests$3" \
        --arg cause "$4" --argjson reenter "${5:-null}" '
        {board:$board,stage:$stage,expectedRevision:$rev,requestId:("\uFEFF"+$id+" "),cause:$cause,reenter:$reenter,unknown:1}'
}
race_same_key() {
    local input=$1 first second blocked backend label status
    coproc CARD_GATE { exec psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1; }
    local gate=$CARD_GATE_PID
    printf "BEGIN; SELECT pg_backend_pid() FROM factory_board_items WHERE id='%s4' FOR UPDATE;\n" "$ids" >&"${CARD_GATE[1]}"
    read -r -t 5 backend <&"${CARD_GATE[0]}"
    [[ $backend =~ ^[0-9]+$ ]]
    post concurrent1 4 race "$input" & first=$!
    post concurrent2 4 race "$input" & second=$!
    for ((i=0; i<100; i++)); do
        blocked=$(sql -c "WITH RECURSIVE waiting(pid) AS (
            VALUES ($backend) UNION SELECT a.pid FROM pg_stat_activity a
            JOIN waiting w ON w.pid=ANY(pg_blocking_pids(a.pid))
            WHERE a.datname=current_database() AND a.wait_event_type='Lock'
        ) SELECT count(*) - 1 FROM waiting")
        [[ $blocked == 2 ]] && break
        sleep .025
    done
    printf 'ROLLBACK;\n\\q\n' >&"${CARD_GATE[1]}"
    wait "$gate"
    [[ $blocked == 2 ]] || { printf '%s: both concurrent callers did not reach the card lock\n' "$mode" >&2; return 1; }
    wait "$first"; wait "$second"
    jq -es 'map(.result.status)|sort==["accepted","rejected"]' "$root/$mode.concurrent"[12].json >/dev/null
    for label in concurrent1 concurrent2; do
        status=$(jq -er .result.status "$root/$mode.$label.json")
        cp "$root/$mode.$label.json" "$root/$mode.race-$status.json"
    done
    post concurrent-replay 4 200 "$input"
    diff -q <(jq -cS . "$root/$mode.race-accepted.json") <(jq -cS . "$root/$mode.concurrent-replay.json")
}
race_card_gone() {
    local input=$1 backend blocked
    sql -c "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at) VALUES ('71000000-0000-4000-8000-000000000099','local','$project','Fixture 9',3,'2026-01-02T00:00:00Z','2026-01-02T00:00:00Z');
        INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, metadata, revision, autonomy_armed_at, created_by, created_at, updated_at, changed_at) VALUES ('${ids}9','local','$project','71000000-0000-4000-8000-000000000099','triage-lab','[\"queued\"]','[{\"stage\":\"queued\",\"enteredAt\":\"2026-01-02T00:00:00.000Z\",\"by\":\"fixture\"}]','{}',NULL,5,NULL,'local','2026-01-02T00:00:00Z','2026-01-02T00:00:00Z','2026-01-02T00:00:00Z');"
    coproc CARD_GATE { exec psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1; }
    local gate=$CARD_GATE_PID
    printf "BEGIN; SELECT pg_backend_pid(); DELETE FROM factory_board_items WHERE id='%s9';\n" "$ids" >&"${CARD_GATE[1]}"
    read -r -t 5 backend <&"${CARD_GATE[0]}"
    [[ $backend =~ ^[0-9]+$ ]]
    local audit_before
    audit_before=$(sql -c "SELECT count(*) FROM audit_events WHERE factory_project_id='$project'")
    post card-gone 9 422 "$input" & local poster=$!
    for ((i=0; i<100; i++)); do
        blocked=$(sql -c "WITH RECURSIVE waiting(pid) AS (
            VALUES ($backend) UNION SELECT a.pid FROM pg_stat_activity a
            JOIN waiting w ON w.pid=ANY(pg_blocking_pids(a.pid))
            WHERE a.datname=current_database() AND a.wait_event_type='Lock'
        ) SELECT count(*) - 1 FROM waiting")
        [[ $blocked == 1 ]] && break
        sleep .025
    done
    printf 'COMMIT;\n\\q\n' >&"${CARD_GATE[1]}"
    wait "$gate"
    [[ $blocked == 1 ]] || { printf '%s: the concurrent caller did not reach the deleted card lock\n' "$mode" >&2; return 1; }
    wait "$poster"
    local audit_after
    audit_after=$(sql -c "SELECT count(*) FROM audit_events WHERE factory_project_id='$project'")
    printf '%s\n' "$((audit_after - audit_before))" >"$root/$mode.card-gone-audit-delta"
    [[ $(cat "$root/$mode.card-gone-audit-delta") == 1 ]]
    sql -c "SELECT coalesce(jsonb_agg(jsonb_build_object('action',action,'targets',targets,'metadata',metadata-'transitionId') ORDER BY action),'[]') FROM audit_events WHERE factory_project_id='$project' AND metadata->>'cause'='card-gone'" >"$root/$mode.card-gone-audit.json"
    jq -e '.result.code=="invalid_transition" and .result.reason=="Work item not found."' "$root/$mode.card-gone.json" >/dev/null
}
version() { sql -c "SELECT version FROM factory_board_versions WHERE org_id='local' AND factory_project_id='$project'"; }
snapshot() {
    sql <<SQL
WITH i AS (SELECT * FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id='$project'),
e AS (SELECT e.*, i.identity, i.result, e.created_at=i.created_at AS same_time
      FROM factory_rule_evaluations e JOIN i ON e.ingress_id=i.id::text),
d AS (SELECT d.*, e.identity, d.created_at=e.created_at AND d.available_at=e.created_at AS same_time,
             d.idempotency_key='factory-stage:'||(e.result->>'transitionId') AND d.decision=e.result->'decisions'->0 AS matches_receipt
      FROM factory_deferred_decisions d JOIN e ON d.evaluation_id=e.id::text),
c AS (SELECT b.*, updated_at > '2026-01-02T00:00:00Z'::timestamptz AS advanced_updated,
       changed_at > '2026-01-02T00:00:00Z'::timestamptz AS advanced_changed,
       CASE WHEN jsonb_array_length(stage_history)>1 THEN ((stage_history->1->>'enteredAt')::timestamptz=updated_at)
          AND (stage_history->0->>'exitedAt')::timestamptz=updated_at ELSE true END AS history_pinned
      FROM factory_board_items b WHERE factory_project_id='$project')
SELECT jsonb_build_object(
  'cards',(SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM c),
  'work',(SELECT jsonb_agg(to_jsonb(w) ORDER BY w.id) FROM factory_work_items w WHERE factory_project_id='$project'),
  'receipts',(SELECT jsonb_agg(to_jsonb(i) ORDER BY i.identity) FROM i),
  'evaluations',(SELECT jsonb_agg(to_jsonb(e) - 'result' ORDER BY e.identity) FROM e),
  'decisions',(SELECT jsonb_agg(to_jsonb(d) ORDER BY d.identity) FROM d),
  'audit',(SELECT jsonb_agg(to_jsonb(a) ORDER BY a.metadata->>'cause', a.action) FROM audit_events a WHERE factory_project_id='$project'),
  'legacy',(SELECT jsonb_agg(to_jsonb(w) ORDER BY w.id) FROM work_items w WHERE w.id='${ids}6'));
SQL
}
normalize() {
    jq -cS '
        .cards |= map(del(.updated_at,.changed_at,.work_item_id) | .stage_history |= map(del(.enteredAt,.exitedAt))) |
        .work |= (map(del(.id)) | sort_by(.title)) |
        .receipts |= map(del(.id,.created_at,.result.transitionId) | .result.decisions |= map(del(.idempotencyKey))) |
        .evaluations |= map(del(.id,.ingress_id,.created_at)) |
        .decisions |= map(del(.id,.evaluation_id,.idempotency_key,.created_at,.updated_at,.available_at,.completed_at,.decision.idempotencyKey)) |
        .audit |= map(del(.id,.occurred_at,.metadata.transitionId))' "$1"
}
assert_snapshot() {
    jq -e '
      (.cards|length)==5 and (.receipts|length)==4 and (.audit|length)==6 and
      (.evaluations|length)==4 and all(.evaluations[];.same_time) and
      (.decisions|length)==2 and all(.decisions[]; .status=="succeeded" and .attempts==1 and .completed_at!=null and .matches_receipt and .same_time and .lease_owner==null and .lease_expires_at==null) and
      all(.cards[];.history_pinned) and
      (.cards[0]|.stages==["held"] and .revision==6 and .autonomy_armed_at==null) and
      (.cards[1]|.stages==["queued"] and .revision==5 and .autonomy_armed_at==null and (.advanced_updated|not) and .advanced_changed) and
      ([.audit[] | select(.metadata.cause=="concurrent") | .metadata.from]==["queued","queued"]) and
      all(.audit[]; .actor_id=="local" and .actor_type=="human" and .context=={userAgent:"move-parity",location:"192.0.2.80"})
    ' "$1" >/dev/null
    while IFS=$'\t' read -r id identity; do
        local hash
        hash=$(printf '%s' "$identity" | sha256sum)
        [[ $id == "${hash:0:8}-${hash:8:4}-8${hash:13:3}-a${hash:17:3}-${hash:20:12}" ]]
    done < <(jq -r '.audit[]|[.id,([.org_id,.factory_project_id,.action,.metadata.transitionId]|tojson)]|@tsv' "$1")
}
wait_decisions_settled() {
    for ((i=0; i<200; i++)); do
        [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions WHERE factory_project_id='$project' AND status IN ('pending','leased','retry')") == 0 ]] && return 0
        sleep .05
    done
    printf 'deferred decisions did not settle before legacy snapshot\n' >&2
    return 1
}

assert_legacy_snapshot() {
    jq -e --arg id "${ids}6" '
      (.cards|length)==6 and (.receipts|length)==5 and
      ([.cards[] | select(.id==$id and .stages==["held"] and .revision==6)]|length)==1 and
      (.legacy|length)==1
    ' "$1" >/dev/null
}

terminal_transition() {
    sql <<SQL
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
VALUES ('71000000-0000-4000-8000-000000000097', 'local', '$project', 'Terminal move fixture', 5, '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
    sessions, revision, created_by, created_at, updated_at, changed_at)
VALUES ('${ids}7', 'local', '$project', '71000000-0000-4000-8000-000000000097', 'work', '["intake"]',
    '[{"stage":"intake","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',
    '{}', 5, 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z');
SQL
    post terminal-stale 7 409 "$(body done 900 7 terminal-stale null work)"
    [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions WHERE work_item_id='${ids}7'") == 0 ]]
    local request
    request=$(body done 5 8 terminal-accepted null work)
    post terminal-accepted 7 200 "$request"
    post terminal-replay 7 200 "$request"
    diff -u <(jq -cS . "$root/$mode.terminal-accepted.json") <(jq -cS . "$root/$mode.terminal-replay.json")
    jq -e '.result.status == "accepted" and .result.stage == "done" and .result.revision == 6 and [.result.decisions[].type] == ["sendMessage"]' \
        "$root/$mode.terminal-accepted.json" >/dev/null
    [[ $(sql -c "SELECT stages::jsonb::text || ':' || revision::text FROM factory_board_items WHERE id='${ids}7'") == '["done"]:6' ]]
    [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions WHERE work_item_id='${ids}7'") == 1 ]]
    [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions d JOIN factory_rule_evaluations e ON d.evaluation_id=e.id::text
        JOIN factory_rule_ingress i ON e.ingress_id=i.id::text WHERE i.identity='human:local:${requests}8'
        AND d.work_item_id='${ids}7' AND d.decision=i.result->'decisions'->0 AND d.idempotency_key=(i.result->'decisions'->0->>'idempotencyKey')") == 1 ]]
}

for mode in original native; do
    if [[ $mode == original ]]; then
        start "$mode" env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
    else
        sql -c "DELETE FROM audit_events WHERE factory_project_id='$project';
            DELETE FROM factory_deferred_decisions WHERE factory_project_id='$project';
            DELETE FROM factory_rule_evaluations WHERE ingress_id IN (SELECT id::text FROM factory_rule_ingress WHERE factory_project_id='$project');
            DELETE FROM factory_rule_ingress WHERE factory_project_id='$project';
            DELETE FROM work_items WHERE id='${ids}6';
            DELETE FROM factory_work_item_split_state;
            DELETE FROM factory_board_items WHERE factory_project_id='$project'; DELETE FROM factory_work_items WHERE factory_project_id='$project';"
        cards
        start "$mode" "$native"
    fi
    before=$(version)
    curl -NsS --max-time 8 "$base$path/feed-events" >"$root/$mode.sse" 2>"$root/$mode.sse.log" & watcher=$!
    for ((i=0; i<80; i++)); do [[ -s "$root/$mode.sse" ]] && break; sleep .05; done
    [[ -s $root/$mode.sse ]]
    post move 1 200 "$(body held 5 1 '  file the work  ')"
    after=$(version); [[ -n $after && $after != "$before" ]]
    post replay 2 200 "$(body nonexistent 99 1 'do not replay the body' true other-board)"
    [[ $(version) == "$after" ]]
    post stale 1 409 "$(body queued 9007199254740991 2 'stale')"
    [[ $(version) == "$after" ]]
    post disarm 2 200 "$(body queued 5 3 'reenter' true)"
    [[ $(version) != "$after" ]]
    post silent 3 200 "$(body held 5 4 'run_start' '"truthy"')"
    race_same_key "$(body held 5 5 'concurrent')"
    diff -q <(jq -cS . "$root/$mode.move.json") <(jq -cS . "$root/$mode.replay.json")
    for ((i=0; i<100; i++)); do
        [[ $(sql -c "SELECT count(*) FROM factory_deferred_decisions WHERE factory_project_id='$project' AND status='succeeded'") == 2 ]] && break
        sleep .05
    done
    grep -q '^event: feed' "$root/$mode.sse"
    snapshot >"$root/$mode.snapshot.json"
    assert_snapshot "$root/$mode.snapshot.json"
    sql <<SQL
CREATE FUNCTION parity_abort_resting_move() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN RAISE EXCEPTION 'late transition ledger fault'; END \$\$;
CREATE TRIGGER parity_abort_resting_move BEFORE INSERT ON factory_deferred_decisions FOR EACH ROW
    WHEN (NEW.work_item_id='${ids}5') EXECUTE FUNCTION parity_abort_resting_move();
SQL
    post rollback 5 500 "$(body held 5 6 'roll everything back')"
    snapshot >"$root/$mode.after-fault.json"
    cmp "$root/$mode.snapshot.json" "$root/$mode.after-fault.json"
    sql -c 'DROP TRIGGER parity_abort_resting_move ON factory_deferred_decisions; DROP FUNCTION parity_abort_resting_move()'
    stop
    legacy_card
    if [[ $mode == original ]]; then
        start "$mode" env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
    else
        start "$mode" "$native"
    fi
    legacy_move="$(body held 5 6 'legacy-move')"
    post legacy-move 6 200 "$legacy_move"
    post legacy-replay 6 200 "$legacy_move"
    wait_decisions_settled
    snapshot >"$root/$mode.legacy-snapshot.json"
    assert_legacy_snapshot "$root/$mode.legacy-snapshot.json"
    terminal_transition
    custom_finish=$(body finish 5 d 'custom-terminal')
    post custom-terminal 2 200 "$custom_finish"
    post custom-terminal-replay 2 200 "$custom_finish"
    diff -u <(jq -cS . "$root/$mode.custom-terminal.json") <(jq -cS . "$root/$mode.custom-terminal-replay.json")
    [[ $(sql -c "SELECT stages::jsonb::text || ':' || revision::text FROM factory_board_items WHERE id='${ids}2'") == '["finish"]:6' ]]
    sql -c "UPDATE factory_board_items SET stages='[\"ghost\"]' WHERE factory_project_id='$project' AND id='${ids}5'"
    post ghost-stage 5 422 "$(body held 5 b 'ghost-stage')"
    absent_body="$(body held 9 0 'absent-card')"
    absent_before=$(sql -c "SELECT (SELECT count(*) FROM factory_rule_ingress WHERE factory_project_id='$project'), (SELECT count(*) FROM factory_rule_evaluations e JOIN factory_rule_ingress i ON e.ingress_id=i.id::text WHERE i.factory_project_id='$project'), (SELECT count(*) FROM audit_events WHERE factory_project_id='$project')")
    post absent-card 9 422 "$absent_body"
    post absent-card-replay 9 422 "$absent_body"
    absent_after=$(sql -c "SELECT (SELECT count(*) FROM factory_rule_ingress WHERE factory_project_id='$project'), (SELECT count(*) FROM factory_rule_evaluations e JOIN factory_rule_ingress i ON e.ingress_id=i.id::text WHERE i.factory_project_id='$project'), (SELECT count(*) FROM audit_events WHERE factory_project_id='$project')")
    IFS='|' read -r ingress_before evaluation_before audit_before <<<"$absent_before"
    IFS='|' read -r ingress_after evaluation_after audit_after <<<"$absent_after"
    printf '%s %s %s\n' "$((ingress_after - ingress_before))" "$((evaluation_after - evaluation_before))" "$((audit_after - audit_before))" >"$root/$mode.absent-delta"
    first_absent=$(jq -r .result.transitionId "$root/$mode.absent-card.json")
    replay_absent=$(jq -r .result.transitionId "$root/$mode.absent-card-replay.json")
    [[ $first_absent == "$replay_absent" ]] || { printf '%s absent-card replay transitionId %s != %s\n' "$mode" "$replay_absent" "$first_absent" >&2; exit 1; }
    delta_absent=$(cat "$root/$mode.absent-delta")
    [[ $delta_absent == "1 0 1" ]] || { printf '%s absent-card delta (ingress evaluation audit) %s, expected 1 0 1\n' "$mode" "$delta_absent" >&2; exit 1; }
    sql -c "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at) VALUES ('71000000-0000-4000-8000-000000000098','local','$project','Fixture 8',3,'2026-01-02T00:00:00Z','2026-01-02T00:00:00Z');
        INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, metadata, revision, autonomy_armed_at, created_by, created_at, updated_at, changed_at) VALUES ('${ids}8','local','$project','71000000-0000-4000-8000-000000000098','triage-lab','[\"held\"]','[{\"stage\":\"held\",\"enteredAt\":\"2026-01-02T00:00:00.000Z\",\"by\":\"fixture\"}]','{}',NULL,5,NULL,'local','2026-01-02T00:00:00Z','2026-01-02T00:00:00Z','2026-01-02T00:00:00Z');"
    sql -c "UPDATE factory_board_phases SET next_phases='[]' WHERE factory_project_id='$project' AND board_key='triage-lab' AND phase_key='held'; UPDATE factory_board_definition_versions SET version=md5(random()::text), updated_at=now() WHERE factory_project_id='$project'"
    sleep 2
    refused_before=$(sql -c "SELECT (SELECT count(*) FROM factory_rule_ingress WHERE factory_project_id='$project'), (SELECT count(*) FROM audit_events WHERE factory_project_id='$project')")
    post disallowed 8 422 "$(body queued 5 9 'disallowed')"
    post disallowed-replay 8 422 "$(body queued 5 9 'disallowed')"
    [[ $(jq -r .result.transitionId "$root/$mode.disallowed.json") == "$(jq -r .result.transitionId "$root/$mode.disallowed-replay.json")" ]]
    refused_after=$(sql -c "SELECT (SELECT count(*) FROM factory_rule_ingress WHERE factory_project_id='$project'), (SELECT count(*) FROM audit_events WHERE factory_project_id='$project')")
    IFS='|' read -r ingress_before audit_before <<<"$refused_before"
    IFS='|' read -r ingress_after audit_after <<<"$refused_after"
    printf '%s %s\n' "$((ingress_after - ingress_before))" "$((audit_after - audit_before))" >"$root/$mode.refusal-delta"
    [[ $(cut -d' ' -f1 "$root/$mode.refusal-delta") == 1 ]]
    sql -c "UPDATE factory_board_phases SET next_phases=NULL WHERE factory_project_id='$project' AND board_key='triage-lab' AND phase_key='held'; UPDATE factory_board_definition_versions SET version=md5(random()::text), updated_at=now() WHERE factory_project_id='$project'"
    race_card_gone "$(body held 5 a 'card-gone')"
    stop
done
[[ ! -s $root/native.journal ]]
for label in move replay stale disarm silent race-accepted race-rejected concurrent-replay legacy-move legacy-replay terminal-stale terminal-accepted custom-terminal ghost-stage absent-card absent-card-replay disallowed disallowed-replay card-gone; do
    for mode in original native; do
        transition=$(jq -er '.result.transitionId | select(test("^[0-9a-f-]{36}$"))' "$root/$mode.$label.json")
        sed "s/$transition/<transition>/g" "$root/$mode.$label.json" >"$root/$mode.$label.normalized"
    done
    cmp "$root/original.$label.normalized" "$root/native.$label.normalized"
done
cmp "$root/original.refusal-delta" "$root/native.refusal-delta"
cmp "$root/original.absent-delta" "$root/native.absent-delta"
cmp "$root/original.card-gone-audit-delta" "$root/native.card-gone-audit-delta"
cmp "$root/original.card-gone-audit.json" "$root/native.card-gone-audit.json"
normalize "$root/original.snapshot.json" >"$root/original.normalized.json"
normalize "$root/native.snapshot.json" >"$root/native.normalized.json"
cmp "$root/original.normalized.json" "$root/native.normalized.json"

normalize "$root/original.legacy-snapshot.json" >"$root/original.legacy-normalized.json"
normalize "$root/native.legacy-snapshot.json" >"$root/native.legacy-normalized.json"
cmp "$root/original.legacy-normalized.json" "$root/native.legacy-normalized.json"
sql <<SQL
UPDATE factory_deferred_decisions SET status='leased', lease_owner='old-worker',
    lease_expires_at=now()-interval '1 minute', completed_at=NULL WHERE work_item_id='${ids}1';
UPDATE factory_deferred_decisions SET status='pending', attempts=0, completed_at=NULL WHERE work_item_id='${ids}4';
INSERT INTO factory_run_bindings (id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at)
VALUES (gen_random_uuid(),'local','$project','${ids}4','builder','no-live-session','$project','no-live-session','fixture','active',now());
SQL
mode=recovery
start "$mode" "$native"
for ((i=0; i<100; i++)); do
    [[ $(sql -c "SELECT status||':'||attempts FROM factory_deferred_decisions WHERE work_item_id='${ids}1'") == succeeded:2 ]] && break
    sleep .05
done
[[ $(sql -c "SELECT status||':'||attempts FROM factory_deferred_decisions WHERE work_item_id='${ids}1'") == succeeded:2 ]]
[[ $(sql -c "SELECT status||':'||attempts FROM factory_deferred_decisions WHERE work_item_id='${ids}4'") == pending:0 ]]
post active-binding 4 501 "$(body queued 6 c 'cannot dismiss a real recipient')"
stop

sql <<SQL
CREATE FUNCTION parity_pause_stage_settlement() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN PERFORM pg_advisory_xact_lock(177019325); RETURN NEW; END \$\$;
CREATE TRIGGER parity_pause_stage_settlement BEFORE UPDATE ON factory_deferred_decisions FOR EACH ROW
    WHEN (NEW.work_item_id='${ids}1' AND NEW.status='succeeded')
    EXECUTE FUNCTION parity_pause_stage_settlement();
UPDATE factory_deferred_decisions SET status='pending', completed_at=NULL WHERE work_item_id='${ids}1';
SQL
PGAPPNAME=parity-stage-drain-lock psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 \
    -c 'SELECT pg_advisory_lock(177019325); SELECT pg_sleep(30)' >"$root/drain-lock.log" 2>&1 &
blocker=$!
lock_count() {
    sql -c "SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND classid=0
      AND objid=177019325 AND objsubid=1 AND granted=$1"
}
await_lock() {
    local granted=$1
    for ((i=0; i<100; i++)); do
        [[ $(lock_count "$granted") == 1 ]] && return
        sleep .03
    done
    printf 'Expected stage settlement advisory lock (granted=%s)\n' "$granted" >&2
    return 1
}
await_lock true
mode=drain
start "$mode" "$native"
await_lock false
kill -TERM -- "-$pid"
for ((i=0; i<80; i++)); do
    if ! curl -fsS --max-time .2 "$base/health" >/dev/null 2>&1; then break; fi
    sleep .03
done
if curl -fsS --max-time .2 "$base/health" >/dev/null 2>&1; then
    printf 'HTTP listener still accepts work after SIGTERM\n' >&2
    exit 1
fi
kill -0 "$pid"
[[ $(sql -c "SELECT status||':'||attempts FROM factory_deferred_decisions WHERE work_item_id='${ids}1'") == pending:2 ]]
[[ $(sql -c "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name='parity-stage-drain-lock'") == t ]]
wait "$blocker" 2>/dev/null || true; blocker=
wait "$pid"; pid=
[[ $(sql -c "SELECT status||':'||attempts FROM factory_deferred_decisions WHERE work_item_id='${ids}1'") == succeeded:3 ]]
[[ ! -s $root/drain.journal ]]
sql -c 'DROP TRIGGER parity_pause_stage_settlement ON factory_deferred_decisions; DROP FUNCTION parity_pause_stage_settlement()'
printf 'Resting move wire, ledger, rollback, feed, restart and shutdown-drain comparisons passed: %s\n' "$root"
