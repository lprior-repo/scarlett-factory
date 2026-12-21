use std::cell::RefCell;
use std::error::Error;
use std::rc::Rc;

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

const FIXTURE: &str = include_str!("fixtures/reply_credential.json");
const EFFECT_FIXTURE: &str = include_str!("fixtures/reply_credential_effects.json");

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

struct EffectAuthority {
    events: Rc<RefCell<Vec<String>>>,
    tenant_result: Result<Option<Tenant>, FactoryError>,
    store_error: Option<FactoryError>,
}

impl CredentialAuthority for EffectAuthority {
    type Store = EffectStore;

    fn tenant(&self, _ctx: &RequestContext<'_>) -> Result<Option<Tenant>, FactoryError> {
        self.tenant_result.clone()
    }

    fn store(&self, _ctx: &RequestContext<'_>) -> Result<Option<Self::Store>, FactoryError> {
        self.events.borrow_mut().push("store-provider".to_owned());
        if let Some(error) = &self.store_error {
            return Err(error.clone());
        }
        Ok(Some(EffectStore {
            events: Rc::clone(&self.events),
        }))
    }
}

struct EffectStore {
    events: Rc<RefCell<Vec<String>>>,
}

impl CredentialStore for EffectStore {
    fn get(&self, credential_id: &str) -> Result<Option<StoredCredential>, FactoryError> {
        self.events
            .borrow_mut()
            .push(format!("get:{credential_id}"));
        match credential_id {
            "anthropic" => Ok(Some(StoredCredential {
                credential_type: "api_key".to_owned(),
            })),
            "openai-codex" => Err(FactoryError::new("first-store-error")),
            "xai" => Err(FactoryError::new("later-store-error")),
            _ => Ok(None),
        }
    }
}

fn user_tenant() -> Tenant {
    Tenant {
        org_id: Some("org_1".to_owned()),
        user_id: "u1".to_owned(),
        credential_scope: CredentialScope::User,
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

fn run_credential_json(credential: &RunCredential) -> Value {
    let mut out = json!({"label": credential.label});
    if let Some(owner) = &credential.owner_id {
        out["ownerId"] = json!(owner);
    }
    out
}

fn sample_messages() -> Vec<Value> {
    vec![
        json!({"role": "assistant", "content": {"metadata": {"provider": "anthropic"}}}),
        json!({"role": "assistant", "content": {"metadata": {"provider": "anthropic", "credentialLabel": "kept"}}}),
        json!({"role": "user", "content": {"metadata": {"provider": "anthropic"}}}),
        json!({"role": "assistant", "content": {"metadata": {"provider": 3}}}),
        json!({"role": "assistant", "content": {"metadata": {"provider": "openai.responses"}}}),
        json!({"role": "assistant", "content": {}}),
    ]
}

#[test]
fn run_credential_matches_capture() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let rows = fixture["runCredential"]
        .as_array()
        .ok_or("runCredential is not an array")?;
    let mut retired_scarlett_cases = 0;
    for row in rows {
        let name = row["name"].as_str().ok_or("row name")?;
        let provider = row["provider"].as_str().ok_or("row provider")?;
        let (authority, user) =
            credential_scenario(name).ok_or_else(|| format!("no scenario for {name}"))?;
        let ctx = RequestContext::new(user.as_ref(), None);
        let actual = run_credential(&authority, &ctx, provider)?
            .map_or(Value::Null, |credential| run_credential_json(&credential));
        if name == "user-scarlett" && provider == "scarlett" {
            assert_eq!(
                row["output"],
                json!({"label": "Scarlett Gateway API key", "ownerId": "u1"}),
                "historical user-scarlett capture"
            );
            retired_scarlett_cases += 1;
            continue;
        }
        assert_eq!(actual, row["output"].clone(), "runCredential {name}");
    }
    assert_eq!(retired_scarlett_cases, 1);
    Ok(())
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

#[test]
fn processor_stamps_capture_messages() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let rows = fixture["processOutputStep"]
        .as_array()
        .ok_or("processOutputStep is not an array")?;
    for row in rows {
        let name = row["name"].as_str().ok_or("row name")?;
        let (authority, user) =
            credential_scenario(name).ok_or_else(|| format!("no scenario for {name}"))?;
        let ctx = RequestContext::new(user.as_ref(), None);
        let mut messages = sample_messages();
        stamp_reply_credentials(&authority, &ctx, &mut messages)?;
        assert_eq!(
            Value::Array(messages),
            row["output"].clone(),
            "processOutputStep {name}"
        );
    }
    Ok(())
}

fn effect_trace_json(events: &Rc<RefCell<Vec<String>>>) -> Value {
    Value::Array(events.borrow().iter().cloned().map(Value::String).collect())
}

#[test]
fn processor_no_ops_without_credential_effects() -> TestResult {
    let fixture: Value = serde_json::from_str(EFFECT_FIXTURE)?;
    let expected = &fixture["noOp"];
    let events = Rc::new(RefCell::new(Vec::new()));
    let authority = EffectAuthority {
        events: Rc::clone(&events),
        tenant_result: Err(FactoryError::new("tenant-error")),
        store_error: Some(FactoryError::new("store-error")),
    };
    let user = user_value();
    let ctx = RequestContext::new(Some(&user), None);
    let mut messages = vec![
        json!({"role": "assistant", "content": {"metadata": {"provider": "anthropic", "credentialLabel": "already-stamped"}}}),
        json!({"role": "user", "content": {"metadata": {"provider": "anthropic"}}}),
        json!({"role": "assistant", "content": {"metadata": {"provider": 3}}}),
        json!({"role": "assistant", "content": {}}),
    ];
    stamp_reply_credentials(&authority, &ctx, &mut messages)?;
    assert_eq!(effect_trace_json(&events), expected["effectTrace"]);
    assert_eq!(Value::Array(messages), expected["messages"]);
    Ok(())
}

#[test]
fn tenant_error_precedes_store_error() -> TestResult {
    let fixture: Value = serde_json::from_str(EFFECT_FIXTURE)?;
    let expected = &fixture["tenantError"];
    let events = Rc::new(RefCell::new(Vec::new()));
    let authority = EffectAuthority {
        events: Rc::clone(&events),
        tenant_result: Err(FactoryError::new("tenant-error")),
        store_error: Some(FactoryError::new("store-error")),
    };
    let user = user_value();
    let ctx = RequestContext::new(Some(&user), None);
    let mut messages =
        vec![json!({"role": "assistant", "content": {"metadata": {"provider": "anthropic"}}})];
    let result = stamp_reply_credentials(&authority, &ctx, &mut messages);
    let error = match result {
        Err(error) => error,
        Ok(()) => return Err("tenant error was not propagated".into()),
    };
    assert_eq!(
        error.to_string(),
        expected["error"].as_str().ok_or("tenant error")?
    );
    assert_eq!(effect_trace_json(&events), expected["effectTrace"]);
    assert_eq!(Value::Array(messages), expected["messages"]);
    Ok(())
}

#[test]
fn processor_preserves_prior_effects_and_first_error() -> TestResult {
    let fixture: Value = serde_json::from_str(EFFECT_FIXTURE)?;
    let expected = &fixture["credentialError"];
    let events = Rc::new(RefCell::new(Vec::new()));
    let authority = EffectAuthority {
        events: Rc::clone(&events),
        tenant_result: Ok(Some(user_tenant())),
        store_error: None,
    };
    let user = user_value();
    let ctx = RequestContext::new(Some(&user), None);
    let mut messages = vec![
        json!({"role": "assistant", "content": {"metadata": {"provider": "anthropic"}}}),
        json!({"role": "assistant", "content": {"metadata": {"provider": "openai.responses"}}}),
        json!({"role": "assistant", "content": {"metadata": {"provider": "xai"}}}),
    ];
    let result = stamp_reply_credentials(&authority, &ctx, &mut messages);
    let error = match result {
        Err(error) => error,
        Ok(()) => return Err("credential lookup error was not propagated".into()),
    };
    assert_eq!(
        error.to_string(),
        expected["error"].as_str().ok_or("credential error")?
    );
    assert_eq!(effect_trace_json(&events), expected["effectTrace"]);
    assert_eq!(Value::Array(messages), expected["messages"]);
    Ok(())
}

#[test]
fn store_error_precedes_credential_lookup() -> TestResult {
    let fixture: Value = serde_json::from_str(EFFECT_FIXTURE)?;
    let expected = &fixture["storeError"];
    let events = Rc::new(RefCell::new(Vec::new()));
    let authority = EffectAuthority {
        events: Rc::clone(&events),
        tenant_result: Ok(Some(user_tenant())),
        store_error: Some(FactoryError::new("store-provider-error")),
    };
    let user = user_value();
    let ctx = RequestContext::new(Some(&user), None);
    let mut messages =
        vec![json!({"role": "assistant", "content": {"metadata": {"provider": "anthropic"}}})];
    let result = stamp_reply_credentials(&authority, &ctx, &mut messages);
    let error = match result {
        Err(error) => error,
        Ok(()) => return Err("store error was not propagated".into()),
    };
    assert_eq!(
        error.to_string(),
        expected["error"].as_str().ok_or("store error")?
    );
    assert_eq!(effect_trace_json(&events), expected["effectTrace"]);
    assert_eq!(Value::Array(messages), expected["messages"]);
    Ok(())
}
