#!/usr/bin/env bash
# Private board-phases oracle; run only in a loopback-only disposable parity lab.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then echo "usage: $0 LAB RUST_ANYTHING FRONT_DOOR" >&2; exit 2; fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  echo 'Refusing: exact disposable parity DB opt-in and URL are required.' >&2; exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  if [[ ${interface//[[:space:]]/} != lo ]]; then
    echo 'Refusing: replay must run in a namespace with loopback as its only interface.' >&2; exit 2
  fi
done </proc/net/dev
for tool in ss psql curl jq realpath; do command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }; done
if ss -Hln 'sport = :4128' | grep -q .; then echo 'Refusing: TCP port 4128 is already occupied.' >&2; exit 2; fi
lab=$(realpath -e -- "$1"); recorder=$(realpath -e -- "$2"); candidate=$(realpath -e -- "$3")
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
recording=$(mktemp -d "${TMPDIR:-/tmp}/board-phases-oracle.XXXXXX")
for env_file in "$lab"/.env*; do
  [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || { echo 'Refusing: original lab contains a runtime env file.' >&2; exit 2; }
done
native=$recording/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native"
chmod +x "$native"
mkdir -p "$recording/home"
export PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=board-phases-private-oracle
export HOME="$recording/home"
export PORT=4128 HOST=127.0.0.1
unset FACTORY_API_KEY FACTORY_ACCESS_TOKEN OPENAI_API_KEY ANTHROPIC_API_KEY
echo "Private board phases recording: $recording"
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/board-phases-fixtures.sql"
env -i PATH="$PATH" HOME="$HOME" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY" FACTORY_STATE_SECRET="$FACTORY_STATE_SECRET" PORT=4128 HOST=127.0.0.1 setsid env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev >"$recording/original.log" 2>&1 &
server=$!
stop_server() { kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; }
trap stop_server EXIT
for ((attempt=0; attempt<600; attempt++)); do
  if curl -fsS --max-time 2 http://127.0.0.1:4128/health >/dev/null 2>&1; then break; fi
  kill -0 "$server" || { cat "$recording/original.log" >&2; exit 1; }
  sleep .2
done
listener=$(ss -Hln 'sport = :4128')
[[ -n $listener ]] || { cat "$recording/original.log" >&2; echo 'Original failed to bind TCP port 4128.' >&2; exit 1; }
base=http://127.0.0.1:4128/web/factory/projects/e3300000-0000-4000-8000-000000000001/boards/oracle/phases
curl -fsS --max-time 5 "$base" >"$recording/default.json"
jq -e '[.phases[].phase] == ["todo","doing","done"] and [.phases[].total] == [2,2,1] and .matchingTotal == 4 and .boardTotal == 4 and .phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000002" and .phases[1].cards[0].id == "e3320000-0000-4000-8000-000000000003" and [.related[].id] == ["e3320000-0000-4000-8000-000000000005"] and .relatedTotal == 1' "$recording/default.json"
curl -fsS --max-time 5 "$base?cursor=synthetic-unbound" >"$recording/cursor-ignored.json"
diff -u <(jq -S . "$recording/default.json") <(jq -S . "$recording/cursor-ignored.json")
curl -fsS --max-time 5 "$base?limit=1" >"$recording/limit-one.json"
jq -e '[.phases[].total] == [2,2,1] and ([.phases[].cards | length] == [1,1,1]) and .matchingTotal == 4 and .boardTotal == 4' "$recording/limit-one.json"
curl -fsS --max-time 5 "$base?window=todo%3A1&window=doing%3A1&limit=2&item=e3320000-0000-4000-8000-000000000001" >"$recording/window-item.json"
jq -e '[.phases[].total] == [2,2,1] and ([.phases[].cards | length] == [1,1,1]) and .item.id == "e3320000-0000-4000-8000-000000000001" and [.item.places[].phase] == ["todo","doing"] and [.item.places[].position] == [1,1] and .matchingTotal == 4' "$recording/window-item.json"
curl -fsS --max-time 5 "$base?sort=created-oldest&limit=1" >"$recording/oldest.json"
jq -e '.phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000001" and .phases[1].cards[0].id == "e3320000-0000-4000-8000-000000000001"' "$recording/oldest.json"
curl -fsS --max-time 5 "$base?sort=created-newest&limit=1" >"$recording/newest.json"
jq -e '.phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000002" and .phases[1].cards[0].id == "e3320000-0000-4000-8000-000000000003"' "$recording/newest.json"
curl -fsS --max-time 5 "$base?sort=recent-mine&limit=1" >"$recording/recent-mine.json"
jq -e '.phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000001"' "$recording/recent-mine.json"
curl -fsS --max-time 5 "$base?q=SYNTHETIC%20todo&limit=1" >"$recording/search-terms.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1 and .boardTotal == 4 and .phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000002"' "$recording/search-terms.json"
curl -fsS --max-time 5 "$base?q=%20%20" >"$recording/search-blank.json"
diff -u <(jq -S . "$recording/default.json") <(jq -S . "$recording/search-blank.json")
curl -fsS --max-time 5 "$base?q=missing-term" >"$recording/search-empty.json"
jq -e '[.phases[].total] == [0,0,0] and .matchingTotal == 0 and .boardTotal == 4 and .related == [] and .relatedTotal == 0' "$recording/search-empty.json"
curl -fsS --max-time 5 "$base?q=synthetic%20multi-stage&sort=created-oldest&window=todo%3A1&item=e3320000-0000-4000-8000-000000000001&cards=true" >"$recording/search-view.json"
jq -e '[.phases[].total] == [1,1,0] and [.phases[].cards | length] == [1,1,0] and .matchingTotal == 1 and .item.places == [{"phase":"todo","position":0},{"phase":"doing","position":0}] and .workItems[0].id == "e3320000-0000-4000-8000-000000000001"' "$recording/search-view.json"
curl -fsS --max-time 5 "$base?q=synthetic%20todo&q=missing-term&limit=1" >"$recording/search-repeated.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1' "$recording/search-repeated.json"
curl -fsS --max-time 5 "$base?q=synthetic%20todo&source=manual" >"$recording/search-manual-source.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1' "$recording/search-manual-source.json"
curl -fsS --max-time 5 "$base?q=todo%20fixture%2Fboard%2342&cards=true" >"$recording/search-linked-title.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1 and .workItems[0].id == "e3320000-0000-4000-8000-000000000002" and .workItems[0].workItem.sources == [] and [.related[].id] == ["e3320000-0000-4000-8000-000000000005"]' "$recording/search-linked-title.json"
curl -fsS --max-time 5 "$base?q=https%3A%2F%2Fgithub.com%2Ffixture%2Fboard%2Fpull%2F42" >"$recording/search-linked-url.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1' "$recording/search-linked-url.json"
curl -fsS --max-time 5 "$base?q=done%20fixture%2Fboard%2342" >"$recording/search-linked-unrelated.json"
jq -e '.matchingTotal == 0' "$recording/search-linked-unrelated.json"
curl -fsS --max-time 5 "$base?label=Bug&cards=true" >"$recording/label.json"
jq -e '[.phases[].total] == [2,1,0] and .matchingTotal == 2 and .boardTotal == 4 and [.workItems[].id] == ["e3320000-0000-4000-8000-000000000002","e3320000-0000-4000-8000-000000000001","e3320000-0000-4000-8000-000000000005"]' "$recording/label.json"
curl -fsS --max-time 5 "$base?label=Bug&q=todo&cards=true" >"$recording/label-search.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1 and .boardTotal == 4 and .phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000002" and .workItems[0].id == "e3320000-0000-4000-8000-000000000002"' "$recording/label-search.json"
curl -fsS --max-time 5 "$base?label=Bug&label=Urgent&cards=true" >"$recording/labels-and.json"
jq -e '[.phases[].total] == [1,1,0] and .matchingTotal == 1 and .boardTotal == 4 and .phases[0].cards[0].id == "e3320000-0000-4000-8000-000000000001"' "$recording/labels-and.json"
curl -fsS --max-time 5 "$base?label=caf%C3%A9" >"$recording/label-unicode.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1 and .boardTotal == 4' "$recording/label-unicode.json"
curl -fsS --max-time 5 "$base?label=bug" >"$recording/label-case-mismatch.json"
jq -e '[.phases[].total] == [0,0,0] and .matchingTotal == 0 and .boardTotal == 4 and .related == [] and .relatedTotal == 0' "$recording/label-case-mismatch.json"
curl -fsS --max-time 5 "$base?source=linear" >"$recording/source-linear.json"
jq -e '[.phases[].total] == [1,1,0] and .matchingTotal == 1 and .boardTotal == 4' "$recording/source-linear.json"
curl -fsS --max-time 5 "$base?source=incidentio" >"$recording/source-incidentio.json"
jq -e '[.phases[].total] == [0,0,1] and .matchingTotal == 1 and .boardTotal == 4' "$recording/source-incidentio.json"
curl -fsS --max-time 5 "$base?source=unknown" >"$recording/source-unknown.json"
jq -e '[.phases[].total] == [0,0,0] and .matchingTotal == 0 and .boardTotal == 4' "$recording/source-unknown.json"
curl -fsS --max-time 5 "$base?linearProject=linear-project-alpha" >"$recording/project-alpha.json"
jq -e '[.phases[].total] == [1,1,0] and .matchingTotal == 1 and .boardTotal == 4' "$recording/project-alpha.json"
curl -fsS --max-time 5 "$base?linearProject=delivery-context-alpha" >"$recording/project-delivery-context.json"
jq -e '[.phases[].total] == [0,0,0] and .matchingTotal == 0 and .boardTotal == 4' "$recording/project-delivery-context.json"
curl -fsS --max-time 5 "$base?source=github&source=linear&linearProject=linear-project-alpha" >"$recording/source-project-mixed.json"
jq -e '[.phases[].total] == [1,2,0] and .matchingTotal == 2 and .boardTotal == 4' "$recording/source-project-mixed.json"
curl -fsS --max-time 5 "$base?source=linear&linearProject=linear-project-alpha&label=Linear&q=multi-stage" >"$recording/source-project-label-search.json"
jq -e '[.phases[].total] == [1,1,0] and .matchingTotal == 1 and .boardTotal == 4' "$recording/source-project-label-search.json"
curl -fsS --max-time 5 "$base?source=manual&label=Bug&q=Synthetic%20todo" >"$recording/source-label-search.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1 and .boardTotal == 4' "$recording/source-label-search.json"
curl -fsS --max-time 5 "$base?source=pull-request" >"$recording/source-pull-request.json"
jq -e '[.phases[].total] == [1,0,0] and .matchingTotal == 1 and .boardTotal == 4' "$recording/source-pull-request.json"
curl -fsS --max-time 5 "$base?source=pull-request&source=github" >"$recording/source-pull-request-github-peer.json"
jq -e '[.phases[].total] == [1,1,0] and .matchingTotal == 2 and .boardTotal == 4' "$recording/source-pull-request-github-peer.json"
curl -fsS --max-time 5 "$base?pullRequest=with" >"$recording/pull-request-with.json"
jq -e '.matchingTotal == 1 and [.phases[0].cards[].id] == ["e3320000-0000-4000-8000-000000000002"]' "$recording/pull-request-with.json"
curl -fsS --max-time 5 "$base?pullRequest=without" >"$recording/pull-request-without.json"
jq -e '.matchingTotal == 3 and [.phases[].total] == [1,2,1]' "$recording/pull-request-without.json"
trust_base="${base%/oracle/phases}/trust-oracle/phases"
curl -fsS --max-time 5 "$trust_base?trust=trusted" >"$recording/trust-true.json"
jq -e '.boardTotal == 3 and [.phases[0].cards[].id] == ["e3320000-0000-4000-8000-000000000006"]' "$recording/trust-true.json"
curl -fsS --max-time 5 "$trust_base?trust=untrusted" >"$recording/trust-false-or-missing.json"
jq -e '.boardTotal == 3 and [.phases[0].cards[].id] == ["e3320000-0000-4000-8000-000000000008","e3320000-0000-4000-8000-000000000007"]' "$recording/trust-false-or-missing.json"
curl -fsS --max-time 5 "$trust_base?pullRequest=with&trust=untrusted&source=github&q=fixture" >"$recording/trust-pr-source-search.json"
jq -e '.matchingTotal == 1 and [.phases[0].cards[].id] == ["e3320000-0000-4000-8000-000000000007"]' "$recording/trust-pr-source-search.json"
people_base="${base%/oracle/phases}/people-oracle/phases"
curl -fsS --max-time 5 "$people_base?author=github%3Aalice" >"$recording/people-author-case.json"
jq -e '.matchingTotal == 2 and ([.phases[].cards[].id] | sort) == ["e3350000-0000-4000-8000-000000000001","e3350000-0000-4000-8000-000000000002"]' "$recording/people-author-case.json"
curl -fsS --max-time 5 "$people_base?author=github%3AAlice" >"$recording/people-provider-pick-case.json"
jq -e '.matchingTotal == 0' "$recording/people-provider-pick-case.json"
curl -fsS --max-time 5 "$people_base?author=factory%3ALocalUser" >"$recording/people-manual-author.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000004"]' "$recording/people-manual-author.json"
curl -fsS --max-time 5 "$people_base?assignee=github%3Abob&assignee=github%3Acasey" >"$recording/people-assignee-or.json"
jq -e '.matchingTotal == 2 and ([.phases[].cards[].id] | sort) == ["e3350000-0000-4000-8000-000000000001","e3350000-0000-4000-8000-000000000002"]' "$recording/people-assignee-or.json"
curl -fsS --max-time 5 "$people_base?assignee=linear%3Alin%20assignee" >"$recording/people-linear-assignee.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000003"]' "$recording/people-linear-assignee.json"
curl -fsS --max-time 5 "$people_base?assignee=linear%3Aignored%20assignee" >"$recording/people-linear-assignee-fallback.json"
jq -e '.matchingTotal == 0 and [.phases[].total] == [0,0]' "$recording/people-linear-assignee-fallback.json"
curl -fsS --max-time 5 "$people_base?reviewer=github%3Adana" >"$recording/people-reviewer.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000001"]' "$recording/people-reviewer.json"
curl -fsS --max-time 5 "$people_base?reviewer=github%3Aghost" >"$recording/people-attached-reviewer.json"
jq -e '.matchingTotal == 0 and [.phases[].total] == [0,0]' "$recording/people-attached-reviewer.json"
curl -fsS --max-time 5 "$people_base?teammate=github%3Aalice&teammate=github%3Adana" >"$recording/people-teammate-or.json"
jq -e '.matchingTotal == 2 and ([.phases[].cards[].id] | sort) == ["e3350000-0000-4000-8000-000000000001","e3350000-0000-4000-8000-000000000002"]' "$recording/people-teammate-or.json"
curl -fsS --max-time 5 "$people_base?author=github%3Aalice&reviewer=github%3Adana" >"$recording/people-fields-and.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000001"]' "$recording/people-fields-and.json"
curl -fsS --max-time 5 "$people_base?author=github%3Aalice&reviewer=github%3Aghost" >"$recording/people-fields-and-empty.json"
jq -e '.matchingTotal == 0 and [.phases[].total] == [0,0]' "$recording/people-fields-and-empty.json"
curl -fsS --max-time 5 "$people_base?worked=factory%3AEve" >"$recording/people-stage-exited-by.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000001"]' "$recording/people-stage-exited-by.json"
curl -fsS --max-time 5 "$people_base?worked=factory%3AFrank" >"$recording/people-session-started-by.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000001"]' "$recording/people-session-started-by.json"
index=0
for actor in system automation factory factory-rule-dispatcher factory-tool-result-rule agent%3Aworker github%3Abot factory-project%3Abot; do
  index=$((index + 1))
  response="$recording/people-automation-$index.json"
  curl -fsS --max-time 5 "$people_base?worked=factory%3A$actor" >"$response"
  jq -e '.matchingTotal == 0 and [.phases[].total] == [0,0]' "$response"
done
curl -fsS --max-time 5 "$people_base?worked=factory%3ALocalUser" >"$recording/people-factory-case-exact.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000004"]' "$recording/people-factory-case-exact.json"
curl -fsS --max-time 5 "$people_base?worked=factory%3Alocaluser" >"$recording/people-factory-case-mismatch.json"
jq -e '.matchingTotal == 0 and [.phases[].total] == [0,0]' "$recording/people-factory-case-mismatch.json"
curl -fsS --max-time 5 "$people_base?author=linear%3Alin%20creator" >"$recording/people-linear-creator.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000003"]' "$recording/people-linear-creator.json"
curl -fsS --max-time 5 "$people_base?author=linear%3Aignored%20creator" >"$recording/people-linear-creator-fallback.json"
jq -e '.matchingTotal == 0 and [.phases[].total] == [0,0]' "$recording/people-linear-creator-fallback.json"
curl -fsS --max-time 5 "$people_base?teammate=github%3Adana&source=github&label=People&pullRequest=with&trust=trusted&q=primary&window=todo%3A1&item=e3350000-0000-4000-8000-000000000001" >"$recording/people-mixed-pinned.json"
jq -e '.matchingTotal == 1 and [.phases[].cards[].id] == ["e3350000-0000-4000-8000-000000000001"] and .item.id == "e3350000-0000-4000-8000-000000000001" and [.item.places[].phase] == ["todo"]' "$recording/people-mixed-pinned.json"
curl -fsS --max-time 5 "$people_base?teammate=github%3Aghost" >"$recording/people-teammate-empty.json"
jq -e '.matchingTotal == 0 and [.phases[].total] == [0,0]' "$recording/people-teammate-empty.json"
for field in teammate author assignee reviewer worked; do
  status=$(curl -sS -o /dev/null -w '%{http_code}' "$people_base?$field=")
  [[ $status == 400 ]] || { echo "empty $field returned $status, expected 400" >&2; exit 1; }
done
record_people_input() {
  local name=$1 query=$2
  jq -nc --arg name "$name" --arg path "${people_base#http://127.0.0.1:4128}?$query" \
    '{name:$name,method:"GET",path:$path}' >>"$recording/dynamic-inputs.jsonl"
}
people_512=$(printf '%512s' '' | tr ' ' x)
people_513="${people_512}x"
for field in teammate author assignee reviewer worked; do
  status=$(curl -sS -o /dev/null -w '%{http_code}' --get --data-urlencode "$field=$people_512" "$people_base")
  [[ $status == 200 ]] || { echo "512-code-point $field returned $status, expected 200" >&2; exit 1; }
  record_people_input "people-$field-512-code-points" "$field=$people_512"
  status=$(curl -sS -o /dev/null -w '%{http_code}' --get --data-urlencode "$field=$people_513" "$people_base")
  [[ $status == 400 ]] || { echo "513-code-point $field returned $status, expected 400" >&2; exit 1; }
  record_people_input "people-$field-513-code-points" "$field=$people_513"
  for count in 100 101; do
    query=
    for ((index=0; index<count; index++)); do
      [[ -z $query ]] || query+='&'
      query+="$field=github%3Amissing"
    done
    status=$(curl -sS -o /dev/null -w '%{http_code}' "$people_base?$query")
    expected=200
    [[ $count == 100 ]] || expected=400
    [[ $status == "$expected" ]] || { echo "$count-value $field returned $status, expected $expected" >&2; exit 1; }
    record_people_input "people-$field-$count-repeated-values" "$query"
  done
done
q_100=$(printf '😀%.0s' {1..100})
q_101=$(printf '😀%.0s' {1..101})
q_200=$(printf '😀%.0s' {1..200})
q_201=$(printf '😀%.0s' {1..201})
ascii_200=$(printf '%200s' '' | tr ' ' x)
ascii_201=$(printf '%201s' '' | tr ' ' x)
record_search_input() {
  local name=$1 query=$2 encoded path
  encoded=$(printf '%s' "$query" | jq -sRr @uri)
  path="${base#http://127.0.0.1:4128}?q=$encoded"
  jq -nc --arg name "$name" --arg path "$path" '{name:$name,method:"GET",path:$path}' >>"$recording/dynamic-inputs.jsonl"
}
for query in "$q_100" "$q_101" "$q_200" "$ascii_200"; do
  status=$(curl -sS -o /dev/null -w '%{http_code}' --get --data-urlencode "q=$query" "$base")
  [[ $status == 200 ]] || { echo "200-or-less-code-point q returned $status, expected 200" >&2; exit 1; }
done
record_search_input phase-search-100-astral-code-points "$q_100"
record_search_input phase-search-101-astral-code-points "$q_101"
record_search_input phase-search-200-astral-code-points "$q_200"
record_search_input phase-search-200-ascii-code-points "$ascii_200"
for query in "$q_201" "$ascii_201"; do
  status=$(curl -sS -o /dev/null -w '%{http_code}' --get --data-urlencode "q=$query" "$base")
  [[ $status == 400 ]] || { echo "over-limit q returned $status, expected 400" >&2; exit 1; }
done

for count in 512 513; do
  label=$(printf '😀%.0s' $(seq "$count"))
  expected=200
  [[ $count == 512 ]] || expected=400
  status=$(curl -sS -o /dev/null -w '%{http_code}' --get --data-urlencode "label=$label" "$base")
  [[ $status == "$expected" ]] || { echo "$count-code-point label returned $status, expected $expected" >&2; exit 1; }
  encoded=$(printf '%s' "$label" | jq -sRr @uri)
  jq -nc --arg name "phase-label-$count-astral-code-points" \
    --arg path "${base#http://127.0.0.1:4128}?label=$encoded" \
    '{name:$name,method:"GET",path:$path}' >>"$recording/dynamic-inputs.jsonl"
done
record_search_input phase-search-201-astral-code-points "$q_201"
record_search_input phase-search-201-ascii-code-points "$ascii_201"
etag=$(curl -sS -D - -o /dev/null "$base" | awk 'BEGIN{IGNORECASE=1} /^ETag:/ {sub("\\r$", ""); print $2}')
[[ -n $etag ]] || { echo 'Original did not return an ETag.' >&2; exit 1; }
body_etag=$(curl -sS -D - -o "$recording/cards.json" "$base?cards=true" | awk 'BEGIN{IGNORECASE=1} /^ETag:/ {sub("\\r$", ""); print $2}')
[[ -n $body_etag && $body_etag == *'.bodies"' ]] || { echo 'cards=true did not return the named-body ETag variant.' >&2; exit 1; }
jq -e '(.workItems | length == 5) and (.workItems[-1].id == .related[0].id and .workItems[-1].version == .related[0].version)' "$recording/cards.json"
jq -nc --arg etag "$etag" \
  '{name:"phase-same-view-etag-304",method:"GET",path:"/web/factory/projects/e3300000-0000-4000-8000-000000000001/boards/oracle/phases",headers:{"If-None-Match":$etag}}' \
  >>"$recording/dynamic-inputs.jsonl"
jq -nc --arg etag "$etag" \
  '{name:"phase-different-view-etag-200",method:"GET",path:"/web/factory/projects/e3300000-0000-4000-8000-000000000001/boards/oracle/phases?sort=created-oldest",headers:{"If-None-Match":$etag}}' \
  >>"$recording/dynamic-inputs.jsonl"
jq -nc --arg etag "$body_etag" \
  '{name:"phase-cards-etag-304",method:"GET",path:"/web/factory/projects/e3300000-0000-4000-8000-000000000001/boards/oracle/phases?cards=true",headers:{"If-None-Match":$etag}}' \
  >>"$recording/dynamic-inputs.jsonl"
status=$(curl -sS -o /dev/null -w '%{http_code}' -H "If-None-Match: $etag" "$base")
[[ $status == 304 ]] || { echo "same-view If-None-Match returned $status, expected 304" >&2; exit 1; }
status=$(curl -sS -o "$recording/sort-changed.json" -w '%{http_code}' -H "If-None-Match: $etag" "$base?sort=created-oldest")
[[ $status == 200 ]] || { echo "different-view If-None-Match returned $status, expected 200" >&2; exit 1; }
changed_etag=$(curl -sS -D - -o /dev/null -H "If-None-Match: $etag" "$base?sort=created-oldest" | awk 'BEGIN{IGNORECASE=1} /^ETag:/ {sub("\\r$", ""); print $2}')
[[ -n $changed_etag && $changed_etag != "$etag" ]] || { echo 'ETag was not bound to the query view.' >&2; exit 1; }
search_etag=$(curl -sS -D - -o /dev/null "$base?q=synthetic%20todo" | awk 'BEGIN{IGNORECASE=1} /^ETag:/ {sub("\\r$", ""); print $2}')
[[ -n $search_etag && $search_etag != "$etag" ]] || { echo 'ETag was not bound to the search view.' >&2; exit 1; }
status=$(curl -sS -o /dev/null -w '%{http_code}' -H "If-None-Match: $etag" "$base?q=synthetic%20todo")
[[ $status == 200 ]] || { echo "different search If-None-Match returned $status, expected 200" >&2; exit 1; }
status=$(curl -sS -o /dev/null -w '%{http_code}' -H "If-None-Match: $search_etag" "$base?q=synthetic%20todo")
[[ $status == 304 ]] || { echo "same search If-None-Match returned $status, expected 304" >&2; exit 1; }
for variant in search-same-304 search-different-200; do
  conditional_etag=$search_etag
  [[ $variant != search-different-200 ]] || conditional_etag=$etag
  jq -nc --arg name "phase-$variant-etag" --arg etag "$conditional_etag" \
    --arg path "${base#http://127.0.0.1:4128}?q=synthetic%20todo" \
    '{name:$name,method:"GET",path:$path,headers:{"If-None-Match":$etag}}' \
    >>"$recording/dynamic-inputs.jsonl"
done
for path in '?sort=earliest' '?window=todo%3A0' '?item=not-a-uuid' '?cards=false'; do
  status=$(curl -sS -o /dev/null -w '%{http_code}' "$base$path")
  [[ $status == 400 ]] || { echo "invalid phase query $path returned $status, expected 400" >&2; exit 1; }
done
status=$(curl -sS -o /dev/null -w '%{http_code}' "${base%/oracle/phases}/missing/phases")
[[ $status == 404 ]] || { echo "unknown board returned $status, expected 404" >&2; exit 1; }
status=$(curl -sS -o /dev/null -w '%{http_code}' http://127.0.0.1:4128/web/factory/projects/e3300000-0000-4000-8000-000000000099/boards/oracle/phases)
[[ $status == 404 ]] || { echo "unknown project returned $status, expected 404" >&2; exit 1; }
stop_server
trap - EXIT
cat "$source_dir/board-phases-inputs.jsonl" "$recording/dynamic-inputs.jsonl" >"$recording/all-inputs.jsonl"
env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY="$FACTORY_CREDENTIAL_ENCRYPTION_KEY" FACTORY_STATE_SECRET="$FACTORY_STATE_SECRET" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory PORT=4128 HOST=127.0.0.1 "$recorder" app record "$recording" --name board-phases --http --no-traps --inputs "$recording/all-inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
"$recorder" app replay "$recording" --build "$native" --json >"$recording/replay.json" || { cat "$recording/replay.json"; exit 1; }
expected=$(wc -l < "$recording/all-inputs.jsonl")
recorded=$(find -L "$recording/rust/app-cases" -name '*.toml' | wc -l)
[[ $expected -gt 0 && $recorded == "$expected" ]] || { echo "recorded $recorded case files, expected $expected inputs" >&2; exit 1; }
[[ $(jq -e --argjson n "$expected" '.passed == $n and .total == $n and .fallback.names == []' "$recording/replay.json") == true ]]
printf 'PASS: %s exact board phase recordings, zero fallback with Node off PATH. %s\n' "$expected" "$recording"
