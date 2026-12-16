//! Port of `rust/tools/smoke-native-api.py`: exercises the native Scarlett app
//! on loopback. Read checks always run; `--review` requires the local
//! verification board; `--mutate` exercises temporary project and card writes
//! behind the `SCARLETT_DISPOSABLE_DB=1` gate. Every check asserts the exact
//! HTTP status, required JSON fields, and (for non-204 responses) a JSON body.

use std::fmt::Write as _;
use std::io::Read as _;
use std::time::Duration;

use serde_json::{Value, json};

use crate::client::Client;

const DEFAULT_PORT: u16 = 4112;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(35);
const DISPOSABLE_ENV: &str = "SCARLETT_DISPOSABLE_DB";
const DISPOSABLE_GATE_ERROR: &str = "set SCARLETT_DISPOSABLE_DB=1 only for a disposable DB";
const HEALTH_PATH: &str = "/health";
const READY_PATH: &str = "/ready";
const MODELS_PATH: &str = "/web/config/models";
const VERIFICATION_PATH: &str = "/web/verification";
const REVIEW_PATH: &str = "/web/verification/review";
const PROJECTS_PATH: &str = "/web/factory/projects";
const WORK_ITEMS_BASE: &str = "/web/factory/work-items";
const ORIGIN_HEADER_VALUE: &str = "https://example.org";
const EXPECTED_VERDICT_COUNT: usize = 9;

/// (path, required field) pairs for the always-on table reads.
const READ_TABLES: [(&str, &str); 18] = [
    ("/web/config/features", "knowledge"),
    ("/web/config/default-model", "modelId"),
    ("/web/config/providers", "providers"),
    ("/web/config/custom-providers", "providers"),
    ("/web/factory/projects", "projects"),
    ("/web/factory/skills", "skills"),
    ("/web/linear/status", "enabled"),
    ("/web/jira/status", "enabled"),
    ("/api/openapi.json", "paths"),
    ("/api/agents", "code-agent"),
    ("/api/agent-controller", "agentControllers"),
    ("/api/tools", "list-available-agents"),
    ("/api/workflows", "code-agent-input-processor"),
    ("/api/datasets", "datasets"),
    ("/api/schedules", "schedules"),
    ("/api/stored/agents", "agents"),
    ("/api/vectors", "vectors"),
    ("/api/workspaces", "workspaces"),
];

/// (project suffix, required field) pairs read under the freshly created project.
const PROJECT_SUFFIXES: [(&str, &str); 9] = [
    ("boards", "boards"),
    ("boards/work", "board"),
    ("sessions", "sessions"),
    ("environment", "environment"),
    ("attention", "items"),
    ("audit", "events"),
    ("run-queue", "slots"),
    ("decisions", "decisions"),
    ("work-items/filter-options", "labels"),
];

struct Options {
    port: u16,
    mutate: bool,
    review: bool,
}

struct NativeApi {
    client: Client,
    count: usize,
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let options = parse_args(args)?;
    if options.mutate || options.review {
        require_disposable_env()?;
    }
    let mut api = NativeApi {
        client: Client::new(options.port, REQUEST_TIMEOUT)?,
        count: 0,
    };
    api.reads()?;
    if options.review {
        api.review()?;
    }
    if options.mutate {
        api.lifecycle()?;
    }
    println!("{} HTTP checks passed", api.count);
    Ok(())
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        port: DEFAULT_PORT,
        mutate: false,
        review: false,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(value) = arg.strip_prefix("--port=") {
            options.port = parse_port(value)?;
        } else if arg == "--port" {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| "--port requires a value".to_owned())?;
            options.port = parse_port(value)?;
        } else if arg == "--mutate" {
            options.mutate = true;
        } else if arg == "--review" {
            options.review = true;
        } else {
            return Err(format!("unrecognized argument: {arg}"));
        }
        index += 1;
    }
    Ok(options)
}

fn parse_port(text: &str) -> Result<u16, String> {
    text.parse::<u16>()
        .map_err(|_| format!("invalid port: {text}"))
}

fn require_disposable_env() -> Result<(), String> {
    let value = std::env::var(DISPOSABLE_ENV).map_err(|_| DISPOSABLE_GATE_ERROR.to_owned())?;
    if value != "1" {
        return Err(DISPOSABLE_GATE_ERROR.to_owned());
    }
    Ok(())
}

impl NativeApi {
    fn check(
        &mut self,
        path: &str,
        fields: &[&str],
        method: &str,
        body: Option<&Value>,
        status: u16,
    ) -> Result<Value, String> {
        let response = self.client.request(method, path, body)?;
        if response.status != status {
            return Err(format!(
                "{method} {path} expected {status}, got {}",
                response.status
            ));
        }
        let value = if status == 204 {
            Value::Null
        } else {
            let parsed = response
                .json()
                .map_err(|_| format!("{method} {path} did not return JSON"))?;
            for field in fields {
                let present = parsed
                    .as_object()
                    .is_some_and(|object| object.contains_key(*field));
                if !present {
                    return Err(format!("{path} missing {field}"));
                }
            }
            parsed
        };
        println!("PASS {method} {path} [{status}]");
        self.count += 1;
        Ok(value)
    }

    fn reads(&mut self) -> Result<(), String> {
        let health = self.check(HEALTH_PATH, &[], "GET", None, 200)?;
        if health.get("success") != Some(&Value::Bool(true)) {
            return Err("health failed".to_owned());
        }
        let ready = self.check(READY_PATH, &[], "GET", None, 200)?;
        if ready.get("status") != Some(&json!("ready")) {
            return Err("service is not ready".to_owned());
        }
        self.read_table_checks()?;
        self.read_extra_checks()?;
        self.verification_checks()
    }

    fn read_table_checks(&mut self) -> Result<(), String> {
        for (path, field) in READ_TABLES {
            self.check(path, &[field], "GET", None, 200)?;
        }
        Ok(())
    }

    fn read_extra_checks(&mut self) -> Result<(), String> {
        let models = self.check(MODELS_PATH, &[], "GET", None, 200)?;
        if !models.get("models").is_some_and(Value::is_array) {
            return Err("invalid model catalog".to_owned());
        }
        self.check("/web/config/om", &["config"], "GET", None, 200)?;
        self.check("/api/mcp/builtin", &["enabled"], "GET", None, 200)?;
        self.check(
            "/api/agents/code-agent/browser/session",
            &["hasSession", "screencastAvailable"],
            "GET",
            None,
            200,
        )?;
        self.check(
            "/api/agents/code-agent/suspended-runs",
            &["runs", "total"],
            "GET",
            None,
            200,
        )?;
        self.check(
            "/api/agents/code-agent/threads/unknown/objective",
            &["error"],
            "GET",
            None,
            404,
        )?;
        self.check("/api/memory/status", &["issues"], "GET", None, 400)?;
        Ok(())
    }

    fn verification_checks(&mut self) -> Result<(), String> {
        self.check(
            VERIFICATION_PATH,
            &["enabled", "running", "certificate", "error"],
            "GET",
            None,
            200,
        )?;
        self.origin_check()
    }

    fn origin_check(&mut self) -> Result<(), String> {
        let response = self.client.request_with_headers(
            "GET",
            VERIFICATION_PATH,
            None,
            &[("Origin", ORIGIN_HEADER_VALUE)],
        )?;
        if response.status != 401 {
            return Err(format!(
                "GET {VERIFICATION_PATH} expected 401, got {}",
                response.status
            ));
        }
        let parsed = response
            .json()
            .map_err(|_| format!("GET {VERIFICATION_PATH} did not return JSON"))?;
        if !parsed
            .as_object()
            .is_some_and(|object| object.contains_key("error"))
        {
            return Err(format!("{VERIFICATION_PATH} missing error"));
        }
        println!("PASS GET {VERIFICATION_PATH} [401]");
        self.count += 1;
        Ok(())
    }

    fn review(&mut self) -> Result<(), String> {
        let result = self.check(REVIEW_PATH, &[], "POST", Some(&json!({})), 200)?;
        let certificate = result.get("certificate");
        let complete = certificate.is_some_and(|cert| {
            truthy(cert)
                && cert.get("approved").is_some_and(truthy)
                && cert
                    .get("verdicts")
                    .and_then(Value::as_array)
                    .is_some_and(|verdicts| verdicts.len() == EXPECTED_VERDICT_COUNT)
        });
        if !complete {
            return Err("verification did not return approval from a complete panel".to_owned());
        }
        let latest = self.check(VERIFICATION_PATH, &["certificate"], "GET", None, 200)?;
        if latest.get("certificate") != certificate {
            return Err("latest certificate was not retained".to_owned());
        }
        Ok(())
    }

    fn lifecycle(&mut self) -> Result<(), String> {
        let name = format!("Smoke {}", random_uuid_v4()?);
        self.check(
            PROJECTS_PATH,
            &["error"],
            "POST",
            Some(&json!({"name": ""})),
            400,
        )?;
        let created = self.check(
            PROJECTS_PATH,
            &["project"],
            "POST",
            Some(&json!({"name": name})),
            201,
        )?;
        let project = created
            .get("project")
            .ok_or_else(|| "project response missing project".to_owned())?;
        let project_id = project
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "project missing string id".to_owned())?;
        let root = format!("{PROJECTS_PATH}/{project_id}");
        let inner = self.project_roundtrip(&root, &name);
        // Python finally semantics: cleanup always runs, its error wins.
        self.check(&root, &[], "DELETE", None, 204)?;
        inner?;
        self.check(&root, &["error"], "GET", None, 404)?;
        Ok(())
    }

    fn project_roundtrip(&mut self, root: &str, name: &str) -> Result<(), String> {
        let updated = format!("{name} updated");
        self.check(root, &[], "PATCH", Some(&json!({"name": updated})), 200)?;
        let current = self.check(root, &["project"], "GET", None, 200)?;
        let persisted = current
            .get("project")
            .and_then(|project| project.get("name"));
        if persisted != Some(&json!(updated)) {
            return Err("project name was not persisted".to_owned());
        }
        self.project_suffix_checks(root)?;
        self.card_roundtrip(root, name)
    }

    fn project_suffix_checks(&mut self, root: &str) -> Result<(), String> {
        for (suffix, field) in PROJECT_SUFFIXES {
            let path = format!("{root}/{suffix}");
            self.check(&path, &[field], "GET", None, 200)?;
        }
        Ok(())
    }

    fn card_roundtrip(&mut self, root: &str, name: &str) -> Result<(), String> {
        let items = format!("{root}/work-items");
        let created = self.check(
            &items,
            &[],
            "POST",
            Some(&json!({"board": "work", "title": name})),
            200,
        )?;
        let card = created
            .get("workItem")
            .ok_or_else(|| "work item response missing workItem".to_owned())?;
        let card_id = card
            .get("id")
            .ok_or_else(|| "work item missing id".to_owned())?;
        let card_key = card_id
            .as_str()
            .ok_or_else(|| "work item id is not a string".to_owned())?;
        let card_path = format!("{WORK_ITEMS_BASE}/{card_key}");
        let edited = format!("{name} edited");
        self.check(
            &card_path,
            &[],
            "PATCH",
            Some(&json!({"title": edited})),
            200,
        )?;
        self.verify_card_edit(&items, card_id, &edited)?;
        self.check(&card_path, &[], "DELETE", None, 200)?;
        self.verify_card_gone(&items)
    }

    fn verify_card_edit(
        &mut self,
        items: &str,
        card_id: &Value,
        edited: &str,
    ) -> Result<(), String> {
        let listed = self.check(items, &["workItems"], "GET", None, 200)?;
        let rows = listed
            .get("workItems")
            .and_then(Value::as_array)
            .ok_or_else(|| "work items response missing workItems".to_owned())?;
        let found = rows
            .iter()
            .any(|row| row.get("id") == Some(card_id) && row.get("title") == Some(&json!(edited)));
        if !found {
            return Err("card edit missing from board".to_owned());
        }
        Ok(())
    }

    fn verify_card_gone(&mut self, items: &str) -> Result<(), String> {
        let listed = self.check(items, &["workItems"], "GET", None, 200)?;
        let rows = listed
            .get("workItems")
            .and_then(Value::as_array)
            .ok_or_else(|| "work items response missing workItems".to_owned())?;
        if !rows.is_empty() {
            return Err("deleted card still present".to_owned());
        }
        Ok(())
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(entries) => !entries.is_empty(),
    }
}

fn random_uuid_v4() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|error| format!("could not read urandom: {error}"))?;
    let mut text = String::with_capacity(36);
    for (index, byte) in bytes.iter_mut().enumerate() {
        if index == 6 {
            *byte = (*byte & 0x0f) | 0x40;
        }
        if index == 8 {
            *byte = (*byte & 0x3f) | 0x80;
        }
        if matches!(index, 3 | 5 | 7 | 9) {
            text.push('-');
        }
        write!(text, "{byte:02x}").map_err(|error| format!("uuid formatting failed: {error}"))?;
    }
    Ok(text)
}
