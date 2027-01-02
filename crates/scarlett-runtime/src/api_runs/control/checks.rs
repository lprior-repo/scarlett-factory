use super::{
    Answer, Command, ControlError, MAX_STAGE_CHARS, MAX_TEXT_CHARS, Question, QuestionType,
};

fn check(value: &str, max_chars: usize, field: &str) -> Result<(), ControlError> {
    let detail = if value.trim().is_empty() {
        format!("{field} must not be empty.")
    } else if value.chars().count() > max_chars {
        format!("{field} must be at most {max_chars} characters.")
    } else {
        return Ok(());
    };
    Err(ControlError::Invalid { detail })
}

pub fn denial_reason(reason: Option<&str>) -> Result<String, ControlError> {
    let reason = reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .unwrap_or("Not approved for execution");
    check(reason, MAX_TEXT_CHARS, "Deny reason")?;
    Ok(reason.to_owned())
}

pub fn validate_command(command: &Command) -> Result<(), ControlError> {
    match command {
        Command::Deny { reason } => denial_reason(reason.as_deref()).map(|_| ()),
        Command::Steer { text, stage, .. } => {
            check(text, MAX_TEXT_CHARS, "Steer text")?;
            stage
                .as_deref()
                .map_or(Ok(()), |stage| check(stage, MAX_STAGE_CHARS, "Steer stage"))
        }
        Command::Interrupt { text, stage } => {
            if let Some(stage) = stage {
                check(stage, MAX_STAGE_CHARS, "Interrupt stage")?;
            }
            text.as_deref()
                .map_or(Ok(()), |text| check(text, MAX_TEXT_CHARS, "Interrupt text"))
        }
        _ => Ok(()),
    }
}

pub fn validate_answer(question: &Question, answer: &Answer) -> Result<(), ControlError> {
    let invalid_key = || ControlError::Invalid {
        detail: "Invalid option key.".to_owned(),
    };
    match answer {
        Answer::Selected(key) => {
            if !question.options.iter().any(|option| option.key == *key) {
                return Err(invalid_key());
            }
        }
        Answer::MultiSelected(keys) => {
            if !keys
                .iter()
                .all(|key| question.options.iter().any(|option| option.key == *key))
            {
                return Err(invalid_key());
            }
        }
        _ => {}
    }
    let matches = match (&question.question_type, answer) {
        (QuestionType::YesNo | QuestionType::Confirmation, Answer::Yes | Answer::No) => true,
        (QuestionType::MultipleChoice, Answer::Selected(_)) => true,
        (QuestionType::MultiSelect, Answer::MultiSelected(_)) => true,
        (QuestionType::Freeform, Answer::Text(text)) if !text.trim().is_empty() => true,
        (_, Answer::Text(text)) if question.allow_freeform && !text.trim().is_empty() => true,
        (_, Answer::Interrupted | Answer::Skipped | Answer::Timeout) => true,
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err(ControlError::Invalid {
            detail: "Answer does not match question type.".to_owned(),
        })
    }
}
