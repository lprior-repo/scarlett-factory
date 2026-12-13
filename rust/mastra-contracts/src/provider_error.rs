use std::sync::OnceLock;

use serde_json::Value;

const MAX_OBJECT_DEPTH: usize = 4;
const MAX_PERSISTED_TEXT_LENGTH: usize = 2_000;
const MASTRA_GATEWAY_PREFIX: &str = "mastra/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFailureKind {
    Auth,
    Quota,
    RateLimited,
    ContextOverflow,
    ModelRejected,
    ToolHistoryRejected,
    Timeout,
    Unavailable,
    InvalidRequest,
    Unknown,
}

impl ProviderFailureKind {
    pub fn public_detail(self) -> Option<&'static str> {
        match self {
            Self::Auth => Some("the model provider rejected the credentials"),
            Self::Quota => Some("the model provider quota is exhausted"),
            Self::RateLimited => Some("the model provider rate-limited the run"),
            Self::ContextOverflow => Some("the conversation exceeded the model context window"),
            Self::ModelRejected => Some("the model provider rejected the model"),
            Self::ToolHistoryRejected => Some("the model provider rejected the tool-call history"),
            Self::Timeout => Some("the model provider timed out"),
            Self::Unavailable => Some("the model provider was unavailable"),
            Self::InvalidRequest => Some("the model provider rejected the request"),
            Self::Unknown => None,
        }
    }
}

#[derive(Debug)]
pub struct ProviderErrorFacts<'a> {
    error: &'a Value,
    kind: OnceLock<ProviderFailureKind>,
    provider_call_error: bool,
    provider_call_error_name: bool,
    reason: OnceLock<Option<String>>,
}

impl<'a> ProviderErrorFacts<'a> {
    pub fn new(error: &'a Value) -> Self {
        Self {
            error,
            kind: OnceLock::new(),
            provider_call_error: is_provider_call_error(error),
            provider_call_error_name: error
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(is_provider_call_error_name),
            reason: OnceLock::new(),
        }
    }

    pub fn kind(&self) -> ProviderFailureKind {
        *self.kind.get_or_init(|| {
            let facts = collect_facts(self.error, 0);
            classify_facts(self.error, &facts)
        })
    }

    pub fn status_code(&self) -> Option<f64> {
        provider_error_status_code(self.error)
    }

    pub fn is_provider_call_error(&self) -> bool {
        self.provider_call_error
    }

    pub fn has_provider_call_error_name(&self) -> bool {
        self.provider_call_error_name
    }

    pub fn reason(&self) -> Option<&str> {
        self.reason
            .get_or_init(|| provider_error_reason(self.error))
            .as_deref()
    }

    pub fn model_id(&self) -> Option<&str> {
        provider_model_id(self.error)
    }

    pub fn is_mastra_gateway_error(&self) -> bool {
        if self
            .model_id()
            .is_some_and(|model| model.starts_with(MASTRA_GATEWAY_PREFIX))
        {
            return true;
        }
        if called_mastra_gateway(self.error, 0) {
            return true;
        }
        self.reason()
            .or_else(|| self.error.get("message").and_then(Value::as_str))
            .is_some_and(|message| message.contains("gateway.mastra.ai"))
    }
}

pub fn cause_of(error: &Value) -> Option<&Value> {
    error.as_object().and_then(|fields| fields.get("cause"))
}

pub fn is_provider_call_error(error: &Value) -> bool {
    error.as_object().is_some_and(|fields| {
        fields
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(is_provider_call_error_name)
            || fields.contains_key("statusCode")
            || fields.contains_key("responseBody")
    })
}

pub fn provider_error_status_code(error: &Value) -> Option<f64> {
    error.get("statusCode").and_then(integer_number)
}
pub fn classify_provider_error(error: &Value) -> ProviderFailureKind {
    let facts = collect_facts(error, 0);
    classify_facts(error, &facts)
}

fn classify_facts(error: &Value, facts: &Facts) -> ProviderFailureKind {
    let codes = facts.codes.join("\n");
    let evidence = join_lines(
        facts
            .codes
            .iter()
            .chain(facts.texts.iter())
            .map(String::as_str),
    );
    let verdict = provider_verdict(facts.status_code, &codes, &evidence);
    match verdict {
        Some(ProviderFailureKind::InvalidRequest) => {
            narrow_invalid_request(&evidence, facts.status_code, &facts.codes)
        }
        Some(ProviderFailureKind::Unavailable) if is_context_overflow(&evidence) => {
            ProviderFailureKind::ContextOverflow
        }
        Some(kind) => kind,
        None => usage_kind(&evidence)
            .or_else(|| terminal_kind_from_wording(&evidence))
            .or_else(|| transient_kind_from_wording(&evidence))
            .or_else(|| provider_call_phrase_kind(error, &facts.texts))
            .map_or(ProviderFailureKind::Unknown, |kind| kind),
    }
}

fn join_lines<'a>(values: impl Iterator<Item = &'a str>) -> String {
    let mut joined = String::new();
    for (index, value) in values.enumerate() {
        if index > 0 {
            joined.push('\n');
        }
        joined.push_str(value);
    }
    joined
}
fn provider_error_reason(error: &Value) -> Option<String> {
    innermost_reason(error, 0).map(cap_persisted_text)
}

fn innermost_reason(error: &Value, depth: usize) -> Option<String> {
    if depth > MAX_OBJECT_DEPTH {
        return None;
    }
    match error {
        Value::String(text) => innermost_string_reason(text, depth),
        Value::Object(_) => {
            for field in ["reason", "detail"] {
                if let Some(reason) = error
                    .get(field)
                    .and_then(Value::as_str)
                    .and_then(|text| innermost_string_reason(text, depth))
                {
                    return Some(reason);
                }
            }
            for field in ["error", "response", "data"] {
                if let Some(reason) = error
                    .get(field)
                    .and_then(|value| innermost_reason(value, depth + 1))
                {
                    return Some(reason);
                }
            }
            if let Some(reason) = error
                .get("responseBody")
                .and_then(Value::as_str)
                .and_then(|body| body_explanation(body, depth))
            {
                return Some(reason);
            }
            if let Some(reason) =
                cause_of(error).and_then(|cause| reason_behind_cause(cause, depth + 1))
            {
                return Some(reason);
            }
            error
                .get("message")
                .and_then(Value::as_str)
                .and_then(|message| innermost_string_reason(message, depth))
        }
        _ => None,
    }
}

fn innermost_string_reason(text: &str, depth: usize) -> Option<String> {
    let trimmed = text.trim();
    if let Some(parsed) = parse_json_object(trimmed) {
        return innermost_reason(&parsed, depth);
    }
    (!trimmed.is_empty() && !is_http_reason_phrase(trimmed)).then(|| trimmed.to_owned())
}

fn body_explanation(body: &str, depth: usize) -> Option<String> {
    if let Some(parsed) = parse_json_object(body) {
        return innermost_reason(&parsed, depth);
    }
    if starts_markup_or_json(body) {
        return None;
    }
    innermost_string_reason(body, depth)
}

fn reason_behind_cause(cause: &Value, depth: usize) -> Option<String> {
    if depth > MAX_OBJECT_DEPTH || !cause.is_object() {
        return None;
    }
    if provider_origin(cause) {
        return innermost_reason(cause, depth);
    }
    cause_of(cause).and_then(|nested| reason_behind_cause(nested, depth + 1))
}

fn provider_origin(error: &Value) -> bool {
    error.get("statusCode").and_then(Value::as_number).is_some()
        || error.get("responseBody").and_then(Value::as_str).is_some()
        || matches!(
            error.get("type").and_then(Value::as_str),
            Some("error" | "response.failed")
        )
}

fn cap_persisted_text(text: String) -> String {
    let mut prefix = String::new();
    let mut length = 0;
    for character in text.chars() {
        let next_length = character.len_utf16();
        if length + next_length > MAX_PERSISTED_TEXT_LENGTH {
            prefix.push('…');
            return prefix;
        }
        prefix.push(character);
        length += next_length;
    }
    prefix
}

fn provider_model_id(error: &Value) -> Option<&str> {
    first_along_causes(error, 0)
}

fn first_along_causes(error: &Value, depth: usize) -> Option<&str> {
    if depth > MAX_OBJECT_DEPTH || !error.is_object() {
        return None;
    }
    model_id_of(error)
        .or_else(|| cause_of(error).and_then(|cause| first_along_causes(cause, depth + 1)))
}

fn model_id_of(error: &Value) -> Option<&str> {
    non_blank(error.get("modelId").and_then(Value::as_str)).or_else(|| {
        non_blank(
            error
                .get("requestBodyValues")
                .and_then(|values| values.get("model"))
                .and_then(Value::as_str),
        )
    })
}

fn non_blank(value: Option<&str>) -> Option<&str> {
    let value = value?.trim();
    (!value.is_empty()).then_some(value)
}

fn called_mastra_gateway(error: &Value, depth: usize) -> bool {
    if depth > MAX_OBJECT_DEPTH || !error.is_object() {
        return false;
    }
    error
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(mastra_gateway_url)
        || cause_of(error).is_some_and(|cause| called_mastra_gateway(cause, depth + 1))
}

fn mastra_gateway_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|parsed| {
        parsed.host_str().is_some_and(|host| {
            host == "gateway.mastra.ai"
                || host.ends_with(".gateway.mastra.ai")
                || host == "gateway-api.mastra.ai"
                || host.ends_with(".gateway-api.mastra.ai")
        })
    })
}

fn starts_markup_or_json(value: &str) -> bool {
    matches!(value.trim_start().chars().next(), Some('[' | '{' | '<'))
}

fn is_provider_call_error_name(name: &str) -> bool {
    name == "APICallError" || name == "AI_APICallError"
}

#[derive(Default)]
struct Facts {
    codes: Vec<String>,
    texts: Vec<String>,
    status_code: Option<f64>,
}

impl Facts {
    fn append(self, other: Self) -> Self {
        Self {
            codes: self.codes.into_iter().chain(other.codes).collect(),
            texts: self.texts.into_iter().chain(other.texts).collect(),
            status_code: self.status_code.or(other.status_code),
        }
    }
}

fn collect_facts(value: &Value, depth: usize) -> Facts {
    if depth > MAX_OBJECT_DEPTH || value.is_null() {
        return Facts::default();
    }
    match value {
        Value::String(text) => parse_json_object(text).map_or_else(
            || Facts {
                texts: vec![text.clone()],
                ..Facts::default()
            },
            |parsed| {
                Facts {
                    texts: vec![text.clone()],
                    ..Facts::default()
                }
                .append(collect_facts(&parsed, depth))
            },
        ),
        Value::Object(fields) => collect_object_facts(fields, depth),
        _ => Facts::default(),
    }
}

fn collect_object_facts(fields: &serde_json::Map<String, Value>, depth: usize) -> Facts {
    let status_code = fields
        .get("statusCode")
        .and_then(integer_number)
        .or_else(|| {
            fields
                .get("code")
                .and_then(integer_number)
                .filter(|code| (400.0..600.0).contains(code))
        });
    let symbolic_status = fields
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|status| is_symbolic_status(status))
        .map(str::to_owned);
    let candidate_codes = fields
        .get("code")
        .into_iter()
        .chain(fields.get("type"))
        .chain(
            fields
                .get("codes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
        .filter_map(Value::as_str)
        .filter(|candidate| {
            !candidate.trim().is_empty() && *candidate != "error" && *candidate != "response.failed"
        })
        .map(str::to_owned);
    let name = fields
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let local = Facts {
        codes: symbolic_status.into_iter().chain(candidate_codes).collect(),
        texts: name.into_iter().collect(),
        status_code,
    };
    ["message", "reason", "detail", "responseBody"]
        .into_iter()
        .filter_map(|key| fields.get(key))
        .map(|child| collect_facts(child, depth))
        .chain(
            ["error", "data", "response", "cause"]
                .into_iter()
                .filter_map(|key| fields.get(key))
                .map(|child| collect_facts(child, depth + 1)),
        )
        .fold(local, Facts::append)
}

fn parse_json_object(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str(trimmed).ok().filter(Value::is_object)
}

fn integer_number(value: &Value) -> Option<f64> {
    value
        .as_number()
        .and_then(|number| number.as_f64())
        .filter(|number| number.is_finite() && number.fract() == 0.0)
}

fn is_symbolic_status(status: &str) -> bool {
    status
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_uppercase())
        && status.chars().nth(1).is_some_and(|second| {
            second.is_ascii_uppercase() || second.is_ascii_digit() || second == '_'
        })
        && status.chars().skip(2).all(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        })
}

fn provider_verdict(
    status: Option<f64>,
    codes: &str,
    evidence: &str,
) -> Option<ProviderFailureKind> {
    let codes_lower = codes.to_ascii_lowercase();
    let evidence_lower = evidence.to_ascii_lowercase();
    if status.is_some_and(|value| value == 401.0 || value == 403.0)
        || access_denied_code(&codes_lower)
    {
        return Some(ProviderFailureKind::Auth);
    }
    if status == Some(402.0) || billing_exhausted(&codes_lower) {
        return Some(ProviderFailureKind::Quota);
    }
    if status == Some(429.0) || rate_limited(&codes_lower) {
        return Some(
            usage_kind(&evidence_lower).map_or(ProviderFailureKind::RateLimited, |kind| kind),
        );
    }
    if status.is_some_and(|value| value == 408.0 || value == 504.0) || timed_out(&codes_lower) {
        return Some(ProviderFailureKind::Timeout);
    }
    if status.is_some_and(|value| value >= 500.0) || unavailable(&codes_lower) {
        return Some(ProviderFailureKind::Unavailable);
    }
    if status.is_some_and(|value| value == 400.0 || value == 404.0 || value == 422.0)
        || invalid_request_code(&codes_lower)
    {
        return Some(ProviderFailureKind::InvalidRequest);
    }
    None
}

fn narrow_invalid_request(
    evidence: &str,
    status: Option<f64>,
    codes: &[String],
) -> ProviderFailureKind {
    let evidence_lower = evidence.to_ascii_lowercase();
    if billing_exhausted(&evidence_lower) {
        return ProviderFailureKind::Quota;
    }
    let uncoded_rejection = status == Some(400.0)
        && codes
            .iter()
            .all(|code| code.eq_ignore_ascii_case("invalid_request_error"));
    if uncoded_rejection && usage_kind(&evidence_lower) == Some(ProviderFailureKind::Quota) {
        return ProviderFailureKind::Quota;
    }
    if uncoded_rejection && rate_limited(&evidence_lower) {
        return ProviderFailureKind::RateLimited;
    }
    terminal_kind_from_wording(&evidence_lower)
        .map_or(ProviderFailureKind::InvalidRequest, |kind| kind)
}

fn usage_kind(evidence: &str) -> Option<ProviderFailureKind> {
    let lower = evidence.to_ascii_lowercase();
    if billing_exhausted(&lower) {
        return Some(ProviderFailureKind::Quota);
    }
    if usage_capped(&lower) {
        return Some(if renews_within_the_hour(&lower) {
            ProviderFailureKind::RateLimited
        } else {
            ProviderFailureKind::Quota
        });
    }
    None
}

fn terminal_kind_from_wording(evidence: &str) -> Option<ProviderFailureKind> {
    let lower = evidence.to_ascii_lowercase();
    if access_denied_wording(&lower) {
        return Some(ProviderFailureKind::Auth);
    }
    if is_context_overflow(&lower) {
        return Some(ProviderFailureKind::ContextOverflow);
    }
    if model_rejected(&lower) {
        return Some(ProviderFailureKind::ModelRejected);
    }
    if tool_history_rejected(&lower) {
        return Some(ProviderFailureKind::ToolHistoryRejected);
    }
    invalid_request_code(&lower).then_some(ProviderFailureKind::InvalidRequest)
}

fn is_context_overflow(evidence: &str) -> bool {
    let lower = evidence.to_ascii_lowercase();
    includes_any(
        &lower,
        &[
            "context_length_exceeded",
            "context length_exceeded",
            "context_length exceeded",
            "context length exceeded",
            "maximum context length",
            "maximum prompt length",
            "prompt is too long",
            "input is too long",
            "reduce the length of the messages",
            "reduce the length of the prompt",
            "reduce the length of the input",
        ],
    ) || contains_exceeds_context(&lower)
        || contains_input_token_limit(&lower)
}

fn transient_kind_from_wording(evidence: &str) -> Option<ProviderFailureKind> {
    let lower = evidence.to_ascii_lowercase();
    if timed_out(&lower) {
        return Some(ProviderFailureKind::Timeout);
    }
    if rate_limited(&lower) {
        return Some(ProviderFailureKind::RateLimited);
    }
    if unavailable(&lower) {
        return Some(ProviderFailureKind::Unavailable);
    }
    None
}

fn provider_call_phrase_kind(error: &Value, texts: &[String]) -> Option<ProviderFailureKind> {
    if !error.is_object()
        || !error
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(is_provider_call_error_name)
    {
        return None;
    }
    let message = error.get("message").and_then(Value::as_str);
    if message.is_some_and(access_denied_phrase) {
        return Some(ProviderFailureKind::Auth);
    }
    texts
        .iter()
        .any(|text| is_http_reason_phrase(text.trim()))
        .then_some(ProviderFailureKind::InvalidRequest)
}

fn access_denied_phrase(message: &str) -> bool {
    let lower = message.trim().to_ascii_lowercase();
    lower == "unauthorized"
        || lower == "unauthorized."
        || lower == "forbidden"
        || lower == "forbidden."
}

fn access_denied_wording(value: &str) -> bool {
    includes_any(
        value,
        &[
            "invalid_api_key",
            "invalid_api key",
            "invalid api_key",
            "invalid api key",
            "incorrect api key",
            "api key not valid",
            "authentication_error",
            "authentication error",
            "permission_denied",
            "permissiondenied",
            "permission_error",
            "permissionerror",
            "access_denied",
            "access denied",
            "accessdenied",
        ],
    )
}

fn access_denied_code(value: &str) -> bool {
    access_denied_wording(value)
        || includes_any(value, &["unauthorized", "authentication", "forbidden"])
}

fn billing_exhausted(value: &str) -> bool {
    includes_any(
        value,
        &[
            "insufficient_quota",
            "insufficient quota",
            "insufficient balance",
            "insufficient credit",
            "credit exhausted",
            "credits exhausted",
            "credit balance",
            "no credits remaining",
            "payment required",
        ],
    )
}

fn usage_capped(value: &str) -> bool {
    includes_any(
        value,
        &[
            "usage limit",
            "usage cap",
            "quota exceeded",
            "quota exhausted",
            "quota reached",
            "exceeded current quota",
            "exceeded your current quota",
            "weekly limit",
            "monthly limit",
        ],
    )
}

fn renews_within_the_hour(value: &str) -> bool {
    [
        "persecond",
        "per_second",
        "per second",
        "per-second",
        "perminute",
        "per_minute",
        "per minute",
        "per-minute",
        "perhour",
        "per_hour",
        "per hour",
        "per-hour",
        "permin",
        "per_min",
        "per min",
        "per-min",
        "persec",
        "per_sec",
        "per sec",
        "per-sec",
    ]
    .iter()
    .any(|phrase| contains_word_suffix(value, phrase))
        || contains_word_token(value, "rpm")
        || contains_word_token(value, "tpm")
        || contains_retry_duration(value, "retry in ")
        || contains_retry_duration(value, "try again in ")
}

fn contains_retry_duration(value: &str, prefix: &str) -> bool {
    value.match_indices(prefix).any(|(start, matched)| {
        if !word_boundary_before(slice_before(value, start)) {
            return false;
        }
        let rest = slice_after(value, start + matched.len());
        let digit_count = rest.chars().take_while(char::is_ascii_digit).count();
        if digit_count == 0 {
            return false;
        }
        let after_integer = slice_after(rest, digit_count);
        let after_number = match after_integer.strip_prefix('.') {
            Some(decimal) => {
                let decimal_digits = decimal.chars().take_while(char::is_ascii_digit).count();
                if decimal_digits == 0 {
                    return false;
                }
                slice_after(decimal, decimal_digits)
            }
            None => after_integer,
        };
        let unit = after_number.trim_start();
        [
            "ms", "seconds", "second", "sec", "s", "minutes", "minute", "min", "m",
        ]
        .iter()
        .any(|candidate| unit.starts_with(candidate) && word_boundary_after(unit, candidate.len()))
    })
}

fn contains_word_suffix(value: &str, phrase: &str) -> bool {
    value
        .match_indices(phrase)
        .any(|(start, matched)| word_boundary_after(value, start + matched.len()))
}

fn contains_word_token(value: &str, token: &str) -> bool {
    value.match_indices(token).any(|(start, matched)| {
        let end = start + matched.len();
        word_boundary_before(slice_before(value, start)) && word_boundary_after(value, end)
    })
}

fn word_boundary_before(value: &str) -> bool {
    value
        .chars()
        .next_back()
        .is_none_or(|character| !is_word_character(character))
}

fn word_boundary_after(value: &str, offset: usize) -> bool {
    slice_after(value, offset)
        .chars()
        .next()
        .is_none_or(|character| !is_word_character(character))
}

fn slice_before(value: &str, offset: usize) -> &str {
    value.get(..offset).map_or("", |prefix| prefix)
}

fn slice_after(value: &str, offset: usize) -> &str {
    value.get(offset..).map_or("", |suffix| suffix)
}

fn is_word_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

fn contains_exceeds_context(value: &str) -> bool {
    ["exceed", "exceeds", "exceeded", "exceeding"]
        .iter()
        .any(|verb| {
            value.match_indices(verb).any(|(start, matched)| {
                let tail = slice_after(value, start + matched.len());
                word_boundary_after(tail, 0)
                    && [
                        "context window",
                        "context length",
                        "context limit",
                        "context size",
                    ]
                    .iter()
                    .any(|phrase| {
                        tail.match_indices(phrase).any(|(position, _)| {
                            let prefix = slice_before(tail, position);
                            prefix.chars().count() <= 40
                                && !prefix.contains('.')
                                && word_boundary_before(prefix)
                        })
                    })
            })
        })
}

fn contains_input_token_limit(value: &str) -> bool {
    value
        .match_indices("input token count")
        .any(|(start, matched)| {
            let tail = slice_after(value, start + matched.len());
            tail.find("exceeds the maximum").is_some_and(|position| {
                let prefix = slice_before(tail, position);
                prefix.chars().count() <= 40 && !prefix.contains('.')
            })
        })
}

fn model_rejected(value: &str) -> bool {
    includes_any(
        value,
        &[
            "model_not_found",
            "model not found",
            "nosuchmodel",
            "nosuch_model",
            "nosuch model",
            "no_suchmodel",
            "no_such_model",
            "no_such model",
            "no suchmodel",
            "no such_model",
            "no such model",
            "not_found_error",
            "invalid_model",
            "invalid model",
            "unsupported_model",
            "unsupported model",
            "unsupported_parameter",
            "unsupported parameter",
            "unsupported_value",
            "unsupported value",
        ],
    ) || contains_word_phrase_after(value, "model", "is not supported", 40)
}

fn tool_history_rejected(value: &str) -> bool {
    value.contains("no tool output found for function call")
        || value.contains("no tool output found for tool call")
        || contains_phrase_after(value, "tool_call_ids", "response", 40)
        || contains_phrase_after(value, "tool_call_ids", "respond", 40)
        || contains_phrase_after(value, "tool_use", "tool_result", 40)
}

fn contains_word_phrase_after(
    value: &str,
    start_phrase: &str,
    end_phrase: &str,
    maximum: usize,
) -> bool {
    value.match_indices(start_phrase).any(|(start, matched)| {
        let start_end = start + matched.len();
        let tail = slice_after(value, start_end);
        word_boundary_before(slice_before(value, start))
            && word_boundary_after(value, start_end)
            && tail
                .match_indices(end_phrase)
                .any(|(position, matched_end)| {
                    let prefix = slice_before(tail, position);
                    prefix.chars().count() <= maximum
                        && !prefix.contains('.')
                        && word_boundary_before(prefix)
                        && word_boundary_after(tail, position + matched_end.len())
                })
    })
}

fn contains_phrase_after(
    value: &str,
    start_phrase: &str,
    end_phrase: &str,
    maximum: usize,
) -> bool {
    value.match_indices(start_phrase).any(|(start, matched)| {
        let tail = slice_after(value, start + matched.len());
        tail.find(end_phrase).is_some_and(|position| {
            let prefix = slice_before(tail, position);
            prefix.chars().count() <= maximum && !prefix.contains('.')
        })
    })
}

fn invalid_request_code(value: &str) -> bool {
    value.contains("invalid_request_error") || value.contains("invalid_prompt")
}

fn timed_out(value: &str) -> bool {
    value.contains("timedout")
        || value.contains("timed out")
        || value.contains("timeout")
        || value.contains("deadline_exceeded")
        || value.contains("deadline exceeded")
}

fn rate_limited(value: &str) -> bool {
    value.contains("rate_limit")
        || value.contains("rate limit")
        || value.contains("too many requests")
        || value.contains("resource_exhausted")
        || value.contains("throttl")
}

fn unavailable(value: &str) -> bool {
    includes_any(
        value,
        &[
            "internal server error",
            "server_error",
            "internal_error",
            "serviceunavailable",
            "service_unavailable",
            "service unavailable",
            "temporarilyunavailable",
            "temporarily_unavailable",
            "temporarily unavailable",
            "bad gateway",
            "overloaded",
        ],
    )
}

fn is_http_reason_phrase(value: &str) -> bool {
    let normalized = value.trim().to_ascii_lowercase();
    let normalized = normalized
        .strip_suffix('.')
        .map_or(normalized.as_str(), |value| value);
    [
        "bad request",
        "unauthorized",
        "payment required",
        "forbidden",
        "not found",
        "method not allowed",
        "not acceptable",
        "proxy authentication required",
        "request timeout",
        "conflict",
        "gone",
        "length required",
        "precondition failed",
        "payload too large",
        "content too large",
        "request entity too large",
        "uri too long",
        "request-uri too long",
        "unsupported media type",
        "range not satisfiable",
        "requested range not satisfiable",
        "expectation failed",
        "i'm a teapot",
        "misdirected request",
        "unprocessable entity",
        "unprocessable content",
        "locked",
        "failed dependency",
        "too early",
        "upgrade required",
        "precondition required",
        "too many requests",
        "request header fields too large",
        "unavailable for legal reasons",
        "internal server error",
        "not implemented",
        "bad gateway",
        "service unavailable",
        "gateway timeout",
        "http version not supported",
        "variant also negotiates",
        "insufficient storage",
        "loop detected",
        "not extended",
        "network authentication required",
    ]
    .contains(&normalized)
}

fn includes_any(value: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|candidate| value.contains(candidate))
}
