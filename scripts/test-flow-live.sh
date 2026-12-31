#!/usr/bin/env bash
set -euo pipefail
umask 077
source "$(dirname -- "${BASH_SOURCE[0]}")/native-database-url.sh"

(( $# == 6 || $# == 7 )) || die 'Usage: test-flow-live.sh REPOSITORY BASE_SHA HEAD_SHA CHANGED_RUST_FILE TITANIA_CHECK JUDGE_TOOLS [PRIVATE_BUILD_DIRECTORY]'
(( EUID != 0 )) || die 'Run the live gate as an unprivileged worker'
[[ ${SCARLETT_TEST_DISPOSABLE_DB:-} == yes ]] || die 'Set SCARLETT_TEST_DISPOSABLE_DB=yes for an isolated PostgreSQL 18 lab'
url=${SCARLETT_PG_WORKFLOW_TEST_URL:?set the workflow lab PostgreSQL URL}
[[ $url =~ ^postgres(ql)?://([^/?#@]+@)?(127\.0\.0\.1|localhost|\[::1\])(:[0-9]+)?/[a-zA-Z0-9_-]+$ ]] || die 'Only a loopback PostgreSQL lab without query parameters is supported'
[[ ${SCARLETT_FLOW_ROUTER_URL:-} =~ ^http://127\.0\.0\.1:[0-9]+/v1$ ]] || die 'Set SCARLETT_FLOW_ROUTER_URL to a local Scarlett model router at http://127.0.0.1:PORT/v1'
flow=${SCARLETT_FLOW_BIN:-scarlett-flow}
for tool in "$flow" psql jq timeout git; do
  command -v "$tool" >/dev/null || die "Missing $tool"
done
repo=$(realpath -e -- "$1")
base=$2 head=$3 file=$4
for id in "$base" "$head"; do
  [[ $id =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || die 'Use full lowercase commit IDs'
done
[[ $head != "$base" && ${#base} == ${#head} ]] || die 'Choose a distinct base and candidate from the same repository'
[[ $file =~ ^[[:alnum:]_][[:alnum:]_./-]*\.rs$ && $file != *..* ]] || die 'Choose a changed Rust file relative to the repository'
judge=(--judge "$5" --judge-base "$base" --judge-tools "$6")
deadline=900
if (( $# == 7 )); then
  deadline=3000
  judge+=(--judge-scratch "$7" --judge-timeout-secs "$deadline")
fi

DATABASE_URL=$url
load_database_url ''
admin=${database_url%/*}/postgres
database_url=$admin
[[ $(sql -c 'SHOW server_version_num') == 18???? ]] || die 'The live gate requires PostgreSQL 18'
work=$(mktemp -d /tmp/scarlett-live.XXXXXXXX)
created=''
children=()
cleanup() {
  local pid
  for pid in "${children[@]}"; do kill -TERM "$pid" 2>/dev/null || :; done
  for pid in "${children[@]}"; do wait "$pid" || :; done
  rm -rf -- "$work"
  if [[ -n $created ]]; then
    database_url=$admin
    sql -c "DROP DATABASE $created WITH (FORCE)" || die 'Could not remove the disposable gate database'
  fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
export GIT_NO_REPLACE_OBJECTS=1 GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ALLOW_PROTOCOL=file
format=sha1
if (( ${#head} == 64 )); then format=sha256; fi
git init --quiet --template= --object-format="$format" "$work/source"
git -C "$work/source" fetch -q --update-shallow --no-tags --no-recurse-submodules "$repo" "$base" "$head"
git -C "$work/source" merge-base --is-ancestor "$base" "$head" || die 'Base is not an ancestor of the candidate'
git -C "$work/source" checkout -q --detach "$head"
cat >"$work/review.yaml" <<YAML
name: verified-change
nodes:
  inspect:
    run: |
      set -eu
      if printenv DATABASE_URL >/dev/null; then exit 17; fi
      test "\$(git --no-replace-objects rev-parse HEAD)" = $head
      git --no-replace-objects diff --no-ext-diff --no-textconv $base $head -- '$file' | head -c 5000 > /tmp/change
      test -s /tmp/change
      cat /tmp/change
    next: assess
  assess:
    if: '\${{ success() }}'
    step: model
    config:
      model: ai-deals/auto
      system: Identify one boundary case to test in this Rust change. Reply in one short sentence.
      prompt: '\${{ input.stdout }}'
    next: gate
  gate:
    if: '\${{ success() }}'
    step: judge
    config: {commit: '$head'}
YAML
printf '{}\n' >"$work/context.json"
db=scarlett_live_$(tr -d '-' </proc/sys/kernel/random/uuid)
interrupted=''
trap 'interrupted=yes' INT TERM
sql -c "CREATE DATABASE $db"
created=$db
trap 'exit 130' INT TERM
[[ -z $interrupted ]] || exit 130
database_url=${admin%/*}/$db
export DATABASE_URL=${url%/*}/$db SCARLETT_FLOW_ROUTER_TOKEN=local
export SCARLETT_SANDBOX_TMPFS_LIMIT_BYTES=${SCARLETT_SANDBOX_TMPFS_LIMIT_BYTES:-1073741824}
"$flow" install >/dev/null
sql -c "INSERT INTO flow.budget(project_id,ceiling) VALUES ('verification',1)"
start() {
  "$flow" start --approved --key "$head" --project verification --yaml "$work/review.yaml" \
    --context "$work/context.json" | jq -er .run
}
run=$(start)
[[ $(start) == "$run" ]] || die 'Repeated start created a second run'
"$flow" serve --owner gate-owner --machine gate --model-cost-microusd 1 >/dev/null &
children+=("$!")
"$flow" worker --owner gate-worker --machine gate --jobs 2 --model --root "$work/spaces" \
  --source "$work/source" "${judge[@]}" >/dev/null &
children+=("$!")
timeout "$((deadline + 350))" psql -XwqAt --dbname="$database_url" -v ON_ERROR_STOP=1 >/dev/null <<'SQL' &
SELECT 1 FROM flow.run WHERE status = 'running'
UNION ALL SELECT 1 FROM flow.scope WHERE state NOT IN ('released','failed')
\watch i=1 m=1
SQL
watcher=$!
children+=("$watcher")
wait -n -p finished "${children[@]}" || die 'A worker stopped or the release deadline expired'
[[ $finished == "$watcher" ]] || die 'A worker stopped before the run finished'
children=("${children[@]:0:2}")
[[ $(start) == "$run" ]] || die 'A completed start was repeated'
target=(--project verification --run "$run")
"$flow" show "${target[@]}" >"$work/run.json"
jq -c '{run_id,status,errors,history_error,steps:[.outcomes[] | {node,status,class}],judge:.outcomes[2].output}' "$work/run.json"
"$flow" compare "${target[@]}" --yaml "$work/review.yaml" | jq -e '.matched == true' >/dev/null
[[ $(sql -c "SELECT string_agg(queue || ':' || state || ':' || claim_no, ',' ORDER BY firing) FROM flow.step") == 'sandbox:done:1,model:done:1,judge:done:1' ]] || die 'Expected one completed claim per step'
[[ $(sql -c 'SELECT count(*) FROM flow.model_receipt WHERE outcome IS NOT NULL') == 1 ]] || die 'Expected a single model receipt'
[[ $(sql -c 'SELECT ceiling,spent,reserved FROM flow.budget') == '1|1|0' ]] || die 'Model reservation was not settled exactly once'
[[ $(sql -c "SELECT count(*) FROM flow.scope WHERE state <> 'released'") == 0 ]] || die 'Workspace was not released'
jq -e --arg base "$base" --arg head "$head" '
  .status == "success" and .errors == [] and .history_error == null and .cost_microusd == 1
  and [.outcomes[].status] == ["success","success","success"]
  and (.outcomes[1].output | type == "string" and test("\\S"))
  and (.outcomes[2].output | .variant == "Pass" and .code == 0 and .base == $base and .commit == $head
    and .receipt.scope == "Release" and (.receipt.lanes | length == 10 and all(.clean == true)))
' "$work/run.json" >/dev/null || die 'No complete passing Titania release receipt for this change'
