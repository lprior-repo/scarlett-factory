use super::*;

const DIMENSIONS: [&str; 5] = [
    "entity-types",
    "entity-names",
    "service-names",
    "environments",
    "tags",
];

async fn seed_discovery(lab: &Lab) -> TestResult {
    let now: String = sqlx::query_scalar(
        "SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')",
    )
    .fetch_one(lab.pool())
    .await?;
    for (prefix, project) in [("", Some(PROJECT_A)), ("b-", Some(PROJECT_B)), ("n-", None)] {
        let text = |value: &str| format!("{prefix}{value}");
        let context = |source: &str, entity_type: &str, tags: &[&str]| {
            json!({
                "entityType": if project == Some(PROJECT_A) { entity_type } else { "scorer" },
                "entityName": text(&format!("{source}-entity")),
                "serviceName": text(&format!("{source}-service")),
                "environment": text(&format!("{source}-env")),
                "tags": tags.iter().map(|tag| text(tag)).collect::<Vec<_>>(),
            })
        };
        for (kind, suffix, timestamp, name, labels, source, entity_type, tags) in [
            (
                "metric",
                "1",
                now.as_str(),
                "a.y",
                json!({text("team"):text("red")}),
                "metric",
                "agent",
                &["alpha", "beta"][..],
            ),
            (
                "metric",
                "2",
                now.as_str(),
                "a.y",
                json!({text("team"):text("blue"),text("region"):text("eu")}),
                "metric",
                "agent",
                &["alpha"][..],
            ),
            (
                "metric",
                "3",
                now.as_str(),
                "b.x",
                json!({}),
                "metric",
                "agent",
                &[][..],
            ),
            (
                "metric",
                "old",
                "2020-01-01T00:00:00.000Z",
                "old",
                json!({text("old"):text("old")}),
                "old",
                "memory",
                &["old"][..],
            ),
            (
                "log",
                "1",
                now.as_str(),
                "log",
                json!({}),
                "log",
                "tool",
                &["gamma"][..],
            ),
            (
                "score",
                "1",
                now.as_str(),
                "score",
                json!({}),
                "score",
                "workflow_run",
                &["score-tag"][..],
            ),
            (
                "feedback",
                "1",
                now.as_str(),
                "feedback",
                json!({}),
                "feedback",
                "workflow_step",
                &["feedback-tag"][..],
            ),
        ] {
            let mut payload = context(source, entity_type, tags);
            payload["name"] = json!(text(name));
            payload["labels"] = labels;
            let id = format!("{prefix}{kind}-{suffix}");
            insert_signal(lab.pool(), project, kind, &id, timestamp, payload).await?;
        }
        let span = context("span", "agent", &["delta"]);
        sqlx::query(
            r#"INSERT INTO scarlett_ai_spans
                 ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt",
                  "entityType","entityName","serviceName",environment,tags,project_id)
               VALUES ($1,'root','Discovery','agent_run',false,
                       now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC',$2,$3,$4,$5,$6,$7)"#,
        )
        .bind(text("trace"))
        .bind(span["entityType"].as_str())
        .bind(span["entityName"].as_str())
        .bind(span["serviceName"].as_str())
        .bind(span["environment"].as_str())
        .bind(&span["tags"])
        .bind(project)
        .execute(lab.pool())
        .await?;
    }
    Ok(())
}

async fn discovers(cases: &[(&str, Value)]) -> TestResult {
    let lab = Lab::start().await?;
    seed_discovery(&lab).await?;
    for (path, expected) in cases {
        let actual = lab
            .get(PROJECT_A, &format!("/api/observability/discovery/{path}"))
            .await?;
        assert_eq!(actual, *expected, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn metric_names_are_recent_sorted_prefixed_limited_and_scoped() -> TestResult {
    discovers(&[
        ("metric-names", json!({"names":["a.y","b.x"]})),
        ("metric-names?prefix=b&limit=1", json!({"names":["b.x"]})),
        ("metric-names?limit=1", json!({"names":["a.y"]})),
        ("metric-names?prefix=b-", json!({"names":[]})),
    ])
    .await
}

#[tokio::test]
async fn metric_label_keys_are_distinct_and_scoped() -> TestResult {
    discovers(&[
        (
            "metric-label-keys?metricName=a.y",
            json!({"keys":["region","team"]}),
        ),
        ("metric-label-keys?metricName=b-a.y", json!({"keys":[]})),
    ])
    .await
}

#[tokio::test]
async fn metric_label_values_are_sorted_and_scoped() -> TestResult {
    discovers(&[
        (
            "metric-label-values?metricName=a.y&labelKey=team",
            json!({"values":["blue","red"]}),
        ),
        (
            "metric-label-values?metricName=b-a.y&labelKey=b-team",
            json!({"values":[]}),
        ),
    ])
    .await
}

#[tokio::test]
async fn every_signal_discovery_excludes_null_empty_and_foreign_values_before_the_limit()
-> TestResult {
    let lab = Lab::start().await?;
    for kind in ["metric", "log", "score", "feedback"] {
        sqlx::query(
            "INSERT INTO scarlett_observability_events (kind, id, payload, timestamp, project_id)
             SELECT $1, 'empty-' || n,
                    jsonb_build_object('entityType', value, 'entityName', value,
                                       'serviceName', value, 'environment', value,
                                       'tags', jsonb_build_array(value)),
                    now(), $2
             FROM (SELECT n, CASE n WHEN 1 THEN NULL WHEN 2 THEN ''
                              ELSE 'dimension-' || lpad(n::text, 4, '0') END AS value
                   FROM generate_series(1, 1002) n) seeded",
        )
        .bind(kind)
        .bind(PROJECT_A)
        .execute(lab.pool())
        .await?;
        sqlx::query(
            "INSERT INTO scarlett_observability_events (kind, id, payload, timestamp, project_id)
             VALUES ($1, 'foreign-empty',
                     '{\"entityType\":\"foreign\",\"entityName\":\"foreign\",\"serviceName\":\"foreign\",\"environment\":\"foreign\",\"tags\":[\"foreign\"]}',
                     now(), $2)",
        )
        .bind(kind)
        .bind(PROJECT_B)
        .execute(lab.pool())
        .await?;
        for (dimension, key) in [
            ("entity-types", "entityTypes"),
            ("entity-names", "names"),
            ("service-names", "serviceNames"),
            ("environments", "environments"),
            ("tags", "tags"),
        ] {
            let body = lab
                .get(
                    PROJECT_A,
                    &format!("/api/observability/discovery/{dimension}"),
                )
                .await?;
            let values = body[key].as_array().ok_or("missing discovery values")?;
            assert_eq!(values.len(), 1000, "{kind} {dimension}");
            assert_eq!(
                values.first(),
                Some(&json!("dimension-0003")),
                "{kind} {dimension}"
            );
            assert_eq!(
                values.last(),
                Some(&json!("dimension-1002")),
                "{kind} {dimension}"
            );
            assert!(
                !values.iter().any(|value| value == "foreign"),
                "{kind} {dimension}"
            );
        }
        sqlx::query("DELETE FROM scarlett_observability_events WHERE kind=$1")
            .bind(kind)
            .execute(lab.pool())
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn entity_types_come_from_spans_and_every_signal() -> TestResult {
    discovers(&[(
        "entity-types",
        json!({"entityTypes":["agent","tool","workflow_run","workflow_step"]}),
    )])
    .await
}

#[tokio::test]
async fn entity_names_apply_the_entity_type() -> TestResult {
    discovers(&[
        (
            "entity-names",
            json!({"names":["feedback-entity","log-entity","metric-entity","score-entity","span-entity"]}),
        ),
        (
            "entity-names?entityType=agent",
            json!({"names":["metric-entity","span-entity"]}),
        ),
        (
            "entity-names?entityType=tool",
            json!({"names":["log-entity"]}),
        ),
        (
            "entity-names?entityType=workflow_run",
            json!({"names":["score-entity"]}),
        ),
        (
            "entity-names?entityType=workflow_step",
            json!({"names":["feedback-entity"]}),
        ),
    ])
    .await
}

#[tokio::test]
async fn service_names_come_from_every_signal() -> TestResult {
    discovers(&[(
        "service-names",
        json!({"serviceNames":["feedback-service","log-service","metric-service","score-service","span-service"]}),
    )])
    .await
}

#[tokio::test]
async fn environments_come_from_every_signal() -> TestResult {
    discovers(&[(
        "environments",
        json!({"environments":["feedback-env","log-env","metric-env","score-env","span-env"]}),
    )])
    .await
}

#[tokio::test]
async fn tags_are_single_values_filtered_by_entity_type() -> TestResult {
    discovers(&[
        (
            "tags",
            json!({"tags":["alpha","beta","delta","feedback-tag","gamma","score-tag"]}),
        ),
        ("tags?entityType=tool", json!({"tags":["gamma"]})),
        (
            "tags?entityType=agent",
            json!({"tags":["alpha","beta","delta"]}),
        ),
        (
            "tags?entityType=workflow_run",
            json!({"tags":["score-tag"]}),
        ),
        (
            "tags?entityType=workflow_step",
            json!({"tags":["feedback-tag"]}),
        ),
    ])
    .await
}

#[tokio::test]
async fn discovery_reads_through_the_project_indexes() -> TestResult {
    use crate::units::observability_scope::{ensure_performance_indexes, performance_index_pool};

    let lab = Lab::start().await?;
    ensure_performance_indexes(performance_index_pool(lab.pool()).await?).await;
    seed_discovery(&lab).await?;
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind, id, payload, timestamp, project_id)
         SELECT 'log', 'bulk-' || n, '{\"serviceName\":\"bulk\"}', now(), $1
         FROM generate_series(1, 10000) n",
    )
    .bind(PROJECT_B)
    .execute(lab.pool())
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt",project_id)
           SELECT 'bulk-' || n,'root','Bulk','agent_run',false,
                  now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC',$1
           FROM generate_series(1, 10000) n"#,
    )
    .bind(PROJECT_B)
    .execute(lab.pool())
    .await?;
    sqlx::raw_sql("ANALYZE scarlett_observability_events; ANALYZE scarlett_ai_spans")
        .execute(lab.pool())
        .await?;
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/observability/discovery/tags")
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(PROJECT_HEADER, PROJECT_A.to_string())
        .body(Body::empty())?;
    let scope = crate::units::observability_scope::resolve(lab.pool(), &request)
        .await
        .map_err(|(status, body)| format!("{status}: {body}"))?;
    for dimension in DIMENSIONS {
        let sql = crate::units::observability_discovery::dimension_sql_for_test(
            &format!("/api/observability/discovery/{dimension}"),
            &scope,
        )
        .ok_or("missing discovery dimension")?;
        let explain = format!("EXPLAIN {sql}");
        let plan = sqlx::query_scalar::<_, String>(&explain)
            .fetch_all(lab.pool())
            .await?
            .join("\n");
        for indexes in [
            ["scarlett_observability_events_by_project", "scarlett_observability_events_by_org_project"],
            ["scarlett_ai_spans_by_project", "scarlett_ai_spans_by_org_project_trace"],
        ] {
            assert!(indexes.iter().any(|index| plan.contains(*index)), "{dimension} misses a project index from {indexes:?}:\n{plan}");
        }
    }
    Ok(())
}
