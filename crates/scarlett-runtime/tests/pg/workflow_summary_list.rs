use std::error::Error;

use scarlett_runtime::pg::{
    workflow_schema::initialize_public_workflow_schema,
    workflow_summary_list::{
        PerPage, PublicWorkflowRunFilter, WorkflowRunListError, WorkflowRunListPage,
        WorkflowRunSummaryError, WorkflowRunSummaryFilter, WorkflowRunSummaryPage,
        list_public_v2_workflow_runs, list_v2_workflow_run_summaries,
    },
};
use serde_json::json;
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

type TestResult = Result<(), Box<dyn Error>>;

const PUBLIC_PROJECT: &str = "11111111-1111-1111-1111-111111111111";

const PUBLIC_FIXTURE: &str = r#"
    INSERT INTO public.scarlett_workflow_runs
        (workflow_name, run_id, "resourceId", "threadId", project_id, status, header, "lastSeq", "startStateSeq",
         "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt",
         "updatedAt", "createdAtZ", "updatedAtZ")
    SELECT workflow, run_id, resource, thread, project, status, header::jsonb, seq, 0,
        false, seq, 0, 0, 'fixture', stamp::timestamp, '2024-01-02T00:01:00', display::timestamptz, NULL
    FROM (VALUES
        ('flow', 'a', 'res-a', 'thread-a', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running","timestamp":42,"parentWorkflow":{"workflowId":"parent","runId":"p1","context":{"private":true}},"context":{"stale":true}}', 2, '2024-01-02T00:00:00', '2023-12-31T00:00:00Z'),
        ('flow', 'b', 'res-a', 'thread-b', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running","timestamp":null,"parentWorkflow":{"workflowId":"parent","runId":123}}', 0, '2024-01-02T00:00:00', NULL),
        ('flow', 'status-decoy', 'res-a', 'thread-a', '11111111-1111-1111-1111-111111111111', 'failed', '{"status":"running"}', 0, '2024-01-02T00:00:00', NULL),
        ('flow', 'resource-decoy', NULL, 'thread-a', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running"}', 0, '2024-01-02T00:00:00', NULL),
        ('flow', 'date-decoy', 'res-a', 'thread-a', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running"}', 0, '2024-01-02T00:00:00.000400', NULL),
        ('flow', 'old-decoy', 'res-a', 'thread-a', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running"}', 0, '2024-01-01T23:59:59.999600', NULL),
        ('flow', 'project-decoy', 'res-a', 'thread-a', '22222222-2222-2222-2222-222222222222', 'running', '{"status":"running"}', 0, '2024-01-02T00:00:00', NULL),
        ('flow', 'legacy-null', 'res-a', 'thread-a', NULL, 'running', '{"status":"running"}', 0, '2024-01-02T00:00:00', NULL),
        ('foreign', 'a', 'res-a', 'thread-a', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running"}', 0, '2024-01-02T00:00:00', NULL)
    ) AS fixtures(workflow, run_id, resource, thread, project, status, header, seq, stamp, display);

    INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload)
    VALUES ('flow', 'a', 1, 'step', 'input', '{"status":"success","output":{"answer":42}}'),
           ('flow', 'a', 2, 'state', NULL, '{"persisted":true}');
"#;

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn repeated_run_writes_preserve_resource_identifier_and_list_filter() -> TestResult {
    use scarlett_runtime::pg::workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint};
    let pool = support::pool().await?;
    initialize_public_workflow_schema(&pool).await?;
    let workflow = format!("resource-writes-{}", uuid::Uuid::new_v4());
    for resource in ["loop-owner", "other-owner"] {
        for iteration in 0..3 {
            let header = json!({"status":"success","iteration":iteration});
            let steps = serde_json::Map::from_iter([("iteration".to_owned(), json!({"status":"success","output":iteration}))]);
            write_workflow_run_checkpoint(&pool, WorkflowRunCheckpointRequest {
                workflow_name:&workflow, run_id:resource, resource_id:Some(resource), project_id:Some(PUBLIC_PROJECT), thread_id:None,
                header:&header, steps:&steps, state:None, state_base:None, state_patch:None, expected_status:None, fence:None,
            }).await?;
            let page = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
                workflow_name:&workflow, project_id:PUBLIC_PROJECT, from_ms:None, to_ms:None, resource_id:Some(resource), status:None, summary:false, pagination:None,
            }).await?;
            assert_eq!(page.total, 1);
            assert_eq!(page.runs[0].run_id, resource);
            assert_eq!(page.runs[0].resource_id.as_deref(), Some(resource));
            assert_eq!(page.runs[0].snapshot["iteration"], iteration);
            assert_eq!(page.runs[0].snapshot["context"]["iteration"]["output"], iteration);
        }
    }
    Ok(())
}

async fn public_fixture(pool: &PgPool) -> TestResult {
    initialize_public_workflow_schema(pool).await?;
    sqlx::raw_sql(PUBLIC_FIXTURE).execute(pool).await?;
    Ok(())
}

fn background_filter(schema: &str) -> WorkflowRunSummaryFilter<'_> {
    WorkflowRunSummaryFilter {
        schema,
        workflow_name: Some("flow"),
        project_id: Some(PUBLIC_PROJECT),
        from_date: Some("2024-01-02T00:00:00Z"),
        to_date: Some("2024-01-02T00:00:00Z"),
        per_page: None,
        page: None,
        resource_id: Some("res-a"),
        thread_id: None,
        status: Some("running"),
    }
}

fn public_filter() -> PublicWorkflowRunFilter<'static> {
    PublicWorkflowRunFilter {
        workflow_name: "flow",
        project_id: PUBLIC_PROJECT,
        from_ms: Some(1_704_153_600_000),
        to_ms: Some(1_704_153_600_000),
        resource_id: Some("res-a"),
        status: Some("running"),
        summary: true,
        pagination: None,
    }
}

fn public_ids(page: &WorkflowRunListPage) -> Vec<&str> {
    page.runs.iter().map(|run| run.run_id.as_str()).collect()
}

fn background_ids(page: &WorkflowRunSummaryPage) -> Vec<&str> {
    page.runs.iter().map(|run| run.run_id.as_str()).collect()
}

async fn set_session_timezone(pool: &PgPool, timezone: &str) -> TestResult {
    let mut connections = Vec::with_capacity(4);
    for _ in 0..4 {
        connections.push(pool.acquire().await?);
    }
    for connection in &mut connections {
        sqlx::query("SELECT set_config('TimeZone', $1, false)")
            .bind(timezone)
            .execute(&mut **connection)
            .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn summary_scope_rejects_missing_project_and_hides_legacy_and_foreign_rows() -> TestResult {
    support::with_scratch_database("SELECT 1", |pool| async move {
        public_fixture(&pool).await?;
        for project_id in [None, Some("")] {
            let result = list_v2_workflow_run_summaries(
                &pool,
                WorkflowRunSummaryFilter {
                    project_id,
                    ..background_filter("public")
                },
            )
            .await;
            assert!(matches!(
                result,
                Err(WorkflowRunSummaryError::InvalidArgument(_))
            ));
        }
        let public = list_public_v2_workflow_runs(
            &pool,
            PublicWorkflowRunFilter {
                project_id: "",
                ..public_filter()
            },
        )
        .await;
        assert!(matches!(
            public,
            Err(WorkflowRunListError::InvalidArgument)
        ));

        let background = list_v2_workflow_run_summaries(
            &pool,
            WorkflowRunSummaryFilter {
                resource_id: None,
                status: None,
                from_date: None,
                to_date: None,
                ..background_filter("public")
            },
        )
        .await?;
        assert!(!background_ids(&background).contains(&"legacy-null"));
        assert!(!background_ids(&background).contains(&"project-decoy"));
        assert!(background_ids(&background).contains(&"a"));
        let public = list_public_v2_workflow_runs(&pool, public_filter()).await?;
        assert!(!public_ids(&public).contains(&"legacy-null"));
        assert!(!public_ids(&public).contains(&"project-decoy"));
        assert!(public_ids(&public).contains(&"a"));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn lists_only_native_runs_with_shared_scope_and_order() -> TestResult {
    support::with_scratch_database("SELECT 1", |pool| async move {
        public_fixture(&pool).await?;
        sqlx::raw_sql(r#"
            CREATE TABLE IF NOT EXISTS public.scarlett_workflow_snapshot (
                workflow_name text, run_id text, "resourceId" text, snapshot jsonb,
                "createdAt" timestamp, "updatedAt" timestamp
            );
            INSERT INTO public.scarlett_workflow_snapshot
                (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
            VALUES ('flow', 'legacy-only', 'res-a', '{"status":"running"}', '2024-01-02', '2024-01-02'),
                   ('flow', 'a', 'res-a', '{"status":"running","timestamp":-1}', '2024-01-02', '2024-01-02');
        "#).execute(&pool).await?;

        let public = list_public_v2_workflow_runs(&pool, public_filter()).await?;
        let background = list_v2_workflow_run_summaries(&pool, background_filter("public")).await?;
        assert_eq!(public_ids(&public), ["a", "b"]);
        assert_eq!(background_ids(&background), ["a", "b"]);
        assert_eq!((public.total, background.total), (2, 2));
        assert_eq!(public.runs[0].snapshot, json!({"status":"running","timestamp":42}));
        assert_eq!(background.runs[0].snapshot, json!({
            "status":"running","timestamp":42,"parentWorkflow":{"workflowId":"parent","runId":"p1"}
        }));
        assert_eq!(public.runs[1].snapshot, json!({"status":"running"}));
        assert_eq!(background.runs[1].snapshot, json!({"status":"running"}));
        assert_eq!(public.runs[0].storage_version, Some(2));
        assert_eq!(background.runs[0].storage_version, Some(2));
        assert_eq!(public.runs[0].resource_id.as_deref(), Some("res-a"));
        assert_eq!(background.runs[0].resource_id.as_deref(), Some("res-a"));
        assert_eq!(public.runs[0].created_at.as_ref().map(|date| (date.ms, date.zoned)), Some((1_703_980_800_000, true)));
        assert_eq!(public.runs[0].updated_at.as_ref().map(|date| (date.ms, date.zoned)), Some((1_704_153_660_000, false)));
        assert_eq!(background.runs[0].created_at, "2023-12-31T00:00:00.000Z");
        assert_eq!(background.runs[0].updated_at, "2024-01-02T00:01:00.000Z");

        let public = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
            resource_id: Some(""), ..public_filter()
        }).await?;
        let background = list_v2_workflow_run_summaries(&pool, WorkflowRunSummaryFilter {
            resource_id: None, ..background_filter("public")
        }).await?;
        assert_eq!(public_ids(&public), ["a", "b", "resource-decoy"]);
        assert_eq!(background_ids(&background), ["a", "b", "resource-decoy"]);
        assert_eq!(public.runs[2].resource_id, None);
        assert_eq!(background.runs[2].resource_id, None);
        let background = list_v2_workflow_run_summaries(&pool, WorkflowRunSummaryFilter {
            thread_id: Some("thread-b"), per_page: Some(PerPage::All), page: Some(4),
            ..background_filter("public")
        }).await?;
        assert_eq!(background_ids(&background), ["b"]);
        assert_eq!(background.total, 1);

        sqlx::query("ALTER TABLE public.scarlett_workflow_runs RENAME TO hidden_workflow_runs").execute(&pool).await?;
        let public = list_public_v2_workflow_runs(&pool, public_filter()).await;
        let background = list_v2_workflow_run_summaries(&pool, background_filter("public")).await;
        assert!(matches!(public, Err(WorkflowRunListError::Database(_))));
        assert!(matches!(background, Err(WorkflowRunSummaryError::Database(_))));
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn date_filters_match_public_wall_clock_in_non_utc_session() -> TestResult {
    support::with_scratch_database("SELECT 1", |pool| async move {
        public_fixture(&pool).await?;
        set_session_timezone(&pool, "America/Los_Angeles").await?;

        let public = list_public_v2_workflow_runs(&pool, public_filter()).await?;
        let background = list_v2_workflow_run_summaries(&pool, background_filter("public")).await?;
        assert_eq!(public_ids(&public), ["a", "b"]);
        assert_eq!(background_ids(&background), ["a", "b"]);
        assert_eq!((public.total, background.total), (2, 2));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn pages_filtered_runs_and_preserves_totals_without_older_table() -> TestResult {
    support::with_scratch_database("SELECT 1", |pool| async move {
        public_fixture(&pool).await?;
        sqlx::raw_sql(r#"
            DROP TABLE IF EXISTS public.scarlett_workflow_snapshot;
            CREATE SCHEMA "run""scope";
            CREATE TABLE "run""scope".scarlett_workflow_runs (LIKE public.scarlett_workflow_runs INCLUDING ALL);
            INSERT INTO "run""scope".scarlett_workflow_runs
                SELECT * FROM public.scarlett_workflow_runs WHERE run_id <> 'a' OR workflow_name <> 'flow';
        "#).execute(&pool).await?;
        for (limit, number, expected) in [
            (1, 0, &["a"][..]),
            (1, 1, &["b"][..]),
            (1, 5, &[][..]),
            (3, 0, &["a", "b"][..]),
        ] {
            let public = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
                pagination: Some((limit, number * limit)), ..public_filter()
            }).await?;
            let background = list_v2_workflow_run_summaries(&pool, WorkflowRunSummaryFilter {
                per_page: Some(PerPage::Count(limit)), page: Some(number), ..background_filter("public")
            }).await?;
            assert_eq!(public_ids(&public), expected);
            assert_eq!(background_ids(&background), expected);
            assert_eq!((public.total, background.total), (2, 2));
        }
        let zero = list_v2_workflow_run_summaries(&pool, WorkflowRunSummaryFilter {
            per_page: Some(PerPage::Count(0)), page: Some(0), ..background_filter("public")
        }).await?;
        assert!(zero.runs.is_empty());
        assert_eq!(zero.total, 2);
        let alternate = list_v2_workflow_run_summaries(&pool, background_filter("run\"scope")).await?;
        assert_eq!(background_ids(&alternate), ["b"]);
        assert_eq!(alternate.total, 1);
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn public_detail_reads_only_the_admitted_page_with_a_shared_budget() -> TestResult {
    support::with_scratch_database("SELECT 1", |pool| async move {
        public_fixture(&pool).await?;
        let detail = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
            summary: false, pagination: Some((1, 0)), ..public_filter()
        }).await?;
        assert_eq!(public_ids(&detail), ["a"]);
        assert_eq!(detail.total, 2);
        assert_eq!(detail.runs[0].snapshot, json!({
            "status":"running", "timestamp":42,
            "parentWorkflow":{"workflowId":"parent","runId":"p1","context":{"private":true}},
            "context":{"input":{"status":"success","output":{"answer":42}}},
            "value":{"persisted":true}
        }));
        sqlx::raw_sql(r#"
            UPDATE public.scarlett_workflow_run_entries SET payload =
                jsonb_build_object('status','success','output',repeat('a', 4194304))
                WHERE workflow_name = 'flow' AND run_id = 'a' AND seq = 1;
            INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, payload)
            VALUES ('flow', 'b', 1, 'state', jsonb_build_object('large',repeat('b', 4194304)));
            UPDATE public.scarlett_workflow_runs SET "lastSeq" = 1, "stateSeq" = 1
                WHERE workflow_name = 'flow' AND run_id = 'b';
        "#).execute(&pool).await?;
        let one = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
            summary: false, pagination: Some((1, 1)), ..public_filter()
        }).await?;
        assert_eq!(public_ids(&one), ["b"]);
        assert_eq!(one.total, 2);
        let both = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
            summary: false, ..public_filter()
        }).await;
        assert!(matches!(both, Err(WorkflowRunListError::Budget)));
        sqlx::query(r#"
            UPDATE public.scarlett_workflow_runs
            SET header = header || jsonb_build_object('unused', repeat('x', 8388608))
            WHERE workflow_name = 'flow' AND run_id = 'b'
        "#).execute(&pool).await?;
        let header_overflow = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
            summary: false, pagination: Some((1, 1)), ..public_filter()
        }).await;
        assert!(matches!(header_overflow, Err(WorkflowRunListError::Budget)));
        sqlx::query("DROP TABLE public.scarlett_workflow_run_entries").execute(&pool).await?;
        let detail = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
            summary: false, pagination: Some((1, 0)), ..public_filter()
        }).await;
        assert!(matches!(detail, Err(WorkflowRunListError::FullRun(_))));
        let summary = list_public_v2_workflow_runs(&pool, public_filter()).await?;
        assert_eq!(public_ids(&summary), ["a", "b"]);
        let background = list_v2_workflow_run_summaries(&pool, background_filter("public")).await?;
        assert_eq!(background_ids(&background), ["a", "b"]);
        sqlx::query(r#"
            UPDATE public.scarlett_workflow_runs
            SET header = header || jsonb_build_object('timestamp', repeat('x', 8388608))
            WHERE workflow_name = 'flow' AND run_id = 'b'
        "#).execute(&pool).await?;
        let summary_overflow = list_public_v2_workflow_runs(&pool, public_filter()).await;
        assert!(matches!(summary_overflow, Err(WorkflowRunListError::Budget)));
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn row_budget_rejects_overflow_without_truncation() -> TestResult {
    support::with_scratch_database("SELECT 1", |pool| async move {
        public_fixture(&pool).await?;
        sqlx::query(r#"
            INSERT INTO public.scarlett_workflow_runs
                (workflow_name, run_id, "resourceId", project_id, status, header, "lastSeq", "startStateSeq",
                 "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt")
            SELECT 'flow', 'extra-' || lpad(id::text, 3, '0'), 'res-a', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running"}', 0, 0,
                   false, 0, 0, 0, 'fixture', '2024-01-02', '2024-01-02'
            FROM generate_series(1, 499) AS id
        "#).execute(&pool).await?;
        let overflow = list_public_v2_workflow_runs(&pool, public_filter()).await;
        assert!(matches!(overflow, Err(WorkflowRunListError::Budget)));
        let page = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
            pagination: Some((500, 0)), ..public_filter()
        }).await?;
        assert_eq!(page.total, 501);
        assert_eq!(page.runs.first().map(|run| run.run_id.as_str()), Some("a"));
        assert_eq!(page.runs.last().map(|run| run.run_id.as_str()), Some("extra-498"));
        assert_eq!(page.runs.len(), 500);
        let tail = list_public_v2_workflow_runs(&pool, PublicWorkflowRunFilter {
            pagination: Some((500, 500)), ..public_filter()
        }).await?;
        assert_eq!(tail.total, 501);
        assert_eq!(public_ids(&tail), ["extra-499"]);
        let background = list_v2_workflow_run_summaries(&pool, WorkflowRunSummaryFilter {
            per_page: Some(PerPage::Count(500)), page: Some(1), ..background_filter("public")
        }).await?;
        assert_eq!(background.total, 501);
        assert_eq!(background_ids(&background), ["extra-499"]);
        let unpaged = list_v2_workflow_run_summaries(&pool, background_filter("public")).await?;
        assert_eq!(unpaged.total, 501);
        assert_eq!(unpaged.runs.len(), 501);
        Ok(())
    }).await
}
