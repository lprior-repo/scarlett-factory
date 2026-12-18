#!/usr/bin/env bash
# Disposable operator replay. No production provider, repository or database arguments.
set -euo pipefail
mode="${1:-publish}"
[[ "$mode" == publish || "$mode" == reject-receipt ]] || exit 2
test "$(id -u)" -ne 0 || { echo 'Use an unprivileged Linux account.'; exit 1; }
test -x /usr/bin/gcc && test -x /usr/bin/bwrap || exit 1
export NO_PROXY=localhost,127.0.0.1 no_proxy=localhost,127.0.0.1
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES

umask 077
export ROOT="$PWD" BIN="${CARGO_TARGET_DIR:?set an absolute target dir}/debug"
export SCARLETT_CARGO="$(rustup which cargo)" SCARLETT_RUSTC="$(rustup which rustc)"
for cmd in psql initdb pg_ctl createdb git curl jq systemd-socket-activate openssl; do command -v "$cmd" >/dev/null; done
for bin in dev parity-ops parity-support examples/serve factory-cli; do test -x "$BIN/$bin"; done
test -f rust/parity/slice-03-fixtures/x1_turn_tool_call.jsonl
new_lab="$(mktemp -d "$ROOT/../witness.XXXXXXXX")"
LAB="$(cd "$new_lab" && pwd -P)"
export LAB
test -n "$LAB" && test -d "$LAB" || exit 1
echo "Private lab $LAB"
mkdir "$LAB/receipts" "$LAB/home" "$LAB/model" "$LAB/tmp"
export TMPDIR="$LAB/tmp" GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
unset PGDATABASE PGSERVICE PGOPTIONS
export PGUSER=factory PGHOST=127.0.0.1 PGPORT=55981
export PGPASSWORD="$(openssl rand -hex 24)"
printf '%s\n' "$PGPASSWORD" > "$LAB/pw"
openssl rand -base64 32 > "$LAB/key"
port=4218
base="http://127.0.0.1:$port"
remote="http://127.0.0.1:45731/trusted-fixture.git"
for p in 4218 45731 55981; do
  if (echo >/dev/tcp/127.0.0.1/$p) 2>/dev/null; then echo "port $p in use"; exit 1; fi
done
stop_child() {
  if [[ -n "$1" ]]; then kill "$1" 2>/dev/null || true; wait "$1" 2>/dev/null || true; fi
}
finish_lab() {
  stop_child "${stream_pid:-}"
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
if (cd "$src" && cargo test --offline --locked --target-dir "$LAB/red") >"$LAB/red.log" 2>&1; then exit 1; fi
grep 'test adds_pair .* FAILED' "$LAB/red.log"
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
  env -i HOME="$LAB/home" PATH=/usr/bin:/bin TMPDIR="$TMPDIR" HOST=127.0.0.1 PORT="$port" \
    SCARLETT_VERIFIED_TOOLCHAIN="$(rustc -V)" SCARLETT_VERIFIED_RECEIPTS="$LAB/receipts" DATABASE_URL="$db" FACTORY_CREDENTIAL_ENCRYPTION_KEY="$(cat "$LAB/key")" \
    MASTRA_SKIP_DOTENV=true SCARLETT_TURN_PROVIDER_URL="$provider/v1" \
    SCARLETT_TURN_PROVIDER_KEY=synthetic SCARLETT_TURN_MODEL="$model" \
    SCARLETT_TURN_INSTRUCTIONS="$instructions" SCARLETT_LOCAL_REPOSITORY_MAP="$LAB/repositories.json" SCARLETT_GIT=/usr/bin/git \
    SCARLETT_GIT_FIXTURE=fixture-only SCARLETT_SANDBOX_WORKTREE="$src" \
    SCARLETT_SANDBOX_TEMP="$LAB/temp" SCARLETT_CARGO="$SCARLETT_CARGO" \
    SCARLETT_RUSTC="$SCARLETT_RUSTC" "$BIN/dev" >>"$LAB/app.log" 2>&1 &
  app_pid=$!
  for check in {1..900}; do
    kill -0 "$app_pid"
    if curl --max-time 30 -fsS "$base/ready" 2>/dev/null | jq -e '.status=="ready"' >/dev/null; then return; fi
    sleep .1
  done
  return 1
}
provider=http://127.0.0.1:11001
model=qwen3-1.7b
curl --max-time 5 -fsS "$provider/v1/models" | jq -e 'any(.data[]; .id=="qwen3-1.7b")'
instructions='You are editing Rust. Respond with just a corrected expression, using variables a and b. No code fences or explanation. No tool calls. /no_think'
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
prompt="$title. This Rust source fails the test add(3,2) == 5. $(git -C "$mirror" show "$pin:$file") Return only the corrected Rust expression inside the braces. /no_think"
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
printf 'Qwen expression from the native controller: %s\n' "$expr"
signature='^pub fn add\(a:i32,b:i32\)->i32 \{ a [-+*/] b \}$'
if [[ "$expr" =~ $signature ]]; then
  printf '%s\n' "$expr" > "$src/$file"
elif [[ "$expr" =~ ^[[:space:]]*a[[:space:]]*([-+*/])[[:space:]]*b[[:space:]]*$ ]]; then
  printf 'pub fn add(a:i32,b:i32)->i32 { a %s b }\n' "${BASH_REMATCH[1]}" > "$src/$file"
else
  echo "Unexpected response shape. No edit applied."; exit 1
fi
stop_child "$app_pid"; app_pid=
instructions='Deterministic execution of the proposed edit on a local fixture only.'
model=loopback-replay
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
start_app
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
curl --max-time 30 -fsS -X POST "$base$path/decisions/$decision/approve" >"$LAB/approval.json"
wait_db "SELECT count(*) FROM factory_run_bindings WHERE work_item_id='$item' AND status='active'" 1
session="$(read_db "SELECT session_id FROM factory_run_bindings WHERE work_item_id='$item' AND status='active'")"
controller="/api/agent-controller/code/sessions/$session"
echo "session $session"
curl -fsSN --max-time 180 "$base$controller/stream" >"$LAB/events" &
stream_pid=$!
events_json() { sed -n 's/^data: *//p' "$LAB/events" | jq -Rsc 'split("\n")|map(fromjson?)'; }
for i in 1 2 3 4; do
  name="${tools[$i]}"
  for check in {1..300}; do
    grep -q "case_$i" "$LAB/events" && grep -q "tool_approval_required.*case_$i\|case_$i.*tool_approval_required" "$LAB/events" && break
    kill -0 "$stream_pid"
    sleep .1
  done
  events_json | jq -e --arg id "case_$i" --arg name "$name" --argjson args "$(cat "$LAB/a$i")" \
    'any(.[]; .type=="tool_approval_required" and .toolCallId==$id and .toolName==$name and .args==$args)' >/dev/null
  if [[ "$i" = 4 ]]; then
    date +%s%N > "$LAB/prestart"
    events_json | jq -e --arg tree "$tree" 'any(.[]; .type=="tool_end" and .toolCallId=="case_2" and .result.tree==$tree)
      and any(.[]; .type=="tool_end" and .toolCallId=="case_3" and .result.status=="succeeded" and .result.exit_code==0 and (.result.stdout|contains("test result: ok. 1 passed; 0 failed; 0 ignored")))' >/dev/null
    git clone -q --no-local "$mirror" "$LAB/precheck"
    git -C "$LAB/precheck" apply --index "$LAB/change.patch"
    test "$(git -C "$LAB/precheck" write-tree)" = "$tree"
    cmp "$LAB/protected.rs" "$LAB/precheck/approved-tool-fixture/tests/pair.rs"
    (cd "$LAB/precheck" && cargo test --locked --offline --target-dir "$LAB/prebuild" -p approved_tool_fixture) >"$LAB/pre.log" 2>&1
    grep 'test adds_pair .* ok' "$LAB/pre.log"
    grep -F 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$LAB/pre.log"
    test "$(git -C "$LAB/precheck" write-tree)" = "$tree"
    git -C "$LAB/precheck" diff --exit-code --quiet
    # Only the trusted fixture driver issues this receipt. Never run arbitrary code here.
    jq -n --arg tree "$tree" --arg base "$pin" --arg repository "$remote" --arg branch "$branch" \
      --arg toolchain "$(rustc -V)" --argjson expires "$(( $(date +%s)+600 ))" \
      '{policy:"scarlett-cargo-v1",tree:$tree,base:$base,repository:$repository,branch:$branch,
        toolchain:$toolchain,expires:$expires,package:"approved_tool_fixture",passed:1,failed:0,ignored:0,approved:true}' \
      > "$LAB/receipts/pending"
    if [[ "$mode" == reject-receipt ]]; then
      jq '.tree="wrong-tree"' "$LAB/receipts/pending" > "$LAB/receipts/wrong"
      mv "$LAB/receipts/wrong" "$LAB/receipts/pending"
    fi
    mv "$LAB/receipts/pending" "$LAB/receipts/$tree.json"
    test -z "$(git -C "$mirror" for-each-ref "refs/heads/$branch")"
  fi
  date +%s%N > "$LAB/time-$i"
  echo "fixture approval $name"
  post_json "$controller/tool-approval" "{\"toolCallId\":\"case_$i\",\"approved\":true}" >"$LAB/tool-$i"
done
if [[ "$mode" == reject-receipt ]]; then
  for check in {1..200}; do
    grep -q '"agent_end"' "$LAB/events" && break
    sleep .1
  done
  events_json | jq -e 'any(.[]; .type=="agent_end" and .reason=="error") and
    (any(.[]; .type=="tool_end" and .toolCallId=="case_4" and .result.status=="published")|not)' >/dev/null
  test -z "$(git -C "$mirror" for-each-ref "refs/heads/$branch")"
  echo 'PASS wrong-tree fixture ended in error and no branch was created'
  exit 0
fi
wait_db "SELECT end_reason FROM factory_open_runs WHERE closed_at IS NOT NULL" complete
date +%s%N > "$LAB/t1"
events_json | jq -e 'any(.[]; .type=="agent_end" and .reason=="complete") and
  any(.[]; .type=="tool_end" and .toolCallId=="case_4" and .result.status=="published")' >/dev/null
stop_child "$stream_pid"; stream_pid=
messages="$base$controller/threads/$session/messages"
curl --max-time 30 -fsS "$messages" >"$LAB/before.json"
stop_child "$app_pid"; app_pid=
start_app
curl --max-time 30 -fsS "$messages" >"$LAB/after.json"
diff -q <(jq -S . "$LAB/before.json") <(jq -S . "$LAB/after.json")
post_json "$automation" "$request" >"$LAB/repeated.json"
jq -e '.status=="committed"' "$LAB/accepted.json" >/dev/null
jq -e '.status=="replayed"' "$LAB/repeated.json" >/dev/null
test "$(read_db 'SELECT count(*) FROM factory_deferred_decisions')" = 1
test "$(read_db 'SELECT count(*) FROM factory_pending_starts')" = 1
"$BIN/parity-support" git-remote-verify "$LAB" "$pin" "$branch" "$tree"
git clone -q --no-local --branch "$branch" "$mirror" "$LAB/check"
cmp "$LAB/protected.rs" "$LAB/check/approved-tool-fixture/tests/pair.rs"
(cd "$LAB/check" && cargo test --locked --offline --target-dir "$LAB/green") >"$LAB/green.log" 2>&1
grep 'test adds_pair .* ok' "$LAB/green.log"
date +%s%N > "$LAB/t2"
jq -n --arg tree "$tree" --arg base "$pin" --arg commit "$(git -C "$mirror" rev-parse "$branch")" \
  --argjson model_ms "$(( ($(cat "$LAB/llm-end")-$(cat "$LAB/llm-start")) / 1000000 ))" \
  --argjson total_ms "$(( ($(cat "$LAB/t2")-$(cat "$LAB/llm-start")) / 1000000 ))" \
  '{model:"qwen3-1.7b",execution:"scripted",base:$base,tree:$tree,commit:$commit,
    test:"adds_pair",parent:"failed",published:"passed",replayed:true,model_ms:$model_ms,total_ms:$total_ms}' > "$LAB/result.json"
echo "PASS base $pin tree $tree commit $(git -C "$mirror" rev-parse "$branch")"
printf 'Time from request to closed run in ms %d\n' "$(( ($(cat "$LAB/t1")-$(cat "$LAB/t0")) / 1000000 ))"
printf 'Time including restart, replay and fresh test in ms %d\n' "$(( ($(cat "$LAB/t2")-$(cat "$LAB/t0")) / 1000000 ))"
printf 'Time from model request through final checks in ms %d\n' "$(( ($(cat "$LAB/t2")-$(cat "$LAB/llm-start")) / 1000000 ))"
