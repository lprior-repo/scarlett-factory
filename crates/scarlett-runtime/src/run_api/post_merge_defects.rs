use super::Check;
use crate::pg::factory_review_verdict::{DiscoveryKind, ReviewDiscovery, discoveries};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

pub(super) async fn record(
    tx: &mut Transaction<'_, Postgres>, check: &Check, result: &Value,
) -> sqlx::Result<()> {
    let Some((kind, title)) = classify(&check.check_kind, result) else { return Ok(()); };
    let Some(item) = check.work_item_id.as_deref() else { return Ok(()); };
    let parent: Option<(String, String)> = sqlx::query_as(
        "SELECT b.id::text, phase.phase_key FROM factory_board_items b
         JOIN LATERAL (SELECT p.phase_key FROM board_phases p
           WHERE p.org_id=b.org_id AND p.factory_project_id=b.factory_project_id AND p.board_key=b.board
           ORDER BY p.position,p.phase_key LIMIT 1) phase ON true
         WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.work_item_id=$3
           AND b.board=COALESCE((SELECT station_lane FROM scarlett_post_merge_checks WHERE id=$4), 'work')
         ORDER BY b.id LIMIT 1",
    ).bind(&check.org_id).bind(&check.project_id).bind(item).bind(check.id)
        .fetch_optional(&mut **tx).await?;
    let Some((parent, initial)) = parent else { return Ok(()); };
    let evidence = serde_json::json!({"checkId":check.id,"baseline":result["parent"],
        "revision":check.merge_commit_sha,"before":result["before"],"after":result["after"],
        "fuzzReplayTest":result["fuzzReplayTest"],
        "performanceBudget":result["performanceBudget"],"performanceMeasurements":result["performanceMeasurements"]});
    let discovery = ReviewDiscovery { kind, title: title.into(), evidence: evidence.to_string() };
    discoveries::file(tx, &check.org_id, &check.project_id, &parent, &check.merge_commit_sha,
        &initial, &[discovery]).await?;
    sqlx::query("INSERT INTO factory_board_versions (id,org_id,factory_project_id,version,updated_at)
        VALUES (gen_random_uuid(),$1,$2,gen_random_uuid()::text,now())
        ON CONFLICT (org_id,factory_project_id) DO UPDATE SET version=EXCLUDED.version,updated_at=EXCLUDED.updated_at")
        .bind(&check.org_id).bind(&check.project_id).execute(&mut **tx).await?;
    Ok(())
}

fn classify(kind: &str, result: &Value) -> Option<(DiscoveryKind, &'static str)> {
    let crossed = result["baselinePassed"] == true && result["specPassed"] == false;
    match kind {
        "specification" if crossed && result["propertyCheck"] == true => {
            Some((DiscoveryKind::PropertyFailure, "Merged revision broke a passing property"))
        }
        "fuzz_replay" if crossed => Some((DiscoveryKind::FuzzCrash, "Merged revision failed a passing fuzz corpus replay")),
        "benchmark" if crossed || result["performanceBudgetMet"] == false => {
            Some((DiscoveryKind::PerformanceRegression, "Merged revision missed a performance limit"))
        }
        _ => None,
    }
}
