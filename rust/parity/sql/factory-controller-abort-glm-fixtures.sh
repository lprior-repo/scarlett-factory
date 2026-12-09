#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" <<'SQL'
DO $$
BEGIN
  IF to_regclass('mastra_threads') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Factory schema exists before loading fixtures';
  END IF;
END
$$;
DELETE FROM mastra_threads WHERE id = 'abort-glm-thread';
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('abort-glm-thread','local','Abort resume synthetic','{}',now(),now());
SQL
