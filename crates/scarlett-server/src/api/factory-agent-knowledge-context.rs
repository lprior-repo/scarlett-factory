use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use scarlett_runtime::pg::memory_api::MemoryScope;

pub(in crate::units) fn verified_run(
    scope: &MemoryScope,
    agent_id: &str,
    run_id: &str,
    thread_scope: Option<(&str, &str)>,
) -> KnowledgeExecutionContext {
    let mut context = KnowledgeExecutionContext::new(scope.org_id(), scope.project_id());
    context.agent_id = Some(agent_id.to_owned());
    context.run_id = Some(run_id.to_owned());
    if let Some((resource, thread)) = thread_scope {
        context.resource_id = Some(resource.to_owned());
        context.thread_id = Some(thread.to_owned());
    }
    context
}
