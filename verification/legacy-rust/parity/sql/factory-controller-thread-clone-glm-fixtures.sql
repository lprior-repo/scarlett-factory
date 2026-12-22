\ir ../project-storage-fixtures.sql
DELETE FROM scarlett_messages WHERE thread_id LIKE 'thread-clone-glm-%';
DELETE FROM scarlett_thread_state WHERE "threadId" LIKE 'thread-clone-glm-%';
DELETE FROM scarlett_threads WHERE id LIKE 'thread-clone-glm-%';
INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('thread-clone-glm-src','local','Clone source','{}','2026-03-01 00:00:00','2026-03-01 00:00:00'),
  ('thread-clone-glm-empty','local','Empty clone source','{}','2026-03-01 00:00:00','2026-03-01 00:00:00'),
  ('thread-clone-glm-notitle','local','','{}','2026-03-01 00:00:00','2026-03-01 00:00:00'),
  ('thread-clone-glm-foreign-src','foreign-synthetic','Foreign clone source','{}','2026-03-01 00:00:00','2026-03-01 00:00:00');
INSERT INTO scarlett_messages (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId")
VALUES
  ('thread-clone-glm-src-m1','thread-clone-glm-src','Source message one','user','text','2026-03-01 00:00:00','2026-03-01 00:00:00+00','local'),
  ('thread-clone-glm-src-m2','thread-clone-glm-src','Source message two','assistant','text','2026-03-01 00:00:01','2026-03-01 00:00:01+00','local');
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76100000-0000-4000-8000-0000000000c1', 'thread-clone-glm-peer',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'peer-user',
   'parity/thread-clone-glm-peer', 'main', 'Peer private', 'private', '2026-03-01 00:00:00', '2026-03-01 00:00:00');
