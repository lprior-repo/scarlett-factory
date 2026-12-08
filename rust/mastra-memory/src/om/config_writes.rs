//! Ports of the observational-memory write routes in `@mastra/factory` `routes/config.js`:
//! `PUT /web/config/om/:role/model`, `PUT /web/config/om/thresholds` and
//! `PUT /web/config/om/observe-attachments`. Each validates its body, resolves the settings
//! row and response context as the read route does, persists one patch, then answers with
//! the config re-read from the row. Local path only, as in `config_routes`.

use serde_json::{Map, Value, json};

use super::config::{MIN_OBSERVATION_THRESHOLD, js_number, js_round};
use super::config_routes::{
    LOCAL_ORG, OmAddress, OmConfigPorts, Outcome, available_providers, config_for, internal_error,
    js_trim, json_error, settings_row,
};

/// The request body as the route receives it: unparsable, or parsed JSON (possibly `null`).
#[derive(Debug, Clone, PartialEq)]
pub enum JsonBody {
    Malformed,
    Parsed(Value),
}

/// The body's object fields. A `null` body throws on its first property read; any other
/// non-object body reads every field as absent.
fn body_fields(body: &JsonBody) -> Result<Option<&Map<String, Value>>, Outcome> {
    match body {
        JsonBody::Malformed => Err(json_error(400, "Invalid JSON body")),
        JsonBody::Parsed(Value::Null) => Err(Outcome::Threw("TypeError")),
        JsonBody::Parsed(value) => Ok(value.as_object()),
    }
}

fn field<'a>(fields: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Value> {
    fields.and_then(|f| f.get(key))
}

/// `Math.round` of a positive number; anything else (absent, non-number, not positive) is absent.
fn positive_rounded(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|n| *n > 0.0)
        .map(js_round)
}

/// Persist one settings patch, then answer `{ ok: true, config }` from the re-read row.
fn persist_and_answer(
    ports: &OmConfigPorts<'_>,
    addr: &OmAddress,
    patch: Map<String, Value>,
) -> Outcome {
    let (store, user) = match settings_row(ports, addr) {
        Ok(row) => row,
        Err(outcome) => return outcome,
    };
    let available = match available_providers(ports, addr) {
        Ok(available) => available,
        Err(outcome) => return outcome,
    };
    if let Err(message) = store.patch(LOCAL_ORG, &user, patch) {
        return internal_error(message);
    }
    let record = match store.get(LOCAL_ORG, &user) {
        Ok(record) => record,
        Err(message) => return internal_error(message),
    };
    Outcome::Json {
        status: 200,
        body: json!({ "ok": true, "config": config_for(ports, addr, record.as_ref(), &available) }),
    }
}

/// `PUT /web/config/om/:role/model`: `'auto'` stores `null` so the role follows the session.
pub fn put_model(ports: &OmConfigPorts<'_>, role: &str, body: &JsonBody) -> Outcome {
    let key = match role {
        "observer" => "observerModelId",
        "reflector" => "reflectorModelId",
        _ => return json_error(400, format!("Unknown OM role \"{role}\"")),
    };
    let fields = match body_fields(body) {
        Ok(fields) => fields,
        Err(outcome) => return outcome,
    };
    let model = js_trim(
        field(fields, "modelId")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    if model.is_empty() {
        return json_error(400, "Missing required field: modelId");
    }
    let stored = if model == "auto" {
        Value::Null
    } else {
        Value::String(model.to_owned())
    };
    let addr = OmAddress::from_object(fields);
    persist_and_answer(ports, &addr, Map::from_iter([(key.to_owned(), stored)]))
}

/// `PUT /web/config/om/thresholds`: each positive threshold is rounded; the observation floor applies.
pub fn put_thresholds(ports: &OmConfigPorts<'_>, body: &JsonBody) -> Outcome {
    let fields = match body_fields(body) {
        Ok(fields) => fields,
        Err(outcome) => return outcome,
    };
    let observation = positive_rounded(field(fields, "observationThreshold"));
    let reflection = positive_rounded(field(fields, "reflectionThreshold"));
    if observation.is_none() && reflection.is_none() {
        return json_error(
            400,
            "Provide observationThreshold and/or reflectionThreshold (positive numbers)",
        );
    }
    if observation.is_some_and(|n| n < MIN_OBSERVATION_THRESHOLD) {
        let floor = MIN_OBSERVATION_THRESHOLD - 1.0;
        return json_error(
            400,
            format!("observationThreshold must be greater than {floor} tokens"),
        );
    }
    let mut patch = Map::new();
    if let Some(n) = observation {
        patch.insert("observationThreshold".to_owned(), js_number(n));
    }
    if let Some(n) = reflection {
        patch.insert("reflectionThreshold".to_owned(), js_number(n));
    }
    persist_and_answer(ports, &OmAddress::from_object(fields), patch)
}

/// `PUT /web/config/om/observe-attachments`: `'auto'`, `true` or `false`; anything else is rejected.
pub fn put_observe_attachments(ports: &OmConfigPorts<'_>, body: &JsonBody) -> Outcome {
    let fields = match body_fields(body) {
        Ok(fields) => fields,
        Err(outcome) => return outcome,
    };
    let value = match field(fields, "value") {
        Some(value) if value.is_boolean() || value.as_str() == Some("auto") => value.clone(),
        _ => return json_error(400, "value must be 'auto', true, or false"),
    };
    let patch = Map::from_iter([("observeAttachments".to_owned(), value)]);
    persist_and_answer(ports, &OmAddress::from_object(fields), patch)
}
