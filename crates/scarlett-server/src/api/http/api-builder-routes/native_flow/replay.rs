use super::*;

pub(in super::super) async fn replay(
    Extension(storage): Extension<ProjectReads>,
    Path((project, run)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = match scope(&request, project, &run) {
        Ok(scope) => scope,
        Err(response) => return private(response),
    };
    let headers = request.headers();
    let replay = async {
        authorize(&storage.pool, &scope).await?;
        owner::replay_run(&storage.pool, &scope.project, scope.run, scope.execution).await
    };
    private(match tokio::time::timeout(READ_TIMEOUT, replay).await {
        Ok(Ok(report)) => native_json(StatusCode::OK, report, headers),
        Ok(Err(error)) => read_error(error, headers),
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE, "Flow replay timed out", headers),
    })
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    source: String,
    execution: i32,
}

pub(in super::super) async fn compare(
    Extension(storage): Extension<ProjectReads>,
    Path((project, run)): Path<(String, String)>,
    request: Request,
) -> Response {
    let org = match common::source_scope(&request, &project) {
        Ok(org) => org,
        Err(response) => return private(response),
    };
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(run) = Uuid::parse_str(&run) else {
        return private(failure(StatusCode::BAD_REQUEST, "Invalid run UUID", headers));
    };
    let task = async {
        if let Err(error) = authorize_project(&storage.pool, &org, &project).await {
            return read_error(error, headers);
        }
        let Ok(permit) = common::SOURCE_SLOTS.try_acquire() else {
            return failure(StatusCode::SERVICE_UNAVAILABLE, "Comparison busy", headers);
        };
        let candidate: Candidate = match common::source_body(body).await {
            Ok(candidate) => candidate,
            Err(code) => return failure(code, "Invalid comparison request", headers),
        };
        if candidate.execution < 0 || candidate.source.trim().is_empty() {
            return failure(StatusCode::BAD_REQUEST, "Invalid candidate or execution", headers);
        }
        let runtime = tokio::runtime::Handle::current();
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            runtime.block_on(async {
                tokio::time::timeout(READ_TIMEOUT, owner::compare_run(
                    &storage.pool, &project, run, Some(candidate.execution), &candidate.source,
                )).await
            })
        });
        match job.await {
            Ok(Ok(Ok(result))) => native_json(StatusCode::OK, result, headers),
            Ok(Ok(Err(sqlx::Error::Protocol(_)))) => failure(
                StatusCode::UNPROCESSABLE_ENTITY, "Invalid candidate or incomplete run history", headers,
            ),
            Ok(Ok(Err(error))) => read_error(error, headers),
            _ => failure(StatusCode::SERVICE_UNAVAILABLE, "Comparison unavailable", headers),
        }
    };
    private(match tokio::time::timeout(READ_TIMEOUT, task).await {
        Ok(response) => response,
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE, "Comparison timed out", headers),
    })
}
