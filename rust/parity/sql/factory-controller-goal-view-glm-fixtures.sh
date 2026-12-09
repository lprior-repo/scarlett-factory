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
CREATE TABLE IF NOT EXISTS mastra_thread_state (
  "threadId" text NOT NULL,
  "type" text NOT NULL,
  "value" jsonb NOT NULL,
  "createdAt" timestamp NOT NULL,
  "updatedAt" timestamp NOT NULL,
  PRIMARY KEY ("threadId", "type")
);
DELETE FROM mastra_thread_state WHERE "threadId" LIKE 'goal-glm-%';
DELETE FROM mastra_threads WHERE id LIKE 'goal-glm-%';
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('goal-glm-full','local','Goal full synthetic','{}',now(),now()),
  ('goal-glm-minimal','local','Goal minimal synthetic','{}',now(),now()),
  ('goal-glm-nogoal','local','Goal no-goal synthetic','{}',now(),now());
INSERT INTO mastra_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES
  ('goal-glm-live','goal','{"id":"11111111-1111-4111-8111-111111111111","objective":"Finish the parity port","status":"active","runsUsed":0,"activeDurationMs":0,"startedAt":1700000000000,"updatedAt":1700000000000,"maxRuns":50,"judgeModelId":"openai/gpt-5.6-sol","prompt":"custom judge prompt"}'::jsonb,now(),now()),
  ('goal-glm-full','goal','{"id":"22222222-2222-4222-8222-222222222222","objective":"Full goal","status":"active","runsUsed":0,"activeDurationMs":0,"startedAt":1700000001000,"updatedAt":1700000001000,"maxRuns":50,"judgeModelId":"openai/gpt-5.6-sol","prompt":"custom judge prompt"}'::jsonb,now(),now()),
  ('goal-glm-minimal','goal','{"id":"33333333-3333-4333-8333-333333333333","objective":"Minimal goal","status":"paused","runsUsed":3,"startedAt":1700000002000,"updatedAt":1700000003000}'::jsonb,now(),now());
SQL