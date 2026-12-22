DO $$
BEGIN
  IF to_regclass('scarlett_threads') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
  IF to_regclass('scarlett_workflow_snapshot') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
  IF to_regclass('scarlett_workflow_run_entries') IS NOT NULL THEN
    DELETE FROM scarlett_workflow_run_entries WHERE run_id LIKE 'ts-glm-%';
  END IF;
END
$$;
DELETE FROM scarlett_thread_state WHERE "threadId" LIKE 'ts-glm-%';
DELETE FROM scarlett_messages WHERE thread_id LIKE 'ts-glm-%';
DELETE FROM scarlett_workflow_snapshot WHERE run_id LIKE 'ts-glm-%';
DELETE FROM scarlett_workflow_runs WHERE run_id LIKE 'ts-glm-%';
DELETE FROM scarlett_threads WHERE id LIKE 'ts-glm-%';
INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('ts-glm-r1','local','Resume synthetic','{}',now(),now()),
  ('ts-glm-r2','local','Runid match synthetic','{}',now(),now()),
  ('ts-glm-r3','local','Double claim synthetic','{}',now(),now()),
  ('ts-glm-mismatch','local','Runid mismatch synthetic','{}',now(),now()),
  ('ts-glm-foreigntool','local','Foreign tool synthetic','{}',now(),now()),
  ('ts-glm-none','local','No suspension synthetic','{}',now(),now()),
  ('ts-glm-cold','local','Cold synthetic','{}',now(),now()),
  ('ts-glm-live-session','local','Live synthetic','{}',now(),now()),
  ('ts-glm-foreign','ts-glm-foreign-res','Foreign resource synthetic','{}',now(),now()),
  ('ts-glm-unreachable','ts-glm-unreachable-res','Unreachable resource synthetic','{}',now(),now());
INSERT INTO scarlett_messages (id,thread_id,content,role,type,"createdAt","resourceId")
VALUES
  ('ts-glm-r1-m1','ts-glm-r1','Resume message one','user','text',now(),'local'),
  ('ts-glm-r2-m1','ts-glm-r2','Runid match message','user','text',now(),'local'),
  ('ts-glm-r3-m1','ts-glm-r3','Double claim message','user','text',now(),'local'),
  ('ts-glm-mismatch-m1','ts-glm-mismatch','Mismatch message','user','text',now(),'local'),
  ('ts-glm-foreigntool-m1','ts-glm-foreigntool','Foreign tool message','user','text',now(),'local'),
  ('ts-glm-none-m1','ts-glm-none','None message','user','text',now(),'local'),
  ('ts-glm-cold-m1','ts-glm-cold','Cold message','user','text',now(),'local'),
  ('ts-glm-live-session-m1','ts-glm-live-session','Live message','user','text',now(),'local'),
  ('ts-glm-foreign-m1','ts-glm-foreign','Foreign message','user','text',now(),'ts-glm-foreign-res'),
  ('ts-glm-unreachable-m1','ts-glm-unreachable','Unreachable message','user','text',now(),'ts-glm-unreachable-res');
INSERT INTO scarlett_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES
  ('ts-glm-r1','mode','{"modeId":"build"}',now(),now()),
  ('ts-glm-none','goal','{"objective":"Synthetic goal"}',now(),now()),
  ('ts-glm-foreign','mode','{"modeId":"plan"}',now(),now());
INSERT INTO scarlett_workflow_snapshot (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt")
VALUES
  ('agentic-loop','ts-glm-r1-run-1','local',
   '{"status":"suspended","context":{"step-1":{"status":"suspended","suspendPayload":{"toolCallId":"ts-glm-call-1","toolName":"ask_user","__streamState":{"messageList":{"memoryInfo":{"threadId":"ts-glm-r1","resourceId":"local"}}}}},"input":{"agentId":"code-agent"}}}'::jsonb,
   now(),now()),
  ('agentic-loop','ts-glm-r2-run-1','local',
   '{"status":"suspended","context":{"step-1":{"status":"suspended","suspendPayload":{"toolCallId":"ts-glm-call-2","toolName":"ask_user","__streamState":{"messageList":{"memoryInfo":{"threadId":"ts-glm-r2","resourceId":"local"}}}}},"input":{"agentId":"code-agent"}}}'::jsonb,
   now(),now()),
  ('agentic-loop','ts-glm-r3-run-1','local',
   '{"status":"suspended","context":{"step-1":{"status":"suspended","suspendPayload":{"toolCallId":"ts-glm-call-3","toolName":"ask_user","__streamState":{"messageList":{"memoryInfo":{"threadId":"ts-glm-r3","resourceId":"local"}}}}},"input":{"agentId":"code-agent"}}}'::jsonb,
   now(),now()),
  ('agentic-loop','ts-glm-mismatch-run-1','local',
   '{"status":"suspended","context":{"step-1":{"status":"suspended","suspendPayload":{"toolCallId":"ts-glm-call-3","toolName":"ask_user","__streamState":{"messageList":{"memoryInfo":{"threadId":"ts-glm-mismatch","resourceId":"local"}}}}},"input":{"agentId":"code-agent"}}}'::jsonb,
   now(),now()),
  ('agentic-loop','ts-glm-foreigntool-run-1','local',
   '{"status":"suspended","context":{"step-1":{"status":"suspended","suspendPayload":{"toolCallId":"ts-glm-call-4","toolName":"ask_user","__streamState":{"messageList":{"memoryInfo":{"threadId":"ts-glm-foreigntool","resourceId":"local"}}}}},"input":{"agentId":"code-agent"}}}'::jsonb,
   now(),now());
