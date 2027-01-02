//! Opt-in storage for a dedicated, single-user native installation.
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[path = "factory-observability-changes-status.rs"]
mod changes_status;

#[path = "factory-observability-branch-changes.rs"]
mod branch_changes;
#[path = "factory-observability-signal-changes.rs"]
mod signal_changes;
#[path = "factory-observability-trace-changes.rs"]
pub(crate) mod trace_changes;

#[cfg(test)]
#[path = "factory-observability-changes-concurrency-tests.rs"]
mod changes_concurrency_tests;

#[cfg(test)]
#[path = "factory-observability-changes-restore-tests.rs"]
mod changes_restore_tests;

#[cfg(test)]
#[path = "factory-observability-changes-readiness-tests.rs"]
mod changes_readiness_tests;

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct LocalObservabilityForTest;

pub(super) fn enabled() -> bool {
    matches!(
        crate::launch_environment::var("SCARLETT_LOCAL_OBSERVABILITY").as_deref(),
        Some("1" | "true")
    )
}

pub(crate) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    if !enabled() {
        return Ok(());
    }
    install(pool).await
}

#[cfg(test)]
pub(crate) async fn install_for_test(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
         VALUES ('00000000-0000-4000-8000-000000000001','local','local','Fixture',now(),now())
         ON CONFLICT (id) DO NOTHING",
    )
    .execute(pool)
    .await?;
    install(pool).await?;
    sqlx::raw_sql(
        "ALTER TABLE scarlett_ai_spans ALTER COLUMN project_id
           SET DEFAULT '00000000-0000-4000-8000-000000000001';
         ALTER TABLE scarlett_observability_events ALTER COLUMN project_id
           SET DEFAULT '00000000-0000-4000-8000-000000000001';",
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS scarlett_observability_events (
             kind text NOT NULL CHECK (kind IN ('metric','log','score','feedback')),
             id text NOT NULL,
             payload jsonb NOT NULL CHECK (jsonb_typeof(payload)='object'),
             timestamp timestamptz NOT NULL DEFAULT now(),
             PRIMARY KEY(kind, id)
         );
         CREATE INDEX IF NOT EXISTS scarlett_observability_events_by_time
           ON scarlett_observability_events(kind, timestamp DESC, id DESC);
         CREATE INDEX IF NOT EXISTS scarlett_observability_events_by_trace
           ON scarlett_observability_events((payload->>'traceId'), (payload->>'spanId'));",
    )
    .execute(pool)
    .await?;
    trace_changes::install(pool).await?;
    signal_changes::install(pool).await?;
    branch_changes::install(pool).await?;
    super::observability_scope::migrate(pool).await
}

// Only persist timing and aggregate verdicts. Never copy source, findings,
// credentials, file paths or command output into telemetry.
pub(super) async fn record_review_for(
    pool: &PgPool,
    project: Uuid,
    organization_id: &str,
    user_id: &str,
    started: DateTime<Utc>,
    certificate: &Value,
) -> Result<(), sqlx::Error> {
    let Some(approved) = certificate["approved"].as_bool() else {
        return Ok(());
    };
    let ended = Utc::now();
    let elapsed = (ended - started).num_milliseconds().max(0);
    let trace = Uuid::new_v4().simple().to_string();
    let span = Uuid::new_v4().simple().to_string()[..16].to_owned();
    let mut tx = pool.begin().await?;
    sqlx::query(r#"INSERT INTO scarlett_ai_spans
         ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "endedAt", "createdAt",
         "entityType", "entityId", "entityName", "serviceName", environment, tags, output, "startedAtZ", "endedAtZ", "createdAtZ", "organizationId", "userId", project_id)
        VALUES ($1,$2,'Verification review','workflow_run',false,$3,$4,$4,
                'workflow_run','verified-factory','Verified Factory','scarlett','local','["verification"]'::jsonb,$5,$6,$7,$7,$8,$9,$10)"#)
        .bind(&trace).bind(&span).bind(started.naive_utc()).bind(ended.naive_utc())
        .bind(json!({"approved":approved})).bind(started).bind(ended).bind(project)
        .bind(organization_id).bind(user_id).execute(&mut *tx).await?;
    for (kind, mut event) in [
        (
            "metric",
            json!({"name":"verification.duration_ms","value":elapsed,"labels":{"verdict": if approved {"approved"} else {"rejected"}}}),
        ),
        (
            "log",
            json!({
                "level":"info",
                "message": if approved {"Verification approved"} else {"Verification rejected"},
                "pid":std::process::id(),
                "hostname":crate::launch_environment::var("HOSTNAME").unwrap_or_else(|| "localhost".to_owned())
            }),
        ),
        (
            "score",
            json!({"scorerId":"verified-factory","score":u8::from(approved),"scoreSource":"automated"}),
        ),
    ] {
        let id = Uuid::new_v4().to_string();
        event[format!("{kind}Id")] = json!(id);
        event["timestamp"] = json!(ended.to_rfc3339());
        event["traceId"] = json!(trace);
        event["spanId"] = json!(span);
        event["entityType"] = json!("workflow_run");
        event["entityName"] = json!("Verified Factory");
        event["entityId"] = json!("verified-factory");
        event["environment"] = json!("local");
        event["organizationId"] = json!(organization_id);
        event["userId"] = json!(user_id);
        event["projectId"] = json!(project);
        event["serviceName"] = json!("scarlett");
        event["tags"] = json!(["verification"]);
        if kind == "score" {
            sqlx::query(
                r#"INSERT INTO public.scarlett_scorers
                    (id, "userId", "organizationId", "scorerId", "entityId", "entityType",
                     "runId", "traceId", "spanId", scorer, score, input, output, entity, source,
                     "projectId", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
                   VALUES ($1, $8, $9, 'verified-factory', 'verified-factory', 'workflow_run',
                           $2, $2, $3, '{"name":"Verified Factory"}', $4, '{}', $5,
                           '{"name":"Verified Factory"}', 'LIVE', $10, $6, $6, $7, $7)"#,
            )
            .bind(&id)
            .bind(&trace)
            .bind(&span)
            .bind(f64::from(u8::from(approved)))
            .bind(json!({"approved":approved}))
            .bind(ended.naive_utc())
            .bind(ended)
            .bind(user_id)
            .bind(organization_id)
            .bind(project)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("INSERT INTO scarlett_observability_events(kind,id,payload,timestamp,project_id) VALUES ($1,$2,$3,$4,$5)")
            .bind(kind).bind(&id).bind(event).bind(ended).bind(project).execute(&mut *tx).await?;
    }
    tx.commit().await
}
