use scarlett_flow::{Event, engine::Target};
use sqlx::PgPool;
use uuid::Uuid;

use super::{ApiRunError, MAX_REQUEST_ID_BYTES, Scope, check_identity, store};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Cancel,
    Kill,
}

pub async fn apply(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    action: Action,
    request_id: &str,
) -> Result<bool, ApiRunError> {
    check_identity(request_id, MAX_REQUEST_ID_BYTES, "request_id")?;
    if !store::run_exists(pool, scope, run).await? {
        return Err(ApiRunError::NotFound);
    }
    let event = match action {
        Action::Cancel => Event::Cancel(Target::Root),
        Action::Kill => Event::Kill(Target::Root),
    };
    let applied =
        crate::flow::owner::control(pool, scope.project(), run, request_id, &event).await?;
    Ok(applied)
}
