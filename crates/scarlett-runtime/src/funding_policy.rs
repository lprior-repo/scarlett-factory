use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

const CONFIG_ENV: &str = "SCARLETT_FUNDING_POLICY";
const CONFIG_LIMIT: u64 = 1_048_576;
const MAX_ENTRIES: usize = 4096;
const MAX_SCOPE_BYTES: usize = 256;
const MAX_RETRY_DELAY_MS: u64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FundingPolicy {
    entries: Vec<FundingEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FundingAuthorization {
    logical_turn_id: String,
    provider_funding_scope: String,
    provider: String,
    model: String,
    credential_scope: String,
    owner: Option<String>,
    endpoint: Option<String>,
    org_id: String,
    project_id: String,
    work_item_id: String,
    limit_microusd: u64,
    per_call_max_microusd: u64,
    retry_policy: RetryPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    generation_cap: u32,
    reservation_microusd: u64,
    retry_delay_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FundingEntry {
    logical_turn_id: String,
    provider_funding_scope: String,
    provider: String,
    model: String,
    credential_scope: String,
    owner: Option<String>,
    endpoint: Option<String>,
    org_id: String,
    project_id: String,
    work_item_id: String,
    limit_microusd: u64,
    per_call_max_microusd: u64,
    retry_policy: RetryPolicy,
}

#[derive(Debug, Error)]
pub enum FundingPolicyError {
    #[error("SCARLETT_FUNDING_POLICY is not a valid path")]
    InvalidEnvironmentPath,
    #[error("funding policy file exceeds the 1 MiB limit")]
    TooLarge,
    #[error("funding policy file could not be read: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid funding policy JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("funding policy path must be absolute and normalized")]
    InvalidPath,
    #[error("funding policy file must not be a symbolic link")]
    SymbolicLink,
    #[error("funding policy must contain between 1 and 4096 entries")]
    EntryCount,
    #[error("funding policy entry has an empty, oversized, or invalid identity")]
    InvalidIdentity,
    #[error("funding policy entry has an invalid or unbounded amount")]
    InvalidAmount,
    #[error("funding policy retry fields are invalid")]
    InvalidRetryPolicy,
    #[error("funding policy contains a duplicate work-item/provider-scope pair")]
    Duplicate,
    #[error("funding policy entries conflict on a work-item allowance")]
    ConflictingWorkItemPolicy,
    #[error("no funding authorization exists for this work item and provider scope")]
    AuthorizationMissing,
    #[error("funding policy route matches more than one provider scope")]
    AmbiguousRoute,
    #[error("funding policy credential scope must be system, user, or environment")]
    InvalidCredentialScope,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPolicy {
    entries: Vec<RawEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawEntry {
    logical_turn_id: String,
    provider_funding_scope: String,
    provider: String,
    model: String,
    credential_scope: String,
    owner: Option<String>,
    endpoint: Option<String>,
    org_id: String,
    project_id: String,
    work_item_id: String,
    limit_microusd: u64,
    per_call_max_microusd: u64,
    retry_policy: RawRetryPolicy,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawRetryPolicy {
    generation_cap: u32,
    reservation_microusd: u64,
    retry_delay_ms: u64,
}

impl FundingPolicy {
    pub fn load_from_env() -> Result<Option<Self>, FundingPolicyError> {
        let Some(raw_path) = env::var_os(CONFIG_ENV) else {
            return Ok(None);
        };
        if raw_path.is_empty() {
            return Err(FundingPolicyError::InvalidEnvironmentPath);
        }
        Self::load(Path::new(&raw_path)).map(Some)
    }

    pub fn load(path: &Path) -> Result<Self, FundingPolicyError> {
        let has_parent_component = path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir));
        if !path.is_absolute() || has_parent_component {
            return Err(FundingPolicyError::InvalidPath);
        }
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(FundingPolicyError::SymbolicLink);
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(FundingPolicyError::InvalidPath);
        }
        let mut bytes = Vec::new();
        file.take(CONFIG_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() > CONFIG_LIMIT as usize {
            return Err(FundingPolicyError::TooLarge);
        }
        Self::from_json(&bytes)
    }

    pub fn authorize(
        &self,
        logical_turn_id: &str,
        provider_funding_scope: &str,
    ) -> Result<FundingAuthorization, FundingPolicyError> {
        let mut matches = self.entries.iter().filter(|entry| {
            entry.logical_turn_id == logical_turn_id
                && entry.provider_funding_scope == provider_funding_scope
        });
        let entry = matches
            .next()
            .ok_or(FundingPolicyError::AuthorizationMissing)?;
        if matches.next().is_some() {
            return Err(FundingPolicyError::AmbiguousRoute);
        }
        Ok(Self::authorization(entry))
    }

    pub fn authorize_retry(
        &self,
        logical_turn_id: &str,
        provider_funding_scope: &str,
    ) -> Result<FundingAuthorization, FundingPolicyError> {
        self.authorize(logical_turn_id, provider_funding_scope)
    }

    pub fn authorize_route_with_scope(
        &self,
        logical_turn_id: &str,
        provider: &str,
        model: &str,
        credential_scope: &str,
        owner: Option<&str>,
        endpoint: Option<&str>,
        provider_funding_scope: &str,
    ) -> Result<FundingAuthorization, FundingPolicyError> {
        let mut matches = self.entries.iter().filter(|entry| {
            entry.logical_turn_id == logical_turn_id
                && entry.provider == provider
                && entry.model == model
                && entry.credential_scope == credential_scope
                && entry.owner.as_deref() == owner
                && entry.endpoint.as_deref() == endpoint
                && entry.provider_funding_scope == provider_funding_scope
        });
        let entry = matches
            .next()
            .ok_or(FundingPolicyError::AuthorizationMissing)?;
        if matches.next().is_some() {
            return Err(FundingPolicyError::AmbiguousRoute);
        }
        Ok(Self::authorization(entry))
    }

    pub fn authorize_route(
        &self,
        logical_turn_id: &str,
        provider: &str,
        model: &str,
        credential_scope: &str,
        owner: Option<&str>,
        endpoint: Option<&str>,
    ) -> Result<FundingAuthorization, FundingPolicyError> {
        let mut matches = self.entries.iter().filter(|entry| {
            entry.logical_turn_id == logical_turn_id
                && entry.provider == provider
                && entry.model == model
                && entry.credential_scope == credential_scope
                && entry.owner.as_deref() == owner
                && entry.endpoint.as_deref() == endpoint
        });
        let entry = matches
            .next()
            .ok_or(FundingPolicyError::AuthorizationMissing)?;
        if matches.next().is_some() {
            return Err(FundingPolicyError::AmbiguousRoute);
        }
        Ok(Self::authorization(entry))
    }

    pub fn authorizations_for(
        &self,
        logical_turn_id: &str,
    ) -> Result<Vec<FundingAuthorization>, FundingPolicyError> {
        let matches = self
            .entries
            .iter()
            .filter(|entry| entry.logical_turn_id == logical_turn_id)
            .map(Self::authorization)
            .collect::<Vec<_>>();
        if matches.is_empty() {
            Err(FundingPolicyError::AuthorizationMissing)
        } else {
            Ok(matches)
        }
    }

    fn authorization(entry: &FundingEntry) -> FundingAuthorization {
        FundingAuthorization {
            logical_turn_id: entry.logical_turn_id.clone(),
            provider_funding_scope: entry.provider_funding_scope.clone(),
            provider: entry.provider.clone(),
            model: entry.model.clone(),
            credential_scope: entry.credential_scope.clone(),
            owner: entry.owner.clone(),
            endpoint: entry.endpoint.clone(),
            org_id: entry.org_id.clone(),
            project_id: entry.project_id.clone(),
            work_item_id: entry.work_item_id.clone(),
            limit_microusd: entry.limit_microusd,
            per_call_max_microusd: entry.per_call_max_microusd,
            retry_policy: entry.retry_policy.clone(),
        }
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, FundingPolicyError> {
        let raw: RawPolicy = serde_json::from_slice(bytes)?;
        if raw.entries.is_empty() || raw.entries.len() > MAX_ENTRIES {
            return Err(FundingPolicyError::EntryCount);
        }
        let mut entries = Vec::with_capacity(raw.entries.len());
        for raw_entry in raw.entries {
            for value in [
                &raw_entry.logical_turn_id,
                &raw_entry.provider_funding_scope,
                &raw_entry.provider,
                &raw_entry.model,
                &raw_entry.credential_scope,
                &raw_entry.org_id,
                &raw_entry.project_id,
                &raw_entry.work_item_id,
            ] {
                if value.trim().is_empty()
                    || value.len() > MAX_SCOPE_BYTES
                    || value.contains('\0')
                {
                    return Err(FundingPolicyError::InvalidIdentity);
                }
            }
            if !matches!(
                raw_entry.credential_scope.as_str(),
                "system" | "user" | "environment"
            ) {
                return Err(FundingPolicyError::InvalidCredentialScope);
            }
            for value in [raw_entry.owner.as_ref(), raw_entry.endpoint.as_ref()]
                .into_iter()
                .flatten()
            {
                if value.trim().is_empty()
                    || value.len() > MAX_SCOPE_BYTES
                    || value.contains('\0')
                {
                    return Err(FundingPolicyError::InvalidIdentity);
                }
            }
            if raw_entry.limit_microusd == 0
                || raw_entry.per_call_max_microusd == 0
                || raw_entry.per_call_max_microusd > raw_entry.limit_microusd
            {
                return Err(FundingPolicyError::InvalidAmount);
            }
            if raw_entry.retry_policy.generation_cap == 0
                || raw_entry.retry_policy.reservation_microusd < raw_entry.per_call_max_microusd
                || raw_entry.retry_policy.reservation_microusd > raw_entry.limit_microusd
                || raw_entry.retry_policy.retry_delay_ms > MAX_RETRY_DELAY_MS
            {
                return Err(FundingPolicyError::InvalidRetryPolicy);
            }
            if entries.iter().any(|entry: &FundingEntry| {
                entry.logical_turn_id == raw_entry.logical_turn_id
                    && entry.provider_funding_scope == raw_entry.provider_funding_scope
                    && entry.provider == raw_entry.provider
                    && entry.model == raw_entry.model
                    && entry.credential_scope == raw_entry.credential_scope
                    && entry.owner == raw_entry.owner
                    && entry.endpoint == raw_entry.endpoint
            }) {
                return Err(FundingPolicyError::Duplicate);
            }
            if entries.iter().any(|entry: &FundingEntry| {
                entry.logical_turn_id == raw_entry.logical_turn_id
                    && (entry.org_id != raw_entry.org_id
                        || entry.project_id != raw_entry.project_id
                        || entry.work_item_id != raw_entry.work_item_id
                        || entry.limit_microusd != raw_entry.limit_microusd
                        || entry.retry_policy.generation_cap
                            != raw_entry.retry_policy.generation_cap
                        || entry.retry_policy.reservation_microusd
                            != raw_entry.retry_policy.reservation_microusd
                        || entry.retry_policy.retry_delay_ms
                            != raw_entry.retry_policy.retry_delay_ms
                    )
            }) {
                return Err(FundingPolicyError::ConflictingWorkItemPolicy);
            }
            entries.push(FundingEntry {
                logical_turn_id: raw_entry.logical_turn_id,
                provider_funding_scope: raw_entry.provider_funding_scope,
                provider: raw_entry.provider,
                model: raw_entry.model,
                credential_scope: raw_entry.credential_scope,
                owner: raw_entry.owner,
                endpoint: raw_entry.endpoint,
                org_id: raw_entry.org_id,
                project_id: raw_entry.project_id,
                work_item_id: raw_entry.work_item_id,
                limit_microusd: raw_entry.limit_microusd,
                per_call_max_microusd: raw_entry.per_call_max_microusd,
                retry_policy: RetryPolicy {
                    generation_cap: raw_entry.retry_policy.generation_cap,
                    reservation_microusd: raw_entry.retry_policy.reservation_microusd,
                    retry_delay_ms: raw_entry.retry_policy.retry_delay_ms,
                },
            });
        }
        Ok(Self { entries })
    }
}

impl FundingAuthorization {
    pub fn logical_turn_id(&self) -> &str {
        &self.logical_turn_id
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn credential_scope(&self) -> &str {
        &self.credential_scope
    }

    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    pub fn endpoint(&self) -> Option<&str> {
        self.endpoint.as_deref()
    }

    pub fn provider_funding_scope(&self) -> &str {
        &self.provider_funding_scope
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    pub fn work_item_id(&self) -> &str {
        &self.work_item_id
    }

    pub const fn limit_microusd(&self) -> u64 {
        self.limit_microusd
    }

    pub const fn per_call_max_microusd(&self) -> u64 {
        self.per_call_max_microusd
    }

    pub const fn max_microusd(&self) -> u64 {
        self.per_call_max_microusd
    }

    pub const fn retry_policy(&self) -> &RetryPolicy {
        &self.retry_policy
    }
}

impl RetryPolicy {
    pub const fn generation_cap(&self) -> u32 {
        self.generation_cap
    }

    pub const fn reservation_microusd(&self) -> u64 {
        self.reservation_microusd
    }

    pub const fn retry_delay_ms(&self) -> u64 {
        self.retry_delay_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"{"entries":[{"logicalTurnId":"factory-kickoff:item-1","providerFundingScope":"billing-main","provider":"ai-deals","model":"auto","credentialScope":"system","owner":"factory-owner","endpoint":"https://provider.example/v1","orgId":"org-1","projectId":"project-1","workItemId":"item-1","limitMicrousd":5000000,"perCallMaxMicrousd":1000000,"retryPolicy":{"generationCap":3,"reservationMicrousd":2000000,"retryDelayMs":1500}}]}"#;

    #[test]
    fn exact_scope_authorizes_configured_amounts_and_identity() {
        let policy = FundingPolicy::from_json(VALID.as_bytes()).expect("valid explicit policy");
        let auth = policy
            .authorize("factory-kickoff:item-1", "billing-main")
            .expect("matching entry");
        assert_eq!(auth.logical_turn_id(), "factory-kickoff:item-1");
        assert_eq!(auth.provider_funding_scope(), "billing-main");
        assert_eq!(auth.provider(), "ai-deals");
        assert_eq!(auth.model(), "auto");
        assert_eq!(auth.credential_scope(), "system");
        assert_eq!(auth.owner(), Some("factory-owner"));
        assert_eq!(auth.endpoint(), Some("https://provider.example/v1"));
        assert_eq!(auth.org_id(), "org-1");
        assert_eq!(auth.project_id(), "project-1");
        assert_eq!(auth.work_item_id(), "item-1");
        assert_eq!(auth.limit_microusd(), 5_000_000);
        assert_eq!(auth.per_call_max_microusd(), 1_000_000);
        assert_eq!(auth.retry_policy().generation_cap(), 3);
        assert_eq!(auth.retry_policy().reservation_microusd(), 2_000_000);
        assert_eq!(auth.retry_policy().retry_delay_ms(), 1_500);
    }

    #[test]
    fn route_authorization_binds_credential_owner_and_endpoint() {
        let policy = FundingPolicy::from_json(VALID.as_bytes()).expect("valid explicit policy");
        let auth = policy
            .authorize_route(
                "factory-kickoff:item-1",
                "ai-deals",
                "auto",
                "system",
                Some("factory-owner"),
                Some("https://provider.example/v1"),
            )
            .expect("exact route match");
        assert_eq!(auth.provider_funding_scope(), "billing-main");
        assert!(matches!(
            policy.authorize_route(
                "factory-kickoff:item-1",
                "ai-deals",
                "auto",
                "user",
                Some("another-owner"),
                Some("https://provider.example/v1"),
            ),
            Err(FundingPolicyError::AuthorizationMissing)
        ));
    }

    #[test]
    fn missing_scope_and_unbounded_or_malformed_policy_are_denied() {
        let policy = FundingPolicy::from_json(VALID.as_bytes()).expect("valid explicit policy");
        assert!(matches!(
            policy.authorize("factory-kickoff:item-1", "other-billing"),
            Err(FundingPolicyError::AuthorizationMissing)
        ));
        assert!(matches!(
            FundingPolicy::from_json(br#"{"entries":[{"logicalTurnId":"x"}]}"#),
            Err(FundingPolicyError::Json(_))
        ));
        let unbounded = VALID.replace("\"limitMicrousd\":5000000", "\"limitMicrousd\":0");
        assert!(matches!(
            FundingPolicy::from_json(unbounded.as_bytes()),
            Err(FundingPolicyError::InvalidAmount)
        ));
    }

    #[test]
    fn retry_reservation_cannot_be_less_than_per_call_maximum() {
        let at_call_maximum =
            VALID.replace("\"reservationMicrousd\":2000000", "\"reservationMicrousd\":1000000");
        assert!(FundingPolicy::from_json(at_call_maximum.as_bytes()).is_ok());

        let insufficient_retry_grant =
            VALID.replace("\"reservationMicrousd\":2000000", "\"reservationMicrousd\":999999");
        assert!(matches!(
            FundingPolicy::from_json(insufficient_retry_grant.as_bytes()),
            Err(FundingPolicyError::InvalidRetryPolicy)
        ));
    }
}
