use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

use crate::providers::BillableTokens;

const CONFIG_ENV: &str = "SCARLETT_FUNDING_POLICY";
const CONFIG_LIMIT: u64 = 1_048_576;
const MAX_ENTRIES: usize = 4096;
const MAX_SCOPE_BYTES: usize = 256;
/// 10,000 USD per million tokens; a larger price is a unit mistake.
const MAX_MICROUSD_PER_MILLION: u64 = 10_000_000_000;
const MAX_REPORTED_MODELS: usize = 64;
const TOKENS_PER_PRICE: u128 = 1_000_000;
const MAX_RETRY_DELAY_MS: u64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FundingPolicy {
    entries: Vec<FundingEntry>,
}

#[derive(Clone, Copy, Debug)]
pub struct FundedRun<'a> {
    pub logical_turn_id: &'a str,
    pub org_id: &'a str,
    pub project_id: &'a str,
    pub work_item_id: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub struct ProviderRoute<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub credential_scope: &'a str,
    pub owner: Option<&'a str>,
    pub endpoint: Option<&'a str>,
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
    project_limit_microusd: Option<u64>,
    covers_project: bool,
    per_call_max_microusd: u64,
    retry_policy: RetryPolicy,
    pricing: Option<ModelPricing>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    generation_cap: u32,
    reservation_microusd: u64,
    retry_delay_ms: u64,
}

const ANY_MODEL: &str = "*";

/// Operator-configured prices in micro-USD per million tokens.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelPricing {
    input_microusd_per_million: u64,
    output_microusd_per_million: u64,
    cached_input_read_microusd_per_million: u64,
    cache_write_microusd_per_million: u64,
    /// Model names, besides the entry's own, that the provider may report for
    /// a call these prices cover, such as the dated snapshot behind an alias.
    /// [`ANY_MODEL`] covers every name, for a router that picks the model.
    #[serde(default)]
    reported_models: Vec<String>,
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum ChargeError {
    #[error("the provider's {0} token count was not reported but has a price")]
    MissingCounter(&'static str),
    #[error(
        "the provider's total token count is not its input plus output, so some tokens are uncounted"
    )]
    InconsistentTotal,
    #[error("the computed charge exceeds the supported range")]
    Overflow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Coverage {
    Run {
        logical_turn_id: String,
        work_item_id: String,
    },
    Project {
        limit_microusd: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FundingEntry {
    coverage: Coverage,
    provider_funding_scope: String,
    provider: String,
    model: String,
    credential_scope: String,
    owner: Option<String>,
    endpoint: Option<String>,
    org_id: String,
    project_id: String,
    limit_microusd: u64,
    per_call_max_microusd: u64,
    retry_policy: RetryPolicy,
    pricing: Option<ModelPricing>,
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
    #[error(
        "funding policy entry must set logicalTurnId and workItemId for one run, \
         or projectLimitMicrousd instead of both for a whole project"
    )]
    InvalidCoverage,
    #[error("funding policy entry has an invalid or unbounded amount")]
    InvalidAmount,
    #[error("funding policy pricing has an out-of-range price or invalid reported model")]
    InvalidPricing,
    #[error("funding policy retry fields are invalid")]
    InvalidRetryPolicy,
    #[error("funding policy contains a duplicate work-item/provider-scope pair")]
    Duplicate,
    #[error("funding policy entries conflict on a work-item or project allowance")]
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
    logical_turn_id: Option<String>,
    provider_funding_scope: String,
    provider: String,
    model: String,
    credential_scope: String,
    owner: Option<String>,
    endpoint: Option<String>,
    org_id: String,
    project_id: String,
    work_item_id: Option<String>,
    limit_microusd: u64,
    project_limit_microusd: Option<u64>,
    per_call_max_microusd: u64,
    retry_policy: RawRetryPolicy,
    pricing: Option<ModelPricing>,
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
        run: FundedRun<'_>,
        provider_funding_scope: &str,
    ) -> Result<FundingAuthorization, FundingPolicyError> {
        self.authorize_entry(run, |entry| {
            entry.provider_funding_scope == provider_funding_scope
        })
    }

    pub fn authorize_route(
        &self,
        run: FundedRun<'_>,
        route: ProviderRoute<'_>,
        provider_funding_scope: Option<&str>,
    ) -> Result<FundingAuthorization, FundingPolicyError> {
        self.authorize_entry(run, |entry| {
            entry.provider == route.provider
                && entry.model == route.model
                && entry.credential_scope == route.credential_scope
                && entry.owner.as_deref() == route.owner
                && entry.endpoint.as_deref() == route.endpoint
                && provider_funding_scope.is_none_or(|scope| entry.provider_funding_scope == scope)
        })
    }

    fn authorize_entry(
        &self,
        run: FundedRun<'_>,
        accepts: impl Fn(&FundingEntry) -> bool,
    ) -> Result<FundingAuthorization, FundingPolicyError> {
        let names_run = |entry: &FundingEntry| {
            matches!(&entry.coverage, Coverage::Run { logical_turn_id, .. }
                if logical_turn_id == run.logical_turn_id)
        };
        let has_own_entry = self.entries.iter().any(names_run);
        let in_project =
            |entry: &FundingEntry| entry.org_id == run.org_id && entry.project_id == run.project_id;
        let mut matches = self.entries.iter().filter(|entry| {
            in_project(entry)
                && match &entry.coverage {
                    Coverage::Run { work_item_id, .. } => {
                        names_run(entry) && work_item_id == run.work_item_id
                    }
                    Coverage::Project { .. } => !has_own_entry,
                }
                && accepts(entry)
        });
        let entry = matches
            .next()
            .ok_or(FundingPolicyError::AuthorizationMissing)?;
        if matches.next().is_some() {
            return Err(FundingPolicyError::AmbiguousRoute);
        }
        let project_limit_microusd = self
            .entries
            .iter()
            .filter(|entry| in_project(entry))
            .find_map(|entry| match entry.coverage {
                Coverage::Project { limit_microusd } => Some(limit_microusd),
                Coverage::Run { .. } => None,
            });
        Ok(FundingAuthorization {
            logical_turn_id: run.logical_turn_id.to_owned(),
            provider_funding_scope: entry.provider_funding_scope.clone(),
            provider: entry.provider.clone(),
            model: entry.model.clone(),
            credential_scope: entry.credential_scope.clone(),
            owner: entry.owner.clone(),
            endpoint: entry.endpoint.clone(),
            org_id: entry.org_id.clone(),
            project_id: entry.project_id.clone(),
            work_item_id: run.work_item_id.to_owned(),
            limit_microusd: entry.limit_microusd,
            project_limit_microusd,
            covers_project: matches!(entry.coverage, Coverage::Project { .. }),
            per_call_max_microusd: entry.per_call_max_microusd,
            retry_policy: entry.retry_policy.clone(),
            pricing: entry.pricing.clone(),
        })
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, FundingPolicyError> {
        let raw: RawPolicy = serde_json::from_slice(bytes)?;
        if raw.entries.is_empty() || raw.entries.len() > MAX_ENTRIES {
            return Err(FundingPolicyError::EntryCount);
        }
        let mut entries = Vec::with_capacity(raw.entries.len());
        for raw_entry in raw.entries {
            for value in [
                &raw_entry.provider_funding_scope,
                &raw_entry.provider,
                &raw_entry.model,
                &raw_entry.credential_scope,
                &raw_entry.org_id,
                &raw_entry.project_id,
            ]
            .into_iter()
            .chain(&raw_entry.logical_turn_id)
            .chain(&raw_entry.work_item_id)
            {
                if value.trim().is_empty() || value.len() > MAX_SCOPE_BYTES || value.contains('\0')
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
                if value.trim().is_empty() || value.len() > MAX_SCOPE_BYTES || value.contains('\0')
                {
                    return Err(FundingPolicyError::InvalidIdentity);
                }
            }
            let coverage = match (
                raw_entry.logical_turn_id,
                raw_entry.work_item_id,
                raw_entry.project_limit_microusd,
            ) {
                (Some(logical_turn_id), Some(work_item_id), None) => Coverage::Run {
                    logical_turn_id,
                    work_item_id,
                },
                (None, None, Some(limit_microusd)) => Coverage::Project { limit_microusd },
                _ => return Err(FundingPolicyError::InvalidCoverage),
            };
            if raw_entry.limit_microusd == 0
                || raw_entry.per_call_max_microusd == 0
                || raw_entry.per_call_max_microusd > raw_entry.limit_microusd
                || matches!(coverage, Coverage::Project { limit_microusd }
                    if limit_microusd < raw_entry.limit_microusd)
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
            if raw_entry
                .pricing
                .as_ref()
                .is_some_and(|pricing| !pricing.is_valid())
            {
                return Err(FundingPolicyError::InvalidPricing);
            }
            let covers_same = |entry: &FundingEntry| match (&entry.coverage, &coverage) {
                (
                    Coverage::Run {
                        logical_turn_id, ..
                    },
                    Coverage::Run {
                        logical_turn_id: added,
                        ..
                    },
                ) => logical_turn_id == added,
                (Coverage::Project { .. }, Coverage::Project { .. }) => {
                    entry.org_id == raw_entry.org_id && entry.project_id == raw_entry.project_id
                }
                _ => false,
            };
            if entries.iter().any(|entry: &FundingEntry| {
                covers_same(entry)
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
                covers_same(entry)
                    && (entry.org_id != raw_entry.org_id
                        || entry.project_id != raw_entry.project_id
                        || entry.coverage != coverage
                        || entry.limit_microusd != raw_entry.limit_microusd
                        || entry.retry_policy.generation_cap
                            != raw_entry.retry_policy.generation_cap
                        || entry.retry_policy.reservation_microusd
                            != raw_entry.retry_policy.reservation_microusd
                        || entry.retry_policy.retry_delay_ms
                            != raw_entry.retry_policy.retry_delay_ms)
            }) {
                return Err(FundingPolicyError::ConflictingWorkItemPolicy);
            }
            entries.push(FundingEntry {
                coverage,
                provider_funding_scope: raw_entry.provider_funding_scope,
                provider: raw_entry.provider,
                model: raw_entry.model,
                credential_scope: raw_entry.credential_scope,
                owner: raw_entry.owner,
                endpoint: raw_entry.endpoint,
                org_id: raw_entry.org_id,
                project_id: raw_entry.project_id,
                limit_microusd: raw_entry.limit_microusd,
                per_call_max_microusd: raw_entry.per_call_max_microusd,
                retry_policy: RetryPolicy {
                    generation_cap: raw_entry.retry_policy.generation_cap,
                    reservation_microusd: raw_entry.retry_policy.reservation_microusd,
                    retry_delay_ms: raw_entry.retry_policy.retry_delay_ms,
                },
                pricing: raw_entry.pricing,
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

    pub const fn project_limit_microusd(&self) -> Option<u64> {
        self.project_limit_microusd
    }

    pub const fn covers_project(&self) -> bool {
        self.covers_project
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

    pub const fn pricing(&self) -> Option<&ModelPricing> {
        self.pricing.as_ref()
    }
}

impl ModelPricing {
    fn is_valid(&self) -> bool {
        [
            self.input_microusd_per_million,
            self.output_microusd_per_million,
            self.cached_input_read_microusd_per_million,
            self.cache_write_microusd_per_million,
        ]
        .iter()
        .all(|price| *price <= MAX_MICROUSD_PER_MILLION)
            && self.reported_models.len() <= MAX_REPORTED_MODELS
            && self.reported_models.iter().all(|model| {
                !model.trim().is_empty() && model.len() <= MAX_SCOPE_BYTES && !model.contains('\0')
            })
    }

    pub fn covers_reported_model(&self, model: &str) -> bool {
        self.reported_models
            .iter()
            .any(|covered| covered == model || covered == ANY_MODEL)
    }

    pub fn upper_bound_reason(&self, tokens: &BillableTokens) -> Option<&'static str> {
        (tokens.cached_share_unknown
            && self.input_microusd_per_million != self.cached_input_read_microusd_per_million)
            .then_some(
                "the provider did not report its cached input token count, \
                 so all input is charged at the higher input price",
            )
    }

    pub fn charge_microusd(&self, tokens: &BillableTokens) -> Result<i64, ChargeError> {
        let input_price = if tokens.cached_share_unknown {
            self.input_microusd_per_million
                .max(self.cached_input_read_microusd_per_million)
        } else {
            self.input_microusd_per_million
        };
        let mut total = 0_u128;
        for (name, count, price) in [
            ("uncached input", tokens.uncached_input, input_price),
            ("output", tokens.output, self.output_microusd_per_million),
            (
                "cached input",
                tokens.cached_input_read,
                self.cached_input_read_microusd_per_million,
            ),
            (
                "cache write",
                tokens.cache_write,
                self.cache_write_microusd_per_million,
            ),
        ] {
            if price == 0 {
                continue;
            }
            if tokens.inconsistent_total {
                return Err(ChargeError::InconsistentTotal);
            }
            if name == "cached input" && tokens.cached_share_unknown {
                continue;
            }
            let count = count.ok_or(ChargeError::MissingCounter(name))?;
            total = u128::from(count)
                .checked_mul(u128::from(price))
                .and_then(|charge| total.checked_add(charge))
                .ok_or(ChargeError::Overflow)?;
        }
        i64::try_from(total.div_ceil(TOKENS_PER_PRICE)).map_err(|_| ChargeError::Overflow)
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

    const PRICING: &str = r#""pricing":{"inputMicrousdPerMillion":3000000,"outputMicrousdPerMillion":15000000,"cachedInputReadMicrousdPerMillion":300000,"cacheWriteMicrousdPerMillion":3750000}"#;

    fn priced(pricing: &str) -> Result<FundingPolicy, FundingPolicyError> {
        let policy = VALID.replace("\"retryPolicy\"", &format!("{pricing},\"retryPolicy\""));
        FundingPolicy::from_json(policy.as_bytes())
    }

    fn pricing(input: u64, output: u64, cached_read: u64, cache_write: u64) -> ModelPricing {
        ModelPricing {
            input_microusd_per_million: input,
            output_microusd_per_million: output,
            cached_input_read_microusd_per_million: cached_read,
            cache_write_microusd_per_million: cache_write,
            reported_models: Vec::new(),
        }
    }

    fn tokens(input: u64, output: u64, cached_read: u64, cache_write: u64) -> BillableTokens {
        BillableTokens {
            uncached_input: Some(input),
            output: Some(output),
            cached_input_read: Some(cached_read),
            cache_write: Some(cache_write),
            ..BillableTokens::default()
        }
    }

    #[test]
    fn an_unreported_cached_share_is_charged_at_the_higher_input_price() {
        let unsplit = BillableTokens {
            cached_input_read: None,
            cached_share_unknown: true,
            ..tokens(10, 5, 0, 0)
        };
        for (prices, charge, is_bound) in [
            (pricing(1_000_000, 0, 0, 0), 10, true),
            (pricing(1_000_000, 1_000_000, 100_000, 0), 15, true),
            (pricing(100_000, 0, 1_000_000, 0), 10, true),
            (pricing(1_000_000, 1_000_000, 1_000_000, 0), 15, false),
            (pricing(0, 0, 0, 0), 0, false),
        ] {
            assert_eq!(prices.charge_microusd(&unsplit), Ok(charge), "{prices:?}");
            assert_eq!(
                prices.upper_bound_reason(&unsplit).is_some(),
                is_bound,
                "{prices:?}"
            );
            assert_eq!(prices.upper_bound_reason(&tokens(10, 5, 0, 0)), None);
        }
        let no_input = BillableTokens {
            uncached_input: None,
            ..unsplit
        };
        assert_eq!(
            pricing(0, 0, 1, 0).charge_microusd(&no_input),
            Err(ChargeError::MissingCounter("uncached input"))
        );
    }

    fn run<'a>(turn: &'a str, project: &'a str, item: &'a str) -> FundedRun<'a> {
        FundedRun {
            logical_turn_id: turn,
            org_id: "org-1",
            project_id: project,
            work_item_id: item,
        }
    }

    const OWN_RUN: FundedRun<'static> = FundedRun {
        logical_turn_id: "factory-kickoff:item-1",
        org_id: "org-1",
        project_id: "project-1",
        work_item_id: "item-1",
    };

    fn project_entry() -> serde_json::Value {
        let mut policy: serde_json::Value = serde_json::from_str(VALID).expect("fixture JSON");
        let mut entry = policy["entries"][0].take();
        let fields = entry.as_object_mut().expect("entry object");
        fields.remove("logicalTurnId");
        fields.remove("workItemId");
        fields.insert("projectLimitMicrousd".to_owned(), 20_000_000.into());
        entry
    }

    fn policy_of(entries: &[serde_json::Value]) -> Result<FundingPolicy, FundingPolicyError> {
        let bytes = serde_json::to_vec(&serde_json::json!({"entries": entries}))?;
        FundingPolicy::from_json(&bytes)
    }

    #[test]
    fn a_project_entry_funds_any_run_of_its_project_and_no_other() {
        let policy = policy_of(&[project_entry()]).expect("project entry");
        for item in ["item-7", "item-8"] {
            let auth = policy
                .authorize(
                    run("factory-kickoff:new", "project-1", item),
                    "billing-main",
                )
                .expect("a run of the project");
            assert_eq!(auth.logical_turn_id(), "factory-kickoff:new");
            assert_eq!(auth.work_item_id(), item);
            assert_eq!(auth.limit_microusd(), 5_000_000);
            assert_eq!(auth.project_limit_microusd(), Some(20_000_000));
            assert!(auth.covers_project());
        }
        let other_org = FundedRun {
            org_id: "org-2",
            ..OWN_RUN
        };
        for (denied, scope) in [
            (run("t", "project-2", "item-1"), "billing-main"),
            (other_org, "billing-main"),
            (OWN_RUN, "other-billing"),
        ] {
            assert!(matches!(
                policy.authorize(denied, scope),
                Err(FundingPolicyError::AuthorizationMissing)
            ));
        }
    }

    #[test]
    fn a_runs_own_entry_wins_and_stays_under_the_project_limit() {
        let mut own: serde_json::Value = serde_json::from_str(VALID).expect("fixture JSON");
        let mut own = own["entries"][0].take();
        own["limitMicrousd"] = 3_000_000.into();
        own["providerFundingScope"] = "billing-own".into();
        let policy = policy_of(&[project_entry(), own]).expect("both kinds");
        let auth = policy.authorize(OWN_RUN, "billing-own").expect("own entry");
        assert_eq!(auth.limit_microusd(), 3_000_000);
        assert_eq!(auth.project_limit_microusd(), Some(20_000_000));
        assert!(!auth.covers_project());
        for (denied, scope) in [
            (OWN_RUN, "billing-main"),
            (
                run("factory-kickoff:item-1", "project-1", "item-2"),
                "billing-own",
            ),
            (run("t", "project-1", "item-1"), "billing-own"),
        ] {
            assert!(matches!(
                policy.authorize(denied, scope),
                Err(FundingPolicyError::AuthorizationMissing)
            ));
        }
    }

    #[test]
    fn a_project_entry_needs_a_limit_and_one_allowance_per_project() {
        let with = |field: &str, value: serde_json::Value| {
            let mut entry = project_entry();
            entry[field] = value;
            entry
        };
        let mut no_limit = project_entry();
        no_limit
            .as_object_mut()
            .expect("entry object")
            .remove("projectLimitMicrousd");
        for half in [
            no_limit,
            with("workItemId", "item-1".into()),
            with("logicalTurnId", "t".into()),
        ] {
            assert!(matches!(
                policy_of(&[half]),
                Err(FundingPolicyError::InvalidCoverage)
            ));
        }
        assert!(matches!(
            policy_of(&[with("projectLimitMicrousd", 4_999_999.into())]),
            Err(FundingPolicyError::InvalidAmount)
        ));
        assert!(matches!(
            policy_of(&[project_entry(), project_entry()]),
            Err(FundingPolicyError::Duplicate)
        ));
        let mut second_limit = with("projectLimitMicrousd", 30_000_000.into());
        second_limit["model"] = "other".into();
        assert!(matches!(
            policy_of(&[project_entry(), second_limit]),
            Err(FundingPolicyError::ConflictingWorkItemPolicy)
        ));
        for allowed in [
            with("model", "other".into()),
            with("projectId", "project-2".into()),
        ] {
            assert!(policy_of(&[project_entry(), allowed]).is_ok());
        }
    }

    #[test]
    fn an_inconsistent_total_is_unknown_unless_everything_is_free() {
        let odd = BillableTokens {
            inconsistent_total: true,
            ..tokens(10, 5, 0, 0)
        };
        for prices in [pricing(1, 0, 0, 0), pricing(0, 1, 0, 0)] {
            assert_eq!(
                prices.charge_microusd(&odd),
                Err(ChargeError::InconsistentTotal)
            );
        }
        assert_eq!(pricing(0, 0, 0, 0).charge_microusd(&odd), Ok(0));
    }

    #[test]
    fn pricing_is_optional_strict_and_bounded() {
        let unpriced = FundingPolicy::from_json(VALID.as_bytes()).expect("policy without pricing");
        let auth = unpriced.authorize(OWN_RUN, "billing-main").expect("entry");
        assert_eq!(auth.pricing(), None);

        let policy = priced(PRICING).expect("priced policy");
        let auth = policy.authorize(OWN_RUN, "billing-main").expect("entry");
        assert_eq!(
            auth.pricing(),
            Some(&pricing(3_000_000, 15_000_000, 300_000, 3_750_000))
        );

        assert!(
            priced(&PRICING.replace("3000000,", "0,")).is_ok(),
            "explicit zero is a price"
        );
        for malformed in [
            PRICING.replace("3000000,", "3.5,"),
            PRICING.replace("3000000,", "-1,"),
            PRICING.replace("\"inputMicrousdPerMillion\":3000000,", ""),
            PRICING.replace("}", ",\"reasoningMicrousdPerMillion\":1}"),
        ] {
            assert!(
                matches!(priced(&malformed), Err(FundingPolicyError::Json(_))),
                "{malformed}"
            );
        }
        assert!(priced(&PRICING.replace("3000000,", "10000000000,")).is_ok());
        for invalid in [
            PRICING.replace("3000000,", "10000000001,"),
            PRICING.replace("}", ",\"reportedModels\":[\"\"]}"),
        ] {
            assert!(
                matches!(priced(&invalid), Err(FundingPolicyError::InvalidPricing)),
                "{invalid}"
            );
        }
    }

    #[test]
    fn charge_sums_every_class_and_rounds_the_total_up_once() {
        let prices = pricing(3_000_000, 15_000_000, 300_000, 3_750_000);
        // 1000*3 + 200*15 + 5000*0.3 + 400*3.75 = 9000 micro-USD exactly.
        assert_eq!(
            prices.charge_microusd(&tokens(1000, 200, 5000, 400)),
            Ok(9000)
        );
        // 0.3 + 0.3 = 0.6, one micro-USD rather than two.
        assert_eq!(
            pricing(300_000, 300_000, 0, 0).charge_microusd(&tokens(1, 1, 0, 0)),
            Ok(1)
        );
        assert_eq!(
            pricing(1, 0, 0, 0).charge_microusd(&tokens(1_000_000, 0, 0, 0)),
            Ok(1)
        );
        assert_eq!(
            pricing(1, 0, 0, 0).charge_microusd(&tokens(1_000_001, 0, 0, 0)),
            Ok(2)
        );
        assert_eq!(prices.charge_microusd(&tokens(0, 0, 0, 0)), Ok(0));
    }

    #[test]
    fn charge_fails_on_overflow_instead_of_wrapping() {
        let highest = pricing(MAX_MICROUSD_PER_MILLION, 0, 0, 0);
        assert_eq!(
            highest.charge_microusd(&tokens(u64::MAX, 0, 0, 0)),
            Err(ChargeError::Overflow)
        );
        assert_eq!(
            pricing(1_000_000, 0, 0, 0).charge_microusd(&tokens(i64::MAX as u64, 0, 0, 0)),
            Ok(i64::MAX)
        );
        assert_eq!(
            pricing(1_000_000, 1, 0, 0).charge_microusd(&tokens(i64::MAX as u64, 1, 0, 0)),
            Err(ChargeError::Overflow)
        );
    }

    #[test]
    fn a_missing_counter_is_unknown_only_when_it_has_a_price() {
        let prices = pricing(1, 1, 1, 1);
        let complete = tokens(1, 1, 1, 1);
        for (missing, name) in [
            (
                BillableTokens {
                    uncached_input: None,
                    ..complete
                },
                "uncached input",
            ),
            (
                BillableTokens {
                    output: None,
                    ..complete
                },
                "output",
            ),
            (
                BillableTokens {
                    cached_input_read: None,
                    ..complete
                },
                "cached input",
            ),
            (
                BillableTokens {
                    cache_write: None,
                    ..complete
                },
                "cache write",
            ),
        ] {
            assert_eq!(
                prices.charge_microusd(&missing),
                Err(ChargeError::MissingCounter(name))
            );
        }
        let free = pricing(0, 0, 0, 0);
        assert_eq!(free.charge_microusd(&BillableTokens::default()), Ok(0));
    }

    #[test]
    fn exact_scope_authorizes_configured_amounts_and_identity() {
        let policy = FundingPolicy::from_json(VALID.as_bytes()).expect("valid explicit policy");
        let auth = policy
            .authorize(OWN_RUN, "billing-main")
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
        let route = ProviderRoute {
            provider: "ai-deals",
            model: "auto",
            credential_scope: "system",
            owner: Some("factory-owner"),
            endpoint: Some("https://provider.example/v1"),
        };
        for scope in [None, Some("billing-main")] {
            let auth = policy
                .authorize_route(OWN_RUN, route, scope)
                .expect("exact route match");
            assert_eq!(auth.provider_funding_scope(), "billing-main");
        }
        let other_owner = ProviderRoute {
            credential_scope: "user",
            owner: Some("another-owner"),
            ..route
        };
        for (route, scope) in [(other_owner, None), (route, Some("other-billing"))] {
            assert!(matches!(
                policy.authorize_route(OWN_RUN, route, scope),
                Err(FundingPolicyError::AuthorizationMissing)
            ));
        }
    }

    #[test]
    fn missing_scope_and_unbounded_or_malformed_policy_are_denied() {
        let policy = FundingPolicy::from_json(VALID.as_bytes()).expect("valid explicit policy");
        assert!(matches!(
            policy.authorize(OWN_RUN, "other-billing"),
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
        let at_call_maximum = VALID.replace(
            "\"reservationMicrousd\":2000000",
            "\"reservationMicrousd\":1000000",
        );
        assert!(FundingPolicy::from_json(at_call_maximum.as_bytes()).is_ok());

        let insufficient_retry_grant = VALID.replace(
            "\"reservationMicrousd\":2000000",
            "\"reservationMicrousd\":999999",
        );
        assert!(matches!(
            FundingPolicy::from_json(insufficient_retry_grant.as_bytes()),
            Err(FundingPolicyError::InvalidRetryPolicy)
        ));
    }
}
