#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/project-storage-fixtures.sql" >/dev/null
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('om-read-glm-foreign','foreign-synthetic','Foreign synthetic','{}',now(),now()),
  ('om-read-glm-no-record','local','Thread without a record synthetic','{}',now(),now()),
  ('om-read-glm-full','local','Seeded record synthetic','{}',now(),now()),
  ('om-read-glm-plain','local','Default record synthetic','{}',now(),now()),
  ('om-read-glm-empty-chunks','local','Empty chunks synthetic','{}',now(),now()),
  ('om-read-glm-string-chunks','local','String chunks synthetic','{}',now(),now()),
  ('om-read-glm-resource','om-read-glm-resource','Resource-scoped synthetic','{}',now(),now()),
  ('om-read-glm-retired','local','Superseded record synthetic','{}',now(),now());
INSERT INTO mastra_observational_memory
  (id,"lookupKey",scope,"resourceId","threadId",
   "activeObservations","activeObservationsPendingUpdate","originType",config,"generationCount",
   "totalTokensObserved","observationTokenCount","pendingMessageTokens",
   "isObserving","isReflecting","isBufferingObservation","isBufferingReflection",
   "lastBufferedAtTokens","lastBufferedAtTime","bufferedObservationChunks","bufferedObservationTokens",
   "bufferedReflection","bufferedReflectionTokens","bufferedReflectionInputTokens","reflectedObservationLineCount",
   metadata,"observedMessageIds","observedTimezone","supersededBy",
   "lastObservedAtZ","createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES
  ('om-read-glm-full','thread:om-read-glm-full','thread','local','om-read-glm-full',
   'Synthetic notes','Synthetic pending','initial','{"observation":{"messageTokens":100},"reflection":{"observationTokens":{"max":200}}}',3,
   31,10,24,false,false,true,false,
   7,'2026-01-02 03:04:05.678','[{"messageTokens":8,"tokenCount":3}]',6,
   'Synthetic reflection',4,5,2,
   '{"team":"synthetic"}','["m1","m2"]','Europe/Berlin',NULL,
   '2026-01-02 03:04:05.678+00','2026-01-01 00:00:00.001','2026-01-02 03:04:05.678','2026-01-01 00:00:00.001+00','2026-01-02 03:04:05.678+00'),
  ('om-read-glm-plain','thread:om-read-glm-plain','thread','local','om-read-glm-plain',
   '',NULL,'initial','{}',0,
   0,0,0,false,false,false,false,
   0,NULL,NULL,NULL,
   NULL,NULL,NULL,NULL,
   NULL,NULL,NULL,NULL,
   NULL,'2026-01-01 00:00:00.001','2026-01-01 00:00:00.001','2026-01-01 00:00:00.001+00','2026-01-01 00:00:00.001+00'),
  ('om-read-glm-empty-chunks','thread:om-read-glm-empty-chunks','thread','local','om-read-glm-empty-chunks',
   '',NULL,'initial','{}',1,
   0,0,9,false,false,false,true,
   0,NULL,'[]',NULL,
   NULL,NULL,NULL,NULL,
   NULL,NULL,NULL,NULL,
   NULL,'2026-01-01 00:00:00.001','2026-01-01 00:00:00.001','2026-01-01 00:00:00.001+00','2026-01-01 00:00:00.001+00'),
  ('om-read-glm-string-chunks','thread:om-read-glm-string-chunks','thread','local','om-read-glm-string-chunks',
   '',NULL,'initial','{}',0,
   0,0,0,false,false,false,false,
   0,NULL,'"[{\"messageTokens\":4,\"tokenCount\":2}]"'::jsonb,NULL,
   NULL,NULL,NULL,NULL,
   NULL,NULL,NULL,NULL,
   NULL,'2026-01-01 00:00:00.001','2026-01-01 00:00:00.001','2026-01-01 00:00:00.001+00','2026-01-01 00:00:00.001+00');
INSERT INTO mastra_observational_memory
  (id,"lookupKey",scope,"resourceId","threadId",
   "activeObservations","activeObservationsPendingUpdate","originType",config,"generationCount",
   "totalTokensObserved","observationTokenCount","pendingMessageTokens",
   "isObserving","isReflecting","isBufferingObservation","isBufferingReflection",
   "lastBufferedAtTokens","bufferedObservationTokens","bufferedReflection","bufferedReflectionTokens",
   "bufferedReflectionInputTokens","reflectedObservationLineCount","metadata","observedTimezone",
   "lastObservedAtZ","createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES
  ('om-read-glm-retired','thread:om-read-glm-full','thread','local','om-read-glm-full',
   'Retired notes',NULL,'initial','{}',2,
   20,5,11,false,false,false,false,
   0,NULL,NULL,NULL,
   NULL,NULL,NULL,NULL,
   NULL,'2025-12-31 00:00:00.001','2025-12-31 00:00:00.001','2025-12-31 00:00:00.001+00','2025-12-31 00:00:00.001+00');
INSERT INTO mastra_observational_memory
  (id,"lookupKey",scope,"resourceId","threadId",
   "activeObservations","activeObservationsPendingUpdate","originType",config,"generationCount",
   "totalTokensObserved","observationTokenCount","pendingMessageTokens",
   "isObserving","isReflecting","isBufferingObservation","isBufferingReflection",
   "lastBufferedAtTokens","bufferedReflection","bufferedReflectionTokens","bufferedReflectionInputTokens",
   "reflectedObservationLineCount","metadata","observedTimezone",
   "lastObservedAtZ","createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES
  ('om-read-glm-resource','resource:om-read-glm-resource','resource','om-read-glm-resource',NULL,
   'Resource notes',NULL,'initial','{"_overrides":{"observation":{"messageTokens":500}}}',2,
   50,40,30,true,true,false,false,
   3,'Resource reflection',12,34,
   9,'{"kind":"resource"}','UTC',
   '2026-01-05 06:07:08.009+00','2026-01-05 06:07:08.009','2026-01-05 06:07:08.009','2026-01-05 06:07:08.009+00','2026-01-05 06:07:08.009+00'),
  ('om-read-glm-foreign','thread:om-read-glm-foreign','thread','foreign-synthetic','om-read-glm-foreign',
   'Foreign notes',NULL,'initial','{}',1,
   1,1,1,false,false,false,false,
   0,NULL,NULL,NULL,
   NULL,NULL,NULL,
   NULL,'2026-01-01 00:00:00.001','2026-01-01 00:00:00.001','2026-01-01 00:00:00.001+00','2026-01-01 00:00:00.001+00'),
  ('om-read-glm-other-thread','thread:om-read-glm-other','thread','local','om-read-glm-other',
   'Other thread notes',NULL,'initial','{}',1,
   1,1,1,false,false,false,false,
   0,NULL,NULL,NULL,
   NULL,NULL,NULL,
   NULL,'2026-01-01 00:00:00.001','2026-01-01 00:00:00.001','2026-01-01 00:00:00.001+00','2026-01-01 00:00:00.001+00');
UPDATE mastra_observational_memory SET "supersededBy" = 'om-read-glm-full' WHERE id = 'om-read-glm-retired';
SQL
