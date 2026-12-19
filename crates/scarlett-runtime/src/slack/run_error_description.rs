use scarlett_core::contracts::provider_error::{ProviderErrorFacts, ProviderFailureKind};
use serde_json::Value;

use crate::slack::run_error_card::RunErrorRecovery;

const UNEXPECTED_ERROR: &str =
    "An unexpected error stopped the run. Copy the error details to investigate.";
const NO_REASON_AVAILABLE: &str = "The provider rejected the request. A specific reason isn’t available here. Copy the error details and check the server logs.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunErrorDescription {
    pub title: String,
    pub message: String,
    pub recoveries: Vec<RunErrorRecovery>,
    pub model: Option<String>,
}

struct BaseDescription {
    title: String,
    message: String,
    recoveries: Vec<RunErrorRecovery>,
}

pub fn describe_run_error(error: &Value) -> RunErrorDescription {
    let facts = ProviderErrorFacts::new(error);
    let memory_failure = string_field(error, "message").is_some_and(is_memory_model_failure);
    let base = explain_run_error(error, &facts, memory_failure);
    let recoveries = base
        .recoveries
        .into_iter()
        .map(|recovery| match (memory_failure, recovery) {
            (true, RunErrorRecovery::Model) => RunErrorRecovery::MemoryModel,
            (_, recovery) => recovery,
        })
        .collect();
    RunErrorDescription {
        title: base.title,
        message: base.message,
        recoveries,
        model: facts.model_id().map(str::to_owned),
    }
}

fn explain_run_error(
    error: &Value,
    facts: &ProviderErrorFacts<'_>,
    memory_failure: bool,
) -> BaseDescription {
    if string_field(error, "name") == Some("ProviderAuthRequiredError") {
        return description(
            "Provider sign-in required",
            string_field(error, "message").map_or_else(String::new, str::to_owned),
            vec![RunErrorRecovery::Credentials, RunErrorRecovery::Model],
        );
    }
    let other_model = if memory_failure {
        "another memory model in Memory settings"
    } else {
        "another model"
    };
    match facts.kind() {
        ProviderFailureKind::Quota => describe_quota(facts, memory_failure, other_model),
        ProviderFailureKind::Auth => description(
            "Provider access failed",
            after_provider_reason(
                facts,
                if memory_failure {
                    "Review the credentials and the memory model chosen in Memory settings."
                } else {
                    "Review the credentials and model access configured for this session."
                },
                None,
            ),
            vec![RunErrorRecovery::Credentials, RunErrorRecovery::Model],
        ),
        ProviderFailureKind::ContextOverflow => describe_context_overflow(memory_failure),
        ProviderFailureKind::ModelRejected => description(
            if memory_failure {
                "Memory model not available"
            } else {
                "Model not available"
            },
            after_provider_reason(
                facts,
                if memory_failure {
                    "Choose another memory model in Memory settings."
                } else {
                    "Choose another model for this session."
                },
                Some("The provider rejected this model."),
            ),
            vec![RunErrorRecovery::Model],
        ),
        ProviderFailureKind::ToolHistoryRejected => description(
            "Conversation history rejected",
            "The provider could not match a tool call with its result. Start a new session to keep working, and copy the error details so this session can be investigated.",
            vec![RunErrorRecovery::NewSession],
        ),
        ProviderFailureKind::InvalidRequest => description(
            "Model request rejected",
            facts
                .reason()
                .map_or_else(|| NO_REASON_AVAILABLE.to_owned(), str::to_owned),
            vec![RunErrorRecovery::Model],
        ),
        ProviderFailureKind::Timeout => description(
            "Request timed out",
            "The request took too long to complete. Click Continue or send a message to try again.",
            vec![RunErrorRecovery::Continue],
        ),
        ProviderFailureKind::RateLimited => describe_rate_limit(memory_failure),
        ProviderFailureKind::Unavailable => description(
            "Model provider temporarily unavailable",
            format!(
                "The provider could not complete the request. Click Continue or send a message to try again, or choose {other_model}."
            ),
            vec![RunErrorRecovery::Continue, RunErrorRecovery::Model],
        ),
        ProviderFailureKind::Unknown => describe_unclassified_error(error, facts),
    }
}

fn describe_quota(
    facts: &ProviderErrorFacts<'_>,
    memory_failure: bool,
    other_model: &str,
) -> BaseDescription {
    if facts.is_mastra_gateway_error() {
        return description(
            "Out of Mastra Gateway credits",
            format!(
                "Your organization has no gateway credits left. Add credits, then continue the run, or choose {other_model}."
            ),
            vec![
                RunErrorRecovery::Credits,
                RunErrorRecovery::Continue,
                RunErrorRecovery::Model,
            ],
        );
    }
    description(
        "Provider quota exhausted",
        after_provider_reason(
            facts,
            if memory_failure {
                "Check the provider account’s billing or usage allowance, or use another credential or memory model in Memory settings."
            } else {
                "Check the provider account’s billing or usage allowance, or use another credential or model."
            },
            None,
        ),
        vec![RunErrorRecovery::Credentials, RunErrorRecovery::Model],
    )
}

fn describe_context_overflow(memory_failure: bool) -> BaseDescription {
    if memory_failure {
        return description(
            "Conversation exceeds the memory model’s limit",
            "Choose a memory model with a larger context window in Memory settings, or start a new session.",
            vec![RunErrorRecovery::Model, RunErrorRecovery::NewSession],
        );
    }
    description(
        "Conversation exceeds the model’s limit",
        "Choose a model with a larger context window or start a new session with a shorter prompt.",
        vec![RunErrorRecovery::Model, RunErrorRecovery::NewSession],
    )
}

fn describe_rate_limit(memory_failure: bool) -> BaseDescription {
    if memory_failure {
        return description(
            "Provider rate limit reached",
            "The provider account behind the memory model’s credential hit a rate or usage limit. Continue once it resets, or use another credential or memory model in Memory settings.",
            vec![
                RunErrorRecovery::Continue,
                RunErrorRecovery::Credentials,
                RunErrorRecovery::Model,
            ],
        );
    }
    description(
        "Provider rate limit reached",
        "The provider account behind this session’s credential hit a rate or usage limit. Continue once it resets, or use another credential or model.",
        vec![
            RunErrorRecovery::Continue,
            RunErrorRecovery::Credentials,
            RunErrorRecovery::Model,
        ],
    )
}

fn describe_unclassified_error(error: &Value, facts: &ProviderErrorFacts<'_>) -> BaseDescription {
    let message = facts
        .reason()
        .or_else(|| string_field(error, "message").filter(|message| !message.is_empty()))
        .map_or_else(|| UNEXPECTED_ERROR.to_owned(), str::to_owned);
    let provider_call = facts.has_provider_call_error_name();
    description(
        if provider_call {
            "Model request failed"
        } else {
            "Run stopped"
        },
        message,
        if provider_call {
            vec![RunErrorRecovery::Model]
        } else {
            Vec::new()
        },
    )
}

fn description(
    title: &str,
    message: impl Into<String>,
    recoveries: Vec<RunErrorRecovery>,
) -> BaseDescription {
    BaseDescription {
        title: title.to_owned(),
        message: message.into(),
        recoveries,
    }
}

fn after_provider_reason(
    facts: &ProviderErrorFacts<'_>,
    next: &str,
    fallback: Option<&str>,
) -> String {
    let reason = facts.reason().or(fallback);
    match reason {
        Some(reason) => format!("{} {next}", with_period(reason)),
        None => next.to_owned(),
    }
}

fn with_period(reason: &str) -> String {
    if reason.ends_with('.') {
        reason.to_owned()
    } else {
        format!("{reason}.")
    }
}

fn string_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn is_memory_model_failure(message: &str) -> bool {
    let Some(rest) = message.strip_prefix("Observational memory ") else {
        return false;
    };
    let Some((observer, remainder)) = rest.split_once(' ') else {
        return false;
    };
    if !is_word(observer) {
        return false;
    }
    let second_length = remainder
        .find(|character: char| !word_character(character))
        .map_or(remainder.len(), |index| index);
    let Some(second) = remainder.get(..second_length) else {
        return false;
    };
    let Some(suffix) = remainder.get(second_length..) else {
        return false;
    };
    !second.is_empty() && is_word(second) && suffix.starts_with(" failed: ")
}

fn is_word(value: &str) -> bool {
    !value.is_empty() && value.chars().all(word_character)
}

fn word_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}
