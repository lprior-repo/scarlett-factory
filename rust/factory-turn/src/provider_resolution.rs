//! Resolves the provider credential a turn runs on. Port of the `TenantCredentialStore`
//! lookup in `routes/tenant-credentials.js` (`getApiKey` with `storedScopeFor`) and of the
//! `deploymentModelProviders` opt-in.
//!
//! Authority comes from the caller: `org_id` and `user_id` are the authenticated principal
//! and the run's credential scope, never request body metadata. A run reads exactly one
//! stored scope: a Factory run reads the organization row (`user_id` NULL), every other run
//! reads the principal's own row. There is no fallback to the other scope, to another user's
//! row, or to the server environment, except for a provider the operator opted into.

use crate::FactoryError;
use crate::ports::CredentialScope;
use crate::default_model::ProviderDefaults;
use crate::provider_ids::get_auth_provider_id;

/// A decrypted provider API key. `Debug` is redacted, so a derived `Debug` on a holder never
/// prints it; the key leaves this type only through [`SecretKey::expose`].
#[derive(Clone, PartialEq, Eq)]
pub struct SecretKey(String);

impl SecretKey {
    /// The key itself, for the one wire request that authenticates with it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretKey(<redacted>)")
    }
}

impl From<String> for SecretKey {
    fn from(key: String) -> Self {
        Self(key)
    }
}

impl From<&str> for SecretKey {
    fn from(key: &str) -> Self {
        Self(key.to_owned())
    }
}

/// One decrypted `model_provider_credentials` row, as the resolver needs it.
#[derive(Clone, PartialEq, Eq)]
pub enum StoredCredential {
    ApiKey { key: SecretKey },
    /// An OAuth credential. Refresh and token exchange are not ported, so this never
    /// resolves to a key; it is reported as `ResolveError::OAuthUnavailable`.
    OAuth,
}

impl std::fmt::Debug for StoredCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey { .. } => formatter.write_str("StoredCredential::ApiKey([redacted])"),
            Self::OAuth => formatter.write_str("StoredCredential::OAuth"),
        }
    }
}

/// Exact-row access to the tenant's stored provider credentials. An adapter over the
/// encrypted domain decrypts the row before returning it. `owner_user_id` of `None`
/// reads the organization row.
pub trait CredentialRows {
    fn get(
        &self,
        org_id: &str,
        owner_user_id: Option<&str>,
        provider: &str,
    ) -> Result<Option<StoredCredential>, FactoryError>;
}

/// The credential a provider call authenticates with.
#[derive(Clone, PartialEq, Eq)]
pub enum ResolvedCredential {
    ApiKey(SecretKey),
    /// The server process's own credentials, for a provider the operator opted into.
    Deployment,
}

impl std::fmt::Debug for ResolvedCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey(_) => formatter.write_str("ResolvedCredential::ApiKey([redacted])"),
            Self::Deployment => formatter.write_str("ResolvedCredential::Deployment"),
        }
    }
}

/// The provider a turn runs on and the credential it authenticates with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedProvider {
    /// The auth provider id, e.g. `anthropic` or `mastra-gateway`.
    pub provider: String,
    pub credential: ResolvedCredential,
    /// The user whose personal row answered; `None` for an organization row or deployment.
    pub owner_user_id: Option<String>,
}

/// Why a model has no usable credential. Every variant is a hard failure: the caller
/// surfaces it, and never retries against another scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// No row at the run's scope and the provider is not a deployment provider.
    MissingCredential { provider: String },
    /// The row is OAuth, which this port cannot exchange or refresh yet.
    OAuthUnavailable { provider: String },
    /// The credential is the deployment's or another principal's, not the principal's own.
    NotPersonal { provider: String },
    Store(String),
}

impl From<ResolveError> for FactoryError {
    fn from(error: ResolveError) -> Self {
        FactoryError::new(error.to_string())
    }
}

/// `storedScopeFor`: a Factory run reads the organization's row, every other scope the
/// principal's own. `Hybrid` must already be resolved by `effective_model_scope`; if it
/// reaches here it reads the personal row, as `storedScopeFor` does.
pub fn stored_owner_user_id<'a>(
    scope: CredentialScope,
    principal_user_id: &'a str,
) -> Option<&'a str> {
    match scope {
        CredentialScope::Factory => None,
        CredentialScope::User | CredentialScope::Hybrid => Some(principal_user_id),
    }
}

/// Resolve the credential for `model_id` (`provider/model`) under `scope`.
///
/// `deployment_providers` are the raw model-id provider prefixes the operator opted into,
/// checked the way `resolveTenantProviderDefaultModel` checks `allowsDeploymentCredentials`.
/// A stored row, when present, always wins over the deployment opt-in.
pub fn resolve_provider(
    rows: &dyn CredentialRows,
    deployment_providers: &[&str],
    org_id: &str,
    principal_user_id: &str,
    scope: CredentialScope,
    model_id: &str,
) -> Result<ResolvedProvider, ResolveError> {
    let raw_provider = model_id.split('/').next().unwrap_or_default();
    let provider = get_auth_provider_id(raw_provider).to_owned();
    let owner = stored_owner_user_id(scope, principal_user_id);

    let row = rows
        .get(org_id, owner, &provider)
        .map_err(|error| ResolveError::Store(error.0))?;
    match row {
        Some(StoredCredential::ApiKey { key }) => Ok(ResolvedProvider {
            provider,
            credential: ResolvedCredential::ApiKey(key),
            owner_user_id: owner.map(str::to_owned),
        }),
        Some(StoredCredential::OAuth) => Err(ResolveError::OAuthUnavailable { provider }),
        None if deployment_providers.contains(&raw_provider) => Ok(ResolvedProvider {
            provider,
            credential: ResolvedCredential::Deployment,
            owner_user_id: None,
        }),
        None => Err(ResolveError::MissingCredential { provider }),
    }
}

impl ResolvedProvider {
    /// The key a session title is generated with: the principal's own saved row. A deployment
    /// credential, or a row the organization or another principal owns, is refused.
    pub fn personal_api_key(&self, principal_user_id: &str) -> Result<&SecretKey, ResolveError> {
        match &self.credential {
            ResolvedCredential::ApiKey(key)
                if self.owner_user_id.as_deref() == Some(principal_user_id) =>
            {
                Ok(key)
            }
            ResolvedCredential::ApiKey(_) | ResolvedCredential::Deployment => {
                Err(ResolveError::NotPersonal { provider: self.provider.clone() })
            }
        }
    }
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingCredential { provider } => {
                write!(formatter, "no credential is saved for provider `{provider}`")
            }
            Self::OAuthUnavailable { provider } => write!(
                formatter,
                "the saved login for provider `{provider}` must be renewed"
            ),
            Self::NotPersonal { provider } => write!(
                formatter,
                "the credential for provider `{provider}` is not the principal's own"
            ),
            Self::Store(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ResolveError {}

/// `PROVIDER_DEFAULT_MODELS` from `@mastra/code-sdk/auth/storage`, in source order: the
/// first provider with a saved row supplies the default.
const PROVIDER_DEFAULT_MODELS: [(&str, &str); 5] = [
    ("anthropic", "anthropic/claude-fable-5"),
    ("openai-codex", "openai/gpt-5.6-sol"),
    ("github-copilot", "github-copilot/gpt-4.1"),
    ("kimi-for-coding", "kimi-code-plan-cn/kimi-for-coding"),
    ("xai", "xai/grok-4.5"),
];

/// `MASTRA_GATEWAY_PREFIX` and the gateway default from `resolveTenantProviderDefaultModel`.
const GATEWAY_PROVIDER: &str = "mastra-gateway";
const GATEWAY_DEFAULT_MODEL: &str = "mastra/anthropic/claude-opus-5.5";

/// `resolveTenantProviderDefaultModel` over the same scoped rows as `resolve_provider`.
/// Returns `None` to keep the current model. Presence of a row is enough here, as in the
/// original's `store.get(...) !== undefined`; an expired OAuth row still counts, and only
/// `resolve_provider` reports that it cannot authenticate.
pub struct TenantProviderDefaults<'a> {
    pub rows: &'a dyn CredentialRows,
    pub deployment_providers: &'a [&'a str],
}

impl ProviderDefaults for TenantProviderDefaults<'_> {
    fn resolve(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
        current_model: Option<&str>,
    ) -> Result<Option<String>, FactoryError> {
        let owner = stored_owner_user_id(scope, user_id);
        let has_row = |provider: &str| -> Result<bool, FactoryError> {
            Ok(self.rows.get(org_id, owner, provider)?.is_some())
        };
        if let Some(model) = current_model.filter(|model| !model.is_empty()) {
            let prefix = model.split('/').next().unwrap_or_default();
            let usable = has_row(get_auth_provider_id(prefix))?
                || self.deployment_providers.contains(&prefix);
            if usable {
                return Ok(None);
            }
        }
        for (provider, default_model) in PROVIDER_DEFAULT_MODELS {
            if has_row(provider)? {
                return Ok(Some(default_model.to_owned()));
            }
        }
        if has_row(GATEWAY_PROVIDER)? {
            return Ok(Some(GATEWAY_DEFAULT_MODEL.to_owned()));
        }
        Ok(None)
    }
}
