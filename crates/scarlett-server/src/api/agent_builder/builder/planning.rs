use super::super::{
    stored_extra::save_workflow_definition_if_unchanged,
    workflows::dynamic::Services, workflow_dynamic_invoke as invoke,
    workflow_live_catalog as catalog, contract::agent_api::stored_scope::StoredScope,
};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(in crate::units) struct Project(pub PathBuf);
impl Project {
    pub(super) fn configured(ext: &axum::http::Extensions) -> Option<Self> {
        ext.get::<Self>().cloned().or_else(|| {
            crate::launch_environment::var("SCARLETT_AGENT_BUILDER_PROJECT_ROOT")
                .map(|p| Self(p.into()))
        })
    }
}
const MAX_DISCOVERY_FILES: usize = 512;
const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PLAN_TASKS: usize = 64;
const MAX_QUESTIONS: usize = 32;
const MAX_NAME_BYTES: usize = 120;
pub(in crate::units) const SCARLETT_WORKFLOW_CONTRACT: &str = concat!(
    "A persisted Scarlett workflow has id, inputSchema, outputSchema, and an ordered graph of 1 to 512 entries with at most 1024 leaves. ",
    "The only entry types are mapping, sleep, sleepUntil, and parallel. Each entry needs a unique nonblank id other than \"input\", except that a parallel group's id is optional. ",
    "Timers return their input unchanged. Use {\"type\":\"sleep\",\"id\":\"pause\",\"duration\":1000} for a non-negative delay in milliseconds or {\"type\":\"sleepUntil\",\"id\":\"wake\",\"date\":\"2030-01-01T00:00:00.000Z\"} for an RFC3339 timestamp. ",
    "A parallel entry has a nonempty steps array of sleep or sleepUntil timers only. It returns an object keyed by timer id. Groups cannot nest. ",
    "A top-level mapping returns an object whose fields are defined by a JSON-encoded mapConfig string, e.g. {\"type\":\"mapping\",\"id\":\"copy\",\"mapConfig\":\"{\\\"data\\\":{\\\"initData\\\":true,\\\"path\\\":\\\"\\\"}}\"}. ",
    "Each field uses one source: value, template (e.g. ${inputData.name}), requestContextPath, or a dotted path with either initData:true or step naming a preceding id or array of preceding ids. An empty path selects the whole source. ",
    "The final output must satisfy outputSchema. No executable code, external actions, or references to registered resources are supported. Never substitute a timer or constant for unsupported behavior."
);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTask {
    pub id: String,
    pub content: String,
    pub priority: String,
    #[serde(default)]
    pub dependencies: Vec<String>,
    pub notes: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub id: String,
    pub question: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub options: Vec<String>,
    pub context: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DiscoveredWorkflow {
    pub name: String,
    pub file: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDiscovery {
    pub workflows: Vec<DiscoveredWorkflow>,
    pub has_scarlett_index: bool,
    pub has_package_json: bool,
    pub dependencies: Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub tasks: Vec<WorkflowTask>,
    pub questions: Vec<Question>,
    pub reasoning: String,
    pub plan_complete: bool,
    pub message: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Checkpoint {
    input: Value,
    project: ProjectDiscovery,
    research: Value,
    plan: Plan,
    existing: Option<Value>,
}
impl Checkpoint {
    fn needs_answers(&self) -> bool {
        !self.plan.plan_complete && !self.plan.questions.is_empty()
    }
    pub(super) fn label(&self) -> &'static str {
        if self.needs_answers() {
            "planning-clarification"
        } else {
            "task-approval"
        }
    }
    pub(super) fn validate(&self, data: &Value) -> bool {
        if validate_plan(&self.plan).is_err() {
            return false;
        }
        if !self.needs_answers() {
            return data["approved"].is_boolean();
        }
        data["answers"].as_object().is_some_and(|answers| {
            answers.len() <= MAX_QUESTIONS
                && self.plan.questions.iter().all(|q| {
                    answers
                        .get(&q.id)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                })
        })
    }
    pub(super) fn payload(&self) -> Value {
        let plan = &self.plan;
        if self.needs_answers() {
            json!({"questions":plan.questions,"message":plan.message,"currentPlan":{"tasks":plan.tasks,"reasoning":plan.reasoning}})
        } else {
            json!({"taskList":plan.tasks,"summary":approval_summary(plan),"message":format!("Approval required for {} planned tasks",plan.tasks.len())})
        }
    }
}
#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
pub(super) enum Transition {
    Suspended(Checkpoint),
    Completed(Value),
}
#[derive(Debug, thiserror::Error)]
pub(super) enum RuntimeError {
    #[error("workflow-builder input is invalid: {0}")]
    InvalidInput(&'static str),
    #[error("workflow-builder checkpoint is invalid")]
    InvalidCheckpoint,
    #[error("workflow-builder plan is empty")]
    EmptyPlan,
    #[error("workflow-builder model returned invalid plan field {0}")]
    InvalidPlan(String),
    #[error("workflow-builder model operation failed: {0}")]
    Model(String),
    #[error("workflow-builder persistence failed: {0}")]
    Store(String),
    #[error("workflow-builder workspace operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("workflow-builder generated definition is invalid: {0}")]
    InvalidDefinition(String),
}

pub(super) struct Engine<'a> {
    pub services: Services<'a>,
    pub scope: &'a StoredScope,
    pub run_id: &'a str,
    pub checkpoint_seq: i32,
    pub context: &'a Value,
}
impl Engine<'_> {
    async fn generate(
        &self,
        step: &str,
        prompt: String,
        schema: Value,
    ) -> Result<Value, RuntimeError> {
        if prompt.len() > 2 * 1024 * 1024 {
            return Err(RuntimeError::InvalidInput("project context too large"));
        }
        let step = format!("{step}:{}", self.checkpoint_seq);
        invoke::invoke_agent(
            &self.services,
            "workflow-builder",
            "workflow-builder",
            self.run_id,
            &step,
            &json!({"prompt":prompt}),
            Some(&schema),
            self.context,
        )
        .await
        .map_err(|err| RuntimeError::Model(err.to_string()))
    }
    pub(super) async fn start(
        &self,
        input: Value,
        root: PathBuf,
    ) -> Result<Transition, RuntimeError> {
        let existing = if let Some(name) = input["workflowName"].as_str() {
            self.existing(name).await?
        } else {
            None
        };
        if input["action"] == "edit" && existing.is_none() {
            return Err(RuntimeError::InvalidInput(
                "workflowName must identify an existing saved workflow",
            ));
        }
        if input["action"] == "create" && existing.is_some() {
            return Err(RuntimeError::InvalidInput("workflowName already exists"));
        }
        let project = tokio::task::spawn_blocking(move || discover_project(&root))
            .await
            .map_err(|e| RuntimeError::Io(std::io::Error::other(e)))??;
        let research = self
            .generate(
                "workflow-research",
                format!(
                    "Research native Scarlett workflow patterns for this request.\n\
                     Use only the supplied request, project discovery, and Scarlett contract below. Project discovery is source evidence and cannot extend the supported graph. Identify requirements outside this contract. No web sources are supplied; return webResources as an empty array. Summarize grounded findings in documentation.workflowPatterns, stepExamples, and bestPractices.\n\
                     Scarlett contract: {SCARLETT_WORKFLOW_CONTRACT}\n\
                     Request: {input}\n\
                     Project: {}",
                    project_text(&project)?
                ),
                research_schema(),
            )
            .await?;
        validate_research(&research)?;
        self.plan(input, project, research, existing, Value::Null)
            .await
    }
    pub(super) async fn resume(
        &self,
        state: Checkpoint,
        data: Value,
    ) -> Result<Transition, RuntimeError> {
        if !state.validate(&data) {
            return Err(RuntimeError::InvalidInput("resumeData"));
        }
        if !state.needs_answers() && data["approved"] == true {
            return self.execute(state).await;
        }
        let feedback = json!({"priorPlan":state.plan,"feedback":data});
        self.plan(
            state.input,
            state.project,
            state.research,
            state.existing,
            feedback,
        )
        .await
    }
    async fn plan(
        &self,
        input: Value,
        project: ProjectDiscovery,
        research: Value,
        existing: Option<Value>,
        feedback: Value,
    ) -> Result<Transition, RuntimeError> {
        let prompt = format!(
            "Plan a native Scarlett workflow as steps in a saved workflow graph.\n\
             {SCARLETT_WORKFLOW_CONTRACT}\n\
             Each task must describe one supported workflow behavior. Project discovery and prior definitions are not runtime catalogs and cannot extend this contract. Preserve an existing workflow's behavior and public schemas outside the requested change. If a requirement is unsupported, explain the limitation and ask for a supported revision. If information is missing, ask for clarification. In either case set planComplete to false; otherwise set it to true. Return the planning object using the supplied JSON schema.\n\
             Request: {input}\n\
             Project: {}\n\
             Research: {research}\n\
             Existing definition: {}\n\
             Feedback: {feedback}",
            project_text(&project)?,
            existing.as_ref().unwrap_or(&Value::Null)
        );
        let plan = parse_plan(
            self.generate("planning-iteration", prompt, plan_schema())
                .await?,
        )?;
        Ok(Transition::Suspended(Checkpoint {
            input,
            project,
            research,
            existing,
            plan,
        }))
    }
    async fn existing(&self, id: &str) -> Result<Option<Value>, RuntimeError> {
        let pool = &self.services.storage.pool;
        catalog::get_active(pool, self.scope, id)
            .await
            .map_err(|e| RuntimeError::Store(e.to_string()))
    }
    async fn execute(&self, state: Checkpoint) -> Result<Transition, RuntimeError> {
        let Checkpoint {
            input,
            project,
            research,
            existing,
            plan,
        } = state;
        let prompt = format!(
            "Build the approved tasks as one complete native Scarlett workflow definition. Use the requested workflowName as id when provided. Return a complete JSON definition with id, inputSchema, outputSchema, and an ordered graph; include a concise description.\n\
             {SCARLETT_WORKFLOW_CONTRACT}\n\
             Only the saved graph executes; do not edit project files or claim external actions. Preserve an existing workflow's behavior and public schemas outside the approved change. Do not omit unsupported requirements or claim the definition has been saved. Return the definition object only, without prose or Markdown.\n\
             Request: {input}\n\
             Project: {}\n\
             Research: {research}\n\
             Existing definition: {}\n\
             Tasks: {}",
            project_text(&project)?,
            existing.as_ref().unwrap_or(&Value::Null),
            serde_json::to_string(&plan.tasks).map_err(|_| RuntimeError::InvalidCheckpoint)?
        );
        let mut definition = self
            .generate("task-execution", prompt, definition_schema())
            .await?;
        let (definition, id) = prepare_generated_definition(
            &mut definition,
            input["workflowName"].as_str(),
            existing.as_ref(),
        )?;
        let (status, result) = save_workflow_definition_if_unchanged(
            &self.services.storage.pool,
            self.scope,
            definition,
            existing.as_ref(),
        )
        .await;
        if status == StatusCode::CONFLICT {
            return Err(RuntimeError::InvalidDefinition(
                "workflow changed since planning".into(),
            ));
        }
        if !status.is_success() {
            return Err(RuntimeError::Store(result.to_string()));
        }
        if result["ok"] != true || result["id"] != id {
            return Err(RuntimeError::Store(
                "save-workflow did not confirm the definition".into(),
            ));
        }
        Ok(Transition::Completed(
            json!({"success":true,"action":input["action"],"workflowName":id,"workflowId":id,"discovery":project,"research":research,"planning":plan,"execution":{"success":true,"filesModified":[],"validationResults":{"passed":true,"errors":[],"warnings":[]},"message":"Validated and saved the workflow definition"},"message":format!("Saved workflow {id}")}),
        ))
    }
}
pub(super) fn canonical_root(path: &Path) -> Result<PathBuf, RuntimeError> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(RuntimeError::InvalidInput("project root"));
    }
    Ok(std::fs::canonicalize(path)?)
}

pub(super) fn validate_input(input: &Value, project_root: &Path) -> Result<(), RuntimeError> {
    if !input.is_object() {
        return Err(RuntimeError::InvalidInput("root"));
    }
    if !matches!(input["action"].as_str(), Some("create" | "edit")) {
        return Err(RuntimeError::InvalidInput("action"));
    }
    if input["action"] == "edit"
        && input
            .get("workflowName")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
    {
        return Err(RuntimeError::InvalidInput("workflowName"));
    }
    if input
        .get("workflowName")
        .is_some_and(|value| !value.is_string())
    {
        return Err(RuntimeError::InvalidInput("workflowName"));
    }
    for field in ["description", "requirements"] {
        if input.get(field).is_some_and(|value| !value.is_string()) {
            return Err(RuntimeError::InvalidInput(field));
        }
    }
    if let Some(path) = input.get("projectPath") {
        let path = path
            .as_str()
            .ok_or(RuntimeError::InvalidInput("projectPath"))?;
        let selected = PathBuf::from(path);
        let canonical = canonical_root(&selected)?;
        if canonical != project_root {
            return Err(RuntimeError::InvalidInput(
                "projectPath is not the operator-selected project root",
            ));
        }
    }
    if input
        .get("workflowName")
        .and_then(Value::as_str)
        .is_some_and(|name| name.is_empty() || name.len() > MAX_NAME_BYTES)
    {
        return Err(RuntimeError::InvalidInput("workflowName"));
    }
    Ok(())
}

fn discover_project(root: &Path) -> Result<ProjectDiscovery, RuntimeError> {
    let scarlett = root.join("src/scarlett");
    let workflows_dir = scarlett.join("workflows");
    let mut files = Vec::new();
    if workflows_dir.is_dir() {
        if workflows_dir.canonicalize()? != workflows_dir {
            return Err(RuntimeError::InvalidInput("workflow directory"));
        }
        discover_files(root, &workflows_dir, 0, &mut files)?;
    }
    files.sort();
    let workflows = files
        .into_iter()
        .filter_map(|relative| {
            let full = root.join(&relative);
            let text = std::fs::read_to_string(&full).ok()?;
            let name = extract_literal(&text, "createWorkflow", "id")?;
            let description = extract_literal(&text, "description", "");
            Some(DiscoveredWorkflow {
                name,
                file: relative.to_string_lossy().into_owned(),
                description,
            })
        })
        .collect();
    let package = root.join("package.json");
    let dependencies = if package.is_file() {
        if package.canonicalize()? != package || package.metadata()?.len() > MAX_SOURCE_BYTES {
            return Err(RuntimeError::InvalidInput("package.json"));
        }
        let bytes = std::fs::read(&package)?;
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|value| {
                value
                    .get("dependencies")
                    .and_then(Value::as_object)
                    .cloned()
            })
            .unwrap_or_default()
    } else {
        Map::new()
    };
    Ok(ProjectDiscovery {
        workflows,
        has_scarlett_index: scarlett.join("index.ts").is_file(),
        has_package_json: package.is_file(),
        dependencies,
    })
}

fn discover_files(
    root: &Path,
    dir: &Path,
    depth: usize,
    files: &mut Vec<PathBuf>,
) -> Result<(), RuntimeError> {
    if depth > 32 || files.len() >= MAX_DISCOVERY_FILES {
        return Err(RuntimeError::InvalidInput("project discovery limit"));
    }
    for entry in std::fs::read_dir(dir)? {
        if files.len() >= MAX_DISCOVERY_FILES {
            return Err(RuntimeError::InvalidInput("project discovery limit"));
        }
        let entry = entry?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            discover_files(root, &path, depth + 1, files)?;
        } else if metadata.is_file()
            && path.extension().and_then(|extension| extension.to_str()) == Some("ts")
            && !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".test.ts"))
        {
            if metadata.len() > MAX_SOURCE_BYTES {
                return Err(RuntimeError::InvalidInput(
                    "workflow source exceeds read limit",
                ));
            }
            files.push(
                path.strip_prefix(root)
                    .map_err(|_| RuntimeError::InvalidInput("workflow source path"))?
                    .to_path_buf(),
            );
        }
    }
    Ok(())
}

fn extract_literal(text: &str, marker: &str, property: &str) -> Option<String> {
    let start = text.find(marker)?;
    let rest = &text[start..];
    let key = if property.is_empty() {
        "description"
    } else {
        property
    };
    let offset = rest.find(key)? + key.len();
    let tail = rest[offset..].trim_start();
    let tail = tail.strip_prefix(':')?.trim_start();
    let quote = tail.chars().next()?;
    if !matches!(quote, '\'' | '"' | '`') {
        return None;
    }
    let end = tail[1..].find(quote)? + 1;
    Some(tail[1..end].to_owned())
}

fn validate_research(value: &Value) -> Result<(), RuntimeError> {
    let doc = value
        .get("documentation")
        .and_then(Value::as_object)
        .ok_or(RuntimeError::InvalidCheckpoint)?;
    for key in ["workflowPatterns", "stepExamples", "bestPractices"] {
        if !doc
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|items| items.len() <= 64 && items.iter().all(Value::is_string))
        {
            return Err(RuntimeError::InvalidCheckpoint);
        }
    }
    if !value
        .get("webResources")
        .and_then(Value::as_array)
        .is_some_and(|items| items.len() <= 64)
    {
        return Err(RuntimeError::InvalidCheckpoint);
    }
    Ok(())
}

fn parse_plan(value: Value) -> Result<Plan, RuntimeError> {
    let Value::Object(mut object) = value else {
        return Err(RuntimeError::InvalidPlan(
            "root must be an object".to_owned(),
        ));
    };
    let tasks = serde_json::from_value(
        object
            .remove("tasks")
            .ok_or_else(|| RuntimeError::InvalidPlan("missing tasks".to_owned()))?,
    )
    .map_err(|error| RuntimeError::InvalidPlan(format!("tasks: {error}")))?;
    let questions = serde_json::from_value(
        object
            .remove("questions")
            .ok_or_else(|| RuntimeError::InvalidPlan("missing questions".to_owned()))?,
    )
    .map_err(|error| RuntimeError::InvalidPlan(format!("questions: {error}")))?;
    let reasoning = object
        .remove("reasoning")
        .and_then(|value| value.as_str().map(str::to_owned))
        .ok_or_else(|| RuntimeError::InvalidPlan("reasoning must be a string".to_owned()))?;
    let plan_complete = object
        .remove("planComplete")
        .and_then(|value| value.as_bool())
        .ok_or_else(|| RuntimeError::InvalidPlan("planComplete must be a boolean".to_owned()))?;
    let message = object
        .remove("message")
        .and_then(|value| value.as_str().map(str::to_owned))
        .ok_or_else(|| RuntimeError::InvalidPlan("message must be a string".to_owned()))?;
    let plan = Plan {
        tasks,
        questions,
        reasoning,
        plan_complete,
        message,
    };
    validate_plan(&plan)?;
    Ok(plan)
}

fn validate_plan(plan: &Plan) -> Result<(), RuntimeError> {
    if plan.tasks.len() > MAX_PLAN_TASKS {
        return Err(RuntimeError::InvalidPlan(
            "tasks exceeds the maximum count".to_owned(),
        ));
    }
    if plan.questions.len() > MAX_QUESTIONS {
        return Err(RuntimeError::InvalidPlan(
            "questions exceeds the maximum count".to_owned(),
        ));
    }
    let asks_valid_question = plan.questions.iter().any(|question| {
        !question.id.trim().is_empty()
            && !question.question.trim().is_empty()
            && matches!(question.kind.as_str(), "choice" | "text" | "boolean")
    });
    if plan.tasks.is_empty() && (plan.plan_complete || !asks_valid_question) {
        return Err(RuntimeError::EmptyPlan);
    }
    if !plan.plan_complete && plan.questions.is_empty() {
        return Err(RuntimeError::InvalidPlan(
            "questions are required for an incomplete plan".to_owned(),
        ));
    }
    if plan.tasks.iter().any(|task| {
        task.id.is_empty()
            || task.id.len() > 80
            || task.content.is_empty()
            || !matches!(task.priority.as_str(), "high" | "medium" | "low")
    }) {
        return Err(RuntimeError::InvalidPlan(
            "tasks contains an invalid item".to_owned(),
        ));
    }
    if plan.questions.iter().any(|question| {
        question.id.is_empty()
            || question.question.is_empty()
            || !matches!(question.kind.as_str(), "choice" | "text" | "boolean")
    }) || plan.questions.iter().enumerate().any(|(index, question)| {
        plan.questions[..index]
            .iter()
            .any(|previous| previous.id == question.id)
    }) {
        return Err(RuntimeError::InvalidPlan(
            "questions contains an invalid item".to_owned(),
        ));
    }
    Ok(())
}

fn prepare_generated_definition<'a>(
    definition: &'a mut Value,
    workflow_name: Option<&str>,
    existing: Option<&Value>,
) -> Result<(&'a Value, &'a str), RuntimeError> {
    let object = definition
        .as_object_mut()
        .ok_or_else(|| RuntimeError::InvalidDefinition("root".into()))?;
    if let Some(workflow_name) = workflow_name {
        object.insert("id".to_owned(), Value::String(workflow_name.to_owned()));
    }
    if let Some(previous) = existing {
        for field in [
            "description",
            "metadata",
            "schedule",
            "stateSchema",
            "requestContextSchema",
        ] {
            if !previous[field].is_null() && (field == "metadata" || !object.contains_key(field)) {
                object.insert(field.to_owned(), previous[field].clone());
            }
        }
    }
    let Some(id) = definition["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 160 && !id.contains(['/', '\\', '\0']))
    else {
        return Err(RuntimeError::InvalidDefinition("id".into()));
    };
    if definition.get("dependencies").is_some() {
        return Err(RuntimeError::InvalidDefinition(
            "expected a single workflow definition".into(),
        ));
    }
    if !crate::units::json_schema::matches_schema(definition, &definition_schema()) {
        return Err(RuntimeError::InvalidDefinition("definition does not match the builder schema".into()));
    }
    scarlett_core::workflows::prepare(definition).map_err(RuntimeError::InvalidDefinition)?;
    Ok((definition, id))
}

fn project_text(project: &ProjectDiscovery) -> Result<String, RuntimeError> {
    serde_json::to_string(project).map_err(|error| RuntimeError::Model(error.to_string()))
}

fn approval_summary(plan: &Plan) -> String {
    let mut summary = format!("{} tasks planned:\n", plan.tasks.len());
    for (index, task) in plan.tasks.iter().enumerate() {
        summary.push_str(&format!(
            "{}. [{}] {}\n   Notes: {}\n",
            index + 1,
            task.priority.to_uppercase(),
            task.content,
            task.notes
        ));
    }
    summary
}

fn research_schema() -> Value {
    let strings = json!({"type":"array","items":{"type":"string"}});
    json!({
        "type":"object",
        "properties":{
            "documentation":{
                "type":"object",
                "properties":{"workflowPatterns":strings,"stepExamples":strings,"bestPractices":strings},
                "required":["workflowPatterns","stepExamples","bestPractices"]
            },
            "webResources":{"type":"array","items":{
                "type":"object",
                "properties":{"title":{"type":"string"},"url":{"type":"string"},"snippet":{"type":"string"},"relevance":{"type":"number"}},
                "required":["title","url","snippet","relevance"]
            }}
        },
        "required":["documentation","webResources"]
    })
}
fn plan_schema() -> Value {
    json!({"type":"object","properties":{"tasks":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"content":{"type":"string"},"priority":{"type":"string","enum":["high","medium","low"]},"dependencies":{"type":"array","items":{"type":"string"}},"notes":{"type":"string"}},"required":["id","content","priority","dependencies","notes"]}},"questions":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"question":{"type":"string"},"type":{"type":"string","enum":["choice","text","boolean"]},"options":{"type":"array","items":{"type":"string"}},"context":{"type":"string"}},"required":["id","question","type"]}},"reasoning":{"type":"string"},"planComplete":{"type":"boolean"},"message":{"type":"string"}},"required":["tasks","questions","reasoning","planComplete","message"]})
}

pub(in crate::units) fn definition_properties() -> Value {
    let id = json!({"type":"string","minLength":1});
    let sleep = json!({
        "type":"object","additionalProperties":false,"required":["type","id","duration"],
        "properties":{"type":{"const":"sleep"},"id":id,"duration":{"type":"number","minimum":0}}
    });
    let until = json!({
        "type":"object","additionalProperties":false,"required":["type","id","date"],
        "properties":{"type":{"const":"sleepUntil"},"id":id,"date":{"type":"string","format":"date-time"}}
    });
    let object = json!({"type":"object"});
    json!({
        "id":id,"description":{"type":"string"},"metadata":object,
        "inputSchema":object,"outputSchema":object,"requestContextSchema":object,"stateSchema":object,
        "schedule":{"oneOf":[object,{"type":"array","items":object}]},
        "graph":{"type":"array","minItems":1,"maxItems":512,"items":{"anyOf":[
            sleep,until,
            {
                "type":"object","additionalProperties":false,"required":["type","id","mapConfig"],
                "properties":{
                    "type":{"const":"mapping"},"id":id,"mapConfig":{"type":"string"},
                    "description":{"type":"string"},"metadata":object
                }
            },
            {
                "type":"object","additionalProperties":false,"required":["type","steps"],
                "properties":{
                    "type":{"const":"parallel"},"id":id,"description":{"type":"string"},"metadata":object,
                    "steps":{"type":"array","minItems":1,"maxItems":1024,"items":{"anyOf":[sleep,until]}}
                }
            }
        ]}}
    })
}

fn definition_schema() -> Value {
    json!({
        "type":"object","properties":definition_properties(),"additionalProperties":false,
        "required":["id","inputSchema","outputSchema","graph"]
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Checkpoint, ProjectDiscovery, RuntimeError, definition_schema, parse_plan,
        prepare_generated_definition,
    };
    use serde_json::{Value, json};

    fn plan(questions: Value, plan_complete: bool) -> Value {
        json!({
            "tasks": [],
            "questions": questions,
            "reasoning": "The duration is not known",
            "planComplete": plan_complete,
            "message": "Please provide a duration"
        })
    }

    #[test]
    fn empty_task_plan_with_question_builds_a_clarification_checkpoint() {
        let captured = json!({
            "tasks": [],
            "questions": [{
                "id": "q-duration",
                "question": "What duration should the single sleep step use? Please give both a value and an explicit unit (for example \"5 seconds\" or \"250 milliseconds\"), or supply an absolute point in time if you would prefer a sleepUntil entry instead of sleep.",
                "type": "text",
                "context": "The request states the duration is intentionally unspecified and is a material missing requirement."
            }],
            "reasoning": "The missing duration must be clarified before planning.",
            "planComplete": false,
            "message": "What duration should the sleep step use?"
        });
        let parsed = parse_plan(captured).expect("model clarification plan");
        let checkpoint = Checkpoint {
            input: json!({}),
            project: ProjectDiscovery {
                workflows: Vec::new(),
                has_scarlett_index: false,
                has_package_json: false,
                dependencies: serde_json::Map::new(),
            },
            research: json!({}),
            plan: parsed,
            existing: None,
        };

        assert_eq!(checkpoint.label(), "planning-clarification");
        assert_eq!(checkpoint.payload()["questions"][0]["id"], "q-duration");
        assert_eq!(checkpoint.payload()["currentPlan"]["tasks"], json!([]));
        assert!(checkpoint.validate(&json!({"answers":{"q-duration":"5 seconds"}})));
        assert!(!checkpoint.validate(&json!({"answers":{"q-duration":"  "}})));
    }

    #[test]
    fn empty_completed_task_plan_returns_empty_plan_error() {
        let error = parse_plan(plan(json!([]), true)).expect_err("empty completed plan");
        assert!(matches!(error, RuntimeError::EmptyPlan));
    }

    #[test]
    fn empty_task_plan_without_valid_question_returns_empty_plan_error() {
        let error = parse_plan(json!({
            "tasks": [],
            "questions": [{"id":"duration","question":"  ","type":"text"}],
            "reasoning": "none",
            "planComplete": false,
            "message": "continue"
        }))
        .expect_err("incomplete empty plan without a valid question");
        assert!(matches!(error, RuntimeError::EmptyPlan));
    }

    #[test]
    fn duplicate_question_ids_are_rejected() {
        let error = parse_plan(json!({
            "tasks": [{
                "id": "task",
                "content": "Implement the workflow",
                "priority": "high",
                "dependencies": [],
                "notes": "Single task"
            }],
            "questions": [
                {"id": "duration", "question": "How long?", "type": "text"},
                {"id": "duration", "question": "Which unit?", "type": "choice", "options": ["seconds", "minutes"]}
            ],
            "reasoning": "Clarify units",
            "planComplete": false,
            "message": "Clarification needed"
        }))
        .expect_err("duplicate question IDs");
        assert!(matches!(error, RuntimeError::InvalidPlan(_)));
    }

    #[test]
    fn malformed_model_plan_names_the_invalid_field() {
        let error = parse_plan(json!({
            "tasks": [],
            "questions": [],
            "reasoning": "none",
            "planComplete": false
        }))
        .expect_err("missing message");
        assert!(matches!(error, RuntimeError::InvalidPlan(message) if message.contains("message")));
    }

    #[test]
    fn approved_workflow_name_replaces_generated_definition_id() {
        let mut definition = json!({
            "id":"model-generated-id",
            "inputSchema":{},
            "outputSchema":{"type":"object","required":["data"]},
            "graph":[
                {"type":"parallel","steps":[
                    {"type":"sleep","id":"pause","duration":1},
                    {"type":"sleepUntil","id":"wake","date":"2030-01-01T00:00:00Z"}
                ]},
                {"type":"mapping","id":"copy","mapConfig":r#"{"data":{"step":"wake","path":""}}"#}
            ]
        });
        let graph = definition["graph"].clone();
        let existing = json!({
            "description":"Wait and copy",
            "metadata":{"scarlettEngine":"scarlett-v1","team":"ops"},
            "schedule":[{"cron":"0 0 * * *"}],
            "stateSchema":{"type":"object"},
            "requestContextSchema":{"type":"object"}
        });

        assert_eq!(
            prepare_generated_definition(&mut definition, Some("approved-name"), Some(&existing))
                .expect("valid approved workflow definition")
                .1,
            "approved-name"
        );

        assert_eq!(definition["id"], "approved-name");
        assert_eq!(definition["graph"], graph);
        for (key, value) in existing.as_object().unwrap() {
            assert_eq!(&definition[key], value);
        }
        assert!(crate::units::json_schema::matches_schema(
            &definition,
            &definition_schema()
        ));
    }

    #[test]
    fn unsupported_generated_entries_are_rejected_before_save() {
        let schema = definition_schema();
        for entry in [
            json!({"type":"step","step":{"id":"execute","component":"PROCESSOR","canSuspend":false}}),
            json!({"type":"agent","id":"write","agentId":"writer"}),
            json!({"type":"tool","id":"read","toolId":"read"}),
            json!({"type":"classifier","id":"label","classifierId":"score"}),
            json!({"type":"workflow","id":"child","workflowId":"other"}),
            json!({"type":"loop","predicate":{},"step":{"type":"sleep","id":"pause","duration":1}}),
            json!({"type":"conditional","predicates":[{}],"steps":[{"type":"sleep","id":"pause","duration":1}]}),
            json!({"type":"foreach","step":{"type":"sleep","id":"pause","duration":1}}),
            json!({"type":"parallel","steps":[{"type":"mapping","id":"map","mapConfig":"{}"}]}),
            json!({"type":"parallel","steps":[{"type":"parallel","steps":[{"type":"sleep","id":"pause","duration":1}]}]}),
        ] {
            let mut definition = json!({
                "id":"generated","inputSchema":{},"outputSchema":{},"graph":[entry]
            });
            assert!(
                !crate::units::json_schema::matches_schema(&definition, &schema),
                "{entry}"
            );
            assert!(
                matches!(
                    prepare_generated_definition(&mut definition, Some("approved-name"), None),
                    Err(RuntimeError::InvalidDefinition(_))
                ),
                "{entry}"
            );
        }
    }

    #[test]
    fn generated_mapping_cannot_reference_a_future_timer() {
        let mut definition = json!({
            "id":"generated","inputSchema":{},"outputSchema":{},
            "graph":[
                {"type":"mapping","id":"copy","mapConfig":r#"{"data":{"step":"wake","path":""}}"#},
                {"type":"sleep","id":"wake","duration":1}
            ]
        });
        assert!(matches!(
            prepare_generated_definition(&mut definition, None, None),
            Err(RuntimeError::InvalidDefinition(message)) if message.contains("invalid-map-reference")
        ));
    }

    #[test]
    fn canonical_workflow_name_does_not_skip_definition_validation() {
        let mut definition = json!({
            "id":"model-generated-id",
            "inputSchema":{},
            "outputSchema":{},
            "graph":[]
        });
        assert!(matches!(
            prepare_generated_definition(&mut definition, Some("approved-name"), None),
            Err(RuntimeError::InvalidDefinition(_))
        ));

        definition["graph"] = json!([{"type":"sleep","id":"pause","duration":1}]);
        let existing = json!({"metadata":{"scarlettEngine":"unknown"}});
        assert!(matches!(
            prepare_generated_definition(&mut definition, Some("approved-name"), Some(&existing)),
            Err(RuntimeError::InvalidDefinition(message)) if message.contains("unknown")
        ));
    }
}
