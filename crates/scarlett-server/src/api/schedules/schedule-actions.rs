use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;
use sqlx::PgPool;

use super::{
    RequestAuth, ScheduleRow, database_error, lock_schedule, native_json, schedule_agent,
    schedule_cron, schedule_cron_errors, schedule_not_found, schedule_response,
};

pub(super) async fn schedule_action(
    pool: &PgPool,
    path: &str,
    request: axum::extract::Request,
    caller: Option<&RequestAuth>,
) -> Response {
    let Some((id, action @ ("pause" | "resume" | "run"))) = path
        .strip_prefix("/api/schedules/")
        .and_then(|tail| tail.split_once('/'))
        .filter(|(id, _)| !id.is_empty())
    else {
        return schedule_not_found(request.headers());
    };
    let headers = request.headers().clone();
    if action == "run" {
        return super::schedule_run::handle(pool, id, &headers, caller).await;
    }
    let Ok(mut tx) = pool.begin().await else {
        return database_error(&headers);
    };
    let row = match lock_schedule(&mut tx, id).await {
        Ok(Some(row)) if schedule_agent::accessible(&row, caller) => row,
        Ok(_) => return schedule_not_found(&headers),
        Err(_) => return database_error(&headers),
    };
    let resume = action == "resume";
    let target_status = if resume { "active" } else { "paused" };
    if row.status == target_status {
        return native_json(StatusCode::OK, schedule_response(row), &headers);
    }
    if row.status == "completed" {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":format!("schedules.{action}: schedule \"{id}\" is completed and can no longer be {action}d.")}),
            &headers,
        );
    }
    let now = chrono::Utc::now().timestamp_millis();
    let (status, next) = if resume {
        match resume_slot(&row, now) {
            Ok(slot) => slot,
            Err(message) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":message}),
                    &headers,
                );
            }
        }
    } else {
        ("paused", row.next_fire_at)
    };
    let result = sqlx::query_as::<_, ScheduleRow>(
        "UPDATE public.scarlett_schedules SET status=$1, next_fire_at=$2, updated_at=$3 WHERE id=$4 RETURNING *",
    )
    .bind(status).bind(next).bind(now).bind(id).fetch_one(&mut *tx).await;
    match result {
        Ok(updated) if tx.commit().await.is_ok() => {
            native_json(StatusCode::OK, schedule_response(updated), &headers)
        }
        _ => database_error(&headers),
    }
}

fn resume_slot(row: &ScheduleRow, now: i64) -> Result<(&'static str, i64), String> {
    if let Some(run_at) = row.run_at {
        return Ok(("active", run_at));
    }
    if let Some(message) = schedule_cron_errors::pattern_error(&row.cron) {
        return Err(message);
    }
    Ok(
        match schedule_cron::next_fire_at(&row.cron, row.timezone.as_deref(), now)? {
            Some(next) if row.end_at.is_none_or(|end| next <= end) => ("active", next),
            _ => ("completed", row.next_fire_at),
        },
    )
}
