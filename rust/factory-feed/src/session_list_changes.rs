//! Session-list change notices (`session-list-changes.js`) and the announce
//! that `AnnouncedLists` runs once a session row is written
//! (`#announceSessions` in the source-control storage). Both publishes are
//! fire-and-forget: a failure is logged and never fails the write.

use serde_json::json;

use crate::broker::{Broker, BrokerError};
use crate::event::Event;
use crate::feed::{TOUCH_WARNING, touch_feed};
use crate::topic::{SESSION_LIST_CHANGED_EVENT, SESSION_LIST_CHANGES_TOPIC, Scope};

/// The console line the original logs when a session-list change fails to publish.
pub const SESSION_LIST_WARNING: &str = "[Factory] Failed to publish a session list change";

/// The `list` a session change names in its payload.
const SESSIONS_LIST: &str = "sessions";

/// `publishSessionListChange` for the sessions list. `origin` is the
/// publishing replica's id, so the replica skips its own echo.
pub fn publish_session_list_change(
    broker: &dyn Broker,
    origin: &str,
    scope: &Scope,
) -> Result<(), BrokerError> {
    broker.publish(
        SESSION_LIST_CHANGES_TOPIC,
        Event {
            event_type: SESSION_LIST_CHANGED_EVENT.to_owned(),
            run_id: Some(origin.to_owned()),
            data: Some(json!({
                "list": SESSIONS_LIST,
                "orgId": scope.org_id,
                "factoryProjectId": scope.factory_project_id,
            })),
        },
    )
}

/// `AnnouncedLists.announce` for one project's sessions: the list change goes
/// out, then the feed touch. The original only announces when the list-change
/// listener is installed; the caller owns that gate. Returns the console line
/// and error of each failed publish, in publish order.
pub fn announce_sessions(
    broker: &dyn Broker,
    origin: &str,
    scope: &Scope,
) -> Vec<(&'static str, BrokerError)> {
    let mut failures = Vec::new();
    if let Err(error) = publish_session_list_change(broker, origin, scope) {
        failures.push((SESSION_LIST_WARNING, error));
    }
    if let Err(error) = touch_feed(broker, scope) {
        failures.push((TOUCH_WARNING, error));
    }
    failures
}

/// The scopes `#announceSessions` announces for rows just written, as
/// `(org_id, factory_project_id)` pairs. A row with no Factory project (absent
/// or empty) announces nothing; a scope named twice is announced once, at its
/// first position.
pub fn announced_scopes<'a>(
    rows: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> Vec<Scope> {
    let mut scopes: Vec<Scope> = Vec::new();
    for (org_id, factory_project_id) in rows {
        let Some(factory_project_id) = factory_project_id.filter(|id| !id.is_empty()) else {
            continue;
        };
        let seen = scopes
            .iter()
            .any(|scope| scope.org_id == org_id && scope.factory_project_id == factory_project_id);
        if !seen {
            scopes.push(Scope {
                org_id: org_id.to_owned(),
                factory_project_id: factory_project_id.to_owned(),
            });
        }
    }
    scopes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory_broker::MemoryBroker;
    use crate::topic::{FEED_TOUCHED_EVENT, feed_topic};

    fn scope(org_id: &str, factory_project_id: &str) -> Scope {
        Scope {
            org_id: org_id.to_owned(),
            factory_project_id: factory_project_id.to_owned(),
        }
    }

    #[test]
    fn announce_publishes_the_list_change_and_a_feed_touch() -> Result<(), BrokerError> {
        let broker = MemoryBroker::new();
        let sessions = broker.subscribe(SESSION_LIST_CHANGES_TOPIC)?;
        let feed = broker.subscribe(&feed_topic("org-a", "proj-1"))?;

        let failures = announce_sessions(&broker, "replica-1", &scope("org-a", "proj-1"));

        assert!(failures.is_empty());
        let change = sessions.drain();
        assert_eq!(change.len(), 1);
        assert_eq!(change[0].event_type, SESSION_LIST_CHANGED_EVENT);
        assert_eq!(change[0].run_id.as_deref(), Some("replica-1"));
        assert_eq!(
            change[0].data,
            Some(json!({"list": "sessions", "orgId": "org-a", "factoryProjectId": "proj-1"}))
        );
        let touch = feed.drain();
        assert_eq!(touch.len(), 1);
        assert_eq!(touch[0].event_type, FEED_TOUCHED_EVENT);
        Ok(())
    }

    #[test]
    fn announce_failures_are_returned_in_publish_order() {
        let broker = MemoryBroker::new();
        broker.set_publish_failure(Some("broker down"));

        let failures = announce_sessions(&broker, "replica-1", &scope("org-a", "proj-1"));

        let warnings: Vec<&str> = failures.iter().map(|(warning, _)| *warning).collect();
        assert_eq!(warnings, [SESSION_LIST_WARNING, TOUCH_WARNING]);
        assert!(
            failures
                .iter()
                .all(|(_, error)| error.to_string() == "broker down")
        );
    }

    #[test]
    fn announced_scopes_skip_projectless_rows_and_collapse_repeats() {
        let rows = [
            ("org-a", Some("proj-1")),
            ("org-a", Some("proj-1")),
            ("org-a", None),
            ("org-a", Some("")),
            ("org-b", Some("proj-1")),
            ("org-a", Some("proj-2")),
        ];

        assert_eq!(
            announced_scopes(rows),
            [
                scope("org-a", "proj-1"),
                scope("org-b", "proj-1"),
                scope("org-a", "proj-2")
            ]
        );
    }
}
