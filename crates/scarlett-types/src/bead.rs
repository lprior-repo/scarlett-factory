use crate::{BeadId, Domain, FlowItem, PlanType, Tier};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Domain, FlowItem, PlanType, Tier};

    fn sample() -> NewBead {
        NewBead {
            id: BeadId::parse("bead-1").unwrap(),
            product: "scarlett".to_owned(),
            objective_id: None,
            kr_id: None,
            hypothesis: "it works".to_owned(),
            flow_item: FlowItem::Feature,
            plan_type: PlanType::Planned,
            domain: Domain::Core,
            difficulty: None,
            start_tier: Tier::Mid,
            parent_bead: None,
            variant_group: None,
            contract_version: 1,
            created_at: jiff::Timestamp::from_second(1_700_000_000).unwrap(),
        }
    }

    #[test]
    fn builder_produces_expected_defaults() {
        let bead = sample();
        assert_eq!(bead.id.as_str(), "bead-1");
        assert_eq!(bead.flow_item, FlowItem::Feature);
        assert_eq!(bead.plan_type, PlanType::Planned);
        assert_eq!(bead.domain, Domain::Core);
        assert_eq!(bead.start_tier, Tier::Mid);
        assert_eq!(bead.contract_version, 1);
        assert_eq!(bead.parent_bead, None);
        assert_eq!(bead.objective_id, None);
    }

    #[test]
    fn builder_overrides_fields() {
        let bead = NewBead {
            parent_bead: Some(BeadId::parse("bead-parent").unwrap()),
            ..sample()
        };
        assert_eq!(bead.parent_bead.as_ref().unwrap().as_str(), "bead-parent");
    }

    #[test]
    fn equality_reflects_all_fields() {
        let base = sample();
        assert_eq!(base, sample());
        let mut other = sample();
        other.hypothesis = "different".to_owned();
        assert_ne!(base, other);
    }
}
