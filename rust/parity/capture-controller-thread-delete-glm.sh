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
  log="$LAB/original.log"
  setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$log" 2>&1 &
  server=$!
  ready() {
    local deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  capture() { node "$root/capture-controller-thread-delete-glm.mjs" "$1"; }
  rows() {
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT json_build_object(
  'threads',(SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id),'[]'::json) FROM mastra_threads WHERE id LIKE 'd7-%'),
  'messages',(SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',thread_id,'resourceId',"resourceId") ORDER BY id),'[]'::json) FROM mastra_messages WHERE thread_id LIKE 'd7-%'),
  'threadState',(SELECT COALESCE(json_agg(json_build_object('threadId',"threadId",'type',type) ORDER BY "threadId",type),'[]'::json) FROM mastra_thread_state WHERE "threadId" LIKE 'd7-%'),
  'resources',(SELECT COALESCE(json_agg(id ORDER BY id),'[]'::json) FROM mastra_resources WHERE id IN ('local','foreign-synthetic')),
  'vectors',(SELECT COALESCE(json_agg(json_build_object('table',table_name,'vectorId',vector_id,'threadId',metadata->>'thread_id') ORDER BY table_name,vector_id),'[]'::json)
    FROM (SELECT 'memory_messages'::text AS table_name,vector_id,metadata FROM memory_messages
          UNION ALL SELECT 'memory_messages_d7',vector_id,metadata FROM memory_messages_d7) v))
SQL
  }
  ready
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
CREATE TABLE memory_messages (
  id SERIAL PRIMARY KEY,
  vector_id TEXT NOT NULL,
  embedding text,
  metadata JSONB DEFAULT '{}'::jsonb,
  namespace VARCHAR(255) NOT NULL DEFAULT 'default'
);
CREATE TABLE memory_messages_d7 (LIKE memory_messages INCLUDING ALL);
SQL
  psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('d7-foreign-thread','foreign-synthetic','Private synthetic','{}',now(),now()),
  ('d7-bystander-thread','local','Bystander synthetic','{}',now(),now());
INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","resourceId")
VALUES
  ('d7-bystander-message','d7-bystander-thread','{"format":2,"parts":[{"type":"text","text":"keep"}]}','user','v2',now(),'local'),
  ('d7-foreign-message','d7-foreign-thread','{"format":2,"parts":[{"type":"text","text":"keep"}]}','user','v2',now(),'foreign-synthetic');
INSERT INTO mastra_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES ('d7-bystander-thread','synthetic','{"keep":true}',now(),now());
INSERT INTO mastra_resources (id,"workingMemory",metadata,"createdAt","updatedAt")
VALUES ('local','{"keep":true}','{}',now(),now());
SQL
  capture semantics >"$LAB/semantics.json"
  rows >"$LAB/semantics-rows.json"
  psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","resourceId")
VALUES
  ('d7-vector-message','d7-vector-thread','{"format":2,"parts":[{"type":"text","text":"delete"}]}','user','v2',now(),'local'),
  ('d7-vector-bystander-message','d7-bystander-thread','{"format":2,"parts":[{"type":"text","text":"keep"}]}','user','v2',now(),'local');
INSERT INTO memory_messages (vector_id,embedding,metadata,namespace)
VALUES
  ('d7-vector-row','[1,0,0]','{"thread_id":"d7-vector-thread","message_id":"d7-vector-message"}','d7-synthetic'),
  ('d7-vector-bystander-row','[0,1,0]','{"thread_id":"d7-bystander-thread","message_id":"d7-vector-bystander-message"}','d7-synthetic'),
  ('d7-vector-unrelated-row','[0,0,1]','{"thread_id":"d7-foreign-thread"}','d7-synthetic');
INSERT INTO memory_messages_d7 (vector_id,embedding,metadata,namespace)
VALUES
  ('d7-vector-suffixed-row','[1,0,0]','{"thread_id":"d7-vector-thread"}','d7-synthetic'),
  ('d7-vector-suffixed-bystander','[0,1,0]','{"thread_id":"d7-bystander-thread"}','d7-synthetic');
SQL
  capture vector-setup >/dev/null
  capture vector-delete >"$LAB/vector.json"
  rows >"$LAB/vector-rows.json"
  jq -n --slurpfile semantics "$LAB/semantics.json" --slurpfile semanticsRows "$LAB/semantics-rows.json" \
    --slurpfile vector "$LAB/vector.json" --slurpfile vectorRows "$LAB/vector-rows.json" \
    '{semantics:{requests:$semantics[0],rowsAfter:$semanticsRows[0]},vector:{requests:$vector[0],rowsAfter:$vectorRows[0]}}'
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-thread-delete-glm.sh SHIPPED_FACTORY_APP}")
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-thread-delete-glm.sh" "$app"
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
  --setenv LAB "$lab" --setenv ROOT "$root" \
  /bin/bash "$root/capture-controller-thread-delete-glm.sh" --inner
