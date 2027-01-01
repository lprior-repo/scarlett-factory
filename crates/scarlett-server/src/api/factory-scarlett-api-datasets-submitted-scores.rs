use serde_json::{Value, json};
use sqlx::{PgPool, types::Json};

pub(super) struct SubmittedScores<'a> {
    pub user_id: &'a str,
    pub org_id: &'a str,
    pub project_id: Option<&'a str>,
    pub dataset_id: &'a str,
    pub experiment_id: &'a str,
    pub item_id: &'a str,
    pub attempt: i64,
    pub trace_id: Option<&'a str>,
    pub input: &'a Value,
    pub output: &'a Value,
}

impl SubmittedScores<'_> {
    pub(super) async fn save(&self, pool: &PgPool, scores: &[Value]) -> Vec<Value> {
        let mut failures = Vec::new();
        for score in scores {
            let scorer_id = score
                .get("scorerId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Err(error) = self.save_one(pool, scorer_id, score).await {
                tracing::warn!(scorer_id, error, "Could not save a submitted score");
                failures.push(json!({"scorerId":scorer_id,"error":error}));
            }
        }
        failures
    }

    async fn save_one(
        &self,
        pool: &PgPool,
        scorer_id: &str,
        score: &Value,
    ) -> Result<(), &'static str> {
        let value = score
            .get("score")
            .and_then(Value::as_f64)
            .ok_or("Score must be a number")?;
        let scorer_name = score
            .get("scorerName")
            .and_then(Value::as_str)
            .unwrap_or(scorer_id);
        let id = format!(
            "expscore:{}:{}:{}:{scorer_id}",
            self.experiment_id, self.item_id, self.attempt
        );
        let saved = sqlx::query(
            r#"INSERT INTO public.scarlett_scorers AS s
               (id,"userId","organizationId","projectId","scorerId","entityId","entityType","runId","traceId",
                scorer,score,reason,"additionalContext",input,output,entity,source,"datasetId","datasetItemId",
                "createdAt","updatedAt","createdAtZ","updatedAtZ")
               VALUES ($1,$2,$3,$4,$5,$6,'EXTERNAL',$7,$8,$9,$10,$11,$12,$13,$14,$15,'TEST',$16,$6,
                now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC',now(),now())
               ON CONFLICT (id) DO UPDATE SET
                "traceId"=EXCLUDED."traceId",scorer=EXCLUDED.scorer,score=EXCLUDED.score,
                reason=EXCLUDED.reason,"additionalContext"=EXCLUDED."additionalContext",
                input=EXCLUDED.input,output=EXCLUDED.output,
                "updatedAt"=EXCLUDED."updatedAt","updatedAtZ"=EXCLUDED."updatedAtZ"
               WHERE s."organizationId" IS NOT DISTINCT FROM EXCLUDED."organizationId"
                 AND s."projectId" IS NOT DISTINCT FROM EXCLUDED."projectId"
                 AND s."userId" IS NOT DISTINCT FROM EXCLUDED."userId""#,
        )
        .bind(&id)
        .bind(self.user_id)
        .bind(self.org_id)
        .bind(self.project_id)
        .bind(scorer_id)
        .bind(self.item_id)
        .bind(self.experiment_id)
        .bind(self.trace_id)
        .bind(json!({"id":scorer_id,"name":scorer_name,"description":"","hasJudge":false}))
        .bind(value)
        .bind(score.get("reason").and_then(Value::as_str))
        .bind(score.get("metadata").map(Json))
        .bind(Json(self.input))
        .bind(Json(self.output))
        .bind(json!({"id":"external","name":"external"}))
        .bind(self.dataset_id)
        .execute(pool)
        .await
        .map_err(|error| {
            tracing::error!(%error, "Could not write a submitted score");
            "Score could not be stored"
        })?;
        if saved.rows_affected() == 0 {
            return Err("Score ID unavailable");
        }
        Ok(())
    }
}
