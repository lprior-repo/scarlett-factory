//! legacy card copy, linking listed issues to shared work items, rule evaluation with a timeout,
//! the `commitRuleEvaluation` write with stale-revision retry, and the observed-change follow-up.
//!
//! Everything the original reaches through another slice is a trait the host implements:
//! [`IngestStore`] (BoardStore and storage), [`RuleSource`] (the composed Jira rule and the
//! board-semantics checks), and [`ObservedChange`] (`commitObservedChange`). Their behaviour is
//! not invented here; see `rust/MAP.md`.

use serde_json::{Value, json};

use crate::issue_ingress::IngressIssue;

/// `MAX_STALE_RULE_ATTEMPTS` in `rules.js`.
pub const MAX_STALE_RULE_ATTEMPTS: u32 = 3;
/// `[...].slice(0, 2e3)` on a rule error message.
pub const RULE_ERROR_REASON_LIMIT: usize = 2000;
/// Reason used when a non-Error value is thrown by a rule.
pub const RULE_FAILED_REASON: &str = "Factory Jira rule failed.";
/// Reason used when the rule evaluation timed out (`FACTORY_RULE_TIMEOUT`).
pub const RULE_TIMEOUT_REASON: &str = "Factory rule evaluation timed out.";

/// Result of one `ingest` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestStatus {
    Committed,
    Replayed,
    Missing,
}

/// A shared work item as `storage.listShared` and `storage.get` return it. Only the fields the
/// ingest path reads are modelled; `revision` is the optimistic-concurrency token.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedItem {
    pub id: String,
    pub revision: u64,
    pub external_id: Option<String>,
    pub external_url: Option<String>,
    pub raw: Value,
}

/// Outcome of `storage.commitRuleEvaluation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitStatus {
    Committed,
    Replayed,
    Missing,
    Stale,
}

/// Outcome of the rule evaluation recorded with the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    Rejected { code: String, reason: String },
}

/// Why a rule evaluation failed before a decision was produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleFailure {
    /// `FACTORY_RULE_TIMEOUT`.
    Timeout,
    /// An `Error` with this message.
    Error(String),
    /// A thrown value that is not an `Error`.
    NonError,
}

/// Storage the ingest path writes and reads. The host backs it with the BoardStore.
pub trait IngestStore {
    type Error;

    fn project_exists(&self, org_id: &str, project_id: &str) -> Result<bool, Self::Error>;
    fn copy_legacy_cards(
        &self,
        org_id: &str,
        project_id: &str,
        external_ids: &[String],
    ) -> Result<(), Self::Error>;
    fn list_shared(&self, org_id: &str, project_id: &str) -> Result<Vec<SharedItem>, Self::Error>;
    fn get(&self, org_id: &str, id: &str) -> Result<Option<SharedItem>, Self::Error>;
    fn commit_rule_evaluation(
        &self,
        request: &CommitRequest<'_>,
    ) -> Result<CommitStatus, Self::Error>;
}

/// The arguments of `storage.commitRuleEvaluation` (`now` is supplied by the host).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitRequest<'a> {
    pub org_id: &'a str,
    pub project_id: &'a str,
    pub work_item_id: Option<&'a str>,
    pub ingress_identity: &'a str,
    pub expected_revision: Option<u64>,
    pub actor_id: &'a str,
    pub outcome: Outcome,
    pub decisions: Vec<Value>,
}

/// The rule-side seams. `evaluate` is the composed Jira rule run against the event context
/// (`selectEventRule` + the 5 s timeout); `decisions_for` validates the decision and asserts its
/// board target; `route` is `routeEventDecision` used when no deployment rule owns the event.
pub trait RuleSource {
    type Error;

    /// `None` when no rule runs for this event, otherwise the decision or the failure.
    fn evaluate(&self, event: &str, context: &Value) -> Option<Result<Option<Value>, RuleFailure>>;
    fn validate_decision(
        &self,
        decision: &Value,
        item_board: Option<&Value>,
    ) -> Result<Value, String>;
    fn owned_by_deployment(&self, event: &str, board_id: Option<&str>) -> bool;
    fn route(&self, context: &Value, scope: &Scope<'_>) -> Result<Option<Value>, Self::Error>;
}

/// Observed-change follow-up (`commitObservedChange`), invoked after an accepted `issueObserved`.
pub trait ObservedChange {
    type Error;

    fn commit(&self, change: &ObservedChangeInput<'_>) -> Result<(), Self::Error>;
}

/// Arguments of `commitObservedChange`.
#[derive(Debug, Clone, PartialEq)]
pub struct ObservedChangeInput<'a> {
    pub org_id: &'a str,
    pub project_id: &'a str,
    pub item: &'a SharedItem,
    pub ingress_id: &'a str,
    pub actor_id: &'a str,
    pub labels: &'a [String],
    pub assignee: Option<&'a str>,
    pub observed_at: &'a str,
}

/// The per-call scope: tenant org, factory project and acting user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope<'a> {
    pub org_id: &'a str,
    pub project_id: &'a str,
    pub user_id: &'a str,
}

/// The `issues` input of `ingest`.
#[derive(Debug, Clone, PartialEq)]
pub struct IngestInput<'a> {
    pub scope: Scope<'a>,
    pub issues: &'a [IngressIssue],
}

/// Failure of an ingest call: a storage/port error, or the stale-retry budget was exhausted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestError<E> {
    Port(E),
    /// `Factory Jira rule evaluation for <ingress> kept losing revision races.`
    StaleExhausted(String),
}

/// `ingest(input)`: the aggregate over every listed issue. Committed beats replayed; anything
/// else (nothing committed, nothing replayed) is `missing`.
pub fn ingest<S, R, O>(
    store: &S,
    rules: &R,
    observed: &O,
    input: &IngestInput<'_>,
) -> Result<(IngestStatus, usize), IngestError<S::Error>>
where
    S: IngestStore,
    R: RuleSource<Error = S::Error>,
    O: ObservedChange<Error = S::Error>,
{
    let scope = input.scope;
    if !store
        .project_exists(scope.org_id, scope.project_id)
        .map_err(IngestError::Port)?
    {
        return Ok((IngestStatus::Missing, 0));
    }
    let external_ids: Vec<String> = input.issues.iter().map(|i| i.id.clone()).collect();
    store
        .copy_legacy_cards(scope.org_id, scope.project_id, &external_ids)
        .map_err(IngestError::Port)?;
    let items = store
        .list_shared(scope.org_id, scope.project_id)
        .map_err(IngestError::Port)?;
    let mut statuses = Vec::with_capacity(input.issues.len());
    for issue in input.issues {
        let related = find_related(&items, issue);
        statuses.push(ingest_issue(
            store, rules, observed, scope, issue, related, 1,
        )?);
    }
    let status = aggregate(&statuses);
    Ok((status, input.issues.len()))
}

/// Linked by external id first, then by URL (`itemsBySourceKey.get(id) ?? itemsByUrl.get(url)`).
/// Both are `new Map(...)`, so a duplicate key keeps the last item.
fn find_related<'a>(items: &'a [SharedItem], issue: &IngressIssue) -> Option<&'a SharedItem> {
    items
        .iter()
        .rev()
        .find(|item| item.external_id.as_deref() == Some(issue.id.as_str()))
        .or_else(|| {
            items
                .iter()
                .rev()
                .find(|item| item.external_url.as_deref() == Some(issue.url.as_str()))
        })
}

fn aggregate(statuses: &[IngestStatus]) -> IngestStatus {
    if statuses.contains(&IngestStatus::Committed) {
        IngestStatus::Committed
    } else if statuses.contains(&IngestStatus::Replayed) {
        IngestStatus::Replayed
    } else {
        IngestStatus::Missing
    }
}

/// The per-issue path (`#ingestIssue`). A stale commit re-reads the linked item and recurses with
/// the fresh revision, up to [`MAX_STALE_RULE_ATTEMPTS`]; a vanished item is `missing`.
fn ingest_issue<S, R, O>(
    store: &S,
    rules: &R,
    observed: &O,
    scope: Scope<'_>,
    issue: &IngressIssue,
    related: Option<&SharedItem>,
    attempt: u32,
) -> Result<IngestStatus, IngestError<S::Error>>
where
    S: IngestStore,
    R: RuleSource<Error = S::Error>,
    O: ObservedChange<Error = S::Error>,
{
    let is_closed = issue.state_type == "completed" || issue.state_type == "canceled";
    if is_closed && related.is_none() {
        return Ok(IngestStatus::Missing);
    }
    let event = if is_closed {
        "issueClosed"
    } else {
        "issueObserved"
    };
    let ingress_id = format!("jira:{}:{}", issue.id, issue.updated_at);
    let context = event_context(scope, issue, related, &ingress_id, event);
    let board = board_of(related);
    let owned = rules.owned_by_deployment(event, board);
    let step = evaluate(rules, event, &context, related);
    let commit = CommitPlan {
        ingress_id: &ingress_id,
        event,
        owned,
        step,
        context,
    };
    commit_and_follow_up(
        store, rules, observed, scope, issue, related, attempt, &commit,
    )
}

fn board_of(related: Option<&SharedItem>) -> Option<&str> {
    related?.raw.get("workItem")?.get("board")?.as_str()
}

/// What rule evaluation produced: the decisions to commit, the outcome, and whether a rule
/// returned a decision (`decision` in the original, which gates routing).
#[derive(Debug, Clone, PartialEq)]
struct Step {
    decisions: Vec<Value>,
    outcome: Outcome,
    had_decision: bool,
}

/// Everything the commit needs from the rule evaluation and the event. `context` is the one object
/// the rule saw; routing receives the same object.
#[derive(Debug, Clone, PartialEq)]
struct CommitPlan<'a> {
    ingress_id: &'a str,
    event: &'a str,
    owned: bool,
    step: Step,
    context: Value,
}

/// The rule step (`try { decision = rule(...) ... } catch`). A rejected decision short-circuits
/// validation; a thrown rule error becomes a `rule_error`/`timeout` rejection.
fn evaluate<R: RuleSource>(
    rules: &R,
    event: &str,
    context: &Value,
    related: Option<&SharedItem>,
) -> Step {
    let Some(result) = rules.evaluate(event, context) else {
        return Step {
            decisions: Vec::new(),
            outcome: Outcome::Accepted,
            had_decision: false,
        };
    };
    match result {
        Err(failure) => Step {
            decisions: Vec::new(),
            outcome: rule_failure_outcome(failure),
            had_decision: false,
        },
        Ok(None) => Step {
            decisions: Vec::new(),
            outcome: Outcome::Accepted,
            had_decision: false,
        },
        Ok(Some(decision)) => decision_step(rules, &decision, related),
    }
}

fn decision_step<R: RuleSource>(rules: &R, decision: &Value, related: Option<&SharedItem>) -> Step {
    if decision.get("type").and_then(Value::as_str) == Some("reject") {
        return Step {
            decisions: Vec::new(),
            outcome: Outcome::Rejected {
                code: str_field(decision, "code"),
                reason: str_field(decision, "reason"),
            },
            had_decision: true,
        };
    }
    match rules.validate_decision(decision, board_value(related)) {
        Ok(entry) => Step {
            decisions: vec![entry],
            outcome: Outcome::Accepted,
            had_decision: true,
        },
        Err(message) => Step {
            decisions: Vec::new(),
            outcome: Outcome::Rejected {
                code: "rule_error".to_owned(),
                reason: truncate_reason(message),
            },
            had_decision: true,
        },
    }
}

fn board_value(related: Option<&SharedItem>) -> Option<&Value> {
    related?.raw.get("workItem")?.get("board")
}

fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn rule_failure_outcome(failure: RuleFailure) -> Outcome {
    let (code, reason) = match failure {
        RuleFailure::Timeout => ("timeout", RULE_TIMEOUT_REASON.to_owned()),
        RuleFailure::Error(message) => ("rule_error", truncate_reason(message)),
        RuleFailure::NonError => ("rule_error", RULE_FAILED_REASON.to_owned()),
    };
    Outcome::Rejected {
        code: code.to_owned(),
        reason,
    }
}

/// `error.message.slice(0, 2e3)`, counted in UTF-16 code units like the original.
fn truncate_reason(message: String) -> String {
    let mut units = 0usize;
    let mut cut = message.len();
    for (index, ch) in message.char_indices() {
        if units + ch.len_utf16() > RULE_ERROR_REASON_LIMIT {
            cut = index;
            break;
        }
        units += ch.len_utf16();
    }
    message[..cut].to_owned()
}

/// `withoutRouteEvent`: a `transition` decision drops its `event`; other decisions are unchanged.
fn without_route_event(mut entry: Value) -> Value {
    let is_transition = entry.get("type").and_then(Value::as_str) == Some("transition");
    if is_transition && let Some(object) = entry.as_object_mut() {
        object.remove("event");
    }
    entry
}

/// Commits the evaluation, retrying after a stale revision; on acceptance of an observed change,
/// runs the observed-change follow-up. Routing runs when no rule decided and no deployment owns the event.
#[allow(clippy::too_many_arguments)]
fn commit_and_follow_up<S, R, O>(
    store: &S,
    rules: &R,
    observed: &O,
    scope: Scope<'_>,
    issue: &IngressIssue,
    related: Option<&SharedItem>,
    attempt: u32,
    plan: &CommitPlan<'_>,
) -> Result<IngestStatus, IngestError<S::Error>>
where
    S: IngestStore,
    R: RuleSource<Error = S::Error>,
    O: ObservedChange<Error = S::Error>,
{
    let decisions = decisions_for(rules, plan, scope)?;
    let request = CommitRequest {
        org_id: scope.org_id,
        project_id: scope.project_id,
        work_item_id: related.map(|item| item.id.as_str()),
        ingress_identity: plan.ingress_id,
        expected_revision: related.map(|item| item.revision),
        actor_id: scope.user_id,
        outcome: plan.step.outcome.clone(),
        decisions,
    };
    let committed = store
        .commit_rule_evaluation(&request)
        .map_err(IngestError::Port)?;
    if committed == CommitStatus::Stale {
        return retry_stale(
            store,
            rules,
            observed,
            scope,
            issue,
            related,
            attempt,
            plan.ingress_id,
        );
    }
    follow_up_observed(observed, scope, issue, related, plan)?;
    Ok(match committed {
        CommitStatus::Committed => IngestStatus::Committed,
        CommitStatus::Replayed => IngestStatus::Replayed,
        CommitStatus::Missing | CommitStatus::Stale => IngestStatus::Missing,
    })
}

/// Decisions to commit: the plan's own, with the route event stripped when a deployment owns the
/// event; when no rule decided and the ingest was accepted, the routing rule's decision instead.
fn decisions_for<R: RuleSource>(
    rules: &R,
    plan: &CommitPlan<'_>,
    scope: Scope<'_>,
) -> Result<Vec<Value>, IngestError<R::Error>> {
    let mut decisions = plan.step.decisions.clone();
    if plan.owned {
        decisions = decisions.into_iter().map(without_route_event).collect();
    }
    let routing = !plan.step.had_decision && !plan.owned && plan.step.outcome == Outcome::Accepted;
    let routed = if routing {
        rules
            .route(&plan.context, &scope)
            .map_err(IngestError::Port)?
    } else {
        None
    };
    if let Some(routed) = routed {
        decisions = vec![routed];
    }
    Ok(decisions)
}

/// Runs the observed-change follow-up when the event is an accepted, unowned `issueObserved` on a
/// related item.
fn follow_up_observed<O: ObservedChange>(
    observed: &O,
    scope: Scope<'_>,
    issue: &IngressIssue,
    related: Option<&SharedItem>,
    plan: &CommitPlan<'_>,
) -> Result<(), IngestError<O::Error>> {
    let applies =
        plan.event == "issueObserved" && plan.step.outcome == Outcome::Accepted && !plan.owned;
    if let Some(item) = related.filter(|_| applies) {
        observed
            .commit(&observed_change(scope, issue, item, plan.ingress_id))
            .map_err(IngestError::Port)?;
    }
    Ok(())
}

/// The stale branch: give up after [`MAX_STALE_RULE_ATTEMPTS`], otherwise re-read the item (a
/// vanished item is `missing`) and run the issue again at the next attempt.
#[allow(clippy::too_many_arguments)]
fn retry_stale<S, R, O>(
    store: &S,
    rules: &R,
    observed: &O,
    scope: Scope<'_>,
    issue: &IngressIssue,
    related: Option<&SharedItem>,
    attempt: u32,
    ingress_id: &str,
) -> Result<IngestStatus, IngestError<S::Error>>
where
    S: IngestStore,
    R: RuleSource<Error = S::Error>,
    O: ObservedChange<Error = S::Error>,
{
    if attempt >= MAX_STALE_RULE_ATTEMPTS {
        return Err(IngestError::StaleExhausted(format!(
            "Factory Jira rule evaluation for {ingress_id} kept losing revision races."
        )));
    }
    let fresh = match related {
        Some(item) => match store
            .get(scope.org_id, &item.id)
            .map_err(IngestError::Port)?
        {
            Some(fresh) => Some(fresh),
            None => return Ok(IngestStatus::Missing),
        },
        None => None,
    };
    ingest_issue(
        store,
        rules,
        observed,
        scope,
        issue,
        fresh.as_ref(),
        attempt + 1,
    )
}

fn observed_change<'a>(
    scope: Scope<'a>,
    issue: &'a IngressIssue,
    item: &'a SharedItem,
    ingress_id: &'a str,
) -> ObservedChangeInput<'a> {
    ObservedChangeInput {
        org_id: scope.org_id,
        project_id: scope.project_id,
        item,
        ingress_id,
        actor_id: scope.user_id,
        labels: &issue.labels,
        assignee: issue.assignee.as_deref(),
        observed_at: &issue.updated_at,
    }
}

/// The `context` the rules receive (`item`/`board`/`intake`/`boardEvent` fields are the host's
/// board-semantics output and are supplied by the host through [`RuleSource`]; this builds the
/// fields the ingest path itself owns).
fn event_context(
    scope: Scope<'_>,
    issue: &IngressIssue,
    related: Option<&SharedItem>,
    ingress_id: &str,
    event: &str,
) -> Value {
    json!({
        "tenant": { "orgId": scope.org_id, "projectId": scope.project_id },
        "actor": { "type": "human", "id": scope.user_id },
        "ingress": { "type": "jira", "id": ingress_id },
        "cause": format!("jira.{event}"),
        "causalChain": [],
        "event": event,
        "issue": issue_value(issue),
        "item": related.map(|item| item.raw.clone()).unwrap_or(Value::Null),
    })
}

fn issue_value(issue: &IngressIssue) -> Value {
    json!({
        "id": issue.id,
        "identifier": issue.identifier,
        "title": issue.title,
        "url": issue.url,
        "state": issue.state,
        "stateType": issue.state_type,
        "priorityLabel": issue.priority_label,
        "assignee": issue.assignee,
        "author": issue.author,
        "project": issue.project,
        "site": issue.site,
        "labels": issue.labels,
        "createdAt": issue.created_at,
        "updatedAt": issue.updated_at,
    })
}
