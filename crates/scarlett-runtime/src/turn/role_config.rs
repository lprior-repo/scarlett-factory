use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentRole {
    Planner,
    Coder,
    Reviewer,
    Repair,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleModelConfig {
    pub model: String,
    pub instructions: String,
    pub allowed_tools: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleModelSet {
    pub planner: RoleModelConfig,
    pub coder: RoleModelConfig,
    pub reviewer: RoleModelConfig,
    pub repair: RoleModelConfig,
}

impl AgentRole {
    pub fn from_binding(role: &str) -> Option<Self> {
        match role {
            "plan" | "planner" => Some(Self::Planner),
            "work" | "coder" => Some(Self::Coder),
            "review" | "reviewer" => Some(Self::Reviewer),
            "repair" => Some(Self::Repair),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Planner => "planner",
            Self::Coder => "coder",
            Self::Reviewer => "reviewer",
            Self::Repair => "repair",
        }
    }
}

impl RoleModelSet {
    pub fn get(&self, role: AgentRole) -> &RoleModelConfig {
        match role {
            AgentRole::Planner => &self.planner,
            AgentRole::Coder => &self.coder,
            AgentRole::Reviewer => &self.reviewer,
            AgentRole::Repair => &self.repair,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AgentRole;

    #[test]
    fn malformed_role_bindings_are_not_mapped_to_a_role() {
        for binding in ["", " planner", "planner ", "PLANNER", "work\0"] {
            assert_eq!(AgentRole::from_binding(binding), None, "{binding:?}");
        }
    }
}
