#!/usr/bin/env bash
set -euo pipefail
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" <<'SQL'
DO $$
BEGIN
  IF to_regclass('mastra_threads') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END
$$;
DELETE FROM mastra_threads WHERE id LIKE 'owner-glm-%';
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES
  ('owner-glm-t-same-org','local','Same org synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-other-org','local','Other org synthetic','{"ownerId":"team-alpha"}',now(),now()),
  ('owner-glm-t-no-meta','local','No metadata synthetic',NULL,now(),now()),
  ('owner-glm-t-empty-meta','local','Empty metadata synthetic','{}',now(),now()),
  ('owner-glm-t-already-local','local','Already local synthetic','{"ownerId":"local"}',now(),now()),
  ('owner-glm-t-foreign','foreign-resource','Foreign resource synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-orphan','owner-glm-orphan-sess','Orphan thread synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-resume-sess','local','Resume thread synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-missing-body','local','Missing body synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-malformed','local','Malformed body synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-plain','local','Plain content type synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-empty','local','Empty body synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-wellformed','local','Well formed body synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-scope','local','Removed scope synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-origin','local','Remote origin synthetic','{"ownerId":"code"}',now(),now()),
  ('owner-glm-t-never-thread','local','Never started thread synthetic','{"ownerId":"code"}',now(),now());
SQL