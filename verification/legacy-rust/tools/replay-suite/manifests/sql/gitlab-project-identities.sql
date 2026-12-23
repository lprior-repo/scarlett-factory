BEGIN;
DELETE FROM intake_source_subscriptions WHERE id IN
 ('78000000-0000-4000-8000-000000000001','78000000-0000-4000-8000-000000000002','78000000-0000-4000-8000-000000000003');
DELETE FROM intake_source_subscriptions WHERE id='78000000-0000-4000-8000-000000000004';
INSERT INTO intake_org_settings(id,org_id,config,created_at,updated_at)
 VALUES ('78000000-0000-4000-8000-000000000010','local', :'config'::json, '2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')
 ON CONFLICT (org_id) DO UPDATE SET config=jsonb_set(COALESCE(intake_org_settings.config::jsonb,'{}'::jsonb),'{gitlab}',EXCLUDED.config::jsonb->'gitlab',true)::json,
 updated_at='2026-01-01T00:00:00Z';
INSERT INTO intake_source_subscriptions(id,org_id,integration_id,source_id,factory_project_id,labels,created_by_user_id,created_at,updated_at)
 VALUES
 ('78000000-0000-4000-8000-000000000001','local','gitlab',:'legacy','78000000-0000-4000-8000-000000000020','["Backend"]','local','2026-01-01T00:00:01Z','2026-01-01T00:00:01Z'),
 ('78000000-0000-4000-8000-000000000002','local','gitlab',:'legacy_b','78000000-0000-4000-8000-000000000020','["Backend"]','local','2026-01-01T00:00:02Z','2026-01-01T00:00:02Z'),
 ('78000000-0000-4000-8000-000000000003','local','gitlab',:'canonical','78000000-0000-4000-8000-000000000020','["Different"]','local','2026-01-01T00:00:03Z','2026-01-01T00:00:03Z'),
 ('78000000-0000-4000-8000-000000000004','identity-unrelated','gitlab',:'legacy','78000000-0000-4000-8000-000000000021',NULL,'local','2026-01-01T00:00:04Z','2026-01-01T00:00:04Z');
-- Keep legacy source IDs distinct so the duplicate scenario collapses two real identities.
DELETE FROM intake_source_subscriptions WHERE id='78000000-0000-4000-8000-000000000002' AND :'case' <> 'duplicate';
DELETE FROM intake_source_subscriptions WHERE id='78000000-0000-4000-8000-000000000003' AND :'case' <> 'conflict';
COMMIT;

SELECT jsonb_build_object(
 'subscriptions',(SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.id),'[]'::jsonb) FROM intake_source_subscriptions s
   WHERE s.id IN ('78000000-0000-4000-8000-000000000001','78000000-0000-4000-8000-000000000002','78000000-0000-4000-8000-000000000003','78000000-0000-4000-8000-000000000004')),
 'config',(SELECT to_jsonb(c) FROM intake_org_settings c WHERE c.org_id='local'),
 'matching_audit',(SELECT COALESCE(jsonb_agg(jsonb_build_object('org_id',a.org_id,'actor_id',a.actor_id,'actor_type',a.actor_type,'action',a.action,'targets',a.targets,'metadata',a.metadata,'factory_project_id',a.factory_project_id,'project_repository_id',a.project_repository_id) ORDER BY a.occurred_at,a.id),'[]'::jsonb)
   FROM audit_events a WHERE a.org_id='local' AND a.action='factory.intake.config_updated'
   AND a.targets::jsonb @> jsonb_build_array(jsonb_build_object('type','intake_source','id',:'canonical'))),
 'org_audit',(SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id),'[]'::jsonb)
   FROM audit_events a WHERE a.org_id='local')
)::text;
