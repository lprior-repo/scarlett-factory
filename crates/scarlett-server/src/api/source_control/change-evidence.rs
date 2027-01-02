use super::{Response, Request, StatusCode, native_json, json, Value};
use super::super::{ProjectReads, observability_scope};

pub(super) async fn evidence(
    axum::Extension(storage): axum::Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let resolved = observability_scope::resolve(&storage.pool, &request);
    drop(request);
    let scope = match resolved.await {
        Ok(scope) => scope,
        Err((status, error)) => return native_json(status, error, &headers),
    };
    let load = load_evidence(&storage.pool, scope.organization_id(), scope.project_id().to_string());
    match tokio::time::timeout(std::time::Duration::from_secs(5), load).await {
        Ok(Ok(records)) => native_json(StatusCode::OK, json!({"evidence":records}), &headers),
        _ => native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"Change evidence is unavailable"}), &headers),
    }
}

async fn load_evidence(pool: &sqlx::PgPool, org: &str, project: String) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH changes AS MATERIALIZED (
            SELECT r.run_id, r.org_id, r.factory_project_id, r.revision, r.tree, r.parent,
                   r.pending_start_id, r.claim_generation, r.created_at,
                   r.trial_verification->'document' AS doc, b.work_item_id AS card,
                   b.locked_contract AS locked
              FROM factory_publication_receipts r
              JOIN factory_run_bindings b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id
                   AND b.id::text=r.binding_id
             WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.trial_verification IS NOT NULL
             ORDER BY r.created_at DESC, r.run_id LIMIT 20
         )
         SELECT jsonb_build_object(
            'run', c.run_id, 'card',c.card, 'tree',c.tree, 'revision',c.revision,
            'parent',c.parent,'base',c.doc->'base','generation',c.claim_generation,
            'toolchain',c.doc->'toolchain','policy',c.doc->'policy','artifact',c.doc->'artifact_id',
            'package',c.doc->'package','passed',c.doc->'passed','reviewer',c.doc->'reviewer_id',
            'version',c.locked->'version','intent',c.locked->'hypothesis',
            'requirements',c.locked#>'{draft,contract,clauses}',
            'plan',c.locked#>'{draft,verification}', 'results',c.doc->'contract_tests',
            'request',gate.request_id,'steps',gate.steps,'gatePassed',gate.passed,
            'reviews',COALESCE((SELECT jsonb_agg(to_jsonb(rev)) FROM (
                SELECT h.head,h.self_review,h.verdict,h.findings,h.rubric,h.acceptance_tests,h.created_at
                  FROM factory_change_reviews h
                 WHERE h.org_id=c.org_id AND h.factory_project_id=c.factory_project_id
                   AND (h.card_id=c.card OR h.parent_card_id=c.card) AND h.head=c.revision
                   AND to_jsonb(h.contract_version) IS NOT DISTINCT FROM c.locked->'version'
                 ORDER BY h.created_at DESC, h.card_revision DESC LIMIT 12
            ) rev),'[]'::jsonb),
            'rejections',COALESCE((SELECT jsonb_agg(to_jsonb(miss)) FROM (
                SELECT m.tree,m.generation,m.code,m.clause,m.created_at FROM factory_verification_rejections m
                  JOIN factory_pending_starts p ON p.id=m.task_id AND p.org_id=c.org_id
                    AND p.factory_project_id=c.factory_project_id
                 WHERE m.task_id=c.pending_start_id AND m.generation<=c.claim_generation
                   AND m.created_at<=c.created_at ORDER BY m.created_at DESC, m.id DESC LIMIT 32
            ) miss),'[]'::jsonb),
            'metrics', (SELECT jsonb_build_object('repairs',count(*) FILTER (WHERE NOT g.passed),
                'lateFailures',count(*) FILTER (WHERE NOT g.passed AND EXISTS (
                  SELECT 1 FROM jsonb_array_elements(g.steps) s WHERE s->>'status'='passed')),
                'lastRejectionMs',(SELECT sum((st->>'durationMs')::bigint) FROM jsonb_array_elements(
                    (array_agg(g.steps ORDER BY g.created_at DESC) FILTER (WHERE NOT g.passed))[1]) st))
              FROM (SELECT passed,steps,created_at FROM factory_rust_gate_runs
                     WHERE org_id=c.org_id AND factory_project_id=c.factory_project_id
                       AND task_id=c.pending_start_id::text AND generation<=c.claim_generation
                       AND created_at<=c.created_at ORDER BY created_at DESC LIMIT 128) g)
         ) FROM changes c LEFT JOIN LATERAL (
             SELECT request_id,passed,(SELECT jsonb_agg(jsonb_build_object(
                 'step',s->'step','status',s->'status','counts',s->'counts','durationMs',s->'durationMs',
                 'target',s->'target') ORDER BY n) FROM jsonb_array_elements(g.steps) WITH ORDINALITY e(s,n)) steps
               FROM factory_rust_gate_runs g
              WHERE g.org_id=c.org_id AND g.factory_project_id=c.factory_project_id
                AND g.task_id=c.pending_start_id::text AND g.generation=c.claim_generation
                AND g.tree=c.tree AND g.base=c.doc->>'base' AND g.artifact_id=c.doc->>'artifact_id'
                AND g.package=c.doc->>'package' AND g.policy=c.doc->>'policy' AND g.toolchain=c.doc->>'toolchain'
                AND g.created_at<=c.created_at
              ORDER BY g.created_at DESC,g.request_id DESC LIMIT 1
         ) gate ON true ORDER BY c.created_at DESC,c.run_id",
    ).bind(org).bind(project).fetch_all(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn evidence_binds_source_scope_and_hides_private_diagnostics()
        -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = sqlx::PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let task = uuid::Uuid::new_v4();
        let binding = uuid::Uuid::new_v4();
        let tree = "a".repeat(40);
        let base = "b".repeat(40);
        let doc = json!({"policy":"p","toolchain":"tool","base":base,"artifact_id":"0123456789abcdef","package":"demo",
            "contract_tests":[{"clauses":{"1":[{"test":"addition","functions":["demo::sum"]}]}}]});
        sqlx::query("INSERT INTO factory_run_bindings(id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at)
            VALUES ($1,'local','one','card','work','t','one','s','main','active',now())")
            .bind(binding).execute(&pool).await?;
        sqlx::query("INSERT INTO factory_publication_receipts(run_id,pending_start_id,binding_id,org_id,factory_project_id,lease_owner,attempt,claim_generation,remote,target,revision,tree,parent,trial_verification)
            VALUES ('run',$1,$2,'local','one','owner',1,2,'origin','main',$3,$3,$4,$5)")
            .bind(task).bind(binding.to_string()).bind(&tree).bind(&base).bind(json!({"document":doc})).execute(&pool).await?;
        for (generation, policy, request) in [(1,"p","old"),(2,"wrong","new"),(2,"p","exact")] {
            sqlx::query("INSERT INTO factory_rust_gate_runs(org_id,factory_project_id,task_id,request_id,generation,tree,base,artifact_id,package,policy,toolchain,steps,passed,created_at)
                VALUES ('local','one',$1,$2,$3,$4,$5,'0123456789abcdef','demo',$6,'tool',$7,true,now()-interval '1 minute')")
                .bind(task.to_string()).bind(request).bind(i64::from(generation)).bind(&tree).bind(&base).bind(policy)
                .bind(json!([{"step":"unit","status":"passed","diagnostic":"private fixture"}])).execute(&pool).await?;
        }
        let records = load_evidence(&pool,"local","one".into()).await?;
        let change = records.first().ok_or("missing change")?;
        assert_eq!(change["request"],"exact");
        assert_eq!(change["results"][0]["clauses"]["1"][0]["functions"][0],"demo::sum");
        assert!(!change.to_string().contains("private fixture"));
        assert!(load_evidence(&pool,"other","one".into()).await?.is_empty());
        assert!(load_evidence(&pool,"local","two".into()).await?.is_empty());
        Ok(())
    }
}
