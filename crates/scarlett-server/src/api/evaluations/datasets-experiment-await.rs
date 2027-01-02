use super::{HeaderMap, PgPool, Response, StatusCode, StoredScope, Value, json, native_json};
use std::time::Duration;
use tokio::{sync::Semaphore, time::{sleep, timeout}};

pub(super) static WAITERS: Semaphore = Semaphore::const_new(32);
const WAIT_LIMIT: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

pub(in super::super) async fn await_completion(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    match timeout(WAIT_LIMIT, wait(pool, scope, headers, dataset_id, experiment_id)).await {
        Ok(response) => response,
        Err(_) => native_json(StatusCode::GATEWAY_TIMEOUT, json!({
            "error":"Timed out waiting for experiment; the durable run continues",
            "experimentId":experiment_id
        }), headers),
    }
}

async fn wait(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    loop {
        let snapshot = sqlx::query_as::<_, (Value, Option<String>, bool)>(r#"
            SELECT jsonb_build_object('experimentId',e.id,'status',e.status,
                'totalItems',e."totalItems",'datasetVersion',e."datasetVersion",
                'succeededCount',e."succeededCount",'failedCount',e."failedCount",
                'skippedCount',e."skippedCount",
                'startedAt',to_char(e."startedAt",'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
                'completedAt',to_char(e."completedAt",'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')),
                e."targetType", EXISTS(SELECT 1 FROM scarlett_experiment_scorer_jobs j
                    WHERE j."experimentId"=e.id AND j."datasetId"=e."datasetId"
                      AND j."organizationId"=e."organizationId" AND j."projectId"=e."projectId"
                      AND j.status IN ('pending','running'))
            FROM scarlett_experiments e WHERE e.id=$1 AND e."datasetId"=$2
              AND e."organizationId"=$3 AND e."projectId"=$4"#)
            .bind(experiment_id).bind(dataset_id).bind(scope.org_id()).bind(scope.project_key())
            .fetch_optional(pool).await;
        let (mut summary, target_type, scoring) = match snapshot {
            Ok(Some(snapshot)) => snapshot,
            Ok(None) => return super::reads::experiment_not_found(experiment_id, headers),
            Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error awaiting experiment","experimentId":experiment_id}), headers),
        };
        if !scoring && matches!(summary["status"].as_str(), Some("completed" | "failed" | "cancelled")) {
            match super::explicit_id_result_echo(pool, experiment_id, target_type.as_deref(), headers, scope).await {
                Ok(results) => summary["results"] = results,
                Err(response) => return response,
            }
            return native_json(StatusCode::OK, summary, headers);
        }
        sleep(POLL_INTERVAL).await;
    }
}
