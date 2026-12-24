use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use crate::reconcile::kept_cards::{KeptCards, KeptStorage, Project, Scope};
use scarlett_core::reconcile::card::Card;
use scarlett_core::reconcile::time::{DAY_MS, iso_from_ms, parse_iso_ms};

pub const EXTERNAL_SOURCE_MISSING_KEY: &str = "externalSourceMissingAt";
pub const MISSING_RECHECK_MS: i64 = DAY_MS;
pub const DISPATCHER_USER_ID: &str = "factory-rule-dispatcher";

#[async_trait]
pub trait CardSource: Send + Sync {
    fn kept(&self) -> bool;
    async fn projects(&self) -> Result<Arc<Vec<Project>>, String>;
    async fn cards(&self, scope: &Scope) -> Result<Arc<Vec<Card>>, String>;
}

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

#[async_trait]
pub trait WorkItemStore: Send + Sync {
    async fn get(&self, org_id: &str, id: &str) -> Result<Option<Card>, String>;
    async fn sync_card(
        &self,
        org_id: &str,
        id: &str,
        user_id: &str,
        metadata: BTreeMap<String, Option<Value>>,
    ) -> Result<(), String>;
}

#[async_trait]
pub trait IssueIntake: Send + Sync {
    async fn resolve_intake_dispatch(
        &self,
        org_id: &str,
        external_source: &Value,
    ) -> Result<Option<Value>, String> {
        let _ = (org_id, external_source);
        Ok(None)
    }

    async fn get_issue(&self, request: &Value) -> Result<Option<Value>, String>;
}

#[async_trait]
pub trait ReconcilePolicy: Send + Sync {
    fn matches(&self, card: &Card, target: &Value) -> Result<bool, String>;
    fn external_source(&self, card: &Card) -> Result<Option<Value>, String> {
        let _ = card;
        Ok(None)
    }
    fn issue_id(&self, card: &Card) -> Result<Option<Value>, String> {
        let _ = card;
        Ok(None)
    }
    fn is_terminal(&self, card: &Card) -> Result<bool, String>;
    fn handles_closed(&self) -> bool {
        false
    }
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
    async fn metadata(
        &self,
        card: &Card,
        issue: &Value,
        resolved: &Value,
    ) -> Result<Map<String, Value>, String>;
}

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileError {
    pub project_id: String,
    pub work_item_id: Option<String>,
    pub error: String,
}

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
                increment_count(&mut summary.failed, "failed")?;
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
        increment_count(&mut summary.projects, "projects")?;
        for card in items {
            increment_count(&mut summary.checked, "checked")?;
            if let Err(error) = self.reconcile_card(project, card, summary).await {
                increment_count(&mut summary.failed, "failed")?;
                summary.errors.push(ReconcileError {
                    project_id: project.id.clone(),
                    work_item_id: Some(card.id.clone()),
                    error,
                });
            }
        }
        Ok(())
    }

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
            increment_count(&mut summary.missing, "missing")?;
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

    fn missed_recently(&self, missing_text: Option<&str>) -> bool {
        let Some(missing_time) = missing_text.and_then(parse_iso_ms) else {
            return false;
        };
        missing_recheck_due(self.clock.now_ms(), missing_time)
    }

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
            increment_count(&mut summary.updated, "updated")?;
        }
        increment_count(&mut summary.closed, "closed")?;
        Ok(())
    }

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
        increment_count(&mut summary.updated, "updated")?;
        Ok(())
    }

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
        increment_count(&mut summary.missing, "missing")?;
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

fn increment_count(count: &mut usize, label: &str) -> Result<(), String> {
    *count = count
        .checked_add(1)
        .ok_or_else(|| format!("reconcile {label} count overflow"))?;
    Ok(())
}

fn missing_recheck_due(now_ms: i64, missing_ms: i64) -> bool {
    now_ms
        .checked_sub(missing_ms)
        .is_some_and(|elapsed| (0..MISSING_RECHECK_MS).contains(&elapsed))
}

fn card_metadata(card: &Card) -> Map<String, Value> {
    let mut merged = card.work_item_metadata.clone();
    merged.extend(card.metadata.clone());
    merged.remove(EXTERNAL_SOURCE_MISSING_KEY);
    merged
}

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

use scarlett_core::domain::js_text::js_truthy as is_truthy;

fn metadata_matches(current: &Map<String, Value>, desired: &Map<String, Value>) -> bool {
    desired
        .iter()
        .all(|(key, value)| same_value(current.get(key), value))
}

fn same_value(left: Option<&Value>, right: &Value) -> bool {
    match right {
        Value::Array(items) => match left {
            Some(Value::Array(lefts)) => array_values_match(lefts, items),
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

fn array_values_match(left: &[Value], right: &[Value]) -> bool {
    if left.len() != right.len() || string_multiset(left) != string_multiset(right) {
        return false;
    }
    left.iter()
        .filter(|value| !value.is_string())
        .zip(right.iter().filter(|value| !value.is_string()))
        .all(|(left, right)| same_value(Some(left), right))
}

fn string_multiset(values: &[Value]) -> Vec<&str> {
    let mut strings: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
    strings.sort_unstable();
    strings
}

#[cfg(test)]
mod tests {
    use super::{MISSING_RECHECK_MS, array_values_match, missing_recheck_due};
    use serde_json::json;

    #[test]
    fn array_comparison_preserves_nonstring_entries_and_unordered_strings() {
        assert!(array_values_match(
            &[json!("b"), json!(7), json!("a"), json!({"id": 1})],
            &[json!(7), json!("a"), json!({"id": 1}), json!("b")],
        ));
        assert!(!array_values_match(
            &[json!(7), json!({"id": 1})],
            &[json!({"id": 1}), json!(7)],
        ));
        assert!(!array_values_match(
            &[json!("tag")],
            &[json!("tag"), json!(7)]
        ));
        assert!(!array_values_match(&[json!(7)], &[json!(8)]));
        assert!(!array_values_match(
            &[json!(7), json!({"id": 1})],
            &[json!("other"), json!(7), json!({"id": 1})],
        ));
        assert!(!array_values_match(
            &[json!(7), json!({"id": 1})],
            &[json!({"id": 2}), json!(7)],
        ));
        assert!(!array_values_match(&[json!(7), json!(7)], &[json!(7)]));
        assert!(!array_values_match(
            &[json!(7), json!(8)],
            &[json!(8), json!(7)],
        ));
        assert!(!array_values_match(
            &[json!({"id": 1})],
            &[json!({"id": 2})]
        ));
    }

    #[test]
    fn reconcile_counts_report_overflow_without_wrapping() {
        let mut count = usize::MAX;
        assert!(super::increment_count(&mut count, "checked").is_err());
        assert_eq!(count, usize::MAX);
    }

    #[test]
    fn missing_timestamp_elapsed_range_is_bounded() {
        let elapsed = i64::MAX.checked_sub(i64::MIN);
        assert!(elapsed.is_none());
        assert!(!missing_recheck_due(i64::MAX, i64::MIN));
        assert!(!missing_recheck_due(i64::MIN, i64::MAX));
        assert!(!missing_recheck_due(MISSING_RECHECK_MS, 0));
        assert!(missing_recheck_due(MISSING_RECHECK_MS - 1, 0));
    }
}
