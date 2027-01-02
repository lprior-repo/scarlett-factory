use rig_core::vector_store::VectorSearchResult;
use serde::{Deserialize, Serialize};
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

    pub(super) async fn apply(self, response: &str, top_k: i64, pool: &PgPool, scope: &StoredScope, config: &StoredJudgeConfig) -> Result<String, VectorPgError> {
        let mut rows: Vec<Candidate> = serde_json::from_str(response).map_err(|_| VectorPgError::new(500, "Invalid vector query result"))?;
        let texts = rows.iter().map(|row| row.result.document["text"].as_str()
            .map(|text| Value::String(text.to_owned()))
            .ok_or_else(|| VectorPgError::new(422, "Scorer requires metadata.text")))
            .collect::<Result<Vec<_>, _>>()?;
        let scores = if builtin::local(self.scorer) {
            texts.iter().map(|text| builtin::score_local(self.scorer, &self.query, text)
                .ok_or_else(|| VectorPgError::new(422, "Scorer could not score a candidate")))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            stored_judge_runtime::score_candidates(pool, config, scope, self.scorer, &self.query, &texts)
                .await.map_err(|message| VectorPgError::new(502, message))?
        };
        if rows.len() != scores.len() {
            return Err(VectorPgError::new(502, "Scorer returned an incorrect candidate count"));
        }
        for (row, score) in rows.iter_mut().zip(scores) {
            row.rerank_score = score;
        }
        rows.sort_by(|left, right| right.rerank_score.total_cmp(&left.rerank_score));
        rows.truncate(usize::try_from(top_k).map_err(|_| VectorPgError::new(400, "Invalid topK"))?);
        let response = serde_json::to_string(&rows).map_err(|_| VectorPgError::new(500, "Invalid vector query result"))?;
        if response.len() > MAX_RESULT_BYTES {
            return Err(VectorPgError::new(413, "Reranked vector result exceeds the response byte budget"));
        }
        Ok(response)
    }
}

#[derive(Deserialize)]
#[serde(from = "CandidateFields")]
struct Candidate {
    result: VectorSearchResult<Value>,
    vector: Option<Vec<f64>>,
    rerank_score: f64,
}

#[derive(Deserialize)]
struct CandidateFields {
    id: String,
    score: Option<f64>,
    metadata: Value,
    vector: Option<Vec<f64>>,
}

impl From<CandidateFields> for Candidate {
    fn from(row: CandidateFields) -> Self {
        let score = row.score.map_or(f64::NAN, std::convert::identity);
        Self {
            result: VectorSearchResult::new(score, row.id, row.metadata),
            vector: row.vector,
            rerank_score: 0.0,
        }
    }
}

impl Serialize for Candidate {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(4 + usize::from(self.vector.is_some())))?;
        map.serialize_entry("id", &self.result.id)?;
        map.serialize_entry("score", &self.result.score)?;
        map.serialize_entry("metadata", &self.result.document)?;
        if let Some(vector) = &self.vector {
            map.serialize_entry("vector", vector)?;
        }
        map.serialize_entry("rerankScore", &self.rerank_score)?;
        map.end()
    }
}
