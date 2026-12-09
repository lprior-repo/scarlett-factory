#!/usr/bin/env bash
# Replays the captured ORIGINAL thread-delete sequence through the native
# storage primitive and diffs the surviving rows against the oracle.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
oracle="$root/factory-controller-thread-delete-glm-original.json"

if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  trap 'pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true' EXIT
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/whole-schema-mastra.sql" >/dev/null
  psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
CREATE TABLE memory_messages (id SERIAL PRIMARY KEY, vector_id TEXT NOT NULL, embedding text, metadata JSONB DEFAULT '{}'::jsonb, namespace VARCHAR(255) NOT NULL DEFAULT 'default');
CREATE TABLE memory_messages_d7 (LIKE memory_messages INCLUDING ALL);
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES
  ('d7-active-thread','local','','{}',now(),now()),('d7-spare-thread','local','','{}',now(),now()),('d7-idle-thread','local','','{}',now(),now()),
  ('d7-foreign-owned','local','','{}',now(),now()),
  ('d7-foreign-thread','foreign-synthetic','Private synthetic','{}',now(),now()),('d7-bystander-thread','local','Bystander synthetic','{}',now(),now());
INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","resourceId") VALUES
  ('d7-bystander-message','d7-bystander-thread','{}','user','v2',now(),'local'),
  ('d7-foreign-message','d7-foreign-thread','{}','user','v2',now(),'foreign-synthetic');
INSERT INTO mastra_thread_state ("threadId",type,value,"createdAt","updatedAt") VALUES ('d7-bystander-thread','synthetic','{}',now(),now());
INSERT INTO mastra_resources (id,"workingMemory",metadata,"createdAt","updatedAt") VALUES ('local','{}','{}',now(),now());
SQL
  snap() {
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL' | jq -S .
SELECT json_build_object(
  'threads',(SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id),'[]'::json) FROM mastra_threads WHERE id LIKE 'd7-%'),
  'messages',(SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',thread_id,'resourceId',"resourceId") ORDER BY id),'[]'::json) FROM mastra_messages WHERE thread_id LIKE 'd7-%'),
  'threadState',(SELECT COALESCE(json_agg(json_build_object('threadId',"threadId",'type',type) ORDER BY "threadId",type),'[]'::json) FROM mastra_thread_state WHERE "threadId" LIKE 'd7-%'),
  'resources',(SELECT COALESCE(json_agg(id ORDER BY id),'[]'::json) FROM mastra_resources WHERE id IN ('local','foreign-synthetic')),
  'vectors',(SELECT COALESCE(json_agg(json_build_object('table',t,'vectorId',v,'threadId',m) ORDER BY t,v),'[]'::json)
    FROM (SELECT 'memory_messages'::text t,vector_id v,metadata->>'thread_id' m FROM memory_messages
          UNION ALL SELECT 'memory_messages_d7',vector_id,metadata->>'thread_id' FROM memory_messages_d7) x))
SQL
  }
  run() { DATABASE_URL="$db" ACTION="$1" RESOURCE=local ACTIVE_THREAD="${2:-}" "$PROBE"; }
  echo "--- native responses (semantics phase) ---"
  run d7-spare-thread d7-active-thread
  run d7-active-thread d7-active-thread
  run d7-active-thread d7-active-thread
  run d7-idle-thread
  run d7-idle-thread
  run d7-foreign-thread
  run d7-absent-thread
  snap >"$LAB/native-semantics.json"
  psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES ('d7-vector-thread','local','','{}',now(),now());
INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","resourceId") VALUES
  ('d7-vector-message','d7-vector-thread','{}','user','v2',now(),'local'),
  ('d7-vector-bystander-message','d7-bystander-thread','{}','user','v2',now(),'local');
INSERT INTO memory_messages (vector_id,metadata,namespace) VALUES
  ('d7-vector-row','{"thread_id":"d7-vector-thread"}','d7'),('d7-vector-bystander-row','{"thread_id":"d7-bystander-thread"}','d7'),('d7-vector-unrelated-row','{"thread_id":"d7-foreign-thread"}','d7');
INSERT INTO memory_messages_d7 (vector_id,metadata,namespace) VALUES
  ('d7-vector-suffixed-row','{"thread_id":"d7-vector-thread"}','d7'),('d7-vector-suffixed-bystander','{"thread_id":"d7-bystander-thread"}','d7');
SQL
  echo "--- native responses (vector phase) ---"
  run d7-vector-thread d7-vector-thread
  snap >"$LAB/native-vector.json"
  echo "--- semantics rows: original vs native ---"
  diff <(jq -S '.semantics.rowsAfter' "$oracle") "$LAB/native-semantics.json" && echo SEMANTICS_ROWS_MATCH
  echo "--- vector rows: original vs native ---"
  diff <(jq -S '.vector.rowsAfter' "$oracle") "$LAB/native-vector.json" && echo VECTOR_ROWS_MATCH
  exit
fi

probe=${PROBE:?usage: PROBE=<probe binary including the delete module> bash factory-controller-thread-delete-glm-native-check.sh}
[[ -x $probe ]] || { printf 'Probe is not executable: %s\n' "$probe" >&2; exit 2; }
lab=$(mktemp -d "${TMPDIR:-/tmp}/d7glm.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv LAB "$lab" \
  --setenv PROBE "$probe" --setenv ORACLE "$oracle" \
  /bin/bash "$root/factory-controller-thread-delete-glm-native-check.sh" --inner
