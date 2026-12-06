//! Loopback SSE for the native-only Factory profile. The bridged profile must
//! keep using Factory's broker, which can receive updates from other processes.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use futures_util::{StreamExt, stream};
use serde_json::json;
use sqlx::PgExecutor;
use tokio::sync::broadcast;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use crate::original::{self, Original};

use super::factory_projects::is_uuid;
use super::{ProjectReads, native_json, plain_loopback_request};

const KEEPALIVE: Duration = Duration::from_secs(25);
// A touch only invalidates the current projection. A slow reader still gets a
// wakeup if the ring overwrites older touches; there is no replay on reconnect.
const BUFFER: usize = 32;
const PING: &[u8] = b": ping\n\n";
const TOUCH: &[u8] = b"event: feed\ndata: {}\n\n";

#[derive(Default)]
pub(crate) struct Feed {
    topics: Mutex<HashMap<String, broadcast::Sender<()>>>,
}

impl Feed {
    fn topics(&self) -> MutexGuard<'_, HashMap<String, broadcast::Sender<()>>> {
        self.topics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn subscribe(self: Arc<Self>, project: String) -> Subscription {
        let receiver = self
            .topics()
            .entry(project.clone())
            .or_insert_with(|| broadcast::channel(BUFFER).0)
            .subscribe();
        Subscription {
            feed: self,
            project,
            receiver: Some(receiver),
        }
    }

    pub(super) fn touch(&self, project: &str) {
        if let Some(topic) = self.topics().get(project) {
            let _ = topic.send(());
        }
    }
}

// Invalidate cached board projections when a card or source changes.
pub(super) async fn bump_board_version<'e>(
    executor: impl PgExecutor<'e>,
    org: &str,
    project: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, gen_random_uuid()::text, \
                 date_trunc('milliseconds', clock_timestamp())) \
         ON CONFLICT (org_id, factory_project_id) DO UPDATE \
             SET version = excluded.version, updated_at = excluded.updated_at",
    )
    .bind(org)
    .bind(project)
    .execute(executor)
    .await?;
    Ok(())
}

struct Subscription {
    feed: Arc<Feed>,
    project: String,
    receiver: Option<broadcast::Receiver<()>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut topics = self.feed.topics();
        // Drop the receiver while holding the lock so simultaneous disconnects
        // cannot both leave behind a topic with no readers.
        drop(self.receiver.take());
        if topics
            .get(&self.project)
            .is_some_and(|topic| topic.receiver_count() == 0)
        {
            topics.remove(&self.project);
        }
    }
}

fn sse(subscription: Subscription) -> Response {
    let mut timer = interval_at(Instant::now() + KEEPALIVE, KEEPALIVE);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let following = stream::unfold((subscription, timer), |(mut sub, mut timer)| async move {
        let frame = tokio::select! {
            _ = timer.tick() => PING,
            touch = sub.receiver.as_mut()?.recv() => match touch {
                Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => TOUCH,
                Err(broadcast::error::RecvError::Closed) => return None,
            },
        };
        Some((Ok::<_, Infallible>(Bytes::from_static(frame)), (sub, timer)))
    });
    let initial = stream::once(async { Ok::<_, Infallible>(Bytes::from_static(PING)) });
    let mut response = Response::new(Body::from_stream(initial.chain(following)));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    response
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET
        || !matches!(original, Original::Disabled)
        || !plain_loopback_request(&request)
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        // feed-events.js:27-33 rejects an invalid project identifier or missing project.
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            request.headers(),
        );
    };
    let headers = request.headers();
    let not_found = || {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            headers,
        )
    };
    if !is_uuid(&project) {
        return not_found();
    }
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = 'local' AND id = $1::uuid)",
    )
    .bind(&project)
    .fetch_one(&storage.pool)
    .await;
    match exists {
        Ok(true) => sse(feed.subscribe(project)),
        Ok(false) => not_found(),
        Err(error) => {
            eprintln!("Native Factory feed project lookup failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            )
        }
    }
}
