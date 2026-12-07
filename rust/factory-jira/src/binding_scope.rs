//! Port of `integrations/jira/binding-scope.js`: narrow the selected Jira
//! projects to the ones bound to this Factory project, with the label slice
//! each binding takes.
//!
//! The label rules live in the intake storage domain (`bindingLabelSlice` and
//! `bindingTakesIssue` in `storage/domains/intake/base.js`), which has no Rust
//! port yet. They are reached through [`IntakeBindingRules`]; see MAP.md.

/// One intake binding of a Jira source to a Factory project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceBinding {
    pub source_id: String,
    pub factory_project_id: String,
    /// `None` is the all-issues binding; `Some` is a label binding.
    pub labels: Option<Vec<String>>,
    /// Epoch milliseconds (`createdAt` in the JS row).
    pub created_at_ms: i64,
}

/// The label slice a binding takes from a shared source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelSlice {
    pub include: Option<Vec<String>>,
    pub exclude: Vec<String>,
}

/// Intake-domain rules this module depends on (open dependency).
pub trait IntakeBindingRules {
    /// `bindingLabelSlice(binding, siblings)`.
    fn label_slice(&self, binding: &SourceBinding, siblings: &[SourceBinding]) -> LabelSlice;
    /// `bindingTakesIssue(binding, siblings, labels)`.
    fn takes_issue(
        &self,
        binding: &SourceBinding,
        siblings: &[SourceBinding],
        labels: &[String],
    ) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedSource {
    pub project_id: String,
    pub slice: LabelSlice,
}

struct Owned {
    source_id: String,
    binding: SourceBinding,
    siblings: Vec<SourceBinding>,
}

/// Result of `scopeJiraSourcesToProject`: the sources this Factory owns and
/// the per-source `takes` predicate.
pub struct SourceScope<'a, R: IntakeBindingRules> {
    pub source_ids: Vec<String>,
    pub scopes: Vec<ScopedSource>,
    rules: &'a R,
    owned: Vec<Owned>,
}

impl<R: IntakeBindingRules> SourceScope<'_, R> {
    /// `takes(sourceId, labels)`: false for sources this Factory does not own.
    pub fn takes(&self, source_id: &str, labels: &[String]) -> bool {
        self.owned
            .iter()
            .find(|entry| entry.source_id == source_id)
            .is_some_and(|entry| {
                self.rules
                    .takes_issue(&entry.binding, &entry.siblings, labels)
            })
    }
}

/// Groups bindings by source in first-appearance order, then keeps the sources
/// that have a binding to `factory_project_id` and are selected.
pub fn scope_jira_sources_to_project<'a, R: IntakeBindingRules>(
    rules: &'a R,
    bindings: &[SourceBinding],
    factory_project_id: &str,
    selected_ids: &[String],
) -> SourceScope<'a, R> {
    let mut groups: Vec<(&str, Vec<SourceBinding>)> = Vec::new();
    for binding in bindings {
        match groups
            .iter_mut()
            .find(|(source_id, _)| *source_id == binding.source_id)
        {
            Some((_, siblings)) => siblings.push(binding.clone()),
            None => groups.push((binding.source_id.as_str(), vec![binding.clone()])),
        }
    }
    let mut source_ids = Vec::new();
    let mut scopes = Vec::new();
    let mut owned = Vec::new();
    for (source_id, siblings) in groups {
        let Some(binding) = siblings
            .iter()
            .find(|candidate| candidate.factory_project_id == factory_project_id)
        else {
            continue;
        };
        if !selected_ids.iter().any(|selected| selected == source_id) {
            continue;
        }
        let binding = binding.clone();
        source_ids.push(source_id.to_owned());
        scopes.push(ScopedSource {
            project_id: source_id.to_owned(),
            slice: rules.label_slice(&binding, &siblings),
        });
        owned.push(Owned {
            source_id: source_id.to_owned(),
            binding,
            siblings,
        });
    }
    SourceScope {
        source_ids,
        scopes,
        rules,
        owned,
    }
}
