use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TestAction {
    Change,
    Rename,
    Remove,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovedTestChange {
    pub crate_name: String,
    pub target: String,
    pub module_path: String,
    pub name: String,
    pub action: TestAction,
}

pub fn valid_test_changes(changes: &[ApprovedTestChange]) -> bool {
    fn identifier(value: &str) -> bool {
        value.len() <= 128 && value.as_bytes().first().is_some_and(|byte|
            byte.is_ascii_alphabetic() || *byte == b'_')
            && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }
    fn target(value: &str) -> bool {
        !value.is_empty() && value.len() <= 128 && value.bytes().all(|byte|
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    }
    if changes.len() > 128 {
        return false;
    }
    let mut seen = std::collections::BTreeSet::new();
    changes.iter().all(|change| {
        target(&change.crate_name) && target(&change.target) && identifier(&change.name)
            && change.module_path.len() <= 512
            && (change.module_path.is_empty() || change.module_path.split("::").all(identifier))
            && seen.insert((&change.crate_name, &change.target, &change.module_path, &change.name))
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContractClause {
    pub number: u32,
    pub requirement: String,
    pub kind: ClauseKind,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClauseKind {
    Behavior,
    Limit { evidence: LimitEvidence },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LimitEvidence {
    Benchmark { target: String, maximum: f64 },
    Allocation { target: String, maximum_bytes: u64 },
    Proof { harness: String },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractState {
    Draft,
    Accepted,
    Superseded,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClauseContract {
    pub version: u32,
    pub state: ContractState,
    pub clauses: Vec<ContractClause>,
}

impl ClauseContract {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.version == 0 || self.clauses.is_empty() || self.clauses.len() > 256 {
            return Err("contract must have a positive version and between one and 256 clauses");
        }
        for (index, clause) in self.clauses.iter().enumerate() {
            if usize::try_from(clause.number).ok() != Some(index + 1)
                || clause.requirement.trim().is_empty()
                || clause.requirement.len() > 4096
            {
                return Err("clauses must be numbered consecutively and contain a bounded requirement");
            }
            let valid_target = |target: &str| !target.trim().is_empty() && target.len() <= 512;
            let valid = match &clause.kind {
                ClauseKind::Behavior => true,
                ClauseKind::Limit { evidence: LimitEvidence::Benchmark { target, maximum } } => valid_target(target) && maximum.is_finite() && *maximum >= 0.0,
                ClauseKind::Limit { evidence: LimitEvidence::Allocation { target, .. } } => valid_target(target),
                ClauseKind::Limit { evidence: LimitEvidence::Proof { harness } } => valid_target(harness),
            };
            if !valid { return Err("limit evidence must identify a valid target and bound"); }
        }
        Ok(())
    }

    pub fn accept(&mut self) -> Result<(), &'static str> {
        self.validate()?;
        if self.state != ContractState::Draft { return Err("only a draft can be accepted"); }
        self.state = ContractState::Accepted;
        Ok(())
    }

    pub fn supersede(&mut self) -> Result<(), &'static str> {
        if self.state != ContractState::Accepted { return Err("only an accepted contract can be superseded"); }
        self.state = ContractState::Superseded;
        Ok(())
    }
}
