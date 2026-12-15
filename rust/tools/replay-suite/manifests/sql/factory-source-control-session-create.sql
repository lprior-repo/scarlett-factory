DELETE FROM mastra_messages WHERE id='session-migration-message';
DELETE FROM mastra_threads WHERE id IN ('sess-org','session-migration-pending','session-migration-peer');
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES
  ('sess-org','sess-org','Legacy','{"keep":true}',now(),now()),
  ('session-migration-pending','local','Interrupted','{"factorySessionId":"sess-org","factoryResourceMovePending":true}',now(),now()),
  ('session-migration-peer','another-user','Peer','{"factorySessionId":"sess-org"}',now(),now());
INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","resourceId")
  VALUES ('session-migration-message','sess-org','{}','user','text',now(),'sess-org');

SELECT jsonb_build_array(id,"resourceId",metadata::jsonb) FROM mastra_threads
  WHERE id IN ('sess-org','session-migration-pending','session-migration-peer') ORDER BY id;
SELECT jsonb_build_array(id,"resourceId") FROM mastra_messages WHERE id='session-migration-message';
