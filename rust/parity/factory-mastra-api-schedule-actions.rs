//! Native schedule pause, resume, and run dispatch.

use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;
use sqlx::PgPool;

use super::{
    database_error, ensure_schedule_storage, fetch_schedule, native_json, schedule_cron,
    schedule_cron_errors, schedule_not_found, schedule_response,
};

pub(super) async fn schedule_action(
    pool: &PgPool,
    path: &str,
    request: axum::extract::Request,
) -> Response {
    let Some(tail) = path.strip_prefix("/api/schedules/") else {
        return schedule_not_found(request.headers());
    };
    let mut segments = tail.split('/');
    let Some(id) = segments.next().filter(|value| !value.is_empty()) else {
        return schedule_not_found(request.headers());
    };
    let Some(action) = segments.next() else {
        return schedule_not_found(request.headers());
    };
    let headers = request.headers().clone();
    if segments.next().is_some() || !matches!(action, "pause" | "resume" | "run") {
        return schedule_not_found(&headers);
    }
    if ensure_schedule_storage(pool).await.is_err() {
        return database_error(&headers);
    }
    let row = match fetch_schedule(pool, id).await {
        Ok(Some(row)) => row,
        Ok(None) => return schedule_not_found(&headers),
        Err(_) => return database_error(&headers),
    };
    if action == "run" {
        return super::schedule_run::handle(pool, row, headers).await;
    }
    if action == "resume" {
        if row.status == "active" {
            return native_json(StatusCode::OK, schedule_response(row), &headers);
        }
        if row.status == "completed" {
            return native_json(
                StatusCode::CONFLICT,
                json!({"error": format!("schedules.resume: schedule \"{id}\" is completed and can no longer be resumed.")}),
                &headers,
            );
        }
        if let Some(run_at) = row.run_at {
            if sqlx::query(
                "UPDATE \"mastra_schedules\" SET status = 'active', next_fire_at = $1, updated_at = $2 WHERE id = $3",
            )
            .bind(run_at)
            .bind(chrono::Utc::now().timestamp_millis())
            .bind(id)
            .execute(pool)
            .await
            .is_err()
            {
                return database_error(&headers);
            }
            return match fetch_schedule(pool, id).await {
                Ok(Some(row)) => native_json(StatusCode::OK, schedule_response(row), &headers),
                Ok(None) => schedule_not_found(&headers),
                Err(_) => database_error(&headers),
            };
        }
        if let Some(message) = schedule_cron_errors::pattern_error(&row.cron) {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": message}),
                &headers,
            );
        }
        let now = chrono::Utc::now().timestamp_millis();
        let (status, next_fire_at) =
            match schedule_cron::next_fire_at(&row.cron, row.timezone.as_deref(), now) {
                Ok(Some(next)) if row.end_at.is_none_or(|end_at| next <= end_at) => {
                    ("active", next)
                }
                Ok(_) => ("completed", row.next_fire_at),
                Err(message) => {
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": message}),
                        &headers,
                    );
                }
            };
        if sqlx::query(
            "UPDATE \"mastra_schedules\" SET status = $1, next_fire_at = $2, updated_at = $3 WHERE id = $4",
        )
        .bind(status)
        .bind(next_fire_at)
        .bind(now)
        .bind(id)
        .execute(pool)
        .await
        .is_err()
        {
            return database_error(&headers);
        }
        return match fetch_schedule(pool, id).await {
            Ok(Some(row)) => native_json(StatusCode::OK, schedule_response(row), &headers),
            Ok(None) => schedule_not_found(&headers),
            Err(_) => database_error(&headers),
        };
    }
    if row.status == "completed" {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error": format!("schedules.pause: schedule \"{id}\" is completed and can no longer be paused.")}),
            &headers,
        );
    }
    if row.status == "paused" {
        return native_json(StatusCode::OK, schedule_response(row), &headers);
    }
    if sqlx::query(
        "UPDATE \"mastra_schedules\" SET status = 'paused', updated_at = $1 WHERE id = $2",
    )
    .bind(chrono::Utc::now().timestamp_millis())
    .bind(id)
    .execute(pool)
    .await
    .is_err()
    {
        return database_error(&headers);
    }
    match fetch_schedule(pool, id).await {
        Ok(Some(row)) => native_json(StatusCode::OK, schedule_response(row), &headers),
        Ok(None) => schedule_not_found(&headers),
        Err(_) => database_error(&headers),
    }
}
