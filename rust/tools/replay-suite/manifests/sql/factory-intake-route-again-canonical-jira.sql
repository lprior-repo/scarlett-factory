SELECT jsonb_build_object(
    'card', (SELECT jsonb_build_object('id',b.id,'board',b.board,'stages',b.stages,
        'stageHistory',b.stage_history,'metadata',b.metadata,'revision',b.revision,
        'createdAt',b.created_at,'updatedAt',b.updated_at,'changedAt',b.changed_at)
        FROM factory_board_items b WHERE b.id::text='e3120000-0000-4000-8000-000000000401'),
    'work', (SELECT jsonb_build_object('id',w.id,'title',w.title,'revision',w.revision,
        'createdAt',w.created_at,'updatedAt',w.updated_at)
        FROM factory_work_items w WHERE w.id::text='e3110000-0000-4000-8000-000000000401'),
    'source', (SELECT jsonb_build_object('id',s.id,'provider',s.provider,'integrationId',s.integration_id,
        'sourceType',s.source_type,'externalId',s.external_id,'sourceKey',s.source_key,'key',s.key,'url',s.url,
        'state',s.state,'labels',s.labels,'author',s.author,'metadata',s.metadata,'role',s.role,
        'revision',s.revision,'createdAt',s.created_at,'updatedAt',s.updated_at,'syncedAt',s.synced_at)
        FROM factory_work_item_sources s WHERE s.id::text='e3130000-0000-4000-8000-000000000401'),
    'decisions', (SELECT jsonb_agg(jsonb_build_object('id',d.id,'outcome',d.outcome,
        'resolvedAt',d.resolved_at,'resolvedBy',d.resolved_by) ORDER BY d.id)
        FROM factory_intake_decisions d WHERE d.org_id='local'
            AND d.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND d.source_key='canonical-jira-fill-only'),
    'receipts', (SELECT jsonb_agg(jsonb_build_object('status',d.status,'attempts',d.attempts,
        'leaseCleared',d.lease_owner IS NULL AND d.lease_expires_at IS NULL,
        'failure',d.failure_code,'error',d.last_error,
        'decision',d.decision - 'idempotencyKey',
        'accepted',EXISTS(SELECT FROM factory_rule_evaluations e
            JOIN factory_rule_ingress i ON i.id::text=e.ingress_id
            WHERE e.id::text=d.evaluation_id AND i.identity=d.idempotency_key
                AND i.result->>'status'='accepted' AND i.result->'decisions'=jsonb_build_array(d.decision))
        ) ORDER BY d.idempotency_key)
        FROM factory_deferred_decisions d WHERE d.idempotency_key LIKE
            'intake-route-again:e3190001-0000-4000-8000-00000000040%'),
    'boardVersions', (SELECT v.version FROM factory_board_versions v
        WHERE v.org_id='local' AND v.factory_project_id='e3100000-0000-4000-8000-000000000001'),
    'childIngress', (SELECT count(*) FROM factory_rule_ingress i
        WHERE i.org_id='local' AND i.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND i.identity LIKE 'decision:intake-route-again:e3190001-0000-4000-8000-00000000040%'),
    'movedAudits', (SELECT count(*) FROM audit_events a
        WHERE a.org_id='local' AND a.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND a.action='factory.work_item.stage_moved'));

SELECT jsonb_build_object(
    'card', (SELECT jsonb_build_object('id',b.id,'board',b.board,'stages',b.stages,
        'stageHistory',b.stage_history,'metadata',b.metadata,'revision',b.revision,
        'changedAt',b.changed_at)
        FROM factory_board_items b WHERE b.id::text='e3120000-0000-4000-8000-000000000402'),
    'work', (SELECT jsonb_build_object('id',w.id,'title',w.title,'revision',w.revision)
        FROM factory_work_items w WHERE w.id::text='e3110000-0000-4000-8000-000000000402'),
    'source', (SELECT jsonb_build_object('id',s.id,'provider',s.provider,'integrationId',s.integration_id,
        'sourceType',s.source_type,'externalId',s.external_id,'sourceKey',s.source_key,'key',s.key,'url',s.url,
        'labels',s.labels,'author',s.author,'metadata',s.metadata,'role',s.role,'revision',s.revision,
        'updatedAt',s.updated_at,'syncedAt',s.synced_at)
        FROM factory_work_item_sources s WHERE s.id::text='e3130000-0000-4000-8000-000000000402'),
    'decision', (SELECT jsonb_build_object('outcome',d.outcome,'resolvedAt',d.resolved_at,
        'resolvedBy',d.resolved_by) FROM factory_intake_decisions d
        WHERE d.id::text='e3190001-0000-4000-8000-000000000405'),
    'receipt', (SELECT jsonb_build_object('status',d.status,'attempts',d.attempts,
        'leaseCleared',d.lease_owner IS NULL AND d.lease_expires_at IS NULL,
        'failure',d.failure_code,'error',d.last_error,
        'accepted',EXISTS(SELECT FROM factory_rule_evaluations e
            JOIN factory_rule_ingress i ON i.id::text=e.ingress_id
            WHERE e.id::text=d.evaluation_id AND i.identity=d.idempotency_key
                AND i.result->>'status'='accepted' AND i.result->'decisions'=jsonb_build_array(d.decision)))
        FROM factory_deferred_decisions d
        WHERE d.idempotency_key LIKE 'intake-route-again:e3190001-0000-4000-8000-000000000405:%'),
    'boardVersion', (SELECT v.version FROM factory_board_versions v
        WHERE v.org_id='local' AND v.factory_project_id='e3100000-0000-4000-8000-000000000001'),
    'childIngress', (SELECT count(*) FROM factory_rule_ingress i
        WHERE i.org_id='local' AND i.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND i.identity='decision:intake-route-again:e3190001-0000-4000-8000-000000000405'),
    'movedAudits', (SELECT count(*) FROM audit_events a
        WHERE a.org_id='local' AND a.factory_project_id='e3100000-0000-4000-8000-000000000001'
            AND a.action='factory.work_item.stage_moved'));
