use serde_json::Value;

use super::super::factory_projects::is_uuid;

const MAX_NAME_LENGTH: usize = 200;
const MAX_REPOSITORY_COMMAND_LENGTH: usize = 2_000;
const MAX_BRANCH_LENGTH: usize = 255;

pub(super) struct ConnectionInput {
    pub integration_id: String,
    pub installation_id: String,
}

pub(super) struct RepositoryLinkInput {
    pub repository_id: Option<String>,
    pub by_slug: bool,
    pub branch: Option<String>,
    pub setup_command: Option<String>,
    pub teardown_command: Option<String>,
    pub select_intake: bool,
}

#[derive(Default)]
pub(super) struct RepositoryUpdateInput {
    pub branch: Option<Option<String>>,
    pub setup_command: Option<Option<String>>,
    pub teardown_command: Option<Option<String>>,
}

impl RepositoryUpdateInput {
    fn is_empty(&self) -> bool {
        self.branch.is_none() && self.setup_command.is_none() && self.teardown_command.is_none()
    }
}

fn js_trim(raw: &str) -> &str {
    raw.trim_matches(|c: char| {
        matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}'
            | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
    })
}

fn control_character(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}'))
}

enum OptionalString {
    Absent,
    Invalid,
    Value(Option<String>),
}

fn parse_optional_string(value: Option<&Value>, max_length: usize) -> OptionalString {
    let Some(value) = value else {
        return OptionalString::Absent;
    };
    if value.is_null() {
        return OptionalString::Value(None);
    }
    let Some(text) = value.as_str() else {
        return OptionalString::Invalid;
    };
    let normalized = js_trim(text);
    if normalized.is_empty() {
        return OptionalString::Value(None);
    }
    if normalized.encode_utf16().count() > max_length || control_character(normalized) {
        return OptionalString::Invalid;
    }
    OptionalString::Value(Some(normalized.to_owned()))
}

pub(super) fn parse_connection_input(value: Option<&Value>) -> Option<ConnectionInput> {
    let object = value?.as_object()?;
    let integration_id = object
        .get("integrationId")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|integration_id| !integration_id.is_empty())?;
    let installation_id = object
        .get("installationId")
        .and_then(Value::as_str)
        .filter(|installation_id| is_uuid(installation_id))?;
    Some(ConnectionInput {
        integration_id: integration_id.to_owned(),
        installation_id: installation_id.to_owned(),
    })
}

pub(super) fn parse_repository_link_input(value: Option<&Value>) -> Option<RepositoryLinkInput> {
    let object = value?.as_object()?;
    match object.get("selectIntake") {
        None | Some(Value::Bool(_)) => {}
        Some(_) => return None,
    }
    let repository_id = object
        .get("repositoryId")
        .and_then(Value::as_str)
        .filter(|repository_id| is_uuid(repository_id))
        .map(str::to_owned);
    let mut by_slug = false;
    if let Some(candidate @ Value::Object(_)) = object.get("repository") {
        let external_id = parse_optional_string(candidate.get("externalId"), MAX_NAME_LENGTH);
        let slug = parse_optional_string(candidate.get("slug"), MAX_NAME_LENGTH);
        if !matches!(
            (external_id, slug),
            (
                OptionalString::Value(Some(_)),
                OptionalString::Value(Some(_))
            )
        ) {
            return None;
        }
        by_slug = true;
    }
    if repository_id.is_none() && !by_slug {
        return None;
    }
    let field =
        |key: &str, max_length: usize| match parse_optional_string(object.get(key), max_length) {
            OptionalString::Absent => Ok(None),
            OptionalString::Value(value) => Ok(value),
            OptionalString::Invalid => Err(()),
        };
    let branch = field("branch", MAX_BRANCH_LENGTH).ok()?;
    let setup_command = field("setupCommand", MAX_REPOSITORY_COMMAND_LENGTH).ok()?;
    let teardown_command = field("teardownCommand", MAX_REPOSITORY_COMMAND_LENGTH).ok()?;
    Some(RepositoryLinkInput {
        repository_id,
        by_slug,
        branch,
        setup_command,
        teardown_command,
        select_intake: object.get("selectIntake") != Some(&Value::Bool(false)),
    })
}

pub(super) fn parse_repository_update_input(
    value: Option<&Value>,
) -> Option<RepositoryUpdateInput> {
    let object = value?.as_object()?;
    let mut input = RepositoryUpdateInput::default();
    match parse_optional_string(object.get("branch"), MAX_BRANCH_LENGTH) {
        OptionalString::Invalid => return None,
        OptionalString::Absent => {}
        OptionalString::Value(branch) => input.branch = Some(branch),
    }
    match parse_optional_string(object.get("setupCommand"), MAX_REPOSITORY_COMMAND_LENGTH) {
        OptionalString::Invalid => return None,
        OptionalString::Absent => {}
        OptionalString::Value(setup_command) => input.setup_command = Some(setup_command),
    }
    match parse_optional_string(object.get("teardownCommand"), MAX_REPOSITORY_COMMAND_LENGTH) {
        OptionalString::Invalid => return None,
        OptionalString::Absent => {}
        OptionalString::Value(teardown_command) => input.teardown_command = Some(teardown_command),
    }
    (!input.is_empty()).then_some(input)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const INSTALLATION: &str = "5c000000-0000-4000-8000-0000000000a1";

    fn connection(value: Value) -> Option<ConnectionInput> {
        parse_connection_input(Some(&value))
    }

    #[test]
    fn parses_connection_input_like_the_shipped_route() {
        let input =
            connection(json!({"integrationId": " github ", "installationId": INSTALLATION}))
                .expect("valid connection");
        assert_eq!(input.integration_id, "github");
        assert_eq!(input.installation_id, INSTALLATION);
        let upper = INSTALLATION.to_uppercase();
        assert!(connection(json!({"integrationId": "github", "installationId": upper})).is_some());
        for invalid in [
            json!(null),
            json!("github"),
            json!([]),
            json!({}),
            json!({"installationId": INSTALLATION}),
            json!({"integrationId": "  ", "installationId": INSTALLATION}),
            json!({"integrationId": 4, "installationId": INSTALLATION}),
            json!({"integrationId": "github"}),
            json!({"integrationId": "github", "installationId": "abc"}),
            json!({"integrationId": "github", "installationId": 7}),
        ] {
            assert!(connection(invalid.clone()).is_none(), "{invalid}");
        }
        assert!(parse_connection_input(None).is_none());
    }

    #[test]
    fn parses_repository_link_input_like_the_shipped_route() {
        let input = parse_repository_link_input(Some(&json!({
            "repositoryId": INSTALLATION, "branch": " feat/x ", "setupCommand": "  npm ci ",
            "teardownCommand": "", "selectIntake": true
        })))
        .expect("valid link");
        assert_eq!(input.repository_id.as_deref(), Some(INSTALLATION));
        assert_eq!(input.branch.as_deref(), Some("feat/x"));
        assert_eq!(input.setup_command.as_deref(), Some("npm ci"));
        assert_eq!(input.teardown_command, None);
        assert!(input.select_intake);
        assert!(!input.by_slug);

        let cleared = parse_repository_link_input(Some(&json!({
            "repositoryId": INSTALLATION, "branch": null, "setupCommand": null, "teardownCommand": null
        })))
        .expect("nullable link");
        assert_eq!(
            (
                cleared.branch,
                cleared.setup_command,
                cleared.teardown_command
            ),
            (None, None, None)
        );
        assert!(cleared.select_intake);

        let resolved = parse_repository_link_input(Some(&json!({
            "repository": {"externalId": " 7001 ", "slug": "acme/alpha"}
        })))
        .expect("repository input");
        assert!(resolved.by_slug);
        assert!(resolved.select_intake);

        for invalid in [
            json!(null),
            json!("x"),
            json!({}),
            json!({"selectIntake": "yes", "repositoryId": INSTALLATION}),
            json!({"repositoryId": "abc"}),
            json!({"repository": {"externalId": "7001"}}),
            json!({"repository": {"slug": "acme/alpha"}}),
            json!({"repository": {"externalId": 7, "slug": "acme/alpha"}}),
            json!({"repositoryId": INSTALLATION, "branch": 7}),
            json!({"repositoryId": INSTALLATION, "branch": "x".repeat(256)}),
            json!({"repositoryId": INSTALLATION, "setupCommand": "x".repeat(2001)}),
            json!({"repositoryId": INSTALLATION, "teardownCommand": "a\u{0}b"}),
            json!({"repositoryId": INSTALLATION, "teardownCommand": "a\u{7f}b"}),
            json!({"repositoryId": INSTALLATION, "teardownCommand": "a\u{b}b"}),
            json!({"repository": {"externalId": "x".repeat(201), "slug": "acme/alpha"}}),
            json!({"repository": {"externalId": "7001", "slug": "😀".repeat(201)}}),
            json!({"repository": {"externalId": "7001", "slug": " "}}),
            json!({"repository": {"externalId": null, "slug": "acme/alpha"}}),
        ] {
            assert!(
                parse_repository_link_input(Some(&invalid.clone())).is_none(),
                "{invalid}"
            );
        }
        let boundary = parse_repository_link_input(Some(&json!({
            "repositoryId": INSTALLATION, "branch": "b".repeat(255), "setupCommand": "s".repeat(2000)
        })))
        .expect("boundary lengths");
        assert_eq!(
            boundary.branch.as_deref().map(|branch| branch.len()),
            Some(255)
        );
        assert_eq!(
            boundary
                .setup_command
                .as_deref()
                .map(|command| command.len()),
            Some(2000)
        );
        let control_free = parse_repository_link_input(Some(&json!({
            "repositoryId": INSTALLATION, "branch": "a\u{9}b\u{a}c\u{d}d"
        })))
        .expect("tab, newline and carriage return are not control characters here");
        assert_eq!(control_free.branch.as_deref(), Some("a\tb\nc\rd"));
        assert!(parse_repository_link_input(None).is_none());
    }

    #[test]
    fn parses_repository_update_input_like_the_shipped_handlers() {
        let input = parse_repository_update_input(Some(&json!({
            "branch": " feat/patched ", "setupCommand": "make patched", "teardownCommand": null
        })))
        .expect("valid update");
        assert_eq!(input.branch, Some(Some("feat/patched".to_owned())));
        assert_eq!(input.setup_command, Some(Some("make patched".to_owned())));
        assert_eq!(input.teardown_command, Some(None));

        let cleared = parse_repository_update_input(Some(&json!({"teardownCommand": "  "})))
            .expect("clearing update");
        assert_eq!(cleared.teardown_command, Some(None));
        assert!(cleared.branch.is_none() && cleared.setup_command.is_none());

        for invalid in [
            json!(null),
            json!([]),
            json!({}),
            json!({"unknown": "x"}),
            json!({"branch": 7}),
            json!({"branch": "x".repeat(256)}),
            json!({"setupCommand": "x".repeat(2001)}),
            json!({"teardownCommand": "a\u{0}b"}),
            json!({"branch": "ok", "setupCommand": false}),
        ] {
            assert!(
                parse_repository_update_input(Some(&invalid.clone())).is_none(),
                "{invalid}"
            );
        }
        assert!(parse_repository_update_input(None).is_none());
    }
}
