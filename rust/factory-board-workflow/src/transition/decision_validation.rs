//! Factory rule decision validation (`rules/validation.js` `validateFactoryRuleDecision`,
//! `validateFactoryRuleDecisions`). Ensures decisions are well-formed before persistence.

use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// Factory rule validation errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationFailure(pub String);

impl std::fmt::Display for ValidationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Factory rule validation error: {}", self.0)
    }
}

impl std::error::Error for ValidationFailure {}

/// Validates a single factory rule decision.
pub fn validate_factory_rule_decision(
    value: &Value,
) -> Result<Map<String, Value>, ValidationFailure> {
    let object = value.as_object().ok_or(ValidationFailure(
        "Factory rule decision must be an object.".to_owned(),
    ))?;

    let type_value = object.get("type").ok_or(ValidationFailure(
        "Factory rule decision type is required.".to_owned(),
    ))?;
    let type_str = type_value.as_str().ok_or(ValidationFailure(
        "Factory rule decision type must be a string.".to_owned(),
    ))?;

    match type_str {
        "reject" => validate_reject(object),
        "transition" => validate_transition(object),
        "routeEvent" => validate_route_event(object),
        "signalActivity" => validate_signal_activity(object),
        "upsertLinkedWorkItem" => validate_upsert_linked(object),
        "invokeSkill" => validate_invoke_skill(object),
        "sendMessage" => validate_send_message(object),
        "notify" => validate_notify(object),
        "dismissStaleReviews" => validate_dismiss_stale(object),
        _ => Err(ValidationFailure(
            "Factory rule decision type is unsupported.".to_owned(),
        )),
    }
}

/// Validates a list of decisions and returns their JSON values.
pub fn validate_factory_rule_decisions(values: &[Value]) -> Result<Vec<Value>, ValidationFailure> {
    let mut keys = HashSet::new();
    let mut results = Vec::new();

    for (i, value) in values.iter().enumerate() {
        let object = value
            .as_object()
            .ok_or(ValidationFailure("Decision must be an object.".to_owned()))?;
        let idempotency = bounded_string(
            object.get("idempotencyKey"),
            "Factory decision idempotencyKey",
            256,
        )?;

        if !keys.insert(idempotency.clone()) {
            return Err(ValidationFailure(format!(
                "Factory decisions require unique idempotency keys. Duplicate: {idempotency}"
            )));
        }

        let validated = validate_factory_rule_decision(value)?;
        results.push(Value::Object(validated));
    }

    Ok(results)
}

fn validate_reject(object: &Map<String, Value>) -> Result<Map<String, Value>, ValidationFailure> {
    let code = bounded_string(object.get("code"), "Factory rejection code", 512)?;
    let reason = bounded_string(object.get("reason"), "Factory rejection reason", 512)?;
    let mut result = Map::new();
    result.insert("type".to_owned(), json!("reject"));
    result.insert("code".to_owned(), json!(code));
    result.insert("reason".to_owned(), json!(reason));
    Ok(result)
}

fn validate_transition(
    object: &Map<String, Value>,
) -> Result<Map<String, Value>, ValidationFailure> {
    let board = board_identifier(object.get("board"), "Factory transition board")?;
    let stage = board_identifier(object.get("stage"), "Factory transition stage")?;
    let idempotency = bounded_string(
        object.get("idempotencyKey"),
        "Factory transition idempotencyKey",
        256,
    )?;
    let mut result = Map::new();
    result.insert("type".to_owned(), json!("transition"));
    result.insert("idempotencyKey".to_owned(), json!(idempotency));
    result.insert("board".to_owned(), json!(board));
    result.insert("stage".to_owned(), json!(stage));
    if let Some(msg) = object.get("message") {
        let msg_obj = msg.as_object().ok_or(ValidationFailure(
            "Factory transition message must be an object.".to_owned(),
        ))?;
        if let Some(text) =
            bounded_string_opt(msg_obj.get("text"), "Factory transition message text", 8192)
        {
            let mut msg_result = Map::new();
            msg_result.insert("text".to_owned(), json!(text));
            if let Some(role) = msg_obj.get("role") {
                if let Some(role_str) =
                    bounded_string_opt(Some(role), "Factory transition message role", 32)
                {
                    msg_result.insert("role".to_owned(), json!(role_str));
                }
            }
            result.insert("message".to_owned(), Value::Object(msg_result));
        }
    }
    if let Some(reenter) = object.get("reenter") {
        if reenter == &json!(true) {
            result.insert("reenter".to_owned(), json!(true));
        }
    }
    Ok(result)
}

fn validate_route_event(
    object: &Map<String, Value>,
) -> Result<Map<String, Value>, ValidationFailure> {
    let event = object.get("event").ok_or(ValidationFailure(
        "Factory routeEvent event is required.".to_owned(),
    ))?;
    let event_obj = event.as_object().ok_or(ValidationFailure(
        "Factory routeEvent event must be an object.".to_owned(),
    ))?;
    let event_type = bounded_string(event_obj.get("type"), "Factory routeEvent event type", 64)?;
    let idempotency = bounded_string(
        object.get("idempotencyKey"),
        "Factory routeEvent idempotencyKey",
        256,
    )?;
    let mut result = Map::new();
    result.insert("type".to_owned(), json!("routeEvent"));
    result.insert("idempotencyKey".to_owned(), json!(idempotency));
    let mut event_result = Map::new();
    event_result.insert("type".to_owned(), json!(event_type));
    result.insert("event".to_owned(), Value::Object(event_result));
    Ok(result)
}

fn validate_signal_activity(
    object: &Map<String, Value>,
) -> Result<Map<String, Value>, ValidationFailure> {
    let event = bounded_string(object.get("event"), "Factory signalActivity event", 64)?;
    let reference = bounded_string(
        object.get("reference"),
        "Factory signalActivity reference",
        256,
    )?;
    let url = bounded_string(object.get("url"), "Factory signalActivity url", 2048)?;
    let author_trusted =
        object
            .get("authorTrusted")
            .and_then(Value::as_bool)
            .ok_or(ValidationFailure(
                "Factory signalActivity authorTrusted must be a boolean.".to_owned(),
            ))?;
    let idempotency = bounded_string(
        object.get("idempotencyKey"),
        "Factory signalActivity idempotencyKey",
        256,
    )?;
    let mut result = Map::new();
    result.insert("type".to_owned(), json!("signalActivity"));
    result.insert("idempotencyKey".to_owned(), json!(idempotency));
    result.insert("event".to_owned(), json!(event));
    result.insert("reference".to_owned(), json!(reference));
    result.insert("url".to_owned(), json!(url));
    result.insert("authorTrusted".to_owned(), json!(author_trusted));
    if let Some(author) = object.get("author") {
        if let Some(author_str) =
            bounded_string_opt(Some(author), "Factory signalActivity author", 100)
        {
            result.insert("author".to_owned(), json!(author_str));
        }
    }
    Ok(result)
}

fn validate_upsert_linked(
    object: &Map<String, Value>,
) -> Result<Map<String, Value>, ValidationFailure> {
    let board = board_identifier(object.get("board"), "Factory linked work item board")?;
    let source = bounded_string(object.get("source"), "Factory linked work item source", 32)?;
    let source_key = bounded_string(
        object.get("sourceKey"),
        "Factory linked work item sourceKey",
        256,
    )?;
    let title = bounded_string(object.get("title"), "Factory linked work item title", 512)?;
    let stage = board_identifier(object.get("stage"), "Factory linked work item stage")?;
    let idempotency = bounded_string(
        object.get("idempotencyKey"),
        "Factory linked work item idempotencyKey",
        256,
    )?;
    let mut result = Map::new();
    result.insert("type".to_owned(), json!("upsertLinkedWorkItem"));
    result.insert("idempotencyKey".to_owned(), json!(idempotency));
    result.insert("board".to_owned(), json!(board));
    result.insert("source".to_owned(), json!(source));
    result.insert("sourceKey".to_owned(), json!(source_key));
    result.insert("title".to_owned(), json!(title));
    result.insert("stage".to_owned(), json!(stage));
    if let Some(desc) = object.get("description") {
        if let Some(desc_str) =
            bounded_string_opt(Some(desc), "Factory linked work item description", 8000)
        {
            result.insert("description".to_owned(), json!(desc_str));
        }
    }
    if let Some(url) = object.get("url") {
        if url != &json!(null) {
            if let Some(url_str) = url.as_str() {
                result.insert("url".to_owned(), json!(url_str));
            }
        }
    }
    Ok(result)
}

fn validate_invoke_skill(
    object: &Map<String, Value>,
) -> Result<Map<String, Value>, ValidationFailure> {
    let role = bounded_string(object.get("role"), "Factory skill role", 32)?;
    let idempotency = bounded_string(
        object.get("idempotencyKey"),
        "Factory skill idempotencyKey",
        256,
    )?;
    let mut result = Map::new();
    result.insert("type".to_owned(), json!("invokeSkill"));
    result.insert("idempotencyKey".to_owned(), json!(idempotency));
    result.insert("role".to_owned(), json!(role));

    if let Some(skill_name) = object.get("skillName") {
        let name = bounded_string(Some(skill_name), "Factory skill name", 128)?;
        result.insert("skillName".to_owned(), json!(name));
    } else if let Some(prompt) = object.get("prompt") {
        let prompt_str = bounded_string(Some(prompt), "Factory skill prompt", 8192)?;
        result.insert("prompt".to_owned(), json!(prompt_str));
    } else {
        return Err(ValidationFailure(
            "Factory skill invocation needs exactly one of skillName or prompt.".to_owned(),
        ));
    }

    if let Some(args) = object.get("arguments") {
        if let Some(args_str) = bounded_string_opt(Some(args), "Factory skill arguments", 4096) {
            result.insert("arguments".to_owned(), json!(args_str));
        }
    }
    if let Some(preceding) = object.get("precedingMessage") {
        if let Some(prec_str) =
            bounded_string_opt(Some(preceding), "Factory skill preceding message", 8192)
        {
            result.insert("precedingMessage".to_owned(), json!(prec_str));
        }
    }
    if let Some(cancel) = object.get("cancelInFlight") {
        if cancel == &json!(true) {
            result.insert("cancelInFlight".to_owned(), json!(true));
        }
    }
    if let Some(starts) = object.get("startsAfterOwnMove") {
        if starts == &json!(true) {
            result.insert("startsAfterOwnMove".to_owned(), json!(true));
        }
    }
    Ok(result)
}

fn validate_send_message(
    object: &Map<String, Value>,
) -> Result<Map<String, Value>, ValidationFailure> {
    let message = bounded_string(object.get("message"), "Factory message", 8192)?;
    let idempotency = bounded_string(
        object.get("idempotencyKey"),
        "Factory message idempotencyKey",
        256,
    )?;
    let mut result = Map::new();
    result.insert("type".to_owned(), json!("sendMessage"));
    result.insert("idempotencyKey".to_owned(), json!(idempotency));
    result.insert("message".to_owned(), json!(message));

    if let Some(role) = object.get("role") {
        if let Some(role_str) = bounded_string_opt(Some(role), "Factory message role", 32) {
            result.insert("role".to_owned(), json!(role_str));
        }
    }
    if let Some(priority) = object.get("priority") {
        if let Some(p) = bounded_string_opt(Some(priority), "Factory message priority", 16) {
            result.insert("priority".to_owned(), json!(p));
        }
    }
    if let Some(idle) = object.get("idleBehavior") {
        if let Some(i) = bounded_string_opt(Some(idle), "Factory message idle behavior", 16) {
            result.insert("idleBehavior".to_owned(), json!(i));
        }
    }
    if let Some(prepare) = object.get("prepareBinding") {
        if prepare == &json!(true) {
            result.insert("prepareBinding".to_owned(), json!(true));
        }
    }
    Ok(result)
}

fn validate_notify(object: &Map<String, Value>) -> Result<Map<String, Value>, ValidationFailure> {
    let title = bounded_string(object.get("title"), "Factory notification title", 512)?;
    let idempotency = bounded_string(
        object.get("idempotencyKey"),
        "Factory notification idempotencyKey",
        256,
    )?;
    let mut result = Map::new();
    result.insert("type".to_owned(), json!("notify"));
    result.insert("idempotencyKey".to_owned(), json!(idempotency));
    result.insert("title".to_owned(), json!(title));

    if let Some(body) = object.get("body") {
        if let Some(body_str) = bounded_string_opt(Some(body), "Factory notification body", 8192) {
            result.insert("body".to_owned(), json!(body_str));
        }
    }
    if let Some(level) = object.get("level") {
        if let Some(l) = bounded_string_opt(Some(level), "Factory notification level", 16) {
            result.insert("level".to_owned(), json!(l));
        }
    }
    Ok(result)
}

fn validate_dismiss_stale(
    object: &Map<String, Value>,
) -> Result<Map<String, Value>, ValidationFailure> {
    let installation =
        object
            .get("installationId")
            .and_then(Value::as_i64)
            .ok_or(ValidationFailure(
                "Factory dismiss stale reviews installationId must be a positive integer."
                    .to_owned(),
            ))?;
    if installation <= 0 {
        return Err(ValidationFailure(
            "Factory dismiss stale reviews installationId must be a positive integer.".to_owned(),
        ));
    }
    let repository = bounded_string(
        object.get("repository"),
        "Factory dismiss stale reviews repository",
        256,
    )?;
    let pr_number = object
        .get("pullRequestNumber")
        .and_then(Value::as_i64)
        .ok_or(ValidationFailure(
            "Factory dismiss stale reviews pullRequestNumber must be a positive integer."
                .to_owned(),
        ))?;
    if pr_number <= 0 {
        return Err(ValidationFailure(
            "Factory dismiss stale reviews pullRequestNumber must be a positive integer."
                .to_owned(),
        ));
    }
    let approving_review = bounded_string(
        object.get("approvingReviewId"),
        "Factory approving review id",
        256,
    )?;
    let approving_author = bounded_string(
        object.get("approvingAuthor"),
        "Factory approving review author",
        256,
    )?;
    let idempotency = bounded_string(
        object.get("idempotencyKey"),
        "Factory dismiss stale reviews idempotencyKey",
        256,
    )?;

    let mut result = Map::new();
    result.insert("type".to_owned(), json!("dismissStaleReviews"));
    result.insert("idempotencyKey".to_owned(), json!(idempotency));
    result.insert("installationId".to_owned(), json!(installation));
    result.insert("repository".to_owned(), json!(repository));
    result.insert("pullRequestNumber".to_owned(), json!(pr_number));
    result.insert("approvingReviewId".to_owned(), json!(approving_review));
    result.insert("approvingAuthor".to_owned(), json!(approving_author));
    Ok(result)
}

fn bounded_string(
    value: Option<&Value>,
    label: &str,
    max: usize,
) -> Result<String, ValidationFailure> {
    let s = value
        .and_then(Value::as_str)
        .ok_or(ValidationFailure(format!("{label} is required.")))?;
    if s.chars().count() > max {
        return Err(ValidationFailure(format!("{label} is too long.")));
    }
    Ok(s.to_owned())
}

fn bounded_string_opt(value: Option<&Value>, label: &str, max: usize) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .filter(|s| s.chars().count() <= max)
}

fn board_identifier(value: Option<&Value>, label: &str) -> Result<String, ValidationFailure> {
    let s = value
        .and_then(Value::as_str)
        .ok_or(ValidationFailure(format!("{label} is required.")))?;
    if s.chars().count() > 128 {
        return Err(ValidationFailure(format!("{label} is too long.")));
    }
    Ok(s.to_owned())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn value(json: &str) -> Value {
        serde_json::from_str(json).expect("invalid JSON")
    }

    #[test]
    fn valid_invoke_skill() {
        let decision = value(
            r#"{
                "type": "invokeSkill",
                "idempotencyKey": "key-1",
                "role": "agent",
                "skillName": "triage",
                "arguments": "Process this item",
                "startsAfterOwnMove": true
            }"#,
        );
        let result = validate_factory_rule_decision(&decision).expect("should be valid");
        assert_eq!(result.get("type").unwrap(), &json!("invokeSkill"));
        assert_eq!(result.get("idempotencyKey").unwrap(), &json!("key-1"));
        assert_eq!(result.get("role").unwrap(), &json!("agent"));
        assert_eq!(result.get("skillName").unwrap(), &json!("triage"));
        assert_eq!(result.get("startsAfterOwnMove").unwrap(), &json!(true));
    }

    #[test]
    fn valid_send_message() {
        let decision = value(
            r#"{
                "type": "sendMessage",
                "idempotencyKey": "key-2",
                "message": "Hello world"
            }"#,
        );
        let result = validate_factory_rule_decision(&decision).expect("should be valid");
        assert_eq!(result.get("type").unwrap(), &json!("sendMessage"));
        assert_eq!(result.get("message").unwrap(), &json!("Hello world"));
    }

    #[test]
    fn valid_transition() {
        let decision = value(
            r#"{
                "type": "transition",
                "idempotencyKey": "key-3",
                "board": "work",
                "stage": "review"
            }"#,
        );
        let result = validate_factory_rule_decision(&decision).expect("should be valid");
        assert_eq!(result.get("board").unwrap(), &json!("work"));
        assert_eq!(result.get("stage").unwrap(), &json!("review"));
    }

    #[test]
    fn valid_notify() {
        let decision = value(
            r#"{
                "type": "notify",
                "idempotencyKey": "key-4",
                "title": "Build failed",
                "level": "error"
            }"#,
        );
        let result = validate_factory_rule_decision(&decision).expect("should be valid");
        assert_eq!(result.get("title").unwrap(), &json!("Build failed"));
        assert_eq!(result.get("level").unwrap(), &json!("error"));
    }

    #[test]
    fn rejects_unknown_type() {
        let decision = value(r#"{"type": "invalid", "idempotencyKey": "key-5"}"#);
        let result = validate_factory_rule_decision(&decision);
        assert!(result.is_err());
    }

    #[test]
    fn rejects_duplicate_idempotency_keys() {
        let d1 = value(r#"{"type": "notify", "idempotencyKey": "dup", "title": "First"}"#);
        let d2 = value(r#"{"type": "notify", "idempotencyKey": "dup", "title": "Second"}"#);
        let result = validate_factory_rule_decisions(&[d1, d2]);
        assert!(result.is_err());
    }

    #[test]
    fn valid_multiple_decisions() {
        let d1 = value(r#"{"type": "notify", "idempotencyKey": "k1", "title": "First"}"#);
        let d2 = value(r#"{"type": "notify", "idempotencyKey": "k2", "title": "Second"}"#);
        let result = validate_factory_rule_decisions(&[d1, d2]).expect("should be valid");
        assert_eq!(result.len(), 2);
    }
}
