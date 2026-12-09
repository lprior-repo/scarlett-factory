#!/usr/bin/env bash
# Compare shipped PUT /web/user-sessions/:sessionId/title responses and storage effects.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
  printf 'usage: %s LAB RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
  exit 2
fi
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
for tool in jq psql realpath; do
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
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_COLD_SESSIONS=yes SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=session-title-private-oracle HOME="$root/home" MASTRA_TELEMETRY_DISABLED=1
export GITHUB_ACCESS_TOKEN=scarlett-parity-synthetic-github-token
unset GH_TOKEN GITHUB_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN FACTORY_API_KEY FACTORY_ACCESS_TOKEN
unset OPENAI_API_KEY ANTHROPIC_API_KEY
cleanup() {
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
  # Escape C1 control characters explicitly so they survive recorder transport.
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
wrapper=$root/native-only
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_COLD_SESSIONS=yes\nexec %q "$@"\n' "$candidate" >"$wrapper"
chmod +x "$wrapper"
# Replay all calls against a fresh copy of the original fixture, then compare durable effects.
load_fixture
report=$root/replay.json
"$recorder" app replay "$root" --build "$wrapper" --json >"$report" || { cat -- "$report"; exit 1; }
jq -e --argjson count "$(wc -l <"$root/inputs.jsonl")" \
  '.passed == $count and .total == $count and .fallback.names == []' "$report" || { cat -- "$report"; exit 1; }
snapshot >"$root/native-state.tsv"
assert_effects "$root/native-state.tsv"
cmp -- "$root/original-state.tsv" "$root/native-state.tsv"
printf 'PASS: exact Rust Anything title-route replay and matching GitHub-profile session/thread effects; 16 native-only requests, no fallback. Replay directory: %s\n' "$root"
