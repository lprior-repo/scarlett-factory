#!/usr/bin/env bash
# Records what the shipped Node original does for signed GitHub webhook payloads
# against seeded integration_subscriptions rows: HTTP response plus per-request
# table diffs (row_to_json per table, sorted). Runs inside a bwrap --unshare-net lab
# with its own PG on a per-run port (disposable), never the host PG.
set -euo pipefail
SECRET=oracle-github-secret
run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
  pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
  cleanup() { [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true; pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
  setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=oracle-local-only GITHUB_APP_WEBHOOK_SECRET=$SECRET GITHUB_APP_ID=1 GITHUB_APP_CLIENT_ID=oracle-client GITHUB_APP_CLIENT_SECRET=oracle-client-secret GITHUB_APP_SLUG=factory-oracle GITHUB_APP_PRIVATE_KEY="$(cat "$LAB/app-key.pem")" GITLAB_WEBHOOK_SECRET=oracle-gitlab-secret PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$LAB/original.log" 2>&1 &
  server=$!
  local deadline=$((SECONDS + 60))
  while (( SECONDS < deadline )); do
    if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then break; fi
    kill -0 "$server" || { cat "$LAB/original.log" >&2; return 1; }
    sleep .2
  done
  psql_q() { psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -At -c "$1"; }
  snapshot() {
    local t
    for t in $(psql_q "select tablename from pg_tables where schemaname='public' order by 1"); do
      psql_q "select row_to_json(x)::text from $t x" | sort | sed "s/^/$t|/"
    done
  }
  psql_q "insert into integration_subscriptions (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at)
    values (gen_random_uuid(), 'github', 'org_oracle', 'change-request:42:99:7', 'sess_oracle', 'prj_oracle', 'thread_oracle', 'open',
    '{\"installationExternalId\":\"42\",\"projectRepositoryId\":\"prj_repo\",\"repositoryExternalId\":\"99\",\"repositorySlug\":\"octo/repo\",\"changeRequestId\":\"7\",\"ownerId\":\"user_oracle\",\"source\":\"manual\",\"subscribedByUserId\":null}', now(), now())" >/dev/null
  local name body sig before after
  while IFS='|' read -r name event action; do
    body=$(jq -nc --arg action "$action" '{action:$action,installation:{id:42},repository:{id:99,full_name:"octo/repo"},sender:{login:"octocat",type:"User"},issue:{number:7,pull_request:{url:"x"}},pull_request:{number:7,html_url:"https://github.com/octo/repo/pull/7",merged:true},comment:{body:"please look",html_url:"https://github.com/octo/repo/pull/7#c"}}')
    sig="sha256=$(printf '%s' "$body" | openssl dgst -sha256 -hmac "$SECRET" | awk '{print $NF}')"
    before=$LAB/$name.before; after=$LAB/$name.after
    snapshot >"$before"
    status=$(curl -sS --max-time 10 -X POST -o "$LAB/$name.body" -w '%{http_code}' -H "content-type: application/json" -H "x-github-event: $event" -H "x-github-delivery: delivery-$name" -H "x-hub-signature-256: $sig" --data-binary "$body" http://127.0.0.1:4127/web/github/webhook 2>/dev/null || true)
    snapshot >"$after"
    printf '== %s event=%s action=%s status=%s\n' "$name" "$event" "$action" "$status"
    cat "$LAB/$name.body"; printf '\n'
    diff "$before" "$after" || true
  done <"$ROOT/webhook-ingress-cases.txt"
}
if [[ ${1:-} == --inner ]]; then APP=${APP:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner; else
  app=${1:?usage: record-webhook-ingress-original.sh SHIPPED_FACTORY_APP}
  APP=$(realpath -e -- "$app"); ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  for tool in bwrap initdb pg_ctl createdb psql curl jq npm openssl; do command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }; done
  if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
  fi
  LAB=$(mktemp -d "$TMPDIR/pg.XXXXXX"); chmod 700 "$LAB"; mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"; initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  openssl genrsa -out "$LAB/app-key.pem" 2048 2>/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" --setenv LAB "$LAB" --setenv ROOT "$ROOT" /bin/bash "$ROOT/record-webhook-ingress-original.sh" --inner
  evidence=${TARGET_REAPER_ARTIFACT_DIR:?missing scratch evidence directory}
  cp -- "$LAB/"*.body "$LAB/"*.before "$LAB/"*.after "$LAB/original.log" "$LAB/pg.log" "$evidence"
  printf 'Webhook evidence: %s\n' "$evidence"
fi
