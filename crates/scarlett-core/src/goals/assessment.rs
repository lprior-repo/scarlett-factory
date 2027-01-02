use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Judgment {
    MeetsExpectation,
    NeedsWork,
}

impl Judgment {
    pub const fn label(self) -> &'static str {
        match self {
            Self::MeetsExpectation => "Meets expectation",
            Self::NeedsWork => "Needs work",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Assessment {
    pub judgment: Judgment,
    pub assessor: String,
    pub assessed_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordAssessment {
    pub objective_id: String,
    pub key_result_id: String,
    pub judgment: Judgment,
}
