use super::*;

#[tokio::test]
async fn mounted_discovery_scopes_sorts_and_filters_distinct_span_dimensions()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
            ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt",
             "entityType", "entityName", "serviceName", environment, tags, "organizationId", "userId", project_id)
           SELECT id, 'root', 'Discovery fixture', 'agent_run', false, now(), now(),
                  kind, entity, service, env, tags::jsonb, org, owner_id,
                  '00000000-0000-4000-8000-000000000001'::uuid
           FROM (VALUES
             ('disc-1','agent','alpha-agent','svc-zeta','production','["alpha","zeta"]','local','local'),
             ('disc-2','agent','alpha-agent','svc-alpha','staging','["alpha","beta"]',NULL,NULL),
             ('disc-3','agent','zeta-agent','svc-beta','production','["zeta","gamma"]','local',NULL),
             ('disc-4','agent','beta-agent','svc-alpha','development','["beta"]',NULL,'local'),
             ('disc-5','tool','search-tool','svc-tool','staging','["tool-only"]',NULL,NULL),
             ('disc-6','scorer','grade-scorer','svc-scorer','production','["beta","delta"]','local','local'),
             ('disc-7',NULL,'null-type-entity','','','[]','local','local'),
             ('disc-8','','','svc-empty-type','staging','["empty-type"]','local','local'),
             ('disc-9','workflow','foreign-org','svc-foreign-org','env-foreign-org','["foreign-org"]','peer',NULL),
             ('disc-10','processor','foreign-user','svc-foreign-user','env-foreign-user','["foreign-user"]',NULL,'peer')
           ) AS dimensions(id, kind, entity, service, env, tags, org, owner_id)"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
            ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt",
             "entityType", "entityName", "serviceName", environment, tags, "organizationId", "userId", project_id)
           VALUES ('disc-other-project', 'root', 'Discovery fixture', 'agent_run', false, now(), now(),
                   'foreign-project', 'foreign-project', 'foreign-project', 'foreign-project',
                   '["foreign-project"]'::jsonb, 'local', 'local', '11111111-1111-1111-1111-111111111111'::uuid)"#,
    )
    .execute(&fx.pool)
    .await?;
    let router = router_for(&fx).await?;
    for (path, expected) in [
        (
            "entity-types",
            json!({"entityTypes":["agent","scorer","tool"]}),
        ),
        (
            "entity-names",
            json!({"names":["alpha-agent","beta-agent","grade-scorer","null-type-entity","search-tool","zeta-agent"]}),
        ),
        (
            "entity-names?entityType=agent",
            json!({"names":["alpha-agent","beta-agent","zeta-agent"]}),
        ),
        (
            "service-names",
            json!({"serviceNames":["svc-alpha","svc-beta","svc-empty-type","svc-scorer","svc-tool","svc-zeta"]}),
        ),
        (
            "environments",
            json!({"environments":["development","production","staging"]}),
        ),
        (
            "tags",
            json!({"tags":["alpha","beta","delta","empty-type","gamma","tool-only","zeta"]}),
        ),
        (
            "tags?entityType=agent",
            json!({"tags":["alpha","beta","gamma","zeta"]}),
        ),
    ] {
        let (status, body) =
            get_json(&router, &format!("/api/observability/discovery/{path}")).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(body, expected, "{path}");
    }
    Ok(())
}
