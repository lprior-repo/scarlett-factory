use serde::Deserialize;
use serde_json::Value;

use super::{MAX_RESULT_BYTES, VectorPgError};
use crate::units::stored_judge_runtime::builtin;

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
        let invalid = || VectorPgError::new(400, "Reranking requires a registered local text scorer, a query of up to 2048 bytes and topK–32 candidates");
        let options = Self::deserialize(value).map_err(|_| invalid())?;
        let valid_query = options.query.as_str().is_some_and(|text| !text.trim().is_empty() && text.len() <= 2048);
        if !valid_query || !builtin::local(options.scorer) || !(top_k..=max.min(32)).contains(&options.candidates) {
            return Err(invalid());
        }
        Ok(Some(options))
    }

    pub(super) fn candidates(&self) -> i64 {
        self.candidates
    }

    pub(super) fn apply(self, response: &str, top_k: i64) -> Result<String, VectorPgError> {
        let rows: Vec<Value> = serde_json::from_str(response).map_err(|_| VectorPgError::new(500, "Invalid vector query result"))?;
        let mut ranked = rows.into_iter().map(|mut row| {
            let score = builtin::score_local(self.scorer, &self.query, &row["metadata"]["text"])
                .ok_or_else(|| VectorPgError::new(422, "Scorer could not score a candidate; provide compatible metadata.text"))?;
            row["rerankScore"] = Value::from(score);
            Ok((score, row))
        }).collect::<Result<Vec<_>, VectorPgError>>()?;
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
