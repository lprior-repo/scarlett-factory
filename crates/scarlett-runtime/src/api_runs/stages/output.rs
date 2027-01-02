use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use super::{ApiRunError, Scope, Stage, invalid};
use crate::api_runs::blobs::{BlobStore, RunScope};

const INLINE_OUTPUT_LIMIT: usize = 64 * 1024;

pub async fn offload_outputs(
    pool: &PgPool,
    scope: &Scope,
    run_id: Uuid,
    stages: &mut [Stage],
) -> Result<(), ApiRunError> {
    let store = BlobStore::new(pool.clone());
    let owner = RunScope::new(scope.org(), scope.project(), run_id);
    for stage in stages {
        let Some(outcome) = stage.outcome.as_mut() else {
            continue;
        };
        if let Value::String(value) = &outcome.output
            && value.len() <= INLINE_OUTPUT_LIMIT
        {
            continue;
        }
        let bytes = serde_json::to_vec(&outcome.output)
            .map_err(|_| invalid("stage output could not be encoded"))?;
        if bytes.len() <= INLINE_OUTPUT_LIMIT {
            continue;
        }
        let hash = store.write(owner, &bytes).await.map_err(|error| match error {
            crate::api_runs::blobs::BlobError::RunDeleted
            | crate::api_runs::blobs::BlobError::RunNotFound => ApiRunError::NotFound,
            _ => invalid("stage output could not be stored"),
        })?;
        outcome.output = Value::String(format!("blob://sha256/{hash}"));
        stage.output_bytes = Some(bytes.len());
    }
    Ok(())
}
