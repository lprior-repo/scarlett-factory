//! Replays `fixtures/credential_policy.json`, captured from the original
//! `session/credential-policy.js` (`resolveFactoryModelPolicy`,
//! `routedPersonalDefaults`) and its helpers (`resolveAuthenticatedCredentialTenant`,
//! `effectiveModelScope`, `tenantOrgId`), against `credential_policy`.
//!
//! Inputs below mirror the capture script by case name. Outputs serialize to the
//! original's JSON shape: keys the original leaves undefined are omitted. The
//! fixture holds the outputs, refusal messages and ordered dependency reads.

use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;

use factory_turn::FactoryError;
use factory_turn::credential_policy::{
    FactoryModelPolicy, effective_model_scope, resolve_authenticated_credential_tenant,
    resolve_factory_model_policy, routed_personal_defaults, tenant_org_id,
};
use factory_turn::model_packs::{ModelPack, PackModel};
use factory_turn::ports::{
    CredentialScope, Deps, ModelDefaults, PersonalDefaults, Project, Projects, RunBinding,
    ScopeContext, SourceControl, SourceSession, Tenant, ThreadRef, WorkItems,
};
use factory_turn::request::{Controller, RequestContext};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/credential_policy.json");
const PROJECT_ID: &str = "7c1d2e3f-4a5b-4c6d-8e7f-901234567890";

/// Storage fake: serves the scenario's rows and records reads in order.
#[derive(Default)]
struct Fake {
    sessions: HashMap<String, SourceSession>,
    projects: HashMap<String, Project>,
    binding: Option<RunBinding>,
    personal: Option<PersonalDefaults>,
    calls: RefCell<Vec<String>>,
}

impl SourceControl for Fake {
    fn get_by_session_id(&self, session_id: &str) -> Result<Option<SourceSession>, FactoryError> {
        self.calls
            .borrow_mut()
            .push(format!("session:{session_id}"));
        Ok(self.sessions.get(session_id).cloned())
    }
}

impl Projects for Fake {
    fn get_by_id(&self, id: &str) -> Result<Option<Project>, FactoryError> {
        self.calls.borrow_mut().push(format!("project:{id}"));
        Ok(self.projects.get(id).cloned())
    }
}

impl WorkItems for Fake {
    fn find_run_binding_by_thread(
        &self,
        _thread: &ThreadRef,
    ) -> Result<Option<RunBinding>, FactoryError> {
        Ok(self.binding.clone())
    }
}

impl ModelDefaults for Fake {
    fn ensure_ready(&self) -> Result<(), FactoryError> {
        self.calls.borrow_mut().push("ensureReady".to_owned());
        Ok(())
    }

    fn get(&self, org_id: &str, user_id: &str) -> Result<Option<PersonalDefaults>, FactoryError> {
        self.calls
            .borrow_mut()
            .push(format!("personal:{org_id}:{user_id}"));
        Ok(self.personal.clone())
    }
}

/// A controller for session `s1` by default; `thread_id` is always `t1`.
struct Ctrl {
    session_id: Option<String>,
    resource_id: Option<String>,
}

impl Controller for Ctrl {
    fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }
    fn resource_id(&self) -> Option<&str> {
        self.resource_id.as_deref()
    }
    fn thread_id(&self) -> Option<&str> {
        Some("t1")
    }
    fn state_factory_project_id(&self) -> Option<&str> {
        None
    }
    fn session_model_id(&self) -> Option<&str> {
        None
    }
    fn thread_setting(&self, _key: &str) -> Result<Option<Value>, FactoryError> {
        Ok(None)
    }
    fn set_thread_setting(&self, _key: &str, _value: Value) -> Result<(), FactoryError> {
        Ok(())
    }
}

fn pack_p1() -> ModelPack {
    ModelPack {
        id: "p1".into(),
        name: "P1".into(),
        models: vec![PackModel {
            model_id: "anthropic/a-1".into(),
            thinking_level: Some("high".into()),
        }],
    }
}

fn project(scope: CredentialScope, org: &str) -> Project {
    Project {
        id: PROJECT_ID.into(),
        org_id: Some(org.into()),
        default_model_id: Some("anthropic/a-1".into()),
        model_scope: scope,
        default_thinking_level: "low".into(),
        model_packs: vec![pack_p1()],
        default_model_pack_id: Some("p1".into()),
    }
}

fn session(org: &str, user: &str, is_private: bool, project_id: Option<&str>) -> SourceSession {
    SourceSession {
        org_id: Some(org.into()),
        user_id: user.into(),
        is_private,
        factory_project_id: project_id.map(str::to_owned),
    }
}

fn project_map(rows: Vec<Project>) -> HashMap<String, Project> {
    rows.into_iter().map(|p| (p.id.clone(), p)).collect()
}

fn session_map(id: &str, row: SourceSession) -> HashMap<String, SourceSession> {
    HashMap::from([(id.to_owned(), row)])
}

fn user_principal() -> Value {
    json!({ "id": "u1", "organizationId": "org_1" })
}

/// The policy scenario's inputs: the raw user, the controller, and storage.
struct PolicyCase {
    user: Option<Value>,
    controller: Option<Ctrl>,
    fake: Fake,
}

fn ctrl(session_id: &str, resource_id: &str) -> Option<Ctrl> {
    Some(Ctrl {
        session_id: Some(session_id.into()),
        resource_id: Some(resource_id.into()),
    })
}

fn policy_case(name: &str) -> Result<PolicyCase, String> {
    let user = Some(user_principal());
    let s1 = || ctrl("s1", "r1");
    let owned = || session("org_1", "u1", false, Some(PROJECT_ID));
    let proj = |scope| project_map(vec![project(scope, "org_1")]);
    let (user, controller, fake) = match name {
        "no-principal" => (None, s1(), Fake::default()),
        "no-controller" => (user, None, Fake::default()),
        "principal-no-session-user-resource" => (user, ctrl("s9", "u1"), Fake::default()),
        "principal-channel-resource" => (user, ctrl("s9", "channel:c1"), Fake::default()),
        "factory-project-session" => (
            user,
            ctrl(PROJECT_ID, PROJECT_ID),
            Fake {
                projects: proj(CredentialScope::Hybrid),
                ..Fake::default()
            },
        ),
        "factory-project-org-mismatch" => (
            user,
            ctrl(PROJECT_ID, PROJECT_ID),
            Fake {
                projects: project_map(vec![project(CredentialScope::User, "org_9")]),
                ..Fake::default()
            },
        ),
        "unknown-session-not-owner" => (user, ctrl("s9", "r9"), Fake::default()),
        "session-org-mismatch" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", session("org_9", "u1", false, Some(PROJECT_ID))),
                projects: proj(CredentialScope::User),
                ..Fake::default()
            },
        ),
        "session-private-other-owner" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", session("org_1", "u2", true, Some(PROJECT_ID))),
                projects: proj(CredentialScope::User),
                ..Fake::default()
            },
        ),
        "session-no-project" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", session("org_1", "u1", false, None)),
                ..Fake::default()
            },
        ),
        "session-project-missing" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", owned()),
                ..Fake::default()
            },
        ),
        "session-user-scope" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", owned()),
                projects: proj(CredentialScope::User),
                ..Fake::default()
            },
        ),
        "session-hybrid-scope" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", owned()),
                projects: proj(CredentialScope::Hybrid),
                ..Fake::default()
            },
        ),
        "session-factory-scope" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", owned()),
                projects: proj(CredentialScope::Factory),
                ..Fake::default()
            },
        ),
        "bound-run-hybrid" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", owned()),
                projects: proj(CredentialScope::Hybrid),
                binding: Some(RunBinding {
                    factory_project_id: PROJECT_ID.into(),
                }),
                ..Fake::default()
            },
        ),
        "bound-run-project-missing" => (
            user,
            s1(),
            Fake {
                sessions: session_map("s1", owned()),
                binding: Some(RunBinding {
                    factory_project_id: "7c1d2e3f-0000-4c6d-8e7f-901234567890".into(),
                }),
                ..Fake::default()
            },
        ),
        other => return Err(format!("no inputs mirror captured policy case {other}")),
    };
    Ok(PolicyCase {
        user,
        controller,
        fake,
    })
}

fn scope_name(scope: CredentialScope) -> &'static str {
    match scope {
        CredentialScope::User => "user",
        CredentialScope::Factory => "factory",
        CredentialScope::Hybrid => "hybrid",
    }
}

fn parse_scope(name: &str) -> Result<CredentialScope, String> {
    match name {
        "user" => Ok(CredentialScope::User),
        "factory" => Ok(CredentialScope::Factory),
        "hybrid" => Ok(CredentialScope::Hybrid),
        other => Err(format!("unknown scope {other}")),
    }
}

/// The tenant in the original's shape: `orgId` is omitted when there is no org.
fn tenant_json(tenant: &Tenant) -> Value {
    let mut map = Map::new();
    if let Some(org) = &tenant.org_id {
        map.insert("orgId".into(), json!(org));
    }
    map.insert("userId".into(), json!(tenant.user_id));
    map.insert(
        "credentialScope".into(),
        json!(scope_name(tenant.credential_scope)),
    );
    Value::Object(map)
}

fn pack_json(pack: &ModelPack) -> Value {
    let models: Vec<Value> = pack
        .models
        .iter()
        .map(|m| {
            let mut map = Map::new();
            map.insert("modelId".into(), json!(m.model_id));
            if let Some(level) = &m.thinking_level {
                map.insert("thinkingLevel".into(), json!(level));
            }
            Value::Object(map)
        })
        .collect();
    json!({"id": pack.id, "name": pack.name, "models": models})
}

fn personal_json(personal: &PersonalDefaults) -> Value {
    let mut map = Map::new();
    if let Some(level) = &personal.thinking_level {
        map.insert("thinkingLevel".into(), json!(level));
    }
    if let Some(model) = &personal.model_id {
        map.insert("modelId".into(), json!(model));
    }
    let packs: Vec<Value> = personal.model_packs.iter().map(pack_json).collect();
    map.insert("modelPacks".into(), Value::Array(packs));
    if let Some(default) = &personal.default_model_pack_id {
        map.insert("defaultModelPackId".into(), json!(default));
    }
    Value::Object(map)
}

fn policy_json(policy: &FactoryModelPolicy) -> Value {
    let mut map = Map::new();
    if let Some(id) = &policy.factory_project_id {
        map.insert("factoryProjectId".into(), json!(id));
    }
    if let Some(id) = &policy.factory_default_model_id {
        map.insert("factoryDefaultModelId".into(), json!(id));
    }
    map.insert("tenant".into(), tenant_json(&policy.tenant));
    Value::Object(map)
}

fn tenant_case(name: &str) -> Result<Value, String> {
    let user = match name {
        "tenant-bare-user" => Some(json!({"id": "u1", "organizationId": "org_1"})),
        "tenant-workos-id" => {
            Some(json!({"id": "u1", "workosId": "w1", "organizationId": "org_1"}))
        }
        "tenant-wrapper-session-org" => Some(json!({
            "user": {"id": "u1"},
            "session": {"activeOrganizationId": "org_2"},
        })),
        "tenant-no-org" => Some(json!({"id": "u1"})),
        "tenant-org-non-string" => Some(json!({"id": "u1", "organizationId": 7})),
        "tenant-no-id" => Some(json!({"organizationId": "org_1"})),
        "tenant-primitive" => Some(json!("u1")),
        "tenant-absent" => None,
        other => return Err(format!("no inputs mirror captured tenant case {other}")),
    };
    Ok(resolve_authenticated_credential_tenant(user.as_ref())
        .map_or(Value::Null, |tenant| tenant_json(&tenant)))
}

fn scope_case(name: &str) -> Result<Value, String> {
    let rest = name
        .strip_prefix("scope-")
        .ok_or_else(|| format!("bad scope case {name}"))?;
    let (scope, context) = rest
        .split_once('-')
        .ok_or_else(|| format!("bad scope case {name}"))?;
    let context = match context {
        "session" => ScopeContext::Session,
        "run" => ScopeContext::Run,
        other => return Err(format!("unknown context {other}")),
    };
    let scope = parse_scope(scope)?;
    Ok(json!(scope_name(effective_model_scope(scope, context))))
}

fn org_id_case(name: &str) -> Result<Value, String> {
    let org_id = match name {
        "org-tenant" => Some("org_1"),
        "personal-tenant" => None,
        other => return Err(format!("no inputs mirror captured org case {other}")),
    };
    let tenant = Tenant {
        org_id: org_id.map(str::to_owned),
        user_id: "u1".into(),
        credential_scope: CredentialScope::User,
    };
    Ok(json!(tenant_org_id(&tenant)))
}

/// Runs one policy scenario; a refusal is its message, else the policy or null.
fn policy_result(name: &str) -> Result<Value, Box<dyn Error>> {
    let case = policy_case(name)?;
    let deps = Deps {
        source_control: &case.fake,
        projects: &case.fake,
        work_items: &case.fake,
        model_defaults: &case.fake,
    };
    let ctx = RequestContext {
        user: case.user.as_ref(),
        controller: case.controller.as_ref().map(|c| c as &dyn Controller),
    };
    let result = resolve_factory_model_policy(&ctx, &deps);
    let calls = case.fake.calls.borrow().clone();
    let outcome = match result {
        Ok(policy) => json!({
            "output": policy.as_ref().map_or(Value::Null, policy_json),
            "calls": calls,
        }),
        Err(error) => json!({"error": error.0, "calls": calls}),
    };
    Ok(outcome)
}

fn routed_case(name: &str) -> Result<Value, Box<dyn Error>> {
    let (tenant, personal) = match name {
        "factory-scope" => (
            Tenant {
                org_id: Some("org_1".into()),
                user_id: "u1".into(),
                credential_scope: CredentialScope::Factory,
            },
            None,
        ),
        "user-scope" => (
            Tenant {
                org_id: Some("org_1".into()),
                user_id: "u1".into(),
                credential_scope: CredentialScope::User,
            },
            Some(PersonalDefaults {
                thinking_level: Some("high".into()),
                model_id: None,
                model_packs: vec![pack_p1()],
                default_model_pack_id: Some("p1".into()),
            }),
        ),
        other => return Err(format!("no inputs mirror captured routed case {other}").into()),
    };
    let fake = Fake {
        personal,
        ..Fake::default()
    };
    let deps = Deps {
        source_control: &fake,
        projects: &fake,
        work_items: &fake,
        model_defaults: &fake,
    };
    let output = routed_personal_defaults(&tenant, &deps)?;
    Ok(json!({
        "output": output.as_ref().map_or(Value::Null, personal_json),
        "calls": fake.calls.borrow().clone(),
    }))
}

/// The actual outcome for one captured case, in the fixture's shape.
fn actual(case: &Value) -> Result<Value, Box<dyn Error>> {
    let name = case["name"].as_str().ok_or("case without name")?;
    match case["kind"].as_str() {
        Some("tenant") => Ok(json!({"output": tenant_case(name)?})),
        Some("scope") => Ok(json!({"output": scope_case(name)?})),
        Some("org-id") => Ok(json!({"output": org_id_case(name)?})),
        Some("policy") => policy_result(name),
        Some("routed-personal") => routed_case(name),
        other => Err(format!("unknown kind {other:?}").into()),
    }
}

/// The captured outcome without its `name` and `kind` labels.
fn expected(case: &Value) -> Value {
    let mut map = case.as_object().cloned().unwrap_or_default();
    map.remove("name");
    map.remove("kind");
    Value::Object(map)
}

#[test]
fn replays_every_captured_policy_case() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE)?;
    assert!(!cases.is_empty(), "fixture must hold cases");
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        assert_eq!(actual(case)?, expected(case), "case {name}");
    }
    Ok(())
}
