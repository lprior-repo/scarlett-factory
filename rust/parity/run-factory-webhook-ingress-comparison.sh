#!/usr/bin/env bash
set -euo pipefail
SECRET=oracle-github-secret
CASES=/home/lewis/src/isoloated/TelemetryWebhooksNative/rust/parity/webhook-ingress-cases.txt
run_inner() {
  local server='' database_url=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() { [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true; pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
  trap cleanup EXIT
  psql_q() { psql -h 127.0.0.1 -p 54339 -U factory -d scarlett_rust_parity -At -c "$1"; }
  snapshot() {
    local t
    for t in $(psql_q "select tablename from pg_tables where schemaname='public' order by 1"); do
      psql_q "select row_to_json(x)::text from $t x" | sort | sed "s/^/$t|/"
    done
  }
  start_app() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 90))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory DATABASE_URL="$database_url" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=oracle-local-only GITHUB_APP_WEBHOOK_SECRET=$SECRET GITHUB_APP_ID=1 GITHUB_APP_CLIENT_ID=oracle-client GITHUB_APP_CLIENT_SECRET=oracle-client-secret GITHUB_APP_SLUG=factory-oracle GITHUB_APP_PRIVATE_KEY="$(cat "$LAB/app-key.pem")" GITLAB_WEBHOOK_SECRET=oracle-gitlab-secret PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes GITHUB_APP_WEBHOOK_SECRET=$SECRET GITHUB_APP_ID=1 GITHUB_APP_CLIENT_ID=oracle-client GITHUB_APP_CLIENT_SECRET=oracle-client-secret GITHUB_APP_SLUG=factory-oracle GITHUB_APP_PRIVATE_KEY=oracle-not-a-key GITLAB_WEBHOOK_SECRET=oracle-gitlab-secret FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then return; fi
      kill -0 "$server" || { cat "$log" >&2; return 1; }
      sleep .2
    done
    cat "$log" >&2; return 1
  }
  stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=''; }
  for kind in original native; do
    dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start_app "$kind"
    psql_q "insert into integration_subscriptions (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at)
      values (gen_random_uuid(), 'github', 'org_oracle', 'change-request:42:99:7', 'sess_oracle', 'prj_oracle', 'thread_oracle', 'open',
      '{\"installationExternalId\":\"42\",\"projectRepositoryId\":\"prj_repo\",\"repositoryExternalId\":\"99\",\"repositorySlug\":\"octo/repo\",\"changeRequestId\":\"7\",\"ownerId\":\"user_oracle\",\"source\":\"manual\",\"subscribedByUserId\":null}', now(), now())" >/dev/null
    local name event action body sig status before after
    : >"$LAB/$kind.out"
    while IFS='|' read -r name event action; do
      body=$(jq -nc --arg action "$action" '{action:$action,installation:{id:42},repository:{id:99,full_name:"octo/repo"},sender:{login:"octocat",type:"User"},issue:{number:7,pull_request:{url:"x"}},pull_request:{number:7,html_url:"https://github.com/octo/repo/pull/7",merged:true},comment:{body:"please look",html_url:"https://github.com/octo/repo/pull/7#c"}}')
      sig="sha256=$(printf '%s' "$body" | openssl dgst -sha256 -hmac "$SECRET" | awk '{print $NF}')"
      before=$LAB/$kind.$name.before; after=$LAB/$kind.$name.after
      snapshot >"$before"
      status=$(curl -sS --max-time 10 -X POST -o "$LAB/$kind.$name.body" -w '%{http_code}' -H "content-type: application/json" -H "x-github-event: $event" -H "x-github-delivery: delivery-$name" -H "x-hub-signature-256: $sig" --data-binary "$body" http://127.0.0.1:4127/web/github/webhook 2>/dev/null || true)
      snapshot >"$after"
      { printf '== %s status=%s\n' "$name" "$status"; cat "$LAB/$kind.$name.body"; printf '\n'; diff "$before" "$after" || true; } >>"$LAB/$kind.out"
    done <"$CASES"
    stop_app
  done
  diff -u "$LAB/original.out" "$LAB/native.out"; echo DIFF_EXIT=$?
  cat "$LAB/original.out"
}
if [[ ${1:-} == --inner ]]; then APP=$APP BINARY=$BINARY LAB=$LAB run_inner; else
  APP=$(realpath -e -- "$1"); BINARY=$(realpath -e -- "$2")
  LAB=$(mktemp -d "${TMPDIR:-/tmp}/webhook-4case.XXXXXX"); chmod 700 "$LAB"; mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra"; initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  openssl genrsa -out "$LAB/app-key.pem" 2048 2>/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv LAB "$LAB" /bin/bash "$0" --inner
  printf 'LAB=%s\n' "$LAB"
fi
