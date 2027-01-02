use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::client::{RequestError, delete, encode, get, post};

pub const WORKFLOWS: &str = "/api/workflows";

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowInfo {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub steps: BTreeMap<String, Step>,
    #[serde(default)]
    pub all_steps: BTreeMap<String, Step>,
    pub step_graph: Option<Value>,
    pub input_schema: Option<Value>,
    pub output_schema: Option<Value>,
    pub origin: Option<String>,
    pub is_processor_workflow: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub description: Option<String>,
    pub is_workflow: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RunCounts {
    #[serde(default)]
    pub running: u64,
    #[serde(default)]
    pub suspended: u64,
}

pub type WorkflowCatalog = BTreeMap<String, WorkflowInfo>;
pub type RunCountCatalog = BTreeMap<String, RunCounts>;

pub async fn list_workflows() -> Result<WorkflowCatalog, RequestError> {
    get(&format!("{WORKFLOWS}?partial=true")).await
}

pub async fn get_workflow(id: &str) -> Result<WorkflowInfo, RequestError> {
    get(&format!("{WORKFLOWS}/{}", encode(id))).await
}

pub async fn run_counts() -> Result<RunCountCatalog, RequestError> {
    get(&format!("{WORKFLOWS}/run-counts")).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Running,
    Suspended,
    Steps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub direction: SortDirection,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowEntry {
    pub id: String,
    pub info: WorkflowInfo,
}

impl WorkflowEntry {
    pub fn name(&self) -> &str {
        self.info.name.as_deref().unwrap_or(&self.id)
    }

    pub fn steps(&self) -> usize {
        self.info.steps.len()
    }
}

pub fn entries(catalog: &WorkflowCatalog) -> Vec<WorkflowEntry> {
    catalog
        .iter()
        .map(|(id, info)| WorkflowEntry {
            id: id.clone(),
            info: info.clone(),
        })
        .collect()
}

pub fn filter_entries<'a>(entries: &'a [WorkflowEntry], search: &str) -> Vec<&'a WorkflowEntry> {
    let terms = search
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    entries
        .iter()
        .filter(|entry| {
            let name = entry.name().to_lowercase();
            let description = entry
                .info
                .description
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            terms
                .iter()
                .all(|term| name.contains(term) || description.contains(term))
        })
        .collect()
}

pub fn sort_entries(entries: &mut [&WorkflowEntry], sort: Option<Sort>, counts: &RunCountCatalog) {
    let Some(sort) = sort else {
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        return;
    };
    entries.sort_by(|a, b| {
        let ordering = match sort.key {
            SortKey::Name => a.name().cmp(b.name()),
            SortKey::Running => count(counts, &a.id)
                .running
                .cmp(&count(counts, &b.id).running),
            SortKey::Suspended => count(counts, &a.id)
                .suspended
                .cmp(&count(counts, &b.id).suspended),
            SortKey::Steps => a.steps().cmp(&b.steps()),
        };
        let ordering = ordering.then_with(|| a.id.cmp(&b.id));
        if sort.direction == SortDirection::Ascending {
            ordering
        } else {
            ordering.reverse()
        }
    });
}

fn count(counts: &RunCountCatalog, id: &str) -> RunCounts {
    counts.get(id).cloned().unwrap_or_default()
}

pub fn direct_nested_ids(workflow: &WorkflowInfo) -> Vec<String> {
    workflow
        .steps
        .keys()
        .filter(|id| {
            workflow
                .all_steps
                .get(*id)
                .and_then(|step| step.is_workflow)
                == Some(true)
        })
        .cloned()
        .collect()
}

pub fn registry_index(catalog: &WorkflowCatalog) -> BTreeMap<String, String> {
    let mut index = BTreeMap::new();
    for (key, workflow) in catalog {
        index.insert(key.clone(), key.clone());
        if let Some(name) = &workflow.name {
            index.insert(name.clone(), key.clone());
        }
    }
    index
}

#[derive(Clone, Debug, PartialEq)]
pub enum TreeRow {
    Workflow {
        entry: WorkflowEntry,
        path: String,
        depth: usize,
        nested: Vec<String>,
    },
    Unregistered {
        step_id: String,
        description: Option<String>,
        path: String,
        depth: usize,
    },
}

impl TreeRow {
    pub fn path(&self) -> &str {
        match self {
            Self::Workflow { path, .. } | Self::Unregistered { path, .. } => path,
        }
    }

    pub fn depth(&self) -> usize {
        match self {
            Self::Workflow { depth, .. } | Self::Unregistered { depth, .. } => *depth,
        }
    }
}

pub fn flatten_tree(
    roots: &[&WorkflowEntry],
    catalog: &WorkflowCatalog,
    expanded: &BTreeSet<String>,
) -> Vec<TreeRow> {
    let index = registry_index(catalog);
    let mut rows = Vec::new();
    for root in roots {
        visit(
            root,
            &root.id,
            0,
            &BTreeSet::from([root.id.clone()]),
            catalog,
            &index,
            expanded,
            &mut rows,
        );
    }
    rows
}

fn visit(
    entry: &WorkflowEntry,
    path: &str,
    depth: usize,
    ancestors: &BTreeSet<String>,
    catalog: &WorkflowCatalog,
    index: &BTreeMap<String, String>,
    expanded: &BTreeSet<String>,
    rows: &mut Vec<TreeRow>,
) {
    let nested = direct_nested_ids(&entry.info)
        .into_iter()
        .filter(|step| index.get(step).is_none_or(|key| !ancestors.contains(key)))
        .collect::<Vec<_>>();
    rows.push(TreeRow::Workflow {
        entry: entry.clone(),
        path: path.to_owned(),
        depth,
        nested: nested.clone(),
    });
    if !expanded.contains(path) {
        return;
    }
    let mut next_ancestors = ancestors.clone();
    next_ancestors.insert(entry.id.clone());
    for step in nested {
        let child_path = format!("{path}/{step}");
        match index.get(&step).and_then(|key| catalog.get(key)) {
            Some(info) => {
                let key = index.get(&step).expect("registry index contains the child");
                let child = WorkflowEntry {
                    id: key.clone(),
                    info: info.clone(),
                };
                visit(
                    &child,
                    &child_path,
                    depth + 1,
                    &next_ancestors,
                    catalog,
                    index,
                    expanded,
                    rows,
                );
            }
            None => rows.push(TreeRow::Unregistered {
                description: entry
                    .info
                    .all_steps
                    .get(&step)
                    .and_then(|step| step.description.clone()),
                step_id: step,
                path: child_path,
                depth: depth + 1,
            }),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub workflow_name: Option<String>,
    pub status: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub resource_id: Option<String>,
    pub snapshot: Option<Snapshot>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Snapshot {
    pub status: Option<String>,
}

impl RunSummary {
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref().or_else(|| {
            self.snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.status.as_deref())
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunPage {
    #[serde(default)]
    pub runs: Vec<RunSummary>,
    #[serde(default)]
    pub total: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunDetail {
    pub run_id: String,
    pub workflow_name: Option<String>,
    pub status: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub resource_id: Option<String>,
    pub payload: Option<Value>,
    pub result: Option<Value>,
    pub error: Option<Value>,
    pub steps: Option<Value>,
}

pub async fn list_runs(id: &str) -> Result<RunPage, RequestError> {
    get(&format!(
        "{WORKFLOWS}/{}/runs?limit=20&offset=0",
        encode(id)
    ))
    .await
}

pub async fn get_run(id: &str, run_id: &str) -> Result<RunDetail, RequestError> {
    get(&format!(
        "{WORKFLOWS}/{}/runs/{}",
        encode(id),
        encode(run_id)
    ))
    .await
}

#[derive(Clone, Debug, PartialEq)]
pub struct SuspendedStep {
    pub step_id: String,
    pub run_id: String,
    pub payload: Value,
}

impl RunDetail {
    pub fn suspended_steps(&self) -> Vec<SuspendedStep> {
        let Some(steps) = self.steps.as_ref().and_then(Value::as_object) else {
            return Vec::new();
        };
        steps
            .iter()
            .filter(|(_, step)| step.get("status").and_then(Value::as_str) == Some("suspended"))
            .map(|(step_id, step)| SuspendedStep {
                step_id: step_id.clone(),
                run_id: self.run_id.clone(),
                payload: step.get("suspendPayload").cloned().unwrap_or(Value::Null),
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SystemPackages {
    #[serde(default)]
    pub observability_enabled: bool,
    #[serde(default)]
    pub packages: Vec<SystemPackage>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct SystemPackage {
    pub name: Option<String>,
}

impl SystemPackages {
    pub fn observability(&self) -> bool {
        self.observability_enabled
            || self
                .packages
                .iter()
                .any(|package| package.name.as_deref() == Some("@mastra/observability"))
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct SchedulePage {
    #[serde(default)]
    pub schedules: Vec<Value>,
}

pub async fn system_packages() -> Result<SystemPackages, RequestError> {
    get("/api/system/packages").await
}

pub async fn schedules(workflow_id: &str) -> Result<SchedulePage, RequestError> {
    get(&format!(
        "/api/schedules?workflowId={}",
        encode(workflow_id)
    ))
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedRun {
    run_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateRun<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prev_run_id: Option<&'a str>,
}

pub async fn create_run(id: &str, resource_id: Option<&str>) -> Result<String, RequestError> {
    let created: CreatedRun = post(
        &format!("{WORKFLOWS}/{}/create-run", encode(id)),
        &CreateRun {
            resource_id,
            prev_run_id: None,
        },
    )
    .await?;
    Ok(created.run_id)
}

pub async fn start_run(id: &str, run_id: &str, input: Value) -> Result<(), RequestError> {
    let _: Value = post(
        &format!("{WORKFLOWS}/{}/start?runId={}", encode(id), encode(run_id)),
        &serde_json::json!({"inputData":input}),
    )
    .await?;
    Ok(())
}

pub async fn cancel_run(id: &str, run_id: &str) -> Result<(), RequestError> {
    let _: Value = post(
        &format!("{WORKFLOWS}/{}/runs/{}/cancel", encode(id), encode(run_id)),
        &serde_json::json!({}),
    )
    .await?;
    Ok(())
}

pub async fn delete_run(id: &str, run_id: &str) -> Result<(), RequestError> {
    delete(&format!(
        "{WORKFLOWS}/{}/runs/{}",
        encode(id),
        encode(run_id)
    ))
    .await
}

pub async fn resume_run(
    id: &str,
    previous_run_id: &str,
    step: &str,
    data: Value,
) -> Result<String, RequestError> {
    let created: CreatedRun = post(
        &format!("{WORKFLOWS}/{}/create-run", encode(id)),
        &CreateRun {
            resource_id: None,
            prev_run_id: Some(previous_run_id),
        },
    )
    .await?;
    let _: Value = post(
        &format!(
            "{WORKFLOWS}/{}/resume?runId={}",
            encode(id),
            encode(&created.run_id)
        ),
        &resume_body(step, data),
    )
    .await?;
    Ok(created.run_id)
}

fn resume_body(step: &str, input: Value) -> Value {
    // The server resolves `step` with step_index (factory-scarlett-api-workflow-resume.rs),
    // which accepts a string id or a single-element array; a dotted id split into several
    // segments is rejected as InvalidStep. Send the id exactly as the run reported it.
    serde_json::json!({"step":step,"resumeData":input})
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TracePage {
    #[serde(default)]
    pub spans: Vec<Trace>,
    pub pagination: Option<Pagination>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Trace {
    pub trace_id: String,
    pub span_id: Option<String>,
    pub name: Option<String>,
    pub entity_id: Option<String>,
    pub entity_type: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub status: Option<Value>,
    pub error: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Pagination {
    pub page: u64,
    pub per_page: u64,
    pub total: u64,
    pub has_more: bool,
}

pub fn traces_path(entity_id: &str, page: u64) -> String {
    format!(
        "/api/observability/traces?entityType=workflow_run&entityId={}&page={page}&perPage=20",
        encode(entity_id)
    )
}

pub async fn workflow_traces(
    workflow_id: &str,
    page: u64,
) -> Result<(String, TracePage), RequestError> {
    let workflow = get_workflow(workflow_id).await;
    let entity_id = workflow
        .as_ref()
        .ok()
        .and_then(|workflow| workflow.name.clone())
        .unwrap_or_else(|| workflow_id.to_owned());
    let traces = get(&traces_path(&entity_id, page)).await?;
    Ok((entity_id, traces))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn catalog() -> WorkflowCatalog {
        serde_json::from_value(json!({
            "parent":{"name":"Parent","description":"Builds things","origin":"dynamic","steps":{"child":{},"plain":{}},"allSteps":{"child":{"isWorkflow":true},"plain":{}}},
            "child-key":{"name":"child","description":"Nested","steps":{},"allSteps":{}},
            "other":{"name":"Other","description":"Unrelated","steps":{"one":{},"two":{}},"allSteps":{}}
        })).unwrap()
    }

    #[test]
    fn filters_sorts_and_counts_workflows() {
        let catalog = catalog();
        let all = entries(&catalog);
        let mut matching = filter_entries(&all, "build nested");
        assert!(matching.is_empty());
        matching = filter_entries(&all, "parent");
        assert_eq!(matching.len(), 1);
        let mut all = filter_entries(&all, "");
        let counts = BTreeMap::from([(
            "other".to_owned(),
            RunCounts {
                running: 2,
                suspended: 1,
            },
        )]);
        sort_entries(
            &mut all,
            Some(Sort {
                key: SortKey::Running,
                direction: SortDirection::Descending,
            }),
            &counts,
        );
        assert_eq!(all[0].id, "other");
    }

    #[test]
    fn expands_registered_and_unregistered_children_without_cycles() {
        let catalog = catalog();
        let all = entries(&catalog);
        let roots = filter_entries(&all, "parent");
        let rows = flatten_tree(&roots, &catalog, &BTreeSet::from(["parent".to_owned()]));
        assert_eq!(rows.len(), 2);
        assert!(
            matches!(&rows[1], TreeRow::Workflow { entry, depth, .. } if entry.id == "child-key" && *depth == 1)
        );
        let mut cyclic = catalog.clone();
        cyclic
            .get_mut("child-key")
            .unwrap()
            .steps
            .insert("parent".to_owned(), Step::default());
        cyclic.get_mut("child-key").unwrap().all_steps.insert(
            "parent".to_owned(),
            Step {
                description: None,
                is_workflow: Some(true),
            },
        );
        let rows = flatten_tree(
            &roots,
            &cyclic,
            &BTreeSet::from(["parent".to_owned(), "parent/child-key".to_owned()]),
        );
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn direct_self_nesting_emits_only_the_root() {
        let cyclic: WorkflowCatalog = serde_json::from_value(json!({
            "parent": {"name": "Parent", "steps": {"Parent": {}}, "allSteps": {"Parent": {"isWorkflow": true}}}
        })).unwrap();
        let all = entries(&cyclic);
        let roots = filter_entries(&all, "parent");
        let rows = flatten_tree(&roots, &cyclic, &BTreeSet::from(["parent".to_owned()]));
        assert_eq!(rows.len(), 1);
        assert!(matches!(&rows[0], TreeRow::Workflow { entry, .. } if entry.id == "parent"));
    }

    #[test]
    fn suspended_steps_resolve_step_run_and_payload() {
        let detail: RunDetail = serde_json::from_value(json!({
            "runId": "run-1",
            "steps": {
                "waiting.step": {"status": "suspended", "suspendPayload": {"answer": 42}},
                "done.step": {"status": "success"}
            }
        }))
        .unwrap();
        assert_eq!(
            detail.suspended_steps(),
            vec![SuspendedStep {
                step_id: "waiting.step".to_owned(),
                run_id: "run-1".to_owned(),
                payload: json!({"answer": 42}),
            }]
        );
        let finished: RunDetail =
            serde_json::from_value(json!({"runId": "run-2", "status": "success"})).unwrap();
        assert!(finished.suspended_steps().is_empty());
    }

    #[test]
    fn resume_step_keeps_the_server_step_id_string() {
        assert_eq!(
            resume_body("nested.transform", json!({"answer":42})),
            json!({"step":"nested.transform","resumeData":{"answer":42}})
        );
        assert_eq!(
            resume_body("review", Value::Null),
            json!({"step":"review","resumeData":null})
        );
    }

    #[test]
    fn observability_capability_comes_from_packages() {
        let empty: SystemPackages = serde_json::from_value(json!({})).unwrap();
        assert!(!empty.observability());
        let enabled: SystemPackages =
            serde_json::from_value(json!({"observabilityEnabled": true})).unwrap();
        assert!(enabled.observability());
        let listed: SystemPackages =
            serde_json::from_value(json!({"packages": [{"name": "@mastra/observability"}]}))
                .unwrap();
        assert!(listed.observability());
        let other: SystemPackages =
            serde_json::from_value(json!({"packages": [{"name": "other"}]})).unwrap();
        assert!(!other.observability());
    }

    #[test]
    fn unregistered_nested_workflow_is_a_leaf() {
        let mut catalog = catalog();
        catalog.remove("child-key");
        let all = entries(&catalog);
        let roots = filter_entries(&all, "parent");
        let rows = flatten_tree(&roots, &catalog, &BTreeSet::from(["parent".to_owned()]));
        assert!(
            matches!(&rows[1], TreeRow::Unregistered { step_id, depth, .. } if step_id == "child" && *depth == 1)
        );
    }

    #[test]
    fn trace_scope_uses_workflow_run_and_encoded_name() {
        assert_eq!(
            traces_path("a/b c", 2),
            "/api/observability/traces?entityType=workflow_run&entityId=a%2Fb%20c&page=2&perPage=20"
        );
    }

    #[test]
    fn decodes_summary_and_detail_statuses() {
        let page: RunPage = serde_json::from_value(
            json!({"runs":[{"runId":"r","snapshot":{"status":"suspended"}}],"total":1}),
        )
        .unwrap();
        assert_eq!(page.runs[0].status(), Some("suspended"));
        let detail: RunDetail =
            serde_json::from_value(json!({"runId":"r","status":"success","result":{"ok":true}}))
                .unwrap();
        assert_eq!(detail.status.as_deref(), Some("success"));
    }
}
