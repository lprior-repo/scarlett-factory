use serde_json::{Map, Value, json};

use super::config::{MIN_OBSERVATION_THRESHOLD, js_number, js_round};
use super::config_routes::{
    OmAddress, OmConfigPorts, Outcome, available_providers, config_for, internal_error, js_trim,
    json_error, settings_row,
};

#[derive(Debug, Clone, PartialEq)]
pub enum JsonBody {
    Malformed,
    Parsed(Value),
}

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

fn positive_rounded(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .map(js_round)
        .filter(|n| *n > 0.0)
}

fn validate_pg_threshold(field: &str, value: Option<f64>) -> Result<(), Outcome> {
    if value.is_some_and(|n| n > f64::from(i32::MAX)) {
        return Err(json_error(
            400,
            format!("{field} must be at most {} tokens", i32::MAX),
        ));
    }
    Ok(())
}

pub struct ConfigWrite {
    address: OmAddress,
    patch: Map<String, Value>,
}

impl ConfigWrite {
    pub fn parse_model(role: &str, body: &JsonBody) -> Result<Self, Outcome> {
        let key = match role {
            "observer" => "observerModelId",
            "reflector" => "reflectorModelId",
            _ => return Err(json_error(400, format!("Unknown OM role \"{role}\""))),
        };
        let fields = body_fields(body)?;
        let model = field(fields, "modelId")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|model| !model.is_empty())
            .ok_or_else(|| json_error(400, "Missing required field: modelId"))?;
        let stored = if model == "auto" {
            Value::Null
        } else {
            Value::String(model.to_owned())
        };
        Ok(Self {
            address: OmAddress::from_object(fields),
            patch: Map::from_iter([(key.to_owned(), stored)]),
        })
    }

    pub fn parse_thresholds(body: &JsonBody) -> Result<Self, Outcome> {
        let fields = body_fields(body)?;
        let observation = positive_rounded(field(fields, "observationThreshold"));
        let reflection = positive_rounded(field(fields, "reflectionThreshold"));
        if observation.is_none() && reflection.is_none() {
            return Err(json_error(
                400,
                "Provide observationThreshold and/or reflectionThreshold (positive numbers)",
            ));
        }
        if observation.is_some_and(|n| n < MIN_OBSERVATION_THRESHOLD) {
            let floor = MIN_OBSERVATION_THRESHOLD - 1.0;
            return Err(json_error(
                400,
                format!("observationThreshold must be greater than {floor} tokens"),
            ));
        }
        validate_pg_threshold("observationThreshold", observation)?;
        validate_pg_threshold("reflectionThreshold", reflection)?;
        let mut patch = Map::new();
        if let Some(n) = observation {
            patch.insert("observationThreshold".to_owned(), js_number(n));
        }
        if let Some(n) = reflection {
            patch.insert("reflectionThreshold".to_owned(), js_number(n));
        }
        Ok(Self {
            address: OmAddress::from_object(fields),
            patch,
        })
    }

    pub fn parse_observe_attachments(body: &JsonBody) -> Result<Self, Outcome> {
        let fields = body_fields(body)?;
        let value = match field(fields, "value") {
            Some(value) if value.is_boolean() || value.as_str() == Some("auto") => value.clone(),
            Some(Value::Array(items))
                if items.iter().all(|item| item.as_str().is_some_and(|s| !s.is_empty())) =>
            {
                Value::Array(items.clone())
            }
            _ => {
                return Err(json_error(
                    400,
                    "value must be 'auto', true, false, or an array of MIME patterns",
                ));
            }
        };
        Ok(Self {
            address: OmAddress::from_object(fields),
            patch: Map::from_iter([("observeAttachments".to_owned(), value)]),
        })
    }

    pub fn address(&self) -> &OmAddress {
        &self.address
    }

    pub fn persist(self, ports: &OmConfigPorts<'_>) -> Outcome {
        let Self { address, patch } = self;
        let (store, org, user) = match settings_row(ports, &address) {
            Ok(row) => row,
            Err(outcome) => return outcome,
        };
        let available = match available_providers(ports, &address) {
            Ok(available) => available,
            Err(outcome) => return outcome,
        };
        if let Err(message) = store.patch(&org, &user, patch) {
            return internal_error(message);
        }
        let record = match store.get(&org, &user) {
            Ok(record) => record,
            Err(message) => return internal_error(message),
        };
        let config = config_for(ports, &address, record.as_ref(), &available);
        Outcome::Json {
            status: 200,
            body: json!({ "ok": true, "config": config }),
        }
    }
}

pub fn put_model(ports: &OmConfigPorts<'_>, role: &str, body: &JsonBody) -> Outcome {
    ConfigWrite::parse_model(role, body)
        .map_or_else(|outcome| outcome, |write| write.persist(ports))
}

pub fn put_thresholds(ports: &OmConfigPorts<'_>, body: &JsonBody) -> Outcome {
    ConfigWrite::parse_thresholds(body).map_or_else(|outcome| outcome, |write| write.persist(ports))
}

pub fn put_observe_attachments(ports: &OmConfigPorts<'_>, body: &JsonBody) -> Outcome {
    ConfigWrite::parse_observe_attachments(body)
        .map_or_else(|outcome| outcome, |write| write.persist(ports))
}
