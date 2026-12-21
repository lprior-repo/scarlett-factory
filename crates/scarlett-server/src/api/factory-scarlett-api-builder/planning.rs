use super::super::{
    factory_scarlett_api_stored_extra as store, factory_scarlett_api_workflows::dynamic::Services,
    factory_workflow_dynamic_invoke as invoke, factory_workflow_live_catalog as catalog,
};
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
const SCARLETT_WORKFLOW_CONTRACT: &str = concat!(
    "A persisted Scarlett workflow is a JSON-safe definition with id, inputSchema, outputSchema, and an ordered graph. ",
    "Executable graph entries are agent, tool, mapping, nested workflow, parallel, conditional, loop, foreach, sleep, and sleepUntil. Classifier entries are not executable by Scarlett's native workflow runtime. ",
    "Agent steps consume an object with a string prompt; resource references require registered agent, tool, or workflow IDs and their real schemas. ",
    "Mappings are top-level and declarative; conditional and loop predicates use the declarative predicate format. ",
    "Adjacent step schemas must compose, and the final step output must satisfy outputSchema. ",
    "Project files and package metadata are not proof that a runtime resource is registered. ",
    "Closures, callbacks, JavaScript expressions, and arbitrary function-form mappings or predicates are not persistable."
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
    #[error("workflow-builder model operation failed: {0}")]
    Model(String),
    #[error("workflow-builder persistence failed: {0}")]
    Store(String),
    #[error("workflow-builder workspace operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("workflow-builder generated definition is invalid: {0}")]
    InvalidDefinition(&'static str),
}

pub(super) struct Engine<'a> {
    pub services: Services<'a>,
    pub run_id: &'a str,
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
        invoke::invoke_agent(
            &self.services,
            "workflow-builder",
            "workflow-builder",
            self.run_id,
            step,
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
                     Use only the supplied request, project discovery, and Scarlett contract below; do not assume undocumented APIs, external documentation, network access, or available resources. Project discovery is source evidence, not a runtime resource catalog, so do not invent resource IDs or schemas. No web sources are supplied; return webResources as an empty array. Summarize grounded findings in documentation.workflowPatterns, stepExamples, and bestPractices.\n\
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
             Each task must describe one workflow behavior; do not plan source edits, package installations, or external operations. Project discovery and prior definitions are not runtime catalogs: only use agent, tool, or nested-workflow IDs and schemas established by the supplied evidence. If a required resource or detail is missing, ask a question rather than inventing it. Preserve an existing workflow's behavior and public schemas outside the requested change. Ask questions for other material missing information; otherwise set planComplete to true. Return the planning object using the supplied JSON schema.\n\
             Request: {input}\n\
             Project: {}\n\
             Research: {research}\n\
             Existing definition: {}\n\
             Feedback: {feedback}",
            project_text(&project)?,
            existing.as_ref().unwrap_or(&Value::Null)
        );
        let plan: Plan = serde_json::from_value(
            self.generate("planning-iteration", prompt, plan_schema())
                .await?,
        )
        .map_err(|_| RuntimeError::InvalidCheckpoint)?;
        validate_plan(&plan)?;
        if !plan.plan_complete && plan.questions.is_empty() {
            return Err(RuntimeError::InvalidCheckpoint);
        }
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
        store::ensure_tables(pool, &self.services.readiness)
            .await
            .map_err(|e| RuntimeError::Store(e.to_string()))?;
        catalog::get_active(pool, id)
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
             Only the saved graph executes; do not edit project files or claim external actions. Use resource IDs and schemas only when established by the supplied evidence, and never invent them. Preserve an existing workflow's behavior and public schemas outside the approved change. Return the definition object only, without prose or Markdown.\n\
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
        validate_definition(&definition)?;
        if input["workflowName"].is_string() && definition["id"] != input["workflowName"] {
            return Err(RuntimeError::InvalidDefinition("workflow id changed"));
        }
        if let Some(previous) = &existing {
            for field in [
                "metadata",
                "schedule",
                "stateSchema",
                "requestContextSchema",
            ] {
                if !previous[field].is_null()
                    && (field == "metadata" || definition.get(field).is_none())
                {
                    definition[field] = previous[field].clone();
                }
            }
        }
        let id = definition["id"]
            .as_str()
            .ok_or(RuntimeError::InvalidDefinition("id"))?;
        if self.existing(id).await? != existing {
            return Err(RuntimeError::InvalidDefinition(
                "workflow changed since planning",
            ));
        }
        let result = invoke::invoke_tool(
            self.services.storage,
            self.services.readiness.clone(),
            "save-workflow",
            &definition,
            self.services.headers,
        )
        .await
        .map_err(|e| RuntimeError::Store(e.to_string()))?;
        if result["ok"] != true || result["id"] != id {
            return Err(RuntimeError::Store(
                "save-workflow did not confirm the definition".into(),
            ));
        }
        let saved = self
            .existing(id)
            .await?
            .ok_or_else(|| RuntimeError::Store("saved workflow missing".into()))?;
        for (key, value) in definition
            .as_object()
            .ok_or(RuntimeError::InvalidDefinition("root"))?
        {
            if saved.get(key) != Some(value) {
                return Err(RuntimeError::Store(format!(
                    "saved workflow differs at {key}"
                )));
            }
        }
        Ok(Transition::Completed(
            json!({"success":true,"action":input["action"],"workflowName":id,"workflowId":id,"discovery":project,"research":research,"planning":plan,"execution":{"success":true,"filesModified":[],"validationResults":{"passed":true,"errors":[],"warnings":[]},"message":"Saved and verified the workflow definition"},"message":format!("Saved workflow {id}")}),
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

fn validate_plan(plan: &Plan) -> Result<(), RuntimeError> {
    if plan.tasks.is_empty()
        || plan.tasks.len() > MAX_PLAN_TASKS
        || plan.questions.len() > MAX_QUESTIONS
    {
        return Err(RuntimeError::InvalidCheckpoint);
    }
    if plan.tasks.iter().any(|task| {
        task.id.is_empty()
            || task.id.len() > 80
            || task.content.is_empty()
            || !matches!(task.priority.as_str(), "high" | "medium" | "low")
    }) {
        return Err(RuntimeError::InvalidCheckpoint);
    }
    if plan.questions.iter().any(|question| {
        question.id.is_empty()
            || question.question.is_empty()
            || !matches!(question.kind.as_str(), "choice" | "text" | "boolean")
    }) {
        return Err(RuntimeError::InvalidCheckpoint);
    }
    Ok(())
}

fn validate_definition(definition: &Value) -> Result<(), RuntimeError> {
    if !definition.is_object() {
        return Err(RuntimeError::InvalidDefinition("root"));
    }
    let id = definition
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 160)
        .ok_or(RuntimeError::InvalidDefinition("id"))?;
    if id.contains(['/', '\\', '\0'])
        || !definition.get("inputSchema").is_some_and(Value::is_object)
        || !definition.get("outputSchema").is_some_and(Value::is_object)
        || !definition
            .get("graph")
            .and_then(Value::as_array)
            .is_some_and(|graph| !graph.is_empty() && graph.len() <= 256)
    {
        return Err(RuntimeError::InvalidDefinition(
            "workflow definition fields",
        ));
    }
    let issues = scarlett_core::contracts::workflow_structure::validate_workflow_structure(
        id,
        definition["graph"]
            .as_array()
            .ok_or(RuntimeError::InvalidDefinition("graph"))?,
    );
    if !issues.is_empty() {
        return Err(RuntimeError::InvalidDefinition("graph structure"));
    }
    Ok(())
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
fn definition_schema() -> Value {
    json!({"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"graph":{"type":"array","items":{"type":"object"}}},"required":["id","inputSchema","outputSchema","graph"]})
}
