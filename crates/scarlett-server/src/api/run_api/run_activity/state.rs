use std::collections::BTreeMap;

use crate::request_view::RequestView;
use axum::response::Response;
use scarlett_runtime::api_runs::definitions::{self, DefinitionError, StoredDefinition};
use scarlett_runtime::api_runs::versions;
use scarlett_runtime::api_runs::{self, Run, RunStatus, stages};
use serde_json::{Map, Value, json};

use super::{Context, database, internal, run_id, runtime};
mod workspace_history;
use crate::units::contract::{ApiError, ProjectScope};

pub(super) async fn get(
    _request: RequestView<'_>,
    context: &Context,
    id: &str,
) -> Result<Response, ApiError> {
    let id = run_id(id)?;
    let scope = context.run_scope()?;
    let run = api_runs::get(&context.pool, &scope, id)
        .await
        .map_err(runtime)?;
    let definition_scope =
        versions::ProjectScope::new(context.scope.org_id(), context.scope.project_id());
    let definition = match definitions::get(
        &context.pool,
        &definition_scope,
        definitions::Ulid(run.ulid()),
    )
    .await
    {
        Ok(definition) => Some(definition),
        Err(DefinitionError::NotFound(_)) => None,
        Err(error) => return Err(internal(error)),
    };
    let facts = Facts {
        run: &run,
        definition: definition.as_ref(),
    };
    let automation = automation(&context.pool, &context.scope, id).await?;
    let mut loaded = stages::load_with_usage(&context.pool, &scope, id)
        .await
        .map_err(runtime)?
        .ok_or_else(|| ApiError::not_found("Run not found."))?;
    stages::offload_outputs(&context.pool, &scope, id, &mut loaded.projection.stages)
        .await
        .map_err(runtime)?;
    let mut body = projection(&facts, &loaded, automation).map_err(internal)?;
    if matches!(run.lifecycle, RunStatus::Failed(api_runs::FailureReason::WorkflowError)) {
        let report = scarlett_runtime::flow::owner::inspect(&context.pool, scope.project(), id)
            .await
            .map_err(database)?;
        body["conclusion"] = failed_conclusion(&report, loaded.projection.last_event_at);
    }
    workspace_history::add(&context.pool, &scope, id, &mut body).await?;
    Ok(super::json(body))
}

struct Facts<'a> {
    run: &'a Run,
    definition: Option<&'a StoredDefinition>,
}

impl Facts<'_> {
    fn stored_string(&self, pointer: &str) -> Option<String> {
        self.run
            .settings
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn arg_string(&self, key: &str) -> Option<String> {
        self.run
            .context
            .as_ref()?
            .get("args")?
            .get(key)?
            .as_str()
            .map(str::to_owned)
    }

    fn arg_bool(&self, key: &str) -> Option<bool> {
        self.run.context.as_ref()?.get("args")?.get(key)?.as_bool()
    }

    fn name(&self) -> String {
        self.definition
            .map(|definition| definition.workflow_name.clone())
            .or_else(|| self.run.workflow.clone())
            .unwrap_or_else(|| "workflow".to_owned())
    }

    fn slug(&self) -> Option<String> {
        self.definition
            .map(|definition| definition.workflow_slug.clone())
            .or_else(|| self.run.workflow.clone())
    }

    fn graph_name(&self) -> String {
        self.definition
            .map(|definition| definition.graph_name.clone())
            .unwrap_or_else(|| self.name())
    }

    fn goal(&self) -> String {
        self.definition
            .map(|definition| definition.goal.clone())
            .filter(|goal| !goal.is_empty())
            .or_else(|| {
                let goal = self.run.context.as_ref()?.get("goal")?;
                goal.as_str()
                    .map(str::to_owned)
                    .or_else(|| goal.get("value")?.as_str().map(str::to_owned))
            })
            .unwrap_or_default()
    }

    fn version_id(&self) -> Option<String> {
        self.definition
            .map(|definition| definition.workflow_version_id.to_string())
            .or_else(|| self.stored_string("/workflow_version_id"))
    }

    fn target(&self) -> Result<Option<Value>, serde_json::Error> {
        match self.definition {
            Some(definition) => serde_json::to_value(&definition.target).map(Some),
            None => Ok(None),
        }
    }

    fn environment_id(&self) -> String {
        self.definition
            .map(|definition| definition.environment_id.clone())
            .or_else(|| {
                self.run
                    .context
                    .as_ref()?
                    .get("environment_id")?
                    .as_str()
                    .map(str::to_owned)
            })
            .or_else(|| self.stored_string("/run/environment/id"))
            .unwrap_or_else(|| "default".to_owned())
    }

    fn inputs(&self) -> Value {
        self.run
            .settings
            .pointer("/run/inputs")
            .cloned()
            .or_else(|| {
                self.run
                    .context
                    .as_ref()
                    .and_then(|context| context.get("args"))
                    .and_then(|args| args.get("inputs"))
                    .cloned()
            })
            .unwrap_or_else(|| json!({}))
    }

    fn model(&self) -> Value {
        json!({
            "provider": self.stored_string("/run/model/provider").or_else(|| self.arg_string("provider")),
            "name": self.stored_string("/run/model/name").or_else(|| self.arg_string("model")),
            "fallbacks": {},
        })
    }

    fn execution(&self) -> Value {
        let mode = if self.arg_bool("dry_run").unwrap_or(false) {
            "dry_run"
        } else {
            "normal"
        };
        let approval = if self.arg_bool("auto_approve").unwrap_or(false) {
            "auto"
        } else {
            "prompt"
        };
        json!({"mode": mode, "approval": approval})
    }

    fn environment(&self) -> Value {
        json!({
            "id": self.environment_id(),
            "provider": "local",
            "image": {"docker": null, "dockerfile": null},
            "resources": {"cpu": null, "memory": null, "disk": null},
            "network": {"mode": "allow_all", "allow": []},
            "lifecycle": {
                "preserve": self.arg_bool("preserve_sandbox").unwrap_or(false),
                "stop_on_terminal": false,
                "auto_stop": null,
            },
            "labels": {},
            "env": {},
        })
    }

    fn settings(&self, target: Option<&Value>) -> Value {
        let goal = self.goal();
        let working_dir = target
            .and_then(|target| target.get("path"))
            .and_then(Value::as_str)
            .map_or(Value::Null, |path| json!(path));
        json!({
            "project": {"name": null, "description": null, "metadata": {}},
            "workflow": {
                "name": self.name(),
                "description": self.stored_string("/workflow/description"),
                "graph": self.graph_name(),
                "metadata": {},
            },
            "environments": {},
            "run": {
                "goal": if goal.is_empty() { Value::Null } else { json!({"type": "inline", "value": goal}) },
                "working_dir": working_dir,
                "metadata": {},
                "inputs": self.inputs(),
                "model": self.model(),
                "git": {"author": null},
                "execution": self.execution(),
                "checkpoint": {"exclude_globs": [], "skip_git_hooks": false},
                "clone": {"enabled": false},
                "run_branch": {"enabled": false, "push": false},
                "environment": self.environment(),
                "notifications": {},
                "interviews": {"provider": null, "slack": null},
                "agent": {"run_api_tools": false, "mcps": {}},
                "hooks": [],
                "scm": {"provider": null, "owner": null, "repository": null, "github": null},
                "pull_request": null,
                "artifacts": {"include": self.run.context.as_ref().and_then(|context| context.pointer("/args/artifact_include")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()},
                "integrations": {"github": {"permissions": {}}},
            },
        })
    }
}

fn failed_conclusion(report: &Value, timestamp: chrono::DateTime<chrono::Utc>) -> Value {
    let root = report.pointer("/result/error").and_then(Value::as_str)
        .or_else(|| report.pointer("/step_failures/0/message").and_then(Value::as_str))
        .unwrap_or("Workflow failed");
    let incomplete = report.get("execution_finished").and_then(Value::as_bool) == Some(false);
    let message = if incomplete {
        let execution = report.get("execution").and_then(Value::as_i64).unwrap_or(0);
        format!("{root}; execution {execution} did not finish")
    } else {
        root.to_owned()
    };
    let wall = report.get("elapsed_ms").and_then(Value::as_u64).unwrap_or(0);
    json!({
        "timestamp": timestamp,
        "status": "failed",
        "timing": {"wall_time_ms": wall, "inference_time_ms": 0, "tool_time_ms": 0, "active_time_ms": 0},
        "failure": {"reason": "workflow_error", "detail": {"message": message, "category": "structural"}},
        "stages": [], "total_retries": 0, "diff": {"patch": null, "summary": null}
    })
}

fn status(status: RunStatus) -> Value {
    match status {
        RunStatus::Running => json!({"kind": "running"}),
        RunStatus::WaitingBudget => json!({"kind": "waiting-budget"}),
        RunStatus::Succeeded => json!({"kind": "succeeded", "reason": "completed"}),
        RunStatus::Failed(reason) => {
            let reason = match reason {
                api_runs::FailureReason::WorkflowError => "workflow_error",
                api_runs::FailureReason::Cancelled => "cancelled",
                api_runs::FailureReason::Terminated => "terminated",
            };
            json!({"kind": "failed", "reason": reason})
        }
    }
}

fn display_graph(facts: &Facts<'_>, graph: &scarlett_flow::graph::Graph) -> Value {
    let mut nodes = Map::new();
    for node in &graph.nodes {
        let label = node
            .config
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(&node.name);
        nodes.insert(
            node.name.clone(),
            json!({"label": label, "kind": stages::handler(&node.kind)}),
        );
    }
    let edges = graph
        .edges
        .iter()
        .filter_map(|edge| {
            let from = graph.nodes.get(edge.from.as_usize())?;
            let to = graph.nodes.get(edge.to.as_usize())?;
            Some(json!({"from": from.name, "to": to.name}))
        })
        .collect::<Vec<_>>();
    json!({
        "name": facts.graph_name(),
        "goal": facts.goal(),
        "nodes": nodes,
        "edges": edges,
    })
}

fn stage_map(loaded: &stages::Loaded) -> BTreeMap<String, Value> {
    loaded
        .projection
        .stages
        .iter()
        .map(|stage| (stage.id.clone(), stages::projection_json(stage)))
        .collect()
}

fn subject(facts: &Facts<'_>) -> Result<Value, serde_json::Error> {
    match facts.definition {
        Some(definition) => serde_json::to_value(&definition.created_by),
        None => Ok(json!({"kind": "system", "system_kind": "engine"})),
    }
}

fn admission(loaded: &stages::Loaded) -> Value {
    json!({
        "graph": {"blob": loaded.graph_digest, "digest": loaded.graph_digest},
        "children": [],
    })
}

#[derive(sqlx::FromRow)]
struct AutomationRow {
    automation_id: String,
    automation_name: String,
    trigger_id: String,
    workflow_source_json: Option<Value>,
    workflow_source_resolved_sha: Option<String>,
}

impl AutomationRow {
    fn projection(self) -> Value {
        let source = resolved_source(
            self.workflow_source_json.as_ref(),
            self.workflow_source_resolved_sha.as_deref(),
        );
        json!({
            "id": self.automation_id,
            "name": self.automation_name,
            "trigger_id": self.trigger_id,
            "workflow_source": source,
        })
    }
}

fn resolved_source(source: Option<&Value>, resolved_sha: Option<&str>) -> Value {
    let Some(sha) = resolved_sha else {
        return Value::Null;
    };
    let Some(source) = source.and_then(Value::as_object) else {
        return Value::Null;
    };
    if !source.get("repo").is_some_and(Value::is_string)
        || !source.get("branch").is_some_and(Value::is_string)
    {
        return Value::Null;
    }
    let mut source = source.clone();
    source.insert("resolved_sha".to_owned(), Value::String(sha.to_owned()));
    Value::Object(source)
}

async fn automation<'e, E>(
    executor: E,
    scope: &ProjectScope,
    run: uuid::Uuid,
) -> Result<Option<Value>, ApiError>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query_as::<_, AutomationRow>(
        "SELECT automation_id, automation_name, trigger_id, \
                workflow_source_json, workflow_source_resolved_sha \
         FROM public.scarlett_api_automation_runs \
         WHERE org = $1 AND project = $2 AND run_id = $3",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(run)
    .fetch_optional(executor)
    .await
    .map_err(database)?;
    Ok(row.map(AutomationRow::projection))
}

fn projection(
    facts: &Facts<'_>,
    loaded: &stages::Loaded,
    automation: Option<Value>,
) -> Result<Value, serde_json::Error> {
    let target = facts.target()?;
    let graph = loaded.graph()?;
    let last_event_at = loaded.projection.last_event_at;
    Ok(json!({
        "title": facts.run.title,
        "parent_id": facts.run.parent.map(api_runs::uuid_to_ulid).map(|id| id.to_string()),
        "spec": {
            "run_id": facts.run.ulid().to_string(),
            "settings": facts.settings(target.as_ref()),
            "graph": display_graph(facts, &graph),
            "workflow_slug": facts.slug(),
            "workflow_version_id": facts.version_id(),
            "target": target,
            "automation": automation,
            "source_directory": null,
            "labels": facts.run.labels,
            "provenance": {"server": null, "client": null, "subject": subject(facts)?},
            "definition_blob": null,
            "spec_blob": null,
            "git": null,
            "fork_source_ref": null,
            "admission": admission(loaded),
        },
        "web_url": null,
        "start": null,
        "status": status(facts.run.lifecycle),
        "archived_at": facts.run.archived_at,
        "status_updated_at": last_event_at,
        "last_event_at": last_event_at,
        "pending_control": null,
        "artifacts": [],
        "checkpoints": [],
        "conclusion": null,
        "sandbox": null,
        "pull_request": null,
        "pull_request_creation": null,
        "superseded_by": null,
        "retried_from": null,
        "forked_from": null,
        "git_identity": null,
        "pending_interviews": {},
        "stages": stage_map(loaded),
    }))
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use scarlett_flow::graph::{Edge, Graph, Node};
    use scarlett_flow::ids::{EdgeId, NodeId};
    use scarlett_runtime::api_runs::definitions::{Principal, RunTarget, SystemActorKind, Ulid};
    use scarlett_runtime::api_runs::versions::WorkflowVersionId;
    use scarlett_runtime::api_runs::{FailureReason, Scope};
    use uuid::Uuid;

    use super::*;

    fn timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap_or_default()
    }

    fn run_id() -> uuid::Uuid {
        api_runs::ulid_to_uuid(
            "01J6J6J6J6J6J6J6J6J6J6J6J6"
                .parse()
                .unwrap_or(ulid::Ulid::nil()),
        )
    }

    fn run() -> Run {
        Run {
            id: run_id(),
            alias: None,
            title: "Example run".to_owned(),
            lifecycle: RunStatus::Running,
            parent: None,
            archived_at: None,
            labels: json!({"team": "core"}),
            settings: json!({}),
            created_at: timestamp(),
            workflow: Some("example".to_owned()),
            source: Some("name: example".to_owned()),
            context: Some(json!({
                "goal": "Ship it",
                "environment_id": "default",
                "args": {"inputs": {"region": "eu"}, "model": "model-1", "provider": "provider-1"},
            })),
            engine_version: Some(1),
        }
    }

    fn loaded() -> stages::Loaded {
        let mut graph = Graph::default();
        graph.nodes.push(Node::new("start"));
        graph.nodes.push(Node::new("finish"));
        graph
            .edges
            .push(Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)));
        stages::Loaded {
            graph_digest: "ab".repeat(32),
            compiled: serde_json::to_vec(&graph).expect("graph fixture"),
            projection: stages::Projection {
                stages: Vec::new(),
                last_event_at: timestamp(),
            },
        }
    }

    fn definition(run: &Run) -> StoredDefinition {
        StoredDefinition {
            run_id: Ulid(run.ulid()),
            created_by: Principal::System {
                system_kind: SystemActorKind::Engine,
            },
            workflow_version_id: WorkflowVersionId::from_bytes(b"version"),
            workflow_name: "Example".to_owned(),
            workflow_slug: "example".to_owned(),
            entrypoint: "workflow.yaml".to_owned(),
            source: "name: example".to_owned(),
            graph_name: "example".to_owned(),
            node_count: 2,
            edge_count: 1,
            title: "Example run".to_owned(),
            goal: "Ship it".to_owned(),
            target: RunTarget::Git {
                repo: "acme/app".to_owned(),
                branch: "main".to_owned(),
                tag: None,
                sha: None,
            },
            environment_id: "default".to_owned(),
            parent_id: None,
            labels: BTreeMap::new(),
            models: Vec::new(),
            created_at: 1_700_000_000,
        }
    }

    #[test]
    fn version_backed_projection_contains_rerun_fields() {
        let run = run();
        let definition = definition(&run);
        let facts = Facts {
            run: &run,
            definition: Some(&definition),
        };
        let body = projection(&facts, &loaded(), None).unwrap_or(Value::Null);
        assert!(body["spec"]["automation"].is_null());
        assert_eq!(
            body["spec"]["workflow_version_id"],
            json!(definition.workflow_version_id.to_string())
        );
        assert_eq!(body["spec"]["target"]["kind"], json!("git"));
        assert_eq!(body["spec"]["target"]["repo"], json!("acme/app"));
        assert_eq!(
            body["spec"]["settings"]["run"]["environment"]["id"],
            json!("default")
        );
        assert_eq!(
            body["spec"]["settings"]["run"]["inputs"]["region"],
            json!("eu")
        );
        assert!(
            body["spec"]["settings"]["workflow"]
                .get("description")
                .is_some()
        );
        assert_eq!(
            body["spec"]["provenance"]["subject"],
            json!({"kind": "system", "system_kind": "engine"})
        );
        assert_eq!(
            body["spec"]["admission"]["graph"]["blob"],
            json!("ab".repeat(32))
        );
        assert_eq!(
            body["status_updated_at"], body["last_event_at"],
            "status timestamp must come from the event log"
        );
        for key in [
            "spec",
            "status",
            "status_updated_at",
            "last_event_at",
            "checkpoints",
            "pending_interviews",
            "stages",
        ] {
            assert!(body.get(key).is_some(), "missing projection key {key}");
        }
        for key in ["run_id", "settings", "graph", "provenance", "admission"] {
            assert!(body["spec"].get(key).is_some(), "missing spec key {key}");
        }
        assert_eq!(body["spec"]["graph"]["edges"][0]["from"], json!("start"));
        assert_eq!(body["spec"]["graph"]["edges"][0]["to"], json!("finish"));
    }

    #[test]
    fn legacy_projection_does_not_invent_version_or_target() {
        let run = run();
        let facts = Facts {
            run: &run,
            definition: None,
        };
        let body = projection(&facts, &loaded(), None).unwrap_or(Value::Null);
        assert!(body["spec"]["workflow_version_id"].is_null());
        assert!(body["spec"]["automation"].is_null());
        assert!(body["spec"]["target"].is_null());
        assert_eq!(
            body["spec"]["settings"]["run"]["environment"]["id"],
            json!("default")
        );
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn automation_lookup_is_scoped_to_org_project_and_run()
    -> Result<(), Box<dyn std::error::Error>> {
        let Some(lab) = crate::fresh_schema::tests::Lab::open("fb06_automation_scope").await?
        else {
            return Ok(());
        };
        let mut tx = lab.pool.begin().await?;
        let project = Uuid::new_v4();
        let other_project = Uuid::new_v4();
        let missing_project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let other_project_run = Uuid::new_v4();
        let other_org_run = Uuid::new_v4();
        let ordinary_run = Uuid::new_v4();
        for (org, project, run, automation_id) in [
            ("run_activity-org", project, run, "auto-a"),
            ("run_activity-org", other_project, other_project_run, "auto-b"),
            ("run_activity-other-org", project, other_org_run, "auto-c"),
        ] {
            seed_run(&mut tx, org, project, run).await?;
            sqlx::query(
                "INSERT INTO public.scarlett_api_automation_runs \
                 (org, project, automation_id, run_id, trigger_id, automation_name, \
                  workflow_source_json, workflow_source_resolved_sha) \
                 VALUES ($1, $2, $3, $4, 'trigger-1', 'Nightly', \
                         '{\"repo\":\"acme/app\",\"branch\":\"main\"}'::jsonb, $5)",
            )
            .bind(org)
            .bind(project.to_string())
            .bind(automation_id)
            .bind(run)
            .bind("0123456789abcdef0123456789abcdef01234567")
            .execute(&mut *tx)
            .await?;
        }
        seed_run(&mut tx, "run_activity-org", project, ordinary_run).await?;
        let body = automation(&mut *tx, &ProjectScope::new("run_activity-org", project), run)
            .await?
            .expect("matching automation row");
        assert_eq!(body["id"], json!("auto-a"));
        assert_eq!(body["name"], json!("Nightly"));
        assert_eq!(
            body["workflow_source"]["resolved_sha"],
            json!("0123456789abcdef0123456789abcdef01234567")
        );
        let body = automation(
            &mut *tx,
            &ProjectScope::new("run_activity-org", other_project),
            other_project_run,
        )
        .await?
        .expect("project row must not be shared");
        assert_eq!(body["id"], json!("auto-b"));
        let body = automation(
            &mut *tx,
            &ProjectScope::new("run_activity-other-org", project),
            other_org_run,
        )
        .await?
        .expect("org row must not be shared");
        assert_eq!(body["id"], json!("auto-c"));
        let absent = automation(
            &mut *tx,
            &ProjectScope::new("run_activity-org", project),
            ordinary_run,
        )
        .await?;
        assert!(absent.is_none());
        let absent = automation(
            &mut *tx,
            &ProjectScope::new("run_activity-org", missing_project),
            run,
        )
        .await?;
        assert!(absent.is_none());
        let absent = automation(
            &mut *tx,
            &ProjectScope::new("run_activity-org", project),
            other_project_run,
        )
        .await?;
        assert!(absent.is_none());
        tx.rollback().await?;
        lab.finish().await?;
        Ok(())
    }

    async fn seed_run(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        org: &str,
        project: Uuid,
        run: Uuid,
    ) -> Result<(), sqlx::Error> {
        let digest = [run.as_bytes().as_slice(), run.as_bytes().as_slice()].concat();
        let project = project.to_string();
        sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES ($1, 'test', $2)")
            .bind(&digest)
            .bind(b"graph".as_slice())
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "INSERT INTO flow.run \
             (run_id, shard, project_id, start_key, graph_digest, engine_version) \
             VALUES ($1, 0, $2, $3, $4, 1)",
        )
        .bind(run)
        .bind(&project)
        .bind(run.to_string())
        .bind(&digest)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_runs \
             (org, project_id, run_id, request_digest, title) \
             VALUES ($1, $2, $3, $4, 'automation scope')",
        )
        .bind(org)
        .bind(project)
        .bind(run)
        .bind(&digest)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    fn automation_row(body: AutomationRow) -> Value {
        body.projection()
    }

    fn automation_row_with(source: Option<Value>, resolved_sha: Option<&str>) -> AutomationRow {
        AutomationRow {
            automation_id: "auto-1".to_owned(),
            automation_name: "Nightly".to_owned(),
            trigger_id: "trigger-1".to_owned(),
            workflow_source_json: source,
            workflow_source_resolved_sha: resolved_sha.map(str::to_owned),
        }
    }

    #[test]
    fn automation_projection_includes_requested_and_resolved_source() {
        let body = automation_row(automation_row_with(
            Some(json!({"repo": "acme/app", "branch": "main", "tag": null, "sha": null})),
            Some("0123456789abcdef0123456789abcdef01234567"),
        ));
        assert_eq!(body["id"], json!("auto-1"));
        assert_eq!(body["name"], json!("Nightly"));
        assert_eq!(body["trigger_id"], json!("trigger-1"));
        assert_eq!(body["workflow_source"]["repo"], json!("acme/app"));
        assert_eq!(body["workflow_source"]["branch"], json!("main"));
        assert_eq!(
            body["workflow_source"]["resolved_sha"],
            json!("0123456789abcdef0123456789abcdef01234567")
        );
    }

    #[test]
    fn automation_projection_without_resolved_source_stays_null() {
        let body = automation_row(automation_row_with(
            None,
            Some("0123456789abcdef0123456789abcdef01234567"),
        ));
        assert!(body["workflow_source"].is_null());
        let body = automation_row(automation_row_with(
            Some(json!({"repo": "acme/app", "branch": "main"})),
            None,
        ));
        assert!(body["workflow_source"].is_null());
        let body = automation_row(automation_row_with(
            Some(json!({"repo": "acme/app"})),
            Some("0123456789abcdef0123456789abcdef01234567"),
        ));
        assert!(body["workflow_source"].is_null());
    }

    #[test]
    fn projection_keeps_automation_metadata_for_automation_runs() {
        let run = run();
        let facts = Facts {
            run: &run,
            definition: None,
        };
        let automation = automation_row_with(
            Some(json!({"repo": "acme/app", "branch": "main"})),
            Some("0123456789abcdef0123456789abcdef01234567"),
        )
        .projection();
        let body = projection(&facts, &loaded(), Some(automation)).unwrap_or(Value::Null);
        assert_eq!(body["spec"]["automation"]["id"], json!("auto-1"));
        assert_eq!(
            body["spec"]["automation"]["workflow_source"]["resolved_sha"],
            json!("0123456789abcdef0123456789abcdef01234567")
        );
    }

    #[test]
    fn status_preserves_terminal_failure_reason() {
        assert_eq!(
            status(RunStatus::Failed(FailureReason::Cancelled)),
            json!({"kind": "failed", "reason": "cancelled"})
        );
    }

    #[test]
    fn scope_remains_org_and_project_scoped() {
        let Ok(scope) = Scope::new("org", "project") else {
            panic!("scope must accept org and project");
        };
        assert_eq!(scope.org(), "org");
        assert_eq!(scope.project(), "project");
    }
}
