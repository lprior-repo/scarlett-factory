//! Pure normalization of the two pinned `resumeGenerate` call forms.
//!
//! `JsValue::Undefined` distinguishes JavaScript `undefined` (including a missing
//! argument) from JSON `null`; the argument vector length separately preserves
//! `arguments.length`. Inputs cover ordinary JSON-shaped values, not proxies or
//! objects with custom prototype/accessor behavior.

use serde_json::Value;
use std::fmt::{self, Display, Formatter};

/// A JavaScript-like value sufficient for replaying the pinned JSON-shaped calls.
#[derive(Clone, PartialEq)]
pub enum JsValue {
    Undefined,
    Json(Value),
}

impl JsValue {
    fn take_string_run_id(&mut self) -> Option<String> {
        let Self::Json(Value::Object(object)) = self else {
            return None;
        };
        if !matches!(object.get("runId"), Some(Value::String(_))) {
            return None;
        }
        match object.shift_remove("runId") {
            Some(Value::String(run_id)) => Some(run_id),
            _ => None,
        }
    }

    fn nullish_options_default(self) -> Self {
        match self {
            Self::Undefined | Self::Json(Value::Null) => {
                Self::Json(Value::Object(Default::default()))
            }
            value => value,
        }
    }
}

/// Normalized fields; legacy `options` can be any non-nullish third argument.
#[derive(Clone, PartialEq)]
pub struct NormalizedResumeGenerateArgs {
    pub run_id: String,
    pub resume_data: JsValue,
    pub options: JsValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeGenerateArgsError {
    AmbiguousStringRunId,
    MissingRunId,
}

impl ResumeGenerateArgsError {
    pub fn message(self) -> &'static str {
        match self {
            Self::AmbiguousStringRunId => {
                "resumeGenerate received a string as the first argument and an object with runId as the second, which matches both call forms. Use resumeGenerate(resumeData, { runId }) with non-string resume data, or pass the deprecated form with an explicit options argument: resumeGenerate(runId, resumeData, {})."
            }
            Self::MissingRunId => {
                "resumeGenerate requires a runId: call resumeGenerate(resumeData, { runId, ...options })"
            }
        }
    }
}

impl Display for ResumeGenerateArgsError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "Error: {}", self.message())
    }
}

impl std::error::Error for ResumeGenerateArgsError {}

/// Mirrors pinned `normalizeResumeGenerateArgs` for JSON-shaped argument values.
pub fn normalize_resume_generate_args(
    args: Vec<JsValue>,
) -> Result<NormalizedResumeGenerateArgs, ResumeGenerateArgsError> {
    let argument_count = args.len();
    let mut arguments = args.into_iter();
    let first = arguments.next().unwrap_or(JsValue::Undefined);
    let mut second = arguments.next().unwrap_or(JsValue::Undefined);
    if argument_count <= 2
        && let Some(run_id) = second.take_string_run_id()
    {
        if matches!(&first, JsValue::Json(Value::String(_))) {
            return Err(ResumeGenerateArgsError::AmbiguousStringRunId);
        }
        return Ok(NormalizedResumeGenerateArgs {
            run_id,
            resume_data: first,
            options: second,
        });
    }

    match first {
        JsValue::Json(Value::String(run_id)) => Ok(NormalizedResumeGenerateArgs {
            run_id,
            resume_data: second,
            options: arguments
                .next()
                .unwrap_or(JsValue::Undefined)
                .nullish_options_default(),
        }),
        JsValue::Undefined | JsValue::Json(_) => Err(ResumeGenerateArgsError::MissingRunId),
    }
}

#[cfg(test)]
mod tests {
    use super::{JsValue, normalize_resume_generate_args};
    use serde_json::{Value, json};
    use std::error::Error;

    fn decode_value(value: Value) -> JsValue {
        if matches!(
            &value,
            Value::Object(object)
                if object.len() == 1 && object.get("$undefined") == Some(&Value::Bool(true))
        ) {
            JsValue::Undefined
        } else {
            JsValue::Json(value)
        }
    }

    fn encode_value(value: JsValue) -> Value {
        match value {
            JsValue::Undefined => json!({"$undefined": true}),
            JsValue::Json(value) => value,
        }
    }

    #[test]
    fn normalization_replays_all_captured_pinned_original_outcomes() -> Result<(), Box<dyn Error>> {
        let mut case_count = 0;
        for (line_number, line) in include_str!("../parity/durable_resume_args.jsonl")
            .lines()
            .enumerate()
        {
            let fixture: Value = serde_json::from_str(line)?;
            if fixture.get("provenance").is_some() {
                continue;
            }
            let name = fixture
                .get("name")
                .and_then(Value::as_str)
                .ok_or("fixture case has no name")?;
            let values = fixture
                .get("args")
                .and_then(Value::as_array)
                .ok_or("fixture case has no argument array")?;
            let arguments = values.iter().cloned().map(decode_value).collect();
            let expected = match fixture.get("ok") {
                Some(expected) => expected.clone(),
                None => fixture
                    .get("error")
                    .cloned()
                    .ok_or("fixture case has neither result nor error")?,
            };
            let actual = match normalize_resume_generate_args(arguments) {
                Ok(result) => json!({
                    "runId": result.run_id,
                    "resumeData": encode_value(result.resume_data),
                    "options": encode_value(result.options),
                }),
                Err(error) => Value::String(error.to_string()),
            };
            assert!(
                actual == expected,
                "pinned original replay differs for case {name} at fixture line {line_number}"
            );
            case_count += 1;
        }
        assert_eq!(case_count, 25);
        Ok(())
    }
}
