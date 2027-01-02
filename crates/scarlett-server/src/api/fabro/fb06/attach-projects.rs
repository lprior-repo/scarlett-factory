use super::*;

pub(super) fn authorized_projects(subscribers: &[Subscriber]) -> Vec<Uuid> {
    let mut projects = subscribers
        .iter()
        .flat_map(|subscriber| subscriber.filter.projects())
        .collect::<Vec<_>>();
    projects.sort_unstable();
    projects.dedup();
    projects
}

pub(super) fn project_texts(projects: &[Uuid]) -> Vec<String> {
    projects.iter().map(Uuid::to_string).collect()
}

pub(super) async fn validate_runs(
    pool: &sqlx::PgPool,
    org: &str,
    projects: &[Uuid],
    runs: &HashSet<Uuid>,
) -> Result<(), ApiError> {
    let ids = runs.iter().copied().collect::<Vec<_>>();
    let found = sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM public.scarlett_api_runs \
         WHERE org = $1 AND run_id = ANY($2::uuid[]) AND project_id = ANY($3)",
    )
    .bind(org)
    .bind(&ids)
    .bind(project_texts(projects))
    .fetch_all(pool)
    .await
    .map_err(database)?;
    if found.len() != runs.len() {
        return Err(ApiError::not_found("Run not found."));
    }
    Ok(())
}

pub(super) async fn current_projects(
    pool: &sqlx::PgPool,
    org: &str,
    grants: &Grants,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let allowed = match grants.access {
        Access::Local => grants.projects.clone(),
        Access::Credential { id, kind } => {
            let projects = sqlx::query_scalar::<_, Vec<Uuid>>(
                "SELECT project_ids FROM scarlett_api_credentials \
                 WHERE id = $1 AND org_id = $2 AND user_id = $3 AND kind = $4 \
                   AND revoked_at IS NULL AND expires_at > now()",
            )
            .bind(id)
            .bind(org)
            .bind(&grants.user)
            .bind(kind)
            .fetch_optional(pool)
            .await?;
            match projects {
                Some(projects) => projects
                    .into_iter()
                    .filter(|project| grants.projects.contains(project))
                    .collect(),
                None => return Ok(Vec::new()),
            }
        }
    };
    if allowed.is_empty() {
        return Ok(Vec::new());
    }
    let mut projects = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM factory_projects \
         WHERE org_id = $1 AND id = ANY($2::uuid[]) ORDER BY id",
    )
    .bind(org)
    .bind(allowed)
    .fetch_all(pool)
    .await?;
    projects.sort_unstable();
    Ok(projects)
}

pub(super) async fn head_cursors(
    pool: &sqlx::PgPool,
    org: &str,
    projects: &[Uuid],
    runs: Option<&HashSet<Uuid>>,
) -> Result<Vec<(Uuid, u64, bool)>, ApiError> {
    use sqlx::Row;
    let ids = runs.map(|runs| runs.iter().copied().collect::<Vec<_>>());
    let rows = sqlx::query(
        "SELECT m.run_id, f.status AS status, \
         COALESCE(MAX(rs.first_stream_seq + rs.count - 1), 0)::bigint AS head \
         FROM public.scarlett_api_runs m \
         LEFT JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id \
         LEFT JOIN flow.run_stream rs ON rs.run_id = m.run_id \
         WHERE m.org = $1 AND m.project_id = ANY($2) \
           AND ($3::uuid[] IS NULL OR m.run_id = ANY($3::uuid[])) \
         GROUP BY m.run_id, f.status",
    )
    .bind(org)
    .bind(project_texts(projects))
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(database)?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let run: Uuid = row.try_get("run_id").map_err(database)?;
        let head: i64 = row.try_get("head").map_err(database)?;
        let head = u64::try_from(head).map_err(|_| internal("invalid event stream head"))?;
        let status: Option<String> = row.try_get("status").map_err(database)?;
        result.push((run, head, status.as_deref() != Some("running")));
    }
    Ok(result)
}

pub(super) fn seed_cursors(heads: Vec<(Uuid, u64, bool)>) -> (HashMap<Uuid, u64>, HashSet<Uuid>) {
    let mut positions = HashMap::new();
    let mut completed = HashSet::new();
    for (run, head, terminal) in heads {
        if terminal {
            completed.insert(run);
        } else {
            positions.insert(run, head);
        }
    }
    (positions, completed)
}
