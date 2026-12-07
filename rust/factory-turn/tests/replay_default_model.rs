//! Replays `fixtures/default_model_hydration.json`, captured from
//! `hydrateSessionDefaultModel` in `session/default-model-hydration.js` with a
//! provider that returns no model. Each case's final state, model switches,
//! default and subagent sets, state writes and source-control lookups must match
//! the capture exactly. `fixtures/default_model_provider.json` is captured with a
//! fake `routes/tenant-credentials.js` (Node module load hook) that returns a
//! model, throws, or returns nothing; its cases replay against the same port.

use std::cell::{Cell, RefCell};
use std::error::Error;

use factory_turn::FactoryError;
use factory_turn::default_model::{
    DefaultModelSession, ProviderDefaults, TenantPriming, hydrate_session_default_model,
};
use factory_turn::ports::{
    CredentialScope, Deps, HydrationReport, ModelDefaults, PersonalDefaults, Project, Projects,
    RunBinding, SessionState, SourceControl, SourceSession, WorkItems,
};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/default_model_hydration.json");
const PROVIDER_FIXTURE: &str = include_str!("fixtures/default_model_provider.json");

#[derive(Default)]
struct Log {
    switched: Vec<String>,
    set_default: Vec<String>,
    subagents: Vec<Value>,
    state_sets: Vec<Map<String, Value>>,
}

/// A session whose state records each write as the capture does: `undefined`
/// values are dropped from the recorded write and removed from the state.
struct Session {
    values: Map<String, Value>,
    log: Log,
    has_first_fn: bool,
    first_user: bool,
    current_model: String,
}

impl SessionState for Session {
    fn values(&self) -> &Map<String, Value> {
        &self.values
    }

    fn set(&mut self, updates: Vec<(&'static str, Option<Value>)>) -> Result<(), FactoryError> {
        let mut recorded = Map::new();
        for (key, value) in updates {
            match value {
                Some(value) => {
                    recorded.insert(key.to_owned(), value.clone());
                    self.values.insert(key.to_owned(), value);
                }
                None => {
                    self.values.remove(key);
                }
            }
        }
        self.log.state_sets.push(recorded);
        Ok(())
    }
}

impl DefaultModelSession for Session {
    fn session_id(&self) -> &str {
        "s1"
    }

    fn resource_id(&self) -> &str {
        "r1"
    }

    fn thread_id(&self) -> &str {
        "t1"
    }

    fn has_first_user_message(&self) -> bool {
        self.has_first_fn
    }

    fn first_user_message(&self, _thread_id: &str) -> Result<bool, FactoryError> {
        Ok(self.first_user)
    }

    fn current_model(&self) -> &str {
        &self.current_model
    }

    fn switch_model(&mut self, model_id: &str) -> Result<(), FactoryError> {
        self.log.switched.push(model_id.to_owned());
        Ok(())
    }

    fn set_default_model(&mut self, model_id: &str) {
        self.log.set_default.push(model_id.to_owned());
    }

    fn set_subagent_model(&mut self, model_id: &str, agent_type: &str) -> Result<(), FactoryError> {
        self.log
            .subagents
            .push(json!({"modelId": model_id, "agentType": agent_type}));
        Ok(())
    }
}

struct SourceRows {
    row: Option<SourceSession>,
    throws: bool,
    calls: Cell<usize>,
}

impl SourceControl for SourceRows {
    fn get_by_session_id(&self, _session_id: &str) -> Result<Option<SourceSession>, FactoryError> {
        self.calls.set(self.calls.get() + 1);
        if self.throws {
            return Err(FactoryError::new("source control lookup failed"));
        }
        Ok(self.row.clone())
    }
}

struct ProjectRows {
    rows: Vec<Project>,
}

impl Projects for ProjectRows {
    fn get_by_id(&self, id: &str) -> Result<Option<Project>, FactoryError> {
        Ok(self.rows.iter().find(|project| project.id == id).cloned())
    }
}

struct BindingRows {
    binding: Option<RunBinding>,
}

impl WorkItems for BindingRows {
    fn find_run_binding_by_thread(
        &self,
        _thread: &factory_turn::ports::ThreadRef,
    ) -> Result<Option<RunBinding>, FactoryError> {
        Ok(self.binding.clone())
    }
}

struct PersonalRows {
    row: Option<PersonalDefaults>,
    throws: bool,
}

impl ModelDefaults for PersonalRows {
    fn ensure_ready(&self) -> Result<(), FactoryError> {
        Ok(())
    }

    fn get(&self, _org_id: &str, _user_id: &str) -> Result<Option<PersonalDefaults>, FactoryError> {
        if self.throws {
            return Err(FactoryError::new("model defaults lookup failed"));
        }
        Ok(self.row.clone())
    }
}

struct NoPriming;

impl TenantPriming for NoPriming {
    fn prime(
        &self,
        _org_id: &str,
        _user_id: &str,
        _scope: CredentialScope,
    ) -> Result<(), FactoryError> {
        Ok(())
    }
}

/// A provider that resolves `model`, or fails when `fails` is set. Every call is
/// recorded in the shape the capture writes (`providerCalls`).
struct Provider {
    model: Option<String>,
    fails: bool,
    calls: RefCell<Vec<Value>>,
}

fn scope_name(scope: CredentialScope) -> &'static str {
    match scope {
        CredentialScope::User => "user",
        CredentialScope::Factory => "factory",
        CredentialScope::Hybrid => "hybrid",
    }
}

impl ProviderDefaults for Provider {
    fn resolve(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
        current_model: Option<&str>,
    ) -> Result<Option<String>, FactoryError> {
        self.calls.borrow_mut().push(json!({
            "tenant": {"orgId": org_id, "userId": user_id, "credentialScope": scope_name(scope)},
            "currentModel": current_model,
        }));
        if self.fails {
            return Err(FactoryError::new("provider default lookup failed"));
        }
        Ok(self.model.clone())
    }
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, Box<dyn Error>> {
    value
        .as_object()
        .ok_or_else(|| format!("{what} is not an object").into())
}

fn str_field(value: &Value, key: &str) -> Result<String, Box<dyn Error>> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{key} is not a string").into())
}

fn opt_str(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn flag(value: &Value, key: &str) -> Result<bool, Box<dyn Error>> {
    value[key]
        .as_bool()
        .ok_or_else(|| format!("{key} is not a bool").into())
}

fn scope(name: &str) -> Result<CredentialScope, Box<dyn Error>> {
    match name {
        "user" => Ok(CredentialScope::User),
        "factory" => Ok(CredentialScope::Factory),
        "hybrid" => Ok(CredentialScope::Hybrid),
        other => Err(format!("unknown modelScope {other}").into()),
    }
}

fn source_row(value: &Value) -> Result<Option<SourceSession>, Box<dyn Error>> {
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(SourceSession {
        org_id: opt_str(&value["orgId"]),
        user_id: str_field(value, "userId")?,
        is_private: false,
        factory_project_id: opt_str(&value["factoryProjectId"]),
    }))
}

fn project(value: &Value) -> Result<Project, Box<dyn Error>> {
    Ok(Project {
        id: str_field(value, "id")?,
        org_id: opt_str(&value["orgId"]),
        default_model_id: opt_str(&value["defaultModelId"]),
        model_scope: scope(&str_field(value, "modelScope")?)?,
        default_thinking_level: String::new(),
        model_packs: Vec::new(),
        default_model_pack_id: None,
    })
}

fn project_rows(value: &Value) -> Result<Vec<Project>, Box<dyn Error>> {
    object(value, "projects")?
        .values()
        .map(project)
        .collect::<Result<_, _>>()
}

fn binding(value: &Value) -> Result<Option<RunBinding>, Box<dyn Error>> {
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(RunBinding {
        factory_project_id: str_field(value, "factoryProjectId")?,
    }))
}

fn personal(value: &Value) -> Option<PersonalDefaults> {
    if value.is_null() {
        return None;
    }
    Some(PersonalDefaults {
        thinking_level: None,
        model_id: opt_str(&value["modelId"]),
        model_packs: Vec::new(),
        default_model_pack_id: None,
    })
}

fn fresh_session(initial: &Map<String, Value>) -> Session {
    Session {
        values: initial.clone(),
        log: Log::default(),
        has_first_fn: true,
        first_user: false,
        current_model: String::new(),
    }
}

#[test]
fn hydrate_matches_capture() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture.as_array().ok_or("fixture is not an array")?;
    assert!(!cases.is_empty());
    for case in cases {
        check_hydration_case(case)?;
    }
    Ok(())
}

fn check_hydration_case(case: &Value) -> TestResult {
    let name = case["name"].as_str().ok_or("case has no name")?;
    let input = &case["input"];
    let sources = SourceRows {
        row: source_row(&input["source"])?,
        throws: flag(input, "sourceThrows")?,
        calls: Cell::new(0),
    };
    let projects = ProjectRows {
        rows: project_rows(&input["projects"])?,
    };
    let bindings = BindingRows {
        binding: binding(&input["binding"])?,
    };
    let personal_rows = PersonalRows {
        row: personal(&input["personal"]),
        throws: flag(input, "personalThrows")?,
    };
    let deps = Deps {
        source_control: &sources,
        projects: &projects,
        work_items: &bindings,
        model_defaults: &personal_rows,
    };
    let mut session = Session {
        values: object(&case["initial"], name)?.clone(),
        log: Log::default(),
        has_first_fn: !flag(input, "noFirstUser")?,
        first_user: flag(input, "firstUser")?,
        current_model: str_field(input, "currentModel")?,
    };
    let provider = Provider {
        model: None,
        fails: false,
        calls: RefCell::new(Vec::new()),
    };
    let report = hydrate_session_default_model(&mut session, &deps, &NoPriming, &provider);

    assert_eq!(
        sources.calls.get() as u64,
        case["getBySession"].as_u64().ok_or("getBySession")?,
        "source lookups for {name}"
    );
    assert_session_log(case, name, &session)?;
    let throws = flag(input, "sourceThrows")? || flag(input, "personalThrows")?;
    assert_eq!(
        report.warnings.len(),
        usize::from(throws),
        "warnings for {name}"
    );
    Ok(())
}

fn assert_session_log(case: &Value, name: &str, session: &Session) -> TestResult {
    assert_eq!(
        &session.values,
        object(&case["state"], name)?,
        "final state for {name}"
    );
    assert_eq!(json!(session.log.switched), case["switch"], "switch {name}");
    assert_eq!(
        json!(session.log.set_default),
        case["setDefault"],
        "setDefault {name}"
    );
    assert_eq!(
        json!(session.log.subagents),
        case["subagent"],
        "subagent {name}"
    );
    assert_eq!(
        json!(session.log.state_sets),
        case["stateSets"],
        "state writes {name}"
    );
    Ok(())
}

/// A user-scoped project with no personal default, for the provider fallback.
fn hydrate_user_scope(provider: &Provider, current_model: &str) -> (Session, HydrationReport) {
    let sources = SourceRows {
        row: Some(SourceSession {
            org_id: Some("org_1".to_owned()),
            user_id: "u1".to_owned(),
            is_private: false,
            factory_project_id: Some("p1".to_owned()),
        }),
        throws: false,
        calls: Cell::new(0),
    };
    let projects = ProjectRows {
        rows: vec![Project {
            id: "p1".to_owned(),
            org_id: Some("org_1".to_owned()),
            default_model_id: Some("anthropic/factory-1".to_owned()),
            model_scope: CredentialScope::User,
            default_thinking_level: String::new(),
            model_packs: Vec::new(),
            default_model_pack_id: None,
        }],
    };
    let bindings = BindingRows { binding: None };
    let personal_rows = PersonalRows {
        row: None,
        throws: false,
    };
    let deps = Deps {
        source_control: &sources,
        projects: &projects,
        work_items: &bindings,
        model_defaults: &personal_rows,
    };
    let mut session = fresh_session(&Map::new());
    session.current_model = current_model.to_owned();
    let report = hydrate_session_default_model(&mut session, &deps, &NoPriming, provider);
    (session, report)
}

#[test]
fn hydrate_provider_matches_capture() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(PROVIDER_FIXTURE)?;
    assert!(!cases.is_empty(), "provider fixture has cases");
    for case in &cases {
        let name = case["name"].as_str().ok_or("case has no name")?;
        let input = &case["input"];
        let fails = flag(input, "fails")?;
        let provider = Provider {
            model: opt_str(&input["model"]),
            fails,
            calls: RefCell::new(Vec::new()),
        };
        let (session, report) = hydrate_user_scope(&provider, &str_field(input, "currentModel")?);
        assert_eq!(
            json!(*provider.calls.borrow()),
            case["providerCalls"],
            "provider calls {name}"
        );
        assert_eq!(json!(session.log.switched), case["switch"], "switch {name}");
        assert_eq!(
            json!(session.log.set_default),
            case["setDefault"],
            "setDefault {name}"
        );
        assert_eq!(
            Value::Array(session.log.subagents),
            case["subagent"],
            "subagent {name}"
        );
        assert_eq!(
            &session.values,
            object(&case["state"], name)?,
            "state {name}"
        );
        assert_eq!(report.warnings.len(), usize::from(fails), "warnings {name}");
    }
    Ok(())
}
