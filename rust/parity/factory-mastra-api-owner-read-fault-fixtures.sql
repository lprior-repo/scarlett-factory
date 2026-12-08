-- Isolated SQL read fault for the owner-transfer oracle. Loaded after the owner-transfer seed check.
-- EXTRACT(EPOCH FROM 'infinity') is Infinity, so load_thread's ::bigint cast raises for this single row only.
BEGIN;
DO $$
BEGIN
  IF current_database() !~ '^scarlett_rust_parity(_[0-9]+_[0-9]+)?$' THEN
    RAISE EXCEPTION 'owner read-fault fixtures refuse database %', current_database();
  END IF;
END $$;

INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('owner-t-readfault', 'local', 'owner read fault', '{"ownerId":"someone-else"}', '2026-01-01 00:00:00', 'infinity');
COMMIT;
