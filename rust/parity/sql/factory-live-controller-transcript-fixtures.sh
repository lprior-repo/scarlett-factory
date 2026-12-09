# Verbatim SQL from factory-live-controller-transcript-fixtures.sql. Usage: . sql/factory-live-controller-transcript-fixtures.sh; factory_live_controller_transcript_fixtures_sql | psql ...
factory_live_controller_transcript_fixtures_sql() {
  cat <<'SQL'
-- Disposable-lab fixtures replaying the persisted rows behind the live controller HTTP capture
-- (factory-live-controller-http-original.json): the signal and assistant v2 messages the capture
-- stored for session live-http-thread on the local resource. Load after the server has created
-- the Mastra schema. Re-runnable: the fixed ids are deleted and inserted again.

BEGIN;

DO $$
BEGIN
  IF current_database() <> 'scarlett_rust_parity' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
  IF to_regclass('mastra_threads') IS NULL
     OR to_regclass('mastra_messages') IS NULL THEN
    RAISE EXCEPTION 'start the server once so the Mastra schema exists before loading fixtures';
  END IF;
END $$;

DELETE FROM mastra_messages WHERE thread_id = 'live-http-thread';
DELETE FROM mastra_threads WHERE id = 'live-http-thread';

INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('live-http-thread', 'local', 'Live controller capture', '{}', '2026-12-09 07:53:12.322+00', '2026-12-09 07:53:12.412+00');

INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('10b31b9d-fc82-49c6-ab9a-215ba56bc22c', 'live-http-thread',
   '{"format":2,"parts":[{"type":"text","text":"live controller oracle","createdAt":1796802792336,"providerMetadata":{"mastra":{"tokenEstimate":{"v":8,"source":"v8:tokenx","key":"text:d78cedf4d597e740053d59a502785919b68e7c5a701af7c77fb6726617321128","tokens":4}}}}],"providerMetadata":{"mastra":{"author":{"id":"local"}}},"metadata":{"signal":{"id":"10b31b9d-fc82-49c6-ab9a-215ba56bc22c","type":"user","tagName":"user","createdAt":"2026-12-09T07:53:12.336Z","acceptedAt":"2026-12-09T07:53:12.322Z","author":{"id":"local"}}}}',
   'signal', 'user',
   '2026-12-09 07:53:12.336+00', '2026-12-09 07:53:12.336+00', 'local'),
  ('1e84430a-56c0-4551-ac4a-0e4e34d1754f', 'live-http-thread',
   '{"format":2,"parts":[{"type":"text","text":"oracle:live controller oracle","createdAt":1796802792412,"providerMetadata":{"mastra":{"tokenEstimate":{"v":8,"source":"v8:tokenx","key":"text:53ab65a0e0ee10f433c3852b36f9058338613e4d64ad5bae435d548b1a474dd7","tokens":6}}}}],"content":"oracle:live controller oracle","metadata":{"modelId":"echo","provider":"live-http-oracle"}}',
   'assistant', 'v2',
   '2026-12-09 07:53:12.412+00', '2026-12-09 07:53:12.412+00', 'local');

COMMIT;
SQL
}
