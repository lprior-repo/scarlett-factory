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
    let Some(tenant) = authority.tenant(ctx)? else {
        return Ok(None);
    };
    let Some(store) = authority.store(ctx)? else {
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use serde_json::json;

    use super::*;
    use crate::turn::credential_policy::resolve_authenticated_credential_tenant;
    use crate::turn::ports::{StoredCredential, Tenant};

    struct ScopedStore(CredentialScope);

    impl CredentialStore for ScopedStore {
        fn get(&self, credential_id: &str) -> Result<Option<StoredCredential>, FactoryError> {
            if credential_id != "openai-codex" {
                return Ok(None);
            }
            let credential_type = match self.0 {
                CredentialScope::User => "oauth",
                CredentialScope::Factory => "api_key",
                CredentialScope::Hybrid => return Ok(None),
            };
            Ok(Some(StoredCredential {
                credential_type: credential_type.to_owned(),
            }))
        }
    }

    struct MutableAuthority {
        scope: Cell<CredentialScope>,
        stores: Cell<usize>,
    }

    impl CredentialAuthority for MutableAuthority {
        type Store = ScopedStore;

        fn tenant(&self, ctx: &RequestContext<'_>) -> Result<Option<Tenant>, FactoryError> {
            let Some(mut tenant) = resolve_authenticated_credential_tenant(ctx.user) else {
                return Ok(None);
            };
            tenant.credential_scope = self.scope.get();
            Ok(Some(tenant))
        }

        fn store(&self, _ctx: &RequestContext<'_>) -> Result<Option<Self::Store>, FactoryError> {
            self.stores.set(self.stores.get() + 1);
            Ok(Some(ScopedStore(self.scope.get())))
        }
    }

    #[test]
    fn reply_credentials_follow_scope_changes_between_resolutions() -> Result<(), FactoryError> {
        let authority = MutableAuthority {
            scope: Cell::new(CredentialScope::User),
            stores: Cell::new(0),
        };
        let provider_message = || {
            json!({
                "role": "assistant",
                "content": {"metadata": {"provider": "openai.responses"}}
            })
        };
        let anonymous = RequestContext::new(None, None);
        let mut unauthenticated = vec![provider_message()];

        stamp_reply_credentials(&authority, &anonymous, &mut unauthenticated)?;

        assert_eq!(authority.stores.get(), 0);
        assert_eq!(
            unauthenticated[0]["content"]["metadata"],
            json!({"provider": "openai.responses"})
        );

        let user = json!({"id": "u1", "organizationId": "org_1"});
        let ctx = RequestContext::new(Some(&user), None);
        let mut personal = vec![provider_message()];

        stamp_reply_credentials(&authority, &ctx, &mut personal)?;

        assert_eq!(
            personal[0]["content"]["metadata"],
            json!({
                "provider": "openai.responses",
                "credentialLabel": "ChatGPT Plus/Pro",
                "credentialOwnerId": "u1"
            })
        );
        authority.scope.set(CredentialScope::Factory);
        let mut factory = vec![provider_message()];

        stamp_reply_credentials(&authority, &ctx, &mut factory)?;

        assert_eq!(
            factory[0]["content"]["metadata"],
            json!({
                "provider": "openai.responses",
                "credentialLabel": "OpenAI API key"
            })
        );
        assert_eq!(authority.stores.get(), 2);
        Ok(())
    }
}
