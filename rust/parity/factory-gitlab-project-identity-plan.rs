//! Pure plan for migrating legacy GitLab source identities to canonical host-scoped ids.
//!
//! The integration supplies decoded references; this module owns no codec or storage effects.

use std::collections::{HashMap, HashSet};

use mastra_contracts::js_json::write_js_value;
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DecodedSourceReference {
    pub(super) has_host: bool,
    pub(super) project_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Subscription<'a> {
    pub(super) source_id: &'a str,
    pub(super) factory_project_id: &'a str,
    pub(super) labels: Option<&'a Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SourceMigration<'a> {
    pub(super) from: &'a str,
    pub(super) to: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SubscriptionWrite<'a> {
    pub(super) source_id: &'a str,
    pub(super) action: SubscriptionAction<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SubscriptionAction<'a> {
    RenameTo(&'a str),
    Delete,
}

/// The storage-facing receipt remains distinct from the writes the transaction must apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MigrationReceipt<'a> {
    pub(super) migrations: Vec<SourceMigration<'a>>,
    pub(super) conflicts: Vec<SourceMigration<'a>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ReconciliationPlan<'a> {
    pub(super) receipt: MigrationReceipt<'a>,
    pub(super) subscription_writes: Vec<SubscriptionWrite<'a>>,
    /// Complete replacement config, only when `migrateSourceIds` would update the config row.
    pub(super) config_rewrite: Option<Value>,
}

/// Build migrations in first-seen order: selected ids, then subscription ids.
///
/// `decoded` is populated once for canonical, selected, and bound IDs by the storage adapter.
pub(super) fn plan_gitlab_identity_reconciliation<'a>(
    canonical_source_ids: &[&'a str],
    selected_source_ids: &[&'a str],
    subscriptions: &[Subscription<'a>],
    config: Option<&Value>,
    integration_id: &str,
    decoded: &'a HashMap<&'a str, DecodedSourceReference>,
) -> ReconciliationPlan<'a> {
    let canonical_by_project = canonical_projects(canonical_source_ids, decoded);
    let legacy_ids = selected_source_ids
        .iter()
        .copied()
        .chain(subscriptions.iter().map(|binding| binding.source_id));
    let migrations = legacy_ids
        .fold(
            (HashSet::new(), Vec::new()),
            |(mut seen, mut result), source_id| {
                if seen.insert(source_id)
                    && let Some(reference) = decoded.get(source_id)
                    && !reference.has_host
                    && let Some(candidates) =
                        canonical_by_project.get(reference.project_id.as_str())
                    && let [target] = candidates.as_slice()
                {
                    result.push(SourceMigration {
                        from: source_id,
                        to: target,
                    });
                }
                (seen, result)
            },
        )
        .1;

    finish_plan(
        migrations,
        subscriptions,
        selected_source_ids,
        config,
        integration_id,
    )
}

fn canonical_projects<'a>(
    ids: &[&'a str],
    decoded: &'a HashMap<&'a str, DecodedSourceReference>,
) -> HashMap<&'a str, Vec<&'a str>> {
    ids.iter()
        .copied()
        .fold(HashMap::new(), |mut by_project, id| {
            if let Some(reference) = decoded.get(id)
                && reference.has_host
            {
                by_project
                    .entry(reference.project_id.as_str())
                    .or_default()
                    .push(id);
            }
            by_project
        })
}

fn finish_plan<'a>(
    migrations: Vec<SourceMigration<'a>>,
    subscriptions: &[Subscription<'a>],
    selected_source_ids: &[&'a str],
    config: Option<&Value>,
    integration_id: &str,
) -> ReconciliationPlan<'a> {
    if migrations.is_empty() {
        return ReconciliationPlan {
            receipt: MigrationReceipt {
                migrations,
                conflicts: Vec::new(),
            },
            subscription_writes: Vec::new(),
            config_rewrite: None,
        };
    }
    let conflicts = migration_conflicts(&migrations, subscriptions);
    if !conflicts.is_empty() {
        return ReconciliationPlan {
            receipt: MigrationReceipt {
                migrations: Vec::new(),
                conflicts,
            },
            subscription_writes: Vec::new(),
            config_rewrite: None,
        };
    }
    let subscription_writes = subscription_writes(&migrations, subscriptions);
    let config_rewrite = rewritten_config(config, integration_id, selected_source_ids, &migrations);
    ReconciliationPlan {
        receipt: MigrationReceipt {
            migrations,
            conflicts: Vec::new(),
        },
        subscription_writes,
        config_rewrite,
    }
}

fn migration_conflicts<'a>(
    migrations: &[SourceMigration<'a>],
    subscriptions: &[Subscription<'a>],
) -> Vec<SourceMigration<'a>> {
    migrations
        .iter()
        .copied()
        .fold(
            (HashSet::new(), Vec::new()),
            |(mut checked, mut conflicts), migration| {
                if checked.insert(migration.to) {
                    let group: Vec<_> = migrations
                        .iter()
                        .filter(|candidate| candidate.to == migration.to)
                        .collect();
                    let has_destination = subscriptions
                        .iter()
                        .any(|row| row.source_id == migration.to);
                    let signatures = group
                        .iter()
                        .filter_map(|candidate| {
                            subscription_signature(subscriptions, candidate.from)
                        })
                        .chain(
                            has_destination
                                .then(|| subscription_signature(subscriptions, migration.to))
                                .flatten(),
                        )
                        .collect::<Vec<_>>();
                    if matches!(
                        signatures.first(),
                        Some(first) if signatures.iter().any(|signature| signature != first)
                    ) {
                        conflicts.extend(group.into_iter().copied());
                    }
                }
                (checked, conflicts)
            },
        )
        .1
}

fn subscription_signature(source_rows: &[Subscription<'_>], source_id: &str) -> Option<String> {
    let mut destinations = source_rows
        .iter()
        .filter(|row| row.source_id == source_id)
        .map(destination_signature)
        .collect::<Vec<_>>();
    if destinations.is_empty() {
        return None;
    }
    destinations.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    Some(destinations.join("\n"))
}

fn destination_signature(row: &Subscription<'_>) -> String {
    let mut result = String::new();
    result.push_str(row.factory_project_id);
    result.push('\0');
    match row.labels {
        Some(labels) => write_js_value(labels, &mut result),
        None => result.push_str("null"),
    }
    result
}

fn subscription_writes<'a>(
    migrations: &[SourceMigration<'a>],
    subscriptions: &[Subscription<'a>],
) -> Vec<SubscriptionWrite<'a>> {
    migrations
        .iter()
        .fold(
            (HashSet::new(), Vec::new()),
            |(mut handled_targets, mut writes), migration| {
                if handled_targets.insert(migration.to) {
                    let has_target = subscriptions
                        .iter()
                        .any(|row| row.source_id == migration.to);
                    let legacy = migrations
                        .iter()
                        .filter(|candidate| candidate.to == migration.to)
                        .filter(|candidate| {
                            subscriptions
                                .iter()
                                .any(|row| row.source_id == candidate.from)
                        })
                        .collect::<Vec<_>>();
                    if !has_target {
                        if let Some((first, duplicates)) = legacy.split_first() {
                            writes.push(SubscriptionWrite {
                                source_id: first.from,
                                action: SubscriptionAction::RenameTo(migration.to),
                            });
                            writes.extend(duplicates.iter().map(|entry| SubscriptionWrite {
                                source_id: entry.from,
                                action: SubscriptionAction::Delete,
                            }));
                        }
                    } else {
                        writes.extend(legacy.iter().map(|entry| SubscriptionWrite {
                            source_id: entry.from,
                            action: SubscriptionAction::Delete,
                        }));
                    }
                }
                (handled_targets, writes)
            },
        )
        .1
}

fn rewritten_config<'a>(
    config: Option<&Value>,
    integration_id: &str,
    selected_source_ids: &[&'a str],
    migrations: &[SourceMigration<'a>],
) -> Option<Value> {
    let root = config?.as_object()?;
    let selected = selected_source_ids;
    let replacements = migrations
        .iter()
        .map(|migration| (migration.from, migration.to))
        .collect::<HashMap<_, _>>();
    let next = selected
        .iter()
        .map(|source_id| match replacements.get(source_id) {
            Some(replacement) => *replacement,
            None => *source_id,
        })
        .fold(
            (HashSet::new(), Vec::new()),
            |(mut seen, mut ordered), source_id| {
                if seen.insert(source_id) {
                    ordered.push(source_id);
                }
                (seen, ordered)
            },
        )
        .1;
    if next.len() == selected.len()
        && next
            .iter()
            .zip(selected)
            .all(|(next_id, old_id)| next_id == old_id)
    {
        return None;
    }
    let mut next_config = root.clone();
    let mut integration = match next_config.get(integration_id).and_then(Value::as_object) {
        Some(existing) => existing.clone(),
        None => Map::from_iter([("enabled".to_owned(), Value::Bool(false))]),
    };
    integration.insert(
        "sourceIds".to_owned(),
        if next.is_empty() {
            Value::Null
        } else {
            Value::Array(
                next.iter()
                    .map(|source_id| Value::String((*source_id).to_owned()))
                    .collect(),
            )
        },
    );
    next_config.insert(integration_id.to_owned(), Value::Object(integration));
    Some(Value::Object(next_config))
}

#[cfg(test)]
mod tests {
    use super::{
        DecodedSourceReference, Subscription, SubscriptionAction,
        plan_gitlab_identity_reconciliation,
    };
    use serde_json::json;
    use std::collections::HashMap;

    fn decoded<'a>(ids: &[&'a str]) -> HashMap<&'a str, DecodedSourceReference> {
        ids.iter()
            .filter_map(|&id| {
                let (kind, project_id) = id.split_once(':')?;
                Some((
                    id,
                    DecodedSourceReference {
                        has_host: kind == "canonical",
                        project_id: project_id.to_owned(),
                    },
                ))
            })
            .collect()
    }

    #[test]
    fn migrates_first_seen_ids_and_preserves_unrelated_config() {
        let config = json!({"gitlab":{"enabled":true,"sourceIds":["legacy:7","keep","legacy:7"]},"other":{"x":1}});
        let cache = decoded(&["canonical:7", "legacy:7", "keep"]);
        let plan = plan_gitlab_identity_reconciliation(
            &["canonical:7"],
            &["legacy:7", "keep", "legacy:7"],
            &[],
            Some(&config),
            "gitlab",
            &cache,
        );
        assert_eq!(plan.receipt.migrations.len(), 1);
        assert_eq!(plan.receipt.migrations[0].from, "legacy:7");
        assert_eq!(
            plan.config_rewrite,
            Some(
                json!({"gitlab":{"enabled":true,"sourceIds":["canonical:7","keep"]},"other":{"x":1}})
            )
        );
    }

    #[test]
    fn rename_and_duplicate_legacy_rows_are_explicit_writes() {
        let config = json!({});
        let subscriptions = [
            Subscription {
                source_id: "legacy:7",
                factory_project_id: "factory-a",
                labels: None,
            },
            Subscription {
                source_id: "old:7",
                factory_project_id: "factory-a",
                labels: None,
            },
        ];
        let cache = decoded(&["canonical:7", "legacy:7", "old:7"]);
        let plan = plan_gitlab_identity_reconciliation(
            &["canonical:7"],
            &["legacy:7", "old:7"],
            &subscriptions,
            Some(&config),
            "gitlab",
            &cache,
        );
        assert_eq!(plan.subscription_writes.len(), 2);
        assert_eq!(
            plan.subscription_writes[0].action,
            SubscriptionAction::RenameTo("canonical:7")
        );
        assert_eq!(
            plan.subscription_writes[1].action,
            SubscriptionAction::Delete
        );
    }

    #[test]
    fn conflicting_destination_labels_return_conflicts_without_any_writes() {
        let config = json!({"gitlab":{"enabled":true,"sourceIds":["legacy:7"]}});
        let subscriptions = [
            Subscription {
                source_id: "canonical:7",
                factory_project_id: "factory-a",
                labels: Some(&json!("new")),
            },
            Subscription {
                source_id: "legacy:7",
                factory_project_id: "factory-a",
                labels: Some(&json!("old")),
            },
        ];
        let cache = decoded(&["canonical:7", "legacy:7"]);
        let plan = plan_gitlab_identity_reconciliation(
            &["canonical:7"],
            &["legacy:7"],
            &subscriptions,
            Some(&config),
            "gitlab",
            &cache,
        );
        assert!(plan.receipt.migrations.is_empty());
        assert_eq!(plan.receipt.conflicts.len(), 1);
        assert!(plan.subscription_writes.is_empty());
        assert!(plan.config_rewrite.is_none());
    }
    #[test]
    fn existing_canonical_subscription_deletes_legacy_rows() {
        let config = json!({});
        let subscriptions = [
            Subscription {
                source_id: "canonical:7",
                factory_project_id: "factory-a",
                labels: None,
            },
            Subscription {
                source_id: "legacy:7",
                factory_project_id: "factory-a",
                labels: None,
            },
        ];
        let cache = decoded(&["canonical:7", "legacy:7"]);
        let plan = plan_gitlab_identity_reconciliation(
            &["canonical:7"],
            &["legacy:7"],
            &subscriptions,
            Some(&config),
            "gitlab",
            &cache,
        );
        assert_eq!(plan.subscription_writes.len(), 1);
        assert_eq!(
            plan.subscription_writes[0].action,
            SubscriptionAction::Delete
        );
    }

    #[test]
    fn no_migrations_means_no_storage_writes_even_with_duplicate_selection() {
        let config = json!({"gitlab":{"sourceIds":["keep","keep"]}});
        let cache = decoded(&["keep"]);
        let plan = plan_gitlab_identity_reconciliation(
            &[],
            &["keep", "keep"],
            &[],
            Some(&config),
            "gitlab",
            &cache,
        );
        assert!(plan.receipt.migrations.is_empty());
        assert!(plan.receipt.conflicts.is_empty());
        assert!(plan.subscription_writes.is_empty());
        assert!(plan.config_rewrite.is_none());
    }
    #[test]
    fn subscription_signature_sorting_uses_javascript_utf16_order() {
        let config = json!({});
        let subscriptions = [
            Subscription {
                source_id: "legacy:7",
                factory_project_id: "\u{e000}",
                labels: None,
            },
            Subscription {
                source_id: "legacy:7",
                factory_project_id: "\u{10000}",
                labels: None,
            },
            Subscription {
                source_id: "old:7",
                factory_project_id: "\u{10000}",
                labels: None,
            },
            Subscription {
                source_id: "old:7",
                factory_project_id: "\u{e000}",
                labels: None,
            },
        ];
        let cache = decoded(&["canonical:7", "legacy:7", "old:7"]);
        let plan = plan_gitlab_identity_reconciliation(
            &["canonical:7"],
            &["legacy:7", "old:7"],
            &subscriptions,
            Some(&config),
            "gitlab",
            &cache,
        );
        assert!(plan.receipt.conflicts.is_empty());
        assert_eq!(plan.subscription_writes.len(), 2);
    }

    #[test]
    fn ambiguous_canonical_identity_does_not_migrate() {
        let cache = decoded(&["canonical:7", "legacy:7"]);
        let plan = plan_gitlab_identity_reconciliation(
            &["canonical:7", "canonical:7"],
            &["legacy:7"],
            &[],
            Some(&json!({"gitlab":{"sourceIds":["legacy:7"]}})),
            "gitlab",
            &cache,
        );
        assert!(plan.receipt.migrations.is_empty());
        assert!(plan.config_rewrite.is_none());
    }
}
