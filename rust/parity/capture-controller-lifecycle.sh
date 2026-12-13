#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  ready() {
    local deadline=$((SECONDS + 150))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  log="$LAB/original.log"
  setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$log" 2>&1 &
  server=$!
  ready
  if [[ -n $BINARY ]]; then
    kill -TERM -- "-$server"
    wait "$server" 2>/dev/null || true
    log="$LAB/native.log"
    setsid env -i PATH=/nonexistent HOME="$HOME" SCARLETT_PARITY_DISPOSABLE_DB=yes \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
      "$BINARY" >"$log" 2>&1 &
    server=$!
    ready
  fi
  psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('lifecycle-foreign-thread','foreign-synthetic','Private synthetic','{}',now(),now());
SQL
  if [[ $CASE_SET == model-selection ]]; then
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('lifecycle-model-cold','local','Cold model selection','{"currentModeId":"build","currentModelId":"synthetic/before","modelPersistenceVersion":2,"thinkingLevel":"low","customTag":"untouched"}',now() - interval '1 day',now() - interval '1 day');
SQL
  fi
  if [[ $CASE_SET == streams ]]; then
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('lifecycle-recovery','local','Owned synthetic','{}',now(),now()),
  ('lifecycle-retained','local','Retained progress synthetic','{"tokenUsage":{"promptTokens":9,"completionTokens":3,"totalTokens":12}}',now(),now());
INSERT INTO mastra_observational_memory
  (id,"lookupKey",scope,"resourceId","threadId","activeObservations","originType",config,
  "generationCount","pendingMessageTokens","totalTokensObserved","observationTokenCount","isObserving",
  "isReflecting","bufferedObservationChunks","bufferedReflection","bufferedReflectionTokens",
  "bufferedReflectionInputTokens","isBufferingObservation","isBufferingReflection","lastBufferedAtTokens","createdAt","updatedAt")
VALUES ('lifecycle-om','thread:lifecycle-retained','thread','local','lifecycle-retained','Synthetic notes','initial',
  '{"observation":{"messageTokens":100},"reflection":{"observationTokens":{"max":200}}}',
  2,24,31,10,false,false,'[{"messageTokens":8,"tokenCount":3}]','Synthetic reflection',4,5,true,false,0,now(),now());
SQL
  fi
  shutdown_pid=
  if [[ $CASE_SET == streams && -n $BINARY ]]; then
    shutdown_pid=$server
  fi
  if ! SCARLETT_SSE_LAB_PID=$shutdown_pid node "$root/capture-controller-lifecycle.mjs" "$CASE_SET" >"$LAB/http.json"; then
    cat "$log" >&2
    exit 1
  fi
  if [[ -n $shutdown_pid ]]; then
    wait "$server"
    server=
  fi
  psql -XqAt -v ON_ERROR_STOP=1 "$db" >"$LAB/rows.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata) ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'lifecycle-%';
SQL
  jq --slurpfile rows "$LAB/rows.json" '{requests:.,threads:$rows[0]}' "$LAB/http.json"
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-lifecycle.sh SHIPPED_FACTORY_APP [NATIVE_BINARY] [thread-lists|streams|model-selection]}")
binary=${2:-}
case_set=${3:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-lifecycle.sh" "$app" "$binary" "$case_set"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" --setenv CASE_SET "$case_set" \
  /bin/bash "$root/capture-controller-lifecycle.sh" --inner
