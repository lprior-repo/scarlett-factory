use std::future::Future;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::mcp::{Tenant, VerifiedTenant, WorkosMcpCaller, WorkosMcpCallerRequest};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpTokenVerifier {
    authorization_servers: Vec<String>,
    resource: String,
}

impl McpTokenVerifier {
    pub fn new(authorization_servers: &[String], resource: &str) -> Self {
        Self {
            authorization_servers: authorization_servers
                .iter()
                .map(|issuer| trim_slash(issuer).to_owned())
                .collect(),
            resource: resource.to_owned(),
        }
    }

    pub async fn verify<Decoder, Verifier, Caller>(
        &self,
        token: &str,
        decoder: &Decoder,
        verifier: &Verifier,
        caller_resolver: Option<&Caller>,
    ) -> Result<Option<VerifiedTenant>, McpTokenVerificationError<Verifier::Error, Caller::Error>>
    where
        Decoder: McpTokenIssuerDecoder,
        Verifier: McpJwtVerifier,
        Caller: McpCallerResolverPort,
    {
        let decoded_issuer = match decoder.decode_untrusted_issuer(token).await {
            Ok(Some(issuer)) => issuer,
            Ok(None) => {
                tracing::warn!(event = "mcp_token_rejected", reason = "missing_issuer");
                return Ok(None);
            }
            Err(_) => {
                tracing::warn!(
                    event = "mcp_token_rejected",
                    reason = "issuer_decode_failed"
                );
                return Ok(None);
            }
        };
        let issuer = trim_slash(&decoded_issuer);
        if !self
            .authorization_servers
            .iter()
            .any(|allowed| allowed == issuer)
        {
            tracing::warn!(event = "mcp_token_rejected", reason = "issuer_not_allowed");
            return Ok(None);
        }

        let issuer_with_slash = format!("{issuer}/");
        let now_unix = unix_now();
        let request = JwtVerificationRequest {
            token,
            key_issuer: issuer,
            accepted_issuers: [issuer, &issuer_with_slash],
            audience: &self.resource,
            required_claims: [RequiredClaim::Subject, RequiredClaim::Expiration],
            required_type: Some("at+jwt"),
            now_unix,
        };
        let claims = match verifier.verify_with_keys(request).await {
            Ok(claims) => claims,
            Err(JwtVerificationFailure::InvalidJose) => {
                tracing::warn!(event = "mcp_token_rejected", reason = "invalid_jose");
                return Ok(None);
            }
            Err(JwtVerificationFailure::Propagate(error)) => {
                return Err(McpTokenVerificationError::Verification(error));
            }
        };
        if claims.token_type.as_deref() != Some("at+jwt") {
            tracing::warn!(event = "mcp_token_rejected", reason = "invalid_typ");
            return Ok(None);
        }
        if claims.not_before.is_some_and(|nbf| nbf > now_unix) {
            tracing::warn!(event = "mcp_token_rejected", reason = "not_before");
            return Ok(None);
        }
        if !audience_matches(claims.audience.as_ref(), &self.resource) {
            tracing::warn!(event = "mcp_token_rejected", reason = "audience");
            return Ok(None);
        }
        let user_id = match claims.subject {
            Some(Value::String(user_id)) if !user_id.is_empty() => user_id,
            _ => {
                tracing::warn!(event = "mcp_token_rejected", reason = "subject");
                return Ok(None);
            }
        };
        let org_id = match claims.organization_id {
            Some(Value::String(org_id)) if !org_id.is_empty() => Some(org_id),
            _ => None,
        };

        if let (Some(org_id), Some(caller_resolver)) = (org_id.as_deref(), caller_resolver) {
            let caller = caller_resolver
                .resolve_caller(WorkosMcpCallerRequest {
                    user_id: &user_id,
                    org_id,
                })
                .await
                .map_err(McpTokenVerificationError::Caller)?;
            return Ok(caller.map(verified_caller));
        }

        Ok(Some(VerifiedTenant {
            tenant: Tenant { user_id, org_id },
            profile: None,
        }))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequiredClaim {
    Subject,
    Expiration,
}

impl RequiredClaim {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subject => "sub",
            Self::Expiration => "exp",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JwtVerificationRequest<'a> {
    pub token: &'a str,
    pub key_issuer: &'a str,
    pub accepted_issuers: [&'a str; 2],
    pub audience: &'a str,
    pub required_claims: [RequiredClaim; 2],
    pub required_type: Option<&'a str>,
    pub now_unix: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedJwtClaims {
    pub audience: Option<Value>,
    pub subject: Option<Value>,
    pub organization_id: Option<Value>,
    pub token_type: Option<String>,
    pub not_before: Option<u64>,
    pub scope: Option<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum JwtVerificationFailure<Error> {
    InvalidJose,
    Propagate(Error),
}

pub trait McpTokenIssuerDecoder: Send + Sync {
    type Error: Send;

    fn decode_untrusted_issuer<'a>(
        &'a self,
        token: &'a str,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send + 'a;
}

pub trait McpJwtVerifier: Send + Sync {
    type Error: Send;

    fn verify_with_keys<'a>(
        &'a self,
        request: JwtVerificationRequest<'a>,
    ) -> impl Future<Output = Result<VerifiedJwtClaims, JwtVerificationFailure<Self::Error>>> + Send + 'a;
}

pub trait McpCallerResolverPort: Send + Sync {
    type Error: Send;

    fn resolve_caller<'a>(
        &'a self,
        request: WorkosMcpCallerRequest<'a>,
    ) -> impl Future<Output = Result<Option<WorkosMcpCaller>, Self::Error>> + Send + 'a;
}

#[derive(Debug, Eq, PartialEq)]
pub enum McpTokenVerificationError<VerificationError, CallerError> {
    Verification(VerificationError),
    Caller(CallerError),
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn audience_matches(audience: Option<&Value>, resource: &str) -> bool {
    match audience {
        Some(Value::Array(audiences)) => {
            !audiences.is_empty()
                && audiences.iter().all(Value::is_string)
                && audiences
                    .iter()
                    .any(|audience| audience.as_str() == Some(resource))
        }
        Some(audience) => audience.as_str() == Some(resource),
        None => false,
    }
}

fn trim_slash(value: &str) -> &str {
    value.trim_end_matches('/')
}

fn verified_caller(caller: WorkosMcpCaller) -> VerifiedTenant {
    VerifiedTenant {
        tenant: Tenant {
            user_id: caller.user_id,
            org_id: Some(caller.org_id),
        },
        profile: Some(caller.profile),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::audience_matches;

    #[test]
    fn audience_arrays_must_contain_resource_and_only_strings() {
        let resource = "https://factory.example.test/mcp";

        assert!(audience_matches(
            Some(&json!([resource, "https://another.example.test/mcp"])),
            resource
        ));
        assert!(audience_matches(
            Some(&json!(["https://another.example.test/mcp", resource])),
            resource
        ));
        assert!(!audience_matches(Some(&json!([])), resource));
        assert!(!audience_matches(
            Some(&json!(["https://another.example.test/mcp"])),
            resource
        ));
        assert!(!audience_matches(Some(&json!([7, resource])), resource));
    }

    #[test]
    fn audience_scalar_and_absence_keep_existing_behavior() {
        let resource = "https://factory.example.test/mcp";

        assert!(audience_matches(Some(&json!(resource)), resource));
        assert!(!audience_matches(
            Some(&json!("https://another.example.test/mcp")),
            resource
        ));
        assert!(!audience_matches(None, resource));
        assert!(!audience_matches(Some(&json!(null)), resource));
    }
}
