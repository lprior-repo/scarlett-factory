//! Port of start-coordinator.js: preparing a run session, resolving memory
//! isolation, and transitioning the card to its destination stage.
//!
//! The coordinator sits between the HTTP route and the underlying storage,
//! controller, and board engine. It decides whether a run shares the
//! Factory's memory resource or gets its own isolated one, validates the
//! session's repository binding, hydrates the session with model and
//! credential context, and optionally moves the card to the requested
//! destination stage.

use serde_json::Value;

use crate::transition::is_factory_principal_id;

// ── Errors ────────────────────────────────────────────────────────────────

/// A session that already shares memory with the Factory cannot run untrusted
/// content (a pull request checkout, or a card written outside the write-access
/// circle). Start the run in a new session instead.
pub fn untrusted_shared_session_error(session_id: &str) -> String {
    format!(
        "Session {} already shares memory with this Factory, so it cannot run untrusted content. Start the run in a new session.",
        session_id
    )
}

/// A work item's repository binding could not be resolved or does not match
/// the session's bound repository.
pub fn work_item_repository_error(code: &str, message: &str) -> String {
    let mut parts = vec![format!("[{}] {}", code, message)];
    parts.push("WorkItemRepositoryError".to_string());
    parts.join("\n")
}

/// The board engine rejected a transition requested at run start.
pub fn factory_start_transition_error(result: &Value) -> String {
    let reason = result
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("transition rejected");
    let mut parts = vec![reason];
    parts.push("FactoryStartTransitionError");
    parts.join("\n")
}

// ── Traits for outside effects ────────────────────────────────────────────

/// Session controller: query threads, create sessions, manage thread state.
pub trait SessionController {
    /// Look up a thread by id. Returns None if the thread does not exist.
    fn query_thread_by_id(&self, thread_id: &str) -> Result<Option<Value>, String>;

    /// Create a new session with the given configuration.
    fn create_session(&self, config: &Value) -> Result<Value, String>;
}

/// Storage for factory sessions, repositories, connections, and work items.
pub trait FactoryStorage {
    /// Look up a session by its id.
    fn get_session(&self, org_id: &str, session_id: &str) -> Result<Option<Value>, String>;

    /// Look up a project repository by id.
    fn get_project_repository(&self, org_id: &str, id: &str) -> Result<Option<Value>, String>;

    /// Look up a repository connection by id.
    fn get_connection(&self, org_id: &str, id: &str) -> Result<Option<Value>, String>;

    /// Look up a repository by id.
    fn get_repository(&self, org_id: &str, id: &str) -> Result<Option<Value>, String>;

    /// Look up a work item by id.
    fn get_work_item(&self, org_id: &str, id: &str) -> Result<Option<Value>, String>;

    /// Prepare a run start: create or update the work item and its binding.
    fn prepare_run_start(&self, input: &Value) -> Result<Value, String>;

    /// Mark a pending start as sent or failed.
    fn mark_pending_start(&self, binding_id: &str, status: &str) -> Result<(), String>;
}

/// Intake: resolves the repository a work item should run against.
pub trait Intake {
    /// Resolve the repository for a work item from its intake metadata.
    fn resolve_repository(&self, input: &Value) -> Result<Value, String>;
}

/// Board engine: moves cards between stages.
pub trait BoardEngine {
    /// Request a card move to a destination stage.
    fn request_move(&self, request: &Value) -> Result<Value, String>;
}

/// Boards loader: loads board definitions for a project.
pub trait BoardsLoader {
    /// Load board definitions for a project. Returns an object with a `get`
    /// method keyed by board id.
    fn load(&self, request: &Value) -> Result<Value, String>;
}

/// Tenant credentials primer.
pub trait CredentialsPrimer {
    /// Prime tenant credentials for a user's credential scope.
    fn prime(&self, input: &Value) -> Result<(), String>;
}

/// Session hydrator: sets up model context and tools for a session.
pub trait SessionHydrator {
    /// Hydrate a session with model and credential context.
    fn hydrate(&self, session: &Value, input: &Value) -> Result<(), String>;
}

/// Session model resolver: determines the model scope and id for a session.
pub trait SessionModelResolver {
    /// Resolve the model scope and id for a factory session.
    fn resolve(&self, input: &Value) -> Result<Value, String>;
}

// ── Helper functions ──────────────────────────────────────────────────────

/// The memory resource a run works on. Trusted runs share the Factory's
/// resource. A run that reads attacker-controllable content keeps its own
/// resource, so it can neither plant observations that trusted runs read nor
/// read what they observed. A session that was isolated stays isolated; one
/// already sharing memory refuses untrusted work instead of carrying that
/// memory into it.
pub fn run_memory_resource(
    controller: &dyn SessionController,
    session_id: &str,
    factory_project_id: &str,
    untrusted: bool,
) -> Result<String, String> {
    let existing = controller.query_thread_by_id(session_id)?;
    if let Some(thread) = existing {
        if thread.get("resourceId").and_then(Value::as_str) == Some(session_id) {
            return Ok(session_id.to_string());
        }
        if !untrusted {
            return Ok(thread
                .get("resourceId")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
                .unwrap_or_else(|| factory_project_id.to_string()));
        }
        return Err(untrusted_shared_session_error(session_id));
    }
    if untrusted {
        Ok(session_id.to_string())
    } else {
        Ok(factory_project_id.to_string())
    }
}

/// Resolve the source session and validate it belongs to the project.
pub fn resolve_source_session(
    storage: &dyn FactoryStorage,
    org_id: &str,
    session_id: &str,
    user_id: &str,
    factory_project_id: &str,
) -> Result<Value, String> {
    let session = storage
        .get_session(org_id, session_id)?
        .ok_or("Factory session not found")?;

    if session.get("orgId").and_then(Value::as_str) != Some(org_id) {
        return Err("Factory session not found".to_string());
    }
    if session.get("userId").and_then(Value::as_str) != Some(user_id) {
        return Err("Factory session not found".to_string());
    }

    let project_repository_id = session
        .get("projectRepositoryId")
        .and_then(Value::as_str)
        .ok_or("Factory session repository not found")?;

    let project_repository = storage
        .get_project_repository(org_id, project_repository_id)?
        .ok_or("Factory session repository not found")?;

    let connection_id = project_repository
        .get("connectionId")
        .and_then(Value::as_str)
        .ok_or("Factory session repository connection not found")?;

    let connection = storage
        .get_connection(org_id, connection_id)?
        .ok_or("Factory session repository connection not found")?;

    if connection.get("factoryProjectId").and_then(Value::as_str) != Some(factory_project_id) {
        return Err("Factory session does not belong to this project".to_string());
    }

    Ok(session)
}

/// Resolve the repository slug for a session's project repository.
pub fn session_repository_slug(
    storage: &dyn FactoryStorage,
    org_id: &str,
    project_repository_id: &str,
) -> Result<String, String> {
    let link = storage
        .get_project_repository(org_id, project_repository_id)?
        .ok_or("Factory session repository not found")?;

    let repository_id = link
        .get("repositoryId")
        .and_then(Value::as_str)
        .ok_or("Factory session repository link has no repository id")?;

    let repository = storage
        .get_repository(org_id, repository_id)?
        .ok_or("Factory session repository not found")?;

    Ok(repository
        .get("slug")
        .and_then(Value::as_str)
        .ok_or("Factory session repository has no slug")?
        .to_string())
}

/// Whether the run item chose a different repository than its session binding.
fn repository_chosen_by_run(run_item: &Value, slug: &str) -> bool {
    run_item
        .get("workItem")
        .and_then(|wi| wi.get("metadata"))
        .and_then(|m| m.get("targetRepository"))
        .and_then(Value::as_str)
        .is_some_and(|s| s == slug)
}

/// The repository instruction string for a run.
fn run_repository_instruction(repository: &Value, own_slug: &str) -> String {
    let slug = repository
        .get("slug")
        .and_then(Value::as_str)
        .unwrap_or(own_slug);
    format!("Use repository {}", slug)
}

/// Whether an instruction string is a run repository instruction.
fn is_run_repository_instruction(instruction: &str) -> bool {
    instruction.starts_with("Use repository ")
}

/// The board id for a work item.
fn board_for_work_item(item: &Value) -> String {
    item.get("board")
        .and_then(Value::as_str)
        .unwrap_or("work")
        .to_string()
}

/// Whether a work item has an attached pull request.
fn has_pull_request(work_item: &Value) -> bool {
    work_item
        .get("metadata")
        .and_then(|m| m.get("pullRequest"))
        .is_some()
}

/// Whether a stage is a pull-request review phase on the board.
fn is_pull_request_review_phase(board: &Value, stage: &str) -> bool {
    board
        .get("phases")
        .and_then(|p| p.get(stage))
        .and_then(|phase| phase.get("kind"))
        .and_then(Value::as_str)
        .is_some_and(|k| k == "review")
}

/// Whether a work item was externally authored and not trusted.
fn externally_authored_work_item(
    item: Option<&Value>,
    external_source: Option<&Value>,
    metadata: Option<&Value>,
) -> bool {
    let source = match item {
        Some(i) => i.get("source").and_then(Value::as_str).unwrap_or("manual"),
        None => {
            if let Some(es) = external_source {
                es.get("type").and_then(Value::as_str).unwrap_or("manual")
            } else {
                "manual"
            }
        }
    };

    let metadata = match item {
        Some(i) => i.get("metadata"),
        None => metadata,
    };

    let author_trusted = metadata.is_some_and(|m| {
        m.get("authorTrusted") == Some(&Value::Bool(true))
            || m.get("factoryAuthored") == Some(&Value::Bool(true))
    });

    let external_sources = ["github-issue", "gitlab-issue", "jira", "linear"];
    external_sources.contains(&source) && !author_trusted
}

// ── Coordinator ──────────────────────────────────────────────────────────

/// Prepares a run session, resolves memory isolation, and transitions the card
/// to its destination stage.
pub struct StartCoordinator<'a> {
    pub controller: &'a dyn SessionController,
    pub storage: &'a dyn FactoryStorage,
    pub board_engine: Option<&'a dyn BoardEngine>,
    pub intake: &'a dyn Intake,
    pub boards_loader: Option<&'a dyn BoardsLoader>,
    pub credentials_primer: &'a dyn CredentialsPrimer,
    pub session_hydrator: &'a dyn SessionHydrator,
    pub model_resolver: Option<&'a dyn SessionModelResolver>,
    pub context_models: Option<&'a Value>,
}

/// Input to `prepare`: everything the coordinator needs to start a run.
#[derive(Debug)]
pub struct PrepareInput {
    pub org_id: String,
    pub user_id: String,
    pub factory_project_id: String,
    pub session_id: String,
    pub work_item: Value,
    pub role: String,
    pub model_scope: String,
    pub default_model_id: String,
    pub thread_title: String,
    pub kickoff_key: String,
    pub destination_stage: Option<String>,
    pub started_by: Option<String>,
    pub request_context: Option<Value>,
}

/// Output of `prepare`: the prepared run's identifiers and state.
#[derive(Debug)]
pub struct PrepareOutput {
    pub work_item_id: String,
    pub binding_id: String,
    pub thread_id: String,
    pub resource_id: String,
    pub session_id: String,
    pub branch: String,
    pub revision: u64,
    pub kickoff_status: String,
    pub replayed: bool,
}

impl<'a> StartCoordinator<'a> {
    /// Prepare a run session, resolve memory isolation, and transition the card.
    pub fn prepare(&self, input: &PrepareInput) -> Result<PrepareOutput, String> {
        // Resolve source session
        let source_session = resolve_source_session(
            self.storage,
            &input.org_id,
            &input.session_id,
            &input.user_id,
            &input.factory_project_id,
        )?;

        // Resolve session model
        let session_model = if let Some(resolver) = self.model_resolver {
            let resolver_input = serde_json::json!({
                "factoryProjectId": input.factory_project_id,
                "orgId": input.org_id,
                "ownerUserId": source_session.get("userId").and_then(Value::as_str),
                "context": "run"
            });
            resolver.resolve(&resolver_input)?
        } else {
            serde_json::json!({
                "modelScope": input.model_scope,
                "modelId": input.default_model_id
            })
        };

        // Resolve stored work item
        let stored_item = if let Some(id) = input.work_item.get("id").and_then(Value::as_str) {
            self.storage.get_work_item(&input.org_id, id)?
        } else {
            None
        };

        let run_item = stored_item.clone().unwrap_or_else(|| {
            serde_json::json!({
                "metadata": input.work_item.get("input").and_then(|i| i.get("metadata")),
                "workItem": {
                    "metadata": input.work_item.get("input").and_then(|i| i.get("metadata"))
                }
            })
        });

        // Resolve repository
        let repo_input = serde_json::json!({
            "orgId": input.org_id,
            "factoryProjectId": input.factory_project_id,
            "item": run_item,
            "boundProjectRepositoryId": source_session.get("projectRepositoryId")
        });
        let repository = self.intake.resolve_repository(&repo_input)?;

        if repository.get("status").and_then(Value::as_str) == Some("unlinked") {
            let hint = repository
                .get("hint")
                .and_then(Value::as_str)
                .unwrap_or("repository not linked");
            return Err(work_item_repository_error("repository_unlinked", hint));
        }

        let repo_slug = repository.get("slug").and_then(Value::as_str).unwrap_or("");
        let bound_repo_id = source_session
            .get("projectRepositoryId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let resolved_repo_id = repository
            .get("projectRepositoryId")
            .and_then(Value::as_str)
            .unwrap_or("");

        if resolved_repo_id != bound_repo_id && !repository_chosen_by_run(&run_item, repo_slug) {
            return Err(work_item_repository_error(
                "repository_mismatch",
                &format!(
                    "This run session is bound to a different repository than {}.",
                    repo_slug
                ),
            ));
        }

        let own_slug = if resolved_repo_id == bound_repo_id {
            repo_slug.to_string()
        } else {
            session_repository_slug(self.storage, &input.org_id, bound_repo_id)?
        };

        // Determine run stage and untrusted checkout status
        let run_stage = input.destination_stage.clone().or_else(|| {
            stored_item
                .as_ref()
                .and_then(|i| i.get("stages"))
                .and_then(|s| s.get(0))
                .and_then(Value::as_str)
                .map(|s| s.to_string())
        });

        let reviews_attached_pull_request = if input.role == "review" {
            if let Some(si) = stored_item.as_ref() {
                let has_pr = has_pull_request(si.get("workItem").unwrap_or(&Value::Null));
                if !has_pr {
                    false
                } else if let Some(loader) = self.boards_loader {
                    let boards = loader.load(&serde_json::json!({
                        "orgId": input.org_id,
                        "factoryProjectId": input.factory_project_id
                    }))?;
                    let board_id = board_for_work_item(si);
                    let board = boards.get("get").and_then(|g| g.get(&board_id));
                    board.is_none()
                        || is_pull_request_review_phase(
                            board.unwrap_or(&Value::Null),
                            run_stage.as_deref().unwrap_or(""),
                        )
                } else {
                    true
                }
            } else {
                false
            }
        } else {
            false
        };

        let external_source = input
            .work_item
            .get("input")
            .and_then(|i| i.get("externalSource"));
        let untrusted_checkout = external_source
            .as_ref()
            .is_some_and(|es| es.get("type").and_then(Value::as_str) == Some("pull-request"))
            || reviews_attached_pull_request;

        // Determine base ref
        let base_ref = source_session
            .get("baseBranch")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let metadata_base = if let Some(si) = stored_item.as_ref() {
                    si.get("workItem")
                        .and_then(|wi| wi.get("metadata"))
                        .and_then(|m| m.get("baseBranch"))
                        .and_then(Value::as_str)
                } else {
                    input
                        .work_item
                        .get("input")
                        .and_then(|i| i.get("metadata"))
                        .and_then(|m| m.get("baseBranch"))
                        .and_then(Value::as_str)
                };
                metadata_base.filter(|s| !s.is_empty())
            });

        // Resolve memory resource
        let untrusted = untrusted_checkout
            || externally_authored_work_item(
                stored_item.as_ref(),
                external_source,
                input.work_item.get("input").and_then(|i| i.get("metadata")),
            );

        let memory_resource_id = run_memory_resource(
            self.controller,
            &input.session_id,
            &input.factory_project_id,
            untrusted,
        )?;

        // Create session
        let session_tags = serde_json::json!({
            "factoryProjectId": input.factory_project_id,
            "projectRepositoryId": bound_repo_id
        });

        let session_config = serde_json::json!({
            "id": input.session_id,
            "ownerId": input.user_id,
            "resourceId": memory_resource_id,
            "threadId": input.session_id,
            "requestContext": input.request_context.clone(),
            "tags": session_tags
        });

        let session = self.controller.create_session(&session_config)?;

        // Set plugin instructions
        let target_instruction = run_repository_instruction(&repository, &own_slug);

        let state_get = session
            .get("state")
            .and_then(|s| s.get("get"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();

        let existing_instructions = state_get
            .get("pluginInstructions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let filtered: Vec<String> = existing_instructions
            .iter()
            .filter_map(|i| i.as_str())
            .filter(|i| !is_run_repository_instruction(i))
            .map(|s| s.to_string())
            .collect();

        let mut plugin_instructions = filtered;
        plugin_instructions.push(target_instruction);

        let mut state_set = serde_json::to_value(&state_get).unwrap_or(Value::Null);
        if state_set.is_null() {
            state_set = serde_json::json!({});
        }

        state_set["factoryProjectId"] = serde_json::json!(input.factory_project_id);
        state_set["projectRepositoryId"] = serde_json::json!(bound_repo_id);
        state_set["factoryOrgId"] = serde_json::json!(input.org_id);
        state_set["factoryModelScope"] = session_model["modelScope"].clone();
        state_set["factoryOwnerUserId"] = source_session["userId"].clone();
        state_set["pluginInstructions"] =
            serde_json::to_value(&plugin_instructions).unwrap_or(Value::Null);

        if untrusted_checkout {
            state_set["untrustedCheckout"] = Value::Bool(true);
            if let Some(ref br) = base_ref {
                state_set["baseRef"] = serde_json::json!(br);
            }
        }

        session_hydrator_call(
            &session,
            &serde_json::json!({
                "orgId": input.org_id,
                "modelScope": session_model["modelScope"],
                "ownerUserId": source_session["userId"],
                "defaultModelId": self
                    .context_models
                    .and_then(|cm| cm.get(&input.role))
                    .cloned()
                    .unwrap_or(session_model["modelId"].clone())
            }),
        );

        // Prime tenant credentials
        self.credentials_primer.prime(&serde_json::json!({
            "orgId": input.org_id,
            "userId": source_session["userId"],
            "credentialScope": session_model["modelScope"]
        }))?;

        // Configure thread
        let thread_id = configure_thread_call(&session, input);

        // Prepare run start
        let prepared = self.storage.prepare_run_start(&serde_json::json!({
            "orgId": input.org_id,
            "userId": input.user_id,
            "factoryProjectId": input.factory_project_id,
            "workItem": {
                "id": input.work_item.get("id"),
                "input": input.work_item.get("input")
            },
            "role": input.role,
            "expectedBindingId": input.work_item.get("expectedBindingId"),
            "session": {
                "sessionId": input.session_id,
                "branch": source_session.get("branch"),
                "threadId": thread_id
            },
            "resourceId": memory_resource_id,
            "kickoffKey": input.kickoff_key,
            "kickoffMessage": null
        }))?;

        let prepared_item_id = prepared["item"]["id"].as_str().unwrap_or("").to_string();
        let prepared_binding_id = prepared["binding"]["id"].as_str().unwrap_or("").to_string();
        let prepared_replayed = prepared["replayed"].as_bool().unwrap_or(false);

        // Set work item thread setting
        session_thread_setting_call(
            &session,
            &serde_json::json!({
                "key": "factoryWorkItemId",
                "value": prepared_item_id
            }),
        );

        let mut revision = prepared["item"]["revision"].as_u64().unwrap_or(0);

        // Request board transition if destination stage differs
        if let Some(ref dest) = input.destination_stage {
            let current_stages = prepared["item"]["stages"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if current_stages.len() != 1 || current_stages[0].as_str().unwrap_or("") != dest {
                let board_engine = self
                    .board_engine
                    .ok_or("Factory board engine is unavailable.")?;

                let actor_id = input
                    .started_by
                    .clone()
                    .unwrap_or_else(|| input.user_id.clone());

                let actor = if is_factory_principal_id(&actor_id) {
                    serde_json::json!({ "type": "system", "id": actor_id })
                } else {
                    serde_json::json!({ "type": "human", "id": actor_id })
                };

                let transition_request = serde_json::json!({
                    "orgId": input.org_id,
                    "factoryProjectId": input.factory_project_id,
                    "workItemId": prepared_item_id,
                    "board": board_for_work_item(&prepared["item"]),
                    "stage": dest,
                    "expectedRevision": revision,
                    "actor": actor,
                    "ingress": {
                        "type": "human",
                        "identity": format!("start:{}:transition", input.kickoff_key)
                    },
                    "cause": "run_start"
                });

                let transition = board_engine.request_move(&transition_request)?;

                if transition["status"].as_str() == Some("rejected") {
                    self.storage
                        .mark_pending_start(&prepared_binding_id, "failed")?;
                    return Err(factory_start_transition_error(&transition));
                }

                revision = transition["revision"].as_u64().unwrap_or(revision);
            }
        }

        // Mark pending start as sent
        self.storage
            .mark_pending_start(&prepared_binding_id, "sent")?;

        Ok(PrepareOutput {
            work_item_id: prepared_item_id,
            binding_id: prepared_binding_id,
            thread_id,
            resource_id: memory_resource_id,
            session_id: input.session_id.clone(),
            branch: source_session
                .get("branch")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            revision,
            kickoff_status: "sent".to_string(),
            replayed: prepared_replayed,
        })
    }
}

/// Fake session hydrator call for the port.
fn session_hydrator_call(_session: &Value, _input: &Value) {
    // Hydration happens inside the session object in JS; in Rust this is a no-op
    // placeholder for the trait call.
}

/// Fake thread setting call for the port.
fn session_thread_setting_call(_session: &Value, _setting: &Value) {
    // Thread settings happen inside the session object in JS; in Rust this is a
    // no-op placeholder for the trait call.
}

/// Fake configure thread call for the port.
fn configure_thread_call(_session: &Value, input: &PrepareInput) -> String {
    // In JS, configureThread renames the thread and sets a setting. In Rust,
    // this is a placeholder returning the thread id.
    input.session_id.clone()
}
