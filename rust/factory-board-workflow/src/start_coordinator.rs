//! Port of `FactoryStartCoordinator.prepare` (`rules/start-coordinator.js`):
//! prepare a work item's run session. Every outside call goes through
//! [`StartPorts`], so the decisions here are replayed against the captured
//! journal of the real coordinator.

mod credentials;
mod hydration;
mod js;
mod ports;
mod repository;
mod semantics;
mod session;

use serde_json::Value;

use credentials::TenantStore;
pub use credentials::TenantStores;
use hydration::{
    HydrateArgs, ModelPick, SessionModel, hydrate_factory_session, resolve_session_model,
};
use js::{field, get, nullish, object, path, read, template, truthy};
use repository::{
    RepositoryArgs, Resolution, Resolved, is_run_repository_instruction, repository_chosen_by_run,
    resolve_run_repository_from_intake, run_repository_instruction, session_repository_slug,
};
use semantics::{
    board_for_work_item, externally_authored, has_pull_request, is_pull_request_review_phase,
};
use session::{configure_thread, memory_resource, request_context, resolve_source_session};

pub use ports::{Failure, SourceControlHandle, StartConfig, StartPorts, call_array};

fn repository_error(code: &str, message: String) -> Failure {
    Failure::named("WorkItemRepositoryError", message).with("code", Value::String(code.to_string()))
}

/// The coordinator, built from how the original was constructed.
pub struct StartCoordinator<'a> {
    ports: &'a dyn StartPorts,
    config: &'a StartConfig,
    stores: &'a TenantStores,
    now_ms: i64,
}

/// The card a run is prepared for: the stored one, or the one the request describes.
struct RunItem {
    stored: Option<Value>,
    item: Value,
}

impl<'a> StartCoordinator<'a> {
    /// `stores` is the credential state that outlives a call; `now_ms` is the clock.
    pub fn new(
        ports: &'a dyn StartPorts,
        config: &'a StartConfig,
        stores: &'a TenantStores,
        now_ms: i64,
    ) -> Self {
        Self {
            ports,
            config,
            stores,
            now_ms,
        }
    }

    fn integration_id(&self, request: &Value) -> Result<Option<Value>, Failure> {
        match &self.config.source_control {
            SourceControlHandle::Handle { integration_id } => {
                Ok(Some(Value::String(integration_id.clone())))
            }
            SourceControlHandle::Factory => {
                let handle = self.ports.call("sourceControl.for", request.clone())?;
                if !truthy(&handle) {
                    return Err(Failure::error(
                        "Factory source control storage is unavailable",
                    ));
                }
                Ok(handle.get("integrationId").cloned())
            }
        }
    }

    fn session_model(
        &self,
        request: &Value,
        owner: Option<&Value>,
    ) -> Result<SessionModel, Failure> {
        if self.config.has_projects && self.config.has_model_defaults {
            return resolve_session_model(self.ports, request, owner);
        }
        Ok(SessionModel {
            scope: field(request, "modelScope"),
            model_id: field(request, "defaultModelId"),
        })
    }

    fn run_item(&self, request: &Value) -> Result<RunItem, Failure> {
        let work_item = request.get("workItem");
        let stored = if read(work_item, "id")?.is_some_and(truthy) {
            self.ports.call(
                "storage.get",
                object(vec![
                    ("orgId", field(request, "orgId")),
                    (
                        "id",
                        field(request.get("workItem").unwrap_or(&Value::Null), "id"),
                    ),
                ]),
            )?
        } else {
            Value::Null
        };
        if !nullish(&stored) {
            return Ok(RunItem {
                item: stored.clone(),
                stored: Some(stored),
            });
        }
        let metadata = read(read(work_item, "input")?, "metadata")?
            .cloned()
            .unwrap_or(Value::Null);
        let item = object(vec![
            ("metadata", Some(metadata.clone())),
            ("workItem", Some(object(vec![("metadata", Some(metadata))]))),
        ]);
        Ok(RunItem { stored: None, item })
    }

    /// The repository the run works in, and the slug its session is filed under.
    fn run_repository(
        &self,
        request: &Value,
        integration: Option<&Value>,
        source: &Value,
        run: &RunItem,
    ) -> Result<(Resolved, String), Failure> {
        let bound = get(source, "projectRepositoryId");
        let args = RepositoryArgs {
            ports: self.ports,
            integration,
            org_id: request.get("orgId"),
            factory_project_id: request.get("factoryProjectId"),
            item: &run.item,
            bound_project_repository_id: bound,
        };
        let repository = match resolve_run_repository_from_intake(&args, self.config.has_intake)? {
            Resolution::Unlinked(hint) => {
                return Err(repository_error("repository_unlinked", hint));
            }
            Resolution::Resolved(resolved) => resolved,
        };
        let same = &repository.project_repository_id == bound;
        if !same && !repository_chosen_by_run(&run.item, &repository.slug) {
            return Err(repository_error(
                "repository_mismatch",
                format!(
                    "This run session is bound to a different repository than {}.",
                    repository.slug
                ),
            ));
        }
        let own_slug = if same {
            repository.slug.clone()
        } else {
            session_repository_slug(self.ports, request.get("orgId"), bound)?
        };
        Ok((repository, own_slug))
    }

    /// `request.destinationStage ?? storedItem?.stages[0]`.
    fn run_stage(request: &Value, stored: Option<&Value>) -> Result<Option<Value>, Failure> {
        if let Some(destination) = request.get("destinationStage").filter(|d| !d.is_null()) {
            return Ok(Some(destination.clone()));
        }
        let Some(stored) = stored else {
            return Ok(None);
        };
        let stages = read(Some(stored), "stages")?;
        read(stages, "0")?;
        Ok(index_zero(stages))
    }

    /// Whether the run reviews a pull request attached to its card.
    fn reviews_attached_pull_request(
        &self,
        request: &Value,
        stored: Option<&Value>,
        stage: Option<&Value>,
    ) -> Result<bool, Failure> {
        let Some(stored) = stored else {
            return Ok(false);
        };
        if path(request, &["workItem", "role"]).as_str() != Some("review")
            || !has_pull_request(get(stored, "workItem"))?
        {
            return Ok(false);
        }
        if !self.config.has_boards {
            return Ok(true);
        }
        let boards = self.ports.call("boards.load", request.clone())?;
        let board = board_for_work_item(stored)
            .as_str()
            .map_or(&Value::Null, |key| get(&boards, key));
        is_pull_request_review_phase(board, stage)
    }

    fn untrusted_trust(&self, request: &Value, run: &RunItem, checkout: bool) -> bool {
        if checkout {
            return true;
        }
        match &run.stored {
            Some(stored) => {
                externally_authored(get(stored, "externalSource"), get(stored, "metadata"))
            }
            None => {
                let input = path(request, &["workItem", "input"]);
                externally_authored(get(input, "externalSource"), get(input, "metadata"))
            }
        }
    }

    fn base_ref(
        request: &Value,
        source: &Value,
        stored: Option<&Value>,
    ) -> Result<Option<Value>, Failure> {
        let metadata = match stored {
            Some(stored) => read(stored.get("workItem"), "metadata")?,
            None => read(read(request.get("workItem"), "input")?, "metadata")?,
        };
        let from_metadata = match metadata {
            Some(metadata) if !metadata.is_null() => metadata.get("baseBranch"),
            _ => None,
        };
        if truthy(get(source, "baseBranch")) {
            return Ok(field(source, "baseBranch"));
        }
        Ok(from_metadata
            .filter(|m| m.is_string() && truthy(m))
            .cloned())
    }

    fn start_session(
        &self,
        request: &Value,
        source: &Value,
        resource: &Option<Value>,
        context: Value,
        tags: &Value,
    ) -> Result<(), Failure> {
        self.ports.call(
            "controller.createSession",
            object(vec![
                ("id", field(source, "sessionId")),
                ("ownerId", field(request, "userId")),
                ("resourceId", resource.clone()),
                ("threadId", field(source, "sessionId")),
                ("requestContext", Some(context)),
                ("tags", Some(tags.clone())),
            ]),
        )?;
        Ok(())
    }

    fn plugin_instructions(
        &self,
        existing: &Value,
        instruction: String,
    ) -> Result<Vec<Value>, Failure> {
        let current = match get(existing, "pluginInstructions") {
            Value::Null => Vec::new(),
            Value::Array(items) => items.clone(),
            _ => {
                return Err(Failure::type_error(
                    "existingPluginInstructions.filter is not a function or its return value is not iterable",
                ));
            }
        };
        let mut kept = Vec::new();
        for item in current {
            let Some(text) = item.as_str() else {
                return Err(Failure::type_error(js::not_a_function(
                    &item,
                    "instruction",
                    "startsWith",
                    "",
                )));
            };
            if !is_run_repository_instruction(text) {
                kept.push(item);
            }
        }
        kept.push(Value::String(instruction));
        Ok(kept)
    }

    /// Record the run's facts on the session, prime its credentials, and give it its model.
    fn configure(
        &self,
        request: &Value,
        source: &Value,
        model: &SessionModel,
        setup: Setup,
    ) -> Result<(), Failure> {
        let existing = js_state_get(self.ports)?;
        let instructions = self.plugin_instructions(&existing, setup.instruction)?;
        let mut pairs = vec![
            ("factoryProjectId", field(&setup.tags, "factoryProjectId")),
            (
                "projectRepositoryId",
                field(&setup.tags, "projectRepositoryId"),
            ),
            ("factoryOrgId", field(request, "orgId")),
            ("factoryModelScope", model.scope.clone()),
            ("factoryOwnerUserId", field(source, "userId")),
            ("pluginInstructions", Some(Value::Array(instructions))),
        ];
        if setup.checkout {
            pairs.push(("untrustedCheckout", Some(Value::Bool(true))));
            pairs.push(("baseRef", setup.base_ref));
        }
        self.ports.call("session.state.set", object(pairs))?;
        self.hydrate(request, source, model)?;
        self.ports.call(
            "session.permissions.setForTool",
            object(vec![
                (
                    "toolName",
                    Some(Value::String("factory_report_outcome".to_string())),
                ),
                ("policy", Some(Value::String("allow".to_string()))),
            ]),
        )?;
        Ok(())
    }

    /// Prime the owner's credentials and apply the default model to the session.
    fn hydrate(
        &self,
        request: &Value,
        source: &Value,
        model: &SessionModel,
    ) -> Result<(), Failure> {
        let owner = source.get("userId");
        let store = TenantStore::new(
            self.stores,
            self.config,
            self.now_ms,
            (request.get("orgId"), owner),
            model.scope.clone(),
        );
        store.prime(self.ports)?;
        let role = template(request.get("workItem").and_then(|w| w.get("role")));
        let context_model = self
            .config
            .context_models
            .as_ref()
            .and_then(|models| js::lookup(models, &role));
        let args = HydrateArgs {
            org_id: get(request, "orgId"),
            model_scope: model.scope.clone(),
            owner_user_id: owner,
            default_model_id: context_model.or_else(|| model.model_id.clone().map(ModelPick::of)),
        };
        hydrate_factory_session(self.ports, &store, args)
    }

    fn move_to_destination(
        &self,
        request: &Value,
        prepared: &Value,
        item: &Value,
        destination: &Value,
    ) -> Result<Option<Value>, Failure> {
        let stages = read(Some(item), "stages")?;
        let one = matches!(
            js::length_of(stages)?,
            Some(Value::Number(n)) if n.as_f64() == Some(1.0)
        );
        if one && js::strict_eq(index_zero(stages).as_ref(), Some(destination)) {
            return Ok(field(item, "revision"));
        }
        if !self.config.has_board_engine {
            return Err(Failure::error("Factory board engine is unavailable."));
        }
        let transition = self.ports.call(
            "boardEngine.requestMove",
            move_request(request, item, destination)?,
        )?;
        if read(Some(&transition), "status")?.and_then(Value::as_str) == Some("rejected") {
            self.mark_pending(prepared, "failed")?;
            let reason = transition.get("reason").map(js::to_js_string);
            return Err(
                Failure::named("FactoryStartTransitionError", reason.unwrap_or_default())
                    .with("result", transition),
            );
        }
        Ok(field(&transition, "revision"))
    }

    fn mark_pending(&self, prepared: &Value, status: &str) -> Result<(), Failure> {
        let binding = read(read(Some(prepared), "binding")?, "id")?
            .cloned()
            .unwrap_or(Value::Null);
        call_array(
            self.ports,
            "storage.markPendingStart",
            vec![binding, Value::String(status.to_string())],
        )
        .map(|_| ())
    }

    fn start_run(
        &self,
        request: &Value,
        source: &Value,
        resource: &Option<Value>,
        thread_id: &Option<Value>,
    ) -> Result<Value, Failure> {
        let args = run_start_args(request, source, resource, thread_id);
        let prepared = self.ports.call("storage.prepareRunStart", args)?;
        let item = read(Some(&prepared), "item")?;
        self.ports.call(
            "session.thread.setSetting",
            object(vec![
                ("key", Some("factoryWorkItemId".into())),
                ("value", read(item, "id")?.cloned()),
            ]),
        )?;
        let item = item.unwrap_or(&Value::Null);
        let destination = get(request, "destinationStage");
        let revision = if truthy(destination) {
            self.move_to_destination(request, &prepared, item, destination)?
        } else {
            field(item, "revision")
        };
        self.mark_pending(&prepared, "sent")?;
        match prepared.get("pendingStart") {
            None => return Err(set_status_error("undefined")),
            Some(Value::Null) => return Err(set_status_error("null")),
            Some(_) => {}
        }
        Ok(object(vec![
            ("workItemId", field(item, "id")),
            ("bindingId", field(get(&prepared, "binding"), "id")),
            ("threadId", thread_id.clone()),
            ("resourceId", resource.clone()),
            ("sessionId", field(source, "sessionId")),
            ("branch", field(source, "branch")),
            ("revision", revision),
            ("kickoffStatus", Some("sent".into())),
            ("replayed", field(&prepared, "replayed")),
        ]))
    }

    /// `FactoryStartCoordinator.prepare`: the prepared run, or why it cannot start.
    pub fn prepare(&self, request: &Value) -> Result<Value, Failure> {
        let integration = self.integration_id(request)?;
        let source = resolve_source_session(self.ports, request)?;
        let model = self.session_model(request, source.get("userId"))?;
        let run = self.run_item(request)?;
        let (repository, own_slug) =
            self.run_repository(request, integration.as_ref(), &source, &run)?;
        let context = request_context(request);
        let stage = Self::run_stage(request, run.stored.as_ref())?;
        let attached =
            self.reviews_attached_pull_request(request, run.stored.as_ref(), stage.as_ref())?;
        let input = read(request.get("workItem"), "input")?;
        read(input, "externalSource")?;
        let checkout = path(request, &["workItem", "input", "externalSource", "type"]).as_str()
            == Some("pull-request")
            || attached;
        let base_ref = Self::base_ref(request, &source, run.stored.as_ref())?;
        let untrusted = self.untrusted_trust(request, &run, checkout);
        let resource = memory_resource(self.ports, request, &source, untrusted)?;
        let tags = object(vec![
            ("factoryProjectId", field(request, "factoryProjectId")),
            ("projectRepositoryId", field(&source, "projectRepositoryId")),
        ]);
        self.start_session(request, &source, &resource, context, &tags)?;
        let setup = Setup {
            tags,
            instruction: run_repository_instruction(&repository, &own_slug),
            checkout,
            base_ref,
        };
        self.configure(request, &source, &model, setup)?;
        let thread_id = configure_thread(self.ports, request)?;
        self.start_run(request, &source, &resource, &thread_id)
    }
}

/// What the session's state is set from, beyond the request and the model.
struct Setup {
    tags: Value,
    instruction: String,
    checkout: bool,
    base_ref: Option<Value>,
}

fn js_state_get(ports: &dyn StartPorts) -> Result<Value, Failure> {
    call_array(ports, "session.state.get", Vec::new())
}

fn set_status_error(on: &str) -> Failure {
    Failure::type_error(format!("Cannot set properties of {on} (setting 'status')"))
}

/// `value[0]` of an array, a string (its first UTF-16 unit), or an object.
fn index_zero(value: Option<&Value>) -> Option<Value> {
    match value? {
        Value::Array(items) => items.first().cloned(),
        Value::String(text) => {
            let mut units = text.encode_utf16();
            let first = units.next()?;
            String::from_utf16(&[first]).ok().map(Value::String)
        }
        Value::Object(map) => map.get("0").cloned(),
        _ => None,
    }
}

/// `request.startedBy`, else the user: a Factory principal starts as the system.
fn start_actor(request: &Value) -> Result<Value, Failure> {
    let user_id = request.get("userId");
    let kind = |kind: &str| object(vec![("type", Some(kind.into())), ("id", user_id.cloned())]);
    if let Some(started_by) = request.get("startedBy").filter(|s| !s.is_null()) {
        return Ok(started_by.clone());
    }
    let principal = match user_id {
        None | Some(Value::Null) => false,
        Some(Value::String(id)) => id.starts_with("factory-project:"),
        Some(_) => {
            return Err(Failure::type_error("userId?.startsWith is not a function"));
        }
    };
    Ok(kind(if principal { "system" } else { "human" }))
}

/// The request for the board engine to move a prepared card to its destination.
fn move_request(request: &Value, item: &Value, destination: &Value) -> Result<Value, Failure> {
    let identity = format!("start:{}:transition", template(request.get("kickoffKey")));
    Ok(object(vec![
        ("orgId", field(request, "orgId")),
        ("factoryProjectId", field(request, "factoryProjectId")),
        ("workItemId", field(item, "id")),
        ("board", Some(board_for_work_item(item))),
        ("stage", Some(destination.clone())),
        ("expectedRevision", field(item, "revision")),
        ("actor", Some(start_actor(request)?)),
        (
            "ingress",
            Some(object(vec![
                ("type", Some("human".into())),
                ("identity", Some(Value::String(identity))),
            ])),
        ),
        ("cause", Some("run_start".into())),
    ]))
}

/// What the run storage is asked to prepare.
fn run_start_args(
    request: &Value,
    source: &Value,
    resource: &Option<Value>,
    thread_id: &Option<Value>,
) -> Value {
    let work_item = get(request, "workItem");
    object(vec![
        ("orgId", field(request, "orgId")),
        ("userId", field(request, "userId")),
        ("factoryProjectId", field(request, "factoryProjectId")),
        (
            "workItem",
            Some(object(vec![
                ("id", field(work_item, "id")),
                ("input", field(work_item, "input")),
            ])),
        ),
        ("role", field(work_item, "role")),
        ("expectedBindingId", field(request, "expectedBindingId")),
        (
            "session",
            Some(object(vec![
                ("sessionId", field(source, "sessionId")),
                ("branch", field(source, "branch")),
                ("threadId", thread_id.clone()),
            ])),
        ),
        ("resourceId", resource.clone()),
        ("kickoffKey", field(request, "kickoffKey")),
        ("kickoffMessage", Some(Value::Null)),
    ])
}
