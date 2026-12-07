//! Shared helpers for the portable skill-writer tools (port of `utils.py`).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::pyval::{dumps_pretty, py_str, sort_keys};

pub type Object = Map<String, Value>;

/// A skill folder or SKILL.md that cannot be parsed.
#[derive(Debug)]
pub struct SkillFormatError(pub String);

impl fmt::Display for SkillFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SkillFormatError {}

fn format_error(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(SkillFormatError(message.into()))
}

/// `Path.expanduser()` for a leading `~`.
pub fn expand_user(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match std::env::var_os("HOME") {
        Some(home) if text == "~" || text.starts_with("~/") => {
            PathBuf::from(home).join(text.trim_start_matches('~').trim_start_matches('/'))
        }
        _ => path.to_path_buf(),
    }
}

/// `Path.resolve()` without requiring the path to exist.
pub fn resolve(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut existing = absolute.clone();
    let mut tail: Vec<OsString> = Vec::new();
    let mut base = loop {
        match std::fs::canonicalize(&existing) {
            Ok(canonical) => break canonical,
            Err(_) => match existing.file_name() {
                Some(name) => {
                    tail.push(name.to_owned());
                    existing.pop();
                }
                None => break existing,
            },
        }
    };
    for part in tail.iter().rev() {
        base.push(part);
    }
    base
}

pub fn skill_md_path(skill_path: &Path) -> PathBuf {
    let path = resolve(&expand_user(skill_path));
    if path.is_dir() {
        path.join("SKILL.md")
    } else {
        path
    }
}

pub fn skill_dir(skill_path: &Path) -> PathBuf {
    skill_md_path(skill_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
}

pub fn write_text(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    std::fs::write(path, content).with_context(|| format!("cannot write {}", path.display()))
}

pub fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_str(&read_text(path)?)
        .with_context(|| format!("invalid JSON in {}", path.display()))
}

/// `json.dumps(data, indent=2, sort_keys=True) + "\n"`.
pub fn write_json(path: &Path, data: &Value) -> Result<()> {
    write_text(path, &(dumps_pretty(&sort_keys(data.clone())) + "\n"))
}

/// `dict.get(key)` that tolerates non-objects.
pub fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn frontmatter_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?s)^---\s*\n(.*?)\n---\s*\n?").unwrap_or_else(|_| unreachable_regex())
    })
}

/// Static patterns compile; this keeps the call sites free of panics.
fn unreachable_regex() -> Regex {
    Regex::new("$^").unwrap_or_else(|_| std::process::abort())
}

pub fn split_frontmatter(content: &str) -> Result<(String, String)> {
    let Some(captures) = frontmatter_regex().captures(content) else {
        return Err(format_error(
            "SKILL.md must start with YAML frontmatter fenced by ---",
        ));
    };
    let whole = captures.get(0).map(|m| m.end()).unwrap_or(0);
    let raw = captures.get(1).map(|m| m.as_str()).unwrap_or("");
    Ok((raw.to_string(), content[whole..].to_string()))
}

pub fn parse_frontmatter(raw: &str) -> Result<Object> {
    let parsed: Value = serde_saphyr::from_str(raw)
        .map_err(|error| format_error(format!("invalid frontmatter YAML: {error}")))?;
    match parsed {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Object::new()),
        Value::String(ref text) if text.is_empty() => Ok(Object::new()),
        Value::Array(ref items) if items.is_empty() => Ok(Object::new()),
        Value::Bool(false) => Ok(Object::new()),
        Value::Number(ref number) if number.as_f64() == Some(0.0) => Ok(Object::new()),
        _ => Err(format_error("frontmatter must parse to a mapping")),
    }
}

#[derive(Debug, Clone)]
pub struct Skill {
    pub path: PathBuf,
    pub dir: PathBuf,
    pub frontmatter: Object,
    pub name: String,
    pub description: String,
    pub body: String,
}

pub fn parse_skill_md(skill_path: &Path) -> Result<Skill> {
    let path = skill_md_path(skill_path);
    if !path.exists() {
        return Err(format_error(format!(
            "missing SKILL.md at {}",
            path.display()
        )));
    }
    let content = read_text(&path)?;
    let (raw_frontmatter, body) = split_frontmatter(&content)?;
    let frontmatter = parse_frontmatter(&raw_frontmatter)?;
    let field = |key: &str| frontmatter.get(key).map(py_str).unwrap_or_default();
    Ok(Skill {
        dir: path.parent().map(Path::to_path_buf).unwrap_or_default(),
        name: field("name"),
        description: field("description"),
        path,
        frontmatter,
        body,
    })
}

/// `json.dumps(value, ensure_ascii=True)`.
pub fn yaml_quote(value: &str) -> String {
    crate::pyval::dumps_compact(&Value::String(value.to_string()))
}

pub fn update_frontmatter_field(skill_path: &Path, field: &str, value: &str) -> Result<()> {
    let path = skill_md_path(skill_path);
    let content = read_text(&path)?;
    let (raw_frontmatter, body) = split_frontmatter(&content)?;
    let mut lines: Vec<String> = raw_frontmatter.lines().map(str::to_string).collect();
    let rendered = format!("{field}: {}", yaml_quote(value));
    let key = Regex::new(&format!(r"^{}\s*:", regex::escape(field)))?;
    match lines.iter().position(|line| key.is_match(line)) {
        Some(index) => lines[index] = rendered,
        None => lines.push(rendered),
    }
    write_text(&path, &format!("---\n{}\n---\n{body}", lines.join("\n")))
}

pub fn safe_slug(value: &str, fallback: &str) -> String {
    let lowered = value.to_lowercase();
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in lowered.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch);
        } else {
            pending_dash = true;
        }
    }
    let truncated: String = slug.chars().take(80).collect();
    let trimmed = truncated.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn normalize_eval_items(data: &Value) -> Result<Vec<Value>> {
    let raw_items = match data.get("evals").or_else(|| data.get("queries")) {
        None => Value::Array(Vec::new()),
        Some(value) => value.clone(),
    };
    let Value::Array(raw_items) = raw_items else {
        return Err(format_error(
            "eval file must contain an 'evals' or 'queries' list",
        ));
    };
    let mut items = Vec::new();
    for (offset, raw) in raw_items.iter().enumerate() {
        let index = offset + 1;
        let Value::Object(raw) = raw else {
            return Err(format_error(format!("eval item {index} must be an object")));
        };
        let prompt = raw
            .get("prompt")
            .or_else(|| raw.get("query"))
            .cloned()
            .unwrap_or(Value::String(String::new()));
        let prompt_text = match &prompt {
            Value::String(text) if !text.trim().is_empty() => text.clone(),
            _ => {
                return Err(format_error(format!(
                    "eval item {index} must contain prompt or query"
                )));
            }
        };
        let mut item = raw.clone();
        item.entry("id").or_insert_with(|| json!(index));
        item.entry("name")
            .or_insert_with(|| Value::String(safe_slug(&prompt_text, &format!("eval-{index}"))));
        item.insert("prompt".to_string(), prompt);
        if !item.contains_key("expectations") {
            let expectations = match item.get("expected_output") {
                Some(Value::String(expected)) if !expected.is_empty() => {
                    vec![Value::String(expected.clone())]
                }
                _ => Vec::new(),
            };
            item.insert("expectations".to_string(), Value::Array(expectations));
        }
        items.push(Value::Object(item));
    }
    Ok(items)
}

pub fn load_eval_file(path: &Path) -> Result<(Value, Vec<Value>)> {
    let data = read_json(path)?;
    if !data.is_object() {
        return Err(format_error("eval file must be a JSON object"));
    }
    let items = normalize_eval_items(&data)?;
    Ok((data, items))
}

/// `shlex.quote`.
pub fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    let safe = value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "_@%+=:,./-".contains(ch));
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\"'\"'"))
    }
}

/// `template.format_map(...)` over shell-quoted values; unknown names render empty.
/// Supports `{name}`, `{name!s}` and the `{{` / `}}` escapes.
pub fn render_command_template(template: &str, values: &HashMap<String, String>) -> Result<String> {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '}' => bail!("Single '}}' encountered in format string"),
            '{' => {
                let mut field = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => field.push(c),
                        None => bail!("expected '}}' before end of string"),
                    }
                }
                let name = field.strip_suffix("!s").unwrap_or(&field);
                if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    bail!("unsupported replacement field {{{field}}} in command template");
                }
                if let Some(value) = values.get(name) {
                    out.push_str(&shell_quote(value));
                }
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// Outcome of a command-template run (the Python dict, typed).
pub struct CommandResult {
    pub command: String,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub duration_seconds: Option<f64>,
    pub timed_out: bool,
}

impl CommandResult {
    pub fn to_value(&self) -> Value {
        json!({
            "command": self.command,
            "exit_code": self.exit_code,
            "stdout": self.stdout,
            "stderr": self.stderr,
            "duration_seconds": self.duration_seconds,
            "timed_out": self.timed_out,
        })
    }
}

fn round3(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

pub fn run_command_template(
    template: &str,
    values: &HashMap<String, String>,
    stdin: &str,
    cwd: Option<&Path>,
    timeout: Option<u64>,
) -> Result<CommandResult> {
    let command = render_command_template(template, values)?;
    let started = Instant::now();
    let mut process = Command::new("/bin/sh");
    process
        .arg("-c")
        .arg(&command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        process.current_dir(cwd);
    }
    let mut child = process
        .spawn()
        .with_context(|| format!("cannot start `{command}`"))?;
    let mut child_stdin = child.stdin.take();
    let input = stdin.to_string();
    let writer = thread::spawn(move || {
        if let Some(pipe) = child_stdin.as_mut() {
            let _ = pipe.write_all(input.as_bytes());
        }
    });
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(pipe) = out_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let err_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(pipe) = err_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let deadline = timeout.map(|seconds| started + Duration::from_secs(seconds));
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if deadline.is_some_and(|limit| Instant::now() >= limit) {
            timed_out = true;
            let _ = child.kill();
            break child.wait()?;
        }
        thread::sleep(Duration::from_millis(5));
    };
    let _ = writer.join();
    let stdout = String::from_utf8_lossy(&out_reader.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_reader.join().unwrap_or_default()).into_owned();
    let duration = round3(started.elapsed().as_secs_f64());
    if timed_out {
        return Ok(CommandResult {
            command,
            exit_code: None,
            stdout,
            stderr: if stderr.is_empty() {
                format!("command timed out after {} seconds", timeout.unwrap_or(0))
            } else {
                stderr
            },
            duration_seconds: Some(duration),
            timed_out: true,
        });
    }
    // A signal-terminated shell reports the negative signal number, like Python.
    let exit_code = status.code().or_else(|| {
        use std::os::unix::process::ExitStatusExt;
        status.signal().map(|signal| -signal)
    });
    Ok(CommandResult {
        command,
        exit_code,
        stdout,
        stderr,
        duration_seconds: Some(duration),
        timed_out: false,
    })
}

pub fn transcript_from_result(result: &Value) -> String {
    let field = |key: &str| py_str(result.get(key).unwrap_or(&Value::Null));
    let text = |key: &str| result.get(key).map(py_str).unwrap_or_default();
    [
        format!(
            "Command: {}",
            result.get("command").map(py_str).unwrap_or_default()
        ),
        format!("Exit code: {}", field("exit_code")),
        format!("Duration seconds: {}", field("duration_seconds")),
        String::new(),
        "## stdout".to_string(),
        text("stdout"),
        String::new(),
        "## stderr".to_string(),
        text("stderr"),
        String::new(),
    ]
    .join("\n")
}

/// `fnmatch.fnmatch` for patterns using only `*` and `?`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    fn matches(pattern: &[char], text: &[char]) -> bool {
        match pattern.split_first() {
            None => text.is_empty(),
            Some(('*', rest)) => (0..=text.len()).any(|skip| matches(rest, &text[skip..])),
            Some(('?', rest)) => !text.is_empty() && matches(rest, &text[1..]),
            Some((ch, rest)) => text.first() == Some(ch) && matches(rest, &text[1..]),
        }
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    matches(&pattern, &text)
}

const COPY_IGNORE: [&str; 7] = [
    "__pycache__",
    ".git",
    ".pytest_cache",
    ".ruff_cache",
    "*.pyc",
    "*.skill",
    "*-workspace",
];

fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if COPY_IGNORE.iter().any(|pattern| glob_match(pattern, &name)) {
            continue;
        }
        let target = dest.join(&name);
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

pub fn copy_skill_tree(source: &Path, dest: &Path) -> Result<()> {
    let src = resolve(&skill_dir(source));
    let resolved_dst = resolve(dest);
    if resolved_dst == src || resolved_dst.starts_with(&src) {
        return Err(format_error(
            "copy destination must not be inside the source skill tree",
        ));
    }
    if dest.exists() {
        std::fs::remove_dir_all(dest)?;
    }
    copy_tree(&src, dest)
}
