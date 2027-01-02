use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difficulty {
    Routine,
    Moderate,
    Hard,
    Learned(scarlett_types::Tier),
    Triage,
}

pub async fn retry_escalation(
    pool: &PgPool, run: &super::factory_open_runs::FactoryOpenRun, next_run_id: &str,
) -> Result<Option<Difficulty>, sqlx::Error> {
    let Some((prefix, ordinal)) = next_run_id.rsplit_once(':') else { return Ok(None) };
    let Ok(ordinal) = ordinal.parse::<u32>() else { return Ok(None) };
    if ordinal < 2 { return Ok(None) }
    let previous = format!("{prefix}:{}", ordinal - 1);
    let tier: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(e.detail->>'routeTier','') FROM factory_station_escalations s
         JOIN factory_pending_starts p ON p.id=s.pending_start_id AND p.binding_id=$6
         JOIN scarlett.event e ON e.run_id=s.run_id AND e.org_id=s.org_id
           AND e.factory_project_id=s.project_id AND e.work_item_id=s.work_item_id
           AND e.role=s.role AND e.kind='run_start'
         WHERE s.run_id=$1 AND s.org_id=$2 AND s.project_id=$3 AND s.work_item_id=$4 AND s.role=$5",
    ).bind(previous).bind(&run.org_id).bind(&run.factory_project_id).bind(&run.work_item_id)
     .bind(&run.role).bind(&run.binding_id).fetch_optional(pool).await?;
    Ok(match tier.as_deref() {
        Some("cheap") => Some(Difficulty::Triage),
        Some("mid") => Some(Difficulty::Hard),
        _ => None,
    })
}

pub async fn work_item_difficulty(pool: &PgPool, org: &str, project: &str, item: &str) -> Result<Option<Difficulty>, sqlx::Error> {
    let metadata: Option<serde_json::Value> = sqlx::query_scalar("SELECT metadata FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND (work_item_id=$3 OR id::text=$3) ORDER BY (id::text=$3) DESC,id LIMIT 1")
        .bind(org).bind(project).bind(item).fetch_optional(pool).await?.flatten();
    let Some(tags) = metadata else { return Ok(None) };
    if tags["finalSmartEscalation"] == true || tags["difficulty"] == "hard" {
        return Ok(Some(Difficulty::Hard));
    }
    let value = tags["difficulty"].as_str();
    let task = tags["taskType"].as_str().or_else(|| tags["flowItem"].as_str());
    if let (Some(task), Some(area), Some(difficulty)) = (task, tags["repoArea"].as_str(), value) {
        let tier: Option<String> = sqlx::query_scalar("SELECT starting_tier FROM factory_monthly_routing
            WHERE org_id=$1 AND project_id=$2 AND task_type=$3 AND repo_area=$4 AND difficulty=$5
              AND decision='accepted' AND month_end<=now() ORDER BY month_end DESC LIMIT 1")
            .bind(org).bind(project).bind(task).bind(area).bind(difficulty).fetch_optional(pool).await?;
        match tier.as_deref() {
            Some(tier) => return tier.parse().map(|tier| Some(Difficulty::Learned(tier))).map_err(|_| sqlx::Error::Protocol("invalid learned tier".into())),
            None => (),
        }
    }
    match value {
        None => Ok(None),
        Some("routine") => Ok(Some(Difficulty::Routine)),
        Some("moderate") => Ok(Some(Difficulty::Moderate)),
        Some("hard") => Ok(Some(Difficulty::Hard)),
        Some(_) => Err(sqlx::Error::Protocol("invalid work item difficulty".into())),
    }
}
