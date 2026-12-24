#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

use std::cell::RefCell;
use std::collections::HashMap;

use scarlett_runtime::slack::connect::{
    AccountLink, AccountLinkStore, DeleteAccountLink, Method, OidcConfig, ProjectDirectory, Reply,
    Request, RequestAuth, SaveAccountLink, SetDefaultFactory, SlackConnect, StoreError, Tenant,
    TenantStateSigner, TokenEndpoint, TokenHttpResponse, VerifiedState,
};
use serde_json::{Map, Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_connect.jsonl");
const JWKS: &str = include_str!("fixtures/slack_test_jwks.json");
const SIGNED_ACME: &str = include_str!("fixtures/slack_signed_acme.jwt.hex");
const SIGNED_BETA: &str = include_str!("fixtures/slack_signed_beta.jwt.hex");
const NOW_MS: f64 = 1_800_000_000_000.0;
const CASE_COUNT: usize = 69;

#[derive(Default)]
struct Env {
    tenant: Option<Tenant>,
    verify: RefCell<Option<VerifiedState>>,
    project_get_error: bool,
    project_list_error: bool,
    link_default: Option<String>,
    accounts: Vec<AccountLink>,
    deleted: bool,
    project_ids: Vec<Value>,
    factories: Vec<String>,
    next_token: RefCell<Option<Result<TokenHttpResponse, StoreError>>>,
    saves: RefCell<Vec<Value>>,
    defaults: RefCell<Vec<Value>>,
    fetches: RefCell<Vec<Value>>,
}

impl RequestAuth for Env {
    fn ensure_user(&self) -> Result<(), StoreError> {
        Ok(())
    }
    fn tenant(&self) -> Option<Tenant> {
        self.tenant.clone()
    }
}

impl TenantStateSigner for Env {
    fn sign(&self, org_id: &str, user_id: &str, factory_project_id: Option<&str>) -> String {
        format!(
            "signed:{org_id}:{user_id}:{}",
            factory_project_id.unwrap_or("")
        )
    }
    fn verify(&self, _state: Option<&str>) -> Option<VerifiedState> {
        self.verify.borrow().clone()
    }
}

impl AccountLinkStore for Env {
    fn save_account_link(&self, link: &SaveAccountLink) -> Result<AccountLink, StoreError> {
        self.saves.borrow_mut().push(save_value(link));
        Ok(AccountLink {
            platform: link.platform.clone(),
            external_team_id: link.external_team_id.clone(),
            external_user_id: link.external_user_id.clone(),
            external_team_name: link.external_team_name.clone(),
            external_user_name: link.external_user_name.clone(),
            default_factory_project_id: self.link_default.clone(),
            linked_at: String::new(),
        })
    }

    fn set_default_factory(&self, update: &SetDefaultFactory) -> Result<bool, StoreError> {
        self.defaults.borrow_mut().push(json!({
            "userId": update.user_id,
            "platform": update.platform,
            "externalTeamId": update.external_team_id,
            "externalUserId": update.external_user_id,
            "factoryProjectId": update.factory_project_id,
        }));
        Ok(true)
    }

    fn list_account_links_for_user(&self, _user_id: &str) -> Result<Vec<AccountLink>, StoreError> {
        Ok(self.accounts.clone())
    }

    fn delete_account_link_for_user(&self, link: &DeleteAccountLink) -> Result<bool, StoreError> {
        self.defaults.borrow_mut().push(json!({
            "delete": {
                "userId": link.user_id,
                "platform": link.platform,
                "externalTeamId": link.external_team_id,
                "externalUserId": link.external_user_id,
            }
        }));
        Ok(self.deleted)
    }
}

impl ProjectDirectory for Env {
    fn get(&self, _org_id: &str, id: &Value) -> Result<bool, StoreError> {
        if self.project_get_error {
            return Err(StoreError("project store down".to_owned()));
        }
        Ok(self.project_ids.contains(id))
    }
    fn list_ids(&self, _org_id: &str) -> Result<Vec<String>, StoreError> {
        if self.project_list_error {
            return Err(StoreError("project list down".to_owned()));
        }
        Ok(self.factories.clone())
    }
}

impl TokenEndpoint for Env {
    fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        timeout_ms: u64,
    ) -> Result<TokenHttpResponse, StoreError> {
        let body = Value::Object(
            form.iter()
                .map(|(key, value)| ((*key).to_owned(), json!(value)))
                .collect::<Map<String, Value>>(),
        );
        self.fetches
            .borrow_mut()
            .push(json!({ "url": url, "body": body, "timeoutMs": timeout_ms }));
        self.next_token
            .borrow_mut()
            .take()
            .unwrap_or(Ok(TokenHttpResponse {
                ok: true,
                json: None,
            }))
    }

    fn get_json(&self, url: &str, timeout_ms: u64) -> Result<Option<Value>, StoreError> {
        self.fetches
            .borrow_mut()
            .push(json!({ "url": url, "timeoutMs": timeout_ms }));
        Ok(Some(serde_json::from_str(JWKS).expect("JWKS fixture")))
    }
}

fn save_value(link: &SaveAccountLink) -> Value {
    let mut out = Map::new();
    out.insert("platform".to_owned(), json!(link.platform));
    out.insert("externalTeamId".to_owned(), json!(link.external_team_id));
    out.insert("externalUserId".to_owned(), json!(link.external_user_id));
    out.insert("userId".to_owned(), json!(link.user_id));
    if let Some(org) = &link.org_id {
        out.insert("orgId".to_owned(), json!(org));
    }
    if let Some(name) = &link.external_team_name {
        out.insert("externalTeamName".to_owned(), json!(name));
    }
    if let Some(name) = &link.external_user_name {
        out.insert("externalUserName".to_owned(), json!(name));
    }
    Value::Object(out)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn tenant_from(value: &Value) -> Tenant {
    Tenant {
        user_id: text(value, "userId").unwrap(),
        org_id: text(value, "orgId"),
    }
}

fn verified_from(value: &Value) -> VerifiedState {
    VerifiedState {
        user_id: text(value, "userId").unwrap(),
        org_id: text(value, "orgId"),
        nonce: text(value, "nonce").unwrap(),
        factory_project_id: text(value, "factoryProjectId"),
    }
}

fn account_from(value: &Value) -> AccountLink {
    AccountLink {
        platform: text(value, "platform").unwrap(),
        external_team_id: text(value, "externalTeamId").unwrap(),
        external_user_id: text(value, "externalUserId").unwrap(),
        external_team_name: text(value, "externalTeamName"),
        external_user_name: text(value, "externalUserName"),
        default_factory_project_id: text(value, "defaultFactoryProjectId"),
        linked_at: text(value, "linkedAt").unwrap(),
    }
}

fn env_from(input: &Value) -> Env {
    Env {
        tenant: input
            .get("tenant")
            .filter(|t| t.is_object())
            .map(tenant_from),
        verify: RefCell::new(verify_from(input)),
        project_get_error: input.get("projectsGetError") == Some(&json!(true)),
        project_list_error: input.get("projectsListError") == Some(&json!(true)),
        link_default: input
            .get("link")
            .and_then(|link| text(link, "defaultFactoryProjectId")),
        accounts: input
            .get("accounts")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(account_from).collect())
            .unwrap_or_default(),
        deleted: input
            .get("deleted")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        project_ids: input
            .get("projectIds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        factories: string_list(input.get("factories")),
        ..Env::default()
    }
}

fn verify_from(value: &Value) -> Option<VerifiedState> {
    value
        .get("verify")
        .filter(|v| v.is_object())
        .map(verified_from)
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn oidc_from(input: &Value) -> Option<OidcConfig> {
    if input.get("oidc") == Some(&Value::Null) {
        return None;
    }
    Some(OidcConfig {
        client_id: "cid".to_owned(),
        client_secret: "sec".to_owned(),
        redirect_base_url: "https://app.test/".to_owned(),
        ui_origin: Some("https://ui.test/".to_owned()),
    })
}

fn token_response(step: &Value) -> Result<TokenHttpResponse, StoreError> {
    fn resolve_fixture_token(token: &str) -> String {
        let encoded = match token {
            "FIXTURE_SIGNED_ACME" => Some(SIGNED_ACME),
            "FIXTURE_SIGNED_BETA" => Some(SIGNED_BETA),
            _ => None,
        };
        encoded.map_or_else(
            || token.to_owned(),
            |encoded| {
                let bytes = (0..encoded.trim().len())
                    .step_by(2)
                    .map(|index| {
                        u8::from_str_radix(&encoded.trim()[index..index + 2], 16)
                            .expect("hex-encoded JWT fixture")
                    })
                    .collect::<Vec<_>>();
                String::from_utf8(bytes).expect("JWT fixture is UTF-8")
            },
        )
    }

    match step.get("fetch") {
        None => Ok(TokenHttpResponse {
            ok: true,
            json: None,
        }),
        Some(Value::String(mode)) if mode == "throw" || mode == "timeout" => {
            Err(StoreError("transport".to_owned()))
        }
        Some(fetch) => {
            let mut body = fetch.get("body").filter(|body| !body.is_null()).cloned();
            if let Some(token) = body
                .as_mut()
                .and_then(|body| body.get_mut("id_token"))
                .and_then(|id_token| id_token.as_str())
                .map(resolve_fixture_token)
            {
                body.as_mut()
                    .and_then(|body| body.get_mut("id_token"))
                    .map(|id_token| *id_token = Value::String(token));
            }
            Ok(TokenHttpResponse {
                ok: fetch.get("ok").and_then(Value::as_bool).unwrap_or(false),
                json: body,
            })
        }
    }
}

fn method_from(name: &str) -> Method {
    match name {
        "GET" => Method::Get,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        other => panic!("unexpected method {other}"),
    }
}

fn reply_value(reply: Reply) -> Value {
    match reply {
        Reply::Redirect(url) => json!({ "redirect": url }),
        Reply::Json { status, body } => json!({ "body": body, "status": status }),
    }
}

#[test]
fn replays_connect_fixtures() {
    let mut mismatches = Vec::new();
    let mut checked = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        checked += 1;
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let actual = replay_case(&case["input"]);
        if actual != case["expected"] {
            mismatches.push(format!(
                "case {name}:\n  expected {}\n  actual   {actual}",
                case["expected"]
            ));
        }
    }
    assert_eq!(checked, CASE_COUNT, "fixture case count");
    assert!(
        mismatches.is_empty(),
        "{} of {checked} connect cases mismatched:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

fn replay_case(input: &Value) -> Value {
    let env = env_from(input);
    let oidc = oidc_from(input);
    let projects: Option<&dyn ProjectDirectory> = if input["noProjects"] == json!(true) {
        None
    } else {
        Some(&env)
    };
    let mut connect = SlackConnect::new(&env, &env, Some(&env), &env, projects, oidc);

    let mut results = Vec::new();
    for step in input["steps"].as_array().unwrap() {
        let verify = if step.get("verify").is_some() {
            verify_from(step)
        } else {
            verify_from(input)
        };
        *env.verify.borrow_mut() = verify;
        *env.next_token.borrow_mut() = Some(token_response(step));
        let now_ms = step.get("nowMs").and_then(Value::as_f64).unwrap_or(NOW_MS);
        let query: HashMap<String, String> = step
            .get("query")
            .and_then(Value::as_object)
            .map(|pairs| {
                pairs
                    .iter()
                    .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        let body = step
            .get("body")
            .filter(|body| !body.is_null() && body.as_str() != Some("invalid"));
        let request = Request {
            method: method_from(step.get("method").and_then(Value::as_str).unwrap_or("GET")),
            path: step["path"].as_str().unwrap(),
            query: &query,
            body,
        };
        results.push(match connect.handle(&request, now_ms) {
            Ok(Some(reply)) => reply_value(reply),
            other => json!({ "unhandled": format!("{other:?}") }),
        });
    }

    json!({
        "results": results,
        "saves": env.saves.borrow().clone(),
        "defaults": env.defaults.borrow().clone(),
        "fetches": env.fetches.borrow().clone(),
    })
}
