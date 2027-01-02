use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{MAX_DEPENDENCIES, VersionError, WorkflowVersionId};

pub(super) async fn freeze_inline_in(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    roots: Vec<([u8; 32], String, WorkflowVersionId, usize)>,
) -> Result<(), VersionError> {
    let mut pending = roots;
    let mut seen = BTreeMap::<([u8; 32], [u8; 32]), usize>::new();
    while let Some((parent, source, id, depth)) = pending.pop() {
        let source_digest: [u8; 32] = Sha256::digest(source.as_bytes()).into();
        let key = (parent, source_digest);
        if seen.get(&key).is_some_and(|previous| *previous >= depth) { continue; }
        seen.insert(key, depth);
        if seen.len() > MAX_DEPENDENCIES { return Err(VersionError::DependencyClosureTooLarge); }
        if depth > scarlett_flow::limits::MAX_NESTED_RUN_DEPTH {
            return Err(VersionError::DependencyDepthExceeded);
        }
        let (body, digest) = {
            let checked = crate::flow::owner::definition(&source)
                .map_err(|_| VersionError::DependencyInvalid(id))?;
            let body = serde_json::to_vec(checked.graph()).map_err(|_| VersionError::DependencyInvalid(id))?;
            if body.len() > scarlett_flow::limits::MAX_WORKFLOW_BYTES {
                return Err(VersionError::DependencyInvalid(id));
            }
            let digest: [u8; 32] = Sha256::digest(&body).into();
            for node in &checked.graph().nodes {
                if node.kind != "workflow" { continue; }
                if node.config.get("name").is_some() || node.config.get("digest").is_some() || node.config.get("graph_digest").is_some() {
                    return Err(VersionError::Invalid("inline workflow requires inline child source".into()));
                }
                if let Some(child) = node.config.get("workflow").and_then(serde_json::Value::as_str) {
                    pending.push((digest, child.to_owned(), id, depth + 1));
                }
            }
            (body, digest)
        };
        sqlx::query("INSERT INTO flow.graph (digest,source,body) VALUES ($1,$2,$3) ON CONFLICT (digest) DO NOTHING")
            .bind(digest.as_slice()).bind(&source).bind(&body).execute(&mut **tx).await?;
        let matches: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flow.graph WHERE digest=$1 AND body=$2)")
            .bind(digest.as_slice()).bind(&body).fetch_one(&mut **tx).await?;
        if !matches { return Err(VersionError::DependencyInvalid(id)); }
        sqlx::query("INSERT INTO flow.version_inline (run_id,parent_digest,source_digest,child_digest) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(run).bind(parent.as_slice()).bind(source_digest.as_slice()).bind(digest.as_slice()).execute(&mut **tx).await?;
    }
    Ok(())
}
