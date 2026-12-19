#[path = "common/mod.rs"]
mod common;

use common::{TestResult, cases, check, opt_text, parse_fixture, text};
use scarlett_core::decisions::public_failure_reason::{
    FACTORY_ERROR_NAMES, ProviderFailureKind, cause_of, classify_provider_error,
    is_provider_call_error, public_failure_reason,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/public_failure_reason.json");

fn fixture() -> Result<Value, String> {
    parse_fixture(FIXTURE)
}

fn provider_kind_name(kind: ProviderFailureKind) -> &'static str {
    match kind {
        ProviderFailureKind::Auth => "auth",
        ProviderFailureKind::Quota => "quota",
        ProviderFailureKind::RateLimited => "rate_limited",
        ProviderFailureKind::ContextOverflow => "context_overflow",
        ProviderFailureKind::ModelRejected => "model_rejected",
        ProviderFailureKind::ToolHistoryRejected => "tool_history_rejected",
        ProviderFailureKind::Timeout => "timeout",
        ProviderFailureKind::Unavailable => "unavailable",
        ProviderFailureKind::InvalidRequest => "invalid_request",
        ProviderFailureKind::Unknown => "unknown",
    }
}

#[test]
fn replay_public_failure_reason_and_classification() -> TestResult {
    let doc = fixture()?;
    let factory_names = cases(
        doc.get("factoryErrorNames")
            .ok_or_else(|| "missing factoryErrorNames".to_owned())?,
    )?
    .iter()
    .map(|value| {
        value
            .as_str()
            .ok_or_else(|| "factory error name is not a string".to_owned())
    })
    .collect::<Result<Vec<_>, _>>()?;
    check(
        "factory error names",
        factory_names,
        FACTORY_ERROR_NAMES.to_vec(),
    )?;

    for case in cases(doc.get("cases").ok_or_else(|| "missing cases".to_owned())?)? {
        let name = text(case, "name")?;
        let code = match case.get("code") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_str()
                    .ok_or_else(|| format!("{name}: code is not a string"))?,
            ),
        };
        let error = case
            .get("error")
            .ok_or_else(|| format!("{name}: missing error"))?;
        let result = public_failure_reason(code, error).map_err(|failure| failure.to_string())?;
        check(name, result.clone(), text(case, "result")?.to_owned())?;
        check(
            &format!("{name} suppresses private details"),
            result.contains("PRIVATE"),
            false,
        )?;
        check(
            &format!("{name} provider detection"),
            is_provider_call_error(error),
            case.get("providerCall")
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("{name}: missing providerCall"))?,
        )?;
        check(
            &format!("{name} provider classification"),
            provider_kind_name(classify_provider_error(error)),
            text(case, "providerKind")?,
        )?;
        check(
            &format!("{name} cause presence"),
            cause_of(error).is_some(),
            case.get("causePresent")
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("{name}: missing causePresent"))?,
        )?;
        check(
            &format!("{name} cause name"),
            cause_of(error)
                .and_then(|cause| cause.get("name"))
                .and_then(Value::as_str),
            opt_text(case, "causeName").as_deref(),
        )?;
        check(
            &format!("{name} cause value"),
            cause_of(error),
            error.get("cause"),
        )?;
    }
    Ok(())
}
