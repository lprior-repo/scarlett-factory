use super::{
    DecisionIdentity, ENGINE_VERSION, PgPool, Postgres, Transaction, Uuid, already_queued, codec,
    execution_permitted, store,
};

pub(super) struct Submission<'a> {
    pub(super) expected_execution: Option<i32>,
    pub(super) checked_at: Option<(i32, i64)>,
    pub(super) request_id: &'a str,
    pub(super) body: &'a str,
    pub(super) policy_decision: Option<DecisionIdentity>,
    pub(super) starts_attempt: bool,
    pub(super) dedicated_cancel: bool,
    pub(super) root_cancellation: bool,
}

pub(super) async fn persist_submission(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    submission: Submission<'_>,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let sent = persist_submission_in(&mut tx, project, run, submission).await?;
    tx.commit().await?;
    Ok(sent)
}

pub(super) async fn persist_submission_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    submission: Submission<'_>,
) -> Result<bool, sqlx::Error> {
    let Submission {
        expected_execution,
        checked_at,
        request_id,
        body,
        policy_decision,
        starts_attempt,
        dedicated_cancel,
        root_cancellation,
    } = submission;
    let Some((execution, seq)) = sqlx::query_as::<_, (i32, i64)>(
        "SELECT r.execution, r.next_seq FROM flow.run r JOIN flow.shard s ON s.shard = r.shard
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.status IN ('running','waiting-budget')
           AND r.engine_version = $3 AND s.engine_version = $3 FOR NO KEY UPDATE OF r",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(false);
    };
    assert!(execution >= 0);
    assert!(seq >= 0);
    if !execution_permitted(expected_execution, execution)
        || checked_at.is_some_and(|position| position != (execution, seq))
    {
        return Ok(false);
    }
    if let Some(decision) = policy_decision
        && already_queued(tx, project, run, execution, decision).await?
    {
        return Ok(false);
    }
    if starts_attempt && store::holds::held(tx, run).await? {
        return Ok(false);
    }
    let inserted_rows = sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         SELECT shard, run_id, $4, $5 FROM flow.run
         WHERE run_id = $1 AND project_id = $2 AND execution = $3 AND status IN ('running','waiting-budget')
         ON CONFLICT (run_id, dedupe_key) DO NOTHING",
    )
    .bind(run)
    .bind(project)
    .bind(execution)
    .bind(if dedicated_cancel {
        format!("external:cancel:{execution}")
    } else {
        format!("external:control:{execution}:{request_id}")
    })
    .bind(codec::pack(body)?)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    assert!(inserted_rows <= 1);
    let inserted = inserted_rows == 1;
    if inserted && root_cancellation {
        sqlx::query("UPDATE flow.run SET result=COALESCE(result,$3) WHERE project_id=$1 AND run_id=$2")
            .bind(project)
            .bind(run)
            .bind(codec::pack(r#"{"reason":"cancelled"}"#)?)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM flow.timer WHERE run_id=$1 AND execution=$2 AND kind IN ('stall','run_stall')")
            .bind(run)
            .bind(execution)
            .execute(&mut **tx)
            .await?;
    }
    if inserted {
        sqlx::query("SELECT pg_notify('scarlett_flow', $1)")
            .bind(run.to_string())
            .execute(&mut **tx)
            .await?;
    }
    Ok(inserted)
}
