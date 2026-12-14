use std::collections::HashSet;

use sqlx::PgConnection;

pub(super) enum CardDecision {
    Failed,
    AwaitingPerson,
}

const WAITING: &str = "SELECT work_item_id FROM ( \
    SELECT DISTINCT ON (work_item_id) work_item_id, status FROM ( \
        SELECT d.work_item_id, COALESCE(r.status,d.status) AS status, d.created_at, d.id FROM factory_deferred_decisions d \
        LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id AND r.org_id=d.org_id \
          AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
          AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
        WHERE d.org_id = $1 AND d.factory_project_id = $2 \
          AND COALESCE(r.status,d.status) IN ('pending', 'proposed', 'leased', 'retry', 'failed') \
        ORDER BY d.created_at DESC, d.id DESC LIMIT 50 \
    ) AS page WHERE work_item_id IS NOT NULL \
    ORDER BY work_item_id, (status = 'proposed'), created_at DESC, id DESC \
) AS latest WHERE status = ANY($3)";

pub(super) async fn waiting_cards(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    state: CardDecision,
) -> Result<HashSet<String>, sqlx::Error> {
    let statuses: &[&str] = match state {
        CardDecision::Failed => &["failed"],
        CardDecision::AwaitingPerson => &["failed", "proposed"],
    };
    Ok(sqlx::query_scalar(WAITING)
        .bind(org)
        .bind(project)
        .bind(statuses)
        .fetch_all(connection)
        .await?
        .into_iter()
        .collect())
}
