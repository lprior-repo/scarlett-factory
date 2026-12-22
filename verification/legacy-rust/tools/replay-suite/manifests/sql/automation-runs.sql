WITH ingress AS (
 SELECT * FROM factory_rule_ingress WHERE identity LIKE 'external-orchestrator:8b000000-0000-4000-8000-%'
), evaluations AS (
 SELECT e.*, i.identity, i.factory_project_id, (e.created_at=i.created_at) AS same_timestamp
 FROM factory_rule_evaluations e JOIN ingress i ON i.id::text=e.ingress_id
), deferred AS (
 SELECT d.*, (d.created_at=e.created_at AND d.available_at=e.created_at AND d.updated_at=e.created_at) AS same_timestamp,
        (e.factory_project_id=d.factory_project_id AND e.identity=d.idempotency_key) AS same_scope
 FROM factory_deferred_decisions d LEFT JOIN evaluations e ON d.evaluation_id=e.id::text
 WHERE d.idempotency_key LIKE 'external-orchestrator:8b000000-0000-4000-8000-%'
)
SELECT jsonb_build_object(
 'ingress',(SELECT jsonb_agg(to_jsonb(i) ORDER BY i.factory_project_id,i.identity) FROM ingress i),
 'evaluations',(SELECT jsonb_agg(to_jsonb(e) ORDER BY e.factory_project_id,e.identity) FROM evaluations e),
 'deferred',(SELECT jsonb_agg(to_jsonb(d) ORDER BY d.factory_project_id,d.idempotency_key) FROM deferred d),
 'audit',(SELECT jsonb_agg(to_jsonb(a) ORDER BY a.factory_project_id,a.action,a.metadata::jsonb->>'requestId')
          FROM audit_events a WHERE a.metadata::jsonb->>'requestId' LIKE '8b000000-0000-4000-8000-%'));

CREATE FUNCTION parity_abort_automation_enqueue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'private late automation enqueue fault'; END $$;
CREATE TRIGGER parity_abort_automation_enqueue BEFORE INSERT ON factory_deferred_decisions
 FOR EACH ROW WHEN (NEW.idempotency_key='external-orchestrator:8b000000-0000-4000-8000-000000000099')
 EXECUTE FUNCTION parity_abort_automation_enqueue();
