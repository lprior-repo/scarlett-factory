#!/usr/bin/env bash
# Records what the shipped Node GitLab webhook route does against a loopback GitLab API stub
# (rust/parity/gitlab-webhook-stub.mjs): sender membership gating (access levels, blocked,
# 403/404/500, 6s timeout, missing sender), subscription targeting (scope and iid mismatch),
# duplicate delivery, token/event/instance rejection, malformed and array bodies.
# Per case: HTTP status and body, stub API calls, app log lines, and sorted per-table DB diffs.
# Runs inside bwrap --unshare-net with a throwaway PG on 54340 and a private reflink copy of the app.
set -euo pipefail
PG_PORT=54340
APP_PORT=4128
STUB_PORT=43981
HOST_PORT=127.0.0.1:$STUB_PORT
SECRET=oracle-gitlab-secret
DB=scarlett_rust_parity
DATABASE_URL=postgres://factory@127.0.0.1:$PG_PORT/$DB
SUB_ID=f0000000-0000-4000-8000-000000000077

psql_q() { psql -h 127.0.0.1 -p "$PG_PORT" -U factory -d "$DB" -At -c "$1"; }

snapshot() {
  local t
  for t in $(psql_q "select tablename from pg_tables where schemaname='public' order by 1"); do
    psql_q "select row_to_json(x)::text from $t x" | sort \
      | sed -E 's/T[0-9:.]+(\+[0-9:]+|Z)?/T<ts>/g; s/^/'"$t"'|/'
  done
}

seed_subscription() {
  psql_q "DELETE FROM integration_subscriptions WHERE id='$SUB_ID'" >/dev/null
  psql_q "INSERT INTO integration_subscriptions (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at) VALUES ('$SUB_ID', 'gitlab', 'org_oracle', 'change-request:gitlab:$HOST_PORT:77:7', 'sess_oracle', 'prj_oracle', 'thread_oracle', 'open', '{\"host\":\"$HOST_PORT\",\"projectId\":\"77\",\"projectPath\":\"octo/repo\",\"projectRepositoryId\":\"prj_repo\",\"installationExternalId\":\"direct\",\"repositoryExternalId\":\"77\",\"changeRequestId\":\"7\",\"ownerId\":\"user_oracle\",\"source\":\"manual\",\"subscribedByUserId\":null}', now(), now())" >/dev/null
}

# Synthetic GitLab payloads. The project web_url host must equal the x-gitlab-instance header and the subscription host.
gitlab_body() {
  local kind=$1 sender=$2 note=$3 project_id=$4 iid=$5
  case $kind in
    malformed) printf '{"object_kind":'; return ;;
    array) printf '[{"object_kind":"push"}]'; return ;;
  esac
  jq -nc --arg kind "$kind" --arg sender "$sender" --arg note "$note" --arg host "$HOST_PORT" \
    --argjson project "{\"id\":$project_id,\"path\":\"repo\",\"path_with_namespace\":\"octo/repo\",\"web_url\":\"http://$HOST_PORT/octo/repo\"}" \
    --argjson iid "$iid" '
    def who: if $sender == "" then null else $sender end;
    def mrurl: "http://" + $host + "/octo/repo/-/merge_requests/" + ($iid | tostring);
    def mr(action; state): {iid: $iid, action: action, state: state, url: mrurl, source_branch: "feat", target_branch: "main"};
    def mr_hook($attrs): {object_kind: "merge_request", user: (if who == null then null else {username: who} end), project: $project, object_attributes: $attrs};
    if $kind == "mr-note" or $kind == "mr-diffnote" then
      {object_kind: "note", user_username: who, project: $project,
       object_attributes: {id: 5, noteable_type: "MergeRequest", note: $note, url: (mrurl + "#note_5"),
                           type: (if $kind == "mr-diffnote" then "DiffNote" else null end)},
       merge_request: {id: 7, iid: $iid, title: "oracle mr"}}
    elif $kind == "push" then {object_kind: "push", ref: "refs/heads/main", user_username: who, project: $project}
    elif $kind == "mr-approve" then mr_hook(mr("approved"; "opened"))
    elif $kind == "mr-unapprove" then mr_hook(mr("unapproved"; "opened"))
    elif $kind == "mr-merge" then mr_hook(mr("merge"; "merged"))
    elif $kind == "mr-close" then mr_hook(mr("close"; "closed"))
    elif $kind == "mr-reopen" then mr_hook(mr("reopen"; "opened"))
    elif $kind == "mr-update-oldrev" then mr_hook(mr("update"; "opened") + {oldrev: "abc123"})
    elif $kind == "mr-update-edited" then mr_hook(mr("update"; "opened"))
    else error("unknown kind " + $kind) end'
}

run_inner() {
  local server='' stub='' app_log=$LAB/original.log
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p $PG_PORT -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  cleanup() {
    [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
    [[ -z ${stub:-} ]] || kill -TERM -- -"$stub" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  createdb -h 127.0.0.1 -p "$PG_PORT" -U factory "$DB"

  : >"$LAB/stub.jsonl"
  setsid env -i PATH="$PATH" HOME="$LAB/home" STUB_PORT="$STUB_PORT" STUB_LOG="$LAB/stub.jsonl" \
    node "$ROOT/gitlab-webhook-stub.mjs" >"$LAB/stub.log" 2>&1 &
  stub=$!
  for ((attempt = 0; attempt < 100; attempt++)); do
    curl -fsS --max-time 1 "http://$HOST_PORT/api/v4/user" >/dev/null 2>&1 && break
    kill -0 "$stub" 2>/dev/null || { cat "$LAB/stub.log" >&2; return 1; }
    sleep .1
  done

  setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT="$PG_PORT" PGUSER=factory \
    DATABASE_URL="$DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=oracle-local-only \
    GITLAB_ACCESS_TOKEN=synthetic-gitlab-token GITLAB_ACCESS_TOKEN_TYPE=personal GITLAB_BASE_URL="http://$HOST_PORT" \
    GITLAB_WEBHOOK_SECRET="$SECRET" PORT="$APP_PORT" HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$app_log" 2>&1 &
  server=$!
  local deadline=$((SECONDS + 90))
  while (( SECONDS < deadline )); do
    curl -fsS --max-time 1 "http://127.0.0.1:$APP_PORT/health" >/dev/null 2>&1 && break
    kill -0 "$server" 2>/dev/null || { cat "$app_log" >&2; return 1; }
    sleep .2
  done

  : >"$LAB/results.txt"
  local name kind event token sender note delivery repeat instance project iid
  while IFS='|' read -r name kind event token sender note delivery repeat instance project iid; do
    [[ -n ${name:-} && ${name:0:1} != '#' ]] || continue
    delivery=${delivery:-delivery-$name} repeat=${repeat:-1} instance=${instance:-$HOST_PORT}
    project=${project:-77} iid=${iid:-7}
    local body=$LAB/$name.request.json
    gitlab_body "$kind" "$sender" "$note" "$project" "$iid" >"$body"
    local -a headers=(-H "content-type: application/json" -H "x-gitlab-instance: $instance" -H "x-gitlab-webhook-uuid: $delivery")
    [[ $event == - ]] || headers+=(-H "x-gitlab-event: $event")
    case $token in
      valid) headers+=(-H "x-gitlab-token: $SECRET") ;;
      bad) headers+=(-H "x-gitlab-token: not-the-secret") ;;
    esac

    seed_subscription
    local before_db=$LAB/$name.before after_db=$LAB/$name.after stub_before app_before i status
    snapshot >"$before_db"
    stub_before=$(wc -l <"$LAB/stub.jsonl")
    app_before=$(wc -l <"$app_log")
    {
      printf '== %s kind=%s event=%s token=%s sender=%s instance=%s project=%s iid=%s repeat=%s\n' \
        "$name" "$kind" "$event" "$token" "$sender" "$instance" "$project" "$iid" "$repeat"
      for ((i = 1; i <= repeat; i++)); do
        status=$(curl -sS --max-time 20 -X POST -o "$LAB/$name.$i.body" -w '%{http_code}' "${headers[@]}" \
          --data-binary "@$body" "http://127.0.0.1:$APP_PORT/web/gitlab/webhook" 2>/dev/null) || status=000
        printf 'send %s status=%s body=' "$i" "$status"
        cat "$LAB/$name.$i.body"; printf '\n'
      done
    } >>"$LAB/results.txt"
    snapshot >"$after_db"
    {
      printf 'stub:\n'; tail -n +$((stub_before + 1)) "$LAB/stub.jsonl" | sed 's/^/  /' || true
      printf 'app:\n'; tail -n +$((app_before + 1)) "$app_log" | grep -iE 'gitlab|webhook|member|error|warn' | sed 's/^/  /' || true
      printf 'db:\n'; diff "$before_db" "$after_db" || true
      printf '\n'
    } >>"$LAB/results.txt"
  done <"$ROOT/webhook-ingress-gitlab-membership-cases.txt"
}

if [[ ${1:-} == --inner ]]; then
  APP=${APP:?} LAB=${LAB:?} ROOT=${ROOT:?} run_inner
else
  ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
  SOURCE_APP=$(realpath -e -- "${1:-$HOME/src/scarlett-port-lab/rpi-lab-copy}")
  for tool in bwrap initdb pg_ctl createdb psql curl jq npm node openssl; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
  LAB=$(mktemp -d "$HOME/src/isoloated/ForgeIngressL7-gitlab-record.XXXXXX")
  chmod 700 "$LAB"
  mkdir -p "$LAB/home" "$LAB/pgsock"
  mkdir -p "$LAB/app"
  for entry in "$SOURCE_APP"/* "$SOURCE_APP"/.[!.]*; do
    base=${entry##*/}
    [[ -e "$entry" ]] || continue
    case "$base" in *-replay.*|assignment-db.*) continue ;; esac
    cp -a --reflink=always "$entry" "$LAB/app/$base"
  done
  rm -f "$LAB/app"/.env*
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
    --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" \
    --setenv APP "$LAB/app" --setenv LAB "$LAB" --setenv ROOT "$ROOT" \
    /bin/bash "$ROOT/record-webhook-ingress-gitlab-original.sh" --inner
  printf 'LAB=%s\n' "$LAB"
  cat "$LAB/results.txt"
fi
