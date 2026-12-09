INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('goal-read-owned','local','Goal read owned synthetic','{}',now(),now()),
  ('goal-read-empty','local','Goal read absent synthetic','{}',now(),now()),
  ('goal-read-other-state','local','Goal read other state synthetic','{}',now(),now()),
  ('goal-read-null-row','local','Goal read null row synthetic','{}',now(),now()),
  ('goal-read-foreign','goal-read-foreign-resource','Goal read foreign synthetic','{}',now(),now()),
  ('goal-read-foreign-uuid','6f1c2d3e-4a5b-4c6d-8e7f-90a1b2c3d4e5','Goal read foreign uuid synthetic','{}',now(),now()),
  ('goal-read-project-thread','11111111-2222-4333-8444-555555555555','Goal read project thread synthetic','{"ownerId":"mastra-code","createdBy":"mastra-code","currentModeId":"build"}',now(),now());
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('11111111-2222-4333-8444-555555555555','local','local','Goal read synthetic project',now(),now());
INSERT INTO mastra_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES
  ('goal-read-owned','goal','{"id":"goal-read-seeded","objective":"Synthetic objective for goal read","status":"active","runsUsed":3,"maxRuns":7,"judgeModelId":"synthetic/judge","startedAt":1700000000000,"updatedAt":1700000000001,"activeDurationMs":0,"prompt":"Synthetic judge prompt"}',now(),now()),
  ('goal-read-owned','tasks','{"items":[]}',now(),now()),
  ('goal-read-other-state','tasks','{"items":[]}',now(),now()),
  ('goal-read-null-row','goal','null',now(),now()),
  ('goal-read-foreign','goal','{"id":"goal-read-foreign","objective":"Foreign synthetic objective","status":"done","runsUsed":9,"startedAt":1700000000000,"updatedAt":1700000000002}',now(),now()),
  ('goal-read-project-thread','goal','{"id":"goal-read-project","objective":"Project thread synthetic objective","status":"paused","runsUsed":2,"startedAt":1700000000000,"updatedAt":1700000000003,"pausedReason":"Synthetic pause"}',now(),now());
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('goal-read-under-resource','goal-read-resource-session','Goal read thread under resource session','{}',now(),now());
INSERT INTO mastra_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES
  ('goal-read-under-resource','goal','{"id":"goal-read-under-resource","objective":"Goal under a resource session must not leak","status":"active","runsUsed":1,"startedAt":1700000000000,"updatedAt":1700000000004}',now(),now());
INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
VALUES ('22222222-3333-4444-8555-666666666666','local','local','Goal read tie synthetic project',now(),now());
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt","updatedAtZ")
VALUES
  ('goal-read-tie-b','22222222-3333-4444-8555-666666666666','Goal read tie b','{}','2026-01-01 00:00:00','2026-02-01 00:00:00','2026-02-01 00:00:00+00'),
  ('goal-read-tie-a','22222222-3333-4444-8555-666666666666','Goal read tie a','{}','2026-01-01 00:00:00','2026-02-01 00:00:00','2026-02-01 00:00:00+00');
INSERT INTO mastra_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES
  ('goal-read-tie-a','goal','{"id":"goal-read-tie-a","objective":"Tie goal a","status":"active","runsUsed":1,"startedAt":1,"updatedAt":2}',now(),now()),
  ('goal-read-tie-b','goal','{"id":"goal-read-tie-b","objective":"Tie goal b","status":"active","runsUsed":1,"startedAt":1,"updatedAt":2}',now(),now());
