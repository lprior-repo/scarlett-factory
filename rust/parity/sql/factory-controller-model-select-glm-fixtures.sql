DO $$
BEGIN
  IF to_regclass('mastra_threads') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END
$$;
DELETE FROM mastra_thread_state WHERE "threadId" LIKE 'ms-%';
DELETE FROM mastra_messages WHERE thread_id LIKE 'ms-%';
DELETE FROM mastra_threads WHERE id LIKE 'ms-%';
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('ms-live','local','Live synthetic','{}',now(),now()),
  ('ms-cold-thread','local','Cold model selection','{}',now(),now()),
  ('ms-foreign-thread','foreign-synthetic','Foreign synthetic','{"currentModelId":"synthetic/before"}',now(),now());
