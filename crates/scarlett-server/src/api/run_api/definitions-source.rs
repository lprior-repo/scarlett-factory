use super::*;

pub(super) async fn retrieve(
    State(state): State<AppState>,
    parts: Parts,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let actor = state.authority.authorize(&parts).await?;
    let run_id = parse_run_id(&id)?;
    let definition = definitions::get(&state.pool, &actor.scope(), run_id)
        .await
        .map_err(|error| match error {
            DefinitionError::NotFound(_) => ApiError::without_code(StatusCode::NOT_FOUND, "Run not found."),
            other => definition_error(other),
        })?;
    Ok(Json(json!({"source": definition.source})).into_response())
}
