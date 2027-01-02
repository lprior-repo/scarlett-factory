use super::{Deserialize, PgPool, Serialize, load};
use serde_json::json;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    NotAssessed,
    Blocked,
    Failed,
    VerifiedWithinScope,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Assessment {
    work_item: String,
    version: i32,
    clause: i32,
    run: String,
    commit: String,
    status: Status,
    scope: String,
    evidence: String,
    limitations: String,
}

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("Describe the scope, the evidence and its limitations")]
    Invalid,
    #[error("The contract or its published commit changed. Refresh before recording")]
    Stale,
    #[error("This clause has no passing verification for the published commit")]
    Unverified,
    #[error(transparent)]
    Store(#[from] sqlx::Error),
}

fn stated(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 4096 && !text.contains('\0')
}

pub async fn record(pool: &PgPool, org: &str, project: &str, actor: &str, input: &Assessment) -> Result<(), RecordError> {
    if ![&input.scope, &input.evidence, &input.limitations].into_iter().all(|text| stated(text)) {
        return Err(RecordError::Invalid);
    }
    let trace = load(pool, org, project, Some(&input.work_item)).await?
        .filter(|trace| trace.work_item == input.work_item && trace.version == input.version)
        .ok_or(RecordError::Stale)?;
    let current = trace.publication.as_ref().is_some_and(|published| {
        published["commit"] == input.commit && published["run"] == input.run
    });
    let listed = trace.clauses.as_array().is_some_and(|clauses| {
        clauses.iter().any(|clause| clause["number"].as_i64() == Some(i64::from(input.clause)))
    });
    if !current || !listed { return Err(RecordError::Stale); }
    let verified = trace.verified();
    let failed = trace.checks.as_ref().is_some_and(|checks| checks["specification"]["status"] == "failed");
    if input.status == Status::VerifiedWithinScope && (verified.is_err() || failed) {
        return Err(RecordError::Unverified);
    }
    let toolchain = verified.ok().map(|document| &document["toolchain"]);
    let record = json!({"status":input.status,"scope":input.scope,"evidence":input.evidence,
        "limitations":input.limitations,"toolchain":toolchain});
    sqlx::query("INSERT INTO factory_clause_scope_evidence
        (org_id,factory_project_id,work_item_id,version,clause,run_id,revision,recorded_by,record)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(org).bind(project).bind(&input.work_item).bind(input.version).bind(input.clause)
        .bind(&input.run).bind(&input.commit).bind(actor).bind(record).execute(pool).await?;
    Ok(())
}
