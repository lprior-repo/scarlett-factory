//! Request-boundary parser for `updateProjectEnvironmentBodySchema` in Factory routes.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;

pub(super) struct Patch {
    pub(super) sandbox_working_directory: Option<Option<String>>,
    pub(super) workspace_setup_command: Option<Option<String>>,
    pub(super) settings: Option<Map<String, Value>>,
    pub(super) build_triggers: bool,
    pub(super) repositories: Option<Vec<RepositoryPatch>>,
}

pub(super) struct RepositoryPatch {
    pub(super) id: String,
    pub(super) position: Option<i32>,
    pub(super) in_environment: Option<bool>,
    pub(super) setup_command: Option<Option<String>>,
    pub(super) teardown_command: Option<Option<String>>,
}

pub(super) fn parse(value: Value) -> Option<Patch> {
    let object = value.as_object()?;
    let sandbox_working_directory = object
        .get("sandboxWorkingDirectory")
        .map(|value| nullable_trimmed(value, 1_000))
        .transpose_option()?;
    if sandbox_working_directory.as_ref().is_some_and(|directory| {
        directory
            .as_ref()
            .is_some_and(|path| !path.starts_with('/'))
    }) {
        return None;
    }
    let workspace_setup_command = object
        .get("workspaceSetupCommand")
        .map(|value| nullable_trimmed(value, 2_000))
        .transpose_option()?;
    let settings = object
        .get("settings")
        .map(parse_settings)
        .transpose_option()?;
    let build_triggers = match object.get("buildTriggers") {
        Some(value) => {
            parse_build_triggers(value)?;
            true
        }
        None => false,
    };
    let repositories = object
        .get("repositories")
        .map(parse_repositories)
        .transpose_option()?;

    (sandbox_working_directory.is_some()
        || workspace_setup_command.is_some()
        || settings.is_some()
        || build_triggers
        || repositories.is_some())
    .then_some(Patch {
        sandbox_working_directory,
        workspace_setup_command,
        settings,
        build_triggers,
        repositories,
    })
}

// Converts Option<Option<T>> with an inner parsing Option, preserving absent vs null.
trait TransposeOption<T> {
    fn transpose_option(self) -> Option<Option<T>>;
}

impl<T> TransposeOption<T> for Option<Option<T>> {
    fn transpose_option(self) -> Option<Option<T>> {
        match self {
            Some(Some(value)) => Some(Some(value)),
            Some(None) => None,
            None => Some(None),
        }
    }
}

fn nullable_trimmed(value: &Value, max_utf16: usize) -> Option<Option<String>> {
    let Some(text) = value.as_str() else {
        return value.is_null().then_some(None);
    };
    let text = text.trim_matches(is_whitespace);
    (text.encode_utf16().count() <= max_utf16).then(|| (!text.is_empty()).then(|| text.to_owned()))
}

fn parse_settings(value: &Value) -> Option<Map<String, Value>> {
    let settings = value.as_object()?;
    Some(settings.clone())
}

fn parse_build_triggers(value: &Value) -> Option<()> {
    let triggers = value.as_object()?;
    if let Some(schedule) = triggers.get("schedule") {
        let schedule = schedule.as_object()?;
        schedule.get("enabled")?.as_bool()?;
        for key in ["cron", "timezone"] {
            if let Some(value) = schedule.get(key) {
                let text = value.as_str()?;
                let text = text.trim_matches(is_whitespace);
                if text.is_empty() || text.encode_utf16().count() > 100 {
                    return None;
                }
            }
        }
    }
    if let Some(push) = triggers.get("push") {
        let push = push.as_object()?;
        if push.get("enabled").is_some_and(|value| !value.is_boolean()) {
            return None;
        }
        if let Some(minutes) = push.get("debounceMinutes")
            && !valid_integer(minutes, 0.0, 1_440.0)
        {
            return None;
        }
    }
    Some(())
}

fn parse_repositories(value: &Value) -> Option<Vec<RepositoryPatch>> {
    let entries = value.as_array()?;
    if entries.len() > 100 {
        return None;
    }
    let parsed = entries
        .iter()
        .map(parse_repository)
        .collect::<Option<Vec<_>>>()?;
    let ids = parsed
        .iter()
        .map(|entry| entry.id.as_str())
        .collect::<HashSet<_>>();
    if ids.len() != parsed.len() {
        return None;
    }
    let positions = parsed
        .iter()
        .filter_map(|entry| entry.position)
        .collect::<Vec<_>>();
    if !positions.is_empty() {
        if positions.len() != parsed.len() {
            return None;
        }
        let mut sorted = positions;
        sorted.sort_unstable();
        if sorted
            .iter()
            .enumerate()
            .any(|(index, position)| *position != index as i32 + 1)
        {
            return None;
        }
    }
    Some(parsed)
}

fn parse_repository(value: &Value) -> Option<RepositoryPatch> {
    let object = value.as_object()?;
    let id = object.get("projectRepositoryId")?.as_str()?;
    if !is_uuid(id) {
        return None;
    }
    let position = object
        .get("position")
        .map(parse_position)
        .transpose_option()?;
    let in_environment = match object.get("inEnvironment") {
        Some(value) => Some(value.as_bool()?),
        None => None,
    };
    let setup_command = object
        .get("setupCommand")
        .map(|value| nullable_trimmed(value, 2_000))
        .transpose_option()?;
    let teardown_command = object
        .get("teardownCommand")
        .map(|value| nullable_trimmed(value, 2_000))
        .transpose_option()?;
    Some(RepositoryPatch {
        id: id.to_owned(),
        position,
        in_environment,
        setup_command,
        teardown_command,
    })
}

fn parse_position(value: &Value) -> Option<i32> {
    let number = value.as_f64()?;
    if !valid_integer(value, 1.0, 9_007_199_254_740_991.0) || number > f64::from(i32::MAX) {
        return None;
    }
    // The permutation check then bounds every accepted position by its <=100 entries.
    Some(number as i32)
}

fn valid_integer(value: &Value, min: f64, max: f64) -> bool {
    let Some(number) = value.as_f64() else {
        return false;
    };
    number.is_finite()
        && number.fract() == 0.0
        && number >= min
        && number <= max
        && number.abs() <= 9_007_199_254_740_991.0
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::parse;

    const A: &str = "01234567-89ab-cdef-0123-456789abcdef";
    const B: &str = "11234567-89ab-cdef-0123-456789abcdef";

    #[test]
    fn parses_nullable_trimmed_fields_and_utf16_limits() {
        let patch = parse(json!({
            "sandboxWorkingDirectory": "\u{feff} /workspace \u{a0}",
            "workspaceSetupCommand": "  ",
            "repositories": [{"projectRepositoryId": A, "setupCommand": null}],
            "settings": {"remove": null, "kept": {"any": true}}
        }))
        .expect("valid patch");
        assert_eq!(
            patch.sandbox_working_directory,
            Some(Some("/workspace".into()))
        );
        assert_eq!(patch.workspace_setup_command, Some(None));
        assert_eq!(
            patch.repositories.as_ref().unwrap()[0].setup_command,
            Some(None)
        );
        assert!(patch.settings.unwrap()["remove"].is_null());
        assert!(parse(json!({"sandboxWorkingDirectory": "😀".repeat(501)})).is_none());
        assert!(parse(json!({"workspaceSetupCommand": "😀".repeat(1001)})).is_none());
    }

    #[test]
    fn repository_positions_are_unique_and_a_complete_reorder() {
        assert!(
            parse(json!({"repositories": [
                {"projectRepositoryId": A, "position": 2},
                {"projectRepositoryId": B, "position": 1}
            ]}))
            .is_some()
        );
        assert!(
            parse(json!({"repositories": [
                {"projectRepositoryId": A}, {"projectRepositoryId": A}
            ]}))
            .is_none()
        );
        assert!(
            parse(json!({"repositories": [
                {"projectRepositoryId": A, "position": 1},
                {"projectRepositoryId": B}
            ]}))
            .is_none()
        );
        assert!(
            parse(json!({"repositories": [
                {"projectRepositoryId": A, "position": 1},
                {"projectRepositoryId": B, "position": 1}
            ]}))
            .is_none()
        );
    }

    #[test]
    fn positions_match_javascript_number_integer_and_safe_range_behavior() {
        assert!(
            parse(json!({"repositories": [{"projectRepositoryId": A, "position": 1.0}]})).is_some()
        );
        assert!(
            parse(json!({"repositories": [{"projectRepositoryId": A, "position": 1.5}]})).is_none()
        );
        assert!(
            parse(json!({"repositories": [{"projectRepositoryId": A, "position": 0}]})).is_none()
        );
        assert!(parse(json!({"repositories": [{"projectRepositoryId": A, "position": 9007199254740992_i64}]})).is_none());
        assert!(
            parse(
                json!({"repositories": [{"projectRepositoryId": A, "position": 4294967297_i64}]})
            )
            .is_none()
        );
    }

    #[test]
    fn malformed_build_triggers_reject_the_whole_patch_before_valid_builds_are_flagged() {
        assert!(parse(json!({"buildTriggers": {"push": {"debounceMinutes": 1441}}})).is_none());
        assert!(parse(json!({"buildTriggers": {"schedule": {"cron": "  "}}})).is_none());
        assert!(parse(json!({"buildTriggers": {"schedule": {"enabled": "yes"}}})).is_none());
        assert!(
            parse(json!({"buildTriggers": {"push": {"enabled": true}}}))
                .is_some_and(|patch| patch.build_triggers)
        );
    }
}
