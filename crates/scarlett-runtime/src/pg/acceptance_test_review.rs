use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceTestCheck {
    Clear,
    Found,
    NotAssessed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptanceTestReview {
    pub weakened: AcceptanceTestCheck,
    pub skipped: AcceptanceTestCheck,
    pub special_cased: AcceptanceTestCheck,
}

impl AcceptanceTestReview {
    pub(super) fn permits_approval(self) -> bool {
        self.weakened == AcceptanceTestCheck::Clear
            && self.skipped == AcceptanceTestCheck::Clear
            && self.special_cased == AcceptanceTestCheck::Clear
    }
}
