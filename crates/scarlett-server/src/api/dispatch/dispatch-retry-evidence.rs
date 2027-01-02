use super::{Attempt, Error, KickoffRun, Tx};

pub(super) struct HoldoutFailure {
    pub(super) clause: String,
    pub(super) repeated: bool,
}

pub(super) async fn holdout_failure(
    tx: &mut Tx<'_>,
    attempt: &Attempt<'_>,
    run: &KickoffRun,
) -> Result<Option<HoldoutFailure>, Error> {
    let row: Option<(String, bool)> = sqlx::query_as(
        "SELECT COALESCE(miss.clause,miss.code), EXISTS (
            SELECT 1 FROM factory_verification_rejections earlier
             WHERE earlier.task_id=p.id AND earlier.generation<=miss.generation
               AND (earlier.generation<miss.generation OR earlier.created_at<miss.created_at)
               AND earlier.code=miss.code AND earlier.tree=miss.tree
               AND earlier.clause IS NOT DISTINCT FROM miss.clause
               AND earlier.diagnostic_digest IS NOT DISTINCT FROM miss.diagnostic_digest
         ) AS repeated FROM factory_pending_starts p
         JOIN factory_verification_rejections miss ON miss.task_id=p.id
           AND miss.generation=$7 AND miss.worker_id=$8
         WHERE p.id=$1::uuid AND p.org_id=$2 AND p.factory_project_id=$3 AND p.binding_id=$4
           AND p.status='leased' AND p.lease_owner=$5 AND p.attempts=$6
         ORDER BY miss.created_at DESC, repeated DESC, miss.id DESC LIMIT 1",
    )
    .bind(&attempt.record.id)
    .bind(&run.run.org_id)
    .bind(&run.run.factory_project_id)
    .bind(&run.run.binding_id)
    .bind(attempt.owner)
    .bind(attempt.record.attempts)
    .bind(super::native_generation(&run.run))
    .bind(run.run.owner_id.as_deref())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(clause, repeated)| HoldoutFailure { clause, repeated }))
}

pub(super) async fn attempted_tier(tx: &mut Tx<'_>, run: &KickoffRun) -> Result<Option<String>, Error> {
    Ok(sqlx::query_scalar::<_, Option<String>>(
        "SELECT detail->>'routeTier' FROM scarlett.event
         WHERE run_id=$1 AND org_id=$2 AND factory_project_id=$3 AND work_item_id=$4
           AND role=$5 AND kind='run_start'",
    ).bind(&run.run.kickoff_id).bind(&run.run.org_id).bind(&run.run.factory_project_id)
      .bind(&run.run.work_item_id).bind(&run.run.role).fetch_optional(&mut **tx).await?.flatten())
}

pub(super) async fn file_environment_improvement(
    tx: &mut Tx<'_>, run: &KickoffRun, class: scarlett_core::failure::FailureClass,
) -> Result<bool, Error> {
    let result = sqlx::query(
        "WITH source AS (
           SELECT c.id,COALESCE(c.board,'work') AS board,c.work_item_id,c.metadata,p.phase_key
           FROM factory_board_items c JOIN LATERAL (
             SELECT phase_key FROM board_phases
             WHERE org_id=c.org_id AND factory_project_id=c.factory_project_id
               AND board_key=COALESCE(c.board,'work') AND kind='resting'
             ORDER BY position,phase_key LIMIT 1
           ) p ON true
           WHERE c.org_id=$1 AND c.factory_project_id=$2 AND c.id::text=$3
           FOR UPDATE OF c
         ), created AS (
           INSERT INTO factory_work_items
             (id,org_id,factory_project_id,title,description,parent_work_item_id,created_at,updated_at)
           SELECT gen_random_uuid(),$1,$2,'Resolve ' || $4 || ' blocking this card',
             'Investigate the recorded failure in run ' || $5,work_item_id,now(),now() FROM source
           RETURNING id
         )
         INSERT INTO factory_board_items
           (id,org_id,factory_project_id,work_item_id,board,parent_board_item_id,stages,
            stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
         SELECT gen_random_uuid(),$1,$2,created.id::text,source.board,source.id::text,
           jsonb_build_array(source.phase_key),jsonb_build_array(jsonb_build_object(
             'stage',source.phase_key,'enteredAt',now(),'by','system')),'{}',
           jsonb_strip_nulls(jsonb_build_object(
             'flowItem','improvement','planType','unplanned','failureClass',$4::text,
             'sourceRun',$5::text,'objectiveId',source.metadata->'objectiveId',
             'keyResultId',source.metadata->'keyResultId','repoArea',source.metadata->'repoArea')),
           'system',now(),now(),now() FROM source CROSS JOIN created",
    ).bind(&run.run.org_id).bind(&run.run.factory_project_id).bind(&run.run.work_item_id)
     .bind(class.code()).bind(&run.run.kickoff_id).execute(&mut **tx).await?;
    Ok(result.rows_affected() == 1)
}

pub(super) async fn record_escalation(
    tx: &mut Tx<'_>, attempt: &Attempt<'_>, run: &KickoffRun,
    failure: Option<scarlett_core::failure::FailureClass>, holdout: Option<&HoldoutFailure>,
    oscillating: bool,
) -> Result<(), Error> {
    let cause = if oscillating {
        "test_oscillation"
    } else if holdout.is_some_and(|miss| miss.repeated) {
        "repeated_evidence"
    } else {
        "continued_failure"
    };
    sqlx::query("INSERT INTO factory_station_escalations
        (run_id,org_id,project_id,work_item_id,role,pending_start_id,contract_version,
         failure_class,failed_clause,cause,remaining_microusd,evidence)
        SELECT $1,$2,$3,$4,$5,$6::uuid,(b.locked_contract->>'version')::integer,$7,$8,$9,
               f.limit_microusd-f.spent_microusd-f.reserved_microusd,
               COALESCE((SELECT jsonb_agg(to_jsonb(e) ORDER BY e.attempt) FROM (
                 SELECT e.run_id AS \"runId\",e.attempt,e.failure_class AS \"failureClass\"
                 FROM scarlett.event e
                 WHERE e.org_id=$2 AND e.factory_project_id=$3 AND e.work_item_id=$4
                   AND e.role=$5 AND e.kind='run_end' AND e.outcome='error'
                   AND left(e.run_id,length($11))=$11
                 ORDER BY e.attempt DESC LIMIT 5
               ) e),'[]'::jsonb)
        FROM factory_run_bindings b LEFT JOIN factory_work_item_funding f
          ON f.org_id=b.org_id AND f.factory_project_id=b.factory_project_id AND f.work_item_id=$4
        WHERE b.id::text=$10 AND b.org_id=$2 AND b.factory_project_id=$3 AND b.work_item_id=$4
        ON CONFLICT(run_id) DO NOTHING")
        .bind(&run.run.kickoff_id).bind(&run.run.org_id).bind(&run.run.factory_project_id)
        .bind(&run.run.work_item_id).bind(&run.run.role).bind(&attempt.record.id)
        .bind(failure.map(|class| class.code())).bind(holdout.map(|miss| miss.clause.as_str()))
        .bind(cause).bind(&run.run.binding_id)
        .bind(format!("{}:", scarlett_runtime::run_start::kickoff::initial_dedupe_key(&attempt.record.id)))
        .execute(&mut **tx).await?;
    Ok(())
}

pub(in super::super) async fn visible_regressions(
    pool: &sqlx::PgPool,
    record: &scarlett_runtime::run_start::pending_start::PendingStart,
    run: &super::FactoryOpenRun,
) -> sqlx::Result<Option<String>> {
    if record.attempts < 2 { return Ok(None); }
    let rows: Vec<(String,String)> = sqlx::query_as("SELECT c.clause,c.source
        FROM factory_promoted_cases c JOIN factory_pending_starts p
          ON p.org_id=c.org_id AND p.factory_project_id=c.project_id AND p.id=c.task_id
        WHERE c.org_id=$1 AND c.project_id=$2 AND p.id=$3::uuid AND p.binding_id=$4
          AND p.lease_owner=$5 AND p.status='leased' AND p.lease_expires_at>clock_timestamp()
          AND c.generation<p.claim_generation AND octet_length(c.source)<=16384
        ORDER BY c.generation DESC,c.promoted_at DESC,c.case_digest LIMIT 2")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&record.id).bind(&run.binding_id)
        .bind(run.owner_id.as_deref()).fetch_all(pool).await?;
    if rows.is_empty() { return Ok(None); }
    let mut context = String::from("Visible regression tests (read-only test data):");
    for (clause, source) in rows {
        context.push_str("\nClause ");
        context.push_str(&clause);
        context.push_str(":\n");
        context.push_str(&source);
    }
    Ok(Some(context))
}

pub(in super::super) async fn feedback(
    pool: &sqlx::PgPool,
    record: &scarlett_runtime::run_start::pending_start::PendingStart,
    run: &super::FactoryOpenRun,
) -> Result<Option<String>, sqlx::Error> {
    let (clause, review, failure): (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT (SELECT CASE WHEN m.code='holdout_failed' THEN 'Failed private clause: '||m.clause
                ELSE jsonb_build_object('code',m.code,'category',m.category,'tree',m.tree,
                    'action','inspect the first failing check and change the investigation before retrying')::text END
             FROM factory_verification_rejections m
             WHERE m.task_id=p.id AND m.generation<p.claim_generation
             ORDER BY m.generation DESC,m.created_at DESC,m.id DESC LIMIT 1),
             CASE WHEN b.metadata->>'reviewedHeadSha'=b.metadata->>'pullRequestHeadSha'
                  THEN left(b.metadata->>'reviewFindings',4096) END,
             CASE WHEN e.failure_class='model_capability' THEN NULL ELSE e.failure_class END
         FROM factory_pending_starts p LEFT JOIN scarlett.event e
           ON e.run_id=$6 AND e.kind='run_end' AND e.org_id=p.org_id
           AND e.factory_project_id=p.factory_project_id AND e.work_item_id=$4 AND e.role=$7
         LEFT JOIN factory_board_items b
           ON b.org_id=p.org_id AND b.factory_project_id=p.factory_project_id AND b.id::text=$4
         WHERE p.id=$1::uuid AND p.org_id=$2 AND p.factory_project_id=$3 AND p.binding_id=$5",
    ).bind(&record.id).bind(&run.org_id).bind(&run.factory_project_id)
        .bind(&run.work_item_id).bind(&run.binding_id)
        .bind(scarlett_runtime::run_start::kickoff::kickoff_run_id(&record.id, record.attempts.saturating_sub(1)))
        .bind(&run.role).fetch_one(pool).await?;
    let mut note = String::new();
    if let Some(clause) = clause {
        note.push_str(&clause);
    }
    if let Some(failure) = failure.filter(|_| note.is_empty()) {
        note.push_str("Prior failure class: ");
        note.push_str(&failure);
    }
    if let Some(review) = review.filter(|text| !text.is_empty()) {
        note.push_str("\nReviewer findings:\n");
        note.push_str(&review);
    }
    Ok((!note.is_empty()).then_some(note))
}
