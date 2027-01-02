use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difficulty {
    Routine,
    Moderate,
    Hard,
}

pub async fn work_item_difficulty(pool: &PgPool, org: &str, project: &str, item: &str) -> Result<Option<Difficulty>, sqlx::Error> {
    let value: Option<String> = sqlx::query_scalar("SELECT metadata->>'difficulty' FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 LIMIT 1")
        .bind(org).bind(project).bind(item).fetch_optional(pool).await?.flatten();
    match value.as_deref() {
        None => Ok(None),
        Some("routine") => Ok(Some(Difficulty::Routine)),
        Some("moderate") => Ok(Some(Difficulty::Moderate)),
        Some("hard") => Ok(Some(Difficulty::Hard)),
        Some(_) => Err(sqlx::Error::Protocol("invalid work item difficulty".into())),
    }
}
