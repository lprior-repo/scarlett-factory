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
