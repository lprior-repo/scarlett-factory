#!/usr/bin/env bash
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
source "$repo/rust/parity/slice-turn-lab.sh"
slice_lab_init dispatch-turn 4536 55446 live
browser=${SCARLETT_BROWSER_PARITY:-}
if [[ -n $browser ]]; then
  [[ -x $browser && -n $ui_dist && $pg_port == 54339 && ( ${1:-} == --publish || ${1:-} == --deny-publish || ${1:-} == --handoff ) ]] || {
    echo 'Browser decisions require a browser-parity binary, UI assets, disposable port 54339 and --publish, --deny-publish or --handoff.' >&2
    exit 2
  }
fi
slice_lab_setup_sandbox
cargo_args='{"package":"approved_tool_fixture"}'
setup_trusted_mirror() {
  local -x GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
  git -C "$lab/worktree" init -q
  git -C "$lab/worktree" config user.name "Scarlett parity"
  git -C "$lab/worktree" config user.email "parity@example.invalid"
  git -C "$lab/worktree" config commit.gpgsign false
  git -C "$lab/worktree" config tag.gpgsign false
  git -C "$lab/worktree" config core.hooksPath /dev/null
  cat >"$lab/worktree/approved-tool-fixture/src/lib.rs" <<'EOF'
pub const SOURCE_REVISION: &str = "pinned-mirror";

#[test]
fn harmless_fixture_passes() {
    assert_eq!(2 + 2, 4);
    assert_eq!(SOURCE_REVISION, "pinned-mirror");
}
EOF
  if [[ ${SCARLETT_REPLAY_VENDOR:-} == yes ]]; then
    printf '\n[dependencies]\nitoa = "=1.0.19"\n' >>"$lab/worktree/approved-tool-fixture/Cargo.toml"
    printf '\npub use itoa::Buffer;\n' >>"$lab/worktree/approved-tool-fixture/src/lib.rs"
    (
      cd "$lab/worktree"
      "$SCARLETT_CARGO" generate-lockfile --offline
      "$SCARLETT_CARGO" vendor --locked --offline --versioned-dirs "$lab/vendor" >/dev/null
    )
  fi
  if [[ ${SCARLETT_REPLAY_NESTED:-} == yes ]]; then
    cargo_args=$(jq -c '.directory="approved-tool-fixture"' <<<"$cargo_args")
    mv "$lab/worktree/Cargo.toml" "$lab/workspace.toml"
    mv "$lab/worktree/Cargo.lock" "$lab/worktree/approved-tool-fixture/"
  else
    git -C "$lab/worktree" add Cargo.toml Cargo.lock
  fi
  git -C "$lab/worktree" add approved-tool-fixture
  git -C "$lab/worktree" commit -q -m "trusted fixture revision"
  mirror_revision=$(git -C "$lab/worktree" rev-parse HEAD)
  git clone -q --bare --no-local "$lab/worktree" "$lab/trusted-fixture.git"
  cat >"$lab/worktree/approved-tool-fixture/src/lib.rs" <<'EOF'
compile_error!("the pinned mirror revision must be used");

#[test]
fn harmless_fixture_passes() {
    assert_eq!(2 + 2, 5);
}
EOF
}
setup_trusted_mirror
slice_lab_start_db
tool=run_cargo_test
heading='# Factory Build'
instructions="Call $tool exactly once with exactly $cargo_args. Then report its result in one sentence."
fixtures=slice-03-fixtures
outcome=done
mode=${1:-}
model_routing=${SCARLETT_DISPATCH_MODEL_ROUTING:-no}
fake_pid=
fake_port=${SCARLETT_DISPATCH_FAKE_PROVIDER_PORT:-4131}
if [[ $model_routing != no && $model_routing != yes ]]; then exit 2; fi
handoff_mode=no
case $mode in --handoff|--handoff-no-selection|--handoff-no-credentials|--handoff-missing-session|--handoff-denied-session|--handoff-mismatched-session) handoff_mode=yes ;; esac
if [[ $model_routing == yes && ( $handoff_mode != yes || -n ${SCARLETT_TURN_PROVIDER_URL:-} ) ]]; then
  echo 'Scoped dispatch routing requires a handoff mode and the built-in loopback provider.' >&2
  exit 2
fi
publish=no
filing='{"title":"Test the fixture","board":"work","stages":["intake"]}'
case $mode in
  --beads)
    mode=--progression
    filing='{"title":"[vb-123] Test the fixture","description":"Synthetic Beads task","board":"work","externalSource":{"integrationId":"beads","type":"issue","externalId":"beads:vb-123"}}'
    ;;
  --handoff|--handoff-no-selection|--handoff-no-credentials|--handoff-missing-session|--handoff-denied-session|--handoff-mismatched-session) outcome=advance ;;
  --publish|--deny-publish|--unverified-publish|--conflict-publish|--branch-race|--revoke-publish)
    [[ $mode == --publish || $mode == --deny-publish || $mode == --revoke-publish || -z ${SCARLETT_TURN_PROVIDER_URL:-} ]] || exit 2
    source "$repo/rust/parity/git-remote-lab.sh"
    start_remote
    publish=yes
    ;;
  ''|--progression|--failed-outcome) ;;
  *) exit 2 ;;
esac
if [[ $publish == yes ]]; then
  instructions="This task is pre-planned. Be concise. Use these four tools in sequence, once each, waiting for each result. First call factory_read_file on $file. Then call factory_apply_patch with these exact arguments: $patch_args. Then run_cargo_test with exactly $cargo_args. Only if the test succeeds and the returned tree matches, call factory_publish with exactly $publish_args. Finally report whether the commit was published."
  if [[ -z ${SCARLETT_TURN_PROVIDER_URL:-} ]]; then
    fixtures="$lab/model"
    original="$repo/rust/parity/slice-03-fixtures"
    mkdir "$fixtures"
    publish_fixtures
  fi
elif [[ -n $mode ]]; then
  [[ $mode == --progression || -z ${SCARLETT_TURN_PROVIDER_URL:-} ]] || exit 2
  tool=run_cargo_check
  heading='# Factory Plan'
  instructions="This is an already implemented verification fixture. Call $tool exactly once with exactly $cargo_args. On success call factory_report_outcome exactly once with outcome done and a brief reason. Then give a one-sentence final answer."
  fixtures="$lab/model"
  mkdir "$fixtures"
  original="$repo/rust/parity/slice-03-fixtures"
  jq -c --arg args "$cargo_args" '.response.chunks[1].choices[0].delta.tool_calls[0].function={name:"run_cargo_check",arguments:$args}' "$original/x1_turn_tool_call.jsonl" >"$fixtures/x1.jsonl"
  jq -c --arg outcome "$outcome" '.response.chunks[1].choices[0].delta.tool_calls[0] |=
    (.id="call_report" | .function={name:"factory_report_outcome",arguments:({outcome:$outcome,reason:"Checked the fixture."}|tojson)})' "$fixtures/x1.jsonl" >"$fixtures/x2.jsonl"
  if [[ $mode == --failed-outcome ]]; then
    jq -c '.response={kind:"error",status:400,type:"invalid_request_error",message:"Failed after reporting"}' "$fixtures/x1.jsonl" >"$fixtures/x3.jsonl"
    jq -c 'del(.matchContains)' "$original/x2_turn_final_text.jsonl" >"$fixtures/x4.jsonl"
  else
    jq -c '.matchContains.messages="Checked the fixture."' "$original/x2_turn_final_text.jsonl" >"$fixtures/x4.jsonl"
  fi
fi
if [[ ${SCARLETT_REPLAY_NESTED:-} == yes && -z $mode && -z ${SCARLETT_TURN_PROVIDER_URL:-} ]]; then
  mkdir "$lab/model"
  jq -c --arg args "$cargo_args" '.response.chunks[1].choices[0].delta.tool_calls[0].function.arguments=$args' "$repo/rust/parity/$fixtures/x1_turn_tool_call.jsonl" >"$lab/model/x1.jsonl"
  cp "$repo/rust/parity/$fixtures/x2_turn_final_text.jsonl" "$lab/model/x2.jsonl"
  fixtures="$lab/model"
fi
if [[ -n ${SCARLETT_TURN_PROVIDER_URL:-} ]]; then
  [[ $SCARLETT_TURN_PROVIDER_URL =~ ^http://127\.0\.0\.1:[0-9]+/v1$ ]] || exit 2
  : "${SCARLETT_TURN_MODEL:?Set the model served on loopback}"
  slice_lab_native_env
  native_env+=("SCARLETT_TURN_PROVIDER_URL=$SCARLETT_TURN_PROVIDER_URL" "SCARLETT_TURN_MODEL=$SCARLETT_TURN_MODEL" "SCARLETT_TURN_PROVIDER_KEY=local"
    "SCARLETT_TURN_INSTRUCTIONS=$instructions")
else
  slice_lab_start_loopback "$fixtures"
  slice_lab_native_env
fi
if [[ $model_routing == yes ]]; then
  [[ $fake_port =~ ^[0-9]+$ && $fake_port -gt 0 && $fake_port -le 65535 ]] || exit 2
  fake_provider=${SCARLETT_FAKE_PROVIDER_SERVER:-"$target/release/fake-provider"}
  [[ -x $fake_provider ]] || { printf 'Missing fake provider binary: %s\n' "$fake_provider" >&2; exit 2; }
  fake_script="$lab/model-routing-provider.json"
  jq -n --arg args "$cargo_args" '
    [{kind:"tool",name:"run_cargo_check",arguments:($args|fromjson),
      expectHeaders:{authorization:"Bearer synthetic-hybrid-org-key"}},
     {kind:"tool",name:"factory_report_outcome",arguments:{outcome:"advance",reason:"Planning complete."},
      expectHeaders:{authorization:"Bearer synthetic-hybrid-org-key"}},
     {kind:"text",text:"Planning complete.",
      expectHeaders:{authorization:"Bearer synthetic-hybrid-org-key"}}]' >"$fake_script"
  fake_log="$lab/model-routing-provider.jsonl"
  : >"$fake_log"
  env -i PATH="$PATH" HOME="$lab/pghome" TMPDIR="$lab" \
    FAKE_PROVIDER_PORT="$fake_port" FAKE_PROVIDER_LOG="$fake_log" FAKE_PROVIDER_SCRIPT="$fake_script" \
    "$fake_provider" >"$lab/model-routing-provider.log" 2>&1 &
  fake_pid=$!
  trap 'if [[ -n ${fake_pid:-} ]]; then kill "$fake_pid" 2>/dev/null || true; wait "$fake_pid" 2>/dev/null || true; fi; slice_lab_cleanup' EXIT
  for _ in $(seq 1 100); do
    if curl -fsS --max-time 1 "http://127.0.0.1:$fake_port/health" >/dev/null 2>&1; then break; fi
    kill -0 "$fake_pid" || { cat "$lab/model-routing-provider.log" >&2; exit 1; }
    sleep .05
  done
  curl -fsS --max-time 1 "http://127.0.0.1:$fake_port/health" >/dev/null
  filtered_env=()
  for assignment in "${native_env[@]}"; do
    case $assignment in
      SCARLETT_TURN_PROVIDER_URL=*|SCARLETT_TURN_PROVIDER_KEY=*|SCARLETT_TURN_MODEL=*) ;;
      *) filtered_env+=("$assignment") ;;
    esac
  done
  native_env=("${filtered_env[@]}")
  if printf '%s\n' "${native_env[@]}" | rg -q '^SCARLETT_TURN_(PROVIDER_URL|PROVIDER_KEY|MODEL)='; then
    echo 'Fallback provider configuration leaked into scoped dispatch replay.' >&2
    exit 1
  fi
  native_env+=("OPENAI_BASE_URL=http://127.0.0.1:$fake_port/v1")
fi
if [[ ${SCARLETT_REPLAY_VENDOR:-} == yes ]]; then
  native_env+=("SCARLETT_CARGO_VENDOR=$lab/vendor")
fi
native_env+=("SCARLETT_LOCAL_REPOSITORY_MAP=$lab/repositories.json" "SCARLETT_GIT=$(type -P git)")
if [[ $publish == yes ]]; then
  native_env+=("SCARLETT_GIT_FIXTURE=fixture-only")
  if [[ ${SCARLETT_REPLAY_GIT_TLS:-no} == yes ]]; then
    native_env+=("SCARLETT_GIT_CA_FILE=$lab/ca.crt")
  fi
fi
if [[ -n $mode ]]; then
  native_env+=("SCARLETT_PARITY_NATIVE_ONLY=no" "SCARLETT_PARITY_DISPOSABLE_DB=no")
fi
slice_lab_start_app
base="http://127.0.0.1:$port"
sql() { psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "$1"; }
post() {
  local response="$lab/post-response" status
  status=$(curl -sS --max-time 15 --json "$2" -o "$response" -w '%{http_code}' "$base$1")
  if [[ ! $status =~ ^2[0-9][0-9]$ ]]; then
    printf 'POST %s returned %s: ' "$1" "$status" >&2
    cat "$response" >&2
    return 1
  fi
  cat "$response"
}
await_sql() {
  for ((i=0; i<${3:-150}; i++)); do
    if [[ $(sql "$1") == "$2" ]]; then return; fi
    sleep .2
  done
  sql "SELECT status, last_error FROM factory_deferred_decisions"
  sql "SELECT status, attempts FROM factory_pending_starts"
  tail -10 "$lab/app.log" >&2
  return 1
}
curl -fsS "$base/ready" >"$lab/ready-response"
jq -e '.=={status:"ready"}' "$lab/ready-response" >/dev/null
sql 'ALTER TABLE factory_projects RENAME TO unavailable_projects'
[[ $(curl -sS -o "$lab/readiness" -w '%{http_code}' "$base/ready") == 503 ]]
jq -e '.=={status:"unavailable"}' "$lab/readiness" >/dev/null
sql 'ALTER TABLE unavailable_projects RENAME TO factory_projects'
project=$(post /web/factory/projects '{"name":"Dispatch fixture"}' | jq -er '.project.id')
if [[ $model_routing == yes ]]; then
  curl -fsS -X PUT -H "Origin: $base" --json '{"key":"synthetic-hybrid-org-key","scope":"org"}' "$base/web/config/providers/openai/key" >/dev/null
  curl -fsS -X PUT -H "Origin: $base" --json '{"key":"synthetic-hybrid-user-key"}' "$base/web/config/providers/openai/key" >/dev/null
  sql "UPDATE factory_projects SET model_scope='hybrid', default_model_id='openai/gpt-4o', \
    model_packs='[{\"id\":\"dispatch-routing\",\"name\":\"Dispatch routing\",\"models\":[{\"modelId\":\"openai/gpt-5-mini\",\"thinkingLevel\":\"low\"}]}]'::jsonb, \
    default_model_pack_id='dispatch-routing' WHERE id='$project'"
fi
browser_decision() {
  env -i PATH=/usr/bin:/bin HOME="$lab/pghome" TMPDIR="$lab" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    "$browser" "$port" "$1"
}
path="/web/factory/projects/$project"
installation_id=ba000000-0000-4000-8000-000000000001
repository_id=ca000000-0000-4000-8000-000000000001
other_repo=ca000000-0000-4000-8000-000000000002
long_slug=local/long-repository-name-that-should-not-expand-the-settings-panel-past-the-screen
catalog="$base$path/source-control-catalog"
curl -fsS "$catalog" | jq -e '. == {installations:[]}' >/dev/null
[[ $(curl -sS -o /dev/null -w '%{http_code}' -H 'Origin: https://untrusted.invalid' "$catalog") == 401 ]]
[[ $(curl -sS -o /dev/null -w '%{http_code}' -X OPTIONS "$catalog") == 204 ]]
[[ $(curl -sS -o /dev/null -w '%{http_code}' -X POST "$catalog") == 404 ]]
[[ $(curl -sS -o /dev/null -w '%{http_code}' "$base/web/factory/projects/$repository_id/source-control-catalog") == 404 ]]
psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "INSERT INTO source_control_installations
  (id,integration_id,org_id,connected_by_user_id,external_id,provider_metadata,created_at)
  VALUES ('$installation_id','github','local','local','fixture','{}',now()),
         ('ba000000-0000-4000-8000-000000000002','github','other','other','hidden','{}',now());
INSERT INTO source_control_repositories
  (id,installation_id,external_id,slug,default_branch,provider_metadata,created_at,updated_at)
  VALUES ('$repository_id','$installation_id','fixture','local/fixture','main','{}',now(),now()),
         ('$other_repo','$installation_id','other','$long_slug','trunk','{}',now(),now());"
curl -fsS "$catalog" | jq -e --arg install "$installation_id" --arg repo "$repository_id" --arg other "$other_repo" --arg slug "$long_slug" '
  . == {installations:[{id:$install,integrationId:"github",accountName:"fixture",connectionId:null,
    repositories:[{id:$repo,slug:"local/fixture",defaultBranch:"main",linkId:null},
                  {id:$other,slug:$slug,defaultBranch:"trunk",linkId:null}]}]}' >/dev/null
if [[ -n $browser ]]; then
  jq -cn --args '$ARGS.positional' "$project" "$installation_id" "$repository_id" | browser_decision --link-repository-fixture
else
  connection=$(post "$path/source-control-connections" "$(jq -cn --arg installationId "$installation_id" '{integrationId:"github",$installationId}')" | jq -er '.connection.id')
  post "$path/source-control-connections/$connection/repositories" "$(jq -cn --arg repositoryId "$repository_id" '{$repositoryId,branch:"main",selectIntake:false}')" >/dev/null
fi
link_id=$(curl -fsS "$base$path/source-control-connections" | jq -er --arg id "$repository_id" '
  [.connections[].repositories[] | select(.repositoryId==$id and .inEnvironment and .branch=="main")] | select(length==1) | .[0].id')
curl -fsS "$catalog" | jq -e --arg link "$link_id" '.installations[0] | .connectionId != null and .repositories[0].linkId==$link' >/dev/null
sibling=$(post /web/factory/projects '{"name":"Sibling factory"}' | jq -er '.project.id')
curl -fsS "$base/web/factory/projects/$sibling/source-control-catalog" | jq -e '
  .installations | length==1 and .[0].connectionId==null and all(.[0].repositories[]; .linkId==null)' >/dev/null
jq -n --arg org_id local --arg factory_project_id "$project" \
  --arg project_repository_id "$link_id" --arg mirror_path "$lab/trusted-fixture.git" \
  --arg revision "$mirror_revision" \
  '[{org_id:$org_id,factory_project_id:$factory_project_id,project_repository_id:$project_repository_id,mirror_path:$mirror_path,revision:$revision}]' \
  >"$lab/repositories.json"
if [[ $publish == yes ]]; then
  jq --arg url "$remote_url" --arg branch "$branch" \
    '.[0] |= (del(.mirror_path) + {remote_url:$url,publish_branch:$branch,token_env:"SCARLETT_GIT_FIXTURE"})' \
    "$lab/repositories.json" >"$lab/mapped.json"
  mv "$lab/mapped.json" "$lab/repositories.json"
fi
card=$(post "$path/work-items" "$filing" | jq -er '.workItem')
item=$(jq -er '.id' <<<"$card")
if [[ $handoff_mode == yes ]]; then
  prior=71000000-0000-4000-8000-000000000123
  sql "INSERT INTO source_control_sessions (id, session_id, factory_project_id, project_repository_id,
    org_id, user_id, branch, base_branch, visibility, created_at, updated_at, resources_migrated_at, visibility_checked_at)
    SELECT gen_random_uuid(), '$prior', id::text, '$link_id', org_id,
    CASE WHEN model_scope IN ('factory','hybrid') THEN 'factory-project:$project' ELSE 'local' END,
    'factory/${item: -12}', 'main', 'org', now(), now(), now(), now()
    FROM factory_projects WHERE id='$project'"
  if [[ $model_routing == yes ]]; then
    sql "INSERT INTO mastra_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\") \
      VALUES ('$prior','$project','Scoped dispatch routing',\
      '{\"ownerId\":\"mastra-code\",\"createdBy\":\"mastra-code\",\"factorySessionId\":\"$prior\",\"factoryProjectRepositoryId\":\"$link_id\",\"factoryModelSelection\":{\"kind\":\"pack\",\"packId\":\"dispatch-routing\"},\"currentModelId\":\"openai/gpt-4o\"}'::jsonb,now(),now())"
    if [[ $mode == --handoff-no-selection ]]; then
      sql "UPDATE mastra_threads SET metadata=metadata-'factoryModelSelection'-'currentModelId' WHERE id='$prior'"
    fi
  fi
fi
request=$(jq -c --arg instructions "$instructions" '{requestId:"8b000000-0000-4000-8000-000000000012",expectedRevision:.revision,role:"work",skillName:"factory-build",arguments:$instructions}' <<<"$card")
automation="$path/work-items/$item/automation-runs"
if [[ $tool == run_cargo_check ]]; then
  automation="$path/work-items/$item/transition"
  request=$(jq -c '{requestId,expectedRevision,board:"work",stage:"planning",cause:"Start planning"}' <<<"$request")
fi
post "$automation" "$request" >"$lab/accepted.json"
if [[ $tool == run_cargo_check ]]; then
  jq -e '.result | .status=="accepted" and .stage=="planning" and (.decisions|length)==1 and .decisions[0].skillName=="factory-plan"' "$lab/accepted.json" >/dev/null
fi
await_sql "SELECT status FROM factory_deferred_decisions WHERE work_item_id='$item'" proposed
[[ $(sql "SELECT count(*) FROM factory_pending_starts") == 0 ]]
decision=$(sql "SELECT id FROM factory_deferred_decisions WHERE work_item_id='$item'")
if [[ $model_routing == yes && $mode == --handoff-no-selection ]]; then
  sql "UPDATE factory_projects SET default_model_id=NULL, default_model_pack_id=NULL, model_packs='[]'::jsonb WHERE id='$project'"
fi
if [[ $model_routing == yes && ( $mode == --handoff-no-credentials || $mode == --handoff-missing-session || $mode == --handoff-denied-session || $mode == --handoff-mismatched-session ) ]]; then
  sql "DELETE FROM model_provider_credentials WHERE org_id='local' AND user_id IS NULL AND provider='openai-codex'"
fi
if [[ -n $browser ]]; then
  jq -cn --args '$ARGS.positional' "$project" "$decision" "$item" | browser_decision --run-decision-fixture
else
  curl -fsS -X POST "$base$path/decisions/$decision/approve" >"$lab/approval.json"
fi
await_sql "SELECT count(*) FROM factory_run_bindings WHERE work_item_id='$item' AND status='active'" 1
session=$(sql "SELECT session_id FROM factory_run_bindings WHERE work_item_id='$item' AND status='active'")
if [[ $handoff_mode == yes ]]; then [[ $session == "$prior" ]]; fi
if [[ $model_routing == yes && ( $mode == --handoff-no-selection || $mode == --handoff-no-credentials || $mode == --handoff-missing-session || $mode == --handoff-denied-session || $mode == --handoff-mismatched-session ) ]]; then
  binding_id=$(sql "SELECT id FROM factory_run_bindings WHERE work_item_id='$item' AND status='active'")
  await_sql "SELECT status || ':' || attempts FROM factory_pending_starts WHERE binding_id='$binding_id'" 'pending:0'
  [[ $(sql "SELECT count(*) FROM factory_open_runs WHERE binding_id='$binding_id'") == 0 ]]
  [[ $(sql "SELECT status FROM factory_run_bindings WHERE id='$binding_id'") == active ]]
  [[ ! -s $fake_log ]]
  if [[ $mode == --handoff-no-selection ]]; then
    sql "UPDATE factory_projects SET default_model_id='openai/gpt-4o', default_model_pack_id='dispatch-routing', \
      model_packs='[{\"id\":\"dispatch-routing\",\"name\":\"Dispatch routing\",\"models\":[{\"modelId\":\"openai/gpt-5-mini\",\"thinkingLevel\":\"low\"}]}]'::jsonb WHERE id='$project'"
    sql "UPDATE mastra_threads SET metadata=jsonb_set(metadata, '{factoryModelSelection}', '{\"kind\":\"pack\",\"packId\":\"dispatch-routing\"}'::jsonb) || '{\"currentModelId\":\"openai/gpt-4o\"}'::jsonb WHERE id='$prior'"
  elif [[ $mode == --handoff-missing-session || $mode == --handoff-denied-session || $mode == --handoff-mismatched-session ]]; then
    if [[ $mode == --handoff-missing-session ]]; then
      sql "DELETE FROM source_control_sessions WHERE session_id='$session'"
      sql "DELETE FROM mastra_messages WHERE thread_id='$session'"
      sql "DELETE FROM mastra_threads WHERE id='$session'"
      [[ $(sql "SELECT count(*) FROM source_control_sessions WHERE session_id='$session'") == 0 ]]
      [[ $(sql "SELECT count(*) FROM mastra_threads WHERE id='$session'") == 0 ]]
      [[ $(sql "SELECT count(*) FROM factory_run_bindings WHERE session_id='$session' AND status='active'") == 1 ]]
    elif [[ $mode == --handoff-denied-session ]]; then
      sql "UPDATE source_control_sessions SET visibility='private', user_id='unauthorized-fixture-owner' WHERE session_id='$session'"
      [[ $(sql "SELECT count(*) FROM source_control_sessions WHERE session_id='$session' AND visibility='private' AND user_id='unauthorized-fixture-owner'") == 1 ]]
    else
      sql "UPDATE factory_run_bindings SET thread_id='mismatched-fixture-thread' WHERE session_id='$session' AND status='active'"
      [[ $(sql "SELECT count(*) FROM factory_run_bindings WHERE session_id='$session' AND thread_id='mismatched-fixture-thread' AND status='active'") == 1 ]]
    fi
    sql "UPDATE factory_projects SET default_model_id='openai/gpt-4o', default_model_pack_id='dispatch-routing', \
      model_packs='[{\"id\":\"dispatch-routing\",\"name\":\"Dispatch routing\",\"models\":[{\"modelId\":\"openai/gpt-5-mini\",\"thinkingLevel\":\"low\"}]}]'::jsonb WHERE id='$project'"
    sql "UPDATE mastra_threads SET metadata=jsonb_set(metadata, '{factoryModelSelection}', '{\"kind\":\"pack\",\"packId\":\"dispatch-routing\"}'::jsonb) || '{\"currentModelId\":\"openai/gpt-4o\"}'::jsonb WHERE id='$prior'"
    slice_lab_stop_app
    slice_lab_start_app
  else
    curl -fsS -X PUT -H "Origin: $base" --json '{"key":"synthetic-hybrid-org-key","scope":"org"}' "$base/web/config/providers/openai/key" >/dev/null
  fi
  if [[ $mode == --handoff-missing-session || $mode == --handoff-denied-session || $mode == --handoff-mismatched-session ]]; then
    sql "UPDATE factory_pending_starts SET available_at=now() WHERE binding_id='$binding_id' AND status='pending'"
    await_sql "SELECT status || ':' || attempts FROM factory_pending_starts WHERE binding_id='$binding_id'" 'retry:1'
    [[ $(sql "SELECT count(*) FROM factory_open_runs WHERE binding_id='$binding_id'") == 0 ]]
    [[ ! -s $fake_log ]]
    printf 'Passed %s with no provider call or run opened. lab=%s\n' "$mode" "$lab"
    exit 0
  fi
  sql "UPDATE factory_pending_starts SET available_at=now() WHERE binding_id='$binding_id' AND status='pending'"
fi
verify_session() {
  [[ $(sql "SELECT count(*) FROM source_control_sessions s JOIN factory_run_bindings b
    ON b.session_id=s.session_id AND b.thread_id=s.session_id AND b.branch=s.branch
    JOIN factory_projects p ON p.id::text=s.factory_project_id AND p.org_id=s.org_id
    WHERE b.work_item_id='$item' AND s.session_id='$session' AND s.project_repository_id='$link_id'
    AND s.factory_project_id='$project' AND s.org_id='local' AND s.base_branch='main'
    AND s.visibility='org' AND s.user_id=CASE WHEN p.model_scope IN ('factory','hybrid')
    THEN 'factory-project:$project' ELSE 'local' END
    AND s.resources_migrated_at IS NOT NULL AND s.visibility_checked_at IS NOT NULL") == 1 ]]
  curl -fsS "$base$path/session-rows?sort=activity&groupBy=none&owner=all" |
    jq -e --arg id "$session" --arg item "$item" '
      [.groups[].rows[]] | length==1 and (.[0] | .origin=="factory" and .itemId==$item
      and .session.sessionId==$id and .threadId==$id and .session.branch==("factory/"+$item[-12:]))' >/dev/null
}
verify_session
[[ $(sql "SELECT t.metadata->>'factoryProjectRepositoryId' FROM factory_run_bindings b JOIN mastra_threads t ON t.id=b.thread_id WHERE b.work_item_id='$item' AND b.status='active'") == "$link_id" ]]
controller="/api/agent-controller/code/sessions/$session"
await_tool() {
  for ((i=0; i<$1; i++)); do
    jq -Rsc --arg name "$2" --arg outcome "$outcome" --argjson expected "${3:-$cargo_args}" '
      split("\n") | map(ltrimstr("data: ") | fromjson?) |
      (.[] | select(.type=="tool_approval_required" and .toolName==$name and
      (if $name=="factory_report_outcome" then .args.outcome==$outcome and (.args.reason|length)>0
       elif $name=="factory_apply_patch" then (.args | .patch |= rtrimstr("\n"))==$expected
       else .args==$expected end)) |
       {toolCallId,toolName,args,thread:.threadId}) //
      (last(.[] | select(.type=="agent_end")) as $end |
       (last(.[] | select(.type=="tool_end") | .result.status) // "none") as $status |
       error("Agent ended (\($end.reason)) before \($name) approval. Last tool status was \($status)."))' \
       "$lab/events" >"$lab/expected.json" || return 1
    call=$(jq -r '.toolCallId' "$lab/expected.json")
    if [[ -n $call ]]; then return; fi
    kill -0 "$stream" 2>/dev/null || break
    sleep .2
  done
  tail "$lab/app.log" >&2
  return 1
}
await_file() {
  for ((i=0; i<$1; i++)); do
    [[ -e $2 ]] && return
    sleep .1
  done
  return 1
}
listen() {
  : >"$lab/events"
  curl -fsSN --max-time 600 "$base$controller/stream" >"$lab/events" &
  stream=$!
  if [[ $publish == yes ]]; then
    await_tool "$1" factory_read_file "$(jq -cn --arg path "$file" '{path:$path}')"
  else
    await_tool "$1" "$tool"
  fi
}
answer() {
  curl -fsS "$base$path/session-rows?sort=activity&groupBy=status&owner=all&status=waiting" |
    jq -e --arg id "$session" '.matching==1 and .groups[0].key=="status:waiting"
      and (.groups[0].rows[0] | .status=="waiting" and .session.sessionId==$id)' >/dev/null
  if [[ -n $browser ]]; then
    jq -ce --arg project "$project" --arg session "$session" --argjson approved "${1:-true}" \
      'select(.thread==$session) + {$project,$session,$approved}' "$lab/expected.json" |
      browser_decision --tool-decision-fixture
    return
  fi
  post "$controller/tool-approval" "$(jq -cn --arg id "$call" --argjson approved "${1:-true}" '{toolCallId:$id,approved:$approved}')" >"$lab/tool.json"
}
disconnect() {
  kill "$stream" 2>/dev/null || true
  wait "$stream" 2>/dev/null || true
}
listen 600
first_call=$call
pinned_checkout=$(find "$lab/temp" -type f -path '*/repository/approved-tool-fixture/src/lib.rs' -print -quit)
[[ -n $pinned_checkout ]]
grep -q 'SOURCE_REVISION.*pinned-mirror' "$pinned_checkout"
grep -q 'compile_error!' "$lab/worktree/approved-tool-fixture/src/lib.rs"
disconnect
listen 25
[[ $call == "$first_call" ]]
[[ $(sql "SELECT count(*) FROM factory_open_runs WHERE ended_at IS NULL AND session_id='$session'") == 1 ]]
[[ $(sql "SELECT count(*) FROM factory_deferred_decisions WHERE status='succeeded'") == 0 ]]
answer
if [[ $publish == yes ]]; then
  await_tool 1200 factory_apply_patch "$patch_args"
  answer
  if [[ $mode != --unverified-publish ]]; then
    await_tool 1200 run_cargo_test
    first_call=$call
    answer
  fi
  await_tool 1200 factory_publish "$publish_args"
  [[ $(git -C "$lab/trusted-fixture.git" for-each-ref --count=1 "refs/heads/$branch") == "" ]]
  if [[ $mode == --revoke-publish ]]; then
    publish_call=$call
    : >"$lab/pause-ls-remote"
    answer
    await_file 300 "$lab/ls-remote-started"
    [[ $(sql "UPDATE factory_run_bindings SET status='revoked', revoked_at=now() WHERE session_id='$session' AND status='active' RETURNING id" | wc -l) == 1 ]]
    : >"$lab/release-ls-remote"
    await_sql "SELECT count(*) FROM factory_open_runs WHERE session_id='$session' AND closed_at IS NOT NULL" 1 300
    [[ -z $(git -C "$lab/trusted-fixture.git" for-each-ref --format='%(objectname)' "refs/heads/$branch") ]]
    [[ $(grep -c git-receive-pack "$lab/requests" || true) == 0 ]]
    sed -n 's/^data: *//p' "$lab/events" | jq -e -Rs --arg id "$publish_call" '
      split("\n") | map(fromjson?) as $events |
      any($events[]; .type=="tool_approval_required" and .toolName=="factory_publish" and .toolCallId==$id) and
      any($events[]; .type=="error" and .error=="No active writable repository binding") and
      any($events[]; .type=="agent_end" and .reason=="error") and
      all($events[]; .type!="tool_end" or .toolCallId!=$id or .isError==true or .result.status!="published")
    ' >/dev/null
    echo 'Passed publish revocation during ls-remote without a push.'
    exit 0
  fi
  if [[ $mode == --conflict-publish || $mode == --branch-race || $mode == --unverified-publish ]]; then
    expected=
    if [[ $mode == --conflict-publish ]]; then
      git -C "$lab/trusted-fixture.git" update-ref "refs/heads/$branch" "$mirror_revision"
      expected=$mirror_revision
    elif [[ $mode == --branch-race ]]; then
      printf '%s %s\n' "$branch" "$mirror_revision" >"$lab/create-branch-on-receive-pack"
      expected=$mirror_revision
    fi
    answer
    await_sql "SELECT count(*) FROM factory_open_runs WHERE end_reason='error' AND session_id='$session'" 1
    if [[ $mode == --branch-race ]]; then [[ -e "$lab/branch-race-created" ]]; fi
    [[ $(git -C "$lab/trusted-fixture.git" for-each-ref --format='%(objectname)' "refs/heads/$branch") == "$expected" ]]
    [[ $(grep -c git-receive-pack "$lab/requests" || true) == 0 ]]
    echo "Passed $mode without sending a push payload."
    exit 0
  fi
  if [[ $mode == --deny-publish ]]; then answer false; else answer; fi
fi
if [[ $tool == run_cargo_check ]]; then
  await_tool 600 factory_report_outcome
  [[ $(sql "SELECT stages->>0 FROM factory_board_items WHERE id='$item'") == planning ]]
  answer
fi
await_sql "SELECT status FROM factory_pending_starts" sent 600
await_sql "SELECT status FROM factory_deferred_decisions WHERE id='$decision'" succeeded
[[ -z $(find "$lab/temp" -mindepth 1 -maxdepth 1 -type d -name 'scarlett-run-*' -print -quit) ]]
disconnect
if [[ $mode == --failed-outcome ]]; then
  [[ $(sql "SELECT string_agg(end_reason,',' ORDER BY started_at) FROM factory_open_runs WHERE closed_at IS NOT NULL") == error,complete ]]
  [[ $(sql "SELECT stages->>0 FROM factory_board_items WHERE id='$item' AND metadata->'phaseOutcome'->>'outcome'='done'") == planning ]]
  [[ $(sql "SELECT status FROM factory_run_bindings WHERE session_id='$session'") == active ]]
  echo 'Passed stale outcome isolation across failed and successful attempts.'
  exit 0
fi
[[ $(sql "SELECT end_reason FROM factory_open_runs WHERE closed_at IS NOT NULL") == complete ]]
sed -n 's/^data: *//p' "$lab/events" | jq -e -Rs --arg id "$first_call" 'split("\n") | map(fromjson?) | any(.[]; .type=="tool_end" and .toolCallId==$id and .result.exit_code==0 and .result.status=="succeeded") and any(.[]; .type=="agent_end")' >/dev/null
if [[ $tool == run_cargo_check ]]; then
  [[ $(sql "SELECT status FROM factory_run_bindings WHERE session_id='$session'") == revoked ]]
  if [[ $handoff_mode == yes ]]; then
    [[ $(sql "SELECT stages->>0 FROM factory_board_items WHERE id='$item' AND metadata->'phaseOutcome'->>'outcome'='advance'") == execute ]]
    await_sql "SELECT status FROM factory_deferred_decisions WHERE work_item_id='$item' AND decision->>'skillName'='factory-build'" proposed
    if [[ $model_routing == yes ]]; then
      jq -es 'length==3 and all(.[]; .path=="/v1/responses" and .response.status==200 and .body.model=="gpt-5-mini")' "$fake_log" >/dev/null
    fi
    echo 'Passed planning handoff to the next runner with consent pending.'
    exit 0
  fi
  [[ $(sql "SELECT stages->>0 FROM factory_board_items WHERE id='$item' AND metadata->'phaseOutcome'->>'outcome'='done'") == done ]]
else
  [[ $(sql "SELECT count(*) FROM mastra_messages WHERE thread_id='$session' AND content::text LIKE '%test result: ok%'") -ge 1 ]]
fi
messages="$base$controller/threads/$session/messages"
curl -fsS "$messages" >"$lab/before.json"
jq -e --arg heading "$heading" '
  ([.messages[] | select(.role=="signal") | .content.parts[] |
    select(.type=="text" and (.text | contains($heading)) and (.text | contains("ARGUMENTS:")))] | length)==1 and
  any(.messages[] | select(.role=="assistant") | .content.parts[]; .type=="text" and (.text | length)>0)
' "$lab/before.json" >/dev/null
slice_lab_stop_app
native_env+=("SCARLETT_TURN_PROVIDER_URL=$base/unavailable-provider")
slice_lab_start_app
curl -fsS "$messages" >"$lab/after.json"
diff -u <(jq -S . "$lab/before.json") <(jq -S . "$lab/after.json")
post "$automation" "$request" >"$lab/repeated.json"
verify_session
[[ $(sql 'SELECT count(*) FROM factory_pending_starts') == 1 ]]
[[ $(sql 'SELECT count(*) FROM factory_deferred_decisions') == 1 ]]
if [[ $publish == yes ]]; then
  verify_publish
  printf 'Passed authenticated Git fetch, patch, locked test, %s and restart. lab=%s\n' "$mode" "$lab"
  exit 0
fi
if [[ $tool == run_cargo_check ]]; then
  diff -u <(jq -S . "$lab/accepted.json") <(jq -S . "$lab/repeated.json")
  printf 'Passed intake, planning, pinned checkout, Cargo check, outcome, terminal move, restart and duplicate transition. lab=%s\n' "$lab"
  exit 0
fi
sql "INSERT INTO factory_deferred_decisions
  (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
   actor, decision, status, attempts, available_at, created_at, updated_at)
  SELECT gen_random_uuid(),org_id,factory_project_id,evaluation_id,work_item_id,fixture.key,causal_chain,
    actor,jsonb_build_object('type','sendMessage','role',fixture.role,'message','Follow up.'),'pending',0,now(),now(),now()
  FROM factory_deferred_decisions
  CROSS JOIN (VALUES ('failed-follow-up','work'),('unbound-follow-up','review')) fixture(key,role)
  WHERE id='$decision'"
await_sql "SELECT status || ':' || attempts FROM factory_deferred_decisions WHERE idempotency_key='unbound-follow-up'" succeeded:1
await_sql "SELECT status || ':' || failure_code FROM factory_deferred_decisions WHERE idempotency_key='failed-follow-up'" failed:run_failed
[[ $(sql 'SELECT count(*) FROM factory_pending_starts') == 2 ]]
[[ $(sql "SELECT attempts FROM factory_pending_starts WHERE status='failed'") == 5 ]]
[[ $(sql "SELECT count(*) FROM factory_open_runs WHERE end_reason='error' AND closed_at IS NOT NULL") == 5 ]]
[[ $(sql "DELETE FROM source_control_sessions WHERE org_id='local' AND factory_project_id='$project'
  AND session_id='$session' RETURNING session_id") == "$session" ]]
curl -fsS "$messages" >"$lab/binding-only.json"
diff -u <(jq -S . "$lab/after.json") <(jq -S . "$lab/binding-only.json")
sql "UPDATE factory_pending_starts SET kickoff_key='unrelated' WHERE status='sent'
  AND org_id='local' AND factory_project_id='$project'"
code=$(curl -sS --max-time 4 -o "$lab/unowned.json" -w '%{http_code}' "$base$controller/stream")
[[ $code == 500 ]]
jq -e '.error=="Factory session ownership is unavailable."' "$lab/unowned.json" >/dev/null
printf 'Passed dispatch, approval, tool, durable reply, restart, duplicate intake, provider failure and ownership checks. lab=%s\n' "$lab"
