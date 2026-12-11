#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceBinding {
    pub source_id: String,
    pub factory_project_id: String,
    pub labels: Option<Vec<String>>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelSlice {
    pub include: Option<Vec<String>>,
    pub exclude: Vec<String>,
}

pub trait IntakeBindingRules {
    fn label_slice(&self, binding: &SourceBinding, siblings: &[SourceBinding]) -> LabelSlice;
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

pub struct SourceScope<'a, R: IntakeBindingRules> {
    pub source_ids: Vec<String>,
    pub scopes: Vec<ScopedSource>,
    rules: &'a R,
    owned: Vec<Owned>,
}

impl<R: IntakeBindingRules> SourceScope<'_, R> {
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
