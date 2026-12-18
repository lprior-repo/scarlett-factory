use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

pub const WORK_BOARD_KEY: &str = "work";

pub(super) const FACTORY_SKILL_NAMES: &[&str] = &[
    "configure-factory-rules",
    "factory-build",
    "factory-gitlab-rereview",
    "factory-gitlab-review",
    "factory-plan",
    "factory-rereview",
    "factory-review",
    "factory-self-review",
    "factory-triage",
];

pub(super) const REVIEW_ONLY_SKILLS: &[&str] = &[
    "factory-gitlab-rereview",
    "factory-gitlab-review",
    "factory-rereview",
    "factory-review",
    "factory-self-review",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodePhase {
    pub key: &'static str,
    pub kind: &'static str,
    pub next: &'static [&'static str],
}

const WORK_CODE_PHASES: &[CodePhase] = &[
    CodePhase {
        key: "intake",
        kind: "resting",
        next: &["planning", "pr-review", "done", "canceled"],
    },
    CodePhase {
        key: "planning",
        kind: "working",
        next: &["execute", "intake", "done", "canceled"],
    },
    CodePhase {
        key: "execute",
        kind: "working",
        next: &["pr-review", "planning", "done", "canceled"],
    },
    CodePhase {
        key: "pr-review",
        kind: "working",
        next: &["intake", "planning", "execute", "done", "canceled"],
    },
    CodePhase {
        key: "done",
        kind: "terminal",
        next: &["pr-review"],
    },
    CodePhase {
        key: "canceled",
        kind: "terminal",
        next: &["intake", "pr-review"],
    },
];

const WORK_SOURCE_CLOSED: [&str; 2] = ["done", "canceled"];

pub struct SkillEnv<'a> {
    pub project_skills: &'a BTreeSet<String>,
    pub local_skill_exists: &'a (dyn Fn(&str) -> bool + Sync),
}

#[derive(Deserialize)]
pub(super) struct BoardDefinition {
    pub(super) key: String,
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) phases: Vec<PhaseProjection>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PhaseProjection {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub runner: Value,
    pub next_phases: Option<Vec<String>>,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub auto_start_when: Value,
    #[serde(default)]
    pub exit_tool: Value,
    #[serde(default)]
    pub tools: Value,
    #[serde(default)]
    pub outcomes: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardSource {
    Builtin,
    Stored,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoardProjection {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub phases: Vec<PhaseProjection>,
    pub revision: i32,
    pub source: BoardSource,
    pub code_behaviour: Option<&'static [CodePhase]>,
    pub problems: Vec<String>,
}

impl BoardProjection {
    pub fn to_json(&self) -> Value {
        let phases: Vec<Value> = self
            .phases
            .iter()
            .map(|phase| {
                json!({
                    "key": phase.key,
                    "name": phase.name,
                    "description": phase.description,
                    "kind": phase.kind,
                    "runner": phase.runner,
                    "nextPhases": phase.next_phases,
                    "autoStart": phase.auto_start,
                    "autoStartWhen": phase.auto_start_when,
                    "exitTool": phase.exit_tool,
                    "tools": phase.tools,
                    "outcomes": phase.outcomes,
                })
            })
            .collect();
        let code_behaviour = match self.code_behaviour {
            Some(code) => Value::Object(
                code.iter()
                    .map(|phase| {
                        (
                            phase.key.to_owned(),
                            json!({ "requiredNextPhases": phase.next }),
                        )
                    })
                    .collect::<Map<String, Value>>(),
            ),
            None => Value::Null,
        };
        json!({
            "key": self.key,
            "name": self.name,
            "description": self.description,
            "phases": phases,
            "revision": self.revision,
            "source": if self.source == BoardSource::Builtin { "builtin" } else { "stored" },
            "editable": true,
            "codeBehaviour": code_behaviour,
            "problems": self.problems,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BoardGet {
    Found(BoardProjection),
    InvalidProjectId,
    ProjectNotFound,
    InvalidBoardKey,
    BoardNotFound,
    WorkNotSeeded,
}

#[derive(Debug, thiserror::Error)]
pub enum BoardReadError {
    #[error("storage: {0}")]
    Storage(#[from] sqlx::Error),
    #[error("stored board `{board}` is malformed: {reason}")]
    MalformedRow { board: String, reason: String },
}

struct BoardRecord {
    key: String,
    name: String,
    description: Option<String>,
    revision: i32,
    phases: Vec<PhaseProjection>,
}

pub async fn read_board(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: &str,
    env: &SkillEnv<'_>,
) -> Result<BoardGet, BoardReadError> {
    let Some(project_id) = normalize_project_id(project_id) else {
        return Ok(BoardGet::InvalidProjectId);
    };
    let found = sqlx::query("SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid")
        .bind(org_id)
        .bind(&project_id)
        .fetch_optional(pool)
        .await?;
    if found.is_none() {
        return Ok(BoardGet::ProjectNotFound);
    }
    if !valid_board_key(board_key) {
        return Ok(BoardGet::InvalidBoardKey);
    }
    let Some(record) = fetch_board(pool, org_id, &project_id, board_key).await? else {
        return Ok(if board_key == WORK_BOARD_KEY {
            BoardGet::WorkNotSeeded
        } else {
            BoardGet::BoardNotFound
        });
    };
    Ok(BoardGet::Found(project_record(record, env)))
}

fn normalize_project_id(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return None;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let hyphen = matches!(index, 8 | 13 | 18 | 23);
        let ok = if hyphen {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        };
        if !ok {
            return None;
        }
    }
    Some(raw.to_ascii_lowercase())
}

pub(super) fn valid_board_key(key: &str) -> bool {
    let units = key.encode_utf16().count();
    (1..=128).contains(&units)
}

const BOARD_SQL: &str = "SELECT name, description, revision FROM factory_boards \
     WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3";

const PHASES_SQL: &str = "SELECT phase_key, name, description, kind, runner, next_phases, \
     auto_start, auto_start_when, exit_tool, tools, outcomes \
     FROM factory_board_phases \
     WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3 \
     ORDER BY position";

async fn fetch_board(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    key: &str,
) -> Result<Option<BoardRecord>, BoardReadError> {
    let Some(head) = sqlx::query(BOARD_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(key)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let phase_rows = sqlx::query(PHASES_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(key)
        .fetch_all(pool)
        .await?;
    let phases = phase_rows
        .iter()
        .map(|row| phase_from_row(row, key))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(BoardRecord {
        key: key.to_owned(),
        name: head.try_get::<String, _>("name")?,
        description: head.try_get::<Option<String>, _>("description")?,
        revision: head.try_get::<i32, _>("revision")?,
        phases,
    }))
}

fn malformed(board: &str, reason: impl Into<String>) -> BoardReadError {
    BoardReadError::MalformedRow {
        board: board.to_owned(),
        reason: reason.into(),
    }
}

fn json_column(row: &PgRow, column: &str) -> Result<Value, sqlx::Error> {
    Ok(row
        .try_get::<Option<Value>, _>(column)?
        .unwrap_or(Value::Null))
}

fn phase_from_row(row: &PgRow, board: &str) -> Result<PhaseProjection, BoardReadError> {
    let next_phases = next_phases_of(row.try_get::<Option<Value>, _>("next_phases")?)
        .map_err(|reason| malformed(board, reason))?;
    let auto_start_when = current_rule_group(json_column(row, "auto_start_when")?)
        .map_err(|reason| malformed(board, reason))?;
    let exit_tool = current_exit_tool(json_column(row, "exit_tool")?)
        .map_err(|reason| malformed(board, reason))?;
    Ok(PhaseProjection {
        key: row.try_get::<String, _>("phase_key")?,
        name: row.try_get::<String, _>("name")?,
        description: row.try_get::<Option<String>, _>("description")?,
        kind: row.try_get::<String, _>("kind")?,
        runner: json_column(row, "runner")?,
        next_phases,
        auto_start: row.try_get::<bool, _>("auto_start")?,
        auto_start_when,
        exit_tool,
        tools: json_column(row, "tools")?,
        outcomes: json_column(row, "outcomes")?,
    })
}

fn next_phases_of(value: Option<Value>) -> Result<Option<Vec<String>>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                Value::String(key) => Ok(key),
                _ => Err("a next phase is not a string".to_owned()),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err("next phases are not a list".to_owned()),
    }
}

pub(super) fn current_rule_group(group: Value) -> Result<Value, String> {
    match group {
        Value::Null => Ok(Value::Null),
        Value::Object(mut map) => {
            let Some(Value::Array(members)) = map.get_mut("conditions") else {
                return Err("a rule group has no conditions list".to_owned());
            };
            for member in members.iter_mut() {
                *member = current_rule_member(std::mem::take(member))?;
            }
            Ok(Value::Object(map))
        }
        _ => Err("a rule group is not an object".to_owned()),
    }
}

fn current_rule_member(member: Value) -> Result<Value, String> {
    let Value::Object(mut map) = member else {
        return Err("a rule member is not an object".to_owned());
    };
    if map.contains_key("conditions") {
        return current_rule_group(Value::Object(map));
    }
    let renamed = match map.get("field") {
        Some(Value::String(field)) => renamed_field(field),
        _ => None,
    };
    if let Some(renamed) = renamed {
        map.insert("field".to_owned(), Value::String(renamed.to_owned()));
    }
    Ok(Value::Object(map))
}

fn renamed_field(field: &str) -> Option<&'static str> {
    match field {
        "author.trusted" => Some("item.trusted"),
        _ => None,
    }
}

pub(super) fn current_exit_tool(mut exit_tool: Value) -> Result<Value, String> {
    if let Some(rules @ Value::Object(_)) = exit_tool.get_mut("autoApproveWhen") {
        *rules = current_rule_group(std::mem::take(rules))?;
    }
    Ok(exit_tool)
}

fn project_record(record: BoardRecord, env: &SkillEnv<'_>) -> BoardProjection {
    let BoardRecord {
        key,
        name,
        description,
        revision,
        phases,
    } = record;
    let skill_problems = skill_problems(&key, &phases, env);
    let (source, code_behaviour, problems) = if key == WORK_BOARD_KEY {
        let mut problems = work_code_problems(&key, &phases);
        problems.extend(skill_problems);
        (BoardSource::Builtin, Some(WORK_CODE_PHASES), problems)
    } else {
        (BoardSource::Stored, None, skill_problems)
    };
    BoardProjection {
        key,
        name,
        description,
        phases,
        revision,
        source,
        code_behaviour,
        problems,
    }
}

pub(super) fn stored_next_phases<'a>(
    phase: &'a PhaseProjection,
    phases: &'a [PhaseProjection],
) -> Vec<&'a str> {
    match &phase.next_phases {
        Some(next) => next.iter().map(String::as_str).collect(),
        None if phase.kind == "terminal" => Vec::new(),
        None => phases
            .iter()
            .filter(|other| other.key != phase.key)
            .map(|other| other.key.as_str())
            .collect(),
    }
}

pub(super) fn work_code_problems(board: &str, phases: &[PhaseProjection]) -> Vec<String> {
    let mut problems = Vec::new();
    for code in WORK_CODE_PHASES {
        let Some(edited) = phases.iter().find(|phase| phase.key == code.key) else {
            continue;
        };
        if edited.kind != code.kind {
            continue;
        }
        let allowed = stored_next_phases(edited, phases);
        for target in code.next {
            let stored = phases.iter().any(|phase| phase.key == *target);
            if stored && !allowed.contains(target) {
                problems.push(format!(
                    "Board \"{board}\" doesn't let phase \"{}\" move cards to \"{target}\", so Factory's code can't make that move.",
                    code.key
                ));
            }
        }
    }
    let is_stored = |key: &str| phases.iter().find(|phase| phase.key == key);
    let missing: Vec<&str> = WORK_SOURCE_CLOSED
        .iter()
        .copied()
        .filter(|key| is_stored(key).is_none())
        .collect();
    if !missing.is_empty() {
        problems.push(format!(
            "Board \"{board}\" doesn't move cards when their source closes: {}",
            phase_list(&missing, "isn't stored.", "aren't stored.")
        ));
    } else {
        let open: Vec<&str> = WORK_SOURCE_CLOSED
            .iter()
            .copied()
            .filter(|key| is_stored(key).is_some_and(|phase| phase.kind != "terminal"))
            .collect();
        if !open.is_empty() {
            problems.push(format!(
                "Board \"{board}\" doesn't move cards when their source closes: {}",
                phase_list(&open, "isn't terminal.", "aren't terminal.")
            ));
        }
    }
    problems
}

fn phase_list(keys: &[&str], singular: &str, plural: &str) -> String {
    match keys {
        [only] => format!("phase \"{only}\" {singular}"),
        _ => format!(
            "phases {} {plural}",
            keys.iter()
                .map(|key| format!("\"{key}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub(super) fn skill_problems<'a>(
    board: &str,
    phases: impl IntoIterator<Item = &'a PhaseProjection>,
    env: &SkillEnv<'_>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for phase in phases {
        if phase.kind != "working" {
            continue;
        }
        let Some(skill) = phase
            .runner
            .get("skill")
            .and_then(Value::as_str)
            .filter(|skill| !skill.is_empty())
        else {
            continue;
        };
        let context = phase
            .runner
            .get("context")
            .and_then(Value::as_str)
            .unwrap_or("work");
        let where_ = format!("Board '{board}' phase '{}'", phase.key);
        let known = FACTORY_SKILL_NAMES.contains(&skill)
            || env.project_skills.contains(skill)
            || (env.local_skill_exists)(skill);
        if !known {
            problems.push(format!(
                "{where_} runs skill '{skill}', but no such skill exists. Pass it in MastraFactory({{ skills }}), add factory-skills/{skill}/SKILL.md, or create it in Settings › Skills."
            ));
        } else if REVIEW_ONLY_SKILLS.contains(&skill) && context != "review" {
            problems.push(format!(
                "{where_} runs review skill '{skill}' in the '{context}' context; review skills only load in the 'review' context."
            ));
        }
    }
    problems
}
