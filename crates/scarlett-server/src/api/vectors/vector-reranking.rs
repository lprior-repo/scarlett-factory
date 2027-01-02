use serde::Deserialize;
use serde_json::Value;

use super::{MAX_RESULT_BYTES, VectorPgError};
use crate::units::stored_judge_runtime::{self, StoredJudgeConfig, builtin};
use crate::units::contract::agent_api::stored_scope::StoredScope;
use sqlx::PgPool;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Reranking<'a> {
    scorer: &'a str,
    query: Value,
    candidates: i64,
}

impl<'a> Reranking<'a> {
    pub(super) fn parse(body: &'a Value, top_k: i64, max: i64) -> Result<Option<Self>, VectorPgError> {
        let Some(value) = body.get("rerank") else { return Ok(None) };
        let invalid = || VectorPgError::new(400, "Reranking requires a scorer, a query of up to 2048 bytes and topK–32 candidates");
        let options = Self::deserialize(value).map_err(|_| invalid())?;
        let valid_query = options.query.as_str().is_some_and(|text| !text.trim().is_empty() && text.len() <= 2048);
        if !valid_query || options.scorer.is_empty() || options.scorer.len() > 256 || options.scorer.contains('\0') || !(top_k..=max.min(32)).contains(&options.candidates) {
            return Err(invalid());
        }
        Ok(Some(options))
    }

    pub(super) fn candidates(&self) -> i64 {
        self.candidates
    }

    pub(super) async fn apply(self, response: &str, top_k: i64, pool: &PgPool, scope: Option<&StoredScope>, config: &StoredJudgeConfig) -> Result<String, VectorPgError> {
        let rows: Vec<Value> = serde_json::from_str(response).map_err(|_| VectorPgError::new(500, "Invalid vector query result"))?;
        let texts = rows.iter().map(|row| row["metadata"]["text"].as_str()
            .map(|text| Value::String(text.to_owned()))
            .ok_or_else(|| VectorPgError::new(422, "Scorer requires metadata.text")))
            .collect::<Result<Vec<_>, _>>()?;
        let scores = if builtin::local(self.scorer) {
            texts.iter().map(|text| builtin::score_local(self.scorer, &self.query, text)
                .ok_or_else(|| VectorPgError::new(422, "Scorer could not score a candidate")))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            let scope = scope.ok_or_else(|| VectorPgError::new(400, "Project scope is required for stored scorers"))?;
            stored_judge_runtime::score_candidates(pool, config, scope, self.scorer, &self.query, &texts)
                .await.map_err(|message| VectorPgError::new(502, message))?
        };
        let mut ranked: Vec<_> = rows.into_iter().zip(scores).map(|(mut row, score)| {
            row["rerankScore"] = Value::from(score);
            (score, row)
        }).collect();
        ranked.sort_by(|left, right| right.0.total_cmp(&left.0));
        ranked.truncate(usize::try_from(top_k).map_err(|_| VectorPgError::new(400, "Invalid topK"))?);
        let rows: Vec<_> = ranked.into_iter().map(|(_, row)| row).collect();
        let response = serde_json::to_string(&rows).map_err(|_| VectorPgError::new(500, "Invalid vector query result"))?;
        if response.len() > MAX_RESULT_BYTES {
            return Err(VectorPgError::new(413, "Reranked vector result exceeds the response byte budget"));
        }
        Ok(response)
    }
}
