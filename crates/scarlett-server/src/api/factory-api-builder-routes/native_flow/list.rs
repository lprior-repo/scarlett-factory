use super::*;

#[derive(Default, Debug, PartialEq)]
struct Filter<'a> {
    before: Option<Uuid>,
    status: Option<&'a str>,
}

fn query(query: Option<&str>) -> Result<Filter<'_>, ()> {
    let query = match query {
        None | Some("") => return Ok(Filter::default()),
        Some(query) if query.len() <= 128 => query,
        Some(_) => return Err(()),
    };
    let query = match query.strip_suffix('&') {
        Some(query) => query,
        None => query,
    };
    query
        .split('&')
        .try_fold(Filter::default(), |mut filter, part| {
            let (key, value) = part.split_once('=').ok_or(())?;
            match key {
                "before" if filter.before.is_none() => {
                    filter.before = Some(Uuid::parse_str(value).map_err(|_| ())?);
                }
                "status"
                    if filter.status.is_none()
                        && matches!(
                            value,
                            "running" | "success" | "failed" | "halted" | "cancelled"
                        ) =>
                {
                    filter.status = Some(value);
                }
                _ => return Err(()),
            }
            Ok(filter)
        })
}

async fn rows(pool: &PgPool, project: &str, filter: Filter<'_>) -> Result<Vec<Value>, sqlx::Error> {
    let query = match (filter.before, filter.status) {
        (None, None) => sqlx::query_scalar(
            "SELECT jsonb_build_object('run_id', r.run_id, 'status', r.status,
                 'execution', r.execution, 'next_seq', r.next_seq, 'created_at', r.created_at)
             FROM flow.run r WHERE r.project_id = $1
             ORDER BY r.created_at DESC, r.run_id DESC LIMIT 21",
        )
        .bind(project),
        (None, Some(status)) => sqlx::query_scalar(
            "SELECT jsonb_build_object('run_id', r.run_id, 'status', r.status,
                 'execution', r.execution, 'next_seq', r.next_seq, 'created_at', r.created_at)
             FROM flow.run r WHERE r.project_id = $1 AND r.status = $2
             ORDER BY r.created_at DESC, r.run_id DESC LIMIT 21",
        )
        .bind(project)
        .bind(status),
        (Some(before), None) => sqlx::query_scalar(
            "SELECT jsonb_build_object('run_id', r.run_id, 'status', r.status,
                 'execution', r.execution, 'next_seq', r.next_seq, 'created_at', r.created_at)
             FROM flow.run r WHERE r.project_id = $1
               AND (r.created_at, r.run_id) <
                   (SELECT c.created_at, c.run_id FROM flow.run c
                    WHERE c.project_id = $1 AND c.run_id = $2)
             ORDER BY r.created_at DESC, r.run_id DESC LIMIT 21",
        )
        .bind(project)
        .bind(before),
        (Some(before), Some(status)) => sqlx::query_scalar(
            "SELECT jsonb_build_object('run_id', r.run_id, 'status', r.status,
                 'execution', r.execution, 'next_seq', r.next_seq, 'created_at', r.created_at)
             FROM flow.run r WHERE r.project_id = $1 AND r.status = $3
               AND (r.created_at, r.run_id) <
                   (SELECT c.created_at, c.run_id FROM flow.run c
                    WHERE c.project_id = $1 AND c.run_id = $2)
             ORDER BY r.created_at DESC, r.run_id DESC LIMIT 21",
        )
        .bind(project)
        .bind(before)
        .bind(status),
    };
    query.fetch_all(pool).await
}

async fn page(
    pool: &PgPool,
    org: &str,
    project: &str,
    filter: Filter<'_>,
) -> Result<Value, sqlx::Error> {
    authorize_project(pool, org, project).await?;
    if let Some(before) = filter.before {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT run_id FROM flow.run WHERE project_id = $1 AND run_id = $2",
        )
        .bind(project)
        .bind(before)
        .fetch_one(pool)
        .await?;
    }
    let mut runs = rows(pool, project, filter).await?;
    let more = runs.len() > 20;
    runs.truncate(20);
    let next_cursor = if more {
        runs.last().and_then(|run| run.get("run_id"))
    } else {
        None
    };
    Ok(json!({"runs": runs, "next_cursor": next_cursor}))
}

pub(in super::super) async fn list(
    Extension(storage): Extension<ProjectReads>,
    Path(project): Path<String>,
    request: Request,
) -> Response {
    if let Err(response) = super::require_project_scope(&request, &project) {
        return response;
    }
    let headers = request.headers();
    let auth = match factory_request_auth::resolve_native_flow_read_auth(&request) {
        Ok(auth) => auth,
        Err(_) => return failure(StatusCode::UNAUTHORIZED, "unauthorized", headers),
    };
    if project.is_empty() || project.len() > 128 || project.contains('\0') {
        return failure(StatusCode::BAD_REQUEST, "Invalid project", headers);
    }
    let filter = match query(request.uri().query()) {
        Ok(filter) => filter,
        Err(()) => return failure(StatusCode::BAD_REQUEST, "Invalid list query", headers),
    };
    let response = match tokio::time::timeout(
        READ_TIMEOUT,
        page(&storage.pool, &auth.org_id, &project, filter),
    )
    .await
    {
        Ok(Ok(page)) => native_json(StatusCode::OK, page, headers),
        Ok(Err(error)) => read_error(error, headers),
        Err(_) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Flow read timed out",
            headers,
        ),
    };
    private(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_query_accepts_cursor_status_and_trailing_separator() -> Result<(), ()> {
        assert_eq!(query(None)?, Filter::default());
        assert_eq!(query(Some(""))?, Filter::default());
        let id = "00000000-0000-0000-0000-000000000001";
        for status in ["running", "success", "failed", "halted", "cancelled"] {
            for query_string in [
                format!("before={id}&status={status}"),
                format!("status={status}&before={id}&"),
            ] {
                let filter = query(Some(&query_string))?;
                assert_eq!(filter.before, Some(Uuid::parse_str(id).map_err(|_| ())?));
                assert_eq!(filter.status, Some(status));
            }
        }
        Ok(())
    }

    #[test]
    fn list_query_rejects_unknown_duplicate_or_invalid_fields() {
        for value in [
            "&",
            "status=running&&",
            "status=",
            "status=done",
            "before=",
            "before=invalid",
            "status=running&status=failed",
            "limit=20",
            "status=%72unning",
            "status=running&other=1",
            "before=00000000-0000-0000-0000-000000000001&before=00000000-0000-0000-0000-000000000001",
        ] {
            assert_eq!(query(Some(value)), Err(()), "{value}");
        }
    }
}
