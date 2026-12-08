//! `scopeJiraSourcesToProject` plus the per-scope page reader of `attachJiraIssueReconciler`. Each
//! listed issue is shaped as `issueToIngress` with its `site` and `sourceId`.

use std::sync::Arc;

use async_trait::async_trait;
use factory_jira::binding_scope::{
    IntakeBindingRules, ScopedSource, scope_jira_sources_to_project,
};
use factory_reconcile::intake_discovery::{IssueListPage, IssuePage, IssueSources};
use factory_reconcile::kept_cards::Project;
use serde_json::{Value, json};

use crate::host::{ActiveIssues, Bindings};
use crate::ingress::ingress_value;

/// The Jira issue sources of one integration: bindings decide the scopes, `active` reads them.
pub struct JiraSources<B, A, R> {
    bindings: B,
    active: Arc<A>,
    rules: R,
}

impl<B, A, R> JiraSources<B, A, R> {
    pub fn new(bindings: B, active: Arc<A>, rules: R) -> Self {
        Self {
            bindings,
            active,
            rules,
        }
    }
}

/// One scope's page reader over `jira.listActiveIssues`.
struct ScopePage<A> {
    active: Arc<A>,
    scope: ScopedSource,
}

/// `issue.externalId ?? issue.id`, the reference the ingress is keyed by.
fn issue_ref(issue: &Value) -> Value {
    match issue.get("externalId") {
        None | Some(Value::Null) => issue.get("id").cloned().unwrap_or(Value::Null),
        Some(value) => value.clone(),
    }
}

fn shape_issue(issue: &Value) -> Value {
    let reference = issue_ref(issue);
    let reference = reference
        .as_str()
        .map_or_else(|| reference.to_string(), str::to_owned);
    let mut ingress = ingress_value(&reference, issue);
    if let Value::Object(fields) = &mut ingress {
        fields.insert(
            "site".to_owned(),
            issue.get("site").cloned().unwrap_or(Value::Null),
        );
        if let Some(source_id) = issue.get("sourceId") {
            fields.insert("sourceId".to_owned(), source_id.clone());
        }
    }
    ingress
}

#[async_trait]
impl<A: ActiveIssues> IssueListPage for ScopePage<A> {
    async fn page(&self, cursor: Option<&str>) -> Result<IssuePage, String> {
        let page = self.active.list_active(cursor, &self.scope).await?;
        Ok(IssuePage {
            issues: page.issues.iter().map(shape_issue).collect(),
            next_cursor: page.next_cursor,
        })
    }
}

#[async_trait]
impl<B, A, R> IssueSources for JiraSources<B, A, R>
where
    B: Bindings + 'static,
    A: ActiveIssues + 'static,
    R: IntakeBindingRules + Send + Sync + 'static,
{
    async fn open(
        &self,
        project: &Project,
        source_ids: &[String],
    ) -> Result<Vec<Box<dyn IssueListPage>>, String> {
        let bindings = self.bindings.list_bindings(&project.org_id, "jira").await?;
        let scope = scope_jira_sources_to_project(&self.rules, &bindings, &project.id, source_ids);
        Ok(scope
            .scopes
            .into_iter()
            .map(|scope| -> Box<dyn IssueListPage> {
                Box::new(ScopePage {
                    active: Arc::clone(&self.active),
                    scope,
                })
            })
            .collect())
    }
}

/// The `ingest` of intake discovery: a batch becomes the `JiraRules.ingest` input object.
pub fn batch_input(
    org_id: &str,
    user_id: &str,
    factory_project_id: &str,
    issues: &[Value],
) -> Value {
    json!({
        "orgId": org_id,
        "userId": user_id,
        "factoryProjectId": factory_project_id,
        "issues": issues,
    })
}
