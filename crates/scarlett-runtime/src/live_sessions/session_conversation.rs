use crate::agents::tool_permissions::{FACTORY_TOOLS_WITHOUT_APPROVAL, plan_factory_tool_grants};
use serde_json::{Map, Value};

use crate::live_sessions::org_seed::{SessionOrgStore, seed_session_org};
use crate::live_sessions::session_sandbox_start::{HostError, ORG_SEED_WARNING, StartSession};

pub trait ConversationController {
    type Live: ConversationLive;
    type Threads: ThreadMetadataStore;

    fn create_session(
        &self,
        session: &StartSession,
        resource_id: &str,
    ) -> Result<Self::Live, HostError>;
    fn warn(&self, message: &str, error: &str);
    fn threads(&self) -> &Self::Threads;
}

pub trait ConversationLive: SessionOrgStore<Error = HostError> {
    fn set_state(&mut self, updates: Map<String, Value>) -> Result<(), HostError>;
}

pub trait ThreadMetadataStore {
    fn metadata(&self, thread_id: &str) -> Result<Map<String, Value>, HostError>;
    fn set_metadata(&self, thread_id: &str, key: &str, value: Value) -> Result<(), HostError>;
}

const PERMISSION_RULES_KEY: &str = "permissionRules";

pub fn bind_thread_metadata<S: ThreadMetadataStore>(
    store: &S,
    thread_id: &str,
    in_factory_project: bool,
    tool_names: &[&str],
) -> Result<(), HostError> {
    let metadata = store.metadata(thread_id)?;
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

pub fn user_session_resource(session: &StartSession, org_visibility: bool) -> String {
    match non_empty(session.factory_project_id.as_deref()) {
        Some(project) if org_visibility => project.to_owned(),
        _ => session.user_id.clone(),
    }
}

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

    fn bind(store: &Threads, thread: &str, factory: bool, tools: &[&str]) {
        let outcome = bind_thread_metadata(store, thread, factory, tools);
        assert!(outcome.is_ok());
    }

    #[test]
    fn fresh_factory_thread_writes_cumulative_grants_without_thresholds() {
        let store = Threads::default();
        bind(&store, "t", true, &["a", "b"]);
        let writes = store.writes.borrow().clone();
        assert_eq!(
            writes,
            vec![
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
        bind(&store, "t", true, &["a"]);
        assert!(store.writes.borrow().is_empty());
    }

    #[test]
    fn non_factory_thread_writes_nothing() {
        let store = Threads::default();
        bind(&store, "t", false, &["a"]);
        assert!(store.writes.borrow().is_empty());
    }

    #[test]
    fn mcp_category_suppresses_grants() {
        let store = Threads::default();
        store.metadata.borrow_mut().insert(
            PERMISSION_RULES_KEY.to_owned(),
            rules(json!({ "mcp": "ask" }), json!({})),
        );
        bind(&store, "t", true, &["a"]);
        let keys: Vec<String> = store
            .writes
            .borrow()
            .iter()
            .map(|(key, _)| key.clone())
            .collect();
        assert!(keys.is_empty());
    }
}
