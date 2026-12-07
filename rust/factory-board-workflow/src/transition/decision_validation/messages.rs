//! The `sendMessage`, `notify` and `dismissStaleReviews` decision shapes.

use serde_json::{Map, Value};

use super::fields::{
    Result, bounded, exact_keys, fail, idempotency_key, is_integer_in, optional_bool,
    optional_enum, put, put_opt, with_type,
};
use super::patterns::is_identifier;
use super::vocab::MAX_SAFE_INTEGER;

const SEND_MESSAGE_KEYS: &[&str] = &[
    "type",
    "idempotencyKey",
    "role",
    "message",
    "priority",
    "idleBehavior",
    "prepareBinding",
    "untrustedPullRequestEvent",
];

const DISMISS_STALE_REVIEWS_KEYS: &[&str] = &[
    "type",
    "idempotencyKey",
    "installationId",
    "repository",
    "pullRequestNumber",
    "approvingReviewId",
    "approvingAuthor",
];

pub(super) fn send_message(map: &Map<String, Value>) -> Result<Value> {
    exact_keys(map, SEND_MESSAGE_KEYS, "Factory send message decision")?;
    let priority = optional_enum(
        map.get("priority"),
        &["medium", "high", "urgent"],
        "Factory message priority",
    )?;
    let idle = optional_enum(
        map.get("idleBehavior"),
        &["persist", "wake"],
        "Factory message idle behavior",
    )?;
    let prepare = optional_bool(
        map.get("prepareBinding"),
        "Factory message prepareBinding must be a boolean.",
    )?;
    let untrusted = optional_bool(
        map.get("untrustedPullRequestEvent"),
        "Factory message untrustedPullRequestEvent must be a boolean.",
    )?;
    if prepare == Some(true) && map.get("role").is_none() {
        return fail("Factory message prepareBinding requires a role.");
    }
    let role = map
        .get("role")
        .map(|r| bounded(Some(r), "Factory message role", 32, Some(is_identifier)))
        .transpose()?;
    let mut out = with_type("sendMessage");
    put(&mut out, "idempotencyKey", idempotency_key(map)?);
    put_opt(&mut out, "role", role);
    put(
        &mut out,
        "message",
        bounded(map.get("message"), "Factory message", 8192, None)?,
    );
    put_opt(&mut out, "priority", priority);
    put_opt(&mut out, "idleBehavior", idle);
    if prepare == Some(true) {
        put(&mut out, "prepareBinding", true);
    }
    if untrusted == Some(true) {
        put(&mut out, "untrustedPullRequestEvent", true);
    }
    Ok(Value::Object(out))
}

pub(super) fn notify(map: &Map<String, Value>) -> Result<Value> {
    exact_keys(
        map,
        &["type", "idempotencyKey", "title", "body", "level"],
        "Factory notify decision",
    )?;
    let body = map
        .get("body")
        .map(|b| bounded(Some(b), "Factory notification body", 8192, None))
        .transpose()?;
    let level = optional_enum(
        map.get("level"),
        &["info", "warning", "error"],
        "Factory notification level",
    )?;
    let mut out = with_type("notify");
    put(&mut out, "idempotencyKey", idempotency_key(map)?);
    put(
        &mut out,
        "title",
        bounded(map.get("title"), "Factory notification title", 512, None)?,
    );
    put_opt(&mut out, "body", body);
    put_opt(&mut out, "level", level);
    Ok(Value::Object(out))
}

pub(super) fn dismiss_stale_reviews(map: &Map<String, Value>) -> Result<Value> {
    exact_keys(
        map,
        DISMISS_STALE_REVIEWS_KEYS,
        "Factory dismiss stale reviews decision",
    )?;
    for key in ["installationId", "pullRequestNumber"] {
        if !map
            .get(key)
            .is_some_and(|v| is_integer_in(v, 1.0, MAX_SAFE_INTEGER))
        {
            return fail(format!(
                "Factory dismiss stale reviews {key} must be a positive integer."
            ));
        }
    }
    let mut out = with_type("dismissStaleReviews");
    put(&mut out, "idempotencyKey", idempotency_key(map)?);
    put(&mut out, "installationId", map["installationId"].clone());
    put(
        &mut out,
        "repository",
        bounded(
            map.get("repository"),
            "Factory dismiss stale reviews repository",
            512,
            None,
        )?,
    );
    put(
        &mut out,
        "pullRequestNumber",
        map["pullRequestNumber"].clone(),
    );
    put(
        &mut out,
        "approvingReviewId",
        bounded(
            map.get("approvingReviewId"),
            "Factory approving review id",
            512,
            None,
        )?,
    );
    put(
        &mut out,
        "approvingAuthor",
        bounded(
            map.get("approvingAuthor"),
            "Factory approving review author",
            512,
            None,
        )?,
    );
    Ok(Value::Object(out))
}
