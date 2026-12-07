//! Replays `fixtures/routed_model_defaults.json`, captured from the original
//! `routed-model-defaults.js` and `credential-policy.js`, against
//! `routed_model_defaults` and `credential_policy`. The scenario inputs below
//! mirror the capture script; the fixture holds the outputs and the ordered
//! dependency reads the original made.

use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;

use factory_turn::FactoryError;
use factory_turn::model_packs::{ModelPack, ModelPackSet, PackModel};
use factory_turn::ports::{
    CredentialScope, Deps, ModelDefaults, PersonalDefaults, Project, Projects, RunBinding,
    SourceControl, SourceSession, ThreadRef, WorkItems,
};
use factory_turn::request::{Controller, RequestContext};
use factory_turn::routed_model_defaults::{
    RoutedWarning, resolve_routed_model_defaults, resolve_session_model_route,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/routed_model_defaults.json");
const PROJECT_ID: &str = "7c1d2e3f-4a5b-4c6d-8e7f-901234567890";

/// The fake storage every scenario reads through; records reads in order.
#[derive(Default)]
struct Fake {
    sessions: HashMap<String, SourceSession>,
    projects: HashMap<String, Project>,
    personal: Option<PersonalDefaults>,
    personal_throws: bool,
    projects_throws: bool,
    binding: Option<RunBinding>,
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
        if self.projects_throws {
            return Err(FactoryError::new("projects down"));
        }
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
        Ok(())
    }

    fn get(&self, org_id: &str, user_id: &str) -> Result<Option<PersonalDefaults>, FactoryError> {
        self.calls
            .borrow_mut()
            .push(format!("personal:{org_id}:{user_id}"));
        if self.personal_throws {
            return Err(FactoryError::new("db down"));
        }
        Ok(self.personal.clone())
    }
}

/// The controller a scenario runs under; records thread-setting writes.
struct Ctrl {
    session_id: Option<String>,
    resource_id: Option<String>,
    state_project: Option<String>,
    stored: Option<Value>,
    set_throws: bool,
    sets: RefCell<Vec<(String, Value)>>,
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
        self.state_project.as_deref()
    }
    fn session_model_id(&self) -> Option<&str> {
        Some("anthropic/a-1")
    }
    fn thread_setting(&self, _key: &str) -> Result<Option<Value>, FactoryError> {
        Ok(self.stored.clone())
    }
    fn set_thread_setting(&self, key: &str, value: Value) -> Result<(), FactoryError> {
        self.sets.borrow_mut().push((key.to_owned(), value));
        if self.set_throws {
            return Err(FactoryError::new("settings down"));
        }
        Ok(())
    }
}

fn ctrl() -> Ctrl {
    Ctrl {
        session_id: Some("s1".into()),
        resource_id: Some("r1".into()),
        state_project: None,
        stored: None,
        set_throws: false,
        sets: RefCell::new(Vec::new()),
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

fn project(scope: CredentialScope) -> Project {
    Project {
        id: PROJECT_ID.into(),
        org_id: Some("org_1".into()),
        default_model_id: Some("anthropic/a-1".into()),
        model_scope: scope,
        default_thinking_level: "low".into(),
        model_packs: vec![pack_p1()],
        default_model_pack_id: Some("p1".into()),
    }
}

fn session_row() -> SourceSession {
    SourceSession {
        org_id: Some("org_1".into()),
        user_id: "u1".into(),
        is_private: false,
        factory_project_id: Some(PROJECT_ID.into()),
    }
}

fn personal(
    thinking: Option<&str>,
    packs: Vec<ModelPack>,
    default: Option<&str>,
) -> PersonalDefaults {
    PersonalDefaults {
        thinking_level: thinking.map(str::to_owned),
        model_id: None,
        model_packs: packs,
        default_model_pack_id: default.map(str::to_owned),
    }
}

fn user_principal() -> Value {
    json!({ "id": "u1", "organizationId": "org_1" })
}

/// One scenario's inputs. `context` is false for the absent request context.
struct Case {
    context: bool,
    user: Option<Value>,
    ctrl: Option<Ctrl>,
    fake: Fake,
}

fn with_sessions(sessions: &[(&str, SourceSession)]) -> HashMap<String, SourceSession> {
    sessions
        .iter()
        .map(|(id, row)| ((*id).to_owned(), row.clone()))
        .collect()
}

fn with_projects(projects: Vec<Project>) -> HashMap<String, Project> {
    projects.into_iter().map(|p| (p.id.clone(), p)).collect()
}

fn scenario(name: &str) -> Result<Case, String> {
    anonymous_scenario(name)
        .or_else(|| personal_scenario(name))
        .or_else(|| fallback_scenario(name))
        .or_else(|| session_scenario(name))
        .ok_or_else(|| format!("no scenario named {name}"))
}

fn anon_case(ctrl: Option<Ctrl>, fake: Fake) -> Case {
    Case {
        context: true,
        user: None,
        ctrl,
        fake,
    }
}

fn principal_case(ctrl: Option<Ctrl>, fake: Fake) -> Case {
    Case {
        context: true,
        user: Some(user_principal()),
        ctrl,
        fake,
    }
}

/// Requests with no authenticated principal.
fn anonymous_scenario(name: &str) -> Option<Case> {
    let s1 = || with_sessions(&[("s1", session_row())]);
    let p = || with_projects(vec![project(CredentialScope::User)]);
    let case = match name {
        "no-request-context" => Case {
            context: false,
            user: None,
            ctrl: None,
            fake: Fake::default(),
        },
        "no-controller" => anon_case(None, Fake::default()),
        "anonymous-session-project" => anon_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                projects: p(),
                ..Fake::default()
            },
        ),
        "anonymous-state-project-no-session" => anon_case(
            Some(Ctrl {
                state_project: Some(PROJECT_ID.into()),
                ..ctrl()
            }),
            Fake {
                projects: p(),
                ..Fake::default()
            },
        ),
        "anonymous-resource-uuid-no-session" => anon_case(
            Some(Ctrl {
                session_id: None,
                resource_id: Some(PROJECT_ID.into()),
                ..ctrl()
            }),
            Fake {
                projects: p(),
                ..Fake::default()
            },
        ),
        "anonymous-session-missing-project" => anon_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                ..Fake::default()
            },
        ),
        _ => return None,
    };
    Some(case)
}

/// Principal requests whose session resolves to the principal's own defaults.
fn personal_scenario(name: &str) -> Option<Case> {
    personal_defaults_scenario(name).or_else(|| personal_failure_scenario(name))
}

/// Personal defaults present, absent, or in a factory-scope project.
fn personal_defaults_scenario(name: &str) -> Option<Case> {
    let s1 = || with_sessions(&[("s1", session_row())]);
    let p = || with_projects(vec![project(CredentialScope::User)]);
    let case = match name {
        "user-personal-defaults" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                projects: p(),
                personal: Some(personal(Some("high"), vec![pack_p1()], Some("p1"))),
                ..Fake::default()
            },
        ),
        "user-personal-null" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                projects: p(),
                personal: None,
                ..Fake::default()
            },
        ),
        _ => return None,
    };
    Some(case)
}

/// Project or personal reads that throw, and the factory-scope project case.
fn personal_failure_scenario(name: &str) -> Option<Case> {
    let s1 = || with_sessions(&[("s1", session_row())]);
    let p = || with_projects(vec![project(CredentialScope::User)]);
    let case = match name {
        "projects-read-throws" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                projects: p(),
                projects_throws: true,
                ..Fake::default()
            },
        ),
        "unsigned-projects-read-throws" => anon_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                projects: p(),
                projects_throws: true,
                ..Fake::default()
            },
        ),
        "user-personal-throws" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                projects: p(),
                personal_throws: true,
                ..Fake::default()
            },
        ),
        "user-factory-scope-project" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                projects: with_projects(vec![project(CredentialScope::Factory)]),
                personal: Some(personal(Some("high"), vec![], None)),
                ..Fake::default()
            },
        ),
        _ => return None,
    };
    Some(case)
}

/// Hybrid-scope personal defaults and a principal resource with no session row.
fn fallback_scenario(name: &str) -> Option<Case> {
    let s1 = || with_sessions(&[("s1", session_row())]);
    let case = match name {
        "user-hybrid-session-personal" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                projects: with_projects(vec![project(CredentialScope::Hybrid)]),
                personal: Some(personal(Some("xhigh"), vec![], None)),
                ..Fake::default()
            },
        ),
        "principal-no-session-user-resource" => principal_case(
            Some(Ctrl {
                session_id: Some("s9".into()),
                resource_id: Some("u1".into()),
                ..ctrl()
            }),
            Fake {
                personal: Some(personal(Some("low"), vec![], None)),
                ..Fake::default()
            },
        ),
        _ => return None,
    };
    Some(case)
}

/// Principal requests refused on ownership, organisation, or a missing project.
fn session_scenario(name: &str) -> Option<Case> {
    let s1 = || with_sessions(&[("s1", session_row())]);
    let p = || with_projects(vec![project(CredentialScope::User)]);
    let case = match name {
        "private-other-owner-refused" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: with_sessions(&[(
                    "s1",
                    SourceSession {
                        is_private: true,
                        user_id: "u2".into(),
                        ..session_row()
                    },
                )]),
                projects: p(),
                ..Fake::default()
            },
        ),
        "org-mismatch-refused" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: with_sessions(&[(
                    "s1",
                    SourceSession {
                        org_id: Some("org_9".into()),
                        ..session_row()
                    },
                )]),
                projects: p(),
                ..Fake::default()
            },
        ),
        "principal-missing-project-refused" => principal_case(
            Some(ctrl()),
            Fake {
                sessions: s1(),
                ..Fake::default()
            },
        ),
        _ => return None,
    };
    Some(case)
}

fn pack_set_json(set: &ModelPackSet) -> Value {
    let packs: Vec<Value> = set
        .model_packs
        .iter()
        .map(|pack| {
            let models: Vec<Value> = pack
                .models
                .iter()
                .map(|m| json!({ "modelId": m.model_id, "thinkingLevel": m.thinking_level }))
                .collect();
            json!({ "id": pack.id, "name": pack.name, "models": models })
        })
        .collect();
    json!({ "modelPacks": packs, "defaultModelPackId": set.default_model_pack_id })
}

fn str_array(value: &Value) -> Result<Vec<String>, String> {
    value
        .as_array()
        .ok_or("calls is not an array")?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "call is not a string".to_owned())
        })
        .collect()
}

fn model_pack_json(models: &[PackModel]) -> Value {
    Value::Array(
        models
            .iter()
            .map(|m| json!({ "modelId": m.model_id, "thinkingLevel": m.thinking_level }))
            .collect(),
    )
}

#[test]
fn routed_defaults_match_the_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["resolveRoutedModelDefaults"]
        .as_array()
        .ok_or("missing resolveRoutedModelDefaults")?;
    assert_eq!(cases.len(), 17, "fixture case count");
    for entry in cases {
        let name = entry["name"].as_str().ok_or("case name")?;
        let case = scenario(name)?;
        let user = case.user.clone();
        let ctrl = case.ctrl;
        let ctx = RequestContext::new(user.as_ref(), ctrl.as_ref().map(|c| c as &dyn Controller));
        let deps = Deps {
            source_control: &case.fake,
            projects: &case.fake,
            work_items: &case.fake,
            model_defaults: &case.fake,
        };
        let routed = resolve_routed_model_defaults(case.context.then_some(&ctx), &deps);
        let actual = json!({
            "thinkingLevel": routed.defaults.thinking_level,
            "modelPackSet": pack_set_json(&routed.defaults.model_pack_set),
        });
        assert_eq!(actual, entry["output"], "output for {name}");
        assert_eq!(
            warnings_json(&routed.warnings),
            entry["warnings"],
            "warnings for {name}"
        );
        assert_eq!(
            case.fake.calls.borrow().clone(),
            str_array(&entry["calls"])?,
            "dependency reads for {name}"
        );
    }
    Ok(())
}

#[test]
fn session_route_matches_the_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let routes = fixture["resolveSessionModelRoute"]
        .as_array()
        .ok_or("missing resolveSessionModelRoute")?;
    assert_eq!(routes.len(), 5, "fixture route count");
    for entry in routes {
        let name = entry["name"].as_str().ok_or("route name")?;
        let (user, ctrl, fake, context) = route_case(name)?;
        let ctx = RequestContext::new(user.as_ref(), ctrl.as_ref().map(|c| c as &dyn Controller));
        let deps = Deps {
            source_control: &fake,
            projects: &fake,
            work_items: &fake,
            model_defaults: &fake,
        };
        let route = resolve_session_model_route(context.then_some(&ctx), &deps)?;
        assert_eq!(
            model_pack_json(&route.models),
            entry["output"],
            "route output for {name}"
        );
        assert_eq!(
            warnings_json(&route.warnings),
            entry["warnings"],
            "route warnings for {name}"
        );
        assert_eq!(
            Value::Array(stamps(ctrl.as_ref())),
            entry["stamped"],
            "stamps for {name}"
        );
    }
    Ok(())
}

/// The principal, controller, fake rows and context flag for one captured route.
fn route_case(name: &str) -> Result<(Option<Value>, Option<Ctrl>, Fake, bool), String> {
    match name {
        "stored-default" => Ok(stored_route(Some(json!({ "kind": "default" })))),
        "stored-model-no-pack" => Ok(stored_route(Some(json!({ "kind": "model" })))),
        "stamp-throws" => Ok((
            Some(user_principal()),
            Some(Ctrl {
                set_throws: true,
                ..ctrl()
            }),
            Fake {
                sessions: with_sessions(&[("s1", session_row())]),
                projects: with_projects(vec![project(CredentialScope::User)]),
                personal: Some(personal(Some("high"), vec![pack_p1()], Some("p1"))),
                ..Fake::default()
            },
            true,
        )),
        "unstored-matching-model-stamps-default" => Ok(stored_route(None)),
        "no-controller" => Ok((None, None, Fake::default(), false)),
        other => Err(format!("no route scenario named {other}")),
    }
}

fn stored_route(stored: Option<Value>) -> (Option<Value>, Option<Ctrl>, Fake, bool) {
    let fake = Fake {
        sessions: with_sessions(&[("s1", session_row())]),
        projects: with_projects(vec![project(CredentialScope::User)]),
        personal: Some(personal(Some("high"), vec![pack_p1()], Some("p1"))),
        ..Fake::default()
    };
    (
        Some(user_principal()),
        Some(Ctrl { stored, ..ctrl() }),
        fake,
        true,
    )
}

/// The `{message, error}` warnings a read or route raised, in order.
fn warnings_json(warnings: &[RoutedWarning]) -> Value {
    Value::Array(
        warnings
            .iter()
            .map(|w| json!({ "message": w.message, "error": w.error.0 }))
            .collect(),
    )
}

/// The memoized read: two calls on one context read the dependencies once, and
/// only the performing call reports the warning. Sequential and concurrent
/// captures are the same here because the Rust read is synchronous.
#[test]
fn memoized_reads_match_the_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let entries = fixture["memoizedReads"]
        .as_array()
        .ok_or("missing memoizedReads")?;
    assert_eq!(entries.len(), 2, "memo case count");
    for entry in entries {
        let name = entry["name"].as_str().ok_or("memo name")?;
        let case = scenario("user-personal-throws")?;
        let user = case.user.clone();
        let ctrl = case.ctrl;
        let ctx = RequestContext::new(user.as_ref(), ctrl.as_ref().map(|c| c as &dyn Controller));
        let deps = Deps {
            source_control: &case.fake,
            projects: &case.fake,
            work_items: &case.fake,
            model_defaults: &case.fake,
        };
        let mut outputs = Vec::new();
        let mut warnings = Vec::new();
        for _ in 0..2 {
            let routed = resolve_routed_model_defaults(Some(&ctx), &deps);
            outputs.push(json!({
                "thinkingLevel": routed.defaults.thinking_level,
                "modelPackSet": pack_set_json(&routed.defaults.model_pack_set),
            }));
            warnings.push(warnings_json(&routed.warnings));
        }
        assert_eq!(
            Value::Array(outputs),
            entry["outputs"],
            "outputs for {name}"
        );
        assert_eq!(
            Value::Array(warnings),
            entry["warnings"],
            "warnings for {name}"
        );
        assert_eq!(
            case.fake.calls.borrow().clone(),
            str_array(&entry["calls"])?,
            "dependency reads for {name}"
        );
    }
    Ok(())
}

/// The `(key, value)` writes the route stamped on the controller, as captured.
fn stamps(ctrl: Option<&Ctrl>) -> Vec<Value> {
    ctrl.map(|c| {
        c.sets
            .borrow()
            .iter()
            .map(|(key, value)| json!({ "key": key, "value": value }))
            .collect()
    })
    .unwrap_or_default()
}
