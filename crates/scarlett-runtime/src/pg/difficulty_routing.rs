use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difficulty {
    Routine,
    Moderate,
    Hard,
}

pub async fn work_item_difficulty(pool: &PgPool, org: &str, project: &str, item: &str) -> Result<Option<Difficulty>, sqlx::Error> {
    let metadata: Option<serde_json::Value> = sqlx::query_scalar("SELECT metadata FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND (work_item_id=$3 OR to_jsonb(factory_board_items)->>'id'=$3) ORDER BY (to_jsonb(factory_board_items)->>'id'=$3) DESC NULLS LAST LIMIT 1")
        .bind(org).bind(project).bind(item).fetch_optional(pool).await?.flatten();
    let Some(tags) = metadata else { return Ok(None) };
    let value = tags["difficulty"].as_str();
    let task = tags["taskType"].as_str().or_else(|| tags["flowItem"].as_str());
    if let (Some(task), Some(area), Some(difficulty)) = (task, tags["repoArea"].as_str(), value) {
        let tier: Option<String> = sqlx::query_scalar("SELECT starting_tier FROM factory_monthly_routing WHERE org_id=$1 AND project_id=$2 AND task_type=$3 AND repo_area=$4 AND difficulty=$5 AND month_end=date_trunc('month',now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'")
            .bind(org).bind(project).bind(task).bind(area).bind(difficulty).fetch_optional(pool).await?;
        match tier.as_deref() {
            Some("cheap") => return Ok(Some(Difficulty::Routine)),
            Some("mid" | "smart") => return Ok(Some(Difficulty::Hard)),
            None => (),
            _ => return Err(sqlx::Error::Protocol("invalid learned tier".into())),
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
