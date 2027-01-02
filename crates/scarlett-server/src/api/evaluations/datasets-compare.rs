use super::*;

type ItemResult = (Value, Option<Value>, Option<Value>);
type ScoresByItem = HashMap<String, HashMap<String, Option<f64>>>;

struct Comparison {
    experiment_ids: Vec<String>,
    baseline: usize,
}

struct Side {
    results: HashMap<String, ItemResult>,
    scores: ScoresByItem,
    scorers: HashSet<String>,
}

pub(in super::super) async fn compare_experiments(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    dataset_id: &str,
) -> Response {
    let (headers, body) = match parse_body_with_empty_issue(request, "Invalid input").await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let comparison = match Comparison::parse(&body) {
        Ok(comparison) => comparison,
        Err(error) => return native_json(StatusCode::BAD_REQUEST, error, &headers),
    };
    match comparison.load(pool, scope, dataset_id).await {
        Ok(Some(body)) => native_json(StatusCode::OK, body, &headers),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found in dataset"}),
            &headers,
        ),
        Err(error) => {
            tracing::error!(%error, "Could not compare experiments");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error comparing experiments"}),
                &headers,
            )
        }
    }
}

fn invalid(field: &str, message: impl Into<String>) -> Value {
    json!({"error":"Invalid request body","issues":[{"field":field,"message":message.into()}]})
}

fn required_id<'a>(body: &'a Value, field: &str) -> Result<&'a str, Value> {
    match body.get(field) {
        Some(Value::String(id)) if id.is_empty() => Err(invalid(
            field,
            "Too small: expected string to have >=1 characters",
        )),
        Some(Value::String(id)) => Ok(id),
        other => Err(invalid(
            field,
            format!(
                "Invalid input: expected string, received {}",
                json_type_name(other)
            ),
        )),
    }
}

impl Comparison {
    fn parse(body: &Value) -> Result<Self, Value> {
        if !body.is_object() {
            return Err(invalid(
                "root",
                format!(
                    "Invalid input: expected object, received {}",
                    json_type_name(Some(body))
                ),
            ));
        }
        let (submitted, baseline) = match body.get("experimentIds") {
            Some(Value::Array(ids)) => {
                if ids.len() < 2 {
                    return Err(invalid(
                        "experimentIds",
                        "Too small: expected array to have >=2 items",
                    ));
                }
                if ids.len() > 10 {
                    return Err(invalid(
                        "experimentIds",
                        "Too big: expected array to have <=10 items",
                    ));
                }
                let ids = ids
                    .iter()
                    .enumerate()
                    .map(|(index, id)| {
                        id.as_str().filter(|id| !id.is_empty()).ok_or_else(|| {
                            invalid(
                                &format!("experimentIds.{index}"),
                                "Invalid input: expected a non-empty string",
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let baseline = match body.get("baselineId") {
                    None => None,
                    Some(_) => Some(required_id(body, "baselineId")?),
                };
                (ids, baseline)
            }
            Some(other) => {
                return Err(invalid(
                    "experimentIds",
                    format!(
                        "Invalid input: expected array, received {}",
                        json_type_name(Some(other))
                    ),
                ));
            }
            None => {
                let first = required_id(body, "experimentIdA")?;
                (
                    vec![first, required_id(body, "experimentIdB")?],
                    Some(first),
                )
            }
        };
        let mut experiment_ids = Vec::<String>::with_capacity(submitted.len());
        for id in submitted {
            if !experiment_ids.iter().any(|known| known == id) {
                experiment_ids.push(id.to_owned());
            }
        }
        let baseline = match baseline {
            None => 0,
            Some(id) => experiment_ids
                .iter()
                .position(|known| known == id)
                .ok_or_else(|| invalid("baselineId", "baselineId must be one of experimentIds"))?,
        };
        if experiment_ids.len() < 2 {
            return Err(
                json!({"error":"compareExperiments requires at least 2 distinct experiment IDs."}),
            );
        }
        Ok(Self {
            experiment_ids,
            baseline,
        })
    }

    async fn load(
        &self,
        pool: &PgPool,
        scope: &StoredScope,
        dataset_id: &str,
    ) -> Result<Option<Value>, sqlx::Error> {
        let mut transaction = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *transaction)
            .await?;
        let owned = sqlx::query_scalar::<_, i64>(
            r#"SELECT count(*) FROM scarlett_experiments
               WHERE "datasetId"=$1 AND id=ANY($2) AND "organizationId"=$3 AND "projectId"=$4"#,
        )
        .bind(dataset_id)
        .bind(&self.experiment_ids)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
        .fetch_one(&mut *transaction)
        .await?;
        if usize::try_from(owned).ok() != Some(self.experiment_ids.len()) {
            return Ok(None);
        }
        let mut item_ids = Vec::new();
        let mut scorer_ids = Vec::new();
        let mut sides = Vec::with_capacity(self.experiment_ids.len());
        for experiment_id in &self.experiment_ids {
            sides.push(
                Side::load(
                    &mut transaction,
                    scope,
                    experiment_id,
                    &mut item_ids,
                    &mut scorer_ids,
                )
                .await?,
            );
        }
        transaction.rollback().await?;
        let items = item_ids
            .iter()
            .map(|item_id| self.item(&sides, &scorer_ids, item_id))
            .collect::<Vec<_>>();
        Ok(Some(json!({
            "baselineId":self.experiment_ids[self.baseline],
            "items":items
        })))
    }

    fn item(&self, sides: &[Side], scorer_ids: &[String], item_id: &str) -> Value {
        let baseline_scorers = &sides[self.baseline].scorers;
        let source = sides.iter().find_map(|side| side.results.get(item_id));
        let results = self
            .experiment_ids
            .iter()
            .zip(sides)
            .enumerate()
            .map(|(index, (experiment_id, side))| {
                let result = side.results.get(item_id).map_or(Value::Null, |result| {
                    let scores = scorer_ids
                        .iter()
                        .filter(|id| {
                            index == self.baseline
                                || baseline_scorers.contains(*id)
                                || side.scorers.contains(*id)
                        })
                        .map(|id| {
                            let score = side
                                .scores
                                .get(item_id)
                                .and_then(|scores| scores.get(id))
                                .copied()
                                .flatten();
                            (id.clone(), json!(score))
                        })
                        .collect::<serde_json::Map<_, _>>();
                    json!({"output":result.2,"scores":scores})
                });
                (experiment_id.clone(), result)
            })
            .collect::<serde_json::Map<_, _>>();
        json!({
            "itemId":item_id,
            "input":source.map(|source| &source.0),
            "groundTruth":source.and_then(|source| source.1.as_ref()),
            "results":results
        })
    }
}

impl Side {
    async fn load(
        connection: &mut sqlx::PgConnection,
        scope: &StoredScope,
        experiment_id: &str,
        item_ids: &mut Vec<String>,
        scorer_ids: &mut Vec<String>,
    ) -> Result<Self, sqlx::Error> {
        let rows = sqlx::query_as::<_, (String, Value, Option<Value>, Option<Value>)>(
            r#"SELECT "itemId",input,"groundTruth",output FROM scarlett_experiment_results
               WHERE "experimentId"=$1 AND "organizationId"=$2 AND "projectId"=$3
               ORDER BY "startedAt" ASC,id ASC"#,
        )
        .bind(experiment_id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_all(&mut *connection)
        .await?;
        let mut results = HashMap::with_capacity(rows.len());
        for (item_id, input, ground_truth, output) in rows {
            if !item_ids.contains(&item_id) {
                item_ids.push(item_id.clone());
            }
            results.insert(item_id, (input, ground_truth, output));
        }
        let rows = sqlx::query_as::<_, (String, String, Option<f64>)>(
            r#"SELECT s."scorerId",s."entityId",avg(s.score)::float8
               FROM public.scarlett_scorers s
               WHERE s."runId"=$1 AND s."organizationId"=$2 AND s."projectId"=$3 AND s."userId"=$4
                 AND NOT EXISTS (
                   SELECT 1 FROM scarlett_experiment_results r
                   WHERE r."experimentId"=$1 AND r."itemId"=s."entityId"
                     AND r.error IS NOT NULL AND r.error <> 'null'::jsonb
                     AND (s.entity->>'attempt' = COALESCE(r.attempt,0)::text
                       OR s.id = concat('expscore:',$1::text,':',r."itemId",':',COALESCE(r.attempt,0),':',s."scorerId"))
                 )
               GROUP BY s."scorerId",s."entityId"
               ORDER BY s."scorerId",s."entityId""#,
        )
        .bind(experiment_id)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
        .bind(&scope.user_id())
        .fetch_all(connection)
        .await?;
        let mut scores = ScoresByItem::new();
        let mut scorers = HashSet::new();
        for (scorer_id, item_id, score) in rows {
            if !scorer_ids.contains(&scorer_id) {
                scorer_ids.push(scorer_id.clone());
            }
            scorers.insert(scorer_id.clone());
            scores.entry(item_id).or_default().insert(scorer_id, score);
        }
        Ok(Self {
            results,
            scores,
            scorers,
        })
    }
}
