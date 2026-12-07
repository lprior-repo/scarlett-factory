//! Replays `fixtures/reply_credential.json`, captured from `runCredential` and
//! `FactoryReplyCredentialProcessor.processOutputStep` in
//! `reply-credential-processor.js`. The scenario inputs below mirror the capture
//! script; the fixture holds the outputs, which must match exactly.

use std::error::Error;

use factory_turn::credential_policy::resolve_authenticated_credential_tenant;
use factory_turn::ports::{
    CredentialAuthority, CredentialScope, CredentialStore, StoredCredential, Tenant,
};
use factory_turn::reply_credential::{RunCredential, run_credential, stamp_reply_credentials};
use factory_turn::request::RequestContext;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/reply_credential.json");

/// The credential table the capture used, keyed by tenant scope and id.
struct Table {
    scope: &'static str,
}

impl CredentialStore for Table {
    fn get(&self, credential_id: &str) -> Option<StoredCredential> {
        let credential_type = match (self.scope, credential_id) {
            ("user", "anthropic" | "mastra-gateway") | ("factory", "anthropic") => "api_key",
            ("user", "openai-codex" | "xyz") => "oauth",
            _ => return None,
        };
        Some(StoredCredential {
            credential_type: credential_type.to_owned(),
        })
    }
}

/// The authority under test: the authenticated user (or a fixed resolved
/// tenant), and whether a credential store provider is registered.
struct Authority {
    provider: bool,
    resolved: Option<Tenant>,
}

impl CredentialAuthority for Authority {
    fn tenant(&self, ctx: &RequestContext<'_>) -> Option<Tenant> {
        match &self.resolved {
            Some(tenant) => Some(tenant.clone()),
            None => resolve_authenticated_credential_tenant(ctx.user),
        }
    }

    fn store(&self, tenant: &Tenant) -> Option<Box<dyn CredentialStore>> {
        if !self.provider {
            return None;
        }
        let scope = match tenant.credential_scope {
            CredentialScope::User => "user",
            CredentialScope::Factory => "factory",
            CredentialScope::Hybrid => "hybrid",
        };
        Some(Box::new(Table { scope }))
    }
}

fn user_value() -> Value {
    json!({"id": "u1", "organizationId": "org_1"})
}

/// The authority and request user the capture ran each `runCredential` case under.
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

/// The JSON shape the capture wrote for a `runCredential` result.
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
    for row in rows {
        let name = row["name"].as_str().ok_or("row name")?;
        let provider = row["provider"].as_str().ok_or("row provider")?;
        let (authority, user) =
            credential_scenario(name).ok_or_else(|| format!("no scenario for {name}"))?;
        let ctx = RequestContext {
            user: user.as_ref(),
            controller: None,
        };
        let actual = run_credential(&authority, &ctx, provider)
            .map_or(Value::Null, |credential| run_credential_json(&credential));
        assert_eq!(actual, row["output"].clone(), "runCredential {name}");
    }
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
        let ctx = RequestContext {
            user: user.as_ref(),
            controller: None,
        };
        let mut messages = sample_messages();
        stamp_reply_credentials(&authority, &ctx, &mut messages);
        assert_eq!(
            Value::Array(messages),
            row["output"].clone(),
            "processOutputStep {name}"
        );
    }
    Ok(())
}
