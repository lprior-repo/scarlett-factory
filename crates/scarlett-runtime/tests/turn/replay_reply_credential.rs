use std::error::Error;

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::credential_policy::resolve_authenticated_credential_tenant;
use scarlett_runtime::turn::ports::{
    CredentialAuthority, CredentialScope, CredentialStore, StoredCredential, Tenant,
};
use scarlett_runtime::turn::reply_credential::{
    RunCredential, run_credential, stamp_reply_credentials,
};
use scarlett_runtime::turn::request::RequestContext;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

struct Table {
    scope: &'static str,
}

impl CredentialStore for Table {
    fn get(&self, credential_id: &str) -> Result<Option<StoredCredential>, FactoryError> {
        let credential_type = match (self.scope, credential_id) {
            ("user", "anthropic" | "scarlett-gateway") | ("factory", "anthropic") => "api_key",
            ("user", "openai-codex" | "xyz") => "oauth",
            _ => return Ok(None),
        };
        Ok(Some(StoredCredential {
            credential_type: credential_type.to_owned(),
        }))
    }
}

struct Authority {
    provider: bool,
    resolved: Option<Tenant>,
}

impl CredentialAuthority for Authority {
    type Store = Table;

    fn tenant(&self, ctx: &RequestContext<'_>) -> Result<Option<Tenant>, FactoryError> {
        Ok(match &self.resolved {
            Some(tenant) => Some(tenant.clone()),
            None => resolve_authenticated_credential_tenant(ctx.user),
        })
    }

    fn store(&self, ctx: &RequestContext<'_>) -> Result<Option<Self::Store>, FactoryError> {
        if !self.provider {
            return Ok(None);
        }
        let tenant = match &self.resolved {
            Some(tenant) => Some(tenant.clone()),
            None => resolve_authenticated_credential_tenant(ctx.user),
        };
        let scope = tenant
            .as_ref()
            .map_or("none", |tenant| match tenant.credential_scope {
                CredentialScope::User => "user",
                CredentialScope::Factory => "factory",
                CredentialScope::Hybrid => "hybrid",
            });
        Ok(Some(Table { scope }))
    }
}

fn user_value() -> Value {
    json!({"id": "u1", "organizationId": "org_1"})
}

fn credential_scenario(name: &str) -> Option<(Authority, Option<Value>)> {
    let authenticated = Authority {
        provider: true,
        resolved: None,
    };
    if name.starts_with("user-") {
        return Some((authenticated, Some(user_value())));
    }
    match name {
        "no-store-provider" => Some((
            Authority {
                provider: false,
                resolved: None,
            },
            Some(user_value()),
        )),
        "no-user" | "no-user-stamps-nothing" => Some((authenticated, None)),
        "factory-scope-no-owner" => Some((
            Authority {
                provider: true,
                resolved: Some(Tenant {
                    org_id: Some("org_1".to_owned()),
                    user_id: "u1".to_owned(),
                    credential_scope: CredentialScope::Factory,
                }),
            },
            None,
        )),
        _ => None,
    }
}

#[test]
fn retired_scarlett_provider_does_not_resolve_gateway_credentials() -> TestResult {
    let (authority, user) =
        credential_scenario("user-scarlett").ok_or("user-scarlett scenario missing")?;
    let ctx = RequestContext::new(user.as_ref(), None);

    assert_eq!(
        run_credential(&authority, &ctx, "scarlett-gateway")?,
        Some(RunCredential {
            label: "Scarlett Gateway API key".to_owned(),
            owner_id: Some("u1".to_owned()),
        }),
        "retired stored credential remains accessible by its actual ID"
    );
    assert_eq!(
        run_credential(&authority, &ctx, "scarlett")?,
        None,
        "scarlett must not resolve the retired scarlett-gateway credential alias"
    );
    let mut messages = vec![json!({
        "role": "assistant",
        "content": {"metadata": {"provider": "scarlett"}}
    })];
    stamp_reply_credentials(&authority, &ctx, &mut messages)?;
    assert_eq!(
        messages,
        vec![json!({
            "role": "assistant",
            "content": {"metadata": {"provider": "scarlett"}}
        })],
        "reply stamping must leave a retired scarlett provider unannotated"
    );
    Ok(())
}
