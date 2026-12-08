-- Synthetic owner-transfer fixtures for the agent-controller HTTP oracle. Loaded after the app has started
-- against a fresh disposable database; fixed ids are replaced on every run.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DO $$
BEGIN
  IF current_database() !~ '^scarlett_rust_parity(_[0-9]+_[0-9]+)?$' THEN
    RAISE EXCEPTION 'owner-transfer fixtures refuse database %', current_database();
  END IF;
END $$;

CREATE TABLE IF NOT EXISTS mastra_threads (
  id text PRIMARY KEY NOT NULL,
  "resourceId" text NOT NULL,
  title text NOT NULL,
  metadata jsonb,
  "createdAt" timestamp without time zone NOT NULL,
  "updatedAt" timestamp without time zone NOT NULL,
  "createdAtZ" timestamp with time zone DEFAULT now(),
  "updatedAtZ" timestamp with time zone DEFAULT now()
);

DROP TRIGGER IF EXISTS parity_owner_fault ON mastra_threads;
DROP FUNCTION IF EXISTS parity_owner_fault();
DELETE FROM mastra_threads WHERE id LIKE 'owner-t-%';

INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('owner-t-same', 'local', 'owner same', '{"ownerId":"local"}', '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
  ('owner-t-other', 'local', 'owner other', '{"ownerId":"someone-else"}', '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
  ('owner-t-malformed', 'local', 'owner malformed', '{"ownerId":42}', '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
  ('owner-t-nometa', 'local', 'owner nometa', NULL, '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
  ('owner-t-wrong', 'other-resource', 'owner wrong resource', '{"ownerId":"someone-else"}', '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
  ('owner-t-fault', 'local', 'owner db fault', '{"ownerId":"someone-else"}', '2026-01-01 00:00:00', '2026-01-01 00:00:00');

-- Isolated DB fault: only this thread's owner write fails, with a fixed PG message the native path must echo.
CREATE FUNCTION parity_owner_fault() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'parity owner fault';
END $$;
CREATE TRIGGER parity_owner_fault BEFORE UPDATE ON mastra_threads
  FOR EACH ROW WHEN (OLD.id = 'owner-t-fault') EXECUTE FUNCTION parity_owner_fault();
COMMIT;
