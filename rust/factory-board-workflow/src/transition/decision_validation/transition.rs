//! `transition`, `routeEvent` and `signalActivity` decision shapes.

use serde_json::{Map, Value};

use super::fields::{
    Result, board_identifier, bounded, enum_value, exact_keys, fail, idempotency_key, object,
    optional_bool, optional_enum, put, required_bool, with_type,
};
use super::js::utf16_len;
use super::patterns::{is_http_url_without_spaces, is_identifier, is_login, is_source_reference};
use super::vocab::{ACTIVITY_EVENTS, UPDATE_EVENTS};
use super::work_item::board_event;

const SIGNAL_ACTIVITY_KEYS: &[&str] = &[
    "type",
    "idempotencyKey",
    "event",
    "reference",
    "url",
    "author",
    "authorTrusted",
    "idleBehavior",
];

pub(super) fn transition(map: &Map<String, Value>) -> Result<Value> {
    exact_keys(
        map,
        &[
            "type",
            "idempotencyKey",
            "board",
            "stage",
            "message",
            "reenter",
            "event",
        ],
        "Factory transition decision",
    )?;
    let reenter = optional_bool(
        map.get("reenter"),
        "Factory transition reenter must be a boolean.",
    )?;
    let message = map.get("message").map(transition_message).transpose()?;
    let key = idempotency_key(map)?;
    let board = board_identifier(map.get("board"), "Factory transition board")?;
    let stage = board_identifier(map.get("stage"), "Factory transition stage")?;
    let event = map
        .get("event")
        .map(|e| board_event(e, "Factory transition"))
        .transpose()?;
    let mut out = with_type("transition");
    put(&mut out, "idempotencyKey", key);
    put(&mut out, "board", board);
    put(&mut out, "stage", stage);
    if let Some(message) = message {
        put(&mut out, "message", message);
    }
    if reenter == Some(true) {
        put(&mut out, "reenter", true);
    }
    if let Some(event) = event {
        put(&mut out, "event", event);
    }
    Ok(Value::Object(out))
}

fn transition_message(value: &Value) -> Result<Value> {
    let map = object(value, "Factory transition message must be an object.")?;
    exact_keys(map, &["text", "role"], "Factory transition message")?;
    let role = map
        .get("role")
        .map(|r| {
            bounded(
                Some(r),
                "Factory transition message role",
                32,
                Some(is_identifier),
            )
        })
        .transpose()?;
    let text = bounded(
        map.get("text"),
        "Factory transition message text",
        8192,
        None,
    )?;
    let mut out = Map::new();
    put(&mut out, "text", text);
    if let Some(role) = role {
        put(&mut out, "role", role);
    }
    Ok(Value::Object(out))
}

pub(super) fn route_event(map: &Map<String, Value>) -> Result<Value> {
    exact_keys(
        map,
        &["type", "idempotencyKey", "event", "fromCardSession"],
        "Factory routeEvent decision",
    )?;
    let event = board_event(
        map.get("event").unwrap_or(&Value::Null),
        "Factory routeEvent",
    )?;
    let event_type = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let from_card = map.get("fromCardSession");
    if from_card.is_some_and(|v| v != &Value::Bool(true) || !UPDATE_EVENTS.contains(&event_type)) {
        return fail("Factory routeEvent fromCardSession is only true, on an update.");
    }
    let mut out = with_type("routeEvent");
    put(&mut out, "idempotencyKey", idempotency_key(map)?);
    put(&mut out, "event", event);
    if from_card.is_some() {
        put(&mut out, "fromCardSession", true);
    }
    Ok(Value::Object(out))
}

pub(super) fn signal_activity(map: &Map<String, Value>) -> Result<Value> {
    exact_keys(map, SIGNAL_ACTIVITY_KEYS, "Factory signalActivity decision")?;
    let url = match map.get("url") {
        Some(Value::String(u)) if utf16_len(u) <= 2048 && is_http_url_without_spaces(u) => {
            u.clone()
        }
        _ => return fail("Factory signalActivity url must be an http(s) URL."),
    };
    let author_trusted = required_bool(
        map.get("authorTrusted"),
        "Factory signalActivity authorTrusted must be a boolean.",
    )?;
    let author = map
        .get("author")
        .map(|a| {
            bounded(
                Some(a),
                "Factory signalActivity author",
                100,
                Some(is_login),
            )
        })
        .transpose()?;
    let mut out = with_type("signalActivity");
    put(&mut out, "idempotencyKey", idempotency_key(map)?);
    let event = enum_value(
        map.get("event"),
        ACTIVITY_EVENTS,
        "Factory signalActivity event",
    )?;
    put(&mut out, "event", event);
    let reference = bounded(
        map.get("reference"),
        "Factory signalActivity reference",
        256,
        Some(is_source_reference),
    )?;
    put(&mut out, "reference", reference);
    put(&mut out, "url", url);
    if let Some(author) = author {
        put(&mut out, "author", author);
    }
    put(&mut out, "authorTrusted", author_trusted);
    if let Some(idle) = optional_enum(
        map.get("idleBehavior"),
        &["wake", "persist"],
        "Factory signalActivity idleBehavior",
    )? {
        put(&mut out, "idleBehavior", idle);
    }
    Ok(Value::Object(out))
}
