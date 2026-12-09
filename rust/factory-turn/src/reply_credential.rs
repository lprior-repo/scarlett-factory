//! Stamps each assistant reply with the credential that answered it. Port of
//! `session/reply-credential-processor.js` (`runCredential` and
//! `FactoryReplyCredentialProcessor.processOutputStep`).

use serde_json::{Value, json};

use crate::FactoryError;
use crate::ports::{CredentialAuthority, CredentialScope, CredentialStore};
use crate::provider_ids::{credential_label, get_auth_provider_id, normalize_legacy_provider_id};
use crate::request::RequestContext;

/// The credential a request's calls to a provider ran on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunCredential {
    pub label: String,
    /// The tenant's user id, for a personal (user-scope) credential only.
    pub owner_id: Option<String>,
}

/// `runCredential`: the credential behind `provider` (`anthropic`,
/// `openai.responses`) for this request, or `None` when there is no tenant,
/// no store, no stored credential, or no label for it.
pub fn run_credential(
    authority: &impl CredentialAuthority,
    ctx: &RequestContext<'_>,
    provider: &str,
) -> Result<Option<RunCredential>, FactoryError> {
    let tenant = authority.tenant(ctx)?;
    let store = authority.store(ctx)?;
    let (Some(tenant), Some(store)) = (tenant, store) else {
        return Ok(None);
    };
    let sdk_provider_root = provider.split_once('.').map_or(provider, |(root, _)| root);
    let auth_provider = normalize_legacy_provider_id(sdk_provider_root);
    let Some(credential) = store.get(get_auth_provider_id(auth_provider))? else {
        return Ok(None);
    };
    let Some(label) = credential_label(auth_provider, &credential.credential_type) else {
        return Ok(None);
    };
    let owner_id = (tenant.credential_scope == CredentialScope::User).then_some(tenant.user_id);
    Ok(Some(RunCredential { label, owner_id }))
}

/// `processOutputStep`: for each assistant message with a provider and no
/// credential label yet, stamp `metadata.credentialLabel` and, for a personal
/// credential, `metadata.credentialOwnerId`. A label already present is kept.
pub fn stamp_reply_credentials(
    authority: &impl CredentialAuthority,
    ctx: &RequestContext<'_>,
    messages: &mut [Value],
) -> Result<(), FactoryError> {
    for message in messages.iter_mut() {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(metadata) = message
            .get_mut("content")
            .and_then(|content| content.get_mut("metadata"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let Some(provider) = metadata.get("provider").and_then(Value::as_str) else {
            continue;
        };
        if metadata.contains_key("credentialLabel") {
            continue;
        }
        let Some(credential) = run_credential(authority, ctx, provider)? else {
            continue;
        };
        metadata.insert("credentialLabel".to_owned(), json!(credential.label));
        if let Some(owner_id) = credential.owner_id.filter(|id| !id.is_empty()) {
            metadata.insert("credentialOwnerId".to_owned(), json!(owner_id));
        }
    }
    Ok(())
}
