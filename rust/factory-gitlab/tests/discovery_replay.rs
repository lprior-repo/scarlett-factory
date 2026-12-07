//! Replays GitLab discovery sweeps captured from the original JS
//! (`dist/integrations/gitlab/discovery.js`, with the `routes.js` intake reads). The fakes answer
//! from each case's plan, and the capture echoes every port call and every listed event, so the
//! port's calls, ingested events and sweep summaries must match exactly. The reconciler's
//! counters (`checked`, `updated`, `closed`, `missing`) are not part of this port and are dropped
//! from the captured summaries.

use std::cell::RefCell;
use std::rc::Rc;

use factory_gitlab::discovery::{
    Discovery, DiscoveryStore, GitLabReads, LinkedRepository, ListedIngest, Page, ProjectScope,
    Summary, attach_gitlab_discovery,
};
use factory_gitlab::routed_sources::{Binding, GitLabSelection, IntakeConfig};
use factory_integration_core::Failure;
use serde_json::{Value, json};

/// The source every capture case uses unless its plan names another.
const SRC: &str =
    "gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiZ2wuZXhhbXBsZSIsInByb2plY3RJZCI6IjQyIn0";

type Sweep = Discovery<Ports, Ports, Ports>;

/// A plan value of the form `throw:<message>` fails the port call that reads it.
fn fail_on(value: &Value) -> Result<(), Failure> {
    match value.as_str().and_then(|text| text.strip_prefix("throw:")) {
        Some(message) => Err(Failure(message.to_string())),
        None => Ok(()),
    }
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

/// One value of the plan that every port reads; cloning it shares the call and ingest logs.
#[derive(Clone)]
struct Ports {
    plan: Rc<Value>,
    calls: Rc<RefCell<Vec<Value>>>,
    ingested: Rc<RefCell<Vec<Value>>>,
}

impl Ports {
    fn record(&self, method: &str, args: Value) {
        self.calls
            .borrow_mut()
            .push(json!({ "method": method, "args": args }));
    }
}

impl IntakeConfig for Ports {
    fn ensure_ready(&self) -> Result<(), Failure> {
        self.record("ensureReady", Value::Null);
        Ok(())
    }

    fn get_config(&self, org_id: &str) -> Result<GitLabSelection, Failure> {
        self.record(
            "getConfig",
            json!({ "orgId": org_id, "integrationIds": ["gitlab"] }),
        );
        fail_on(&self.plan["configError"])?;
        let source_ids = match self.plan["selected"].as_array() {
            Some(list) => list
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect(),
            None => vec![SRC.to_string()],
        };
        Ok(GitLabSelection {
            enabled: self.plan["intakeEnabled"] != json!(false),
            source_ids,
        })
    }

    fn list_bindings(&self, org_id: &str) -> Result<Vec<Binding>, Failure> {
        self.record(
            "listBindings",
            json!({ "orgId": org_id, "integrationId": "gitlab" }),
        );
        let bindings = self.plan["bindings"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok(bindings
            .iter()
            .map(|binding| Binding {
                factory_project_id: text(binding, "factoryProjectId"),
                source_id: text(binding, "sourceId"),
            })
            .collect())
    }
}

impl DiscoveryStore for Ports {
    fn list_projects(&self) -> Result<Vec<ProjectScope>, Failure> {
        self.record("projects.listAll", Value::Null);
        fail_on(&self.plan["listAllError"])?;
        let projects = self.plan["projects"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok(projects
            .iter()
            .map(|project| ProjectScope {
                org_id: text(project, "orgId"),
                project_id: text(project, "id"),
            })
            .collect())
    }

    fn project_repository_ids(&self, scope: &ProjectScope) -> Result<Vec<String>, Failure> {
        self.record(
            "listByProject",
            json!({ "orgId": scope.org_id, "factoryProjectId": scope.project_id }),
        );
        fail_on(&self.plan["linksError"][scope.project_id.as_str()])?;
        let links = self.plan["links"][scope.project_id.as_str()]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok(links.iter().map(|link| text(link, "id")).collect())
    }
}

impl GitLabReads for Ports {
    fn linked_repository(
        &self,
        scope: &ProjectScope,
        project_repository_id: &str,
    ) -> Result<Option<LinkedRepository>, Failure> {
        self.record(
            "getLinkedRepository",
            json!({
                "orgId": scope.org_id,
                "factoryProjectId": scope.project_id,
                "projectRepositoryId": project_repository_id,
            }),
        );
        let linked = &self.plan["linked"][project_repository_id];
        fail_on(linked)?;
        if linked.is_null() {
            return Ok(None);
        }
        let repository = &linked["repository"];
        Ok(Some(LinkedRepository {
            host: text(linked, "host"),
            repository_id: text(repository, "id"),
            external_id: repository["externalId"].clone(),
            slug: text(repository, "slug"),
        }))
    }

    fn repository_target(&self, org_id: &str, repository_id: &str) -> Result<Value, Failure> {
        self.record(
            "getRepositoryTarget",
            json!({ "orgId": org_id, "repositoryId": repository_id }),
        );
        fail_on(&self.plan["targets"][repository_id])?;
        Ok(json!({
            "connection": { "type": "oauth", "accessToken": format!("tok-{repository_id}") },
            "sourceId": SRC,
        }))
    }

    fn list_pull_requests(&self, target: &Value, cursor: &str) -> Result<Page, Failure> {
        let mut args = target.clone();
        args["includeDrafts"] = json!(false);
        args["cursor"] = json!(cursor);
        self.record("listPullRequests", args);
        let token = target["connection"]["accessToken"]
            .as_str()
            .unwrap_or_default();
        let index = cursor.parse::<usize>().unwrap_or(1).saturating_sub(1);
        let page = &self.plan["prPages"][token][index];
        fail_on(page)?;
        Ok(Page {
            items: page["pullRequests"].as_array().cloned().unwrap_or_default(),
            next_cursor: page["nextCursor"].as_str().map(String::from),
        })
    }

    fn list_issues(&self, source_id: &str, cursor: Option<&str>) -> Result<Page, Failure> {
        self.record(
            "listIssues",
            json!({
                "connection": { "type": "oauth", "accessToken": "gitlab-sweep" },
                "sourceIds": [source_id],
                "cursor": cursor,
            }),
        );
        let index = cursor.map_or(0, |c| c.parse::<usize>().unwrap_or(1).saturating_sub(1));
        let page = &self.plan["issuePages"][source_id][index];
        fail_on(page)?;
        Ok(Page {
            items: page["issues"].as_array().cloned().unwrap_or_default(),
            next_cursor: page["nextCursor"].as_str().map(String::from),
        })
    }
}

impl ListedIngest for Ports {
    fn ingest(&self, event: &Value) -> Result<bool, Failure> {
        self.ingested.borrow_mut().push(event.clone());
        let mode = &self.plan["ingest"][text(event, "deliveryId").as_str()];
        if mode.as_str() == Some("unsettle") {
            return Ok(false);
        }
        fail_on(mode)?;
        Ok(true)
    }
}

/// JavaScript has one number type: whole values compare as integers, as `JSON.stringify` writes
/// them. `mastra_contracts` keeps `js_number` results as floats, so both sides are normalized.
fn js_json(value: &Value) -> Value {
    match value {
        Value::Number(number) => match number.as_f64() {
            Some(float) if float.fract() == 0.0 && float.abs() < 9_007_199_254_740_992.0 => {
                Value::from(float as i64)
            }
            _ => value.clone(),
        },
        Value::Array(items) => Value::Array(items.iter().map(js_json).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), js_json(v))).collect())
        }
        _ => value.clone(),
    }
}

fn summary_json(summary: &Summary) -> Value {
    let errors: Vec<Value> = summary
        .errors
        .iter()
        .map(|error| json!({ "projectId": error.project_id, "error": error.error }))
        .collect();
    json!({ "projects": summary.projects, "failed": summary.failed, "errors": errors })
}

fn sweep_once(sweep: &mut Sweep, ports: &Ports) -> Value {
    let summary = match sweep.sweep() {
        Ok(summary) => summary_json(&summary),
        Err(Failure(message)) => json!({ "rejected": message }),
    };
    json!({
        "summary": summary,
        "calls": std::mem::take(&mut *ports.calls.borrow_mut()),
        "ingested": std::mem::take(&mut *ports.ingested.borrow_mut()),
    })
}

fn replay(case: &Value) -> Value {
    let ports = Ports {
        plan: Rc::new(case["plan"].clone()),
        calls: Rc::new(RefCell::new(Vec::new())),
        ingested: Rc::new(RefCell::new(Vec::new())),
    };
    let ingest = (case["plan"]["noIngest"] != json!(true)).then(|| ports.clone());
    let Some(mut sweep) = attach_gitlab_discovery(ingest, ports.clone(), ports.clone()) else {
        return json!({ "attached": false, "runs": [] });
    };
    let run_count = case["plan"]["runs"].as_u64().unwrap_or(1);
    let runs: Vec<Value> = (0..run_count)
        .map(|_| sweep_once(&mut sweep, &ports))
        .collect();
    json!({ "attached": true, "runs": runs })
}

/// The captured summaries carry the reconciler's counters, which this port leaves to the
/// reconciler; they are dropped before comparing.
fn expected(case: &Value) -> Value {
    let mut runs = case["runs"].clone();
    if let Some(list) = runs.as_array_mut() {
        for run in list {
            if let Some(summary) = run["summary"].as_object_mut() {
                for key in ["checked", "updated", "closed", "missing"] {
                    summary.remove(key);
                }
            }
        }
    }
    json!({ "attached": case["attached"], "runs": runs })
}

#[test]
fn discovery_matches_captured_cases() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/discovery.json")).unwrap_or_default();
    let cases = fixture.as_array().cloned().unwrap_or_default();
    assert_eq!(cases.len(), 16);
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        assert_eq!(
            js_json(&replay(case)),
            js_json(&expected(case)),
            "case {name}"
        );
    }
}
