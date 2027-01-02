use scarlett_runtime::turn::funded_http::CallFunding;

use super::super::contract::ProjectScope;
use super::AgentProvider;

/// The budget tier a direct interactive agent call is admitted under. Fleet
/// dispatches name their own role tier; an interactive generate or stream has
/// no role, so it uses the standard tier rather than borrowing a fleet one.
pub(super) const DIRECT_TIER: &str = "mid";

/// Budget identity for one provider send.
///
/// `None` means the request carried no authenticated project, and the send
/// stays unbilled rather than being charged to a project nobody named. The
/// model is kept qualified so the catalogue prices it; a model that resolves
/// to no price still funds its call, and admission refuses a money budget
/// instead of letting an unpriced model spend.
pub(super) fn for_call(
    pool: &sqlx::PgPool,
    scope: Option<&ProjectScope>,
    provider: AgentProvider,
    model: &str,
    agent_id: &str,
    run_id: &str,
    tier: &str,
) -> Option<CallFunding> {
    let scope = scope?;
    let visible = model.split_once('/').map_or(model, |(_, id)| id).trim();
    CallFunding::new(
        pool.clone(),
        scope.org_id(),
        scope.project_id(),
        agent_id,
        run_id,
        tier,
        provider.name(),
        visible,
    )
    .ok()
}

/// Budget identity for a provider send outside the agent generate route, where
/// the caller already resolved the provider and model separately.
pub(in crate::units) fn for_provider(
    pool: &sqlx::PgPool,
    scope: Option<&ProjectScope>,
    provider: &str,
    model: &str,
    agent_id: &str,
    run_id: &str,
) -> Option<CallFunding> {
    let scope = scope?;
    CallFunding::new(
        pool.clone(),
        scope.org_id(),
        scope.project_id(),
        agent_id,
        run_id,
        DIRECT_TIER,
        provider,
        model,
    )
    .ok()
}
