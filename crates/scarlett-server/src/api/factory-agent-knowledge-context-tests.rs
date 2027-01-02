use super::factory_agent_knowledge_context::verified_run;
use scarlett_runtime::pg::memory_api::MemoryScope;

#[test]
fn verified_run_takes_tenant_from_scope_and_identity_from_the_run() {
    let project = uuid::Uuid::new_v4();
    let scope = MemoryScope::new("org-a", project);
    let context = verified_run(&scope, "code-agent", "run-1", Some(("res-1", "thread-1")));
    assert_eq!(context.org_id, "org-a");
    assert_eq!(context.project_id, project);
    assert_eq!(context.agent_id.as_deref(), Some("code-agent"));
    assert_eq!(context.run_id.as_deref(), Some("run-1"));
    assert_eq!(context.resource_id.as_deref(), Some("res-1"));
    assert_eq!(context.thread_id.as_deref(), Some("thread-1"));
}

#[test]
fn verified_run_without_a_stored_thread_leaves_no_memory_identity() {
    let context = verified_run(
        &MemoryScope::new("org-a", uuid::Uuid::new_v4()),
        "assistant",
        "run-2",
        None,
    );
    assert_eq!(context.resource_id, None);
    assert_eq!(context.thread_id, None);
}

#[test]
fn verified_run_withholds_knowledge_grants_unless_a_binding_supplies_them() {
    let context = verified_run(
        &MemoryScope::new("org-a", uuid::Uuid::new_v4()),
        "assistant",
        "run-3",
        Some(("res-1", "thread-1")),
    );
    assert_eq!(context.instance_key, "");
    assert!(context.run_scopes.is_empty());
    assert!(
        context
            .scopes
            .as_object()
            .is_some_and(|scopes| scopes.is_empty())
    );
}
