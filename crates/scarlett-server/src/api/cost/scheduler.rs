use super::{Extension, Path, PathRejection, ProjectReads, Request, Response, authorize, database, invalid_query, mutation_response, project_path};

pub(in crate::units) async fn project_fleet(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let project = match project_path(path) {
        Ok(project) => project,
        Err(error) => return mutation_response(Err(error), request.headers()),
    };
    let authorized = authorize(&storage, &request, project);
    let (parts, _) = request.into_parts();
    let result = async {
        let scope = authorized.await?;
        if parts.uri.query().is_some() { return Err(invalid_query()); }
        let id = scope.project.to_string();
        let config = storage.fleet_config.as_deref();
        scarlett_runtime::pg::fleet::scheduler::project_snapshot(&storage.pool, &scope.org, &id, config)
            .await.map_err(|_| database())
    }.await;
    mutation_response(result, &parts.headers)
}
