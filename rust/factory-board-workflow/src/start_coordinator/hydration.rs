//! What a run's session is given before it starts: the model policy
//! (`resolveFactorySessionModel`), the organization seed (`seedSessionOrg`),
//! and the default model with its subagents (`hydrateFactorySession`).

use serde_json::{Map, Value};

use super::credentials::TenantStore;
use super::js::{get, nullish, object, str_of, strict_eq, truthy};
use super::ports::{Failure, StartPorts, call_array, warn};

/// The model scope and default model a run's session works under; `None` is
/// JavaScript's `undefined`.
#[derive(Debug, Clone)]
pub struct SessionModel {
    pub scope: Option<Value>,
    pub model_id: Option<Value>,
}

fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

fn with_model(scope: &str, model_id: &Value) -> SessionModel {
    SessionModel {
        scope: Some(Value::String(scope.to_string())),
        model_id: truthy(model_id).then(|| model_id.clone()),
    }
}

/// `resolveFactorySessionModel` for a run.
pub fn resolve_session_model(
    ports: &dyn StartPorts,
    request: &Value,
    owner_user_id: Option<&Value>,
) -> Result<SessionModel, Failure> {
    let unavailable = || Failure::error("Factory model policy is unavailable.");
    let project_id = get(request, "factoryProjectId");
    if !truthy(project_id) {
        return Err(unavailable());
    }
    let project = ports.call(
        "projects.getById",
        object(vec![("id", Some(project_id.clone()))]),
    )?;
    if !truthy(&project) || !strict_eq(project.get("orgId"), request.get("orgId")) {
        return Err(unavailable());
    }
    let scope = str_of(get(&project, "modelScope"));
    if scope == "factory" || scope == "hybrid" {
        return Ok(with_model("factory", get(&project, "defaultModelId")));
    }
    let org_id = request.get("orgId");
    let looked_up = ports.call(
        "modelDefaults.get",
        object(vec![
            ("orgId", org_id.cloned()),
            ("userId", owner_user_id.cloned()),
        ]),
    );
    match looked_up {
        Ok(default) => Ok(with_model("user", get(&default, "modelId"))),
        Err(error) => {
            warn(
                ports,
                "[Factory] Owner default model lookup failed; using the mode default model",
                object(vec![
                    ("orgId", org_id.cloned()),
                    ("ownerUserId", owner_user_id.cloned()),
                    ("error", Some(Value::String(error.message))),
                ]),
            )?;
            Ok(SessionModel {
                scope: Some(Value::String("user".to_string())),
                model_id: None,
            })
        }
    }
}

fn seed_org_inner(ports: &dyn StartPorts, org_id: &str) -> Result<(), Failure> {
    let resolved = org_id.trim_matches(is_js_whitespace);
    let state = call_array(ports, "session.state.get", Vec::new())?;
    let state = if nullish(&state) {
        Value::Object(Map::new())
    } else {
        state
    };
    if resolved.is_empty() {
        if get(&state, "factoryOrgUnresolved") != &Value::Bool(true) {
            ports.call(
                "session.state.set",
                object(vec![("factoryOrgUnresolved", Some(Value::Bool(true)))]),
            )?;
        }
        return Ok(());
    }
    let mut updates = Vec::new();
    if get(&state, "factoryOrgId").as_str() != Some(resolved) {
        updates.push(("factoryOrgId", Some(Value::String(resolved.to_string()))));
    }
    if truthy(get(&state, "factoryOrgUnresolved")) {
        updates.push(("factoryOrgUnresolved", Some(Value::Bool(false))));
    }
    if updates.is_empty() {
        return Ok(());
    }
    ports.call("session.state.set", object(updates)).map(|_| ())
}

/// `seedSessionOrg`: best effort, never fails the run.
fn seed_session_org(ports: &dyn StartPorts, org_id: &Value) -> Result<(), Failure> {
    match seed_org_inner(ports, org_id.as_str().unwrap_or("")) {
        Ok(()) => Ok(()),
        Err(error) => call_array(
            ports,
            "console.warn",
            vec![
                Value::String(
                    "[Factory org seed] Unable to record the session organization.".to_string(),
                ),
                error.to_logged(),
            ],
        )
        .map(|_| ()),
    }
}

/// What `hydrateFactorySession` is given.
pub struct HydrateArgs<'a> {
    pub org_id: &'a Value,
    pub model_scope: Option<Value>,
    pub owner_user_id: Option<&'a Value>,
    pub default_model_id: Option<ModelPick>,
}

/// A default model as the coordinator's value: `truthy` says whether it passes
/// `if (model)`. A callable inherited from `Object.prototype` is truthy yet
/// serializes as `null`.
#[derive(Debug, Clone)]
pub struct ModelPick {
    pub value: Value,
    pub truthy: bool,
}

impl ModelPick {
    pub fn of(value: Value) -> Self {
        let truthy = truthy(&value);
        Self { value, truthy }
    }
}

fn pick_default_model(ports: &dyn StartPorts, store: &TenantStore) -> Result<Value, Failure> {
    let mode = call_array(ports, "session.mode.resolve", Vec::new())?;
    let mode_model = get(&mode, "defaultModelId").clone();
    match store.provider_default_model(ports, &mode_model) {
        Ok(Some(model)) => Ok(Value::String(model)),
        Ok(None) => Ok(mode_model),
        Err(error) => {
            warn(
                ports,
                "[Factory Start] Failed to resolve a provider default model",
                object(vec![("error", Some(Value::String(error.message)))]),
            )?;
            Ok(mode_model)
        }
    }
}

fn apply_subagent_models(ports: &dyn StartPorts, model_id: &Value) -> Result<(), Failure> {
    // A callable model has no JSON form: it drops out of every record.
    let model = (!model_id.is_null()).then(|| model_id.clone());
    for agent_type in ["explore", "plan", "execute"] {
        let args = object(vec![
            ("modelId", model.clone()),
            ("agentType", Some(Value::String(agent_type.to_string()))),
        ]);
        if let Err(error) = ports.call("session.subagents.model.set", args) {
            warn(
                ports,
                "[Factory Start] Failed to apply scoped default subagent model",
                object(vec![
                    ("agentType", Some(Value::String(agent_type.to_string()))),
                    ("modelId", model.clone()),
                    ("error", Some(Value::String(error.message))),
                ]),
            )?;
        }
    }
    Ok(())
}

/// `hydrateFactorySession`: apply the scope, owner, and default model to the
/// session. The model switch is best effort.
pub fn hydrate_factory_session(
    ports: &dyn StartPorts,
    store: &TenantStore,
    args: HydrateArgs,
) -> Result<(), Failure> {
    seed_session_org(ports, args.org_id)?;
    ports.call(
        "session.state.set",
        object(vec![
            ("factoryModelScope", args.model_scope.clone()),
            ("factoryOwnerUserId", args.owner_user_id.cloned()),
        ]),
    )?;
    let chosen = args.default_model_id.filter(|model| model.truthy);
    let selected = match chosen {
        Some(model) => model.value,
        None => {
            let picked = pick_default_model(ports, store)?;
            if !truthy(&picked) {
                return Ok(());
            }
            picked
        }
    };
    if let Err(error) = ports.call("session.model.switch", selected.clone()) {
        warn(
            ports,
            "[Factory Start] Failed to apply scoped default model",
            object(vec![
                ("modelId", (!selected.is_null()).then(|| selected.clone())),
                ("error", Some(Value::String(error.message))),
            ]),
        )?;
    }
    apply_subagent_models(ports, &selected)
}
