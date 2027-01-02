use std::collections::{BTreeMap, btree_map::Entry};

use super::*;

pub(in super::super) struct ExperimentScore<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub project_id: &'a str,
    pub experiment_id: &'a str,
    pub item_id: &'a str,
    pub dataset_id: &'a str,
    pub target_id: &'a str,
    pub attempt: i32,
    pub input: &'a Value,
    pub output: &'a Value,
    pub reference: &'a Value,
}

pub(in super::super) struct ExperimentJudgment(Option<Vec<Outcome>>);

#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
enum Outcome {
    Rejected(String, &'static str),
    Judged(
        Definition,
        Result<(JudgeOutput, Option<Value>), &'static str>,
    ),
}

pub(in super::super) async fn published_experiment_pins(
    pool: &PgPool,
    scope: &StoredScope,
    ids: &[&str],
) -> sqlx::Result<serde_json::Map<String, Value>> {
    let deadline = Instant::now() + TOTAL_BUDGET;
    let db = Database { pool, deadline };
    timeout_at(deadline, async {
        let mut pins = serde_json::Map::new();
        for &id in ids
            .iter()
            .take(MAX_REFERENCES)
            .filter(|id| valid_reference(id))
        {
            if let Some(definition) = db
                .run(async |conn| {
                    resolve(
                        conn,
                        &scope.org_id(),
                        &scope.project_key(),
                        id,
                        VersionSelection::ActiveOrPinned(None),
                    )
                    .await
                })
                .await?
            {
                pins.insert(id.to_owned(), Value::String(definition.version_id));
            }
        }
        Ok(pins)
    })
    .await
    .map_err(|_| sqlx::Error::PoolTimedOut)?
}

fn valid_reference(reference: &str) -> bool {
    !reference.is_empty() && reference.len() <= 256 && !reference.contains('\0')
}

pub(in super::super) struct ExperimentJudges {
    pub ids: Vec<String>,
    pub versions: BTreeMap<String, String>,
}

pub(in super::super) async fn resolve_experiment_judges(
    connection: &mut PgConnection,
    scope: &StoredScope,
    references: &Value,
    pins: Option<&Value>,
) -> sqlx::Result<Option<ExperimentJudges>> {
    let Some(references) = references
        .as_array()
        .filter(|refs| refs.len() <= MAX_REFERENCES)
    else {
        return Ok(None);
    };
    let mut judges = ExperimentJudges {
        ids: Vec::with_capacity(references.len()),
        versions: BTreeMap::new(),
    };
    for reference in references {
        let Some(reference) = reference
            .as_str()
            .filter(|reference| valid_reference(reference))
        else {
            return Ok(None);
        };
        let definition = resolve(
            connection,
            &scope.org_id(),
            &scope.project_key(),
            reference,
            VersionSelection::ActiveOrPinned(pins),
        )
        .await?;
        let Some(definition) = definition.filter(|d| builtin::local(&d.id) || (d.model().is_some() && d.range().is_some()))
        else {
            return Ok(None);
        };
        if let Entry::Vacant(entry) = judges.versions.entry(definition.id) {
            judges.ids.push(entry.key().clone());
            entry.insert(definition.version_id);
        }
    }
    Ok(Some(judges))
}

pub(in super::super) async fn judge_experiment(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    run: &ExperimentScore<'_>,
    references: &[String],
    pins: Option<&BTreeMap<String, String>>,
    deadline: Instant,
) -> ExperimentJudgment {
    if run.output.is_null() {
        return ExperimentJudgment::failed();
    }
    let gateway = config.0.as_deref();
    let Ok(_permit) = ADMISSION.acquire().await else {
        return ExperimentJudgment::failed();
    };
    let db = Database { pool, deadline };
    let mut outcomes = Vec::new();
    let mut seen = HashSet::new();
    let mut count = 0;
    let sampling_key = format!("{}:{}:{}", run.experiment_id, run.item_id, run.attempt);
    let prompt = scoring_prompt(run.input, &[run.output]);
    for reference in references.iter().take(MAX_REFERENCES) {
        if count == MAX_JUDGES {
            outcomes.push(Outcome::Rejected(
                reference.clone(),
                "Experiment judge limit reached",
            ));
            continue;
        }
        let Some(version) = pins.and_then(|pins| pins.get(reference)) else {
            outcomes.push(Outcome::Rejected(
                reference.clone(),
                "Stored experiment judge unavailable",
            ));
            continue;
        };
        let definition = match db
            .run(async |conn| {
                resolve(
                    conn,
                    run.org_id,
                    run.project_id,
                    reference,
                    VersionSelection::Exact(version),
                )
                .await
            })
            .await
        {
            Ok(Some(definition)) => definition,
            Ok(None) => {
                outcomes.push(Outcome::Rejected(
                    reference.clone(),
                    "Stored experiment judge unavailable",
                ));
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, "experiment judge lookup failed");
                outcomes.push(Outcome::Rejected(
                    reference.clone(),
                    "Stored experiment judge unavailable",
                ));
                continue;
            }
        };
        if !seen.insert(definition.id.clone())
            || !sampled(None, definition.default_sampling.as_ref(), &sampling_key)
        {
            continue;
        }
        if builtin::registered(reference) {
            let result = builtin::score(&definition, gateway, run.input, run.output, run.reference).await;
            outcomes.push(Outcome::Judged(definition, result));
            count += 1;
            continue;
        }
        let result = match (gateway, definition.model(), definition.range(), &prompt) {
            (Some(gateway), Some(model), Some(range), Ok(prompt)) => {
                evaluate(
                    gateway,
                    model,
                    &definition.id,
                    definition.instructions.trim(),
                    prompt,
                    run.org_id,
                    run.project_id,
                    range,
                )
                .await
            }
            _ => Err("Unsupported experiment judge configuration or prompt"),
        };
        outcomes.push(Outcome::Judged(definition, result));
        count += 1;
    }
    ExperimentJudgment(Some(outcomes))
}

pub(in super::super) async fn run_scorer_target(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    scope: &StoredScope,
    _auth: &RequestAuth,
    experiment_id: &str,
    dataset_id: &str,
    item_id: &str,
    attempt: i32,
    reference: &str,
    input: &Value,
) -> Result<Value, String> {
    if !valid_reference(reference) || input.is_null() {
        return Err(SCORER_INPUT_HELP.to_owned());
    }
    if let Some(definition) = builtin::definition(&scope.org_id(), &scope.project_key(), reference, None) {
        let _permit = ADMISSION.acquire().await.map_err(|_| SCORER_UNAVAILABLE.to_owned())?;
        return match builtin::score(&definition, config.0.as_deref(), input, &input["output"], &input["groundTruth"]).await {
            Ok((result, _)) => Ok(json!({"scorerId":reference,"scorerName":definition.name,
                "score":result.score,"reason":result.reason,"datasetId":dataset_id})),
            Err(builtin::NOT_SCORABLE) => Ok(json!({"scorerId":reference,"score":null,"status":"not_scorable"})),
            Err(reason) => Err(reason.into()),
        };
    }
    let Some(gateway) = &config.0 else {
        return Err(SCORER_UNAVAILABLE.to_owned());
    };
    let deadline = Instant::now() + TOTAL_BUDGET;
    let Ok(_permit) = ADMISSION.acquire().await else {
        return Err(SCORER_UNAVAILABLE.to_owned());
    };
    let db = Database { pool, deadline };
    let definition = match db
        .run(async |conn| {
            resolve(
                conn,
                scope.org_id(),
                scope.project_key(),
                reference,
                VersionSelection::ActiveOrPinned(None),
            )
            .await
        })
        .await
    {
        Ok(Some(definition)) => definition,
        Ok(None) => return Err(SCORER_MISSING.to_owned()),
        Err(error) => {
            tracing::warn!(%error, "scorer target lookup failed");
            return Err(SCORER_UNAVAILABLE.to_owned());
        }
    };
    let (Some(model), Some(range)) = (definition.model(), definition.range()) else {
        return Err(SCORER_UNSUPPORTED.to_owned());
    };
    let prompt =
        scoring_prompt(input, &input["output"]).map_err(|_| SCORER_INPUT_HELP.to_owned())?;
    let sampling_key = format!("scorer-target:{experiment_id}:{item_id}:{attempt}");
    if !sampled(None, definition.default_sampling.as_ref(), &sampling_key) {
        return Ok(json!({"scorerId":definition.id,"scorerName":definition.name,"score":null,"reason":null,"sampled":false}));
    }
    match evaluate(
        gateway,
        model,
        &definition.id,
        definition.instructions.trim(),
        &prompt,
        scope.org_id(),
        scope.project_key(),
        range,
    )
    .await
    {
        Ok((judged, _usage)) => Ok(json!({
            "scorerId":definition.id,
            "scorerName":definition.name,
            "score":judged.score,
            "reason":judged.reason.trim(),
            "datasetId":dataset_id,
        })),
        Err(error) => Err(error.to_owned()),
    }
}

const SCORER_INPUT_HELP: &str = "A scorer item needs a non-null input and a valid scorer id";
const SCORER_UNAVAILABLE: &str = "Native scorer targets require a configured stored judge";
const SCORER_MISSING: &str = "The stored scorer is not published in this project";
const SCORER_UNSUPPORTED: &str = "The stored scorer has no usable judge model or score range";

pub(in super::super) struct SettledJudgment {
    pub status: &'static str,
    pub scores: Value,
    pub ids: Vec<String>,
}

impl ExperimentJudgment {
    pub(in super::super) fn failed() -> Self {
        Self(None)
    }

    pub(in super::super) async fn persist(
        self,
        connection: &mut PgConnection,
        run: &ExperimentScore<'_>,
        job_id: &str,
        references: &[String],
    ) -> sqlx::Result<SettledJudgment> {
        let Some(outcomes) = self.0 else {
            let scores = references
                .iter()
                .map(|id| scoring_error(id, id, "Experiment scoring did not complete"))
                .collect();
            return Ok(SettledJudgment {
                status: "failed",
                scores: Value::Array(scores),
                ids: Vec::new(),
            });
        };
        let mut scores = Vec::with_capacity(outcomes.len());
        let mut ids = Vec::new();
        let mut status = "completed";
        for outcome in outcomes {
            if let Outcome::Judged(definition, Err(reason)) = &outcome
                && *reason == builtin::NOT_SCORABLE {
                scores.push(json!({"scorerId":definition.id,"scorerName":definition.name,
                    "score":null,"status":"not_scorable","reason":reason,"error":null}));
                continue;
            }
            let (score, id) = persist_outcome(connection, run, job_id, outcome).await?;
            scores.push(score);
            match id {
                Some(id) => ids.push(id),
                None => status = "failed",
            }
        }
        Ok(SettledJudgment {
            status,
            scores: Value::Array(scores),
            ids,
        })
    }
}

async fn persist_outcome(
    connection: &mut PgConnection,
    run: &ExperimentScore<'_>,
    job_id: &str,
    outcome: Outcome,
) -> sqlx::Result<(Value, Option<String>)> {
    let (definition, result) = match outcome {
        Outcome::Rejected(id, error) => return Ok((scoring_error(&id, &id, error), None)),
        Outcome::Judged(definition, result) => (definition, result),
    };
    let name = if definition.name.trim().is_empty() {
        &definition.id
    } else {
        &definition.name
    };
    let (result, usage) = match result {
        Ok(judged) => judged,
        Err(error) => return Ok((scoring_error(&definition.id, name, error), None)),
    };
    let id = experiment_score_id(job_id, &definition.id);
    persist_experiment(connection, &id, run, &definition, &result, usage).await?;
    Ok((
        json!({"scorerId":definition.id,"scorerName":name,"score":result.score,
        "reason":result.reason.trim(),"error":null}),
        Some(id),
    ))
}

fn experiment_score_id(job_id: &str, scorer_id: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"stored-experiment-judge-v1\0");
    digest.update(job_id.as_bytes());
    digest.update(b"\0");
    digest.update(scorer_id.as_bytes());
    let mut id = [0; 16];
    id.copy_from_slice(&digest.finalize()[..16]);
    Builder::from_custom_bytes(id).into_uuid().to_string()
}

fn scoring_error(id: &str, name: &str, error: &str) -> Value {
    json!({"scorerId":id,"scorerName":name,"score":null,"reason":null,"error":error})
}

async fn persist_experiment(
    connection: &mut PgConnection,
    id: &str,
    run: &ExperimentScore<'_>,
    definition: &Definition,
    judged: &JudgeOutput,
    usage: Option<Value>,
) -> sqlx::Result<()> {
    let now = chrono::Utc::now();
    let reason = judged.reason.trim();
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorers
           (id,"userId","organizationId","scorerId","entityId","entityType","runId",scorer,score,reason,
            input,output,entity,source,"datasetId","datasetItemId","analyzeStepResult",metadata,"projectId",
            "createdAt","updatedAt","createdAtZ","updatedAtZ")
           VALUES ($1,$2,$3,$4,$5,'DATASET_ITEM',$6,$7,$8,$9,$10,$11,$12,'EVAL',$13,$5,$14,$15,
            $16,$17,$17,$18,$18)"#,
    )
    .bind(id)
    .bind(run.user_id)
    .bind(run.org_id)
    .bind(&definition.id)
    .bind(run.item_id)
    .bind(run.experiment_id)
    .bind(definition.score_metadata())
    .bind(judged.score)
    .bind(reason)
    .bind(run.input)
    .bind(run.output)
    .bind(json!({"id":run.target_id,"attempt":run.attempt}))
    .bind(run.dataset_id)
    .bind(json!({"score":judged.score,"reason":reason}))
    .bind(usage.map(|usage| json!({"judgeUsage":usage})))
    .bind(run.project_id)
    .bind(now.naive_utc())
    .bind(now)
    .execute(connection)
    .await?;
    Ok(())
}
