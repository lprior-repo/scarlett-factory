use std::error::Error;

use scarlett_runtime::pg::{
    workflow_lifecycle::{
        CancelV2WorkflowRunOutcome, WorkflowLifecycleError, WorkflowRunResourceScope,
        cancel_v2_workflow_run, delete_v2_workflow_run, load_v2_workflow_run_status,
    },
    workflow_owner_leases::claim_run_ownership,
    workflow_snapshot_compat::{read_v2_workflow_run_detail, read_v2_workflow_run_detail_scoped},
};
use scarlett_runtime::workflow::{journal, replay};
use serde_json::json;
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

async fn seed_run(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    status: &str,
    resource_id: Option<&str>,
    shared: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
           (workflow_name, run_id, "resourceId", status, header, "lastSeq", "startStateSeq",
            "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes",
            "runToken", "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1, $2, $3, $4, jsonb_build_object('status', $4), 1, 0, $5, 1, 0, 0,
                   NULL, 'lifecycle-test', NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind(workflow)
    .bind(run)
    .bind(resource_id)
    .bind(status)
    .bind(shared)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_run_entries
           (workflow_name, run_id, seq, kind, payload)
           VALUES ($1, $2, 1, 'state', '{"state":true}'::jsonb)"#,
    )
    .bind(workflow)
    .bind(run)
    .execute(pool)
    .await?;
    Ok(())
}

async fn cleanup(pool: &PgPool, workflow: &str) -> Result<(), sqlx::Error> {
    let owned_run = format!("{workflow}-owned");
    let fenced_run = format!("{owned_run}-fenced");
    let terminal_owned_run = format!("{workflow}-terminal-owned");
    let scarlett_run = format!("{workflow}-scarlett");
    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = ANY($1)")
        .bind([owned_run, fenced_run, terminal_owned_run, scarlett_run].as_slice())
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1")
        .bind(workflow)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = $1")
        .bind(workflow)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn delete_retains_parent_for_child_in_any_project_and_deletes_only_its_entries()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&pool).await?;
        for (parent, child_project) in [
            ("same-project", Some("project-a")),
            ("cross-project", Some("project-b")),
            ("legacy-child", None),
        ] {
            for (run, project) in [(parent, Some("project-a")), ("child", child_project)] {
                sqlx::query(
                    "INSERT INTO public.scarlett_workflow_runs \
                     (workflow_name, run_id, project_id, status, header, \"lastSeq\", \
                      \"startStateSeq\", \"stateShared\", \"stateSeq\", \"statePatchCount\", \
                      \"statePatchBytes\", \"runToken\", \"createdAt\", \"updatedAt\") \
                     VALUES ('lineage', $1, $2, 'success', '{}', 1, 0, false, 0, 0, 0, \
                             'token', NOW(), NOW())",
                )
                .bind(run)
                .bind(project)
                .execute(&pool)
                .await?;
                sqlx::query(
                    "INSERT INTO public.scarlett_workflow_run_entries \
                     (workflow_name, run_id, seq, kind, payload) \
                     VALUES ('lineage', $1, 1, 'state', '{}')",
                )
                .bind(run)
                .execute(&pool)
                .await?;
            }
            sqlx::query(
                "UPDATE public.scarlett_workflow_run_entries SET kind = 'state-base', \
                 payload = jsonb_build_object('workflowName', 'lineage', 'runId', $1, 'seq', 1) \
                 WHERE workflow_name = 'lineage' AND run_id = 'child'",
            )
            .bind(parent)
            .execute(&pool)
            .await?;
            assert!(matches!(
                delete_v2_workflow_run(
                    &pool,
                    "lineage",
                    parent,
                    WorkflowRunResourceScope::Project {
                        project_id: "project-a",
                        resource_id: None,
                    },
                )
                .await,
                Err(WorkflowLifecycleError::SharedLineage { .. })
            ));
            let retained: Vec<(String, Option<String>)> = sqlx::query_as(
                "SELECT run_id, project_id FROM public.scarlett_workflow_runs \
                 WHERE workflow_name = 'lineage' ORDER BY run_id",
            )
            .fetch_all(&pool)
            .await?;
            assert_eq!(
                retained,
                vec![
                    ("child".to_owned(), child_project.map(str::to_owned)),
                    (parent.to_owned(), Some("project-a".to_owned())),
                ]
            );
            sqlx::query(
                "DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = 'lineage'",
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                "DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = 'lineage'",
            )
            .execute(&pool)
            .await?;
        }

        for (run, project) in [
            ("parent", Some("project-a")),
            ("unrelated", Some("project-b")),
        ] {
            sqlx::query(
                "INSERT INTO public.scarlett_workflow_runs \
                 (workflow_name, run_id, project_id, status, header, \"lastSeq\", \
                  \"startStateSeq\", \"stateShared\", \"stateSeq\", \"statePatchCount\", \
                  \"statePatchBytes\", \"runToken\", \"createdAt\", \"updatedAt\") \
                 VALUES ('unrelated-lineage', $1, $2, 'success', '{}', 1, 0, false, 0, 0, 0, \
                         'token', NOW(), NOW())",
            )
            .bind(run)
            .bind(project)
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO public.scarlett_workflow_run_entries \
                 (workflow_name, run_id, seq, kind, payload) \
                 VALUES ('unrelated-lineage', $1, 1, 'state', '{}')",
            )
            .bind(run)
            .execute(&pool)
            .await?;
        }
        assert!(
            delete_v2_workflow_run(
                &pool,
                "unrelated-lineage",
                "parent",
                WorkflowRunResourceScope::Project {
                    project_id: "project-a",
                    resource_id: None,
                },
            )
            .await?
        );
        let remaining: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT r.run_id, r.project_id FROM public.scarlett_workflow_runs r \
             WHERE r.workflow_name = 'unrelated-lineage' \
             UNION ALL SELECT e.run_id, NULL FROM public.scarlett_workflow_run_entries e \
             WHERE e.workflow_name = 'unrelated-lineage' ORDER BY 1, 2",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            remaining,
            vec![
                ("unrelated".to_owned(), Some("project-b".to_owned())),
                ("unrelated".to_owned(), None),
            ]
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn v2_lifecycle_reads_scopes_cancels_and_retains_shared_lineage() -> Result<(), Box<dyn Error>>
{
    let pool = support::pool().await?;
    let workflow = format!("workflow-lifecycle-{}", std::process::id());
    cleanup(&pool, &workflow).await?;
    seed_run(
        &pool,
        &workflow,
        "active",
        "running",
        Some("resource-a"),
        false,
    )
    .await?;
    seed_run(
        &pool,
        &workflow,
        "done",
        "success",
        Some("resource-a"),
        false,
    )
    .await?;
    seed_run(&pool, &workflow, "shared", "suspended", None, true).await?;
    seed_run(&pool, &workflow, "child", "running", None, false).await?;
    let owned_run = format!("{workflow}-owned");
    let terminal_owned_run = format!("{workflow}-terminal-owned");
    let scarlett_run = format!("{workflow}-scarlett");
    seed_run(&pool, &workflow, &owned_run, "running", None, false).await?;
    seed_run(&pool, &workflow, &scarlett_run, "running", None, false).await?;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header = jsonb_build_object('status','running','scarlettEngine','scarlett-v1','scarlettDigest','scarlett-digest') WHERE workflow_name=$1 AND run_id=$2")
        .bind(&workflow)
        .bind(&scarlett_run)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO public.scarlett_workflow_engine_events (workflow_name, run_id, seq, digest, record, total_bytes) VALUES ($1,$2,1,'scarlett-digest',$3,30)")
        .bind(&workflow)
        .bind(&scarlett_run)
        .bind(json!({"type":"admitted","version":"scarlett-v1","graph":[{"type":"sleep","id":"first","duration":0}],"input":{"x":1}}))
        .execute(&pool)
        .await?;
    seed_run(
        &pool,
        &workflow,
        &terminal_owned_run,
        "success",
        None,
        false,
    )
    .await?;
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_run_entries
           SET kind = 'state-base', payload = jsonb_build_object(
               'workflowName', $1, 'runId', 'shared', 'seq', 1)
           WHERE workflow_name = $1 AND run_id = 'child' AND seq = 1"#,
    )
    .bind(&workflow)
    .execute(&pool)
    .await?;

    assert_eq!(
        load_v2_workflow_run_status(
            &pool,
            &workflow,
            "active",
            WorkflowRunResourceScope::Exact(Some("wrong-resource")),
        )
        .await?,
        None
    );
    let detail = read_v2_workflow_run_detail(&pool, &workflow, "active")
        .await?
        .ok_or("V2 detail missing")?;
    assert_eq!(detail.snapshot["status"], "running");
    assert!(
        read_v2_workflow_run_detail_scoped(&pool, &workflow, "active", Some("wrong-resource"))
            .await?
            .is_none()
    );
    assert_eq!(
        load_v2_workflow_run_status(
            &pool,
            &workflow,
            "missing",
            WorkflowRunResourceScope::Unscoped,
        )
        .await?,
        None
    );
    assert_eq!(
        cancel_v2_workflow_run(
            &pool,
            &workflow,
            "active",
            WorkflowRunResourceScope::Exact(Some("resource-a")),
        )
        .await?,
        CancelV2WorkflowRunOutcome::Canceled
    );

    let scarlett_claim =
        claim_run_ownership(&pool, &scarlett_run, "sleeping-driver", 60_000, false, None).await?;
    assert!(scarlett_claim.acquired);
    let scarlett_generation = scarlett_claim
        .record
        .as_ref()
        .ok_or("scarlett owner missing")?
        .generation;
    let scarlett_key = journal::RunKey {
        workflow: &workflow,
        run: &scarlett_run,
        digest: "scarlett-digest",
    };
    assert_eq!(
        cancel_v2_workflow_run(
            &pool,
            &workflow,
            &scarlett_run,
            WorkflowRunResourceScope::Unscoped
        )
        .await?,
        CancelV2WorkflowRunOutcome::Canceled
    );
    assert_eq!(
        cancel_v2_workflow_run(
            &pool,
            &workflow,
            &scarlett_run,
            WorkflowRunResourceScope::Unscoped
        )
        .await?,
        CancelV2WorkflowRunOutcome::Preserved
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_workflow_engine_events WHERE workflow_name=$1 AND run_id=$2")
            .bind(&workflow)
            .bind(&scarlett_run)
            .fetch_one(&pool)
            .await?,
        2
    );
    assert_eq!(
        replay::inspect(&journal::read(&pool, scarlett_key).await?).unwrap()["status"],
        "canceled"
    );
    let scarlett_invalidated = sqlx::query_as::<_, (i64, Option<i64>)>(
        "SELECT generation, \"leaseExpiresAt\" FROM public.scarlett_workflow_run_owners WHERE \"runId\"=$1",
    )
    .bind(&scarlett_run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(scarlett_invalidated, (scarlett_generation + 1, None));
    let claim = claim_run_ownership(&pool, &owned_run, "driver", 60_000, false, None).await?;
    assert!(claim.acquired);
    let owned_generation = claim
        .record
        .as_ref()
        .ok_or("owner missing")?
        .generation;
    let fenced = format!("{owned_run}-fenced");
    seed_run(&pool, &workflow, &fenced, "running", None, false).await?;
    let fence_claim = claim_run_ownership(&pool, &fenced, "old-driver", 0, false, None).await?;
    let fence_claim = fence_claim.record.ok_or("fence owner missing")?;
    let started = std::time::Instant::now();
    assert!(matches!(
        delete_v2_workflow_run(
            &pool,
            &workflow,
            &owned_run,
            WorkflowRunResourceScope::Unscoped
        )
        .await,
        Err(WorkflowLifecycleError::ActiveOwner { .. })
    ));
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(
        cancel_v2_workflow_run(
            &pool,
            &workflow,
            &fenced,
            WorkflowRunResourceScope::Unscoped
        )
        .await?,
        CancelV2WorkflowRunOutcome::Canceled
    );
    let stale_update = sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running' WHERE workflow_name=$1 AND run_id=$2 AND EXISTS (SELECT 1 FROM public.scarlett_workflow_run_owners WHERE \"runId\"=$2 AND generation=$3 AND \"ownerId\"=$4)")
        .bind(&workflow)
        .bind(&fenced)
        .bind(fence_claim.generation)
        .bind(&fence_claim.owner_id)
        .execute(&pool)
        .await?;
    assert_eq!(stale_update.rows_affected(), 0);
    let terminal_claim = claim_run_ownership(
        &pool,
        &terminal_owned_run,
        "terminal-driver",
        60_000,
        false,
        None,
    )
    .await?;
    assert!(terminal_claim.acquired);
    assert_eq!(
        cancel_v2_workflow_run(
            &pool,
            &workflow,
            &terminal_owned_run,
            WorkflowRunResourceScope::Unscoped,
        )
        .await?,
        CancelV2WorkflowRunOutcome::Preserved
    );
    assert_eq!(
        cancel_v2_workflow_run(
            &pool,
            &workflow,
            &owned_run,
            WorkflowRunResourceScope::Unscoped
        )
        .await?,
        CancelV2WorkflowRunOutcome::Canceled
    );
    let invalidated = sqlx::query_as::<_, (i64, Option<i64>)>(
        "SELECT generation, \"leaseExpiresAt\" FROM public.scarlett_workflow_run_owners WHERE \"runId\"=$1",
    )
    .bind(&owned_run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(invalidated, (owned_generation + 1, None));
    let status: String = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id='active'",
    )
    .bind(&workflow)
    .fetch_one(&pool)
    .await?;
    let header: serde_json::Value = sqlx::query_scalar(
        "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id='active'",
    )
    .bind(&workflow)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "canceled");
    assert_eq!(header["status"], "canceled");
    assert!(matches!(
        delete_v2_workflow_run(
            &pool,
            &workflow,
            "shared",
            WorkflowRunResourceScope::Unscoped
        )
        .await,
        Err(WorkflowLifecycleError::SharedLineage { .. })
    ));
    let child_base: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM public.scarlett_workflow_run_entries WHERE workflow_name=$1 AND run_id='child' AND seq=1",
    )
    .bind(&workflow)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        child_base,
        json!({"workflowName":workflow,"runId":"shared","seq":1})
    );
    assert!(
        !delete_v2_workflow_run(
            &pool,
            &workflow,
            "done",
            WorkflowRunResourceScope::Exact(Some("wrong-resource"))
        )
        .await?
    );
    assert!(
        delete_v2_workflow_run(
            &pool,
            &workflow,
            "done",
            WorkflowRunResourceScope::Exact(Some("resource-a"))
        )
        .await?
    );
    cleanup(&pool, &workflow).await?;
    Ok(())
}
