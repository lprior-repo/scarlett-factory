UPDATE memory_settings SET observer_model_id=:'observer' WHERE id='76700000-0000-4000-8000-000000000001';
UPDATE model_provider_credentials SET provider=:'provider' WHERE id='76800000-0000-4000-8000-000000000001';

SELECT 'sessions', jsonb_agg(
  CASE WHEN s.session_id IN ('parity-title-main','parity-title-wide','parity-title-trim',
                            'parity-title-private','parity-title-legacy')
       THEN to_jsonb(s)-'updated_at' ELSE to_jsonb(s) END ORDER BY s.session_id)::text
FROM source_control_sessions s WHERE s.id BETWEEN '76500000-0000-4000-8000-000000000001' AND '76500000-0000-4000-8000-000000000009';
SELECT 'threads', jsonb_agg(
  CASE WHEN t.id IN ('parity-title-main-newest','parity-title-wide','parity-title-trim',
                     'parity-title-private-legacy','parity-title-legacy','parity-title-late-failure')
       THEN to_jsonb(t)-ARRAY['updatedAt','updatedAtZ'] ELSE to_jsonb(t) END ORDER BY t.id)::text
FROM scarlett_threads t WHERE t.id LIKE 'parity-title-%';
SELECT 'bindings', jsonb_agg(to_jsonb(b) ORDER BY b.id)::text
FROM factory_run_bindings b WHERE b.id BETWEEN
  '76600000-0000-4000-8000-000000000001' AND '76600000-0000-4000-8000-000000000002';
