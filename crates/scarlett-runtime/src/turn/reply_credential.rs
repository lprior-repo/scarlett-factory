use serde_json::{Value, json};

use crate::auth::credentials::{credential_label, get_auth_provider_id};
use crate::turn::FactoryError;
use crate::turn::ports::{CredentialAuthority, CredentialScope, CredentialStore};
use crate::turn::provider_ids::normalize_legacy_provider_id;
use crate::turn::request::RequestContext;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunCredential {
    pub label: String,
    pub owner_id: Option<String>,
}

impl RunCredential {
    pub fn stamp(&self, metadata: &mut Value) {
        if let Some(fields) = metadata.as_object_mut()
            && !fields.contains_key("credentialLabel")
        {
            fields.insert("credentialLabel".to_owned(), json!(self.label));
            if let Some(owner) = self.owner_id.as_deref().filter(|id| !id.is_empty()) {
                fields.insert("credentialOwnerId".to_owned(), json!(owner));
            }
        }
    }
}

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
        else {
            continue;
        };
        let Some(provider) = metadata.get("provider").and_then(Value::as_str) else {
            continue;
        };
        if metadata.get("credentialLabel").is_some() {
            continue;
        }
        let Some(credential) = run_credential(authority, ctx, provider)? else {
            continue;
        };
        credential.stamp(metadata);
    }
    Ok(())
}
