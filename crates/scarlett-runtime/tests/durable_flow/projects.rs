use scarlett_runtime::flow::store::{
    history, projects, schema, shard, turn,
    types::{Record, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn started(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    schema::install(pool).await?;
    crate::seed_run(pool, project, key, "{}", 1, "{}", None).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn child_start_rejects_foreign_and_missing_parents_without_request_state()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let parent_project = format!("projects-parent-{}", Uuid::new_v4());
    let child_project = format!("projects-child-{}", Uuid::new_v4());
    let parent = started(&db.pool, &parent_project, "parent").await?;
    let graph_count_before: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.graph")
        .fetch_one(&db.pool)
        .await?;
    let foreign = crate::seed_run(
        &db.pool,
        &child_project,
        "foreign-parent",
        "{}",
        1,
        "{}",
        Some(parent),
    )
    .await
    .expect_err("foreign parent must fail");
    let missing = crate::seed_run(
        &db.pool,
        &child_project,
        "missing-parent",
        "{}",
        1,
        "{}",
        Some(Uuid::new_v4()),
    )
    .await
    .expect_err("missing parent must fail");
    assert!(matches!(foreign, sqlx::Error::Protocol(_)));
    assert!(matches!(missing, sqlx::Error::Protocol(_)));
    let request_runs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1")
            .bind(&child_project)
            .fetch_one(&db.pool)
            .await?;
    let request_inbox: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox i JOIN flow.run r ON r.run_id = i.run_id WHERE r.project_id = $1").bind(&child_project).fetch_one(&db.pool).await?;
    let graph_count_after: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.graph")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(request_runs, 0);
    assert_eq!(request_inbox, 0);
    assert_eq!(graph_count_after, graph_count_before);
    let child = crate::seed_run(
        &db.pool,
        &parent_project,
        "same-project-child",
        "{}",
        1,
        "{}",
        Some(parent),
    )
    .await?;
    let child_parent: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_run FROM flow.run WHERE run_id = $1")
            .bind(child)
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(child_parent, Some(parent));
    Ok(())
}

async fn append(pool: &PgPool, run: Uuid, records: Vec<Record>) -> Result<(), sqlx::Error> {
    let lease = super::lease(pool, run, "projects-test-worker").await?;
    let saved = turn::save(
        pool,
        &lease,
        &Save {
            records,
            ..Save::default()
        },
    )
    .await?;
    if !saved {
        return Err(sqlx::Error::Protocol(format!("save rejected for {run}")));
    }
    Ok(())
}

async fn finish(pool: &PgPool, run: Uuid, result: &str) -> Result<(), sqlx::Error> {
    let lease = super::lease(pool, run, "projects-test-worker").await?;
    let applied = sqlx::query_scalar::<_, Vec<i64>>("SELECT COALESCE(array_agg(inbox_id ORDER BY inbox_id), ARRAY[]::bigint[]) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let saved = turn::save(
        pool,
        &lease,
        &Save {
            applied,
            records: vec![Record {
                origin: "engine".into(),
                body: result.into(),
            }],
            finish: Some(("success".into(), result.into())),
            ..Save::default()
        },
    )
    .await?;
    if !saved {
        return Err(sqlx::Error::Protocol(format!("finish rejected for {run}")));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn same_start_key_is_scoped_to_project() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let first = started(&db.pool, "projects-a", "same-key").await?;
    let second = started(&db.pool, "projects-b", "same-key").await?;
    assert_ne!(first, second);
    assert_eq!(
        projects::status(&db.pool, "projects-a", first).await?,
        Some("running".into())
    );
    assert_eq!(
        projects::status(&db.pool, "projects-b", second).await?,
        Some("running".into())
    );
    assert_eq!(
        projects::status(&db.pool, "projects-a", second).await?,
        None
    );
    assert_eq!(projects::status(&db.pool, "projects-b", first).await?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn distinct_workflows_and_inputs_replay_with_project_boundary() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let project_a = "distinct-workflow-a";
    let project_b = (1..10_000)
        .map(|n| format!("distinct-workflow-b-{n}"))
        .find(|project| shard::for_project(project) == shard::for_project(project_a))
        .ok_or_else(|| sqlx::Error::Protocol("could not find project on shared shard".into()))?;
    let key = "shared-start-key";
    let graph_a = r#"{"workflow":"alpha","step":"a"}"#;
    let graph_b = r#"{"workflow":"beta","step":"b"}"#;
    let input_a = r#"{"request":"alpha-input"}"#;
    let input_b = r#"{"request":"beta-input"}"#;
    let run_a = crate::seed_run(&db.pool, project_a, key, graph_a, 1, input_a, None).await?;
    let run_b = crate::seed_run(&db.pool, &project_b, key, graph_b, 1, input_b, None).await?;
    assert_ne!(run_a, run_b);
    let digests: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT graph_digest FROM flow.run WHERE run_id IN ($1, $2) ORDER BY project_id",
    )
    .bind(run_a)
    .bind(run_b)
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(digests.len(), 2);
    assert_ne!(digests[0], digests[1]);
    let inputs: Vec<Vec<u8>> = sqlx::query_scalar("SELECT i.body FROM flow.inbox i JOIN flow.run r ON r.run_id = i.run_id WHERE i.run_id IN ($1, $2) AND i.dedupe_key = 'start' ORDER BY r.project_id")
        .bind(run_a).bind(run_b).fetch_all(&db.pool).await?;
    assert_eq!(inputs.len(), 2);
    assert_ne!(inputs[0], inputs[1]);
    assert_eq!(super::unpack(&inputs[0]), input_a);
    assert_eq!(super::unpack(&inputs[1]), input_b);
    append(
        &db.pool,
        run_a,
        vec![Record {
            origin: "host".into(),
            body: r#"{"history":"alpha"}"#.into(),
        }],
    )
    .await?;
    append(
        &db.pool,
        run_b,
        vec![Record {
            origin: "engine".into(),
            body: r#"{"history":"beta"}"#.into(),
        }],
    )
    .await?;
    let lease_a = super::lease(&db.pool, run_a, "projects-test-worker").await?;
    let lease_b = super::lease(&db.pool, run_b, "projects-test-worker").await?;
    let (replayed_graph_a, replayed_a) = history::load(&db.pool, &lease_a).await?;
    let (replayed_graph_b, replayed_b) = history::load(&db.pool, &lease_b).await?;
    assert_eq!(replayed_graph_a, graph_a);
    assert_eq!(replayed_graph_b, graph_b);
    assert_eq!(replayed_a[0].body, r#"{"history":"alpha"}"#);
    assert_eq!(replayed_b[0].body, r#"{"history":"beta"}"#);
    assert_eq!(
        projects::status(&db.pool, project_a, run_a).await?,
        Some("running".into())
    );
    assert_eq!(
        projects::status(&db.pool, &project_b, run_b).await?,
        Some("running".into())
    );
    assert_eq!(
        projects::records(&db.pool, project_a, run_a, 0, -1, 100).await?,
        replayed_a
    );
    assert_eq!(
        projects::records(&db.pool, &project_b, run_b, 0, -1, 100).await?,
        replayed_b
    );
    assert!(
        projects::records(&db.pool, project_a, run_b, 0, -1, 100)
            .await?
            .is_empty()
    );
    assert!(
        projects::records(&db.pool, &project_b, run_a, 0, -1, 100)
            .await?
            .is_empty()
    );
    assert_eq!(projects::status(&db.pool, project_a, run_b).await?, None);
    assert_eq!(projects::status(&db.pool, &project_b, run_a).await?, None);
    let duplicate_a = crate::seed_run(&db.pool, project_a, key, graph_b, 1, input_b, None)
        .await
        .expect_err("changed workflow and input must reject duplicate");
    assert!(matches!(duplicate_a, sqlx::Error::Protocol(_)));
    let duplicate_b = crate::seed_run(&db.pool, &project_b, key, graph_a, 1, input_a, None)
        .await
        .expect_err("changed workflow and input must reject duplicate");
    assert!(matches!(duplicate_b, sqlx::Error::Protocol(_)));
    let run_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id IN ($1, $2) AND start_key = $3",
    )
    .bind(project_a)
    .bind(&project_b)
    .bind(key)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(run_count, 2);
    assert!(!projects::send(&db.pool, project_a, run_b, "cross-boundary", "{}").await?);
    assert!(!projects::send(&db.pool, &project_b, run_a, "cross-boundary", "{}").await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_status_and_pending_work_remain_project_scoped() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let halted = started(&db.pool, "same-key-halted", "same-key").await?;
    let queued = started(&db.pool, "same-key-queued", "same-key").await?;
    sqlx::query("UPDATE flow.run SET status = 'halted', finished_at = now() WHERE run_id = $1")
        .bind(halted)
        .execute(&db.pool)
        .await?;
    assert_eq!(
        projects::status(&db.pool, "same-key-halted", halted).await?,
        Some("halted".into())
    );
    assert_eq!(
        projects::status(&db.pool, "same-key-queued", queued).await?,
        Some("running".into())
    );
    assert_eq!(
        projects::status(&db.pool, "same-key-halted", queued).await?,
        None
    );
    assert_eq!(
        projects::status(&db.pool, "same-key-queued", halted).await?,
        None
    );
    assert!(
        !projects::send(
            &db.pool,
            "same-key-halted",
            halted,
            "pending",
            "{\"project\":\"halted\"}"
        )
        .await?
    );
    assert!(
        projects::send(
            &db.pool,
            "same-key-queued",
            queued,
            "pending",
            "{\"project\":\"queued\"}"
        )
        .await?
    );
    let pending = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'pending'",
    )
    .bind(queued)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(pending, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn same_key_cross_project_reads_do_not_leak_terminal_data() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let project_a = started(&db.pool, "nested-a", "same-key").await?;
    let project_b = started(&db.pool, "nested-b", "same-key").await?;
    append(
        &db.pool,
        project_a,
        vec![Record {
            origin: "host".into(),
            body: "{\"private\":\"a\"}".into(),
        }],
    )
    .await?;
    append(
        &db.pool,
        project_b,
        vec![Record {
            origin: "engine".into(),
            body: "{\"private\":\"b\"}".into(),
        }],
    )
    .await?;
    finish(&db.pool, project_a, "{\"result\":\"a\"}").await?;
    finish(&db.pool, project_b, "{\"result\":\"b\"}").await?;
    assert_eq!(
        projects::status(&db.pool, "nested-a", project_a).await?,
        Some("success".into())
    );
    assert_eq!(
        projects::status(&db.pool, "nested-b", project_a).await?,
        None
    );
    assert_eq!(
        projects::status(&db.pool, "nested-a", project_b).await?,
        None
    );
    assert_eq!(
        projects::records(&db.pool, "nested-a", project_b, 0, -1, 100).await?,
        Vec::new()
    );
    assert_eq!(
        projects::records(&db.pool, "nested-b", project_a, 0, -1, 100).await?,
        Vec::new()
    );
    assert!(!projects::send(&db.pool, "nested-a", project_b, "result", "{\"leak\":true}").await?);
    assert!(!projects::send(&db.pool, "nested-b", project_a, "result", "{\"leak\":true}").await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn send_is_project_scoped_and_preserves_exact_json() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let first = started(&db.pool, "send-a", "same-key").await?;
    let second = started(&db.pool, "send-b", "same-key").await?;
    let body = "{\"z\": [1, 2], \"a\":true}";
    assert!(projects::send(&db.pool, "send-a", first, "notice", body).await?);
    assert!(!projects::send(&db.pool, "send-b", first, "notice", body).await?);
    assert!(!projects::send(&db.pool, "send-a", second, "notice", body).await?);
    let step_error = projects::send(&db.pool, "send-a", first, "step:0:1:0", body)
        .await
        .expect_err("reserved step key must be rejected");
    assert!(matches!(step_error, sqlx::Error::Protocol(_)));
    let scope_error = projects::send(&db.pool, "send-a", first, "scope:0:1:1", body)
        .await
        .expect_err("reserved scope key must be rejected");
    assert!(matches!(scope_error, sqlx::Error::Protocol(_)));
    let external = projects::send(&db.pool, "send-a", first, "followup", body).await?;
    assert!(external);
    let reserved = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND (dedupe_key = 'step:0:1:0' OR dedupe_key = 'scope:0:1:1')")
        .bind(first)
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(reserved, 0);
    let row =
        sqlx::query("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'notice'")
            .bind(first)
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(super::unpack(&row.try_get::<Vec<u8>, _>("body")?), body);
    assert_eq!(
        sqlx::query("SELECT count(*) AS count FROM flow.inbox WHERE run_id = $1")
            .bind(second)
            .fetch_one(&db.pool)
            .await?
            .try_get::<i64, _>("count")?,
        1
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn records_are_ordered_and_pages_have_exclusive_boundaries() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run = started(&db.pool, "records", "ordered").await?;
    append(
        &db.pool,
        run,
        vec![
            Record {
                origin: "host".into(),
                body: "{\"n\":1,\"raw\": [1,2]}".into(),
            },
            Record {
                origin: "engine".into(),
                body: "{ \"n\": 2 }".into(),
            },
            Record {
                origin: "host".into(),
                body: "{\"n\":3}".into(),
            },
        ],
    )
    .await?;
    let first = projects::records(&db.pool, "records", run, 0, -1, 2).await?;
    assert_eq!(
        first,
        vec![
            Record {
                origin: "host".into(),
                body: "{\"n\":1,\"raw\": [1,2]}".into()
            },
            Record {
                origin: "engine".into(),
                body: "{ \"n\": 2 }".into()
            },
        ]
    );
    let second = projects::records(&db.pool, "records", run, 0, 1, 2).await?;
    assert_eq!(
        second,
        vec![Record {
            origin: "host".into(),
            body: "{\"n\":3}".into()
        }]
    );
    assert!(
        projects::records(&db.pool, "records", run, 0, 2, 2)
            .await?
            .is_empty()
    );
    assert!(
        projects::records(&db.pool, "other", run, 0, -1, 100)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn records_page_limit_is_capped_at_one_hundred() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run = started(&db.pool, "page-limit", "bounded").await?;
    let records = (0..101)
        .map(|n| Record {
            origin: if n % 2 == 0 {
                "host".into()
            } else {
                "engine".into()
            },
            body: format!("{{\"n\":{n}}}"),
        })
        .collect();
    append(&db.pool, run, records).await?;
    assert_eq!(
        projects::records(&db.pool, "page-limit", run, 0, -1, 10_000)
            .await?
            .len(),
        100
    );
    Ok(())
}
