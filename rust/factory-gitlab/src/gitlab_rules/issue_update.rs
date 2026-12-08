//! Port of the linked `issueUpdated` label and assignee effect in `rules.js` `#evaluate`, for a
//! delivery with no board-rule override. The commit, revision retry and duplicate handling are
//! [`commit_card_update`]'s, shared with the polled provider path.
//!
//! Not ported: board rule selection, the deployment-owns-event check, and the `cardMetadata`
//! lists the JavaScript writes for `work_item.updated`. Those require board-rule and list state
//! this slice does not load.

use factory_integration_core::Failure;
use serde_json::{Value, json};

use crate::event_rules_storage::{CardUpdate, Outcome, RuleStorage, commit_card_update};
use mastra_contracts::gitlab_rules_events::update_event_for;

/// The linked card lookup for a GitLab issue. Implemented by the app adapter over the card store.
pub trait IssueCards: Sync {
    fn issue_card(
        &self,
        org_id: &str,
        factory_project_id: &str,
        issue_source_key: &str,
    ) -> impl Future<Output = Result<Option<Value>, Failure>> + Send;
}

/// One `issueUpdated` delivery for a linked issue.
pub struct IssueUpdate<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub issue_source_key: &'a str,
    pub ingress_identity: &'a str,
    /// The webhook's `changes` object, when present.
    pub changes: Option<&'a Value>,
    /// Whether the delivery's card session authored the change (`fromCardSession`); the caller
    /// decides this from the session that made the write, never from the webhook payload.
    pub from_card_session: bool,
    /// The delivery's actor, as the rule context carries it.
    pub actor: &'a Value,
    /// The commit time (RFC 3339), or the clock when absent.
    pub clock: &'a str,
}

/// Applies the linked issue's label and assignee change to its card.
///
/// `Unchanged` when the issue has no card or the delivery changes no label or assignee, so
/// nothing is written. Otherwise the result is [`commit_card_update`]'s: `Committed` for an
/// affected card, `Replayed` for a duplicate delivery, `Ignored` when the card is gone. Storage
/// and lookup errors propagate.
pub async fn apply_issue_update<S: RuleStorage, C: IssueCards>(
    storage: &S,
    cards: &C,
    update: IssueUpdate<'_>,
) -> Result<Outcome, Failure> {
    let Some(card) = cards
        .issue_card(
            update.org_id,
            update.factory_project_id,
            update.issue_source_key,
        )
        .await?
    else {
        return Ok(Outcome::Unchanged);
    };
    let context = json!({ "event": "issueUpdated", "item": card });
    let Some(event) = update_event_for(&context, update.changes) else {
        return Ok(Outcome::Unchanged);
    };
    let from_card_session = update.from_card_session;
    let ingress = json!({ "identity": update.ingress_identity });
    commit_card_update(
        storage,
        CardUpdate {
            org_id: update.org_id,
            factory_project_id: update.factory_project_id,
            item: &card,
            ingress: &ingress,
            event: Some(event),
            from_card_session,
            actor: update.actor,
            now: None,
        },
        update.clock,
    )
    .await
    .map_err(|error| Failure(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::task::{Context, Poll, Waker};

    use serde_json::{Value, json};

    use super::{IssueCards, IssueUpdate, apply_issue_update};
    use crate::event_rules_storage::{Outcome, RuleCommit, RuleStorage};
    use factory_integration_core::Failure;

    const CLOCK: &str = "2026-12-08T00:00:00Z";

    /// Test state is only touched by the current thread, so a poisoned lock still holds the data.
    fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
        value.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The fake ports never suspend, so the first poll resolves the future.
    fn block_on<F: Future>(future: F) -> F::Output {
        let mut context = Context::from_waker(Waker::noop());
        let mut future = pin!(future);
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
        }
    }

    /// Scripted commit results, recording each request and the revisions reloaded by `get`.
    #[derive(Default)]
    struct FakeStorage {
        commits: Mutex<Vec<RuleCommit>>,
        requests: Mutex<Vec<Value>>,
        fail: Option<String>,
        card: Option<Value>,
        gets: Mutex<usize>,
    }

    impl RuleStorage for FakeStorage {
        type Error = String;

        async fn commit_rule_evaluation(&self, request: Value) -> Result<RuleCommit, String> {
            lock(&self.requests).push(request);
            if let Some(message) = &self.fail {
                return Err(message.clone());
            }
            Ok(lock(&self.commits).remove(0))
        }

        async fn sync_card(&self, _request: Value) -> Result<(), String> {
            Ok(())
        }

        async fn get(&self, _org_id: &str, _id: &str) -> Result<Option<Value>, String> {
            *lock(&self.gets) += 1;
            Ok(self.card.clone())
        }

        async fn list_deferred_decisions(
            &self,
            _org_id: &str,
            _factory_project_id: &str,
            _filter: Value,
        ) -> Result<Vec<Value>, String> {
            Ok(Vec::new())
        }

        fn is_revision_conflict(&self, _error: &String) -> bool {
            false
        }
    }

    struct FakeCards(Option<Value>);

    impl IssueCards for FakeCards {
        async fn issue_card(
            &self,
            _org_id: &str,
            _factory_project_id: &str,
            _issue_source_key: &str,
        ) -> Result<Option<Value>, Failure> {
            Ok(self.0.clone())
        }
    }

    fn card(revision: u64) -> Value {
        json!({ "id": "wi-1", "revision": revision })
    }

    fn label_change() -> Value {
        json!({
            "labels": {
                "previous": [{ "title": "bug" }],
                "current": [{ "title": "bug" }, { "title": "triage" }],
            }
        })
    }

    fn human_actor() -> Value {
        json!({ "type": "gitlab", "username": "alice", "trusted": true })
    }

    fn update<'a>(changes: Option<&'a Value>, actor: &'a Value) -> IssueUpdate<'a> {
        IssueUpdate {
            org_id: "org-1",
            factory_project_id: "fp-1",
            issue_source_key: "gitlab-issue-key",
            ingress_identity: "ingress-1",
            changes,
            from_card_session: false,
            actor,
            clock: CLOCK,
        }
    }

    #[test]
    fn committed_label_change_writes_one_routed_update_against_the_card_revision() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Committed]),
            ..FakeStorage::default()
        };
        let changes = label_change();
        let actor = human_actor();
        let outcome = block_on(apply_issue_update(
            &storage,
            &FakeCards(Some(card(7))),
            update(Some(&changes), &actor),
        ));
        assert_eq!(outcome, Ok(Outcome::Committed));
        let requests = lock(&storage.requests);
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["expectedRevision"], json!(7));
        assert_eq!(request["workItemId"], json!("wi-1"));
        assert_eq!(request["ingress"], json!({ "identity": "ingress-1" }));
        assert_eq!(request["decisions"][0]["type"], json!("routeEvent"));
        assert_eq!(
            request["decisions"][0]["idempotencyKey"],
            json!("ingress-1:event-route")
        );
        assert_eq!(
            request["decisions"][0]["event"]["type"],
            json!("work_item.updated")
        );
        assert_eq!(
            request["decisions"][0]["event"]["labels"]["added"],
            json!(["triage"])
        );
        assert!(request["decisions"][0].get("fromCardSession").is_none());
    }

    #[test]
    fn replayed_duplicate_delivery_reports_replayed_and_writes_nothing_new() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Replayed]),
            ..FakeStorage::default()
        };
        let changes = label_change();
        let actor = human_actor();
        let outcome = block_on(apply_issue_update(
            &storage,
            &FakeCards(Some(card(7))),
            update(Some(&changes), &actor),
        ));
        assert_eq!(outcome, Ok(Outcome::Replayed));
        assert_eq!(lock(&storage.requests).len(), 1);
        assert_eq!(*lock(&storage.gets), 0);
    }

    #[test]
    fn stale_revision_reloads_the_card_and_retries_with_its_revision() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Retry, RuleCommit::Committed]),
            card: Some(card(9)),
            ..FakeStorage::default()
        };
        let changes = label_change();
        let actor = human_actor();
        let outcome = block_on(apply_issue_update(
            &storage,
            &FakeCards(Some(card(7))),
            update(Some(&changes), &actor),
        ));
        assert_eq!(outcome, Ok(Outcome::Committed));
        let requests = lock(&storage.requests);
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["expectedRevision"], json!(7));
        assert_eq!(requests[1]["expectedRevision"], json!(9));
    }

    #[test]
    fn storage_failure_propagates_and_is_not_reported_as_success() {
        let storage = FakeStorage {
            fail: Some("database unavailable".to_owned()),
            ..FakeStorage::default()
        };
        let changes = label_change();
        let actor = human_actor();
        let outcome = block_on(apply_issue_update(
            &storage,
            &FakeCards(Some(card(7))),
            update(Some(&changes), &actor),
        ));
        assert_eq!(outcome, Err(Failure("database unavailable".to_owned())));
    }

    #[test]
    fn unchanged_labels_and_assignees_write_nothing() {
        let storage = FakeStorage::default();
        let changes = json!({ "title": { "previous": "a", "current": "b" } });
        let actor = human_actor();
        let outcome = block_on(apply_issue_update(
            &storage,
            &FakeCards(Some(card(7))),
            update(Some(&changes), &actor),
        ));
        assert_eq!(outcome, Ok(Outcome::Unchanged));
        assert!(lock(&storage.requests).is_empty());
    }

    #[test]
    fn missing_linked_card_writes_nothing() {
        let storage = FakeStorage::default();
        let changes = label_change();
        let actor = human_actor();
        let outcome = block_on(apply_issue_update(
            &storage,
            &FakeCards(None),
            update(Some(&changes), &actor),
        ));
        assert_eq!(outcome, Ok(Outcome::Unchanged));
        assert!(lock(&storage.requests).is_empty());
    }

    #[test]
    fn caller_card_session_flag_marks_the_decision_as_a_card_session_change() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Committed]),
            ..FakeStorage::default()
        };
        let changes = label_change();
        let actor = human_actor();
        let outcome = block_on(apply_issue_update(
            &storage,
            &FakeCards(Some(card(7))),
            IssueUpdate {
                from_card_session: true,
                ..update(Some(&changes), &actor)
            },
        ));
        assert_eq!(outcome, Ok(Outcome::Committed));
        let requests = lock(&storage.requests);
        assert_eq!(requests[0]["decisions"][0]["fromCardSession"], json!(true));
    }
}
