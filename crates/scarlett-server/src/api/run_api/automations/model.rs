use std::sync::LazyLock;

use croner::parser::{CronParser, Seconds, Year};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

static SCHEDULE_CRON_PARSER: LazyLock<CronParser> = LazyLock::new(|| {
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .year(Year::Disallowed)
        .build()
});

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitTarget {
    pub repo: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RunTarget {
    Git(GitTarget),
    None {},
    Folder { path: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    Api(ApiTrigger),
    Schedule(ScheduleTrigger),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiTrigger {
    pub id: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleTrigger {
    pub id: String,
    pub enabled: bool,
    pub expression: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationReplace {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub environment_id: Option<String>,
    pub target: RunTarget,
    pub workflow: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_source: Option<GitTarget>,
    #[serde(default)]
    pub triggers: Vec<Trigger>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationDraft {
    pub id: String,
    #[serde(flatten)]
    pub replacement: AutomationReplace,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Automation {
    pub id: String,
    pub revision: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub environment_id: Option<String>,
    pub last_error: Option<String>,
    pub target: RunTarget,
    pub workflow: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_source: Option<GitTarget>,
    pub triggers: Vec<Trigger>,
}

impl Automation {
    pub fn new(id: String, replacement: AutomationReplace) -> Result<Self, String> {
        let revision = revision(&replacement)?;
        Ok(Self {
            id,
            revision,
            name: replacement.name,
            description: replacement.description,
            environment_id: replacement.environment_id,
            last_error: None,
            target: replacement.target,
            workflow: replacement.workflow,
            workflow_source: replacement.workflow_source,
            triggers: replacement.triggers,
        })
    }

    pub fn enabled_api_trigger(&self) -> Option<&ApiTrigger> {
        self.triggers.iter().find_map(|trigger| match trigger {
            Trigger::Api(trigger) if trigger.enabled => Some(trigger),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationId(String);

impl AutomationId {
    pub fn new(value: String) -> Result<Self, String> {
        if valid_id(&value, false) {
            Ok(Self(value))
        } else {
            Err(format!(
                "automation id {value:?} must match [a-z0-9][a-z0-9-]{{0,62}}"
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for AutomationId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

pub fn validate_trigger_id(value: &str) -> Result<(), String> {
    if valid_id(value, true) {
        Ok(())
    } else {
        Err(format!(
            "automation trigger id {value:?} must match [a-z0-9][a-z0-9_-]{{0,62}}"
        ))
    }
}

fn valid_id(value: &str, trigger: bool) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && value.len() <= 63
        && bytes.all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || byte == b'-'
                || trigger && byte == b'_'
        })
}

pub fn validate_revision(value: &str) -> Result<(), String> {
    if value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(format!("invalid automation revision: {value:?}"))
    }
}

pub fn normalize_replacement(value: AutomationReplace) -> Result<AutomationReplace, String> {
    normalize_replacement_with_environment(value, true)
}

pub fn normalize_stored(value: AutomationReplace) -> Result<AutomationReplace, String> {
    normalize_replacement_with_environment(value, false)
}

fn normalize_replacement_with_environment(
    mut value: AutomationReplace,
    require_environment: bool,
) -> Result<AutomationReplace, String> {
    value.environment_id = value
        .environment_id
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty());
    if value.name.trim().is_empty() {
        return Err("automation name must not be empty".to_owned());
    }
    if require_environment && value.environment_id.is_none() {
        return Err("automation environment is required".to_owned());
    }
    value.target = normalize_target(value.target)?;
    value.workflow_source = value
        .workflow_source
        .map(normalize_git)
        .transpose()
        .map_err(|_| "automation workflow source is invalid".to_owned())?;
    validate_workflow(&value.workflow)?;
    validate_nul(&value)?;
    normalize_triggers(&mut value.triggers)?;
    Ok(value)
}

fn normalize_triggers(triggers: &mut Vec<Trigger>) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    let mut api_enabled = false;
    let mut api_seen = false;
    let mut schedules = Vec::new();
    for trigger in triggers.drain(..) {
        let id = trigger_id(&trigger);
        validate_trigger_id(id)?;
        if !seen.insert(id.to_owned()) {
            return Err(format!("duplicate automation trigger id {id:?}"));
        }
        match trigger {
            Trigger::Api(trigger) => {
                if api_seen {
                    return Err("automation can have at most one API trigger".to_owned());
                }
                api_seen = true;
                api_enabled |= trigger.enabled;
            }
            Trigger::Schedule(trigger) => {
                if trigger.expression.split_whitespace().count() != 5 {
                    return Err(format!(
                        "schedule trigger {:?} cron expression {:?} must have five fields",
                        trigger.id, trigger.expression
                    ));
                }
                validate_cron(&trigger.expression).map_err(|_| {
                    format!(
                        "schedule trigger {:?} cron expression {:?} is invalid",
                        trigger.id, trigger.expression
                    )
                })?;
                schedules.push(trigger);
            }
        }
    }
    if api_enabled && schedules.iter().any(|trigger| trigger.id == "manual") {
        return Err("duplicate automation trigger id \"manual\"".to_owned());
    }
    if api_enabled {
        triggers.push(Trigger::Api(ApiTrigger {
            id: "manual".to_owned(),
            enabled: true,
        }));
    }
    triggers.extend(schedules.into_iter().map(Trigger::Schedule));
    Ok(())
}

pub fn trigger_id(trigger: &Trigger) -> &str {
    match trigger {
        Trigger::Api(trigger) => &trigger.id,
        Trigger::Schedule(trigger) => &trigger.id,
    }
}

fn normalize_target(target: RunTarget) -> Result<RunTarget, String> {
    match target {
        RunTarget::Git(target) => {
            Ok(RunTarget::Git(normalize_git(target).map_err(|_| {
                "automation Git target is invalid".to_owned()
            })?))
        }
        RunTarget::None {} => Err(
            "automation target kind \"none\" is not supported; only Git targets are accepted"
                .to_owned(),
        ),
        RunTarget::Folder { .. } => Err(
            "automation target kind \"folder\" is not supported; only Git targets are accepted"
                .to_owned(),
        ),
    }
}

fn normalize_git(mut target: GitTarget) -> Result<GitTarget, String> {
    validate_repository(&target.repo)?;
    if !valid_ref(&target.branch, true) {
        return Err("invalid branch: expected a canonical bare Git branch name".to_owned());
    }
    if let Some(tag) = &target.tag
        && !valid_ref(tag, false)
    {
        return Err("invalid tag: expected a canonical bare Git tag name".to_owned());
    }
    target.sha = target
        .sha
        .as_deref()
        .map(|sha| {
            if sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                Ok(sha.to_ascii_lowercase())
            } else {
                Err("invalid SHA: expected exactly 40 ASCII hexadecimal characters".to_owned())
            }
        })
        .transpose()?;
    Ok(target)
}

fn validate_repository(value: &str) -> Result<(), String> {
    let Some((owner, repo)) = value.split_once('/') else {
        return Err("target repository must be a valid GitHub owner/name slug".to_owned());
    };
    let owner_valid = !owner.is_empty()
        && owner.len() <= 39
        && owner
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && owner
            .bytes()
            .last()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    let repo_valid = !repo.is_empty()
        && repo.len() <= 100
        && repo != "."
        && repo != ".."
        && !repo.contains('/')
        && repo
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if owner_valid && repo_valid {
        Ok(())
    } else {
        Err("target repository must be a valid GitHub owner/name slug".to_owned())
    }
}

fn valid_ref(value: &str, branch: bool) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value.trim() == value
        && value != "HEAD"
        && value != "@"
        && !(branch && value.starts_with("heads/"))
        && !value.starts_with("tags/")
        && !value.starts_with("refs/")
        && !(value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        && !value.starts_with(['/', '-', '.'])
        && !value.ends_with(['/', '.'])
        && !value.contains("..")
        && !value.contains("//")
        && !value.contains("@{")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-'))
        && value.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part
                    .rsplit_once('.')
                    .is_some_and(|(_, extension)| extension == "lock")
        })
}

fn validate_workflow(value: &str) -> Result<(), String> {
    let valid = !value.is_empty()
        && value.len() <= 255
        && value.trim() == value
        && !value.starts_with(['/', '~'])
        && !value.ends_with('/')
        && !value.contains("//")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-'))
        && value
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if valid {
        Ok(())
    } else {
        Err(format!("workflow selector {value:?} is not safe"))
    }
}

fn validate_cron(expression: &str) -> Result<(), String> {
    SCHEDULE_CRON_PARSER
        .parse(expression)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn validate_nul(value: &AutomationReplace) -> Result<(), String> {
    let mut strings = vec![
        ("name", value.name.as_str()),
        ("workflow", value.workflow.as_str()),
    ];
    strings.extend(
        value
            .description
            .as_deref()
            .map(|value| ("description", value)),
    );
    strings.extend(
        value
            .environment_id
            .as_deref()
            .map(|value| ("environment_id", value)),
    );
    if let RunTarget::Git(target) = &value.target {
        strings.extend([
            ("target.repo", target.repo.as_str()),
            ("target.branch", target.branch.as_str()),
        ]);
        strings.extend(target.tag.as_deref().map(|value| ("target.tag", value)));
        strings.extend(target.sha.as_deref().map(|value| ("target.sha", value)));
    }
    if let Some(source) = &value.workflow_source {
        strings.extend([
            ("workflow_source.repo", source.repo.as_str()),
            ("workflow_source.branch", source.branch.as_str()),
        ]);
        strings.extend(
            source
                .tag
                .as_deref()
                .map(|value| ("workflow_source.tag", value)),
        );
        strings.extend(
            source
                .sha
                .as_deref()
                .map(|value| ("workflow_source.sha", value)),
        );
    }
    for trigger in &value.triggers {
        strings.push(("trigger.id", trigger_id(trigger)));
        if let Trigger::Schedule(trigger) = trigger {
            strings.push(("trigger.expression", &trigger.expression));
        }
    }
    if let Some((field, _)) = strings.into_iter().find(|(_, value)| value.contains('\0')) {
        Err(format!("{field} contains a NUL character"))
    } else {
        Ok(())
    }
}

pub fn canonical_bytes(replacement: &AutomationReplace) -> Result<Vec<u8>, String> {
    #[derive(Serialize)]
    #[serde(deny_unknown_fields)]
    struct Persisted<'a> {
        name: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: &'a Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        environment_id: &'a Option<String>,
        target: &'a RunTarget,
        workflow: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        workflow_source: &'a Option<GitTarget>,
        triggers: &'a [Trigger],
    }
    toml::to_string_pretty(&Persisted {
        name: &replacement.name,
        description: &replacement.description,
        environment_id: &replacement.environment_id,
        target: &replacement.target,
        workflow: &replacement.workflow,
        workflow_source: &replacement.workflow_source,
        triggers: &replacement.triggers,
    })
    .map(String::into_bytes)
    .map_err(|error| error.to_string())
}

pub fn revision(replacement: &AutomationReplace) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(canonical_bytes(replacement)?)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replacement() -> AutomationReplace {
        serde_json::from_value(serde_json::json!({
            "name": "Nightly",
            "environment_id": "default",
            "target": {"kind": "git", "repo": "example-org/engine", "branch": "main"},
            "workflow": "release",
            "triggers": [{"type": "api", "id": "anything", "enabled": true}]
        }))
        .unwrap_or_else(|error| panic!("fixture: {error}"))
    }

    #[test]
    fn canonical_revision_matches_upstream_bytes() {
        let value = normalize_replacement(replacement())
            .unwrap_or_else(|error| panic!("normalize: {error}"));
        assert_eq!(
            canonical_bytes(&value).unwrap_or_else(|error| panic!("bytes: {error}")),
            concat!(
                "name = \"Nightly\"\n",
                "environment_id = \"default\"\n",
                "workflow = \"release\"\n\n",
                "[target]\n",
                "kind = \"git\"\n",
                "repo = \"example-org/engine\"\n",
                "branch = \"main\"\n\n",
                "[[triggers]]\n",
                "type = \"api\"\n",
                "id = \"manual\"\n",
                "enabled = true\n"
            )
            .as_bytes()
        );
        assert_eq!(
            revision(&value).unwrap_or_else(|error| panic!("revision: {error}")),
            "bc26bacc9ed091f4f171c8fdaf45cd319549a50b4291a5c93205028094abf385"
        );
    }

    #[test]
    fn normalizes_api_trigger_and_preserves_schedule_order() {
        let mut value = replacement();
        value.triggers.extend([
            Trigger::Schedule(ScheduleTrigger {
                id: "z-last".to_owned(),
                enabled: false,
                expression: "0 3 * * *".to_owned(),
            }),
            Trigger::Schedule(ScheduleTrigger {
                id: "a-first".to_owned(),
                enabled: true,
                expression: "0 4 * * *".to_owned(),
            }),
        ]);
        let value =
            normalize_replacement(value).unwrap_or_else(|error| panic!("normalize: {error}"));
        assert_eq!(trigger_id(&value.triggers[0]), "manual");
        assert_eq!(trigger_id(&value.triggers[1]), "z-last");
        assert_eq!(trigger_id(&value.triggers[2]), "a-first");
        assert!(matches!(
            &value.triggers[1],
            Trigger::Schedule(ScheduleTrigger { enabled: false, .. })
        ));
    }

    #[test]
    fn removes_disabled_api_trigger() {
        let mut value = replacement();
        value.triggers[0] = Trigger::Api(ApiTrigger {
            id: "custom".to_owned(),
            enabled: false,
        });
        let value =
            normalize_replacement(value).unwrap_or_else(|error| panic!("normalize: {error}"));
        assert!(value.triggers.is_empty());
    }

    #[test]
    fn rejects_duplicate_and_invalid_triggers() {
        let mut value = replacement();
        value.triggers.push(Trigger::Api(ApiTrigger {
            id: "manual".to_owned(),
            enabled: false,
        }));
        assert!(normalize_replacement(value).is_err());
        let mut value = replacement();
        value.triggers.push(Trigger::Schedule(ScheduleTrigger {
            id: "bad".to_owned(),
            enabled: true,
            expression: "99 * * * *".to_owned(),
        }));
        assert!(normalize_replacement(value).is_err());
    }

    #[test]
    fn rejects_non_git_targets_and_bad_git_coordinates() {
        let mut value = replacement();
        value.target = RunTarget::None {};
        assert!(normalize_replacement(value).is_err());
        let mut value = replacement();
        value.target = RunTarget::Git(GitTarget {
            repo: "bad".to_owned(),
            branch: "refs/heads/main".to_owned(),
            tag: None,
            sha: None,
        });
        assert!(normalize_replacement(value).is_err());
    }

    #[test]
    fn rejects_nul_with_its_field_name() {
        let mut value = replacement();
        value.name = "bad\0name".to_owned();
        assert_eq!(
            normalize_replacement(value).err().as_deref(),
            Some("name contains a NUL character")
        );
    }

    #[test]
    fn canonicalizes_commit_sha() {
        let mut value = replacement();
        value.target = RunTarget::Git(GitTarget {
            repo: "example-org/engine".to_owned(),
            branch: "main".to_owned(),
            tag: None,
            sha: Some("ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned()),
        });
        let value =
            normalize_replacement(value).unwrap_or_else(|error| panic!("normalize: {error}"));
        let RunTarget::Git(target) = value.target else {
            panic!("Git target expected");
        };
        assert_eq!(
            target.sha.as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef01")
        );
    }
}
