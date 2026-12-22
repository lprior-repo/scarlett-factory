use std::borrow::Cow;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use sqlx::PgExecutor;
use tokio::sync::broadcast;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use scarlett_runtime::feed::event::Event;
use scarlett_runtime::feed::feed::frame_for;
use scarlett_runtime::feed::topic::{FEED_MOVE_EVENT, FEED_TOUCHED_EVENT};

use super::factory_projects::is_uuid;
use super::{ProjectReads, native_json};

const KEEPALIVE: Duration = Duration::from_secs(25);
const BUFFER: usize = 32;
const PING: &[u8] = b": ping\n\n";
const FEED_FRAME: &str = "event: feed\ndata: {}\n\n";

fn project_key(project: &str) -> Cow<'_, str> {
    if project.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(project.to_ascii_lowercase())
    } else {
        Cow::Borrowed(project)
    }
}

#[derive(Default)]
pub(crate) struct Feed {
    topics: Mutex<HashMap<String, broadcast::Sender<Event>>>,
}

impl Feed {
    fn topics(&self) -> MutexGuard<'_, HashMap<String, broadcast::Sender<Event>>> {
        self.topics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn subscribe(self: Arc<Self>, mut project: String) -> Subscription {
        project.make_ascii_lowercase();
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
        self.publish(
            project,
            Event {
                event_type: FEED_TOUCHED_EVENT.to_owned(),
                run_id: Some(project.to_owned()),
                data: Some(json!({})),
            },
        );
    }

    #[allow(dead_code)]
    pub(super) fn announce_move(&self, project: &str, move_answer: Value) {
        self.publish(
            project,
            Event {
                event_type: FEED_MOVE_EVENT.to_owned(),
                run_id: Some(project.to_owned()),
                data: Some(move_answer),
            },
        );
    }

    fn publish(&self, project: &str, event: Event) {
        let key = project_key(project);
        if let Some(topic) = self.topics().get(key.as_ref()) {
            let _ = topic.send(event);
        }
    }
}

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
    receiver: Option<broadcast::Receiver<Event>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut topics = self.feed.topics();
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
            _ = timer.tick() => PING.to_vec(),
            event = sub.receiver.as_mut()?.recv() => match event {
                Ok(event) => frame_for(&event).into_bytes(),
                Err(broadcast::error::RecvError::Lagged(_)) => FEED_FRAME.as_bytes().to_vec(),
                Err(broadcast::error::RecvError::Closed) => return None,
            },
        };
        Some((Ok::<_, Infallible>(Bytes::from(frame)), (sub, timer)))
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
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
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

#[cfg(test)]
#[path = "factory-feed-mounted-tests.rs"]
mod mounted_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn announce_move_publishes_move_event() {
        let feed = Arc::new(Feed::default());
        let mut subscription = Arc::clone(&feed).subscribe("test-project".to_owned());
        if let Some(receiver) = subscription.receiver.as_mut() {
            feed.announce_move("test-project", json!({"status": "accepted"}));
            let event = receiver.recv().await;
            assert!(event.is_ok(), "expected a move event");
            if let Ok(event) = event {
                assert_eq!(event.event_type, FEED_MOVE_EVENT);
                assert_eq!(event.data, Some(json!({"status": "accepted"})));
            }
        }
    }

    #[tokio::test]
    async fn touch_publishes_feed_event() {
        let feed = Arc::new(Feed::default());
        let mut subscription = Arc::clone(&feed).subscribe("test-project".to_owned());
        if let Some(receiver) = subscription.receiver.as_mut() {
            feed.touch("test-project");
            let event = receiver.recv().await;
            assert!(event.is_ok(), "expected a feed event");
            if let Ok(event) = event {
                assert_eq!(event.event_type, FEED_TOUCHED_EVENT);
                assert_eq!(frame_for(&event), FEED_FRAME);
            }
        }
    }
}
