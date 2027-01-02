use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::client::{RequestError, run_api_path, get, post};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct ApiRun {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub goal: String,
    pub workflow: WorkflowRef,
    pub repository: Option<RepositoryRef>,
    pub lifecycle: Lifecycle,
    pub timestamps: Timestamps,
    pub timing: Option<Timing>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct WorkflowRef {
    pub slug: Option<String>,
    pub name: Option<String>,
    pub graph_name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RepositoryRef {
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Lifecycle {
    pub status: Status,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Status {
    pub kind: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Timestamps {
    pub created_at: String,
    pub started_at: Option<String>,
    pub last_event_at: Option<String>,
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Timing {
    pub wall_time_ms: f64,
}

#[derive(Deserialize)]
struct RunList {
    #[serde(default)]
    data: Vec<ApiRun>,
    #[serde(default)]
    meta: RunListMeta,
}

#[derive(Default, Deserialize)]
struct RunListMeta {
    #[serde(default)]
    has_more: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub api: ApiRun,
    pub lifecycle: String,
    pub archived: bool,
    pub phase: Phase,
    pub workflow_title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Complete,
    Failed,
    Running,
}

impl Run {
    pub fn workflow_id(&self) -> &str {
        self.api.workflow.slug.as_deref().unwrap_or("workflow")
    }

    pub fn created_at(&self) -> &str {
        &self.api.timestamps.created_at
    }

    pub fn wall_ms(&self) -> f64 {
        self.api
            .timing
            .as_ref()
            .map_or(0.0, |timing| timing.wall_time_ms)
    }
}

pub fn to_run(api: ApiRun) -> Run {
    let lifecycle = api.lifecycle.status.kind.clone();
    let phase = if lifecycle == "succeeded" {
        Phase::Complete
    } else if matches!(
        lifecycle.as_str(),
        "failed" | "dead" | "blocked" | "paused" | "removing"
    ) {
        Phase::Failed
    } else {
        Phase::Running
    };
    let slug = api.workflow.slug.as_deref().unwrap_or("workflow");
    let workflow_title = api
        .workflow
        .name
        .clone()
        .or_else(|| api.workflow.graph_name.clone())
        .unwrap_or_else(|| title_case(slug));
    Run {
        archived: api.lifecycle.archived,
        api,
        lifecycle,
        phase,
        workflow_title,
    }
}

pub const RUN_PAGE_LIMIT: usize = 100;

pub async fn list_runs(project: &str) -> Result<Vec<Run>, RequestError> {
    let mut listed = Vec::new();
    loop {
        let path = run_api_path(&format!(
            "/runs?include_archived=true&page[limit]={RUN_PAGE_LIMIT}&page[offset]={}",
            listed.len()
        ));
        let response: RunList = get(&path, project).await?;
        let empty = response.data.is_empty();
        let has_more = response.meta.has_more;
        listed.extend(response.data);
        if !has_more || empty {
            break;
        }
    }
    Ok(listed.into_iter().map(to_run).collect())
}

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryItem {
    pub id: String,
    pub ok: bool,
    pub label: String,
    pub title: String,
    pub when: String,
    pub detail: String,
    pub href: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workflow {
    pub id: String,
    pub title: String,
    pub goal: String,
    pub repos: Vec<String>,
    pub path: String,
    pub latest_run_id: String,
    pub runs: usize,
    pub runs7d: usize,
    pub median_duration: String,
    pub pass_rate: String,
    pub last_run: String,
    pub history: Vec<HistoryItem>,
}

pub fn workflows_at(runs: &[Run], now_ms: f64) -> Vec<Workflow> {
    let mut grouped: BTreeMap<&str, Vec<&Run>> = BTreeMap::new();
    for run in runs {
        grouped.entry(run.workflow_id()).or_default().push(run);
    }
    let mut groups = grouped.into_iter().collect::<Vec<_>>();
    groups.sort_by(|(a_id, a), (b_id, b)| b.len().cmp(&a.len()).then_with(|| a_id.cmp(b_id)));
    groups
        .into_iter()
        .map(|(id, items)| workflow_from_runs(id, items, now_ms))
        .collect()
}

fn workflow_from_runs(id: &str, items: Vec<&Run>, now_ms: f64) -> Workflow {
    let mut newest = items.clone();
    newest.sort_by(|a, b| b.created_at().cmp(a.created_at()));
    let latest = newest[0];
    let repos = items
        .iter()
        .filter_map(|run| run.api.repository.as_ref().map(|repo| repo.name.clone()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let finished = newest
        .iter()
        .copied()
        .filter(|run| matches!(run.phase, Phase::Complete | Phase::Failed))
        .collect::<Vec<_>>();
    let passed = finished
        .iter()
        .filter(|run| run.lifecycle == "succeeded")
        .count();
    let mut walls = finished.iter().map(|run| run.wall_ms()).collect::<Vec<_>>();
    walls.sort_by(f64::total_cmp);
    let median = walls.get(walls.len() / 2).copied().unwrap_or(0.0);
    let week = now_ms - 7.0 * 86_400_000.0;
    let history = finished
        .iter()
        .rev()
        .map(|run| {
            let ok = run.lifecycle == "succeeded";
            let wall = duration(run.wall_ms());
            HistoryItem {
                id: run.api.id.clone(),
                ok,
                label: format!(
                    "{}: {} in {wall}",
                    run.api.title,
                    if ok { "passed" } else { "failed" }
                ),
                title: if run.api.title.is_empty() {
                    run.api.goal.clone()
                } else {
                    run.api.title.clone()
                },
                when: ago(Some(run.created_at()), now_ms),
                detail: wall,
                href: format!("#/runs/{}", run.api.id),
            }
        })
        .collect::<Vec<_>>();
    Workflow {
        id: id.to_owned(),
        title: latest.workflow_title.clone(),
        goal: latest.api.goal.clone(),
        repos,
        path: format!(".run_api/workflows/{id}/workflow.toml"),
        latest_run_id: latest.api.id.clone(),
        runs: items.len(),
        runs7d: items
            .iter()
            .filter(|run| parse_time(run.created_at()).is_some_and(|time| time >= week))
            .count(),
        median_duration: duration(median),
        pass_rate: if finished.is_empty() {
            "—".to_owned()
        } else {
            format!(
                "{}%",
                (100.0 * passed as f64 / finished.len() as f64).round() as u64
            )
        },
        last_run: ago(Some(latest.created_at()), now_ms),
        history,
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct WorkflowSettings {
    pub workflow: WorkflowNamespace,
    pub run: RunNamespace,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct WorkflowNamespace {
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RunNamespace {
    #[serde(default)]
    pub inputs: BTreeMap<String, Value>,
    pub environment: Option<RunEnvironment>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct DotGraph {
    pub goal: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    pub description: String,
    pub inputs: Vec<Input>,
}

pub fn definition(workflow: &Workflow, settings: WorkflowSettings, graph: DotGraph) -> Definition {
    Definition {
        description: settings
            .workflow
            .description
            .or(graph.goal)
            .unwrap_or_else(|| workflow.goal.clone()),
        inputs: settings
            .run
            .inputs
            .into_iter()
            .map(|(name, value)| Input {
                name,
                value: js_string(&value),
            })
            .collect(),
    }
}

pub async fn load_definition(
    workflow: &Workflow,
    project: &str,
) -> Result<Definition, RequestError> {
    let base = run_api_path(&format!(
        "/runs/{}",
        super::client::encode(&workflow.latest_run_id)
    ));
    let settings = get::<WorkflowSettings>(&format!("{base}/settings"), project).await?;
    let graph = get::<DotGraph>(&format!("{base}/graph/source"), project).await?;
    Ok(definition(workflow, settings, graph))
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Array(_) => value
            .as_array()
            .into_iter()
            .flatten()
            .map(js_string)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

#[derive(Deserialize)]
pub struct RunProjection {
    pub spec: RunSpec,
}

#[derive(Deserialize)]
pub struct RunSpec {
    pub workflow_version_id: Option<String>,
    pub target: Option<Value>,
    pub settings: WorkflowSettings,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RunEnvironment {
    pub id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct RunIntent<'a> {
    workflow_version_id: &'a str,
    target: &'a Value,
    environment_id: &'a str,
    args: Args<'a>,
}

#[derive(Serialize)]
struct Args<'a> {
    inputs: &'a BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct CreatedRun {
    id: String,
}

#[derive(Deserialize)]
struct EmptyResponse {}

pub async fn start_workflow(
    workflow: &Workflow,
    inputs: &BTreeMap<String, String>,
    project: &str,
) -> Result<String, RequestError> {
    let base = run_api_path(&format!(
        "/runs/{}",
        super::client::encode(&workflow.latest_run_id)
    ));
    let projection: RunProjection = get(&format!("{base}/state"), project).await?;
    let Some(version) = projection.spec.workflow_version_id.as_deref() else {
        return Err(RequestError::new(
            "GET",
            format!("/runs/{}/state", workflow.latest_run_id),
            "the newest run records no workflow version or target".to_owned(),
        ));
    };
    let Some(target) = projection
        .spec
        .target
        .as_ref()
        .filter(|target| !target.is_null())
    else {
        return Err(RequestError::new(
            "GET",
            format!("/runs/{}/state", workflow.latest_run_id),
            "the newest run records no workflow version or target".to_owned(),
        ));
    };
    let environment_id = environment_id(&projection.spec.settings)?;
    let intent = RunIntent {
        workflow_version_id: version,
        target,
        environment_id: &environment_id,
        args: Args { inputs },
    };
    let created: CreatedRun = post(&run_api_path("/runs"), &intent, project).await?;
    let _: EmptyResponse = post(
        &run_api_path(&format!(
            "/runs/{}/start",
            super::client::encode(&created.id)
        )),
        &serde_json::json!({}),
        project,
    )
    .await?;
    Ok(created.id)
}

fn environment_id(settings: &WorkflowSettings) -> Result<String, RequestError> {
    settings
        .run
        .environment
        .as_ref()
        .map(|environment| environment.id.clone())
        .ok_or_else(|| {
            RequestError::new(
                "GET",
                "/runs/state".to_owned(),
                "the newest run records no workflow version or target".to_owned(),
            )
        })
}

pub fn duration(ms: f64) -> String {
    if !ms.is_finite() || ms <= 0.0 {
        return "0s".to_owned();
    }
    let seconds = (ms / 1000.0).round() as u64;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return if seconds % 60 == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {}s", seconds % 60)
        };
    }
    let hours = minutes / 60;
    if minutes % 60 == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {}m", minutes % 60)
    }
}

pub fn ago(iso: Option<&str>, now_ms: f64) -> String {
    let Some(seconds) = iso
        .and_then(parse_time)
        .map(|time| ((now_ms - time) / 1000.0).max(0.0))
    else {
        return "—".to_owned();
    };
    if seconds < 60.0 {
        format!("{}s ago", seconds.round() as u64)
    } else if seconds < 3600.0 {
        format!("{}m ago", (seconds / 60.0).round() as u64)
    } else if seconds < 86_400.0 {
        format!("{}h ago", (seconds / 3600.0).round() as u64)
    } else {
        format!("{}d ago", (seconds / 86_400.0).round() as u64)
    }
}

fn parse_time(iso: &str) -> Option<f64> {
    let date = iso.strip_suffix('Z')?;
    let (day, time) = date.split_once('T')?;
    let mut day = day.split('-');
    let year = day.next()?.parse::<i64>().ok()?;
    let month = day.next()?.parse::<i64>().ok()?;
    let date = day.next()?.parse::<i64>().ok()?;
    if day.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&date) {
        return None;
    }
    let days = days_from_civil(year, month as u32, date as u32);
    let (clock, fraction) = time.split_once('.').map_or((time, ""), |parts| parts);
    let mut clock = clock.split(':');
    let hour = clock.next()?.parse::<f64>().ok()?;
    let minute = clock.next()?.parse::<f64>().ok()?;
    let second = clock.next()?.parse::<f64>().ok()?;
    if clock.next().is_some() || hour >= 24.0 || minute >= 60.0 || second >= 61.0 {
        return None;
    }
    let millis = if fraction.is_empty() {
        0.0
    } else {
        format!("0.{fraction}").parse::<f64>().ok()? * 1000.0
    };
    Some((((days * 86_400.0) + hour * 3600.0 + minute * 60.0 + second) * 1000.0) + millis)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> f64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = month as i64;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) as f64
}

fn title_case(slug: &str) -> String {
    slug.split(['-', '_', ' '])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().collect::<String>() + chars.as_str()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(id: &str, workflow: &str, kind: &str, created: &str, wall: f64) -> Run {
        to_run(serde_json::from_value(json!({
            "id": id,
            "title": format!("Run {id}"),
            "goal": "Ship it",
            "workflow": {"slug":workflow,"name":"Delivery","graph_name":null},
            "repository": {"name":"repo"},
            "lifecycle": {"status":{"kind":kind},"archived":false},
            "timestamps": {"created_at":created,"started_at":null,"last_event_at":null,"completed_at":null},
            "timing": {"wall_time_ms":wall}
        })).unwrap())
    }

    #[test]
    fn derives_sorted_workflows_metrics_and_history() {
        let runs = vec![
            run("1", "zeta", "succeeded", "2027-01-01T00:00:00Z", 1000.0),
            run("2", "alpha", "failed", "2026-12-31T00:00:00Z", 2000.0),
            run("3", "alpha", "succeeded", "2026-12-20T00:00:00Z", 4000.0),
            run("4", "alpha", "running", "2026-12-30T00:00:00Z", 8000.0),
        ];
        let now = parse_time("2027-01-01T00:00:00Z").unwrap();
        let workflows = workflows_at(&runs, now);
        assert_eq!(
            workflows
                .iter()
                .map(|workflow| workflow.id.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "zeta"]
        );
        let alpha = &workflows[0];
        assert_eq!(alpha.latest_run_id, "2");
        assert_eq!(alpha.runs, 3);
        assert_eq!(alpha.runs7d, 2);
        assert_eq!(alpha.pass_rate, "50%");
        assert_eq!(alpha.median_duration, "4s");
        assert_eq!(alpha.history.len(), 2);
        assert_eq!(alpha.history[0].id, "3");
        assert_eq!(alpha.repos, ["repo"]);
    }

    #[test]
    fn empty_finished_history_has_no_pass_rate() {
        let workflows = workflows_at(
            &[run("1", "one", "running", "2027-01-01T00:00:00Z", 0.0)],
            0.0,
        );
        assert_eq!(workflows[0].pass_rate, "—");
        assert_eq!(workflows[0].median_duration, "0s");
    }

    #[test]
    fn definition_uses_upstream_fallbacks_and_js_values() {
        let workflows = workflows_at(
            &[run("1", "one", "succeeded", "2027-01-01T00:00:00Z", 0.0)],
            0.0,
        );
        let settings: WorkflowSettings = serde_json::from_value(json!({
            "workflow":{"description":null},
            "run":{"inputs":{"topic":"x","count":2,"yes":true,"nested":{"a":1},"nothing":null},"environment":{"id":"local"}}
        })).unwrap();
        let definition = definition(
            &workflows[0],
            settings,
            DotGraph {
                goal: Some("Graph goal".to_owned()),
            },
        );
        assert_eq!(definition.description, "Graph goal");
        assert_eq!(
            definition
                .inputs
                .iter()
                .map(|input| (input.name.as_str(), input.value.as_str()))
                .collect::<Vec<_>>(),
            [
                ("count", "2"),
                ("nested", "[object Object]"),
                ("nothing", "null"),
                ("topic", "x"),
                ("yes", "true")
            ]
        );
    }

    #[test]
    fn formats_durations_and_relative_times() {
        assert_eq!(duration(0.0), "0s");
        assert_eq!(duration(61_000.0), "1m 1s");
        assert_eq!(duration(3_600_000.0), "1h");
        assert_eq!(
            ago(
                Some("2026-12-31T23:59:00Z"),
                parse_time("2027-01-01T00:00:00Z").unwrap()
            ),
            "1m ago"
        );
        assert_eq!(ago(None, 0.0), "—");
    }
}
