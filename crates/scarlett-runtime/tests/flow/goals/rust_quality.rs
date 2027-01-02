use serde_json::json;
use sqlx::PgPool;

use super::{report, schema};

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn scoped_goal_reports_apply_the_domain_quality_targets(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("goals.json");
    let objective = |project: &str, domain: &str| {
        json!({
            "id": format!("{project}-goal"), "factory_project_id": project,
            "title": "Ship reliably", "domain": domain, "since": "2026-12-01T00:00:00Z",
            "key_results": [{"id": format!("{project}-runs"), "metric": "run_success", "target_percent": 95}]
        })
    };
    std::fs::write(&path, json!({"objectives": [
        objective("p1", "incubation"), objective("p2", "platform")
    ]}).to_string())?;
    let incubation = serde_json::to_value(report(&pool, &path, "org", "p1").await?)?;
    let platform = serde_json::to_value(report(&pool, &path, "org", "p2").await?)?;
    assert_eq!(incubation["goals"].as_array().map(Vec::len), Some(1));
    assert_eq!(incubation["goals"][0]["rustQuality"], json!({
        "domain": "incubation", "keyResults": [
            {"metric": "Specification coverage", "target": "100% of clauses have passing tests"}
        ]
    }));
    assert_eq!(platform["goals"].as_array().map(Vec::len), Some(1));
    let goal = &platform["goals"][0];
    assert_eq!(goal["id"], "p2-goal");
    assert_eq!(goal["keyResults"][0]["targetPercent"], 95.0);
    assert_eq!(goal["rustQuality"]["domain"], "platform");
    let targets = goal["rustQuality"]["keyResults"].as_array().ok_or("expected JSON array")?;
    assert!(targets.contains(&json!({"metric":"Changed-code mutation score", "target":"At least 90% caught"})));
    assert!(targets.contains(&json!({"metric":"Public Rust API", "target":"Zero unplanned breaking changes"})));
    Ok(())
}
