use serde_json::Value;

pub(super) fn parse(action: Value) -> Result<(String, String), &'static str> {
    let Value::Object(mut config) = action else {
        return Err("ask must be a mapping");
    };
    if config.len() != 2 {
        return Err("ask requires only question and output as a standalone action");
    }
    let Some(Value::String(output)) = config.remove("output") else {
        return Err("ask requires output");
    };
    let Some(Value::String(question)) = config.get("question") else {
        return Err("ask requires a question string");
    };
    validate_question(&question)?;
    Ok((question.clone(), output))
}

fn validate_question(question: &str) -> Result<(), &'static str> {
    if question.len() < 1
        || question.len() > 4096
        || question.trim().is_empty()
        || question.chars().any(char::is_control)
        || is_template(question)
    {
        return Err("expected a literal question of 1..4096 bytes without control characters");
    }
    Ok(())
}

fn is_template(question: &str) -> bool {
    question.contains("${{")
        || question.contains("{{")
        || question
            .bytes()
            .zip(question.bytes().skip(1))
            .any(|(first, next)| first == b'$' && (next.is_ascii_alphabetic() || next == b'_'))
}
