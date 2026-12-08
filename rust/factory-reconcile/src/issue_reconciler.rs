//! Port of `@mastra/factory` `dist/integrations/issue-reconciler.js`: one sweep over a provider's
//! issue-backed cards, writing each card's metadata back from its live issue.
//!
//! The sweep reads cards through [`CardSource`], which is the kept-cards cache or uncached storage.
//! Storage writes, provider intake, policy callbacks, and the clock sit behind traits here. Policy
//! callbacks report failure as a message, and a failure on one card is counted and the sweep moves
//! on. A failure to list projects is returned to the caller.
//!
//! Metadata is a JSON object map. An absent key stands for the JavaScript `undefined`: policies
//! return maps that never hold undefined, and a patch uses `None` to clear a stored key.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use crate::card::Card;
use crate::kept_cards::{KeptCards, KeptStorage, Project, Scope};
use crate::time::{DAY_MS, iso_from_ms, parse_iso_ms};

/// Metadata key that records when a card's external issue was last found missing.
pub const EXTERNAL_SOURCE_MISSING_KEY: &str = "externalSourceMissingAt";
/// A card marked missing is not looked up again until this long after the mark.
pub const MISSING_RECHECK_MS: i64 = DAY_MS;
/// The user every reconciliation write is attributed to.
pub const DISPATCHER_USER_ID: &str = "factory-rule-dispatcher";

/// Where a sweep reads projects and their cards. `kept` says whether the cards may be stale, in
/// which case each write re-reads its card from storage first.
#[async_trait]
pub trait CardSource: Send + Sync {
    fn kept(&self) -> bool;
    async fn projects(&self) -> Result<Arc<Vec<Project>>, String>;
    async fn cards(&self, scope: &Scope) -> Result<Arc<Vec<Card>>, String>;
}

/// `storageCards`: every read goes to storage.
pub struct StorageCards<S: KeptStorage<Card = Card>> {
    storage: S,
}

impl<S: KeptStorage<Card = Card>> StorageCards<S> {
    pub fn new(storage: S) -> Self {
        Self { storage }
    }
}

#[async_trait]
impl<S: KeptStorage<Card = Card>> CardSource for StorageCards<S> {
    fn kept(&self) -> bool {
        false
    }

    async fn projects(&self) -> Result<Arc<Vec<Project>>, String> {
        self.storage.list_projects().await.map(Arc::new)
    }

    async fn cards(&self, scope: &Scope) -> Result<Arc<Vec<Card>>, String> {
        self.storage.list_shared_cards(scope).await.map(Arc::new)
    }
}

#[async_trait]
impl<S: KeptStorage<Card = Card>> CardSource for KeptCards<S> {
    fn kept(&self) -> bool {
        true
    }

    async fn projects(&self) -> Result<Arc<Vec<Project>>, String> {
        KeptCards::projects(self).await
    }

    async fn cards(&self, scope: &Scope) -> Result<Arc<Vec<Card>>, String> {
        KeptCards::cards(self, scope).await
    }
}

/// The work-item reads and writes a sweep makes.
#[async_trait]
pub trait WorkItemStore: Send + Sync {
    async fn get(&self, org_id: &str, id: &str) -> Result<Option<Card>, String>;
    /// Writes `metadata` onto the card. `None` removes that key.
    async fn sync_card(
        &self,
        org_id: &str,
        id: &str,
        user_id: &str,
        metadata: BTreeMap<String, Option<Value>>,
    ) -> Result<(), String>;
}

/// The provider side: where a card's issue is resolved and fetched.
#[async_trait]
pub trait IssueIntake: Send + Sync {
    /// `resolveIntakeDispatch`. `None` means nothing resolves, and the card is marked missing.
    async fn resolve_intake_dispatch(
        &self,
        org_id: &str,
        external_source: &Value,
    ) -> Result<Option<Value>, String> {
        let _ = (org_id, external_source);
        Ok(None)
    }

    /// `getIssue`, given the resolved dispatch with `issueId` set. `None` means the issue is gone.
    async fn get_issue(&self, request: &Value) -> Result<Option<Value>, String>;
}

/// Decisions that differ per integration.
#[async_trait]
pub trait ReconcilePolicy: Send + Sync {
    /// Whether `card` is one of the sweep's targets.
    fn matches(&self, card: &Card, target: &Value) -> Result<bool, String>;
    /// The external source to resolve. `None` uses the card's own.
    fn external_source(&self, card: &Card) -> Result<Option<Value>, String> {
        let _ = card;
        Ok(None)
    }
    /// The issue id to fetch. `None` uses the one the intake resolved.
    fn issue_id(&self, card: &Card) -> Result<Option<Value>, String> {
        let _ = card;
        Ok(None)
    }
    fn is_terminal(&self, card: &Card) -> Result<bool, String>;
    /// Whether `on_closed` is set. A closed issue is only written through it when it is.
    fn handles_closed(&self) -> bool {
        false
    }
    /// Metadata for a card whose issue is completed or canceled.
    async fn on_closed(
        &self,
        card: &Card,
        issue: &Value,
        project: &Project,
        resolved: &Value,
    ) -> Result<Map<String, Value>, String> {
        let _ = (card, issue, project, resolved);
        Ok(Map::new())
    }
    /// Metadata for a card whose issue is open.
    async fn metadata(
        &self,
        card: &Card,
        issue: &Value,
        resolved: &Value,
    ) -> Result<Map<String, Value>, String>;
}

/// Epoch-millisecond clock.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

/// One failed card, or one failed project listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileError {
    pub project_id: String,
    pub work_item_id: Option<String>,
    pub error: String,
}

/// Counts for one sweep.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReconcileSummary {
    pub projects: usize,
    pub checked: usize,
    pub updated: usize,
    pub closed: usize,
    pub missing: usize,
    pub failed: usize,
    pub errors: Vec<ReconcileError>,
}

/// One integration's reconciler.
pub struct IssueReconciler<C, W, I, P, K> {
    integration_id: String,
    cards: C,
    storage: W,
    intake: I,
    policy: P,
    clock: K,
}

impl<C, W, I, P, K> IssueReconciler<C, W, I, P, K>
where
    C: CardSource,
    W: WorkItemStore,
    I: IssueIntake,
    P: ReconcilePolicy,
    K: Clock,
{
    pub fn new(
        integration_id: impl Into<String>,
        cards: C,
        storage: W,
        intake: I,
        policy: P,
        clock: K,
    ) -> Self {
        Self {
            integration_id: integration_id.into(),
            cards,
            storage,
            intake,
            policy,
            clock,
        }
    }

    /// One sweep. `targets` limits it to the cards some target matches; `None` sweeps every issue
    /// card. An empty target list does nothing.
    pub async fn run(&self, targets: Option<&[Value]>) -> Result<ReconcileSummary, String> {
        let mut summary = ReconcileSummary::default();
        if targets.is_some_and(<[Value]>::is_empty) {
            return Ok(summary);
        }
        let projects = self.cards.projects().await?;
        for project in projects.iter() {
            self.sweep_project(project, targets, &mut summary).await?;
        }
        Ok(summary)
    }

    async fn sweep_project(
        &self,
        project: &Project,
        targets: Option<&[Value]>,
        summary: &mut ReconcileSummary,
    ) -> Result<(), String> {
        let scope = Scope {
            org_id: project.org_id.clone(),
            factory_project_id: project.id.clone(),
        };
        let all = match self.cards.cards(&scope).await {
            Ok(all) => all,
            Err(error) => {
                summary.failed += 1;
                summary.errors.push(ReconcileError {
                    project_id: project.id.clone(),
                    work_item_id: None,
                    error,
                });
                return Ok(());
            }
        };
        let items = self.select_cards(project, &all, targets)?;
        if items.is_empty() {
            return Ok(());
        }
        summary.projects += 1;
        for card in items {
            summary.checked += 1;
            if let Err(error) = self.reconcile_card(project, card, summary).await {
                summary.failed += 1;
                summary.errors.push(ReconcileError {
                    project_id: project.id.clone(),
                    work_item_id: Some(card.id.clone()),
                    error,
                });
            }
        }
        Ok(())
    }

    /// The issue cards of `project` that some target matches; every issue card when `targets` is `None`.
    fn select_cards<'a>(
        &self,
        project: &Project,
        all: &'a [Card],
        targets: Option<&[Value]>,
    ) -> Result<Vec<&'a Card>, String> {
        let mut items = Vec::new();
        for card in all.iter().filter(|card| self.is_issue_card(project, card)) {
            let Some(targets) = targets else {
                items.push(card);
                continue;
            };
            for target in targets {
                if self.policy.matches(card, target)? {
                    items.push(card);
                    break;
                }
            }
        }
        Ok(items)
    }

    fn is_issue_card(&self, project: &Project, card: &Card) -> bool {
        card.factory_project_id == project.id
            && card.external_source_str("integrationId") == Some(self.integration_id.as_str())
            && card.external_source_str("type") == Some("issue")
    }

    async fn reconcile_card(
        &self,
        project: &Project,
        card: &Card,
        summary: &mut ReconcileSummary,
    ) -> Result<(), String> {
        let missing_text = card
            .work_item_metadata
            .get(EXTERNAL_SOURCE_MISSING_KEY)
            .and_then(Value::as_str);
        if self.missed_recently(missing_text) {
            summary.missing += 1;
            return Ok(());
        }
        let Some(resolved) = self.resolve_dispatch(project, card).await? else {
            return self.mark_missing(project, card, summary).await;
        };
        let request = self.issue_request(card, &resolved)?;
        let Some(issue) = self.intake.get_issue(&request).await?.filter(is_truthy) else {
            return self.mark_missing(project, card, summary).await;
        };
        let had_missing = missing_text.is_some();
        let state = issue.get("stateType").and_then(Value::as_str);
        if matches!(state, Some("completed" | "canceled"))
            && !self.policy.is_terminal(card)?
            && self.policy.handles_closed()
        {
            return self
                .reconcile_closed(project, card, &issue, &resolved, had_missing, summary)
                .await;
        }
        self.reconcile_open(project, card, &issue, &resolved, had_missing, summary)
            .await
    }

    /// Whether the card was marked missing recently enough that it is not checked again yet.
    fn missed_recently(&self, missing_text: Option<&str>) -> bool {
        let Some(missing_time) = missing_text.and_then(parse_iso_ms) else {
            return false;
        };
        (0..MISSING_RECHECK_MS).contains(&(self.clock.now_ms() - missing_time))
    }

    /// The intake dispatch the card's external source resolves to; `None` when it no longer resolves.
    async fn resolve_dispatch(
        &self,
        project: &Project,
        card: &Card,
    ) -> Result<Option<Value>, String> {
        let external = match self
            .policy
            .external_source(card)?
            .filter(|source| !source.is_null())
        {
            Some(source) => source,
            None => card.external_source.clone().unwrap_or(Value::Null),
        };
        let resolved = self
            .intake
            .resolve_intake_dispatch(&project.org_id, &external)
            .await?;
        Ok(resolved.filter(is_truthy))
    }

    /// The intake request for the card's issue: its resolved dispatch, keyed by the card's issue id
    /// when it has one, else the dispatch's own.
    fn issue_request(&self, card: &Card, resolved: &Value) -> Result<Value, String> {
        let issue_id = self
            .policy
            .issue_id(card)?
            .filter(|id| !id.is_null())
            .or_else(|| resolved.get("issueId").cloned());
        let mut request = resolved.as_object().cloned().unwrap_or_default();
        match issue_id {
            Some(id) => {
                request.insert("issueId".to_owned(), id);
            }
            None => {
                request.remove("issueId");
            }
        }
        Ok(Value::Object(request))
    }

    /// Writes the metadata of a card whose issue is completed or canceled.
    async fn reconcile_closed(
        &self,
        project: &Project,
        card: &Card,
        issue: &Value,
        resolved: &Value,
        had_missing: bool,
        summary: &mut ReconcileSummary,
    ) -> Result<(), String> {
        let base = card_metadata(card);
        let closed = self
            .policy
            .on_closed(card, issue, project, resolved)
            .await?;
        if had_missing || !metadata_matches(&base, &closed) {
            let Some(stored) = self.stored_metadata(project, card).await? else {
                return Ok(());
            };
            let patch = write_patch(stored, closed, had_missing);
            self.write(project, card, patch).await?;
            summary.updated += 1;
        }
        summary.closed += 1;
        Ok(())
    }

    /// Writes the metadata of a card whose issue is open, when it differs from what the card holds.
    async fn reconcile_open(
        &self,
        project: &Project,
        card: &Card,
        issue: &Value,
        resolved: &Value,
        had_missing: bool,
        summary: &mut ReconcileSummary,
    ) -> Result<(), String> {
        let base = card_metadata(card);
        let metadata = self.policy.metadata(card, issue, resolved).await?;
        if !had_missing && metadata_matches(&base, &metadata) {
            return Ok(());
        }
        let Some(stored) = self.stored_metadata(project, card).await? else {
            return Ok(());
        };
        let patch = write_patch(stored, metadata, had_missing);
        self.write(project, card, patch).await?;
        summary.updated += 1;
        Ok(())
    }

    /// The metadata a write builds on. A kept card may be older than storage, so it is read again.
    /// `None` when the card is gone.
    async fn stored_metadata(
        &self,
        project: &Project,
        card: &Card,
    ) -> Result<Option<Map<String, Value>>, String> {
        if !self.cards.kept() {
            return Ok(Some(card_metadata(card)));
        }
        let stored = self.storage.get(&project.org_id, &card.id).await?;
        Ok(stored.as_ref().map(card_metadata))
    }

    async fn mark_missing(
        &self,
        project: &Project,
        card: &Card,
        summary: &mut ReconcileSummary,
    ) -> Result<(), String> {
        let stamp = iso_from_ms(self.clock.now_ms());
        let patch = BTreeMap::from([(
            EXTERNAL_SOURCE_MISSING_KEY.to_owned(),
            Some(Value::String(stamp)),
        )]);
        self.write(project, card, patch).await?;
        summary.missing += 1;
        Ok(())
    }

    async fn write(
        &self,
        project: &Project,
        card: &Card,
        patch: BTreeMap<String, Option<Value>>,
    ) -> Result<(), String> {
        self.storage
            .sync_card(&project.org_id, &card.id, DISPATCHER_USER_ID, patch)
            .await
    }
}

/// The metadata a card reads as: its work item's, overlaid by its own, without the missing marker.
fn card_metadata(card: &Card) -> Map<String, Value> {
    let mut merged = card.work_item_metadata.clone();
    merged.extend(card.metadata.clone());
    merged.remove(EXTERNAL_SOURCE_MISSING_KEY);
    merged
}

/// `{...stored, ...changes}`, with the missing marker cleared when it was set.
fn write_patch(
    stored: Map<String, Value>,
    changes: Map<String, Value>,
    clear_missing: bool,
) -> BTreeMap<String, Option<Value>> {
    let mut patch: BTreeMap<String, Option<Value>> = stored
        .into_iter()
        .map(|(key, value)| (key, Some(value)))
        .collect();
    patch.extend(changes.into_iter().map(|(key, value)| (key, Some(value))));
    if clear_missing {
        patch.insert(EXTERNAL_SOURCE_MISSING_KEY.to_owned(), None);
    }
    patch
}

/// JavaScript truthiness for the values a sweep checks: `null`, `false`, zero, and `""` are falsy.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `metadataMatches(current, desired)`: every desired key holds a value `same_value` accepts.
fn metadata_matches(current: &Map<String, Value>, desired: &Map<String, Value>) -> bool {
    desired
        .iter()
        .all(|(key, value)| same_value(current.get(key), value))
}

/// `sameValue(left, right)`. Arrays match on their string elements as a multiset. Objects match on
/// key count and each key of `right`. Other values match on equality. `left` may be absent.
fn same_value(left: Option<&Value>, right: &Value) -> bool {
    match right {
        Value::Array(items) => match left {
            Some(Value::Array(lefts)) => string_multiset(lefts) == string_multiset(items),
            _ => items.is_empty(),
        },
        Value::Object(right_map) => match left {
            Some(Value::Object(left_map)) => {
                left_map.len() == right_map.len()
                    && right_map.iter().all(|(key, value)| {
                        left_map
                            .get(key)
                            .is_some_and(|left_value| same_value(Some(left_value), value))
                    })
            }
            _ => false,
        },
        Value::Number(right_number) => {
            matches!(left, Some(Value::Number(left_number)) if left_number.as_f64() == right_number.as_f64())
        }
        other => left == Some(other),
    }
}

fn string_multiset(values: &[Value]) -> Vec<&str> {
    let mut strings: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
    strings.sort_unstable();
    strings
}
