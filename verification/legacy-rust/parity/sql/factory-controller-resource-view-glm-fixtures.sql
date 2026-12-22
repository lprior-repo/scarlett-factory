\ir ../project-storage-fixtures.sql
INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('res-view-cold','local','Cold session synthetic','{}',now(),now()),
  ('res-view-alpha','resource-alpha','Alpha resource synthetic','{}',now(),now()),
  ('res-view-beta','resource-beta','Beta resource synthetic','{}',now(),now()),
  ('res-view-forked','resource-forked-only','Forked subagent synthetic','{"forkedSubagent":true}'::jsonb,now(),now()),
  ('res-view-foreign','foreign-synthetic','Foreign resource synthetic','{}',now(),now());
