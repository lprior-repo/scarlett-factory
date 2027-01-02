use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriorityClass { VerifyMerge, Planned, Speculative }
impl PriorityClass { pub const fn label(self) -> &'static str { match self { Self::VerifyMerge => "Verification and merge", Self::Planned => "Planned", Self::Speculative => "Speculative" } } }
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriorityActivity { pub class: PriorityClass, pub claims: i64, pub preemptions: i64, pub wait_ms: i64 }
