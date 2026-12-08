//! Port of `startUserSessionConversation` in `routes/source-control-sessions.js`: get-or-create
//! the live conversation of a user session on its own thread, seed its org (a failure only
//! warns), then write its project keys when it has a project.
//!
//! Shared by the sandbox start route (`session_sandbox_start`) and the project session create
//! route. The AgentController create call itself is host-owned behind [`ConversationController`].

use mastra_agent::tool_permissions::{FACTORY_TOOLS_WITHOUT_APPROVAL, plan_factory_tool_grants};
use serde_json::{Map, Value};

use crate::org_seed::{SessionOrgStore, seed_session_org};
use crate::session_sandbox_start::{HostError, ORG_SEED_WARNING, StartSession};

/// The controller operations a conversation open needs.
pub trait ConversationController {
    type Live: ConversationLive;
    /// The thread-metadata store the bind writes its settings to.
    type Threads: ThreadMetadataStore;

    /// Create the session on its thread, with the tenant user in the request context.
    fn create_session(
        &self,
        session: &StartSession,
        resource_id: &str,
    ) -> Result<Self::Live, HostError>;
    /// Log a warning. The message and the error text are passed separately.
    fn warn(&self, message: &str, error: &str);
    /// The thread-metadata store this controller's threads write their settings to.
    fn threads(&self) -> &Self::Threads;
}

/// One live conversation: its org state and its session state.
pub trait ConversationLive: SessionOrgStore<Error = HostError> {
    /// Merge `updates` into the session state (`live.state.set`).
    fn set_state(&mut self, updates: Map<String, Value>) -> Result<(), HostError>;
}

/// Thread metadata: the per-thread settings `AgentController` persists with `setSettingOn`.
pub trait ThreadMetadataStore {
    /// The thread's metadata object; empty when the thread has none.
    fn metadata(&self, thread_id: &str) -> Result<Map<String, Value>, HostError>;
    /// Merge one key into the thread's metadata.
    fn set_metadata(&self, thread_id: &str, key: &str, value: Value) -> Result<(), HostError>;
}

/// The thread-metadata key holding the persisted tool-permission rules.
const PERMISSION_RULES_KEY: &str = "permissionRules";
/// Observational-memory defaults: `observationThreshold`/`reflectionThreshold` in
/// `@mastra/code-sdk` `schema.js` (`z.number().default(3e4)` / `default(4e4)`), seeded into the
/// session state by `getSchemaDefaults()` in `@mastra/core`. They are unconditional: the controller
/// never reads the OM enable flag at bind, so `threshold()` is always defined.
const OBSERVATION_THRESHOLD_DEFAULT: u64 = 30_000;
const REFLECTION_THRESHOLD_DEFAULT: u64 = 40_000;

/// The thread-metadata writes of a session bind. Observational-memory thresholds come first: when
/// the thread stores none, the original writes the observer and reflector defaults (`loadMetadata`,
/// `threshold()` falling back to the OM defaults 30000/40000). Then `allow` rules for the Factory
/// tools with no rule yet (`applyFactoryToolPermissions`), merged into the stored object; nothing
/// is written when the plan is empty. A stored threshold is never rewritten.
pub fn bind_thread_metadata<S: ThreadMetadataStore>(
    store: &S,
    thread_id: &str,
    in_factory_project: bool,
    tool_names: &[&str],
) -> Result<(), HostError> {
    let metadata = store.metadata(thread_id)?;
    for (key, default) in [
        ("observationThreshold", OBSERVATION_THRESHOLD_DEFAULT),
        ("reflectionThreshold", REFLECTION_THRESHOLD_DEFAULT),
    ] {
        if !metadata.get(key).is_some_and(Value::is_number) {
            store.set_metadata(thread_id, key, Value::from(default))?;
        }
    }
    let stored = metadata
        .get(PERMISSION_RULES_KEY)
        .and_then(Value::as_object);
    let tools = stored
        .and_then(|rules| rules.get("tools"))
        .and_then(Value::as_object);
    let categories = stored
        .and_then(|rules| rules.get("categories"))
        .and_then(Value::as_object);
    let planned = plan_factory_tool_grants(
        in_factory_project,
        categories.is_some_and(|set| set.contains_key("mcp")),
        |name| tools.is_some_and(|set| set.contains_key(name)),
        tool_names,
    );
    // Each grant persists the whole rules object, as `SessionPermissions.setForTool` does.
    let mut rules = stored.cloned().unwrap_or_else(|| {
        Map::from_iter([
            ("categories".to_owned(), Value::Object(Map::new())),
            ("tools".to_owned(), Value::Object(Map::new())),
        ])
    });
    let mut next_tools = tools.cloned().unwrap_or_default();
    for name in planned {
        next_tools.insert(name.to_owned(), Value::String("allow".to_owned()));
        rules.insert("tools".to_owned(), Value::Object(next_tools.clone()));
        store.set_metadata(
            thread_id,
            PERMISSION_RULES_KEY,
            Value::Object(rules.clone()),
        )?;
    }
    Ok(())
}

/// The resource a session lives under for its visibility: its Factory's once shared, its
/// owner's while private (`userSessionResourceFor`).
pub fn user_session_resource(session: &StartSession, org_visibility: bool) -> String {
    match non_empty(session.factory_project_id.as_deref()) {
        Some(project) if org_visibility => project.to_owned(),
        _ => session.user_id.clone(),
    }
}

/// `startUserSessionConversation`: create the session, bind its thread metadata, seed its org,
/// then write the project keys.
pub fn open_user_session_conversation<C: ConversationController>(
    controller: &C,
    session: &StartSession,
    resource_id: &str,
) -> Result<C::Live, HostError> {
    let mut live = controller.create_session(session, resource_id)?;
    bind_thread_metadata(
        controller.threads(),
        &session.session_id,
        non_empty(session.factory_project_id.as_deref()).is_some(),
        &FACTORY_TOOLS_WITHOUT_APPROVAL,
    )?;
    if let Err(error) = seed_session_org(&mut live, Some(&session.org_id)) {
        controller.warn(ORG_SEED_WARNING, &error.0);
    }
    if let Some(updates) = project_updates(session) {
        live.set_state(updates)?;
    }
    Ok(live)
}

fn project_updates(session: &StartSession) -> Option<Map<String, Value>> {
    let project = non_empty(session.factory_project_id.as_deref())?;
    let mut updates = Map::new();
    updates.insert(
        "factoryProjectId".to_owned(),
        Value::String(project.to_owned()),
    );
    if let Some(repository) = non_empty(session.project_repository_id.as_deref()) {
        updates.insert(
            "projectRepositoryId".to_owned(),
            Value::String(repository.to_owned()),
        );
    }
    Some(updates)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

#[cfg(test)]
mod bind_thread_metadata_tests {
    use serde_json::json;
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct Threads {
        metadata: RefCell<Map<String, Value>>,
        writes: RefCell<Vec<(String, Value)>>,
    }

    impl ThreadMetadataStore for Threads {
        fn metadata(&self, _thread_id: &str) -> Result<Map<String, Value>, HostError> {
            Ok(self.metadata.borrow().clone())
        }

        fn set_metadata(&self, _thread_id: &str, key: &str, value: Value) -> Result<(), HostError> {
            self.metadata
                .borrow_mut()
                .insert(key.to_owned(), value.clone());
            self.writes.borrow_mut().push((key.to_owned(), value));
            Ok(())
        }
    }

    fn rules(categories: Value, tools: Value) -> Value {
        json!({ "categories": categories, "tools": tools })
    }

    #[test]
    fn fresh_factory_thread_writes_default_thresholds_then_cumulative_grants() {
        let store = Threads::default();
        bind_thread_metadata(&store, "t", true, &["a", "b"]).expect("bind");
        let writes = store.writes.borrow().clone();
        assert_eq!(
            writes,
            vec![
                ("observationThreshold".to_owned(), json!(30_000)),
                ("reflectionThreshold".to_owned(), json!(40_000)),
                (
                    PERMISSION_RULES_KEY.to_owned(),
                    rules(json!({}), json!({ "a": "allow" })),
                ),
                (
                    PERMISSION_RULES_KEY.to_owned(),
                    rules(json!({}), json!({ "a": "allow", "b": "allow" })),
                ),
            ],
        );
    }

    #[test]
    fn stored_thresholds_and_tool_rules_are_not_rewritten() {
        let store = Threads::default();
        store
            .metadata
            .borrow_mut()
            .insert("observationThreshold".to_owned(), json!(5_000));
        store
            .metadata
            .borrow_mut()
            .insert("reflectionThreshold".to_owned(), json!(6_000));
        store.metadata.borrow_mut().insert(
            PERMISSION_RULES_KEY.to_owned(),
            rules(json!({}), json!({ "a": "ask" })),
        );
        bind_thread_metadata(&store, "t", true, &["a"]).expect("bind");
        assert!(store.writes.borrow().is_empty());
    }

    #[test]
    fn non_factory_thread_writes_only_default_thresholds() {
        let store = Threads::default();
        bind_thread_metadata(&store, "t", false, &["a"]).expect("bind");
        let keys: Vec<String> = store
            .writes
            .borrow()
            .iter()
            .map(|(key, _)| key.clone())
            .collect();
        assert_eq!(keys, vec!["observationThreshold", "reflectionThreshold"]);
    }

    #[test]
    fn mcp_category_suppresses_grants() {
        let store = Threads::default();
        store.metadata.borrow_mut().insert(
            PERMISSION_RULES_KEY.to_owned(),
            rules(json!({ "mcp": "ask" }), json!({})),
        );
        bind_thread_metadata(&store, "t", true, &["a"]).expect("bind");
        let keys: Vec<String> = store
            .writes
            .borrow()
            .iter()
            .map(|(key, _)| key.clone())
            .collect();
        assert!(!keys.iter().any(|key| key == PERMISSION_RULES_KEY));
    }
}
