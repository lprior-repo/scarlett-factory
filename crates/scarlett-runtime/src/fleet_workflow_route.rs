use scarlett_core::fleet::ModelTier;
use std::time::Instant;

use crate::fleet_config::{FleetConfig, FleetRoute, RouteTier};
use crate::fleet_identity::ProviderIdentity;
use crate::funding_policy::{FundedRun, FundingAuthorization, FundingPolicy, FundingPolicyError, ProviderRoute};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Implement,
    Review,
    Triage,
    AuthorContract,
}

pub enum Independence<'a> {
    Unrestricted,
    IndependentOf(&'a ProviderIdentity),
}

pub struct Request<'a> {
    pub capability: Capability,
    pub independence: Independence<'a>,
    pub deadline: Instant,
    pub cost_limit_microusd: u64,
}

#[derive(Debug)]
pub struct Selection<'a> {
    pub variant: RouteTier,
    pub route: &'a FleetRoute,
    pub authorization: FundingAuthorization,
    pub deadline: Instant,
}

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("workflow route deadline has expired")]
    Expired,
    #[error("no configured route satisfies the workflow capability and independence")]
    Ineligible,
    #[error("no eligible route is funded within the workflow cost limit")]
    Unfunded,
    #[error(transparent)]
    Funding(#[from] FundingPolicyError),
}

impl Capability {
    fn tiers(self) -> &'static [ModelTier] {
        use ModelTier::{LocalGpu, Mid, Smart};
        match self {
            Self::Implement => &[LocalGpu, Mid, Smart],
            Self::Review | Self::Triage => &[Mid],
            Self::AuthorContract => &[Smart],
        }
    }
}

pub fn select<'a>(
    fleet: &'a FleetConfig, funding: &FundingPolicy, run: FundedRun<'_>, role: &str,
    request: Request<'_>, now: Instant,
    resolve: impl for<'b> Fn(&'b ProviderIdentity) -> Option<ProviderRoute<'b>>,
) -> Result<Selection<'a>, Refusal> {
    if now >= request.deadline {
        return Err(Refusal::Expired);
    }
    let configured = fleet.route_for_role(run.project_id, role).ok_or(Refusal::Ineligible)?;
    let mut eligible = false;
    for &tier in request.capability.tiers() {
        for (variant, route) in configured.model_routes(tier) {
            let identity = route.identity();
            if matches!(request.independence, Independence::IndependentOf(author)
                if author.provider() == identity.provider() && author.model() == identity.model())
            {
                continue;
            }
            eligible = true;
            let Some(resolved) = resolve(identity) else { continue };
            if resolved.provider != identity.provider() || resolved.model != identity.model() {
                continue;
            }
            let authorization = match funding.authorize_route(run, resolved, Some(route.provider_funding_scope())) {
                Ok(authorization) => authorization,
                Err(FundingPolicyError::AuthorizationMissing) => continue,
                Err(error) => return Err(error.into()),
            };
            if authorization.limit_microusd() <= request.cost_limit_microusd {
                return Ok(Selection { variant, route, authorization, deadline: request.deadline });
            }
        }
    }
    Err(if eligible { Refusal::Unfunded } else { Refusal::Ineligible })
}
