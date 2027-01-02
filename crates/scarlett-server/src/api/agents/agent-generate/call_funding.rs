use scarlett_runtime::turn::funded_http::CallFunding;

use super::super::contract::ProjectScope;
use super::AgentProvider;

fn direct_tier(provider: &str, model: &str) -> &'static str {
    let model = model.rsplit('/').next().map_or(model, str::trim);
    if model.starts_with("gpt-6") && (model.contains("-sol") || model.contains("-astra")) {
        "smart"
    } else if provider.starts_with("local-") || provider.starts_with("glimmer-") {
        "cheap"
    } else {
        "mid"
    }
}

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
) -> Option<CallFunding> {
    let scope = scope?;
    let visible = model.split_once('/').map_or(model, |(_, id)| id).trim();
    CallFunding::new(
        pool.clone(),
        scope.org_id(),
        scope.project_id(),
        agent_id,
        run_id,
        direct_tier(provider.name(), model),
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
        direct_tier(provider, model),
        provider,
        model,
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::direct_tier;

    #[test]
    fn direct_calls_use_the_model_budget_tier() {
        assert_eq!(direct_tier("local-3090-llama", "muse"), "cheap");
        assert_eq!(direct_tier("surplus", "openai/gpt-6-luna"), "mid");
        assert_eq!(direct_tier("openai-codex", "gpt-6.2-sol"), "smart");
        assert_eq!(direct_tier("topapi", "gpt-6.2-astra"), "smart");
        assert_eq!(direct_tier("local-cloud-relay", "gpt-6.2-sol"), "smart");
    }
}
