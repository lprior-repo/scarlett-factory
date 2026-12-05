use gloo_net::http::Request;
use serde::{Deserialize, Serialize};

use crate::api::{self, ApiError};

const PROVIDERS: &str = "/web/config/custom-providers";
const CHECK: &str = "/web/config/custom-providers/check";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Scope {
    User,
    Org,
}

impl Scope {
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Org => "org",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum AuthScheme {
    Bearer,
    XApiKey,
}

impl AuthScheme {
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Bearer => "bearer",
            Self::XApiKey => "x-api-key",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Provider {
    pub id: String,
    pub name: String,
    pub url: String,
    pub has_api_key: bool,
    pub auth_scheme: AuthScheme,
    pub headers: Vec<HeaderInfo>,
    pub models: Vec<String>,
    pub scope: Scope,
    pub url_problem: Option<String>,
    pub last_check: Option<LastCheck>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct HeaderInfo {
    pub name: String,
    pub secret: bool,
    pub value: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct LastCheck {
    pub ok: bool,
    pub message: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HeaderInput<'a> {
    pub name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<&'a str>,
    pub secret: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Connection<'a> {
    pub url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<&'a str>,
    pub auth_scheme: AuthScheme,
    pub headers: Vec<HeaderInput<'a>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Check {
    pub models: ModelCheck,
    pub reply: Option<ReplyCheck>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ModelCheck {
    pub latency_ms: u64,
    pub outcome: Result<Vec<String>, CheckFailure>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ReplyCheck {
    pub latency_ms: u64,
    pub outcome: Result<String, CheckFailure>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct CheckFailure {
    pub message: String,
    pub detail: Option<String>,
}

#[derive(Debug)]
pub(super) enum SaveError {
    Api(ApiError),
    Refused {
        message: String,
        failure: CheckFailure,
    },
}

impl From<gloo_net::Error> for SaveError {
    fn from(error: gloo_net::Error) -> Self {
        Self::Api(error.into())
    }
}

#[derive(Deserialize)]
struct ProviderList {
    providers: Vec<Provider>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DraftCheck<'a> {
    scope: Scope,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_id: Option<&'a str>,
    #[serde(flatten)]
    connection: &'a Connection<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedCheck<'a> {
    scope: Scope,
    previous_id: &'a str,
}

#[derive(Deserialize)]
struct CheckResponse {
    ok: bool,
    check: CheckPayload,
}

#[derive(Deserialize)]
struct CheckPayload {
    models: ModelResult,
    reply: Option<ReplyResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelResult {
    ok: bool,
    models: Option<Vec<String>>,
    failure: Option<CheckFailure>,
    latency_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplyResult {
    ok: bool,
    reply: Option<String>,
    failure: Option<CheckFailure>,
    latency_ms: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveProvider<'a> {
    scope: Scope,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_id: Option<&'a str>,
    #[serde(flatten)]
    connection: &'a Connection<'a>,
    name: &'a str,
    models: &'a [&'a str],
    #[serde(skip_serializing_if = "Option::is_none")]
    check: Option<bool>,
}

#[derive(Deserialize)]
struct SaveFailure {
    error: Option<String>,
    message: Option<String>,
    failure: Option<CheckFailure>,
}

impl SaveFailure {
    fn into_error(self, status: u16) -> SaveError {
        let Self {
            error,
            message,
            failure,
        } = self;
        match (status, error.as_deref(), message, failure) {
            (422, Some("custom_endpoint_check_failed"), Some(message), Some(failure)) => {
                SaveError::Refused { message, failure }
            }
            (_, _, message, _) => SaveError::Api(ApiError::Http {
                status,
                message: message.or(error),
            }),
        }
    }
}

pub(super) async fn list() -> Result<Vec<Provider>, ApiError> {
    Ok(api::get::<ProviderList>(PROVIDERS).await?.providers)
}

pub(super) async fn check_draft(
    scope: Scope,
    previous_id: Option<&str>,
    connection: &Connection<'_>,
    model: Option<&str>,
) -> Result<Check, ApiError> {
    let response = api::post::<CheckResponse>(
        CHECK,
        &DraftCheck {
            scope,
            previous_id,
            connection,
            model,
        },
    )
    .await?;
    parse_check(response)
}

pub(super) async fn check_saved(scope: Scope, previous_id: &str) -> Result<Check, ApiError> {
    let response = api::post::<CheckResponse>(CHECK, &SavedCheck { scope, previous_id }).await?;
    parse_check(response)
}

fn parse_check(response: CheckResponse) -> Result<Check, ApiError> {
    if !response.ok {
        return Err(invalid_response(
            "The provider check response was not successful.",
        ));
    }
    Ok(Check {
        models: parse_model_result(response.check.models)?,
        reply: response.check.reply.map(parse_reply_result).transpose()?,
    })
}

fn parse_model_result(result: ModelResult) -> Result<ModelCheck, ApiError> {
    let outcome = match (result.ok, result.models, result.failure) {
        (true, Some(models), None) => Ok(models),
        (false, None, Some(failure)) => Err(failure),
        _ => return Err(invalid_response("The model check result was inconsistent.")),
    };
    Ok(ModelCheck {
        latency_ms: result.latency_ms,
        outcome,
    })
}

fn parse_reply_result(result: ReplyResult) -> Result<ReplyCheck, ApiError> {
    let outcome = match (result.ok, result.reply, result.failure) {
        (true, Some(reply), None) => Ok(reply),
        (false, None, Some(failure)) => Err(failure),
        _ => return Err(invalid_response("The reply check result was inconsistent.")),
    };
    Ok(ReplyCheck {
        latency_ms: result.latency_ms,
        outcome,
    })
}

fn invalid_response(message: &str) -> ApiError {
    ApiError::Http {
        status: 200,
        message: Some(message.to_owned()),
    }
}

pub(super) async fn save(
    scope: Scope,
    previous_id: Option<&str>,
    connection: &Connection<'_>,
    name: &str,
    models: &[&str],
    checked: bool,
) -> Result<(), SaveError> {
    let response = Request::post(PROVIDERS)
        .header("accept", "application/json")
        .json(&SaveProvider {
            scope,
            previous_id,
            connection,
            name,
            models,
            check: checked.then_some(true),
        })?
        .send()
        .await?;
    if response.ok() {
        return Ok(());
    }

    let status = response.status();
    Err(match response.json::<SaveFailure>().await {
        Ok(body) => body.into_error(status),
        Err(_) => SaveError::Api(ApiError::Http {
            status,
            message: None,
        }),
    })
}

pub(super) async fn remove(scope: Scope, id: &str) -> Result<(), ApiError> {
    let url = format!("{PROVIDERS}/{}?scope={}", api::encode(id), scope.key());
    let response = Request::delete(&url)
        .header("accept", "application/json")
        .send()
        .await?;
    if response.ok() {
        Ok(())
    } else {
        api::decode::<serde_json::Value>(response).await.map(|_| ())
    }
}
