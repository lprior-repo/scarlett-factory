use serde_json::{Map, Value};

pub const QUESTION_SETTING_KEYS: [&str; 5] = ["question_type", "options", "allow_freeform", "default", "auto_answer"];

const MAX_QUESTION_OPTIONS: usize = 50;
const MAX_OPTION_TEXT_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuestionKind {
    Freeform,
    YesNo,
    Confirmation,
    MultipleChoice,
    MultiSelect,
}

impl QuestionKind {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "freeform" => Some(Self::Freeform),
            "yes_no" => Some(Self::YesNo),
            "confirmation" => Some(Self::Confirmation),
            "multiple_choice" => Some(Self::MultipleChoice),
            "multi_select" => Some(Self::MultiSelect),
            _ => None,
        }
    }

    pub fn takes_options(self) -> bool {
        matches!(self, Self::MultipleChoice | Self::MultiSelect)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuestionOption {
    pub key: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuestionSpec {
    pub kind: QuestionKind,
    pub options: Vec<QuestionOption>,
    pub allow_freeform: bool,
    pub default: Option<Value>,
}

impl QuestionSpec {
    pub fn from_settings(settings: &Map<String, Value>) -> Result<Self, String> {
        let kind = match settings.get("question_type") {
            None => QuestionKind::Freeform,
            Some(Value::String(text)) => {
                QuestionKind::parse(text).ok_or_else(|| format!("unknown question_type: {text}"))?
            }
            Some(_) => return Err("question_type must be a string".to_owned()),
        };
        let options = parse_options(settings.get("options"))?;
        if kind.takes_options() && options.is_empty() {
            return Err("choice question needs at least one option".to_owned());
        }
        if !kind.takes_options() && !options.is_empty() {
            return Err("only choice questions take options".to_owned());
        }
        let allow_freeform = match settings.get("allow_freeform") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err("allow_freeform must be a boolean".to_owned()),
        };
        if allow_freeform && kind != QuestionKind::MultipleChoice {
            return Err("allow_freeform only applies to multiple_choice questions".to_owned());
        }
        let spec = Self {
            kind,
            options,
            allow_freeform,
            default: settings.get("default").cloned(),
        };
        if let Some(default) = &spec.default {
            spec.validate_answer(default)
                .map_err(|error| format!("invalid default answer: {error}"))?;
        }
        match settings.get("auto_answer") {
            None | Some(Value::Bool(false)) => {}
            Some(Value::Bool(true)) if spec.default.is_some() => {}
            Some(Value::Bool(true)) => return Err("automatic answer requires a default".to_owned()),
            Some(_) => return Err("auto_answer must be a boolean".to_owned()),
        }
        Ok(spec)
    }

    pub fn validate_answer(&self, value: &Value) -> Result<(), String> {
        match self.kind {
            QuestionKind::Freeform => match value {
                Value::String(_) => Ok(()),
                _ => Err("freeform answer must be text".to_owned()),
            },
            QuestionKind::YesNo | QuestionKind::Confirmation => match value {
                Value::Bool(_) => Ok(()),
                _ => Err("yes/no answer must be true or false".to_owned()),
            },
            QuestionKind::MultipleChoice => match value {
                Value::String(key) => self.check_option(key),
                _ => Err("single choice answer must be one option key".to_owned()),
            },
            QuestionKind::MultiSelect => match value {
                Value::Array(keys) => {
                    let mut seen: Vec<&str> = Vec::with_capacity(keys.len());
                    for key in keys {
                        let Value::String(key) = key else {
                            return Err("multi select answer must be option keys".to_owned());
                        };
                        if seen.contains(&key.as_str()) {
                            return Err(format!("option selected twice: {key}"));
                        }
                        self.check_option(key)?;
                        seen.push(key);
                    }
                    Ok(())
                }
                _ => Err("multi select answer must be a list of option keys".to_owned()),
            },
        }
    }

    fn check_option(&self, key: &str) -> Result<(), String> {
        if self.options.iter().any(|option| option.key == key) {
            Ok(())
        } else if self.allow_freeform && self.kind == QuestionKind::MultipleChoice {
            Ok(())
        } else {
            Err(format!("unknown option: {key}"))
        }
    }
}

fn parse_options(value: Option<&Value>) -> Result<Vec<QuestionOption>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = value else {
        return Err("options must be a list".to_owned());
    };
    if items.len() > MAX_QUESTION_OPTIONS {
        return Err(format!("at most {MAX_QUESTION_OPTIONS} options"));
    }
    let mut options: Vec<QuestionOption> = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(fields) = item else {
            return Err("each option must be an object with key and label".to_owned());
        };
        let key = option_text(fields, "key", true)?.unwrap_or_default();
        let label = option_text(fields, "label", true)?.unwrap_or_default();
        let description = option_text(fields, "description", false)?;
        option_text(fields, "preview", false)?;
        if options.iter().any(|option| option.key == key) {
            return Err(format!("duplicate option key: {key}"));
        }
        options.push(QuestionOption {
            key,
            label,
            description,
        });
    }
    Ok(options)
}

fn option_text(
    fields: &Map<String, Value>,
    name: &str,
    required: bool,
) -> Result<Option<String>, String> {
    match fields.get(name) {
        None if required => Err(format!("option {name} is required")),
        None => Ok(None),
        Some(Value::String(text)) if required && text.trim().is_empty() => {
            Err(format!("option {name} must not be empty"))
        }
        Some(Value::String(text)) if text.len() > MAX_OPTION_TEXT_BYTES => {
            Err(format!("option {name} is too long"))
        }
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("option {name} must be text")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(settings: Value) -> Result<QuestionSpec, String> {
        let Value::Object(map) = settings else {
            return Err("settings must be an object".to_owned());
        };
        QuestionSpec::from_settings(&map)
    }

    fn choice_settings(kind: &str) -> Value {
        json!({
            "question": "Ship?",
            "question_type": kind,
            "options": [
                { "key": "a", "label": "Alpha" },
                { "key": "b", "label": "Beta", "description": "second" }
            ]
        })
    }

    #[test]
    fn multi_select_accepts_distinct_known_keys_and_refuses_unknown_or_repeated_ones() {
        let spec = spec(choice_settings("multi_select")).expect("valid spec");
        assert_eq!(spec.kind, QuestionKind::MultiSelect);
        assert!(spec.validate_answer(&json!(["a", "b"])).is_ok());
        assert!(spec.validate_answer(&json!(["a", "zeta"])).is_err());
        assert!(spec.validate_answer(&json!(["a", "a"])).is_err());
        assert!(spec.validate_answer(&json!("a")).is_err());
    }

    #[test]
    fn single_choice_refuses_unknown_option_unless_freeform_is_allowed() {
        let strict = spec(choice_settings("multiple_choice")).expect("valid spec");
        assert!(strict.validate_answer(&json!("b")).is_ok());
        assert!(strict.validate_answer(&json!("zeta")).is_err());

        let mut open = choice_settings("multiple_choice");
        open["allow_freeform"] = json!(true);
        let open = spec(open).expect("valid spec");
        assert!(open.validate_answer(&json!("zeta")).is_ok());
    }

    #[test]
    fn yes_no_answers_are_booleans_and_take_no_options() {
        let parsed = spec(json!({ "question": "Proceed?", "question_type": "yes_no" }))
            .expect("valid spec");
        assert!(parsed.validate_answer(&json!(true)).is_ok());
        assert!(parsed.validate_answer(&json!("yes")).is_err());
        assert!(spec(json!({ "question": "Proceed?", "question_type": "yes_no", "options": [{ "key": "a", "label": "A" }] })).is_err());
    }

    #[test]
    fn default_answer_must_match_the_question_type() {
        assert!(spec(json!({ "question": "Proceed?", "question_type": "yes_no", "default": false })).is_ok());
        assert!(spec(json!({ "question": "Proceed?", "question_type": "yes_no", "default": "no" })).is_err());
        assert!(spec(choice_settings("multiple_choice")).is_ok());
    }

    #[test]
    fn unknown_question_type_and_duplicate_option_keys_are_refused() {
        assert!(spec(json!({ "question": "?", "question_type": "ranking" })).is_err());
        assert!(spec(json!({
            "question": "?",
            "question_type": "multiple_choice",
            "options": [{ "key": "a", "label": "A" }, { "key": "a", "label": "Again" }]
        }))
        .is_err());
    }
}
