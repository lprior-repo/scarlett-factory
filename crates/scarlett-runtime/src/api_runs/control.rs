pub async fn list_questions_for_actor(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
    limit: u32,
    offset: u32,
) -> Result<QuestionPage, ControlError> {
    let run = store.get(scope, id).await?;
    if !read_authorized(&run, actor) {
        return Err(ControlError::NotFound);
    }
    Ok(paginate_questions(&run, limit, offset))
}

pub async fn get_timeline_for_actor(
    store: &dyn ControlStore,
    scope: &Scope,
    id: &RunId,
    actor: &Actor,
) -> Result<Timeline, ControlError> {
    let run = store.get(scope, id).await?;
    if !read_authorized(&run, actor) {
        return Err(ControlError::NotFound);
    }
    Ok(run.timeline)
}

fn read_authorized(run: &Run, actor: &Actor) -> bool {
    match actor {
        Actor::Worker { run_id } => run.id == *run_id || run.parent_id.as_ref() == Some(run_id),
        Actor::User(_) => true,
    }
}
