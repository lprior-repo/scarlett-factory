#!/usr/bin/env bash
# Disposable operator replay. No production provider, repository or database arguments.
set -euo pipefail
if (( $# > 1 )); then
  echo 'Usage: verified-one.sh [publish|reject-receipt|reject-stale|reject-unsigned|reject-expired|reject-policy|reject-authority]' >&2
  exit 2
fi
mode="${1-publish}"
case "$mode" in publish|reject-receipt|reject-stale|reject-unsigned|reject-expired|reject-policy|reject-authority) ;; *) exit 2 ;; esac
execution="${SCARLETT_WITNESS_EXECUTION:-live}"
[[ "$execution" == live || "$execution" == scripted ]] || exit 2
test "$(id -u)" -ne 0 || { echo 'Use an unprivileged Linux account.'; exit 1; }
test -x /usr/bin/gcc && test -x /usr/bin/bwrap || exit 1
export NO_PROXY=localhost,127.0.0.1 no_proxy=localhost,127.0.0.1
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES

umask 077
export ROOT="$PWD" BIN="${CARGO_TARGET_DIR:?set an absolute target dir}/debug"
export SCARLETT_CARGO="$(rustup which cargo)" SCARLETT_RUSTC="$(rustup which rustc)"
export SCARLETT_VERIFIED_TOOLCHAIN="$("$SCARLETT_RUSTC" -Vv)"
for cmd in psql initdb pg_ctl createdb git curl jq systemd-socket-activate openssl; do command -v "$cmd" >/dev/null; done
for bin in dev scarlett-verify parity-ops parity-support factory-cli; do test -x "$BIN/$bin"; done
test -f rust/parity/slice-03-fixtures/x1_turn_tool_call.jsonl
new_lab="$(mktemp -d "$ROOT/../witness.XXXXXXXX")"
LAB="$(cd "$new_lab" && pwd -P)"
export LAB
test -n "$LAB" && test -d "$LAB" || exit 1
echo "Private lab $LAB"
mkdir "$LAB/receipts" "$LAB/home" "$LAB/model" "$LAB/tmp"
openssl genpkey -algorithm ED25519 -out "$LAB/verifier.pem"
openssl pkey -in "$LAB/verifier.pem" -pubout -outform DER | tail -c 32 >"$LAB/verifier.pub"
export SCARLETT_ARTIFACT_STORE="$LAB/artifacts"
export TMPDIR="$LAB/tmp" GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
unset PGDATABASE PGSERVICE PGOPTIONS
export PGUSER=factory PGHOST=127.0.0.1 PGPORT=55981
export PGPASSWORD="$(openssl rand -hex 24)"
printf '%s\n' "$PGPASSWORD" > "$LAB/pw"
openssl rand -base64 32 > "$LAB/key"
port=4218
base="http://127.0.0.1:$port"
remote="http://127.0.0.1:45731/trusted-fixture.git"
for p in 4218 4219 45731 55981; do
  if (echo >/dev/tcp/127.0.0.1/$p) 2>/dev/null; then echo "port $p in use"; exit 1; fi
done
stop_child() {
  if [[ -n "$1" ]]; then kill "$1" 2>/dev/null || true; wait "$1" 2>/dev/null || true; fi
}
report_witness_failure() {
  echo "WITNESS FAILURE: $1" >&2
  for log in "$LAB"/app-4218.log "$LAB"/app-4219.log; do
    if [[ -f "$log" ]]; then
      echo "--- $(basename "$log") ---" >&2
      grep -Ei 'factory dispatcher online|error|failed|timeout|observab|approval|tool' "$log" | tail -n 20 >&2 || true
    fi
  done
  for events in "$LAB"/events-4218 "$LAB"/events-4219; do
    if [[ -f "$events" ]]; then
      echo "--- $(basename "$events") summary ---" >&2
      sed -n 's/^data: *//p' "$events" | jq -Rsc 'split("\n")|map(fromjson?)|map(select(. != null)|{type,toolName,toolCallId,reason,resultStatus:(.result.status // null),resultError:(.result.error // null)})' >&2 || true
    fi
  done
  for error in "$LAB"/stream-4218.err "$LAB"/stream-4219.err; do
    if [[ -s "$error" ]]; then echo "--- $(basename "$error") ---" >&2; tail -n 5 "$error" >&2; fi
  done
}
fail_witness() { report_witness_failure "$1"; exit 1; }
trap 'status=$?; report_witness_failure "unexpected command failure at line $LINENO (status $status)"; exit "$status"' ERR
wait_stream_ready() {
  local port="$1" pid="$2" headers="$LAB/stream-$1.headers"
  for check in {1..500}; do
    if grep -qE '^HTTP/[^ ]+ 200' "$headers" 2>/dev/null; then return; fi
    kill -0 "$pid" 2>/dev/null || fail_witness "event stream on port $port exited before subscribing"
    sleep .01
  done
  fail_witness "event stream on port $port did not return HTTP 200 headers"
}
finish_lab() {
  stop_child "${stream_4218_pid:-}"
  stop_child "${stream_4219_pid:-}"
  stop_child "${approval_pid:-}"
  stop_child "${peer_pid:-}"
  stop_child "${app_pid:-}"
  stop_child "${model_pid:-}"
  stop_child "${git_pid:-}"
  if [[ -f "$LAB/db/postmaster.pid" ]]; then pg_ctl -D "$LAB/db" -w -m fast stop >/dev/null; fi
}
trap finish_lab EXIT
# Exercise the separate deterministic board and require failure when strict review is offline.
(cd rust/verified-factory && env -i "$BIN/factory-cli" --review-only) > "$LAB/local.json"
jq -e '.approved and .evidence_complete and .llm_reviews == 0' "$LAB/local.json" >/dev/null
if (cd rust/verified-factory && env -i FACTORY_REVIEWER_KEY=fixture \
    FACTORY_REVIEWER_URL=http://127.0.0.1:1/v1/chat/completions \
    "$BIN/factory-cli" --review-only --unanimous --strict) > "$LAB/offline.json" 2>"$LAB/offline.log"; then
  echo "Offline reviewer unexpectedly approved"; exit 1
fi
jq -e '.reviewer_required and (.approved|not) and (.evidence_complete|not) and .llm_reviews == 0' "$LAB/offline.json" >/dev/null
echo 'PASS deterministic checks and rejection of an offline mandatory reviewer'
initdb -D "$LAB/db" -U factory -A scram-sha-256 --pwfile="$LAB/pw" --no-locale --encoding=UTF8 > "$LAB/init.log"
pg_ctl -D "$LAB/db" -o "-h 127.0.0.1 -p $PGPORT -k $LAB" -l "$LAB/pg.log" -w start
createdb witness
db="postgresql://factory:$PGPASSWORD@127.0.0.1:$PGPORT/witness"
read_db() { psql -XqAt -v ON_ERROR_STOP=1 -d witness -c "$1"; }
wait_db() {
  for check in {1..300}; do
    if [[ "$(read_db "$1")" = "$2" ]]; then return; fi
    sleep .1
  done
  echo "Expected $2 from $1"; return 1
}
start_event_stream() {
  local port="$1" stream_base="http://127.0.0.1:$1"
  curl -fsSN --max-time 600 -D "$LAB/stream-$port.headers" \
    "$stream_base$controller/stream" >"$LAB/events-$port" 2>"$LAB/stream-$port.err" &
  if [[ "$port" == 4218 ]]; then stream_4218_pid=$!; else stream_4219_pid=$!; fi
}
"$BIN/parity-ops" slice-turn-lab setup-sandbox "$LAB"
src="$LAB/worktree"
file=approved-tool-fixture/src/lib.rs
mkdir -p "$src/.cargo"
printf '[target.x86_64-unknown-linux-gnu]\nlinker = "/usr/bin/gcc"\n' >"$src/.cargo/config.toml"
printf '%s\n' 'pub fn add(a:i32,b:i32)->i32 { a - b }' > "$src/$file"
printf '%s\n' '#[test]' 'fn adds_pair() { assert_eq!(approved_tool_fixture::add(3,2), 5); }' > "$LAB/protected.rs"
mkdir "$src/approved-tool-fixture/tests"
cp "$LAB/protected.rs" "$src/approved-tool-fixture/tests/pair.rs"
git -C "$src" init -q -b main
git -C "$src" add .
git -C "$src" -c user.name=Fixture -c user.email=fixture@example.invalid commit -qm baseline
pin="$(git -C "$src" rev-parse HEAD)"
mirror="$LAB/trusted-fixture.git"
git clone -q --bare --no-local "$src" "$mirror"
if (cd "$src" && cargo test --offline --locked --target-dir "$LAB/red") >"$LAB/red.log" 2>&1; then
  echo 'Baseline disagreement: the pinned fixture test unexpectedly passed.' >&2
  exit 1
fi
if ! grep 'test adds_pair .* FAILED' "$LAB/red.log" >/dev/null; then
  echo 'Baseline disagreement: the expected fixture failure was not observed.' >&2
  exit 1
fi
branch=scarlett/verified
env -i HOME="$LAB/home" PATH=/usr/bin:/bin GIT_CONFIG_NOSYSTEM=1 \
  systemd-socket-activate -l 127.0.0.1:45731 --accept --inetd \
  /bin/bash -c '
    IFS= read -r first
    { printf "%s\\n" "$first"
      if [[ "$first" = GET* ]]; then printf "Content-Length: 0\\r\\n"; fi
      len=0
      while IFS= read -r header; do
        printf "%s\\n" "$header"
        [[ "${#header}" -le 1 ]] && break
        if [[ "$header" =~ ^[Cc]ontent-[Ll]ength:\ +([0-9]+) ]]; then len="${BASH_REMATCH[1]}"; fi
      done
      head -c "$len"
    } | "$1" git-remote-serve --lab "$2"
  ' lab "$BIN/parity-support" "$LAB" >"$LAB/git.log" 2>&1 &
git_pid=$!
start_app() {
  local port="${1:-4218}"
  local base="http://127.0.0.1:$port"
  env -i HOME="$LAB/home" PATH=/usr/bin:/bin TMPDIR="$TMPDIR" HOST=127.0.0.1 PORT="$port" \
    SCARLETT_LOCAL_OBSERVABILITY=1 SCARLETT_VERIFIED_TOOLCHAIN="$SCARLETT_VERIFIED_TOOLCHAIN" SCARLETT_VERIFIED_RECEIPTS="$LAB/receipts" DATABASE_URL="$db" FACTORY_CREDENTIAL_ENCRYPTION_KEY="$(cat "$LAB/key")" \
    SCARLETT_VERIFIER_PUBLIC_KEY="$LAB/verifier.pub" SCARLETT_ARTIFACT_STORE="$SCARLETT_ARTIFACT_STORE" \
    SCARLETT_COMPILER_IMAGE_DIR="$LAB/worker-images" \
    MASTRA_SKIP_DOTENV=true SCARLETT_TURN_PROVIDER_URL="$provider/v1" \
    SCARLETT_TURN_PROVIDER_KEY=synthetic SCARLETT_TURN_MODEL="$model" \
    SCARLETT_TURN_INSTRUCTIONS="$instructions" SCARLETT_LOCAL_REPOSITORY_MAP="$LAB/repositories.json" SCARLETT_GIT=/usr/bin/git \
    SCARLETT_GIT_FIXTURE=fixture-only SCARLETT_SANDBOX_WORKTREE="$src" \
    SCARLETT_SANDBOX_TEMP="$LAB/temp" SCARLETT_CARGO="$SCARLETT_CARGO" \
    SCARLETT_RUSTC="$SCARLETT_RUSTC" "$BIN/dev" >>"$LAB/app-$port.log" 2>&1 &
  app_pid=$!
  for check in {1..900}; do
    kill -0 "$app_pid"
    if curl --max-time 30 -fsS "$base/ready" 2>/dev/null | jq -e '.status=="ready"' >/dev/null; then return; fi
    sleep .1
  done
  return 1
}
provider=http://127.0.0.1:11001
live_model=$(curl --max-time 5 -fsS "$provider/v1/models" | jq -er '.data[0].id | select(length>0)')
model="$live_model"
instructions='You are editing Rust. Respond with only a corrected expression using variables a and b; optional Markdown inline backticks or a Rust code fence are allowed. No commentary or other code. No tool calls. /no_think'
start_app
post_json() { curl --fail-with-body -sS --max-time 30 --json "$2" "$base$1"; }
project=$(post_json /web/factory/projects '{"name":"Addition fixture"}' | jq -er '.project.id')
path="/web/factory/projects/$project"
post_json "$path/work-items" '{"title":"Correct addition","board":"work"}' >"$LAB/card"
item="$(jq -er '.workItem.id' "$LAB/card")"
date +%s%N > "$LAB/llm-start"
sid=fix-$item
ctrl=/api/agent-controller/code/sessions
post_json "$ctrl" "$(jq -nc --arg id "$sid" '{sessionId:$id,resourceId:"local",threadId:$id}')" > "$LAB/created"
title=$(jq -er '.workItem.title' "$LAB/card")
prompt="$title. This Rust source fails the test add(3,2) == 5. $(git -C "$mirror" show "$pin:$file") Return only the corrected Rust expression inside the braces, optionally wrapped in Markdown inline backticks or a Rust code fence. No commentary or other code. /no_think"
printf '%s\n' "$prompt" > "$LAB/llm-prompt"
post_json "$ctrl/$sid/messages" "$(jq -nc --arg q "$prompt" '{message:$q}')" > "$LAB/posted"
for check in {1..450}; do
  curl -fsS --max-time 5 "$base$ctrl/$sid/threads/$sid/messages" > "$LAB/llm.json"
  if jq -e 'any(.messages[]; .role=="assistant" and any(.content.parts[]; .type=="text" and (.text|length)>0))' "$LAB/llm.json" >/dev/null; then break; fi
  sleep .25
done
date +%s%N > "$LAB/llm-end"
jq -e --arg model "$model" 'any(.messages[]; .role=="assistant" and .content.metadata.modelId==$model)' "$LAB/llm.json" >/dev/null
expr="$(jq -er '[.messages[]|select(.role=="assistant")|.content.parts[]|select(.type=="text")|.text]|join("")|select(length>0)' "$LAB/llm.json")"
# Strip only balanced Markdown wrappers before applying the closed Rust grammar.
# Do not print model text: a rejected response may contain sensitive material.
expr="${expr#"${expr%%[![:space:]]*}"}"
expr="${expr%"${expr##*[![:space:]]}"}"
if [[ "$expr" == *$'\n'* ]]; then
  first_line="${expr%%$'\n'*}"
  rest="${expr#*$'\n'}"
  last_line="${rest##*$'\n'}"
  body="${rest%$'\n'*}"
  first_line="${first_line%$'\r'}"
  last_line="${last_line%$'\r'}"
  fence_open_re='^[[:blank:]]{0,3}(`{3,}|~{3,})([Rr][Uu][Ss][Tt]|[Rr][Ss])[[:blank:]]*$'
  if [[ "$first_line" =~ $fence_open_re ]]; then
    fence="${BASH_REMATCH[1]}"
    fence_char="${fence:0:1}"
    fence_count=${#fence}
    fence_close_re="^[[:blank:]]{0,3}${fence_char}{${fence_count},}[[:blank:]]*$"
    if [[ "$last_line" =~ $fence_close_re ]]; then expr="$body"; fi
  fi
else
  inline_re='^(`+)'
  if [[ "$expr" =~ $inline_re ]]; then
    delimiter="${BASH_REMATCH[1]}"
    delimiter_len=${#delimiter}
    if (( ${#expr} >= 2 * delimiter_len )); then
      closing="${expr: -delimiter_len}"
      if [[ "$closing" == "$delimiter" ]]; then
        expr="${expr:delimiter_len:${#expr}-2*delimiter_len}"
      fi
    fi
  fi
fi
# A single Rust block expression is allowed; nested or extra braces fail the grammar.
if [[ "$expr" =~ ^[[:space:]]*\{([^{}]*)\}[[:space:]]*$ ]]; then
  expr="${BASH_REMATCH[1]}"
fi
signature='^pub fn add\(a:i32,b:i32\)->i32 \{ a [-+*/] b \}$'
if [[ "$expr" =~ $signature ]]; then
  printf '%s\n' "$expr" > "$src/$file"
elif [[ "$expr" =~ ^[[:space:]]*a[[:space:]]*([-+*/])[[:space:]]*b[[:space:]]*$ ]]; then
  printf 'pub fn add(a:i32,b:i32)->i32 { a %s b }\n' "${BASH_REMATCH[1]}" > "$src/$file"
else
  echo 'Native controller response disagreed with the permitted Rust grammar; no edit applied.' >&2
  exit 1
fi
stop_child "$app_pid"; app_pid=
git -C "$src" diff -- "$file" >"$LAB/change.patch"
git -C "$src" add "$file"
tree="$(git -C "$src" write-tree)"
printf 'compile_error!("unpinned worktree");\n' >"$src/$file"
original="$ROOT/rust/parity/slice-03-fixtures"
jq -cn --arg path "$file" '{path:$path}' >"$LAB/a1"
jq -cn --arg patch "$(cat "$LAB/change.patch")" '{patch:$patch}' >"$LAB/a2"
echo '{"package":"approved_tool_fixture"}' >"$LAB/a3"
jq -cn --arg tree "$tree" --arg branch "$branch" --arg repository "$remote" \
  '{tree:$tree,branch:$branch,repository:$repository,message:"Correct addition"}' >"$LAB/a4"
tools=(unused factory_read_file factory_apply_patch run_cargo_test factory_publish)
if [[ "$execution" == scripted ]]; then
instructions='Deterministic execution of the proposed edit on a local fixture only.'
model=loopback-replay
for i in 1 2 3 4; do
  jq -c --arg id "case_$i" --arg fn "${tools[$i]}" --arg args "$(cat "$LAB/a$i")" \
    'if $id == "case_1" then . else .delayMs=0 end |
      .response.chunks[1].choices[0].delta.tool_calls[0] |=
      (.id=$id | .function={name:$fn,arguments:$args})' \
    "$original/x1_turn_tool_call.jsonl" >"$LAB/model/x$i.jsonl"
done
jq -c 'del(.matchContains)' "$original/x2_turn_final_text.jsonl" >"$LAB/model/x5.jsonl"
env -i HOME="$LAB/home" PATH=/usr/bin:/bin "$BIN/examples/serve" "$LAB/model" >"$LAB/model.log" 2>&1 &
model_pid=$!
for poll in {1..60}; do grep -q 'listening on' "$LAB/model.log" && break; sleep .1; done
provider="$(awk '/listening on/{print $4; exit}' "$LAB/model.log")"
[[ "$provider" =~ ^http://127\.0\.0\.1:[0-9]+$ ]]
else
  instructions='This is an approved local addition correction. Start with factory_read_file. Do not run any test until factory_apply_patch succeeds. Use exactly one tool per response. Wait for each result. Do not add optional arguments. Execute these four calls in order, using the exact JSON arguments listed below. Copy the patch string verbatim: it ends at the closing brace, with no trailing newline or Git marker. After successful publication answer only Done. On a tool error stop. /no_think'
  for i in 1 2 3 4; do
    instructions+=$'\n'"$i. ${tools[$i]} $(cat "$LAB/a$i")"
  done
fi
start_app 4219
peer_pid=$app_pid
start_app 4218
path="/web/factory/projects/$project"
installation=ba000000-0000-4000-8000-000000000001
repo_id=ca000000-0000-4000-8000-000000000001
read_db "INSERT INTO source_control_installations (id,integration_id,org_id,connected_by_user_id,external_id,provider_metadata,created_at)
 VALUES ('$installation','github','local','local','fixture','{}',now());
 INSERT INTO source_control_repositories (id,installation_id,external_id,slug,default_branch,provider_metadata,created_at,updated_at)
 VALUES ('$repo_id','$installation','fixture','local/fixture','main','{}',now(),now());"
connections="$path/source-control-connections"
connection=$(post_json "$connections" "$(jq -cn --arg id "$installation" '{integrationId:"github",installationId:$id}')" | jq -er '.connection.id')
post_json "$connections/$connection/repositories" "$(jq -cn --arg id "$repo_id" '{repositoryId:$id,branch:"main",selectIntake:false}')" >"$LAB/link"
link=$(curl --max-time 30 -fsS "$base$connections"|jq -er '.connections[0].repositories[0].id')
jq -n --arg p "$project" --arg l "$link" --arg r "$remote" --arg b "$branch" --arg rev "$pin" \
  '[{org_id:"local",factory_project_id:$p,project_repository_id:$l,remote_url:$r,publish_branch:$b,revision:$rev,token_env:"SCARLETT_GIT_FIXTURE"}]' >"$LAB/repositories.json"
request="$(jq -c '.workItem|{requestId:"8b000000-0000-4000-8000-000000000012",expectedRevision:.revision,role:"work",skillName:"factory-build",arguments:"Fix addition and test the pinned crate."}' "$LAB/card")"
automation="$path/work-items/$item/automation-runs"
date +%s%N > "$LAB/t0"
post_json "$automation" "$request" >"$LAB/accepted.json"
wait_db "SELECT status FROM factory_deferred_decisions WHERE work_item_id='$item'" proposed
decision="$(read_db "SELECT id FROM factory_deferred_decisions WHERE work_item_id='$item'")"
decision_generation="$(read_db "SELECT delivery_generation FROM factory_deferred_decisions WHERE id='$decision'")"
# The binding is created only after approval. In this private fixture database,
# hold this run's pending start until both workers are subscribed so the owner
# cannot emit its first turn event before the owning stream is ready.
read_db "CREATE FUNCTION parity_hold_witness_start() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
  IF OLD.kickoff_key = 'decision:$decision:$decision_generation' AND NEW.status = 'leased' THEN
    RETURN NULL;
  END IF;
  RETURN NEW;
END
\$\$;
CREATE TRIGGER parity_hold_witness_start BEFORE UPDATE OF status ON factory_pending_starts
FOR EACH ROW EXECUTE FUNCTION parity_hold_witness_start();"
curl --max-time 30 -fsS -X POST "$base$path/decisions/$decision/approve" >"$LAB/approval.json"
wait_db "SELECT count(*) FROM factory_pending_starts s JOIN factory_run_bindings b ON b.id::text=s.binding_id WHERE s.org_id='local' AND s.factory_project_id='$project' AND s.kickoff_key='decision:$decision:$decision_generation' AND s.status='pending' AND b.work_item_id='$item' AND b.status='active'" 1
session="$(read_db "SELECT b.session_id FROM factory_pending_starts s JOIN factory_run_bindings b ON b.id::text=s.binding_id WHERE s.org_id='local' AND s.factory_project_id='$project' AND s.kickoff_key='decision:$decision:$decision_generation' AND b.work_item_id='$item' AND b.status='active'")"
[[ -n "$session" ]] || fail_witness 'approved run has no active session binding'
controller="/api/agent-controller/code/sessions/$session"
echo "session $session"
start_event_stream 4218
start_event_stream 4219
wait_stream_ready 4218 "$stream_4218_pid"
wait_stream_ready 4219 "$stream_4219_pid"
read_db "DROP TRIGGER parity_hold_witness_start ON factory_pending_starts; DROP FUNCTION parity_hold_witness_start();"
wait_db "SELECT count(*) FROM factory_pending_starts WHERE kickoff_key='decision:$decision:$decision_generation' AND status='leased' AND claim_generation > 0 AND lease_owner IS NOT NULL" 1
lease=$(read_db "SELECT json_build_object('task_id',id,'generation',claim_generation,'worker_id',lease_owner) FROM factory_pending_starts WHERE kickoff_key='decision:$decision:$decision_generation' AND status='leased'")
owner=$(jq -er '.worker_id|split(":")[:2]|join(":")' <<<"$lease")
if grep -Fq "Factory dispatcher online: $owner" "$LAB/app-4219.log"; then
  base=http://127.0.0.1:4219
  events_file="$LAB/events-4219"
  stream_pid="$stream_4219_pid"
else
  grep -Fq "Factory dispatcher online: $owner" "$LAB/app-4218.log"
  base=http://127.0.0.1:4218
  events_file="$LAB/events-4218"
  stream_pid="$stream_4218_pid"
fi
echo "Approval stream on $base for $owner"
events_json() { sed -n 's/^data: *//p' "$events_file" | jq -Rsc 'split("\n")|map(fromjson?)'; }
for i in 1 2 3 4; do
  name="${tools[$i]}"
  for check in {1..1200}; do
    if [[ $(grep -c 'tool_approval_required' "$events_file" || :) -ge $i ]]; then break; fi
    if grep -q '"agent_end"' "$events_file"; then fail_witness "turn stopped before $name"; fi
    kill -0 "$stream_pid" 2>/dev/null || fail_witness "event stream exited while awaiting $name approval"
    sleep .1
  done
  if [[ $(grep -c 'tool_approval_required' "$events_file" || :) -lt $i ]]; then
    fail_witness "timed out awaiting $name approval event"
  fi
  call=$(events_json | jq -er --argjson i "$i" --arg name "$name" --argjson args "$(cat "$LAB/a$i")" \
    '[.[]|select(.type=="tool_approval_required")][$i-1] | select(.toolName==$name and .args==$args) | .toolCallId|select(type=="string" and length>0)') \
    || fail_witness "refusing approval $i: expected $name with exact fixture arguments and a call ID"
  for ((prior = 1; prior < i; prior++)); do
    [[ "$call" != "${calls[$prior]}" ]] || fail_witness "reused toolCallId for $name approval"
  done
  calls[$i]=$call
  if [[ "$i" = 4 ]]; then
    test -z "$(git -C "$mirror" for-each-ref "refs/heads/$branch")"
    date +%s%N > "$LAB/prestart"
    artifact=$(events_json | jq -er --arg tree "$tree" --arg patch "${calls[2]}" --arg test "${calls[3]}" '
      select(any(.[]; .type=="tool_end" and .toolCallId==$test and .result.status=="succeeded" and .result.exit_code==0 and (.result.stdout|contains("test result: ok. 1 passed; 0 failed; 0 ignored"))))
      | .[]|select(.type=="tool_end" and .toolCallId==$patch and .result.tree==$tree)|.result.artifact_id|select(length==64)')
    git clone -q --no-local "$mirror" "$LAB/precheck"
    jq -jr '.patch' "$LAB/a2" | SCARLETT_RUSTC="$SCARLETT_RUSTC" SCARLETT_COMPILER_IMAGE_DIR="$LAB/verifier-images" "$BIN/scarlett-verify" \
      --checkout "$LAB/precheck" --base "$pin" --tree "$tree" --package approved_tool_fixture \
      --cache "$LAB/evidence" >"$LAB/evidence.json"
    cmp "$LAB/protected.rs" "$LAB/precheck/approved-tool-fixture/tests/pair.rs"
    jq -e --arg artifact "$artifact" '.artifact_id==$artifact and .passed==1 and .failed==0 and .ignored==0' "$LAB/evidence.json" >/dev/null
    jq --argjson lease "$lease" --arg repository "$remote" --arg branch "$branch" --arg mode "$mode" \
      --argjson expires "$(( $(date +%s)+600 ))" \
      '. + $lease + {repository:$repository,branch:$branch,expires:$expires,approved:true}
       | if $mode=="reject-receipt" then .tree="wrong-tree"
         elif $mode=="reject-expired" then .expires=1
         elif $mode=="reject-policy" then .policy="unapproved-policy"
         elif $mode=="reject-stale" then .generation-=1 else . end' \
      "$LAB/evidence.json" >"$LAB/receipts/pending"
    if [[ "$mode" != reject-unsigned ]]; then
      signer="$LAB/verifier.pem"
      if [[ "$mode" == reject-authority ]]; then
        signer="$LAB/untrusted.pem"
        openssl genpkey -algorithm ED25519 -out "$signer"
      fi
      openssl pkeyutl -sign -rawin -inkey "$signer" -in "$LAB/receipts/pending" -out "$LAB/receipts/$tree.sig"
    fi
    mv "$LAB/receipts/pending" "$LAB/receipts/$tree.json"
    test -z "$(git -C "$mirror" for-each-ref "refs/heads/$branch")"
  fi
  date +%s%N > "$LAB/time-$i"
  echo "fixture approval $name"
  post_json "$controller/tool-approval" "$(jq -nc --arg id "$call" '{toolCallId:$id,approved:true}')" >"$LAB/tool-$i"
  jq -e '.ok == true' "$LAB/tool-$i" >/dev/null || fail_witness "controller rejected exact approval for $name"
done
# Approval acknowledges the decision, not completion of the asynchronous tool.
for check in {1..1200}; do
  grep -q '"agent_end"' "$events_file" && break
  kill -0 "$stream_pid" 2>/dev/null || fail_witness "stream exited before $mode completed"
  sleep .1
done
events=$(events_json)
jq -e 'any(.[]; .type=="agent_end")' <<<"$events" >/dev/null || fail_witness "$mode turn ended without an agent_end event"
for i in 1 2 3 4; do
  jq -e --argjson i "$i" --arg id "${calls[$i]}" --arg name "${tools[$i]}" --argjson args "$(cat "$LAB/a$i")" \
    '[.[]|select(.type=="tool_approval_required")][$i-1]
      | .toolCallId==$id and .toolName==$name and .args==$args' <<<"$events" >/dev/null \
    || fail_witness "tool approval identity changed for ${tools[$i]}"
  if (( i < 4 )); then
    jq -e --arg id "${calls[$i]}" 'any(.[]; .type=="tool_end" and .toolCallId==$id)' \
      <<<"$events" >/dev/null || fail_witness "missing result for approved ${tools[$i]}"
  fi
done
jq -e '[.[]|select(.type=="tool_approval_required")]|length==4' <<<"$events" >/dev/null \
  || fail_witness 'turn requested an unexpected number of tool approvals'
if [[ "$mode" != publish ]]; then
  jq -e --arg id "$call" 'any(.[]; .type=="agent_end" and .reason=="error") and
    any(.[]; .type=="tool_start" and .toolName=="factory_publish" and .toolCallId==$id) and
    (any(.[]; .type=="tool_end" and .toolCallId==$id)|not)' <<<"$events" >/dev/null
  test -z "$(git -C "$mirror" for-each-ref "refs/heads/$branch")"
  ! grep -q 'git-receive-pack' "$LAB/requests" || fail_witness "rejected publish contacted receive-pack"
  jq -n --arg mode "$mode" --arg execution "$execution" --arg model "$live_model" \
    --arg base "$pin" --arg tree "$tree" \
    '{mode:$mode,execution:$execution,model:$model,base:$base,tree:$tree,
      terminal:"error",branch_created:false,receive_pack:false}' >"$LAB/result.json"
  echo "PASS $mode ended in error and no branch was created"
  exit 0
fi
wait_db "SELECT end_reason FROM factory_open_runs WHERE closed_at IS NOT NULL" complete
date +%s%N > "$LAB/t1"
jq -e --arg id "$call" 'any(.[]; .type=="agent_end" and .reason=="complete") and
  any(.[]; .type=="tool_end" and .toolCallId==$id and .result.status=="published")' <<<"$events" >/dev/null
stop_child "$stream_pid"; stream_pid=
messages="$base$controller/threads/$session/messages"
curl --max-time 30 -fsS "$messages" >"$LAB/before.json"
stop_child "$app_pid"; app_pid=
stop_child "$peer_pid"; peer_pid=
base=http://127.0.0.1:4218
start_app
curl --max-time 30 -fsS "$base$controller/threads/$session/messages" >"$LAB/after.json"
diff -q <(jq -S . "$LAB/before.json") <(jq -S . "$LAB/after.json")
post_json "$automation" "$request" >"$LAB/repeated.json"
jq -e '.status=="committed"' "$LAB/accepted.json" >/dev/null
jq -e '.status=="replayed"' "$LAB/repeated.json" >/dev/null
conflicting=$(jq -c '.arguments="Different work under the original request ID."' <<<"$request")
status=$(curl --max-time 30 -sS --json "$conflicting" -o "$LAB/conflict.json" -w '%{http_code}' "$base$automation")
test "$status" = 409
jq -e --argjson request "$request" \
  '.status=="rejected" and .code=="request_id_conflict" and .requestId==$request.requestId' "$LAB/conflict.json" >/dev/null
test "$(read_db 'SELECT count(*) FROM factory_deferred_decisions')" = 1
test "$(read_db 'SELECT count(*) FROM factory_pending_starts')" = 1
# The remote verifier scans the complete public event record for leaked credentials.
cat "$LAB/events-4218" "$LAB/events-4219" >"$LAB/events"
"$BIN/parity-support" git-remote-verify "$LAB" "$pin" "$branch" "$tree"
git clone -q --no-local --branch "$branch" "$mirror" "$LAB/check"
cmp "$LAB/protected.rs" "$LAB/check/approved-tool-fixture/tests/pair.rs"
(cd "$LAB/check" && cargo test --locked --offline --target-dir "$LAB/green") >"$LAB/green.log" 2>&1
grep 'test adds_pair .* ok' "$LAB/green.log"
date +%s%N > "$LAB/t2"
jq -n --arg tree "$tree" --arg base "$pin" --arg commit "$(git -C "$mirror" rev-parse "$branch")" \
  --argjson model_ms "$(( ($(cat "$LAB/llm-end")-$(cat "$LAB/llm-start")) / 1000000 ))" \
  --argjson total_ms "$(( ($(cat "$LAB/t2")-$(cat "$LAB/llm-start")) / 1000000 ))" \
  --arg model "$live_model" --arg execution "$execution" \
  '{mode:"publish",model:$model,execution:$execution,base:$base,tree:$tree,commit:$commit,
    test:"adds_pair",parent:"failed",published:"passed",replayed:true,conflict_rejected:true,
    model_ms:$model_ms,total_ms:$total_ms}' > "$LAB/result.json"
echo "PASS base $pin tree $tree commit $(git -C "$mirror" rev-parse "$branch")"
printf 'Time from request to closed run in ms %d\n' "$(( ($(cat "$LAB/t1")-$(cat "$LAB/t0")) / 1000000 ))"
printf 'Time including restart, replay and fresh test in ms %d\n' "$(( ($(cat "$LAB/t2")-$(cat "$LAB/t0")) / 1000000 ))"
printf 'Time from model request through final checks in ms %d\n' "$(( ($(cat "$LAB/t2")-$(cat "$LAB/llm-start")) / 1000000 ))"
