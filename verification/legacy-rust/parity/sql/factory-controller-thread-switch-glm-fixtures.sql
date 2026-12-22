DO $$
BEGIN
  IF to_regclass('scarlett_threads') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END
$$;
DELETE FROM scarlett_threads WHERE id IN ('switch-glm-target','switch-glm-foreign');
INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('switch-glm-target','local','Thread switch target synthetic','{}',now(),now());
INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('switch-glm-foreign','other','Thread switch foreign synthetic','{}',now(),now());
