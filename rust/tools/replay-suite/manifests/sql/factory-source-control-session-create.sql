DELETE FROM scarlett_messages WHERE id='session-migration-message';
DELETE FROM scarlett_threads WHERE id IN ('sess-org','session-migration-pending','session-migration-peer');
INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES
  ('sess-org','sess-org','Legacy','{"keep":true}',now(),now()),
  ('session-migration-pending','local','Interrupted','{"factorySessionId":"sess-org","factoryResourceMovePending":true}',now(),now()),
  ('session-migration-peer','another-user','Peer','{"factorySessionId":"sess-org"}',now(),now());
INSERT INTO scarlett_messages (id,thread_id,content,role,type,"createdAt","resourceId")
  VALUES ('session-migration-message','sess-org','{}','user','text',now(),'sess-org');

SELECT jsonb_build_array(id,"resourceId",metadata::jsonb) FROM scarlett_threads
  WHERE id IN ('sess-org','session-migration-pending','session-migration-peer') ORDER BY id;
SELECT jsonb_build_array(id,"resourceId") FROM scarlett_messages WHERE id='session-migration-message';
