//! Beads: the unit of work.

use crate::{BeadId, Domain, FlowItem, PlanType, Tier};

/// A bead not yet stored.
#[derive(Debug, Clone, PartialEq, bon::Builder)]
pub struct NewBead {
    pub id: BeadId,
    pub product: String,
    pub objective_id: Option<String>,
    pub kr_id: Option<String>,
    pub hypothesis: String,
    pub flow_item: FlowItem,
    pub plan_type: PlanType,
    pub domain: Domain,
    pub difficulty: Option<String>,
    pub start_tier: Tier,
    pub parent_bead: Option<BeadId>,
    pub variant_group: Option<String>,
    pub contract_version: i32,
    pub created_at: jiff::Timestamp,
}
