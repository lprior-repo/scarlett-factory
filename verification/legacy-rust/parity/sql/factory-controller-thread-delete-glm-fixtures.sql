DO $$
BEGIN
  IF to_regclass('scarlett_threads') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END
$$;
DELETE FROM scarlett_thread_state WHERE "threadId" LIKE 'td-glm-%';
DELETE FROM scarlett_messages WHERE thread_id LIKE 'td-glm-%';
DELETE FROM scarlett_threads WHERE id LIKE 'td-glm-%';
INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('td-glm-live','local','Live synthetic','{}',now(),now()),
  ('td-glm-extra','local','Extra synthetic','{}',now(),now()),
  ('td-glm-multi','local','Multi synthetic','{}',now(),now()),
  ('td-glm-resume','local','Resume synthetic','{}',now(),now()),
  ('td-glm-active','local','Active synthetic','{}',now(),now()),
  ('td-glm-foreign','td-glm-foreign-res','Foreign synthetic','{}',now(),now());
INSERT INTO scarlett_messages (id,thread_id,content,role,type,"createdAt","resourceId")
VALUES
  ('td-glm-live-m1','td-glm-live','Live message one','user','text',now(),'local'),
  ('td-glm-live-m2','td-glm-live','Live message two','assistant','text',now(),'local'),
  ('td-glm-extra-m1','td-glm-extra','Extra message','user','text',now(),'local'),
  ('td-glm-multi-m1','td-glm-multi','Multi message','user','text',now(),'local'),
  ('td-glm-resume-m1','td-glm-resume','Resume message','user','text',now(),'local'),
  ('td-glm-active-m1','td-glm-active','Active message','user','text',now(),'local'),
  ('td-glm-foreign-m1','td-glm-foreign','Foreign message','user','text',now(),'td-glm-foreign-res');
INSERT INTO scarlett_thread_state ("threadId",type,value,"createdAt","updatedAt")
VALUES
  ('td-glm-live','mode','{"modeId":"build"}',now(),now()),
  ('td-glm-resume','goal','{"objective":"Synthetic goal"}',now(),now()),
  ('td-glm-foreign','mode','{"modeId":"plan"}',now(),now());
