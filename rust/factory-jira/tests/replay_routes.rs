//! Replays `fixtures/routes.json` (captured from the original Jira route
//! handlers) against the ported direct and platform route sets, using fakes
//! that log every collaborator call in the order the original made it.

mod common;

use std::cell::RefCell;

use common::{Oracle, epoch_ms, items, opt_strings, strings, text};
use factory_jira::binding_scope::{
    IntakeBindingRules, LabelSlice, SourceBinding, scope_jira_sources_to_project,
};
use factory_jira::intake::Dispatch;
use factory_jira::routes::direct::{DirectJira, DirectRoutes};
use factory_jira::routes::platform::{PlatformJira, PlatformRoutes};
use factory_jira::routes::{
    IntakeDispatch, IntakeSelection, IntakeService, IssueQuery, IssueRecord, ReadError, RouteAuth,
    RouteResult, SourceRecord, Tenant, WorkItemLookup,
};
use serde_json::Value;

#[derive(Default)]
struct Log(RefCell<Vec<String>>);

impl Log {
    fn note(&self, call: impl Into<String>) {
        self.0.borrow_mut().push(call.into());
    }
}

fn read_error(value: &Value) -> ReadError {
    match value["kind"].as_str() {
        Some("auth") => ReadError::Auth,
        _ => ReadError::Other(text(&value["message"])),
    }
}

/// `Err` when the spec sets `<error_key>`, else `Ok(value_key)` when present.
fn fallible<T>(spec: &Value, error_key: &str, ok: impl FnOnce() -> T) -> Result<T, ReadError> {
    if spec[error_key].is_null() {
        Ok(ok())
    } else {
        Err(read_error(&spec[error_key]))
    }
}

struct Auth<'a> {
    log: &'a Log,
    enabled: bool,
    throws: bool,
    tenant: Option<Tenant>,
}

impl RouteAuth for Auth<'_> {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn ensure_user(&self) -> Result<(), String> {
        self.log.note("auth.ensureUser");
        if self.throws {
            Err("session store down".to_owned())
        } else {
            Ok(())
        }
    }

    fn tenant(&self) -> Option<Tenant> {
        self.log.note("auth.tenant");
        self.tenant.clone()
    }
}

struct Intake<'a> {
    log: &'a Log,
    ready_throws: bool,
    selection: IntakeSelection,
    bindings: Vec<SourceBinding>,
}

impl IntakeBindingRules for Intake<'_> {
    fn label_slice(&self, binding: &SourceBinding, siblings: &[SourceBinding]) -> LabelSlice {
        Oracle.label_slice(binding, siblings)
    }

    fn takes_issue(
        &self,
        binding: &SourceBinding,
        siblings: &[SourceBinding],
        labels: &[String],
    ) -> bool {
        Oracle.takes_issue(binding, siblings, labels)
    }
}

impl IntakeService for Intake<'_> {
    fn ensure_ready(&self) -> Result<(), String> {
        self.log.note("intake.ensureReady");
        if self.ready_throws {
            Err("intake storage offline".to_owned())
        } else {
            Ok(())
        }
    }

    fn get_config(&self, _org_id: &str) -> Result<IntakeSelection, String> {
        self.log.note("intake.getConfig");
        Ok(self.selection.clone())
    }

    fn list_bindings(&self, _org_id: &str) -> Result<Vec<SourceBinding>, String> {
        self.log.note("intake.listBindings");
        Ok(self.bindings.clone())
    }
}

struct Work<'a> {
    log: &'a Log,
    matched: Option<String>,
    error: Option<ReadError>,
}

impl WorkItemLookup for Work<'_> {
    fn has_project_source(
        &self,
        _org_id: &str,
        _factory_project_id: &str,
        external_id: &str,
    ) -> Result<bool, ReadError> {
        self.log
            .note(format!("workItems.getByProjectSource:{external_id}"));
        match &self.error {
            Some(err) => Err(err.clone()),
            None => Ok(self.matched.as_deref() == Some(external_id)),
        }
    }
}

struct Dispatcher<'a> {
    log: &'a Log,
    result: Result<Option<Dispatch>, String>,
}

impl IntakeDispatch for Dispatcher<'_> {
    fn resolve(&self, _org_id: &str, _external_id: &str) -> Result<Option<Dispatch>, String> {
        self.log.note("jira.resolveIntakeDispatch");
        self.result.clone()
    }
}

struct DirectJiraFake<'a> {
    log: &'a Log,
    base_url: String,
    sources: Result<Vec<SourceRecord>, ReadError>,
    issue: Result<Option<IssueRecord>, ReadError>,
}

impl DirectJira for DirectJiraFake<'_> {
    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn list_sources(&self, _org_id: &str) -> Result<Vec<SourceRecord>, ReadError> {
        self.log.note("jira.listSources");
        self.sources.clone()
    }

    fn get_issue(
        &self,
        _connection: &Value,
        _issue_id: &str,
    ) -> Result<Option<IssueRecord>, ReadError> {
        self.log.note("jira.getIssue");
        self.issue.clone()
    }
}

struct PlatformJiraFake<'a> {
    log: &'a Log,
    sources: Result<Vec<SourceRecord>, ReadError>,
    connections: Result<Vec<Value>, ReadError>,
    issue: Result<Option<IssueRecord>, ReadError>,
    dispatch: Option<Dispatcher<'a>>,
}

impl PlatformJira for PlatformJiraFake<'_> {
    fn list_sources(&self, _org_id: &str) -> Result<Vec<SourceRecord>, ReadError> {
        self.log.note("jira.listSources");
        self.sources.clone()
    }

    fn list_connections(&self) -> Result<Vec<Value>, ReadError> {
        self.log.note("jira.listConnections");
        self.connections.clone()
    }

    fn get_issue(&self, _dispatch: &Dispatch) -> Result<Option<IssueRecord>, ReadError> {
        self.log.note("jira.getIssue");
        self.issue.clone()
    }

    fn dispatch(&self) -> Option<&dyn IntakeDispatch> {
        self.dispatch.as_ref().map(|d| d as &dyn IntakeDispatch)
    }
}

fn binding(b: &Value) -> SourceBinding {
    SourceBinding {
        source_id: text(&b["sourceId"]),
        factory_project_id: text(&b["factoryProjectId"]),
        labels: opt_strings(&b["labels"]),
        created_at_ms: epoch_ms(&text(&b["createdAt"])),
    }
}

fn source(s: &Value) -> SourceRecord {
    SourceRecord {
        id: text(&s["id"]),
        name: text(&s["name"]),
        metadata: s["metadata"].clone(),
    }
}

fn issue(i: &Value) -> IssueRecord {
    IssueRecord {
        id: text(&i["id"]),
        identifier: text(&i["identifier"]),
        title: i["title"].clone(),
        url: i["url"].clone(),
        description: i["description"].clone(),
        source_id: i["sourceId"].as_str().map(str::to_owned),
        labels: strings(&i["labels"]),
    }
}

fn dispatch(d: &Value) -> Dispatch {
    Dispatch {
        connection: d["connection"].clone(),
        source_id: d["sourceId"].as_str().map(str::to_owned),
        issue_id: text(&d["issueId"]),
    }
}

/// The spec's `issue` fixture, or the `issueError`/null outcome of `get_issue`.
fn issue_outcome(jira: &Value) -> Result<Option<IssueRecord>, ReadError> {
    fallible(jira, "issueError", || {
        jira["issue"].is_object().then(|| issue(&jira["issue"]))
    })
}

fn sources_outcome(jira: &Value) -> Result<Vec<SourceRecord>, ReadError> {
    fallible(jira, "sourcesError", || {
        items(&jira["sources"]).iter().map(source).collect()
    })
}

fn dispatch_outcome(jira: &Value) -> Result<Option<Dispatch>, String> {
    if jira["dispatchThrows"].as_bool() == Some(true) {
        Err("dispatch store offline".to_owned())
    } else if jira["dispatch"].is_object() {
        Ok(Some(dispatch(&jira["dispatch"])))
    } else {
        Ok(None)
    }
}

struct Built<'a> {
    auth: Auth<'a>,
    intake: Option<Intake<'a>>,
    work: Option<Work<'a>>,
}

fn build_common<'a>(log: &'a Log, spec: &Value) -> Built<'a> {
    let auth_spec = &spec["auth"];
    let auth = Auth {
        log,
        enabled: auth_spec["enabled"].as_bool() == Some(true),
        throws: auth_spec["ensureUserThrows"].as_bool() == Some(true),
        tenant: auth_spec["tenant"].is_object().then(|| Tenant {
            org_id: auth_spec["tenant"]["orgId"].as_str().map(str::to_owned),
        }),
    };
    let intake = spec["intake"].is_object().then(|| {
        let i = &spec["intake"];
        Intake {
            log,
            ready_throws: i["ensureReadyThrows"].as_bool() == Some(true),
            selection: IntakeSelection {
                enabled: i["enabled"].as_bool() == Some(true),
                source_ids: strings(&i["sourceIds"]),
            },
            bindings: items(&i["bindings"]).iter().map(binding).collect(),
        }
    });
    let work = spec["workItems"].is_object().then(|| {
        let w = &spec["workItems"];
        Work {
            log,
            matched: w["match"].as_str().map(str::to_owned),
            error: w["error"].is_object().then(|| read_error(&w["error"])),
        }
    });
    Built { auth, intake, work }
}

fn query_of<'q>(case: &'q Value) -> IssueQuery<'q> {
    IssueQuery {
        identifier: case["spec"]["params"]["identifier"]
            .as_str()
            .unwrap_or_default(),
        factory_project_id: case["spec"]["query"]["factoryProjectId"].as_str(),
        issue_ref: case["spec"]["query"]["issueRef"].as_str(),
    }
}

fn run_direct(case: &Value, log: &Log) -> RouteResult {
    let spec = &case["spec"];
    let built = build_common(log, spec);
    let jira_spec = &spec["jira"];
    let jira = jira_spec.is_object().then(|| DirectJiraFake {
        log,
        base_url: text(&jira_spec["baseUrl"]),
        sources: sources_outcome(jira_spec),
        issue: issue_outcome(jira_spec),
    });
    let routes = DirectRoutes {
        auth: &built.auth,
        jira: jira.as_ref(),
        intake: built.intake.as_ref(),
        work_items: built.work.as_ref(),
    };
    match text(&case["route"]).as_str() {
        "status" => routes.status(),
        "projects" => match routes.active() {
            Some(active) => active.projects(),
            None => Err("routes inactive".to_owned()),
        },
        "issue" => match routes.active() {
            Some(active) => active.issue(&query_of(case)),
            None => Err("routes inactive".to_owned()),
        },
        other => Err(format!("unknown route {other}")),
    }
}

fn run_platform(case: &Value, log: &Log) -> RouteResult {
    let spec = &case["spec"];
    let built = build_common(log, spec);
    let jira_spec = &spec["jira"];
    let jira = jira_spec.is_object().then(|| PlatformJiraFake {
        log,
        sources: sources_outcome(jira_spec),
        connections: fallible(jira_spec, "connectionsError", || {
            items(&jira_spec["connections"]).to_vec()
        }),
        issue: issue_outcome(jira_spec),
        dispatch: (jira_spec["dispatchFnAbsent"].as_bool() != Some(true)).then(|| Dispatcher {
            log,
            result: dispatch_outcome(jira_spec),
        }),
    });
    let routes = PlatformRoutes {
        auth: &built.auth,
        jira: jira.as_ref(),
        intake: built.intake.as_ref(),
        work_items: built.work.as_ref(),
        app_db_configured: spec["appDbConfigured"].as_bool() == Some(true),
    };
    match text(&case["route"]).as_str() {
        "status" => routes.status(),
        "projects" => match routes.active() {
            Some(active) => active.projects(),
            None => Err("routes inactive".to_owned()),
        },
        "issue" => match routes.active() {
            Some(active) => active.issue(&query_of(case)),
            None => Err("routes inactive".to_owned()),
        },
        other => Err(format!("unknown route {other}")),
    }
}

/// `takes(sourceId, labels)` for each key, over the spec's bindings and selection.
fn assert_takes(case: &Value, name: &str) {
    let spec = &case["spec"];
    let factory = text(&spec["query"]["factoryProjectId"]);
    let labels = strings(&spec["jira"]["issue"]["labels"]);
    let bindings: Vec<SourceBinding> = items(&spec["intake"]["bindings"])
        .iter()
        .map(binding)
        .collect();
    let selected = strings(&spec["intake"]["sourceIds"]);
    let scope = scope_jira_sources_to_project(&Oracle, &bindings, &factory, &selected);
    for (source_id, want) in case["takesTruth"].as_object().into_iter().flatten() {
        assert_eq!(
            scope.takes(source_id, &labels),
            want.as_bool() == Some(true),
            "{name}: takes({source_id})"
        );
    }
}

#[test]
fn every_captured_case_matches_the_original() {
    let doc: Value = serde_json::from_str(include_str!("fixtures/routes.json")).unwrap_or_default();
    let cases = items(&doc["cases"]);
    assert_eq!(cases.len(), 67, "fixture case count");
    for case in cases {
        let name = text(&case["name"]);
        let log = Log::default();
        let outcome = if text(&case["mode"]) == "platform" {
            run_platform(case, &log)
        } else {
            run_direct(case, &log)
        };
        let calls = log.0.into_inner();
        let want_calls = strings(&case["calls"]);
        assert_eq!(calls, want_calls, "{name}: collaborator calls");

        let result = &case["result"];
        if result["thrown"].as_bool() == Some(true) {
            assert_eq!(outcome, Err(text(&result["message"])), "{name}: thrown");
        } else {
            let want = (
                u16::try_from(result["status"].as_u64().unwrap_or_default()).unwrap_or_default(),
                result["body"].clone(),
            );
            assert_eq!(
                outcome.map(|reply| (reply.status, reply.body)),
                Ok(want),
                "{name}: reply"
            );
        }
        if case["takesTruth"].is_object() {
            assert_takes(case, &name);
        }
    }
}
