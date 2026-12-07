//! Native replacement for the retired `planner.nu`: deterministic bead decomposition sessions.
//!
//! State lives in YAML session files under `~/.local/share/planner/sessions`; task schemas are
//! checked with `cue vet`; beads are written to the tracker with `bd`.

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use serde_json::{Map, Value, json};

use crate::planner_bead::expand_template;
use crate::planner_quality::{quality_gate, review_task};
use crate::planner_schema::generate_bead_schema_file;

const SESSION_DIR: &str = "~/.local/share/planner/sessions";
const TASK_SCHEMA_PATH: &str = "~/.agents/skills/planner/schemas/task-schema.cue";
const BEAD_SCHEMA_PATH: &str = "~/.agents/skills/planner/schemas/bead-template.cue";
const VALID_TYPES: [&str; 5] = ["feature", "bug", "task", "epic", "chore"];
const VALID_EFFORTS: [&str; 5] = ["15min", "30min", "1hr", "2hr", "4hr"];
const MAX_DESCRIPTION_BYTES: usize = 1_000_000;

#[derive(Subcommand)]
pub enum PlannerCommand {
    /// Initialize a new planning session
    Init {
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        description: String,
    },
    /// Add a task (JSON) to the planning session
    AddTask {
        session_id: String,
        /// Task JSON; `-` reads stdin
        #[arg(long, default_value = "-")]
        task_json: String,
    },
    /// Generate bead markdown from a task
    GenerateBead { session_id: String, task_id: String },
    /// Validate a generated bead
    Validate { session_id: String, bead_id: String },
    /// Create a bead in the bd database
    Create { session_id: String, bead_id: String },
    /// Rewrite descriptions of already created bd issues
    RefreshCreated { session_id: String },
    /// Generate, validate and create every bead in the session
    Process { session_id: String },
    /// Show session status
    Status { session_id: String },
    /// Report session results
    Report { session_id: String },
    /// List all planning sessions
    List,
    /// Reset/clear a session
    Reset { session_id: String },
    /// Show all tasks in a session
    ShowTasks { session_id: String },
    /// Show generated bead markdown
    ShowBead { session_id: String, bead_id: String },
    /// Show validation errors
    ShowErrors { session_id: String },
    /// Show created bead IDs
    ShowCreated { session_id: String },
    /// Run the quality review on a task
    ReviewTask { session_id: String, task_id: String },
    /// Run the quality gate on every task
    QualityGate { session_id: String },
}

pub fn run(command: PlannerCommand) -> Result<()> {
    match command {
        PlannerCommand::Init {
            session_id,
            description,
        } => init(&session_id, &description),
        PlannerCommand::AddTask {
            session_id,
            task_json,
        } => add_task(&session_id, &task_json),
        PlannerCommand::GenerateBead {
            session_id,
            task_id,
        } => generate_bead(&session_id, &task_id),
        PlannerCommand::Validate {
            session_id,
            bead_id,
        } => validate(&session_id, &bead_id),
        PlannerCommand::Create {
            session_id,
            bead_id,
        } => create(&session_id, &bead_id),
        PlannerCommand::RefreshCreated { session_id } => refresh_created(&session_id),
        PlannerCommand::Process { session_id } => process(&session_id),
        PlannerCommand::Status { session_id } => status(&session_id),
        PlannerCommand::Report { session_id } => report(&session_id),
        PlannerCommand::List => list(),
        PlannerCommand::Reset { session_id } => reset(&session_id),
        PlannerCommand::ShowTasks { session_id } => show_tasks(&session_id),
        PlannerCommand::ShowBead {
            session_id,
            bead_id,
        } => show_bead(&session_id, &bead_id),
        PlannerCommand::ShowErrors { session_id } => show_errors(&session_id),
        PlannerCommand::ShowCreated { session_id } => show_created(&session_id),
        PlannerCommand::ReviewTask {
            session_id,
            task_id,
        } => review_task(&session_id, &task_id),
        PlannerCommand::QualityGate { session_id } => quality_gate(&session_id),
    }
}

// ── value helpers ─────────────────────────────────────────────────────────────

pub fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other @ (Value::Number(_) | Value::Bool(_))) => other.to_string(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

pub fn obj<'a>(value: &'a Value, key: &str) -> Result<&'a Map<String, Value>> {
    value
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow!("Cannot find column '{key}'"))
}

fn keys(map: &Map<String, Value>) -> Vec<String> {
    map.keys().cloned().collect()
}

fn bump(session: &mut Value, counter: &str) {
    let current = session["summary"][counter].as_i64().unwrap_or(0);
    session["summary"][counter] = json!(current + 1);
}

pub fn now_timestamp() -> String {
    now_formatted("[year][month][day]T[hour][minute][second]", true)
}

fn now_formatted(pattern: &str, dashed: bool) -> String {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let pattern = if dashed {
        "[year]-[month]-[day]T[hour]:[minute]:[second]"
    } else {
        pattern
    };
    time::format_description::parse_borrowed::<2>(pattern)
        .ok()
        .and_then(|format| now.format(&format).ok())
        .unwrap_or_default()
}

fn random_chars(length: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let state = RandomState::new();
    (0..length)
        .map(|index| {
            let pick = usize::try_from(state.hash_one(index) % ALPHABET.len() as u64).unwrap_or(0);
            char::from(ALPHABET[pick])
        })
        .collect()
}

pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(path),
    }
}

fn temp_base() -> PathBuf {
    ["TMPDIR", "TEMP"]
        .iter()
        .find_map(std::env::var_os)
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
}

fn on_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            fs::metadata(dir.join(program))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

// ── repository context ────────────────────────────────────────────────────────

pub struct RepoContext {
    pub repo_root: PathBuf,
    pub repo_name: String,
    pub beads_dir: PathBuf,
    pub template_path: PathBuf,
    pub schema_dir: PathBuf,
}

fn git_output(args: &[&str]) -> Option<String> {
    let output = Process::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn detect_repo_context() -> RepoContext {
    let cwd = std::env::current_dir().unwrap_or_default();
    let repo_root = git_output(&["rev-parse", "--show-toplevel"]).map_or(cwd, PathBuf::from);
    let repo_name = match git_output(&["remote", "get-url", "origin"]) {
        Some(url) if !url.is_empty() => basename(&url).replacen(".git", "", 1),
        _ => basename(&repo_root.to_string_lossy()),
    };
    let beads_dir = repo_root.join(".beads");
    RepoContext {
        template_path: beads_dir.join("BEAD_TEMPLATE.md"),
        schema_dir: beads_dir.join("schemas"),
        repo_root,
        repo_name,
        beads_dir,
    }
}

fn ensure_beads_directory() -> Result<()> {
    let context = detect_repo_context();
    if !context.beads_dir.exists() {
        fs::create_dir_all(&context.beads_dir)?;
        println!(
            "✅ Created .beads/ directory in {}",
            context.repo_root.display()
        );
    }
    if !context.schema_dir.exists() {
        fs::create_dir_all(&context.schema_dir)?;
        println!(
            "✅ Created schemas/ directory in {}",
            context.schema_dir.display()
        );
    }
    if !context.template_path.exists() {
        println!(
            "⚠️  Warning: BEAD_TEMPLATE.md not found at {}",
            context.template_path.display()
        );
        println!("   You may need to create a template or copy from another repo");
    }
    Ok(())
}

// ── validation and safety ─────────────────────────────────────────────────────

pub fn validate_session_id(session_id: &str) -> Result<()> {
    if session_id.contains('/') || session_id.contains("\\\\") || session_id.contains("..") {
        bail!("Session ID must not contain path separators or '..'");
    }
    if session_id.is_empty() {
        bail!("Session ID cannot be empty");
    }
    if session_id.len() > 100 {
        bail!("Session ID too long (max 100 chars)");
    }
    Ok(())
}

fn check_required_commands() -> Result<()> {
    if !on_path("cue") {
        bail!("Required command 'cue' not found. Install with: brew install cue-lang/tap/cue");
    }
    if !on_path("bd") {
        bail!("Required command 'bd' not found. Ensure beads is installed.");
    }
    Ok(())
}

fn check_required_files() -> Result<()> {
    let context = detect_repo_context();
    ensure_beads_directory()?;
    if !context.template_path.exists() {
        println!(
            "⚠️  Warning: Template not found at {}",
            context.template_path.display()
        );
        println!("   Create a BEAD_TEMPLATE.md or the script will use fallback");
    }
    let task_schema = expand(TASK_SCHEMA_PATH);
    if !task_schema.exists() {
        bail!("Task schema not found: {}", task_schema.display());
    }
    let bead_schema = expand(BEAD_SCHEMA_PATH);
    if !bead_schema.exists() {
        bail!("Bead schema not found: {}", bead_schema.display());
    }
    Ok(())
}

/// `cue vet` the task against `#Task`; returns the failure text when it does not conform.
fn validate_task_with_cue(task: &Value) -> Option<String> {
    let schema = expand(TASK_SCHEMA_PATH);
    let dir = temp_base().join(format!("planner-validate-{}", random_chars(8)));
    let outcome =
        (|| -> Result<Option<String>> {
            fs::create_dir_all(&dir)?;
            let file = dir.join("task.json");
            fs::write(&file, serde_json::to_string_pretty(task)?)?;
            let result = Process::new("cue")
                .arg("vet")
                .arg(&schema)
                .arg(&file)
                .args(["-d", "#Task"])
                .output()?;
            Ok((!result.status.success())
                .then(|| String::from_utf8_lossy(&result.stderr).into_owned()))
        })();
    let _ = fs::remove_dir_all(&dir);
    outcome.unwrap_or_else(|error| Some(error.to_string()))
}

// ── session persistence ───────────────────────────────────────────────────────

fn session_path(session_id: &str) -> PathBuf {
    expand(SESSION_DIR).join(format!("{session_id}.yml"))
}

fn ensure_session_dir() -> Result<()> {
    Ok(fs::create_dir_all(expand(SESSION_DIR))?)
}

pub fn load_session(session_id: &str) -> Result<Value> {
    validate_session_id(session_id)?;
    let path = session_path(session_id);
    if !path.exists() {
        bail!("Session '{session_id}' not found");
    }
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_saphyr::from_str::<Value>(&raw).ok())
        .filter(Value::is_object)
        .ok_or_else(|| anyhow!("Session corrupted — cannot parse {}", path.display()))
}

fn save_session(session: &Value) -> Result<()> {
    ensure_session_dir()?;
    let path = session_path(&text(session.get("session_id")));
    let temp = PathBuf::from(format!("{}.tmp.{}", path.display(), random_chars(8)));
    let outcome = serde_saphyr::to_string(session)
        .map_err(anyhow::Error::from)
        .and_then(|yaml| Ok(fs::write(&temp, yaml)?))
        .and_then(|()| Ok(fs::rename(&temp, &path)?));
    outcome.map_err(|error| {
        let _ = fs::remove_file(&temp);
        anyhow!("Failed to save session: {error}")
    })
}

// ── session commands ──────────────────────────────────────────────────────────

fn init(session_id: &str, description: &str) -> Result<()> {
    validate_session_id(session_id)?;
    if description.is_empty() {
        bail!("Description cannot be empty");
    }
    if session_path(session_id).exists() {
        bail!("Session '{session_id}' already exists. Use 'reset' first or choose different ID.");
    }
    ensure_session_dir()?;
    let stamp = now_timestamp();
    save_session(&json!({
        "session_id": session_id,
        "description": description,
        "created_at": stamp,
        "updated_at": stamp,
        "status": "INITIALIZED",
        "tasks": {},
        "beads": {},
        "summary": {"total_tasks": 0, "generated": 0, "valid": 0, "invalid": 0, "created": 0, "failed": 0},
    }))?;
    println!("✅ Planning session initialized: {session_id}");
    println!("   Description: {description}");
    println!("   State: {}", session_path(session_id).display());
    Ok(())
}

fn read_task_json(task_json: &str) -> Result<Value> {
    let raw = if task_json == "-" {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input)?;
        if input.is_empty() {
            bail!(
                "No JSON provided on stdin. Use: echo '{{...}}' | skill-tools planner add-task ..."
            );
        }
        input
    } else {
        task_json.to_owned()
    };
    serde_json::from_str(&raw).map_err(|error| anyhow!("{error}"))
}

fn add_task(session_id: &str, task_json: &str) -> Result<()> {
    validate_session_id(session_id)?;
    let task = read_task_json(task_json).map_err(|error| anyhow!("Invalid JSON: {error}"))?;
    let mut session = load_session(session_id)?;

    let field = |name: &str| task.as_object().and_then(|map| map.get(name));
    let id = field("id").ok_or_else(|| anyhow!("Task must have 'id' field"))?;
    let title = field("title").ok_or_else(|| anyhow!("Task must have 'title' field"))?;
    if let Some(kind) = field("type")
        && !kind
            .as_str()
            .is_some_and(|kind| VALID_TYPES.contains(&kind))
    {
        bail!(
            "Invalid type '{}'. Must be one of: {}",
            text(Some(kind)),
            VALID_TYPES.join(", ")
        );
    }
    if let Some(priority) = field("priority") {
        let number = priority
            .as_f64()
            .ok_or_else(|| anyhow!("Invalid priority {}. Must be 0-4.", text(Some(priority))))?;
        if !(0.0..=4.0).contains(&number) {
            bail!("Invalid priority {}. Must be 0-4.", text(Some(priority)));
        }
    }
    if let Some(effort) = field("effort")
        && !effort
            .as_str()
            .is_some_and(|effort| VALID_EFFORTS.contains(&effort))
    {
        bail!(
            "Invalid effort '{}'. Must be one of: {}",
            text(Some(effort)),
            VALID_EFFORTS.join(", ")
        );
    }
    let id_text = text(Some(id));
    if obj(&session, "tasks")?.contains_key(&id_text) {
        bail!("Task ID '{id_text}' already exists in session");
    }

    println!("📋 Validating task against CUE schema...");
    if let Some(failure) = validate_task_with_cue(&task) {
        println!("❌ Task validation failed:");
        println!("   {failure}");
        bail!("Task does not conform to CUE schema");
    }
    println!("✅ Task validation passed");

    let default = |name: &str, fallback: Value| {
        field(name)
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or(fallback)
    };
    let entry = json!({
        "id": id,
        "title": title,
        "type": default("type", json!("feature")),
        "priority": default("priority", json!(2)),
        "effort": default("effort", json!("2hr")),
        "data": task,
        "status": "PENDING",
        "added_at": now_timestamp(),
    });
    session["tasks"][&id_text] = entry;
    bump(&mut session, "total_tasks");
    session["updated_at"] = json!(now_timestamp());
    save_session(&session)?;
    println!("✅ Task added: {id_text} - {}", text(Some(title)));
    Ok(())
}

fn generate_bead_id() -> String {
    format!(
        "{}-{}-{}",
        detect_repo_context().repo_name,
        now_formatted("[year][month][day][hour][minute][second]", false),
        random_chars(8).to_lowercase()
    )
}

fn generate_bead(session_id: &str, task_id: &str) -> Result<()> {
    let mut session = load_session(session_id)?;
    let task = obj(&session, "tasks")?
        .get(task_id)
        .cloned()
        .ok_or_else(|| anyhow!("Task '{task_id}' not found in session"))?;
    let task_data = task.get("data").cloned().unwrap_or(Value::Null);
    let bead_id = generate_bead_id();
    let markdown = expand_template(&task_data, &bead_id)?;
    session["beads"][&bead_id] = json!({
        "id": bead_id,
        "task_id": task_id,
        "yaml": markdown,
        "status": "GENERATED",
        "generated_at": now_timestamp(),
    });

    println!("📐 Generating bead validation CUE schema...");
    let schema_file = match generate_bead_schema_file(&bead_id, &task_data) {
        Ok(file) => Some(file),
        Err(error) => {
            println!("⚠️  Warning: Failed to generate CUE schema: {error}");
            None
        }
    };
    if let Some(file) = &schema_file {
        println!("✅ CUE schema saved: {}", file.display());
    }

    let entry = &mut session["tasks"][task_id];
    entry["status"] = json!("GENERATED");
    entry["bead_id"] = json!(bead_id);
    entry["schema_file"] = schema_file
        .as_ref()
        .map_or(Value::Null, |file| json!(file.to_string_lossy()));
    bump(&mut session, "generated");
    session["updated_at"] = json!(now_timestamp());
    save_session(&session)?;
    println!("✅ Bead generated: {bead_id} for task {task_id}");
    if let Some(file) = &schema_file {
        println!("   CUE validation schema: {}", file.display());
    }
    Ok(())
}

fn validate(session_id: &str, bead_id: &str) -> Result<()> {
    validate_session_id(session_id)?;
    check_required_commands()?;
    check_required_files()?;
    let mut session = load_session(session_id)?;
    let mut bead = obj(&session, "beads")?
        .get(bead_id)
        .cloned()
        .ok_or_else(|| anyhow!("Bead '{bead_id}' not found in session"))?;

    if text(bead.get("yaml")).is_empty() {
        bead["status"] = json!("INVALID");
        bead["validation_error"] = json!("Bead YAML is empty");
        bead["validated_at"] = json!(now_timestamp());
        session["beads"][bead_id] = bead;
        bump(&mut session, "invalid");
        save_session(&session)?;
        println!("❌ Bead validation failed: {bead_id}");
        println!("   Error: Bead YAML is empty");
        bail!("Validation failed");
    }
    bead["status"] = json!("VALID");
    bead["validated_at"] = json!(now_timestamp());
    session["beads"][bead_id] = bead;
    bump(&mut session, "valid");
    save_session(&session)?;
    println!("✅ Bead validated: {bead_id}");
    Ok(())
}

fn create(session_id: &str, bead_id: &str) -> Result<()> {
    validate_session_id(session_id)?;
    check_required_commands()?;
    let mut session = load_session(session_id)?;
    let mut bead = obj(&session, "beads")?
        .get(bead_id)
        .cloned()
        .ok_or_else(|| anyhow!("Bead '{bead_id}' not found in session"))?;
    let status = text(bead.get("status"));
    if status != "VALID" {
        bail!("Cannot create bead '{bead_id}' - status is {status}, must be VALID");
    }
    let task_id = text(bead.get("task_id"));
    let task = obj(&session, "tasks")?
        .get(&task_id)
        .cloned()
        .ok_or_else(|| anyhow!("Cannot find column '{task_id}'"))?;

    let body = text(bead.get("yaml"));
    let description = match task.get("schema_file").filter(|v| !v.is_null()) {
        Some(schema) => {
            let schema = text(Some(schema));
            format!(
                "# CUE Validation Schema\n# Validate implementation: cue vet {schema} implementation.cue\n# Schema location: {schema}\n\n{body}"
            )
        }
        None => body,
    };

    let attempt = (|| -> Result<()> {
        if description.len() > MAX_DESCRIPTION_BYTES {
            bail!(
                "Bead description too large: {} B (max 1MB)",
                description.len()
            );
        }
        let result = Process::new("bd")
            .args([
                "create",
                "--title",
                &text(task.get("title")),
                "-t",
                &text(task.get("type")),
                "-p",
                &text(task.get("priority")),
                "-d",
                &description,
            ])
            .output()?;
        if result.status.success() {
            let bd_id = String::from_utf8_lossy(&result.stdout).trim().to_owned();
            bead["status"] = json!("CREATED");
            bead["bd_id"] = json!(bd_id);
            bead["created_at"] = json!(now_timestamp());
            session["beads"][bead_id] = bead.clone();
            bump(&mut session, "created");
            save_session(&session)?;
            println!("✅ Bead created in bd: {bead_id} -> {bd_id}");
            Ok(())
        } else {
            let message = String::from_utf8_lossy(&result.stderr).into_owned();
            bead["creation_error"] = json!(message);
            session["beads"][bead_id] = bead.clone();
            bump(&mut session, "failed");
            save_session(&session)?;
            println!("❌ Bead creation failed: {bead_id}");
            println!("   Error: {message}");
            bail!("Creation failed")
        }
    })();
    attempt.map_err(|error| anyhow!("Failed to create bead: {error}"))
}

fn parse_bd_issue_id(output: &str) -> Option<String> {
    let bytes = output.as_bytes();
    let mut start = 0;
    while let Some(found) = output[start..].find("vb-") {
        let begin = start + found;
        let tail = begin + 3;
        let end = bytes[tail..]
            .iter()
            .position(|byte| !(byte.is_ascii_lowercase() || byte.is_ascii_digit()))
            .map_or(bytes.len(), |offset| tail + offset);
        if end > tail {
            return Some(output[begin..end].to_owned());
        }
        start = begin + 3;
    }
    None
}

fn refresh_created(session_id: &str) -> Result<()> {
    validate_session_id(session_id)?;
    check_required_commands()?;
    let mut session = load_session(session_id)?;
    let bead_ids = keys(obj(&session, "beads")?);
    if bead_ids.is_empty() {
        bail!("Session '{session_id}' has no generated beads to refresh");
    }
    let (mut refreshed, mut skipped) = (0, 0);
    for bead_id in bead_ids {
        let bead = session["beads"][&bead_id].clone();
        let task = obj(&session, "tasks")?
            .get(&text(bead.get("task_id")))
            .cloned()
            .ok_or_else(|| anyhow!("Cannot find column '{}'", text(bead.get("task_id"))))?;
        let markdown = expand_template(task.get("data").unwrap_or(&Value::Null), &bead_id)?;
        session["beads"][&bead_id]["yaml"] = json!(markdown);
        session["beads"][&bead_id]["refreshed_at"] = json!(now_timestamp());
        if text(bead.get("status")) != "CREATED" {
            skipped += 1;
            continue;
        }
        let Some(issue) = parse_bd_issue_id(&text(bead.get("bd_id"))) else {
            println!("⚠️  Skipping {bead_id}: could not parse bd issue id from bd_id field");
            skipped += 1;
            continue;
        };
        let file = temp_base().join(format!("planner-refresh-{issue}-{}.md", random_chars(8)));
        let outcome = (|| -> Result<()> {
            fs::write(&file, &markdown)?;
            let result = Process::new("bd")
                .args(["update", &issue, "--body-file"])
                .arg(&file)
                .output()?;
            if !result.status.success() {
                bail!(
                    "bd update failed for {issue}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
            }
            Ok(())
        })();
        let _ = fs::remove_file(&file);
        outcome.map_err(|error| anyhow!("Failed to refresh {bead_id}: {error}"))?;
        refreshed += 1;
    }
    session["updated_at"] = json!(now_timestamp());
    save_session(&session)?;
    println!(
        "✅ Refreshed {refreshed} created bd issues from planner session {session_id}. Skipped: {skipped}"
    );
    Ok(())
}

fn process(session_id: &str) -> Result<()> {
    let session = load_session(session_id)?;
    println!("🔄 Processing planning session: {session_id}");
    println!(
        "   Total tasks: {}",
        text(session["summary"].get("total_tasks"))
    );
    println!();

    println!("Phase 1: Generating beads...");
    for task_id in keys(obj(&session, "tasks")?) {
        if text(session["tasks"][&task_id].get("status")) == "PENDING"
            && let Err(error) = generate_bead(session_id, &task_id)
        {
            println!("   ⚠️  Failed to generate {task_id}: {error}");
        }
    }

    let session = load_session(session_id)?;
    println!();
    println!("Phase 2: Validating beads...");
    for bead_id in keys(obj(&session, "beads")?) {
        if text(session["beads"][&bead_id].get("status")) == "GENERATED"
            && let Err(error) = validate(session_id, &bead_id)
        {
            println!("   ⚠️  Failed to validate {bead_id}: {error}");
        }
    }

    let session = load_session(session_id)?;
    println!();
    println!("Phase 3: Creating beads in bd...");
    for bead_id in keys(obj(&session, "beads")?) {
        if text(session["beads"][&bead_id].get("status")) == "VALID"
            && let Err(error) = create(session_id, &bead_id)
        {
            println!("   ⚠️  Failed to create {bead_id}: {error}");
        }
    }
    println!();
    report(session_id)
}

fn status(session_id: &str) -> Result<()> {
    let session = load_session(session_id)?;
    let summary = &session["summary"];
    println!("Planning Session: {}", text(session.get("session_id")));
    println!("Status: {}", text(session.get("status")));
    println!("Created: {}", text(session.get("created_at")));
    println!("Updated: {}", text(session.get("updated_at")));
    println!();
    println!("Summary:");
    println!("  Total Tasks: {}", text(summary.get("total_tasks")));
    println!("  Generated:   {}", text(summary.get("generated")));
    println!("  Valid:       {}", text(summary.get("valid")));
    println!("  Invalid:     {}", text(summary.get("invalid")));
    println!("  Created:     {}", text(summary.get("created")));
    println!("  Failed:      {}", text(summary.get("failed")));
    Ok(())
}

fn beads_with_status<'a>(
    session: &'a Value,
    wanted: &str,
) -> Result<Vec<(&'a str, &'a Value, &'a Value)>> {
    let tasks = obj(session, "tasks")?;
    let mut found = Vec::new();
    for (bead_id, bead) in obj(session, "beads")? {
        if text(bead.get("status")) == wanted {
            let task = tasks
                .get(&text(bead.get("task_id")))
                .ok_or_else(|| anyhow!("Cannot find column '{}'", text(bead.get("task_id"))))?;
            found.push((bead_id.as_str(), bead, task));
        }
    }
    Ok(found)
}

fn report(session_id: &str) -> Result<()> {
    let session = load_session(session_id)?;
    let summary = &session["summary"];
    println!("╔════════════════════════════════════════════╗");
    println!("║       📋 PLANNING SESSION REPORT          ║");
    println!("╚════════════════════════════════════════════╝");
    println!();
    println!("Session: {}", text(session.get("session_id")));
    println!("Description: {}", text(session.get("description")));
    println!();
    println!("RESULTS:");
    println!(
        "  ✅ Successfully created: {} beads",
        text(summary.get("created"))
    );
    println!("  ⚠️  Invalid beads: {}", text(summary.get("invalid")));
    println!("  ❌ Failed creations: {}", text(summary.get("failed")));
    println!();
    if summary["created"].as_i64().unwrap_or(0) > 0 {
        println!("Created Beads:");
        for (bead_id, bead, task) in beads_with_status(&session, "CREATED")? {
            let shown = bead
                .get("bd_id")
                .filter(|v| !v.is_null())
                .map_or_else(|| bead_id.to_owned(), |v| text(Some(v)));
            println!("  • {shown}: {}", text(task.get("title")));
        }
        println!();
    }
    if summary["invalid"].as_i64().unwrap_or(0) > 0 {
        println!("Invalid Beads (need fixing):");
        for (bead_id, bead, task) in beads_with_status(&session, "INVALID")? {
            println!("  • {bead_id}: {}", text(task.get("title")));
            let error = bead
                .get("validation_error")
                .filter(|v| !v.is_null())
                .map_or_else(|| "unknown".to_owned(), |v| text(Some(v)));
            println!("    Error: {error}");
        }
        println!();
    }
    println!("State file: {}", session_path(session_id).display());
    Ok(())
}

fn list() -> Result<()> {
    ensure_session_dir()?;
    let mut files: Vec<PathBuf> = fs::read_dir(expand(SESSION_DIR))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "yml"))
        .collect();
    files.sort();
    if files.is_empty() {
        println!("No planning sessions found.");
        return Ok(());
    }
    println!("Planning Sessions:");
    println!();
    for file in files {
        let session = fs::read_to_string(&file)
            .ok()
            .and_then(|raw| serde_saphyr::from_str::<Value>(&raw).ok())
            .filter(Value::is_object);
        let Some(session) = session else {
            println!("⚠️  Skipping corrupted session: {}", file.display());
            continue;
        };
        let summary = session.get("summary").cloned().unwrap_or(Value::Null);
        let count = |name: &str| {
            summary
                .get(name)
                .filter(|v| !v.is_null())
                .map_or_else(|| "0".to_owned(), |v| text(Some(v)))
        };
        println!("• {}", text(session.get("session_id")));
        println!(
            "  Status: {} | Tasks: {} | Created: {}",
            text(session.get("status")),
            count("total_tasks"),
            count("created")
        );
        println!("  {}", text(session.get("description")));
        println!();
    }
    Ok(())
}

fn reset(session_id: &str) -> Result<()> {
    validate_session_id(session_id)?;
    let path = session_path(session_id);
    if path.exists() {
        fs::remove_file(&path)?;
        println!("✅ Session reset: {session_id}");
    } else {
        println!("⚠️  Session not found: {session_id}");
    }
    Ok(())
}

fn show_tasks(session_id: &str) -> Result<()> {
    let session = load_session(session_id)?;
    println!("Tasks in session {session_id}:");
    println!();
    for (task_id, task) in obj(&session, "tasks")? {
        println!("• {task_id}: {}", text(task.get("title")));
        println!(
            "  Type: {} | Priority: {} | Effort: {}",
            text(task.get("type")),
            text(task.get("priority")),
            text(task.get("effort"))
        );
        println!("  Status: {}", text(task.get("status")));
        if task.get("bead_id").is_some() {
            println!("  Bead: {}", text(task.get("bead_id")));
        }
        println!();
    }
    Ok(())
}

fn show_bead(session_id: &str, bead_id: &str) -> Result<()> {
    let session = load_session(session_id)?;
    let bead = obj(&session, "beads")?
        .get(bead_id)
        .ok_or_else(|| anyhow!("Bead '{bead_id}' not found"))?;
    println!("{}", text(bead.get("yaml")));
    Ok(())
}

fn show_errors(session_id: &str) -> Result<()> {
    let session = load_session(session_id)?;
    println!("Validation Errors in session {session_id}:");
    println!();
    let invalid = beads_with_status(&session, "INVALID")?;
    for (bead_id, bead, task) in &invalid {
        println!("• {bead_id}: {}", text(task.get("title")));
        let error = bead
            .get("validation_error")
            .filter(|v| !v.is_null())
            .map_or_else(|| "unknown error".to_owned(), |v| text(Some(v)));
        println!("  {error}");
        println!();
    }
    if invalid.is_empty() {
        println!("  No validation errors.");
    }
    Ok(())
}

fn show_created(session_id: &str) -> Result<()> {
    let session = load_session(session_id)?;
    println!("Created Beads in session {session_id}:");
    println!();
    for (bead_id, bead, task) in beads_with_status(&session, "CREATED")? {
        let shown = bead
            .get("bd_id")
            .filter(|v| !v.is_null())
            .map_or_else(|| bead_id.to_owned(), |v| text(Some(v)));
        println!("• {shown}: {}", text(task.get("title")));
    }
    Ok(())
}
