use super::*;

pub(in crate::units) async fn score_generate_output(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    scorers: &serde_json::Map<String, Value>,
    run: &CompletedRun<'_>,
) -> Vec<Value> {
    let gateway = config.0.as_deref();
    if scorers.len() > MAX_REFERENCES {
        tracing::warn!("stored judges skipped: too many scorer references");
        return Vec::new();
    }
    let Ok(_permit) = ADMISSION.try_acquire() else {
        tracing::warn!("stored judges skipped: evaluation capacity exhausted");
        return Vec::new();
    };
    #[cfg(test)]
    let budget = match LIVE_BUDGET.try_with(|budget| *budget) {
        Ok(budget) => budget,
        Err(_) => TOTAL_BUDGET,
    };
    #[cfg(not(test))]
    let budget = TOTAL_BUDGET;
    let deadline = Instant::now() + budget;
    let database = Database { pool, deadline };
    let mut skipped = Vec::new();
    if timeout_at(deadline, score_requested(database, gateway, scorers, run, &mut skipped)).await.is_err() {
        tracing::warn!("stored judge budget expired; an in-flight write may have committed");
    }
    skipped
}

#[cfg(test)]
tokio::task_local! {
    pub(in crate::units) static LIVE_BUDGET: Duration;
}

async fn score_requested(
    database: Database<'_>,
    gateway: Option<&Gateway>,
    scorers: &serde_json::Map<String, Value>,
    run: &CompletedRun<'_>,
    skipped: &mut Vec<Value>,
) {
    let sampling_key = run.trace_id.unwrap_or(run.run_id);
    let mut seen = HashSet::new();
    let mut payload: Option<Result<String, ()>> = None;
    for entry in scorers.values() {
        let Some(reference) = scorer_reference(entry) else {
            continue;
        };
        if gateway.is_none() && !builtin::local(reference) { continue; }
        if !builtin::filter_run(&entry["filter"], run.output) { continue; }
        let definition = match database
            .run(async |connection| {
                resolve(
                    connection,
                    &run.auth.org_id,
                    run.project_id,
                    reference,
                    VersionSelection::ActiveOrPinned(None),
                )
                .await
            })
            .await
        {
            Ok(Some(definition)) => definition,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%error, "stored judge lookup failed");
                break;
            }
        };
        if !sampled(
            entry.get("sampling"),
            definition.default_sampling.as_ref(),
            sampling_key,
        ) {
            continue;
        }
        if !builtin::registered(reference) && (definition.model().is_none() || definition.range().is_none()) {
            continue;
        }
        if definition.instructions.trim().is_empty() {
            continue;
        }
        if !seen.insert(definition.id.as_str().to_owned()) {
            continue;
        }
        let user = if builtin::registered(&definition.id) {
            Some("")
        } else {
            payload.get_or_insert_with(|| scoring_prompt(run.input, run.output).map_err(|_| ()))
                .as_ref().ok().map(String::as_str)
        };
        skipped.push(json!({"scorerId":reference,"score":null,"status":"failed","reason":"score evaluation outcome unknown"}));
        let result = match user {
            Some(user) => score_one(database, gateway, run, &definition, entry, user).await,
            None => Err("scoring input too large"),
        };
        skipped.pop();
        match result {
            Err(builtin::NOT_SCORABLE) => skipped.push(json!({"scorerId":reference,"score":null,"status":"not_scorable","reason":builtin::NOT_SCORABLE})),
            Err(reason) => skipped.push(json!({"scorerId":reference,"score":null,"status":"failed","reason":reason})),
            Ok(()) => {}
        }
        if seen.len() == MAX_JUDGES {
            break;
        }
    }
}

async fn score_one(
    database: Database<'_>,
    gateway: Option<&Gateway>,
    run: &CompletedRun<'_>,
    definition: &Definition,
    entry: &Value,
    user: &str,
) -> Result<(), &'static str> {
    let id = score_id(
        run.auth,
        run.project_id,
        run.agent_id,
        run.run_id,
        &definition.id,
    );
    let mut claim_connection = database.pool.acquire().await.map_err(|_| "score claim failed")?;
    claim_connection.close_on_drop();
    let mut claim = claim_connection.begin().await.map_err(|_| "score claim failed")?;
    sqlx::query("SELECT set_config('statement_timeout', '1000ms', true), set_config('lock_timeout', '500ms', true), set_config('idle_in_transaction_session_timeout', '9000ms', true)")
        .execute(&mut *claim).await.map_err(|_| "score claim failed")?;
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("live-score:{id}"))
        .fetch_one(&mut *claim)
        .await
        .map_err(|_| "score claim failed")?;
    if !acquired {
        return Err("score evaluation in progress");
    }
    let exists = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM public.scarlett_scorers WHERE id = $1 AND "userId" = $2 AND "organizationId" = $3 AND "projectId" = $4)"#,
    )
    .bind(&id)
    .bind(&run.auth.user_id)
    .bind(&run.auth.org_id)
    .bind(run.project_id)
    .fetch_one(&mut *claim)
    .await;
    match exists {
        Ok(true) => return Ok(()),
        Ok(false) => (),
        Err(error) => {
            tracing::warn!(%error, score_id = id, "stored judge skipped: cannot check score identity");
            return Err("score identity check failed");
        }
    }
    let result = if builtin::registered(&definition.id) {
        let mut input = serde_json::to_value(run.input).map_err(|_| "invalid scoring input")?;
        for key in ["context", "keywords", "checks", "classes"] {
            if let Some(value) = entry.get(key) { input[key] = value.clone(); }
        }
        builtin::score(definition, gateway, &input, &builtin::live_answer(run.output), &entry["expectedOutput"]).await
    } else {
        evaluate(gateway.ok_or("judge unavailable")?, definition.model().ok_or("invalid model")?,
            &definition.id, definition.instructions.trim(), user, &run.auth.org_id,
            run.project_id, definition.range().ok_or("invalid range")?).await
    };
    let (output, usage) = result.inspect_err(|reason| {
        tracing::warn!(reason = *reason, score_id = id, "scorer evaluation failed");
    })?;
    let result = ScoreWrite {
        scorer_id: &definition.id,
        metadata: definition.score_metadata(),
        score: output.score,
        reason: output.reason.trim(),
        judge_usage: usage,
    };
    match persist(&mut claim, &id, run, result).await {
        Ok(result) if result.rows_affected() == 1 => {
            claim.commit().await.map_err(|_| "score persistence failed")?;
            tracing::debug!(score_id = id, "stored judge score committed");
            Ok(())
        }
        Ok(_) => Err("score identity conflict"),
        Err(error) => {
            tracing::warn!(%error, score_id = id, "stored judge score not confirmed");
            Err("score persistence failed")
        }
    }
}

struct ScoreWrite<'a> {
    scorer_id: &'a str,
    metadata: Value,
    score: f64,
    reason: &'a str,
    judge_usage: Option<Value>,
}

async fn persist(
    connection: &mut PgConnection,
    id: &str,
    run: &CompletedRun<'_>,
    result: ScoreWrite<'_>,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    let (resource, thread) = run.thread_scope.unzip();
    let now = chrono::Utc::now();
    let evidence = json!({"score": result.score, "reason": result.reason});
    let mut metadata = serde_json::Map::new();
    if let Some(usage) = result.judge_usage {
        metadata.insert("judgeUsage".into(), usage);
    }
    if let Some(parent_span_id) = run.parent_span_id {
        metadata.insert("parentSpanId".into(), json!(parent_span_id));
    }
    let metadata = (!metadata.is_empty()).then_some(Value::Object(metadata));
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorers (id, "userId", "organizationId", "scorerId", "entityId", "entityType", "runId", scorer, score, reason, input, output, entity, source, "traceId", "resourceId", "threadId", "analyzeStepResult", metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", "projectId")
           VALUES ($1,$2,$3,$4,$5,'AGENT',$6,$7,$8,$9,$10,$11,$12,'LIVE',$13,$14,$15,$16,$17,$18,$18,$19,$19,$20)
           ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(id)
    .bind(&run.auth.user_id)
    .bind(&run.auth.org_id)
    .bind(result.scorer_id)
    .bind(run.agent_id)
    .bind(run.run_id)
    .bind(result.metadata)
    .bind(result.score)
    .bind(result.reason)
    .bind(Json(run.input))
    .bind(Json(run.output))
    .bind(json!({"id": run.agent_id, "name": run.agent_name}))
    .bind(run.trace_id)
    .bind(resource)
    .bind(thread)
    .bind(evidence)
    .bind(metadata)
    .bind(now.naive_utc())
    .bind(now)
    .bind(run.project_id)
    .execute(connection)
    .await
}
