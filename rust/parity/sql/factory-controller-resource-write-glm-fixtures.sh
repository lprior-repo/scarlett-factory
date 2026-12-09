#!/usr/bin/env bash
set -euo pipefail
db=$1
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES
  ('rw-own','local','Own synthetic','{}','2026-01-01 00:00:00','2026-01-05 00:00:00','2026-01-01 00:00:00.001','2026-01-05 00:00:00.001'),
  ('rw-same','local','Same synthetic','{"team":"synthetic"}','2026-01-01 00:00:00','2026-01-04 00:00:00','2026-01-01 00:00:00.001','2026-01-04 00:00:00.001'),
  ('rw-recover','local','Recover synthetic','{}','2026-01-01 00:00:00','2026-01-03 00:00:00','2026-01-01 00:00:00.001','2026-01-03 00:00:00.001'),
  ('rw-foreign-thread','foreign-synthetic','Foreign synthetic','{}','2026-01-01 00:00:00','2026-01-02 00:00:00','2026-01-01 00:00:00.001','2026-01-02 00:00:00.001'),
  ('rw-foreign-recover','foreign-synthetic','Foreign recover synthetic','{}','2026-01-01 00:00:00','2026-01-02 00:00:00','2026-01-01 00:00:00.001','2026-01-02 00:00:00.001'),
  ('rw-target-thread','rw-target','Target resource synthetic','{}','2026-01-01 00:00:00','2026-01-02 00:00:00','2026-01-01 00:00:00.001','2026-01-02 00:00:00.001');
SQL
