#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3 && $# != 4)); then
  printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR [--generated]\n' "${0##*/}" >&2
  exit 2
fi
mode=${4:-manual}
[[ $mode == manual || $mode == --generated ]] || { printf 'Unknown mode: %s\n' "$mode" >&2; exit 2; }
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Use the disposable Scarlett parity database.\n' >&2; exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  [[ ${interface//[[:space:]]/} == lo ]] || {
    printf 'Run the session-title replay with only loopback networking.\n' >&2; exit 2;
  }
done </proc/net/dev
for tool in jq psql realpath curl setsid; do
  command -v "$tool" >/dev/null || { printf 'Missing %s\n' "$tool" >&2; exit 2; }
done
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
[[ -x $lab/node_modules/.bin/mastra ]] || { printf 'Installed original lab dependencies missing.\n' >&2; exit 2; }
for env_file in "$lab"/.env*; do
  [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || {
    printf 'Refusing runtime env file in original lab.\n' >&2; exit 2;
  }
done
root=$(mktemp -d "${TMPDIR:-/tmp}/session-title-replay.XXXXXX")
mkdir -p "$root/home"
printf 'Session title replay: %s\n' "$root"
fake_server=''
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=${PGPORT:-54339} PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=session-title-private-oracle HOME="$root/home" MASTRA_TELEMETRY_DISABLED=1
export GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token
unset GH_TOKEN GITHUB_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN FACTORY_API_KEY FACTORY_ACCESS_TOKEN
unset OPENAI_API_KEY ANTHROPIC_API_KEY
cleanup() {
  [[ -z ${fake_server:-} ]] || kill -TERM -- "-$fake_server" 2>/dev/null || true
  pg -c 'DROP TRIGGER IF EXISTS parity_title_fail_session_update ON source_control_sessions; DROP FUNCTION IF EXISTS parity_title_fail_session_update()' >/dev/null 2>&1 || true
}
trap cleanup EXIT
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
main=parity-title-main
wide=parity-title-wide
trim=parity-title-trim
private=parity-title-private
legacy=parity-title-legacy
unicode_title="$(printf 'A\302\205B C '; printf '😀%.0s' {1..74})"
make_inputs() {
  local out=$1
  : >"$out"
  add() { jq -cn --arg name "$1" --arg path "/web/user-sessions/$2/title" --arg body "$3" \
    '{name:$name,method:"PUT",path:$path,body:$body,headers:{"Content-Type":"application/json",accept:"application/json"}}' >>"$out"; }
  add malformed-json "$main" '{'
  add missing-title "$main" '{}'
  add non-string-title "$main" '{"title":42}'
  add blank-bom-title "$main" '{"title":" \uFEFF\t"}'
  add missing-title-before-foreign-owner parity-title-other-user '{}'
  add blank-title-before-foreign-org parity-title-other-org '{"title":"\uFEFF\u00a0"}'
  add wrong-user parity-title-other-user '{"title":"Denied"}'
  add wrong-org parity-title-other-org '{"title":"Denied"}'
  add missing-session parity-title-unknown '{"title":"Denied"}'
  add no-conversation parity-title-no-thread '{"title":"Denied"}'
  add unicode-whitespace-and-astral "$main" \
    "$(printf '{"title":" \\uFEFFA\\u0085B\\u00a0 C\\t%s"}' "$(printf '😀%.0s' {1..82})")"
  add eighty-astral "$wide" "$(jq -cn --arg title "$(printf '😀%.0s' {1..82})" '{title:$title}')"
  add trim-after-eightieth-codepoint "$trim" "$(jq -cn --arg title "$(printf '😀%.0s' {1..79}) X" '{title:$title}')"
  add private-legacy-stamp "$private" '{"title":"Private legacy accepted"}'
  add historical-run-resource "$legacy" '{"title":"Historical run accepted"}'
  add late-session-row-failure parity-title-late-failure '{"title":"Late failure thread title"}'
}
make_inputs "$root/inputs.jsonl"
load_fixture() { psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-title-fixtures.sql"; }
run_generated() {
  local kind=$1 wire="$source_dir/../factory-turn/tests/fixtures/$2"
  local log="$root/$kind.jsonl" script="$root/$kind-script.json" provider model
  model=$(jq -er .body.model "$wire")
  provider=$("$source_dir/build-fake-provider.sh")
  jq '(if .path == "/v1/messages" then {"x-api-key":"oracle","anthropic-version":"2023-06-01"}
      else {"authorization":"Bearer oracle"} end) as $expected |
      [range(3) as $i | {kind:"text",expectHeaders:$expected,text:(.response.output[0].content[0].text // .response.content[0].text)}]' "$wire" >"$script"
  setsid env -i PATH="$PATH" HOME="$root/home" FAKE_PROVIDER_PORT=4131 \
    FAKE_PROVIDER_LOG="$log" FAKE_PROVIDER_SCRIPT="$script" "$provider" >"$root/$kind.log" 2>&1 &
  fake_server=$!
  curl -fsS --retry 15 --retry-connrefused --retry-delay 1 --max-time 2 http://127.0.0.1:4131/health >/dev/null
  export OPENAI_API_KEY=environment-only OPENAI_BASE_URL=http://127.0.0.1:4131/v1
  export ANTHROPIC_API_KEY=environment-only ANTHROPIC_BASE_URL=http://127.0.0.1:4131/v1
  local profile stage recording http report
  for profile in personal missing; do
    recording="$root/$kind-$profile"
    mkdir -p "$recording"
    http="$recording/rust/app-cases/http"
    report="$root/$kind-$profile.json"
    for stage in original native; do
      load_fixture
      pg -v provider="$kind" -v observer="$kind/$model" <<'SQL'
UPDATE memory_settings SET observer_model_id=:'observer' WHERE id='76700000-0000-4000-8000-000000000001';
UPDATE model_provider_credentials SET provider=:'provider' WHERE id='76800000-0000-4000-8000-000000000001';
SQL
      if [[ $profile == missing ]]; then
        pg -c "DELETE FROM model_provider_credentials WHERE id='76800000-0000-4000-8000-000000000001'"
      fi
      if [[ $stage == original ]]; then
        PORT=4137 "$recorder" app record "$recording" --name "session-title-$kind-$profile" --http --no-traps \
          --inputs "$source_dir/session-title-generated-inputs.jsonl" --ready 'GET /health' --ready-timeout 60 -- \
          env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
      else
        "$recorder" app replay "$recording" --build "$wrapper" --json >"$report" || { cat "$report"; return 1; }
        jq -e '.passed == .total and .total == 5 and .fallback.names == []' "$report" >/dev/null
      fi
      if [[ $profile == personal ]]; then
        grep -Fxq 'status = 200' "$http/generated-title.toml"
        jq -e '.title == "Generated title from fixture"' "$http/generated-title.body" >/dev/null
        [[ $(pg -c "SELECT title FROM source_control_sessions WHERE session_id='parity-title-generated'") == 'Generated title from fixture' ]]
        [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-generated'") == $'Generated   title\nfrom fixture' ]]
        [[ $(pg -c "SELECT metadata->>'titlePinned' FROM mastra_threads WHERE id='parity-title-generated'") == 'false' ]]
        if [[ $stage == original ]]; then [[ $(wc -l <"$log") == 2 ]]; fi
      else
        grep -Fxq 'status = 500' "$http/generated-title.toml"
        jq -e '.error | contains("personal credentials only")' "$http/generated-title.body" >/dev/null
        [[ $(pg -c "SELECT title FROM source_control_sessions WHERE session_id='parity-title-generated'") == 'Generated before' ]]
        [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-generated'") == 'Generated thread before' ]]
      fi
    done
    jq -es --slurpfile wire "$wire" 'length == 3 and (map(.userAgent) | unique | length == 1) and all(.[]; {method,path,body} == ($wire[0] | {method,path,body}))' "$log" >/dev/null
  done
  kill -TERM -- "-$fake_server"
  wait "$fake_server" || true
  fake_server=''
  printf 'PASS %s generated titles, ownership, unavailable conversations, personal credentials and exact provider requests\n' "$kind"
}
snapshot() {
  pg -F $'\t' <<'SQL'
SELECT 'sessions', jsonb_agg(
  CASE WHEN s.session_id IN ('parity-title-main','parity-title-wide','parity-title-trim',
                            'parity-title-private','parity-title-legacy')
       THEN to_jsonb(s)-'updated_at' ELSE to_jsonb(s) END ORDER BY s.session_id)::text
FROM source_control_sessions s WHERE s.id BETWEEN '76500000-0000-4000-8000-000000000001' AND '76500000-0000-4000-8000-000000000009';
SELECT 'threads', jsonb_agg(
  CASE WHEN t.id IN ('parity-title-main-newest','parity-title-wide','parity-title-trim',
                     'parity-title-private-legacy','parity-title-legacy','parity-title-late-failure')
       THEN to_jsonb(t)-ARRAY['updatedAt','updatedAtZ'] ELSE to_jsonb(t) END ORDER BY t.id)::text
FROM mastra_threads t WHERE t.id LIKE 'parity-title-%';
SELECT 'bindings', jsonb_agg(to_jsonb(b) ORDER BY b.id)::text
FROM factory_run_bindings b WHERE b.id BETWEEN
  '76600000-0000-4000-8000-000000000001' AND '76600000-0000-4000-8000-000000000002';
SQL
}
assert_effects() {
  local current=$1
  [[ $(pg -c "SELECT title FROM source_control_sessions WHERE session_id='$main'") == "$unicode_title" ]]
  [[ $(pg -c "SELECT title FROM source_control_sessions WHERE session_id='$wide'") == "$(printf '😀%.0s' {1..80})" ]]
  [[ $(pg -c "SELECT title FROM source_control_sessions WHERE session_id='$trim'") == "$(printf '😀%.0s' {1..79})" ]]
  [[ $(pg -c "SELECT title FROM source_control_sessions WHERE session_id='$private'") == 'Private legacy accepted' ]]
  [[ $(pg -c "SELECT title FROM source_control_sessions WHERE session_id='$legacy'") == 'Historical run accepted' ]]
  [[ $(pg -c "SELECT title FROM source_control_sessions WHERE session_id='parity-title-late-failure'") == 'Fixture title' ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-main-newest'") == "$unicode_title" ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-wide'") == "$(printf '😀%.0s' {1..80})" ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-trim'") == "$(printf '😀%.0s' {1..79})" ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-trim-stamp'") == 'Same millisecond decoy' ]]
  [[ $(pg -c "SELECT metadata::jsonb FROM mastra_threads WHERE id='parity-title-wide'") == '{"titlePinned": true}' ]]
  [[ $(pg -c "SELECT metadata->>'keep' FROM mastra_threads WHERE id='parity-title-main-newest'") == 'thread-metadata-preserved' ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-main'") == 'Original own title' ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-main-wrong-resource'") == 'Wrong resource decoy' ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-private-project-stamp'") == 'Private project stamp decoy' ]]
  [[ $(pg -c "SELECT metadata->>'keep' FROM mastra_threads WHERE id='parity-title-private-legacy'") == 'legacy-metadata' ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-private-legacy'") == 'Private legacy accepted' ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-legacy'") == 'Historical run accepted' ]]
  [[ $(pg -c "SELECT title FROM mastra_threads WHERE id='parity-title-late-failure'") == 'Late failure thread title' ]]
  [[ $(pg -c "SELECT count(*) FROM mastra_threads t WHERE t.id IN ('parity-title-main-newest',
    'parity-title-wide','parity-title-trim','parity-title-private-legacy','parity-title-legacy','parity-title-late-failure')
    AND t.metadata::jsonb @> '{\"titlePinned\":true}' AND t.\"updatedAtZ\" = t.\"updatedAt\" AT TIME ZONE 'UTC'
    AND t.\"updatedAtZ\" > TIMESTAMPTZ '2026-01-01 00:01:00Z'") == 6 ]]
  [[ $(pg -c "SELECT count(*) FROM mastra_threads WHERE id LIKE 'parity-title-%'
    AND metadata::jsonb @> '{\"titlePinned\":true}'") == 6 ]]
  [[ $(pg -c "SELECT bool_and(updated_at > created_at) FROM source_control_sessions WHERE session_id IN ('$main','$wide','$trim','$private','$legacy')") == 't' ]]
  [[ $(pg -c "SELECT count(*) FROM source_control_sessions WHERE session_id IN ('parity-title-no-thread','parity-title-other-user','parity-title-other-org') AND title IS NOT DISTINCT FROM 'Fixture title'") == 3 ]]
  [[ $(pg -c "SELECT count(*) FROM mastra_threads WHERE id LIKE 'parity-title-%' AND title IN ('Original own title','Original old stamp','Forked-session decoy','Wrong resource decoy','Unstamped decoy','Private project stamp decoy')") == 6 ]]
  [[ $(pg -c "SELECT count(*) FROM factory_run_bindings WHERE id BETWEEN '76600000-0000-4000-8000-000000000001' AND '76600000-0000-4000-8000-000000000002' AND status='revoked'") == 2 ]]
  [[ -s $current ]]
}

psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-rows-fixtures.sql"
wrapper=$root/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
if [[ $mode == --generated ]]; then
  run_generated openai session_title.json
  run_generated anthropic session_title_anthropic.json
  exit
fi
load_fixture
PORT=4137 "$recorder" app record "$root" --name session-title --http --no-traps \
  --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 30 -- \
  env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
snapshot >"$root/original-state.tsv"
assert_effects "$root/original-state.tsv"
http="$root/rust/app-cases/http"
for name in malformed-json missing-title non-string-title blank-bom-title \
    missing-title-before-foreign-owner blank-title-before-foreign-org; do
  [[ $(grep -Fx 'status = 400' "$http/$name.toml" | wc -l) == 1 ]]
  [[ $(<"$http/$name.body") == '{"error":"Enter a title for the session."}' ]]
done
for name in wrong-user wrong-org missing-session; do
  grep -Fxq 'status = 404' "$http/$name.toml"
  [[ $(<"$http/$name.body") == '{"error":"Session not found"}' ]]
done
grep -Fxq 'status = 409' "$http/no-conversation.toml"
[[ $(<"$http/no-conversation.body") == '{"error":"This session has no conversation to name yet."}' ]]
jq -e --arg title "$unicode_title" '.title == $title' "$http/unicode-whitespace-and-astral.body" >/dev/null
jq -e --arg title "$(printf '😀%.0s' {1..80})" '.title == $title' "$http/eighty-astral.body" >/dev/null
jq -e --arg title "$(printf '😀%.0s' {1..79})" '.title == $title' \
  "$http/trim-after-eightieth-codepoint.body" >/dev/null
[[ $(jq -r .title "$http/private-legacy-stamp.body") == 'Private legacy accepted' ]]
[[ $(jq -r .title "$http/historical-run-resource.body") == 'Historical run accepted' ]]
grep -Fxq 'status = 500' "$http/late-session-row-failure.toml"
[[ $(<"$http/late-session-row-failure.body") == '{"error":"internal_error","message":"fixture sidebar rename failed"}' ]]
load_fixture
report=$root/replay.json
"$recorder" app replay "$root" --build "$wrapper" --json >"$report" || { cat -- "$report"; exit 1; }
jq -e --argjson count "$(wc -l <"$root/inputs.jsonl")" \
  '.passed == $count and .total == $count and .fallback.names == []' "$report" || { cat -- "$report"; exit 1; }
snapshot >"$root/native-state.tsv"
assert_effects "$root/native-state.tsv"
cmp -- "$root/original-state.tsv" "$root/native-state.tsv"
printf 'PASS: exact Rust Anything title-route replay and matching GitHub-profile session/thread effects; 16 native-only requests, no fallback. Replay directory: %s\n' "$root"
