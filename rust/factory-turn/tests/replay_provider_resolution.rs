//! Credential isolation for `resolve_provider`: a run reads exactly its own scope's row.
//! Mirrors `TenantCredentialStore.getApiKey` with `storedScopeFor`, and the
//! `deploymentModelProviders` opt-in. Every case that has no row must fail, never fall back.

use std::collections::HashMap;
use std::error::Error;

use factory_turn::FactoryError;
use factory_turn::default_model::ProviderDefaults;
use factory_turn::ports::CredentialScope;
use factory_turn::provider_resolution::{
    CredentialRows, ResolveError, ResolvedCredential, ResolvedProvider, StoredCredential,
    TenantProviderDefaults, resolve_provider,
};

type TestResult = Result<(), Box<dyn Error>>;

const ORG: &str = "org_a";
const ALICE: &str = "user_alice";
const BOB: &str = "user_bob";
const MODEL: &str = "anthropic/claude-opus-5";

/// Rows keyed by `(org, owner_user_id or None for the org row, provider)`.
#[derive(Default)]
struct Table {
    rows: HashMap<(String, Option<String>, String), StoredCredential>,
}

impl Table {
    fn put(mut self, org: &str, owner: Option<&str>, provider: &str, row: StoredCredential) -> Self {
        self.rows.insert(
            (org.to_owned(), owner.map(str::to_owned), provider.to_owned()),
            row,
        );
        self
    }
}

impl CredentialRows for Table {
    fn get(
        &self,
        org_id: &str,
        owner_user_id: Option<&str>,
        provider: &str,
    ) -> Result<Option<StoredCredential>, FactoryError> {
        Ok(self
            .rows
            .get(&(org_id.to_owned(), owner_user_id.map(str::to_owned), provider.to_owned()))
            .cloned())
    }
}

fn key(value: &str) -> StoredCredential {
    StoredCredential::ApiKey { key: value.to_owned() }
}

fn resolve(
    table: &Table,
    deployment: &[&str],
    principal: &str,
    scope: CredentialScope,
    model: &str,
) -> Result<ResolvedProvider, ResolveError> {
    resolve_provider(table, deployment, ORG, principal, scope, model)
}

#[test]
fn a_user_run_reads_its_personal_row_not_the_org_row_for_the_same_provider() -> TestResult {
    let table = Table::default()
        .put(ORG, Some(ALICE), "anthropic", key("alice-personal"))
        .put(ORG, None, "anthropic", key("org-shared"));

    let resolved = resolve(&table, &[], ALICE, CredentialScope::User, MODEL)?;

    assert_eq!(resolved.credential, ResolvedCredential::ApiKey("alice-personal".into()));
    assert_eq!(resolved.owner_user_id.as_deref(), Some(ALICE));
    Ok(())
}

#[test]
fn a_factory_run_reads_the_org_row_and_ignores_a_personal_row() -> TestResult {
    let table = Table::default()
        .put(ORG, Some(ALICE), "anthropic", key("alice-personal"))
        .put(ORG, None, "anthropic", key("org-shared"));

    let resolved = resolve(&table, &[], ALICE, CredentialScope::Factory, MODEL)?;

    assert_eq!(resolved.credential, ResolvedCredential::ApiKey("org-shared".into()));
    assert_eq!(resolved.owner_user_id, None);
    Ok(())
}

#[test]
fn a_user_run_never_falls_back_to_the_org_row() {
    let table = Table::default().put(ORG, None, "anthropic", key("org-shared"));

    let error = resolve(&table, &[], ALICE, CredentialScope::User, MODEL).unwrap_err();

    assert_eq!(error, ResolveError::MissingCredential { provider: "anthropic".into() });
}

#[test]
fn a_factory_run_never_falls_back_to_a_personal_row() {
    let table = Table::default().put(ORG, Some(ALICE), "anthropic", key("alice-personal"));

    let error = resolve(&table, &[], ALICE, CredentialScope::Factory, MODEL).unwrap_err();

    assert_eq!(error, ResolveError::MissingCredential { provider: "anthropic".into() });
}

#[test]
fn another_users_personal_row_is_never_visible() {
    let table = Table::default().put(ORG, Some(ALICE), "anthropic", key("alice-personal"));

    let error = resolve(&table, &[], BOB, CredentialScope::User, MODEL).unwrap_err();

    assert_eq!(error, ResolveError::MissingCredential { provider: "anthropic".into() });
}

#[test]
fn another_organizations_row_is_never_visible() {
    let table = Table::default().put("org_other", None, "anthropic", key("foreign-org"));

    let error = resolve(&table, &[], ALICE, CredentialScope::Factory, MODEL).unwrap_err();

    assert_eq!(error, ResolveError::MissingCredential { provider: "anthropic".into() });
}

#[test]
fn a_missing_key_with_no_deployment_opt_in_fails_closed() {
    let table = Table::default();

    let error = resolve(&table, &[], ALICE, CredentialScope::User, MODEL).unwrap_err();

    assert_eq!(error, ResolveError::MissingCredential { provider: "anthropic".into() });
}

#[test]
fn a_deployment_opt_in_resolves_a_missing_row_to_the_server_credentials() -> TestResult {
    let table = Table::default();

    let resolved = resolve(&table, &["anthropic"], ALICE, CredentialScope::User, MODEL)?;

    assert_eq!(resolved.credential, ResolvedCredential::Deployment);
    assert_eq!(resolved.owner_user_id, None);
    Ok(())
}

#[test]
fn a_stored_row_wins_over_the_deployment_opt_in() -> TestResult {
    let table = Table::default().put(ORG, Some(ALICE), "anthropic", key("alice-personal"));

    let resolved = resolve(&table, &["anthropic"], ALICE, CredentialScope::User, MODEL)?;

    assert_eq!(resolved.credential, ResolvedCredential::ApiKey("alice-personal".into()));
    Ok(())
}

#[test]
fn a_deployment_opt_in_does_not_cover_another_provider() {
    let table = Table::default();

    let error = resolve(&table, &["openai"], ALICE, CredentialScope::User, MODEL).unwrap_err();

    assert_eq!(error, ResolveError::MissingCredential { provider: "anthropic".into() });
}

#[test]
fn an_oauth_row_is_reported_explicitly_and_never_resolves_to_a_key() {
    let table = Table::default().put(ORG, Some(ALICE), "anthropic", StoredCredential::OAuth);

    let error = resolve(&table, &[], ALICE, CredentialScope::User, MODEL).unwrap_err();

    assert_eq!(error, ResolveError::OAuthUnavailable { provider: "anthropic".into() });
}

#[test]
fn a_mastra_gateway_model_authenticates_with_the_gateway_credential() -> TestResult {
    let table = Table::default().put(ORG, None, "mastra-gateway", key("gateway-key"));

    let resolved = resolve(&table, &[], ALICE, CredentialScope::Factory, "mastra/openai/gpt-5")?;

    assert_eq!(resolved.provider, "mastra-gateway");
    assert_eq!(resolved.credential, ResolvedCredential::ApiKey("gateway-key".into()));
    Ok(())
}

#[test]
fn a_usable_current_model_is_kept() -> TestResult {
    let table = Table::default().put(ORG, Some(ALICE), "anthropic", key("alice"));
    let defaults = TenantProviderDefaults { rows: &table, deployment_providers: &[] };

    let chosen = defaults.resolve(ORG, ALICE, CredentialScope::User, Some(MODEL))?;

    assert_eq!(chosen, None);
    Ok(())
}

#[test]
fn an_unusable_current_model_takes_the_first_saved_provider_default() -> TestResult {
    let table = Table::default().put(ORG, Some(ALICE), "openai-codex", key("alice-codex"));
    let defaults = TenantProviderDefaults { rows: &table, deployment_providers: &[] };

    let chosen = defaults.resolve(ORG, ALICE, CredentialScope::User, Some(MODEL))?;

    assert_eq!(chosen.as_deref(), Some("openai/gpt-5.6-sol"));
    Ok(())
}

#[test]
fn the_provider_default_order_follows_the_source_table() -> TestResult {
    let table = Table::default()
        .put(ORG, Some(ALICE), "xai", key("alice-xai"))
        .put(ORG, Some(ALICE), "anthropic", key("alice-anthropic"));
    let defaults = TenantProviderDefaults { rows: &table, deployment_providers: &[] };

    let chosen = defaults.resolve(ORG, ALICE, CredentialScope::User, None)?;

    assert_eq!(chosen.as_deref(), Some("anthropic/claude-fable-5"));
    Ok(())
}

#[test]
fn a_deployment_opt_in_keeps_the_current_model_without_a_row() -> TestResult {
    let table = Table::default().put(ORG, Some(ALICE), "xai", key("alice-xai"));
    let defaults = TenantProviderDefaults { rows: &table, deployment_providers: &["anthropic"] };

    let chosen = defaults.resolve(ORG, ALICE, CredentialScope::User, Some(MODEL))?;

    assert_eq!(chosen, None);
    Ok(())
}

#[test]
fn a_default_never_comes_from_another_scope_row() -> TestResult {
    let table = Table::default().put(ORG, None, "anthropic", key("org-shared"));
    let defaults = TenantProviderDefaults { rows: &table, deployment_providers: &[] };

    let chosen = defaults.resolve(ORG, ALICE, CredentialScope::User, Some(MODEL))?;

    assert_eq!(chosen, None);
    Ok(())
}

#[test]
fn a_gateway_row_selects_the_gateway_default() -> TestResult {
    let table = Table::default().put(ORG, None, "mastra-gateway", key("gateway-key"));
    let defaults = TenantProviderDefaults { rows: &table, deployment_providers: &[] };

    let chosen = defaults.resolve(ORG, ALICE, CredentialScope::Factory, Some(MODEL))?;

    assert_eq!(chosen.as_deref(), Some("mastra/anthropic/claude-opus-5.5"));
    Ok(())
}

#[test]
fn no_saved_row_leaves_the_model_unchanged() -> TestResult {
    let table = Table::default();
    let defaults = TenantProviderDefaults { rows: &table, deployment_providers: &[] };

    let chosen = defaults.resolve(ORG, ALICE, CredentialScope::User, Some(MODEL))?;

    assert_eq!(chosen, None);
    Ok(())
}
