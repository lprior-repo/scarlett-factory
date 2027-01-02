use std::sync::Arc;

use regex::Regex;
use scarlett_runtime::api_runs::{
    self, EventSource, ItemBody, PgEventSource, RunStatus, Scope as RunScope, StreamPageRequest,
};
use scarlett_runtime::turn::FactoryError;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::units::run_api::artifacts::ports::RunId;
use crate::units::run_api::sessions::Ulid as SessionUlid;
use crate::units::run_api_sandboxes::{
    ProviderPort, RunPort, RunProjection, RunSandboxInstance, SandboxHandle,
};
use crate::units::run_api_sandboxes_production::DatabasePorts;
use crate::units::contract::ProjectScope;

pub(in crate::units) const READ_FILE: &str = "read_file";
pub(in crate::units) const GREP: &str = "grep";
pub(in crate::units) const GLOB: &str = "glob";
pub(in crate::units) const RUN_GET: &str = "scarlett_run_get";
pub(in crate::units) const RUN_EVENTS: &str = "scarlett_run_events";

const READ_TOOLS: [&str; 5] = [READ_FILE, GREP, GLOB, RUN_GET, RUN_EVENTS];
const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
const MAX_LIST_DEPTH: usize = 32;
const MAX_LIST_FILES: usize = 256;
const MAX_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 20_000;
const MAX_EVENT_PAGE: usize = 200;
const MAX_EVENT_SCAN: usize = 1000;

pub(in crate::units) fn is_read_tool(name: &str) -> bool {
    READ_TOOLS.contains(&name)
}

pub(in crate::units) fn schemas() -> Vec<Value> {
    vec![
        json!({
            "type":"function",
            "function":{
                "name":READ_FILE,
                "description":"Read a UTF-8 text file from the run's sandbox working directory. Paths are relative to that directory.",
                "parameters":{"type":"object","properties":{
                    "path":{"type":"string","description":"File path relative to the sandbox working directory."},
                    "offset":{"type":"integer","minimum":0,"description":"Optional zero-based line offset."},
                    "limit":{"type":"integer","minimum":1,"description":"Optional maximum number of lines to return."}
                },"required":["path"],"additionalProperties":false}
            }
        }),
        json!({
            "type":"function",
            "function":{
                "name":GREP,
                "description":"Search files in the run's sandbox working directory with a regular expression. Returns matching file paths, line numbers and lines.",
                "parameters":{"type":"object","properties":{
                    "pattern":{"type":"string","description":"Rust regular expression to search for."},
                    "path":{"type":"string","description":"Optional directory to search, relative to the sandbox working directory."}
                },"required":["pattern"],"additionalProperties":false}
            }
        }),
        json!({
            "type":"function",
            "function":{
                "name":GLOB,
                "description":"List files in the run's sandbox working directory whose paths match a glob pattern such as **/*.rs.",
                "parameters":{"type":"object","properties":{
                    "pattern":{"type":"string","description":"Glob pattern matched against paths relative to the sandbox working directory."}
                },"required":["pattern"],"additionalProperties":false}
            }
        }),
        json!({
            "type":"function",
            "function":{
                "name":RUN_GET,
                "description":"Read-only inspection of a Scarlett run: returns its summary, projection, and pending questions without mutating state.",
                "parameters":{"type":"object","properties":{
                    "run_id":{"type":"string","description":"ID of the run to inspect."}
                },"required":["run_id"],"additionalProperties":false}
            }
        }),
        json!({
            "type":"function",
            "function":{
                "name":RUN_EVENTS,
                "description":"List, inspect, or search stored events for a Scarlett run.",
                "parameters":{"type":"object","properties":{
                    "action":{"type":"string","enum":["list","details","search"]},
                    "run_id":{"type":"string"},
                    "event_types":{"type":"array","items":{"type":"string"}},
                    "categories":{"type":"array","items":{"type":"string"}},
                    "direction":{"type":"string","enum":["asc","desc"]},
                    "created_after":{"type":"string"},
                    "created_before":{"type":"string"},
                    "first":{"type":"integer","minimum":1,"maximum":200},
                    "after":{"type":"integer","minimum":0},
                    "event_ids":{"type":"array","items":{"type":"string"}},
                    "offset":{"type":"integer","minimum":0},
                    "limit":{"type":"integer","minimum":1,"maximum":200},
                    "max_content_length":{"type":"integer","minimum":1},
                    "query":{"type":"string"}
                },"required":["action","run_id"],"additionalProperties":false}
            }
        }),
    ]
}

#[derive(Clone)]
pub(in crate::units) struct ReadOnlyRunTools {
    pool: PgPool,
    scope: ProjectScope,
    run: Uuid,
    run_key: String,
    sandbox: Option<Arc<dyn SandboxHandle>>,
}

impl ReadOnlyRunTools {
    #[cfg(test)]
    fn for_test(pool: PgPool, scope: ProjectScope, run: Uuid) -> Self {
        Self {
            pool,
            scope,
            run,
            run_key: api_runs::uuid_to_ulid(run).to_string(),
            sandbox: None,
        }
    }

    pub(in crate::units) async fn attach(
        pool: PgPool,
        org: &str,
        project: &str,
        run: SessionUlid,
    ) -> Result<Self, String> {
        let run = run
            .as_str()
            .parse::<ulid::Ulid>()
            .map_err(|_| "Scarlett session run id is not a valid ULID".to_owned())
            .map(api_runs::ulid_to_uuid)?;
        let project_id = Uuid::parse_str(project)
            .map_err(|_| "run project id is not a valid UUID".to_owned())?;
        let scope = ProjectScope::new(org, project_id);
        let run_id = RunId::parse(&api_runs::uuid_to_ulid(run).to_string())
            .map_err(|error| error.to_string())?;
        let ports = DatabasePorts::new(pool.clone());
        let RunProjection { sandbox, .. } = ports
            .load_projection(&scope, run_id)
            .await
            .map_err(|error| error.to_string())?;
        let sandbox = match sandbox {
            Some(record) => Some(attach_sandbox(&ports, &scope, run_id, &record).await?),
            None => None,
        };
        Ok(Self {
            pool,
            scope,
            run,
            run_key: api_runs::uuid_to_ulid(run).to_string(),
            sandbox,
        })
    }

    fn run_scope(&self) -> Result<RunScope, FactoryError> {
        RunScope::new(self.scope.org_id(), self.scope.project_id().to_string())
            .map_err(|error| FactoryError::new(error.to_string()))
    }

    fn owning_run(&self, args: &Value) -> Result<(), Value> {
        let requested = args["run_id"].as_str().unwrap_or_default().trim();
        if requested.is_empty() {
            return Err(tool_error("run_id is required"));
        }
        let matches = requested == self.run_key
            || requested == self.run.to_string()
            || Uuid::parse_str(requested).is_ok_and(|id| id == self.run)
            || requested
                .parse::<ulid::Ulid>()
                .is_ok_and(|id| api_runs::ulid_to_uuid(id) == self.run);
        if matches {
            Ok(())
        } else {
            Err(tool_error(
                "this read-only session can only inspect its own run",
            ))
        }
    }

    pub(in crate::units) async fn run(
        &mut self,
        name: &str,
        args: &Value,
    ) -> Result<Value, FactoryError> {
        match name {
            READ_FILE => self.read_file(args).await,
            GREP => self.grep(args).await,
            GLOB => self.glob(args).await,
            RUN_GET => self.run_get(args).await,
            RUN_EVENTS => self.run_events(args).await,
            _ => Ok(tool_error(
                "tool is denied by tool access policy: this session is read-only",
            )),
        }
    }

    fn sandbox(&self) -> Result<&Arc<dyn SandboxHandle>, Value> {
        self.sandbox
            .as_ref()
            .ok_or_else(|| tool_error("this run has no sandbox available"))
    }

    async fn read_file(&self, args: &Value) -> Result<Value, FactoryError> {
        let path = args["path"].as_str().unwrap_or_default();
        if path.trim().is_empty() {
            return Ok(tool_error("path is required"));
        }
        let sandbox = match self.sandbox() {
            Ok(sandbox) => sandbox,
            Err(error) => return Ok(error),
        };
        let bytes = match sandbox.download(path).await {
            Ok(bytes) => bytes,
            Err(error) => return Ok(tool_error(format!("could not read {path}: {error}"))),
        };
        if bytes.len() > MAX_FILE_BYTES {
            return Ok(tool_error(format!(
                "file is larger than the {MAX_FILE_BYTES} byte read limit"
            )));
        }
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => return Ok(tool_error("file is not valid UTF-8 text")),
        };
        let lines: Vec<&str> = text.lines().collect();
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = args["limit"]
            .as_u64()
            .map(|limit| limit as usize)
            .unwrap_or(lines.len());
        let selected: Vec<&str> = lines
            .iter()
            .skip(offset)
            .take(limit.min(lines.len()))
            .copied()
            .collect();
        Ok(json!({
            "path":path,
            "offset":offset,
            "total_lines":lines.len(),
            "content":selected.join("\n"),
        }))
    }

    async fn list_files(&self, directory: &str) -> Result<Vec<String>, Value> {
        let sandbox = self.sandbox()?;
        let entries = sandbox
            .list_dir(directory, MAX_LIST_DEPTH)
            .await
            .map_err(|error| tool_error(format!("could not list {directory}: {error}")))?;
        let mut files = Vec::new();
        let mut total = 0u64;
        for entry in entries {
            if entry.is_dir {
                continue;
            }
            total = total.saturating_add(entry.size.unwrap_or(0));
            if files.len() >= MAX_LIST_FILES || total > MAX_SCAN_BYTES {
                return Err(tool_error(
                    "directory listing exceeds the read-only scan limits",
                ));
            }
            files.push(entry.path);
        }
        Ok(files)
    }

    async fn grep(&self, args: &Value) -> Result<Value, FactoryError> {
        let pattern = args["pattern"].as_str().unwrap_or_default();
        if pattern.is_empty() {
            return Ok(tool_error("pattern is required"));
        }
        let regex = match Regex::new(pattern) {
            Ok(regex) => regex,
            Err(error) => return Ok(tool_error(format!("invalid pattern: {error}"))),
        };
        let directory = args["path"].as_str().unwrap_or(".");
        let files = match self.list_files(directory).await {
            Ok(files) => files,
            Err(error) => return Ok(error),
        };
        let sandbox = match self.sandbox() {
            Ok(sandbox) => sandbox,
            Err(error) => return Ok(error),
        };
        let mut matches = Vec::new();
        let mut scanned = 0u64;
        for path in files {
            let bytes = match sandbox.download(&path).await {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            scanned = scanned.saturating_add(bytes.len() as u64);
            if scanned > MAX_SCAN_BYTES || bytes.len() > MAX_FILE_BYTES {
                break;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            for (index, line) in text.lines().enumerate() {
                if regex.is_match(line) {
                    matches.push(json!({
                        "path":path,
                        "line":index + 1,
                        "content":line.chars().take(500).collect::<String>(),
                    }));
                    if matches.len() >= 100 {
                        return Ok(json!({"matches":matches,"truncated":true}));
                    }
                }
            }
        }
        Ok(json!({"matches":matches,"truncated":false}))
    }

    async fn glob(&self, args: &Value) -> Result<Value, FactoryError> {
        let pattern = args["pattern"].as_str().unwrap_or_default();
        if pattern.is_empty() {
            return Ok(tool_error("pattern is required"));
        }
        let matcher = match globset::Glob::new(pattern) {
            Ok(glob) => glob.compile_matcher(),
            Err(error) => return Ok(tool_error(format!("invalid pattern: {error}"))),
        };
        let files = match self.list_files(".").await {
            Ok(files) => files,
            Err(error) => return Ok(error),
        };
        let paths: Vec<String> = files
            .into_iter()
            .filter(|path| matcher.is_match(path))
            .take(MAX_LIST_FILES)
            .collect();
        Ok(json!({"paths":paths}))
    }

    async fn run_get(&self, args: &Value) -> Result<Value, FactoryError> {
        if let Err(error) = self.owning_run(args) {
            return Ok(error);
        }
        let scope = self.run_scope()?;
        let run = api_runs::get(&self.pool, &scope, self.run)
            .await
            .map_err(|error| FactoryError::new(error.to_string()))?;
        let projection = DatabasePorts::new(self.pool.clone())
            .load_projection(
                &self.scope,
                RunId::parse(&self.run_key)
                    .map_err(|error| FactoryError::new(error.to_string()))?,
            )
            .await
            .map(|projection| {
                json!({
                    "archived":projection.archived,
                    "sandbox":projection.sandbox.map(|sandbox| json!({
                        "provider":sandbox.provider,
                        "image":sandbox.image,
                        "working_directory":sandbox.runtime.working_directory,
                    })),
                })
            })
            .unwrap_or_else(|_| json!({"archived":run.archived_at.is_some(),"sandbox":null}));
        Ok(json!({
            "run_id":self.run_key,
            "summary":run_summary(&run),
            "projection":projection,
            "questions":questions(&run),
        }))
    }

    async fn run_events(&self, args: &Value) -> Result<Value, FactoryError> {
        if let Err(error) = self.owning_run(args) {
            return Ok(error);
        }
        let action = args["action"].as_str().unwrap_or("list");
        if !["list", "details", "search"].contains(&action) {
            return Ok(tool_error("action must be list, details or search"));
        }
        let first = args["first"]
            .as_u64()
            .or_else(|| args["limit"].as_u64())
            .unwrap_or(50) as usize;
        if first == 0 || first > MAX_EVENT_PAGE {
            return Ok(tool_error("first must be between 1 and 200"));
        }
        let descending = match args["direction"].as_str() {
            None | Some("asc") => false,
            Some("desc") => true,
            Some(_) => return Ok(tool_error("direction must be `asc` or `desc`")),
        };
        let event_ids = string_list(&args["event_ids"]);
        if action == "details" && event_ids.is_empty() {
            return Ok(tool_error("event_ids is required for details action"));
        }
        let query = args["query"].as_str().unwrap_or_default().trim();
        if action == "search" && query.is_empty() {
            return Ok(tool_error("query is required for search action"));
        }
        let created_after = parse_time(&args["created_after"], "created_after")?;
        let created_before = parse_time(&args["created_before"], "created_before")?;
        let event_types = string_list(&args["event_types"]);
        let categories = string_list(&args["categories"]);
        let scope = self.run_scope()?;
        let source = PgEventSource::new(self.pool.clone(), scope);
        let after = args["after"].as_u64().unwrap_or(0);
        let fetch_after = if descending { 0 } else { after };
        let mut items = Vec::new();
        let mut cursor = fetch_after;
        loop {
            let page = source
                .read_page(StreamPageRequest {
                    run: self.run,
                    after: cursor,
                    limit: MAX_EVENT_SCAN,
                })
                .await
                .map_err(|error| FactoryError::new(error.to_string()))?;
            let Some(last) = page.items.last().map(|item| item.seq) else {
                break;
            };
            items.extend(page.items);
            if !page.has_more || items.len() >= MAX_EVENT_SCAN * 4 {
                break;
            }
            cursor = last;
        }
        if descending && args["after"].as_u64().is_some() {
            items.retain(|item| item.seq < after);
        }
        items.retain(|item| {
            let name = event_name(item);
            if !event_ids.is_empty() && !event_ids.iter().any(|id| id == &event_id(item)) {
                return false;
            }
            if !event_types.is_empty()
                && !name.is_some_and(|name| event_types.iter().any(|kind| kind == name))
            {
                return false;
            }
            if !categories.is_empty() {
                let category = name
                    .and_then(|name| name.split('.').next())
                    .unwrap_or_default();
                if !categories.iter().any(|candidate| candidate == category) {
                    return false;
                }
            }
            if created_after.is_some_and(|cutoff| item.recorded_at < cutoff) {
                return false;
            }
            if created_before.is_some_and(|cutoff| item.recorded_at > cutoff) {
                return false;
            }
            if action == "search"
                && !serde_json::to_string(&event_value(item))
                    .is_ok_and(|serialized| serialized.contains(query))
            {
                return false;
            }
            true
        });
        if descending {
            items.reverse();
        }
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let max_content = args["max_content_length"]
            .as_u64()
            .unwrap_or(MAX_EVENT_BYTES as u64) as usize;
        let page: Vec<Value> = items
            .iter()
            .skip(offset)
            .take(first)
            .map(|item| event_result(item, max_content))
            .collect();
        let next_cursor = items
            .iter()
            .skip(offset)
            .take(first)
            .last()
            .map(|item| item.seq);
        Ok(json!({
            "run_id":self.run_key,
            "action":action,
            "events":page,
            "next_cursor":next_cursor,
        }))
    }
}

async fn attach_sandbox(
    ports: &DatabasePorts,
    scope: &ProjectScope,
    run_id: RunId,
    record: &RunSandboxInstance,
) -> Result<Arc<dyn SandboxHandle>, String> {
    ports
        .attach(scope, run_id, record)
        .await
        .map_err(|error| error.to_string())
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({"isError":true,"content":message.into()})
}

fn string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_time(
    value: &Value,
    name: &str,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, FactoryError> {
    match value.as_str() {
        None => Ok(None),
        Some(raw) => chrono::DateTime::parse_from_rfc3339(raw)
            .map(|parsed| Some(parsed.with_timezone(&chrono::Utc)))
            .map_err(|_| FactoryError::new(format!("{name} must be an RFC 3339 timestamp"))),
    }
}

fn event_name(item: &scarlett_runtime::api_runs::StreamItem) -> Option<&str> {
    match &item.body {
        ItemBody::Record { origin, .. } => Some(origin.as_str()),
        ItemBody::Lifecycle { .. } => Some("run.lifecycle"),
    }
}

fn event_id(item: &scarlett_runtime::api_runs::StreamItem) -> String {
    match &item.body {
        ItemBody::Record {
            execution,
            seq,
            origin,
            ..
        } => format!("{origin}/{execution}/{seq}"),
        ItemBody::Lifecycle { .. } => format!("lifecycle/{}", item.seq),
    }
}

fn event_value(item: &scarlett_runtime::api_runs::StreamItem) -> Value {
    let body = match &item.body {
        ItemBody::Record {
            execution,
            seq,
            origin,
            body,
        } => json!({
            "kind":"record",
            "execution":execution,
            "seq":seq,
            "origin":origin,
            "body":body,
        }),
        ItemBody::Lifecycle { status } => json!({
            "kind":"run.lifecycle",
            "status":status_text(*status),
        }),
    };
    json!({
        "run_id":item.run.to_string(),
        "stream_seq":item.seq,
        "recorded_at":item.recorded_at,
        "event":body,
    })
}

fn event_result(item: &scarlett_runtime::api_runs::StreamItem, max_content: usize) -> Value {
    let event = event_value(item);
    let serialized = serde_json::to_string(&event).unwrap_or_default();
    let truncated = serialized.len() > max_content;
    let value = if truncated {
        let mut boundary = max_content.min(serialized.len());
        while !serialized.is_char_boundary(boundary) {
            boundary -= 1;
        }
        Value::String(serialized[..boundary].to_owned())
    } else {
        event
    };
    json!({
        "event_id":event_id(item),
        "sequence":item.seq,
        "event":value,
        "truncated":truncated,
    })
}

fn status_text(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Running => "running",
        RunStatus::Succeeded => "succeeded",
        RunStatus::Failed(_) => "failed",
        RunStatus::WaitingBudget => "waiting_budget",
    }
}

fn run_summary(run: &api_runs::Run) -> Value {
    json!({
        "run_id":api_runs::uuid_to_ulid(run.id).to_string(),
        "parent_id":run.parent.map(|parent| api_runs::uuid_to_ulid(parent).to_string()),
        "workflow_name":run.workflow,
        "status":status_text(run.lifecycle),
        "archived":run.archived_at.is_some(),
        "created_at":run.created_at,
        "labels":run.labels,
        "title":run.title,
        "source":run.source,
        "context":run.context,
    })
}

fn questions(run: &api_runs::Run) -> Value {
    run.context
        .as_ref()
        .and_then(|context| context.get("questions"))
        .cloned()
        .unwrap_or_else(|| json!([]))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;
    use sqlx::PgPool;
    use uuid::Uuid;

    use super::{
        GLOB, GREP, READ_FILE, RUN_EVENTS, RUN_GET, ReadOnlyRunTools, is_read_tool, schemas,
    };
    use crate::units::contract::ProjectScope;

    fn tools() -> ReadOnlyRunTools {
        ReadOnlyRunTools::for_test(
            PgPool::connect_lazy("postgres://factory@127.0.0.1:1/scarlett_test")
                .expect("lazy pool"),
            ProjectScope::new("org", Uuid::new_v4()),
            Uuid::new_v4(),
        )
    }

    #[test]
    fn schemas_expose_exactly_the_five_read_tools() {
        let names: HashSet<String> = schemas()
            .iter()
            .map(|schema| {
                schema["function"]["name"]
                    .as_str()
                    .expect("tool name")
                    .to_owned()
            })
            .collect();
        assert_eq!(schemas().len(), 5);
        assert_eq!(
            names,
            HashSet::from([
                READ_FILE.to_owned(),
                GREP.to_owned(),
                GLOB.to_owned(),
                RUN_GET.to_owned(),
                RUN_EVENTS.to_owned(),
            ])
        );
        for name in [
            "read_file",
            "grep",
            "glob",
            "scarlett_run_get",
            "scarlett_run_events",
        ] {
            assert!(is_read_tool(name), "{name}");
        }
        for name in [
            "bash",
            "write_file",
            "factory_report_outcome",
            "factory_run_create",
            "read_file_extra",
            "",
        ] {
            assert!(!is_read_tool(name), "{name}");
        }
    }

    #[tokio::test]
    async fn owning_run_accepts_only_the_session_run() {
        let tools = tools();
        for requested in [
            tools.run_key.clone(),
            tools.run.to_string(),
            super::api_runs::uuid_to_ulid(tools.run).to_string(),
        ] {
            assert!(
                tools.owning_run(&json!({"run_id":requested})).is_ok(),
                "{requested}"
            );
        }
        let other = Uuid::new_v4();
        for requested in [
            other.to_string(),
            super::api_runs::uuid_to_ulid(other).to_string(),
            "not-a-run".to_owned(),
            String::new(),
        ] {
            let error = tools
                .owning_run(&json!({"run_id":requested}))
                .expect_err("foreign run must be refused");
            assert_eq!(error["isError"], json!(true));
        }
    }

    #[tokio::test]
    async fn non_read_tools_are_denied_before_any_store_access() {
        let mut tools = tools();
        for name in ["bash", "write_file", "factory_report_outcome"] {
            let result = tools.run(name, &json!({})).await.expect("tool result");
            assert_eq!(result["isError"], json!(true), "{name}");
            assert!(
                result["content"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("read-only"),
                "{result}"
            );
        }
    }

    #[tokio::test]
    async fn foreign_run_is_refused_before_any_store_access() {
        let mut tools = tools();
        let other = super::api_runs::uuid_to_ulid(Uuid::new_v4()).to_string();
        for (name, args) in [
            (RUN_GET, json!({"run_id":other})),
            (RUN_EVENTS, json!({"action":"list","run_id":other})),
        ] {
            let result = tools.run(name, &args).await.expect("tool result");
            assert_eq!(result["isError"], json!(true), "{name}");
            assert!(
                result["content"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("own run"),
                "{result}"
            );
        }
    }
}
