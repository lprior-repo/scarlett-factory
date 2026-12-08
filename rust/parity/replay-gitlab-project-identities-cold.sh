#!/usr/bin/env bash
# Cold-schema GitLab project list: original and native each start on an empty database.
# The first GET must run intake ensureReady (schema creation) before identity reconciliation.
set -euo pipefail

if (($# != 3)); then
  printf 'usage: %s ORIGINAL_LAB NATIVE_BINARY GITLAB_PROJECTS_FIXTURE\n' "${0##*/}" >&2
  exit 2
fi
admin_url=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$admin_url" ]]; then
  printf 'Run against the exact opted-in disposable Scarlett parity database.\n' >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  if [[ ${interface//[[:space:]]/} != lo ]]; then
    printf 'Run this replay in a network namespace with only loopback.\n' >&2
    exit 2
  fi
done </proc/net/dev

for tool in curl jq npm psql realpath ss tr; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
fixture=$(realpath -e -- "$3")
original_config=$lab/src/mastra/index.ts
pinned_api=$lab/node_modules/@mastra/factory/dist/integrations/gitlab/api.js
pinned_routes=$lab/node_modules/@mastra/factory/dist/integrations/gitlab/routes.js
pinned_integration=$lab/node_modules/@mastra/factory/dist/integrations/gitlab/integration.js
[[ -f $original_config && -f $pinned_api && -f $pinned_routes && -f $pinned_integration ]] || {
  printf 'Missing original Scarlett or pinned installed Factory GitLab sources.\n' >&2; exit 2;
}
grep -Fq '"private-token": direct.accessToken' "$pinned_api" || {
  printf 'Refusing: pinned GitLab private-token header contract changed.\n' >&2; exit 2;
}
grep -Fq 'registerApiRoute("/web/gitlab/projects"' "$pinned_routes" || {
  printf 'Refusing: pinned GitLab projects route contract changed.\n' >&2; exit 2;
}
[[ -x $candidate && -x $fixture ]] || { printf 'Native binary and fixture must be executable.\n' >&2; exit 2; }
for env_file in "$lab"/.env*; do
  [[ ${env_file##*/} == .env.example || ( ! -e $env_file && ! -L $env_file ) ]] || {
    printf 'Refusing lab containing dotenv config: %s\n' "$env_file" >&2; exit 2;
  }
done
for port in 4128 43935; do
  if ss -ltnH "sport = :$port" | grep -q .; then
    printf 'Required loopback port %s is already occupied.\n' "$port" >&2; exit 2
  fi
done

work=$(mktemp -d "${TMPDIR:-/tmp}/gitlab-project-identities-cold.XXXXXX")
printf 'GitLab cold identity replay: %s\n' "$work"
mkdir -p "$work/home" "$work/tmp" "$work/no-node"
cold_db=scarlett_rust_parity
cold_url=$admin_url
admin=(psql postgres://factory:factory@127.0.0.1:54339/postgres -Xq -v ON_ERROR_STOP=1)
recreate_db() {
  "${admin[@]}" -c "DROP DATABASE IF EXISTS $cold_db WITH (FORCE)" -c "CREATE DATABASE $cold_db"
}

# Keep Node and npm out of every native process PATH, including the direct server run.
for tool in curl; do ln -s "$(command -v "$tool")" "$work/no-node/$tool"; done
if PATH="$work/no-node" command -v node >/dev/null 2>&1 || PATH="$work/no-node" command -v npm >/dev/null 2>&1; then
  printf 'Native PATH unexpectedly exposes Node or npm.\n' >&2; exit 2
fi
native_wrapper=$work/native-without-node
printf '#!/bin/bash\nexport PATH=%q SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' \
  "$work/no-node" "$candidate" >"$native_wrapper"
chmod +x "$native_wrapper"

fixture_log=$work/gitlab-projects.jsonl
: >"$fixture_log"
env -i "PATH=$work/no-node" "HOME=$work/home" "$fixture" "$fixture_log" >"$work/fixture.stdout" 2>"$work/fixture.stderr" &
fixture_pid=$!
server_pid=
stop_server() {
  if [[ -n ${server_pid:-} ]]; then
    kill -TERM -- "-$server_pid" 2>/dev/null || kill -TERM "$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
    server_pid=
  fi
}
cleanup() {
  stop_server
  if [[ -n ${fixture_pid:-} ]]; then kill "$fixture_pid" 2>/dev/null || true; wait "$fixture_pid" 2>/dev/null || true; fi
  "${admin[@]}" -c "DROP DATABASE IF EXISTS $cold_db WITH (FORCE)" >/dev/null 2>&1 || true
}
trap cleanup EXIT
ready=false
for ((attempt=0; attempt<100; attempt++)); do
  if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:43935/health >/dev/null 2>&1; then ready=true; break; fi
  kill -0 "$fixture_pid" 2>/dev/null || break
  sleep .1
done
if [[ $ready != true ]]; then cat "$work/fixture.stderr" >&2; printf 'GitLab projects fixture failed to become ready.\n' >&2; exit 1; fi

start_mode() {
  local mode=$1 log=$2
  if [[ $mode == original ]]; then
    setsid env -i "PATH=$PATH" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC \
      PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory DATABASE_URL="$cold_url" \
      SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=gitlab-project-identity-cold-replay GITLAB_ACCESS_TOKEN=synthetic-gitlab-token \
      GITLAB_ACCESS_TOKEN_TYPE=personal GITLAB_BASE_URL=http://127.0.0.1:43935/projects/paginated \
      PORT=4128 HOST=127.0.0.1 npm --prefix "$lab" run dev >"$log" 2>&1 &
  else
    setsid env -i "PATH=$work/no-node" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC \
      PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory DATABASE_URL="$cold_url" \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
      MASTRA_TELEMETRY_DISABLED=1 RUST_ANYTHING_FALLBACK_LOG="$log.fallback" \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=gitlab-project-identity-cold-replay GITLAB_ACCESS_TOKEN=synthetic-gitlab-token \
      GITLAB_ACCESS_TOKEN_TYPE=personal GITLAB_BASE_URL=http://127.0.0.1:43935/projects/paginated \
      PORT=4128 HOST=127.0.0.1 "$native_wrapper" >"$log" 2>&1 &
  fi
  server_pid=$!
  local ready=false
  for ((attempt=0; attempt<900; attempt++)); do  # cold boot runs migrations under load; allow 90s
    if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:4128/health >/dev/null 2>&1; then ready=true; break; fi
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .1
  done
  if [[ $ready != true ]]; then cat "$log" >&2; printf '%s cold server failed to become ready.\n' "$mode" >&2; return 1; fi
}

# Schema snapshot: public base tables, plus row counts for identity-bearing tables that exist.
schema_state() {
  local tables counts='{}' table count
  tables=$(psql "$cold_url" -XAtq -v ON_ERROR_STOP=1 -c "SELECT COALESCE(jsonb_agg(table_name ORDER BY table_name),'[]'::jsonb)
    FROM information_schema.tables WHERE table_schema='public' AND table_type='BASE TABLE'")
  for table in intake_source_subscriptions intake_org_settings audit_events; do
    if jq -e --arg t "$table" 'index($t) != null' <<<"$tables" >/dev/null; then
      count=$(psql "$cold_url" -XAtq -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM $table")
    else
      count=null
    fi
    counts=$(jq -c --arg t "$table" --argjson n "$count" '. + {($t): $n}' <<<"$counts")
  done
  jq -cn --argjson tables "$tables" --argjson counts "$counts" '{tables: $tables, counts: $counts}'
}

for mode in original native; do
  recreate_db
  before=$(schema_state)
  jq -e '.tables == []' <<<"$before" >/dev/null || {
    printf '%s database was not cold before the request.\n' "$mode" >&2; exit 1;
  }
  start_mode "$mode" "$work/cold-$mode.log"
  status=$(curl --noproxy '*' -sS --max-time 20 -o "$work/cold-$mode.body" -w '%{http_code}' http://127.0.0.1:4128/web/gitlab/projects)
  stop_server
  if [[ $mode == native && -s "$work/cold-native.log.fallback" ]]; then
    printf 'Native cold replay used a logged Node fallback.\n' >&2; exit 1;
  fi
  after=$(schema_state)
  printf '%s\n' "$status" >"$work/cold-$mode.status"
  jq -S . <<<"$after" >"$work/cold-$mode.state.json"
  jq -e '(.tables | index("intake_source_subscriptions")) and (.tables | index("intake_org_settings")) and
         (.tables | index("audit_events"))' "$work/cold-$mode.state.json" >/dev/null || {
      printf '%s cold request did not create the intake schema.\n' "$mode" >&2; exit 1;
    }
  [[ $status == 200 ]] || { printf '%s cold request returned HTTP %s, expected 200.\n' "$mode" "$status" >&2; exit 1; }
  if [[ $mode == original ]]; then
    cp "$work/cold-original.status" "$work/cold.expected.status"
    cp "$work/cold-original.body" "$work/cold.expected.body"
    cp "$work/cold-original.state.json" "$work/cold.expected.state.json"
  else
    cmp "$work/cold.expected.status" "$work/cold-native.status"
    cmp "$work/cold.expected.body" "$work/cold-native.body"
  diff -u "$work/cold.expected.state.json" "$work/cold-native.state.json" || {
    printf 'native cold schema differs from original.\n' >&2; exit 1; }
  fi
  printf '%s cold: HTTP %s; schema and response captured.\n' "$mode" "$status"
done

jq -se 'length == 4 and all(.[]; .method=="GET" and .private_token_matches==true) and
  ([.[].path | capture("page=(?<page>[0-9]+)") | .page] == ["1","2","1","2"])' "$fixture_log" >/dev/null
printf 'PASS: GitLab project list on a cold schema creates the intake schema before reconcile; original/native response and schema match; Node absent for native. %s\n' "$work"
