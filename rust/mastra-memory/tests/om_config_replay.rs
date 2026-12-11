//! Replays the OM config route oracle (`fixtures/om-config-vectors.json`, produced by
//! `fixtures/dump-om-config-vectors.mjs` from the shipped `@mastra/factory` dist) against the
//! Rust ports. Each case must match the dist's response (or thrown error), every storage patch,
//! and the stored record afterwards.

use std::cell::RefCell;
use std::error::Error;

use mastra_memory::om::config_routes::{
    AuthState, CatalogModel, OmAddress, OmConfigPorts, OmSettingsStore, Outcome, TenantIdentity,
    get_om_config,
};
use mastra_memory::om::config_writes::{
    JsonBody, put_model, put_observe_attachments, put_thresholds,
};
use mastra_memory::om::local_credentials::AuthEntries;
use mastra_memory::om::tenant_access::{CredentialScope, TenantCredential, TenantCredentialKind};
use serde_json::{Map, Value, json};

/// The case's stored credential rows (`listCredentials`): `scope`, `provider`, and a `credential`
/// whose `type` is `"oauth"` or `"api_key"` (with `key`).
fn parse_tenant_credentials(rows: &Value) -> Vec<TenantCredential> {
    rows.as_array()
        .into_iter()
        .flatten()
        .map(|row| TenantCredential {
            scope: match row["scope"].as_str() {
                Some("org") => CredentialScope::Org,
                _ => CredentialScope::User,
            },
            provider: row["provider"].as_str().unwrap_or_default().to_owned(),
            kind: match row["credential"]["type"].as_str() {
                Some("oauth") => TenantCredentialKind::OAuth,
                _ => TenantCredentialKind::ApiKey(
                    row["credential"]["key"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                ),
            },
        })
        .collect()
}

const FIXTURE: &str = include_str!("fixtures/om-config-vectors.json");

/// The dump's storage stub: one merged record, every patch applied, and the configured failures.
#[derive(Default)]
struct FakeStore {
    ensure_fails: bool,
    patch_fails: bool,
    record: RefCell<Option<Value>>,
    patches: RefCell<Vec<Value>>,
}

impl OmSettingsStore for FakeStore {
    fn ensure_ready(&self) -> Result<(), String> {
        if self.ensure_fails {
            Err("storage not ready".to_owned())
        } else {
            Ok(())
        }
    }

    fn get(&self, _org_id: &str, _user_id: &str) -> Result<Option<Value>, String> {
        Ok(self.record.borrow().clone())
    }

    fn patch(
        &self,
        _org_id: &str,
        _user_id: &str,
        patch: Map<String, Value>,
    ) -> Result<(), String> {
        if self.patch_fails {
            return Err("write failed".to_owned());
        }
        self.patches.borrow_mut().push(Value::Object(patch.clone()));
        let mut record = self.record.borrow_mut();
        let mut merged = match record.take() {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        merged.extend(patch);
        *record = Some(Value::Object(merged));
        Ok(())
    }
}

/// What one case produced: the response as an oracle-shaped value, the patches, and the record.
struct Run {
    output: Value,
    patches: Value,
    record: Value,
}

fn output_value(outcome: &Outcome) -> Value {
    match outcome {
        Outcome::Json { status, body } => json!({ "status": status, "body": body }),
        Outcome::Threw(name) => json!({ "threw": name }),
        Outcome::TenantPathRequired(what) => json!({ "tenantPathRequired": what }),
    }
}

fn run_case(case: &Value) -> Result<Run, String> {
    let input = &case["input"];
    let store_mode = input["store"].as_str();
    let fake = FakeStore {
        ensure_fails: store_mode == Some("ensureFails"),
        patch_fails: store_mode == Some("patchFails"),
        record: RefCell::new(input.get("record").filter(|v| !v.is_null()).cloned()),
        ..FakeStore::default()
    };
    let store: Option<&dyn OmSettingsStore> = if store_mode == Some("absent") {
        None
    } else {
        Some(&fake)
    };
    let catalog: Vec<CatalogModel> = input["catalog"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|model| CatalogModel {
            provider: model["provider"].as_str().unwrap_or_default().to_owned(),
            has_api_key: model["hasApiKey"].as_bool() == Some(true),
        })
        .collect();
    // The dump's `getSession` returns the case's session model for any session id.
    let session: Option<String> = input["session"].as_str().map(str::to_owned);
    let auth_map: Map<String, Value> = input["auth"].as_object().cloned().unwrap_or_default();
    let auth = AuthEntries::new(&auth_map);
    let session_model = |_: &str| session.clone();
    // `listModes().find((mode) => mode.defaultModelId)?.defaultModelId`: the first truthy default.
    let mode_default = input["modes"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|mode| mode["defaultModelId"].as_str())
        .map(str::to_owned);
    let tenant_credentials = parse_tenant_credentials(&input["tenantCredentials"]);
    let deployment_providers: Vec<String> = input["deploymentProviders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let gateway_models: Vec<CatalogModel> = input["gatewayModels"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|model| CatalogModel {
            provider: model["provider"].as_str().unwrap_or_default().to_owned(),
            has_api_key: model["hasApiKey"].as_bool() == Some(true),
        })
        .collect();
    let auth_state = match input.get("tenant").filter(|t| !t.is_null()) {
        Some(tenant) => AuthState::EnabledTenant(TenantIdentity {
            org_id: tenant["orgId"].as_str().map(str::to_owned),
            user_id: tenant["userId"].as_str().unwrap_or_default().to_owned(),
        }),
        None if input["authEnabled"] == json!(true) => AuthState::EnabledNoTenant,
        None => AuthState::Disabled,
    };
    let ports = OmConfigPorts {
        local: &auth,
        store,
        auth: auth_state,
        catalog: &catalog,
        gateway_key: false,
        custom_providers: &[],
        session_model: &session_model,
        factory_default: input["factoryDefault"].as_str().map(str::to_owned),
        mode_default,
        tenant_credentials: &tenant_credentials,
        deployment_providers: &deployment_providers,
        tenant_gateway_models: &gateway_models,
    };

    let outcome = match case["method"].as_str() {
        Some("GET") => {
            let query: Map<String, Value> = case["query"].as_object().cloned().unwrap_or_default();
            get_om_config(&ports, &OmAddress::from_object(Some(&query)))
        }
        Some("PUT") => {
            let body = if input["threw"] == json!(true) {
                JsonBody::Malformed
            } else {
                JsonBody::Parsed(input.get("body").cloned().unwrap_or(Value::Null))
            };
            match case["path"].as_str() {
                Some("/web/config/om/:role/model") => put_model(
                    &ports,
                    case["params"]["role"].as_str().unwrap_or_default(),
                    &body,
                ),
                Some("/web/config/om/thresholds") => put_thresholds(&ports, &body),
                Some("/web/config/om/observe-attachments") => {
                    put_observe_attachments(&ports, &body)
                }
                other => return Err(format!("unexpected route path in oracle: {other:?}")),
            }
        }
        other => return Err(format!("unexpected method in oracle: {other:?}")),
    };

    Ok(Run {
        output: output_value(&outcome),
        patches: Value::Array(fake.patches.borrow().clone()),
        record: fake.record.borrow().clone().unwrap_or(Value::Null),
    })
}

#[test]
fn config_routes_match_dist_for_every_case() -> Result<(), Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is an array")?;
    if cases.is_empty() {
        return Err("the oracle has no cases".into());
    }
    let mut mismatches = Vec::new();
    for case in cases {
        let name = case["name"].as_str().ok_or("each case has a name")?;
        let run = run_case(case)?;
        let expected_patches = case.get("patches").cloned().unwrap_or_else(|| json!([]));
        let expected_record = case.get("record").cloned().unwrap_or(Value::Null);
        if run.output != case["output"] {
            mismatches.push(format!(
                "{name}: output {} != dist {}",
                run.output, case["output"]
            ));
        }
        if run.patches != expected_patches {
            mismatches.push(format!(
                "{name}: patches {} != dist {expected_patches}",
                run.patches
            ));
        }
        if run.record != expected_record {
            mismatches.push(format!(
                "{name}: record {} != dist {expected_record}",
                run.record
            ));
        }
    }
    if mismatches.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    )
    .into())
}
