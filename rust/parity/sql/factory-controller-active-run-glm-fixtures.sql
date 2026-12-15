DO $$
BEGIN
  IF to_regclass('mastra_threads') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END
$$;
DELETE FROM mastra_threads WHERE id = 'active-run-glm-cold';
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('active-run-glm-cold','local','Active run cold synthetic','{}',now(),now());
