//! Port of the linked `issueUpdated` path of `rules.js` `#evaluate`: the rule decision, the
//! activity signal, the label and assignee update, and the `cardMetadata` lists, committed through
//! `commitRuleEvaluation` with the JS stale-revision retry.
//!
//! Not ported yet: `validateFactoryRuleDecisions` and `assertFactoryDecisionTarget` (no Rust port),
//! so a rule's decision is used as returned; rule timeout and rule error outcomes (a Rust handler
//! cannot throw); the board closure, flow and phase fields of the item summary. Board rules arrive
//! as `board` and must come from the card's board state.
//!
//! `routeEventDecision` is not called: for `issueUpdated` the JS passes no board event, so it always
//! returns no decision and the activity signal is the only route-free outcome.

use std::fmt::Display;

use factory_decisions::js_date::parse_js_date;
use factory_integration_core::Failure;
use mastra_contracts::gitlab_rules_events::{activity_signal_for, update_event_for};
use serde_json::{Map, Value, json};

use crate::event_rules::{EventRule, EventRules, RuleSet, card_update_decision, without_route_event};
use crate::event_rules_storage::{RuleCommit, RuleStorage};

const EVENT: &str = "issueUpdated";
const RULE_USER_ID: &str = "factory-rule-dispatcher";
const MAX_STALE_RULE_ATTEMPTS: usize = 3;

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
    /// The parsed webhook payload: `changes` and `object_attributes`.
    pub payload: &'a Value,
    /// The issue summary the activity signal reads (`number`, `url`), when the delivery has one.
    pub issue: Option<&'a Value>,
    /// The repository summary the activity signal reads (`fullName`), when the delivery has one.
    pub repository: Option<&'a Value>,
    /// The delivery's actor, as the rule context carries it.
    pub actor: &'a Value,
    /// The commit time (RFC 3339).
    pub clock: &'a str,
}

/// What the linked issue's delivery did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueUpdateOutcome {
    /// No linked card, so nothing was evaluated.
    Unchanged,
    /// The rule evaluation committed.
    Committed,
    /// A duplicate delivery whose evaluation was already committed.
    Replayed,
    /// The card was gone when its stale revision was reloaded.
    Missing,
}

/// Evaluates the linked `issueUpdated` delivery against its card and commits the result.
///
/// Storage and lookup errors propagate. When every attempt loses a revision race the error is the
/// JS `kept losing revision races` failure, not a silent ignore.
pub async fn apply_issue_update<S: RuleStorage, C: IssueCards>(
    storage: &S,
    cards: &C,
    rules: &RuleSet,
    board: &EventRules,
    update: IssueUpdate<'_>,
) -> Result<IssueUpdateOutcome, Failure> {
    let Some(mut card) = cards
        .issue_card(
            update.org_id,
            update.factory_project_id,
            update.issue_source_key,
        )
        .await?
    else {
        return Ok(IssueUpdateOutcome::Unchanged);
    };
    for attempt in 1..=MAX_STALE_RULE_ATTEMPTS {
        let request = evaluation_request(rules, board, &update, &card);
        match storage
            .commit_rule_evaluation(request)
            .await
            .map_err(storage_failure)?
        {
            RuleCommit::Committed => return Ok(IssueUpdateOutcome::Committed),
            RuleCommit::Replayed => return Ok(IssueUpdateOutcome::Replayed),
            RuleCommit::Missing => return Ok(IssueUpdateOutcome::Missing),
            RuleCommit::Retry if attempt == MAX_STALE_RULE_ATTEMPTS => break,
            RuleCommit::Retry => {}
        }
        let id = text(&card, "id").to_owned();
        match storage
            .get(update.org_id, &id)
            .await
            .map_err(storage_failure)?
        {
            Some(fresh) => card = fresh,
            None => return Ok(IssueUpdateOutcome::Missing),
        }
    }
    Err(Failure(format!(
        "Factory GitLab rule evaluation for {} kept losing revision races.",
        update.ingress_identity
    )))
}

/// Builds one `commitRuleEvaluation` request from the rule decision, the activity signal and the
/// update. Synchronous: no port is awaited while shaping the request.
fn evaluation_request(
    rules: &RuleSet,
    board: &EventRules,
    update: &IssueUpdate<'_>,
    card: &Value,
) -> Value {
    let context = rule_context(update, card);
    let mut outcome = json!({ "status": "accepted" });
    let mut accepted = true;
    let mut decided = false;
    let mut decisions: Vec<Value> = Vec::new();
    if let Some(EventRule::On(handler)) = rules.select_event_rule(board, EVENT) {
        if let Some(decision) = handler(&context).filter(|decision| !decision.is_null()) {
            decided = true;
            if decision.get("type").and_then(Value::as_str) == Some("reject") {
                outcome = rejection(&decision);
                accepted = false;
            } else {
                decisions.push(decision);
            }
        }
    }
    let owned = rules.deployment_owns_event(board, EVENT);
    if owned {
        decisions = decisions.into_iter().map(without_route_event).collect();
    }
    let payload = update.payload;
    let changes = payload.get("changes").filter(|changes| changes.is_object());
    if !decided && !owned && accepted {
        let signal = json!({
            "edited": changes.is_some_and(|changes| {
                changes.get("title").is_some_and(Value::is_object)
                    || changes.get("description").is_some_and(Value::is_object)
            }),
            "noteEdited": note_edited(payload),
        });
        if let Some(activity) = activity_signal_for(&context, &signal) {
            decisions.push(activity);
        }
    }
    let update_event = if !owned && accepted {
        update_event_for(&context, changes)
    } else {
        None
    };
    if let Some(event) = &update_event {
        let from_card_session = is_factory_actor(update.actor);
        decisions.push(card_update_decision(
            update.ingress_identity,
            event.clone(),
            from_card_session,
        ));
    }
    let pull_request_item = context.get("item").and_then(|item| item.get("source")).and_then(Value::as_str) == Some("gitlab-pr");
    let lists = match &update_event {
        Some(event) if event.get("type").and_then(Value::as_str) == Some("work_item.updated") || pull_request_item => {
            current_lists(card, payload)
        }
        _ => None,
    };
    let mut request = json!({
        "orgId": update.org_id,
        "factoryProjectId": update.factory_project_id,
        "workItemId": field(card, "id"),
        "ingress": { "identity": update.ingress_identity },
        "expectedRevision": field(card, "revision"),
        "actor": update.actor,
        "outcome": outcome,
        "decisions": decisions,
        "causalChain": [],
        "now": update.clock,
    });
    if let Some(metadata) = lists {
        request["cardMetadata"] = json!({ "userId": RULE_USER_ID, "metadata": metadata });
    }
    request
}

/// The rule context for the linked issue, the JS `#evaluate` shape for an issue delivery.
fn rule_context(update: &IssueUpdate<'_>, card: &Value) -> Value {
    let mut context = json!({
        "tenant": { "orgId": update.org_id, "projectId": update.factory_project_id },
        "actor": update.actor,
        "ingress": { "type": "gitlab", "id": update.ingress_identity },
        "event": EVENT,
        "cause": format!("gitlab.{EVENT}"),
        "causalChain": [],
        "item": item_summary(card),
        "itemRevision": field(card, "revision"),
    });
    if let Some(issue) = update.issue {
        context["issue"] = issue.clone();
    }
    if let Some(repository) = update.repository {
        context["repository"] = repository.clone();
    }
    context
}

/// The item summary a rule reads, from the card: its source, source key, title, URL and metadata.
fn item_summary(card: &Value) -> Value {
    let source = field(card, "externalSource");
    let source_name = if source.get("type").and_then(Value::as_str) == Some("pull-request") {
        "gitlab-pr"
    } else if source.get("integrationId").and_then(Value::as_str) == Some("gitlab") {
        "gitlab-issue"
    } else {
        "manual"
    };
    json!({
        "id": field(card, "id"),
        "source": source_name,
        "sourceKey": field(&source, "externalId"),
        "parentWorkItemId": field(card, "parentWorkItemId"),
        "title": field(card, "title"),
        "url": field(&source, "url"),
        "stages": field(card, "stages"),
        "workItem": field(card, "workItem"),
        "acceptedAt": field(card, "acceptedAt"),
        "metadata": field(card, "metadata"),
    })
}

/// The decision's outcome as the JS records a rejection.
fn rejection(decision: &Value) -> Value {
    let mut outcome = json!({ "status": "rejected" });
    for key in ["code", "reason"] {
        if let Some(value) = decision.get(key) {
            outcome[key] = value.clone();
        }
    }
    outcome
}

/// Whether the delivery's note action is an update, as JS `noteEdited`.
fn note_edited(payload: &Value) -> bool {
    payload
        .get("object_attributes")
        .and_then(|attributes| attributes.get("action"))
        .and_then(Value::as_str)
        .is_some_and(|action| action.to_lowercase() == "update")
}

/// Whether the actor is a GitLab user whose change Factory itself made, as JS `cardUpdateDecision`.
fn is_factory_actor(actor: &Value) -> bool {
    actor.get("type").and_then(Value::as_str) == Some("gitlab")
        && actor
            .get("factoryAuthored")
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

/// The labels and assignees a hook reports as current, with when GitLab changed them. A list from a
/// hook older than the one that last wrote it is left out, so a late hook cannot roll it back.
fn current_lists(card: &Value, payload: &Value) -> Option<Value> {
    let changes = payload.get("changes");
    let updated_at = payload
        .get("object_attributes")
        .and_then(|attributes| attributes.get("updated_at"))
        .and_then(Value::as_str);
    let at = updated_at.and_then(parse_js_date);
    let mut metadata = Map::new();
    for (list, key) in [
        ("labels", "gitlabLabelsUpdatedAt"),
        ("assignees", "gitlabAssigneesUpdatedAt"),
    ] {
        let Some(change) = changes
            .and_then(|changes| changes.get(list))
            .filter(|change| change.is_object())
        else {
            continue;
        };
        let stored = card
            .get("metadata")
            .and_then(|metadata| metadata.get(key))
            .filter(|stored| !stored.is_null())
            .or_else(|| {
                card.get("workItem")
                    .and_then(|work_item| work_item.get("metadata"))
                    .and_then(|metadata| metadata.get(key))
            });
        let stored_at = stored.and_then(Value::as_str).and_then(parse_js_date);
        if matches!((at, stored_at), (Some(at), Some(stored_at)) if at < stored_at) {
            continue;
        }
        let current = change.get("current");
        let names = if list == "labels" {
            label_names(current)
        } else {
            usernames(current)
        };
        metadata.insert(list.to_owned(), json!(names));
        if let (Some(_), Some(updated)) = (at, updated_at) {
            metadata.insert(key.to_owned(), json!(updated));
        }
    }
    (!metadata.is_empty()).then(|| Value::Object(metadata))
}

/// Label names from a GitLab label list: plain strings, or objects titled by `title` or `name`.
fn label_names(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| match entry {
            Value::String(name) => nonempty(name),
            _ => nonempty_field(entry, "title").or_else(|| nonempty_field(entry, "name")),
        })
        .collect()
}

/// Usernames from a GitLab user list.
fn usernames(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| nonempty_field(entry, "username"))
        .collect()
}

fn nonempty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

fn nonempty_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).and_then(nonempty)
}

fn field(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

fn text<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn storage_failure(error: impl Display) -> Failure {
    Failure(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::pin::pin;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::task::{Context, Poll, Waker};

    use factory_integration_core::Failure;
    use serde_json::{Value, json};

    use super::{IssueCards, IssueUpdate, IssueUpdateOutcome, apply_issue_update};
    use crate::event_rules::{EventRule, EventRules, RuleSet};
    use crate::event_rules_storage::{RuleCommit, RuleStorage};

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

    /// Scripted commit results, recorded requests, scripted reloads, and a storage failure.
    #[derive(Default)]
    struct FakeStorage {
        commits: Mutex<Vec<RuleCommit>>,
        requests: Mutex<Vec<Value>>,
        fresh: Mutex<Vec<Option<Value>>>,
        gets: Mutex<usize>,
        fail: Option<String>,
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
            let mut fresh = lock(&self.fresh);
            if fresh.is_empty() {
                Ok(None)
            } else {
                Ok(fresh.remove(0))
            }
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
        json!({
            "id": "wi-1",
            "revision": revision,
            "title": "Fix",
            "externalSource": { "integrationId": "gitlab", "type": "issue", "externalId": "key-1" },
            "metadata": {},
            "workItem": { "metadata": {} },
        })
    }

    fn label_payload() -> Value {
        json!({
            "object_attributes": { "action": "update", "updated_at": "2026-12-08T01:00:00Z" },
            "changes": {
                "labels": {
                    "previous": [{ "title": "bug" }],
                    "current": [{ "title": "bug" }, { "title": "triage" }],
                },
            },
        })
    }

    fn human_actor() -> Value {
        json!({ "type": "gitlab", "username": "alice", "trusted": true, "factoryAuthored": false })
    }

    fn run(
        storage: &FakeStorage,
        cards: &FakeCards,
        rules: &RuleSet,
        board: &EventRules,
        payload: &Value,
    ) -> Result<IssueUpdateOutcome, Failure> {
        let actor = human_actor();
        block_on(apply_issue_update(
            storage,
            cards,
            rules,
            board,
            IssueUpdate {
                org_id: "org-1",
                factory_project_id: "fp-1",
                issue_source_key: "key-1",
                ingress_identity: "ingress-1",
                payload,
                issue: None,
                repository: None,
                actor: &actor,
                clock: CLOCK,
            },
        ))
    }

    #[test]
    fn label_change_commits_with_current_lists() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Committed]),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &RuleSet::default(),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Ok(IssueUpdateOutcome::Committed));
        let requests = lock(&storage.requests);
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["expectedRevision"], json!(1));
        assert_eq!(request["outcome"], json!({ "status": "accepted" }));
        assert_eq!(request["decisions"].as_array().map(Vec::len), Some(1));
        assert_eq!(request["cardMetadata"]["userId"], json!("factory-rule-dispatcher"));
        assert_eq!(
            request["cardMetadata"]["metadata"]["labels"],
            json!(["bug", "triage"])
        );
        assert_eq!(
            request["cardMetadata"]["metadata"]["gitlabLabelsUpdatedAt"],
            json!("2026-12-08T01:00:00Z")
        );
    }

    #[test]
    fn duplicate_delivery_reports_replayed() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Replayed]),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &RuleSet::default(),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Ok(IssueUpdateOutcome::Replayed));
    }

    #[test]
    fn missing_card_at_commit_reports_missing() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Missing]),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &RuleSet::default(),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Ok(IssueUpdateOutcome::Missing));
        assert_eq!(*lock(&storage.gets), 0);
    }

    #[test]
    fn stale_revision_reloads_and_recommits_on_the_new_revision() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Retry, RuleCommit::Committed]),
            fresh: Mutex::new(vec![Some(card(2))]),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &RuleSet::default(),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Ok(IssueUpdateOutcome::Committed));
        let requests = lock(&storage.requests);
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1]["expectedRevision"], json!(2));
        assert_eq!(*lock(&storage.gets), 1);
    }

    #[test]
    fn exhausted_revision_races_fail_like_the_js_throw() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Retry, RuleCommit::Retry, RuleCommit::Retry]),
            fresh: Mutex::new(vec![Some(card(2)), Some(card(3))]),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &RuleSet::default(),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(
            outcome,
            Err(Failure(
                "Factory GitLab rule evaluation for ingress-1 kept losing revision races.".to_owned()
            ))
        );
        assert_eq!(lock(&storage.requests).len(), 3);
        assert_eq!(*lock(&storage.gets), 2);
    }

    #[test]
    fn card_removed_during_a_revision_race_is_missing() {
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Retry]),
            fresh: Mutex::new(vec![None]),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &RuleSet::default(),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Ok(IssueUpdateOutcome::Missing));
    }

    #[test]
    fn storage_failure_propagates() {
        let storage = FakeStorage {
            fail: Some("db down".to_owned()),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &RuleSet::default(),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Err(Failure("db down".to_owned())));
    }

    #[test]
    fn unlinked_issue_is_unchanged_and_writes_nothing() {
        let storage = FakeStorage::default();
        let outcome = run(
            &storage,
            &FakeCards(None),
            &RuleSet::default(),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Ok(IssueUpdateOutcome::Unchanged));
        assert!(lock(&storage.requests).is_empty());
    }

    #[test]
    fn rule_rejection_is_recorded_without_the_update() {
        let mut rules = HashMap::new();
        rules.insert(
            "issueUpdated".to_owned(),
            EventRule::On(Arc::new(|_: &Value| {
                Some(json!({ "type": "reject", "code": "nope", "reason": "no" }))
            })),
        );
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Committed]),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &RuleSet::new(rules),
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Ok(IssueUpdateOutcome::Committed));
        let requests = lock(&storage.requests);
        assert_eq!(requests[0]["outcome"]["status"], json!("rejected"));
        assert_eq!(requests[0]["outcome"]["code"], json!("nope"));
        assert_eq!(requests[0]["decisions"], json!([]));
        assert!(requests[0].get("cardMetadata").is_none());
    }

    #[test]
    fn deployment_owned_event_writes_no_label_update() {
        let mut rules = RuleSet::new(HashMap::from([(
            "issueUpdated".to_owned(),
            EventRule::Off,
        )]));
        rules.record_explicit_overrides(&[("issueUpdated", Some(EventRule::Off))]);
        let storage = FakeStorage {
            commits: Mutex::new(vec![RuleCommit::Committed]),
            ..FakeStorage::default()
        };
        let outcome = run(
            &storage,
            &FakeCards(Some(card(1))),
            &rules,
            &EventRules::new(),
            &label_payload(),
        );
        assert_eq!(outcome, Ok(IssueUpdateOutcome::Committed));
        let requests = lock(&storage.requests);
        assert_eq!(requests[0]["decisions"], json!([]));
        assert!(requests[0].get("cardMetadata").is_none());
    }
}
