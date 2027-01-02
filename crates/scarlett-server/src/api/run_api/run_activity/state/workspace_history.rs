use scarlett_runtime::api_runs::{Scope, stage_checkpoints, stages};
use scarlett_runtime::api_runs::blobs::{BlobStore, CaptureSource, RunScope};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::{ApiError, database, internal};

pub(super) async fn add(pool: &PgPool, scope: &Scope, run: Uuid, state: &mut Value) -> Result<(), ApiError> {
    let checkpoints = stage_checkpoints::list(pool, scope, run).await.map_err(database)?;
    let store = BlobStore::new(pool.clone());
    let scope = RunScope::new(scope.org(), scope.project(), run);
    let artifacts = store.list_captures(scope).await.map_err(internal)?;
    state["checkpoints"] = Value::Array(checkpoints.into_iter().enumerate().filter_map(|(offset, checkpoint)| {
        let stage = checkpoint.stage_id.as_deref()?;
        let (node, _) = stages::parse_stage_id(stage)?;
        let mut details = json!({
            "timestamp": checkpoint.recorded_at,
            "current_node": node,
            "stage_id": stage,
            "attempt": checkpoint.attempt,
            "git_commit_sha": checkpoint.checkpoint_sha,
            "branch": checkpoint.branch,
        });
        if let Some(parent) = checkpoint.parent_sha {
            details["parent_sha"] = json!(parent);
        }
        if checkpoint.artifact_warning {
            details["artifact_warning"] = json!("all_matches_oversized");
        }
        let mut diff = json!({"patch": null, "summary": null, "truncated": checkpoint.diff_truncated});
        if let Some(hash) = checkpoint.diff_hash {
            diff["blob"] = json!(hash);
        }
        let run_diff = checkpoint.run_diff_hash.map(|hash| json!({
            "base_sha": checkpoint.base_sha,
            "blob": hash,
            "truncated": checkpoint.run_diff_truncated,
        }));
        Some(json!({"seq": offset + 1, "checkpoint": details, "diff": diff, "run_diff": run_diff}))
    }).collect());
    state["artifacts"] = Value::Array(artifacts.into_iter().map(|artifact| {
        let mut info = json!({
            "stage_id": artifact.stage_id, "retry": artifact.retry,
            "relative_path": artifact.relative_path, "size": artifact.size,
        });
        let field = match artifact.source { CaptureSource::Blob => "blob", CaptureSource::Object => "object" };
        info[field] = json!(artifact.hash.as_str());
        info
    }).collect());
    Ok(())
}
