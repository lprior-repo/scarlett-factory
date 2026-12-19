use std::{
    error::Error,
    future::Future,
    io,
    sync::Mutex,
    task::{Context, Poll, Waker},
};

use scarlett_runtime::mcp::{
    JwtVerificationFailure, JwtVerificationRequest, McpCallerProfile, McpCallerResolverPort,
    McpJwtVerifier, McpTokenIssuerDecoder, McpTokenVerificationError, McpTokenVerifier,
    RequiredClaim, VerifiedJwtClaims, VerifiedTenant, WorkosMcpCaller, WorkosMcpCallerRequest,
};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/token.json");

type TestResult = Result<(), Box<dyn Error>>;

fn fail(message: impl Into<String>) -> Box<dyn Error> {
    io::Error::other(message.into()).into()
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a Value, Box<dyn Error>> {
    value
        .get(key)
        .ok_or_else(|| fail(format!("missing field {key}")))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    field(value, key)?
        .as_str()
        .ok_or_else(|| fail(format!("{key} is not a string")))
}

fn optional_text(value: &Value, key: &str) -> Result<Option<String>, Box<dyn Error>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(fail(format!("{key} is not a string or null"))),
    }
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], Box<dyn Error>> {
    field(value, key)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| fail(format!("{key} is not an array")))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ReplayError {
    class_name: String,
    name: String,
    message: String,
    code: Option<String>,
}

fn replay_error(value: &Value) -> Result<ReplayError, Box<dyn Error>> {
    Ok(ReplayError {
        class_name: text(value, "className")?.to_owned(),
        name: text(value, "name")?.to_owned(),
        message: text(value, "message")?.to_owned(),
        code: optional_text(value, "code")?,
    })
}

fn optional_error(value: &Value, key: &str) -> Result<Option<ReplayError>, Box<dyn Error>> {
    match field(value, key)? {
        Value::Null => Ok(None),
        error => Ok(Some(replay_error(error)?)),
    }
}

fn error_value(error: &ReplayError) -> Value {
    json!({
        "className": error.class_name,
        "name": error.name,
        "message": error.message,
        "code": error.code,
    })
}

fn claims(value: &Value) -> VerifiedJwtClaims {
    VerifiedJwtClaims {
        audience: value.get("aud").cloned(),
        subject: value.get("sub").cloned(),
        organization_id: value.get("org_id").cloned(),
    }
}

fn caller(value: &Value) -> Result<Option<WorkosMcpCaller>, Box<dyn Error>> {
    if value.is_null() {
        return Ok(None);
    }
    let profile = field(value, "profile")?;
    Ok(Some(WorkosMcpCaller {
        user_id: text(value, "userId")?.to_owned(),
        org_id: text(value, "orgId")?.to_owned(),
        profile: McpCallerProfile {
            name: optional_text(profile, "name")?,
            email: optional_text(profile, "email")?,
            avatar_url: optional_text(profile, "avatarUrl")?,
        },
    }))
}

struct ReplayPorts {
    decoded_issuer: Option<String>,
    decode_error: Option<ReplayError>,
    verified_claims: VerifiedJwtClaims,
    verification_failure: Option<ReplayError>,
    caller_result: Option<WorkosMcpCaller>,
    caller_error: Option<ReplayError>,
    calls: Mutex<Vec<Value>>,
}

impl ReplayPorts {
    fn from_input(input: &Value) -> Result<Self, Box<dyn Error>> {
        let decoded_claims = field(input, "decodedClaims")?;
        let verification_failure = optional_error(input, "verificationFailure")?;
        Ok(Self {
            decoded_issuer: decoded_claims
                .get("iss")
                .and_then(Value::as_str)
                .map(str::to_owned),
            decode_error: optional_text(input, "decodeError")?.map(|message| ReplayError {
                class_name: "Error".to_owned(),
                name: "Error".to_owned(),
                message,
                code: None,
            }),
            verified_claims: claims(field(input, "verifiedClaims")?),
            verification_failure,
            caller_result: caller(field(input, "callerResult")?)?,
            caller_error: optional_error(input, "callerError")?,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn record(&self, call: Value) -> Result<(), ReplayError> {
        match self.calls.lock() {
            Ok(mut calls) => {
                calls.push(call);
                Ok(())
            }
            Err(_) => Err(ReplayError {
                class_name: "Error".to_owned(),
                name: "Error".to_owned(),
                message: "call journal poisoned".to_owned(),
                code: None,
            }),
        }
    }

    fn call_snapshot(&self) -> Result<Value, Box<dyn Error>> {
        let calls = self
            .calls
            .lock()
            .map_err(|_| fail("call journal poisoned"))?;
        Ok(Value::Array(calls.clone()))
    }
}

fn is_invalid_jose(error: &ReplayError) -> bool {
    let is_jose_error = matches!(
        error.class_name.as_str(),
        "JOSEError" | "JWKSTimeout" | "JWKSInvalid"
    );
    let is_unavailable = matches!(error.class_name.as_str(), "JWKSTimeout" | "JWKSInvalid");
    is_jose_error && !is_unavailable && error.code.as_deref() != Some("ERR_JOSE_GENERIC")
}

impl McpTokenIssuerDecoder for ReplayPorts {
    type Error = ReplayError;

    fn decode_untrusted_issuer<'a>(
        &'a self,
        token: &'a str,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send + 'a {
        let result = match self.record(json!({
            "method": "decode_untrusted_issuer",
            "input": { "token": token }
        })) {
            Err(error) => Err(error),
            Ok(()) => match self.decode_error.clone() {
                Some(error) => Err(error),
                None => Ok(self.decoded_issuer.clone()),
            },
        };
        std::future::ready(result)
    }
}

impl McpJwtVerifier for ReplayPorts {
    type Error = ReplayError;

    fn verify_with_keys<'a>(
        &'a self,
        request: JwtVerificationRequest<'a>,
    ) -> impl Future<Output = Result<VerifiedJwtClaims, JwtVerificationFailure<Self::Error>>> + Send + 'a
    {
        let required_claims = request.required_claims.map(RequiredClaim::as_str);
        let record_result = self.record(json!({
            "method": "verify_with_keys",
            "input": {
                "token": request.token,
                "keyIssuer": request.key_issuer,
                "acceptedIssuers": request.accepted_issuers,
                "audience": request.audience,
                "requiredClaims": required_claims
            }
        }));
        let result = match record_result {
            Err(error) => Err(JwtVerificationFailure::Propagate(error)),
            Ok(()) => match self.verification_failure.clone() {
                Some(error) if is_invalid_jose(&error) => Err(JwtVerificationFailure::InvalidJose),
                Some(error) => Err(JwtVerificationFailure::Propagate(error)),
                None => Ok(self.verified_claims.clone()),
            },
        };
        std::future::ready(result)
    }
}

impl McpCallerResolverPort for ReplayPorts {
    type Error = ReplayError;

    fn resolve_caller<'a>(
        &'a self,
        request: WorkosMcpCallerRequest<'a>,
    ) -> impl Future<Output = Result<Option<WorkosMcpCaller>, Self::Error>> + Send + 'a {
        let record_result = self.record(json!({
            "method": "resolve_caller",
            "input": { "userId": request.user_id, "orgId": request.org_id }
        }));
        let result = match record_result {
            Err(error) => Err(error),
            Ok(()) => match self.caller_error.clone() {
                Some(error) => Err(error),
                None => Ok(self.caller_result.clone()),
            },
        };
        std::future::ready(result)
    }
}

fn verified_tenant_value(tenant: VerifiedTenant) -> Value {
    let mut result = Map::new();
    result.insert("userId".to_owned(), Value::String(tenant.tenant.user_id));
    if let Some(org_id) = tenant.tenant.org_id {
        result.insert("orgId".to_owned(), Value::String(org_id));
    }
    if let Some(profile) = tenant.profile {
        let mut profile_value = Map::new();
        insert_optional(&mut profile_value, "name", profile.name);
        insert_optional(&mut profile_value, "email", profile.email);
        insert_optional(&mut profile_value, "avatarUrl", profile.avatar_url);
        result.insert("profile".to_owned(), Value::Object(profile_value));
    }
    Value::Object(result)
}

fn insert_optional(object: &mut Map<String, Value>, key: &str, value: Option<String>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), Value::String(value));
    }
}

fn poll_once<F: Future>(future: F) -> Result<F::Output, &'static str> {
    let mut future = Box::pin(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => Ok(output),
        Poll::Pending => Err("replay ports unexpectedly returned a pending future"),
    }
}

#[test]
fn token_verification_matches_installed_shared_journal() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = array(&fixture, "cases")?;
    assert_eq!(cases.len(), 15);

    for case in cases {
        let case_name = text(case, "name")?;
        let input = field(case, "input")?;
        let oracle = field(case, "oracle")?;
        let authorization_servers = array(input, "authorizationServers")?
            .iter()
            .map(|server| {
                server
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| fail("authorization server is not a string"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let resource = text(input, "resource")?;
        let token = text(input, "token")?;
        let caller_enabled = field(input, "callerEnabled")?
            .as_bool()
            .ok_or_else(|| fail("callerEnabled is not a boolean"))?;
        let ports = ReplayPorts::from_input(input)?;
        let verifier = McpTokenVerifier::new(&authorization_servers, resource);
        let caller_resolver = if caller_enabled { Some(&ports) } else { None };
        let future = verifier.verify(token, &ports, &ports, caller_resolver);
        assert_send(&future);
        let actual = poll_once(future).map_err(fail)?;

        match actual {
            Ok(Some(tenant)) => {
                assert_eq!(
                    field(oracle, "result")?,
                    &verified_tenant_value(tenant),
                    "{case_name}"
                );
            }
            Ok(None) => {
                assert_eq!(field(oracle, "result")?, &Value::Null, "{case_name}");
            }
            Err(McpTokenVerificationError::Verification(error)) => {
                assert_eq!(field(oracle, "error")?, &error_value(&error), "{case_name}");
                assert_eq!(
                    optional_error(input, "verificationFailure")?,
                    Some(error),
                    "{case_name}"
                );
            }
            Err(McpTokenVerificationError::Caller(error)) => {
                assert_eq!(field(oracle, "error")?, &error_value(&error), "{case_name}");
                assert_eq!(
                    optional_error(input, "callerError")?,
                    Some(error),
                    "{case_name}"
                );
            }
        }

        let actual_calls = ports.call_snapshot()?;
        assert_eq!(&actual_calls, field(oracle, "calls")?, "{case_name}");
    }
    Ok(())
}

fn assert_send<F: Send>(_: &F) {}
