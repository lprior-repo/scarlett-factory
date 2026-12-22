-- LocalFactoryAuth identity is "local" (@scarlett/factory/dist/local-auth.js:2-7); memory routes default to that viewer (@scarlett/factory/dist/routes/session-access.js:174-190).
-- Scarlett schemas: @scarlett/core/dist/constants-CFWgIaqA.js:3879-3935; PG timestamp columns: @scarlett/pg/dist/index.js:3044-3057.
-- Message content uses @scarlett/core/dist/agent/message-list/state/types.d.ts:91-104 ScarlettMessageContentV2.
CREATE TABLE IF NOT EXISTS scarlett_threads (
  id text PRIMARY KEY NOT NULL,
  "resourceId" text NOT NULL,
  title text NOT NULL,
  metadata jsonb,
  "createdAt" timestamp NOT NULL,
  "updatedAt" timestamp NOT NULL,
  "createdAtZ" timestamptz DEFAULT NOW(),
  "updatedAtZ" timestamptz DEFAULT NOW()
);
CREATE TABLE IF NOT EXISTS scarlett_messages (
  id text PRIMARY KEY NOT NULL,
  thread_id text NOT NULL,
  content text NOT NULL,
  role text NOT NULL,
  type text NOT NULL,
  "createdAt" timestamp NOT NULL,
  "createdAtZ" timestamptz DEFAULT NOW(),
  "resourceId" text
);
CREATE TABLE IF NOT EXISTS scarlett_resources (
  id text PRIMARY KEY NOT NULL,
  "workingMemory" text,
  metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
  "createdAt" timestamp NOT NULL,
  "updatedAt" timestamp NOT NULL,
  "createdAtZ" timestamptz DEFAULT NOW(),
  "updatedAtZ" timestamptz DEFAULT NOW()
);
INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
VALUES
  ('memory-thread-a', 'local', 'Alpha thread', '{"rank":1}'::jsonb, '2025-01-01T00:00:00.000Z', '2025-01-01T00:00:00.000Z', '2025-01-01T01:00:00.000Z', '2025-01-01T01:00:00.000Z'),
  ('memory-thread-b', 'local', 'Beta thread', '{"rank":2}'::jsonb, '2025-01-02T00:00:00.000Z', '2025-01-02T00:00:00.000Z', '2025-01-02T01:00:00.000Z', '2025-01-02T01:00:00.000Z');
INSERT INTO scarlett_messages (id, thread_id, content, "createdAt", "createdAtZ", role, type, "resourceId")
VALUES
  ('memory-message-a1', 'memory-thread-a', '{"format":2,"parts":[{"type":"text","text":"first"}]}'::text, '2025-01-01T00:01:00.000Z', '2025-01-01T00:01:00.000Z', 'user', 'v2', 'local'),
  ('memory-message-a2', 'memory-thread-a', '{"format":2,"parts":[{"type":"text","text":"second"}]}'::text, '2025-01-01T00:02:00.000Z', '2025-01-01T00:02:00.000Z', 'assistant', 'v2', 'local');
