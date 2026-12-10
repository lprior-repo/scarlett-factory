#!/usr/bin/env bash
set -euo pipefail

self=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)

if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server= slow=
  cleanup() {
    for pid in "$server" "$slow"; do
      [[ -z $pid ]] || kill -TERM -- "-$pid" 2>/dev/null || true
    done
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  ready() {
    local port=$1 pid=$2 log=$3 deadline=$((SECONDS + 240))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1 && return
      kill -0 "$pid" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  : >"$LAB/provider.jsonl"
  if [[ $CASE_SET == active || $CASE_SET == owned ]]; then
    setsid env -i PATH="$PATH" GLM_SLOW_PROVIDER_LOG="$LAB/provider.jsonl" node "$LAB/controller-notifications-glm-provider.mjs" >"$LAB/provider.log" 2>&1 &
    slow=$!
    ready 4132 "$slow" "$LAB/provider.log"
  fi
  log="$LAB/original.log"
  setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$log" 2>&1 &
  server=$!
  ready 4127 "$server" "$log"
  psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('glm-notif-foreign-thread','foreign-synthetic','Private synthetic','{}',now(),now());
SQL
  if [[ $CASE_SET == owned ]]; then
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, title, visibility, created_at, updated_at)
VALUES ('7650000a-0000-4000-8000-0000000000a1','glm-notif-owned','e1000000-0000-4000-8000-0000000000a1','glm-notif-factory','local','local','fixture/glm-owned','main','GLM owned synthetic','org',now(),now());
UPDATE source_control_sessions SET resources_migrated_at=created_at, visibility_checked_at=created_at WHERE session_id='glm-notif-owned';
SQL
  fi
  status=0
  node "$LAB/controller-notifications-glm-capture.mjs" "$CASE_SET" >"$LAB/http.json" || status=$?
  psql -XqAt -v ON_ERROR_STOP=1 "$db" >"$LAB/rows.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'threadId',"threadId",'id',id,'source',source,'kind',kind,'priority',priority,'status',status,'summary',summary,
  'payload',payload,'resourceId',"resourceId",'agentId',"agentId",'sourceId',"sourceId",'dedupeKey',"dedupeKey",
  'coalesceKey',"coalesceKey",'coalescedCount',"coalescedCount",'attributes',attributes,'metadata',metadata,
  'deliveryReason',"deliveryReason",'deliveryAttempts',"deliveryAttempts",'lastDeliveryError',"lastDeliveryError",
  'hasDeliveredAt',("deliveredAt" IS NOT NULL),'hasSummaryAt',("summaryAt" IS NOT NULL),'hasDeliverAt',("deliverAt" IS NOT NULL),
  'hasDeliveredSignalId',("deliveredSignalId" IS NOT NULL),'hasSummarySignalId',("summarySignalId" IS NOT NULL))
  ORDER BY "createdAt", id),'[]'::json)
FROM mastra_notifications;
SQL
  psql -XqAt -v ON_ERROR_STOP=1 "$db" >"$LAB/messages.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('threadId',thread_id,'id',id,'role',role,'type',type,'content',content::json)
  ORDER BY thread_id, COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'), id),'[]'::json)
FROM mastra_messages WHERE thread_id LIKE 'glm-notif-%';
SQL
  if [[ -n ${GLM_NOTIF_PROBE_DIR:-} ]]; then
    (cd "$GLM_NOTIF_PROBE_DIR" && REPLAY_DATABASE_URL="$db" "$GLM_NOTIF_CARGO" test --offline -- --include-ignored) \
      >"$LAB/replay.out" 2>"$LAB/replay.err" || status=2
  fi
  jq -s --slurpfile http "$LAB/http.json" --slurpfile rows "$LAB/rows.json" --slurpfile messages "$LAB/messages.json" \
    --arg status "$status" --rawfile replay "${LAB}/replay.out" --rawfile replayErr "${LAB}/replay.err" \
    '{captureExit:($status|tonumber),requests:$http[0],records:$rows[0],messages:$messages[0],providerRequests:.,
      nativeReplay:($replay + $replayErr)}' "$LAB/provider.jsonl"
  exit 0
fi

app=$(realpath -e -- "${1:?usage: controller-notifications-glm-capture.sh SHIPPED_FACTORY_APP [idle|active]}")
case_set=${2:-idle}
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$self/controller-notifications-glm-capture.sh" "$app" "$case_set" --inner
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app" "$lab/tmp"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
cp "$self/controller-notifications-glm-capture.mjs" "$self/controller-notifications-glm-provider.mjs" "$lab/"
probe_args=()
if [[ -n ${GLM_NOTIF_PROBE_DIR:-} ]]; then
  mkdir -p "$GLM_NOTIF_PROBE_DIR/out" "$lab/home/.cache/rustbuild-slots"
  probe_args=(--bind "$GLM_NOTIF_PROBE_DIR" "$GLM_NOTIF_PROBE_DIR" --setenv CARGO_HOME "$CARGO_HOME"
    --setenv CARGO_TARGET_DIR "$GLM_NOTIF_PROBE_DIR/out" --setenv GLM_NOTIF_PROBE_DIR "$GLM_NOTIF_PROBE_DIR"
    --setenv GLM_NOTIF_CARGO "$(rustup which cargo)" --setenv RUSTC "$(rustup which rustc)" --setenv RUSTDOC "$(rustup which rustdoc)" --unsetenv RUSTC_WRAPPER)
fi
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" --bind "$lab/tmp" /tmp \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv CASE_SET "$case_set" "${probe_args[@]}" \
  /bin/bash "$self/controller-notifications-glm-capture.sh" --inner
