use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{MAX_DEPENDENCIES, ProjectScope, VersionError, WorkflowVersion, WorkflowVersionId, get_on};

struct Frozen {
    digest: [u8; 32],
    dependencies: BTreeMap<String, WorkflowVersionId>,
}

pub async fn freeze_bundle_in(
    tx: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    run: Uuid,
    root: WorkflowVersionId,
) -> Result<(), VersionError> {
    let mut pending = vec![root];
    let mut versions = BTreeMap::new();
    let mut inline_roots = Vec::new();
    let mut edges = BTreeMap::<WorkflowVersionId, BTreeSet<WorkflowVersionId>>::new();
    while let Some(id) = pending.pop() {
        if versions.contains_key(&id) {
            continue;
        }
        if versions.len() >= MAX_DEPENDENCIES {
            return Err(VersionError::DependencyClosureTooLarge);
        }
        let stored = get_on(&mut **tx, scope, id).await.map_err(|error| match error {
            VersionError::NotFound(_) => VersionError::DependencyNotFound(id),
            other => other,
        })?;
        if WorkflowVersionId::from_bytes(&stored.canonical_bytes) != id {
            return Err(VersionError::DependencyInvalid(id));
        }
        let version: WorkflowVersion = serde_json::from_slice(&stored.canonical_bytes)
            .map_err(|_| VersionError::DependencyInvalid(id))?;
        version.validate().map_err(|_| VersionError::DependencyInvalid(id))?;
        let project = scope.project().to_string();
        let run_scope = crate::api_runs::blobs::RunScope::new(scope.org(), &project, run);
        crate::api_runs::blobs::write_scoped_within(tx, run_scope, &stored.canonical_bytes)
            .await
            .map_err(|error| VersionError::Database(sqlx::Error::Protocol(error.to_string())))?;
        let source = version.execution_source()?;
        let (body, digest) = {
            let graph = crate::flow::owner::definition(&source)
                .map_err(|_| VersionError::DependencyInvalid(id))?;
            for node in &graph.graph().nodes {
                if node.kind == "workflow" {
                    if node.config.get("digest").is_some() || node.config.get("graph_digest").is_some() {
                        return Err(VersionError::Invalid("versioned workflows require declared named or inline children".into()));
                    }
                    if let Some(name) = node.config.get("name").and_then(serde_json::Value::as_str) {
                        if !version.workflow_dependencies.contains_key(name) {
                            return Err(VersionError::Invalid(format!("workflow dependency `{name}` is not declared")));
                        }
                    }
                }
            }
            let body = serde_json::to_vec(graph.graph()).map_err(|_| VersionError::DependencyInvalid(id))?;
            if body.len() > scarlett_flow::limits::MAX_WORKFLOW_BYTES {
                return Err(VersionError::DependencyInvalid(id));
            }
            let digest: [u8; 32] = Sha256::digest(&body).into();
            for node in &graph.graph().nodes {
                if node.kind == "workflow" {
                    if let Some(child) = node.config.get("workflow").and_then(serde_json::Value::as_str) {
                        inline_roots.push((digest, child.to_owned(), id));
                    }
                }
            }
            (body, digest)
        };
        sqlx::query("INSERT INTO flow.graph (digest,source,body) VALUES ($1,$2,$3) ON CONFLICT (digest) DO NOTHING")
            .bind(digest.as_slice()).bind(&source).bind(&body).execute(&mut **tx).await?;
        let matches: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flow.graph WHERE digest=$1 AND body=$2)")
            .bind(digest.as_slice()).bind(&body).fetch_one(&mut **tx).await?;
        if !matches { return Err(VersionError::DependencyInvalid(id)); }
        let children: BTreeSet<_> = version.workflow_dependencies.values().copied().collect();
        pending.extend(children.iter().copied());
        edges.insert(id, children);
        versions.insert(id, Frozen { digest, dependencies: version.workflow_dependencies });
    }
    if let Some(id) = super::dependency_cycle(&edges) {
        return Err(VersionError::DependencyCycle(id));
    }
    let mut depths = BTreeMap::from([(root, 0usize)]);
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let depth = *depths.get(&id).ok_or(VersionError::DependencyInvalid(id))?;
        for child in edges.get(&id).into_iter().flatten() {
            let next = depth + 1;
            if next > scarlett_flow::limits::MAX_NESTED_RUN_DEPTH {
                return Err(VersionError::DependencyDepthExceeded);
            }
            if depths.get(child).is_none_or(|previous| *previous < next) {
                depths.insert(*child, next);
                stack.push(*child);
            }
        }
    }
    let project = scope.project().to_string();
    let root_digest = versions.get(&root).ok_or(VersionError::DependencyInvalid(root))?.digest;
    let inserted = sqlx::query("INSERT INTO flow.version_bundle (run_id,project_id) SELECT run_id,project_id FROM flow.run WHERE run_id=$1 AND project_id=$2 AND graph_digest=$3")
        .bind(run).bind(&project).bind(root_digest.as_slice()).execute(&mut **tx).await?;
    if inserted.rows_affected() != 1 { return Err(VersionError::DependencyInvalid(root)); }
    let inline_roots = inline_roots.into_iter().map(|(digest, source, id)| {
        (digest, source, id, depths.get(&id).copied().unwrap_or(0) + 1)
    }).collect();
    super::inline_bundle::freeze_inline_in(tx, run, inline_roots).await?;
    for parent in versions.values() {
        for (name, child) in &parent.dependencies {
            let child = versions.get(child).ok_or(VersionError::DependencyInvalid(*child))?;
            let inserted = sqlx::query("INSERT INTO flow.version_dependency (run_id,parent_digest,name,child_digest) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
                .bind(run).bind(parent.digest.as_slice()).bind(name).bind(child.digest.as_slice())
                .execute(&mut **tx).await?;
            if inserted.rows_affected() == 0 {
                let matches: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flow.version_dependency WHERE run_id=$1 AND parent_digest=$2 AND name=$3 AND child_digest=$4)")
                    .bind(run).bind(parent.digest.as_slice()).bind(name).bind(child.digest.as_slice())
                    .fetch_one(&mut **tx).await?;
                if !matches { return Err(VersionError::Invalid(format!("conflicting frozen dependency `{name}`"))); }
            }
        }
    }
    Ok(())
}
