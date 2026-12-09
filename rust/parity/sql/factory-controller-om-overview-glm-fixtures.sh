#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" <<'SQL'
DO $$
BEGIN
  IF to_regclass('mastra_threads') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END
$$;
DELETE FROM mastra_thread_state WHERE "threadId" LIKE 'glm-state-%';
DELETE FROM mastra_messages WHERE thread_id LIKE 'glm-state-%';
DELETE FROM mastra_threads WHERE id LIKE 'glm-state-%';
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('glm-state-cold','local','Cold synthetic','{"ownerId":"mastra-code","createdBy":"mastra-code","currentModeId":"build","currentModelId":"synthetic/cold-model","modelPersistenceVersion":2,"thinkingLevel":"high","notifications":"bell","tokenUsage":{"promptTokens":11,"completionTokens":4,"totalTokens":15,"cachedInputTokens":2,"reasoningTokens":3},"observationThreshold":30000,"reflectionThreshold":40000,"smartEditing":false,"customTag":"kept"}',now(),now()),
  ('glm-state-defaults','local','Defaults synthetic','{}',now(),now()),
  ('glm-state-foreign','foreign-synthetic','Foreign synthetic','{}',now(),now()),
  ('glm-state-invalid-tasks','local','Invalid tasks synthetic','{"currentModeId":"build","currentModelId":"synthetic/tasks-model","modelPersistenceVersion":2}',now(),now()),
  ('glm-state-thresholds','local','Thresholds synthetic','{"currentModeId":"nonexistent-mode","currentModelId":"synthetic/threshold-model","modelPersistenceVersion":2,"observationThreshold":12345,"reflectionThreshold":23456,"yolo":false,"smartEditing":false,"thinkingLevel":"loud","notifications":"megaphone"}',now(),now()),
  ('glm-state-legacy-model','local','Legacy model synthetic','{"currentModeId":"build","modeModelId_build":"synthetic/legacy-build"}',now(),now()),
  ('glm-state-legacy-only','local','Legacy other mode synthetic','{"currentModeId":"synthetic/single","modeModelId_plan":"synthetic/legacy-plan"}',now(),now()),
  ('glm-state-null-level','local','Null level synthetic','{"currentModeId":"build","currentModelId":"synthetic/null-level","modelPersistenceVersion":2,"thinkingLevel":null}',now(),now()),
  ('glm-state-runs','local','Runs synthetic','{"ownerId":"mastra-code","createdBy":"mastra-code","currentModeId":"build","currentModelId":"synthetic/runs-model","modelPersistenceVersion":2,"thinkingLevel":"medium","notifications":"system"}',now(),now());
INSERT INTO mastra_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES
  ('glm-state-cold','task','[{"id":"t1","content":"Read the spec","status":"completed","activeForm":"Reading the spec"},{"id":"t2","content":"Port the route","status":"in_progress","activeForm":"Porting the route"}]',now(),now()),
  ('glm-state-invalid-tasks','task','[{"id":"t1","content":"Missing activeForm","status":"pending"},{"content":"Missing id","status":"pending","activeForm":"Working"}]',now(),now()),
  ('glm-state-runs','task','[{"id":"r1","content":"Write tests","status":"completed","activeForm":"Writing tests"},{"id":"r2","content":"Review the diff","status":"pending","activeForm":"Reviewing the diff"}]',now(),now());
INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","resourceId")
VALUES
  ('glm-state-runs-m1','glm-state-runs','Runs message one','user','text',now(),'local'),
  ('glm-state-runs-m2','glm-state-runs','Runs message two','assistant','text',now(),'local');
SQL
